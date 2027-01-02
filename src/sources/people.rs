use std::ops::Range;

use serde_json::Value as Json;

use super::columns::{contains_address, has_address};
use super::form::{Form, OWN_ID};
use crate::lang::tr_format;
use crate::things::kinds::tokens;
use crate::things::place::hash_of;

const COUNTRY_CODES: &[u16] = &[
    1, 7, 20, 27, 30, 31, 32, 33, 34, 36, 39, 40, 41, 43, 44, 45, 46, 47, 48, 49, 51, 52, 53, 54, 55, 56, 57, 58, 60, 61, 62, 63, 64, 65, 66, 81, 82, 84, 86, 90, 91, 92, 93, 94, 95, 98,
    212, 213, 216, 218, 220, 221, 222, 223, 224, 225, 226, 227, 228, 229, 230, 231, 232, 233, 234, 235, 236, 237, 238, 239, 240, 241, 242, 243, 244, 245, 248, 249, 250, 251, 252, 253, 254,
    255, 256, 257, 258, 260, 261, 262, 263, 264, 265, 266, 267, 268, 269, 297, 298, 299, 350, 351, 352, 353, 354, 355, 356, 357, 358, 359, 370, 371, 372, 373, 374, 375, 376, 377, 378, 379,
    380, 381, 382, 383, 385, 386, 387, 389, 420, 421, 423, 852, 853, 855, 856, 880, 886, 960, 961, 962, 963, 964, 965, 966, 967, 968, 970, 971, 972, 973, 974, 975, 976, 977, 992, 993, 994,
    995, 996, 998,
];
const PHONE_WORDS: &[&str] = &[
    "tel", "telnr", "telefoon", "telefoonnummer", "telefoonnr", "telefon", "telefonnummer", "telephone", "telefono", "phone", "mobiel", "mobile", "mobil", "mob", "gsm", "handy", "bel", "call", "fax",
];
const BETWEEN_DIGITS: &[&str] = &[" ", "-", "/", ".", " - ", ") ", ")", " (", "(", " / "];
const SHORTEST_PHONE: usize = 9;
const LONGEST_PHONE: usize = 15;

fn is_country_code(digits: &str) -> bool {
    !digits.starts_with('0') && digits.parse().is_ok_and(|code: u16| COUNTRY_CODES.contains(&code))
}

struct Written<'a> {
    after_a_plus: bool,
    after_a_phone_word: bool,
    first: &'a str,
    digits: String,
    lengths: Vec<usize>,
    gaps: Vec<&'a str>,
    more_digits_follow: bool,
}

impl Written<'_> {
    fn with_a_country_code(&self) -> bool {
        let in_pieces = !self.gaps.iter().any(|gap| gap.contains(['.', '/']));
        if self.after_a_plus {
            let country = if self.first.len() <= 3 { is_country_code(self.first) } else { (1..=3).any(|length| is_country_code(&self.first[..length])) };
            return country && self.digits.len() >= SHORTEST_PHONE && (in_pieces || self.only_dots());
        }
        in_pieces && self.digits.len() > 10 && !self.gaps.is_empty() && self.first.strip_prefix("00").is_some_and(is_country_code)
    }

    fn only_dots(&self) -> bool {
        self.gaps.len() > 1 && self.gaps.iter().all(|gap| *gap == ".")
    }

    fn of_a_mobile(&self) -> bool {
        let Some(gap) = self.gaps.first() else { return false };
        let spaced = self.gaps[1..].iter().all(|gap| *gap == " ");
        let begins = |starts: &[&str]| starts.iter().any(|start| self.digits.starts_with(start));
        match self.lengths.as_slice() {
            [2, 2, 2, 2, 2] => begins(&["06", "07"]) && !self.more_digits_follow && (spaced && matches!(*gap, " " | "-") || self.only_dots()),
            [2, 8] | [2, 4, 4] | [2, 3, 3, 2] | [2, 3, 2, 3] | [2, 2, 3, 3] => spaced && begins(&["06"]) && matches!(*gap, " " | "-" | " - "),
            [5, 6] | [5, 3, 3] => spaced && begins(&["07"]) && *gap == " ",
            [4, 2, 2, 2] => spaced && begins(&["04"]) && matches!(*gap, " " | "/" | "-"),
            [4, 7 | 8] => begins(&["015", "016", "017"]) && matches!(*gap, " " | "/"),
            _ => false,
        }
    }

    fn behind_a_phone_word(&self) -> bool {
        let national = self.digits.starts_with('0') && (SHORTEST_PHONE..=11).contains(&self.digits.len());
        self.after_a_phone_word && !self.more_digits_follow && (national || self.lengths == [3, 3, 4])
    }
}

