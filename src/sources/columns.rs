use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value as Json;

use super::fetch::Field;
use super::form::{AnswerChoice, Axis, Meaning, PropertySource, Question, StatusMapping, StatusSource};
use super::personal::{ask, choice, optional, status_choices, unit_question};
use super::{draft, form, meaning, people, propose};
use crate::lang::tr;
use crate::things::kinds::{tokens, Kind, Plan, Property, Quantity, Section, Shape, ValueType};
use crate::things::units::{self, Unit};

struct Column<'a> {
    field: &'a Field,
    counts: BTreeMap<String, usize>,
    values: Vec<String>,
    unique: bool,
    z: bool,
}

fn editor_tracking(words: &[String], joined: &str) -> bool {
    if matches!(joined, "createdus" | "lastedite" | "lastediteduser" | "createduser" | "editeduser" | "modifieduser" | "misajourpar") || words.iter().any(|w| matches!(w.as_str(),
        "user" | "creator" | "editor" | "author" | "username" | "auteur" | "bewerker" | "ersteller"
        | "bearbeiter" | "benutzer" | "usuario" | "utilisateur" | "userid" | "editorid" | "creatorid")) {
        return true;
    }
    let Some((agent, before)) = words.split_last() else { return false };
    if !matches!(agent.as_str(), "by" | "door" | "par" | "por" | "von" | "durch" | "av" | "af" | "userid") { return false; }
    let actions = ["creat", "edit", "chang", "modif", "updat", "insert", "enter", "record", "inspect", "check",
        "gemaakt", "bewerkt", "gewijzigd", "ingevoerd", "gemeten", "gecontroleerd", "erstellt", "erfasst",
        "geandert", "bearbeitet", "cread", "actualizad", "editad", "cree", "misajour", "modifie", "approuve"];
    before.iter().any(|word| actions.iter().any(|verb| word.starts_with(verb)))
}

fn personal_details(text: &str) -> bool {
    let lower = text.trim().to_lowercase();
    if matches!(lower.as_str(), "ownership" | "ownership_code" | "ownership code" | "ownershipcode" | "own_type"
        | "lamp_holder" | "lamp holder" | "lampholder" | "fuse_holder" | "fuse holder" | "fuseholder" | "holder_type"
        | "contactor" | "contact_breaker" | "emaille" | "mobile_pump") {
        return false;
    }
    let split = text.replace(|c: char| c.is_ascii_digit(), " ");
    let words = tokens(&split);
    let folded = tokens(&split.to_lowercase());
    let joined = words.concat();
    if editor_tracking(&words, &joined) { return true; }
    let roles = ["aanvrager", "antragsteller", "demandeur", "solicitante", "inspector", "inspecteur", "opzichter",
        "toezichthouder", "prufer", "persoon", "owner", "contact", "kontakt", "surveyor", "phone", "mobile", "email", "holder", "taxpayer", "grantor", "grantee",
        "lessee", "lessor", "occupier", "occupant", "customer", "client", "applicant", "tenants", "landlord", "citizen",
        "proprietor", "eigenaar", "landmeter", "telefoon", "rechthebbende", "bewoner", "huurder", "pachter", "gebruiker",
        "klant", "mobiel", "rijksregister", "burgerservice", "eigentuemer", "eigentumer", "mieter", "bewohner", "besitzer",
        "ansprechpartner", "telefon", "handy", "proprietaire", "locataire", "courriel", "propietario",
        "propietaria", "titular", "dueno", "inquilino", "arrendatario", "correo", "proprietario", "agare", "hyresgast",
        "omistaja", "vlastnik", "tulajdonos", "wlasciciel"];
    let details = ["aannemernaam", "naamaannemer", "firstname", "lastname", "surname", "mailadd", "mailingaddress", "careof", "dateofbirth", "iban",
        "birthdate", "birthday", "givenname", "familyname", "achternaam", "voornaam", "roepnaam", "familienaam", "voorletters",
        "geboortedatum", "gebdatum", "correspondentieadres", "nachname", "vorname", "geburtsdatum", "geburtstag", "familienname",
        "prenom", "nomdefamille", "datedenaissance", "apellido", "fechadenacimiento",
        "datadenascimento", "datadinascita", "cognome", "fornamn", "efternamn", "fodelsedatum"];
    let mut remaining = joined.as_str();
    for word in &words {
        if roles.iter().chain(&details).any(|&role| word.contains(role) || remaining.starts_with(role)) {
            return true;
        }
        remaining = &remaining[word.len()..];
    }
    words.iter().any(|word| matches!(word.as_str(), "mail" | "dob" | "controleur" | "initials" | "initialen" | "initiales" | "iniciales" | "iniciais"))
        || lower.strip_prefix("own").is_some_and(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()))
        || ["tax", "national", "steuer", "fiscaal", "ruf", "rekening", "paspoort", "lid", "mitglieds", "abonnee",
            "patient", "verzekerde", "melder"].iter().any(|&prefix| {
            joined.strip_prefix(prefix).is_some_and(|rest| matches!(rest, "nr" | "no" | "number" | "nummer" | "id" | "identifier"))
        })
        || words.windows(2).any(|pair| pair[0] == "own" && (matches!(pair[1].as_str(), "name" | "nm" | "nme" | "city") || pair[1].starts_with("addr")))
        || words.iter().chain(&folded).chain([&joined]).any(|word| {
            word == "owname" || word.starts_with("ownname") || word.starts_with("ownaddr")
                || ["tel", "fax", "person", "tenant", "resident", "cust", "cell", "gsm", "bsn", "ssn", "ejer", "eier", "kunden", "ausweis"].iter().any(|&role| {
                    matches!(word.strip_prefix(role), Some("" | "name" | "naam" | "nme" | "addr" | "address" | "nr" | "no" | "number" | "nummer"))
                })
        })
}

pub(crate) fn has_address(text: &str) -> bool {
    text.match_indices('@').any(|(at, _)| {
        if !text[..at].ends_with(|c: char| c.is_alphanumeric() || "_+-".contains(c)) { return false; }
        let domain = text[at + 1..].split(|c: char| !c.is_alphanumeric() && !".-".contains(c)).next().unwrap_or_default();
        let Some((host, ending)) = domain.trim_end_matches('.').rsplit_once('.') else { return false };
        host.split('.').all(|part| !part.is_empty()) && ending.chars().take_while(|c| c.is_alphabetic()).count() >= 2
    })
}

pub(super) fn contains_address(value: &Json) -> bool {
    match value {
        Json::String(text) => has_address(text),
        Json::Array(values) => values.iter().any(contains_address),
        Json::Object(fields) => fields.values().any(contains_address),
        _ => false,
    }
}

pub(super) fn private(field: &Field, sample: &[Json]) -> bool {
    personal_details(&field.name) || field.alias.as_deref().is_some_and(personal_details) || field.description.as_deref().is_some_and(personal_details)
        || sample.iter().any(|row| contains_address(&row["properties"][&field.name])) || numbers_people(&field.name, sample) || tells_only_of_people(&field.name, sample)
}

fn tells_only_of_people(name: &str, sample: &[Json]) -> bool {
    let mut values = sample.iter().map(|row| &row["properties"][name]).filter(|value| !meaning::blank(value)).peekable();
    values.peek().is_some() && values.all(people::tells_of_a_person)
}

const ENOUGH_TO_TELL_OBJECTS_FROM_PEOPLE: usize = 20;

fn numbers_people(name: &str, sample: &[Json]) -> bool {
    if !tokens(name).iter().any(|word| word == "uid") { return false; }
    let values: Vec<String> = sample.iter().filter_map(|row| meaning::text(&row["properties"][name])).collect();
    let repeated = values.iter().collect::<BTreeSet<_>>().len() < values.len();
    let numbered_otherwise = sample.iter().filter_map(|row| row["properties"].as_object()).flat_map(|row| row.keys())
        .any(|other| other != name && tokens(other).last().is_some_and(|word| identifier_only(std::slice::from_ref(word))));
    repeated || numbered_otherwise && values.len() < ENOUGH_TO_TELL_OBJECTS_FROM_PEOPLE
}

fn long_number(s: &str) -> bool {
    (10..=15).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
}

pub(super) fn samples(values: &[String]) -> Vec<String> {
    values.iter().filter(|v| !has_address(v) && !v.contains("://") && v.chars().count() <= 48).take(3)
        .map(|v| if long_number(v) { format!("{}…{}", &v[..3], &v[v.len()-3..]) } else { v.clone() }).collect()
}

fn label(kind: &Kind, name: &str) -> bool {
    kind.plan.iter().any(|plan| matches!(plan, Plan::Label { text, .. } if text.contains(&format!("{{{name}}}"))))
}

fn levels(rows: &[Json]) -> Vec<String> {
    fn visit(coordinates: &Json, out: &mut Vec<String>) {
        let Some(items) = coordinates.as_array() else { return };
        if items.first().is_some_and(Json::is_number) {
            if let Some(z) = items.get(2).and_then(meaning::number) {
                out.push(z.to_string());
            }
        } else {
            for part in items { visit(part, out); }
        }
    }
    let mut out = Vec::new();
    for row in rows { visit(&row["geometry"]["coordinates"], &mut out); }
    out
}

