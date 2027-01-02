use std::borrow::Cow;
use std::collections::BTreeSet;
use std::ops::Range;

use serde_json::{json, Value as Json};

use super::columns::{contains_address, has_address};
use super::fetch::Field;
use super::form::{Form, Meaning, Relation, OWN_ID};
use super::recognise::decoded;
use crate::lang::{tr, tr_format};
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
        if self.after_a_plus {
            let country = if self.first.len() <= 3 { is_country_code(self.first) } else { (1..=3).any(|length| is_country_code(&self.first[..length])) };
            return country && self.digits.len() >= SHORTEST_PHONE && (self.only_dots() || !self.gaps.iter().any(|gap| gap.contains('.')));
        }
        let in_pieces = !self.gaps.iter().any(|gap| gap.contains(['.', '/']));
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
    let text = text.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '.' | ':' | '"'));
    let mut words = text.rsplit(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).map(|word| tokens(word).concat());
    let last = words.next().filter(|word| !matches!(word.as_str(), "nr" | "no" | "nummer" | "number")).or_else(|| words.next());
    text.ends_with(char::is_alphabetic) && last.is_some_and(|word| PHONE_WORDS.contains(&word.as_str()))
}

fn phone_from(text: &str, groups: &[Range<usize>], told_as_a_phone: bool) -> Option<Range<usize>> {
    let before = &text[..groups[0].start];
    let before = before.strip_suffix('(').unwrap_or(before);
    let (before, after_a_plus) = before.strip_suffix('+').map_or((before, false), |before| (before, true));
    if before.ends_with(|c: char| c.is_alphanumeric() || "_-/.,+".contains(c)) {
        return None;
    }
    let after_a_phone_word = told_as_a_phone || ends_with_a_phone_word(before);
    let mut written = Written { after_a_plus, after_a_phone_word, first: &text[groups[0].clone()], digits: String::new(), lengths: Vec::new(), gaps: Vec::new(), more_digits_follow: false };
    let mut end = groups[0].start;
    let mut found = None;
    for group in groups {
        if end < group.start {
            let gap = &text[end..group.start];
            if !BETWEEN_DIGITS.contains(&gap) {
                break;
            }
            written.gaps.push(gap);
        }
        written.digits.push_str(&text[group.clone()]);
        written.lengths.push(group.len());
        if written.digits.len() > LONGEST_PHONE {
            break;
        }
        end = group.end;
        let mut behind = text[end..].chars();
        let (next, digit_behind_it) = (behind.next(), behind.next().is_some_and(|c| c.is_ascii_digit()));
        written.more_digits_follow = next == Some(' ') && digit_behind_it;
        let goes_on = next.is_some_and(|c| c.is_alphanumeric() || c == '_' || "-/.,".contains(c) && digit_behind_it);
        if !goes_on && (written.with_a_country_code() || written.of_a_mobile() || written.behind_a_phone_word()) {
            found = Some(before.len()..end);
        }
    }
    found
}

fn phones(text: &str, told_as_phones: bool) -> Vec<Range<usize>> {
    if text.bytes().filter(u8::is_ascii_digit).count() < SHORTEST_PHONE {
        return Vec::new();
    }
    let mut groups: Vec<Range<usize>> = Vec::new();
    for (at, _) in text.bytes().enumerate().filter(|(_, byte)| byte.is_ascii_digit()) {
        match groups.last_mut() {
            Some(group) if group.end == at => group.end += 1,
            _ => groups.push(at..at + 1),
        }
    }
    (0..groups.len()).filter_map(|first| phone_from(text, &groups[first..], told_as_phones)).collect()
}

fn has_phone(text: &str) -> bool {
    !phones(&plainly_written(text), false).is_empty()
}

fn plainly_written(text: &str) -> Cow<'_, str> {
    let plain = |c: char| match c {
        '\u{2010}'..='\u{2013}' | '\u{2212}' => '-',
        '\u{a0}' | '\u{2000}'..='\u{200a}' | '\u{202f}' => ' ',
        other => other,
    };
    if text.chars().any(|c| plain(c) != c) { Cow::Owned(text.chars().map(plain).collect()) } else { Cow::Borrowed(text) }
}

