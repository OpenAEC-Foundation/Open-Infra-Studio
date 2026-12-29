use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use ureq::config::Config;
use ureq::http::Uri;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{Buffers, ConnectionDetails, Connector, DefaultConnector, NextTimeout, Transport};
use ureq::{Agent, Proxy};

const SILENT_AFTER: Duration = Duration::from_secs(1);
const FINDING_HOLDS: Duration = Duration::from_secs(300);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Nearness {
    #[default]
    Internet,
    OwnNetwork,
    ThisComputer,
}

impl Nearness {
    pub fn of(address: IpAddr) -> Nearness {
        let kind = match address {
            IpAddr::V4(address) => kind_of_v4(address),
            IpAddr::V6(address) => kind_of_v6(address),
        };
        match own_address_towards(address).filter(|_| kind == Nearness::Internet) {
            Some(own) if own == address => Nearness::ThisComputer,
            Some(own) if share_a_network(own, address) => Nearness::OwnNetwork,
            _ => kind,
        }
    }

    pub fn of_the_host_in(url: &str) -> Option<Nearness> {
        let url = url::Url::parse(url).ok()?;
        let port = url.port_or_known_default()?;
        match url.host()? {
            url::Host::Ipv4(address) => Some(Nearness::of(address.into())),
            url::Host::Ipv6(address) => Some(Nearness::of(address.into())),
            url::Host::Domain(name) => (name, port).to_socket_addrs().ok()?.map(|found| Nearness::of(found.ip())).min(),
        }
    }
}

fn kind_of_v4(address: Ipv4Addr) -> Nearness {
    const TELL_A_CLOUD_COMPUTER_ABOUT_ITSELF: [Ipv4Addr; 2] = [Ipv4Addr::new(100, 100, 100, 200), Ipv4Addr::new(192, 0, 0, 192)];
    match address.octets() {
        [0 | 127, ..] | [169, 254, ..] => Nearness::ThisComputer,
        _ if TELL_A_CLOUD_COMPUTER_ABOUT_ITSELF.contains(&address) => Nearness::ThisComputer,
        [10, ..] | [172, 16..=31, ..] | [192, 168, ..] | [100, 64..=127, ..] | [192, 0, 0, _] | [224..=255, ..] => Nearness::OwnNetwork,
        _ => Nearness::Internet,
    }
}

fn kind_of_v6(address: Ipv6Addr) -> Nearness {
    const TELL_A_CLOUD_COMPUTER_ABOUT_ITSELF: [Ipv6Addr; 2] = [Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254), Ipv6Addr::new(0xfd20, 0xce, 0, 0, 0, 0, 0, 0x254)];
    let v4 = |high: u16, low: u16| kind_of_v4(Ipv4Addr::from((u32::from(high) << 16) | u32::from(low)));
    match address.segments() {
        [0, 0, 0, 0, 0, 0, 0, 0 | 1] | [0xfe80..=0xfebf, ..] => Nearness::ThisComputer,
        _ if TELL_A_CLOUD_COMPUTER_ABOUT_ITSELF.contains(&address) => Nearness::ThisComputer,
        [0, 0, 0, 0, 0, 0 | 0xffff, high, low] | [0, 0, 0, 0, 0xffff, 0, high, low] | [0x64, 0xff9b, 0, 0, 0, 0, high, low] | [0x2002, high, low, ..] => v4(high, low),
        [0xfc00..=0xfdff | 0xfec0..=0xffff, ..] | [0x64, 0xff9b, 1, ..] => Nearness::OwnNetwork,
        _ => Nearness::Internet,
    }
}

fn share_a_network(one: IpAddr, other: IpAddr) -> bool {
    matches!((one, other), (IpAddr::V6(one), IpAddr::V6(other)) if one.segments()[..4] == other.segments()[..4])
}

fn own_address_towards(address: IpAddr) -> Option<IpAddr> {
    const ANY_PORT: u16 = 9;
    let from: IpAddr = if address.is_ipv4() { Ipv4Addr::UNSPECIFIED.into() } else { Ipv6Addr::UNSPECIFIED.into() };
    let way_there = || -> std::io::Result<IpAddr> {
        let socket = UdpSocket::bind((from, 0))?;
        socket.connect((address, ANY_PORT))?;
        Ok(socket.local_addr()?.ip())
    };
    way_there().ok()
}

#[derive(Debug)]
pub(super) struct TooNear(pub Nearness);

impl std::fmt::Display for TooNear {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self.0)
    }
}

impl std::error::Error for TooNear {}

pub(super) fn too_near(error: &ureq::Error) -> Option<Nearness> {
    match error {
        ureq::Error::Other(why) => why.downcast_ref::<TooNear>().map(|TooNear(found)| *found),
        _ => None,
    }
}

#[derive(Debug, Default)]
struct Cancellable(DefaultConnector);

impl Connector for Cancellable {
    type Out = Connection;

    fn connect(&self, details: &ConnectionDetails, chained: Option<()>) -> Result<Option<Connection>, ureq::Error> {
        self.0.connect(details, chained).map(|connected| connected.map(Connection))
    }
}

