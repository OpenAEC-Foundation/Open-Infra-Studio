use super::{host, Link, Placement};
use crate::{
    bridge,
    civiel::api::{self, Args},
    lang::tr,
    pointing,
};
use ocs_plugin_api::host::{codec::EntityType, CommandStep, HostApi, InteractiveCommand, PreviewWire};
use std::collections::BTreeMap;

fn unique() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    format!(
        "infra-{:x}-{:x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
}
pub fn parse(text: &str) -> Result<Placement, String> {
    let a = Args::parse(text);
    let item = super::find(
        a.str("ITEM")
            .or_else(|| a.words.first().map(String::as_str))
            .ok_or(crate::lang::tr("ITEM ontbreekt", "ITEM is missing"))?,
    )?;
    let mut p = Placement {
        item: item.id.clone(),
        instance: a.str("INSTANCE").map(str::to_string).unwrap_or_else(unique),
        ..Default::default()
    };
    if let Some(pos) = a.str("AT") {
        let nums: Vec<f64> = pos
            .split(',')
            .map(|n| n.parse().map_err(|_| "AT=x,y[,z]".to_string()))
            .collect::<Result<_, _>>()?;
        if !(2..=3).contains(&nums.len()) {
            return Err("AT=x,y[,z]".into());
        }
        p.at = [nums[0], nums[1], *nums.get(2).unwrap_or(&0.)];
        p.elevation_known = nums.len() == 3;
    }
    p.rotation = a.f64("ROTATION")?.unwrap_or(0.).to_radians();
    p.scale = a.f64("SCALE")?.unwrap_or(500.);
    p.status = a.str("STATUS").unwrap_or("N").to_uppercase();
    p.discipline = match a.str("DISCIPLINE") {
        Some(given) => given.to_uppercase(),
        None => crate::discipline::in_the_drawing(crate::discipline::DESIGN)?.into(),
    };
    for key in a.keys() {
        if let Some(param) = item.parameters.iter().find(|x| x.key.to_uppercase() == key) {
            p.values
                .insert(param.key.clone(), a.f64(key)?.ok_or("parameter")?);
        } else if ![
            "ITEM",
            "INSTANCE",
            "AT",
            "ROTATION",
            "SCALE",
            "STATUS",
            "DISCIPLINE",
            "PATH",
            "CONNECT",
            "PORT",
            "OWN",
            "ID",
            "CONFIRM",
            "PARALLEL",
        ]
        .contains(&key)
        {
            return Err(crate::lang::tr_format!("onbekend argument {key}", "unknown argument {key}"));
        }
    }
    if let Some(path) = a.points("PATH")? {
        p.path = p.local_path(path);
    }
    if let Some(instance) = a.str("CONNECT") {
        p.link = Some(Link {
            instance: instance.into(),
            port: a.str("PORT").unwrap_or("out").into(),
            own_port: a.str("OWN").unwrap_or("in").into(),
        });
    }
    item.validate(&p)?;
    Ok(p)
}
fn worker(f: impl FnOnce() -> Result<serde_json::Value, String> + Send + 'static) {
    static MUTATIONS: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let Some(target) = bridge::target() else {
        bridge::error(crate::lang::tr("geen tekening actief", "no active drawing"));
        return;
    };
    let site = bridge::site();
    let reply = bridge::take_reply_id();
    std::thread::spawn(move || {
        let _serial = MUTATIONS.lock().unwrap_or_else(|e| e.into_inner());
        bridge::with_command_context(target, site, reply, || match f() {
            Ok(v) => {
                let redrawn = host::redrawn_notice(&v);
                api::note("infra", v);
                bridge::info(&[crate::lang::tr("Infra-opdracht voltooid", "Infra command done").to_string()].into_iter().chain(redrawn).collect::<Vec<_>>().join(". "));
            }
            Err(e) => bridge::error(&e),
        });
    });
}
pub fn dispatch(host_api: &mut dyn HostApi, cmd: &str) {
    let (verb, text) = cmd.split_once(char::is_whitespace).unwrap_or((cmd, ""));
    let a = Args::parse(text);
    match verb.to_ascii_uppercase().as_str() {
        "GIS_INFRA_CATALOG" => {
            match super::search(
                a.str("QUERY").unwrap_or(""),
                a.str("CATEGORY").unwrap_or(""),
            ) {
                Ok(items) => {
                    api::note("items", serde_json::to_value(items).unwrap_or_default());
                    bridge::reply(true, crate::lang::tr("Infra-catalogus", "Infra catalogue"));
                    host_api.push_info(crate::lang::tr("[Open Infra] Infra-catalogus beschikbaar; GIS_INFRA_LIBRARY opent het venster.", "[Open Infra] Infra catalogue available; GIS_INFRA_LIBRARY opens the panel."));
                }
                Err(e) => {
                    host_api.push_error(&e);
                    bridge::reply(false, &e);
                }
            }
        }
        "GIS_INFRA_INSPECT" => worker(move || {
            let doc = bridge::snapshot()?;
            let units = bridge::target().ok_or(crate::lang::tr("geen tekening actief", "no active drawing"))?.unit_factor;
            let objects = host::inspect(&doc, a.str("INSTANCE"), units)?;
            Ok(serde_json::json!({"objects":objects}))
        }),
        "GIS_INFRA_UPDATE" => update(a),
        _ => match place(text) {
            Ok(None) => {}
            Ok(Some(insert)) => bridge::start_interactive(host_api, Box::new(insert)),
            Err(e) => {
                host_api.push_error(&e);
                bridge::reply(false, &e);
            }
        },
    }
}

