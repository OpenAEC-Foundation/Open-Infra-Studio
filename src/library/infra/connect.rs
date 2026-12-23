use super::{
    geometry::{self, Built},
    Item, Placement,
};

pub fn attach(
    item: &Item,
    p: &Placement,
    own: &str,
    target: &Built,
    target_port: &str,
) -> Result<Placement, String> {
    if let Some(edge) = target_port.strip_prefix("edge-") {
        if item.system != "curb" || own != "in" {
            return Err(crate::lang::tr("vlakrand kan alleen met de in-poort van een band worden verbonden", "an area edge can only be connected to the in port of a kerb").into());
        }
        let k: usize = edge.parse().map_err(|_| crate::lang::tr("ongeldige randindex", "invalid edge index"))?;
        let n = target.boundary.len();
        if n < 3 || k >= n {
            return Err(crate::lang::tr("vlakrand bestaat niet", "area edge does not exist").into());
        }
        let a = target.boundary[k];
        let b = target.boundary[(k + 1) % n];
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let len = dx.hypot(dy);
        let signed = (0..n)
            .map(|j| {
                let p = target.boundary[j];
                let q = target.boundary[(j + 1) % n];
                p[0] * q[1] - q[0] * p[1]
            })
            .sum::<f64>()
            .signum();
        let half = item.value(p, "width") / 2.;
        let mut out = p.clone();
        out.at = super::coordinates([
            a[0] + signed * dy / len * half,
            a[1] - signed * dx / len * half,
            a[2],
        ]);
        out.rotation = dy.atan2(dx);
        out.path = vec![[0., 0.], [len, 0.]];
        out.elevation_known = target.elevation_known;
        return Ok(out);
    }
    let a = target
        .ports
        .iter()
        .find(|v| v.id == target_port)
        .ok_or(crate::lang::tr("doelaansluitpunt bestaat niet", "target connection point does not exist"))?;
    let local = geometry::build(
        item,
        &Placement {
            at: [0.; 3],
            rotation: 0.,
            ..p.clone()
        },
    )?;
    let b = local
        .ports
        .iter()
        .find(|v| v.id == own)
        .ok_or(crate::lang::tr("eigen aansluitpunt bestaat niet", "own connection point does not exist"))?;
    if (a.id == "in" && b.id == "in") || (a.id == "out" && b.id == "out") {
        return Err(crate::lang::tr("aansluitrichtingen botsen: gebruik een ingaande en uitgaande poort", "connection directions clash: use an incoming and an outgoing port").into());
    }
    if a.system.is_empty() || a.system != b.system {
        return Err(crate::lang::tr_format!(
            "aansluitsysteem verschilt: {} / {}", "connection systems differ: {} / {}",
            a.system, b.system
        ));
    }
    if (a.diameter - b.diameter).abs() > 0.001 {
        return Err(crate::lang::tr_format!(
            "diameter {} / {} mm: kies een passende reducer", "diameter {} / {} mm: choose a fitting reducer",
            a.diameter, b.diameter
        ));
    }
    let rotation = (-a.direction[1]).atan2(-a.direction[0]) - b.direction[1].atan2(b.direction[0]);
    let (s, c) = rotation.sin_cos();
    let mut out = p.clone();
    out.rotation = rotation;
    out.elevation_known = target.elevation_known;
    out.at = super::coordinates([
        a.at[0] - c * b.at[0] + s * b.at[1],
        a.at[1] - s * b.at[0] - c * b.at[1],
        a.at[2] - b.at[2],
    ]);
    Ok(out)
}

pub(super) fn resolve_component(
    instances: &[Placement],
    id: &str,
) -> Result<Vec<Placement>, String> {
    let mut links = std::collections::HashMap::<&str, Vec<&str>>::new();
    for p in instances {
        if let Some(parent) = &p.link {
            links.entry(&p.instance).or_default().push(&parent.instance);
            links.entry(&parent.instance).or_default().push(&p.instance);
        }
    }
    let mut connected = std::collections::HashSet::new();
    let mut queue = vec![id];
    while let Some(current) = queue.pop() {
        if connected.insert(current) {
            if let Some(neighbours) = links.get(current) {
                queue.extend(neighbours);
            }
        }
    }
    solve(
        instances
            .iter()
            .filter(|p| connected.contains(p.instance.as_str()))
            .cloned()
            .collect(),
    )
}

pub fn resolve(instances: &[Placement]) -> Result<Vec<Placement>, String> {
    solve(instances.to_vec())
}

fn solve(mut pending: Vec<Placement>) -> Result<Vec<Placement>, String> {
    let mut ready: Vec<Placement> = vec![];
    let mut ids = std::collections::HashSet::new();
    for p in &pending {
        if p.instance.is_empty() || !ids.insert(p.instance.clone()) {
            return Err(crate::lang::tr("dubbel of leeg instantie-ID", "duplicate or empty instance ID").into());
        }
    }
    while !pending.is_empty() {
        let before = pending.len();
        let mut next = vec![];
        for mut p in pending {
            if let Some(link) = p.link.clone() {
                if let Some(parent) = ready.iter().find(|v| v.instance == link.instance) {
                    if parent.status != p.status {
                        return Err(crate::lang::tr("verbinding tussen verschillende tekenstatussen", "connection between different drawing statuses").into());
                    }
                    let target = geometry::build(super::find(&parent.item)?, parent)?;
                    p = attach(
                        super::find(&p.item)?,
                        &p,
                        &link.own_port,
                        &target,
                        &link.port,
                    )?;
                } else {
                    next.push(p);
                    continue;
                }
            }
            geometry::build(super::find(&p.item)?, &p)?;
            ready.push(p);
        }
        if next.len() == before {
            return Err(crate::lang::tr("kringverbinding of ontbrekend bovenliggend object", "circular connection or missing parent object").into());
        }
        pending = next;
    }
    let mut occupied = std::collections::HashSet::new();
    for p in &ready {
        if let Some(l) = &p.link {
            if !occupied.insert((l.instance.clone(), l.port.clone()))
                || !occupied.insert((p.instance.clone(), l.own_port.clone()))
            {
                return Err(crate::lang::tr("aansluitpunt is al bezet", "the connection point is already taken").into());
            }
        }
    }
    Ok(ready)
}
