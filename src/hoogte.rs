use std::sync::{Mutex, OnceLock};

use ocs_plugin_api::host::codec::{EntityType, Handle, Line, Vector3};
use ocs_plugin_api::host::ExtendedDataRecord;

use crate::beside::{self, Sheet, Shows};
use crate::basisdata::{rd_bbox, NlcsOptions};
use crate::bridge;
use crate::civiel::api::with_notes;
use crate::emit;
use crate::gis::crs::{self, XY};
use crate::gis::ground_claim::GroundClaim;
use crate::gis::pointcloud;
use crate::gis::site::Site;
use crate::gis::terrain::{self, Model, Source, Station};
use crate::gis::vector;
use crate::lang::{self, tr, tr_format, DecimalMark};
use crate::nlcs::{self, Element, LayerSpec};
use crate::things::ground::GroundLine;
use crate::things::views::make_way::{hold_as_a_group, tie_together};
use crate::things::views::GUESSED;

#[derive(Clone, Debug)]
pub struct AhnOptions {
    pub nlcs: NlcsOptions,
    pub model: Model,
    pub spot_spacing: f64,
    pub interval: f64,
    pub major_every: u32,
    pub contour_cell: f64,
    pub smooth: bool,
    pub step: f64,
    pub exaggeration: Option<f64>,
    pub surface: bool,
    pub cloud: pointcloud::Options,
}

impl Default for AhnOptions {
    fn default() -> Self {
        Self {
            nlcs: NlcsOptions::default(),
            model: Model::Ground,
            spot_spacing: 10.0,
            interval: 0.25,
            major_every: 4,
            contour_cell: 1.0,
            smooth: true,
            step: 1.0,
            exaggeration: None,
            surface: false,
            cloud: pointcloud::Options::default(),
        }
    }
}

pub fn settings() -> AhnOptions {
    store().lock().unwrap().clone()
}

pub fn set_settings(o: AhnOptions) {
    *store().lock().unwrap() = o;
}

fn store() -> &'static Mutex<AhnOptions> {
    static S: OnceLock<Mutex<AhnOptions>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(AhnOptions::default()))
}

pub fn nap(z: f64, decimals: usize) -> String {
    format!("{:+.*}", decimals, z).with_decimal_mark()
}

fn layer(group: &str, name: &str, opt: &NlcsOptions, el: Element) -> Result<LayerSpec, String> {
    let obj = nlcs::object_by_name(group, name).ok_or_else(|| crate::lang::tr_format!("NLCS-object {group} {name} ontbreekt", "NLCS object {group} {name} is missing"))?;
    Ok(nlcs::layer(obj, opt.status, &opt.discipline, el))
}

fn record(pairs: &[(&str, String)]) -> ExtendedDataRecord {
    bridge::object_data(pairs.iter().map(|(k, v)| (*k, v.clone())))
}

fn heights_record(src: &Source, pairs: &[(&str, String)]) -> ExtendedDataRecord {
    let key = if pairs.iter().any(|(k, _)| *k == "bron") { "hoogtemodel" } else { "height_model" };
    let model = src.claim().caveat().map(|_| (key, src.model_said()));
    record(&pairs.iter().cloned().chain(model).collect::<Vec<_>>())
}

fn spot_layer(src: &Source, opt: &NlcsOptions, el: Element) -> Result<LayerSpec, String> {
    let spec = layer("OG", "HOOGTEPUNT", opt, el)?;
    if src.claim() != GroundClaim::MoreThanGround {
        return Ok(spec);
    }
    let name = if el == Element::T { "GIS-OPPERVLAKHOOGTE-TEKST" } else { "GIS-OPPERVLAKHOOGTE" };
    Ok(LayerSpec { name: name.into(), object_id: 0, ..spec })
}

fn at_z(mut e: EntityType, z: f64) -> EntityType {
    match &mut e {
        EntityType::Text(t) => {
            t.insertion_point.z = z;
            if let Some(a) = t.alignment_point.as_mut() {
                a.z = z;
            }
        }
        EntityType::Circle(c) => c.center.z = z,
        EntityType::LwPolyline(l) => l.elevation = z,
        _ => {}
    }
    e
}

fn ensure_layer(spec: &LayerSpec) {
    if spec.object_id == 0 {
        bridge::ensure_styled_layer(spec);
    } else {
        bridge::ensure_nlcs_layer(spec);
    }
}

struct Out {
    layers: Vec<(LayerSpec, Vec<EntityType>)>,
}

