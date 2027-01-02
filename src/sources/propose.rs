use std::collections::BTreeMap;

use serde_json::Value as Json;

use crate::lang::tr;
use crate::sources::fetch::Field;
use crate::things::record::Status;
use crate::sources::meaning;
use crate::things::kinds::{tokens, Kind, Property};
use crate::things::units::{self, Unit};

pub(super) struct Said {
    parts: Vec<String>,
    joined: String,
}

const IN_MORE_LANGUAGES: &[(&str, &[&str])] = &[
    ("area", &["povrsina", "powierzchnia", "vymera", "terulet", "suprafata", "yuzolcumu", "dientich", "luas", "areal", "pintaala", "площадь"]),
    ("width", &["sirina", "szerokosc", "sirka", "szelesseg", "latime", "genislik", "chieurong", "lebar", "bredd", "bredde", "leveys", "ширина"]),
    ("height", &["visina", "wysokosc", "vyska", "magassag", "inaltime", "yukseklik", "chieucao", "tinggi", "hojd", "hojde", "hoyde", "korkeus", "высота"]),
    ("depth", &["dubina", "glebokosc", "hloubka", "hlbka", "melyseg", "adancime", "derinlik", "dosau", "kedalaman", "djup", "dybde", "syvyys", "глубина"]),
    ("diameter", &["promjer", "srednica", "prumer", "priemer", "atmero", "diametru", "duongkinh", "halkaisija", "диаметр"]),
    ("name", &["naziv", "nazwa", "nazev", "nazov", "denumire", "tenduong", "nama", "namn", "navn", "nimi", "название", "наименование"]),
];

const MATERIALS_IN_MORE_WORDS: &[(&str, &[&str])] = &[
    ("concrete", &["béton non armé", "non-reinforced concrete"]),
    ("reinforced_concrete", &["Stahlbeton", "béton armé"]),
    ("vitrified_clay", &["stoneware", "Steinzeug", "grès"]),
    ("pvc", &["UPVC", "polyvinyl chloride", "polyvinylchloride", "Polyvinylchlorid", "polychlorure de vinyle"]),
    ("pe", &["polyethylene", "polyethyleen", "polyetheen", "Polyethylen", "Hartpolyethylen", "HDPE", "MDPE", "LDPE", "PEHD", "PEBD"]),
    ("pp", &["polypropylene", "polypropyleen", "polypropeen", "Polypropylen"]),
    ("grp", &["glass reinforced plastic", "fibreglass", "fiberglass", "glasvezelversterkt", "GFK", "glasfaserverstärkt", "PRV", "fibre de verre"]),
    ("cast_iron", &["Guss", "Grauguss", "fonte"]),
    ("ductile_iron", &["duktil Guss", "Sphäroguss", "fonte ductile"]),
    ("steel", &["Stahl", "Edelstahl", "acier"]),
    ("asbestos_cement", &["asbest cement", "Asbestzement", "amiante-ciment"]),
    ("resin_aggregate", &["polymer concrete", "polyester resin concrete", "Polymerbeton", "béton polymère"]),
    ("masonry", &["brick", "baksteen", "Mauerwerk", "maçonné", "brique"]),
];

pub(super) fn in_every_language(group: &[String]) -> impl Iterator<Item = String> + '_ {
    let more = IN_MORE_LANGUAGES.iter().filter(|(word, _)| group.iter().any(|s| s == word)).flat_map(|(_, words)| words.iter().map(|word| word.to_string()));
    group.iter().cloned().chain(more)
}

impl Said {
    pub(super) fn of(field: &Field, shared: &[String]) -> Said {
        let parts: Vec<String> = tokens(&format!("{} {}", field.heading(), field.alias.clone().unwrap_or_default())).into_iter().filter(|t| !shared.contains(t)).collect();
        let joined = parts.join("");
        Said { parts, joined }
    }

    pub(super) fn suggests(&self, group: &[String]) -> bool {
        !self.meets(group).is_empty() || group.iter().filter(|w| w.len() >= 5).any(|word| {
            self.parts.iter().any(|part| {
                word.get(..4).is_some_and(|stem| part.starts_with(stem))
                    || (4..=6).contains(&part.len()) && word.get(..3).is_some_and(|abbr| part.ends_with(abbr))
            })
        })
    }