fn unit_in_values(property: &Property, values: &[String]) -> Option<Unit> {
    let mut found = None;
    for value in values {
        let raw = Json::from(value.as_str());
        let (_, word) = meaning::figures(&raw)?;
        if word.is_empty() { return None; }
        let unit = Unit::known(&word.to_ascii_lowercase()).filter(|u| u.is_called(word) && property.reads(u)).or_else(||
            units::named(word).into_iter().find(|u| u.is_called(word) && property.reads(u)))?;
        if found.as_ref().is_some_and(|other| !unit.means(other)) { return None; }
        found = Some(unit);
    }
    found
}

fn stated_reference(field: &Field) -> Option<String> {
    let codes = std::iter::once(&field.name).chain(&field.alias).chain(&field.description)
        .flat_map(|s| s.split(|c: char| !c.is_alphanumeric() && c != ':'))
        .filter(|s| s.len() >= 3 && s.chars().any(char::is_alphabetic))
        .filter_map(crate::gis::crs::height_code).collect::<BTreeSet<_>>();
    (codes.len() == 1).then(|| codes.into_iter().next().unwrap())
}

pub(super) fn code(value: &str) -> bool {
    value.len() <= 40 && value.chars().any(|c| c.is_ascii_digit())
        && value.chars().all(|c| c.is_alphanumeric() || "/-_. ".contains(c))
        && !value.contains("://")
        && !value.parse::<f64>().is_ok_and(|v| v.fract() != 0.0)
        && (value.len() < 7 || crate::things::moment::iso(value).is_none())
}

fn padded_codes(values: &[String]) -> bool {
    values.iter().any(|v| v.len() > 1 && v.starts_with('0') && v.chars().all(|c| c.is_ascii_digit()))
}

pub(super) fn measures(property: &Property, values: &[String], unit: Option<&Unit>) -> bool {
    let numbers = values.iter().filter_map(|s| meaning::figures(&Json::from(s.as_str())).map(|(n, _)| n)).collect::<Vec<_>>();
    if numbers.is_empty() || numbers.len() * 2 < values.len() { return false; }
    let Some([low, high]) = property.possible.or(property.plausible) else { return true };
    let fits = |u: &Unit| numbers.iter().any(|n| (low..=high).contains(&property.from_unit(u, *n)));
    match unit {
        Some(u) => fits(u),
        None => super::personal::units(property).iter().filter_map(|s| Unit::known(s)).any(|u| property.reads(&u) && fits(&u)),
    }
}

fn doubtful_unit(property: &Property, values: &[String], unit: &Unit) -> bool {
    let bounds = property.plausible.or(property.possible);
    let elevation = property.quantity == Some(Quantity::Elevation) && unit.to_si() < 1.;
    if bounds.is_none() && !elevation { return false; }
    let mut measured = 0;
    let mut outside = 0;
    for value in values {
        let Some((raw, _)) = meaning::figures(&Json::from(value.as_str())) else { continue };
        if raw == 0. || !raw.is_finite() { continue; }
        measured += 1;
        let converted = property.from_unit(unit, raw);
        if bounds.is_some_and(|[lo, hi]| !(lo..=hi).contains(&converted))
            || elevation && raw.abs() >= 1. && converted.abs() < 0.1 {
            outside += 1;
        }
    }
    outside * 2 > measured
}

fn verify_unit(answer: &mut AnswerChoice, name: &str, property: &Property) {
    let Some(unit) = answer.source.as_mut().and_then(|s| s.unit.take()) else { return };
    let mut q = unit_question(&format!("properties.{name}"), &answer.label, &super::personal::units(property), &answer.samples, true);
    let why = crate::lang::tr_format!("De waarden zijn ongebruikelijk in {unit}.", "The values are unusual in {unit}.");
    q.ask = format!("{why} {}", q.ask);
    q.seen.push(form::Evidence::words(why, "unit_conflict"));
    answer.then.insert(0, q);
}

pub(super) fn coordinate(words: &[String], values: &[String]) -> bool {
    let Some(axis) = words.iter().find(|w| matches!(w.as_str(), "lat" | "latitude" | "lon" | "lng" | "longitude")) else { return false };
    let limit = if axis.starts_with("lat") { 90. } else { 180. };
    values.iter().all(|v| v.parse::<f64>().is_ok_and(|n| n.abs() <= limit))
}

pub(super) fn identifier_only(words: &[String]) -> bool {
    let name = words.concat();
    let stem = name.trim_end_matches(|c: char| c.is_ascii_digit());
    matches!(stem, "id" | "gid" | "objectid" | "fid" | "oid" | "globalid" | "gmlid" | "gmlidentifier")
}

fn epoch(values: &[String]) -> Option<crate::things::moment::DateFrom> {
    use crate::things::moment::{since_1970, DateFrom};
    [DateFrom::EpochMs, DateFrom::EpochS].into_iter().find(|from| !values.is_empty() && values.iter().all(|v| {
        v.parse::<f64>().ok().and_then(|n| since_1970(n, from, false)).is_some()
    }))
}

fn counts(values: &[String]) -> bool {
    values.len() >= 3 && values.iter().all(|v| v.parse::<u32>().is_ok_and(|n| n <= 200))
        && values.iter().any(|v| matches!(v.as_str(), "0" | "1"))
}

struct Candidate {
    named: bool,
    rank: usize,
    certain: bool,
    answer: AnswerChoice,
}