impl Out {
    fn new() -> Self {
        Self { layers: Vec::new() }
    }
    fn put(&mut self, spec: &LayerSpec, e: Vec<EntityType>) {
        match self.layers.iter_mut().find(|(s, _)| s.name == spec.name) {
            Some((_, v)) => v.extend(e),
            None => self.layers.push((spec.clone(), e)),
        }
    }
    fn put_first(&mut self, spec: &LayerSpec, e: impl IntoIterator<Item = EntityType>) {
        self.layers.insert(0, (spec.clone(), e.into_iter().collect()));
    }
    fn refresh(self, label: &str, group: &str, credit: &str, asked: String, only_labelled: Option<String>, o: &NlcsOptions, area: vector::Rect, position: crs::Position) -> Result<bridge::Refreshed, bridge::ImportError> {
        bridge::credited(label, [credit.to_owned()], || {
            let mut all = Vec::new();
            for (spec, e) in self.layers {
                ensure_layer(&spec);
                all.extend(e);
            }
            bridge::refresh_import(label, group, all, &bridge::Delivery { asked: vec![asked], only_labelled, labels: o.labels, area: Some(area), clipped: o.clip, ..bridge::Delivery::placed(position) })
        })
        .map_err(|message| bridge::ImportError { message, left_output: true })
    }
    fn clear_of_the_others(&mut self) -> Result<bool, String> {
        let drawn: Vec<EntityType> = self.layers.iter().flat_map(|(_, drawn)| drawn).cloned().collect();
        let aside = beside::clear_of_the_others(&[], &drawn)?;
        if let Some(by) = aside {
            self.layers.iter_mut().for_each(|(_, drawn)| *drawn = beside::moved(std::mem::take(drawn), by));
        }
        Ok(aside.is_some())
    }
    fn as_a_profile(&mut self) -> usize {
        let of_the_profile = record(&[("rol", "profiel".into())]);
        let drawn: Vec<&mut EntityType> = self.layers.iter_mut().flat_map(|(_, drawn)| drawn).collect();
        let count = drawn.len();
        drawn.into_iter().for_each(|e| e.common_mut().extended_data.upsert_record(of_the_profile.clone()));
        tie_together(self.layers.iter_mut().flat_map(|(_, drawn)| drawn), tr("lengteprofiel", "longitudinal profile"));
        count
    }
    fn write(self, label: &str, credit: &str) -> Result<Vec<Handle>, bridge::ImportError> {
        bridge::credited(label, [credit.to_owned()], || {
            let mut all = Vec::new();
            for (spec, e) in self.layers {
                ensure_layer(&spec);
                all.extend(e);
            }
            let handles = bridge::add_entities_handles(label, all.clone())?;
            hold_as_a_group(&all, &handles)?;
            Ok(handles)
        })
        .map_err(|message| bridge::ImportError { message, left_output: true })
    }
}

fn rd_to_drawing(site: &Site, f: f64) -> Result<impl Fn(XY) -> Option<XY>, String> {
    grid_to_drawing(site, "EPSG:28992", f)
}

fn grid_to_drawing(site: &Site, grid_crs: &str, f: f64) -> Result<impl Fn(XY) -> Option<XY>, String> {
    let t = vector::data_to_site(site, grid_crs, &[])?;
    let s = site.clone();
    Ok(move |p: XY| t(p).map(|q| s.to_drawing(q, f)))
}

fn drawing_to_grid(site: &Site, grid_crs: &str, f: f64, p: XY) -> Result<XY, String> {
    let q = site.from_drawing(p, f);
    if site.crs == grid_crs {
        Ok(q)
    } else {
        crs::transform(&site.crs, grid_crs, q)
    }
}

fn height_text(z: f64, decimals: usize, src: &Source) -> String {
    if src.in_nap() || lang::current() == lang::Lang::Nl {
        nap(z, decimals)
    } else {
        format!("{:+.*}", decimals, z)
    }
}

pub(crate) fn target_factor() -> Result<f64, String> {
    bridge::target().map(|t| t.unit_factor).ok_or_else(|| crate::lang::tr("geen tekening actief — klik in Open CAD Studio op een knop van het GIS-tabblad", "no active drawing — click a button of the GIS tab in Open CAD Studio").into())
}

fn between_cells(grid: &terrain::Grid, b: [f64; 4], step: f64) -> Vec<[f64; 3]> {
    let steps = |from: f64, to: f64| ((from / step).ceil() as i64..=(to / step).floor() as i64).map(move |i| i as f64 * step);
    steps(b[1], b[3]).flat_map(|y| steps(b[0], b[2]).filter_map(move |x| grid.sample(x, y).map(|z| [x, y, z]))).collect()
}