pub fn update(a: Args) {
    worker(move || {
        let instance = a.str("INSTANCE").ok_or(crate::lang::tr("INSTANCE ontbreekt", "INSTANCE is missing"))?;
        let doc = bridge::snapshot()?;
        let scene = host::scene(&doc)?;
        let p = scene
            .iter()
            .find(|p| p.instance == instance)
            .ok_or(crate::lang::tr("instantie niet gevonden", "instance not found"))?;
        let item = super::find(&p.item)?;
        let mut values = BTreeMap::new();
        for key in a.keys() {
            if key == "INSTANCE" || key == "PATH" {
                continue;
            }
            let param = item
                .parameters
                .iter()
                .find(|p| p.key.to_uppercase() == key)
                .ok_or_else(|| crate::lang::tr_format!("onbekende parameter {key}", "unknown parameter {key}"))?;
            values.insert(param.key.clone(), a.f64(key)?.ok_or(crate::lang::tr("waarde", "value"))?);
        }
        host::update(instance, values, a.points("PATH")?)
    });
}

fn place(text: &str) -> Result<Option<Insert>, String> {
    let a = Args::parse(text);
    let p = parse(text)?;
    let item = super::find(&p.item)?;
    if !item.conflicts.is_empty() && !a.str("CONFIRM").is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "true" | "ja" | "yes" | "1")) {
        return Err(crate::lang::tr_format!("{}: bronconflict; controleer catalogus en geef CONFIRM=true met expliciete parameters", "{}: sources contradict each other; check the catalogue and give CONFIRM=true with explicit parameters", item.name()));
    }
    if !item.conflicts.is_empty() && item.parameters.iter().any(|v| v.key == "slope") && a.str("SLOPE").is_none() {
        return Err(crate::lang::tr("bronconflict: geef SLOPE expliciet op; de cataloguswaarde nul is geen ontwerpafschot", "sources contradict each other: give SLOPE explicitly; the catalogue value zero is no design fall").into());
    }
    if a.str("AT").is_some() || a.str("PATH").is_some() || p.link.is_some() {
        worker(move || host::place(p, &a));
        return Ok(None);
    }
    Ok(Some(Insert { p, args: a, points: vec![] }))
}

pub fn place_by_hand(text: &str) -> Result<(), String> {
    let Some(mut insert) = place(text)? else { return Ok(()) };
    let item = super::find(&insert.p.item)?;
    let placement = pointing::drawn_by_hand("PLINE", &[], "LWPOLYLINE", |drawn| {
        insert.drawn(item, drawn).map_err(|error| format!("{error}; {}", tr("de getekende lijn blijft staan", "the drawn line stays")))
    })?;
    if let Some(placement) = placement {
        worker(move || host::place(placement, &insert.args));
    }
    Ok(())
}

fn without_repeats(points: Vec<[f64; 3]>) -> Vec<[f64; 3]> {
    let mut out: Vec<[f64; 3]> = Vec::with_capacity(points.len());
    for at in points {
        if out.last().is_none_or(|last| (last[0] - at[0]).hypot(last[1] - at[1]) > pointing::SAME_POINT_M) {
            out.push(at);
        }
    }
    out
}

fn pointed(kind: &str, drawn: &EntityType) -> Result<Vec<[f64; 3]>, String> {
    let EntityType::LwPolyline(line) = drawn else { return Err(tr("dit is geen polylijn", "this is not a polyline").into()) };
    let corners: Vec<([f64; 3], f64)> = line.vertices.iter().map(|v| ([v.location.x, v.location.y, 0.], v.bulge)).collect();
    if !matches!(kind, "line" | "area") {
        return Ok(corners.into_iter().map(|(at, _)| at).collect());
    }
    let mut points = without_repeats(crate::geoexport::bulged(&corners, line.is_closed));
    if kind == "area" && points.len() > 1 && without_repeats(vec![points[0], points[points.len() - 1]]).len() == 1 {
        points.pop();
    }
    if points.len() > super::geometry::MOST_POINTS {
        return Err(tr(
            "deze lijn heeft te veel punten voor dit object",
            "this line has too many points for this object",
        ).into());
    }
    Ok(points)
}

