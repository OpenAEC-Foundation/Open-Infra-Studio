use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use ocs_plugin_api::host::codec::{CadDocument, DwgReader, DwgWriter, DxfReader, DxfVersion, DxfWriter, EntityType, Handle};
use ocs_plugin_api::host::TableOperation;
use uuid::Uuid;

use crate::bridge;
use crate::gis::crs::{self, Position};
use crate::gis::geodata::{self, GeoLocation};
use crate::gis::site::{unit_factor_for_insunits, Site};
use crate::lang::tr;
use crate::object_data::pieces;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Ifcx,
    Dwg,
    Dxf,
}

const IFCX: (Format, &str, &[&str]) = (Format::Ifcx, "IFCX", &["ifcx", "ifccad"]);
const EXCHANGE: [(Format, &str, &[&str]); 2] = [(Format::Dwg, "DWG", &["dwg"]), (Format::Dxf, "DXF", &["dxf"])];

fn readable() -> impl Iterator<Item = (Format, &'static str, &'static [&'static str])> {
    crate::settings::things().then_some(IFCX).into_iter().chain(EXCHANGE)
}

pub fn names() -> String {
    readable().map(|(_, name, _)| name).collect::<Vec<_>>().join(", ")
}

pub fn extensions() -> Vec<&'static str> {
    readable().flat_map(|(_, _, extensions)| extensions).copied().collect()
}

pub fn format(path: &Path) -> Option<Format> {
    let extension = path.extension()?.to_str()?;
    readable().find(|(_, _, extensions)| extensions.iter().any(|e| e.eq_ignore_ascii_case(extension))).map(|(format, ..)| format)
}

pub fn file() -> Result<PathBuf, String> {
    let path = bridge::target()
        .ok_or_else(|| tr("geen tekening actief", "no active drawing").to_string())?
        .doc_path
        .ok_or_else(|| tr("Sla de tekening eerst op.", "Save the drawing first.").to_string())?;
    match format(&path) {
        Some(_) => Ok(path),
        None => Err(unknown(&path)),
    }
}

fn unknown(path: &Path) -> String {
    format!("{}: {} {}", path.display(), tr("verwacht een tekening in", "expected a drawing in"), names())
}

fn save(path: &Path) -> Result<(), String> {
    if format(path) == Some(Format::Ifcx) {
        crate::things::schema::state()?;
    }
    bridge::change_table(TableOperation::DrawingSaveAs { path: path.to_string_lossy().into_owned() }).map_err(|e| format!("{}: {}: {e}", path.display(), tr("niet opgeslagen", "not saved"))).map(drop)
}

pub fn read(path: &Path) -> Result<CadDocument, String> {
    let fail = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    match format(path) {
        Some(Format::Dwg) => DwgReader::from_file(path).map_err(|e| fail(&e))?.read().map(with_texts_joined).map_err(|e| fail(&e)),
        Some(Format::Dxf) => DxfReader::from_file(path).map_err(|e| fail(&e))?.read().map(with_texts_joined).map_err(|e| fail(&e)),
        Some(Format::Ifcx) => {
            let folder = Scratch::new().map_err(|e| fail(&e))?;
            let copy = folder.0.join("project.dwg");
            convert(path, &copy)?;
            read(&copy)
        }
        None => Err(unknown(path)),
    }
}

pub fn exchange_file(path: PathBuf) -> Result<PathBuf, String> {
    let path = if path.extension().is_none() { path.with_extension("dwg") } else { path };
    match format(&path) {
        Some(Format::Dwg | Format::Dxf) => Ok(path),
        _ => Err(format!("{}: {}", path.display(), tr("exporteren kan naar DWG of DXF", "exporting goes to DWG or DXF"))),
    }
}

fn with_texts_joined(read: impl Into<CadDocument>) -> CadDocument {
    let mut doc = read.into();
    doc.entities_mut().for_each(pieces::join_texts);
    doc
}

pub fn write(doc: &CadDocument, path: &Path) -> Result<Format, String> {
    if doc.entities().any(pieces::has_long_text) {
        let mut stored = doc.clone();
        stored.entities_mut().for_each(pieces::split_texts);
        return write_as_it_is(&stored, path);
    }
    write_as_it_is(doc, path)
}

fn write_as_it_is(doc: &CadDocument, path: &Path) -> Result<Format, String> {
    let fail = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let path = exchange_file(path.to_path_buf())?;
    if format(&path) == Some(Format::Dxf) {
        DxfWriter::new(doc).write_to_file(&path).map_err(|e| fail(&e))?;
        Ok(Format::Dxf)
    } else {
        DwgWriter::write_to_file(&path, doc).map_err(|e| fail(&e))?;
        Ok(Format::Dwg)
    }
}

