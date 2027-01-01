use std::collections::{BTreeMap, HashMap};

use ocs_plugin_api::host::codec::entities::{Mesh, MeshFace, Polyline3D};
use ocs_plugin_api::host::codec::{Color, EntityType, Handle, Vector3};

use super::{record, v3, Ctx, Out};
use crate::bridge::{Delivery, LeftOut, ObjectKey, Service, EVERYTHING};
use crate::building_data;
use crate::gis::bag3d::{self, Building, Clearance, Kind, Lod, Model};
use crate::gis::crs::XY;
use crate::gis::downloads::{ahead, Ahead};
use crate::gis::vector::Feature;
use crate::hoogte::nap;
use crate::klic_unrecorded;
use crate::nlcs::{self, Element, LayerSpec};

pub type P3 = [f64; 3];

#[derive(Default)]
pub struct MeshBuilder {
    verts: Vec<P3>,
    index: HashMap<([i64; 3], i64), usize>,
    join: super::terrein::VertexJoin,
    group: i64,
    faces: Vec<[usize; 4]>,
    done: Vec<Mesh>,
}

const NO: usize = usize::MAX;
const MAX_VERTS: usize = 100_000;

impl MeshBuilder {
    pub(super) fn terrain() -> Self {
        Self { join: super::terrein::VertexJoin::Micrometre, ..Self::default() }
    }

    fn vertex(&mut self, p: P3) -> usize {
        let key = (self.join.key(p), self.group);
        if let Some(i) = self.index.get(&key) {
            return *i;
        }
        self.verts.push(p);
        self.index.insert(key, self.verts.len() - 1);
        self.verts.len() - 1
    }

    fn room(&mut self, n: usize) {
        if self.verts.len() + n > MAX_VERTS {
            self.flush();
        }
    }

    fn flush(&mut self) {
        if !self.faces.is_empty() {
            let mut m = Mesh::new();
            m.vertices = self.verts.iter().map(|p| Vector3::new(p[0], p[1], p[2])).collect();
            m.faces = self.faces.iter().map(|f| MeshFace::new(if f[3] == NO { vec![f[0], f[1], f[2]] } else { f.to_vec() })).collect();
            self.done.push(m);
        }
        self.verts.clear();
        self.index.clear();
        self.faces.clear();
    }

    pub fn tri(&mut self, a: P3, b: P3, c: P3) {
        self.room(3);
        let (i, j, k) = (self.vertex(a), self.vertex(b), self.vertex(c));
        if i != j && j != k && i != k {
            self.faces.push([i, j, k, NO]);
        }
    }

    pub fn quad(&mut self, a: P3, b: P3, c: P3, d: P3) {
        self.room(4);
        let mut f: Vec<usize> = Vec::with_capacity(4);
        for v in [self.vertex(a), self.vertex(b), self.vertex(c), self.vertex(d)] {
            if f.last() != Some(&v) {
                f.push(v);
            }
        }
        if f.len() > 1 && f.first() == f.last() {
            f.pop();
        }
        match f.len() {
            4 if f[0] != f[2] && f[1] != f[3] => self.faces.push([f[0], f[1], f[2], f[3]]),
            3 if f[0] != f[2] => self.faces.push([f[0], f[1], f[2], NO]),
            _ => {}
        }
    }

    pub fn is_empty(&self) -> bool {
        self.faces.is_empty() && self.done.is_empty()
    }

    pub fn new_group(&mut self) {
        self.group += 1;
    }

    pub fn faces(&self) -> usize {
        self.faces.len() + self.done.iter().map(|m| m.faces.len()).sum::<usize>()
    }

    pub fn finish(mut self, layer: &str, color: Option<Color>, data: Option<&ocs_plugin_api::host::ExtendedDataRecord>) -> Vec<EntityType> {
        self.flush();
        self.done
            .into_iter()
            .map(|m| {
                let mut e = EntityType::Mesh(m.into());
                let c = e.common_mut();
                c.layer = layer.to_string();
                c.color = color.unwrap_or(Color::ByLayer);
                if let Some(d) = data {
                    c.extended_data.add_record(d.clone());
                }
                e
            })
            .collect()
    }
}

fn rd_to_drawing(ctx: &Ctx) -> Result<Box<dyn Fn(XY) -> Option<XY>>, String> {
    let site = ctx.site.clone().ok_or(crate::lang::tr("stel eerst de projectlocatie in (GIS → Locatie, of GIS_SITE)", "set the project location first (GIS → Location, or GIS_SITE)"))?;
    let to = crate::gis::vector::data_to_site(&site, "EPSG:28992", &[])?;
    let f = ctx.f;
    Ok(Box::new(move |p: XY| to(p).map(|q| site.to_drawing(q, f))))
}

fn project_rd_bbox(ctx: &Ctx) -> Result<[f64; 4], String> {
    let site = ctx.site.as_ref().ok_or(crate::lang::tr("stel eerst de projectlocatie in (GIS → Locatie, of GIS_SITE)", "set the project location first (GIS → Location, or GIS_SITE)"))?;
    crate::basisdata::rd_bbox(site)
}

fn spec(ctx: &Ctx, group: &str, name: &str) -> Result<LayerSpec, String> {
    ctx.layer(group, name, Element::G)
}

fn smooth_ground(bron: &mut super::Hoogtebron, p: XY, f: f64) -> Option<f64> {
    let r = super::SMOOTHED_OVER_M * f;
    let mut v: Vec<f64> = [p, [p[0] + r, p[1]], [p[0] - r, p[1]], [p[0], p[1] + r], [p[0], p[1] - r]].iter().filter_map(|q| bron.height(*q)).collect();
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    let core = if v.len() >= 4 { &v[1..v.len() - 1] } else { &v[..] };
    Some(core.iter().sum::<f64>() / core.len() as f64)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BagStyle {
    Nlcs,
    Realistisch,
    Mooi,
    Maquette,
}

impl BagStyle {
    pub fn parse(s: &str) -> Option<BagStyle> {
        Some(match s.to_ascii_lowercase().as_str() {
            "nlcs" | "laag" => BagStyle::Nlcs,
            "realistisch" | "standaard" | "foto" => BagStyle::Realistisch,
            "mooi" | "detail" | "fotorealistisch" => BagStyle::Mooi,
            "maquette" | "wit" | "massa" => BagStyle::Maquette,
            _ => return None,
        })
    }
}

fn wall_colour(year: Option<i64>, id: &str) -> (u8, u8, u8) {
    let base: (i32, i32, i32) = match year {
        Some(y) if y < 1850 => (176, 104, 82),
        Some(y) if y < 1920 => (152, 84, 66),
        Some(y) if y < 1945 => (136, 80, 60),
        Some(y) if y < 1970 => (198, 178, 142),
        Some(y) if y < 1990 => (170, 144, 122),
        Some(y) if y < 2010 => (214, 206, 196),
        Some(_) => (230, 228, 222),
        None => (206, 192, 176),
    };
    let h = id.bytes().fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619));
    let j = |k: u32| ((h >> k) & 15) as i32 - 8;
    let c = |v: i32| v.clamp(0, 255) as u8;
    (c(base.0 + j(0)), c(base.1 + j(4)), c(base.2 + j(8)))
}