    pub(super) fn meets(&self, group: &[String]) -> Vec<(String, u32)> {
        let found: Vec<(String, u32)> = in_every_language(group).filter_map(|s| {
            if self.parts.contains(&s) {
                Some((s, 2))
            } else if s.chars().count() >= 4 && self.joined.contains(s.as_str()) {
                Some((s, 1))
            } else {
                None
            }
        }).collect();
        found.iter().filter(|(s, _)| !found.iter().any(|(o, _)| o != s && o.contains(s.as_str()))).cloned().collect()
    }
}

fn score(own: &[Vec<String>], others: &[Vec<Vec<String>>], against: &[String], said: &Said) -> (u32, Vec<String>) {
    let heads: Vec<&String> = own.iter().filter_map(|g| g.first()).collect();
    let rival = others.iter().any(|other| {
        let theirs: Vec<&Vec<String>> = other.iter().filter(|g| g.first().is_some_and(|h| !heads.contains(&h))).collect();
        !theirs.is_empty() && theirs.iter().all(|g| !said.meets(g).is_empty())
    });
    if rival || !said.meets(against).is_empty() {
        return (0, Vec::new());
    }
    let mut total: u32 = 0;
    let mut why = Vec::new();
    for group in own {
        let kept = said.meets(group);
        if kept.is_empty() {
            return (0, Vec::new());
        }
        for (s, points) in kept {
            total += points;
            why.push(s);
        }
    }
    (total, why)
}

fn at_home_elsewhere(other: &[Vec<String>], own: &[Vec<String>], field: &Field, fields: &[Field], shared: &[String]) -> bool {
    let shares_a_word = other.iter().flatten().any(|word| own.iter().flatten().any(|o| o == word));
    let fits = |field: &Field| score(other, &[], &[], &Said::of(field, shared)).0;
    let here = fits(field);
    !shares_a_word && fields.iter().any(|f| f.name != field.name && fits(f) > here)
}

fn property_score(kind: &Kind, name: &str, field: &Field, fields: &[Field], shared: &[String]) -> (u32, Vec<String>) {
    let Some(property) = kind.property(name) else { return (0, Vec::new()) };
    let own = property.groups(name);
    let said = Said::of(field, shared);
    if property.quantity.is_some() && ["source", "quelle", "bron", "code", "herkunft", "origine"].iter().any(|key| said.joined.contains(key)) {
        return (0, Vec::new());
    }
    let others: Vec<Vec<Vec<String>>> = kind.properties.iter().filter(|(n, _)| n.as_str() != name).map(|(n, p)| p.groups(n))
        .filter(|other| !at_home_elsewhere(other, &own, field, fields, shared)).collect();
    score(&own, &others, &property.against, &said)
}

fn shared_words(fields: &[Field]) -> Vec<String> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for field in fields {
        let mut own = tokens(&field.name);
        own.sort();
        own.dedup();
        for token in own {
            *counts.entry(token).or_default() += 1;
        }
    }
    counts.into_iter().filter(|(_, n)| *n >= 3 && *n * 5 >= fields.len() * 2).map(|(t, _)| t).collect()
}

fn whose(field: &Field, words: &[String]) -> &'static str {
    let name = tokens(&field.name).join("");
    match words.iter().filter(|w| name.contains(w.as_str())).count() {
        n if n == words.len() => tr("de veldnaam bevat", "the field name contains"),
        0 => tr("het label van de leverancier bevat", "the supplier's label contains"),
        _ => tr("de veldnaam en het label bevatten", "the field name and label contain"),
    }
}

fn best(ranked: &mut Vec<(u32, usize, &Field, Vec<String>)>) -> Option<Proposal> {
    ranked.retain(|(s, ..)| *s > 0);
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let best = ranked.first()?;
    if ranked.get(1).is_some_and(|second| second.0 == best.0) {
        return None;
    }
    Some(Proposal {
        field: best.2.name.clone(),
        why: format!("{} «{}»", whose(best.2, &best.3), best.3.join("», «")),
    })
}

pub struct Proposal {
    pub field: String,
    pub why: String,
}

fn ranked<'a>(kind: &Kind, property: &str, number: bool, fields: &'a [Field], taken: &[&str]) -> Vec<(u32, usize, &'a Field, Vec<String>)> {
    let shared = shared_words(fields);
    fields.iter()
        .filter(|f| !taken.contains(&f.name.as_str()))
        .filter(|f| !number || f.number || f.values.is_empty())
        .map(|f| {
            let (s, why) = property_score(kind, property, f, fields, &shared);
            (s, f.name.len(), f, why)
        })
        .collect()
}