pub fn spot_heights(site: &Site, opt: &AhnOptions, progress: &dyn Fn(String)) -> Result<String, bridge::ImportError> {
    let f = target_factor()?;
    let src = Source::for_site(site, opt.model)?;
    let b = src.bbox(site)?;
    let step = opt.spot_spacing.max(1.0);
    let (spots, crs, detail, gaps) = if crate::settings::things() {
        let (reading, detail) = src.reading(site, site.bbox(), Some(step))?;
        progress(detail.says());
        let crs = src.ground_crs();
        let cells = src.own_cells(site, site.bbox(), reading, None, progress)?;
        let within = if crs == site.crs { site.bbox() } else { crate::gis::site::envelope(site.bbox(), &crate::gis::crs::Transformer::new(&site.crs, &crs)?)? };
        let gaps = cells.coarser.clone().into_iter().chain(cells.gaps_within(within)).map(|note| format!(" {}", note.says())).collect();
        (cells.heights, crs, Some(detail), gaps)
    } else {
        let grid = src.fetch(b, src.native_cell(), progress)?;
        (between_cells(&grid, b, step), src.crs.clone(), None, src.gaps_said(&grid))
    };
    let step = detail.map_or(step, |d| d.used);
    let to = grid_to_drawing(site, &crs, f)?;
    let o = &opt.nlcs;
    let k = o.scale / 1000.0 * f;
    let (s_spec, t_spec) = (spot_layer(&src, o, Element::S)?, spot_layer(&src, o, Element::T)?);
    let rect = site.drawing_rect(f);
    let mut out = Out::new();
    let mut n = 0;
    for [x, y, z] in spots {
        if let Some(p) = to([x, y]) {
            if vector::inside(p, rect) {
                let d = if src.on_rd() {
                    heights_record(&src, &[("bron", src.label()), ("hoogte_nap", format!("{z:.3}")), ("x_rd", format!("{x:.2}")), ("y_rd", format!("{y:.2}"))])
                } else {
                    heights_record(&src, &[("source", src.label()), ("height_m", format!("{z:.3}")), ("datum", src.datum()), ("x", format!("{x:.2}")), ("y", format!("{y:.2}")), ("crs", crs.clone())])
                };
                let zz = z * f;
                let arm = 0.8 * k;
                let mut cross = Vec::new();
                for (a, c) in [([p[0] - arm, p[1]], [p[0] + arm, p[1]]), ([p[0], p[1] - arm], [p[0], p[1] + arm])] {
                    let mut l = EntityType::Line(Line::from_points(Vector3::new(a[0], a[1], zz), Vector3::new(c[0], c[1], zz)));
                    let cm = l.common_mut();
                    cm.layer = s_spec.name.clone();
                    cm.extended_data.add_record(d.clone());
                    cross.push(l);
                }
                out.put(&s_spec, cross);
                if o.labels {
                    let mut t = emit::text([p[0] + 1.2 * k, p[1] + 1.2 * k], &height_text(z, 2, &src), 1.8 * k, 0.0, &t_spec.name, Some(&d));
                    if let EntityType::Text(tx) = &mut t {
                        tx.horizontal_alignment = ocs_plugin_api::host::codec::entities::TextHorizontalAlignment::Left;
                    }
                    out.put(&t_spec, vec![at_z(t, zz)]);
                }
                n += 1;
            }
        }
    }
    if n == 0 {
        return Err(format!("{} {}", src.label(), tr("heeft geen hoogtes in het importgebied", "has no heights in the import area")).into());
    }
    let written = out.refresh(tr("Hoogtepunten", "Spot heights"), src.short(), src.attribution(), format!("hoogtepunten {step}"), Some(src.label()), o, rect, src.position(site))?;
    let coarser = detail.filter(|d| d.needs_a_word()).map(|d| format!(" {}", d.says())).unwrap_or_default();
    Ok(with_notes(written.tell(format!("{n} {} ({} m {}, {}, {}) — {} {} {}.{coarser}{gaps}", tr("hoogtepunten", "spot heights"), step, tr("raster", "grid"), src.label(), src.model_said(), written.in_drawing(), tr("elementen op", "entities on"), s_spec.name))))
}

pub fn contour_lines(site: &Site, opt: &AhnOptions, progress: &dyn Fn(String)) -> Result<String, bridge::ImportError> {
    let f = target_factor()?;
    let src = Source::for_site(site, Model::Ground)?;
    let b = src.bbox(site)?;
    let mut grid = src.fetch(b, opt.contour_cell, progress)?;
    if opt.smooth {
        grid = grid.smoothed();
    }
    let range = grid.range().ok_or_else(|| format!("{} {}", src.label(), tr("heeft geen hoogtes in het importgebied", "has no heights in the import area")))?;
    progress(tr("Hoogtelijnen berekenen…", "Tracing contour lines…").into());
    let interval = if src.fine() { opt.interval.max(0.05) } else { opt.interval.max(1.0) };
    let levels = terrain::levels(range, interval);
    let min_length = (8.0 * grid.cell).max(10.0);
    let lines = terrain::contours(&grid, &levels, min_length);
    let to = grid_to_drawing(site, &src.crs, f)?;
    let o = &opt.nlcs;
    let k = o.scale / 1000.0 * f;
    let minor = layer("OG", "HOOGTELIJN_MINOR", o, Element::G)?;
    let major = layer("OG", "HOOGTELIJN_MAJOR", o, Element::G)?;
    let major_t = layer("OG", "HOOGTELIJN_MAJOR", o, Element::T)?;
    let major_step = interval * opt.major_every.max(1) as f64;
    let is_major = |l: f64| ((l / major_step).round() * major_step - l).abs() < interval * 0.01;
    let rect = site.drawing_rect(f);
    let mut out = Out::new();
    let mut count = 0;
    for (level, polys) in &lines {
        let big = is_major(*level);
        let spec = if big { &major } else { &minor };
        let d = if src.in_nap() {
            heights_record(&src, &[("bron", src.label()), ("hoogte_nap", format!("{level:.3}")), ("interval", format!("{interval}"))])
        } else {
            heights_record(&src, &[("source", src.label()), ("height_m", format!("{level:.3}")), ("datum", src.datum()), ("interval", format!("{interval}"))])
        };
        for (pts, closed) in polys {
            let dpts: Vec<XY> = pts.iter().filter_map(|p| to(*p)).collect();
            let pieces: Vec<(Vec<XY>, bool)> = if !o.clip {
                vec![(dpts, *closed)]
            } else if *closed && dpts.iter().all(|p| vector::inside(*p, rect)) {
                vec![(dpts, true)]
            } else {
                let mut open = dpts.clone();
                if *closed {
                    if let Some(first) = open.first().copied() {
                        open.push(first);
                    }
                }
                vector::clip_line(&open, rect).into_iter().map(|l| (l, false)).collect()
            };
            for (piece, c) in pieces {
                if piece.len() < 2 {
                    continue;
                }
                let ents: Vec<EntityType> = emit::polylines(&[(piece.clone(), c)], &spec.name, k, Some(&d)).into_iter().map(|e| at_z(e, level * f)).collect();
                out.put(spec, ents);
                count += 1;
                let len: f64 = piece.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).sum();
                if big && o.labels && len > 40.0 * k {
                    if let Some((at, angle)) = emit::label_spot(&piece) {
                        let t = emit::text(at, &height_text(*level, 2, &src), 1.8 * k, emit::readable(angle), &major_t.name, Some(&d));
                        out.put(&major_t, vec![at_z(t, level * f)]);
                    }
                }
            }
        }
    }
    if count == 0 {
        return Err(format!("{} {interval} m ({} {:.2} m)", tr("geen hoogtelijnen met interval", "no contour lines at an interval of"), tr("hoogteverschil", "height range"), range.1 - range.0).into());
    }
    let written = out.refresh(tr("Hoogtelijnen", "Contour lines"), src.short(), src.attribution(), format!("hoogtelijnen {interval}"), None, o, rect, src.position(site))?;
    Ok(with_notes(written.tell(format!(
        "{count} {}, {} – {} m {} {} {} m ({} m {}, {}{}) — {} {}.",
        tr("hoogtelijnen", "contour lines"),
        height_text(range.0, 2, &src),
        height_text(range.1, 2, &src),
        src.datum(),
        tr("om de", "every"),
        height_text(interval, 2, &src).trim_start_matches('+'),
        grid.cell,
        tr("raster", "grid"),
        src.claim().after(src.label()),
        if opt.smooth { tr(", gladgestreken", ", smoothed") } else { "" },
        written.in_drawing(),
        tr("elementen", "entities")
    ) + &src.gaps_said(&grid))))
}

