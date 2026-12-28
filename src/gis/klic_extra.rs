use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use super::crs::XY;
use super::gml_curve::{self, CurveError};
use crate::lang::tr;

pub const THEME_EV: &str = "eisVoorzorgsmaatregel";
pub const THEME_DETAIL: &str = "extraDetailinfo";
const EV: &str = "eis_voorzorgsmaatregel";

#[derive(Clone, Debug, Default)]
pub struct Area {
    pub kind: &'static str,
    pub value: String,
    pub thema: String,
    pub operator: String,
    pub owner: String,
    pub explained: String,
    pub contact: String,
    pub about: String,
    pub polygons: Vec<Vec<Vec<XY>>>,
    pub lines: Vec<Vec<XY>>,
    pub points: Vec<XY>,
    pub file: Option<String>,
    pub id: String,
}

#[derive(Clone, Debug, Default)]
pub struct Attachment {
    pub kind: String,
    pub path: String,
    pub operator: String,
    pub owner: String,
    pub thema: String,
    pub stated: String,
    pub explained: String,
}

#[derive(Clone, Debug, Default)]
pub struct Extras {
    pub areas: Vec<Area>,
    pub attachments: Vec<Attachment>,
}

impl Extras {
    pub fn count(&self, kind: &str) -> usize {
        self.areas.iter().filter(|a| a.kind == kind).count()
    }
}

pub(super) fn code(href: &str) -> String {
    href.rsplit('/').next().unwrap_or(href).to_string()
}

fn operator_of(id: &str) -> String {
    id.split(['-', '.']).find(|p| p.len() >= 4 && p.chars().take(2).all(|c| c.is_ascii_uppercase()) && p[2..].chars().all(|c| c.is_ascii_digit())).unwrap_or("").to_string()
}

fn reference_system<'a>(n: roxmltree::Node<'a, 'a>) -> Option<&'a str> {
    let of_the_file = || {
        let before_the_members = n.document().root_element().children().take_while(|c| !c.is_element() || !c.tag_name().name().to_ascii_lowercase().ends_with("member"));
        before_the_members.flat_map(|c| c.descendants()).find_map(|d| d.attribute("srsName"))
    };
    n.ancestors().find_map(|a| a.attribute("srsName")).or_else(of_the_file)
}

fn names_system(n: roxmltree::Node, epsg: &str) -> bool {
    reference_system(n).is_some_and(|name| name.split(|c: char| !c.is_ascii_digit()).any(|number| number == epsg))
}

const RD: &str = "28992";
const RD_WITH_NAP: &str = "7415";

pub(super) fn stated_in_rd(n: roxmltree::Node) -> bool {
    reference_system(n).is_none() || names_system(n, RD) || names_system(n, RD_WITH_NAP)
}

fn dimension(n: roxmltree::Node) -> usize {
    let stated = n.ancestors().find_map(|a| a.attribute("srsDimension")).and_then(|d| d.parse().ok());
    stated.unwrap_or(if names_system(n, RD_WITH_NAP) { 3 } else { 2 })
}

fn positions(n: roxmltree::Node) -> Vec<XY> {
    let size = dimension(n).max(2);
    let numbers: Option<Vec<f64>> = n.text().unwrap_or("").split_whitespace().map(|t| t.parse().ok().filter(|v: &f64| v.is_finite())).collect();
    match numbers {
        Some(numbers) if numbers.len() % size == 0 && stated_in_rd(n) => numbers.chunks_exact(size).map(|c| [c[0], c[1]]).collect(),
        _ => Vec::new(),
    }
}

pub(super) fn polygons(n: roxmltree::Node) -> Vec<Vec<Vec<XY>>> {
    let mut out = Vec::new();
    for p in n.descendants().filter(|d| d.is_element() && matches!(d.tag_name().name(), "Polygon" | "PolygonPatch")) {
        let mut rings = Vec::new();
        for side in ["exterior", "interior"] {
            for r in p.children().filter(|c| c.is_element() && c.tag_name().name() == side) {
                let mut ring = Vec::new();
                for d in r.descendants().filter(|d| d.is_element()) {
                    if matches!(d.tag_name().name(), "posList" | "pos") {
                        ring.extend(positions(d));
                    }
                }
                if ring.len() >= 3 {
                    rings.push(ring);
                }
            }
        }
        if !rings.is_empty() {
            out.push(rings);
        }
    }
    out
}

