use super::*;

pub(crate) const FILE_RECORD: &str = "uit_bestand";
pub(crate) const STATED_RECORD: &str = "stond_in_bestand";
const APART: char = '|';
const ALIKE_M: f64 = 0.002;
const MANHOLE_VALUES: usize = 6;
const PIPE_VALUES: usize = 7;
const SIZE_NOT_GIVEN: &str = "-";

#[derive(Clone, Debug, PartialEq)]
pub struct FromFile {
    file: String,
    stated: Stated,
}

#[derive(Clone, Debug, PartialEq)]
struct Stated {
    key: String,
    values: Vec<String>,
}

impl Stated {
    fn read(text: &str, values: usize) -> Option<Stated> {
        let mut parts: Vec<String> = text.rsplitn(values + 1, APART).map(str::to_owned).collect();
        let key = parts.pop().filter(|_| parts.len() == values)?;
        parts.reverse();
        Some(Stated { key, values: parts })
    }

    fn written(&self) -> String {
        std::iter::once(self.key.as_str()).chain(self.values.iter().map(String::as_str)).collect::<Vec<_>>().join("|")
    }

    fn of_manhole(put: &Put) -> Stated {
        let [x, y] = put.xy.metres().map(m);
        let ground = put.direct_ground().map(m).unwrap_or_default();
        Stated { key: put.naam.clone(), values: vec![x, y, ground, put.maat.map_or_else(|| SIZE_NOT_GIVEN.into(), maat_text), put.stelsel.code().into(), put.bestaand.to_string()] }
    }

    fn of_pipe(net: &Net, i: usize) -> Stated {
        let l = &net.leidingen[i];
        let level = |z: Option<f64>| z.map(m).unwrap_or_default();
        Stated { key: net.naam_leiding(i), values: vec![level(l.bob_van), level(l.bob_naar), format!("{:.1}", l.dn), l.materiaal.code().into(), l.stelsel.code().into(), l.gwsw_soort().into(), l.bestaand.to_string()] }
    }

    fn holds_for(&self, now: &Stated) -> bool {
        self.key == now.key && self.values.iter().zip(&now.values).all(|(stated, now)| match (stated.parse::<f64>(), now.parse::<f64>()) {
            (Ok(a), Ok(b)) => (a - b).abs() <= ALIKE_M,
            _ => stated.is_empty() || stated == now,
        })
    }

    fn says_the_same(&self, other: &Stated) -> bool {
        self.holds_for(other) && other.holds_for(self)
    }

    fn same_place(&self, other: &Stated) -> bool {
        let place = |stated: &Stated| Stated { key: stated.key.clone(), values: stated.values[..2].to_vec() };
        place(self).says_the_same(&place(other))
    }
}

impl FromFile {
    fn read(e: &EntityType, values: usize) -> Option<FromFile> {
        Some(FromFile { file: data_value(e, FILE_RECORD)?, stated: Stated::read(&data_value(e, STATED_RECORD)?, values)? })
    }

    pub(super) fn of_manhole(e: &EntityType) -> Option<FromFile> {
        FromFile::read(e, MANHOLE_VALUES)
    }

    pub(super) fn of_pipe(e: &EntityType) -> Option<FromFile> {
        FromFile::read(e, PIPE_VALUES)
    }

    pub(super) fn states_levels(&self, (start, end): (f64, f64)) -> bool {
        self.stated.values.iter().zip([start, end]).all(|(stated, now)| stated.parse::<f64>().is_ok_and(|stated| (stated - now).abs() <= ALIKE_M))
    }

