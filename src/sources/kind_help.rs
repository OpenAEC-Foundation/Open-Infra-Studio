use serde::de::DeserializeOwned;
use serde_json::{json, Map, Value as Json};

use crate::lang::tr;
use crate::sources::form::{self, Subject};
use crate::sources::form_file::{allowed, keys_of_a_kind};
use crate::things::kinds::{Base, Body, Count, Kind, LineEnd, Plan, Quantity, Section, Shape, SymbolShape, ValueType};

const EXAMPLE: &str = r#"{
  "kind": "earthquake",
  "revision": 1,
  "name": {"en": "Earthquake", "nl": "Aardbeving"},
  "shape": "point",
  "subject": "subsurface",
  "properties": {
    "magnitude": {"name": {"en": "Magnitude", "nl": "Magnitude"}, "quantity": "number", "words": [["mag", "magnitude"]]},
    "depth": {"name": {"en": "Depth", "nl": "Diepte"}, "quantity": "length", "possible": [1, 800000]},
    "moment": {"name": {"en": "Time", "nl": "Tijdstip"}, "type": "date", "words": [["time", "date"]], "against": ["updated"]},
    "ground_speed": {"name": {"en": "Ground speed", "nl": "Grondsnelheid"}, "quantity": "number", "unit": "cm/s"},
    "review": {"name": {"en": "Reviewed", "nl": "Nagekeken"}, "type": "term", "terms": ["automatic", "reviewed"], "names": {"en": {"automatic": "by a computer", "reviewed": "by a person"}, "nl": {"automatic": "door een computer", "reviewed": "door een mens"}}}
  },
  "plan": [
    {"recipe": "symbol", "shape": "circle", "size_mm": {"by": "magnitude", "from": [[3, 2.5], [5, 5]], "otherwise": 1.5}},
    {"recipe": "label", "text": "M {magnitude}, {depth:km} km"}
  ],
  "count": [{"rule": "count", "by": ["review"]}]
}"#;

fn one_of<T: DeserializeOwned>() -> Vec<String> {
    allowed::<T>(&json!("?"))
}

fn tagged<T: DeserializeOwned>(tag: &str) -> Vec<String> {
    allowed::<T>(&json!({tag: "?"}))
}

fn recipe<T: DeserializeOwned>(tag: &str) -> Json {
    tagged::<T>(tag).into_iter().map(|name| {
        let keys = allowed::<T>(&json!({tag: name, "?": 0}));
        (name, json!(keys))
    }).collect::<Map<_, _>>().into()
}

fn of_a_kind(key: &str) -> &'static str {
    match key {
        "kind" => "the name in the file, also the file's name: kinds/<kind>@<revision>.json. Lowercase letters, digits, _ and -",
        "revision" => "1 for a new kind; every improvement is the next number in a new file",
        "name" => "{\"en\": …, \"nl\": …}; English is required",
        "shape" => "what one object is in the drawing",
        "properties" => "{\"<name>\": {…}}: what is known of one object; the keys are under property",
        "relations" => "{\"<role>\": \"<kind>\"}: which other object it belongs to, such as {\"end_manhole\": \"manhole\"}",
        "roles" => "{\"<role>\": {\"name\", \"words\", \"end\"}}: the name of a relation and the words a field for it is recognised by",
        "bind" => "a point drawn as a circle of its true size: {\"entity\": \"circle\", \"radius\": {\"half_of\": \"<length>\", \"placeholder\": 0.5}}; placeholder is the radius in metres while the size is unknown",
        "plan" => "what is drawn beside the geometry itself: a list of recipes, under plan_recipes",
        "section" => "how it stands in a section and in 3D: one recipe, under section_recipes. Leave it out for something that is only seen from above",
        "count" => "how the quantity list counts it: one or more rules, under count_rules; by names the properties it is split by",
        "ifc" => "{\"class\": \"IfcBuiltElement\", \"body\": <the recipe of section>}: only with a section",
        "subject" => "the heading it stands under in the Sources panel",
        "geometry_defined" => "{\"en\": …}: what the drawn geometry is exactly, when a form must prove it, such as the edge of the roof and not of the wall",
        "cut_at_area" => "true: a line or an area is cut at the edge of the project area",
        "text_only" => "true: a point that is nothing but its label, such as a name on a map",
        _ => "",
    }
}