fn ends_with_a_phone_word(text: &str) -> bool {
    let text = text.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '.' | ':'));
    let mut words = text.rsplit(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).map(|word| tokens(word).concat());
    let last = words.next().filter(|word| !matches!(word.as_str(), "nr" | "no" | "nummer" | "number")).or_else(|| words.next());
    text.ends_with(char::is_alphabetic) && last.is_some_and(|word| PHONE_WORDS.contains(&word.as_str()))
}

fn begins_with_a_phone(text: &str, groups: &[Range<usize>]) -> bool {
    let before = &text[..groups[0].start];
    let before = before.strip_suffix('(').unwrap_or(before);
    let (before, after_a_plus) = before.strip_suffix('+').map_or((before, false), |before| (before, true));
    if before.ends_with(|c: char| c.is_alphanumeric() || "_-/.,+".contains(c)) {
        return false;
    }
    let mut written = Written { after_a_plus, after_a_phone_word: ends_with_a_phone_word(before), first: &text[groups[0].clone()], digits: String::new(), lengths: Vec::new(), gaps: Vec::new(), more_digits_follow: false };
    let mut end = groups[0].start;
    for group in groups {
        if end < group.start {
            let gap = &text[end..group.start];
            if !BETWEEN_DIGITS.contains(&gap) {
                return false;
            }
            written.gaps.push(gap);
        }
        written.digits.push_str(&text[group.clone()]);
        written.lengths.push(group.len());
        if written.digits.len() > LONGEST_PHONE {
            return false;
        }
        end = group.end;
        let mut behind = text[end..].chars();
        let (next, digit_behind_it) = (behind.next(), behind.next().is_some_and(|c| c.is_ascii_digit()));
        written.more_digits_follow = next == Some(' ') && digit_behind_it;
        let goes_on = next.is_some_and(|c| c.is_alphanumeric() || c == '_' || "-/.,".contains(c) && digit_behind_it);
        if !goes_on && (written.with_a_country_code() || written.of_a_mobile() || written.behind_a_phone_word()) {
            return true;
        }
    }
    false
}

fn has_phone(text: &str) -> bool {
    if text.bytes().filter(u8::is_ascii_digit).count() < SHORTEST_PHONE {
        return false;
    }
    let mut groups: Vec<Range<usize>> = Vec::new();
    for (at, _) in text.bytes().enumerate().filter(|(_, byte)| byte.is_ascii_digit()) {
        match groups.last_mut() {
            Some(group) if group.end == at => group.end += 1,
            _ => groups.push(at..at + 1),
        }
    }
    (0..groups.len()).any(|first| begins_with_a_phone(text, &groups[first..]))
}

const TITLES: &[&str] = &["dhr", "mevr", "mevrouw", "heer", "Mr", "Mrs", "Herr", "Herrn", "Frau", "Mme", "Monsieur", "Madame"];
const ROLES: &[&str] = &[
    "contact", "contactpersoon", "kontakt", "ansprechpartner", "eigenaar", "owner", "eigentumer", "proprietaire", "bewoner", "resident", "bewohner", "huurder", "tenant", "mieter", "locataire",
    "pachter", "beheerder", "beheer",
];
const WITHIN_A_NAME: &[&str] = &["de", "van", "der", "den", "von", "di", "da", "du", "ten", "ter", "la", "le", "zu", "'t", "het"];
const NO_PERSON: &[&str] = &[
    "gemeente", "provincie", "waterschap", "hoogheemraadschap", "rijkswaterstaat", "waterboard", "stichting", "vereniging", "woningcorporatie", "city", "council", "county", "state", "district",
    "department", "dept", "board", "borough", "parish", "town", "municipality", "ministry", "authority", "agency", "trust", "association", "company", "group", "services", "service", "stadt",
    "gemeinde", "landkreis", "kreis", "amt", "land", "verband", "ville", "commune", "departement", "region", "syndicat", "metropole", "societe", "bv", "nv", "vof", "ltd", "llc", "inc", "plc",
    "gmbh", "ag", "sa", "sas", "water", "energy", "energie", "gas", "electric", "electricity", "power", "network", "networks", "netwerk", "netbeheer", "rail", "railway", "telecom", "wasser",
    "netz", "netze", "eau", "eaux", "stadtwerke", "public", "national", "royal", "university", "school", "church", "private", "unknown", "onbekend", "weg", "straat", "street", "road", "pipe",
    "leiding", "put", "data", "team", "office", "desk", "helpdesk", "support", "survey", "information", "centre", "center", "institute", "bureau", "afdeling", "dienst",
];
const BEFORE_A_STREET_NAME: &[&str] = &["rue", "place", "avenue", "boulevard", "allee", "quai", "square", "impasse", "chemin", "pont", "ecole", "via", "piazza", "calle", "plaza"];
const STREETS: &[&str] = &["avenue", "lane", "drive", "square", "bridge", "crescent", "park"];
const STREET_ENDINGS: &[&str] = &["straat", "laan", "weg", "plein", "kade", "gracht", "singel", "plantsoen", "strasse", "straße", "platz", "allee", "gasse"];
const DEGREES: &[&str] = &["Dr", "Drs", "Ir", "Ing", "Prof", "Mr", "Jhr"];
const LONGEST_NAME: usize = 6;