    pub(super) fn write(&self, data: &mut Vec<(&'static str, String)>) {
        data.extend([(FILE_RECORD, self.file.clone()), (STATED_RECORD, self.stated.written())]);
    }
}

fn stated_by(from: &Option<FromFile>) -> Option<&Stated> {
    from.as_ref().map(|from| &from.stated)
}

#[derive(PartialEq)]
enum Fate {
    Same,
    Yours,
    Corrected,
}

fn fate(before: Option<&Stated>, now: &Stated, stated: &Stated) -> Fate {
    let untouched = before.is_some_and(|before| before.holds_for(now));
    let corrected = before.is_none_or(|before| !before.says_the_same(stated));
    match (untouched, corrected) {
        _ if stated.holds_for(now) => Fate::Same,
        (true, false) => Fate::Same,
        (true, true) => Fate::Corrected,
        (false, _) => Fate::Yours,
    }
}

impl Net {
    fn stated_in(&mut self, file: &str) {
        let pipes: Vec<Stated> = (0..self.leidingen.len()).map(|i| Stated::of_pipe(self, i)).collect();
        for (l, stated) in self.leidingen.iter_mut().zip(pipes) {
            l.from_file = Some(FromFile { file: file.into(), stated });
        }
        for put in &mut self.putten {
            put.from_file = Some(FromFile { file: file.into(), stated: Stated::of_manhole(put) });
        }
    }

    fn comes_from(&self, file: &str) -> bool {
        self.putten.iter().any(|p| p.from_file.as_ref().is_some_and(|from| from.file == file))
    }

    fn not_as_stated(&self, new: &Net) -> Vec<String> {
        let manholes: Vec<Stated> = self.putten.iter().map(Stated::of_manhole).collect();
        let pipes: Vec<Stated> = (0..self.leidingen.len()).map(|i| Stated::of_pipe(self, i)).collect();
        let differs = |stated: Option<&Stated>, now: &[Stated]| stated.is_some_and(|stated| !now.iter().any(|now| stated.holds_for(now)));
        let puts = new.putten.iter().filter(|p| differs(stated_by(&p.from_file), &manholes)).map(|p| manhole_named(&p.naam));
        let laid = new.leidingen.iter().enumerate().filter(|(_, l)| differs(stated_by(&l.from_file), &pipes)).map(|(i, _)| pipe_named(&new.naam_leiding(i)));
        puts.chain(laid).collect()
    }
}

fn manhole_named(name: &str) -> String {
    t!("put {}", "manhole {}", name)
}

fn pipe_named(name: &str) -> String {
    t!("leiding {}", "pipe {}", name)
}

fn at_least_half<'a>(of: impl Iterator<Item = &'a Stated>, among: &[&Stated]) -> bool {
    let found: Vec<bool> = of.map(|stated| among.iter().any(|other| stated.same_place(other))).collect();
    !found.is_empty() && 2 * found.iter().filter(|found| **found).count() >= found.len()
}

#[derive(Default)]
struct Revision {
    corrected: usize,
    added: usize,
    gone: usize,
    yours: Vec<String>,
}

impl Revision {
    fn changes(&self) -> bool {
        self.corrected + self.added + self.gone > 0
    }

    fn told(&self) -> String {
        let counted = [
            (self.corrected, tr("gewijzigd volgens het bestand", "changed after the file")),
            (self.added, tr("nieuw", "new")),
            (self.gone, tr("weg uit het bestand en weggehaald", "gone from the file and removed")),
        ];
        let mut parts: Vec<String> = counted.iter().filter(|(n, _)| *n > 0).map(|(n, what)| format!("{n} {what}")).collect();
        if parts.is_empty() {
            parts.push(tr("staat er al, ongewijzigd", "already here, unchanged").into());
        }
        if !self.yours.is_empty() {
            parts.push(t!("van u behouden: {}", "yours kept: {}", first_few(&self.yours)));
        }
        parts.join("; ")
    }
}

