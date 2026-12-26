use std::collections::{HashMap, HashSet};

use super::super::riool::{standaard_materiaal, Leiding, Materiaal, Net, Put, Stelsel};
use super::super::heights::HeightReference;
use super::{child, children, en, esc, local, n4, ne, number_attr, state_of, unit_of, Stated};
use crate::nlcs::Status;
use crate::gis::site::Metric;
use crate::lang::{tr, tr_format};

const OWN: &str = "OpenInfra";
const SYSTEM: &str = "stelsel";
const KIND: &str = "soort";

#[derive(Debug)]
pub struct Network {
    pub net: Net,
    pub manhole_states: Vec<Option<Stated>>,
    pub pipe_states: Vec<Option<Stated>>,
}

impl Network {
    pub(super) fn settled(self, status: &dyn Fn(Option<Stated>) -> Status, reference: &HeightReference) -> Net {
        let Network { mut net, manhole_states, pipe_states } = self;
        let existing = |state: &Option<Stated>| status(*state) != Status::N;
        for (put, state) in net.putten.iter_mut().zip(&manhole_states) {
            put.bestaand = existing(state);
            put.maaiveld_referentie = reference.clone();
        }
        for (pipe, state) in net.leidingen.iter_mut().zip(&pipe_states) {
            pipe.bestaand = existing(state);
            pipe.bob_referentie = reference.clone();
        }
        net.references = reference.clone().into();
        net
    }
}

pub(super) struct Laid<'a> {
    net: &'a Net,
    pipes: Vec<(usize, String, (f64, f64))>,
}

impl<'a> Laid<'a> {
    pub(super) fn of(net: &'a Net) -> Laid<'a> {
        let mut taken = HashSet::new();
        let pipes = net.leidingen.iter().enumerate().filter_map(|(i, l)| Some((i, l.bobs()?))).map(|(i, bobs)| {
            let name = net.naam_leiding(i);
            let mut unique = name.clone();
            let mut n = 2;
            while !taken.insert(unique.clone()) {
                unique = format!("{name}_{n}");
                n += 1;
            }
            (i, unique, bobs)
        }).collect();
        Laid { net, pipes }
    }

    fn manholes(&self) -> Vec<usize> {
        (0..self.net.putten.len()).filter(|put| self.pipes.iter().any(|(i, ..)| self.joins(*i, *put))).collect()
    }

    fn joins(&self, pipe: usize, put: usize) -> bool {
        let l = &self.net.leidingen[pipe];
        l.van == put || l.naar == put
    }

    pub(super) fn counts(&self) -> (usize, usize) {
        (self.manholes().len(), self.pipes.len())
    }

    pub(super) fn without_invert(&self) -> usize {
        self.net.leidingen.len() - self.pipes.len()
    }
}

fn state(existing: bool) -> &'static str {
    if existing { "existing" } else { "proposed" }
}

fn state_of_all(mut existing: impl Iterator<Item = bool>) -> String {
    existing.next().filter(|first| existing.all(|other| other == *first)).map(|first| format!(" state=\"{}\"", state(first))).unwrap_or_default()
}

fn network_type(system: Stelsel) -> &'static str {
    match system {
        Stelsel::Dwa => "sanitary",
        Stelsel::Hwa | Stelsel::Itr => "storm",
        Stelsel::Gwa | Stelsel::Drainage | Stelsel::Druk | Stelsel::Vacuum | Stelsel::NietOpgegeven => "other",
    }
}

fn estimated() -> &'static str {
    tr("geschat", "estimated")
}

fn own_system(system: Stelsel, kind: Option<&str>) -> String {
    let kind = kind.map(|kind| format!("<Property label=\"{KIND}\" value=\"{}\"/>", esc(kind))).unwrap_or_default();
    format!("<Feature name=\"{OWN}\"><Property label=\"{SYSTEM}\" value=\"{}\"/>{kind}</Feature>", system.code())
}