fn tri_area(a: &[f64; 3], b: &[f64; 3], c: &[f64; 3]) -> f64 {
    let (u, v) = ([b[0] - a[0], b[1] - a[1], b[2] - a[2]], [c[0] - a[0], c[1] - a[1], c[2] - a[2]]);
    let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
    0.5 * (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt()
}

fn inside_xy(p: [f64; 2], ring: &[[f64; 3]]) -> bool {
    let mut inside = false;
    let n = ring.len();
    let mut j = n.wrapping_sub(1);
    for i in 0..n {
        let (a, b) = (ring[i], ring[j]);
        if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0] {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn roof_colour(photo: &image::RgbaImage, gb: [f64; 4], px: f64, roofs: &[&Vec<[f64; 3]>], pitched: bool) -> Option<(u8, u8, u8)> {
    let (mut s, mut n) = ([0f64; 3], 0f64);
    for ring in roofs {
        let (x0, y0, x1, y1) = ring.iter().fold((f64::MAX, f64::MAX, f64::MIN, f64::MIN), |b, p| (b.0.min(p[0]), b.1.min(p[1]), b.2.max(p[0]), b.3.max(p[1])));
        let step = (((x1 - x0) * (y1 - y0)).sqrt() / 10.0).max(px);
        let mut y = y0 + step / 2.0;
        while y < y1 {
            let mut x = x0 + step / 2.0;
            while x < x1 {
                if inside_xy([x, y], ring) {
                    let (u, v) = (((x - gb[0]) / px) as i64, ((gb[3] - y) / px) as i64);
                    if u >= 0 && v >= 0 && (u as u32) < photo.width() && (v as u32) < photo.height() {
                        let p = photo.get_pixel(u as u32, v as u32);
                        s = [s[0] + p[0] as f64, s[1] + p[1] as f64, s[2] + p[2] as f64];
                        n += 1.0;
                    }
                }
                x += step;
            }
            y += step;
        }
    }
    if n < 1.0 {
        return None;
    }
    let avg = [s[0] / n, s[1] / n, s[2] / n];
    let grey = (avg[0] + avg[1] + avg[2]) / 3.0;
    let plain = if pitched { [156.0, 78.0, 58.0] } else { [104.0, 106.0, 112.0] };
    let mix = |k: usize| {
        let sat = grey + (avg[k] - grey) * 1.7;
        (sat * 1.15 * 0.75 + plain[k] * 0.25).clamp(0.0, 255.0) as u8
    };
    Some((mix(0), mix(1), mix(2)))
}

fn windows(ring: &[[f64; 3]], out: [f64; 2], ground: f64, eaves: f64, mb: &mut MeshBuilder, p3: &dyn Fn(&[f64; 3]) -> Option<P3>) -> usize {
    let (n, mut made) = (ring.len(), 0);
    if n < 3 {
        return 0;
    }
    let u = [-out[1], out[0]];
    let s_of = |p: &[f64; 3]| p[0] * u[0] + p[1] * u[1];
    let (s0, s1) = ring.iter().fold((f64::MAX, f64::MIN), |b, p| (b.0.min(s_of(p)), b.1.max(s_of(p))));
    let (z0, z1) = ring.iter().fold((f64::MAX, f64::MIN), |b, p| (b.0.min(p[2]), b.1.max(p[2])));
    if s1 - s0 < 2.2 || z1 - z0 < 2.0 {
        return 0;
    }
    let flat: Vec<[f64; 3]> = ring.iter().map(|p| [s_of(p), p[2], 0.0]).collect();
    let base = ring[0];
    let d0 = base[0] * out[0] + base[1] * out[1];
    let at = |s: f64, z: f64| -> [f64; 3] {
        let d = d0 + 0.06;
        [u[0] * s + out[0] * d, u[1] * s + out[1] * d, z]
    };
    let top = eaves.min(z1) - 0.4;
    let count = (((s1 - s0) - 1.2) / 2.4).floor().max(0.0) as usize + 1;
    let pad = ((s1 - s0) - ((count - 1) as f64 * 2.4 + 1.2)) / 2.0;
    let mut z = ground.max(z0) + 0.9;
    while z + 1.5 <= top {
        for k in 0..count {
            let a = s0 + pad + k as f64 * 2.4;
            let corners = [(a, z), (a + 1.2, z), (a + 1.2, z + 1.5), (a, z + 1.5)];
            if corners.iter().all(|(cs, cz)| inside_xy([*cs, *cz], &flat)) {
                let q: Vec<Option<P3>> = corners.iter().map(|(cs, cz)| p3(&at(*cs, *cz))).collect();
                if let (Some(a), Some(b), Some(c), Some(d)) = (q[0], q[1], q[2], q[3]) {
                    mb.new_group();
                    mb.quad(a, b, c, d);
                    made += 1;
                }
            }
        }
        z += 3.0;
    }
    made
}

#[derive(Clone, Copy)]
pub struct Buildings {
    pub lod: Lod,
    pub max: usize,
    pub style: BagStyle,
    pub with_windows: bool,
}

type RoofPhoto = Option<(image::RgbaImage, f64)>;

fn roof_photo(bbox: [f64; 4], style: BagStyle) -> Result<RoofPhoto, String> {
    (style == BagStyle::Mooi).then(|| crate::gis::foto::Photo::Pdok.image("EPSG:28992", bbox, 0.5, &|_| {})).transpose()
}

pub fn bag3d(opt: &super::CivielOptions, wanted: Buildings, progress: &dyn Fn(String)) -> Result<String, String> {
    let ctx = Ctx::new(opt)?;
    let bbox = project_rd_bbox(&ctx)?;
    let photo = ahead(move || roof_photo(bbox, wanted.style));
    let found = bag3d::fetch(bbox, wanted.lod, wanted.max, progress)?;
    draw_bag3d(&ctx, bbox, wanted, found, photo, progress)
}

const NAMED: usize = 5;

fn told_of_the_models(buildings: &[Building], edition: Option<&str>) -> String {
    let all = |is: &dyn Fn(&Building) -> bool| buildings.iter().filter(|b| is(b)).count();
    let without: Vec<&str> = buildings.iter().filter(|b| b.model == Model::FootprintOnly).map(|b| b.id.trim_start_matches("NL.IMBAG.Pand.")).collect();
    let blocks = all(&|b| b.model == Model::Block);
    let doubtful = all(&Building::may_be_wrong);
    let changed = all(&|b| b.changed_since_measured() == Some(true));
    let over = all(&|b| !b.underpasses.is_empty());
    let assumed = all(&|b| b.underpasses.iter().any(|u| u.clearance == Clearance::Assumed));
    super::api::note("zonder_model", without.iter().map(|id| id.to_string()).collect::<Vec<_>>());
    super::api::note("blokken", blocks);
    super::api::note("mogelijk_onjuist", doubtful);
    super::api::note("veranderd_sinds_meting", changed);
    super::api::note("met_onderdoorgang", over);
    super::api::note("vrije_hoogte_aangenomen", assumed);
    super::api::note("uitgave", edition.unwrap_or(""));
    let named = without.iter().take(NAMED).copied().collect::<Vec<_>>().join(", ");
    let more = without.len().saturating_sub(NAMED);
    let more = if more > 0 { crate::lang::tr_format!(" en nog {more}", " and {more} more") } else { String::new() };
    [
        (without.len(), crate::lang::tr_format!("{} zonder 3D-model, getekend als omtrek op het maaiveld: {named}{more}", "{} without a 3D model, drawn as an outline on the ground: {named}{more}", without.len())),
        (blocks, crate::lang::tr_format!("{blocks} als blok zonder dakvorm", "{blocks} as a block without roof shape")),
        (over, crate::lang::tr_format!("{over} met een onderdoorgang", "{over} with an underpass")),
        (assumed, crate::lang::tr_format!("Bij {assumed} daarvan is de vrije hoogte aangenomen en niet gemeten", "For {assumed} of them the clearance is assumed and not measured")),
        (doubtful, crate::lang::tr_format!("{doubtful} mogelijk onjuist volgens de bron", "{doubtful} possibly wrong by the source")),
        (changed, crate::lang::tr_format!("{changed} veranderd sinds de hoogte is gemeten", "{changed} changed since the height was measured")),
    ]
    .into_iter()
    .filter(|(count, _)| *count > 0)
    .map(|(_, told)| format!(" {told}."))
    .chain(edition.map(|day| crate::lang::tr_format!(" Uitgave {day}.", " Edition {day}.")))
    .collect()
}

fn told_of_the_look(style: BagStyle, windows: usize) -> &'static str {
    match (style, windows) {
        (BagStyle::Mooi, 0) => crate::lang::tr(" De muurkleuren zijn door Open Infra bedacht, niet gemeten; zonder: STIJL=nlcs.", " The wall colours are made up by Open Infra, not measured; without them: STIJL=nlcs."),
        (BagStyle::Mooi, _) => crate::lang::tr(" De ramen en muurkleuren zijn door Open Infra bedacht, niet gemeten; zonder ramen: RAMEN=nee, zonder beide: STIJL=nlcs.", " The windows and wall colours are made up by Open Infra, not measured; without windows: RAMEN=nee, without both: STIJL=nlcs."),
        _ => "",
    }
}

fn with_data(entities: Vec<EntityType>, data: &ocs_plugin_api::host::ExtendedDataRecord) -> Vec<EntityType> {
    entities.into_iter().map(|mut e| {
        e.common_mut().extended_data.add_record(data.clone());
        e
    }).collect()
}

fn draw_bag3d(ctx: &Ctx, bbox: [f64; 4], wanted: Buildings, bag3d::Found { buildings, cut, edition }: bag3d::Found, photo: Ahead<RoofPhoto>, progress: &dyn Fn(String)) -> Result<String, String> {
    let Buildings { lod, max, style, with_windows } = wanted;
    if buildings.is_empty() {
        return Err(crate::lang::tr("geen panden in het projectgebied (alleen Nederland)", "no buildings in the project area (the Netherlands only)").into());
    }
    let photo = photo.wait()?;
    progress(crate::lang::tr_format!("3D BAG: {} panden omzetten…", "3D BAG: converting {} buildings…", buildings.len()));
    let to = rd_to_drawing(ctx)?;
    let f = ctx.f;
    let roofs = spec(ctx, "OG", "BEBOUWING")?;
    let walls = spec(ctx, "OG", "BEBOUWING_HOOFDGEBOUW")?;
    let ceilings = spec(ctx, "OG", "BEBOUWING_OVERBOUWING")?;
    let mut out = Out::default();
    let (mut faces, mut panes) = (0, 0);
    let p3 = |p: &[f64; 3]| to([p[0], p[1]]).map(|q| [q[0], q[1], p[2] * f]);
    let crisp = matches!(style, BagStyle::Mooi | BagStyle::Maquette);
    for b in &buildings {
        let d = record(&[
            ("bron", format!("3D BAG LoD {}", lod.code())),
            ("identificatie", b.id.clone()),
        ]);
        let told = building_data::of(b, lod, edition.as_deref());
        let data = building_data::record(told.iter().cloned());
        if b.model == Model::FootprintOnly {
            for ring in b.footprint.iter().flatten() {
                let Some(points) = ring.iter().map(&p3).collect::<Option<Vec<P3>>>() else { continue };
                let mut outline = crate::emit::polyline(&points.iter().map(|p| [p[0], p[1]]).collect::<Vec<XY>>(), true, false, &roofs.name, 1.0, Some(&d));
                if let EntityType::LwPolyline(line) = &mut outline {
                    line.elevation = points[0][2];
                }
                out.put(&roofs, with_data(vec![outline], &data));
            }
            continue;
        }
        let (mut rm, mut wm, mut win) = (MeshBuilder::default(), MeshBuilder::default(), MeshBuilder::default());
        let ground = b.ground.unwrap_or_else(|| b.surfaces.iter().flat_map(|(_, s)| s.iter().flatten()).map(|p| p[2]).fold(f64::MAX, f64::min));
        let roof_rings: Vec<&Vec<[f64; 3]>> = b.surfaces.iter().filter(|(k, _)| *k == Kind::Roof).filter_map(|(_, s)| s.first()).collect();
        let eaves = roof_rings.iter().flat_map(|r| r.iter()).map(|p| p[2]).fold(f64::MAX, f64::min);
        let pitched = roof_rings.iter().any(|r| {
            let zs = r.iter().map(|p| p[2]);
            zs.clone().fold(f64::MIN, f64::max) - zs.fold(f64::MAX, f64::min) > 1.0
        });
        let tall_old = b.year.is_some_and(|y| y < 1700) && b.roof.zip(b.ground).is_some_and(|(r, g)| r - g > 20.0);
        let centre = {
            let pts: Vec<&[f64; 3]> = b.surfaces.iter().flat_map(|(_, s)| s.iter().flatten()).collect();
            let n = pts.len().max(1) as f64;
            [pts.iter().map(|p| p[0]).sum::<f64>() / n, pts.iter().map(|p| p[1]).sum::<f64>() / n]
        };
        for (k, surf) in &b.surfaces {
            if *k == Kind::Ground {
                if crisp {
                    if let Some(r) = surf.first() {
                        for i in 0..r.len() {
                            let (a, c) = (r[i], r[(i + 1) % r.len()]);
                            let (a2, c2) = ([a[0], a[1], a[2] - 1.0], [c[0], c[1], c[2] - 1.0]);
                            if let (Some(p), Some(q), Some(rr), Some(t)) = (p3(&a), p3(&c), p3(&c2), p3(&a2)) {
                                wm.new_group();
                                wm.quad(t, rr, q, p);
                            }
                        }
                    }
                }
                continue;
            }
            let target = if *k == Kind::Roof { &mut rm } else { &mut wm };
            if crisp {
                target.new_group();
            }
            for t in bag3d::triangulate(surf) {
                if crisp && tri_area(&t[0], &t[1], &t[2]) < 0.02 {
                    continue;
                }
                if let (Some(a), Some(bb), Some(c)) = (p3(&t[0]), p3(&t[1]), p3(&t[2])) {
                    target.tri(a, bb, c);
                }
            }
            if with_windows && style == BagStyle::Mooi && *k == Kind::Wall && !tall_old {
                if let Some(r) = surf.first() {
                    let (mut nx, mut ny, mut nz) = (0.0, 0.0, 0.0);
                    for i in 0..r.len() {
                        let (a, c) = (r[i], r[(i + 1) % r.len()]);
                        nx += (a[1] - c[1]) * (a[2] + c[2]);
                        ny += (a[2] - c[2]) * (a[0] + c[0]);
                        nz += (a[0] - c[0]) * (a[1] + c[1]);
                    }
                    let len = (nx * nx + ny * ny + nz * nz).sqrt();
                    if len > 0.0 && (nz / len).abs() < 0.1 {
                        let h = (nx * nx + ny * ny).sqrt();
                        let mut o = [nx / h, ny / h];
                        let m = r.iter().fold([0.0, 0.0], |s, p| [s[0] + p[0], s[1] + p[1]]);
                        let m = [m[0] / r.len() as f64, m[1] / r.len() as f64];
                        if (m[0] - centre[0]) * o[0] + (m[1] - centre[1]) * o[1] < 0.0 {
                            o = [-o[0], -o[1]];
                        }
                        panes += windows(r, o, ground, eaves, &mut win, &p3);
                    }
                }
            }
        }
        faces += rm.faces() + wm.faces();
        let rgb = |c: (u8, u8, u8)| Some(Color::Rgb { r: c.0, g: c.1, b: c.2 });
        let (roof_c, wall_c) = match style {
            BagStyle::Nlcs => (None, None),
            BagStyle::Realistisch => (rgb(if pitched { (142, 78, 62) } else { (104, 104, 108) }), rgb((214, 200, 184))),
            BagStyle::Maquette => (rgb((214, 214, 210)), rgb((238, 238, 234))),
            BagStyle::Mooi if tall_old => (rgb((74, 78, 86)), rgb((196, 182, 156))),
            BagStyle::Mooi => {
                let roof = photo.as_ref().and_then(|(ph, px)| roof_colour(ph, bbox, *px, &roof_rings, pitched)).unwrap_or(if pitched { (142, 78, 62) } else { (104, 104, 108) });
                (rgb(roof), rgb(wall_colour(b.year, &b.id)))
            }
        };
        if !rm.is_empty() {
            out.put(&roofs, with_data(rm.finish(&roofs.name, roof_c, Some(&d)), &data));
        }
        if !wm.is_empty() {
            out.put(&walls, with_data(wm.finish(&walls.name, wall_c, Some(&d)), &data));
        }
        if !win.is_empty() {
            out.put(&walls, with_data(win.finish(&walls.name, rgb((44, 54, 68)), Some(&d)), &data));
        }
        let ceiling_c = match style {
            BagStyle::Nlcs => None,
            BagStyle::Maquette => rgb((196, 196, 192)),
            BagStyle::Realistisch | BagStyle::Mooi => rgb((128, 122, 114)),
        };
        for underpass in &b.underpasses {
            let mut ceiling = MeshBuilder::default();
            ceiling.new_group();
            for t in bag3d::triangulate(&underpass.surface).iter().filter(|t| !crisp || tri_area(&t[0], &t[1], &t[2]) >= 0.02) {
                if let (Some(a), Some(bb), Some(c)) = (p3(&t[0]), p3(&t[1]), p3(&t[2])) {
                    ceiling.tri(a, bb, c);
                }
            }
            faces += ceiling.faces();
            if !ceiling.is_empty() {
                let own = building_data::record(told.iter().cloned().chain(building_data::of_underpass(underpass)));
                out.put(&ceilings, with_data(ceiling.finish(&ceilings.name, ceiling_c, Some(&d)), &own));
            }
        }
    }
    progress(crate::lang::tr("3D BAG tekenen…", "Drawing the 3D BAG…").into());
    let credits = std::iter::once(bag3d::CREDIT).chain(photo.is_some().then_some("Luchtfoto (Beeldmateriaal.nl / PDOK, CC BY 4.0)")).map(str::to_owned);
    let delivery = Delivery { asked: vec![EVERYTHING.into()], complete: !cut, each_object_is_one_body: true, area: ctx.site.as_ref().map(|site| site.drawing_rect(f)), ..Delivery::placed(ctx.position("EPSG:28992")) };
    let layers = out.counts().into_iter().map(|(layer, _)| layer).collect::<Vec<_>>().join(", ");
    let refreshed = out.refresh_credited(&format!("3D BAG LoD {}", lod.code()), "3D BAG", credits, &delivery)?;
    let n = refreshed.in_drawing();
    super::api::note("panden", buildings.len());
    super::api::note("afgekapt", cut);
    super::api::note("vlakken", faces);
    super::api::note("ramen", panes);
    super::api::note("lod", lod.code());
    Ok(refreshed.tell(crate::lang::tr_format!(
        "3D BAG LoD {}: {} panden{} met {faces} driehoeken{} — {n} elementen op {layers}.{}{}", "3D BAG LoD {}: {} buildings{} with {faces} triangles{} — {n} entities on {layers}.{}{}",
        lod.code(),
        buildings.len(),
        if cut { crate::lang::tr_format!(" (maximum {max} bereikt; verhoog MAX=)", " (maximum {max} reached; raise MAX=)") } else { String::new() },
        if panes > 0 { crate::lang::tr_format!(" en {panes} ramen", " and {panes} windows") } else { String::new() },
        told_of_the_models(&buildings, edition.as_deref()),
        told_of_the_look(style, panes)
    )))
}

pub fn fill_gaps(z: &mut [f32], w: usize, h: usize) {
    let mut seen = vec![false; w * h];
    let mut region = Vec::new();
    let mut stack = Vec::new();
    for start in 0..w * h {
        if seen[start] || z[start].is_finite() {
            continue;
        }
        region.clear();
        stack.push(start);
        seen[start] = true;
        let mut low = f32::INFINITY;
        while let Some(i) = stack.pop() {
            region.push(i);
            let (c, r) = ((i % w) as i64, (i / w) as i64);
            for (dc, dr) in [(-1i64, 0i64), (1, 0), (0, -1), (0, 1), (-1, -1), (1, 1), (-1, 1), (1, -1)] {
                let (cc, rr) = (c + dc, r + dr);
                if cc < 0 || rr < 0 || cc as usize >= w || rr as usize >= h {
                    continue;
                }
                let j = rr as usize * w + cc as usize;
                if z[j].is_finite() {
                    low = low.min(z[j]);
                } else if !seen[j] && dc.abs() + dr.abs() == 1 {
                    seen[j] = true;
                    stack.push(j);
                }
            }
        }
        if low.is_finite() {
            for &i in &region {
                z[i] = low - 0.5;
            }
        }
    }
}

fn quantize(rgb: [u8; 3]) -> (u8, u8, u8) {
    let q = |v: u8, n: u32| -> u8 {
        let step = 255.0 / (n - 1) as f64;
        ((v as f64 / step).round() * step).round().min(255.0) as u8
    };
    (q(rgb[0], 8), q(rgb[1], 8), q(rgb[2], 6))
}

struct GroundToFetch {
    bron: super::Hoogtebron,
    foto: crate::gis::foto::Photo,
    bbox: [f64; 4],
    cell: f64,
}

struct PhotoGround {
    bron: super::Hoogtebron,
    foto: crate::gis::foto::Photo,
    grid: crate::gis::terrain::Grid,
    gaps: String,
    photo: image::RgbaImage,
    px: f64,
}

fn ground_to_fetch(ctx: &Ctx, cell: Option<f64>, photo: Option<&str>) -> Result<GroundToFetch, String> {
    use crate::gis::foto::Photo;
    use crate::lang::tr;
    let site = ctx.site.as_ref().ok_or(crate::lang::tr("stel eerst de projectlocatie in (GIS → Locatie, of GIS_SITE)", "set the project location first (GIS → Location, or GIS_SITE)"))?;
    let foto = Photo::choose(photo, site.lon, site.lat)?;
    let bron = super::hoogtebron(ctx)?;
    let bbox @ [west, south, east, north] = bron.src.bbox(site)?;
    let cell = cell.unwrap_or(if bron.src.fine() { 2.0 } else { 10.0 }).max(bron.src.native_cell());
    let cells = ((east - west) / cell) * ((north - south) / cell);
    if cells > 400_000.0 {
        return Err(format!("{cells:.0} {} {cell} m", tr("cellen is te veel: kies een grotere cel dan", "cells is too many: choose a cell larger than")));
    }
    Ok(GroundToFetch { bron, foto, bbox, cell })
}

fn photo_ground(GroundToFetch { bron, foto, bbox, cell }: GroundToFetch, progress: &dyn Fn(String)) -> Result<PhotoGround, String> {
    progress(format!("{} {}…", bron.label(), crate::lang::tr("ophalen", "fetching")));
    let mut grid = bron.src.fetch(bbox, cell, progress)?;
    let gaps = bron.src.gaps_said(&grid);
    fill_gaps(&mut grid.z, grid.w, grid.h);
    let gb = grid.bbox();
    let (photo, px) = foto.image(&bron.src.crs, gb, (grid.cell / 4.0).max(0.25), progress)?;
    Ok(PhotoGround { bron, foto, grid, gaps, photo, px })
}

pub fn photo_terrain(opt: &super::CivielOptions, cell: Option<f64>, photo: Option<&str>, progress: &dyn Fn(String)) -> Result<String, String> {
    let ctx = Ctx::new(opt)?;
    let ground = photo_ground(ground_to_fetch(&ctx, cell, photo)?, progress)?;
    draw_photo_terrain(&ctx, ground, progress)
}

fn draw_photo_terrain(ctx: &Ctx, ground: PhotoGround, progress: &dyn Fn(String)) -> Result<String, String> {
    use crate::lang::tr;
    let PhotoGround { bron, foto, grid, gaps, photo, px } = ground;
    let site = ctx.site.clone().ok_or(crate::lang::tr("stel eerst de projectlocatie in (GIS → Locatie, of GIS_SITE)", "set the project location first (GIS → Location, or GIS_SITE)"))?;
    progress(tr("Terrein kleuren…", "Colouring the terrain…").into());
    let to_site = crate::gis::vector::data_to_site(&site, &bron.src.crs, &[])?;
    let f = ctx.f;
    let at = |c: usize, r: usize| -> Option<P3> {
        let p = grid.centre(c, r);
        let z = grid.z[r * grid.w + c];
        z.is_finite().then_some(())?;
        to_site(p).map(|q| site.to_drawing(q, f)).map(|q| [q[0], q[1], z as f64 * f])
    };
    let mut buckets: HashMap<(u8, u8, u8), MeshBuilder> = HashMap::new();
    for r in 0..grid.h.saturating_sub(1) {
        for c in 0..grid.w.saturating_sub(1) {
            let (Some(a), Some(bq), Some(cq), Some(d)) = (at(c, r + 1), at(c + 1, r + 1), at(c + 1, r), at(c, r)) else { continue };
            let (cx, cy) = ((c as f64 + 1.0) * grid.cell, (r as f64 + 1.0) * grid.cell);
            let (u0, v0) = (((cx - grid.cell / 2.0) / px) as u32, ((cy - grid.cell / 2.0) / px) as u32);
            let n = (grid.cell / px).round().max(1.0) as u32;
            let (mut s, mut k) = ([0u32; 3], 0u32);
            for v in v0..(v0 + n).min(photo.height()) {
                for u in u0..(u0 + n).min(photo.width()) {
                    let p = photo.get_pixel(u, v);
                    if p[3] == 0 {
                        continue;
                    }
                    s[0] += p[0] as u32;
                    s[1] += p[1] as u32;
                    s[2] += p[2] as u32;
                    k += 1;
                }
            }
            let rgb = if k > 0 { [(s[0] / k) as u8, (s[1] / k) as u8, (s[2] / k) as u8] } else { [128, 128, 128] };
            buckets.entry(quantize(rgb)).or_default().quad(a, bq, cq, d);
        }
    }
    let layer = spec(ctx, "OG", "DTM")?;
    let d = record(&[("bron", format!("{} + {}", bron.described(), foto.label())), ("cel_m", format!("{}", grid.cell))]);
    let mut out = Out::default();
    let mut quads = 0;
    let colours = buckets.len();
    for ((r, g, bl), m) in buckets {
        quads += m.faces();
        out.put(&layer, m.finish(&layer.name, Some(Color::Rgb { r, g, b: bl }), Some(&d)));
    }
    let [west, south, east, north] = site.drawing_rect(f);
    let edge = grid.cell * f;
    let [x0, y0, x1, y1] = grid.bbox();
    let drawn = [[x0, y0], [x1, y0], [x1, y1], [x0, y1]].into_iter()
        .map(|corner| to_site(corner).map(|q| site.to_drawing(q, f)).map(|q| [q[0], q[1], q[0], q[1]]))
        .collect::<Option<Vec<_>>>()
        .and_then(|corners| corners.into_iter().reduce(crate::bridge::union));
    let delivery = Delivery { asked: vec![EVERYTHING.into()], area: Some([west - edge, south - edge, east + edge, north + edge]), drawn_as_a_whole: drawn, ..Delivery::placed(bron.position()) };
    let refreshed = out.refresh_credited(crate::lang::tr("Terrein met luchtfoto", "Terrain with aerial photo"), "Terrein met luchtfoto", [bron.attribution().to_owned(), foto.attribution().to_string()], &delivery)?;
    let n = refreshed.in_drawing();
    let (lo, hi) = grid.range().unwrap_or((0.0, 0.0));
    super::api::note("cellen", quads);
    super::api::note("kleuren", colours);
    super::api::note("hoogte_min", lo);
    super::api::note("hoogte_max", hi);
    let datum = bron.datum();
    let mut msg = format!(
        "{}: {quads} {} {} m {} {colours} {}, {lo:.1} {} {hi:.1} m {datum} ({} + {}) — {n} {} {}.",
        tr("Terrein met luchtfoto", "Terrain with photo"),
        tr("cellen van", "cells of"),
        grid.cell,
        tr("in", "in"),
        tr("kleuren", "colours"),
        tr("tot", "to"),
        bron.described(),
        foto.label(),
        tr("elementen op", "elements on"),
        layer.name
    );
    msg.push_str(&gaps);
    if let Some(note) = foto.licence_note() {
        msg.push(' ');
        msg.push_str(note);
    }
    Ok(refreshed.tell(msg))
}

fn water_ground() -> &'static std::sync::Mutex<Option<([f64; 4], crate::gis::terrain::Grid)>> {
    static G: std::sync::OnceLock<std::sync::Mutex<Option<([f64; 4], crate::gis::terrain::Grid)>>> = std::sync::OnceLock::new();
    G.get_or_init(Default::default)
}

fn share_below(ctx: &Ctx, b: [f64; 4], level: f64, progress: &dyn Fn(String)) -> Result<(f64, String), String> {
    let mut cache = water_ground().lock().unwrap();
    if cache.as_ref().is_none_or(|(bb, _)| *bb != b) {
        let bron = super::hoogtebron(ctx)?;
        progress(crate::lang::tr_format!("{} ophalen…", "Fetching {}…", bron.label()));
        let cell = (((b[2] - b[0]) * (b[3] - b[1])) / 100_000.0).sqrt().max(2.0);
        *cache = Some((b, bron.grid(b, cell, progress)?));
    }
    let grid = &cache.as_ref().unwrap().1;
    let wet = grid.z.iter().filter(|z| !z.is_finite() || (**z as f64) < level).count();
    Ok((wet as f64 / grid.z.len().max(1) as f64, grid.beside_said()))
}

pub fn water_level(opt: &super::CivielOptions, level: f64, progress: &dyn Fn(String)) -> Result<String, String> {
    let ctx = Ctx::new(opt)?;
    let b = project_rd_bbox(&ctx)?;
    let z = level * ctx.f;
    let known: Vec<_> = crate::bridge::index_read().into_iter().filter(|(k, _, _)| k == "waterpeil").flat_map(|(_, _, h)| h).collect();
    let mut moved = 0;
    if !known.is_empty() {
        let meshes: Vec<EntityType> = crate::bridge::entities(&known)?
            .into_iter()
            .flatten()
            .filter_map(|e| match e {
                EntityType::Mesh(mut m) => {
                    for v in &mut m.vertices {
                        v.z = z;
                    }
                    Some(EntityType::Mesh(m))
                }
                _ => None,
            })
            .collect();
        if !meshes.is_empty() {
            moved = crate::bridge::update_entities(crate::lang::tr("Waterpeil", "Water level"), meshes)?;
        }
    }
    if moved == 0 {
        let to = rd_to_drawing(&ctx)?;
        let corner = |x: f64, y: f64| -> Result<P3, String> { to([x, y]).map(|q| [q[0], q[1], z]).ok_or_else(|| crate::lang::tr("projectgebied buiten het CRS", "project area outside the CRS").to_string()) };
        let mut mb = MeshBuilder::default();
        mb.quad(corner(b[0], b[1])?, corner(b[2], b[1])?, corner(b[2], b[3])?, corner(b[0], b[3])?);
        let obj = nlcs::object_by_name("OG", "WATER").ok_or(crate::lang::tr("NLCS-object OG WATER ontbreekt", "NLCS object OG WATER is missing"))?;
        let layer = nlcs::layer(obj, nlcs::Status::T, &ctx.opt.nlcs.discipline, Element::G);
        let d = record(&[("bron", "waterpeil".into()), ("peil_m_nap", format!("{level:.2}"))]);
        let mut out = Out::default();
        out.put(&layer, mb.finish(&layer.name, Some(Color::Rgb { r: 38, g: 112, b: 168 }), Some(&d)));
        let handles = out.write_handles(crate::lang::tr("Waterpeil", "Water level"))?;
        crate::bridge::index_add("waterpeil", "vlak", &handles, true);
    }
    let (share, beside) = share_below(&ctx, b, level, progress)?;
    super::api::note("peil_m_nap", level);
    super::api::note("aandeel_lager", (share * 1000.0).round() / 1000.0);
    Ok(crate::lang::tr_format!(
        "Waterpeil {} m: {:.0} % van het projectgebied ligt lager (AHN-maaiveld){}.{beside}", "Water level {} m: {:.0} % of the project area lies lower (AHN ground){}.{beside}",
        nap(level, 2),
        share * 100.0,
        if moved > 0 { crate::lang::tr(" — vlak verschoven", " — surface moved") } else { crate::lang::tr(" — watervlak geplaatst op T-…-OG-WATER-G", " — water surface placed on T-…-OG-WATER-G") }
    ))
}

fn ring_area(r: &[XY]) -> f64 {
    let mut a = 0.0;
    for i in 0..r.len() {
        let (p, q) = (r[i], r[(i + 1) % r.len()]);
        a += p[0] * q[1] - q[0] * p[1];
    }
    a / 2.0
}

fn in_ring(p: XY, r: &[XY]) -> bool {
    let mut inside = false;
    let mut j = r.len() - 1;
    for i in 0..r.len() {
        let (a, b) = (r[i], r[j]);
        if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0] {
            inside = !inside;
        }
        j = i;
    }
    inside
}