fn revise(drawn: &Gelezen, new: &Net) -> (Gelezen, Revision) {
    let mut net = drawn.net.clone();
    let mut auto = drawn.verhang_auto.clone();
    let mut told = Revision::default();
    let old_manholes = net.putten.len();
    let mut at_manhole = Vec::with_capacity(new.putten.len());
    for put in &new.putten {
        let Some(stated) = stated_by(&put.from_file) else { continue };
        let known = net.putten.iter().position(|p| stated_by(&p.from_file).is_some_and(|before| before.key == stated.key)).or_else(|| net.putten.iter().position(|p| p.naam == put.naam));
        let Some(at) = known else {
            at_manhole.push(net.putten.len());
            net.putten.push(put.clone());
            told.added += 1;
            continue;
        };
        at_manhole.push(at);
        match fate(stated_by(&net.putten[at].from_file), &Stated::of_manhole(&net.putten[at]), stated) {
            Fate::Same => {}
            Fate::Yours => told.yours.push(manhole_named(&net.putten[at].naam)),
            Fate::Corrected => {
                net.putten[at] = put.clone();
                told.corrected += 1;
            }
        }
    }
    let old_pipes = net.leidingen.len();
    let mut taken = HashSet::new();
    for pipe in &new.leidingen {
        let Some(stated) = stated_by(&pipe.from_file) else { continue };
        let laid = Leiding { van: at_manhole[pipe.van], naar: at_manhole[pipe.naar], ..pipe.clone() };
        let named = |by_name: bool| (0..old_pipes).find(|i| !taken.contains(i) && match stated_by(&net.leidingen[*i].from_file) {
            Some(before) => before.key == stated.key,
            None => by_name && net.naam_leiding(*i) == stated.key,
        });
        let Some(i) = named(false).or_else(|| named(true)) else {
            net.leidingen.push(laid);
            auto.push(true);
            told.added += 1;
            continue;
        };
        taken.insert(i);
        let between_new_manholes = laid.van.max(laid.naar) >= old_manholes;
        match fate(stated_by(&net.leidingen[i].from_file), &Stated::of_pipe(&net, i), stated) {
            Fate::Same => {}
            Fate::Yours if !between_new_manholes => told.yours.push(pipe_named(&net.naam_leiding(i))),
            _ => {
                net.leidingen[i] = laid;
                told.corrected += 1;
            }
        }
    }
    let gone = |net: &Net, i: usize| i < old_pipes && !taken.contains(&i) && stated_by(&net.leidingen[i].from_file).is_some_and(|before| before.holds_for(&Stated::of_pipe(net, i)));
    let stays: Vec<bool> = (0..net.leidingen.len()).map(|i| !gone(&net, i)).collect();
    keep_only(&mut net.leidingen, &stays);
    keep_only(&mut auto, &stays);
    let leaves = |net: &Net, at: usize| at < old_manholes && !at_manhole.contains(&at)
        && stated_by(&net.putten[at].from_file).is_some_and(|before| before.holds_for(&Stated::of_manhole(&net.putten[at])))
        && !net.leidingen.iter().any(|l| l.van == at || l.naar == at);
    let stays_put: Vec<bool> = (0..net.putten.len()).map(|at| !leaves(&net, at)).collect();
    let place: Vec<usize> = stays_put.iter().scan(0, |next, stays| { let at = *next; *next += usize::from(*stays); Some(at) }).collect();
    keep_only(&mut net.putten, &stays_put);
    for l in &mut net.leidingen {
        (l.van, l.naar) = (place[l.van], place[l.naar]);
    }
    told.gone = stays.iter().chain(&stays_put).filter(|stays| !**stays).count();
    let revised = Gelezen { handles: drawn.handles.clone(), ..Gelezen::new(net, drawn.referentie, auto) };
    (revised, told)
}

fn keep_only<T>(items: &mut Vec<T>, stays: &[bool]) {
    let mut stays = stays.iter();
    items.retain(|_| stays.next().is_none_or(|stays| *stays));
}

struct Laying {
    sewer: Gelezen,
    originals: Vec<(Handle, String)>,
    told: Option<String>,
}

pub(in crate::civiel) struct FromFilePlan {
    ctx: Ctx,
    laying: Vec<Laying>,
    said: Vec<String>,
}