pub(super) fn points(n: roxmltree::Node) -> Vec<XY> {
    n.descendants()
        .filter(|d| d.is_element() && d.tag_name().name() == "Point")
        .flat_map(|p| p.descendants().filter(|d| d.is_element() && d.tag_name().name() == "pos").flat_map(positions).collect::<Vec<_>>())
        .collect()
}

fn joined(mut lines: Vec<Vec<XY>>, next: Vec<XY>) -> Vec<Vec<XY>> {
    const SAME_POINT: f64 = 0.001;
    match lines.last_mut() {
        Some(line) if line.last().zip(next.first()).is_some_and(|(a, b)| (a[0] - b[0]).hypot(a[1] - b[1]) <= SAME_POINT) => line.extend(&next[1..]),
        _ => lines.push(next),
    }
    lines
}

fn all_positions(n: roxmltree::Node) -> Option<Vec<XY>> {
    let points: Option<Vec<Vec<XY>>> = n.descendants().filter(|d| matches!(d.tag_name().name(), "posList" | "pos")).map(|d| Some(positions(d)).filter(|p| !p.is_empty())).collect();
    points.map(|p| p.concat())
}

pub(super) fn curve_with_arcs(curve: roxmltree::Node) -> Option<Vec<XY>> {
    let unreadable = || CurveError::Invalid(String::new());
    gml_curve::curve(curve, &|n| all_positions(n).ok_or_else(unreadable), &|_| Err(unreadable()), &|| Ok(true)).ok()
}

pub(super) fn lines(n: roxmltree::Node) -> Vec<Vec<XY>> {
    let line = |n: roxmltree::Node| all_positions(n).filter(|line| line.len() >= 2);
    let within = |n: roxmltree::Node, name: &'static str| n.descendants().filter(move |d| d.tag_name().name() == name).filter_map(line).collect::<Vec<_>>();
    let straight_parts = |curve| within(curve, "LineStringSegment").into_iter().fold(Vec::new(), joined);
    let curves = n.descendants().filter(|d| d.tag_name().name() == "Curve").flat_map(|c| curve_with_arcs(c).map_or_else(|| straight_parts(c), |line| vec![line]));
    within(n, "LineString").into_iter().chain(curves).collect()
}

pub(super) fn child_text<'a>(n: roxmltree::Node<'a, 'a>, name: &str) -> Option<&'a str> {
    n.children().find(|c| c.is_element() && c.tag_name().name() == name).and_then(|c| c.text()).map(str::trim)
}

pub(super) fn child_href<'a>(n: roxmltree::Node<'a, 'a>, name: &str) -> Option<&'a str> {
    n.children()
        .find(|c| c.is_element() && c.tag_name().name() == name)
        .and_then(|c| c.attributes().find(|a| a.name() == "href").map(|a| a.value()))
}

pub(super) fn id_of(n: roxmltree::Node) -> String {
    n.attributes().find(|a| a.name() == "id").map(|a| a.value().to_string()).unwrap_or_default()
}

pub(super) fn document(xml: &str) -> Result<roxmltree::Document<'_>, String> {
    crate::xmldoc::parse(xml, true).map_err(|e| format!("KLIC: {e}"))
}

pub fn parse(xml: &str) -> Result<Extras, String> {
    document(xml).map(|doc| extras(&doc))
}