pub fn clip_ring(r: &[XY], b: [f64; 4]) -> Vec<XY> {
    let mut pts: Vec<XY> = r.to_vec();
    if pts.len() > 1 && pts.first() == pts.last() {
        pts.pop();
    }
    for side in 0..4 {
        if pts.is_empty() {
            break;
        }
        let inside = |p: XY| match side {
            0 => p[0] >= b[0],
            1 => p[0] <= b[2],
            2 => p[1] >= b[1],
            _ => p[1] <= b[3],
        };
        let cross = |a: XY, c: XY| -> XY {
            let (k, v) = match side {
                0 => (0, b[0]),
                1 => (0, b[2]),
                2 => (1, b[1]),
                _ => (1, b[3]),
            };
            let t = (v - a[k]) / (c[k] - a[k]);
            [a[0] + (c[0] - a[0]) * t, a[1] + (c[1] - a[1]) * t]
        };
        let mut out = Vec::with_capacity(pts.len() + 4);
        for i in 0..pts.len() {
            let (cur, prev) = (pts[i], pts[(i + pts.len() - 1) % pts.len()]);
            match (inside(prev), inside(cur)) {
                (true, true) => out.push(cur),
                (true, false) => out.push(cross(prev, cur)),
                (false, true) => {
                    out.push(cross(prev, cur));
                    out.push(cur);
                }
                (false, false) => {}
            }
        }
        pts = out;
    }
    if pts.len() >= 3 && ring_area(&pts).abs() > 1e-9 { pts } else { Vec::new() }
}

pub fn polygons(rings: &[Vec<XY>]) -> Vec<(Vec<XY>, Vec<Vec<XY>>)> {
    let mut rs: Vec<Vec<XY>> = rings
        .iter()
        .map(|r| {
            let mut r = r.clone();
            if r.len() > 1 && r.first() == r.last() {
                r.pop();
            }
            r
        })
        .filter(|r| r.len() >= 3)
        .collect();
    rs.sort_by(|a, b| ring_area(b).abs().total_cmp(&ring_area(a).abs()));
    let mut out: Vec<(Vec<XY>, Vec<Vec<XY>>)> = Vec::new();
    for r in rs {
        match out.iter_mut().find(|(o, _)| in_ring(r[0], o)) {
            Some((_, holes)) => holes.push(r),
            None => out.push((r, Vec::new())),
        }
    }
    out
}

fn inside_polygon(p: XY, outer: &[XY], holes: &[Vec<XY>]) -> bool {
    in_ring(p, outer) && !holes.iter().any(|h| in_ring(p, h))
}

fn densify(r: &[XY], step: f64, closed: bool) -> Vec<XY> {
    let mut out = Vec::new();
    let n = if closed { r.len() } else { r.len() - 1 };
    for i in 0..n {
        let (a, b) = (r[i], r[(i + 1) % r.len()]);
        let len = (b[0] - a[0]).hypot(b[1] - a[1]);
        let k = (len / step).ceil().max(1.0) as usize;
        for j in 0..k {
            let t = j as f64 / k as f64;
            out.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
        }
    }
    if !closed {
        out.push(r[r.len() - 1]);
    }
    out
}

fn flat_triangles(outer: &[XY], holes: &[Vec<XY>]) -> Vec<[XY; 3]> {
    let s: bag3d::Surface = std::iter::once(outer).chain(holes.iter().map(Vec::as_slice)).map(|r| r.iter().map(|p| [p[0], p[1], 0.0]).collect()).collect();
    bag3d::triangulate(&s).into_iter().map(|t| [[t[0][0], t[0][1]], [t[1][0], t[1][1]], [t[2][0], t[2][1]]]).collect()
}

