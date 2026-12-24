use serde::Serialize;

use crate::lang::tr;

const MOST_OUTSIDE: f64 = 0.5;
const MUCH_TOO_LARGE: f64 = 0.8;

#[derive(Clone, Debug, PartialEq)]
pub enum Judged {
    Good,
    Doubtful(String),
    Wrong(String),
    OnlyAroundTheSample,
    NotLookedAt(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Findings {
    pub failures: Vec<String>,
    pub doubts: Vec<String>,
    pub only_around_the_sample: Vec<String>,
    pub not_checked: Vec<String>,
}

impl Findings {
    pub fn take(&mut self, claim: &str, judged: Judged) {
        let (list, line) = match judged {
            Judged::Good => return,
            Judged::Doubtful(says) => (&mut self.doubts, format!("{claim} · {says}")),
            Judged::Wrong(says) => (&mut self.failures, format!("{claim} · {says}")),
            Judged::OnlyAroundTheSample => (&mut self.only_around_the_sample, claim.to_owned()),
            Judged::NotLookedAt(why) => (&mut self.not_checked, format!("{claim}: {why}")),
        };
        if !list.contains(&line) {
            list.push(line);
        }
    }
}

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

fn written(b: [f64; 4]) -> String {
    format!("[{}]", b.map(|x| format!("{x:.3}")).join(", "))
}

pub fn covers(form: [f64; 4], layers: &[(&str, Result<Option<[f64; 4]>, String>)]) -> (Option<Covers>, Judged) {
    let unknown: Vec<String> = layers.iter().filter_map(|(layer, extent)| {
        let why = match extent {
            Ok(Some(extent)) if on_earth(*extent) => return None,
            Ok(Some(extent)) => format!("{} {}", tr("het vak van de leverancier ligt niet op aarde:", "the supplier's box is not on earth:"), written(*extent)),
            Ok(None) => tr("de leverancier noemt geen vak", "the supplier names no box").to_owned(),
            Err(why) => why.clone(),
        };
        Some(format!("{} {layer}: {why}", tr("laag", "layer")))
    }).collect();
    let supplier = layers.iter().filter_map(|(_, extent)| extent.as_ref().ok().copied().flatten()).reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]);
    let Some(supplier) = supplier.filter(|_| unknown.is_empty()) else {
        return (None, Judged::NotLookedAt(unknown.join("; ")));
    };
    if !on_earth(form) {
        return (None, Judged::Wrong(format!("{} {}", written(form), tr("ligt niet op aarde", "is not on earth"))));
    }
    let both = size(shared(form, supplier));
    let outside = |whole: [f64; 4]| ((1.0 - both / size(whole)) * 1000.0).round() / 1000.0;
    let covers = Covers { form, supplier, of_the_form_outside_the_supplier: outside(form), of_the_supplier_outside_the_form: outside(supplier) };
    let judged = covers.judged();
    (Some(covers), judged)
}

pub fn sample_inside(form: [f64; 4], sample: Option<[f64; 4]>) -> Judged {
    let Some(sample) = sample else {
        return Judged::NotLookedAt(tr("het stelsel van het voorbeeld is niet naar graden om te rekenen", "the CRS of the sample does not convert to degrees").into());
    };
    let [w, s, e, n] = shared(form, sample);
    if w <= e && s <= n {
        return Judged::Good;
    }
    Judged::Wrong(format!("{} · {} {}", written(form), tr("het voorbeeld ligt erbuiten, dus de bron wordt daar niet aangeboden:", "the sample lies outside it, so the source is not offered there:"), written(sample)))
}

impl Covers {
    fn judged(&self) -> Judged {
        let boxes = format!("{} · {} {}", written(self.form), tr("de leverancier zegt", "the supplier says"), written(self.supplier));
        let (supplier_outside, form_outside) = (self.of_the_supplier_outside_the_form, self.of_the_form_outside_the_supplier);
        if form_outside > MOST_OUTSIDE && supplier_outside > MOST_OUTSIDE {
            return Judged::Wrong(format!("{boxes} · {}", tr("de twee vakken overlappen nauwelijks", "the two boxes hardly overlap")));
        }
        let (part, says) = if supplier_outside > MOST_OUTSIDE {
            (supplier_outside, tr("van de laag ligt buiten het vak van het formulier; daar wordt de bron niet aangeboden", "of the layer lies outside the form's box; the source is not offered there"))
        } else if form_outside > MUCH_TOO_LARGE {
            (form_outside, tr("van het vak van het formulier ligt buiten de laag; daar wordt een lege bron aangeboden", "of the form's box lies outside the layer; an empty source is offered there"))
        } else {
            return Judged::Good;
        };
        Judged::Doubtful(format!("{boxes} · {:.0} % {says}", part * 100.0))
    }
}