fn of_a_property(key: &str) -> &'static str {
    match key {
        "name" => "{\"en\": …, \"nl\": …}: as people read it",
        "type" => "leave out for a number; date for a day or a moment, text for free words, term for a word from terms, table for columns",
        "quantity" => "only for a number, and required there. length is kept in m, elevation in m with a height reference, area in m2, angle in rad, flow in m3/s; the form says the supplier's unit and the program converts. number is anything else",
        "unit" => "only with quantity number: any unit, written as people should read it, such as km/h, cm/s, dB or W/m2. A unit the program does not know is shown as it stands and converted to nothing",
        "terms" => "for type term: the words the kind knows, lowercase, such as [\"automatic\", \"reviewed\"]; the form maps the supplier's words to them",
        "names" => "{\"en\": {\"<term>\": \"<as people read it>\"}}",
        "columns" => "for type table: {\"<column>\": {…}}, each written as a property",
        "words" => "how a supplier's field for it is recognised: a list of groups, [[\"mag\", \"magnitude\"]]. A field fits when its name has a word of every group. Lowercase, no accents, one word at a time. Left out, the words of the property's own name count",
        "against" => "words that say a field is something else, such as [\"updated\"] for the moment of an earthquake",
        "possible" => "for a length: [smallest, largest] in m that a real object can have, such as [0.05, 5]; what lies outside becomes unknown. Leave it out when you do not know",
        "plausible" => "for a length: [lowest, highest] in m that is usual; the check uses it to see that the form names the wrong unit. It changes no value",
        "sum_of" => "two properties that add up to this one, such as [\"invert\", \"height\"]; the program fills in the third when it knows two",
        "times" => "[\"<length>\", 1.5]: this length is another one times a number",
        "at_least" => "{\"of\": \"<length>\", \"times\": 1, \"power\": 1, \"ground\": {\"en\": \"<why>\"}}: this length cannot be less than times × of^power",
        "end" => "for a line: the value belongs to that end of it",
        "defined" => "{\"en\": …}: what it means exactly, when a form must prove that the supplier means the same",
        "reading" => "true: a value that is measured again and again, such as a water level; an update tells its changes apart from the others",
        "of" => "for a date or a term: the number of this kind that it belongs to",
        _ => "",
    }
}

fn explained(keys: Vec<String>, says: fn(&str) -> &'static str) -> Json {
    keys.into_iter().map(|key| {
        let said = json!(says(&key));
        (key, said)
    }).collect::<Map<_, _>>().into()
}

pub fn written_as() -> Result<Json, String> {
    let example = Kind::parse(EXAMPLE)?;
    let (kind, property) = keys_of_a_kind();
    Ok(json!({
        "example": serde_json::from_str::<Json>(EXAMPLE).map_err(|e| e.to_string())?,
        "example_reads": example.properties.iter().map(|(name, property)| (name.clone(), json!(property.units_it_reads()))).collect::<Map<_, _>>(),
        "kind": explained(kind, of_a_kind),
        "property": explained(property, of_a_property),
        "one_of": {
            "shape": one_of::<Shape>(),
            "type": one_of::<ValueType>(),
            "quantity": one_of::<Quantity>(),
            "subject": form::subjects().iter().map(|subject: &Subject| json!(subject)).collect::<Vec<_>>(),
            "end": one_of::<LineEnd>(),
            "symbol shape": one_of::<SymbolShape>(),
            "base": one_of::<Base>(),
            "ifc body": one_of::<Body>(),
        },
        "plan_recipes": {
            "keys": recipe::<Plan>("recipe"),
            "label": "text beside the object: {property} is filled in, {property:unit} in that unit, {level:datum} names the height reference. Where a value is unknown the label says so. rotation names an angle",
            "hatch": "fills an area",
            "outline": "draws a point at its true size on the ground; needs a section of recipe point_vertical that names size, or outline (a term of round, square, rectangular) with width and length",
            "symbol": "draws a point as a sign that keeps its size on paper, at any scale: size_mm is a number of mm, or {\"by\": \"<number>\", \"from\": [[3, 2.5], [5, 5]], \"otherwise\": 1.5}: from magnitude 3 on 2.5 mm, from 5 on 5 mm, and 1.5 mm below that or when it is unknown. The scale of the paper belongs to the drawing: 1:500 until GIS_THINGS_VIEW SCALE=50000 sets another. Without it a point of unknown size is a small circle",
        },
        "section_recipes": recipe::<Section>("recipe"),
        "count_rules": recipe::<Count>("rule"),
        "next": "write it as kinds/<kind>@1.json beside your form, or give the path at once: >GIS_FORM_DRAFT ADDRESS=<address or file> KIND=<that file> BY=<you>. GIS_FORM_DRAFT reads the kind and says what is wrong in it",
    }))
}

pub fn one(kind: &Kind) -> Json {
    json!({"kind": kind.id(), "written": kind, "how": tr("zo staat deze soort in het programma; KIND=new geeft een voorbeeld met uitleg van elke sleutel", "this is how the program holds this kind; KIND=new gives an example with every key explained")})
}