fn draped_triangles(outer: &[XY], holes: &[Vec<XY>], step: f64) -> Vec<[XY; 3]> {
    let mut pts: Vec<XY> = densify(outer, step, true);
    for h in holes {
        pts.extend(densify(h, step, true));
    }
    let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
    for p in outer {
        lo = [lo[0].min(p[0]), lo[1].min(p[1])];
        hi = [hi[0].max(p[0]), hi[1].max(p[1])];
    }
    let mut y = (lo[1] / step).ceil() * step;
    while y < hi[1] {
        let mut x = (lo[0] / step).ceil() * step;
        while x < hi[0] {
            if inside_polygon([x, y], outer, holes) {
                pts.push([x, y]);
            }
            x += step;
        }
        y += step;
    }
    if pts.len() < 3 {
        return flat_triangles(outer, holes);
    }
    let c = [lo[0], lo[1]];
    let d: Vec<delaunator::Point> = pts.iter().map(|p| delaunator::Point { x: p[0] - c[0], y: p[1] - c[1] }).collect();
    let t = delaunator::triangulate(&d);
    let mut out = Vec::new();
    for tri in t.triangles.chunks_exact(3) {
        let (a, b, cc) = (pts[tri[0]], pts[tri[1]], pts[tri[2]]);
        let m = [(a[0] + b[0] + cc[0]) / 3.0, (a[1] + b[1] + cc[1]) / 3.0];
        if inside_polygon(m, outer, holes) {
            out.push([a, b, cc]);
        }
    }
    if out.is_empty() {
        flat_triangles(outer, holes)
    } else {
        out
    }
}

pub fn natural_colour(collection: &str, props: &serde_json::Map<String, serde_json::Value>) -> (u8, u8, u8) {
    let get = |k: &str| props.get(k).and_then(|v| v.as_str()).unwrap_or("").to_ascii_lowercase();
    let look = format!("{} {} {}", get("fysiek_voorkomen"), get("plus_fysiek_voorkomen"), get("functie"));
    let has = |w: &str| look.contains(w);
    match collection {
        "wegdeel" | "onbegroeidterreindeel" | "ondersteunendwegdeel" if has("groen") || has("gras") => (104, 142, 74),
        "wegdeel" | "onbegroeidterreindeel" | "ondersteunendwegdeel" => {
            if has("gesloten") || has("asfalt") || has("beton") {
                (78, 78, 82)
            } else if has("klinker") || has("tegel") || has("open verharding") {
                (150, 122, 104)
            } else if has("zand") {
                (214, 196, 150)
            } else if has("half") || has("grind") || has("erf") || has("onverhard") {
                (170, 158, 136)
            } else {
                (120, 118, 116)
            }
        }
        "begroeidterreindeel" => {
            if has("bos") {
                (62, 98, 52)
            } else if has("struik") || has("heide") || has("riet") {
                (96, 118, 66)
            } else {
                (106, 148, 76)
            }
        }
        "waterdeel" | "ondersteunendwaterdeel" => (72, 108, 132),
        "overbruggingsdeel" => (150, 148, 144),
        "pand" | "overigbouwwerk" | "gebouwinstallatie" => (206, 196, 182),
        "scheiding_vlak" | "scheiding_lijn" | "overigescheiding" | "kunstwerkdeel_vlak" | "kunstwerkdeel_lijn" => (140, 120, 104),
        "spoor" => (96, 86, 76),
        "vegetatieobject_punt" | "vegetatieobject_vlak" | "vegetatieobject_lijn" => (66, 112, 54),
        _ => (128, 128, 128),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    Draped,
    Level,
    Deck,
    Extruded,
}

pub fn shape_of(collection: &str) -> Shape {
    match collection {
        "waterdeel" | "ondersteunendwaterdeel" => Shape::Level,
        "overbruggingsdeel" => Shape::Deck,
        "pand" | "overigbouwwerk" | "gebouwinstallatie" | "scheiding_vlak" | "kunstwerkdeel_vlak" | "overigescheiding" | "tunneldeel" => Shape::Extruded,
        _ => Shape::Draped,
    }
}

fn symbol_height(collection: &str) -> f64 {
    match collection {
        "vegetatieobject_punt" => 8.0,
        "mast" => 10.0,
        "paal" | "bord" | "weginrichtingselement_punt" => 3.0,
        _ => 1.5,
    }
}

pub fn default_groups() -> Vec<&'static str> {
    crate::gis::bgt::GROUPS.iter().filter(|g| g.id != "labels" && g.id != "kruinlijnen").map(|g| g.id).collect()
}

pub struct Bgt3d {
    collections: Vec<&'static str>,
    with_buildings: bool,
    realistic: bool,
}

type Collections = Vec<(String, Vec<Feature>)>;

impl Bgt3d {
    pub fn of(groups: &[String], with_buildings: bool, realistic: bool) -> Result<Bgt3d, String> {
        let collections: Vec<&'static str> = crate::gis::bgt::GROUPS
            .iter()
            .filter(|g| groups.iter().any(|x| x.eq_ignore_ascii_case(g.id)))
            .flat_map(|g| g.collections.iter().copied())
            .filter(|c| !crate::gis::bgt::is_label(c))
            .filter(|c| with_buildings || !matches!(*c, "overigbouwwerk" | "gebouwinstallatie"))
            .collect();
        if collections.is_empty() {
            return Err(crate::lang::tr_format!("geen BGT-groepen gekozen; kies uit {}", "no BGT groups chosen; choose from {}", default_groups().join(", ")));
        }
        Ok(Bgt3d { collections, with_buildings, realistic })
    }

    fn is_footprint(&self, collection: &str) -> bool {
        !self.with_buildings && collection == "pand"
    }

    fn shape_of(&self, collection: &str) -> Shape {
        if self.is_footprint(collection) { Shape::Draped } else { shape_of(collection) }
    }

    fn stands_out(&self) -> bool {
        self.collections.iter().any(|c| matches!(self.shape_of(c), Shape::Deck | Shape::Extruded))
    }
}

fn heights_of_project(opt: &super::CivielOptions, with_surface: bool) -> Result<super::Hoogtebron, String> {
    let bron = super::hoogtebron(&Ctx::new(opt)?)?;
    let mut bron = if with_surface { bron.with_surface()? } else { bron };
    bron.load_small_project();
    Ok(bron)
}

pub fn bgt3d(opt: &super::CivielOptions, wanted: &Bgt3d, progress: &dyn Fn(String)) -> Result<String, String> {
    let ctx = Ctx::new(opt)?;
    let site = ctx.site.clone().ok_or(crate::lang::tr("stel eerst de projectlocatie in", "set the project location first"))?;
    let heights = ahead({
        let (opt, with_surface) = (opt.clone(), wanted.stands_out());
        move || heights_of_project(&opt, with_surface)
    });
    let data = crate::gis::bgt::fetch(&site, &wanted.collections, progress)?;
    draw_bgt3d(&ctx, wanted, data, heights.wait()?, progress)
}

pub fn everything(opt: &super::CivielOptions, cell: Option<f64>, bgt: Bgt3d, buildings: Buildings, progress: &dyn Fn(String)) -> Result<String, String> {
    let ctx = Ctx::new(opt)?;
    let bbox = project_rd_bbox(&ctx)?;
    let site = ctx.site.clone().ok_or(crate::lang::tr("stel eerst de projectlocatie in", "set the project location first"))?;
    let collections = bgt.collections.clone();
    let ground = ground_to_fetch(&ctx, cell, None)?;
    let objects = ahead(move || crate::gis::bgt::fetch(&site, &collections, &|_| {}));
    let found = ahead(move || bag3d::fetch(bbox, buildings.lod, buildings.max, &|_| {}));
    let ground = photo_ground(ground, progress)?;
    let heights = ahead({
        let (opt, with_surface) = (opt.clone(), bgt.stands_out());
        move || heights_of_project(&opt, with_surface)
    });
    let mut parts = vec![draw_photo_terrain(&ctx, ground, progress)?];
    let (objects, heights) = (objects.wait()?, heights.wait()?);
    let photo = ahead(move || roof_photo(bbox, buildings.style));
    parts.push(draw_bgt3d(&ctx, &bgt, objects, heights, progress)?);
    let drawn = found.wait().and_then(|found| draw_bag3d(&ctx, bbox, buildings, found, photo, progress));
    parts.push(drawn.map_err(|why| format!("3D BAG: {why}"))?);
    Ok(parts.join(" | "))
}

fn draw_bgt3d(ctx: &Ctx, wanted: &Bgt3d, data: Collections, bron: super::Hoogtebron, progress: &dyn Fn(String)) -> Result<String, String> {
    let site = ctx.site.as_ref().ok_or(crate::lang::tr("stel eerst de projectlocatie in", "set the project location first"))?;
    let opt = &ctx.opt;
    let total: usize = data.iter().map(|(_, v)| v.len()).sum();
    progress(crate::lang::tr_format!("BGT in 3D: {total} objecten…", "BGT in 3D: {total} objects…"));
    let to = rd_to_drawing(ctx)?;
    let f = ctx.f;
    let k = ctx.k;
    let area = site.drawing_rect(f);
    let mut ground = GroundOfObjects::new(bron, area, f);
    let mut out = Out::default();
    let (mut meshes, mut lines, mut symbols, mut faces, mut skipped) = (0usize, 0usize, 0usize, 0usize, 0usize);
    for (ci, (collection, features)) in data.iter().enumerate() {
        progress(format!("BGT in 3D: {collection} ({}/{})…", ci + 1, data.len()));
        let (footprint, shape) = (wanted.is_footprint(collection), wanted.shape_of(collection));
        for feat in features {
            let Some(obj) = nlcs::bgt_lookup(collection, &feat.props).map(|(id, _)| id).or_else(|| nlcs::bgt_default(collection)).and_then(nlcs::object) else {
                skipped += 1;
                continue;
            };
            let layer = nlcs::layer(obj, opt.nlcs.status, &opt.nlcs.discipline, Element::G);
            let id = feat.props.get("lokaal_id").or_else(|| feat.props.get("identificatie_lokaal_id")).and_then(|v| v.as_str()).unwrap_or("").to_string();
            let d = record(&[("bron", "BGT 3D".into()), ("objecttype", collection.clone()), ("lokaal_id", id), ("nlcs", obj.id.to_string())]);
            let colour = wanted.realistic.then(|| if footprint { (178, 174, 168) } else { natural_colour(collection, &feat.props) }).map(|(r, g, b)| Color::Rgb { r, g, b });
            let before = faces;
            match ground.draw(collection, &d, &mut out, |ground, out| object_3d(ground, &*to, f, k, feat, collection, shape, &layer, &d, area, colour, out, &mut faces)) {
                Made::NoGround => faces = before,
                Made::Mesh => meshes += 1,
                Made::Lines(n) => lines += n,
                Made::Symbols(n) => symbols += n,
                Made::Nothing => skipped += 1,
            }
        }
    }
    let told_of_the_ground = ground.told();
    progress(crate::lang::tr("BGT in 3D tekenen…", "Drawing the BGT in 3D…").into());
    let delivery = Delivery {
        service: Service::Named("BGT 3D".into()),
        asked: data.iter().map(|(collection, _)| collection.clone()).collect(),
        only_labelled: Some("BGT 3D".into()),
        area: Some(area),
        clipped: true,
        left_out: std::mem::take(&mut ground.left_out),
        lies_at_no_height,
        ..Delivery::placed(ctx.position("EPSG:28992"))
    };
    let refreshed = out.refresh_credited("BGT in 3D", "BGT", ["BGT (PDOK, CC0)".to_owned(), ground.bron.attribution().to_owned()], &delivery)?;
    let n = refreshed.in_drawing();
    super::api::note("objecten", total);
    super::api::note("meshes", meshes);
    super::api::note("lijnen", lines);
    super::api::note("symbolen", symbols);
    super::api::note("driehoeken", faces);
    Ok(refreshed.tell(crate::lang::tr_format!(
        "BGT in 3D: {total} objecten → {meshes} vlakken ({faces} driehoeken), {lines} lijnen, {symbols} symbolen{} — {n} elementen.{told_of_the_ground}", "BGT in 3D: {total} objects → {meshes} surfaces ({faces} triangles), {lines} lines, {symbols} symbols{} — {n} entities.{told_of_the_ground}",
        if skipped > 0 { crate::lang::tr_format!(", {skipped} overgeslagen", ", {skipped} skipped") } else { String::new() }
    )))
}

enum Made {
    Mesh,
    Lines(usize),
    Symbols(usize),
    Nothing,
    NoGround,
}

#[derive(Default)]
struct Seen {
    nearby: bool,
    unknown: bool,
    not_fetched: bool,
    known_along_a_part: bool,
}

struct GroundOfObjects {
    bron: super::Hoogtebron,
    area: [f64; 4],
    f: f64,
    nearest: NearestGround,
    seen: Seen,
    left_out: HashMap<ObjectKey, LeftOut>,
    drew: bool,
    with_ground_nearby: usize,
    not_drawn: BTreeMap<String, usize>,
    not_fetched: BTreeMap<String, usize>,
    partly_drawn: BTreeMap<String, usize>,
    known_along_a_part: BTreeMap<String, usize>,
}

impl GroundOfObjects {
    fn new(bron: super::Hoogtebron, area: [f64; 4], f: f64) -> Self {
        Self {
            bron, area, f,
            nearest: NearestGround::default(), seen: Seen::default(), left_out: HashMap::new(), drew: false, with_ground_nearby: 0,
            not_drawn: BTreeMap::new(), not_fetched: BTreeMap::new(), partly_drawn: BTreeMap::new(), known_along_a_part: BTreeMap::new(),
        }
    }

    fn measured(&mut self, p: XY) -> Option<f64> {
        let measured = smooth_ground(&mut self.bron, p, self.f);
        self.seen.not_fetched |= measured.is_none() && self.bron.could_not_read_ground(p);
        measured
    }

    fn beside(&mut self, p: XY) -> Option<f64> {
        match self.nearest.to(&mut self.bron, p, self.area, self.f) {
            Nearest::Ground(z) => Some(z),
            Nearest::NoneKnown => None,
            Nearest::NotFetched => {
                self.seen.not_fetched = true;
                None
            }
        }
    }

    fn at(&mut self, p: XY) -> Option<f64> {
        let measured = self.measured(p);
        if measured.is_some() || self.seen.not_fetched {
            return measured;
        }
        let ground = self.beside(p);
        self.seen.nearby |= ground.is_some();
        self.seen.unknown |= ground.is_none();
        ground
    }