pub fn field(kind: &Kind, property: &str, number: bool, fields: &[Field], taken: &[&str]) -> Option<Proposal> {
    best(&mut ranked(kind, property, number, fields, taken))
}

pub fn tied(kind: &Kind, property: &str, number: bool, fields: &[Field], taken: &[&str]) -> Vec<String> {
    let ranked = ranked(kind, property, number, fields, taken);
    let top = ranked.iter().map(|r| r.0).max().unwrap_or(0);
    let names: Vec<String> = ranked.iter().filter(|r| top > 0 && r.0 == top).map(|r| r.2.name.clone()).collect();
    if names.len() > 1 { names } else { Vec::new() }
}

pub fn relation(kind: &Kind, role: &str, fields: &[Field], taken: &[&str]) -> Option<Proposal> {
    let said = kind.roles.get(role).cloned().unwrap_or_default();
    let others: Vec<Vec<Vec<String>>> = kind.relations.keys().filter(|r| r.as_str() != role).map(|r| kind.roles.get(r).cloned().unwrap_or_default().groups(r)).collect();
    let own = said.groups(role);
    let shared = shared_words(fields);
    let mut ranked: Vec<(u32, usize, &Field, Vec<String>)> = fields.iter()
        .filter(|f| !taken.contains(&f.name.as_str()))
        .map(|f| {
            let (s, why) = score(&own, &others, &[], &Said::of(f, &shared));
            (s, f.name.len(), f, why)
        })
        .collect();
    best(&mut ranked)
}

fn bracketed(text: &str) -> impl Iterator<Item = &str> {
    [('(', ')'), ('[', ']')].into_iter().flat_map(move |(opens, closes)| text.split(opens).skip(1).filter_map(move |rest| Some(rest.split_once(closes)?.0.trim())))
}

fn closed_brackets(text: &str) -> bool {
    let mut expected = Vec::new();
    for c in text.chars() {
        match c {
            '(' => expected.push(')'),
            '[' => expected.push(']'),
            ')' | ']' if expected.pop() != Some(c) => return false,
            _ => {}
        }
    }
    expected.is_empty()
}

fn one_of(found: Vec<Unit>) -> Option<Unit> {
    let mut found = found.into_iter();
    let first = found.next()?;
    found.all(|other| other.means(&first)).then_some(first)
}

pub fn unit(field: &Field, property: &Property) -> Option<(Unit, String)> {
    let of_a_level = property.quantity == Some(crate::things::kinds::Quantity::Elevation);
    let named_so = |word: &str| {
        let says_where_it_enters = of_a_level && word.trim().eq_ignore_ascii_case("in");
        if says_where_it_enters { return None; }
        Unit::known(word).filter(|unit| property.reads(unit))
            .or_else(|| one_of(units::named(word).into_iter().filter(|unit| property.reads(unit)).collect()))
    };
    let explicit = |text: &str| {
        let text = text.trim();
        if let Some(unit) = named_so(text) { return Some(unit); }
        let (word, rest) = text.split_once(char::is_whitespace)?;
        if !of_a_level { return None; }
        crate::gis::crs::height_code(rest)?;
        named_so(word)
    };
    let mut stated = Vec::new();
    for (heading, metadata) in std::iter::once((&field.name, false))
        .chain(field.alias.iter().map(|s| (s, false))).chain(field.description.iter().map(|s| (s, true))) {
        let text = heading.trim();
        if !closed_brackets(text) { continue; }
        let mut add = |unit| stated.push((unit, format!("{} «{}»", tr("de leverancier schrijft", "the supplier writes"), text.chars().take(60).collect::<String>())));
        bracketed(text).filter_map(explicit).for_each(&mut add);
        if let Some((_, suffix)) = text.rsplit_once([',', '/']) {
            if let Some(unit) = explicit(suffix) { add(unit); }
        }
        let words = tokens(text);
        if metadata {
            if let Some(unit) = explicit(text) { add(unit); }
            words.iter().filter(|word| word.chars().count() > 2).filter_map(|word| named_so(word)).for_each(&mut add);
        }
        let [.., quantity, symbol] = words.as_slice() else { continue };
        let possibly_cut = text.chars().count() == 10 && !text.contains(char::is_whitespace) && !text.ends_with([')', ']']);
        if possibly_cut || text.ends_with([')', ']']) { continue; }
        let names_quantity = property.words.iter().flatten().any(|w| w == quantity || w.len() >= 4 && quantity.ends_with(w));
        if names_quantity {
            if let Some(unit) = named_so(symbol) { add(unit); }
        }
    }
    let mut stated = stated.into_iter();
    let first = stated.next()?;
    stated.all(|(unit, _)| unit.means(&first.0)).then_some(first)
}

