use super::{Data, Object};
use crate::gis::files::{metres_once, Source};
use crate::gis::gml_curve::{self, CurveError};
use roxmltree::Node;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

pub fn is_imro(text: &str) -> bool {
    crate::xmldoc::parse(text, false).is_ok_and(|d| {
        d.descendants().any(|n| {
            n.is_element()
                && n.tag_name()
                    .namespace()
                    .is_some_and(|s| s.contains("/imro/"))
        })
    })
}

fn attribute_value(node: Node, depth: usize) -> Result<Value, String> {
    if depth > 64 {
        return Err(crate::lang::tr("IMRO-attributen te diep genest", "IMRO attributes nested too deep").into());
    }
    let mut values = Map::new();
    for attribute in node.attributes() {
        let name = if attribute.namespace() == Some("http://www.w3.org/1999/xlink") {
            format!("@xlink:{}", attribute.name())
        } else {
            format!("@{}", attribute.name())
        };
        values.insert(name, attribute.value().into());
    }
    for child in node.children().filter(|n| n.is_element()) {
        let value = attribute_value(child, depth + 1)?;
        let key = child.tag_name().name().to_string();
        if let Some(previous) = values.get_mut(&key) {
            match previous {
                Value::Array(items) => items.push(value),
                previous => {
                    let first = std::mem::replace(previous, Value::Null);
                    *previous = Value::Array(vec![first, value]);
                }
            }
        } else {
            values.insert(key, value);
        }
    }
    let text = node
        .children()
        .filter(|n| n.is_text())
        .filter_map(|n| n.text())
        .collect::<String>();
    let text = text.trim();
    if values.is_empty() {
        return Ok(Value::String(text.into()));
    }
    if !text.is_empty() {
        values.insert("#text".into(), text.into());
    }
    Ok(Value::Object(values))
}

fn compound_attributes(feature: Node) -> Result<Value, String> {
    let mut attributes = Map::new();
    for child in feature.children().filter(|node| {
        node.is_element()
            && node
                .tag_name()
                .namespace()
                .is_some_and(|s| s.contains("/imro/"))
            && !["geometrie", "geometry", "positie", "begrenzing"].contains(&node.tag_name().name())
    }) {
        let value = attribute_value(child, 0)?;
        let key = child.tag_name().name().to_string();
        if let Some(previous) = attributes.get_mut(&key) {
            match previous {
                Value::Array(items) => items.push(value),
                previous => {
                    let first = std::mem::replace(previous, Value::Null);
                    *previous = Value::Array(vec![first, value]);
                }
            }
        } else {
            attributes.insert(key, value);
        }
    }
    Ok(Value::Object(attributes))
}
fn coords(
    node: Node,
    ids: &HashMap<String, Node>,
    seen: &mut HashSet<String>,
    depth: usize,
) -> Result<Vec<[f64; 2]>, String> {
    if depth > 64 {
        return Err(crate::lang::tr("GML-coördinaten te diep genest", "GML coordinates nested too deep").into());
    }
    if let Some(href) = node
        .attributes()
        .find(|a| a.name() == "href")
        .map(|a| a.value())
    {
        let id = href.strip_prefix('#').ok_or(
            crate::lang::tr("GML bevat externe geometriereferentie; lever een zelfstandig GML-bestand aan", "GML refers to geometry outside the file; provide a self-contained GML file"),
        )?;
        if !seen.insert(id.into()) {
            return Err(crate::lang::tr("kringverwijzing in GML", "circular reference in GML").into());
        }
        let out = coords(
            *ids.get(id)
                .ok_or_else(|| crate::lang::tr_format!("ontbrekende GML-geometrie {id}", "missing GML geometry {id}"))?,
            ids,
            seen,
            depth + 1,
        );
        seen.remove(id);
        return out;
    }
    let name = node.tag_name().name();
    if ["posList", "pos", "coordinates"].contains(&name) {
        let text = node.text().unwrap_or("");
        let dimension = node
            .ancestors()
            .find_map(|n| n.attribute("srsDimension"))
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(2);
        if !(2..=3).contains(&dimension) {
            return Err(crate::lang::tr("onbekende GML-coördinaatdimensie", "unknown GML coordinate dimension").into());
        }
        let nums = text
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .map(|s| {
                s.parse::<f64>()
                    .map_err(|_| crate::lang::tr("ongeldig GML-coördinaat", "invalid GML coordinate").to_string())
            })
            .collect::<Result<Vec<_>, _>>()?;
        if nums.len() % dimension != 0 || nums.iter().any(|n| !n.is_finite()) {
            return Err(crate::lang::tr("onvolledige of niet-eindige GML-coördinaten", "GML coordinates incomplete or not finite").into());
        }
        return Ok(nums.chunks(dimension).map(|v| [v[0], v[1]]).collect());
    }
    let mut out = vec![];
    for c in node.children().filter(|c| c.is_element()) {
        let mut p = coords(c, ids, seen, depth + 1)?;
        if out.last().is_some() && p.first() == out.last() {
            p.remove(0);
        }
        out.extend(p);
    }
    Ok(out)
}
struct Walk<'a, 'i, 'w> {
    ids: &'w HashMap<String, Node<'a, 'i>>,
    metres: &'w dyn Fn() -> Result<bool, String>,
    unsupported: Option<String>,
}