impl Column<'_> {
    fn candidate(&self, kind: &Kind, name: &str, property: &Property) -> Option<Candidate> {
        let field = self.field;
        let values = &self.values;
        if values.iter().any(|v| v.contains("://") || has_address(v)) { return None; }
        let quantity = property.quantity;
        let said = propose::Said::of(field, &[]);
        let groups = property.groups(name);
        let text = property.value_type() == ValueType::Text;
        let matched = groups.iter().filter(|g| said.meets(g).iter().any(|(_, strength)| !text || *strength == 2)).count();
        let numeric = property.value_type() == ValueType::Number;
        let number = name == "number";
        let named = tokens(field.heading());
        let joined = named.join("");
        let compound = match groups.as_slice() {
            [a, b] => a.iter().any(|first| b.iter().any(|last| joined.strip_prefix(first) == Some(last.as_str()) || joined.strip_prefix(last) == Some(first.as_str()))),
            _ => false,
        };
        let full = matched == groups.len() || !text && compound;
        let short_measure = groups.first().is_some_and(|group| group.iter().any(|w| w.len() == 2 && joined.len() >= 5 && joined.ends_with(w)));
        let level_hint = quantity == Some(Quantity::Elevation) && groups.len() > 1 && (short_measure || said.suggests(&groups[0])
            || groups[1].iter().any(|direction| joined.strip_prefix(direction)
                .is_some_and(|rest| rest.len() >= 4 && "elevation".starts_with(rest))));
        let exact = joined == name.replace('_', "");
        let technical = identifier_only(&named) || coordinate(&named, values) || measured_by_the_server(field) || named.iter().any(|w| w.starts_with("zoom"))
            || number && values.iter().all(|v| v.parse::<f64>().is_ok()) && tokens(&format!("{} {}", field.name, field.alias.as_deref().unwrap_or_default())).iter().any(|w| w.starts_with("coord"));
        let date = named.iter().any(|w| matches!(w.as_str(), "date" | "datum" | "timestamp"))
            || !values.is_empty() && values.iter().all(|v| v.len() >= 8 && crate::things::moment::iso(v).is_some());
        if date && name.ends_with("_year") && !full {
            let rounded = values.iter().filter(|v| v.len() == 10 && v.ends_with("-01")).count();
            if rounded < 2 || rounded * 2 <= values.len() { return None; }
        }
        if date && !name.ends_with("_year") && !property.tells_a_date() && property.value_type() != ValueType::Date { return None; }
        let primary = matches!(&kind.section, Some(Section::Mark { level: Some(level), .. }) if level == name);
        if technical || !said.meets(&property.against).is_empty() || property.value_type() == ValueType::Table { return None; }
        if self.z && quantity != Some(Quantity::Elevation) { return None; }
        if matches!(quantity, Some(Quantity::Area | Quantity::Length)) && [&field.name, field.alias.as_ref().unwrap_or(&field.name)].iter().any(|s| {
            s.contains("()") || tokens(s).iter().any(|w| matches!(w.as_str(), "shape" | "geom" | "geometry"))
        }) { return None; }
        let unit = if numeric { propose::unit(field, property).map(|p| p.0).or_else(|| unit_in_values(property, values)) } else { None };
        if values.is_empty() {
            if !full && !level_hint || !numeric && !text && property.value_type() != ValueType::Term { return None; }
            return Some(Candidate { named: true, rank: groups.len() * 10, certain: false, answer: self.binding(kind, name, property, unit) });
        }
        let whole = matches!(groups.as_slice(), [group] if propose::in_every_language(group).any(|word| word == joined));
        let mut certain = full && (exact || whole || matched > 1 || named.len() == 1 || unit.is_some());
        let mut rank = (if compound { groups.len() } else { matched }) * 10 + usize::from(full) * 10 + usize::from(exact) * 10 + usize::from(unit.is_some());
        if self.z { rank = 0; } else if primary { rank += 1; }
        if number {
            if !values.iter().all(|v| code(v)) || named.iter().any(|w| matches!(w.as_str(), "length" | "area" | "perimeter")) { return None; }
            if values.iter().all(|v| v.chars().any(|c| c.is_alphabetic())) { rank += 4; }
            if named.iter().any(|w| w == "id") { rank = rank.saturating_sub(2); }
            if !self.unique && (!full || values.len() < 2) { return None; }
            if field.description.as_deref().is_some_and(|s| tokens(s).iter().any(|w| w == "address")) { return None; }
            rank += usize::from(self.unique) * 25;
            if values.iter().all(|v| v.chars().all(|c| c.is_ascii_digit() || c == '/')) { rank += 3; }
            if values.iter().all(|v| v.contains(['/', '-']) || long_number(v)) { rank += 8; }
            certain = full && self.unique && !values.iter().any(|v| long_number(v)) && (exact || tokens(&kind.kind).iter().any(|word| joined.contains(word)));
        } else if numeric {
            if padded_codes(values) {
                if !full && unit.is_none() { return None; }
                certain = false;
            }
            if !measures(property, values, unit.as_ref()) && !(full && unit.is_some() && measures(property, values, None)) { return None; }
            let weak = !exact && !whole && !groups.iter().flatten().any(|w| named.contains(w));
            if weak && unit.is_none() && property.possible.is_some_and(|[lo, hi]| {
                values.iter().all(|v| v.parse::<f64>().is_ok_and(|n| !(lo..=hi).contains(&n)))
            }) { return None; }
            if quantity == Some(Quantity::Area) && unit.is_none() && named.iter().any(|w| w == "size") { return None; }
            if !full && !self.z {
                if quantity == Some(Quantity::Area) && groups.len() > 1 { return None; }
                let shared_level = quantity == Some(Quantity::Elevation) && groups.len() == 2 && kind.properties.values().any(|p| {
                    p.quantity == quantity && p.words.len() == 2 && p.words[1].iter().any(|w| groups[1].contains(w))
                        && !said.meets(&p.words[1]).is_empty()
                });
                let partial = shared_level || matched > 0 && groups.last().is_some_and(|g| !said.meets(g).is_empty());
                if shared_level && matched == 0 { rank += 10; }
                let one_level = primary && kind.properties.values().filter(|p| p.quantity == quantity).count() == 1;
                let measured = unit.is_some() && (quantity == Some(Quantity::Area) || quantity == Some(Quantity::Length) && named.first().is_some_and(|w| w.len() == 1));
                let abbreviated = groups.len() == 1 && groups[0].iter().any(|w| w.len() >= 6 && joined.len() >= 6 && w.get(..6) == joined.get(..6));
                if measured && named.first().is_some_and(|w| w.len() == 1 && name.starts_with(w.as_str())) { rank += 5; }
                let count = quantity == Some(Quantity::Number) && property.unit.is_none() && !self.unique && counts(values);
                if !level_hint && !partial && !one_level && !measured && !abbreviated && !count && !(padded_codes(values) && unit.is_some()) { return None; }
                if property.end.is_some() && !level_hint || !partial && named.iter().any(|w| matches!(w.as_str(), "code" | "id" | "length")) { return None; }
            }
            if !self.z {
                rank += usize::from(self.unique) * 2 + usize::from(values.iter().any(|v| v.parse::<f64>().is_ok_and(|f| f.fract() != 0.)));
            }
            if full && property.end.is_some() && !tokens(name).last().is_some_and(|t| named.contains(t)) { rank = rank.saturating_sub(1); }
            if compound && matched < groups.len() { certain = false; }
            if certain && !exact && !compound && unit.is_none() && groups.len() > 1 && values.len() * 2 < self.counts.values().sum::<usize>() {
                let describes_measure = |word: &String| groups.iter().any(|g| g.contains(word));
                let complete = |heading: &str| tokens(heading).iter().all(describes_measure);
                if !complete(&field.name) && !field.alias.as_deref().is_some_and(complete) { certain = false; }
            }
            if quantity == Some(Quantity::Elevation) && joined.contains("depth") { certain = false; rank = rank.saturating_sub(5); }
            if !full && !level_hint && quantity == Some(Quantity::Elevation) && groups.len() > 1 && matched > 0 && !self.z
                && kind.properties.values().any(|p| p.quantity == quantity && p.end.is_some()) { return None; }
            if quantity == Some(Quantity::Area) && !property.defined.is_empty() { certain = false; }
            if self.z { certain = false; }
        } else if property.value_type() == ValueType::Term {
            let known = values.iter().filter(|v| propose::term(v, property).is_some()).count();
            let familiar = !full && values.len() <= 12 && values.iter().all(|v| property.terms.iter().any(|t| propose::words_naming(v, property, t, false).is_some()));
            if !full && !familiar { return None; }
            if known * 2 < values.len() && !familiar && may_name_people(values) && !joined.contains(&name.replace('_', "")) { return None; }
            if known == 0 && !familiar && !exact && !groups.iter().flatten().any(|w| w.len() >= 4 && joined.ends_with(w)) && !joined.contains(&name.replace('_', "")) && !groups.iter().flatten().any(|word| named.contains(word) && word.len() > 4) { return None; }
            rank += usize::from(known > 0) * 5;
            certain = full && (known > 0 || joined.contains(&name.replace('_', ""))) && values.len().saturating_sub(known) < 8;
        } else if text {
            let year = name.ends_with("_year") && values.len() > 1 && values.iter().all(|v|
                v.parse::<i32>().is_ok_and(|n| (1000..=2200).contains(&n)) || v.len() >= 8 && crate::things::moment::iso(v).is_some());
            let numbered = name == "code" && self.unique && values.iter().all(|v| code(v) && v.chars().any(char::is_alphabetic));
            if !year && property.tells_a_date() && (!full || !values.iter().all(|v| crate::things::moment::iso(v).is_some()) && epoch(values).is_none()) { return None; }
            if label(kind, name) && !exact && values.iter().all(|v| v.parse::<f64>().is_ok()) { return None; }
            if !full && !year && !numbered {
                if !label(kind, name) || !tokens(&kind.kind).iter().any(|w| named.contains(w)) || values.iter().any(|s| s.contains(char::is_whitespace) || s.chars().any(|c| c.is_ascii_digit())) { return None; }
            } else {
                certain = full && (!property.tells_a_date() || exact);
            }
        } else if property.value_type() == ValueType::Date {
            if !full || !values.iter().all(|v| crate::things::moment::iso(v).is_some()) { return None; }
        } else { return None; }
        if text && certain {
            let object = tokens(&kind.kind);
            certain = named.iter().chain(tokens(field.alias.as_deref().unwrap_or_default()).iter())
                .all(|word| object.contains(word) || groups.iter().any(|group| group.contains(word)));
        }
        let answer = self.binding(kind, name, property, unit);
        Some(Candidate { named: !self.z && (full || level_hint), rank, certain, answer })
    }

    fn binding(&self, kind: &Kind, name: &str, property: &Property, unit: Option<Unit>) -> AnswerChoice {
        let field = self.field;
        let values = &self.values;
        let quantity = property.quantity;
        let numeric = property.value_type() == ValueType::Number;
        let caption = match &field.alias {
            _ if super::city::MEASURED.contains(&field.name.as_str()) => super::personal::field_name(&field.name).to_owned(),
            Some(alias) if !alias.eq_ignore_ascii_case(&field.name) => format!("{} ({alias})", field.name),
            _ => field.name.clone(),
        };
        let mut answer = choice(if self.z { "z".into() } else { format!("field:{}", field.name) }, caption);
        answer.samples = samples(values);
        let mut source = PropertySource { from: (!self.z).then(|| field.name.clone()), geometry: self.z.then_some(Axis::Z), unit, ..Default::default() };
        if property.value_type() == ValueType::Date { source.date = Some(crate::things::moment::DateFrom::Iso); }
        if name.ends_with("_year") && values.iter().any(|v| v.len() >= 8 && crate::things::moment::iso(v).is_some()) {
            source.date = Some(crate::things::moment::DateFrom::Iso);
        } else if property.value_type() == ValueType::Text && property.tells_a_date() {
            source.date = epoch(values);
            if let Some(from) = &source.date {
                answer.samples = values.iter().take(3).filter_map(|v| crate::things::moment::since_1970(v.parse().ok()?, from, false)).collect();
            }
        }
        let claim = format!("properties.{name}");
        let title = draft::property_name(kind, name);
        if numeric {
            if quantity == Some(Quantity::Number) && property.unit.is_none() { source.unit = Some(property.own_unit().clone()); }
            if source.unit.is_none() {
                let mut units = super::personal::units(property);
                units.retain(|&symbol| {
                    let unit = Unit::of(symbol);
                    property.reads(&unit) && measures(property, values, Some(&unit))
                        && (symbol != "km" || name.contains("length"))
                });
                answer.then.push(unit_question(&claim, &answer.label, &units, &answer.samples, true));
            }
            if quantity == Some(Quantity::Elevation) {
                source.datum = stated_reference(field);
                if source.datum.is_none() { answer.then.push(super::personal::datum_question(&claim, &title)); }
            }
        }
        if property.value_type() == ValueType::Term {
            let mut codes = Vec::new();
            for v in values.iter().filter(|v| !meaning::says_unknown(v)) {
                if let Some(t) = propose::term(v, property).or_else(|| propose::term(field.labels.get(v)?, property)) {
                    source.map.insert(v.clone(), t);
                } else {
                    codes.push((v.clone(), self.counts[v]));
                }
            }
            if !codes.is_empty() {
                let mut choices: Vec<_> = property.terms.iter().map(|t| choice(t, draft::term_name(property, t))).collect();
                choices.push(choice("skip", tr("Deze waarde leeg laten", "Leave this value blank")));
                let mut q = ask(format!("{claim}.map"), format!("{title} · {} «{}»?",
                    tr("Wat betekenen de waarden in", "What do the values mean in"), field.name), choices);
                let explained: Vec<String> = codes.iter().filter_map(|(v, _)| field.labels.get(v).map(|label| format!("{v} = {}", shortened(label)))).collect();
                if !explained.is_empty() {
                    q.ask.push_str(&format!(" {}: {}.", tr("De leverancier noemt ze", "The supplier calls them"), explained.join(", ")));
                }
                q.codes = codes;
                answer.then.push(q);
            }
        }
        answer.source = Some(Box::new(source));
        if numeric && answer.source.as_ref().and_then(|s| s.unit.as_ref()).is_some_and(|u| doubtful_unit(property, values, u)) {
            verify_unit(&mut answer, name, property);
        }
        answer
    }
}