const TITLES: &[&str] = &[
    "dhr", "Dhr", "DHR", "mevr", "Mevr", "MEVR", "mevrouw", "Mevrouw", "MEVROUW", "heer", "Mr", "MR", "Mrs", "MRS", "Herr", "HERR", "Herrn", "HERRN", "Frau", "FRAU", "Mme", "MME", "Monsieur", "MONSIEUR",
    "Madame", "MADAME",
];
const ROLES: &[&str] = &[
    "contact", "contactpersoon", "kontakt", "ansprechpartner", "eigenaar", "owner", "eigentumer", "proprietaire", "bewoner", "resident", "bewohner", "huurder", "tenant", "mieter", "locataire",
    "pachter", "beheerder", "beheer",
];
const ROLES_OF_ORGANISATIONS: &[&str] = &["owner", "eigenaar", "eigentumer", "proprietaire", "beheerder", "beheer"];
const WITHIN_A_NAME: &[&str] = &["de", "van", "der", "den", "von", "di", "da", "du", "ten", "ter", "la", "le", "zu", "'t", "het"];
const NO_PERSON: &[&str] = &[
    "gemeente", "provincie", "waterschap", "hoogheemraadschap", "rijkswaterstaat", "waterboard", "stichting", "vereniging", "woningcorporatie", "city", "council", "county", "state", "district",
    "department", "dept", "board", "borough", "parish", "town", "municipality", "ministry", "authority", "agency", "trust", "association", "company", "group", "services", "service", "stadt",
    "gemeinde", "landkreis", "kreis", "amt", "land", "verband", "ville", "commune", "departement", "region", "syndicat", "metropole", "societe", "bv", "nv", "vof", "ltd", "llc", "inc", "plc",
    "gmbh", "ag", "sa", "sas", "water", "energy", "energie", "gas", "electric", "electricity", "power", "network", "networks", "netwerk", "netbeheer", "rail", "railway", "telecom", "wasser",
    "netz", "netze", "eau", "eaux", "stadtwerke", "public", "national", "royal", "university", "school", "church", "private", "unknown", "onbekend", "weg", "straat", "street", "road", "pipe",
    "leiding", "put", "harbour", "harbor", "port", "estate", "estates", "farm", "farms", "properties", "holdings", "management", "housing", "homes", "developments", "data", "team", "office", "desk", "helpdesk", "support", "survey", "information", "centre", "center", "institute", "bureau", "afdeling", "dienst",
];
const BEFORE_A_STREET_NAME: &[&str] = &["rue", "place", "avenue", "boulevard", "allee", "quai", "square", "impasse", "chemin", "pont", "ecole", "via", "piazza", "calle", "plaza"];
const STREETS: &[&str] = &["avenue", "lane", "drive", "square", "bridge", "crescent", "park"];
const STREET_ENDINGS: &[&str] = &["straat", "laan", "weg", "plein", "kade", "gracht", "singel", "plantsoen", "strasse", "straße", "platz", "allee", "gasse", "hof"];
const DEGREES: &[&str] = &["Dr", "Drs", "Ir", "Ing", "Prof", "Mr", "Jhr"];
const LONGEST_NAME: usize = 6;

fn is_initials(word: &str) -> bool {
    word.ends_with('.') && word.split_terminator('.').all(|letter| letter.chars().count() == 1 && letter.chars().all(char::is_uppercase))
}

fn is_written_as_a_name(word: &str, in_capitals_too: bool) -> bool {
    let word = word.trim_end_matches('.');
    let in_capitals = in_capitals_too && word.chars().nth(1).is_some_and(char::is_uppercase);
    word.starts_with(char::is_uppercase) && (word.contains(char::is_lowercase) || in_capitals) && word.split(['-', '\'', '’']).all(|part| !part.is_empty() && part.chars().all(char::is_alphabetic))
}