impl FromFilePlan {
    pub(in crate::civiel) fn of(opt: &super::super::CivielOptions, file: &str, nets: Vec<Net>) -> Result<FromFilePlan, String> {
        let mut opt = opt.clone();
        opt.nlcs.status = nlcs::Status::N;
        let ctx = Ctx::new(&opt)?;
        let (mut laying, mut said) = (Vec::new(), Vec::new());
        let doc = super::super::document(&["riool"], &[])?;
        let mut drawn = lees(&doc, &ctx);
        let mut names: HashSet<String> = drawn.iter().map(|g| g.net.naam.clone()).collect();
        for mut net in nets {
            for i in 0..net.leidingen.len() {
                if let Some(slope) = net.verhang(i) {
                    let l = &mut net.leidingen[i];
                    l.verhang_min = l.verhang_min.min(slope.max(0.0));
                }
            }
            net.stated_in(file);
            let manholes: Vec<&Stated> = net.putten.iter().filter_map(|p| stated_by(&p.from_file)).collect();
            let sewer = |name: &str, told: &str| t!("riool {} ({})", "sewer {} ({})", name, told);
            if let Some(at) = drawn.iter().position(|g| g.net.comes_from(file) && at_least_half(g.net.putten.iter().filter_map(|p| stated_by(&p.from_file)), &manholes)) {
                let before = drawn.remove(at);
                let (revised, told) = revise(&before, &net);
                let line = sewer(&before.net.naam, &told.told());
                if told.changes() {
                    laying.push(Laying { originals: original_layers(&doc, before.handles)?, sewer: revised, told: Some(line) });
                } else {
                    said.push(line);
                }
                continue;
            }
            if let Some(same) = drawn.iter().find(|g| g.net.not_as_stated(&net).is_empty()) {
                said.push(sewer(&same.net.naam, tr("staat er al, ongewijzigd", "already here, unchanged")));
                continue;
            }
            let yours = drawn.iter().filter(|g| g.net.putten.iter().all(|p| p.from_file.is_none())).find(|g| {
                let now: Vec<Stated> = g.net.putten.iter().map(Stated::of_manhole).collect();
                at_least_half(manholes.iter().copied(), &now.iter().collect::<Vec<_>>())
            });
            if let Some(yours) = yours {
                said.push(t!(
                    "riool {} is van u, wijkt af van het bestand bij {} en is niet gewijzigd",
                    "sewer {} is yours, differs from the file at {} and is not changed",
                    yours.net.naam, first_few(&yours.net.not_as_stated(&net))
                ));
                continue;
            }
            let base = net.naam.clone();
            net.naam = std::iter::once(base.clone()).chain((2..).map(|k| format!("{base} {k}"))).find(|name| !names.contains(name)).unwrap_or(base);
            names.insert(net.naam.clone());
            let auto = vec![true; net.leidingen.len()];
            laying.push(Laying { sewer: Gelezen::new(net, Referentie::Auto, auto), originals: Vec::new(), told: None });
        }
        said.extend(drawn.iter().filter(|g| g.net.comes_from(file)).map(|g| t!(
            "riool {} uit een eerder bestand met deze naam staat er niet meer in en blijft staan",
            "sewer {} from an earlier file of this name is no longer in it and stays",
            g.net.naam
        )));
        Ok(FromFilePlan { ctx, laying, said })
    }

    pub(in crate::civiel) fn replaces(&self) -> impl Iterator<Item = String> + '_ {
        self.laying.iter().flat_map(|l| l.originals.iter().map(|(_, layer)| layer.clone()))
    }

    pub(in crate::civiel) fn draw(self, new_ground: &[Handle]) -> Result<(Vec<String>, Vec<String>), String> {
        let FromFilePlan { ctx, laying, mut said } = self;
        let mut not_given = Vec::new();
        if laying.is_empty() {
            return Ok((said, not_given));
        }
        let doc = super::super::document(&["tin"], new_ground)?;
        for Laying { mut sewer, originals, told } in laying {
            let statuses = if sewer.referentie == Referentie::Ontwerp { &['N', 'B'][..] } else { &['B'] };
            let mut tins = super::super::levering::Ground::read(&doc, statuses)?;
            if !tins.is_empty() {
                let mut covered = sewer.net.clone();
                covered.sample_ground(&mut |p| drawn_height(&ctx, &mut tins, p), ctx.opt.step.max(0.5));
                let mut references = sewer.net.references.clone();
                references.extend(tins.references());
                if tins.conflict().is_ok() && references.resolve().is_ok() {
                    sewer.net = covered;
                }
            }
            let name = sewer.net.naam.clone();
            write_net(&ctx, &sewer, ctx.opt.point_labels, (!originals.is_empty()).then_some(originals.as_slice()), &name)?;
            said.push(told.unwrap_or_else(|| t!("riool {} ({}, {})", "sewer {} ({}, {})", name, sewer.net.stelsel().label(), summary(&sewer.net))));
            not_given.extend(sewer.net.not_given());
        }
        Ok((said, not_given))
    }
}