fn marker(text: &str) -> Json {
    text.parse::<f64>().ok().and_then(serde_json::Number::from_f64).map_or_else(|| Json::String(text.to_owned()), Json::Number)
}

pub fn empties(features: &[Json], field: &str, elevation: bool) -> Vec<(String, usize)> {
    if elevation {
        let heights = features.iter().filter_map(|row| meaning::figures(&row["properties"][field]).map(|(z, _)| z as f32)).collect::<Vec<_>>();
        return crate::gis::terrain::likely_empty(&heights).into_iter().map(|(v, n)| (v.to_string(), n)).collect();
    }
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for feature in features {
        let raw = &feature["properties"][field];
        let Some(text) = meaning::text(raw) else { continue };
        let lowered = text.trim().to_lowercase();
        let number = lowered.parse::<f64>().ok();
        let looks_empty = matches!(lowered.as_str(), "" | "-" | "--" | "?" | "n/a" | "na" | "nb" | "none" | "null" | "unknown" | "onbekend" | "inconnu" | "unbekannt" | "not applicable")
            || number.is_some_and(|n| n <= -99.0 || n == 0.0 || n >= 9999.0);
        if looks_empty {
            let key = counts.keys().find(|k| meaning::same(&marker(k), raw)).cloned().unwrap_or(text);
            *counts.entry(key).or_default() += 1;
        }
    }
    let mut found: Vec<(String, usize)> = counts.into_iter().collect();
    found.sort_by(|a, b| b.1.cmp(&a.1));
    found
}

pub fn identifier(fields: &[Field], features: &[Json], own: Option<&str>) -> Option<Proposal> {
    let unique = |name: &str| {
        let values: Vec<String> = features.iter().filter_map(|f| meaning::text(&f["properties"][name])).collect();
        let mut sorted = values.clone();
        sorted.sort();
        sorted.dedup();
        !values.is_empty() && values.len() == features.len() && sorted.len() == values.len()
    };
    let named = |f: &&Field| tokens(&f.name).iter().any(|t| matches!(t.as_str(), "id" | "identifiant" | "identifier" | "identificador" | "guid" | "uuid" | "gml"));
    let suffixed = |f: &&Field| tokens(&f.name).iter().any(|t| t.len() > 2 && t.ends_with("id") && !matches!(t.as_str(), "objectid" | "oid" | "fid"));
    let counter = |f: &&Field| tokens(&f.name).iter().any(|t| matches!(t.as_str(), "fid" | "objectid" | "oid")) || own == Some(f.name.as_str());
    let mut candidates = fields.iter().filter(|f| (named(f) || suffixed(f)) && !counter(f) && unique(&f.name));
    if let (Some(found), None) = (candidates.next(), candidates.next()) {
        return Some(Proposal {
            field: found.name.clone(),
            why: tr("de naam zegt dat het een nummer is en elke waarde komt één keer voor in het voorbeeld", "the name says it is an identifier and each value occurs once in the sample").into(),
        });
    }
    let counted = own.filter(|o| unique(o)).map(str::to_owned).or_else(|| fields.iter().filter(counter).find(|f| unique(&f.name)).map(|f| f.name.clone()))?;
    Some(Proposal {
        field: counted,
        why: tr("het objectnummer van de dienst, uniek in het voorbeeld; of het blijvend is, is een aparte bewering (identity)", "the service's object number, unique in the sample; whether it lasts is a separate claim (identity)").into(),
    })
}

fn names_of(property: &Property, term: &str) -> Vec<Vec<String>> {
    let spelled = term.split('_').map(str::to_owned).collect::<Vec<_>>();
    let named = property.names.values().filter_map(|n| n.get(term)).map(|n| tokens(n));
    let more = MATERIALS_IN_MORE_WORDS.iter().filter(|(material, _)| *material == term).flat_map(|(_, words)| words.iter().map(|w| tokens(w)));
    std::iter::once(spelled).chain(named).chain(more).filter(|words| !words.is_empty()).collect()
}

fn begins_with(part: &str, word: &str) -> bool {
    part == word || word.len() >= 4 && part.starts_with(word)
}

