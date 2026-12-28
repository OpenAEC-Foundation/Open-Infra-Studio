use std::collections::HashMap;
use std::net::{SocketAddr, TcpStream};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use ureq::config::Config;
use ureq::http::Uri;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};
use ureq::Agent;

const FIRST_ANSWER_LIMIT: Duration = Duration::from_secs(1);
const ANSWER_HOLDS: Duration = Duration::from_secs(300);

pub(super) fn agent_that_reaches(config: Config) -> Agent {
    Agent::with_parts(config, DefaultConnector::default(), AnsweringFirst(DefaultResolver::default()))
}

#[derive(Debug)]
struct AnsweringFirst(DefaultResolver);

impl Resolver for AnsweringFirst {
    fn resolve(&self, uri: &Uri, config: &Config, timeout: NextTimeout) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let mut addresses = self.0.resolve(uri, config, timeout)?;
        let first = addresses[0];
        let other_kind = addresses.iter().position(|a| a.is_ipv4() != first.is_ipv4());
        if let Some(other) = other_kind.filter(|_| config.proxy().is_none() && !answers(first)) {
            addresses.swap(0, other);
        }
        Ok(addresses)
    }
}

fn answers(address: SocketAddr) -> bool {
    static ANSWERED: OnceLock<Mutex<HashMap<SocketAddr, (bool, Instant)>>> = OnceLock::new();
    let answered = || ANSWERED.get_or_init(Default::default).lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((answer, _)) = answered().get(&address).filter(|(_, at)| at.elapsed() < ANSWER_HOLDS) {
        return *answer;
    }
    let answer = TcpStream::connect_timeout(&address, FIRST_ANSWER_LIMIT).is_ok();
    answered().insert(address, (answer, Instant::now()));
    answer
}