pub(super) fn extras(doc: &roxmltree::Document) -> Extras {
    let mut owners = std::collections::HashMap::new();
    for n in doc.descendants().filter(|n| n.is_element() && n.tag_name().name() == "Beheerder") {
        let name = n.descendants().find(|d| d.tag_name().name() == "naam").and_then(|d| d.text()).map(str::trim).filter(|name| !name.is_empty());
        let code = child_text(n, "bronhoudercode").map_or_else(|| operator_of(&id_of(n)), str::to_string);
        if let Some(name) = name {
            owners.insert(code, name.to_string());
        }
    }
    let owner = |code: &str| owners.get(code).cloned().unwrap_or_else(|| code.to_string());
    let mut themes = std::collections::HashMap::new();
    for n in doc.descendants().filter(|n| n.is_element() && n.tag_name().name() == "Utiliteitsnet") {
        if let Some(t) = child_href(n, "thema") {
            themes.insert(id_of(n), code(t));
        }
    }
    let mut x = Extras::default();
    for n in doc.descendants().filter(|n| n.is_element()) {
        let name = n.tag_name().name();
        if name == "Bijlage" {
            if let Some(path) = child_text(n, "bestandLocatie") {
                let operator = operator_of(&id_of(n));
                x.attachments.push(Attachment { kind: child_href(n, "bijlageType").map(code).unwrap_or_default(), path: path.to_string(), owner: owner(&operator), operator, ..Attachment::default() });
            }
            continue;
        }
        let ev = name.contains("EisVoorzorgsmaatregel") && n.attribute(("http://www.opengis.net/gml/3.2", "id")).or_else(|| n.attributes().find(|a| a.name() == "id").map(|a| a.value())).is_some();
        let detail = name == "ExtraDetailinfo";
        if !ev && !detail {
            continue;
        }
        let id = id_of(n);
        let network = child_href(n, "inNetwork").unwrap_or("");
        let value = n
            .children()
            .filter(|c| c.is_element())
            .find_map(|c| {
                let href = c.attributes().find(|a| a.name() == "href").map(|a| a.value())?;
                (href.contains("EisVoorzorgsmaatregel") || href.contains("ExtraDetailInfoType") || href.contains("ExtraDetailinfoType")).then(|| code(href))
            })
            .unwrap_or_else(|| text(n, THEME_EV));
        let operator = operator_of(&id);
        let contact = n.children().find(|c| c.tag_name().name() == "contactVoorzorgsmaatregel").and_then(|c| c.children().find(|c| c.is_element()));
        let contact = contact.map(|c| joined_text(["naam", "telefoon", "email"].map(|part| text(c, part)), ", ")).unwrap_or_default();
        let area = Area {
            kind: if ev { EV } else { "extra_detailinfo" },
            value,
            thema: themes.get(network).cloned().or_else(|| child_href(n, "thema").map(code)).unwrap_or_default(),
            owner: owner(&operator),
            operator,
            explained: text(n, "toelichting"),
            contact,
            about: joined_text(["netbeheerderNetOmschrijving", "netbeheerderNetAanduiding", "netbeheerderWerkAanduiding"].map(|part| text(n, part)), " · "),
            polygons: polygons(n),
            lines: lines(n),
            points: points(n),
            file: child_text(n, "bestandLocatie").map(str::to_string),
            id,
        };
        if let Some(path) = &area.file {
            x.attachments.push(Attachment {
                kind: if ev { THEME_EV } else { THEME_DETAIL }.into(),
                path: path.clone(),
                operator: area.operator.clone(),
                owner: area.owner.clone(),
                thema: area.thema.clone(),
                stated: area.value.clone(),
                explained: area.explained.clone(),
            });
        }
        if !area.polygons.is_empty() || !area.lines.is_empty() || !area.points.is_empty() {
            x.areas.push(area);
        }
    }
    for area in x.areas.iter_mut().filter(|area| area.kind == EV && area.file.is_none() && !area.value.is_empty()) {
        let mut says_the_same = x.attachments.iter().filter(|a| a.kind == THEME_EV && a.operator == area.operator && a.stated == area.value);
        let of_this_theme = says_the_same.clone().find(|a| a.thema == area.thema);
        let Some(document) = of_this_theme.or_else(|| says_the_same.find(|a| a.thema.is_empty())) else { continue };
        area.file = Some(document.path.clone());
        if area.explained.is_empty() {
            area.explained = document.explained.clone();
        }
    }
    x
}

fn text(n: roxmltree::Node, name: &str) -> String {
    child_text(n, name).unwrap_or_default().to_string()
}

fn joined_text<const N: usize>(parts: [String; N], between: &str) -> String {
    parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(between)
}

#[derive(Default)]
pub(super) struct GiFile {
    pub name: String,
    pub xml: String,
    pub not_read: Vec<String>,
}