fn status_value(field: &Field, value: &str) -> Option<crate::things::record::Status> {
    propose::status(field.labels.get(value).map_or(value, String::as_str))
}

fn codes(field: &str, values: Vec<(String, usize)>, sample: &[Json]) -> Vec<(Json, usize)> {
    values.into_iter().filter_map(|(v, count)| {
        let raw = sample.iter().map(|row| &row["properties"][field]).find(|r| meaning::text(r).as_ref() == Some(&v))?;
        Some((raw.clone(), count))
    }).collect()
}

fn shortened(text: &str) -> String {
    if text.chars().count() > 48 { format!("{}…", text.chars().take(47).collect::<String>()) } else { text.to_owned() }
}

pub(super) fn explained_beside(fields: &mut [Field], sample: &[Json]) {
    const CODES: usize = 40;
    let words = |field: &Field| tokens(&field.name).into_iter().filter(|w| !matches!(w.as_str(), "code" | "cod" | "cd" | "id" | "nr" | "desc" | "description" | "omschrijving" | "oms" | "label" | "name" | "naam" | "nom" | "text" | "txt" | "value")).collect::<Vec<_>>();
    let shown = |field: &Field| {
        let all = sample.iter().filter_map(|row| meaning::text(&row["properties"][&field.name])).collect::<Vec<_>>();
        !private(field, sample) && keep_only(field, sample).is_none() && !observations(field, sample, &all, false).0.sensitive
    };
    let found: Vec<(usize, BTreeMap<String, String>)> = fields.iter().enumerate().filter(|(_, field)| field.labels.is_empty()).filter_map(|(at, field)| {
        let stem = words(field);
        let beside = fields.iter().filter(|other| other.name != field.name && !stem.is_empty() && words(other) == stem && shown(other));
        beside.filter_map(|other| {
            let mut labels = BTreeMap::<String, String>::new();
            for row in sample {
                let Some(code) = meaning::text(&row["properties"][&field.name]) else { continue };
                let label = meaning::text(&row["properties"][&other.name]).filter(|label| label.chars().any(char::is_alphabetic) && label.chars().count() > code.chars().count())?;
                if labels.insert(code, label.clone()).is_some_and(|before| before != label) { return None; }
            }
            let apart = labels.values().collect::<BTreeSet<_>>().len() == labels.len();
            (apart && (2..=CODES).contains(&labels.len())).then_some((at, labels))
        }).next()
    }).collect();
    for (at, labels) in found {
        fields[at].labels = labels;
    }
}

fn status_choice(field: &Field, values: &[(Json, usize)]) -> AnswerChoice {
    let mut rule = StatusMapping { field: field.name.clone(), map: BTreeMap::new(), optional: false };
    let mut answer = choice(format!("field:{}", field.name), &field.name);
    answer.samples = samples(&values.iter().filter_map(|(v, _)| meaning::text(v)).collect::<Vec<_>>());
    for (raw, count) in values {
        let Some(v) = meaning::text(raw) else { continue };
        if let Some(state) = status_value(field, &v) {
            rule.map.insert(v, state);
            continue;
        }
        let gone = form::tells_gone(&field.name, &v);
        if answer.then.len() >= 40 && !gone && !propose::says_gone(&v) { continue; }
        let mut choices = status_choices();
        if gone { choices.retain(|c| c.value == "gone" || c.value == "unknown"); }
        for c in &mut choices {
            if c.value == "unknown" && (gone || propose::says_gone(&v)) {
                c.label = tr("Weet ik niet, sla deze objecten over", "I don't know, skip these objects").into();
            } else if c.value != "gone" { continue; }
            c.exclude = Some(form::Filter { field: field.name.clone(), op: form::Op::NotEqual, value: Some(raw.clone()) });
        }
        let shown = match field.labels.get(&v).filter(|label| !meaning::same_text(label, &v)) {
            Some(label) => format!("{} = {}", shortened(&v), shortened(label)),
            None => shortened(&v),
        };
        answer.then.push(ask(format!("status.{v}"), format!("{} · «{shown}» ×{count} · {}", field.name, tr("Welke status betekent dit?", "Which status does this mean?")), choices));
    }
    answer.status = Some(rule);
    answer
}

fn status(fields: &[Field], available: &BTreeMap<String, form::DraftColumn>, sample: &[Json], meaning: &mut Meaning, questions: &mut Vec<Question>) {
    let mut candidates = Vec::new();
    for field in fields.iter().filter(|f| !available.get(&f.name).is_some_and(|info| info.sensitive)) {
        let words = tokens(&format!("{} {}", field.name, field.alias.as_deref().unwrap_or_default()));
        let named = words.iter().any(|w| propose::STATUS_FIELDS.contains(&w.as_str()));
        let values = draft::by_frequency(sample, &field.name, &[]);
        if values.iter().all(|(v, _)| v.contains("://") || crate::things::moment::iso(v).is_some() && v.len() >= 8) { continue; }
        let gone = values.iter().any(|(v, _)| form::tells_gone(&field.name, v) || propose::says_gone(v));
        let known = values.iter().filter(|(v, _)| status_value(field, v).is_some()).count();
        let explicit = words.iter().any(|w| w != "condition" && propose::STATUS_FIELDS.contains(&w.as_str()));
        if !(gone || explicit || known > 0 && (named || known * 2 >= values.len())) { continue; }
        let exact = propose::STATUS_FIELDS.contains(&field.name.to_lowercase().as_str());
        let score = usize::from(named) + usize::from(exact) + usize::from(gone) * 5 + usize::from(known > 0) * 2;
        candidates.push((score, field, values));
    }
    let told_by_another: Vec<String> = candidates.iter().filter(|(_, field, _)| !field.labels.is_empty() && candidates.iter().any(|(_, other, values)| {
        other.name != field.name && values.iter().all(|(value, _)| field.labels.values().any(|label| label == value))
    })).map(|(_, field, _)| field.name.clone()).collect();
    candidates.retain(|(_, field, _)| !told_by_another.contains(&field.name));
    candidates.sort_by_key(|(score, ..)| std::cmp::Reverse(*score));
    let Some((score, ..)) = candidates.first() else { return };
    let certain = *score > 0 && candidates.get(1).is_none_or(|(second, ..)| second < score);
    let mut fields = Vec::new();
    for (_, field, values) in candidates {
        let mut answer = status_choice(field, &codes(&field.name, values, sample));
        if certain && answer.then.len() < 8 {
            meaning.status = answer.status.take().map(StatusSource::Field);
            questions.extend(answer.then);
            return;
        }
        fields.push(answer);
    }
    questions.push(ask("status", tr("Welke kolom geeft de status?", "Which column gives the status?"), optional(fields)));
}

fn reference(field: &str, fields: &[Field], sample: &[Json]) -> Option<String> {
    let stem = field.split('_').next()?;
    let codes = fields.iter().filter(|f| f.name != field && f.name.split('_').next() == Some(stem))
        .flat_map(|f| sample.iter().filter_map(|row| row["properties"][&f.name].as_str()))
        .filter(|s| s.to_ascii_uppercase().contains("EPSG"))
        .map(crate::gis::crs::normalize).filter(|s| crate::gis::crs::is_vertical(s)).collect::<BTreeSet<_>>();
    (codes.len() == 1).then(|| codes.into_iter().next().unwrap())
}

fn isolated_value(numbers: &[f32], asked: &[(f32, usize)]) -> Option<(f32, String)> {
    let mut sorted = numbers.iter().copied().filter(|z| z.is_finite() && !asked.iter().any(|(v, _)| v == z)).collect::<Vec<_>>();
    sorted.sort_by(f32::total_cmp);
    for value in [*sorted.first()?, *sorted.last()?] {
        let count = sorted.iter().filter(|&&z| z == value).count();
        let rest = if value == sorted[0] { &sorted[count..] } else { &sorted[..sorted.len()-count] };
        let (lo, hi) = (*rest.first()?, *rest.last()?);
        let opposite = rest.len() >= 3 && lo > 0. && value < -5. * hi.max(1.);
        if opposite || count >= 2 && hi > lo && (value - lo).abs().min((value - hi).abs()) > 5.0 * (hi - lo) {
            let notice = crate::lang::tr_format!("{value} ×{count}. De overige waarden liggen tussen {lo} en {hi}.",
                "{value} ×{count}. The other values range from {lo} to {hi}.");
            return Some((value, notice));
        }
    }
    None
}