const TEXT_MM: f64 = 2.5;
const TITLE_MM: f64 = 3.5;
const HEADING_MM: f64 = 12.5;
const ROOM_FOR_A_NUMBER_ON_ITS_SIDE_MM: f64 = 5.0;
const EXAGGERATIONS: [f64; 4] = [1.0, 2.0, 5.0, 10.0];

fn letter(n: usize) -> String {
    let mut s = String::new();
    let mut n = n + 1;
    while n > 0 {
        let r = (n - 1) % 26;
        s.insert(0, (b'A' + r as u8) as char);
        n = (n - 1) / 26;
    }
    s
}

fn free_letter() -> String {
    let marked: Vec<String> = bridge::view().map(|doc| doc.entities().filter_map(far_end_of_a_cut).collect()).unwrap_or_default();
    (0..).map(letter).find(|name| !marked.contains(name)).unwrap_or_default()
}

fn far_end_of_a_cut(e: &EntityType) -> Option<String> {
    let EntityType::Text(text) = e else { return None };
    text.value.trim().strip_suffix('\'').filter(|name| !name.is_empty() && name.bytes().all(|b| b.is_ascii_uppercase())).map(str::to_string)
}

pub fn profile(site: &Site, route: &[XY], at: XY, opt: &AhnOptions, progress: &dyn Fn(String)) -> Result<String, String> {
    let f = target_factor()?;
    let src = Source::for_site(site, Model::Ground)?;
    let pts: Vec<XY> = route.iter().map(|p| drawing_to_grid(site, &src.crs, f, *p)).collect::<Result<_, _>>()?;
    let top_source = if opt.surface { Source::surface_for(site, &src) } else { None };
    let with_surface = top_source.is_some();
    let stations = src.profile(&pts, opt.step, top_source.as_ref(), progress)?;
    progress(tr("Profiel tekenen…", "Drawing the profile…").into());
    let o = &opt.nlcs;
    let k = o.scale / 1000.0 * f;
    let name = free_letter();
    let zs: Vec<f64> = stations.iter().flat_map(|s| [s.ground, s.surface]).flatten().collect();
    let (zmin, zmax) = zs.iter().fold((f64::MAX, f64::MIN), |(a, b), z| (a.min(*z), b.max(*z)));
    let length = stations.last().map(|s| s.chainage).unwrap_or(0.0);
    let v = opt.exaggeration.map_or_else(|| fitting_exaggeration(length, zmax - zmin), |v| v.max(1.0));
    let text_row = 4.0 * k / f;
    let hstep = nice_step(((zmax - zmin) / 6.0).max(text_row / v));
    let base = (zmin / hstep).floor() * hstep - hstep;
    let top = (zmax / hstep).ceil() * hstep + hstep;
    let band_rows = if with_surface { 3 } else { 2 };
    let row = 14.0 * k;
    let band = band_rows as f64 * row;
    let mut rows = vec![tr("Afstand (m)", "Distance (m)").to_string(), format!("{} (m {})", tr("Maaiveld", "Ground level"), src.datum())];
    if let Some(top) = &top_source {
        rows.push(format!("{} (m {})", tr("Oppervlak", "Surface"), top.datum()));
    }
    let longest = rows.iter().map(|title| title.chars().count()).max().unwrap_or(0) as f64;
    let head = (2.0 + longest * TEXT_MM * crate::hoeveelheden::LETTER_WIDTH + ROOM_FOR_A_NUMBER_ON_ITS_SIDE_MM).max(42.0) * k;
    let at = [at[0] + head, at[1]];
    let gx = |ch: f64| at[0] + ch * f;
    let gy = |z: f64| at[1] + band + (z - base) * v * f;

    let frame = layer("AL", "PROFIELBALK", o, Element::G)?;
    let frame_t = layer("AL", "PROFIELBALK", o, Element::T)?;
    let ground = layer("GW", "MAAIVELD", o, Element::G)?;
    let surface = layer("ZZ", "HULPLIJN", o, Element::G)?;
    let nap_l = layer("ZZ", "NAP", o, Element::G)?;
    let section = layer("AL", "VERWIJZING_DOORSNEDE", o, Element::G)?;
    let section_t = layer("AL", "VERWIJZING_DOORSNEDE", o, Element::T)?;
    let mut out = Out::new();
    let pl = |pts: Vec<XY>, closed: bool, spec: &LayerSpec| emit::polylines(&[(pts, closed)], &spec.name, k, None);
    let txt = |p: XY, s: &str, mm: f64, rot: f64, spec: &LayerSpec, left: bool| {
        let mut t = emit::text(p, s, mm * k, rot, &spec.name, None);
        if left {
            if let EntityType::Text(tx) = &mut t {
                tx.horizontal_alignment = ocs_plugin_api::host::codec::entities::TextHorizontalAlignment::Left;
            }
        }
        if mm < TITLE_MM {
            crate::tekenblad::text_pen(&mut t, mm);
        }
        t
    };

    let (x0, x1, y0, y1) = (at[0] - head, gx(length), at[1], gy(top));
    out.put(&frame, pl(vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]], true, &frame));
    for r in 1..=band_rows {
        let y = y0 + r as f64 * row;
        out.put(&frame, pl(vec![[x0, y], [x1, y]], false, &frame));
    }
    out.put(&frame, pl(vec![[at[0], y0], [at[0], y1]], false, &frame));
    for (r, title) in rows.iter().enumerate() {
        let y = y0 + band - (r as f64 + 0.5) * row;
        let t = txt([x0 + 2.0 * k, y], title, TEXT_MM, 0.0, &frame_t, true);
        out.put(&frame_t, vec![t]);
    }
    let mut z = base;
    while z <= top + 1e-9 {
        let y = gy(z);
        if z > base + 1e-9 && z < top - 1e-9 {
            out.put(&frame, pl(vec![[at[0], y], [x1, y]], false, &frame));
        }
        if z < top - 1e-9 {
            let t = txt([at[0] - 2.0 * k, y + 1.4 * k], &height_text(z, 2, &src), TEXT_MM, 0.0, &frame_t, false);
            let t = if let EntityType::Text(mut tx) = t {
                tx.horizontal_alignment = ocs_plugin_api::host::codec::entities::TextHorizontalAlignment::Right;
                EntityType::Text(tx)
            } else {
                t
            };
            out.put(&frame_t, vec![t]);
        }
        z += hstep;
    }
    if base < 0.0 && top > 0.0 {
        out.put(&nap_l, pl(vec![[at[0], gy(0.0)], [x1, gy(0.0)]], false, &nap_l));
        let t = txt([x1 - 2.0 * k, gy(0.0) + 1.5 * k], &src.datum(), TEXT_MM, 0.0, &frame_t, false);
        out.put(&frame_t, vec![t]);
    }
    let label_step = nice_step(20.0 * o.scale / 1000.0).max(opt.step);
    let height_at = |ch: f64, pick: fn(&Station) -> Option<f64>| -> Option<f64> {
        stations.iter().min_by(|a, b| (a.chainage - ch).abs().total_cmp(&(b.chainage - ch).abs())).and_then(pick)
    };
    let mut ch = label_step;
    let mut chainages = vec![0.0];
    while ch < length - text_row {
        chainages.push(ch);
        ch += label_step;
    }
    chainages.push(length);
    for ch in &chainages {
        let x = gx(*ch);
        out.put(&frame, pl(vec![[x, y0], [x, y0 + band]], false, &frame));
        if *ch > 1e-6 && *ch < length - 1e-6 {
            out.put(&frame, pl(vec![[x, gy(base)], [x, y1]], false, &frame));
        }
        let rot = std::f64::consts::FRAC_PI_2;
        let whole = (ch - ch.round()).abs() < 1e-6;
        let distance = if whole { format!("{ch:.0}") } else { format!("{ch:.1}").with_decimal_mark() };
        let mut values = vec![(distance, 0)];
        if let Some(z) = height_at(*ch, |s| s.ground) {
            values.push((height_text(z, 2, &src), 1));
        }
        if with_surface {
            if let Some(z) = height_at(*ch, |s| s.surface) {
                values.push((height_text(z, 2, &src), 2));
            }
        }
        for (s, r) in values {
            let y = y0 + band - (r as f64 + 0.5) * row;
            out.put(&frame_t, vec![txt([x - (TEXT_MM / 2.0 + 0.6) * k, y], &s, TEXT_MM, rot, &frame_t, false)]);
        }
    }
    let along = |pick: fn(&Station) -> Option<f64>| GroundLine::through(stations.iter().map(|s| (s.chainage, pick(s))));
    let on_paper = |runs: Vec<Vec<XY>>| -> Vec<(Vec<XY>, bool)> { runs.into_iter().map(|run| (run.into_iter().map(|[chainage, z]| [gx(chainage), gy(z)]).collect(), false)).collect() };
    let GroundLine { measured, guessed } = along(|s| s.ground);
    out.put(&ground, emit::polylines(&on_paper(measured), &ground.name, k, None));
    if with_surface {
        out.put(&surface, emit::polylines(&on_paper(along(|s| s.surface).measured), &surface.name, k, None));
    }
    let has_a_gap = !guessed.is_empty();
    let mut bridged = emit::polylines(&on_paper(guessed), &ground.name, k, None);
    bridged.iter_mut().for_each(|e| e.common_mut().linetype = GUESSED.into());
    out.put(&ground, bridged);
    let title = format!("{} {name} – {name}'", tr("Lengteprofiel", "Longitudinal profile"));
    out.put(&frame_t, vec![txt([x0 + TEXT_MM * k, y1 + 8.0 * k], &title, TITLE_MM, 0.0, &frame_t, true)]);
    let sub = format!(
        "{} ({} {} m){} · {} · {} {:.1} m",
        src.model_label(),
        tr("cel", "cell"),
        src.native_cell(),
        top_source.as_ref().map(|t| format!(" {} {}", tr("en", "and"), t.model_label())).unwrap_or_default(),
        if v > 1.0 {
            tr_format!("hoogte {}× zo groot getekend als lengte", "height drawn {}× as large as length", crate::civiel::exaggeration_said(v))
        } else {
            tr("lengte en hoogte op dezelfde schaal", "length and height at the same scale").to_string()
        },
        tr("lengte", "length"),
        length
    );
    let sub = sub.with_decimal_mark();
    let sub = if has_a_gap { format!("{sub} · {}", GroundLine::dashed_says()) } else { sub };
    out.put(&frame_t, vec![txt([x0 + TEXT_MM * k, y1 + 3.0 * k], &sub, TEXT_MM, 0.0, &frame_t, true)]);

    let heading = [crate::hoeveelheden::heading_width(&title, TITLE_MM, TEXT_MM).max(crate::hoeveelheden::heading_width(&sub, TEXT_MM, TEXT_MM)) * k, HEADING_MM * k];
    out.put_first(&frame, emit::papers_under([x0, y0, x1, y1], heading, &frame.name));

    let aside = out.clear_of_the_others()?;
    let beside_the_map = out.as_a_profile();
    let d = record(&[("bron", src.label()), ("profiel", format!("{name}-{name}'")), ("lengte_m", format!("{length:.2}"))]);
    out.put(&section, emit::polylines(&[(route.to_vec(), false)], &section.name, k, Some(&d)));
    let ends = [(route[0], route[1], name.clone()), (route[route.len() - 1], route[route.len() - 2], format!("{name}'"))];
    for (p, q, label) in ends {
        let dir = [p[0] - q[0], p[1] - q[1]];
        let len = dir[0].hypot(dir[1]).max(1e-9);
        let at = [p[0] + dir[0] / len * 4.0 * k, p[1] + dir[1] / len * 4.0 * k];
        let t = txt(at, &label, TITLE_MM, 0.0, &section_t, false);
        out.put(&section_t, vec![t]);
    }
    let label = format!("{} {name}", tr("Lengteprofiel", "Longitudinal profile"));
    let n = bridge::with_import_undo(&label, || {
        if has_a_gap {
            bridge::ensure_linetype(GUESSED);
        }
        let handles = out.write(&label, src.attribution()).map_err(String::from)?;
        beside::placed(Sheet::new(Shows::Profile(name.clone()), &handles[..beside_the_map]))?;
        Ok(handles.len())
    })?;
    let missing = stations.iter().filter(|s| s.ground.is_none()).count();
    let mut msg = format!(
        "{} {name}–{name}': {:.1} m, {} stations, {} – {} m {} ({n} {}).",
        tr("Lengteprofiel", "Longitudinal profile"),
        length,
        stations.len(),
        height_text(zmin, 2, &src),
        height_text(zmax, 2, &src),
        src.datum(),
        tr("elementen", "entities")
    );
    if aside {
        msg.push_str(&format!(" {}", beside::told_that_it_moved()));
    }
    if let Some(caveat) = src.claim().caveat() {
        msg.push_str(&format!(" {}: {caveat}.", src.label()));
    }
    if missing > 0 {
        msg.push_str(&format!(" {missing} {}", tr("stations zonder maaiveldhoogte (gebouwen, water).", "stations without a ground height (buildings, water).")));
    }
    Ok(with_notes(msg))
}

