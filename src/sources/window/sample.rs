use super::*;
use crate::gis::crs::Transformer;
use crate::sources::{
    draft, draft_copy,
    fetch::{self, Area},
    forms, meaning, personal,
};
use ocs_plugin_api::dialog::SketchItem;
use serde_json::Value as Json;

#[derive(Default)]
pub(super) struct Sample {
    pub crs: String,
    pub count: usize,
    pub complete: bool,
    pub total: Option<u64>,
    pub left_out: Vec<String>,
    pub much: Option<u64>,
    pub visible: usize,
    pub picture: Option<picture::Picture>,
    pub lines: Vec<SketchItem>,
    places: Vec<(usize, [f32; 2], f32)>,
    pub rows: Vec<Json>,
}

impl Sample {
    pub fn caption(&self, form: &Form) -> String {
        if let Some(pic) = &self.picture {
            return pic.caption.clone();
        }
        if form.delivery != Delivery::Objects {
            return tr("Geen voorbeeld beschikbaar", "No preview available").into();
        }
        let kind = form.meaning.as_ref().and_then(|m| m.kind.as_deref());
        let count = self.count as u64;
        let mut line = if self.complete && self.total.is_none_or(|n| n <= count) {
            format!("{} · {}", tr("Voorbeeld", "Preview"), counted(kind, count))
        } else if let Some(total) = self.total.filter(|&total| total > count) {
            format!("{} · {count} {} {}", tr("Steekproef", "Sample"), tr("van", "of"), counted(kind, total))
        } else {
            format!("{} · {}", tr("Steekproef", "Sample"), counted(kind, count))
        };
        if self.visible == 0 {
            line.push_str(tr(". Geen voorbeeld in het projectgebied.", ". Nothing in the preview for this area."))
        } else if self.visible < self.count {
            line.push_str(&format!(". {} {}", self.visible, tr("zichtbaar in het voorbeeld.", "visible in the preview.")))
        }
        line
    }

    pub fn draw(&self, form: &Form, selected: usize) -> Vec<SketchItem> {
        let mut lines = self.lines.clone();
        let preview = questions::column(form, selected);
        let mut labels = HashMap::new();
        if preview.is_none() && form.questions.is_empty() {
            let Some(layer) = form.layers.first() else { return lines };
            let Ok(outcome) = meaning::objects(form, &layer.name, &form.kinds, &self.rows) else { return lines };
            for thing in outcome.things {
                let Some(kind) = form.kinds.get(&thing.kind) else { continue };
                let word = crate::things::views::plan::label_text(kind, &draft::language(), &|key| thing.value(kind, key));
                labels.insert(thing.row, word);
            }
        }
        let mut used = Vec::<[f32; 4]>::new();
        for &(i, [x, y], room) in &self.places {
            let word = preview.and_then(|field| meaning::text(&self.rows[i]["properties"][field])).or_else(|| labels.remove(&i));
            let Some(mut text) = word.filter(|s| !s.is_empty()) else { continue };
            if preview.is_some_and(|field| form.draft_columns.get(field).is_some_and(|c| c.range.is_some())) {
                text = personal::number(&text);
            }
            let point = self.rows[i]["geometry"]["type"].as_str().is_some_and(|kind| kind.ends_with("Point"));
            let size = if point { 8. } else { 10. };
            let half = 0.28 * size * text.chars().count() as f32;
            if half + 1. > room {
                continue;
            }
            let fits = |[l, t, r, b]: [f32; 4]| {
                l >= 2.
                    && t >= 2.
                    && r <= 270.
                    && b <= 200.
                    && used.iter().all(|a| l >= a[2] + 2. || r <= a[0] - 2. || t >= a[3] + 2. || b <= a[1] - 2.)
            };
            let mut bounds = [x - half, y - 6., x + half, y + 6.];
            if point && !fits(bounds) {
                bounds = [x - half, y + 16., x + half, y + 28.];
            }
            if !fits(bounds) {
                continue;
            }
            used.push(bounds);
            let [l, t, _, _] = bounds;
            lines.push(SketchItem::Text { at: [l, t], text, size, color: None });
            if lines.len() >= 4096 {
                break;
            }
        }
        lines
    }
}
fn space_for_label(rings: &[Vec<[f64; 2]>], [x, y]: [f64; 2], scale: f64) -> f32 {
    let band = [x - 136. / scale, y - 7. / scale, x + 136. / scale, y + 7. / scale];
    let mut room = 136.;
    for ring in rings {
        for (&a, &b) in ring.iter().zip(ring.iter().cycle().skip(1)) {
            let Some((start, end)) = crate::gis::vector::span_inside(a, b, band) else { continue };
            let [left, right] = [start, end].map(|t| (a[0] - x + (b[0] - a[0]) * t) * scale);
            if left * right <= 0. {
                return 0.;
            }
            room = f64::min(room, left.abs().min(right.abs()));
        }
    }
    room as f32
}

