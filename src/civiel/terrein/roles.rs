use super::{area2, CadDocument, Handle, HashMap, HashSet, HeightReferences, Plan, Tin, TinSource, P3, STEPS_PER_MILLIMETRE, XY};
use crate::civiel::landmeten::{collect_lines, place_in_survey, CodeDef, CodeTable, SurveyPoint};
use crate::gis::vector::segment_distance;
use crate::lang::tr;
use crate::object_data::DrawingPoint;
use spade::{handles::FixedVertexHandle, ConstrainedDelaunayTriangulation, Point2, Triangulation};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const ON_LINE: f64 = STEPS_PER_MILLIMETRE;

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
    pub counted: super::Counts,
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
    options: &super::HeightOptions,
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
    let mut counted = super::Counts::default();
    let mut observations = super::observations::Shots::default();
    let mut controls = Vec::new();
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
            if p.height_drawing(f).is_some() {
                let key = p.xy.map(|x| (x / f * 1000.0).round() as i64);
                counted.entry(super::GroundClaim::of_heights(e)).or_default().insert(key);
            }
            if r == "weg" {
                continue;
            }
            if let Some(z) = p.height_drawing(f) {
                observations.add(points.len(), &p, e.common().handle);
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
            } else if p.height_drawing(f).is_some() {
                controls.push((source, shots.len(), points.len() - 1));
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
    let duplicates = observations.resolve(&mut points, f, options)?;
    let plan = Plan::of(&points, f);
    for (source, index, point) in controls {
        sources.get_mut(source).unwrap().0[index].z = Some(points[point][2] / f);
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
            line.dedup_by_key(|p| Plan::millimetre(plan.at(*p)));
            if line.len() < 2 {
                singles += 1;
                continue;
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
    report.push_str(&duplicates);
    Ok(Input { points, lines, report, counted })
}

struct Survey {
    vertices: Vec<P3>,
    at: Vec<XY>,
    by_axis: [Vec<usize>; 2],
}

impl Survey {
    fn of(vertices: Vec<P3>, at: Vec<XY>) -> Self {
        let by_axis = [0, 1].map(|i| {
            let mut sorted: Vec<_> = (0..at.len()).collect();
            sorted.sort_unstable_by(|&a, &b| at[a][i].total_cmp(&at[b][i]));
            sorted
        });
        Self { vertices, at, by_axis }
    }

    fn along(&self, [a, b]: [usize; 2]) -> Vec<(f64, usize)> {
        let (from, to) = (self.at[a], self.at[b]);
        let [x, y] = [0, 1].map(|i| {
            let sorted = &self.by_axis[i];
            let lo = from[i].min(to[i]) - ON_LINE;
            let hi = from[i].max(to[i]) + ON_LINE;
            &sorted[sorted.partition_point(|&v| self.at[v][i] < lo)..sorted.partition_point(|&v| self.at[v][i] <= hi)]
        });
        let mut found: Vec<_> = (if x.len() <= y.len() { x } else { y })
            .iter()
            .filter(|&&v| segment_distance(self.at[v], from, to) <= ON_LINE)
            .map(|&v| (self.share([a, b], v), v))
            .collect();
        found.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        found
    }

    fn share(&self, [a, b]: [usize; 2], v: usize) -> f64 {
        let ([ax, ay], [bx, by], [x, y]) = (self.at[a], self.at[b], self.at[v]);
        let (dx, dy) = (bx - ax, by - ay);
        ((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy)
    }

    fn check_height(&self, [a, b]: [usize; 2], v: usize, z_tol: f64) -> Result<(), String> {
        let t = self.share([a, b], v).clamp(0., 1.);
        let [x, y, z] = self.vertices[v];
        if (z - (1. - t) * self.vertices[a][2] - t * self.vertices[b][2]).abs() > z_tol {
            return Err(format!("{}: {x}, {y}", tr("afwijkende hoogte op breuklijn", "conflicting height on breakline")));
        }
        Ok(())
    }

    fn route(&self, ends: [usize; 2], z_tol: f64) -> Result<Vec<usize>, String> {
        let mut route = ends.to_vec();
        let mut passed = HashSet::from(ends);
        let mut i = 0;
        while i + 1 < route.len() {
            let mut between = Vec::new();
            for (t, v) in self.along([route[i], route[i + 1]]) {
                if passed.contains(&v) {
                    continue;
                }
                self.check_height(ends, v, z_tol)?;
                if t > 0. && t < 1. {
                    passed.insert(v);
                    between.push(v);
                }
            }
            if between.is_empty() {
                i += 1;
            } else {
                route.splice(i + 1..i + 1, between);
            }
        }
        Ok(route)
    }
}

pub(super) fn constrained(
    points: &[P3],
    lines: &[Breakline],
    max_edge: f64,
    units_per_metre: f64,
) -> Result<Tin, String> {
    let same_point_z_tol = 1e-8 * units_per_metre;
    let breakline_z_tol = 0.05 * units_per_metre;
    let plan = Plan::of(points, units_per_metre);
    let mut mesh = ConstrainedDelaunayTriangulation::<Point2<f64>>::new();
    let mut vertices: Vec<P3> = Vec::new();
    let mut at = Vec::new();
    let mut ids = HashMap::new();
    for &p in points.iter().chain(lines.iter().flat_map(|line| &line.points)) {
        if !p.iter().all(|v| v.is_finite()) {
            return Err(tr("ongeldig meetpunt", "invalid survey point").into());
        }
        let here = plan.at(p);
        if let Some(&i) = ids.get(&Plan::millimetre(here)) {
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
            .insert(Point2::new(here[0], here[1]))
            .map_err(|e| format!("TIN: {e:?}"))?;
        ids.insert(Plan::millimetre(here), id.index());
        vertices.push(p);
        at.push(here);
    }
    let survey = Survey::of(vertices, at);
    let edge = |a: usize, b: usize| (a.min(b), a.max(b));
    let mut required = HashMap::new();
    for line in lines {
        for pair in line.points.windows(2) {
            let ends = [pair[0], pair[1]].map(|p| ids[&Plan::millimetre(plan.at(p))]);
            if ends[0] == ends[1] {
                return Err(tr("breuklijn zonder lengte", "collapsed breakline").into());
            }
            for part in survey.route(ends, breakline_z_tol)?.windows(2) {
                let [a, b] = [part[0], part[1]].map(FixedVertexHandle::from_index);
                let edges = mesh.try_add_constraint(a, b);
                if edges.is_empty() {
                    return Err(crossing(&mesh, &survey, &required, [a, b], &line.name));
                }
                for h in edges {
                    let e = mesh.directed_edge(h);
                    required
                        .entry(edge(e.from().index(), e.to().index()))
                        .or_insert(line.name.as_str());
                }
            }
        }
    }
    let mut triangles = Vec::new();
    for face in mesh.inner_faces() {
        let t = face.vertices().map(|v| v.index());
        if !plan.keeps(t.map(|i| survey.at[i]), max_edge) {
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
    Ok(Tin::assemble(survey.vertices, triangles))
}

fn crossing(
    mesh: &ConstrainedDelaunayTriangulation<Point2<f64>>,
    survey: &Survey,
    required: &HashMap<(usize, usize), &str>,
    [a, b]: [FixedVertexHandle; 2],
    name: &str,
) -> String {
    let reason = tr(
        "kruisende breuklijnen zonder gedeeld meetpunt",
        "crossing breaklines without a shared survey point",
    );
    for hit in spade::LineIntersectionIterator::new_from_handles(mesh, a, b) {
        let spade::Intersection::EdgeIntersection(e) = hit else {
            continue;
        };
        let (i, j) = (e.from().index(), e.to().index());
        let Some(other) = required.get(&(i.min(j), i.max(j))) else {
            continue;
        };
        let side = |v: FixedVertexHandle| area2(survey.at[i], survey.at[j], survey.at[v.index()]);
        let t = side(a) / (side(a) - side(b));
        let [start, end] = [a, b].map(|v| survey.vertices[v.index()]);
        let [x, y] = [0, 1].map(|k| start[k] + t * (end[k] - start[k]));
        return format!("{reason}: {other} × {name} @ X={x:.3}, Y={y:.3}");
    }
    format!("{reason}: {name}")
}

#[cfg(test)]
mod tests {
    use super::super::{level_tin, volume_between};
    use super::*;

    #[test]
    fn a_survey_gives_the_same_quantity_wherever_it_lies() {
        let shot = [20., 0.1, 10.02];
        let kerb = [[0., 0., 10.], [40., 0.2, 10.]];
        let sides = [[20., -20., 10.], [20., 20., 10.]];
        let pyramid = 800. * 0.02 / 3.;
        let (cos, sin) = (0.8660254037844387, 0.5);
        let turned: Vec<P3> = (0..100).map(|i| {
            let (x, y) = (f64::from(i % 10) * 10., f64::from(i / 10) * 10.);
            let six_decimals = |v: f64| (v * 1_000_000.).round() / 1_000_000.;
            [six_decimals(x * cos - y * sin), six_decimals(x * sin + y * cos), 10. + f64::from(i * 37 % 19) / 20.]
        }).collect();
        let cut = |tin: &Tin| volume_between(tin, &level_tin(tin.extent(), 10.).unwrap(), 1.).cut;
        let mut grid = None;
        for [e, n] in [[0., 0.], [420_000., 5_700_000.], [136_500., 456_000.], [185_123.4, 433_211.7]] {
            let moved = |p: P3| [p[0] + e, p[1] + n, p[2]];
            let line = |name: &str, points: &[P3]| Breakline { name: name.into(), points: points.iter().copied().map(moved).collect() };
            let points: Vec<P3> = kerb.into_iter().chain([shot]).chain(sides).map(moved).collect();
            for lines in [vec![line("kerb", &kerb)], vec![line("kerb", &kerb), line("crossing", &[sides[0], shot, sides[1]])]] {
                let found = cut(&constrained(&points, &lines, 0., 1.).unwrap());
                assert!((found - pyramid).abs() < 1e-6, "{found} m³ at {e}, {n}");
            }
            let found = cut(&Tin::build(&turned.iter().copied().map(moved).collect::<Vec<_>>(), 0., 1.).unwrap());
            assert!((found - *grid.get_or_insert(found)).abs() < 1e-5, "{found} m³ at {e}, {n}");
        }
    }
}