fn fitting_exaggeration(length: f64, relief: f64) -> f64 {
    let wanted = length / 8.0;
    EXAGGERATIONS.into_iter().find(|v| relief * v >= wanted).unwrap_or(EXAGGERATIONS[EXAGGERATIONS.len() - 1])
}

fn nice_step(v: f64) -> f64 {
    let v = v.max(1e-3);
    let p = 10f64.powf(v.log10().floor());
    [1.0, 2.0, 5.0, 10.0].iter().map(|m| m * p).find(|s| *s >= v * 0.999).unwrap_or(10.0 * p)
}

pub fn point_cloud(site: &Site, opt: &AhnOptions, progress: &dyn Fn(String)) -> Result<String, bridge::ImportError> {
    let f = target_factor()?;
    if !crs::in_netherlands(site.lon, site.lat) {
        return Err(tr("de AHN-puntenwolk is alleen beschikbaar in Nederland", "the AHN point cloud is only available in the Netherlands").into());
    }
    let b = rd_bbox(site)?;
    let c = &opt.cloud;
    let cloud = pointcloud::fetch(b, c, progress)?;
    let edition = cloud.editions.name();
    progress(crate::lang::tr_format!("{} punten omzetten…", "converting {} points…", cloud.xyz.len()));
    let to = rd_to_drawing(site, f)?;
    let colours = pointcloud::colours(&cloud, c.colouring);
    let mut xyz = Vec::with_capacity(cloud.xyz.len());
    let mut cols = Vec::with_capacity(cloud.xyz.len());
    let mut inten = Vec::with_capacity(cloud.xyz.len());
    for (i, p) in cloud.xyz.iter().enumerate() {
        if let Some(q) = to([p[0], p[1]]) {
            xyz.push([q[0], q[1], p[2] * f]);
            cols.push(colours[i]);
            inten.push(cloud.intensity[i]);
        }
    }
    let dir = bridge::image_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let stem = format!("{}_{:.0}_{:.0}_{:.0}x{:.0}", edition.to_lowercase(), b[0], b[1], b[2] - b[0], b[3] - b[1]);
    progress(lang::tr_format!("Puntenwolk schrijven ({:.0} MB)…", "Writing the point cloud ({:.0} MB)…", xyz.len() as f64 * 20.0 / 1e6));
    let file = pointcloud::write_rcs(&dir, &stem, &xyz, &cols, &inten)?;
    let path = file.to_string_lossy().into_owned();
    let credit = crate::lang::tr_format!("{} puntenwolk (Het Waterschapshuis, CC0)", "{} point cloud (Het Waterschapshuis, CC0)", edition);
    let attached = bridge::attach_imported_cloud(&path, &bridge::gis_layer("GIS", &format!("{edition} puntenwolk")), "AHN", Some(credit), crs::position("EPSG:28992", &site.crs))?;
    let mut msg = crate::lang::tr_format!(
        "{} puntenwolk: {} punten uit {} tegel(s), gekoppeld als {}.", "{} point cloud: {} points from {} tile(s), attached as {}.",
        edition,
        xyz.len(),
        cloud.tiles,
        file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    );
    for note in cloud.editions.older_than(c.edition).map(str::to_owned).into_iter().chain(missing_note(cloud.missing_tiles)).chain([spacing_note(c.spacing.max(0.05), cloud.spacing)]) {
        msg.push(' ');
        msg.push_str(&note);
    }
    Ok(attached.tell(msg))
}

