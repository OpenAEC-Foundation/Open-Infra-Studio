use super::P3;
use crate::spline::de_boor;
use ocs_plugin_api::host::codec::{entities::Spline, Vector3};

type Control = (Vector3, f64);

fn flatten(controls: Vec<Control>, tolerance: f64, points: &mut Vec<P3>) -> Option<()> {
    let point = |(p, w): Control| p / w;
    let mut parts = vec![controls];
    while let Some(mut part) = parts.pop() {
        let a = point(part[0]);
        let b = point(*part.last()?);
        let chord = b - a;
        let length2 = chord.length_squared();
        if !length2.is_finite() || points.len() >= super::MAX_TRIANGLES || parts.len() > 52 {
            return None;
        }
        let close = |&control: &Control| {
            let v = point(control) - a;
            let t = if length2 > 0.0 {
                (v.dot(&chord) / length2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            (v - chord * t).length() <= tolerance
        };
        if part.iter().all(close) {
            if points.is_empty() {
                points.push([a.x, a.y, a.z]);
            }
            points.push([b.x, b.y, b.z]);
        } else {
            let mut left = vec![part[0]];
            for n in (1..part.len()).rev() {
                for j in 0..n {
                    let (p, w) = part[j];
                    let (q, u) = part[j + 1];
                    part[j] = ((p + q) * 0.5, (w + u) * 0.5);
                }
                left.push(part[0]);
            }
            parts.extend([part, left]);
        }
    }
    Some(())
}

fn fitted(s: &Spline, tolerance: f64) -> Option<Vec<P3>> {
    let mut q = s.fit_points.clone();
    if q.len() < 2 || s.degree != 3 {
        return None;
    }
    let periodic = (s.flags.closed || s.flags.periodic) && s.begin_tangent == Vector3::ZERO && s.end_tangent == Vector3::ZERO;
    if periodic && q.first() != q.last() {
        q.push(q[0]);
    }
    let n = q.len() - 1;
    let mut steps = Vec::with_capacity(n);
    let mut chord = 0.0;
    for pair in q.windows(2) {
        let d = pair[0].distance(&pair[1]);
        if !d.is_finite() || d < 1e-12 {
            return None;
        }
        chord += d;
        steps.push(match s.knot_parameterization {
            1 => d.sqrt(),
            2 => 1.0,
            _ => d,
        });
    }
    let speed = chord / steps.iter().sum::<f64>();
    let slope = |i: usize| (q[i + 1] - q[i]) / steps[i];
    let mut tangent = vec![Vector3::ZERO; n + 1];
    let end = |v: Vector3, slope: Vector3, next: Vector3| {
        if v == Vector3::ZERO {
            (slope * 3.0 - next) * 0.5
        } else {
            v.normalize() * speed
        }
    };
    for _ in 0..f64::MANTISSA_DIGITS {
        if !periodic {
            tangent[0] = end(s.begin_tangent, slope(0), tangent[1]);
            tangent[n] = end(s.end_tangent, slope(n - 1), tangent[n - 1]);
        }
        for i in usize::from(!periodic)..n {
            let prev = if i == 0 { n - 1 } else { i - 1 };
            let left = (slope(prev) * 3.0 - tangent[prev]) * steps[i];
            let right = (slope(i) * 3.0 - tangent[i + 1]) * steps[prev];
            tangent[i] = (left + right) / (2.0 * (steps[prev] + steps[i]));
        }
        if periodic {
            tangent[n] = tangent[0];
        }
    }
    let mut points = Vec::new();
    for i in 0..n {
        let scale = steps[i] / 3.0;
        let controls = [q[i], q[i] + tangent[i] * scale, q[i + 1] - tangent[i + 1] * scale, q[i + 1]];
        flatten(controls.map(|p| (p, 1.0)).into(), tolerance, &mut points)?;
    }
    Some(points)
}

pub(super) fn samples(s: &Spline, f: f64) -> Option<Vec<P3>> {
    let tolerance = 0.01 * f;
    if s.control_points.is_empty() {
        return fitted(s, tolerance);
    }
    let degree = usize::try_from(s.degree).ok()?;
    let n = s.control_points.len();
    if degree == 0
        || degree > 25
        || n <= degree
        || !s.knots.is_sorted()
        || s.knots.iter().any(|k| !k.is_finite())
        || !s.weights.is_empty() && (s.weights.len() != n || s.weights.iter().any(|&w| w <= 0.0 || !w.is_finite()))
    {
        return None;
    }
    if s.flags.periodic && s.knots.len() == n + 1 {
        let mut extended = s.clone();
        let k = &s.knots;
        let period = k[n] - k[0];
        extended.control_points.extend_from_within(..degree);
        if !s.weights.is_empty() {
            extended.weights.extend_from_within(..degree);
        }
        extended.knots = k[n - degree..n]
            .iter()
            .map(|u| u - period)
            .chain(k.iter().copied())
            .chain(k[1..=degree].iter().map(|u| u + period))
            .collect();
        return samples(&extended, f);
    }
    if s.knots.len() != n + degree + 1 {
        return None;
    }
    let mut points = Vec::new();
    for span in degree..n {
        let (a, b) = (s.knots[span], s.knots[span + 1]);
        if b > a {
            let controls = (0..=degree).map(|j| de_boor(s, span, |r| if r <= j { b } else { a })).collect();
            flatten(controls, tolerance, &mut points)?;
        }
    }
    (!points.is_empty()).then_some(points)
}
