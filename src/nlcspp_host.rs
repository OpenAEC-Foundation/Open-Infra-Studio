use std::collections::BTreeMap;

use nlcspp::{check, layer, model, xml, Delivery, Finding, Geom, Object};
use ocs_plugin_api::host::codec::entities::{Point, Polyline3D};
use ocs_plugin_api::host::codec::{CadDocument, EntityType, Vector3};

use crate::gis::crs::{Transformer, XY};
use crate::gis::site::Site;
use crate::lang::tr;
use crate::nlcs::LayerSpec;

pub fn is_delivery(path: &std::path::Path) -> bool {
    use std::io::Read;
    let mut head = vec![0u8; 4096];
    let n = std::fs::File::open(path).and_then(|mut f| f.read(&mut head)).unwrap_or(0);
    String::from_utf8_lossy(&head[..n]).contains("<NLCSnetbeheer")
}

pub(crate) fn spec(name: &str) -> LayerSpec {
    let parts = layer::parse(name).map(|l| l.parts).unwrap_or_default();
    let obj = (parts.len() >= 2).then(|| crate::nlcs::object_by_name("KL", &format!("{}_{}", parts[0], parts[1]))).flatten();
    let (color, rgb) = obj.map(|o| {
        let c = crate::nlcs::layer(o, crate::nlcs::Status::B, "OI", crate::nlcs::Element::G).color;
        (c, crate::nlcs::color_rgb(c))
    }).unwrap_or((7, (255, 255, 255)));
    LayerSpec { name: name.to_string(), color, rgb, true_color: None, lineweight: None, linetype: "Continuous".into(), object_id: 0 }
}

pub fn import(site: &Site, path: &std::path::Path, unit_factor: f64) -> Result<String, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let d = xml::read(&text)?;
    let op = d.operator.clone();
    let to_site = crate::gis::vector::data_to_site(site, "EPSG:28992", &[])?;
    let f = unit_factor;
    let to = |p: &[f64; 3]| -> Option<Vector3> {
        let q = to_site([p[0], p[1]])?;
        let d = site.to_drawing(q, f);
        Some(Vector3::new(d[0], d[1], p[2] * f))
    };
    let mut batch = crate::basisdata::Batch::new();
    let (mut drawn, mut no_rule) = (0usize, 0usize);
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    let mut kept: Vec<&Object> = Vec::new();
    let import = import_key();
    for o in &d.objects {
        let Some(g) = &o.geom else {
            kept.push(o);
            *kinds.entry(o.kind.clone()).or_insert(0) += 1;
            continue;
        };
        let name = match layer::for_object(o, op.as_deref()) {
            Some(n) => n,
            None => {
                no_rule += 1;
                format!("{}-OI-KL-{}-{}", layer::status_letter(o.get("Status").unwrap_or("BESTAAND")), o.kind.to_uppercase(), layer::element_of(Some(g)))
            }
        };
        let s = spec(&name);
        let mut pairs: Vec<(&str, String)> = vec![("bron", "NLCS++".into()), ("nlcspp_object", o.kind.clone()), (IMPORT, import.clone())];
        pairs.extend(o.attrs.iter().map(|(k, v)| (k.as_str(), v.clone())));
        let data = crate::bridge::object_data(pairs);
        let mut ents: Vec<EntityType> = Vec::new();
        match g {
            Geom::Point(p) => {
                if let Some(v) = to(p) {
                    ents.push(EntityType::Point(Point::from_coords(v.x, v.y, v.z)));
                    ents.extend(crate::emit::markers(&[[v.x, v.y]], &name, 0.25 * f, Some(&data)));
                }
            }
            Geom::Line(pts) => {
                let v: Vec<Vector3> = pts.iter().filter_map(to).collect();
                if v.len() >= 2 {
                    ents.push(EntityType::Polyline3D(Polyline3D::from_points(v).into()));
                }
            }
            Geom::Polygon(rings) => {
                for r in rings {
                    let v: Vec<Vector3> = r.iter().filter_map(to).collect();
                    if v.len() >= 3 {
                        let mut pl = Polyline3D::from_points(v);
                        pl.flags.closed = true;
                        ents.push(EntityType::Polyline3D(pl.into()));
                    }
                }
            }
        }
        if ents.is_empty() {
            continue;
        }
        for e in &mut ents {
            let c = e.common_mut();
            c.layer = name.clone();
            if c.extended_data.get_record(crate::bridge::XDATA_APP).is_none() {
                c.extended_data.add_record(data.clone());
            }
        }
        batch.push(&s, ents);
        drawn += 1;
        *kinds.entry(o.kind.clone()).or_insert(0) += 1;
    }
    let file = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let (written, layers) = batch.write_with("NLCS++", "NLCS++", format!("NLCS++ {file}"), Vec::new(), crate::gis::crs::position("EPSG:28992", &site.crs), |_| keep_relations(&import, &kept))?;
    let n = written.in_drawing();
    drawn += kept.len();
    let top: Vec<String> = {
        let mut v: Vec<(&String, &usize)> = kinds.iter().collect();
        v.sort_by(|a, b| b.1.cmp(a.1));
        v.iter().take(5).map(|(k, n)| format!("{n} {k}")).collect()
    };
    let mut msg = crate::lang::tr_format!(
        "NLCS++ {} (V{}{}): {drawn} {} → {n} elementen op {layers} lagen ({}).", "NLCS++ {} (V{}{}): {drawn} {} → {n} entities on {layers} layers ({}).",
        path.file_name().and_then(|n| n.to_str()).unwrap_or(""),
        d.version.as_deref().unwrap_or("?"),
        op.as_deref().map(|o| format!(", {o}")).unwrap_or_default(),
        tr("objecten", "objects"),
        top.join(", ")
    );
    if no_rule > 0 {
        msg.push_str(&format!(" {no_rule} {}", tr("objecten zonder laagregel: op een laag met hun objectnaam.", "objects without a layer rule: on a layer named after them.")));
    }
    Ok(written.tell(msg))
}