fn missing_note(n: usize) -> Option<String> {
    (n > 0).then(|| crate::lang::tr_format!(
        "{} AHN-tegel(s) ontbreken (zee of buiten de editie) en zijn overgeslagen.",
        "{} AHN tile(s) are missing (sea or outside the edition) and were skipped.",
        n,
    ))
}

fn spacing_note(requested: f64, used: f64) -> String {
    if used == requested {
        return crate::lang::tr_format!("Puntafstand {} m.", "Point spacing {} m.", decimal(used));
    }
    let limit = pointcloud::POINT_LIMIT / 1_000_000;
    crate::lang::tr_format!(
        "Puntenwolk grover gemaakt: {} m in plaats van {} m, om onder {limit} miljoen punten te blijven.",
        "Point cloud made coarser: {} m instead of {} m, to stay under {limit} million points.",
        decimal(used),
        decimal(requested),
    )
}

pub fn decimal(v: f64) -> String {
    let s = format!("{v}");
    if crate::lang::current() == crate::lang::Lang::Nl { s.replace('.', ",") } else { s }
}

pub fn millions(n: u64) -> String {
    decimal((n as f64 / 1e5).round() / 10.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_tiles_are_named_in_the_summary() {
        assert_eq!(missing_note(0), None);
        let note = missing_note(2).unwrap();
        assert_eq!(note, crate::lang::tr_format!(
            "{} AHN-tegel(s) ontbreken (zee of buiten de editie) en zijn overgeslagen.",
            "{} AHN tile(s) are missing (sea or outside the edition) and were skipped.",
            2,
        ));
    }

    #[test]
    fn the_cloud_summary_names_its_spacing() {
        assert_eq!(spacing_note(0.25, 0.25), crate::lang::tr_format!("Puntafstand {} m.", "Point spacing {} m.", decimal(0.25)));
        let note = spacing_note(0.25, 0.5);
        let expected = crate::lang::tr_format!(
            "Puntenwolk grover gemaakt: {} m in plaats van {} m, om onder 8 miljoen punten te blijven.",
            "Point cloud made coarser: {} m instead of {} m, to stay under 8 million points.",
            decimal(0.5),
            decimal(0.25),
        );
        assert_eq!(note, expected);
        assert_eq!(millions(8_190_000), decimal(8.2));
    }

    #[test]
    fn a_writer_error_after_an_accepted_batch_may_have_left_output() {
        use std::sync::{Arc, Mutex};
        use ocs_plugin_api::host::codec::Handle;
        use ocs_plugin_api::host::{PluginRequestError, PluginRequestSender};
        use ocs_plugin_api::ipc::protocol::{PluginRequest, PluginResponse};

        #[derive(Default)]
        struct Host {
            batches: Mutex<Vec<usize>>,
            lines: Mutex<Vec<String>>,
        }
        impl PluginRequestSender for Host {
            fn request(&self, req: PluginRequest) -> Result<PluginResponse, PluginRequestError> {
                Ok(match req {
                    PluginRequest::AddEntities(entities) => {
                        let mut batches = self.batches.lock().unwrap();
                        batches.push(entities.len());
                        if batches.len() > 1 {
                            return Err(PluginRequestError("disconnected".into()));
                        }
                        PluginResponse::Handles((1..=entities.len() as u64).map(Handle::new).collect())
                    }
                    PluginRequest::AddLayer(_) => PluginResponse::OptHandle(None),
                    PluginRequest::GetEntitiesBatch { .. } => return Err(PluginRequestError("disconnected".into())),
                    PluginRequest::TableOperation { .. } => PluginResponse::TableResult(Ok(Handle::new(1))),
                    PluginRequest::WriteRecord { .. } | PluginRequest::ModifyLayer(_) => PluginResponse::Bool(true),
                    PluginRequest::BeginUndoGroup { .. } | PluginRequest::EndUndoGroup | PluginRequest::SetDirty => PluginResponse::Ok,
                    PluginRequest::RunCommand { request: ocs_plugin_api::host::CommandRequest::RunQuiet { line } } => {
                        self.lines.lock().unwrap().push(line);
                        PluginResponse::CommandResult(Ok(ocs_plugin_api::host::CommandOutcome { status: "completed".into(), ..Default::default() }))
                    }
                    PluginRequest::OpenDocumentViewV4 { .. } => PluginResponse::Error("no shared view in the test host".into()),
                    PluginRequest::CloseDocumentViewV4 { .. } => PluginResponse::Ok,
                    PluginRequest::DocumentSnapshot => PluginResponse::Document(Box::new(ocs_plugin_api::host::codec::CadDocument::new().into())),
                    PluginRequest::ReadXRecord { .. } => PluginResponse::XRecordEntries(Ok(Vec::new())),
                    PluginRequest::ListXRecords { .. } => PluginResponse::XRecordNames(Ok(Vec::new())),
                    PluginRequest::UpdateXRecord { .. } => PluginResponse::XRecordUpdateResult(Ok(Handle::new(2))),
                    PluginRequest::GetSystemVariable { .. } => PluginResponse::SystemVariable(None),
                    other => panic!("unexpected request: {other:?}"),
                })
            }
        }

        let spec = layer("OG", "HOOGTEPUNT", &NlcsOptions::default(), Element::S).unwrap();
        let mut out = Out::new();
        let crosses = (0..7000).map(|i| {
            let mut l = EntityType::Line(Line::from_points(Vector3::new(i as f64, 0.0, 1.0), Vector3::new(i as f64, 1.0, 1.0)));
            l.common_mut().layer = spec.name.clone();
            l
        }).collect();
        out.put(&spec, crosses);
        let host = Arc::new(Host::default());
        let target = bridge::Target { sender: host.clone(), tab_id: 177, unit_factor: 1.0, doc_path: None, writes: Default::default() };
        let result = bridge::with_command_context(target, None, None, || out.refresh("Hoogtepunten", "AHN", "AHN", String::new(), None, &NlcsOptions::default(), [0.0; 4], crs::Position::made_in_the_drawing()));
        let error: bridge::ImportError = result.unwrap_err().into();
        assert_eq!(host.batches.lock().unwrap().len(), 2, "the first batch was accepted before the error");
        assert!(error.left_output, "a writer error is taken as having left output: {}", error.message);
        assert_eq!(host.lines.lock().unwrap().first().map(String::as_str), Some(format!("LAYERGROUP ADD AHN {}", spec.name).as_str()));
    }

    #[test]
    fn formats_and_steps() {
        assert_eq!(nap(2.434, 2), crate::lang::tr("+2,43", "+2.43"));
        assert_eq!(nap(-4.5, 2), crate::lang::tr("-4,50", "-4.50"));
        assert_eq!(letter(0), "A");
        assert_eq!(letter(25), "Z");
        assert_eq!(letter(26), "AA");
        assert_eq!(nice_step(0.3), 0.5);
        assert_eq!(nice_step(1.0), 1.0);
        assert_eq!(nice_step(7.0), 10.0);
    }
}
