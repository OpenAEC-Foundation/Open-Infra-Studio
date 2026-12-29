use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use url::Url;

use super::http::Error;
use super::reach::Nearness;
use crate::lang::{tr, tr_format};

#[derive(Clone, Debug, Default)]
pub struct Routes {
    pub form: String,
    pub reader: Option<Asker>,
    pub named: Vec<String>,
    pub follows: Vec<String>,
    pub near: BTreeMap<String, Nearness>,
    pub elsewhere: Elsewhere,
    pub any_page: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Asker {
    pub key: String,
    pub whence: String,
    pub asks: BTreeSet<String>,
    pub made_here: bool,
}

#[derive(Clone, Debug, Default)]
pub enum Elsewhere {
    #[default]
    Refused,
    Followed(LedTo),
    FollowedSecurely(LedTo),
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
    pub asker: Asker,
    pub host: String,
    pub found: Nearness,
    pub post: Option<(String, String)>,
}

pub const ALLOWS: &str = "host_allow:";
pub const REFUSES: &str = "host_refuse:";

impl Waiting {
    pub fn button(&self, answer: &str) -> String {
        match &self.post {
            Some((_, post)) => format!("{answer}{} {} {}", self.host, self.asker.key, crate::sources::techniques::file::short(post)),
            None => format!("{answer}{} {}", self.host, self.asker.key),
        }
    }

    pub fn allowed(&self) -> Result<String, String> {
        if let Some((address, _)) = &self.post {
            crate::sources::near::permit_post(&self.asker, &self.host, address)?;
            return Ok(tr_format!("{} mag zoeken bij {}. Doe het nu opnieuw.", "{} may send this search to {}. Now do it again.", self.form, self.host));
        }
        crate::sources::near::permit(&self.asker, &self.host, self.found)?;
        Ok(tr_format!("{} mag lezen van {}. Doe het nu opnieuw.", "{} may read from {}. Now do it again.", self.form, self.host))
    }

    pub fn refused(&self) -> String {
        no_longer_waiting(&self.asker.key, &self.host);
        if self.post.is_some() {
            return tr_format!("Niet toegestaan: {} stuurt geen zoekvraag naar {}.", "Not allowed: {} will not send this search to {}.", self.form, self.host);
        }
        tr_format!("Niet toegestaan: {} leest niet van {}. Doe je het opnieuw, dan komt de vraag terug.", "Not allowed: {} does not read from {}. If you do it again, the question comes back.", self.form, self.host)
    }

    pub fn says(&self) -> String {
        if let Some((_, post)) = &self.post {
            return format!("{} ({}) · {} {}?\n{post}\n{}", self.form, self.asker.whence, tr("Deze zoekvraag sturen naar", "Send this search to"), self.host,
                tr("Je ja geldt op deze computer voor dit formulier en deze host tot de zoekvraag verandert.", "Your yes applies on this computer to this form and host until the search changes."));
        }
        format!("{} ({}) {} {}. {} {}. {}", self.form, self.asker.whence, tr("wil lezen van", "wants to read from"), self.host, tr("Dat is een adres", "That is an address"), place(self.found),
            tr("Je ja geldt alleen voor deze bron, zoals hij nu is, en voor deze host. Het blijft op deze computer.", "Your yes holds only for this source as it is now, and for this host. It stays on this computer."))
    }
}

pub(crate) fn ask_to_post(form: String, asker: Asker, host: String, address: String, description: String) -> String {
    let says = format!("{form} · {host} · {}", tr("Zoekvraag nog niet verstuurd. Geef zelf toestemming in het venster of met GIS_FORM_ALLOW.", "Search not sent. Give permission in the window or with GIS_FORM_ALLOW."));
    ask(Waiting { form, asker, host, found: Nearness::Internet, post: Some((address, description)) });
    says
}

fn ask(waiting: Waiting) {
    {
        let mut all = WAITING.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|earlier| earlier.asker.key != waiting.asker.key || earlier.host != waiting.host);
        all.push(waiting);
    }
    NOT_ON_SCREEN.store(true, Ordering::SeqCst);
    crate::panel::asks();
}

static WAITING: Mutex<Vec<Waiting>> = Mutex::new(Vec::new());
static NOT_ON_SCREEN: AtomicBool = AtomicBool::new(false);

