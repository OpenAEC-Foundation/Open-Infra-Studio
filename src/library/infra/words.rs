use crate::lang::tr;

const ENGLISH: &[(&str, &str)] = &[
    ("annotatie", "annotations"),
    ("banden", "kerbs"),
    ("groen", "planting"),
    ("hemelwater", "rainwater"),
    ("inrichting", "street furniture"),
    ("nuts", "utilities"),
    ("profielen", "sections"),
    ("riolering", "sewerage"),
    ("verharding", "paving"),
    ("verkeer", "traffic"),
    ("verlichting", "lighting"),
    ("Aansluitdiameter", "Connection diameter"),
    ("Afschot", "Fall"),
    ("Afschot (positief = dalend)", "Fall (positive = downward)"),
    ("Breedte", "Width"),
    ("Breedte doorsnede", "Section width"),
    ("Hoek", "Angle"),
    ("Hoogte", "Height"),
    ("Lengte", "Length"),
    ("Uitgaande diameter", "Outgoing diameter"),
    ("HDPE", "HDPE"),
    ("HDPE-SDR17", "HDPE-SDR17"),
    ("PE", "PE"),
    ("PP", "PP"),
    ("PVC", "PVC"),
    ("asfalt", "asphalt"),
    ("asfalt-deklaag", "asphalt surface course"),
    ("asfalt-rood", "red asphalt"),
    ("asfalt-tussenlaag", "asphalt binder course"),
    ("baksteen-halfsteens", "brick, stretcher bond"),
    ("baksteen-keperverband", "brick, herringbone bond"),
    ("beton", "concrete"),
    ("compost-drainagezand", "compost and drainage sand"),
    ("drainagezand", "drainage sand"),
    ("glasvezel", "optical fibre"),
    ("grasbeton", "grass concrete"),
    ("grind", "gravel"),
    ("halfverharding", "unbound surfacing"),
    ("houtsnippers", "wood chips"),
    ("infiltratie", "infiltration"),
    ("inspectieput", "manhole"),
    ("kabel", "cable"),
    ("kabel-4x10", "cable 4x10"),
    ("kabel-4x16", "cable 4x16"),
    ("kabel-4x2.5", "cable 4x2.5"),
    ("kabel-4x25", "cable 4x25"),
    ("menggranulaat", "recycled aggregate"),
    ("oever", "bank"),
    ("ondergrond", "subsoil"),
    ("persleiding", "pressure main"),
    ("sleufaanvulling", "trench backfill"),
    ("straatbaksteen", "clay pavers"),
    ("straatlaag", "laying course"),
    ("watervoerend-zand", "water-bearing sand"),
    ("zandbed", "sand bed"),
    (
        "Bronvarianten grasbeton: 100 mm op blad 03 versus 120 mm in TO; kies expliciet.",
        "Sources differ on grass concrete: 100 mm on sheet 03, 120 mm in the technical design; choose explicitly.",
    ),
    (
        "Afschot projectreferentie: TO circa 5 mm/m; blad 02 voor Ø75 3 mm/m. Nul is geen ontwerpkeuze: stel de waarde expliciet in.",
        "Fall in the reference project: about 5 mm/m in the technical design, 3 mm/m on sheet 02 for Ø75. Zero is not a design choice: set the value explicitly.",
    ),
];

fn english(stored: &str) -> Option<&'static str> {
    ENGLISH.iter().find(|(dutch, _)| *dutch == stored).map(|(_, english)| *english)
}

pub fn in_words(stored: &str) -> &str {
    english(stored).map_or(stored, |english| tr(stored, english))
}

pub(super) struct Numbered {
    parts: Vec<(String, bool)>,
}

impl Numbered {
    pub fn of(name: &str) -> Numbered {
        let letters: Vec<char> = name.chars().collect();
        let is_digit = |at: usize| letters.get(at).is_some_and(char::is_ascii_digit);
        let is_of_a_number = |at: usize| is_digit(at) || matches!(letters[at], '.' | ',') && at > 0 && is_digit(at - 1) && is_digit(at + 1);
        let mut parts: Vec<(String, bool)> = Vec::new();
        for (at, letter) in letters.iter().enumerate() {
            let is_number = is_of_a_number(at);
            match parts.last_mut() {
                Some((part, was)) if *was == is_number => part.push(*letter),
                _ => parts.push((letter.to_string(), is_number)),
            }
        }
        Numbered { parts }
    }

    pub fn puts_in_place_of(&mut self, usual: f64, now: &str) -> bool {
        let says_it = |part: &str| part.replace(',', ".").parse::<f64>().is_ok_and(|value| (value - usual).abs() < 1e-6);
        let Some(part) = self.parts.iter_mut().find(|(part, is_free)| *is_free && says_it(part)) else { return false };
        *part = (now.to_owned(), false);
        true
    }

    pub fn told(&self) -> String {
        self.parts.iter().map(|(part, _)| part.as_str()).collect()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_word_the_library_shows_has_an_english_one() {
        const THE_SAME_IN_BOTH: [&str; 3] = ["hdpe", "water", "data"];
        for item in super::super::catalog().unwrap() {
            let words = |name: &str| -> Vec<String> { name.to_lowercase().split(|c: char| !c.is_alphabetic()).filter(|w| w.len() > 3).map(str::to_string).collect() };
            let english = words(&item.name_en);
            for word in words(&item.name_nl).iter().filter(|w| !THE_SAME_IN_BOTH.contains(&w.as_str())) {
                assert!(!english.contains(word), "{}: {word} in {}", item.id, item.name_en);
            }
            assert_ne!(item.name_nl, item.name_en, "{}", item.id);
            let layers = item.layers.iter().chain(&item.components).map(|l| &l.material);
            let labels = item.parameters.iter().map(|p| &p.label);
            for word in [&item.category, &item.material].into_iter().chain(layers).chain(labels).chain(&item.conflicts).filter(|w| !w.is_empty()) {
                assert!(super::english(word).is_some(), "{}: {word}", item.id);
            }
        }
    }
}
