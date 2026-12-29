use std::collections::HashMap;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::ops::Range;

use laz::record::{LayeredPointRecordDecompressor, RecordDecompressor};

type Voxel = (i32, [i32; 3]);

const ENTRY: usize = 32;
const PAGE: i32 = -1;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Node {
    pub level: usize,
    pub offset: u64,
    pub bytes: u64,
    pub points: u64,
}

pub struct Index {
    pub spacing: f64,
    header: las::Header,
    chunks: laz::LazVlr,
    lowest_corner: [f64; 3],
    side: f64,
    nodes: HashMap<Voxel, Node>,
}

impl Index {
    pub fn read(source: &mut (impl Read + Seek)) -> Result<Index, String> {
        let header = las::Header::new(&mut *source).map_err(|e| e.to_string())?;
        let info = header.all_vlrs().find(|v| v.user_id.eq_ignore_ascii_case("copc") && v.record_id == 1).ok_or("no COPC index")?;
        let word = |i: usize| info.data.get(i * 8..i * 8 + 8).and_then(|b| b.try_into().ok()).ok_or("COPC index too short");
        let number = |i: usize| word(i).map(f64::from_le_bytes);
        let (centre, half, spacing) = ([number(0)?, number(1)?, number(2)?], number(3)?, number(4)?);
        let mut pages = vec![(word(5).map(u64::from_le_bytes)?, word(6).map(u64::from_le_bytes)?)];
        let mut nodes = HashMap::new();
        while let Some((offset, bytes)) = pages.pop() {
            for (voxel, node) in read_page(source, offset, bytes).map_err(|e| e.to_string())? {
                match node {
                    Entry::Page { offset, bytes } => pages.push((offset, bytes)),
                    Entry::Node(node) => {
                        nodes.insert(voxel, node);
                    }
                }
            }
        }
        let chunks = header.laz_vlr().map_err(|e| e.to_string())?;
        let lowest_corner = centre.map(|c| c - half);
        let side = (centre[0] + half) - lowest_corner[0];
        Ok(Index { spacing, header, chunks, lowest_corner, side, nodes })
    }

    pub fn header(&self) -> &las::Header {
        &self.header
    }

    pub fn nodes(&self, levels: usize, within: Option<&las::Bounds>) -> Vec<Node> {
        let mut found = Vec::new();
        let mut open: Vec<Voxel> = vec![(0, [0; 3])];
        while let Some(voxel) = open.pop() {
            let Some(node) = self.nodes.get(&voxel).filter(|node| node.level < levels) else { continue };
            if within.is_some_and(|area| !self.touches(voxel, area)) {
                continue;
            }
            let (level, at) = voxel;
            open.extend((0..8).map(|child| (level + 1, std::array::from_fn(|axis| (at[axis] << 1) | ((child >> axis) & 1)))));
            if node.points > 0 {
                found.push(*node);
            }
        }
        found.sort_unstable_by_key(|node| node.offset);
        found
    }

    pub fn points_per_level(&self, area: &las::Bounds) -> Vec<u64> {
        let file = self.header.bounds();
        let (from, to) = ([file.min.x, file.min.y], [file.max.x, file.max.y]);
        let (west_south, east_north) = ([area.min.x, area.min.y], [area.max.x, area.max.y]);
        let mut per_level: Vec<f64> = Vec::new();
        for (&(level, at), node) in self.nodes.iter().filter(|(voxel, node)| node.points > 0 && self.touches(**voxel, area)) {
            let side = self.side / 2f64.powi(level);
            let share: f64 = (0..2).map(|axis| {
                let edge = self.lowest_corner[axis] + at[axis] as f64 * side;
                let (low, high) = (edge.max(from[axis]), (edge + side).min(to[axis]));
                let inside = high.min(east_north[axis]) - low.max(west_south[axis]);
                if high > low { (inside / (high - low)).clamp(0.0, 1.0) } else { 1.0 }
            }).product();
            per_level.resize(per_level.len().max(node.level + 1), 0.0);
            per_level[node.level] += node.points as f64 * share;
        }
        per_level.into_iter().map(|points| points.ceil() as u64).collect()
    }

    fn touches(&self, (level, at): Voxel, area: &las::Bounds) -> bool {
        let side = self.side / 2f64.powi(level);
        let (lowest, highest) = ([area.min.x, area.min.y, area.min.z], [area.max.x, area.max.y, area.max.z]);
        (0..3).all(|axis| {
            let edge = |cells: i32| self.lowest_corner[axis] + cells as f64 * side;
            edge(at[axis] + 1) >= lowest[axis] && edge(at[axis]) <= highest[axis]
        })
    }

    pub fn points<T>(&self, node: &Node, packed: &[u8], within: Option<&las::Bounds>, read: impl Fn(las::Point) -> T) -> Result<Vec<T>, String> {
        let transforms = self.header.transforms();
        let corner = |v: las::Vector<f64>| [(transforms.x, v.x), (transforms.y, v.y), (transforms.z, v.z)].map(|(t, v)| ((v - t.offset) / t.scale).round() as i32);
        let area = within.map(|area| (corner(area.min), corner(area.max)));
        let mut unpacker = LayeredPointRecordDecompressor::new(Cursor::new(packed));
        unpacker.set_fields_from(self.chunks.items()).map_err(|e| e.to_string())?;
        let mut record = vec![0u8; self.chunks.items_size() as usize];
        let mut points = Vec::new();
        for _ in 0..node.points {
            unpacker.decompress_next(&mut record).map_err(|e| e.to_string())?;
            let raw = las::raw::Point::read_from(record.as_slice(), self.header.point_format()).map_err(|e| e.to_string())?;
            let at = [raw.x, raw.y, raw.z];
            if area.is_none_or(|(lowest, highest)| (0..3).all(|axis| (lowest[axis]..=highest[axis]).contains(&at[axis]))) {
                points.push(read(las::Point::new(raw, transforms)));
            }
        }
        Ok(points)
    }
}

pub fn runs(nodes: &[Node], largest: u64) -> Vec<Range<usize>> {
    let mut runs: Vec<Range<usize>> = Vec::new();
    for (i, node) in nodes.iter().enumerate() {
        match runs.last_mut() {
            Some(run) if node.offset + node.bytes - nodes[run.start].offset <= largest => run.end = i + 1,
            _ => runs.push(i..i + 1),
        }
    }
    runs
}

enum Entry {
    Page { offset: u64, bytes: u64 },
    Node(Node),
}

fn read_page(source: &mut (impl Read + Seek), offset: u64, bytes: u64) -> std::io::Result<Vec<(Voxel, Entry)>> {
    source.seek(SeekFrom::Start(offset))?;
    let mut page = Vec::new();
    if source.take(bytes).read_to_end(&mut page)? as u64 != bytes {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    let (entries, _) = page.as_chunks::<ENTRY>();
    Ok(entries
        .iter()
        .map(|entry| {
            let number = |at: usize| i32::from_le_bytes(std::array::from_fn(|i| entry[at + i]));
            let offset = u64::from_le_bytes(std::array::from_fn(|i| entry[16 + i]));
            let (level, bytes, points) = (number(0), u64::try_from(number(24)).unwrap_or(0), number(28));
            let voxel = (level, [number(4), number(8), number(12)]);
            match points {
                PAGE => (voxel, Entry::Page { offset, bytes }),
                _ => (voxel, Entry::Node(Node { level: usize::try_from(level).unwrap_or(0), offset, bytes, points: u64::try_from(points).unwrap_or(0) })),
            }
        })
        .collect())
}
