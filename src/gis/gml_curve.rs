//! GML curves as polylines, shared by the general GML reader and the IMRO
//! reader: linear segments, circular arcs (densified), curves reversed with
//! `orientation="-"`, and curves joined from parts.
//!
//! Arcs are densified in the source coordinate system, so the tolerance is in
//! its units: [`TOLERANCE`] is 1 cm in a metre system (RD, UTM), the systems
//! plan and survey data use. Every step also stays within [`MAX_STEP`], which
//! bounds the deviation in a degree system and keeps small circles round.
use roxmltree::Node;
use std::f64::consts::{PI, TAU};

pub type XY = [f64; 2];

/// Largest distance between a densified arc and the true circle, in
/// coordinate units.
pub const TOLERANCE: f64 = 0.01;
/// Largest angle one chord of a densified arc spans (5°, as elsewhere in the
/// plugin).
pub const MAX_STEP: f64 = PI / 36.0;
/// Chords per arc at most: bounds the output for a degenerate huge radius.
const MAX_STEPS: usize = 10_000;

/// Why a curve cannot be read.
#[derive(Debug, Clone, PartialEq)]
pub enum CurveError {
    /// A curve form or unit this reader does not convert (a spline, a
    /// clothoid, an unknown angle unit). Only the object that holds it is lost.
    Unsupported(String),
    /// A curve that breaks the GML rules: missing or extra control points,
    /// parts that do not connect.
    Invalid(String),
}

impl std::fmt::Display for CurveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported(e) | Self::Invalid(e) => f.write_str(e),
        }
    }
}

impl From<CurveError> for String {
    fn from(e: CurveError) -> Self {
        e.to_string()
    }
}

fn tr(nl: &str, en: &str) -> String {
    crate::lang::tr(nl, en).to_string()
}

fn invalid(nl: &str, en: &str) -> CurveError {
    CurveError::Invalid(format!("GML: {}", tr(nl, en)))
}

fn sub(a: XY, b: XY) -> XY {
    [a[0] - b[0], a[1] - b[1]]
}

/// The chords for a sweep on a circle of radius `r`; unsupported when the
/// tolerance would need more than [`MAX_STEPS`].
fn steps(r: f64, sweep: f64) -> Result<usize, CurveError> {
    let step = if r > TOLERANCE { (2.0 * (1.0 - TOLERANCE / r).acos()).min(MAX_STEP) } else { MAX_STEP };
    let n = (sweep.abs() / step).ceil().max(1.0);
    if n > MAX_STEPS as f64 {
        return Err(CurveError::Unsupported(format!("GML: {}", tr("boog te groot om binnen de tolerantie te tekenen", "arc too large to draw within the tolerance"))));
    }
    Ok(n as usize)
}

/// Points on the circle `centre`, `r` from angle `start` over `sweep`
/// (counter-clockwise when positive). `ends` replaces the computed first and
/// last point, so the arc meets its control points exactly.
fn sample(centre: XY, r: f64, start: f64, sweep: f64, ends: Option<(XY, XY)>) -> Result<Vec<XY>, CurveError> {
    let n = steps(r, sweep)?;
    let mut out: Vec<XY> = (0..=n)
        .map(|k| {
            let t = start + sweep * k as f64 / n as f64;
            [centre[0] + r * t.cos(), centre[1] + r * t.sin()]
        })
        .collect();
    if let Some((first, last)) = ends {
        out[0] = first;
        out[n] = last;
    }
    Ok(out)
}

/// The circle through `a`, `b`, `c`, as its centre relative to `a` and the
/// turn of `a` → `b` → `c` (positive counter-clockwise). `None` when the
/// three points lie on one line.
fn circle(a: XY, b: XY, c: XY) -> Option<(XY, f64)> {
    // Relative to `a`: plan coordinates are large and their differences small.
    let (u, v) = (sub(b, a), sub(c, a));
    let cross = u[0] * v[1] - u[1] * v[0];
    let (uu, vv) = (u[0] * u[0] + u[1] * u[1], v[0] * v[0] + v[1] * v[1]);
    if cross.abs() <= 1e-12 * (uu * vv).sqrt() || uu == 0.0 || vv == 0.0 {
        return None;
    }
    let d = 2.0 * cross;
    Some(([(v[1] * uu - u[1] * vv) / d, (u[0] * vv - v[0] * uu) / d], cross))
}

/// The arc from `a` through `b` to `c` as a polyline from `a` to `c`
/// exactly. Three points on one line make the straight line through them.
pub fn arc(a: XY, b: XY, c: XY) -> Result<Vec<XY>, CurveError> {
    let Some((m, turn)) = circle(a, b, c) else {
        if a == c {
            return Err(invalid("boog met gelijk begin- en eindpunt", "arc with equal start and end point"));
        }
        // On the segment a–c, `b` adds nothing; outside it, the line turns back.
        let (u, v) = (sub(b, a), sub(c, a));
        let t = (u[0] * v[0] + u[1] * v[1]) / (v[0] * v[0] + v[1] * v[1]);
        return Ok(if (0.0..=1.0).contains(&t) { vec![a, c] } else { vec![a, b, c] });
    };
    let r = m[0].hypot(m[1]);
    let centre = [a[0] + m[0], a[1] + m[1]];
    let start = (-m[1]).atan2(-m[0]);
    let end = (c[1] - centre[1]).atan2(c[0] - centre[0]);
    let sweep = if turn > 0.0 { (end - start).rem_euclid(TAU) } else { -(start - end).rem_euclid(TAU) };
    sample(centre, r, start, sweep, Some((a, c)))
}

