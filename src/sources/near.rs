use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::civiel::api;
use crate::gis::reach::Nearness;
use crate::gis::routes::{self, Asker, Elsewhere, Routes};
use crate::lang::tr;
use crate::sources::form::Form;
use crate::sources::reader::{ReadFrom, Reader, Remembered};
use crate::sources::store;

pub(super) const PERMITTED: Remembered = Remembered("hosts.json");

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
struct Permitted {
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    made_for: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    asks: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    hosts: BTreeMap<String, Nearness>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    shown: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    posts: BTreeSet<String>,
}

impl Permitted {
    fn known(reader: &str) -> Option<Permitted> {
        serde_json::from_value(PERMITTED.of(reader)?).ok()
    }

    fn while_it_asks(self, asks: BTreeSet<String>) -> Permitted {
        if self.asks == asks {
            return self;
        }
        Permitted { hosts: BTreeMap::new(), posts: BTreeSet::new(), asks, ..self }
    }

    fn is_made_here(&self, form: &Form) -> bool {
        !self.made_for.is_empty() && beginnings(form).is_subset(&self.made_for)
    }

    fn of(form: &Form) -> Permitted {
        match &form.read_from {
            ReadFrom::Typed { up_to, .. } => Permitted { made_for: beginnings(form), asks: what_it_asks(form), hosts: host_of(&form.url).map(|host| (host, *up_to)).into_iter().filter(|(_, up_to)| *up_to > Nearness::Internet).collect(), ..Default::default() },
            _ => Reader::of(form).and_then(|reader| Permitted::known(&reader.key())).unwrap_or_default().while_it_asks(what_it_asks(form)),
        }
    }

    fn write(self, reader: &str) -> Result<(), String> {
        if Permitted::known(reader).unwrap_or_default() == self {
            return Ok(());
        }
        PERMITTED.put(reader, json!(self))
    }
}

fn host_of(address: &str) -> Option<String> {
    routes::parsed(address)?.host_str().map(str::to_owned)
}

fn beginnings(form: &Form) -> BTreeSet<String> {
    form.named_addresses().iter().chain(&form.follows).filter_map(|address| routes::beginning(&routes::parsed(address)?)).collect()
}

fn what_it_asks(form: &Form) -> BTreeSet<String> {
    let steps = form.find.iter().enumerate().map(|(n, step)| format!("{n} {}", json!(step)));
    let mut asks: BTreeSet<String> = form.named_addresses().into_iter().chain(form.follows.iter().cloned()).chain(steps).collect();
    if form.find.iter().any(|step| step.post.is_some()) {
        asks.insert(format!("POST {}", json!((&form.id, &form.url, &form.key))));
    }
    asks
}

fn whence(form: &Form) -> String {
    match &form.read_from {
        ReadFrom::Program => tr("hoort bij het programma", "comes with the program").into(),
        ReadFrom::Drawing(_) => tr("kwam mee met deze tekening", "came with this drawing").into(),
        ReadFrom::FormFile(path) | ReadFrom::Picked(path) => path.display().to_string(),
        ReadFrom::Typed { .. } => tr("getypt adres", "typed address").into(),
    }
}

fn is_supplied(form: &Form) -> bool {
    let reads_where = |shipped: &Form| {
        if form.find.iter().any(|step| step.post.is_some()) {
            return shipped.find == form.find && shipped.url == form.url && shipped.key == form.key && shipped.follows == form.follows;
        }
        matches!(form.read_from, ReadFrom::Program) || beginnings(form).is_subset(&beginnings(shipped))
    };
    store::in_this_program(&form.id).is_some_and(reads_where)
}

pub fn routes(form: &Form) -> Routes {
    let permitted = Permitted::of(form);
    let (supplied, made_here, mut near) = (is_supplied(form), permitted.is_made_here(form), permitted.hosts);
    if supplied {
        beginnings(form).iter().filter_map(|address| host_of(address)).for_each(|host| {
            near.entry(host).or_insert(Nearness::OwnNetwork);
        });
    }
    Routes {
        form: form.id.clone(),
        reader: Reader::of(form).map(|reader| Asker { key: reader.key(), whence: whence(form), asks: what_it_asks(form), made_here }),
        named: form.named_addresses(),
        follows: form.follows.clone(),
        near,
        elsewhere: match &form.read_from {
            ReadFrom::Typed { led_to, .. } => Elsewhere::Followed(led_to.clone()),
            _ if supplied => Elsewhere::FollowedSecurely(api::led_to(&form.id)),
            _ => Elsewhere::Refused,
        },
        any_page: false,
    }
}

pub fn is_from_somebody_else(form: &Form) -> bool {
    matches!(form.read_from, ReadFrom::FormFile(_) | ReadFrom::Drawing(_)) && !Permitted::of(form).is_made_here(form) && !is_supplied(form)
}