pub fn a_question_is_not_on_screen() -> bool {
    NOT_ON_SCREEN.swap(false, Ordering::SeqCst)
}

pub fn questions_are_on_screen() {
    NOT_ON_SCREEN.store(false, Ordering::SeqCst);
}

pub fn waiting_for_a_yes() -> Vec<Waiting> {
    WAITING.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

pub fn no_longer_waiting(reader: &str, host: &str) {
    WAITING.lock().unwrap_or_else(PoisonError::into_inner).retain(|waiting| waiting.asker.key != reader || waiting.host != host);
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
        let led_there = || matches!(self.elsewhere, Elsewhere::FollowedSecurely(_)) && waiting_for_a_yes().iter().any(|waiting| Some(&waiting.asker) == self.reader.as_ref() && waiting.host == host);
        self.named.iter().chain(&self.follows).filter_map(|a| parsed(a)).any(|named| {
            let mut there = named.clone();
            there.set_host(Some(host)).is_ok() && (named.host() == there.host() || is_of_the_same_supplier(&there, &named))
        }) || led_there()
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
        let can_be_secured = url.scheme() == "http" && secured.set_scheme("https").is_ok();
        if can_be_secured && self.leads_to(&secured) {
            return Ok((secured.into(), up_to));
        }
        match &self.elsewhere {
            Elsewhere::Followed(_) => Ok((at.to_owned(), up_to)),
            Elsewhere::FollowedSecurely(_) => Ok((secured.into(), up_to)),
            Elsewhere::Refused => Err(self.unnamed(&url)),
        }
    }

    pub(super) fn answered_from(&self, at: &str) {
        let (Elsewhere::Followed(led_to) | Elsewhere::FollowedSecurely(led_to)) = &self.elsewhere else { return };
        if let Some(url) = Url::parse(at).ok().filter(|url| !self.any_page && !self.leads_to(url)) {
            led_to.note(&url);
        }
    }

    fn unnamed(&self, address: &Url) -> String {
        let mut to_name = address.clone();
        if self.named.iter().all(|named| named.starts_with("https://")) {
            let _ = to_name.set_scheme("https");
        }
        let start = beginning(&to_name).unwrap_or_default();
        let form = &self.form;
        tr_format!(
            "{form} · de bron stuurt door naar {start}, en dat adres noemt het formulier niet; niet opgevraagd. Klopt het dat de gegevens daar staan? Zet dan in het formulier: \"follows\": [\"{start}\"]",
            "{form} · the source leads on to {start}, an address the form does not name; not requested. Is that where the data is? Then put in the form: \"follows\": [\"{start}\"]"
        )
    }

    pub(super) fn too_near(&self, at: &str, found: Nearness) -> Error {
        let host = Url::parse(at).ok().and_then(|url| url.host_str().map(str::to_owned)).unwrap_or_default();
        let form = &self.form;
        let from = self.reader.as_ref().map(|asker| format!(" ({})", asker.whence)).unwrap_or_default();
        let whose = tr_format!("{form}{from} · {host} is een adres {}", "{form}{from} · {host} is an address {}", place(found));
        match (found, &self.reader) {
            (Nearness::OwnNetwork | Nearness::ThisComputer, Some(asker)) if found == Nearness::OwnNetwork || asker.made_here => {
                ask(Waiting { form: form.clone(), asker: asker.clone(), host: host.clone(), found, post: None });
                Error::asks_for_a_yes(format!("{whose}. {}", tr("Er is niets opgevraagd. Mag dit formulier daar lezen? Dat zeg je zelf, in het venster met de vraag. GIS_FORM_ALLOW opent het.", "Nothing was requested. May this form read there? You say so yourself, in the window with the question. GIS_FORM_ALLOW opens it.")))
            }
            (Nearness::ThisComputer, Some(_)) => format!("{whose}. {}", tr("Er is niets opgevraagd. Dat mag alleen een formulier dat je zelf op deze computer maakte (GIS_FORM_DRAFT ADDRESS=…).", "Nothing was requested. Only a form you made yourself on this computer (GIS_FORM_DRAFT ADDRESS=…) may do that.")).into(),
            _ => format!("{whose}. {}", not_followed()).into(),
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