fn stem(name: &str) -> String {
    Path::new(name).file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string()
}

pub(super) fn gi_xml(path: &Path) -> Result<GiFile, String> {
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    if matches!(ext.as_deref(), Some("xml") | Some("gml")) {
        let xml = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        return Ok(GiFile { name: stem(&path.to_string_lossy()), xml, ..GiFile::default() });
    }
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let not_a_delivery = || tr("dit is geen KLIC-levering; kies de zip die je van het Kadaster hebt gekregen", "this is not a KLIC delivery; choose the zip you received from the Kadaster").to_string();
    let mut zip = zip::ZipArchive::new(file).map_err(|_| not_a_delivery())?;
    let is_delivery = |n: &String| n.rsplit('/').next().is_some_and(|f| f.starts_with("GI_gebiedsinformatielevering") && f.to_ascii_lowercase().ends_with(".xml"));
    let mut names = (0..zip.len()).filter_map(|i| zip.by_index(i).ok().map(|f| f.name().to_string())).filter(is_delivery).collect::<Vec<_>>().into_iter();
    let name = names
        .next()
        .ok_or_else(|| format!("{} ({})", not_a_delivery(), tr("in deze zip zit geen GI_gebiedsinformatielevering", "this zip holds no GI_gebiedsinformatielevering")))?;
    let mut s = String::new();
    zip.by_name(&name).map_err(|e| e.to_string())?.read_to_string(&mut s).map_err(|e| e.to_string())?;
    Ok(GiFile { name: stem(&name), xml: s, not_read: names.map(|n| stem(&n)).collect() })
}

pub fn read(path: &Path) -> Result<Extras, String> {
    parse(&gi_xml(path)?.xml)
}

fn invalid_attachment_path(rel: &str) -> String {
    format!("{} {rel}", tr("ongeldig bijlagepad", "invalid attachment path"))
}

const OPENABLE: [&str; 8] = ["pdf", "png", "jpg", "jpeg", "gif", "tif", "tiff", "bmp"];

fn openable(name: &str) -> bool {
    Path::new(name).extension().and_then(|e| e.to_str()).is_some_and(|e| OPENABLE.iter().any(|o| e.eq_ignore_ascii_case(o)))
}

fn attachment_target(root: &Path, relative: &Path, rel: &str, create_parents: bool) -> Result<PathBuf, String> {
    let root = if root.as_os_str().is_empty() { Path::new(".") } else { root };
    if std::fs::symlink_metadata(root).map_err(|e| e.to_string())?.file_type().is_symlink() {
        return Err(invalid_attachment_path(rel));
    }
    let root = root.canonicalize().map_err(|e| format!("{}: {e}", root.display()))?;
    let mut target = root.clone();
    let mut parts = relative.components().peekable();
    while let Some(part) = parts.next() {
        if !matches!(part, std::path::Component::Normal(_)) {
            return Err(invalid_attachment_path(rel));
        }
        target.push(part.as_os_str());
        let parent = parts.peek().is_some();
        let meta = match std::fs::symlink_metadata(&target) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if !parent || !create_parents {
                    target.extend(parts);
                    return Ok(target);
                }
                match std::fs::create_dir(&target) {
                    Ok(()) => {},
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {},
                    Err(e) => return Err(format!("{}: {e}", target.display())),
                }
                std::fs::symlink_metadata(&target).map_err(|e| e.to_string())?
            }
            Err(e) => return Err(format!("{}: {e}", target.display())),
        };
        if meta.file_type().is_symlink() || (parent && !meta.is_dir()) || (!parent && !meta.is_file()) {
            return Err(invalid_attachment_path(rel));
        }
        let resolved = target.canonicalize().map_err(|e| e.to_string())?;
        if !resolved.starts_with(&root) {
            return Err(invalid_attachment_path(rel));
        }
        target = resolved;
    }
    Ok(target)
}