pub fn words_naming(value: &str, property: &Property, term: &str, whole: bool) -> Option<usize> {
    let parts = tokens(value);
    let hit = |words: &[String]| words.iter().all(|w| parts.iter().any(|p| p == w || !whole && begins_with(p, w)));
    names_of(property, term).iter().filter(|words| hit(words)).map(Vec::len).max()
}

pub fn term(value: &str, property: &Property) -> Option<String> {
    let names: Vec<(&String, Vec<Vec<String>>)> = property.terms.iter().map(|t| (t, names_of(property, t))).collect();
    let parts: Vec<(String, usize)> = tokens(value).into_iter().map(|part| {
        let longest = names.iter().flat_map(|(_, names)| names.iter().flatten()).filter(|word| begins_with(&part, word)).map(String::len).max().unwrap_or(0);
        (part, longest)
    }).collect();
    let hit = |words: &[String]| words.iter().all(|w| parts.iter().any(|(part, longest)| w.len() == *longest && begins_with(part, w)));
    let mut ranked: Vec<(usize, &String)> = names.iter().filter_map(|(t, names)| Some((names.iter().filter(|words| hit(words)).map(Vec::len).max()?, *t))).collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0));
    match ranked.as_slice() {
        [(n, _), (m, _), ..] if n == m => None,
        [(_, t), ..] => Some((*t).clone()),
        [] => None,
    }
}

pub(super) const STATUS_FIELDS: &[&str] = &["status", "state", "condition", "etat", "statut", "toestand", "staat", "zustand", "estado", "stato", "lifecycle", "levensfase"];

const STATUS_WORDS: &[(Status, &[&str])] = &[
    (Status::Existing, &["actual", "existing", "exists", "current", "active", "operational", "built", "constructed", "service", "bestaand", "bestaande", "aanwezig", "existant", "existante", "vorhanden", "bestand", "betrieb", "existente", "esistente"]),
    (Status::Planned, &["planned", "proposed", "design", "future", "projected", "gepland", "ontwerp", "projet", "prevu", "geplant", "planung", "proyectado", "previsto", "progetto"]),
    (Status::Temporary, &["temporary", "temp", "provisional", "interim", "tijdelijk", "tijdelijke", "temporaire", "provisoire", "temporaer", "voruebergehend", "provisorisch", "temporal", "provisional", "temporaneo", "provvisorio"]),
];

const IN_USE: &[&[&str]] = &[
    &["in", "service"], &["in", "use"], &["in", "gebruik"], &["in", "bedrijf"], &["in", "betrieb"],
    &["en", "service"], &["en", "servicio"], &["en", "uso"], &["in", "esercizio"], &["in", "uso"],
];

const OUT_OF_USE: &[&[&str]] = &[
    &["not", "in", "use"], &["out", "of", "use"], &["not", "in", "service"], &["out", "of", "service"], &["disused"], &["abandoned"], &["decommissioned"],
    &["buiten", "gebruik"], &["buitengebruik"], &["buiten", "dienst"], &["stillgelegt"], &["ausser", "betrieb"], &["hors", "service"], &["abandonne"], &["fuera", "de", "servicio"],
];

pub(super) fn says_gone(value: &str) -> bool {
    let parts = tokens(value);
    super::form::gone_words().flat_map(tokens).any(|gone| parts.contains(&gone))
}

pub fn status(value: &str) -> Option<Status> {
    if says_gone(value) {
        return None;
    }
    let parts = tokens(value);
    if IN_USE.iter().any(|phrase| parts.as_slice() == *phrase) {
        return Some(Status::Existing);
    }
    if OUT_OF_USE.iter().any(|phrase| parts.as_slice() == *phrase) {
        return Some(Status::Disused);
    }
    let [word] = parts.as_slice() else { return None };
    STATUS_WORDS.iter().find_map(|(state, words)| words.contains(&word.as_str()).then_some(*state))
}

pub fn status_field(fields: &[Field], sample: &[Json]) -> Option<Proposal> {
    fields.iter()
        .filter(|f| tokens(&f.name).iter().any(|t| STATUS_FIELDS.contains(&t.as_str())))
        .find(|f| super::draft::distinct(sample, &f.name, &f.values).iter().any(|v| status(v).is_some() || says_gone(v)))
        .or_else(|| fields.iter().find(|f| f.name.eq_ignore_ascii_case("status") && !super::draft::distinct(sample, &f.name, &f.values).is_empty()))
        .map(|f| Proposal { field: f.name.clone(), why: format!("{} «{}»", tr("de veldnaam is", "the field name is"), f.name) })
}