impl form::Form {
    pub(super) fn without_names_of_people(mut self) -> form::Form {
        let names: BTreeSet<String> = self.draft_columns.values_mut().filter(|column| column.may_name_people)
            .flat_map(|column| std::mem::take(&mut column.examples)).collect();
        if !names.is_empty() {
            self.questions.iter_mut().for_each(|question| leave_out(question, &names));
        }
        self
    }
}

fn leave_out(question: &mut Question, names: &BTreeSet<String>) {
    for choice in &mut question.choices {
        if choice.samples.iter().any(|sample| names.iter().any(|name| sample.contains(name.as_str()))) {
            choice.samples = vec![tr("de waarden kunnen namen van personen zijn; je ziet ze alleen in het venster", "the values may be names of people; they are only shown in the window").into()];
        }
        choice.then.iter_mut().for_each(|next| leave_out(next, names));
    }
}

impl form::DraftColumn {
    pub(super) fn accepts_measure(&self, field: &str, name: &str, p: &Property) -> bool {
        if !padded_codes(&self.examples) { return true; }
        let f = Field { name: field.into(), alias: self.alias.clone(), ..Default::default() };
        let said = propose::Said::of(&f, &[]);
        propose::unit(&f, p).is_some() || p.groups(name).iter().all(|g| !said.meets(g).is_empty())
    }

    pub(crate) fn selectable(&self, name: &str) -> bool {
        !self.private && !personal_details(name) && !self.alias.as_deref().is_some_and(personal_details)
    }

    fn holds_only_zeros(&self) -> bool {
        self.markers.is_empty() && self.range == Some([0., 0.])
    }

    pub(super) fn sample_range(&self) -> Option<String> {
        let [mut lo, mut hi] = self.range?;
        for &(value, _) in &self.markers {
            lo = lo.min(value);
            hi = hi.max(value);
        }
        Some(if lo == hi {
            format!("{} {}", tr("Alleen", "Only"), super::personal::number(&lo.to_string()))
        } else {
            super::personal::range(lo, hi)
        })
    }
}

fn measures_space(property: &Property) -> bool {
    matches!(property.quantity, Some(Quantity::Elevation | Quantity::Length | Quantity::Area | Quantity::Volume))
}

fn measurements(answer: &mut AnswerChoice, name: &str, property: &Property, field: &str, info: &form::DraftColumn) {
    let claim = format!("properties.{name}");
    if measures_space(property) && info.holds_only_zeros() {
        let title = crate::lang::tr_format!("Alle bekeken waarden in «{field}» zijn 0.", "All values seen in «{field}» are 0.");
        let mut q = super::personal::missing_question(&format!("{claim}.missing.0"), &title);
        q.seen.push(form::Evidence::words(format!("{} ({})", super::personal::field_name(field), tr("alleen nullen", "only zeros")), "sample"));
        answer.then.push(q);
        answer.label.push_str(&format!(" · {}", tr("alleen nullen", "only zeros")));
        return;
    }
    if let Some(range) = info.sample_range() {
        answer.label.push_str(&format!(" · {range}"));
        for q in &mut answer.then {
            q.ask.push_str(&format!(" · {range}."));
            q.seen.push(form::Evidence::words(format!("{} ({range})", super::personal::field_name(field)), "sample"));
        }
    }
    if let Some((value, notice)) = &info.isolated {
        let q = super::personal::missing_question(&format!("{claim}.missing.{value}"), &format!("«{field}» · {notice}"));
        answer.then.push(q);
    }
    for &(value, count) in &info.markers {
        let mut q = super::personal::empty_question(&format!("{claim}.missing.{value}"), field, value, count);
        q.seen.push(form::Evidence::words(format!("{field} (×{count})"), "sample"));
        if let Some([lo, hi]) = info.range {
            q.ask.push_str(&format!(" {} {}.", tr("Overige waarden:", "Other values:"), super::personal::range(lo,hi)));
        }
        answer.then.push(q);
    }
}

pub(super) fn caution() -> &'static str {
    tr("Deze tekst kan namen of telefoonnummers bevatten.", "This text may contain names or phone numbers.")
}

const FREE_TEXT_WORDS: usize = 6;
const REPEATED: usize = 3;

fn may_name_people(values: &[String]) -> bool {
    values.iter().filter(|v| sensitive_text(v)).count() * 2 > values.len()
}

fn names_a_thing(field: &Field) -> bool {
    let words = tokens(&format!("{} {}", field.name, field.alias.as_deref().unwrap_or_default()));
    words.iter().any(|word| propose::STATUS_FIELDS.contains(&word.as_str()) || matches!(word.as_str(),
        "street" | "streetname" | "road" | "roadname" | "straat" | "straatnaam" | "weg" | "strasse" | "rue" | "calle" | "via" | "rua" | "ulica"
        | "province" | "provincie" | "provincia" | "region" | "regio" | "regione" | "district" | "distrito" | "departement" | "departamento"
        | "municipality" | "municipio" | "gemeente" | "gemeinde" | "commune" | "comune" | "kommune" | "kommun" | "county" | "state" | "country"
        | "city" | "town" | "village" | "plaats" | "plaatsnaam" | "woonplaats" | "ort" | "ville" | "ciudad" | "localidad" | "locality" | "wijk" | "buurt"
        | "ward" | "subcounty" | "constituency" | "toponym" | "toponiem" | "toponyme" | "toponimo" | "suburb" | "parish" | "barrio" | "quartier" | "neighbourhood" | "neighborhood"
        | "type" | "tipo" | "typ" | "soort" | "class" | "klasse" | "classe" | "clase" | "category" | "categorie" | "categoria" | "kategorie"
        | "material" | "materiaal" | "materiau" | "species"))
}

fn measured_by_the_server(field: &Field) -> bool {
    let words = tokens(&field.name);
    let joined = words.concat();
    words.iter().any(|w| matches!(w.as_str(), "shape" | "geom" | "geometry")) && ["len", "area", "perim", "stle", "star"].iter().any(|part| joined.contains(part))
}

fn sensitive_text(value: &str) -> bool {
    let mut words = value.split_whitespace();
    let count = words.clone().count();
    count >= FREE_TEXT_WORDS || (2..=5).contains(&count) && words.all(|word| {
        matches!(word, "de" | "van" | "der" | "den" | "von" | "di" | "da" | "du")
            || word.starts_with(char::is_uppercase) && word.chars().all(|c| c.is_alphabetic() || matches!(c, '-' | '\'' | '’' | '.' | ','))
    })
}

fn house_number(word: &str) -> bool {
    let digits = word.bytes().take_while(u8::is_ascii_digit).count();
    let addition = &word[digits..];
    (1..=5).contains(&digits) && (addition.len() <= 1 && addition.bytes().all(|b| b.is_ascii_alphabetic()) || addition.starts_with(['-', '/']))
}

fn names_a_house(text: &str) -> bool {
    const WITH_THE_NUMBER_BEHIND: &[&str] = &["straat", "weg", "laan", "plein", "gracht", "kade", "steeg", "singel", "dijk", "strasse", "str", "gasse", "platz", "allee",
        "gatan", "vagen", "vej", "gade", "gata", "veien", "katu", "utca"];
    const WITH_THE_NUMBER_BEFORE: &[&str] = &["street", "st", "road", "rd", "avenue", "ave", "lane", "ln", "drive", "dr", "court", "ct", "close", "way", "boulevard", "blvd",
        "terrace", "crescent", "place", "pl"];
    const WITH_THE_NAME_BEHIND: &[&str] = &["rue", "chemin", "impasse", "avenue", "boulevard", "calle", "avenida", "carrera", "via", "viale", "piazza", "corso", "rua", "travessa", "ulica", "ul", "ulice"];
    let words: Vec<&str> = text.split(|c: char| c.is_whitespace() || c == ',').map(|word| word.trim_matches('.')).filter(|word| !word.is_empty()).collect();
    let number_at = |at: Option<usize>| at.and_then(|at| words.get(at)).is_some_and(|word| house_number(word));
    words.iter().enumerate().any(|(at, word)| {
        let word = tokens(word).concat();
        WITH_THE_NUMBER_BEHIND.iter().any(|kind| word.strip_suffix(kind).is_some_and(|name| !name.is_empty() || at > 0)) && number_at(Some(at + 1))
            || WITH_THE_NUMBER_BEFORE.contains(&word.as_str()) && (2..=at).any(|back| number_at(at.checked_sub(back)))
            || WITH_THE_NAME_BEHIND.contains(&word.as_str()) && (number_at(at.checked_sub(1)) || (at + 2..words.len()).any(|behind| number_at(Some(behind))))
    })
}

fn headed_as_address(name: &str) -> bool {
    tokens(name).iter().any(|word| ["adres", "adresse", "adressen", "address", "addresses"].iter().any(|end| word.ends_with(end))
        || matches!(word.as_str(), "addr" | "anschrift" | "direccion" | "domicilio" | "endereco" | "morada" | "indirizzo" | "adresa" | "adress" | "osoite" | "alamat"))
}

