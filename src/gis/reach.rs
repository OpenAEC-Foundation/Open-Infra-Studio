use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use ureq::config::Config;
use ureq::http::Uri;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};
use ureq::Agent;

const SILENT_AFTER: Duration = Duration::from_secs(1);
const FINDING_HOLDS: Duration = Duration::from_secs(300);

pub(super) fn agent_that_reaches(config: Config) -> Agent {
    Agent::with_parts(config, DefaultConnector::default(), SilentLast(DefaultResolver::default()))
}

#[derive(Debug)]
struct SilentLast(DefaultResolver);

impl Resolver for SilentLast {
    fn resolve(&self, uri: &Uri, config: &Config, timeout: NextTimeout) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let mut addresses = self.0.resolve(uri, config, timeout)?;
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
