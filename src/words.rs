use crate::lang::tr;

const SHORT_FOR: [(&str, &str, &str); 11] = [
    ("MAJOR", "dik", "major"),
    ("MINOR", "dun", "minor"),
    ("HWA", "hemelwater", "storm water"),
    ("DWA", "vuilwater", "foul water"),
    ("GWA", "gemengd riool", "combined sewer"),
    ("ITR", "infiltratieriool", "infiltration sewer"),
    ("ET", "elektra", "electricity"),
    ("LS", "laagspanning", "low voltage"),
    ("MS", "middenspanning", "medium voltage"),
    ("HS", "hoogspanning", "high voltage"),
    ("LD", "lage druk", "low pressure"),
];

const WRITTEN_AS_ONE_WORD: [(&str, &str); 2] = [("OPENVERHARDING", "open verharding"), ("GESLOTENVERHARDING", "gesloten verharding")];

const SAYS_NOT_WHAT_IT_IS: [&str; 6] = ["OVERIG", "HWA", "DWA", "GWA", "ITR", "ET"];

const GROUPS: [(&str, &str, &str); 33] = [
    (crate::nlcs::BGT_SYMBOLS, "BGT-symbolen", "BGT symbols"),
    ("ZZ", "Overig", "Other"),
    ("KG", "Kadastrale grenzen", "Parcel boundaries"),
    ("KL", "Kabels en leidingen", "Cables and pipes"),
    ("KW", "Kunstwerken", "Structures"),
    ("MO", "Milieu en onderzoek", "Environment and surveys"),
    ("OB", "Oeverbescherming", "Bank protection"),
    ("OG", "Ondergrond", "Existing situation"),
    ("RI", "Riolering", "Sewers"),
    ("VH", "Verhardingen", "Paving"),
    ("VV", "Verkeer vaarweg", "Waterway traffic"),
    ("VW", "Verkeer weg", "Road traffic"),
    ("AL", "Algemeen", "General"),
    ("WH", "Waterhuishouding", "Water management"),
    ("BC", "Betonconstructies", "Concrete structures"),
    ("FC", "Funderingen", "Foundations"),
    ("GC", "Grondkeringen", "Retaining structures"),
    ("HC", "Houtconstructies", "Timber structures"),
    ("HU", "Hulpconstructies", "Temporary structures"),
    ("MC", "Mechanische delen", "Mechanical parts"),
    ("SC", "Staalconstructies", "Steel structures"),
    ("KC", "Kunststofconstructies", "Plastic structures"),
    ("MW", "Metselwerk", "Masonry"),
    ("AM", "Assen en metrering", "Centrelines and chainage"),
    ("IW", "Installaties weg", "Road installations"),
    ("IV", "Installaties vaarweg", "Waterway installations"),
    ("OV", "Openbare verlichting", "Street lighting"),
    ("BV", "Bermbeveiliging", "Road restraints"),
    ("FV", "Faunavoorzieningen", "Wildlife measures"),
    ("GK", "Grondkeringen", "Retaining walls"),
    ("GR", "Groen", "Planting"),
    ("GW", "Grondwerk", "Earthworks"),
    ("IE", "Inrichting", "Street furniture"),
];

pub fn plain_name(object: &str) -> String {
    let parts: Vec<&str> = object.split('_').filter(|part| !part.is_empty()).collect();
    let (network, rest) = match parts.split_first() {
        Some((first, rest)) if !rest.is_empty() => match SHORT_FOR.iter().find(|(short, ..)| short == first) {
            Some((_, nl, en)) => (Some(tr(nl, en)), rest),
            None => (None, &parts[..]),
        },
        _ => (None, &parts[..]),
    };
    let says_more_later = |at: usize, part: &str| rest.get(at + 1).is_some_and(|next| next.len() > part.len() && next.contains(part));
    let told: Vec<&str> = rest.iter().enumerate().filter(|(at, part)| !says_more_later(*at, part)).map(|(_, part)| *part).collect();
    let name = crate::panel::view::capital(&in_the_language_of_the_reader(&told));
    network.map_or_else(|| name.clone(), |network| format!("{name}, {network}"))
}

