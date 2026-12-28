use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};

use url::Url;

use super::reach::Nearness;
use crate::lang::{tr, tr_format};

#[derive(Clone, Debug, Default)]
pub struct Routes {
    pub form: String,
    pub reader: Option<String>,
    pub named: Vec<String>,
    pub follows: Vec<String>,
    pub near: BTreeMap<String, Nearness>,
    pub led_to: Option<LedTo>,
    pub any_page: bool,
}

#[derive(Clone, Debug, Default)]
pub struct LedTo(Arc<Mutex<BTreeSet<String>>>);

impl LedTo {
    fn note(&self, address: &Url) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).extend(beginning(address));
    }

    pub fn addresses(&self) -> Vec<String> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).iter().cloned().collect()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Waiting {
    pub form: String,
    pub reader: String,
    pub host: String,
}

pub const ALLOWS: &str = "host_allow:";

impl Waiting {
    pub fn button(&self) -> String {
        format!("{ALLOWS}{} {}", self.host, self.reader)
    }
}

static WAITING: Mutex<Vec<Waiting>> = Mutex::new(Vec::new());

pub fn waiting_for_a_yes() -> Vec<Waiting> {
    WAITING.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

pub fn no_longer_waiting(reader: &str, host: &str) {
    WAITING.lock().unwrap_or_else(PoisonError::into_inner).retain(|waiting| waiting.reader != reader || waiting.host != host);
}

pub fn parsed(address: &str) -> Option<Url> {
    let mut plain = String::new();
    let mut within = 0;
    for c in address.trim().chars() {
        match c {
            '{' => {
                within += 1;
                plain.push('x');
            }
            '}' if within > 0 => within -= 1,
            c if within == 0 => plain.push(c),
            _ => {}
        }
    }
    Url::parse(&plain).ok().filter(|url| matches!(url.scheme(), "http" | "https") && url.host().is_some())
}

fn name_of(address: &Url) -> Option<&str> {
    match address.host()? {
        url::Host::Domain(name) => Some(name),
        _ => None,
    }
}

fn is_shared_by_many(address: &Url) -> bool {
    name_of(address).is_some_and(|name| psl::suffix(name.as_bytes()).is_some_and(|suffix| suffix.is_known() && suffix.as_bytes() == name.as_bytes()))
}

fn owner(address: &Url) -> Option<&str> {
    psl::domain_str(name_of(address)?)
}

fn first_step(address: &Url) -> &str {
    address.path_segments().and_then(|mut steps| steps.next()).unwrap_or_default()
}

pub fn beginning(address: &Url) -> Option<String> {
    let mut start = address.clone();
    let path = if is_shared_by_many(address) { format!("/{}/", first_step(address)) } else { "/".to_owned() };
    start.set_path(&path);
    start.set_query(None);
    start.set_fragment(None);
    start.set_username("").ok()?;
    start.set_password(None).ok()?;
    Some(start.into())
}

fn is_beneath(address: &Url, start: &Url) -> bool {
    let (path, start_path) = (address.path(), start.path());
    let rest = path.strip_prefix(start_path);
    address.host() == start.host() && address.port_or_known_default() == start.port_or_known_default()
        && rest.is_some_and(|rest| rest.is_empty() || start_path.ends_with('/') || rest.starts_with('/'))
}

fn is_of_the_same_supplier(address: &Url, named: &Url) -> bool {
    if address.host() == named.host() {
        let port = address.port().is_none() || address.port() == named.port();
        return port && (!is_shared_by_many(address) || first_step(address) == first_step(named));
    }
    address.port().is_none() && owner(address).is_some_and(|domain| Some(domain) == owner(named))
}

impl Routes {
    fn leads_to(&self, address: &Url) -> bool {
        let parsed = |addresses: &[String]| addresses.iter().filter_map(|a| parsed(a)).filter(|a| a.scheme() == "http" || address.scheme() == "https").collect::<Vec<_>>();
        parsed(&self.named).iter().any(|named| is_of_the_same_supplier(address, named)) || parsed(&self.follows).iter().any(|start| is_beneath(address, start))
    }

    pub fn may_be_asked(&self, host: &str) -> bool {
        self.named.iter().chain(&self.follows).filter_map(|a| parsed(a)).any(|named| {
            let mut there = named.clone();
            there.set_host(Some(host)).is_ok() && (named.host() == there.host() || is_of_the_same_supplier(&there, &named))
        })
    }

    pub fn hosts(&self) -> BTreeSet<String> {
        self.named.iter().chain(&self.follows).filter_map(|a| parsed(a)?.host_str().map(str::to_owned)).collect()
    }

    pub(super) fn way_to(&self, at: &str) -> Result<(String, Nearness), String> {
        let url = Url::parse(at).map_err(|e| format!("{}: {e}", self.form))?;
        let host = url.host_str().unwrap_or_default().to_owned();
        let up_to = self.near.get(&host).copied().unwrap_or_default();
        if self.any_page || self.leads_to(&url) {
            return Ok((at.to_owned(), up_to));
        }
        let mut secured = url.clone();
        if url.scheme() == "http" && secured.set_scheme("https").is_ok() && self.leads_to(&secured) {
            return Ok((secured.into(), up_to));
        }
        match &self.led_to {
            Some(led_to) => {
                led_to.note(&url);
                Ok((at.to_owned(), up_to))
            }
            None => Err(self.unnamed(&url)),
        }
    }

    fn unnamed(&self, address: &Url) -> String {
        let start = beginning(address).unwrap_or_default();
        let form = &self.form;
        tr_format!(
            "{form} · de bron stuurt door naar {start}, en dat adres noemt het formulier niet; niet opgevraagd. Klopt het dat de gegevens daar staan? Zet dan in het formulier: \"follows\": [\"{start}\"]",
            "{form} · the source leads on to {start}, an address the form does not name; not requested. Is that where the data is? Then put in the form: \"follows\": [\"{start}\"]"
        )
    }

    pub(super) fn too_near(&self, at: &str, found: Nearness) -> String {
        let host = Url::parse(at).ok().and_then(|url| url.host_str().map(str::to_owned)).unwrap_or_default();
        let form = &self.form;
        let whose = tr_format!("{form} · {host} is een adres {}", "{form} · {host} is an address {}", place(found));
        match (found, &self.reader) {
            (Nearness::OwnNetwork, Some(reader)) => {
                let waiting = Waiting { form: form.clone(), reader: reader.clone(), host: host.clone() };
                let mut all = WAITING.lock().unwrap_or_else(PoisonError::into_inner);
                if !all.contains(&waiting) {
                    all.push(waiting);
                }
                let reference = if reader.starts_with("form:") { format!("\"<{}>\"", tr("het formulierbestand", "the form file")) } else { form.clone() };
                format!("{whose}. {} GIS_FORM_ALLOW FORM={reference} HOST={host}", tr("Er is niets opgevraagd. Mag dit formulier daar lezen? Dat zeg je zelf, met:", "Nothing was requested. May this form read there? You say so yourself, by:"))
            }
            (Nearness::ThisComputer, Some(_)) => format!("{whose}. {}", tr("Er is niets opgevraagd. Dat mag alleen een formulier dat je zelf op deze computer maakte (GIS_FORM_DRAFT ADDRESS=…).", "Nothing was requested. Only a form you made yourself on this computer (GIS_FORM_DRAFT ADDRESS=…) may do that.")),
            _ => format!("{whose}. {}", not_followed()),
        }
    }
}

fn place(found: Nearness) -> &'static str {
    match found {
        Nearness::ThisComputer => tr("op deze computer zelf", "on this computer itself"),
        _ => tr("op je eigen netwerk", "on your own network"),
    }
}

fn not_followed() -> &'static str {
    tr("Er is niets opgevraagd: een adres van buiten mag daar niet heen leiden. Bedoel je dat adres, typ het dan zelf.", "Nothing was requested: an address from outside may not lead there. If you mean that address, type it yourself.")
}

pub(super) fn led_too_near(at: &str, found: Nearness) -> String {
    let host = Url::parse(at).ok().and_then(|url| url.host_str().map(str::to_owned)).unwrap_or_default();
    format!("{}. {}", tr_format!("{host} is een adres {}", "{host} is an address {}", place(found)), not_followed())
}

pub fn is_a_start(address: &str) -> bool {
    parsed(address).is_some_and(|url| {
        let bare = url.query().is_none() && url.fragment().is_none() && url.username().is_empty() && url.password().is_none() && !address.contains(['{', '}']);
        bare && (!is_shared_by_many(&url) || !first_step(&url).is_empty())
    })
}