#[derive(Clone, Debug, Default)]
pub struct Project {
    pub nummer: String,
    pub aannemer: String,
    pub tekeningtype: String,
    pub volgnummer: Option<u32>,
    pub toelichting: String,
}

const IMPORT: &str = "nlcspp_levering";

fn import_key() -> String {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{t:x}-{}", N.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
}

const RELATIONS: &str = "NLCSPP";

fn relations() -> Result<Vec<(String, Object)>, String> {
    let Some(text) = crate::bridge::json_record_read(RELATIONS) else { return Ok(Vec::new()) };
    let v: Vec<(String, String, Vec<(String, String)>)> = serde_json::from_str(&text).map_err(|e| format!("OPENINFRA/{RELATIONS}: {e}"))?;
    Ok(v.into_iter().map(|(import, kind, attrs)| (import, Object { kind, attrs, ..Default::default() })).collect())
}

fn keep_relations(import: &str, new: &[&Object]) -> Result<(), String> {
    if new.is_empty() {
        return Ok(());
    }
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let mut all: Vec<(String, String, Vec<(String, String)>)> = relations()?.into_iter().map(|(i, o)| (i, o.kind, o.attrs)).collect();
    all.extend(new.iter().map(|o| (import.to_string(), o.kind.clone(), o.attrs.clone())));
    crate::bridge::json_record_write(RELATIONS, &serde_json::to_string(&all).map_err(|e| e.to_string())?)
}

fn take(o: &mut Object, k: &str) -> Option<String> {
    let i = o.attrs.iter().position(|(a, _)| a == k)?;
    Some(o.attrs.remove(i).1)
}

fn references(o: &Object) -> usize {
    model::model().object(&o.kind).map_or(0, |d| d.velden.iter().filter(|f| f.kind == "IDREF" && o.get(&f.name).is_some()).count())
}