fn curve<'a, 'i>(node: Node<'a, 'i>, walk: &mut Walk<'a, 'i, '_>) -> Result<Option<Vec<[f64; 2]>>, String> {
    let ids = walk.ids;
    let read = gml_curve::curve(
        node,
        &|n| -> Result<_, CurveError> { coords(n, ids, &mut HashSet::new(), 0).map_err(CurveError::Invalid) },
        &|href| {
            let id = href.strip_prefix('#').ok_or_else(|| {
                CurveError::Invalid(crate::lang::tr("GML bevat externe geometriereferentie; lever een zelfstandig GML-bestand aan", "GML refers to geometry outside the file; provide a self-contained GML file").into())
            })?;
            ids.get(id).copied().ok_or_else(|| CurveError::Invalid(crate::lang::tr_format!("ontbrekende GML-geometrie {id}", "missing GML geometry {id}")))
        },
        walk.metres,
    );
    match read {
        Ok(points) => Ok(Some(points)),
        Err(CurveError::Unsupported(e)) => {
            walk.unsupported.get_or_insert(e);
            Ok(None)
        }
        Err(CurveError::Invalid(e)) => Err(e),
    }
}

fn geometry<'a, 'i>(
    node: Node<'a, 'i>,
    walk: &mut Walk<'a, 'i, '_>,
    seen: &mut HashSet<String>,
    depth: usize,
) -> Result<Option<Value>, String> {
    let ids = walk.ids;
    if depth > 64 {
        return Err(crate::lang::tr("GML-geometrie te diep genest", "GML geometry nested too deep").into());
    }
    if let Some(href) = node
        .attributes()
        .find(|a| a.name() == "href")
        .map(|a| a.value())
    {
        let id = href
            .strip_prefix('#')
            .ok_or(crate::lang::tr("externe GML-geometriereferentie wordt niet automatisch opgehaald", "an external GML geometry reference is not fetched automatically"))?;
        if !seen.insert(id.into()) {
            return Err(crate::lang::tr("kringverwijzing in GML", "circular reference in GML").into());
        }
        let g = geometry(
            *ids.get(id)
                .ok_or_else(|| crate::lang::tr_format!("ontbrekende GML-geometrie {id}", "missing GML geometry {id}"))?,
            walk,
            seen,
            depth + 1,
        );
        seen.remove(id);
        return g;
    }
    let name = node.tag_name().name();
    if ["Polygon", "PolygonPatch"].contains(&name) {
        let mut rings = vec![];
        let mut boundaries = node
            .children()
            .filter(|c| {
                c.is_element()
                    && ["exterior", "outerBoundaryIs", "interior", "innerBoundaryIs"]
                        .contains(&c.tag_name().name())
            })
            .collect::<Vec<_>>();
        boundaries.sort_by_key(|b| !matches!(b.tag_name().name(), "exterior" | "outerBoundaryIs"));
        if boundaries
            .iter()
            .filter(|b| matches!(b.tag_name().name(), "exterior" | "outerBoundaryIs"))
            .count()
            != 1
        {
            return Err(crate::lang::tr("IMRO-polygoon moet één buitenring bevatten", "an IMRO polygon must have exactly one outer ring").into());
        }
        let mut drawable = true;
        for boundary in boundaries {
            let Some(points) = curve(boundary, walk)? else {
                drawable = false;
                continue;
            };
            if points.len() < 4 || points.first() != points.last() {
                return Err(crate::lang::tr("IMRO bevat een ongesloten polygoonring", "IMRO contains a polygon ring that is not closed").into());
            }
            rings.push(points);
        }
        if !drawable {
            return Ok(None);
        }
        if rings.is_empty() {
            return Err(crate::lang::tr("IMRO-polygoon heeft geen grenzen", "IMRO polygon has no boundaries").into());
        }
        return Ok(Some(json!({"type":"Polygon","coordinates":rings})));
    }
    if name == "Point" {
        let points = coords(node, ids, &mut HashSet::new(), 0)?;
        return Ok(points
            .first()
            .map(|p| json!({"type":"Point","coordinates":p})));
    }
    if ["LineString", "Curve", "LinearRing", "Ring", "CompositeCurve", "OrientableCurve"].contains(&name) {
        let points = curve(node, walk)?.unwrap_or_default();
        return Ok((points.len() > 1).then(|| json!({"type":"LineString","coordinates":points})));
    }
    let mut gs = vec![];
    for c in node.children().filter(|c| c.is_element()) {
        if let Some(g) = geometry(c, walk, seen, depth + 1)? {
            gs.push(g);
        }
    }
    Ok(match gs.len() {
        0 => None,
        1 => gs.pop(),
        _ => Some(json!({"type":"GeometryCollection","geometries":gs})),
    })
}
pub fn parse(text: &str) -> Result<Data, String> {
    parse_in(text, Source::default())
}

