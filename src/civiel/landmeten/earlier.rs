use super::*;
use crate::object_data::value;

pub(super) struct EarlierPoint<'a> {
    now: &'a SurveyPoint,
    surveyed: Option<[f64; 3]>,
    source: Option<&'a str>,
    handle: Option<Handle>,
}

impl<'a> EarlierPoint<'a> {
    pub(super) fn unmoved(now: &'a SurveyPoint) -> Self {
        Self { now, surveyed: None, source: None, handle: None }
    }

    pub(super) fn read(e: &'a EntityType, now: &'a SurveyPoint) -> Self {
        let number = |key| value(e, key).and_then(|text| text.trim().parse::<f64>().ok()).filter(|n| n.is_finite());
        let surveyed = number("x").zip(number("y")).map(|(x, y)| [x, y, number("z").unwrap_or(0.0)]);
        Self { now, surveyed, source: value(e, "bron"), handle: Some(e.common().handle) }
    }

    fn places(&self) -> impl Iterator<Item = [f64; 3]> {
        [Some([self.now.e, self.now.n, self.now.z.unwrap_or(0.0)]), self.surveyed].into_iter().flatten()
    }
}

pub(super) fn as_their_points_put_them(ctx: &Ctx, table: &CodeTable, points: &[EarlierPoint], drawn: &[EntityType]) -> HashSet<Handle> {
    let builtin = CodeTable::builtin();
    let mut named: HashMap<&str, Vec<&EarlierPoint>> = HashMap::new();
    for p in points {
        named.entry(p.now.name.trim()).or_default().push(p);
    }
    let surveyed: Vec<SurveyPoint> = points.iter().map(|p| p.now.clone()).collect();
    let tables = [table, &builtin];
    let lines = tables.iter().flat_map(|table| linework(table, &surveyed).figures.into_iter().map(|line| (table.codes[line.def].code.clone(), line.names.join(";")))).collect();
    let earlier = Earlier { ctx, tables, named, lines, scales: scales_of_the_marks(ctx, points) };
    drawn.iter().filter(|e| earlier.put(e)).map(|e| e.common().handle).collect()
}

struct Earlier<'a> {
    ctx: &'a Ctx,
    tables: [&'a CodeTable; 2],
    named: HashMap<&'a str, Vec<&'a EarlierPoint<'a>>>,
    lines: Vec<(String, String)>,
    scales: HashMap<Handle, f64>,
}

const SHORTEST_CUT_OFF_VALUE: usize = 252;