fn name_from(words: &[&str], after_a_title: bool, in_capitals_too: bool) -> Option<usize> {
    let separated = usize::from(matches!(words, [":" | "-", ..]));
    let enough = |names: usize, initials: bool| names >= if after_a_title || initials { 1 } else { 2 };
    let (mut names, mut initials, mut last) = (0, false, 0);
    let mut before_the_bracket = None;
    for (at, written) in words.iter().enumerate().skip(separated).take(LONGEST_NAME) {
        let word = written.trim_matches([',', ';', '(', ')']);
        let plain = tokens(word).concat();
        if written.starts_with(['(', '[']) && enough(names, initials) {
            before_the_bracket = Some(last);
        }
        let of_a_street = |ending: &&str| plain.len() > ending.len() && plain.ends_with(*ending);
        if NO_PERSON.contains(&plain.as_str()) || STREETS.contains(&plain.as_str()) || STREET_ENDINGS.iter().any(of_a_street) {
            return before_the_bracket;
        }
        if written.contains([')', ']']) {
            before_the_bracket = None;
        }
        if DEGREES.contains(&word.trim_end_matches('.')) {
            continue;
        }
        if is_initials(word) {
            initials = true;
        } else if is_written_as_a_name(word, in_capitals_too) {
            names += 1;
            last = at + 1;
        } else if !WITHIN_A_NAME.contains(&word.to_lowercase().as_str()) {
            break;
        }
        if written.ends_with([',', ';']) || written.ends_with('.') && !initials {
            break;
        }
    }
    enough(names, initials).then_some(last)
}

fn words_in(text: &str) -> Vec<&str> {
    text.split(|c: char| c.is_whitespace() || "<>\"".contains(c)).filter(|word| !word.is_empty()).collect()
}

fn place_in(text: &str, part: &str) -> Range<usize> {
    let from = part.as_ptr() as usize - text.as_ptr() as usize;
    from..from + part.len()
}

fn names_of_people(text: &str) -> Vec<Range<usize>> {
    let words = words_in(text);
    let mut found = Vec::new();
    for (at, written) in words.iter().enumerate() {
        let word = written.trim_matches(['.', ',', ':', ';', '(', ')', '-']);
        let role = tokens(word).concat();
        let title = TITLES.contains(&word);
        let has_a_role = ROLES.contains(&role.as_str()) && !written.ends_with('.');
        let in_a_street_name = at > 0 && BEFORE_A_STREET_NAME.contains(&tokens(words[at - 1]).concat().as_str());
        if !(title || has_a_role) || in_a_street_name || written.ends_with([',', ';']) {
            continue;
        }
        let separated = written.ends_with(':') || words.get(at + 1).is_some_and(|next| *next == ":");
        let in_capitals_too = title || !ROLES_OF_ORGANISATIONS.contains(&role.as_str()) && (separated || word.contains(char::is_lowercase));
        let behind = &words[at + 1..];
        if let Some(count) = name_from(behind, title, in_capitals_too) {
            let first = usize::from(matches!(behind, [":" | "-", ..]));
            let last = behind[count - 1].trim_end_matches([',', ';', ')', '.']);
            found.push(place_in(text, behind[first]).start..place_in(text, last).end);
        }
    }
    found
}

fn names_a_person(text: &str) -> bool {
    !names_of_people(&plainly_written(text)).is_empty()
}

fn in_any_text(value: &Json, tells: &dyn Fn(&str) -> bool) -> bool {
    match value {
        Json::String(text) => tells(text),
        Json::Array(values) => values.iter().any(|value| in_any_text(value, tells)),
        Json::Object(fields) => fields.iter().any(|(name, value)| tells(name) || in_any_text(value, tells)),
        _ => false,
    }
}

fn has_phone_or_name(text: &str) -> bool {
    has_phone(text) || names_a_person(text)
}

pub(super) fn tells_of_a_person(value: &Json) -> bool {
    in_any_text(value, &|text| has_address(text) || has_phone_or_name(text))
}

pub(super) fn is_a_contact(name: &str) -> bool {
    has_address(name) || has_phone(name)
}

pub(super) fn hide(rows: &mut [Json]) {
    for row in rows {
        number_without_address(row);
        let Some(properties) = row.get_mut("properties").and_then(Json::as_object_mut) else { continue };
        properties.retain(|name, _| !is_a_contact(name));
        for value in properties.values_mut().filter(|value| tells_of_a_person(value)) {
            *value = Json::Null;
        }
    }
}