pub(super) fn write(x: &mut String, nets: &[Net]) {
    let laid: Vec<Laid> = nets.iter().map(Laid::of).filter(|laid| !laid.pipes.is_empty()).collect();
    if laid.is_empty() {
        return;
    }
    x.push_str("  <PipeNetworks>\n");
    for laid in &laid {
        let (net, manholes) = (laid.net, laid.manholes());
        let state_of_net = state_of_all(manholes.iter().map(|put| net.putten[*put].bestaand).chain(laid.pipes.iter().map(|(i, ..)| net.leidingen[*i].bestaand)));
        x.push_str(&format!(
            "    <PipeNetwork name=\"{}\" pipeNetType=\"{}\" desc=\"{}\"{state_of_net}>\n      <Structs>\n",
            esc(&net.naam), network_type(net.stelsel()), esc(net.stelsel().label())
        ));
        for put in manholes {
            write_manhole(x, laid, put);
        }
        x.push_str("      </Structs>\n      <Pipes>\n");
        for (i, name, _) in &laid.pipes {
            let l = &net.leidingen[*i];
            x.push_str(&format!(
                "        <Pipe name=\"{}\" desc=\"{}\" refStart=\"{}\" refEnd=\"{}\" length=\"{}\" state=\"{}\"><CircPipe diameter=\"{}\" thickness=\"{}\" material=\"{}\"/>{}</Pipe>\n",
                esc(name), esc(&l.label()), esc(&net.putten[l.van].naam), esc(&net.putten[l.naar].naam), n4(net.lengte(*i)), state(l.bestaand),
                n4(l.d()), n4(l.t()), l.materiaal.code(), own_system(l.stelsel, l.soort.as_deref())
            ));
        }
        x.push_str("      </Pipes>\n    </PipeNetwork>\n");
    }
    x.push_str("  </PipeNetworks>\n");
}

fn write_manhole(x: &mut String, laid: &Laid, put: usize) {
    let p = &laid.net.putten[put];
    let inverts: Vec<(f64, &str, &str, bool)> = laid.pipes.iter().filter(|(i, ..)| laid.joins(*i, put)).map(|(i, name, (from, to))| {
        let l = &laid.net.leidingen[*i];
        let guessed = |end: usize| l.bestaand && l.bob_geschat[end];
        if l.van == put { (*from, "out", name.as_str(), guessed(0)) } else { (*to, "in", name.as_str(), guessed(1)) }
    }).collect();
    let rim = p.direct_ground().map(|z| format!(" elevRim=\"{}\"", n4(z))).unwrap_or_default();
    let sump = inverts.iter().map(|(z, ..)| *z).reduce(f64::min).map(|z| format!(" elevSump=\"{}\"", n4(z))).unwrap_or_default();
    let size = match p.maat {
        Some([breadth, length]) if length > 0.0 => format!("<RectStruct length=\"{}\" width=\"{}\"/>", n4(length / 1000.0), n4(breadth / 1000.0)),
        Some([across, _]) => format!("<CircStruct diameter=\"{}\"/>", n4(across / 1000.0)),
        None => "<Connection/>".into(),
    };
    x.push_str(&format!("        <Struct name=\"{}\"{rim}{sump} state=\"{}\"><Center>{}</Center>{size}", esc(&p.naam), state(p.bestaand), ne(p.xy.metres())));
    for (z, flow, pipe, guessed) in inverts {
        let note = if guessed { format!(" desc=\"{}\"", estimated()) } else { String::new() };
        x.push_str(&format!("<Invert elev=\"{}\" flowDir=\"{flow}\" refPipe=\"{}\"{note}/>", n4(z), esc(pipe)));
    }
    x.push_str(&format!("{}</Struct>\n", own_system(p.stelsel, None)));
}

#[derive(Clone, Copy)]
struct Units {
    linear: f64,
    diameter: f64,
    width: f64,
    height: f64,
}

impl Units {
    fn within(self, node: roxmltree::Node) -> Result<Units, String> {
        let Some(units) = child(node, "Units").and_then(|u| u.children().find(|c| c.is_element())) else { return Ok(self) };
        let stated = |name: &str, otherwise: f64| units.attribute(name).map_or(Ok(otherwise), unit_of);
        let linear = stated("linearUnit", self.linear)?;
        Ok(Units { linear, diameter: stated("diameterUnit", linear)?, width: stated("widthUnit", linear)?, height: stated("heightUnit", linear)? })
    }
}

struct Manhole {
    inverts: HashMap<String, (f64, String, bool)>,
}

struct Reading<'a, 'i> {
    points: &'a HashMap<String, roxmltree::Node<'a, 'i>>,
    without_material: usize,
    without_wall: usize,
    not_round: usize,
    bent: usize,
    turned: Vec<String>,
    not_read: Vec<String>,
}

fn own<'a>(node: roxmltree::Node<'a, '_>, label: &str) -> Option<&'a str> {
    children(node, "Feature").filter(|f| f.attribute("name") == Some(OWN)).flat_map(|f| children(f, "Property")).find(|p| p.attribute("label") == Some(label))?.attribute("value")
}

fn system_of(node: roxmltree::Node) -> Option<Stelsel> {
    own(node, SYSTEM).and_then(Stelsel::parse)
}

fn nominal(bore: f64, wall: Option<f64>, material: Materiaal) -> f64 {
    let outside = wall.map(|t| (bore + 2.0 * t).round());
    let off = |dn: &f64| (material.binnen(*dn) - bore).abs();
    outside.into_iter().chain([(bore * 10.0).round() / 10.0]).min_by(|a, b| off(a).total_cmp(&off(b))).unwrap_or(bore)
}