fn is_initials(word: &str) -> bool {
    word.ends_with('.') && word.split_terminator('.').all(|letter| letter.chars().count() == 1 && letter.chars().all(char::is_uppercase))
}

fn is_written_as_a_name(word: &str) -> bool {
    let word = word.trim_end_matches('.');
    word.starts_with(char::is_uppercase) && word.contains(char::is_lowercase) && word.split(['-', '\'', '’']).all(|part| !part.is_empty() && part.chars().all(char::is_alphabetic))
}

fn begins_with_a_name(words: &[&str], after_a_title: bool) -> bool {
    let words = if matches!(words, [":" | "-", ..]) { &words[1..] } else { words };
    let (mut names, mut initials) = (0, false);
    for written in words.iter().take(LONGEST_NAME) {
        let word = written.trim_matches([',', ';', '(', ')']);
        let plain = tokens(word).concat();
        if NO_PERSON.contains(&plain.as_str()) || STREETS.contains(&plain.as_str()) || STREET_ENDINGS.iter().any(|ending| plain.ends_with(ending)) {
            return false;
        }
        if DEGREES.contains(&word.trim_end_matches('.')) {
            continue;
        }
        if is_initials(word) {
            initials = true;
        } else if is_written_as_a_name(word) {
            names += 1;
        } else if !WITHIN_A_NAME.contains(&word) {
            break;
        }
        if written.ends_with([',', ';']) || written.ends_with('.') && !initials {
            break;
        }
    }
    names >= if after_a_title || initials { 1 } else { 2 }
}

fn names_a_person(text: &str) -> bool {
    let words: Vec<&str> = text.split_whitespace().collect();
    words.iter().enumerate().any(|(at, written)| {
        let word = written.trim_matches(['.', ',', ':', ';', '(', ')', '-']);
        let title = TITLES.contains(&word);
        let role = ROLES.contains(&tokens(word).concat().as_str()) && !written.ends_with('.');
        let in_a_street_name = at > 0 && BEFORE_A_STREET_NAME.contains(&tokens(words[at - 1]).concat().as_str());
        (title || role) && !in_a_street_name && !written.ends_with([',', ';']) && begins_with_a_name(&words[at + 1..], title)
    })
}

fn in_any_text(value: &Json, tells: &dyn Fn(&str) -> bool) -> bool {
    match value {
        Json::String(text) => tells(text),
        Json::Array(values) => values.iter().any(|value| in_any_text(value, tells)),
        Json::Object(fields) => fields.values().any(|value| in_any_text(value, tells)),
        _ => false,
    }
}

fn has_phone_or_name(text: &str) -> bool {
    has_phone(text) || names_a_person(text)
}

pub(super) fn tells_of_a_person(value: &Json) -> bool {
    in_any_text(value, &|text| has_address(text) || has_phone_or_name(text))
}

pub(super) fn hide_phones_and_names(rows: &mut [Json]) {
    for value in rows.iter_mut().filter_map(|row| row.get_mut("properties")?.as_object_mut()).flat_map(|properties| properties.values_mut()) {
        if !contains_address(value) && in_any_text(value, &has_phone_or_name) {
            *value = Json::Null;
        }
    }
}

const GENERAL_MAILBOXES: &[&str] = &[
    "info", "information", "contact", "kontakt", "data", "opendata", "geodata", "gis", "geo", "support", "help", "helpdesk", "service", "servicedesk", "klantenservice", "office", "mail", "licence",
    "license", "licensing", "copyright", "webmaster", "post", "poststelle", "admin", "enquiries", "inquiries",
];
const LEFT_OUT: &str = "[…]";

fn only_general_mailboxes(sentence: &str) -> bool {
    sentence.split(|c: char| c.is_whitespace() || "<>\"'():;,".contains(c)).filter(|word| has_address(word)).all(|address| {
        address.split('@').next().is_some_and(|mailbox| tokens(mailbox).iter().any(|word| GENERAL_MAILBOXES.contains(&word.as_str())))
    })
}