pub(super) fn hide_in_fields(fields: &mut Vec<Field>) {
    fields.retain(|field| !is_a_contact(&field.name));
    for field in fields {
        hide_in_labels(field);
        for text in [&mut field.alias, &mut field.description].into_iter().flatten() {
            *text = without_contacts(text);
        }
    }
}

fn hide_in_labels(field: &mut Field) {
    field.labels.retain(|code, label| !tells_of_a_person(&json!([code, label])));
    field.values.retain(|value| !tells_of_a_person(&json!(value)));
}

pub(super) fn quoted(text: String) -> String {
    if has_address(&text) || has_phone_or_name(&text) { LEFT_OUT.to_owned() } else { text }
}

const GENERAL_MAILBOXES: &[&str] = &[
    "info", "information", "contact", "kontakt", "data", "open", "opendata", "geodata", "gis", "gisdata", "gisinfo", "geo", "geoinfo", "support", "help", "helpdesk", "service", "services", "servicedesk",
    "klantenservice", "customer", "customerservice", "team", "desk", "office", "mail", "licence", "license", "licensing", "copyright", "webmaster", "post", "poststelle", "admin", "enquiries", "inquiries",
];
pub(super) const LEFT_OUT: &str = "[…]";

const AT_IN_A_LINK: &str = "%40";

fn addresses(text: &str) -> Vec<Range<usize>> {
    text.match_indices('@').chain(text.match_indices(AT_IN_A_LINK)).filter_map(|(at, mark)| {
        let of_a_mailbox = |c: char| c.is_alphanumeric() || "._%+-'".contains(c);
        let from = text[..at].rfind(|c| !of_a_mailbox(c)).map_or(0, |before| before + text[before..].chars().next().map_or(1, char::len_utf8));
        let domain = text[at + mark.len()..].split(|c: char| !c.is_alphanumeric() && !".-".contains(c)).next().unwrap_or_default().trim_end_matches('.');
        let address = from..at + mark.len() + domain.len();
        has_address(&format!("{}@{domain}", &text[from..at])).then_some(address)
    }).collect()
}

fn is_named_in(mailbox: &[String], word: &str) -> bool {
    let word = word.trim_matches(|c: char| !c.is_alphanumeric());
    word.starts_with(char::is_uppercase) && mailbox.contains(&tokens(word).concat())
}

fn is_a_first_name(word: &str) -> bool {
    is_written_as_a_name(word, false) && !NO_PERSON.contains(&tokens(word).concat().as_str())
}

fn contacts_in(sentence: &str) -> Vec<Range<usize>> {
    let mailbox = |address: &Range<usize>| tokens(sentence[address.clone()].split('@').flat_map(|part| part.split(AT_IN_A_LINK)).next().unwrap_or_default());
    let is_personal = |address: &Range<usize>| mailbox(address).iter().any(|word| !GENERAL_MAILBOXES.contains(&word.as_str()));
    let mut found: Vec<Range<usize>> = addresses(sentence).into_iter().filter(is_personal).collect();
    let named: Vec<String> = found.iter().flat_map(mailbox).filter(|word| word.len() > 1 && !GENERAL_MAILBOXES.contains(&word.as_str())).collect();
    found.extend(names_of_people(sentence));
    found.extend(words_in(sentence).into_iter().filter(|word| is_named_in(&named, word)).map(|word| place_in(sentence, word.trim_matches(|c: char| !c.is_alphanumeric()))));
    let speaks_of_a_phone = || sentence.split(|c: char| !c.is_alphabetic()).any(|word| PHONE_WORDS.contains(&tokens(word).concat().as_str()));
    let told_as_phones = !found.is_empty() || speaks_of_a_phone();
    found.extend(phones(sentence, told_as_phones));
    if !found.is_empty() {
        found.extend(words_in(sentence).windows(2).filter(|pair| PHONE_WORDS.contains(&tokens(pair[0]).concat().as_str()) && is_a_first_name(pair[1])).map(|pair| place_in(sentence, pair[1])));
    }
    found.sort_by_key(|part| part.start);
    found
}