    fn along(&mut self, edge: &[XY]) -> Vec<f64> {
        const BETWEEN_LOOKS_M: f64 = 20.0;
        let measured: Vec<f64> = edge.iter().filter_map(|p| self.measured(*p)).collect();
        if self.seen.not_fetched {
            return Vec::new();
        }
        if !measured.is_empty() {
            let ground_is_near = densify(edge, BETWEEN_LOOKS_M * self.f, true).into_iter().all(|p| self.measured(p).is_some() || self.beside(p).is_some());
            self.seen.known_along_a_part |= !ground_is_near;
            return measured;
        }
        let ground: Vec<f64> = edge.iter().filter_map(|p| self.beside(*p)).collect();
        self.seen.nearby |= !ground.is_empty();
        self.seen.unknown |= ground.is_empty();
        ground
    }

    fn surfaces(&mut self, triangles: &[[XY; 3]]) -> Vec<f64> {
        let mut surfaces = Vec::new();
        for t in triangles {
            let middle = [(t[0][0] + t[1][0] + t[2][0]) / 3.0, (t[0][1] + t[1][1] + t[2][1]) / 3.0];
            let surface = self.bron.surface(middle);
            self.seen.not_fetched |= surface.is_none() && self.bron.could_not_read_surface(middle);
            surfaces.extend(surface);
        }
        surfaces.sort_by(f64::total_cmp);
        surfaces
    }

    fn draw(&mut self, kind: &str, record: &ocs_plugin_api::host::ExtendedDataRecord, out: &mut Out, make: impl FnOnce(&mut Self, &mut Out) -> Made) -> Made {
        let mut own = Out::default();
        let made = make(self, &mut own);
        let seen = std::mem::take(&mut self.seen);
        let left_out = match made {
            _ if seen.not_fetched => Some((LeftOut::HeightsNotFetched, &mut self.not_fetched)),
            Made::Nothing if seen.unknown => Some((LeftOut::NoGroundKnown, &mut self.not_drawn)),
            _ => None,
        };
        if let Some((why, counted)) = left_out {
            *counted.entry(kind.to_owned()).or_default() += 1;
            self.left_out.extend(crate::bridge::object_key(record).map(|key| (key, why)));
            return Made::NoGround;
        }
        if !matches!(made, Made::Nothing) {
            self.drew = true;
            self.with_ground_nearby += usize::from(seen.nearby);
            for (so, counted) in [(seen.unknown, &mut self.partly_drawn), (seen.known_along_a_part, &mut self.known_along_a_part)] {
                if so {
                    *counted.entry(kind.to_owned()).or_default() += 1;
                }
            }
        }
        out.take(own);
        made
    }

    fn told(&self) -> String {
        let by_kind = |kinds: &BTreeMap<String, usize>| kinds.iter().map(|(kind, n)| format!("{n}× {kind}")).collect::<Vec<_>>().join(", ");
        let mut told = told_of_the_ground(self.with_ground_nearby);
        told.extend(self.bron.surface_said.iter().filter(|_| self.drew).map(|said| format!(" {said}")));
        if !self.not_fetched.is_empty() {
            let (kinds, why) = (by_kind(&self.not_fetched), self.bron.error().unwrap_or_default());
            told.push_str(&crate::lang::tr_format!(" LET OP: niet getekend, want de hoogten zijn niet opgehaald: {kinds}. Wat er al stond, is niet gewijzigd. Probeer het later opnieuw ({why}).", " NOTE: not drawn, because the heights were not fetched: {kinds}. What was already there was not changed. Try again later ({why})."));
        }
        if !self.not_drawn.is_empty() {
            let kinds = by_kind(&self.not_drawn);
            told.push_str(&crate::lang::tr_format!(" LET OP: niet getekend, want binnen 80 m is geen maaiveldhoogte bekend: {kinds}.", " NOTE: not drawn, because no ground height is known within 80 m: {kinds}."));
        }
        if !self.partly_drawn.is_empty() {
            let kinds = by_kind(&self.partly_drawn);
            told.push_str(&crate::lang::tr_format!(" LET OP: deels getekend, want voor de rest is binnen 80 m geen maaiveldhoogte bekend: {kinds}.", " NOTE: partly drawn, because for the rest no ground height is known within 80 m: {kinds}."));
        }
        if !self.known_along_a_part.is_empty() {
            let kinds = by_kind(&self.known_along_a_part);
            told.push_str(&crate::lang::tr_format!(" LET OP: de hoogte komt van een deel van de rand, want verderop is binnen 80 m geen maaiveldhoogte bekend: {kinds}.", " NOTE: the height comes from a part of the edge, because further on no ground height is known within 80 m: {kinds}."));
        }
        told
    }
}

fn lies_at_no_height(entity: &EntityType) -> bool {
    match entity {
        EntityType::Mesh(mesh) => mesh.vertices.iter().any(|v| v.z == 0.0),
        EntityType::Polyline3D(line) => line.vertices.iter().any(|v| v.position.z == 0.0),
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn object_3d(
    ground: &mut GroundOfObjects,
    to: &dyn Fn(XY) -> Option<XY>,
    f: f64,
    k: f64,
    feat: &Feature,
    collection: &str,
    shape: Shape,
    layer: &LayerSpec,
    d: &ocs_plugin_api::host::ExtendedDataRecord,
    area: [f64; 4],
    colour: Option<Color>,
    out: &mut Out,
    faces: &mut usize,
) -> Made {
    let rings: Vec<Vec<XY>> = feat
        .lines
        .iter()
        .filter(|(_, closed)| *closed)
        .map(|(r, _)| clip_ring(&r.iter().filter_map(|p| to(*p)).collect::<Vec<_>>(), area))
        .filter(|r| !r.is_empty())
        .collect();
    let open: Vec<Vec<XY>> = feat
        .lines
        .iter()
        .filter(|(_, closed)| !*closed)
        .flat_map(|(r, _)| crate::gis::vector::clip_line(&r.iter().filter_map(|p| to(*p)).collect::<Vec<_>>(), area))
        .collect();
    let step = 3.0 * f;
    if !rings.is_empty() {
        let mut m = MeshBuilder::default();
        for (outer, holes) in polygons(&rings) {
            match shape {
                Shape::Draped => {
                    let area = ring_area(&outer).abs() / (f * f);
                    let s = if area > 50_000.0 { 6.0 * f } else if area > 5_000.0 { 4.0 * f } else { step };
                    for t in draped_triangles(&outer, &holes, s) {
                        if let [Some(a), Some(b), Some(c)] = t.map(|p| ground.at(p).map(|z| [p[0], p[1], z * f])) {
                            m.tri(a, b, c);
                        }
                    }
                }
                Shape::Level | Shape::Deck => {
                    let z = if shape == Shape::Level {
                        ground.along(&outer).into_iter().reduce(f64::min).map(|lowest| lowest + 0.05)
                    } else {
                        let s = ground.surfaces(&draped_triangles(&outer, &holes, step * 2.0));
                        s.get(s.len() / 2).copied().or_else(|| {
                            let edge = ground.along(&outer);
                            (!edge.is_empty()).then(|| edge.iter().sum::<f64>() / edge.len() as f64)
                        })
                    };
                    let Some(z) = z.map(|z| z * f) else { continue };
                    for t in flat_triangles(&outer, &holes) {
                        m.tri([t[0][0], t[0][1], z], [t[1][0], t[1][1], z], [t[2][0], t[2][1], z]);
                    }
                }
                Shape::Extruded => {
                    let Some(base) = ground.along(&outer).into_iter().reduce(f64::min) else { continue };
                    let s = ground.surfaces(&draped_triangles(&outer, &holes, step.min(2.0 * f)));
                    let default_h = if collection == "pand" { 6.0 } else { 1.0 };
                    let top = s.get(s.len() * 7 / 10).copied().filter(|t| *t > base + 0.2).unwrap_or(base + default_h);
                    let (zb, zt) = (base * f, top * f);
                    for t in flat_triangles(&outer, &holes) {
                        m.tri([t[0][0], t[0][1], zt], [t[1][0], t[1][1], zt], [t[2][0], t[2][1], zt]);
                    }
                    for r in std::iter::once(&outer).chain(holes.iter()) {
                        for i in 0..r.len() {
                            let (a, b) = (r[i], r[(i + 1) % r.len()]);
                            m.quad([a[0], a[1], zb], [b[0], b[1], zb], [b[0], b[1], zt], [a[0], a[1], zt]);
                        }
                    }
                }
            }
        }
        if m.is_empty() {
            return Made::Nothing;
        }
        *faces += m.faces();
        out.put(layer, m.finish(&layer.name, colour, Some(d)));
        return Made::Mesh;
    }
    if !open.is_empty() {
        let mut n = 0;
        for l in open.iter().filter(|l| l.len() >= 2) {
            let along: Vec<Option<Vector3>> = densify(l, step, false).into_iter().map(|p| ground.at(p).map(|z| v3(p, z * f))).collect();
            for pts in along.split(Option::is_none).filter(|pts| pts.len() >= 2) {
                let mut e = EntityType::Polyline3D(Polyline3D::from_points(pts.iter().flatten().copied().collect()).into());
                let c = e.common_mut();
                c.layer = layer.name.clone();
                c.color = colour.unwrap_or(Color::ByLayer);
                c.linetype_scale = k;
                c.extended_data.add_record(d.clone());
                out.put(layer, [e]);
                n += 1;
            }
        }
        return if n > 0 { Made::Lines(n) } else { Made::Nothing };
    }
    let pts: Vec<XY> = feat.points.iter().filter_map(|p| to(*p)).filter(|p| crate::gis::vector::inside(*p, area)).collect();
    if pts.is_empty() {
        return Made::Nothing;
    }
    let h = symbol_height(collection) * f;
    let mut drawn = 0;
    for p in &pts {
        let Some(z) = ground.at(*p).map(|z| z * f) else { continue };
        drawn += 1;
        if collection == "vegetatieobject_punt" {
            let mut m = MeshBuilder::default();
            let (r, rv, zc) = (2.5 * f, 0.33 * h, z + 0.67 * h);
            let (seg, rings) = (12usize, 7usize);
            let at = |i: usize, j: usize| -> P3 {
                let lat = std::f64::consts::PI * (j as f64 / rings as f64 - 0.5);
                let lon = std::f64::consts::TAU * (i % seg) as f64 / seg as f64;
                [p[0] + r * lat.cos() * lon.cos(), p[1] + r * lat.cos() * lon.sin(), zc + rv * lat.sin()]
            };
            for j in 0..rings {
                for i in 0..seg {
                    let (a, b, c2, d2) = (at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1));
                    if j == 0 {
                        m.tri(a, c2, d2);
                    } else if j == rings - 1 {
                        m.tri(a, b, d2);
                    } else {
                        m.quad(a, b, c2, d2);
                    }
                }
            }
            out.put(layer, m.finish(&layer.name, colour, Some(d)));
        }
        let mut e = EntityType::Polyline3D(Polyline3D::from_points(vec![v3(*p, z), v3(*p, z + if collection == "vegetatieobject_punt" { 0.35 * h } else { h })]).into());
        let c = e.common_mut();
        c.layer = layer.name.clone();
        c.color = if colour.is_some() { Color::Rgb { r: 96, g: 74, b: 56 } } else { Color::ByLayer };
        c.extended_data.add_record(d.clone());
        out.put(layer, [e]);
    }
    if drawn > 0 { Made::Symbols(drawn) } else { Made::Nothing }
}

fn citygml_collection(class: &str) -> &'static str {
    match class.to_ascii_lowercase().as_str() {
        "building" | "buildingpart" | "pand" => "pand",
        "buildinginstallation" | "gebouwinstallatie" => "gebouwinstallatie",
        "auxiliarytrafficarea" | "ondersteunendwegdeel" => "ondersteunendwegdeel",
        "road" | "railway" | "track" | "square" | "trafficarea" | "transportationcomplex" | "wegdeel" | "spoor" => "wegdeel",
        "plantcover" | "begroeidterreindeel" => "begroeidterreindeel",
        "solitaryvegetationobject" | "vegetatieobject" => "vegetatieobject_vlak",
        "waterbody" | "watersurface" | "waterdeel" => "waterdeel",
        "ondersteunendwaterdeel" => "ondersteunendwaterdeel",
        "landuse" | "onbegroeidterreindeel" => "onbegroeidterreindeel",
        "bridge" | "bridgepart" | "overbruggingsdeel" => "overbruggingsdeel",
        "tunnel" | "tunnelpart" | "tunneldeel" => "tunneldeel",
        "kunstwerkdeel" => "kunstwerkdeel_vlak",
        "scheiding" | "wallsurface" => "scheiding_vlak",
        _ => "overigbouwwerk",
    }
}

fn normal(r: &[[f64; 3]]) -> [f64; 3] {
    let mut n = [0.0; 3];
    for i in 0..r.len() {
        let (a, c) = (r[i], r[(i + 1) % r.len()]);
        n[0] += (a[1] - c[1]) * (a[2] + c[2]);
        n[1] += (a[2] - c[2]) * (a[0] + c[0]);
        n[2] += (a[0] - c[0]) * (a[1] + c[1]);
    }
    let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if l > 0.0 { [n[0] / l, n[1] / l, n[2] / l] } else { n }
}

