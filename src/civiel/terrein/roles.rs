use super::{area2, CadDocument, Handle, HashMap, HashSet, HeightReferences, Tin, TinSource, P3};
use crate::civiel::landmeten::{collect_lines, place_in_survey, CodeDef, CodeTable, SurveyPoint};
use crate::lang::tr;
use crate::object_data::DrawingPoint;
use spade::{ConstrainedDelaunayTriangulation, Point2, Triangulation};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

impl TinSource {
    pub fn with_roles(self, roles: Option<&str>, table: Option<&str>) -> Result<Self, String> {
        if roles.is_none() && table.is_none() {
            return Ok(self);
        }
        let selected = match self {
            Self::Selection => true,
            Self::Auto | Self::Points => false,
            _ => {
                return Err(tr(
                    "ROLLEN en CODETABEL gelden alleen voor meetpunten",
                    "ROLLEN and CODETABEL require survey points",
                )
                .into())
            }
        };
        Ok(Self::Coded {
            selected,
            roles: roles.unwrap_or("AUTO").into(),
            table: table.map(Into::into),
        })
    }
}

fn role(value: &str) -> Result<&'static str, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "punt" | "point" => Ok("punt"),
        "breuklijn" | "breakline" => Ok("breuklijn"),
        "weg" | "weggelaten" | "omit" | "left out" => Ok("weg"),
        _ => Err(format!(
            "ROLLEN: {value} — {}",
            tr("punt | breuklijn | weg", "point | breakline | omit")
        )),
    }
}

fn configure(table: &mut CodeTable, roles: &str) -> Result<Vec<&'static str>, String> {
    let sep = table.stuurcodes.scheiding.as_str();
    let invalid =
        |key: &str| key.is_empty() || key.contains(char::is_whitespace) || (!sep.is_empty() && key.contains(sep));
    let mut keys = HashSet::new();
    for def in &table.codes {
        if invalid(&def.code) || !keys.insert(def.code.to_ascii_uppercase()) {
            return Err(format!(
                "{}: {}",
                tr("ongeldige of dubbele code", "invalid or duplicate code"),
                def.code
            ));
        }
    }
    let mut overrides = HashSet::new();
    if !roles.eq_ignore_ascii_case("AUTO") {
        for entry in roles.split(';') {
            let (key, value) = entry.split_once(':').ok_or(tr(
                "ROLLEN=GRD:punt;FL:breuklijn;TREE:weg",
                "ROLLEN=GRD:point;FL:breakline;TREE:omit",
            ))?;
            let key = key.trim().to_ascii_uppercase();
            if invalid(&key) || !overrides.insert(key.clone()) {
                return Err(format!(
                    "ROLLEN: {entry} — {}",
                    tr("lege, ongeldige of dubbele code", "empty, invalid or duplicate code")
                ));
            }
            let tin = Some(role(value)?.to_owned());
            if let Some(def) = table.codes.iter_mut().find(|c| c.code.eq_ignore_ascii_case(&key)) {
                def.tin = tin;
            } else {
                table.codes.push(CodeDef {
                    code: key,
                    tin,
                    soort: String::new(),
                    omschrijving: String::new(),
                    nlcs: None,
                    laag: None,
                    symbool: None,
                    attributen: Vec::new(),
                });
            }
        }
    }
    table
        .codes
        .iter_mut()
        .map(|def| {
            let r = role(def.tin.as_deref().unwrap_or("punt")).map_err(|why| format!("{}: {why}", def.code))?;
            if r == "breuklijn" {
                def.soort = "lijn".into();
            }
            Ok(r)
        })
        .collect()
}

pub(super) struct Breakline {
    name: String,
    points: Vec<P3>,
}

pub(super) struct Input {
    pub points: Vec<P3>,
    pub lines: Vec<Breakline>,
    pub report: String,
}

