use std::collections::HashMap;
use std::io::Cursor;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tiff::decoder::{Decoder, DecodingResult, Limits};
use tiff::tags::Tag;

use super::Refusal;
use crate::gis::crs::XY;
use crate::lang::tr;

const RETRY_AFTER: Duration = Duration::from_secs(60);
const RASTER_TYPE_KEY: u64 = 1025;
const PIXEL_IS_POINT: u64 = 2;

struct Piece {
    west: f64,
    north: f64,
    step: XY,
    size: [usize; 2],
    values: Vec<f32>,
}

impl Piece {
    fn at(&self, [lon, lat]: XY) -> Option<f64> {
        let turned = [lon, lon + 360.0, lon - 360.0].into_iter().map(|l| (l - self.west) / self.step[0]).find(|x| (0.0..=(self.size[0] - 1) as f64).contains(x))?;
        let down = (self.north - lat) / self.step[1];
        if !(0.0..=(self.size[1] - 1) as f64).contains(&down) {
            return None;
        }
        let (column, row) = ((turned as usize).min(self.size[0].saturating_sub(2)), (down as usize).min(self.size[1].saturating_sub(2)));
        let (x, y) = (turned - column as f64, down - row as f64);
        let mut sum = 0.0;
        for (dx, dy, weight) in [(0, 0, (1.0 - x) * (1.0 - y)), (1, 0, x * (1.0 - y)), (0, 1, (1.0 - x) * y), (1, 1, x * y)] {
            if weight > 0.0 {
                sum += weight * f64::from(*self.values.get((row + dy) * self.size[0] + column + dx)?);
            }
        }
        sum.is_finite().then_some(sum)
    }
}

pub struct Grid(Vec<Piece>);

impl Grid {
    fn read(bytes: &[u8]) -> Result<Grid, String> {
        let failed = |e: tiff::TiffError| e.to_string();
        let mut file = Decoder::new(Cursor::new(bytes)).map_err(failed)?.with_limits(Limits::unlimited());
        let mut pieces = Vec::new();
        loop {
            let (width, height) = file.dimensions().map_err(failed)?;
            let number = |file: &mut Decoder<_>, tag: u16| file.get_tag_ascii_string(Tag::Unknown(tag)).ok().and_then(|s| s.trim_matches(['\0', ' ']).parse::<f64>().ok());
            let empty = number(&mut file, 42113);
            let step = file.get_tag_f64_vec(Tag::ModelPixelScaleTag).map_err(failed)?;
            let tie = file.get_tag_f64_vec(Tag::ModelTiepointTag).map_err(failed)?;
            let keys = file.get_tag_u64_vec(Tag::GeoKeyDirectoryTag).map_err(failed)?;
            let centred = keys.chunks_exact(4).any(|k| k[0] == RASTER_TYPE_KEY && k[3] == PIXEL_IS_POINT);
            let edge = if centred { 0.0 } else { 0.5 };
            let values = match file.read_image().map_err(failed)? {
                DecodingResult::F32(v) => v,
                DecodingResult::F64(v) => v.into_iter().map(|v| v as f32).collect(),
                _ => return Err(tr("geen raster met kommagetallen", "not a grid of decimals").into()),
            };
            let size = [width as usize, height as usize];
            let bands = values.len() / (size[0] * size[1]).max(1);
            if step.len() < 2 || tie.len() < 5 || bands == 0 {
                return Err(tr("zonder plaats", "without a position").into());
            }
            let known = |v: &f32| if empty.is_some_and(|e| e as f32 == *v) { f32::NAN } else { *v };
            pieces.push(Piece {
                west: tie[3] + (edge - tie[0]) * step[0],
                north: tie[4] - (edge - tie[1]) * step[1],
                step: [step[0], step[1]],
                size,
                values: values.iter().step_by(bands).map(known).collect(),
            });
            if !file.more_images() {
                return Ok(Grid(pieces));
            }
            file.next_image().map_err(failed)?;
        }
    }

    fn at(&self, place: XY) -> Option<f64> {
        self.0.iter().rev().find_map(|p| p.at(place))
    }
}

fn fetched(file: &str) -> Result<Grid, String> {
    let folder = crate::gis::servers::config_dir().join("proj-grids");
    let path = folder.join(file);
    if let Some(grid) = std::fs::read(&path).ok().and_then(|b| Grid::read(&b).ok()) {
        return Ok(grid);
    }
    crate::bridge::push_info(&format!("{} {file} …", tr("Correctiegrid ophalen:", "Downloading correction grid:")));
    let bytes = crate::gis::http::download(&format!("https://cdn.proj.org/{file}"), &|_, _| true)?;
    let grid = Grid::read(&bytes)?;
    keep(&folder, &path, &bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(grid)
}

fn keep(folder: &Path, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    let part = path.with_extension(format!("{}.part", uuid::Uuid::new_v4()));
    std::fs::write(&part, bytes)?;
    std::fs::rename(part, path)
}

type Kept = Result<Arc<Grid>, (String, Instant)>;

pub fn value(file: &'static str, place: XY) -> Result<Option<f64>, Refusal> {
    static GRIDS: Mutex<Option<HashMap<&'static str, Kept>>> = Mutex::new(None);
    let mut grids = GRIDS.lock().unwrap();
    let grids = grids.get_or_insert_default();
    if grids.get(file).is_none_or(|kept| matches!(kept, Err((_, at)) if at.elapsed() > RETRY_AFTER)) {
        grids.insert(file, fetched(file).map(Arc::new).map_err(|why| (why, Instant::now())));
    }
    match &grids[file] {
        Ok(grid) => Ok(grid.at(place)),
        Err((why, _)) => Err(Refusal::Unfetched(why.clone())),
    }
}