pub fn citygml(opt: &super::CivielOptions, path: &std::path::Path, style: BagStyle, progress: &dyn Fn(String)) -> Result<String, String> {
    use crate::gis::citygml::{self, Part, Theme};
    use crate::gis::units::Stated;
    let ctx = Ctx::new(opt)?;
    let given = ctx.given_system()?.map(crate::gis::crs::without_height);
    let site = ctx.site.clone().ok_or(crate::lang::tr("stel eerst de projectlocatie in (GIS → Locatie, of GIS_SITE)", "set the project location first (GIS → Location, or GIS_SITE)"))?;
    let f = ctx.f;
    let area = site.drawing_rect(f);
    let drawing = |crs: &str| -> Result<Box<dyn Fn(XY) -> Option<XY>>, String> {
        let s = site.clone();
        let to_site = crate::gis::vector::data_to_site(&s, crs, &[])?;
        Ok(Box::new(move |p: XY| to_site(p).map(|q| s.to_drawing(q, f))))
    };
    let model = citygml::read_file(
        path,
        &|crs| {
            let source = match given.as_deref() {
                Some(code) => code,
                None => crs.map_err(|said| said.question(&crate::bridge::file_name(path), opt.typed.as_deref(), &site.crs))?.unwrap_or(&site.crs),
            };
            let to = drawing(source)?;
            Ok(Box::new(move |o: &citygml::CityObject| o.surfaces.iter().flat_map(|(_, r)| r.iter().flatten()).any(|p| to([p[0], p[1]]).is_some_and(|q| crate::gis::vector::inside(q, area)))))
        },
        progress,
    )?;
    let crs = given.clone().or_else(|| model.crs.clone()).unwrap_or_else(|| site.crs.clone());
    let mut way_out = if given.is_some() { String::new() } else { crate::import::way_out("CIV_CITYGML ", &crs, &site) };
    if let Some(height) = &model.height_system {
        way_out = crate::import::followed_by(crate::gis::files::height_note(height), &way_out);
    }
    if let Some(heights) = crate::gis::crs::above_the_ellipsoid(&crs) {
        super::api::warn(heights);
    }
    for warning in &model.warnings { progress(warning.clone()); }
    let to = drawing(&crs)?;
    let stated = model.height_system.as_deref().and_then(crate::gis::files::height_code)
        .and_then(|code| crate::gis::crs::stated_height_unit(&code)).map(Stated::Metres);
    let height_unit = site.height_unit(stated, &crs);
    let unit_used = std::cell::Cell::new(false);
    let outside = model.seen - model.objects.len();
    let p3 = |p: &[f64; 3]| to([p[0], p[1]]).map(|q| {
        unit_used.set(unit_used.get() || p[2].is_finite());
        [q[0], q[1], p[2] * height_unit.metres * f]
    });
    let placed = |rings: &bag3d::Surface| rings.iter().map(|ring| ring.iter().map(p3).collect()).collect::<Option<bag3d::Surface>>();
    let measured = |o: &citygml::CityObject| {
        let height = o.height?;
        Some(height * match &o.height_unit {
            Some(Stated::Metres(metres)) => *metres,
            Some(Stated::Unknown(name)) => {
                super::api::note_height_unit(&height_unit.for_measured_height_in(name));
                height_unit.metres
            }
            None => {
                unit_used.set(true);
                height_unit.metres
            }
        })
    };
    let roofs = spec(&ctx, "OG", "BEBOUWING")?;
    let walls = spec(&ctx, "OG", "BEBOUWING_HOOFDGEBOUW")?;
    let natural = style != BagStyle::Nlcs;
    let rgb = |c: (u8, u8, u8)| natural.then_some(Color::Rgb { r: c.0, g: c.1, b: c.2 });
    let mut ground: Option<GroundOfObjects> = None;
    let mut out = Out::default();
    let (mut faces, mut skipped) = (0usize, 0usize);
    let mut per_theme: std::collections::BTreeMap<&str, usize> = Default::default();
    let mut relief_faces: Vec<[P3; 3]> = Vec::new();
    let total = model.seen;
    for (i, o) in model.objects.iter().enumerate() {
        if i % 500 == 0 {
            progress(format!("CityGML: object {}/{}…", i + 1, model.objects.len()));
        }
        let collection = citygml_collection(&o.class);
        let d = record(&[
            ("bron", "CityGML".into()),
            ("bestand", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
            ("objecttype", o.class.clone()),
            ("identificatie", o.id.clone()),
            ("bouwjaar", o.year.map(|y| y.to_string()).unwrap_or_default()),
            ("hoogte_m", measured(o).map(|h| format!("{h:.2}")).unwrap_or_default()),
        ]);
        let mut props = serde_json::Map::new();
        props.insert("fysiek_voorkomen".into(), o.look.clone().into());
        let layer = nlcs::bgt_lookup(collection, &props)
            .map(|(id, _)| id)
            .or_else(|| nlcs::bgt_default(collection))
            .and_then(nlcs::object)
            .map(|obj| nlcs::layer(obj, opt.nlcs.status, &opt.nlcs.discipline, Element::G));
        if o.flat {
            let Some(layer) = layer else {
                skipped += 1;
                continue;
            };
            let ground = match &mut ground {
                Some(ground) => ground,
                none => none.insert(GroundOfObjects::new(super::hoogtebron(&ctx)?, area, f)),
            };
            let feat = Feature { lines: o.surfaces.iter().flat_map(|(_, r)| r.iter().map(|ring| (ring.iter().map(|p| [p[0], p[1]]).collect(), true))).collect(), props: props.clone(), ..Default::default() };
            let colour = rgb(natural_colour(collection, &props));
            let ident = |p: XY| Some(p);
            let rings: Vec<(Vec<XY>, bool)> = feat.lines.iter().map(|(r, c)| (r.iter().filter_map(|p| to(*p)).collect(), *c)).collect();
            let feat = Feature { lines: rings, ..feat };
            let before = faces;
            match ground.draw(collection, &d, &mut out, |ground, out| object_3d(ground, &ident, f, ctx.k, &feat, collection, shape_of(collection), &layer, &d, area, colour, out, &mut faces)) {
                Made::NoGround => faces = before,
                Made::Nothing => skipped += 1,
                _ => *per_theme.entry(o.theme.label()).or_default() += 1,
            }
            continue;
        }
        match o.theme {
            Theme::Building => {
                let (mut rm, mut wm) = (MeshBuilder::default(), MeshBuilder::default());
                let mut pitched = false;
                for (part, rings) in o.surfaces.iter().filter_map(|(part, rings)| Some((part, placed(rings)?))) {
                    let n = normal(&rings[0]);
                    let part = match part {
                        Part::Any if n[2] > 0.5 => Part::Roof,
                        Part::Any if n[2] < -0.5 => Part::Ground,
                        Part::Any => Part::Wall,
                        p => *p,
                    };
                    if part == Part::Ground {
                        continue;
                    }
                    if part == Part::Roof && n[2] < 0.97 {
                        pitched = true;
                    }
                    let target = if part == Part::Roof { &mut rm } else { &mut wm };
                    target.new_group();
                    for [a, b, c] in bag3d::triangulate(&rings) {
                        if tri_area(&a, &b, &c) >= 0.02 * f * f {
                            target.tri(a, b, c);
                        }
                    }
                }
                let (roof_c, wall_c) = match style {
                    BagStyle::Nlcs => (None, None),
                    BagStyle::Maquette => (rgb((214, 214, 210)), rgb((238, 238, 234))),
                    _ => (rgb(if pitched { (142, 78, 62) } else { (104, 104, 108) }), rgb(wall_colour(o.year, &o.id))),
                };
                faces += rm.faces() + wm.faces();
                if rm.is_empty() && wm.is_empty() {
                    skipped += 1;
                    continue;
                }
                out.put(&roofs, rm.finish(&roofs.name, roof_c, Some(&d)));
                out.put(&walls, wm.finish(&walls.name, wall_c, Some(&d)));
            }
            Theme::Relief => {
                let before = relief_faces.len();
                for rings in o.surfaces.iter().filter_map(|(_, rings)| placed(rings)) {
                    relief_faces.extend(bag3d::triangulate(&rings));
                }
                if relief_faces.len() == before {
                    skipped += 1;
                    continue;
                }
                faces += relief_faces.len() - before;
            }
            _ => {
                let (layer, colour) = {
                    let Some(layer) = layer else {
                        skipped += 1;
                        continue;
                    };
                    (layer, rgb(natural_colour(collection, &props)))
                };
                let mut m = MeshBuilder::default();
                for rings in o.surfaces.iter().filter_map(|(_, rings)| placed(rings)) {
                    m.new_group();
                    for [a, b, c] in bag3d::triangulate(&rings) {
                        m.tri(a, b, c);
                    }
                }
                if m.is_empty() {
                    skipped += 1;
                    continue;
                }
                faces += m.faces();
                out.put(&layer, m.finish(&layer.name, colour, Some(&d)));
            }
        }
        *per_theme.entry(o.theme.label()).or_default() += 1;
    }
    if unit_used.get() {
        super::api::note_height_unit(&height_unit);
    }
    let done: usize = per_theme.values().sum();
    let told_of_the_ground = ground.as_ref().map(GroundOfObjects::told).unwrap_or_default();
    let left_out = ground.as_mut().map(|ground| std::mem::take(&mut ground.left_out)).unwrap_or_default();
    let nothing_drawn = crate::lang::tr_format!("CityGML: niets getekend.{told_of_the_ground}", "CityGML: nothing was drawn.{told_of_the_ground}");
    if done == 0 && left_out.is_empty() {
        return Err(crate::import::followed_by(crate::lang::tr_format!(
            "CityGML: geen van de {total} objecten ligt in het projectgebied ({crs}); verschuif de projectlocatie naar de data{}", "CityGML: none of the {total} objects lies in the project area ({crs}); move the project location to the data{}",
            if skipped > 0 { crate::lang::tr_format!(" ({skipped} zonder bruikbare geometrie)", " ({skipped} without usable geometry)") } else { String::new() }
        ), &way_out));
    }
    progress(crate::lang::tr("CityGML tekenen…", "Drawing the CityGML…").into());
    let json = path.to_string_lossy().to_ascii_lowercase().contains(".json");
    let kind = if json { "CityJSON" } else { "CityGML" };
    let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let relief_source = format!("{kind} {file}");
    let relief = match super::terrein::Tin::from_faces(&relief_faces) {
        Some(tin) if super::levering::Deliveries::read(&super::document(&["tin"], &[])?)?.holds(opt.nlcs.status, &relief_source, None, &tin) => None,
        Some(tin) => {
            use super::levering::{Origin, Placement};
            let placement = Placement::plan(&super::levering::Choice::Default, opt.nlcs.status, Origin::Model, &[(&tin, Default::default())])?;
            let name = format!("{} {file}", crate::lang::tr("Reliëf", "Relief"));
            let mut own = Out::default();
            let (spec, _, id) = super::terrein::draw_referenced(&ctx, &tin, &name, &relief_source, 0.0, &tin.reference, &placement.stamp(0), &mut own)?;
            if let Some(c) = rgb((128, 140, 104)) {
                for e in own.entities_mut().filter(|e| matches!(e, EntityType::Mesh(_))) {
                    e.common_mut().color = c;
                }
            }
            out.take(own);
            Some((placement, spec.name.chars().next().unwrap_or('B').to_string(), id))
        }
        None => None,
    };
    let delivery = crate::bridge::Delivery {
        service: crate::bridge::Service::File,
        area: Some(area),
        apart: |e| crate::object_data::value(e, super::terrein::TERRAIN_ID).is_some(),
        left_out,
        lies_at_no_height,
        ..crate::bridge::Delivery::placed(crate::gis::crs::Placement::current().position_of_a_file(given.is_some() || model.crs.is_some(), &crs, &site.crs))
    };
    let (refreshed, placed) = crate::bridge::credited(kind, ground.as_ref().map(|ground| ground.bron.attribution().to_owned()), || {
        let refreshed = out.refresh(kind, &crate::bridge::file_source(path), &delivery)?;
        let handles = &refreshed.drawn;
        let mut placed = None;
        if let Some((placement, status, id)) = &relief {
            let found = crate::bridge::entities(handles).unwrap_or_default();
            let mine: Vec<Handle> = handles
                .iter()
                .zip(&found)
                .filter(|(_, e)| matches!(e, Some(e @ EntityType::Mesh(_)) if crate::object_data::value(e, super::terrein::TERRAIN_ID) == Some(id.as_str())))
                .map(|(h, _)| *h)
                .collect();
            crate::bridge::index_add("tin", status, &mine, false);
            let replaced = placement.apply(kind, &mine)?;
            placed = Some(placement.report(replaced, &mine));
        }
        Ok((refreshed, placed))
    })?;
    super::api::note("objecten", done);
    super::api::note("buiten_gebied", outside);
    super::api::note("driehoeken", faces);
    super::api::note("crs", crs.clone());
    if done == 0 {
        return match refreshed.found_any() {
            true => Ok(refreshed.tell(nothing_drawn)),
            false => Err(nothing_drawn),
        };
    }
    let themes: Vec<String> = per_theme.iter().map(|(k, v)| format!("{v} {k}")).collect();
    let n = refreshed.in_drawing();
    Ok(refreshed.tell(crate::import::followed_by(crate::lang::tr_format!(
        "{} ({crs}): {done} objecten ({}) met {faces} driehoeken{}{} — {n} elementen.{told_of_the_ground}{}", "{} ({crs}): {done} objects ({}) with {faces} triangles{}{} — {n} entities.{told_of_the_ground}{}",
        if json { "CityJSON" } else { "CityGML" },
        themes.join(", "),
        if outside > 0 { crate::lang::tr_format!("; {outside} buiten het projectgebied", "; {outside} outside the project area") } else { String::new() },
        if skipped > 0 { crate::lang::tr_format!("; {skipped} overgeslagen", "; {skipped} skipped") } else { String::new() },
        placed.unwrap_or_default(),
    ), &way_out)))
}

pub fn see_through(pct: f64, all: bool) -> Result<String, String> {
    use ocs_plugin_api::host::codec::types::Transparency;
    let doc = crate::bridge::snapshot()?;
    let t = if pct <= 0.0 { Transparency::ByLayer } else { Transparency::from_percent(pct.min(95.0) / 100.0) };
    let mut changed = Vec::new();
    for e in doc.model_space_entities() {
        if !matches!(e, EntityType::Mesh(m) if m.vertices.len() >= 3 && !m.faces.is_empty()) {
            continue;
        }
        let l = e.common().layer.as_str();
        if l.contains("-KL-") || l.contains("-MO-") || (!all && l.contains("BEBOUWING")) {
            continue;
        }
        if e.common().transparency != t {
            let mut e = e.clone();
            e.common_mut().transparency = t;
            changed.push(e);
        }
    }
    let n = crate::bridge::update_entities(crate::lang::tr("Maaiveld doorzichtig", "Ground transparency"), changed)?;
    super::api::note("elementen", n);
    Ok(if pct <= 0.0 { crate::lang::tr_format!("Maaiveld weer dicht: {n} vlakken.", "Ground opaque again: {n} surfaces.") } else { crate::lang::tr_format!("Maaiveld {pct:.0} % doorzichtig: {n} vlakken{}; kabels, leidingen en sonderingen blijven dicht.", "Ground {pct:.0} % transparent: {n} surfaces{}; cables, pipes and CPTs stay opaque.", if all { crate::lang::tr(" (ook gebouwen)", " (also buildings)") } else { "" }) })
}

pub fn usual_klic_depth<'a>(themes: impl Iterator<Item = &'a str>) -> f64 {
    themes.map(usual_cover).reduce(f64::max).unwrap_or(ANY_OTHER_COVER)
}

const ANY_OTHER_COVER: f64 = 0.8;

fn usual_cover(thema: &str) -> f64 {
    match thema {
        "datatransport" => 0.6,
        "laagspanning" => 0.6,
        "middenspanning" => 0.8,
        "hoogspanning" | "landelijkHoogspanningsnet" => 1.2,
        "gasLageDruk" => 0.8,
        "gasHogeDruk" | "buisleidingGevaarlijkeInhoud" | "petrochemie" => 1.0,
        "water" => 1.0,
        "warmte" => 0.8,
        "rioolVrijverval" => 2.0,
        "rioolOnderOverOfOnderdruk" => 1.2,
        _ => ANY_OTHER_COVER,
    }
}