pub(super) fn survey(
    doc: &CadDocument,
    selection: &HashSet<Handle>,
    f: f64,
    references: &mut HeightReferences,
    roles: &str,
    path: Option<&Path>,
) -> Result<Input, String> {
    let mut table = CodeTable::load(path)?;
    let rules = configure(&mut table, roles)?;
    let mut entities: Vec<_> = doc
        .model_space_entities()
        .filter(|e| DrawingPoint::is_survey(e))
        .collect();
    let place = place_in_survey();
    entities.sort_by_key(|e| place(e.common().handle));
    let mut counts = BTreeMap::new();
    let mut sources: BTreeMap<&str, (Vec<SurveyPoint>, HashSet<usize>)> = BTreeMap::new();
    let mut points = Vec::new();
    let mut missing = Vec::new();
    let mut unassigned = BTreeSet::new();
    let named: HashSet<_> = roles
        .split(';')
        .filter_map(|entry| entry.split_once(':'))
        .map(|(code, _)| code.trim().to_ascii_uppercase())
        .collect();
    let mut unused: BTreeSet<_> = table
        .codes
        .iter()
        .filter(|d| named.contains(&d.code.to_ascii_uppercase()))
        .map(|d| d.code.as_str())
        .collect();
    for e in entities {
        let selected = selection.contains(&e.common().handle);
        let Some(p) = DrawingPoint::read(e) else { continue };
        let code = p.code.unwrap_or_default();
        let (key, r) = match table.read(code) {
            Some(c) => {
                let def = &table.codes[c.def];
                if selected {
                    unused.remove(def.code.as_str());
                    if def.tin.is_none() {
                        unassigned.insert(def.code.to_ascii_uppercase());
                    }
                }
                (def.code.as_str(), rules[c.def])
            }
            None => {
                let raw = code.split_whitespace().next().unwrap_or("—");
                if selected {
                    unassigned.insert(raw.to_ascii_uppercase());
                }
                (raw, "punt")
            }
        };
        if selected {
            *counts.entry((key.to_ascii_uppercase(), r)).or_insert(0usize) += 1;
            if r == "weg" {
                continue;
            }
            if let Some(z) = p.height_drawing(f) {
                references.include(e);
                points.push([p.xy[0], p.xy[1], z]);
            } else {
                missing.push(format!(
                    "{} (#{:X})",
                    p.number.unwrap_or("—"),
                    u64::from(e.common().handle)
                ));
            }
        }
        if r == "breuklijn" {
            let source = crate::object_data::value(e, "bron").unwrap_or_default();
            let (shots, gaps) = sources.entry(source).or_default();
            if !selected {
                gaps.insert(shots.len());
            }
            shots.push(SurveyPoint {
                name: p
                    .number
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("#{:X}", u64::from(e.common().handle))),
                e: p.xy[0] / f,
                n: p.xy[1] / f,
                z: p.height_m(f),
                code: code.into(),
            });
        }
    }
    let mut lines = Vec::new();
    let mut singles = 0;
    for (shots, gaps) in sources.values() {
        let work = collect_lines(&table, shots, Some(gaps));
        singles += work.single;
        for figure in work.figures {
            let mut line: Vec<_> = figure.points().into_iter().map(|p| p.map(|x| x * f)).collect();
            if figure.closed && line.len() >= 3 && line.first() != line.last() {
                line.push(line[0]);
            }
            let name = format!(
                "{}{} #{} ({})",
                table.codes[figure.def].code,
                figure.line,
                lines.len() + 1,
                figure.names.first().map_or("—", String::as_str)
            );
            lines.push(Breakline { name, points: line });
        }
    }
    let rows = counts
        .into_iter()
        .map(|((code, r), n)| {
            let label = match r {
                "breuklijn" => tr("breuklijn", "breakline"),
                "weg" => tr("weggelaten", "left out"),
                _ => tr("punt", "point"),
            };
            format!("{code}: {n} ({label})")
        })
        .collect::<Vec<_>>();
    let mut report = format!(" {}", rows.join(", "));
    if !unassigned.is_empty() {
        report.push_str(&format!(
            "; {}: {}",
            tr(
                "Waarschuwing, geen rol (als punt gebruikt)",
                "Warning, no role (treated as point)"
            ),
            unassigned.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    if !unused.is_empty() {
        report.push_str(&format!(
            "; {}: {}",
            tr(
                "Waarschuwing, rol zonder meetpunt in invoer",
                "Warning, role without matching input point"
            ),
            unused.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    if !missing.is_empty() {
        report.push_str(&format!(
            "; {} {}: {}",
            missing.len(),
            tr("zonder hoogte", "without height"),
            missing.join(", ")
        ));
    }
    if singles > 0 {
        report.push_str(&format!(
            "; {} {}",
            singles,
            tr("losse lijnpunten", "isolated line points")
        ));
    }
    Ok(Input { points, lines, report })
}

pub(super) fn constrained(
    points: &[P3],
    lines: &[Breakline],
    max_edge: f64,
    units_per_metre: f64,
) -> Result<Tin, String> {
    let xy_tol = 0.001 * units_per_metre;
    let same_point_z_tol = 1e-8 * units_per_metre;
    let breakline_z_tol = 0.05 * units_per_metre;
    let mut mesh = ConstrainedDelaunayTriangulation::<Point2<f64>>::new();
    let mut vertices: Vec<P3> = Vec::new();
    let mut ids = HashMap::new();
    let key = |p: P3| ((p[0] * 1000.).round() as i64, (p[1] * 1000.).round() as i64);
    let samples = points.iter().chain(lines.iter().flat_map(|line| &line.points));
    for &p in samples.clone() {
        if !p.iter().all(|v| v.is_finite()) {
            return Err(tr("ongeldig meetpunt", "invalid survey point").into());
        }
        if let Some(&i) = ids.get(&key(p)) {
            let q: P3 = vertices[i];
            if (q[2] - p[2]).abs() > same_point_z_tol {
                return Err(format!(
                    "{}: {}, {}",
                    tr("strijdige hoogtes", "conflicting heights"),
                    p[0],
                    p[1]
                ));
            }
            continue;
        }
        let id = mesh
            .insert(Point2::new(p[0], p[1]))
            .map_err(|e| format!("TIN: {e:?}"))?;
        ids.insert(key(p), id.index());
        vertices.push(p);
    }
    let by_axis = [0, 1].map(|i| {
        let mut sorted: Vec<_> = samples.clone().collect();
        sorted.sort_unstable_by(|a, b| a[i].total_cmp(&b[i]));
        sorted
    });
    let edge = |a: usize, b: usize| (a.min(b), a.max(b));
    let mut required = HashMap::new();
    for line in lines {
        for pair in line.points.windows(2) {
            let [a, b] = [pair[0], pair[1]].map(|p| spade::handles::FixedVertexHandle::from_index(ids[&key(p)]));
            if a == b {
                return Err(tr("breuklijn zonder lengte", "collapsed breakline").into());
            }
            let edges = mesh.try_add_constraint(a, b);
            if edges.is_empty() {
                let reason = tr(
                    "kruisende breuklijnen zonder gedeeld meetpunt",
                    "crossing breaklines without a shared survey point",
                );
                for hit in spade::LineIntersectionIterator::new_from_handles(&mesh, a, b) {
                    let spade::Intersection::EdgeIntersection(e) = hit else {
                        continue;
                    };
                    let (i, j) = (e.from().index(), e.to().index());
                    let Some(other) = required.get(&edge(i, j)) else {
                        continue;
                    };
                    let [start, end] = [vertices[a.index()], vertices[b.index()]];
                    let d = area2(vertices[i], vertices[j], start);
                    let t = d / (d - area2(vertices[i], vertices[j], end));
                    let [x, y] = [0, 1].map(|k| start[k] + t * (end[k] - start[k]));
                    return Err(format!("{reason}: {other} × {} @ X={x:.3}, Y={y:.3}", line.name));
                }
                return Err(format!("{reason}: {}", line.name));
            }
            check_heights(&by_axis, pair[0], pair[1], xy_tol, breakline_z_tol)?;
            let mesh_segment = [vertices[a.index()], vertices[b.index()]];
            if edges.len() > 1 && mesh_segment != pair {
                check_heights(&by_axis, mesh_segment[0], mesh_segment[1], 0., breakline_z_tol)?;
            }
            for h in edges {
                let e = mesh.directed_edge(h);
                required
                    .entry(edge(e.from().index(), e.to().index()))
                    .or_insert(line.name.as_str());
            }
        }
    }
    let mut triangles = Vec::new();
    for face in mesh.inner_faces() {
        let t = face.vertices().map(|v| v.index());
        let [a, b, c] = t.map(|i| vertices[i]);
        if area2(a, b, c).abs() < 1e-12 {
            continue;
        }
        if max_edge > 0.
            && [(a, b), (b, c), (c, a)]
                .iter()
                .any(|(p, q)| (p[0] - q[0]).hypot(p[1] - q[1]) > max_edge)
        {
            continue;
        }
        for i in 0..3 {
            required.remove(&edge(t[i], t[(i + 1) % 3]));
        }
        triangles.push(t);
    }
    if triangles.is_empty() || !required.is_empty() {
        return Err(tr(
            "breuklijn buiten de driehoeken: controleer MAXRIBBE en meetpunten",
            "breakline outside triangles: check MAXRIBBE and survey points",
        )
        .into());
    }
    Ok(Tin::assemble(vertices, triangles))
}

fn check_heights(by_axis: &[Vec<&P3>; 2], a: P3, b: P3, xy_tol: f64, z_tol: f64) -> Result<(), String> {
    let scale = [a[0], a[1], b[0], b[1]].into_iter().map(f64::abs).fold(0., f64::max);
    let radius = xy_tol + 2. * f64::EPSILON * scale;
    let [x, y] = [0, 1].map(|i| {
        let sorted = &by_axis[i];
        let lo = a[i].min(b[i]) - radius;
        let hi = a[i].max(b[i]) + radius;
        &sorted[sorted.partition_point(|p| p[i] < lo)..sorted.partition_point(|p| p[i] <= hi)]
    });
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let length2 = dx * dx + dy * dy;
    for p in if x.len() <= y.len() { x } else { y } {
        let (px, py) = (p[0] - a[0], p[1] - a[1]);
        let t = ((px * dx + py * dy) / length2).clamp(0., 1.);
        if (px - t * dx).hypot(py - t * dy) > radius {
            continue;
        }
        let z = (1. - t) * a[2] + t * b[2];
        if (p[2] - z).abs() > z_tol {
            return Err(format!(
                "{}: {}, {}",
                tr("afwijkende hoogte op breuklijn", "conflicting height on breakline"),
                p[0],
                p[1]
            ));
        }
    }
    Ok(())
}