pub fn attachment_file(delivery: &Path, rel: &str, out_dir: &Path) -> Result<PathBuf, String> {
    if rel.contains("..") || rel.contains(['\\', ':']) || rel.split('/').any(|part| part.is_empty() || part == ".") || !openable(rel) {
        return Err(invalid_attachment_path(rel));
    }
    let ext = delivery.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    if matches!(ext.as_deref(), Some("xml") | Some("gml")) {
        let p = attachment_target(delivery.parent().unwrap_or(Path::new(".")), Path::new(rel), rel, false)?;
        return if p.exists() { Ok(p) } else { Err(format!("{} {}", tr("bijlage niet gevonden:", "attachment not found:"), p.display())) };
    }
    use std::hash::{Hash, Hasher};
    let source = delivery.canonicalize().map_err(|e| format!("{}: {e}", delivery.display()))?;
    let file = std::fs::File::open(&source).map_err(|e| format!("{}: {e}", delivery.display()))?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    let mut key = std::collections::hash_map::DefaultHasher::new();
    source.hash(&mut key);
    meta.len().hash(&mut key);
    meta.modified().ok().hash(&mut key);
    std::fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;
    let relative = PathBuf::from(format!("{:016x}", key.finish())).join(rel);
    let target = attachment_target(out_dir, &relative, rel, false)?;
    if target.exists() {
        return Ok(target);
    }
    let mut zip = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    let name = (0..zip.len())
        .filter_map(|i| zip.by_index(i).ok().map(|f| f.name().to_string()))
        .find(|n| n.ends_with(rel))
        .ok_or_else(|| format!("{} {}", tr("deze bijlage zit niet in de zip:", "this attachment is not in the zip:"), rel.rsplit('/').next().unwrap_or(rel)))?;
    let mut bytes = Vec::new();
    zip.by_name(&name).map_err(|e| e.to_string())?.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    let target = attachment_target(out_dir, &relative, rel, true)?;
    let mut output = std::fs::OpenOptions::new().write(true).create_new(true).open(&target).map_err(|e| format!("{}: {e}", target.display()))?;
    output.write_all(&bytes).map_err(|e| format!("{}: {e}", target.display()))?;
    Ok(target)
}

#[cfg(windows)]
fn open_document(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::{Foundation::RPC_E_CHANGED_MODE, System::Com::*, UI::{Shell::*, WindowsAndMessaging::SW_SHOWNORMAL}};

    let file: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    if file[..file.len() - 1].contains(&0) {
        return Err(invalid_attachment_path(&path.display().to_string()));
    }
    let class: Vec<u16> = Some(b'.' as u16).into_iter().chain(path.extension().unwrap().encode_wide()).chain(Some(0)).collect();
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_CLASSNAME | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: windows_sys::core::w!("open"),
        lpFile: file.as_ptr(),
        lpClass: class.as_ptr(),
        nShow: SW_SHOWNORMAL,
        ..Default::default()
    };
    let com = unsafe { CoInitializeEx(std::ptr::null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32) };
    if com < 0 && com != RPC_E_CHANGED_MODE {
        return Err(format!("{}: HRESULT {com:#x}", path.display()));
    }
    let result = if unsafe { ShellExecuteExW(&mut info) } == 0 {
        Err(format!("{}: {}", path.display(), std::io::Error::last_os_error()))
    } else {
        Ok(())
    };
    if com >= 0 { unsafe { CoUninitialize(); } }
    result
}

#[cfg(not(windows))]
fn viewer(path: &Path) -> Result<std::process::Command, String> {
    let mut command = std::process::Command::new(if cfg!(target_os = "macos") { "open" } else { "xdg-open" });
    command.arg(path);
    Ok(command)
}