fn holds_postal_addresses(field: &Field, values: &[String]) -> bool {
    let names_a_place_with_a_number = |value: &String| {
        let words: Vec<&str> = value.split(|c: char| c.is_whitespace() || c == ',').collect();
        words.iter().any(|word| house_number(word)) && words.iter().any(|word| word.chars().filter(|c| c.is_alphabetic()).count() >= 3)
    };
    let headed = headed_as_address(&field.name) || field.alias.as_deref().is_some_and(headed_as_address);
    headed && values.iter().any(names_a_place_with_a_number) || values.iter().filter(|value| names_a_house(value)).count() * 2 > values.len()
}

fn observations(f: &Field, sample: &[Json], all: &[String], geometry: bool) -> (form::DraftColumn, Vec<String>, bool) {
    let mut seen = BTreeSet::new();
    let values: Vec<_> = all.iter().filter(|v| seen.insert(*v)).cloned().collect();
    if !geometry && holds_postal_addresses(f, &values) {
        return (form::DraftColumn { sensitive: true, text_only: true, reason: Some(caution().into()), ..Default::default() }, values, false);
    }
    if !geometry && may_name_people(&values) && values.len() * REPEATED > all.len() && !names_a_thing(f) {
        let free_text = values.iter().any(|v| v.split_whitespace().count() >= FREE_TEXT_WORDS);
        let reason = if free_text { caution() } else { tr("verborgen: de waarden lijken op namen van personen", "hidden: the values look like names of people") };
        return (form::DraftColumn { sensitive: true, text_only: true, reason: Some(reason.into()), ..Default::default() }, values, false);
    }
    let numbers = all.iter().filter_map(|v| meaning::figures(&Json::from(v.as_str())).map(|(z, _)| z as f32)).filter(|n| n.is_finite()).collect::<Vec<_>>();
    let markers = crate::gis::terrain::likely_empty(&numbers);
    let range = numbers.iter().copied().filter(|z| !markers.iter().any(|(v, _)| v == z)).fold(None::<[f32; 2]>, |bounds, z| match bounds {
        None => Some([z, z]),
        Some([lo, hi]) => Some([lo.min(z), hi.max(z)]),
    });
    let isolated = isolated_value(&numbers, &markers);
    let codes = if !geometry && values.len() <= 40 && values.iter().all(|v| v.chars().count() <= 48 && !has_address(v) && !v.contains("://") && !long_number(v)) {
        codes(&f.name, draft::counted(sample, &f.name, &[]), sample)
    } else { Vec::new() };
    let labels = values.iter().filter_map(|v| Some((v.clone(), f.labels.get(v)?.clone()))).collect();
    let empty = values.iter().all(|v| meaning::says_unknown(v));
    let zero = !numbers.is_empty() && numbers.len() == all.len() && numbers.iter().all(|n| *n == 0.0);
    let constant = range.is_some_and(|[lo, hi]| lo == hi);
    let info = form::DraftColumn {
        number: None, alias: f.alias.clone(), private: false, multiple: false, sensitive: false, text_only: false, examples: samples(&values),
        may_name_people: !geometry && may_name_people(&values) && !names_a_thing(f), codes, labels, markers, range, isolated,
        reason: if zero && !geometry { Some(tr("alleen nullen", "only zeros").into()) } else { empty.then(|| tr("geen waarden", "no values").to_string()) },
    };
    (info, values, constant)
}

fn sensitive_heading(name: &str) -> bool {
    let words = tokens(name);
    if matches!(words.concat().as_str(), "fullname" | "nomcomplet" | "nombrecompleto" | "nomecompleto" | "volledigenaam" | "projectmanager") {
        return true;
    }
    if let [.., action, agent] = words.as_slice() {
        let verb = match agent.as_str() {
            "by" | "door" => true,
            "par" => action.len() > 4 && action.ends_with('e'),
            "por" => action.ends_with("ado") || action.ends_with("ido"),
            "von" | "durch" => action.len() > 4 && action.ends_with(['t', 'n']),
            "av" | "af" => action.len() > 6 && (action.ends_with("et") || action.ends_with("ert")),
            _ => false,
        };
        if verb { return true; }
    }
    words.iter().any(|word| matches!(word.trim_end_matches(|c: char| c.is_ascii_digit()),
        "uitvoerder" | "monteur" | "boormeester" | "waarnemer" | "technician" | "foreman" | "engineer" | "supervisor" | "melder" |
        "geologist" | "geoloog" | "geologue" | "geologe" | "geologo" | "driller" | "boorder" | "autor" | "autore" |
        "responsible" | "responsable" | "responsabile" | "responsavel" | "verantwoordelijke" | "encargado" | "operator" | "opmaker" | "tekenaar" |
        "contractor" | "aannemer" | "contratista" | "auftragnehmer" | "obs" |
        "commentaar" | "notitie" | "notities" | "bijzonderheden" | "memo" | "anmerkung" | "anmerkungen" | "observations" |
        "opmerking" | "opmerkingen" | "toelichting" | "remark" | "remarks" | "comment" | "comments" | "note" | "notes" |
        "bemerkung" | "bemerkungen" | "commentaire" | "commentaires" | "observacion" | "observaciones" | "observacoes"))
}

pub(super) fn keep_only(field: &Field, sample: &[Json]) -> Option<form::DraftColumn> {
    let values = sample.iter().map(|row| &row["properties"][&field.name]);
    let caution = sensitive_heading(&field.name) || field.alias.as_deref().is_some_and(sensitive_heading);
    if caution && values.clone().any(|v| !v.is_null()) {
        return Some(form::DraftColumn { sensitive: true, ..Default::default() });
    }
    let multiple = values.filter_map(Json::as_array).find(|v| !v.is_empty())?;
    if multiple.iter().filter_map(Json::as_str).any(|text| sensitive_text(text) || names_a_house(text)) {
        return Some(form::DraftColumn { multiple: true, sensitive: true, ..Default::default() });
    }
    let examples = samples(&multiple.iter().filter_map(meaning::text).collect::<Vec<_>>());
    Some(form::DraftColumn {
        multiple: true, examples,
        reason: Some(tr("meerdere waarden per object, alleen als bronkolom bewaren", "multiple values per object, keep as a source column only").into()),
        ..Default::default()
    })
}

pub(super) fn read_selected(form: &mut form::Form, field: &str, as_status: bool) -> Result<(), String> {
    let Some(area) = &form.draft_sample else { return Ok(()) };
    let (column, mut sample) = super::forms::column_sample(form, area, field)?;
    if private(&column, &sample) { return Err(super::personal::private_column(field)); }
    people::hide(&mut sample);
    let number = form.draft_columns.get(field).and_then(|c| c.number);
    if let Some(mut info) = keep_only(&column, &sample) {
        info.number = number;
        form.draft_columns.insert(field.to_owned(), info);
        return Ok(());
    }
    let all = sample.iter().filter_map(|row| meaning::text(&row["properties"][field])).collect::<Vec<_>>();
    if all.is_empty() {
        return Err(crate::lang::tr_format!("Geen waarden in «{field}». Kies een andere kolom of maak het formulier opnieuw.",
            "No values in «{field}». Choose another column or draft the form again."));
    }
    let (mut info, _, _) = observations(&column, &sample, &all, false);
    info.number = number;
    if as_status && info.codes.is_empty() {
        let mut values = draft::by_frequency(&sample, field, &[]);
        values.retain(|(v, _)| !v.contains("://") && !long_number(v));
        info.codes = codes(field, values, &sample);
    }
    form.draft_columns.insert(field.to_owned(), info);
    Ok(())
}

pub(super) fn typed(form: &form::Form, claim: &str, field: &str) -> Option<AnswerChoice> {
    let info = form.draft_columns.get(field).filter(|c| c.selectable(field) && !c.multiple && !c.sensitive)?;
    let f = Field { name: field.into(), alias: info.alias.clone(), labels: info.labels.clone(), ..Field::default() };
    if claim == "status" { return (!info.codes.is_empty()).then(|| status_choice(&f, &info.codes)); }
    let kind = form.kinds.get(form.meaning.as_ref()?.kind.as_deref()?)?;
    let name = claim.strip_prefix("properties.")?;
    let property = kind.property(name)?;
    if property.value_type() == ValueType::Table || !property.sum_of.is_empty() { return None; }
    if property.value_type() == ValueType::Number && !info.accepts_measure(field, name, property) { return None; }
    let counts = info.codes.iter().filter_map(|(v, n)| Some((meaning::text(v)?, *n))).collect();
    let values = if info.codes.is_empty() && property.value_type() == ValueType::Number {
        info.examples.clone()
    } else { info.codes.iter().filter_map(|(v, _)| meaning::text(v)).collect() };
    let column = Column { field: &f, counts, unique: false, values, z: false };
    let unit = if property.quantity.is_some() { propose::unit(&f, property).map(|p| p.0) } else { None };
    let mut answer = column.binding(kind, name, property, unit);
    if property.value_type() == ValueType::Number { measurements(&mut answer, name, property, field, info); }
    Some(answer)
}

type Limits = BTreeMap<String, Option<f64>>;