pub(super) fn outlines(preview: forms::Preview, site: &Site) -> Result<Sample, String> {
    let forms::Preview { rows, crs, total, left_out, much } = preview;
    let to = Transformer::new(&crs, &site.crs)?;
    let [w, s, e, n] = site.bbox();
    let scale = (229. / (e - w)).min(169. / (n - s));
    let width = ((e - w) * scale / 2.) as f32;
    let height = ((n - s) * scale / 2.) as f32;
    let screen = |[x, y]: [f64; 2]| [(136. + (x - (e + w) / 2.) * scale) as f32, (101. - (y - (n + s) / 2.) * scale) as f32];
    let mut lines = Vec::new();
    let mut places = Vec::new();
    let mut visible = 0;
    let colour = Some([18, 124, 122]);
    let project = |point: &Json| to.probe([point[0].as_f64().ok_or("X")?, point[1].as_f64().ok_or("Y")?]);
    for (i, row) in rows.iter().enumerate() {
        if lines.len() >= 3900 {
            break;
        }
        let before = lines.len();
        let geometry = &row["geometry"];
        let coords = &geometry["coordinates"];
        let kind = geometry["type"].as_str().unwrap_or_default();
        let multiple = kind.starts_with("Multi");
        let parts = if multiple { coords.as_array().into_iter().flatten().collect() } else { vec![coords] };
        let mut polygons = Vec::new();
        let mut clipped = Vec::new();
        for part in parts {
            if lines.len() >= 3900 {
                break;
            }
            match kind.trim_start_matches("Multi") {
                "Point" => {
                    let point = project(part)?;
                    if !crate::gis::vector::inside(point, site.bbox()) {
                        continue;
                    }
                    let [x, y] = screen(point);
                    lines.push(SketchItem::Arc { center: [x, y], radius: 3., start: 0., end: 360., color: colour });
                    places.push((i, [x, y - 11.], 52.));
                }
                "LineString" => {
                    let points = part.as_array().into_iter().flatten().map(project).collect::<Result<Vec<_>, _>>()?;
                    if let Some((mid, _)) = crate::emit::label_spot(&points) {
                        let [x, y] = screen(mid);
                        places.push((i, [x, y - 8.], 72.));
                    }
                    for edge in points.windows(2) {
                        let [a, b] = [edge[0], edge[1]];
                        if let Some((u, v)) = crate::gis::vector::span_inside(a, b, site.bbox()) {
                            let [from, to] = [u, v].map(|f| screen([a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f]));
                            lines.push(SketchItem::Line { from, to, color: colour });
                            if lines.len() >= 3900 {
                                break;
                            }
                        }
                    }
                }
                "Polygon" => {
                    let rings = part
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|ring| ring.as_array().into_iter().flatten().map(project).collect::<Result<Vec<_>, _>>())
                        .collect::<Result<Vec<_>, _>>()?;
                    let visible = crate::gis::vector::clip_area(&crate::gis::vector::oriented(&rings), site.bbox());
                    polygons.push(rings);
                    clipped.extend(crate::gis::vector::polygons_of(visible.clone()));
                    for ring in visible {
                        if lines.len() >= 3900 {
                            break;
                        }
                        lines.push(SketchItem::Polyline { points: ring.into_iter().map(screen).collect(), closed: true, color: colour });
                    }
                }
                _ => {}
            }
        }
        if !clipped.is_empty() {
            use crate::things::views::plan::area_anchor;
            let at = area_anchor(&polygons).filter(|p| crate::gis::vector::inside(*p, site.bbox()));
            if let Some(point) = at.or_else(|| area_anchor(&clipped)) {
                if let Some(part) = clipped.iter().find(|rings| crate::gis::vector::point_in_ring(point, &rings[0])) {
                    places.push((i, screen(point), space_for_label(part, point, scale)));
                }
            }
        }
        visible += usize::from(lines.len() > before);
    }
    lines.push(SketchItem::Polyline {
        points: vec![[136. - width, 101. - height], [136. + width, 101. - height], [136. + width, 101. + height], [136. - width, 101. + height]],
        closed: true,
        color: Some([220, 85, 24]),
    });
    Ok(Sample { picture: None, complete: false, count: rows.len(), total, left_out, much, visible, rows, crs, lines, places })
}