impl Earlier<'_> {
    fn put(&self, e: &EntityType) -> bool {
        let Some(code) = value(e, "code") else { return false };
        match e {
            EntityType::Polyline3D(line) => {
                let vertices: Vec<[f64; 3]> = line.vertices.iter().map(|v| [v.position.x, v.position.y, v.position.z]).collect();
                self.put_line(e, code, &vertices, line.flags.closed, true)
            }
            EntityType::LwPolyline(line) => {
                let vertices: Vec<[f64; 3]> = line.vertices.iter().map(|v| [v.location.x, v.location.y, 0.0]).collect();
                line.vertices.iter().all(|v| v.bulge == 0.0) && self.put_line(e, code, &vertices, line.is_closed, false)
            }
            EntityType::Insert(symbol) => {
                let at = [symbol.insert_point.x, symbol.insert_point.y, symbol.insert_point.z];
                let sizes = [symbol.x_scale(), symbol.y_scale(), symbol.z_scale()];
                let blocks: Vec<String> = self.tables.iter().filter_map(|table| table.codes.iter().find(|def| def.code == code)).map(|def| symbol_block(def.symbol()).1).collect();
                symbol.rotation == 0.0
                    && blocks.contains(&symbol.block_name)
                    && self.at_its_point(e, at, true, |p| self.scales_at(p).any(|k| sizes.iter().all(|size| alike(*size, k))))
            }
            EntityType::Text(text) => {
                let at = [text.insertion_point.x, text.insertion_point.y, 0.0];
                text.rotation == 0.0
                    && self.at_its_point(e, at, false, |p| {
                        self.scales_at(p).any(|k| alike(text.height, CODE_TEXT_MM * k)) && self.coded(p, code).any(|coded| coded.params.join(" ") == text.value)
                    })
            }
            _ => false,
        }
    }

    fn put_line(&self, e: &EntityType, code: &str, vertices: &[[f64; 3]], closed: bool, with_heights: bool) -> bool {
        self.names(e, code).into_iter().any(|names| self.put_through(e, code, names, vertices, closed, with_heights))
    }

    fn put_through(&self, e: &EntityType, code: &str, names: &str, vertices: &[[f64; 3]], closed: bool, with_heights: bool) -> bool {
        let source = value(e, "bron");
        let mut line = Figure { def: 0, line: String::new(), nodes: Vec::new(), indices: Vec::new(), names: Vec::new(), closed: false };
        for name in names.split(';').map(str::trim) {
            let points = self.named.get(name).map_or(&[][..], Vec::as_slice);
            let from_its_file = points.iter().filter(|p| source.is_some() && p.source == source);
            let on_the_line = from_its_file.chain(points).find_map(|p| {
                p.places().find(|place| vertices.iter().any(|v| self.near(*place, *v, with_heights))).map(|place| (p, place))
            });
            let Some((point, place)) = on_the_line else { return false };
            let controls = self.coded(point, code).next().map(|coded| coded.controls).unwrap_or_default();
            line.nodes.push((place, ArcMark::of(&controls)));
            line.closed = controls.contains(&Control::Close);
        }
        let expected = line.points();
        line.closed == closed && expected.len() == vertices.len() && expected.iter().zip(vertices).all(|(p, v)| self.near(*p, *v, with_heights))
    }

    fn names<'e>(&'e self, e: &'e EntityType, code: &str) -> Vec<&'e str> {
        let Some(recorded) = value(e, "punten") else { return Vec::new() };
        let mut names = vec![recorded];
        if "punten=".len() + recorded.len() >= SHORTEST_CUT_OFF_VALUE {
            names.extend(self.lines.iter().filter(|(line, all)| line == code && all.starts_with(recorded)).map(|(_, all)| all.as_str()));
        }
        names
    }

    fn at_its_point(&self, e: &EntityType, at: [f64; 3], with_heights: bool, fits: impl Fn(&EarlierPoint) -> bool) -> bool {
        let points = value(e, "puntnummer").and_then(|name| self.named.get(name.trim()));
        points.is_some_and(|points| points.iter().any(|p| p.places().any(|place| self.near(place, at, with_heights)) && fits(p)))
    }

    fn coded<'t>(&'t self, p: &'t EarlierPoint, code: &'t str) -> impl Iterator<Item = Coded> + 't {
        self.tables.iter().filter_map(move |table| table.read(&p.now.code).filter(|coded| table.codes[coded.def].code == code))
    }

    fn scales_at(&self, p: &EarlierPoint) -> impl Iterator<Item = f64> {
        [Some(self.ctx.k), p.handle.and_then(|handle| self.scales.get(&handle).copied())].into_iter().flatten()
    }

    fn near(&self, place: [f64; 3], drawn: [f64; 3], with_heights: bool) -> bool {
        near(self.ctx, place, drawn, with_heights)
    }
}

fn alike(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-6 * b.abs().max(1.0)
}

const MILLIMETRE: f64 = 0.001;

fn near(ctx: &Ctx, place: [f64; 3], drawn: [f64; 3], with_heights: bool) -> bool {
    let at = ctx.to_drawing([place[0], place[1]]);
    let reach = MILLIMETRE * ctx.f;
    (at[0] - drawn[0]).abs() <= reach && (at[1] - drawn[1]).abs() <= reach && (!with_heights || (place[2] * ctx.f - drawn[2]).abs() <= reach)
}

fn scales_of_the_marks(ctx: &Ctx, points: &[EarlierPoint]) -> HashMap<Handle, f64> {
    let marked: Vec<(&EarlierPoint, Handle)> = points.iter().filter_map(|p| Some((p, p.handle?))).collect();
    let mut scales = HashMap::new();
    for chunk in marked.chunks(500) {
        let arms: Vec<Handle> = chunk.iter().map(|(_, point)| Handle::from(u64::from(*point) + 1)).collect();
        let Ok(found) = crate::bridge::entities(&arms) else { continue };
        for ((p, point), arm) in chunk.iter().zip(found) {
            let Some(EntityType::Line(arm)) = arm else { continue };
            let middle = [(arm.start.x + arm.end.x) / 2.0, (arm.start.y + arm.end.y) / 2.0, arm.start.z];
            if arm.start.y == arm.end.y && p.places().any(|place| near(ctx, place, middle, false)) {
                scales.insert(*point, (arm.end.x - arm.start.x).abs() / 2.0 / CROSS_ARM);
            }
        }
    }
    scales
}