pub fn same_file(a: &Path, b: &Path) -> bool {
    a == b || a.canonicalize().ok().is_some_and(|a| b.canonicalize().ok() == Some(a))
}

fn convert(from: &Path, to: &Path) -> Result<(), String> {
    let fail = |e: &dyn std::fmt::Display| format!("{}: {e}", from.display());
    let done = Command::new(std::env::current_exe().map_err(|e| fail(&e))?)
        .arg("--export")
        .args([from, to])
        .args(["--target-version", "2018"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| fail(&e))?;
    if done.status.success() {
        return Ok(());
    }
    Err(fail(&refusal(&String::from_utf8_lossy(&done.stderr))))
}

fn refusal(stderr: &str) -> String {
    let said: Vec<&str> = stderr.lines().filter_map(|l| l.strip_prefix("export: ")).filter(|l| !l.contains("--allow-lossy")).collect();
    if said.is_empty() {
        return tr("Open CAD Studio kon het bestand niet omzetten", "Open CAD Studio could not convert the file").into();
    }
    said.join("\n")
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> std::io::Result<Scratch> {
        let path = std::env::temp_dir().join(format!("open-infra-{}", Uuid::new_v4().simple()));
        let mut folder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
        folder.create(&path)?;
        Ok(Scratch(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn import(from: &Path, opener: bridge::Opener) -> Result<String, String> {
    if !matches!(format(from), Some(Format::Dwg | Format::Dxf)) {
        return Err(format!("{}: {}", from.display(), tr("importeren kan uit DWG of DXF", "importing goes from DWG or DXF")));
    }
    let project = from.with_extension("ifcx");
    if project.exists() {
        return Err(format!("{} {}", project.display(), tr("bestaat al. Open dat project, of verplaats het eerst.", "already exists. Open that project, or move it first.")));
    }
    let located = read(from).ok().as_ref().and_then(located);
    convert(from, &project)?;
    opener.continue_in(&project)?;
    save(&project)?;
    crate::civiel::api::note("bestand", project.to_string_lossy().into_owned());
    let position = located.map_or_else(Position::not_known, |site| crs::position(&site.crs, &site.crs));
    Ok(position.follow(format!("{} {}.", tr("Geïmporteerd als project:", "Imported as project:"), project.display())))
}

fn located(doc: &CadDocument) -> Option<Site> {
    bridge::site_of_drawing(doc).or_else(|| {
        let unit = unit_factor_for_insunits(doc.header.insertion_units as i64);
        geodata::site_from(&GeoLocation::of_drawing(doc)?, unit).ok()
    })
}

pub fn export(to: Option<PathBuf>) -> Result<String, String> {
    let project = file()?;
    let to = exchange_file(to.unwrap_or_else(|| bridge::beside_drawing("export.dwg")))?;
    if same_file(&to, &project) {
        return Err(tr("De export kan niet over het project zelf heen.", "The export cannot replace the project itself.").into());
    }
    write(&on_screen()?, &to)?;
    crate::civiel::api::note("bestand", to.to_string_lossy().into_owned());
    Ok(format!("{} {}", tr("Kopie van de tekening opgeslagen:", "Copy of the drawing saved:"), to.display()))
}

pub fn on_screen() -> Result<CadDocument, String> {
    let mut doc = bridge::snapshot()?;
    if doc.entities().any(|e| matches!(e, EntityType::Solid3D(solid) if !solid.acis_data.has_data())) {
        return Err(tr(
            "in de tekening staat een 3D-lichaam dat nog niet is opgeslagen. Sla de tekening eerst op en probeer het opnieuw. Er is niets geschreven.",
            "the drawing holds a 3D solid that was not saved yet. Save the drawing first and try again. Nothing was written.",
        )
        .into());
    }
    let listed_twice: Vec<Handle> = doc.entities().filter(|e| matches!(e, EntityType::AttributeEntity(_))).map(|e| e.common().handle).collect();
    for attribute in listed_twice {
        doc.remove_entity_arc(attribute);
    }
    let references: HashMap<Handle, [Handle; 2]> = doc.block_records.iter().filter(|b| b.flags.is_xref || b.flags.is_xref_overlay).map(|b| (b.handle, [b.block_entity_handle, b.block_end_handle])).collect();
    let of_another_drawing: Vec<Handle> = doc
        .entities()
        .map(|e| e.common())
        .filter(|e| references.get(&e.owner_handle).is_some_and(|ends| !ends.contains(&e.handle)))
        .map(|e| e.handle)
        .collect();
    doc.remove_entities(of_another_drawing);
    if doc.version < DxfVersion::AC1012 {
        doc.version = DxfVersion::AC1032;
    }
    Ok(doc)
}