fn usual_klic_radius(thema: &str) -> f64 {
    match thema {
        "datatransport" | "laagspanning" => 0.03,
        "middenspanning" | "hoogspanning" | "landelijkHoogspanningsnet" => 0.05,
        "rioolVrijverval" => 0.2,
        "water" | "gasLageDruk" | "warmte" => 0.08,
        _ => 0.06,
    }
}

const SIDES: usize = 8;

fn ring(p: P3, t: P3, r: f64) -> Vec<P3> {
    let l = (t[0] * t[0] + t[1] * t[1] + t[2] * t[2]).sqrt().max(1e-9);
    let h = (t[0] * t[0] + t[1] * t[1]).sqrt();
    let n = if h > 1e-9 * l { [-t[1] / h, t[0] / h, 0.0] } else { [1.0, 0.0, 0.0] };
    let tu = [t[0] / l, t[1] / l, t[2] / l];
    let u = [tu[1] * n[2] - tu[2] * n[1], tu[2] * n[0] - tu[0] * n[2], tu[0] * n[1] - tu[1] * n[0]];
    (0..SIDES)
        .map(|k| {
            let w = std::f64::consts::TAU * k as f64 / SIDES as f64;
            let (c, s) = (w.cos() * r, w.sin() * r);
            [p[0] + n[0] * c + u[0] * s, p[1] + n[1] * c + u[1] * s, p[2] + n[2] * c + u[2] * s]
        })
        .collect()
}

fn tube(m: &mut MeshBuilder, line: &[P3], r: f64) {
    let mut prev: Option<Vec<P3>> = None;
    for i in 0..line.len() {
        let a = line[i.saturating_sub(1)];
        let b = line[(i + 1).min(line.len() - 1)];
        let ring = ring(line[i], [b[0] - a[0], b[1] - a[1], b[2] - a[2]], r);
        if let Some(q) = &prev {
            for k in 0..SIDES {
                let k2 = (k + 1) % SIDES;
                m.quad(q[k], q[k2], ring[k2], ring[k]);
            }
        }
        prev = Some(ring);
    }
}

fn column(m: &mut MeshBuilder, bottom: P3, top: P3, r: f64) {
    tube(m, &[bottom, top], r);
    let t = [top[0] - bottom[0], top[1] - bottom[1], top[2] - bottom[2]];
    let (base, lid) = (ring(bottom, t, r), ring(top, t, r));
    for k in 0..SIDES {
        let k2 = (k + 1) % SIDES;
        m.tri(bottom, base[k2], base[k]);
        m.tri(top, lid[k], lid[k2]);
    }
}

#[derive(Default)]
struct PathOnTheGround {
    lines: Vec<Vec<(XY, f64)>>,
    points: Vec<(XY, f64)>,
}

impl PathOnTheGround {
    fn drawn_before_records(&self, old: &EntityType, scale: f64, f: f64) -> Vec<(usize, EntityType)> {
        let data = crate::object_data::data(old);
        let read = |key: &str| data.get(key).map_or("", String::as_str);
        let number = |key: &str| read(key).replace(',', ".").parse::<f64>().ok().filter(|n| *n > 0.0);
        let (thema, kind) = (read("thema"), read("type"));
        let casing = crate::gis::imkl::is_container(kind);
        let stated = number("diameter").or_else(|| number("buisdiameter")).map(|mm| (mm / 2000.0).clamp(0.02, 1.5));
        let r = stated.unwrap_or_else(|| usual_klic_radius(thema)) * if casing { super::doorsnede::AROUND_THE_CABLE } else { 1.0 } * scale;
        let Some(depth) = number("diepte_m") else { return Vec::new() };
        let (red, green, blue) = if casing { (150, 150, 150) } else { nlcs::imkl_rgb(thema) };
        let colour = Some(Color::Rgb { r: red, g: green, b: blue });
        [1.0, 0.0].into_iter().flat_map(|measured| {
            let mut m = MeshBuilder::default();
            for line in &self.lines {
                let line: Vec<P3> = line.iter().map(|(p, ground)| [p[0], p[1], (ground * measured - depth - r) * f]).collect();
                tube(&mut m, &line, r * f);
            }
            for (p, ground) in &self.points {
                let ground = ground * measured;
                column(&mut m, [p[0], p[1], (ground - depth - 0.3) * f], [p[0], p[1], (ground - 0.05) * f], 0.25 * scale * f);
            }
            m.finish("", colour, None).into_iter().enumerate()
        }).collect()
    }
}

const NEARBY_M: f64 = 80.0;
const BELOW_AN_APPURTENANCE_M: f64 = 0.3;
const BETWEEN_TWO_TEXTS_MM: f64 = 80.0;
const NOT_IN_3D: &str = "niet_in_3d";
const NO_GROUND_KNOWN: &str = "binnen 80 m is geen maaiveldhoogte bekend";

fn raised_to(z: f64, mut text: EntityType) -> EntityType {
    if let EntityType::Text(text) = &mut text {
        text.insertion_point.z = z;
        text.alignment_point = Some(text.insertion_point);
    }
    text
}

enum Nearest {
    Ground(f64),
    NoneKnown,
    NotFetched,
}

#[derive(Default)]
struct NearestGround {
    none_within: std::collections::VecDeque<(XY, f64)>,
}

impl NearestGround {
    fn to(&mut self, bron: &mut super::Hoogtebron, p: XY, area: [f64; 4], f: f64) -> Nearest {
        const BETWEEN_RINGS_M: f64 = 1.0;
        let searched = self.none_within.iter().map(|(q, radius)| radius - (q[0] - p[0]).hypot(q[1] - p[1]) / f).fold(0.0, f64::max);
        let rings = (searched / BETWEEN_RINGS_M).floor().max(1.0) as usize..=(NEARBY_M / BETWEEN_RINGS_M) as usize;
        for ring in rings {
            let (away, spots) = (ring as f64 * BETWEEN_RINGS_M * f, (std::f64::consts::TAU * ring as f64).ceil() as usize);
            let (mut sum, mut known, mut not_fetched) = (0.0, 0usize, false);
            for spot in 0..spots {
                let turn = std::f64::consts::TAU * spot as f64 / spots as f64;
                let q = [p[0] + turn.cos() * away, p[1] + turn.sin() * away];
                if !crate::gis::vector::inside(q, area) {
                    continue;
                }
                match bron.height(q) {
                    Some(z) => (sum, known) = (sum + z, known + 1),
                    None => not_fetched |= bron.could_not_read_ground(q),
                }
            }
            if known > 0 {
                self.remember(p, (ring - 1) as f64 * BETWEEN_RINGS_M);
                return Nearest::Ground(sum / known as f64);
            }
            if not_fetched {
                return Nearest::NotFetched;
            }
        }
        self.remember(p, NEARBY_M);
        Nearest::NoneKnown
    }

    fn remember(&mut self, p: XY, none_within: f64) {
        const REMEMBERED: usize = 64;
        self.none_within.push_front((p, none_within));
        self.none_within.truncate(REMEMBERED);
    }
}

fn told_of_the_ground(nearby: usize) -> String {
    let mut told = String::new();
    if nearby > 0 {
        told.push_str(&crate::lang::tr_format!(" LET OP: maaiveld (deels) niet gemeten, bijvoorbeeld onder een gebouw; daar is een gemeten hoogte in de buurt gebruikt: {nearby}.", " NOTE: ground (partly) not measured, under a building for example; a measured height nearby is used there: {nearby}."));
    }
    told
}

fn hangs_from_nap(entity: &EntityType) -> bool {
    const ROUNDING_M: f64 = 1e-6;
    let (EntityType::Mesh(mesh), Some(target)) = (entity, crate::bridge::target()) else { return false };
    let depth = crate::object_data::value(entity, "diepte_m").and_then(|depth| depth.parse::<f64>().ok()).unwrap_or(0.0);
    let levels = [-depth, -depth - BELOW_AN_APPURTENANCE_M];
    mesh.vertices.iter().any(|v| levels.iter().any(|level| (v.z / target.unit_factor - level).abs() < ROUNDING_M))
}

struct Gap {
    from: usize,
    to: usize,
}

fn gaps(known: &[bool]) -> Vec<Gap> {
    let stands = |at: usize| known[at] && (at > 0 && known[at - 1] || known.get(at + 1) == Some(&true));
    let mut gaps: Vec<Gap> = Vec::new();
    for at in (0..known.len()).filter(|&at| !stands(at)) {
        match gaps.last_mut().filter(|gap| gap.to + 1 == at) {
            Some(gap) => gap.to = at,
            None => gaps.push(Gap { from: at, to: at }),
        }
    }
    gaps
}

impl Gap {
    fn length(&self, line: &[XY]) -> f64 {
        line[self.from.saturating_sub(1)..=(self.to + 1).min(line.len() - 1)].windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).sum()
    }

    fn told_at(&self, last: usize, both_ends_apart: bool) -> Vec<usize> {
        match (self.from > 0, self.to < last) {
            (true, true) if both_ends_apart => vec![self.from - 1, self.to + 1],
            (true, false) => vec![self.from - 1],
            (false, true) => vec![self.to + 1],
            _ => vec![(self.from + self.to) / 2],
        }
    }
}

