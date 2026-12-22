use serde::Serialize;

use crate::lang::tr;

const MOST_OUTSIDE: f64 = 0.5;
const MUCH_TOO_LARGE: f64 = 0.8;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Covers {
    pub form: [f64; 4],
    pub supplier: [f64; 4],
    pub of_the_form_outside_the_supplier: f64,
    pub of_the_supplier_outside_the_form: f64,
}

fn size([w, s, e, n]: [f64; 4]) -> f64 {
    (e - w).max(0.0) * (n - s).max(0.0)
}

fn shared(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
}

fn on_earth([w, s, e, n]: [f64; 4]) -> bool {
    [w, e].iter().all(|x| (-180.5..=360.5).contains(x)) && [s, n].iter().all(|y| (-90.5..=90.5).contains(y)) && w < e && s < n
}

pub fn covers(form: [f64; 4], layers: &[Option<[f64; 4]>]) -> Option<Covers> {
    let boxes: Vec<[f64; 4]> = layers.iter().copied().collect::<Option<Vec<_>>>()?;
    let supplier = boxes.into_iter().reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])?;
    if !on_earth(supplier) || !on_earth(form) {
        return None;
    }
    let both = size(shared(form, supplier));
    let outside = |whole: [f64; 4]| ((1.0 - both / size(whole)) * 1000.0).round() / 1000.0;
    Some(Covers { form, supplier, of_the_form_outside_the_supplier: outside(form), of_the_supplier_outside_the_form: outside(supplier) })
}

pub fn sample_outside(form: [f64; 4], sample: [f64; 4]) -> Option<String> {
    let [w, s, e, n] = shared(form, sample);
    let written = |b: [f64; 4]| b.map(|x| format!("{x:.3}")).join(", ");
    (w > e || s > n).then(|| format!("coverage.box [{}] · {} [{}]", written(form),
        tr("het voorbeeld ligt erbuiten, dus de bron wordt daar niet aangeboden:", "the sample lies outside it, so the source is not offered there:"), written(sample)))
}

impl Covers {
    fn boxes(&self) -> String {
        let written = |b: [f64; 4]| b.map(|x| format!("{x:.3}")).join(", ");
        format!("coverage.box [{}] · {} [{}]", written(self.form), tr("de leverancier zegt", "the supplier says"), written(self.supplier))
    }

    pub fn wrong(&self) -> Option<String> {
        (self.of_the_form_outside_the_supplier > MOST_OUTSIDE && self.of_the_supplier_outside_the_form > MOST_OUTSIDE).then(|| format!("{} · {}", self.boxes(),
            tr("de twee vakken overlappen nauwelijks", "the two boxes hardly overlap")))
    }

    pub fn doubtful(&self) -> Option<String> {
        if self.wrong().is_some() {
            return None;
        }
        let (part, says) = if self.of_the_supplier_outside_the_form > MOST_OUTSIDE {
            (self.of_the_supplier_outside_the_form, tr("van de laag ligt buiten het vak van het formulier; daar wordt de bron niet aangeboden", "of the layer lies outside the form's box; the source is not offered there"))
        } else if self.of_the_form_outside_the_supplier > MUCH_TOO_LARGE {
            (self.of_the_form_outside_the_supplier, tr("van het vak van het formulier ligt buiten de laag; daar wordt een lege bron aangeboden", "of the form's box lies outside the layer; an empty source is offered there"))
        } else {
            return None;
        };
        Some(format!("{} · {:.0} % {says}", self.boxes(), part * 100.0))
    }
}
