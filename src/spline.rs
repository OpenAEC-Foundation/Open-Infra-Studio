use ocs_plugin_api::host::codec::{entities::Spline, Vector3};

pub(crate) fn de_boor(s: &Spline, span: usize, parameter: impl Fn(usize) -> f64) -> (Vector3, f64) {
    let degree = s.degree.max(1) as usize;
    let mut d: Vec<_> = (span - degree..=span)
        .map(|i| {
            let w = s.weights.get(i).copied().filter(|w| *w > 0.0).unwrap_or(1.0);
            (s.control_points[i] * w, w)
        })
        .collect();
    for r in 1..=degree {
        let t = parameter(r);
        for j in (r..=degree).rev() {
            let i = j + span - degree;
            let den = s.knots[i + degree + 1 - r] - s.knots[i];
            let a = if den > 0.0 { (t - s.knots[i]) / den } else { 0.0 };
            d[j] = (d[j - 1].0 * (1.0 - a) + d[j].0 * a, d[j - 1].1 * (1.0 - a) + d[j].1 * a);
        }
    }
    d[degree]
}