pub struct Insert {
    p: Placement,
    args: Args,
    points: Vec<[f64; 2]>,
}
impl Insert {
    fn project(&self, pt: [f64; 3]) -> [f64; 2] {
        let u = bridge::target().map(|t| t.unit_factor).unwrap_or(1.);
        bridge::site()
            .map(|s| s.from_drawing([pt[0], pt[1]], u))
            .unwrap_or([pt[0] / u, pt[1] / u])
    }
    fn finish(&self) -> CommandStep {
        if self.points.is_empty() {
            return CommandStep::Cancel;
        }
        match super::find(&self.p.item).and_then(|item| self.placement(item)) {
            Ok(p) => {
                let args = self.args.clone();
                worker(move || host::place(p, &args));
                CommandStep::Done
            }
            Err(error) => {
                bridge::error(&error);
                CommandStep::Cancel
            }
        }
    }

    fn drawn(&mut self, item: &super::Item, line: &EntityType) -> Result<Placement, String> {
        self.points = pointed(&item.kind, line)?.into_iter().map(|p| self.project(p)).collect();
        let placement = self.placement(item)?;
        super::geometry::build(item, &placement)?;
        Ok(placement)
    }

    fn placement(&self, item: &super::Item) -> Result<Placement, String> {
        let mut p = self.p.clone();
        if matches!(item.kind.as_str(), "line" | "area") {
            if self.points.len() < if item.kind == "area" { 3 } else { 2 } {
                return Err(crate::lang::tr("onvoldoende punten", "not enough points").into());
            }
            p.at[0] = self.points[0][0];
            p.at[1] = self.points[0][1];
            p.path = p.local_path(self.points.clone());
        } else {
            p.at[0] = self.points[0][0];
            p.at[1] = self.points[0][1];
            if self.points.len() > 1 {
                p.rotation = (self.points[1][1] - p.at[1]).atan2(self.points[1][0] - p.at[0]);
            }
        }
        Ok(p)
    }
}
impl InteractiveCommand for Insert {
    fn prompt(&self) -> String {
        let kind = super::find(&self.p.item)
            .map(|i| i.kind.as_str())
            .unwrap_or("point");
        if matches!(kind, "line" | "area") {
            crate::lang::tr("Infra: volgende hoekpunt; Enter = plaatsen, Esc = annuleren", "Infra: next vertex; Enter = place, Esc = cancel").into()
        } else if self.points.is_empty() {
            crate::lang::tr("Infra: invoegpunt", "Infra: insertion point").into()
        } else {
            crate::lang::tr("Infra: richting; Enter = oost", "Infra: direction; Enter = east").into()
        }
    }
    fn on_point(&mut self, pt: [f64; 3]) -> CommandStep {
        let p = self.project(pt);
        self.points.push(p);
        let kind = super::find(&self.p.item)
            .map(|i| i.kind.as_str())
            .unwrap_or("point");
        if !matches!(kind, "line" | "area") && self.points.len() == 2 {
            self.finish()
        } else {
            CommandStep::NeedPoint
        }
    }
    fn on_enter(&mut self) -> CommandStep {
        self.finish()
    }
    fn on_cursor_move(&mut self, pt: [f64; 3]) -> Vec<PreviewWire> {
        let Some(a) = self.points.first() else {
            return vec![];
        };
        let u = bridge::target().map(|t| t.unit_factor).unwrap_or(1.);
        let site = bridge::site();
        let mut pts: Vec<_> = self
            .points
            .iter()
            .map(|p| {
                let v = site
                    .as_ref()
                    .map(|s| s.to_drawing(*p, u))
                    .unwrap_or([p[0] * u, p[1] * u]);
                [v[0], v[1], 0.]
            })
            .collect();
        let _ = a;
        pts.push(pt);
        vec![PreviewWire::with_color(pts, [0.3, 0.8, 1., 1.])]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse_checks_unknown_and_nonfinite_and_converts_absolute_path() {
        assert!(parse("ITEM=zitbank WIDTH=NaN").is_err());
        assert!(parse("ITEM=zitbank TYPO=2").is_err());
        let p =
            parse("ITEM=opsluitband-150x250 DISCIPLINE=IN AT=100,200 ROTATION=90 PATH=100,200;100,205").unwrap();
        assert!((p.path[1][0] - 5.).abs() < 1e-8);
        assert!(p.path[1][1].abs() < 1e-8);
    }
}