fn has_phone_beside_a_phone_word(sentence: &str) -> bool {
    let told = sentence.split(|c: char| !c.is_alphabetic()).any(|word| PHONE_WORDS.contains(&tokens(word).concat().as_str()));
    told && sentence.match_indices(" 0").any(|(at, _)| has_phone(&format!("tel{}", &sentence[at..])))
}

fn reaches_a_person(sentence: &str) -> bool {
    has_address(sentence) && !only_general_mailboxes(sentence) || has_phone_or_name(sentence) || has_phone_beside_a_phone_word(sentence)
}

fn sentences(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut from = 0;
    for (at, mark) in text.match_indices(['.', '!', '?', '\n']) {
        let after = at + mark.len();
        let last = text[from..at].split_whitespace().next_back().unwrap_or_default();
        let abbreviated = mark == "." && (TITLES.contains(&last) || DEGREES.contains(&last) || last.chars().count() <= 1 || is_initials(&format!("{last}.")) || PHONE_WORDS.contains(&last.to_lowercase().as_str()));
        if mark == "\n" || text[after..].starts_with(|c: char| c.is_whitespace() || c == '<') && !abbreviated {
            found.push(&text[from..after]);
            from = after;
        }
    }
    found.push(&text[from..]);
    found
}

pub(super) fn without_sentences_on_people(text: &str) -> String {
    sentences(text).into_iter().map(|sentence| {
        if !reaches_a_person(sentence) { return sentence.to_owned(); }
        let lead = &sentence[..sentence.len() - sentence.trim_start().len()];
        format!("{lead}{LEFT_OUT}{}", if sentence.ends_with('\n') { "\n" } else { "" })
    }).collect()
}

pub(super) fn said_without_people(mut said: Json) -> Json {
    match &mut said {
        Json::String(text) => *text = without_sentences_on_people(text),
        Json::Array(values) => values.iter_mut().for_each(|value| *value = said_without_people(value.take())),
        Json::Object(fields) => fields.values_mut().for_each(|value| *value = said_without_people(value.take())),
        _ => {}
    }
    said
}

pub(super) fn leave_out_of_terms(form: &mut Form) {
    let Some(terms) = &mut form.terms else { return };
    let before = terms.applies.len();
    for step in terms.applies.iter_mut().chain(terms.evidence.values_mut()) {
        step.says = without_sentences_on_people(&step.says);
    }
    terms.applies.retain(|step| step.says.contains(char::is_alphabetic));
    if terms.applies.is_empty() && before > 0 {
        form.terms = None;
    }
}

const STANDS_FOR_AN_ADDRESS: &str = "address-";

fn stands_for_an_address(id: &str) -> bool {
    id.starts_with(STANDS_FOR_AN_ADDRESS)
}

pub(crate) fn without_address(id: String) -> String {
    if has_address(&id) { format!("{STANDS_FOR_AN_ADDRESS}{:016x}", hash_of(&id)) } else { id }
}

pub(crate) fn number_without_address(feature: &mut Json) {
    for number in ["/id".to_owned(), format!("/properties/{OWN_ID}")] {
        if let Some(Json::String(id)) = feature.pointer_mut(&number) {
            *id = without_address(std::mem::take(id));
        }
    }
}

pub(crate) fn leave_out(form: &Form, layer: &str, rows: &mut [Json]) -> Vec<String> {
    rows.iter_mut().for_each(number_without_address);
    let mut notes = Vec::new();
    let replaced = rows.iter().filter(|row| row["id"].as_str().is_some_and(stands_for_an_address)).count();
    if replaced > 0 {
        notes.push(tr_format!(
            "Objectnummer · Aantal e-mailadressen vervangen door een vaste code: {replaced}.",
            "Object number · Email addresses replaced by a fixed code: {replaced}."));
    }
    let Some(meaning) = form.meaning(layer) else { return notes };
    for field in meaning.fields_read() {
        let chosen_as_number = meaning.identifier.contains(&field);
        let names_a_plant = meaning.properties.get("species").is_some_and(|species| species.fields().contains(&field));
        let mut count = 0;
        for value in rows.iter_mut().filter_map(|row| row.get_mut("properties")?.get_mut(&field)) {
            let personal = contains_address(value) || !chosen_as_number && in_any_text(value, if names_a_plant { &has_phone } else { &has_phone_or_name });
            if personal {
                *value = Json::Null;
                count += 1;
            }
        }
        if count > 0 {
            notes.push(tr_format!(
                "«{field}» · Aantal waarden weggelaten vanwege een e-mailadres, telefoonnummer of naam: {count}.",
                "«{field}» · Values left out because they contain an email address, phone number or name: {count}."));
        }
    }
    notes
}