impl<'a, 'i> Reading<'a, 'i> {
    fn manhole(&mut self, node: roxmltree::Node<'a, 'i>, units: Units, system: Stelsel) -> Result<(Put, Manhole), String> {
        let name = node.attribute("name").unwrap_or_default().trim().to_owned();
        let at = child(node, "Center").map(|c| en(Some(c), units.linear, self.points)).transpose()?.flatten()
            .ok_or_else(|| tr("geen plaats (Center)", "no position (Center)").to_owned())?;
        let mm = |n: roxmltree::Node, attr: &str, unit: f64| Ok::<_, String>(number_attr(n, attr, unit)?.map(|v| v * 1000.0).filter(|v| *v > 0.0));
        let size = if let Some(round) = child(node, "CircStruct") {
            mm(round, "diameter", units.diameter)?.map(|d| [d, 0.0])
        } else if let Some(rect) = child(node, "RectStruct") {
            mm(rect, "width", units.width)?.zip(mm(rect, "length", units.linear)?).map(|(w, l)| [w, l])
        } else {
            None
        };
        let mut put = Put::new(name, Metric::from_metres(at), system_of(node).unwrap_or(system), size);
        put.maaiveld = number_attr(node, "elevRim", units.linear)?;
        put.maaiveld_vast = put.maaiveld.is_some();
        let mut inverts = HashMap::new();
        for invert in children(node, "Invert") {
            let (Some(pipe), Some(z)) = (invert.attribute("refPipe"), number_attr(invert, "elev", units.linear)?) else { continue };
            let guessed = matches!(invert.attribute("desc"), Some("geschat" | "estimated"));
            inverts.insert(pipe.trim().to_owned(), (z, invert.attribute("flowDir").unwrap_or("both").to_owned(), guessed));
        }
        Ok((put, Manhole { inverts }))
    }

    fn pipe(&mut self, node: roxmltree::Node<'a, 'i>, units: Units, system: Stelsel, net: &Net, manholes: &[Manhole]) -> Result<(Leiding, bool), String> {
        let end = |attr: &str| {
            let name = node.attribute(attr).unwrap_or_default().trim();
            net.putten.iter().position(|p| p.naam == name).ok_or_else(|| tr_format!("onbekende put '{name}'", "unknown manhole '{name}'"))
        };
        let (mut from, mut to) = (end("refStart")?, end("refEnd")?);
        if from == to {
            return Err(tr("begin en eind zijn dezelfde put", "it starts and ends in the same manhole").into());
        }
        let part = node.children().find(|c| c.is_element() && matches!(local(c), "CircPipe" | "EggPipe" | "ElliPipe" | "RectPipe")).ok_or_else(|| tr("geen buis (een open goot)", "not a pipe (an open channel)").to_owned())?;
        let round = local(&part) == "CircPipe";
        let (size, unit) = if round { ("diameter", units.diameter) } else { ("height", units.height) };
        let bore = number_attr(part, size, unit)?.map(|d| d * 1000.0).filter(|d| *d > 0.0).ok_or_else(|| tr("geen diameter", "no diameter").to_owned())?;
        self.not_round += usize::from(!round);
        self.bent += usize::from(child(node, "Center").is_some());
        let stated_material = part.attribute("material").and_then(material_of);
        let material = stated_material.unwrap_or_else(|| standaard_materiaal(bore));
        let wall = number_attr(part, "thickness", units.diameter)?.map(|t| t * 1000.0).filter(|t| *t > 0.0);
        self.without_material += usize::from(stated_material.is_none());
        self.without_wall += usize::from(wall.is_none());
        let name = node.attribute("name").unwrap_or_default().trim();
        let (mut start, mut arrive) = (manholes[from].inverts.get(name), manholes[to].inverts.get(name));
        let direction = |v: Option<&(f64, String, bool)>, says: &str| v.is_some_and(|(_, flow, _)| flow == says);
        let rises = start.zip(arrive).is_some_and(|(a, b)| b.0 > a.0);
        let stated = [start, arrive].into_iter().flatten().any(|(_, flow, _)| flow != "both");
        let system = system_of(node).unwrap_or(system);
        let runs_down = !stated && rises && !system.flows_under_pressure();
        if direction(start, "in") || direction(arrive, "out") || runs_down {
            std::mem::swap(&mut from, &mut to);
            std::mem::swap(&mut start, &mut arrive);
        }
        let mut l = Leiding::new(from, to, nominal(bore, wall, material), material, system);
        l.bob_van = start.map(|v| v.0);
        l.bob_naar = arrive.map(|v| v.0);
        l.bob_geschat = [start, arrive].map(|v| v.is_some_and(|v| v.2));
        if let Some(kind) = own(node, KIND).filter(|kind| kind.bytes().all(|b| b.is_ascii_alphanumeric())) {
            l.keep_source_kind(kind);
        }
        Ok((l, runs_down && !system.is_given()))
    }