pub fn klic3d(opt: &super::CivielOptions, file: &crate::klic_file::KlicFile, scale: f64, progress: &dyn Fn(String)) -> Result<String, String> {
    use crate::gis::{imkl, klic};
    let ctx = Ctx::new(opt)?;
    let site = ctx.site.clone().ok_or(crate::lang::tr("stel eerst de projectlocatie in (GIS → Locatie, of GIS_SITE)", "set the project location first (GIS → Location, or GIS_SITE)"))?;
    progress(crate::lang::tr("KLIC-levering lezen…", "Reading the KLIC delivery…").into());
    let lev = file.read()?;
    let mut bron = super::hoogtebron(&ctx)?;
    let to = rd_to_drawing(&ctx)?;
    let f = ctx.f;
    let area = site.drawing_rect(f);
    let mut out = Out::default();
    let (mut tubes, mut points, mut metres) = (0usize, 0usize, 0.0f64);
    let mut drawn = klic::Drawn::default();
    let mut widths = klic::Widths::default();
    let mut with_ground_nearby = 0usize;
    let text_height = opt.nlcs.paper(1.8, f);
    let mut nearest = NearestGround::default();
    let mut left_out: HashMap<ObjectKey, LeftOut> = HashMap::new();
    let mut per_theme: std::collections::BTreeMap<String, usize> = Default::default();
    let total = lev.features.len();
    let klic_unrecorded::Standing { entities, told: told_of_the_search } = klic_unrecorded::standing(klic_unrecorded::IN_MODEL, &lev, &klic_unrecorded::ids(&lev))?;
    let mut standing: std::collections::HashMap<String, Vec<EntityType>> = Default::default();
    for old in entities {
        standing.entry(klic_unrecorded::id(&old).unwrap_or_default().to_owned()).or_default().push(old);
    }
    let mut drawn_then: std::collections::HashMap<String, Vec<(usize, EntityType)>> = Default::default();
    for (i, feat) in lev.features.iter().enumerate() {
        if i % 200 == 0 {
            progress(format!("KLIC in 3D: {}/{total}…", i + 1));
        }
        let thema = klic::thema(feat);
        if thema == imkl::REQUEST_AREA_THEME {
            continue;
        }
        let kind = klic::kind(feat);
        let Some(obj) = klic::object(feat) else { continue };
        let position = klic::Position::of(feat);
        let depth = usual_klic_depth(klic::themes(feat));
        let casing = imkl::is_container(kind);
        let width = klic::Widths::stated(feat);
        let r = width.map_or_else(|| usual_klic_radius(thema) * if casing { super::doorsnede::AROUND_THE_CABLE } else { 1.0 }, |d| d / 2.0) * scale;
        let layer = nlcs::layer(obj, opt.nlcs.status, &opt.nlcs.discipline, Element::G);
        let (cr, cg, cb) = nlcs::imkl_rgb(thema);
        let colour = Some(if casing { Color::Rgb { r: 150, g: 150, b: 150 } } else { Color::Rgb { r: cr, g: cg, b: cb } });
        let mut pairs: Vec<(String, String)> = vec![("bron".into(), "KLIC 3D".into()), ("meldnummer".into(), lev.meldnummer.clone())];
        pairs.extend(klic::attributes(feat));
        let of_the_object = pairs.clone();
        if position == klic::Position::Underground {
            pairs.push(("diepte_m".into(), format!("{depth:.2}")));
        }
        let level = match position {
            klic::Position::OnTheGround => "op het maaiveld, volgens de levering",
            klic::Position::AboveTheGround => "boven de grond, volgens de levering; hoogte onbekend, getekend op het maaiveld",
            klic::Position::Underground if klic::themes(feat).count() > 1 => "aangenomen (gebruikelijke dekking, de diepste van de thema's)",
            klic::Position::Underground => "aangenomen (gebruikelijke dekking)",
        };
        let unused = if position == klic::Position::Underground && klic::depths_of_its_own(feat) > 0 { "; de levering geeft een eigen diepte die nog niet is gebruikt" } else { "" };
        pairs.push(("diepte_bron".into(), format!("{level}{unused}")));
        if !feat.lines.is_empty() {
            pairs.push(("dikte_bron".into(), if width.is_some() { "diameter uit de levering" } else { "aangenomen (gebruikelijke dikte)" }.into()));
        }
        let mut m = MeshBuilder::default();
        let (mut nearby, mut not_fetched) = (false, false);
        let (mut metres_here, mut metres_missing, mut points_here) = (0.0f64, 0.0f64, 0usize);
        let mut told_here: Vec<(P3, f64)> = Vec::new();
        let mut path = PathOnTheGround::default();
        let mut ground_at = |p: XY| {
            let measured = smooth_ground(&mut bron, p, f);
            not_fetched |= measured.is_none() && bron.could_not_read_ground(p);
            if not_fetched {
                return (None, 0.0);
            }
            let ground = measured.or_else(|| match nearest.to(&mut bron, p, area, f) {
                Nearest::Ground(z) => Some(z),
                Nearest::NoneKnown => None,
                Nearest::NotFetched => {
                    not_fetched = true;
                    None
                }
            });
            nearby |= measured.is_none() && ground.is_some();
            (ground, measured.unwrap_or(0.0))
        };
        for (line, _) in &feat.lines {
            let pts: Vec<XY> = line.iter().filter_map(|p| to(*p)).collect();
            for part in crate::gis::vector::clip_line(&pts, area) {
                if part.len() < 2 {
                    continue;
                }
                let dense = densify(&part, 1.0 * f, false);
                let ground: Vec<(Option<f64>, f64)> = dense.iter().map(|p| ground_at(*p)).collect();
                let line3: Vec<P3> = dense.iter().zip(&ground).map(|(p, (ground, _))| [p[0], p[1], ground.map_or(0.0, |ground| (ground + if position == klic::Position::Underground { -depth - r } else { r }) * f)]).collect();
                let gaps = gaps(&ground.iter().map(|(ground, _)| ground.is_some()).collect::<Vec<_>>());
                let last = dense.len() - 1;
                let mut from = 0;
                for gap in &gaps {
                    tube(&mut m, &line3[from..gap.from], r * f);
                    from = gap.to + 1;
                    let missing = gap.length(&dense);
                    metres_missing += missing / f;
                    for at in gap.told_at(last, missing > opt.nlcs.paper(BETWEEN_TWO_TEXTS_MM, f)) {
                        let (a, b) = (dense[at.saturating_sub(1)], dense[(at + 1).min(last)]);
                        told_here.push((line3[at], (b[1] - a[1]).atan2(b[0] - a[0])));
                    }
                }
                tube(&mut m, &line3[from..], r * f);
                metres_here += dense.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).sum::<f64>() / f - gaps.iter().map(|gap| gap.length(&dense)).sum::<f64>() / f;
                path.lines.push(dense.into_iter().zip(ground.into_iter().map(|(_, measured)| measured)).collect());
            }
        }
        for p in feat.points.iter().filter_map(|p| to(*p)).filter(|p| crate::gis::vector::inside(*p, area)) {
            let (ground, measured) = ground_at(p);
            path.points.push((p, measured));
            let Some(g) = ground else {
                told_here.push(([p[0], p[1], 0.0], 0.0));
                continue;
            };
            let (bottom, top) = if position == klic::Position::Underground { (g - depth - BELOW_AN_APPURTENANCE_M, g - 0.05) } else { (g, g + 0.5) };
            column(&mut m, [p[0], p[1], bottom * f], [p[0], p[1], top * f], 0.25 * scale * f);
            points_here += 1;
        }
        if m.is_empty() && told_here.is_empty() && !not_fetched {
            continue;
        }
        if !told_here.is_empty() {
            pairs.push((NOT_IN_3D.into(), if metres_missing > 0.0 { format!("{metres_missing:.0} m, {NO_GROUND_KNOWN}") } else { NO_GROUND_KNOWN.into() }));
        }
        let d = record(&pairs.iter().map(|(k, v)| (k.as_str(), v.clone())).collect::<Vec<_>>());
        if not_fetched {
            drawn.without_heights(feat);
            if let Some((kind, id)) = crate::bridge::object_key(&d) {
                left_out.extend([kind, Some(NOT_IN_3D.to_owned())].map(|kind| ((kind, id.clone()), LeftOut::HeightsNotFetched)));
            }
            continue;
        }
        if let Some((id, old)) = klic::attr(feat, "gmlId").and_then(|id| standing.get_key_value(id)) {
            drawn_then.entry(id.clone()).or_insert_with(|| old.iter().flat_map(|old| path.drawn_before_records(old, scale, f)).collect());
        }
        if !told_here.is_empty() {
            drawn.without_ground(feat, metres_missing, !m.is_empty());
            let layer = nlcs::layer(obj, opt.nlcs.status, &opt.nlcs.discipline, Element::T);
            let says = crate::lang::tr_format!("Niet in 3D, geen maaiveldhoogte bekend: {}", "Not in 3D, no ground height known: {}", klic::label(feat));
            let of_the_text = record(&of_the_object.iter().map(|(key, value)| (key.as_str(), value.clone())).chain([("objecttype", NOT_IN_3D.to_owned()), (NOT_IN_3D, NO_GROUND_KNOWN.to_owned())]).collect::<Vec<_>>());
            out.put(&layer, told_here.iter().map(|(at, angle)| {
                let (angle, beside) = (crate::emit::readable(*angle), text_height * 0.9);
                let spot = [at[0] - angle.sin() * beside, at[1] + angle.cos() * beside];
                raised_to(at[2], crate::emit::text(spot, &says, text_height, angle, &layer.name, Some(&of_the_text)))
            }));
        }
        if m.is_empty() {
            left_out.extend(crate::bridge::object_key(&d).map(|key| (key, LeftOut::NoGroundKnown)));
            continue;
        }
        metres += metres_here;
        points += points_here;
        if !feat.lines.is_empty() {
            tubes += 1;
            widths.add(feat);
        }
        drawn.add(feat);
        with_ground_nearby += nearby as usize;
        *per_theme.entry(thema.to_string()).or_default() += 1;
        out.put(&layer, m.finish(&layer.name, colour, Some(&d)));
    }
    let told_of_the_failure = drawn.told_without_heights(&bron.error().unwrap_or_default());
    let told_without_ground = drawn.told_without_ground();
    if out.is_empty() && !told_of_the_failure.is_empty() {
        return Err(crate::lang::tr_format!("KLIC {} in 3D: niets getekend.{told_of_the_failure}", "KLIC {} in 3D: nothing was drawn.{told_of_the_failure}", lev.meldnummer));
    }
    if out.is_empty() {
        return Err(crate::lang::tr_format!("KLIC {}: geen kabels of leidingen in het projectgebied.{}", "KLIC {}: no cables or pipes in the project area.{}", lev.meldnummer, lev.lies_elsewhere(&site)?));
    }
    progress(crate::lang::tr("KLIC in 3D tekenen…", "Drawing the KLIC in 3D…").into());
    let label = format!("{} in 3D", lev.import_label());
    let unrecorded = klic_unrecorded::in_model(standing.into_values().flatten().collect(), &drawn_then, out.entities(), f);
    klic_unrecorded::refuse_to_draw_twice(&label, &unrecorded, out.entities())?;
    let delivery = Delivery {
        service: Service::Named(label.clone()),
        asked: vec![EVERYTHING.into()],
        once_named: lev.once_labelled().map(|label| format!("{label} in 3D")),
        only_labelled: Some("KLIC 3D".into()),
        complete: lev.contents.is_complete(),
        area: Some(area),
        clipped: true,
        unrecorded,
        on_its_earlier_layer: klic_unrecorded::on_its_earlier_layer,
        left_out,
        lies_at_no_height: hangs_from_nap,
        ..Delivery::placed(ctx.position("EPSG:28992"))
    };
    let refreshed = out.refresh_credited(&label, "KLIC", [format!("KLIC-levering {} (Kadaster)", lev.meldnummer), bron.attribution().to_owned()], &delivery)?;
    crate::klic_file::remember(&lev);
    let n = refreshed.in_drawing();
    super::api::note("leidingen", tubes);
    super::api::note("appurtenances", points);
    super::api::note("meter", metres.round());
    super::api::note("diepte_uit_levering", 0);
    super::api::note("diameter_uit_levering", widths.from_the_delivery);
    super::api::note("getekend", drawn.total());
    super::api::note("objecten_in_levering", lev.with_a_place());
    let themes: Vec<String> = per_theme.iter().map(|(k, v)| format!("{v}× {}", klic::theme_label(k))).collect();
    Ok(refreshed.tell(crate::lang::tr_format!(
        "KLIC {} in 3D: {} van de {} objecten getekend: {tubes} kabels/leidingen ({:.0} m) en {points} appurtenances ({}). Gelezen uit {}. Diepte AANGENOMEN: de gebruikelijke dekking per thema, bij meer thema's de diepste.{told_without_ground}{told_of_the_failure}{}{}{} — {n} elementen.{told_of_the_search}", "KLIC {} in 3D: {} of the {} objects drawn: {tubes} cables/pipes ({:.0} m) and {points} appurtenances ({}). Read from {}. Depth ASSUMED: the usual cover per theme, the deepest where there are several.{told_without_ground}{told_of_the_failure}{}{}{} — {n} entities.{told_of_the_search}",
        lev.meldnummer,
        drawn.total(),
        lev.with_a_place(),
        metres,
        themes.join(", "),
        lev.source.file_name().unwrap_or_default().to_string_lossy(),
        widths.told(),
        told_of_the_ground(with_ground_nearby),
        lev.told(&drawn, klic::View::Model),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mesh_of(m: MeshBuilder) -> Box<Mesh> {
        match m.finish("TEST", None, None).into_iter().next() {
            Some(EntityType::Mesh(mesh)) => mesh.into(),
            _ => panic!("no mesh"),
        }
    }

    #[test]
    fn a_vertical_column_has_faces_and_a_footprint() {
        let mut m = MeshBuilder::default();
        column(&mut m, [10.0, 20.0, -1.0], [10.0, 20.0, 0.5], 0.25);
        let mesh = mesh_of(m);
        assert_eq!(mesh.faces.len(), 24);
        let xs: Vec<f64> = mesh.vertices.iter().map(|v| v.x).collect();
        let ys: Vec<f64> = mesh.vertices.iter().map(|v| v.y).collect();
        let span = |v: &[f64]| v.iter().cloned().fold(f64::MIN, f64::max) - v.iter().cloned().fold(f64::MAX, f64::min);
        assert!((span(&xs) - 0.5).abs() < 1e-9 && span(&ys) > 0.45, "footprint {} × {}", span(&xs), span(&ys));
        assert!(mesh.faces.iter().all(|f| {
            let mut v = f.vertices.clone();
            v.sort();
            v.dedup();
            v.len() == f.vertices.len()
        }));
    }

    #[test]
    fn a_horizontal_tube_is_unchanged() {
        let mut m = MeshBuilder::default();
        tube(&mut m, &[[0.0, 0.0, -1.0], [10.0, 0.0, -1.0], [20.0, 5.0, -1.2]], 0.1);
        let mesh = mesh_of(m);
        assert_eq!(mesh.faces.len(), 16);
        assert!(mesh.vertices.iter().filter(|v| v.x.abs() < 1e-9).count() == 8);
    }

    #[test]
    fn coinciding_corners_leave_no_degenerate_faces() {
        let mut m = MeshBuilder::default();
        let (a, b, c) = ([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0]);
        m.quad(a, a, b, c);
        m.quad(a, b, c, a);
        m.quad(a, a, b, b);
        m.quad(a, a, a, a);
        let mesh = mesh_of(m);
        assert_eq!(mesh.faces.len(), 2);
        assert!(mesh.faces.iter().all(|f| f.vertices.len() == 3));
    }

    #[test]
    fn building_styles() {
        assert_eq!(BagStyle::parse("Mooi"), Some(BagStyle::Mooi));
        assert_eq!(BagStyle::parse("maquette"), Some(BagStyle::Maquette));
        assert_eq!(BagStyle::parse("iets"), None);
        let (old, new) = (wall_colour(Some(1700), "a"), wall_colour(Some(2015), "a"));
        assert!(old.0 > old.2 + 50 && new.0 > 200 && new.2 > 200, "{old:?} {new:?}");
        assert_eq!(wall_colour(Some(1700), "NL.IMBAG.Pand.1"), wall_colour(Some(1700), "NL.IMBAG.Pand.1"));
    }

    #[test]
    fn windows_per_storey() {
        let ring = vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 0.0, 9.0], [0.0, 0.0, 9.0]];
        let mut mb = MeshBuilder::default();
        let p3 = |p: &[f64; 3]| Some(*p);
        let n = windows(&ring, [0.0, -1.0], 0.0, 9.0, &mut mb, &p3);
        assert_eq!(n, 12, "{n}");
        let gable = vec![[0.0, 0.0, 0.0], [8.0, 0.0, 0.0], [8.0, 0.0, 3.0], [4.0, 0.0, 7.0], [0.0, 0.0, 3.0]];
        let mut mb = MeshBuilder::default();
        let n = windows(&gable, [0.0, -1.0], 0.0, 3.0, &mut mb, &p3);
        assert!(n <= 3, "{n}");
    }

    #[test]
    fn polygons_holes_and_draping() {
        let outer = vec![[0.0, 0.0], [20.0, 0.0], [20.0, 20.0], [0.0, 20.0]];
        let hole = vec![[5.0, 5.0], [5.0, 10.0], [10.0, 10.0], [10.0, 5.0]];
        let other = vec![[30.0, 0.0], [40.0, 0.0], [40.0, 10.0]];
        let p = polygons(&[hole.clone(), outer.clone(), other.clone()]);
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].1.len(), 1, "the small square is the big one's hole");
        let tris = draped_triangles(&p[0].0, &p[0].1, 3.0);
        let area: f64 = tris.iter().map(|t| ((t[1][0] - t[0][0]) * (t[2][1] - t[0][1]) - (t[2][0] - t[0][0]) * (t[1][1] - t[0][1])).abs() / 2.0).sum();
        assert!((area - 375.0).abs() < 1.0, "{area}");
        assert!(tris.len() > 20, "inner points make it follow the ground");
        assert_eq!(shape_of("waterdeel"), Shape::Level);
        assert_eq!(shape_of("pand"), Shape::Extruded);
    }

    #[test]
    fn rings_are_clipped_to_the_area() {
        let r = vec![[-10.0, -10.0], [10.0, -10.0], [10.0, 10.0], [-10.0, 10.0]];
        let c = clip_ring(&r, [0.0, 0.0, 20.0, 20.0]);
        assert!((ring_area(&c).abs() - 100.0).abs() < 1e-9, "{c:?}");
        assert!(clip_ring(&r, [50.0, 50.0, 60.0, 60.0]).is_empty());
        assert_eq!(clip_ring(&r, [-100.0, -100.0, 100.0, 100.0]).len(), 4);
    }

    #[test]
    fn meshes_share_corners_and_split() {
        let mut m = MeshBuilder::default();
        m.quad([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]);
        m.tri([1.0, 0.0, 0.0], [2.0, 0.0, 0.0], [1.0, 1.0, 0.0]);
        let e = m.finish("L", None, None);
        assert_eq!(e.len(), 1);
        let EntityType::Mesh(pm) = &e[0] else { panic!() };
        assert_eq!((pm.vertices.len(), pm.faces.len()), (5, 2));
        assert_eq!(pm.faces[1].vertices[0], 1, "shared corner");
        let mut big = MeshBuilder::default();
        for i in 0..40_000 {
            let x = i as f64;
            big.tri([x, 0.0, 0.0], [x, 1.0, 0.0], [x + 0.5, 2.0, 0.0]);
        }
        let parts = big.finish("L", None, None);
        assert!(parts.len() >= 2);
        assert!(parts.iter().all(|e| matches!(e, EntityType::Mesh(m) if m.vertices.len() <= MAX_VERTS)));
        let mut z = vec![1.0, f32::NAN, 3.0, f32::NAN];
        fill_gaps(&mut z, 2, 2);
        assert!(z.iter().all(|v| v.is_finite()));
        assert_eq!(z, vec![1.0, 0.5, 3.0, 0.5], "the lowest neighbour, half a metre down");
        assert_eq!(quantize([255, 0, 128]), (255, 0, 153));
    }
}