/// A GML `Arc` or `ArcString`: an arc through every three consecutive
/// control points, 2n + 1 points for n arcs.
pub fn arc_string(control: &[XY]) -> Result<Vec<XY>, CurveError> {
    if control.len() < 3 || control.len().is_multiple_of(2) {
        return Err(invalid("boog heeft geen oneven aantal van minstens drie punten", "arc needs an odd number of at least three points"));
    }
    let mut out = vec![control[0]];
    for w in control.windows(3).step_by(2) {
        out.extend(arc(w[0], w[1], w[2])?.into_iter().skip(1));
    }
    Ok(out)
}

/// A GML `Circle`: the full circle through three points, from the first
/// point in the direction of the second, closed on the first.
pub fn circle_through(control: &[XY]) -> Result<Vec<XY>, CurveError> {
    let &[a, b, c] = control else {
        return Err(invalid("cirkel verwacht drie punten", "circle expects three points"));
    };
    let (m, turn) = circle(a, b, c).ok_or_else(|| invalid("cirkel door drie punten op één lijn", "circle through three points on one line"))?;
    let centre = [a[0] + m[0], a[1] + m[1]];
    let start = (-m[1]).atan2(-m[0]);
    sample(centre, m[0].hypot(m[1]), start, TAU.copysign(turn), Some((a, a)))
}

/// The arc around `centre` with radius `r` from angle `start` to `end`
/// (radians, counter-clockwise from the x axis; the arc runs the way of
/// `end - start`). `full` closes a circle on its first point.
pub fn arc_by_centre(centre: XY, r: f64, start: f64, end: f64, full: bool) -> Result<Vec<XY>, CurveError> {
    if !(r.is_finite() && r > 0.0 && start.is_finite() && end.is_finite()) {
        return Err(invalid("ongeldige straal of hoek", "invalid radius or angle"));
    }
    let sweep = if full { TAU } else { (end - start).clamp(-TAU, TAU) };
    if sweep == 0.0 {
        return Err(invalid("boog zonder lengte", "arc without length"));
    }
    let mut out = sample(centre, r, start, sweep, None)?;
    if full {
        let first = out[0];
        *out.last_mut().expect("a sample has two points") = first;
    }
    Ok(out)
}

/// Radians per unit of a GML angle `uom`; degrees when absent.
fn angle_unit(uom: Option<&str>) -> Result<f64, CurveError> {
    let u = uom.unwrap_or("deg").trim().to_ascii_lowercase();
    let code = u.rsplit([':', '#', '/']).next().unwrap_or("");
    Ok(match code {
        "deg" | "degree" | "degrees" | "9102" | "9122" => PI / 180.0,
        "rad" | "radian" | "radians" | "9101" => 1.0,
        "gon" | "grad" | "grade" | "9105" => PI / 200.0,
        _ => return Err(CurveError::Unsupported(format!("GML: {} '{}'", tr("onbekende hoekeenheid", "unknown angle unit"), uom.unwrap_or("")))),
    })
}

/// A radius in metres, or without a unit: the coordinate unit.
fn radius_unit(uom: Option<&str>) -> Result<(), CurveError> {
    let u = uom.unwrap_or("m").trim().to_ascii_lowercase();
    match u.rsplit([':', '#', '/']).next().unwrap_or("") {
        "m" | "metre" | "meter" | "metres" | "meters" | "9001" => Ok(()),
        _ => Err(CurveError::Unsupported(format!("GML: {} '{}'", tr("onbekende eenheid van de straal", "unknown radius unit"), uom.unwrap_or("")))),
    }
}

/// The whole text of a simple element: comments can split it into several
/// text nodes.
fn text(node: Node) -> String {
    node.children().filter(|n| n.is_text()).filter_map(|n| n.text()).collect()
}

/// `ArcByCenterPoint` or `CircleByCenterPoint` with its centre already read,
/// with the rounding its computed ends may carry. The radius is a length in
/// metres, so the source coordinates must be in metres too. Every field is
/// read and checked before a unit or the system can make it unsupported, so
/// a broken arc is refused whatever its unit.
fn by_centre(node: Node, centre: &[XY], metres: &dyn Fn() -> Result<bool, String>) -> Result<(Vec<XY>, f64), CurveError> {
    let &[c] = centre else {
        return Err(invalid("boog om middelpunt verwacht één middelpunt", "arc by centre expects one centre"));
    };
    let value = |name: &str| node.children().find(|n| n.has_tag_name(name));
    let number = |n: Node| {
        text(n).trim().parse::<f64>().ok().filter(|v| v.is_finite()).ok_or_else(|| invalid("ongeldig getal in boog", "invalid number in arc"))
    };
    let radius = value("radius").ok_or_else(|| invalid("boog zonder straal", "arc without radius"))?;
    let r = number(radius)?;
    if r <= 0.0 {
        return Err(invalid("ongeldige straal of hoek", "invalid radius or angle"));
    }
    let full = node.tag_name().name() == "CircleByCenterPoint";
    let angle = |name: &str| value(name).map(|n| Ok::<_, CurveError>((number(n)?, n.attribute("uom")))).transpose();
    let start = angle("startAngle")?;
    let end = if full { None } else { Some(angle("endAngle")?.ok_or_else(|| invalid("boog zonder eindhoek", "arc without end angle"))?) };
    radius_unit(radius.attribute("uom"))?;
    let radians = |a: Option<(f64, Option<&str>)>| a.map_or(Ok(0.0), |(v, uom)| Ok::<_, CurveError>(v * angle_unit(uom)?));
    let (start, end) = (radians(start)?, radians(end)?);
    if !full && end == start {
        return Err(invalid("boog zonder lengte", "arc without length"));
    }
    let name = node.tag_name().name();
    match metres() {
        Ok(true) => {}
        Ok(false) => {
            return Err(CurveError::Unsupported(format!(
                "GML: {name} {}",
                tr("met een straal in meters in een stelsel dat niet in meters rekent", "with a radius in metres in a system not in metres")
            )))
        }
        Err(e) => {
            return Err(CurveError::Unsupported(format!(
                "GML: {name} {}: {e}",
                tr("niet te lezen zonder de definitie van het bronstelsel", "cannot be read without the definition of the source system")
            )))
        }
    }
    let points = arc_by_centre(c, r, start, if full { start } else { end }, full)?;
    // Rounding of `centre + r·(cos t, sin t)`: a few ulps of the centre, and
    // of the radius times the angle (the error in t itself).
    let slack = 8.0 * f64::EPSILON * (c[0].abs().max(c[1].abs()) + r * (1.0 + start.abs().max(end.abs())));
    Ok((points, slack))
}