fn in_the_language_of_the_reader(parts: &[&str]) -> String {
    let said = |part: &str| SHORT_FOR.iter().find(|(short, ..)| *short == part).map(|(_, nl, en)| tr(nl, en).to_owned());
    if crate::lang::current() == crate::lang::Lang::Nl {
        let spelled = |part: &str| WRITTEN_AS_ONE_WORD.iter().find(|(one, _)| *one == part).map(|(_, words)| (*words).to_owned());
        return parts.iter().map(|part| said(part).or_else(|| spelled(part)).unwrap_or_else(|| part.to_lowercase())).collect::<Vec<_>>().join(" ");
    }
    let mut told: Vec<String> = Vec::new();
    let mut at = 0;
    while at < parts.len() {
        let (words, english) = (at + 1..=parts.len()).rev().find_map(|end| Some((end - at, in_english(&parts[at..end].join("_"))?))).unwrap_or_else(|| (1, said(parts[at]).unwrap_or_else(|| word_for_word(parts[at]))));
        if told.last().is_some_and(|general| says_it_again(&english, general)) {
            told.pop();
        }
        if !told.last().is_some_and(|specific| says_it_again(specific, &english)) {
            told.push(english);
        }
        at += words;
    }
    told.join(", ")
}

fn says_it_again(more: &str, general: &str) -> bool {
    let between_words = [' ', '-'];
    general.split(between_words).all(|word| more.split(between_words).any(|said| said == word))
}

fn word_for_word(part: &str) -> String {
    part.split('-').map(|word| in_english(word).unwrap_or_else(|| word.to_lowercase())).collect::<Vec<_>>().join(" ")
}

fn in_english(object: &str) -> Option<String> {
    static ENGLISH: std::sync::LazyLock<std::collections::HashMap<&str, &str>> = std::sync::LazyLock::new(|| include_str!("../assets/nlcs/english.tsv").lines().skip(1).filter_map(|line| line.split_once('\t')).collect());
    ENGLISH.get(object).map(|english| (*english).to_owned())
}

pub fn in_common(one: &str, other: &str) -> Option<String> {
    let shared: Vec<&str> = one.split('_').zip(other.split('_')).take_while(|(one, other)| one == other).map(|(part, _)| part).collect();
    shared.iter().any(|part| !SAYS_NOT_WHAT_IT_IS.contains(part)).then(|| shared.join("_"))
}

pub fn group_in_words(code: &str) -> String {
    GROUPS.iter().find(|(group, ..)| *group == code).map_or_else(|| code.to_owned(), |(_, nl, en)| tr(nl, en).to_owned())
}

fn without_the_codes_in_front(name: &str) -> &str {
    let name = name.strip_prefix("GIS-").or_else(|| name.strip_prefix("OI-")).unwrap_or(name);
    let mut parts = name.splitn(3, '-');
    match (parts.next(), parts.next(), parts.next()) {
        (Some("B" | "N" | "T" | "V" | "R"), Some(group), Some(rest)) if group.len() == 2 && group.chars().all(|c| c.is_ascii_uppercase()) && !rest.is_empty() => rest,
        _ => name,
    }
}

pub fn status_in_words(code: &str) -> &str {
    match code {
        "B" => tr("bestaand", "existing"),
        "N" => tr("nieuw", "new"),
        "T" => tr("tijdelijk", "temporary"),
        "V" => tr("vervalt", "to be removed"),
        "R" => tr("revisie", "revision"),
        other => other,
    }
}

fn with_a_status_in_front(name: &str) -> Option<(&str, &str)> {
    let (status, rest) = name.split_once('-').filter(|_| crate::lang::current() == crate::lang::Lang::Nl)?;
    let is_a_name = rest.chars().filter(|c| c.is_alphabetic()).count() > 2 && !rest.chars().any(char::is_lowercase);
    (matches!(status, "B" | "N" | "T" | "V") && is_a_name).then_some((status, rest))
}

pub fn layer_in_words(layer: &str) -> String {
    let name = without_the_codes_in_front(layer.rsplit(['|', '$']).next().unwrap_or(layer));
    if let Some((status, rest)) = with_a_status_in_front(name) {
        return format!("{} ({})", layer_in_words(rest), status_in_words(status));
    }
    let is_a_word = |part: &str| part.chars().filter(|c| c.is_alphabetic()).count() > 1;
    let spaced = if name.split('-').all(is_a_word) { name.replace(['_', '-'], " ") } else { name.replace('_', " ") };
    let words = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    if words.chars().any(char::is_lowercase) || !is_a_word(&words) { words } else { crate::panel::view::capital(&words.to_lowercase()) }
}