fn sentences(text: &str) -> Vec<&str> {
    const LONGEST_ABBREVIATION: usize = 16;
    let mut found = Vec::new();
    let mut from = 0;
    for (at, mark) in text.match_indices(['.', '!', '?', '\n']) {
        let after = at + mark.len();
        let ends = mark == "\n" && !text[from..at].trim_end().ends_with(':') || mark != "\n" && text[after..].starts_with(|c: char| c.is_whitespace() || c == '<') && {
            let last = words_in(&text[from..at]).pop().unwrap_or_default();
            let short = mark == "." && last.len() <= LONGEST_ABBREVIATION;
            !(short && (TITLES.contains(&last) || DEGREES.contains(&last) || last.chars().count() <= 1 || is_initials(&format!("{last}.")) || PHONE_WORDS.contains(&last.to_lowercase().as_str())))
        };
        if ends {
            found.push(&text[from..after]);
            from = after;
        }
    }
    found.push(&text[from..]);
    found
}

pub(crate) fn start_of(answer: &str, length: usize) -> String {
    const ROOM_FOR_CONTACTS: usize = 10;
    let start: String = answer.chars().take(length * ROOM_FOR_CONTACTS).collect();
    without_contacts(&start).chars().take(length).collect()
}

pub(crate) fn without_contacts(text: &str) -> String {
    let plain = plainly_written(text);
    let mut said = String::with_capacity(text.len());
    let mut left_out = false;
    for sentence in sentences(&plain) {
        let mut told = 0;
        for contact in contacts_in(sentence) {
            if contact.start < told {
                told = told.max(contact.end);
                continue;
            }
            let between = &sentence[told..contact.start];
            let goes_on = told > 0 && said.ends_with(LEFT_OUT) && between.chars().all(|c| " ,;/".contains(c));
            if !goes_on {
                said.push_str(between);
                said.push_str(LEFT_OUT);
            }
            told = contact.end;
            left_out = true;
        }
        said.push_str(&sentence[told..]);
    }
    if left_out { said } else { text.to_owned() }
}

pub(super) fn leads_to_nobody(link: &str) -> bool {
    let written = decoded(link);
    without_contacts(&written) == written
}

pub(super) fn said_without_contacts(mut said: Json) -> Json {
    match &mut said {
        Json::String(text) => *text = without_contacts(text),
        Json::Array(values) => values.iter_mut().for_each(|value| *value = said_without_contacts(value.take())),
        Json::Object(fields) => fields.values_mut().for_each(|value| *value = said_without_contacts(value.take())),
        _ => {}
    }
    said
}

pub(super) fn leave_out_of_terms(form: &mut Form) {
    for step in form.terms.iter_mut().flat_map(|terms| terms.applies.iter_mut().chain(terms.evidence.values_mut())) {
        step.says = without_contacts(&step.says);
    }
}

const STANDS_FOR_AN_ADDRESS: &str = "address-";
const DIGITS_OF_THE_CODE: usize = 16;

pub(crate) fn stands_for_an_address(id: &str) -> bool {
    id.split('/').any(|part| part.strip_prefix(STANDS_FOR_AN_ADDRESS).is_some_and(|code| code.len() == DIGITS_OF_THE_CODE && code.bytes().all(|digit| digit.is_ascii_hexdigit())))
}

pub(crate) fn without_address(id: String) -> String {
    if !has_address(&id) {
        return id;
    }
    id.split('/').map(|part| if has_address(part) { format!("{STANDS_FOR_AN_ADDRESS}{:016x}", hash_of(part.trim())) } else { part.to_owned() }).collect::<Vec<_>>().join("/")
}

fn with_a_code_for_each_address(value: &mut Json) {
    match value {
        Json::String(text) => *text = without_address(std::mem::take(text)),
        Json::Array(values) => values.iter_mut().for_each(with_a_code_for_each_address),
        _ => {}
    }
}

fn own_numbers() -> [String; 2] {
    ["/id".to_owned(), format!("/properties/{OWN_ID}")]
}

pub(crate) fn number_without_address(feature: &mut Json) {
    for number in own_numbers() {
        if let Some(id) = feature.pointer_mut(&number) {
            with_a_code_for_each_address(id);
        }
    }
}

fn numbers(meaning: &Meaning) -> impl Iterator<Item = &String> {
    meaning.identifier.iter().chain(meaning.relations.values().map(Relation::field))
}