pub fn hosts(form: &Form) -> BTreeSet<String> {
    routes(form).hosts()
}

pub fn show_where_it_reads(form: &Form) {
    if !is_from_somebody_else(form) {
        return;
    }
    let (Some(reader), mut permitted, hosts) = (Reader::of(form), Permitted::of(form), hosts(form)) else { return };
    if hosts.is_subset(&permitted.shown) {
        return;
    }
    let listed = hosts.iter().cloned().collect::<Vec<_>>().join(", ");
    permitted.shown.extend(hosts);
    if permitted.write(&reader.key()).is_ok() {
        crate::bridge::post_info(&format!("{} · {} {listed}", form.called(crate::sources::draft::language()), tr("dit formulier heb je niet zelf op deze computer gemaakt; het leest van:", "you did not make this form on this computer yourself; it reads from:")));
    }
}

pub fn followed(form: &Form) -> Vec<String> {
    let led_to = match &form.read_from {
        ReadFrom::Typed { led_to, .. } => led_to.addresses(),
        _ => Vec::new(),
    };
    form.follows.iter().cloned().chain(led_to).collect()
}

pub(super) fn hand_over(form: &Form, to: &Reader) -> Result<(), String> {
    Permitted::of(form).write(&to.key())
}

pub fn permit(asker: &Asker, host: &str, nearness: Nearness) -> Result<(), String> {
    let mut permitted = Permitted::known(&asker.key).unwrap_or_default().while_it_asks(asker.asks.clone());
    permitted.hosts.insert(host.to_owned(), nearness);
    permitted.write(&asker.key)?;
    routes::no_longer_waiting(&asker.key, host);
    Ok(())
}

pub fn allow(forms: &[&Form], host: &str) -> Result<String, String> {
    let id = forms.first().map_or("", |form| form.id.as_str());
    let host = host_of(&format!("http://{}/", host.trim())).ok_or_else(|| format!("HOST={host} · {}", tr("geef de hele naam van de host, zonder https:// en zonder pad", "give the full name of the host, without https:// and without a path")))?;
    let asking: Vec<(&&Form, Routes)> = forms.iter().map(|form| (form, routes(form))).filter(|(_, routes)| routes.may_be_asked(&host)).collect();
    if asking.is_empty() {
        let named: Vec<String> = forms.iter().flat_map(|form| routes(form).hosts()).collect();
        return Err(format!("{id} · {} {host}; {} {}", tr("dit formulier leest niet van", "this form does not read from"), tr("het noemt", "it names"), named.join(", ")));
    }
    let found = Nearness::of_the_host_in(&format!("http://{host}/")).ok_or_else(|| format!("{host} · {}", tr("deze naam is hier niet te vinden", "this name cannot be found here")))?;
    for (_, routes) in asking {
        let asker = routes.reader.ok_or_else(|| format!("{id} · {}", tr("dit formulier staat niet in een bestand en niet in de tekening", "this form is in no file and not in the drawing")))?;
        match found {
            Nearness::Internet => return Err(format!("{host} · {}", tr("dit is een gewoon adres op internet; daar is geen toestemming voor nodig", "this is an ordinary address on the internet; it needs no permission"))),
            Nearness::ThisComputer if !asker.made_here => {
                return Err(format!("{host} · {}", tr("dit adres wijst naar deze computer zelf. Dat mag alleen een formulier dat je hier zelf maakte (GIS_FORM_DRAFT ADDRESS=…).", "this address points at this computer itself. Only a form you made here yourself (GIS_FORM_DRAFT ADDRESS=…) may do that.")));
            }
            found => permit(&asker, &host, found)?,
        }
    }
    Ok(host)
}

pub(super) fn may_post(form: &Form, url: &str, template: &super::post::Post, description: String) -> Result<bool, String> {
    let host = host_of(url).ok_or_else(|| tr("geen zoekadres", "not a search address").to_owned())?;
    let permitted = Permitted::of(form);
    let made_here = permitted.is_made_here(form);
    if !made_here && !is_supplied(form) {
        let routes = routes(form);
        let asker = routes.reader.ok_or_else(|| tr("geen formulier voor deze zoekvraag", "no form for this search").to_owned())?;
        let address = super::techniques::file::short(&json!((url, template)).to_string());
        if !permitted.posts.contains(&address) {
            return Err(routes::ask_to_post(form.id.clone(), asker, host, address, description));
        }
    }
    crate::bridge::post_info(&description);
    Ok(made_here)
}

pub(crate) fn permit_post(asker: &Asker, host: &str, address: &str) -> Result<(), String> {
    let mut permitted = Permitted::known(&asker.key).unwrap_or_default().while_it_asks(asker.asks.clone());
    permitted.posts.insert(address.to_owned());
    permitted.write(&asker.key)?;
    routes::no_longer_waiting(&asker.key, host);
    Ok(())
}