pub fn parse_in(text: &str, source: Source) -> Result<Data, String> {
    let doc = crate::xmldoc::parse(text, false).map_err(|e| format!("IMRO GML: {e}"))?;
    let mut ids = HashMap::new();
    for n in doc.descendants().filter(|n| n.is_element()) {
        if let Some(id) = n
            .attributes()
            .find(|a| a.name() == "id")
            .map(|a| a.value().to_string())
        {
            if ids.insert(id.clone(), n).is_some() {
                return Err(crate::lang::tr_format!("dubbel GML-ID {id}", "duplicate GML id {id}"));
            }
        }
    }
    let mut crs = None;
    for s in doc.descendants().filter(|_| source.chosen.is_none()).filter_map(|n| n.attribute("srsName")) {
        let code = s.rsplit([':', '/']).next().unwrap_or("");
        if !code.chars().all(|c| c.is_ascii_digit()) || code.is_empty() {
            return Err(crate::lang::tr("GML: onbekend coördinatenstelsel", "GML: unknown coordinate system").into());
        }
        let code = format!("EPSG:{code}");
        if crs.as_ref().is_some_and(|c| c != &code) {
            return Err(crate::lang::tr("GML bevat verschillende coördinatenstelsels", "the GML contains different coordinate systems").into());
        }
        crs = Some(code);
    }
    let crs = Source { fallback: None, ..source }
        .resolve(crs.as_deref())
        .ok_or(crate::lang::tr("GML mist srsName; bepaal het bronstelsel vóór import", "GML has no srsName; determine the source system before importing"))?;
    let metres = metres_once(Some(crs.clone()));
    let mut objects = vec![];
    let mut warnings = vec![];
    let mut plans = vec![];
    for feature in doc.descendants().filter(|n| {
        n.is_element()
            && n.tag_name()
                .namespace()
                .is_some_and(|s| s.contains("/imro/"))
            && n.parent().is_some_and(|p| {
                ["featureMember", "featureMembers", "member"].contains(&p.tag_name().name())
            })
    }) {
        let mut props = Map::new();
        for n in feature.descendants().filter(|n| {
            n.is_element()
                && n.children().all(|c| !c.is_element())
                && n.tag_name()
                    .namespace()
                    .is_some_and(|s| s.contains("/imro/"))
        }) {
            if let Some(t) = n.text().map(str::trim).filter(|s| !s.is_empty()) {
                props.insert(n.tag_name().name().into(), t.into());
            }
        }
        props.insert("imro_attributen".into(), compound_attributes(feature)?);
        let mut gs = vec![];
        let mut walk = Walk { ids: &ids, metres: &metres, unsupported: None };
        for prop in feature.children().filter(|n| {
            n.is_element()
                && ["geometrie", "geometry", "positie", "begrenzing"].contains(&n.tag_name().name())
        }) {
            gs.extend(geometry(prop, &mut walk, &mut HashSet::new(), 0)?);
        }
        let id = feature
            .attributes()
            .find(|a| a.name() == "id")
            .map(|a| a.value().to_string())
            .or_else(|| {
                props
                    .get("lokaalID")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_default();
        if feature.tag_name().name().to_lowercase().ends_with("plangebied") {
            let plan_id = props.get("lokaalID").and_then(Value::as_str).unwrap_or(&id).to_string();
            plans.push((plan_id, props.get("planstatus").cloned(), props.get("datum").cloned()));
        }
        let object = if id.trim().is_empty() { feature.tag_name().name() } else { &id };
        if let Some(e) = walk.unsupported {
            warnings.push(format!("{object} {}: {}", crate::lang::tr("overgeslagen", "skipped"), e.strip_prefix("GML: ").unwrap_or(&e)));
            continue;
        }
        if gs.is_empty() {
            warnings.push(format!("{object}: {}", crate::lang::tr("geen tekenbare geometrie", "no drawable geometry")));
            continue;
        }
        let geometry = if gs.len() == 1 {
            gs.remove(0)
        } else {
            json!({"type":"GeometryCollection","geometries":gs})
        };
        super::polygons(&geometry)?;
        let get = |k: &str| {
            props
                .get(k)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        objects.push(Object {
            id,
            kind: feature.tag_name().name().into(),
            group: get("bestemmingshoofdgroep"),
            name: get("naam"),
            geometry,
            properties: props,
        });
    }
    if objects.is_empty() {
        return Err(crate::gis::files::report(crate::lang::tr("Geen IMRO-planobjecten met geometrie gevonden", "No IMRO plan objects with geometry found").into(), &warnings));
    }
    if let [(id, status, date)] = &plans[..] {
        for object in &mut objects {
            object
                .properties
                .insert("plan_id".into(), id.clone().into());
            if let Some(status) = &status {
                object
                    .properties
                    .insert("planstatus".into(), status.clone());
            }
            if let Some(date) = &date {
                object
                    .properties
                    .insert("planstatusdatum".into(), date.clone());
            }
        }
    }
    Ok(Data {
        objects,
        crs,
        skipped: warnings.len(),
        warnings,
    })
}
