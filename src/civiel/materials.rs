use super::corridor::{nlcs_id, NlcsId, PartKind};

#[derive(Clone, Copy, PartialEq)]
enum Role {
    Surfacing,
    Foundation,
}
use Role::{Foundation, Surfacing};

const MATERIALS: &[(&[&str], &str, Role)] = &[
    (&["grasbeton", "grasklinker", "graskei", "grass concrete"], "HALFVERHARDING_GRASBETONSTEEN", Surfacing),
    (&["granulaat", "agrac", "granulate", "aggregate"], "FUNDERING_GRANULAAT", Foundation),
    (&["puin"], "HALFVERHARDING_PUIN", Foundation),
    (&["zandcement", "sand cement"], "FUNDERING_ZANDCEMENTSTABILISATIE", Foundation),
    (&["schuimbeton", "foamed concrete"], "FUNDERING_SCHUIMBETON", Foundation),
    (&[" eps "], "FUNDERING_EPS", Foundation),
    (&[" bims "], "FUNDERING_BIMS", Foundation),
    (&[" slakken "], "FUNDERING_SLAKKEN", Foundation),
    (&[" sub base ", " subbase "], "FUNDERING", Foundation),
    (&["zoab", "porous asphalt"], "GESLOTENVERHARDING_ASFALT_ZOAB", Surfacing),
    (&["asfalt", "asphalt", " ac ", " sma ", " surf ", " bin "], "GESLOTENVERHARDING_ASFALT", Surfacing),
    (&["betonstraatsteen", "betonstraatstenen", "betonklinker", "betonsteen", "betonstenen", " bss ", "concrete block", "concrete pav", "concrete brick"], "OPENVERHARDING_BETONSTRAATSTEEN", Surfacing),
    (&["baksteen", "gebakken", "kleiklinker", "kleisteen", "clay pav", "clay block", " brick"], "OPENVERHARDING_STRAATBAKSTEEN", Surfacing),
    (&["stelcon"], "OPENVERHARDING_BETONELEMENT", Surfacing),
    (&["tegel", " tile", " flags "], "OPENVERHARDING_TEGEL", Surfacing),
    (&["kalkzandsteen"], "OPENVERHARDING_KALKZANDSTEEN", Surfacing),
    (&["natuursteen", "zandsteen", "sandstone", "graniet", "kinderkop", "natural stone", "granite", "cobble"], "OPENVERHARDING_NATUURSTEEN", Surfacing),
    (&["klinker", " pavers ", "block paving"], "OPENVERHARDING", Surfacing),
    (&["beton", "concrete"], "GESLOTENVERHARDING_BETON", Surfacing),
    (&["grind", " gravel "], "HALFVERHARDING_GRIND", Surfacing),
    (&["schelp", " shells "], "HALFVERHARDING_SCHELP", Surfacing),
    (&["halfverharding"], "HALFVERHARDING", Surfacing),
    (&["straatlaag", "laying course"], "FUNDERING_ZAND", Surfacing),
    (&["brekerzand", "straatzand"], "FUNDERING_ZAND", Surfacing),
    (&["zand", " sand "], "FUNDERING_ZAND", Foundation),
    (&["fundering", "foundation", "cunet"], "FUNDERING", Foundation),
];

const ASPHALT_COURSES: &[(&[&str], &str)] = &[
    (&["rood", " red "], "ROOD"),
    (&["deklaag", " surf ", "surface course"], "DEKLAAG"),
    (&["tussenlaag", " bin ", "binder"], "TUSSENLAAG"),
    (&["onderlaag", " base "], "ONDERLAAG"),
];

const KERBS: &[(&[&str], &str)] = &[
    (&["opsluit"], "OPSLUITBAND"),
    (&["rotonde"], "ROTONDEBLOK"),
    (&["inrit"], "INRITBAND"),
    (&["rijwielpad", "fietspad"], "RIJWIELPADBAND"),
    (&["gazon"], "GAZONBAND"),
    (&["trottoir"], "TROTTOIRBAND"),
];

fn words(text: &str) -> String {
    let separated: String = text.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    format!(" {} ", separated.split_whitespace().collect::<Vec<_>>().join(" "))
}

fn says(text: &str, any: &[&str]) -> bool {
    any.iter().any(|word| text.contains(word))
}

fn known(text: &str) -> Option<(&'static str, Role)> {
    MATERIALS.iter().find(|(any, ..)| says(text, any)).map(|(_, object, role)| (*object, *role))
}

pub fn layer_of(material: &str) -> Option<NlcsId> {
    let text = words(material);
    let (object, _) = match known(&text) {
        Some(found) => found,
        None => return says(&text, &[" gras"]).then(|| nlcs_id("GR", "GRAS_BERM")),
    };
    let course = ASPHALT_COURSES.iter().find(|(any, _)| object == "GESLOTENVERHARDING_ASFALT" && says(&text, any));
    Some(match course {
        Some((_, course)) => nlcs_id("VH", &format!("{object}_{course}")),
        None => nlcs_id("VH", object),
    })
}

pub fn is_surfacing(material: &str) -> bool {
    let text = words(material);
    !says(&text, &["fundering", "foundation", "cunet", "zandbed"]) && known(&text).is_none_or(|(_, role)| role == Surfacing)
}

pub fn kerb_layer(name: &str) -> NlcsId {
    if name == PartKind::Kerb.name() {
        return PartKind::Kerb.default_surface();
    }
    let text = words(name);
    match KERBS.iter().find(|(any, _)| says(&text, any)) {
        Some((_, kerb)) => nlcs_id("VH", &format!("KANTOPSLUITING_{kerb}")),
        None => nlcs_id("VH", "KANTOPSLUITING"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_never_lands_on_the_layer_of_another_material() {
        let vh = |object: &str| Some(nlcs_id("VH", object)).filter(|id| *id != 0).expect(object);
        for (word, object) in [
            ("gebakken klinkers", "OPENVERHARDING_STRAATBAKSTEEN"),
            ("clay pavers", "OPENVERHARDING_STRAATBAKSTEEN"),
            ("betonstraatstenen", "OPENVERHARDING_BETONSTRAATSTEEN"),
            ("concrete blocks", "OPENVERHARDING_BETONSTRAATSTEEN"),
            ("concrete bricks", "OPENVERHARDING_BETONSTRAATSTEEN"),
            ("klinkers", "OPENVERHARDING"),
            ("grasklinkers", "HALFVERHARDING_GRASBETONSTEEN"),
            ("graniet", "OPENVERHARDING_NATUURSTEEN"),
            ("asphalt", "GESLOTENVERHARDING_ASFALT"),
            ("gravel sub-base", "FUNDERING"),
            ("betonpuin", "HALFVERHARDING_PUIN"),
            ("zandsteen", "OPENVERHARDING_NATUURSTEEN"),
        ] {
            assert_eq!(layer_of(word), Some(vh(object)), "{word}");
        }
        for (_, object, _) in MATERIALS {
            vh(object);
        }
        for (_, course) in ASPHALT_COURSES {
            vh(&format!("GESLOTENVERHARDING_ASFALT_{course}"));
        }
        for unknown in ["xyz", "boomschors", "steps", "kunstgras", "clay"] {
            assert_eq!(layer_of(unknown), None, "{unknown}");
        }
        assert_ne!(kerb_layer("granieten band"), kerb_layer("trottoirband 13/15x25"));
    }
}
