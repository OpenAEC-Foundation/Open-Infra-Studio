use super::{tr, tr_format, Handle, Plan, P3};
use crate::civiel::api::Args;
use crate::hoogte::decimal;
use crate::object_data::DrawingPoint;

#[derive(Clone, Copy)]
enum Rule {
    High,
    Low,
    Mean,
}

impl Rule {
    fn keyword(self) -> &'static str {
        match self {
            Self::High => tr("DUBBEL=HOOGSTE", "DUPLICATES=HIGHEST"),
            Self::Low => tr("DUBBEL=LAAGSTE", "DUPLICATES=LOWEST"),
            Self::Mean => tr("DUBBEL=GEMIDDELDE", "DUPLICATES=AVERAGE"),
        }
    }
}

#[derive(Default)]
pub struct HeightOptions {
    rule: Option<Rule>,
    pub(super) zero: bool,
    command: String,
    selection: bool,
}

impl HeightOptions {
    pub const KEYS: &'static [&'static str] = &["DUBBEL", "DUPLICATES", "NULHOOGTE", "ZEROHEIGHT"];

    pub fn from_args(args: &Args, source: &super::TinSource) -> Result<Self, String> {
        let rule = match args
            .str("DUBBEL")
            .or(args.str("DUPLICATES"))
            .map(str::to_ascii_uppercase)
            .as_deref()
        {
            None => None,
            Some("HOOGSTE" | "HIGHEST") => Some(Rule::High),
            Some("LAAGSTE" | "LOWEST") => Some(Rule::Low),
            Some("GEMIDDELDE" | "AVERAGE") => Some(Rule::Mean),
            _ => return Err(tr("DUBBEL: HOOGSTE, LAAGSTE of GEMIDDELDE", "DUPLICATES: HIGHEST, LOWEST or AVERAGE").into()),
        };
        let zero = match args
            .str("NULHOOGTE")
            .or(args.str("ZEROHEIGHT"))
            .map(str::to_ascii_uppercase)
            .as_deref()
        {
            None | Some("NEE" | "NO" | "FALSE" | "0" | "OFF" | "UIT") => false,
            Some("JA" | "YES" | "TRUE" | "1" | "ON" | "AAN") => true,
            _ => return Err(tr("NULHOOGTE: JA of NEE", "ZEROHEIGHT: YES or NO").into()),
        };
        let selection = matches!(
            source,
            super::TinSource::Auto | super::TinSource::Selection | super::TinSource::Coded { selected: true, .. }
        );
        let set: &[(&str, &str)] = if selection { &[("BRON", "SELECTIE")] } else { &[] };
        Ok(Self {
            rule,
            zero,
            selection,
            command: args.line_with("CIV_TIN", set, &["DUBBEL", "DUPLICATES"]),
        })
    }

    pub(super) fn survey_first(&self) -> bool {
        self.rule.is_some()
    }

    pub(super) fn external_note(&self) -> &'static str {
        if self.rule.is_none() {
            return "";
        }
        tr(
            " DUBBEL is niet toegepast. Deze keuze geldt alleen voor meetpunten uit de tekening.",
            " DUPLICATES was not applied. This choice only applies to survey points in the drawing.",
        )
    }

    pub(super) fn label(&self, source: &mut String) {
        if let Some(rule) = self.rule {
            source.push_str(", ");
            source.push_str(rule.keyword());
        }
    }
}

pub(in crate::civiel) fn different(delta: f64, f: f64) -> bool {
    delta.abs() > 0.050000001 * f
}

struct Shot<'a> {
    index: usize,
    number: Option<&'a str>,
    handle: Handle,
}

#[derive(Default)]
pub(super) struct Shots<'a>(Vec<Shot<'a>>);

impl<'a> Shots<'a> {
    pub fn add(&mut self, index: usize, p: &DrawingPoint<'a>, handle: Handle) {
        self.0.push(Shot {
            index,
            number: p.number,
            handle,
        });
    }

    pub fn resolve(mut self, points: &mut [P3], f: f64, opts: &HeightOptions) -> Result<String, String> {
        let plan = Plan::of(points, f);
        let spot = |s: &Shot| Plan::millimetre(plan.at(points[s.index]));
        self.0.sort_by_cached_key(spot);
        let mut pairs = 0usize;
        let mut large = 0usize;
        let mut worst = Vec::new();
        let mut changes = Vec::new();
        for group in self.0.chunk_by(|a, b| spot(a) == spot(b)).filter(|g| g.len() > 1) {
            let z = |s: &Shot| points[s.index][2];
            let mut sorted: Vec<_> = group.iter().collect();
            sorted.sort_by(|a, b| z(a).total_cmp(&z(b)));
            let (low, high) = (sorted[0], sorted[group.len() - 1]);
            let delta = z(high) - z(low);
            if delta == 0.0 {
                continue;
            }
            for (i, shot) in sorted.iter().enumerate() {
                pairs += sorted[..i].partition_point(|p| z(p) < z(shot));
                large += sorted[..i].partition_point(|p| different(z(shot) - z(p), f));
            }
            if opts.rule.is_none() && different(delta, f) {
                worst.push((delta, low, high));
            }
            let chosen = match opts.rule {
                Some(Rule::High) => z(high),
                Some(Rule::Low) => z(low),
                Some(Rule::Mean) => group.iter().map(z).sum::<f64>() / group.len() as f64,
                None => z(&group[0]),
            };
            changes.extend(group.iter().map(|s| (s.index, chosen)));
        }
        if !worst.is_empty() {
            worst.sort_by(|a, b| b.0.total_cmp(&a.0));
            let describe = |s: &Shot| {
                let name = s.number.map(str::to_owned).unwrap_or_else(|| format!("#{:X}", u64::from(s.handle)));
                format!("{name} ({} m)", decimal(points[s.index][2] / f))
            };
            let examples = worst
                .iter()
                .take(3)
                .map(|(_, a, b)| format!("{} / {}", describe(a), describe(b)))
                .collect::<Vec<_>>()
                .join(", ");
            let command = if opts.command.is_empty() {
                "CIV_TIN BRON=SELECTIE"
            } else {
                &opts.command
            };
            let again = if opts.selection || opts.command.is_empty() {
                tr(
                    " Selecteer dezelfde objecten opnieuw voordat je het commando uitvoert.",
                    " Select the same objects again before running the command.",
                )
            } else {
                ""
            };
            let choices = [Rule::High, Rule::Low, Rule::Mean]
                .map(|r| format!(">{command} {}", r.keyword()))
                .join("\n");
            return Err(tr_format!(
                "Meetpuntparen op dezelfde plek met meer dan 5 cm hoogteverschil: {large}. Grootste verschillen: {examples}.{again} Controleer de punten of kies voor alle paren tegelijk:\n{choices}",
                "Survey point pairs at the same position differing by more than 5 cm: {large}. Largest differences: {examples}.{again} Check the points or choose one rule for all pairs:\n{choices}",
            ));
        }
        for (index, z) in changes {
            points[index][2] = z;
        }
        Ok(match (pairs, opts.rule) {
            (0, _) => String::new(),
            (_, None) => tr_format!(
                " Meetpuntparen op dezelfde plek met hoogstens 5 cm verschil: {pairs}. De eerste hoogte is gebruikt.",
                " Survey point pairs at the same position differing by at most 5 cm: {pairs}. Used the first height."
            ),
            _ => tr_format!(
                " Meetpuntparen met verschillende hoogten op dezelfde plek: {pairs}.",
                " Survey point pairs with different heights at the same position: {pairs}."
            ),
        })
    }
}