fn with_ids(drawn: Vec<Object>, kept: Vec<(String, Object)>) -> (Vec<Object>, Vec<Finding>) {
    let mut objs = Vec::with_capacity(drawn.len() + kept.len());
    let mut source = Vec::with_capacity(drawn.len() + kept.len());
    for mut o in drawn {
        let import = take(&mut o, IMPORT).unwrap_or_default();
        source.push(take(&mut o, "ID").map(|id| (import, id)));
        let id = xml::xml_id("H", o.get("Handle").unwrap_or(""));
        o.set("ID", id);
        objs.push(o);
    }
    let first_kept = objs.len();
    for (i, (import, mut o)) in kept.into_iter().enumerate() {
        source.push(take(&mut o, "ID").map(|id| (import, id)));
        take(&mut o, "Handle");
        o.set("ID", format!("R{}", i + 1));
        objs.push(o);
    }
    let refs: Vec<usize> = objs.iter().map(references).collect();
    let mut gone = vec![false; objs.len()];
    let (delivered, dangling) = loop {
        let left: Vec<usize> = (0..objs.len()).filter(|&i| !gone[i]).collect();
        let mut trial: Vec<Object> = left.iter().map(|&i| objs[i].clone()).collect();
        let dangling = xml::relink(&mut trial, &left.iter().map(|&i| source[i].clone()).collect::<Vec<_>>());
        let more: Vec<usize> = left.iter().enumerate().filter(|&(j, &i)| i >= first_kept && refs[i] > 0 && dangling.iter().filter(|d| d.object == j).count() == refs[i]).map(|(_, &i)| i).collect();
        if more.is_empty() {
            break (trial, dangling);
        }
        for i in more {
            gone[i] = true;
        }
    };
    let label = |o: &Object| format!("{} {}", o.kind, o.get("Handle").or(o.get("ID")).unwrap_or(""));
    let mut findings = Vec::new();
    for d in &dangling {
        findings.push(Finding { level: nlcspp::Level::Waarschuwing, object: label(&delivered[d.object]), field: d.field.clone(), message: crate::lang::tr_format!("verwijst naar ID {}, dat niet in de tekening staat; de verwijzing wordt niet geleverd", "refers to ID {}, which is not in the drawing; the reference is not delivered", d.id) });
    }
    for (o, _) in objs.iter().zip(&gone).filter(|(_, g)| **g) {
        findings.push(Finding { level: nlcspp::Level::Waarschuwing, object: label(o), field: String::new(), message: crate::lang::tr("object zonder geometrie uit een import; de objecten waar het naar verwijst worden niet geleverd, dus dit object ook niet", "object without geometry from an import; the objects it refers to are not delivered, so neither is this one").into() });
    }
    (delivered, findings)
}

pub fn objects(doc: &CadDocument, site: &Site, unit_factor: f64, operator: &str) -> Result<Vec<(Object, String)>, String> {
    let feats = crate::geoexport::features(doc, site, unit_factor, &crate::geoexport::Options { annotation: true, ..Default::default() });
    let rd = (site.crs != "EPSG:28992").then(|| Transformer::new(&site.crs, "EPSG:28992")).transpose()?;
    let to_rd = |p: &[f64; 3]| -> [f64; 3] {
        match &rd {
            Some(t) => t.apply([p[0], p[1]]).map(|q| [q[0], q[1], p[2]]).unwrap_or(*p),
            None => *p,
        }
    };
    let m = model::model();
    let mut out: Vec<(Object, String)> = Vec::new();
    let mut seen_handles = std::collections::HashSet::new();
    for f in feats {
        let lay = f.props.get("laag").cloned().unwrap_or_default();
        let tagged = f.props.contains_key("nlcspp_object");
        if crate::profielkader::is_profile_data(&f.props) || (!tagged && (!lay.contains("-OI-KL-") || crate::nlcs::is_sheet_layer(&lay))) {
            continue;
        }
        let (kind, from_layer) = match f.props.get("nlcspp_object") {
            Some(k) => (k.clone(), Vec::new()),
            None => match layer::for_layer(&lay, Some(operator)) {
                Some((k, a)) => (k, a),
                None => continue,
            },
        };
        let Some(def) = m.object(&kind) else { continue };
        let handle = f.props.get("cad_handle").cloned().unwrap_or_default();
        if f.props.get("cad_type").map(String::as_str) == Some("cirkel") && def.geometrie.as_deref() == Some("point") {
            continue;
        }
        if !seen_handles.insert(handle.clone()) {
            continue;
        }
        let mut o = Object { kind: kind.clone(), srs: Some("EPSG:28992".into()), ..Default::default() };
        o.set("Handle", handle);
        let imported = f.props.contains_key("nlcspp_object");
        const OURS: [&str; 6] = ["bron", "nlcspp_object", "laag", "cad_type", "cad_handle", "tekst"];
        for (k, v) in &f.props {
            let model_field = def.velden.iter().any(|fd| &fd.name == k);
            let internal = OURS.contains(&k.as_str()) || k.starts_with("nlcs_") || k == "Handle" || k == "blok";
            if !internal && (model_field || imported) {
                o.set(k, v.clone());
            }
        }
        for (k, v) in from_layer {
            if o.get(&k).is_none() {
                o.set(&k, v);
            }
        }
        if o.get("Status").is_none() {
            let st = layer::parse(&lay).map(|l| match l.status.as_str() { "N" => "NIEUW", "R" => "REVISIE", "V" => "VERWIJDERD", _ => "BESTAAND" }).unwrap_or("BESTAAND");
            o.set("Status", st);
        }
        if o.get("Bedrijfstoestand").is_none() {
            o.set("Bedrijfstoestand", layer::parse(&lay).and_then(|l| l.toestand).unwrap_or_else(|| "IN BEDRIJF".into()));
        }
        o.geom = Some(match (&f.geom, def.geometrie.as_deref()) {
            (crate::geoexport::Geom::Point2D([x, y]), _) => Geom::Point(to_rd(&[*x, *y, 0.0])),
            (crate::geoexport::Geom::Point(p), _) => Geom::Point(to_rd(p)),
            (crate::geoexport::Geom::Line(v), Some("point")) => Geom::Point(to_rd(&v[0])),
            (crate::geoexport::Geom::Line(v), _) => Geom::Line(v.iter().map(to_rd).collect()),
            (crate::geoexport::Geom::Polygon(r), Some("curve")) => Geom::Line(r[0].iter().map(to_rd).collect()),
            (crate::geoexport::Geom::Polygon(r), _) => Geom::Polygon(r.iter().map(|ring| ring.iter().map(to_rd).collect()).collect()),
        });
        out.push((o, lay));
    }
    Ok(out)
}

