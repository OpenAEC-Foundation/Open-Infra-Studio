use super::*;
use ocs_plugin_api::dialog::SketchItem;

pub(super) fn map(points: &Coordinates, site: &Site) -> (Vec<SketchItem>, String) {
    let Some((x, y)) = points.pair() else { return (vec![], tr("Kies twee verschillende kolommen.", "Choose two different columns.").into()) };
    let crs = points.crs();
    let Ok(transform) = crate::gis::crs::Transformer::new(&crs, &site.crs) else {
        return (vec![], tr("Vul de EPSG-code van het bestand in.", "Enter the EPSG code of the file.").into());
    };
    let rows: Vec<_> = x
        .samples
        .iter()
        .zip(&y.samples)
        .filter_map(|(left, right)| {
            let at = transform.probe([(*left)?, (*right)?]).ok()?;
            crate::gis::vector::inside(at, site.bbox()).then(|| serde_json::json!({"geometry":{"type":"Point","coordinates":at}}))
        })
        .collect();
    let count = rows.len();
    let items = sample::outlines(forms::Preview { rows, crs: site.crs.clone(), ..Default::default() }, site).map(|s| s.lines).unwrap_or_default();
    let note = if count == 0 {
        tr(
            "Geen voorbeeldpunten in het projectgebied. Controleer de keuze hierboven.",
            "No sample points in the project area. Check the choices above.",
        )
        .into()
    } else {
        format!(
            "{count} {}",
            tr("voorbeeldpunten in het projectgebied. Klopt de ligging?", "sample points in the project area. Are they in the right place?")
        )
    };
    (items, note)
}

pub(super) fn layout(d: DialogDef, points: &Coordinates, site: &Site) -> DialogDef {
    let (items, note) = map(points, site);
    let pick = |id: &str, title: &str, selected: usize| Control::Choice {
        id: id.into(),
        label: title.into(),
        options: std::iter::once(tr("Kies een kolom", "Choose a column").into())
            .chain(points.columns.iter().map(|column| {
                let values = column.samples.iter().flatten().take(2).map(ToString::to_string).collect::<Vec<_>>().join(", ");
                format!("{} · {}", compact(&column.name, 20), compact(&values, 21))
            }))
            .collect(),
        default_index: selected.wrapping_add(1),
    };
    let (title, mut fields) = if points.in_a_table {
        let fields = vec![
            pick("X", tr("X of lengtegraad", "X or longitude"), points.x),
            pick("Y", tr("Y of breedtegraad", "Y or latitude"), points.y),
        ];
        (tr("Waar liggen de punten?", "Where are the points?"), fields)
    } else {
        let why = tr(
            "Dit bestand zegt niet in welk coördinatenstelsel het staat. Kies het stelsel dat de aanbieder gebruikt.",
            "This file does not say which coordinate system it uses. Choose the system the provider uses.",
        );
        (tr("In welk stelsel staat dit bestand?", "Which system does this file use?"), vec![muted(why)])
    };
    fields.push(
        Control::Choice {
            id: "system".into(),
            label: tr("Coördinatenstelsel", "Coordinate system").into(),
            options: points
                .systems
                .iter()
                .map(|code| {
                    if code == "EPSG:4326" {
                        tr("Graden, lengte en breedte", "Degrees, longitude and latitude").to_owned()
                    } else {
                        format!("{} ({code})", tr("Stelsel van het project", "Project system"))
                    }
                })
                .chain([tr("Ander stelsel…", "Another system…").into()])
                .collect(),
            default_index: points.system,
        },
    );
    if points.system == points.systems.len() {
        fields.push(text("CRS", "EPSG", &points.other));
    }
    d.with_control(Control::row(vec![button("back", tr("Terug", "Back")), heading(title)]))
        .with_control(project(site))
        .with_row(
            DialogRow::new(vec![half(vec![Control::Sketch { id: "site".into(), width: 272., height: 202., items }]), half(fields)])
                .with_align_v(VerticalAlign::Top),
        )
        .with_control(label("notice", note))
}