pub(super) fn missing_parts(form: &mut form::Form, sample: &[Json]) {
    let Some(m) = &form.meaning else { return };
    let Some(kind) = m.kind.as_deref().and_then(|id| form.kinds.get(id)) else { return };
    if !kind.properties.values().any(|p| !p.sum_of.is_empty()) { return; }
    let mut fields = BTreeMap::<&str, BTreeSet<&str>>::new();
    for (name, source) in &m.properties {
        if let Some(field) = &source.from { fields.entry(name).or_default().insert(field); }
    }
    for q in &form.questions {
        for c in &q.choices {
            let Some(field) = c.source.as_ref().and_then(|s| s.from.as_deref()) else { continue };
            if let Some(name) = q.claim.strip_prefix("properties.").or_else(|| c.value.strip_prefix("property:")) {
                fields.entry(name).or_default().insert(field);
            }
        }
    }
    let single = |name: &str| fields.get(name).filter(|f| f.len() == 1)?.first().copied();
    let used = super::personal::offered(form);
    let mut proposals = Vec::new();
    for (sum, p) in &kind.properties {
        let [a, b] = p.sum_of.as_slice() else { continue };
        let Some(total) = single(sum) else { continue };
        let (part, missing) = match (single(a), single(b)) {
            (Some(field), None) => (field, b),
            (None, Some(field)) => (field, a),
            _ => continue,
        };
        if fields.contains_key(missing.as_str()) || m.properties.contains_key(missing) { continue; }
        let claim = format!("properties.{missing}");
        let mut choices = Vec::new();
        for (field, info) in &form.draft_columns {
            if used.contains(field) || info.range.is_none() || info.reason.is_some() || info.sensitive || !info.selectable(field) { continue; }
            let mut distinct = BTreeSet::new();
            let fits = sample.iter().all(|row| {
                let number = |name: &str| meaning::bare_number(&row["properties"][name]).filter(|n| *n != 0.);
                let (Some(x), Some(y), Some(z)) = (number(total), number(part), number(field)) else { return true };
                distinct.insert(z.to_bits());
                (x - y - z).abs() <= 1e-6 * x.abs().max(1.)
            });
            if !fits || distinct.len() < 3 { continue; }
            if let Some(mut c) = typed(form, &claim, field) {
                c.samples = info.examples.clone();
                choices.push(c);
            }
        }
        if choices.is_empty() || proposals.iter().any(|q: &Question| q.claim == claim) { continue; }
        let title = draft::property_name(kind, missing);
        let text = crate::lang::tr_format!("Welke kolom geeft «{title}»? De waarden komen overeen met «{total}» min «{part}».",
            "Which column gives «{title}»? The values match «{total}» minus «{part}».");
        proposals.push(ask(claim, text, optional(choices)));
    }
    form.questions.extend(proposals);
}

pub(super) fn intervals(codes: &[(Json, usize)]) -> Option<([Limits; 2], Option<Unit>)> {
    let mut units = BTreeSet::new();
    let mut lower = Limits::new();
    let mut upper = Limits::new();
    for (raw, _) in codes {
        let text = raw.as_str()?.trim();
        let normal = text.to_lowercase().replace(['–', '—'], "-");
        let mut number = |s: &str, last: bool| {
            let raw = Json::from(s.trim());
            let (n, suffix) = meaning::figures(&raw)?;
            let unit = suffix.trim_end_matches('.');
            if last || !unit.is_empty() { units.insert(if unit == "mts" { "m".into() } else { unit.to_owned() }); }
            Some(n)
        };
        let (lo, hi) = if let Some(end) = ["<", "under ", "less than ", "menos de ", "tot "].iter().find_map(|&p| normal.strip_prefix(p)) {
            (None, Some(number(end, true)?))
        } else if let Some(start) = [">", "over ", "more than ", "más de ", "mas de ", "vanaf "].iter().find_map(|&p| normal.strip_prefix(p)) {
            (Some(number(start, true)?), None)
        } else {
            let (a, b) = [" to ", " a ", " tot ", "-"].iter().find_map(|&p| normal.split_once(p))?;
            let (a, b) = (number(a, false)?, number(b, true)?);
            if a >= b { return None; }
            (Some(a), Some(b))
        };
        lower.insert(text.into(), lo);
        upper.insert(text.into(), hi);
    }
    let unit = if units.len() == 1 { Unit::known(units.first()?) } else { None };
    (!lower.is_empty()).then_some(([lower, upper], unit))
}

pub(super) fn set_limits(meaning: &mut Meaning, name: &str, source: &PropertySource, bounds: [Limits; 2]) -> bool {
    if ["least", "most"].iter().any(|end| meaning.properties.contains_key(&format!("{name}_{end}"))) { return false; }
    for (end, classes) in ["least", "most"].into_iter().zip(bounds) {
        if classes.values().any(Option::is_some) {
            meaning.properties.insert(format!("{name}_{end}"), PropertySource { classes, ..source.clone() });
        }
    }
    true
}

fn joined_names(answer: &AnswerChoice, fields: &[Field], sample: &[Json]) -> Vec<Candidate> {
    let mut joined = Vec::new();
    let Some(last) = answer.source.as_ref().and_then(|s| s.from.as_ref()) else { return joined };
    let simple = |field: &str| !field.contains(['{', '}', '[', ']', ':']);
    let word = |value: &str| value.len() > 1 && value.chars().all(|c| c.is_alphabetic() || c == '-');
    if !simple(last) || !answer.samples.iter().any(|v| word(v) && v.starts_with(char::is_lowercase)) { return joined; }
    for field in fields {
        let first = &field.name;
        if first == last || !simple(first) { continue; }
        let pairs = sample.iter().filter_map(|row| {
            let p = &row["properties"];
            Some((meaning::text(&p[first])?, meaning::text(&p[last])?))
        }).collect::<Vec<_>>();
        let matches = pairs.iter().filter(|(a, b)| word(a) && word(b) && a.starts_with(char::is_uppercase) && b.starts_with(char::is_lowercase)).collect::<Vec<_>>();
        if matches.len() * 2 < pairs.len() || matches.iter().map(|(a, _)| a).collect::<BTreeSet<_>>().len() < 2 { continue; }
        let names = matches.iter().map(|(a, b)| format!("{a} {b}")).collect::<BTreeSet<_>>();
        let mut option = choice(format!("join:{first}+{last}"), format!("{first} + {last}"));
        option.samples = samples(&names.into_iter().take(3).collect::<Vec<_>>());
        option.source = Some(Box::new(PropertySource { template: Some(format!("[{{{first}}} ]{{{last}}}")), ..Default::default() }));
        joined.push(Candidate { named: false, certain: false, rank: 0, answer: option });
    }
    joined
}