pub fn open_file(path: &Path) -> Result<(), String> {
    if !path.file_name().and_then(|n| n.to_str()).is_some_and(openable) {
        return Err(invalid_attachment_path(&path.display().to_string()));
    }
    #[cfg(windows)]
    { open_document(path) }
    #[cfg(not(windows))]
    { viewer(path)?.spawn().map(|_| ()).map_err(|e| format!("{}: {e}", path.display())) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<gml:FeatureCollection xmlns:gml="http://www.opengis.net/gml/3.2" xmlns:imkl="http://www.geostandaarden.nl/imkl/wibon" xmlns:xlink="http://www.w3.org/1999/xlink">
  <gml:featureMember>
    <imkl:Utiliteitsnet gml:id="nl.imkl-KL1031.UNET_GAS_HD">
      <imkl:thema xlink:href="http://definities.geostandaarden.nl/imkl2015/id/waarde/Thema/gasHogeDruk"/>
    </imkl:Utiliteitsnet>
  </gml:featureMember>
  <gml:featureMember>
    <imkl:AanduidingEisVoorzorgsmaatregel gml:id="nl.imkl-KL1031.EV_1">
      <imkl:inNetwork xlink:href="nl.imkl-KL1031.UNET_GAS_HD"/>
      <imkl:eisVoorzorgsmaatregel xlink:href="http://definities.geostandaarden.nl/imkl2015/id/waarde/EisVoorzorgsmaatregelValue/aanwezigheidNetbeheerder"/>
      <imkl:geometrie>
        <gml:Polygon gml:id="EV_1_G" srsName="urn:ogc:def:crs:EPSG::28992">
          <gml:exterior><gml:LinearRing><gml:posList>100 400 140 400 140 440 100 440 100 400</gml:posList></gml:LinearRing></gml:exterior>
          <gml:interior><gml:LinearRing><gml:posList>110 410 120 410 120 420 110 410</gml:posList></gml:LinearRing></gml:interior>
        </gml:Polygon>
      </imkl:geometrie>
    </imkl:AanduidingEisVoorzorgsmaatregel>
  </gml:featureMember>
  <gml:featureMember>
    <imkl:ExtraDetailinfo gml:id="nl.imkl-KL1104.EXDI_2">
      <imkl:extraInfoType xlink:href="http://definities.geostandaarden.nl/imkl2015/id/waarde/ExtraDetailInfoTypeValue/huisaansluiting"/>
      <imkl:bestandLocatie>bronnen/KL1104/schets.pdf</imkl:bestandLocatie>
      <imkl:ligging><gml:Point gml:id="P2" srsDimension="3"><gml:pos>105 405 -1.2</gml:pos></gml:Point></imkl:ligging>
    </imkl:ExtraDetailinfo>
  </gml:featureMember>
  <gml:featureMember>
    <imkl:Bijlage gml:id="nl.imkl-KL1081.BijlagAlgemeen_1">
      <imkl:bijlageType xlink:href="http://definities.geostandaarden.nl/imkl2015/id/waarde/BijlageTypeValue/algemeen"/>
      <imkl:bestandLocatie>bronnen/KL1081/brief.pdf</imkl:bestandLocatie>
    </imkl:Bijlage>
  </gml:featureMember>
</gml:FeatureCollection>"#;

    #[test]
    fn ev_areas_details_and_attachments() {
        let x = parse(XML).unwrap();
        assert_eq!((x.count("eis_voorzorgsmaatregel"), x.count("extra_detailinfo"), x.attachments.len()), (1, 1, 2));
        let ev = &x.areas[0];
        assert_eq!((ev.value.as_str(), ev.thema.as_str(), ev.operator.as_str()), ("aanwezigheidNetbeheerder", "gasHogeDruk", "KL1031"));
        assert_eq!(ev.polygons.len(), 1);
        assert_eq!(ev.polygons[0].len(), 2, "outer ring and one hole");
        assert_eq!(ev.polygons[0][0][1], [140.0, 400.0]);
        let d = &x.areas[1];
        assert_eq!((d.value.as_str(), d.file.as_deref(), d.points.clone()), ("huisaansluiting", Some("bronnen/KL1104/schets.pdf"), vec![[105.0, 405.0]]));
        assert_eq!((x.attachments[0].kind.as_str(), x.attachments[0].operator.as_str()), (THEME_DETAIL, "KL1104"));
        assert_eq!((x.attachments[1].kind.as_str(), x.attachments[1].operator.as_str()), ("algemeen", "KL1081"));
    }

    #[test]
    fn the_gis2bim_sample_delivery() {
        let p = Path::new("/home/aia10/Documenten/GIS2BIM/supportfiles/Sandbox/KLIC/Levering_21O072584_1.zip");
        if !p.exists() {
            return;
        }
        let x = read(p).unwrap();
        assert_eq!((x.attachments.iter().filter(|a| a.kind != THEME_DETAIL).count(), x.count("extra_detailinfo")), (14, 4));
        let dir = std::env::temp_dir().join(format!("oi-klic-bijlage-{}", std::process::id()));
        let f = attachment_file(p, &x.attachments[0].path, &dir).unwrap();
        assert!(std::fs::read(&f).unwrap().starts_with(b"%PDF"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn attachment_paths_stay_inside_the_delivery() {
        assert!(attachment_file(Path::new("x.zip"), "../../etc/passwd", Path::new("/tmp")).is_err());
    }

    const UNSAFE: [&str; 4] = ["bronnen/KL1081/run.bat", "bronnen/KL1081/setup.exe", "bronnen/KL1081/macro.docm", "bronnen/KL1081/geen-type"];

    #[test]
    fn attachments_open_only_as_documents_and_images() {
        let dir = std::env::temp_dir().join(format!("oi-klic-open-xml-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bronnen/KL1081")).unwrap();
        let delivery = dir.join("GI_gebiedsinformatielevering_1_1_V2.xml");
        for rel in UNSAFE.iter().chain(&["bronnen/KL1081/brief.pdf", "bronnen/KL1081/schets.PNG", "bronnen/KL1081/foto.jpeg"]) {
            std::fs::write(dir.join(rel), b"x").unwrap();
        }
        for rel in UNSAFE {
            assert!(attachment_file(&delivery, rel, &dir.join("out")).is_err(), "{rel} must not be opened");
        }
        for rel in ["bronnen/KL1081/brief.pdf", "bronnen/KL1081/schets.PNG", "bronnen/KL1081/foto.jpeg"] {
            assert_eq!(attachment_file(&delivery, rel, &dir.join("out")).unwrap(), dir.canonicalize().unwrap().join(rel));
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn unsafe_attachments_are_not_extracted_from_the_zip() {
        let dir = std::env::temp_dir().join(format!("oi-klic-open-zip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let delivery = dir.join("Levering_1_1.zip");
        {
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&delivery).unwrap());
            for rel in UNSAFE.iter().chain(&["bronnen/KL1081/brief.pdf"]) {
                zip.start_file(*rel, zip::write::SimpleFileOptions::default()).unwrap();
                zip.write_all(b"@echo off").unwrap();
            }
            zip.finish().unwrap();
        }
        let out = dir.join("out");
        for rel in UNSAFE {
            assert!(attachment_file(&delivery, rel, &out).is_err(), "{rel} must not be extracted");
        }
        let extracted: Vec<_> = std::fs::read_dir(&out).into_iter().flatten().flatten().flat_map(|d| std::fs::read_dir(d.path().join("bronnen/KL1081")).into_iter().flatten().flatten()).map(|f| f.file_name()).collect();
        assert!(extracted.is_empty(), "extracted: {extracted:?}");
        assert!(attachment_file(&delivery, "bronnen/KL1081/brief.pdf", &out).unwrap().ends_with("bronnen/KL1081/brief.pdf"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn open_file_refuses_programs_and_scripts() {
        for name in ["run.bat", "setup.exe", "x.cmd", "x.js", "x.lnk", "geen-type"] {
            assert!(open_file(&std::env::temp_dir().join(name)).is_err(), "{name}");
        }
    }

    #[test]
    fn a_pdf_in_an_ordinary_project_folder_opens() {
        let dir = std::env::temp_dir().join(format!("oi-klic-open-Infra & Water 100% (R&D)!-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bronnen/KL1081")).unwrap();
        std::fs::write(dir.join("bronnen/KL1081/brief & bijlage.pdf"), b"%PDF").unwrap();
        let delivery = dir.join("GI_gebiedsinformatielevering_1_1_V2.xml");
        let file = attachment_file(&delivery, "bronnen/KL1081/brief & bijlage.pdf", &dir.join("out")).unwrap();
        assert_eq!(file, dir.canonicalize().unwrap().join("bronnen/KL1081/brief & bijlage.pdf"));
        #[cfg(not(windows))]
        {
            let command = viewer(&file).unwrap();
            assert_eq!(command.get_program(), if cfg!(target_os = "macos") { "open" } else { "xdg-open" });
            assert_eq!(command.get_args().collect::<Vec<_>>(), [file.as_os_str()]);
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