/// A polyline being built. `start_slack` and `end_slack` are how far a
/// computed end (of an arc by centre) may lie from its true value by
/// rounding; 0 for a point read from the file. `open_start` and `open_end`
/// mark an unsupported part before the first or after the last point: the
/// join across it cannot be checked.
#[derive(Default)]
struct Part {
    points: Vec<XY>,
    start_slack: f64,
    end_slack: f64,
    open_start: bool,
    open_end: bool,
}

impl Part {
    fn read(points: Vec<XY>) -> Self {
        Self { points, ..Self::default() }
    }

    fn computed((points, slack): (Vec<XY>, f64)) -> Self {
        Self { points, start_slack: slack, end_slack: slack, ..Self::default() }
    }

    fn reverse(&mut self) {
        self.points.reverse();
        std::mem::swap(&mut self.start_slack, &mut self.end_slack);
        std::mem::swap(&mut self.open_start, &mut self.open_end);
    }

    /// An unsupported part follows what this part holds so far.
    fn interrupt(&mut self) {
        if self.points.is_empty() {
            self.open_start = true;
        } else {
            self.open_end = true;
        }
    }

    /// Appends `next`, sharing the point where they meet. A computed end
    /// that misses its neighbour by rounding only takes the neighbour's
    /// exact value; anything more is a gap. Across an unsupported part the
    /// join is not checked.
    fn join(&mut self, next: Part) -> Result<(), CurveError> {
        if next.points.is_empty() {
            if next.open_start || next.open_end {
                self.interrupt();
            }
            return Ok(());
        }
        let (Some(&end), Some(&start)) = (self.points.last(), next.points.first()) else {
            let open = self.open_start;
            *self = next;
            self.open_start |= open;
            return Ok(());
        };
        let slack = self.end_slack.max(next.start_slack);
        let rounding = (end[0] - start[0]).abs() <= slack && (end[1] - start[1]).abs() <= slack;
        if self.open_end || next.open_start {
            self.points.extend(next.points.into_iter().skip(usize::from(end == start)));
        } else if rounding {
            if self.end_slack > 0.0 && next.start_slack == 0.0 {
                *self.points.last_mut().expect("not empty") = start;
            }
            self.points.extend(next.points.into_iter().skip(1));
        } else {
            return Err(invalid("curveonderdelen sluiten niet aan", "curve parts do not connect"));
        }
        self.end_slack = next.end_slack;
        self.open_end = next.open_end;
        Ok(())
    }

    /// Closes a ring whose computed first or last point misses the other by
    /// rounding only. A ring open by more stays open.
    fn close(&mut self) {
        let (Some(&first), Some(&last)) = (self.points.first(), self.points.last()) else { return };
        let slack = self.start_slack.max(self.end_slack);
        if first == last || self.open_start || self.open_end || (first[0] - last[0]).abs() > slack || (first[1] - last[1]).abs() > slack {
            return;
        }
        if self.end_slack > 0.0 {
            *self.points.last_mut().expect("not empty") = first;
        } else {
            self.points[0] = last;
        }
    }
}

enum Step<'a, 'i> {
    Visit(Node<'a, 'i>),
    /// Ends a part read into its own buffer: reversed when its orientation is
    /// "-", and leaving the reference it followed.
    Close { reverse: bool, reference: bool },
}

