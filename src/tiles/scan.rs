//! A first look at the world: which chunks there are, whether they changed since the last run,
//! how high they reach, and where their chests, spawners and other sought blocks are.

use std::collections::HashMap;
use std::path::Path;

use rayon::prelude::*;

use super::codec::{Reader, Writer};
use super::geometry::Terrain;
use crate::chunk::{Chunk, Loaded};
use crate::nbt::Tag;
use crate::region::{self, Region};
use crate::render::{Grid, Options, Stats};
use crate::volume;
use crate::world::{Area, RegionFile};

/// A chunk's place, in chunks.
pub type ChunkPlace = (i32, i32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Heights {
    /// Of its highest block.
    pub top: i16,
    /// Below the last block shown.
    pub low: i16,
    /// The mean of its columns' highest blocks.
    pub surface: i16,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScannedChunk {
    /// Changes each time the game saves the chunk.
    pub stamp: i64,
    /// `None` when there is nothing to draw.
    pub heights: Option<Heights>,
    /// Its heights without the buildings added.
    pub bare: Option<Heights>,
    /// Sought blocks: their name's place in [`Scan::names`], and theirs in the world.
    pub found: Vec<(u32, [i32; 3])>,
}

#[derive(Default, PartialEq, Debug)]
pub struct Scan {
    /// What the scan depends on besides the world: another makes it useless.
    key: String,
    pub names: Vec<String>,
    pub chunks: HashMap<ChunkPlace, ScannedChunk>,
}

/// Blocks to look for besides those that keep data (chests, spawners, signs…), which the game
/// lists itself. `*` stands for any text.
#[derive(Debug, Clone, Default)]
pub struct Sought(pub Vec<String>);

impl Sought {
    fn matches(&self, name: &str) -> bool {
        let name = short_name(name);
        self.0.iter().any(|pattern| matches_pattern(short_name(pattern), name))
    }
}

fn short_name(name: &str) -> &str {
    name.strip_prefix("minecraft:").unwrap_or(name)
}

fn matches_pattern(pattern: &str, name: &str) -> bool {
    let Some((start, rest)) = pattern.split_once('*') else { return pattern == name };
    let Some(after) = name.strip_prefix(start) else { return false };
    (0..=after.len()).filter(|&i| after.is_char_boundary(i)).any(|i| matches_pattern(rest, &after[i..]))
}

impl Scan {
    /// Only opens the chunks that changed since `old`.
    pub fn of_world(files: &[RegionFile], area: Option<Area>, options: Options, sought: Option<&Sought>, old: Option<Scan>) -> (Scan, Stats) {
        let key = format!("2 {:?} {} {}", options.max_y, options.cut, sought.map_or("-".to_owned(), |sought| sought.0.join(",")));
        let old = old.filter(|old| old.key == key).unwrap_or_default();
        let by_region: Vec<_> = files
            .par_iter()
            .map(|(path, x, z)| scan_region(path, (*x, *z), area, options, sought, &old))
            .collect();

        let mut scan = Scan { key, names: old.names, ..Scan::default() };
        let mut ids: HashMap<String, u32> = scan.names.iter().enumerate().map(|(i, name)| (name.clone(), i as u32)).collect();
        let (mut stats, mut unchanged) = (Stats::default(), old.chunks);
        for (read, kept, region_stats) in by_region {
            stats.merge(region_stats);
            scan.chunks.extend(kept.into_iter().filter_map(|place| unchanged.remove_entry(&place)));
            for (place, chunk, names) in read {
                let found = chunk.found.iter().map(|&(name, at)| {
                    let name = &names[name as usize];
                    let id = *ids.entry(name.clone()).or_insert_with(|| {
                        scan.names.push(name.clone());
                        scan.names.len() as u32 - 1
                    });
                    (id, at)
                });
                let found = found.collect();
                scan.chunks.insert(place, ScannedChunk { found, ..chunk });
            }
        }
        (scan, stats)
    }

    /// Of a schematic already read, whose content gives `stamp`.
    pub fn of_grid(grid: &Grid, stamp: i64) -> Scan {
        let mut scan = Scan::default();
        let column_top = |x: usize, z: usize| match &grid.volume {
            Some(volume) => volume.top(x as i32, z as i32),
            None => grid.get(x, z).map(|column| column.height),
        };
        let mut tops: HashMap<ChunkPlace, Vec<i32>> = HashMap::new();
        for z in 0..grid.height {
            for x in 0..grid.width {
                let place = ((grid.origin_x + x as i32).div_euclid(16), (grid.origin_z + z as i32).div_euclid(16));
                tops.entry(place).or_default().extend(column_top(x, z));
            }
        }
        let low = grid.volume.as_ref().map_or(0, |volume| volume.y_min) as i16;
        for (place, tops) in tops {
            let heights = tops.iter().max().map(|&top| Heights {
                top: top as i16,
                low,
                surface: (tops.iter().sum::<i32>() / tops.len() as i32) as i16,
            });
            scan.chunks.insert(place, ScannedChunk { stamp, heights, bare: heights, found: Vec::new() });
        }
        scan
    }

    /// The drawable chunks and their heights.
    pub fn drawn(&self) -> impl Iterator<Item = (ChunkPlace, Heights)> + '_ {
        self.chunks.iter().filter_map(|(&place, chunk)| Some((place, chunk.heights?)))
    }

    /// The lowest and highest blocks of the world, rounded, whatever the buildings added: the
    /// haze depends on them, and with it every tile.
    pub fn bounds(&self) -> (i32, i32) {
        Terrain::new(self.chunks.iter().filter_map(|(&place, chunk)| Some((place, chunk.bare?)))).bounds
    }

    /// The first and last blocks along x then z, and the highest one, whatever the buildings added.
    pub fn extent(&self) -> [i32; 5] {
        let bare = self.chunks.iter().filter_map(|(&place, chunk)| Some((place, chunk.bare?)));
        let extent = bare.fold([i32::MAX, i32::MIN, i32::MAX, i32::MIN, i32::MIN], |[x0, x1, z0, z1, top], ((x, z), heights)| {
            [x0.min(x * 16), x1.max(x * 16 + 15), z0.min(z * 16), z1.max(z * 16 + 15), top.max(heights.top as i32)]
        });
        if extent[0] > extent[1] { [0; 5] } else { extent }
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        let mut out = Writer::default();
        out.text(&self.key);
        out.number(self.names.len() as i64);
        self.names.iter().for_each(|name| out.text(name));
        out.number(self.chunks.len() as i64);
        for (&(x, z), chunk) in &self.chunks {
            [x as i64, z as i64, chunk.stamp].into_iter().for_each(|number| out.number(number));
            save_heights(&mut out, chunk.heights);
            save_heights(&mut out, chunk.bare);
            out.number(chunk.found.len() as i64);
            for (name, at) in &chunk.found {
                out.number(*name as i64);
                at.iter().for_each(|&c| out.number(c as i64));
            }
        }
        out.save(path)
    }

    /// `None` without a file, or with a damaged one.
    pub fn load(path: &Path) -> Option<Scan> {
        let data = std::fs::read(path).ok()?;
        let mut input = Reader(&data);
        let key = input.text()?;
        let names: Vec<String> = (0..input.count()?).map(|_| input.text()).collect::<Option<_>>()?;
        let mut chunks = HashMap::new();
        for _ in 0..input.count()? {
            let place = (input.int()?, input.int()?);
            let stamp = input.number()?;
            let (heights, bare) = (load_heights(&mut input)?, load_heights(&mut input)?);
            let mut found = Vec::new();
            for _ in 0..input.count()? {
                let name = u32::try_from(input.number()?).ok().filter(|&name| (name as usize) < names.len())?;
                found.push((name, [input.int()?, input.int()?, input.int()?]));
            }
            chunks.insert(place, ScannedChunk { stamp, heights, bare, found });
        }
        Some(Scan { key, names, chunks })
    }
}

pub fn save_heights(out: &mut Writer, heights: Option<Heights>) {
    out.number(heights.is_some() as i64);
    if let Some(Heights { top, low, surface }) = heights {
        [top, low, surface].into_iter().for_each(|height| out.number(height as i64));
    }
}

/// `None` when the file is damaged.
pub fn load_heights(input: &mut Reader) -> Option<Option<Heights>> {
    if input.number()? == 0 {
        return Some(None);
    }
    let mut height = || i16::try_from(input.number()?).ok();
    Some(Some(Heights { top: height()?, low: height()?, surface: height()? }))
}

/// The stamp of a chunk that could not be read.
const UNREAD: i64 = 0;

type Read = Vec<(ChunkPlace, ScannedChunk, Vec<String>)>;

/// The chunks read again, and the places of those that did not change.
fn scan_region(
    path: &Path,
    (x, z): (i32, i32),
    area: Option<Area>,
    options: Options,
    sought: Option<&Sought>,
    old: &Scan,
) -> (Read, Vec<ChunkPlace>, Stats) {
    let mut stats = Stats::default();
    // What cannot be read now may be next time: the map keeps what it shows until then.
    let known = || old.chunks.keys().copied().filter(|place| (place.0 >> 5, place.1 >> 5) == (x, z)).collect::<Vec<_>>();
    let is_missing = options.buildings.is_some() && !path.exists();
    let blocks = match if is_missing { Ok(Vec::new()) } else { region::chunk_stamps(path) } {
        Ok(stamps) => stamps,
        Err(error) => {
            stats.errors.push(format!("{error:#}"));
            return (Vec::new(), known(), stats);
        }
    };
    let entities = region::entities_path(path).and_then(|path| region::chunk_stamps(&path).ok());
    let (mut kept, mut changed) = (Vec::new(), Vec::new());
    for i in 0..1024 {
        let place = (x * 32 + (i % 32) as i32, z * 32 + (i / 32) as i32);
        let stamp = blocks.get(i).copied().unwrap_or(0);
        let added = options.buildings.and_then(|buildings| buildings.stamp(place));
        if (stamp == 0 && added.is_none()) || area.is_some_and(|area| !area.touches_chunk(place.0, place.1)) {
            continue;
        }
        let entities = entities.as_ref().and_then(|stamps| stamps.get(i)).copied().unwrap_or(0);
        let stamp = (stamp ^ entities.rotate_left(29).wrapping_mul(0x9E37_79B9_7F4A_7C15)) as i64 ^ added.unwrap_or(0);
        match old.chunks.get(&place) {
            Some(chunk) if chunk.stamp == stamp => kept.push(place),
            _ => changed.push((i, place, stamp)),
        }
    }
    if changed.is_empty() {
        return (Vec::new(), kept, stats);
    }
    let wanted: Vec<bool> = (0..1024).map(|i| changed.binary_search_by_key(&i, |(i, ..)| *i).is_ok()).collect();
    let open = || Region::open_only(path, x, z, |chunk_x, chunk_z| wanted[chunk_z * 32 + chunk_x]);
    let region = match if is_missing { Ok(Region::empty(x, z)) } else { open() } {
        Ok(region) => region,
        Err(error) => {
            stats.errors.push(format!("{error:#}"));
            return (Vec::new(), known(), stats);
        }
    };
    let read: Vec<_> = changed
        .into_par_iter()
        .map(|(i, place, stamp)| {
            let mut stats = Stats::default();
            let mut scanned = ScannedChunk { stamp, heights: None, bare: None, found: Vec::new() };
            let mut names = Vec::new();
            let mut read = None;
            match region.chunk(i % 32, i / 32).map(|root| root.map(|root| (Chunk::from_nbt(&root, None), root))) {
                Ok(Some((Loaded::Ready(chunk), root))) => {
                    scanned.bare = heights_of(&chunk, options);
                    read = Some((chunk, root));
                }
                Ok(Some((Loaded::Unfinished, _))) => stats.unfinished += 1,
                Ok(Some((Loaded::Unsupported, _))) => stats.unsupported += 1,
                Ok(None) => {}
                Err(error) => {
                    stats.errors.push(format!("{}: {error:#}", path.display()));
                    scanned.stamp = UNREAD;
                    return (stats, (place, scanned, names));
                }
            }
            scanned.heights = scanned.bare;
            if let Some(buildings) = options.buildings.filter(|buildings| buildings.stamp(place).is_some()) {
                read = buildings.add_to(place, read, None);
                scanned.heights = read.as_ref().and_then(|(chunk, _)| heights_of(chunk, options));
            }
            if let Some((chunk, root)) = &read {
                stats.chunks += 1;
                if let Some(sought) = sought {
                    (scanned.found, names) = find(chunk, root, place, sought);
                }
            }
            (stats, (place, scanned, names))
        })
        .collect();
    let mut chunks = Vec::new();
    for (chunk_stats, (place, chunk, names)) in read {
        stats.merge(chunk_stats);
        if chunk.stamp == UNREAD && old.chunks.contains_key(&place) {
            kept.push(place);
        } else {
            chunks.push((place, chunk, names));
        }
    }
    (chunks, kept, stats)
}

fn heights_of(chunk: &Chunk, options: Options) -> Option<Heights> {
    let (mut top, mut low, mut sum, mut count) = (i32::MIN, i32::MAX, 0, 0);
    for i in 0..256 {
        let (x, z) = (i % 16, i / 16);
        let start = options.max_y.unwrap_or_else(|| chunk.top_y(x, z));
        let Some(measure) = volume::measure(chunk, (x, z), start, options.max_y.is_some() && !options.cut) else { continue };
        top = top.max(measure.top());
        low = low.min(measure.lowest_shown());
        sum += measure.top();
        count += 1;
    }
    // Without the textures, the tallest plants may be missed.
    (count > 0).then(|| Heights { top: (top + 2) as i16, low: low as i16, surface: (sum / count) as i16 })
}

/// The sought blocks, and their names.
fn find(chunk: &Chunk, root: &Tag, (chunk_x, chunk_z): ChunkPlace, sought: &Sought) -> (Vec<(u32, [i32; 3])>, Vec<String>) {
    let (mut found, mut names): (Vec<(u32, [i32; 3])>, Vec<String>) = (Vec::new(), Vec::new());
    let mut add = |name: String, at: [i32; 3]| {
        let id = names.iter().position(|known| *known == name).unwrap_or_else(|| {
            names.push(name);
            names.len() - 1
        });
        found.push((id as u32, at));
    };
    let level = root.get("Level").unwrap_or(root);
    let with_data = ["block_entities", "TileEntities"].into_iter().find_map(|key| level.get(key)).and_then(Tag::as_list);
    for entity in with_data.unwrap_or_default() {
        let coordinate = |key: &str| entity.get(key).and_then(Tag::as_i64).map(|c| c as i32);
        let (Some(id), Some(x), Some(y), Some(z)) =
            (entity.get("id").and_then(Tag::as_str), coordinate("x"), coordinate("y"), coordinate("z"))
        else {
            continue;
        };
        add(entity_name(id), [x, y, z]);
    }
    if !sought.0.is_empty() {
        for (x, y, z) in chunk.find_blocks(|name| sought.matches(name)) {
            let Some((name, _)) = chunk.state(x, y, z) else { continue };
            add(short_name(name).to_owned(), [chunk_x * 16 + x as i32, y, chunk_z * 16 + z as i32]);
        }
    }
    // A chest sought by name is listed once.
    found.sort_unstable();
    found.dedup();
    (found, names)
}

/// `MobSpawner`, as the game wrote names before 1.11, becomes `mob_spawner`.
fn entity_name(id: &str) -> String {
    let name = short_name(id);
    let mut out = String::with_capacity(name.len() + 2);
    for (i, c) in name.char_indices() {
        if c.is_ascii_uppercase() && i > 0 && !out.ends_with('_') {
            out.push('_');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_stand_for_any_text() {
        let sought = Sought(vec!["*_ore".into(), "minecraft:beacon".into(), "oak*door".into()]);
        for name in ["minecraft:iron_ore", "deepslate_gold_ore", "minecraft:beacon", "oak_trapdoor", "oak_door"] {
            assert!(sought.matches(name), "{name}");
        }
        for name in ["minecraft:ore_block", "minecraft:beacons", "dark_oak_door"] {
            assert!(!sought.matches(name), "{name}");
        }
    }

    #[test]
    fn old_names_are_spelled_like_new_ones() {
        assert_eq!(entity_name("minecraft:trapped_chest"), "trapped_chest");
        assert_eq!(entity_name("MobSpawner"), "mob_spawner");
        assert_eq!(entity_name("mod:big_chest"), "mod:big_chest");
    }

    #[test]
    fn scans_are_read_back() {
        let heights = Some(Heights { top: 80, low: -64, surface: 71 });
        let bare = Some(Heights { top: 75, low: -64, surface: 70 });
        let chunk = |heights, found| ScannedChunk { stamp: -5_000_000_000, heights, bare, found };
        let chunks = HashMap::from([((-3, 7), chunk(heights, vec![(0, [-40, 12, 118])])), ((1, 1), chunk(None, Vec::new()))]);
        let scan = Scan { key: "k".into(), names: vec!["chest".into()], chunks };
        let path = std::env::temp_dir().join(format!("ourea-scan-{}.bin", std::process::id()));
        scan.save(&path).unwrap();
        let read = Scan::load(&path);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(read, Some(scan));
    }
}