pub fn language() -> check::Language {
    match crate::lang::current() {
        crate::lang::Lang::Nl => check::Language::Dutch,
        crate::lang::Lang::En => check::Language::English,
    }
}

pub fn delivery(doc: &CadDocument, site: &Site, unit_factor: f64, operator: &str, project: &Project) -> Result<(String, Vec<Finding>, usize), String> {
    let found = objects(doc, site, unit_factor, operator)?;
    let mut d = Delivery { root: "NLCSnetbeheer".into(), version: Some("12.1".into()), operator: Some(operator.to_string()), ..Default::default() };
    let mut p = Object { kind: "AprojectReferentie".into(), ..Default::default() };
    p.set("ID", "PROJECT");
    for (k, v) in [("Projectnummer", project.nummer.as_str()), ("NaamAannemer", project.aannemer.as_str()), ("Tekeningtype", project.tekeningtype.as_str()), ("Toelichting", project.toelichting.as_str())] {
        if !v.trim().is_empty() {
            p.set(k, v.trim());
        }
    }
    p.set("Netbeheerder", model::netbeheerder_value(operator));
    if let Some(n) = project.volgnummer {
        p.set("Volgnummer", n.to_string());
    }
    let b = site.bbox();
    let corners = [[b[0], b[1]], [b[2], b[1]], [b[2], b[3]], [b[0], b[3]]];
    let rd: Vec<[f64; 3]> = corners
        .iter()
        .map(|c| if site.crs == "EPSG:28992" { Ok([c[0], c[1], 0.0]) } else { crate::gis::crs::transform(&site.crs, "EPSG:28992", *c).map(|q: XY| [q[0], q[1], 0.0]) })
        .collect::<Result<_, _>>()?;
    p.geom = Some(Geom::Polygon(vec![rd]));
    d.project = Some(p);
    let mut findings = Vec::new();
    for (o, lay) in &found {
        if let Some(w) = check::check_layer(o, lay, Some(operator), language()) {
            findings.push(w);
        }
    }
    let (objects, refs) = with_ids(found.into_iter().map(|(o, _)| o).collect(), relations()?);
    let n = objects.len();
    d.objects = objects;
    findings.extend(refs);
    findings.extend(check::check(&d, Some(operator), language()));
    findings.sort_by(|a, b| a.level.cmp(&b.level).then(a.object.cmp(&b.object)));
    Ok((xml::write(&d, operator, "EPSG:28992"), findings, n))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delivery_files_are_recognised() {
        let dir = std::env::temp_dir().join(format!("oi-nlcspp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.xml"), dir.join("b.xml"));
        std::fs::write(&a, "<?xml version=\"1.0\"?>\n<NLCSnetbeheerEnexis xmlns=\"x\"/>").unwrap();
        std::fs::write(&b, "<?xml version=\"1.0\"?>\n<GebiedsinformatieLevering/>").unwrap();
        assert!(is_delivery(&a) && !is_delivery(&b));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_tagged_object_on_a_sheet_layer_is_found() {
        let mut site = Site::default();
        site.crs = "EPSG:28992".into();
        site.set_origin(104885.0, 425330.0).unwrap();
        site.absolute = false;
        site.width = 300.0;
        site.height = 200.0;
        let mut doc = CadDocument::new();
        let mut cable = ocs_plugin_api::host::codec::Line::from_points(Vector3::new(0.0, 0.0, 0.0), Vector3::new(10.0, 0.0, 0.0));
        cable.common.layer = "B-ZZ-KL-ET_LS-G".into();
        cable.common.extended_data.add_record(crate::bridge::object_data([("bron", "NLCS++".to_string()), ("nlcspp_object", "LSkabel".to_string())]));
        let _ = doc.add_entity(EntityType::Line(cable));
        for layer in ["B-ZZ-KL-ET_LS-G", "B-AL-ZZ-KADER-G"] {
            let mut l = ocs_plugin_api::host::codec::Line::from_points(Vector3::new(0.0, 5.0, 0.0), Vector3::new(10.0, 5.0, 0.0));
            l.common.layer = layer.into();
            let _ = doc.add_entity(EntityType::Line(l));
        }
        let mut plotted = ocs_plugin_api::host::codec::Line::from_points(Vector3::new(0.0, 8.0, 0.0), Vector3::new(1.0, 8.0, 0.0));
        plotted.common.layer = "N-OI-KL-ET_LS_AANSLUITNET_400 V_4x10Cu as10-G".into();
        plotted.common.extended_data.add_record(crate::bridge::object_data([("rol", "profiel".to_string())]));
        let _ = doc.add_entity(EntityType::Line(plotted));
        let found = objects(&doc, &site, 1.0, "Alliander").unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].0.kind.as_str(), found[0].1.as_str()), ("LSkabel", "B-ZZ-KL-ET_LS-G"));
    }

    #[test]
    fn a_hatch_of_a_square_and_a_separate_ellipse_is_delivered_as_the_square() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/dxf/elliptic_hatches.dxf");
        let mut doc = ocs_plugin_api::host::codec::DxfReader::from_file(path).unwrap().read().unwrap();
        let station = Object { kind: "MSstation".into(), geom: Some(Geom::Polygon(vec![])), ..Default::default() };
        let station_layer = layer::for_object(&station, Some("Enexis")).unwrap();
        let handle = doc.model_space_entities().find(|e| e.common().layer == "DISJUNCT").unwrap().common().handle;
        doc.get_entity_mut(handle).unwrap().common_mut().layer = station_layer.clone();
        let site = Site::default();
        let objs = objects(&doc, &site, 1.0, "Enexis").unwrap();
        let (o, _) = objs.iter().find(|(_, l)| *l == station_layer).unwrap_or_else(|| panic!("the hatch is delivered on {station_layer}: {objs:?}"));
        assert_eq!(o.kind, "MSstation");
        let Some(Geom::Polygon(rings)) = &o.geom else { panic!("{:?}", o.geom) };
        let at = |x: f64, y: f64| site.from_drawing([x, y], 1.0);
        let square: Vec<[f64; 2]> = [(100.0, 0.0), (110.0, 0.0), (110.0, 10.0), (100.0, 10.0), (100.0, 0.0)].iter().map(|&(x, y)| at(x, y)).collect();
        let delivered: Vec<[f64; 2]> = rings[0].iter().map(|p| [p[0], p[1]]).collect();
        assert_eq!(rings.len(), 1, "{rings:?}");
        assert_eq!(delivered, square);
    }
}