#[derive(Debug)]
struct Connection(Box<dyn Transport>);

impl Transport for Connection {
    fn buffers(&mut self) -> &mut dyn Buffers {
        self.0.buffers()
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        self.0.transmit_output(amount, timeout)
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        if !crate::things::busy() && crate::things::stop_button().is_none() {
            return self.0.await_input(timeout);
        }
        let check = Duration::from_millis(100);
        let started = Instant::now();
        let budget = timeout.for_read();
        loop {
            if crate::things::stopping() {
                return Err(std::io::Error::other(crate::lang::tr("Afgebroken.", "Cancelled.")).into());
            }
            let left = budget.after.saturating_sub(started.elapsed());
            if left <= check {
                return self.0.await_input(NextTimeout { after: left.into(), ..budget });
            }
            let part = NextTimeout { after: left.into(), per_read: Some(check.into()), ..timeout };
            match self.0.await_input(part) {
                Err(ureq::Error::Timeout(ureq::Timeout::PerRead)) => {}
                answer => return answer,
            }
        }
    }

    fn is_open(&mut self) -> bool {
        self.0.is_open()
    }

    fn is_tls(&self) -> bool {
        self.0.is_tls()
    }
}

pub(super) fn agent_that_reaches(up_to: Nearness, config: Config) -> Agent {
    Agent::with_parts(config, Cancellable::default(), NoNearerThan { up_to, names: DefaultResolver::default() })
}

pub(super) fn checked_before_a_proxy(url: &str, up_to: Nearness) -> Result<(), ureq::Error> {
    let looks_names_up_itself = |proxy: &&Proxy| !proxy.resolve_target() && url.parse().is_ok_and(|uri| !proxy.is_no_proxy(&uri));
    let is_asked_for_itself = |proxy: &&Proxy| url.parse().is_ok_and(|uri| is_named_by(proxy, &uri));
    let unseen = of_this_computer().filter(|proxy| looks_names_up_itself(proxy) || is_asked_for_itself(proxy)).and_then(|_| Nearness::of_the_host_in(url));
    match unseen.filter(|found| *found > up_to) {
        Some(found) => Err(ureq::Error::Other(Box::new(TooNear(found)))),
        None => Ok(()),
    }
}

fn of_this_computer() -> Option<&'static Proxy> {
    static PROXY: OnceLock<Option<Proxy>> = OnceLock::new();
    PROXY.get_or_init(Proxy::try_from_env).as_ref()
}

pub(super) fn silent_proxy(url: &str, error: &ureq::Error) -> Option<String> {
    let proxy = of_this_computer().filter(|proxy| url.parse().is_ok_and(|uri| !proxy.is_no_proxy(&uri)))?;
    let reached_nobody = match error {
        ureq::Error::Io(why) if matches!(why.kind(), ErrorKind::ConnectionRefused | ErrorKind::HostUnreachable | ErrorKind::NetworkUnreachable | ErrorKind::TimedOut) => true,
        ureq::Error::Timeout(ureq::Timeout::Connect) | ureq::Error::ConnectionFailed => true,
        _ => (proxy.host(), proxy.port()).to_socket_addrs().is_err(),
    };
    reached_nobody.then(|| format!("{}:{}", proxy.host(), proxy.port()))
}

fn is_named_by(proxy: &Proxy, uri: &Uri) -> bool {
    uri.host().is_some_and(|host| host.eq_ignore_ascii_case(proxy.host())) && uri.port_u16().is_none_or(|port| port == proxy.port())
}

#[derive(Debug)]
struct NoNearerThan {
    up_to: Nearness,
    names: DefaultResolver,
}

impl Resolver for NoNearerThan {
    fn resolve(&self, uri: &Uri, config: &Config, timeout: NextTimeout) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let found = self.names.resolve(uri, config, timeout)?;
        let mut addresses = self.empty();
        let up_to = if config.proxy().is_some_and(|proxy| is_named_by(proxy, uri)) { Nearness::ThisComputer } else { self.up_to };
        found.iter().filter(|address| Nearness::of(address.ip()) <= up_to).for_each(|address| addresses.push(*address));
        if addresses.is_empty() {
            return Err(ureq::Error::Other(Box::new(TooNear(found.iter().map(|address| Nearness::of(address.ip())).min().unwrap_or_default()))));
        }
        let first = addresses[0];
        let other_kind = addresses.iter().position(|a| a.is_ipv4() != first.is_ipv4());
        if let Some(other) = other_kind.filter(|_| is_silent(first)) {
            addresses.swap(0, other);
        }
        Ok(addresses)
    }
}

fn is_silent(address: SocketAddr) -> bool {
    static FOUND: OnceLock<Mutex<HashMap<SocketAddr, (bool, Instant)>>> = OnceLock::new();
    let found = || FOUND.get_or_init(Default::default).lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((silent, _)) = found().get(&address).filter(|(_, at)| at.elapsed() < FINDING_HOLDS) {
        return *silent;
    }
    let silent = TcpStream::connect_timeout(&address, SILENT_AFTER).is_err_and(|e| e.kind() == ErrorKind::TimedOut);
    found().insert(address, (silent, Instant::now()));
    silent
}