pub(super) struct Session {
    pub form: Form,
    pub sample: Sample,
}

fn hide_private_samples(form: &Form, rows: &mut [Json]) {
    for row in rows {
        if let Some(properties) = row.get_mut("properties").and_then(Json::as_object_mut) {
            properties.retain(|name, value| {
                form.draft_columns.get(name).is_none_or(|c| c.selectable(name)) && !crate::sources::people::tells_of_a_person(value)
            });
        }
    }
}

impl Session {
    pub fn to_fetch(&self) -> Option<String> {
        let bytes = self.sample.much.filter(|&bytes| !draft_copy::holds(&self.form, bytes))?;
        Some(fetch::megabytes(bytes))
    }

    pub fn read(args: &Args, resume: Option<String>, names_files: bool, site: &Site, cancelled: &dyn Fn() -> bool) -> Result<Self, Failure> {
        let area = Area { crs: site.crs.clone(), bbox: site.bbox() };
        let mut preview = forms::Preview::default();
        let mut complete = false;
        let form = if let Some(id) = resume {
            let (mut form, _) = store::draft_at(&id)?;
            if form.delivery == Delivery::Objects {
                let (delivery, much) = forms::resume_sample(&mut form, area, cancelled)?;
                complete = delivery.complete;
                preview = forms::Preview { left_out: delivery.rows_left_out().in_full(), total: delivery.count, rows: delivery.features, crs: delivery.crs, much };
            }
            form
        } else {
            store::no_key_in(args)?;
            if args.str("CRS").is_none() && !names_files {
                let table = forms::table_for_draft(args.str("ADDRESS").unwrap_or_default(), true, cancelled)?;
                if let Some(points) = table.and_then(|table| Coordinates::read(&table, &area)) {
                    return Err(Failure::Coordinates(points));
                }
            }
            let info = forms::draft_form(args, Some(area.clone()), true, cancelled, Some(&mut preview)).map_err(|why| {
                let places = serde_json::from_value::<Vec<[f64; 2]>>(why.data["places"].clone());
                places.map_or_else(|_| Failure::from(why), |places| Failure::Coordinates(Coordinates::of_places(&places, &area)))
            })?;
            complete = info["sample"]["complete"].as_bool().unwrap_or(false);
            store::draft_at(info["form"].as_str().ok_or_else(|| "Source".to_owned())?)?.0
        };
        let sample = if form.delivery == Delivery::Objects {
            hide_private_samples(&form, &mut preview.rows);
            let mut sample = outlines(preview, site)?;
            sample.complete = complete;
            sample
        } else {
            let picture =
                matches!(form.delivery, Delivery::Image | Delivery::Heights).then(|| picture::read(&form, site, cancelled)).transpose()?;
            Sample { picture, crs: form.crs.clone().unwrap_or_else(|| site.crs.clone()), ..Default::default() }
        };
        Ok(Self { form, sample })
    }
}