/// One GML curve as a polyline: `LineString`, `LinearRing`, `Curve` with
/// any mix of linear and circular segments, `Ring`, `CompositeCurve`,
/// `OrientableCurve`, or a property that holds one (`curveMember`,
/// `exterior`, ...). `points` reads the control points of one segment;
/// `resolve` finds the target of an `xlink:href`; `metres` tells whether the
/// source coordinates are in metres, which an arc by centre and radius needs
/// (`Err` when the source system or its definition is unknown). It is asked
/// only when such an arc occurs, so a caller can load the definition then.
/// Nesting is followed with an explicit stack, so a deep file cannot overflow
/// the call stack.
///
/// An unsupported part does not stop the walk: every other part is still
/// read and checked, so a broken part fails the curve wherever it sits, and
/// the curve is reported unsupported only when nothing else is wrong.
pub fn curve<'a, 'i, E: From<CurveError>>(
    root: Node<'a, 'i>,
    points: &dyn Fn(Node<'a, 'i>) -> Result<Vec<XY>, E>,
    resolve: &dyn Fn(&str) -> Result<Node<'a, 'i>, E>,
    metres: &dyn Fn() -> Result<bool, String>,
) -> Result<Vec<XY>, E> {
    let mut stack = vec![Step::Visit(root)];
    let mut parts = vec![Part::default()];
    let mut path: Vec<&'a str> = vec![];
    let mut unsupported: Option<String> = None;
    while let Some(step) = stack.pop() {
        let node = match step {
            Step::Visit(node) => node,
            Step::Close { reverse, reference } => {
                let mut part = parts.pop().expect("a Close follows its buffer");
                if reverse {
                    part.reverse();
                }
                if reference {
                    path.pop();
                }
                parts.last_mut().expect("the root buffer stays").join(part)?;
                continue;
            }
        };
        let reverse = node.attribute("orientation") == Some("-");
        let href = node.attributes().find(|a| a.name() == "href").map(|a| a.value());
        if reverse || href.is_some() {
            parts.push(Part::default());
            stack.push(Step::Close { reverse, reference: href.is_some() });
        }
        if let Some(href) = href {
            if path.contains(&href) {
                return Err(invalid("kringverwijzing in GML", "circular reference in GML").into());
            }
            path.push(href);
            stack.push(Step::Visit(resolve(href)?));
            continue;
        }
        let name = node.tag_name().name();
        let segment = match name {
            "LineString" | "LineStringSegment" | "LinearRing" => {
                let next = points(node)?;
                if next.len() < if name == "LinearRing" { 3 } else { 2 } {
                    return Err(CurveError::Invalid(format!("GML: {} {name}", tr("te weinig coördinaten in", "too few coordinates in"))).into());
                }
                Some(Ok(Part::read(next)))
            }
            "Arc" | "ArcString" => Some(arc_string(&points(node)?).map(Part::read)),
            "Circle" => Some(circle_through(&points(node)?).map(Part::read)),
            "ArcByCenterPoint" | "CircleByCenterPoint" => Some(by_centre(node, &points(node)?, metres).map(Part::computed)),
            _ => None,
        };
        if let Some(segment) = segment {
            match segment {
                Ok(part) => parts.last_mut().expect("the root buffer stays").join(part)?,
                Err(CurveError::Unsupported(e)) => {
                    unsupported.get_or_insert(e);
                    parts.last_mut().expect("the root buffer stays").interrupt();
                }
                Err(e) => return Err(e.into()),
            }
            continue;
        }
        let children: Vec<_> = match name {
            "Curve" => node
                .children()
                .find(|n| n.has_tag_name("segments"))
                .ok_or_else(|| invalid("Curve zonder segments", "Curve without segments"))?
                .children()
                .filter(|n| n.is_element())
                .collect(),
            "Ring" | "CompositeCurve" => {
                let members: Vec<_> = node.children().filter(|n| n.has_tag_name("curveMember")).collect();
                if members.is_empty() {
                    return Err(CurveError::Invalid(format!("GML: {name} {} curveMember", tr("zonder", "without"))).into());
                }
                members
            }
            "OrientableCurve" => node.children().filter(|n| n.has_tag_name("baseCurve")).take(1).collect(),
            "curveMember" | "baseCurve" | "exterior" | "interior" | "outerBoundaryIs" | "innerBoundaryIs" => {
                vec![node.children().find(|n| n.is_element()).ok_or_else(|| CurveError::Invalid(format!("GML: {name} {}", tr("zonder curve", "without curve"))))?]
            }
            _ => {
                unsupported.get_or_insert(format!("GML: {} {name}", tr("niet ondersteund curveonderdeel", "unsupported curve part")));
                parts.last_mut().expect("the root buffer stays").interrupt();
                continue;
            }
        };
        if children.is_empty() && name == "OrientableCurve" {
            return Err(invalid("OrientableCurve zonder baseCurve", "OrientableCurve without baseCurve").into());
        }
        stack.extend(children.into_iter().rev().map(Step::Visit));
    }
    let mut out = parts.pop().unwrap_or_default();
    // A ring closes on its first point. That is checked whenever both outer
    // ends are known, also around an unsupported part in between.
    if matches!(root.tag_name().name(), "LinearRing" | "Ring" | "exterior" | "interior" | "outerBoundaryIs" | "innerBoundaryIs") {
        out.close();
        if !out.open_start && !out.open_end && out.points.first() != out.points.last() {
            return Err(invalid("ring sluit niet op zijn beginpunt", "ring does not close on its first point").into());
        }
    }
    if let Some(e) = unsupported {
        return Err(CurveError::Unsupported(e).into());
    }
    Ok(out.points)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deviation(points: &[XY], centre: XY, r: f64) -> f64 {
        points.windows(2).map(|w| {
            let mid = [(w[0][0] + w[1][0]) / 2.0, (w[0][1] + w[1][1]) / 2.0];
            r - (mid[0] - centre[0]).hypot(mid[1] - centre[1])
        }).fold(0.0, f64::max)
    }

    fn on_circle(points: &[XY], centre: XY, r: f64) {
        for p in points {
            assert!(((p[0] - centre[0]).hypot(p[1] - centre[1]) - r).abs() < 1e-9, "{p:?}");
        }
    }

    #[test]
    fn three_point_arc_runs_clockwise_through_its_middle_point() {
        // Over the top of the circle around (1, 0): clockwise.
        let pts = arc([0.0, 0.0], [1.0, 1.0], [2.0, 0.0]).unwrap();
        assert_eq!(pts[0], [0.0, 0.0]);
        assert_eq!(*pts.last().unwrap(), [2.0, 0.0]);
        on_circle(&pts, [1.0, 0.0], 1.0);
        assert!(pts.iter().all(|p| p[1] >= -1e-12), "stays above the chord");
        assert!(pts.windows(2).all(|w| w[1][0] > w[0][0]), "runs from left to right");
        assert!(deviation(&pts, [1.0, 0.0], 1.0) <= TOLERANCE);
        assert!(pts.windows(2).all(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]) <= 2.0 * (MAX_STEP / 2.0).sin() + 1e-12));
    }

    #[test]
    fn three_point_arc_runs_counter_clockwise_and_the_long_way_round() {
        // Through the bottom: counter-clockwise.
        let pts = arc([0.0, 0.0], [1.0, -1.0], [2.0, 0.0]).unwrap();
        on_circle(&pts, [1.0, 0.0], 1.0);
        assert!(pts.iter().all(|p| p[1] <= 1e-12));
        // Three quarters of a circle: start (1, 0), middle (-1, 0), end (0, -1)
        // around the origin, counter-clockwise over the top.
        let pts = arc([1.0, 0.0], [-1.0, 0.0], [0.0, -1.0]).unwrap();
        on_circle(&pts, [0.0, 0.0], 1.0);
        assert!(pts.iter().any(|p| p[1] > 0.99), "passes the top");
        assert!(pts.iter().all(|p| !(p[0] > 0.1 && p[1] < -0.1)), "skips the lower right quarter");
        // Reversed control points give the same arc backwards.
        let mut back = arc([0.0, -1.0], [-1.0, 0.0], [1.0, 0.0]).unwrap();
        back.reverse();
        assert_eq!(back.len(), pts.len());
        for (p, q) in pts.iter().zip(&back) {
            assert!((p[0] - q[0]).abs() < 1e-9 && (p[1] - q[1]).abs() < 1e-9);
        }
    }

    #[test]
    fn large_arc_keeps_the_centimetre_tolerance_in_plan_coordinates() {
        let (cx, cy, r) = (199_416.202, 438_337.729, 250.0);
        let at = |t: f64| [cx + r * t.cos(), cy + r * t.sin()];
        let pts = arc(at(0.2), at(0.9), at(1.6)).unwrap();
        on_circle(&pts[1..pts.len() - 1], [cx, cy], r);
        assert!(deviation(&pts, [cx, cy], r) <= TOLERANCE + 1e-9);
        assert!(pts.len() > 10 && pts.len() < 200, "{}", pts.len());
    }

    #[test]
    fn collinear_control_points_make_a_straight_line() {
        assert_eq!(arc([0.0, 0.0], [5.0, 0.0], [10.0, 0.0]).unwrap(), vec![[0.0, 0.0], [10.0, 0.0]]);
        assert_eq!(arc([0.0, 0.0], [15.0, 0.0], [10.0, 0.0]).unwrap(), vec![[0.0, 0.0], [15.0, 0.0], [10.0, 0.0]]);
        assert!(arc([0.0, 0.0], [1.0, 1.0], [0.0, 0.0]).is_err());
        assert!(arc([1.0, 1.0], [1.0, 1.0], [1.0, 1.0]).is_err(), "three equal points are no arc");
        assert!(arc_string(&[[0.0, 0.0], [1.0, 1.0]]).is_err());
    }

    #[test]
    fn arc_string_joins_its_arcs_on_the_shared_control_points() {
        let pts = arc_string(&[[0.0, 0.0], [1.0, 1.0], [2.0, 0.0], [3.0, -1.0], [4.0, 0.0]]).unwrap();
        assert!(pts.contains(&[2.0, 0.0]));
        assert_eq!(pts.iter().filter(|p| **p == [2.0, 0.0]).count(), 1);
        assert_eq!(*pts.last().unwrap(), [4.0, 0.0]);
    }

    #[test]
    fn full_circles_close_on_their_first_point() {
        let pts = circle_through(&[[1.0, 0.0], [0.0, 1.0], [-1.0, 0.0]]).unwrap();
        assert_eq!(pts[0], [1.0, 0.0]);
        assert_eq!(*pts.last().unwrap(), [1.0, 0.0]);
        on_circle(&pts, [0.0, 0.0], 1.0);
        assert!(pts[1][1] > 0.0, "counter-clockwise, as the control points turn");
        assert_eq!(pts.len(), 73);
        let pts = arc_by_centre([10.0, 10.0], 2.0, 0.0, 0.0, true).unwrap();
        assert_eq!(pts[0], [12.0, 10.0]);
        assert_eq!(pts[0], *pts.last().unwrap());
        on_circle(&pts, [10.0, 10.0], 2.0);
    }

    #[test]
    fn arc_by_centre_follows_the_sign_of_its_sweep() {
        let pts = arc_by_centre([0.0, 0.0], 1.0, 0.0, PI / 2.0, false).unwrap();
        assert!((pts.last().unwrap()[1] - 1.0).abs() < 1e-12 && pts[1][1] > 0.0);
        let pts = arc_by_centre([0.0, 0.0], 1.0, 0.0, -PI / 2.0, false).unwrap();
        assert!((pts.last().unwrap()[1] + 1.0).abs() < 1e-12 && pts[1][1] < 0.0);
        assert!(arc_by_centre([0.0, 0.0], 0.0, 0.0, 1.0, false).is_err());
    }

    fn read(xml: &str) -> Result<Vec<XY>, CurveError> {
        read_in(xml, Ok(true))
    }

    fn read_in(xml: &str, metres: Result<bool, &str>) -> Result<Vec<XY>, CurveError> {
        let xml = format!(r#"<r xmlns:gml="http://www.opengis.net/gml" xmlns:xlink="http://www.w3.org/1999/xlink">{xml}</r>"#);
        let doc = roxmltree::Document::parse(&xml).unwrap();
        let root = doc.root_element().first_element_child().unwrap();
        let points = |n: Node| -> Result<Vec<XY>, CurveError> {
            let mut out = vec![];
            for t in n.descendants().filter(|d| d.has_tag_name("posList") || d.has_tag_name("pos")) {
                let v: Vec<f64> = t.text().unwrap().split_whitespace().map(|s| s.parse().unwrap()).collect();
                out.extend(v.chunks(2).map(|c| [c[0], c[1]]));
            }
            Ok(out)
        };
        let resolve = |id: &str| -> Result<Node, CurveError> {
            let id = id.trim_start_matches('#');
            doc.descendants().find(|n| n.attributes().any(|a| a.name() == "id" && a.value() == id)).ok_or(CurveError::Invalid("missing".into()))
        };
        let asked = std::cell::Cell::new(0);
        let metres = || {
            asked.set(asked.get() + 1);
            metres.map_err(str::to_string)
        };
        let out = curve(root, &points, &resolve, &metres);
        assert!(asked.get() == 0 || xml.contains("ByCenterPoint"), "units are asked only for arcs by centre");
        out
    }

    #[test]
    fn orientation_minus_reverses_the_referenced_curve() {
        let line = r#"<gml:LineString gml:id="l"><gml:posList>0 0 10 0 10 10</gml:posList></gml:LineString>"#;
        let ring = format!(r##"<gml:Ring><gml:curveMember><gml:LineString><gml:posList>0 10 0 0</gml:posList></gml:LineString></gml:curveMember><gml:curveMember><gml:OrientableCurve orientation="-"><gml:baseCurve xlink:href="#l"/></gml:OrientableCurve></gml:curveMember><gml:curveMember><gml:LineString><gml:posList>10 10 0 10</gml:posList></gml:LineString></gml:curveMember></gml:Ring>{line}"##);
        // The reversed line runs 10 10 → 0 0, so the ring only connects the other way.
        assert!(read(&ring).is_err());
        let ring = ring.replace("0 10 0 0", "0 10 10 10").replace("10 10 0 10", "0 0 0 10");
        assert_eq!(read(&ring).unwrap(), vec![[0.0, 10.0], [10.0, 10.0], [10.0, 0.0], [0.0, 0.0], [0.0, 10.0]]);
        let arc = r#"<gml:OrientableCurve orientation="-"><gml:baseCurve><gml:Curve><gml:segments><gml:Arc><gml:posList>0 0 1 1 2 0</gml:posList></gml:Arc></gml:segments></gml:Curve></gml:baseCurve></gml:OrientableCurve>"#;
        let pts = read(arc).unwrap();
        assert_eq!((pts[0], *pts.last().unwrap()), ([2.0, 0.0], [0.0, 0.0]));
        assert!(pts.iter().all(|p| p[1] >= -1e-12));
    }

    #[test]
    fn imro_ring_of_arcs_and_lines_closes_without_duplicate_points() {
        // The structure of NL.IMRO.0226.BPBuitengebied-VS02: a Ring with one
        // Curve whose segments mix Arc and LineStringSegment.
        let ring = r#"<gml:Ring><gml:curveMember><gml:Curve><gml:segments>
            <gml:Arc><gml:posList>199411.202 438337.729 199416.202 438332.729 199421.202 438337.729</gml:posList></gml:Arc>
            <gml:LineStringSegment><gml:posList>199421.202 438337.729 199421.202 438347.729</gml:posList></gml:LineStringSegment>
            <gml:Arc><gml:posList>199421.202 438347.729 199416.202 438352.729 199411.202 438347.729</gml:posList></gml:Arc>
            <gml:LineStringSegment><gml:posList>199411.202 438347.729 199411.202 438337.729</gml:posList></gml:LineStringSegment>
        </gml:segments></gml:Curve></gml:curveMember></gml:Ring>"#;
        let pts = read(ring).unwrap();
        assert_eq!(pts.first(), pts.last());
        assert!(pts.windows(2).all(|w| w[0] != w[1]), "no repeated vertices");
        assert!(pts.contains(&[199421.202, 438337.729]) && pts.contains(&[199411.202, 438347.729]));
        // Lower arc under y 438337.729, upper above 438347.729: the shape is a slot.
        let (min, max) = pts.iter().fold((f64::MAX, f64::MIN), |(a, b), p| (a.min(p[1]), b.max(p[1])));
        assert!((min - 438332.729).abs() < 1e-6 && (max - 438352.729).abs() < 1e-6);
    }

    #[test]
    fn splines_and_unknown_units_are_unsupported_not_invalid() {
        for part in [
            "<gml:BSpline><gml:posList>0 0 1 1 2 0</gml:posList></gml:BSpline>",
            r#"<gml:ArcByCenterPoint><gml:pos>0 0</gml:pos><gml:radius uom="ft">1</gml:radius><gml:startAngle uom="deg">0</gml:startAngle><gml:endAngle uom="deg">90</gml:endAngle></gml:ArcByCenterPoint>"#,
            r#"<gml:ArcByCenterPoint><gml:pos>0 0</gml:pos><gml:radius uom="m">1</gml:radius><gml:startAngle uom="mil">0</gml:startAngle><gml:endAngle uom="mil">90</gml:endAngle></gml:ArcByCenterPoint>"#,
        ] {
            let curve = format!("<gml:Curve><gml:segments>{part}</gml:segments></gml:Curve>");
            assert!(matches!(read(&curve), Err(CurveError::Unsupported(_))), "{part}");
        }
        let quarter = r#"<gml:Curve><gml:segments><gml:ArcByCenterPoint><gml:pos>0 0</gml:pos><gml:radius uom="urn:ogc:def:uom:EPSG::9001">1</gml:radius><gml:startAngle uom="urn:ogc:def:uom:EPSG::9102">0</gml:startAngle><gml:endAngle uom="rad">1.5707963267948966</gml:endAngle></gml:ArcByCenterPoint></gml:segments></gml:Curve>"#;
        let pts = read(quarter).unwrap();
        assert!((pts.last().unwrap()[1] - 1.0).abs() < 1e-12);
    }

    /// A quarter circle around the origin: its computed end (6.1e-16, 10)
    /// meets the exact control point (0, 10) by rounding only.
    const QUARTER: &str = r#"<gml:ArcByCenterPoint><gml:pos>0 0</gml:pos><gml:radius uom="m">10</gml:radius><gml:startAngle uom="deg">0</gml:startAngle><gml:endAngle uom="deg">90</gml:endAngle></gml:ArcByCenterPoint>"#;

    #[test]
    fn computed_arc_ends_join_their_neighbours_exactly() {
        let open = format!("<gml:Curve><gml:segments>{QUARTER}<gml:LineStringSegment><gml:posList>0 10 -10 10</gml:posList></gml:LineStringSegment></gml:segments></gml:Curve>");
        let pts = read(&open).unwrap();
        assert_eq!(pts[0], [10.0, 0.0]);
        assert!(pts.contains(&[0.0, 10.0]), "the exact control point stays");
        assert_eq!(*pts.last().unwrap(), [-10.0, 10.0]);
        assert!(pts.windows(2).all(|w| w[0] != w[1]));
        // A ring that ends on the computed end closes on its exact first point.
        let ring = format!("<gml:Ring><gml:curveMember><gml:Curve><gml:segments><gml:LineStringSegment><gml:posList>0 10 0 0 10 0</gml:posList></gml:LineStringSegment>{QUARTER}</gml:segments></gml:Curve></gml:curveMember></gml:Ring>");
        let pts = read(&ring).unwrap();
        assert_eq!((pts[0], *pts.last().unwrap()), ([0.0, 10.0], [0.0, 10.0]));
        // A real gap still fails, after the arc and between exact parts.
        assert!(matches!(read(&open.replace("0 10 -10 10", "0 10.001 -10 10")), Err(CurveError::Invalid(_))));
        let exact = "<gml:Curve><gml:segments><gml:LineStringSegment><gml:posList>0 0 10 0</gml:posList></gml:LineStringSegment><gml:LineStringSegment><gml:posList>10 0.000000000001 10 10</gml:posList></gml:LineStringSegment></gml:segments></gml:Curve>";
        assert!(read(exact).is_err(), "exact parts must meet exactly");
    }

    #[test]
    fn a_radius_in_metres_needs_coordinates_in_metres() {
        let arc = format!("<gml:Curve><gml:segments>{QUARTER}</gml:segments></gml:Curve>");
        assert!(read_in(&arc, Ok(true)).is_ok());
        assert!(matches!(read_in(&arc, Ok(false)), Err(CurveError::Unsupported(_))));
        // Three-point arcs carry no length, so they work in any system.
        assert!(read_in("<gml:Curve><gml:segments><gml:Arc><gml:posList>0 0 1 1 2 0</gml:posList></gml:Arc></gml:segments></gml:Curve>", Ok(false)).is_ok());
    }

    #[test]
    fn a_comment_inside_a_radius_keeps_the_whole_number() {
        let arc = format!("<gml:Curve><gml:segments>{}</gml:segments></gml:Curve>", QUARTER.replace(">10<", ">1<!-- c -->0<"));
        let pts = read(&arc).unwrap();
        assert_eq!(pts[0], [10.0, 0.0]);
    }

    #[test]
    fn an_arc_beyond_the_chord_cap_is_unsupported() {
        let arc = format!("<gml:Curve><gml:segments>{}</gml:segments></gml:Curve>", QUARTER.replace(">10<", ">10000000<").replace(">90<", ">360<"));
        assert!(matches!(read(&arc), Err(CurveError::Unsupported(_))));
    }

    #[test]
    fn an_unsupported_part_does_not_hide_a_broken_one() {
        let spline = "<gml:BSpline><gml:posList>0 0 1 1 2 0</gml:posList></gml:BSpline>";
        let broken = r##"<gml:LineStringSegment xlink:href="#missing"/>"##;
        for segments in [format!("{spline}{broken}"), format!("{broken}{spline}")] {
            let curve = format!("<gml:Curve><gml:segments>{segments}</gml:segments></gml:Curve>");
            assert!(matches!(read(&curve), Err(CurveError::Invalid(_))), "{segments}");
        }
        // Parts after the unsupported one are still read; the curve is
        // unsupported as a whole.
        let curve = format!("<gml:Curve><gml:segments>{spline}<gml:LineStringSegment><gml:posList>5 5 6 6</gml:posList></gml:LineStringSegment></gml:segments></gml:Curve>");
        assert!(matches!(read(&curve), Err(CurveError::Unsupported(_))));
    }

    /// The same quarter circle far from the origin (EPSG:3857 eastings).
    const FAR: &str = r#"<gml:ArcByCenterPoint><gml:pos>19000000 0</gml:pos><gml:radius uom="m">10</gml:radius><gml:startAngle uom="deg">0</gml:startAngle><gml:endAngle uom="deg">90</gml:endAngle></gml:ArcByCenterPoint>"#;

    #[test]
    fn rounding_slack_does_not_grow_with_the_coordinates() {
        let open = |next: &str| format!("<gml:Curve><gml:segments>{FAR}<gml:LineStringSegment><gml:posList>{next} 18999990 10</gml:posList></gml:LineStringSegment></gml:segments></gml:Curve>");
        assert!(read(&open("19000000 10")).is_ok());
        assert!(matches!(read(&open("19000000 10.015")), Err(CurveError::Invalid(_))), "a 15 mm gap is a gap");
        // A ring open by 15 mm is not snapped shut: it is refused.
        let ring = format!("<gml:Ring><gml:curveMember><gml:Curve><gml:segments><gml:LineStringSegment><gml:posList>19000000 10.015 18999990 0 19000010 0</gml:posList></gml:LineStringSegment>{FAR}</gml:segments></gml:Curve></gml:curveMember></gml:Ring>");
        assert!(matches!(read(&ring), Err(CurveError::Invalid(_))));
    }

    #[test]
    fn joins_after_an_unsupported_part_are_still_checked() {
        let spline = "<gml:BSpline><gml:posList>0 0 1 1 2 0</gml:posList></gml:BSpline>";
        let apart = "<gml:LineStringSegment><gml:posList>0 0 1 0</gml:posList></gml:LineStringSegment><gml:LineStringSegment><gml:posList>5 0 6 0</gml:posList></gml:LineStringSegment>";
        for segments in [format!("{spline}{apart}"), format!("{apart}{spline}")] {
            let curve = format!("<gml:Curve><gml:segments>{segments}</gml:segments></gml:Curve>");
            assert!(matches!(read(&curve), Err(CurveError::Invalid(_))), "{segments}");
        }
        // Only the join across the spline itself goes unchecked, also when it
        // sits in a reversed part of its own.
        let around = format!("<gml:Curve><gml:segments><gml:LineStringSegment><gml:posList>0 0 1 0</gml:posList></gml:LineStringSegment>{spline}<gml:LineStringSegment><gml:posList>5 0 6 0</gml:posList></gml:LineStringSegment></gml:segments></gml:Curve>");
        assert!(matches!(read(&around), Err(CurveError::Unsupported(_))));
        let reversed = format!("<gml:CompositeCurve><gml:curveMember><gml:LineString><gml:posList>0 0 1 0</gml:posList></gml:LineString></gml:curveMember><gml:curveMember><gml:OrientableCurve orientation=\"-\"><gml:baseCurve><gml:Curve><gml:segments>{spline}<gml:LineStringSegment><gml:posList>7 0 8 0</gml:posList></gml:LineStringSegment></gml:segments></gml:Curve></gml:baseCurve></gml:OrientableCurve></gml:curveMember><gml:curveMember><gml:LineString><gml:posList>9 0 10 0</gml:posList></gml:LineString></gml:curveMember></gml:CompositeCurve>");
        // Reversed, the part runs 8 0 → 7 0 → spline: 1 0 → 8 0 is a real gap.
        assert!(matches!(read(&reversed), Err(CurveError::Invalid(_))));
        let joined = reversed.replace("7 0 8 0", "7 0 1 0");
        assert!(matches!(read(&joined), Err(CurveError::Unsupported(_))), "the gap after the spline is not checked");
    }

    #[test]
    fn a_broken_arc_by_centre_is_invalid_whatever_its_unit() {
        let broken = [
            QUARTER.replace(">10<", ">oops<").replace("uom=\"m\"", "uom=\"ft\""),
            QUARTER.replace(">10<", ">-10<").replace("uom=\"m\"", "uom=\"ft\""),
            QUARTER.replace(">90<", ">x<").replace("uom=\"deg\"", "uom=\"mil\""),
            QUARTER.replace("<gml:endAngle uom=\"deg\">90</gml:endAngle>", "").replace("uom=\"m\"", "uom=\"ft\""),
        ];
        for arc in &broken {
            let curve = format!("<gml:Curve><gml:segments>{arc}</gml:segments></gml:Curve>");
            assert!(matches!(read(&curve), Err(CurveError::Invalid(_))), "{arc}");
        }
        let curve = format!("<gml:Curve><gml:segments>{}</gml:segments></gml:Curve>", QUARTER.replace(">10<", ">oops<"));
        assert!(matches!(read_in(&curve, Ok(false)), Err(CurveError::Invalid(_))), "a system in degrees does not hide it");
    }

    #[test]
    fn an_unknown_system_is_told_apart_from_one_in_degrees() {
        let arc = format!("<gml:Curve><gml:segments>{QUARTER}</gml:segments></gml:Curve>");
        let degrees = read_in(&arc, Ok(false)).unwrap_err();
        let unknown = read_in(&arc, Err("EPSG:25830 unavailable")).unwrap_err();
        assert!(matches!(unknown, CurveError::Unsupported(ref e) if e.contains("EPSG:25830 unavailable")), "{unknown}");
        assert!(matches!(degrees, CurveError::Unsupported(_)) && degrees != unknown);
        // An arc without length is broken in any system.
        let flat = format!("<gml:Curve><gml:segments>{}</gml:segments></gml:Curve>", QUARTER.replace(">0<", ">90<"));
        for units in [Ok(true), Ok(false), Err("unavailable")] {
            assert!(matches!(read_in(&flat, units), Err(CurveError::Invalid(_))), "{units:?}");
        }
    }

    #[test]
    fn a_ring_must_close_when_both_its_ends_are_known() {
        let spline = "<gml:BSpline><gml:posList>1 0 2 0.5 1 1</gml:posList></gml:BSpline>";
        let line = |p: &str| format!("<gml:LineStringSegment><gml:posList>{p}</gml:posList></gml:LineStringSegment>");
        let ring = |segments: String| format!("<gml:Ring><gml:curveMember><gml:Curve><gml:segments>{segments}</gml:segments></gml:Curve></gml:curveMember></gml:Ring>");
        let open = ring(format!("{}{spline}{}", line("0 0 1 0"), line("1 1 0 1")));
        assert!(matches!(read(&open), Err(CurveError::Invalid(_))), "both ends known: an open ring is broken");
        let closed = ring(format!("{}{spline}{}", line("0 0 1 0"), line("1 1 0 0")));
        assert!(matches!(read(&closed), Err(CurveError::Unsupported(_))));
        let unknown_end = ring(format!("{}{}{spline}", line("0 0 1 0"), line("1 0 1 1")));
        assert!(matches!(read(&unknown_end), Err(CurveError::Unsupported(_))), "the spline is the closing edge");
        assert!(matches!(read("<gml:LinearRing><gml:posList>0 0 1 0 1 1</gml:posList></gml:LinearRing>"), Err(CurveError::Invalid(_))));
    }
}