pub(super) fn propose(kind: &Kind, fields: &[Field], sample: &[Json], city: Option<&super::city::Measurements>, meaning: &mut Meaning, questions: &mut Vec<Question>) -> BTreeMap<String, form::DraftColumn> {
    let mut available = BTreeMap::new();
    let mut by_property = BTreeMap::<String, Vec<Candidate>>::new();
    let z = Field { name: tr("Z-coördinaat", "Z coordinate").into(), ..Field::default() };
    let coordinates = levels(sample);
    let include_z = !coordinates.is_empty() && matches!(kind.shape, Shape::Point | Shape::Line);
    let columns = fields.iter().map(|f| {
        let all = sample.iter().filter_map(|row| meaning::text(&row["properties"][&f.name])).collect();
        (f, all, false)
    });
    for (f, all, geometry) in columns.chain(include_z.then_some((&z, coordinates, true))) {
        let (info, values, constant) = observations(f, sample, &all, geometry);
        let info = available.entry(f.name.clone()).or_insert(info);
        if values.is_empty() {
            let n = sample.len();
            info.reason = Some(crate::lang::tr_format!("geen waarde in de eerste {n} rijen", "no value seen in the first {n} rows"));
        } else if info.reason.is_some() && !info.sensitive && !info.holds_only_zeros() { continue; }
        let only_zeros = !geometry && info.reason.is_some() && info.holds_only_zeros();
        let ranges = !geometry && !info.codes.is_empty() && values.iter().any(|v| v.contains(char::is_whitespace) || v.starts_with(['<', '>']));
        if let Some((bounds, stated)) = ranges.then(|| intervals(&info.codes)).flatten() {
            info.reason = Some(tr("bereiken", "ranges").into());
            let mut choices = Vec::new();
            let mut named = Vec::new();
            for (name, p) in &kind.properties {
                if !kind.properties.contains_key(&format!("{name}_least")) || !kind.properties.contains_key(&format!("{name}_most")) { continue; }
                let unit = stated.as_ref().filter(|unit| p.reads(unit) && propose::unit(f, p).is_none_or(|(u, _)| unit.means(&u)));
                if let Some(unit) = unit {
                    let said = propose::Said::of(f, &[]);
                    if p.groups(name).iter().all(|group| !said.meets(group).is_empty()) {
                        named.push((name, PropertySource { from: Some(f.name.clone()), unit: Some(unit.clone()), ..Default::default() }));
                    }
                }
                for unit in unit.map_or_else(|| super::personal::units(p), |u| vec![u.text()]) {
                    let mut option = choice(format!("bounds:{name}:{unit}"), format!("{} · {unit}", draft::property_name(kind, name)));
                    option.samples = samples(&values);
                    option.source = Some(Box::new(PropertySource { from: Some(f.name.clone()), unit: Unit::known(unit), ..Default::default() }));
                    choices.push(option);
                }
            }
            if let [(name, source)] = named.as_slice() {
                if set_limits(meaning, name, source, bounds) { continue; }
            }
            if !choices.is_empty() {
                questions.push(ask(format!("bounds.{}", f.name), format!("{} «{}»?", tr("Onder- en bovengrens uit", "Read lower and upper limits from"), f.name), optional(choices)));
            }
            continue;
        }
        if values.iter().any(|v| v.split([',', ';']).count() >= 3 && v.split([',', ';']).all(|n| n.trim().parse::<f64>().is_ok())) {
            info.reason = Some(tr("lijst met waarden", "list of values").into());
            continue;
        }
        let mut counts = BTreeMap::new();
        for value in &all { *counts.entry(value.clone()).or_default() += 1; }
        let column = Column { field: f, counts, unique: values.len() == sample.len(), values, z: geometry };
        let mut matches: Vec<_> = kind.properties.iter().filter_map(|(name, property)| Some((name, column.candidate(kind, name, property)?))).collect();
        if padded_codes(&column.values) {
            info.range = None;
            info.markers.clear();
            info.isolated = None;
        }
        if column.values.is_empty() {
            for (_, c) in &mut matches {
                c.answer.samples = info.reason.iter().cloned().collect();
            }
        }
        if info.sensitive {
            matches.retain(|(name, c)| c.named && kind.property(name).is_some_and(|p| p.value_type() == ValueType::Text));
            for (_, c) in &mut matches {
                c.certain = false;
                c.answer.samples = vec![info.reason.clone().unwrap_or_else(|| caution().into())];
            }
        } else if may_name_people(&column.values) {
            for (_, c) in matches.iter_mut().filter(|(name, _)| kind.property(name).is_some_and(|p| p.value_type() == ValueType::Text)) {
                c.certain = false;
            }
        }
        if column.values.len() == 1 && all.len() > 1 {
            matches.retain(|(name, _)| !label(kind, name) || !fields.iter().any(|other| other.name.eq_ignore_ascii_case(name) && other.name != f.name));
        }
        let Some(best) = matches.iter().map(|(_, c)| (c.named, c.rank)).max() else { continue };
        matches.retain(|(_, c)| (c.named, c.rank) == best);
        if only_zeros && !matches!(matches.as_slice(), [(name, c)] if c.named && kind.property(name).is_some_and(measures_space)) { continue; }
        for (name, c) in &mut matches {
            if kind.property(name).is_some_and(|p| p.value_type() == ValueType::Text) && all.len() > 1 && column.values.len() == 1 {
                c.certain = false;
            }
            if let Some(property) = kind.property(name).filter(|p| p.value_type() == ValueType::Number) {
                if let Some(unit) = city.and_then(|c| c.unit(&f.name)).filter(|u| property.reads(u)) {
                    c.answer.source.as_mut().unwrap().unit = Some(unit);
                    c.answer.then.retain(|q| !q.claim.ends_with(".unit"));
                }
                if property.quantity == Some(Quantity::Elevation) {
                    let datum = city.filter(|_| super::city::measurement(&f.name).is_some()).and_then(|c| c.datum.as_deref()).and_then(crate::gis::files::height_code);
                    if let Some(code) = datum.or_else(|| reference(&f.name, fields, sample)) {
                        c.answer.source.as_mut().unwrap().datum = Some(code);
                        c.answer.then.retain(|q| !q.claim.ends_with(".datum"));
                    }
                }
                measurements(&mut c.answer, name, property, &f.name, info);
                if constant && (all.len() > 1 || property.quantity == Some(Quantity::Elevation)) {
                    c.certain = false;
                }
                if all.len() > 1 && column.values.len() == 1 {
                    c.answer.samples = vec![format!("{} ×{}", column.values[0], all.len())];
                }
            }
        }
        if matches.len() == 1 {
            let (name, candidate) = matches.remove(0);
            by_property.entry(name.clone()).or_default().push(candidate);
        } else {
            let numeric = matches.iter().any(|(name, _)| kind.property(name).is_some_and(|p| p.value_type() == ValueType::Number));
            let choices: Vec<_> = matches.into_iter().map(|(name, mut c)| {
                c.answer.value = format!("property:{name}");
                c.answer.label = match name.as_str() {
                    "invert_downstream" => tr("Waar het water naartoe stroomt", "The end the water flows to").into(),
                    "invert_upstream" => tr("Waar het water vandaan komt", "The end the water flows from").into(),
                    "invert_start" => tr("Het begin van de getekende lijn", "The start of the line as drawn").into(),
                    "invert_end" => tr("Het einde van de getekende lijn", "The end of the line as drawn").into(),
                    "eaves_height" => tr("Hoogte tot de dakgoot", "Height to the eaves").into(),
                    "roof_height" => tr("Hoogte tot de bovenkant van het dak", "Height to the top of the roof").into(),
                    _ => draft::property_name(kind, name),
                };
                c.answer
            }).collect();
            let endpoints = choices.iter().any(|c: &AnswerChoice| c.value.strip_prefix("property:").is_some_and(|name| kind.end_of(name).is_some()));
            let id = if geometry { "geometry.z".to_owned() } else { format!("column.{}", f.name) };
            let field = &f.name;
            let mut text = tr("Wat geeft «{}» aan?", "What does «{}» represent?").replace("{}", field);
            if endpoints {
                text.push_str(tr(" Bovenstrooms en benedenstrooms volgen de stroomrichting, begin en eind de volgorde van de lijnpunten.",
                    "Upstream and downstream follow the flow of water, while start and end follow the order of the points on the line."));
            }
            if let Some(range) = info.sample_range().filter(|_| numeric) { text.push_str(&format!(" {range}.")); }
            questions.push(ask(id, text, optional(choices)));
        }
    }
    let elevation = |name: &str| kind.property(name).is_some_and(|p| p.quantity == Some(Quantity::Elevation));
    let range = |c: &Candidate| {
        let source = c.answer.source.as_ref()?;
        let raw = available.get(source.from.as_ref()?)?.range?;
        Some(raw.map(|v| v * source.unit.as_ref().map_or(1., Unit::to_si) as f32))
    };
    let levels: Vec<_> = by_property.iter().filter(|(name, _)| elevation(name))
        .flat_map(|(_, fields)| fields.iter().filter(|c| c.named).filter_map(range))
        .filter(|[lo, hi]| lo != hi).collect();
    for (name, mut candidates) in by_property {
        if candidates.iter().filter_map(range).any(|bounds| bounds != [0., 0.]) { candidates.retain(|c| range(c) != Some([0., 0.])); }
        if elevation(&name) {
            for c in &mut candidates {
                let Some([lo, hi]) = range(c) else { continue };
                let distant = levels.iter().filter(|&&[a, b]| (lo - b).max(a - hi) > 5.0 * (hi - lo).max(b - a).max(1.0)).count();
                if distant > 0 && distant * 2 >= levels.len() {
                    c.certain = false;
                    c.answer.label.push_str(tr(" · wijkt sterk af van de andere peilen", " · far from the other levels"));
                    if let Some(property) = kind.property(&name) { verify_unit(&mut c.answer, &name, property); }
                }
            }
        }
        candidates.sort_by_key(|c| std::cmp::Reverse(c.rank));
        if label(kind, &name) && kind.property(&name).is_some_and(|p| p.value_type() == ValueType::Text) && name != "number" {
            let joined = candidates.iter().flat_map(|c| joined_names(&c.answer, fields, sample)).collect::<Vec<_>>();
            candidates.extend(joined);
        }
        if candidates.len() == 1 && candidates[0].certain && !matches!(name.as_str(), "owner" | "manager") {
            let mut answer = candidates.remove(0).answer;
            meaning.properties.insert(name, *answer.source.take().unwrap());
            questions.extend(answer.then);
        } else {
            let title = draft::property_name(kind, &name);
            let mut choices = optional(candidates.into_iter().map(|c| c.answer).collect());
            if name == "number" {
                choices.last_mut().unwrap().label = tr("Geen van deze, laat het nummer leeg", "None of these, leave the number blank").into();
            }
            let prompt = match name.as_str() {
                "cover_level" => tr("Welke kolom is de dekselhoogte?", "Which column gives the cover level?").to_owned(),
                _ => tr("Welke kolom geeft de waarde voor ‘{}’?", "Which column gives the value for “{}”?").replace("{}", &title.to_lowercase()),
            };
            questions.push(ask(format!("properties.{name}"), prompt, choices));
        }
    }
    remove_assigned(questions, meaning);
    status(fields, &available, sample, meaning, questions);
    available.remove(&z.name);
    available
}

pub(super) fn remove_assigned(questions: &mut Vec<Question>, meaning: &Meaning) {
    questions.retain_mut(|other| {
        if other.choices.iter().all(|c| c.source.is_none()) { return true; }
        other.choices.retain(|c| {
            let name = other.claim.strip_prefix("properties.").or_else(|| c.value.strip_prefix("property:"));
            !name.is_some_and(|n| meaning.properties.contains_key(n))
        });
        other.choices.iter().any(|c| c.source.is_some())
    });
}
