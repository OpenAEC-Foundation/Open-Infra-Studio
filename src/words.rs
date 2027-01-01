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
        told.push(english);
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