    fn network(&mut self, node: roxmltree::Node<'a, 'i>, units: Units, given: Option<Stated>) -> Result<Option<Network>, String> {
        let name = node.attribute("name").map(str::trim).filter(|n| !n.is_empty()).unwrap_or(tr("Riool", "Sewer")).to_owned();
        let system = match node.attribute("pipeNetType") {
            Some("storm") => Stelsel::Hwa,
            Some("sanitary") => Stelsel::Dwa,
            Some("water") => {
                self.not_read.push(tr_format!("leidingnet {name} (waterleiding)", "pipe network {name} (water main)"));
                return Ok(None);
            }
            _ => Stelsel::NietOpgegeven,
        };
        let state = state_of(node).or(given);
        let mut out = Network { net: Net { naam: name.clone(), ..Net::default() }, manhole_states: Vec::new(), pipe_states: Vec::new() };
        let mut manholes = Vec::new();
        for structs in children(node, "Structs") {
            let units = units.within(structs)?;
            for node in children(structs, "Struct") {
                match self.manhole(node, units, system) {
                    Ok((put, manhole)) => {
                        out.net.putten.push(put);
                        out.manhole_states.push(state_of(node).or(state));
                        manholes.push(manhole);
                    }
                    Err(why) => self.not_read.push(tr_format!("put {} van {name}: {why}", "manhole {} of {name}: {why}", node.attribute("name").unwrap_or("?"))),
                }
            }
        }
        let mut turned = Vec::new();
        for pipes in children(node, "Pipes") {
            let units = units.within(pipes)?;
            for node in children(pipes, "Pipe") {
                match self.pipe(node, units, system, &out.net, &manholes) {
                    Ok((pipe, is_turned)) => {
                        turned.extend(is_turned.then_some(out.net.leidingen.len()));
                        out.net.leidingen.push(pipe);
                        out.pipe_states.push(state_of(node).or(state));
                    }
                    Err(why) => self.not_read.push(tr_format!("leiding {} van {name}: {why}", "pipe {} of {name}: {why}", node.attribute("name").unwrap_or("?"))),
                }
            }
        }
        self.turned.extend(out.net.turned_round(&turned));
        Ok((!out.net.putten.is_empty()).then_some(out))
    }
}

fn material_of(said: &str) -> Option<Materiaal> {
    said.split(|c: char| !c.is_alphanumeric()).find_map(Materiaal::parse)
}

pub(super) fn read<'a, 'i>(root: roxmltree::Node<'a, 'i>, unit: f64, points: &'a HashMap<String, roxmltree::Node<'a, 'i>>) -> Result<(Vec<Network>, Vec<String>), String> {
    let units = Units { linear: unit, diameter: unit, width: unit, height: unit }.within(root)?;
    let mut reading = Reading { points, without_material: 0, without_wall: 0, not_round: 0, bent: 0, turned: Vec::new(), not_read: Vec::new() };
    let mut networks = Vec::new();
    for set in children(root, "PipeNetworks") {
        for node in children(set, "PipeNetwork") {
            networks.extend(reading.network(node, units, state_of(set))?);
        }
    }
    let mut said: Vec<String> = reading.not_read.iter().map(|what| tr_format!("LandXML: overgeslagen: {what}", "LandXML: skipped: {what}")).collect();
    said.extend(reading.turned);
    if reading.without_material > 0 {
        said.push(tr_format!("{} leidingen zonder bekend materiaal in het bestand, ingelezen als PVC, boven 630 mm als beton", "{} pipes without a known material in the file, read as PVC, above 630 mm as concrete", reading.without_material));
    }
    if reading.without_wall > 0 {
        said.push(tr_format!("{} leidingen zonder wanddikte in het bestand, hun diameter gelezen als nominale maat", "{} pipes without a wall thickness in the file, their diameter read as the nominal size", reading.without_wall));
    }
    if reading.not_round > 0 {
        said.push(tr_format!("{} leidingen die niet rond zijn, ingelezen als rond met hun hoogte als diameter", "{} pipes that are not round, read as round with their height as diameter", reading.not_round));
    }
    if reading.bent > 0 {
        said.push(tr_format!("{} gebogen leidingen, recht getekend", "{} curved pipes, drawn straight", reading.bent));
    }
    Ok((networks, said))
}