fn is_left_out(meaning: &Meaning, field: &String, value: &Json) -> bool {
    let chosen_as_number = numbers(meaning).any(|number| number == field);
    let names_a_plant = meaning.properties.get("species").is_some_and(|species| species.fields().contains(field));
    contains_address(value) || !chosen_as_number && in_any_text(value, if names_a_plant { &has_phone } else { &has_phone_or_name })
}

pub(crate) fn is_left_out_of(meaning: Option<&Meaning>, columns: &[String], value: &Json) -> bool {
    match meaning {
        Some(meaning) if !columns.is_empty() => columns.iter().any(|column| is_left_out(meaning, column, value)),
        _ => tells_of_a_person(value),
    }
}

pub(crate) fn said_taken_out(columns: &[String]) -> String {
    let from = if columns.is_empty() { String::new() } else { format!(" {} «{}»", tr("uit kolom", "of column"), columns.join("», «")) };
    format!("{}{from} ({})", tr("waarde weggehaald", "value taken out"), tr("e-mailadres, telefoonnummer of naam", "email address, phone number or name"))
}

pub(crate) const LEFT_OUT_HERE: &str = "@left_out";

fn note_left_out(row: &mut Json, field: &str, value: &Json) {
    let before = row[LEFT_OUT_HERE]["told"].as_str().unwrap_or_default();
    let told = format!("{:016x}", hash_of(&format!("{before}{field}{value}")));
    row[LEFT_OUT_HERE]["told"] = json!(told);
    row[LEFT_OUT_HERE]["columns"][field] = json!(true);
}

fn was_left_out(row: &Json, field: &str) -> bool {
    row[LEFT_OUT_HERE]["columns"][field] == true
}

pub(crate) fn was_replaced(row: &Json, field: &str) -> bool {
    !row[LEFT_OUT_HERE]["columns"][field].is_null()
}

fn note_replaced(row: &mut Json, field: &str) {
    row[LEFT_OUT_HERE]["columns"][field] = json!(false);
}

pub(crate) fn told_of_people(rows: &[Json]) -> bool {
    rows.iter().any(|row| !row[LEFT_OUT_HERE].is_null())
}

pub(crate) fn leave_out(form: &Form, layer: &str, rows: &mut [Json]) {
    for row in rows.iter_mut().filter(|row| own_numbers().iter().filter_map(|number| row.pointer(number)).any(contains_address)) {
        number_without_address(row);
        note_replaced(row, OWN_ID);
    }
    let Some(meaning) = form.meaning(layer) else { return };
    let numbers: BTreeSet<&String> = numbers(meaning).collect();
    for field in meaning.fields_read() {
        for row in rows.iter_mut() {
            let Some(value) = row.get_mut("properties").and_then(|properties| properties.get_mut(&field)) else { continue };
            if numbers.contains(&field) && contains_address(value) {
                with_a_code_for_each_address(value);
                note_replaced(row, &field);
            } else if is_left_out(meaning, &field, value) {
                let value = value.take();
                note_left_out(row, &field, &value);
            }
        }
    }
}

pub(crate) fn said_left_out(form: &Form, layer: &str, rows: &[Json]) -> Vec<String> {
    let Some(meaning) = form.meaning(layer) else { return Vec::new() };
    let numbered = |row: &&Json| std::iter::once(&row["id"]).chain(meaning.identifier.iter().map(|field| &row["properties"][field])).any(|number| number.as_str().is_some_and(stands_for_an_address));
    let replaced = rows.iter().filter(numbered).count();
    let mut notes: Vec<String> = (replaced > 0).then(|| tr_format!(
        "Objectnummer · Aantal e-mailadressen vervangen door een vaste code: {replaced}.",
        "Object number · Email addresses replaced by a fixed code: {replaced}.")).into_iter().collect();
    for field in meaning.fields_read() {
        let count = rows.iter().filter(|row| was_left_out(row, &field)).count();
        if count > 0 {
            notes.push(tr_format!(
                "«{field}» · Aantal waarden weggelaten vanwege een e-mailadres, telefoonnummer of naam: {count}.",
                "«{field}» · Values left out because they contain an email address, phone number or name: {count}."));
        }
    }
    notes
}
