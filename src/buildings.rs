//! Buildings added to a world as it is read: the world's files are never touched.
//!
//! They are listed in a JSON file, later ones replacing the blocks of those before:
//!
//! ```json
//! {
//!   "name": "Bob's island",
//!   "buildings": [
//!     { "schematic": "forge.schem", "x": 12, "y": 64, "z": -30, "rotation": 90, "name": "Forge" },
//!     { "block": "minecraft:oak_planks", "from": [0, 64, 0], "to": [8, 64, 0] }
//!   ]
//! }
//! ```
//!
//! `x`, `y`, `z` is where the lowest corner of the schematic goes once mirrored, then turned.
//! See [`Placement`] for the other settings.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use rayon::prelude::*;

use crate::chunk::{BlockState, Chunk, Loaded};
use crate::decor;
use crate::json::{self, Value};
use crate::nbt::Tag;
use crate::region::Region;
use crate::schematic::{Schematic, block_entity, state_of_string};
use crate::textures::Textures;
use crate::world::RegionFile;

const AIR: usize = 0;
/// Boxes of `from` and `to` larger than this are mistakes.
const MAX_BOX: i64 = 1 << 24;
/// How far entities may show from where they are, in blocks: half the largest painting.
const ENTITY_REACH: f64 = 2.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mirror {
    /// Swaps west and east.
    X,
    /// Swaps north and south.
    Z,
}

/// How a schematic is laid on the world.
#[derive(Debug, Clone, Default)]
pub struct Placement {
    /// Where its lowest corner goes, once mirrored and turned.
    pub corner: [i32; 3],
    /// Comes before the turn.
    pub mirror: Option<Mirror>,
    /// Quarter turns, clockwise seen from above.
    pub turns: u8,
    /// Its air digs the ground, instead of leaving it.
    pub air: bool,
    /// Places of the schematic, before any turn, that count as air.
    pub omit: HashSet<[i32; 3]>,
    /// Below 1, a building under construction: that share of the blocks it changes, the lowest
    /// first, and those it digs last.
    pub progress: Option<f64>,
}

/// A name to show on the map, in the middle of a building.
#[derive(Debug, Clone, PartialEq)]
pub struct Label {
    pub name: String,
    pub at: [f64; 3],
}

/// The schematics a JSON file of buildings refers to; none when it cannot be read.
pub fn schematics_of(path: &Path) -> Vec<PathBuf> {
    let root = fs::read_to_string(path).ok().and_then(|text| json::parse(text.trim_start_matches('\u{feff}')).ok());
    let list = root.as_ref().and_then(|root| root.get("buildings")?.as_array()).into_iter().flatten();
    let dir = path.parent().unwrap_or(Path::new(""));
    list.filter_map(|entry| Some(dir.join(entry.get("schematic")?.as_str()?))).collect()
}

/// Blocks to lay over those of a world.
#[derive(Default)]
pub struct Buildings {
    pub name: Option<String>,
    named: Vec<Named>,
    /// The first is air.
    states: Vec<BlockState>,
    chunks: HashMap<(i32, i32), Changes>,
}

struct Named {
    name: String,
    /// All that is laid: places and indices in [`Buildings::states`].
    blocks: Vec<([i32; 3], usize)>,
}

/// What changes in a chunk.
struct Changes {
    /// Tells changes apart.
    stamp: i64,
    /// Local places, from the lowest, and indices in [`Buildings::states`].
    blocks: Vec<((usize, i32, usize), usize)>,
    /// The block entities of these blocks.
    data: Vec<Tag>,
    /// The entities that reach into the chunk.
    entities: Vec<Tag>,
}

impl Buildings {
    pub fn read(path: &Path) -> Result<Buildings> {
        let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let dir = path.parent().unwrap_or(Path::new(""));
        Self::from_json(text.trim_start_matches('\u{feff}'), dir).with_context(|| format!("buildings of {}", path.display()))
    }

    /// Paths are relative to `dir`.
    fn from_json(text: &str, dir: &Path) -> Result<Buildings> {
        let root = json::parse(text)?;
        ensure_known(&root, &["name", "buildings"])?;
        let list = root.get("buildings").and_then(Value::as_array).context("no \"buildings\" list")?;
        let path_of = |entry: &Value| entry.get("schematic").and_then(Value::as_str).map(|path| dir.join(path));
        let paths: HashSet<PathBuf> = list.iter().filter_map(path_of).collect();
        let schematics: HashMap<PathBuf, Arc<Schematic>> = paths
            .into_par_iter()
            .map(|path| Schematic::read(&path).map(|schematic| (path, Arc::new(schematic))))
            .collect::<Result<_>>()?;

        let mut site = Site::default();
        for (i, entry) in list.iter().enumerate() {
            let added = match path_of(entry) {
                Some(path) => placement_of(entry).map(|placement| site.place(&schematics[&path], &placement)),
                None => add_box(&mut site, entry),
            };
            let blocks = added.with_context(|| format!("building {}", i + 1))?;
            if let Some(name) = entry.get("name").and_then(Value::as_str) {
                site.named.push(Named { name: name.to_owned(), blocks });
            }
        }
        let mut buildings = site.finish();
        buildings.name = root.get("name").and_then(Value::as_str).map(str::to_owned);
        Ok(buildings)
    }

    /// Where to show the names, over the world of `files`. Schematics often come with empty space
    /// and the land around: only the blocks that differ from the world tell where a building is.
    pub fn labels(&self, files: &[RegionFile]) -> Vec<Label> {
        let places = self.named.iter().flat_map(|named| &named.blocks).map(|([x, _, z], _)| (x >> 4, z >> 4)).collect();
        let world = chunks_of(files, &places);
        let is_changed = |&([x, y, z], state): &([i32; 3], usize)| {
            let there = world.get(&(x >> 4, z >> 4)).and_then(|chunk| chunk.state((x & 15) as usize, y, (z & 15) as usize));
            there.is_none_or(|(name, _)| name != self.states[state].name)
        };
        self.named
            .iter()
            .filter_map(|Named { name, blocks }| {
                let solid = || blocks.iter().filter(|(_, state)| *state != AIR);
                let at = middle_of(solid().filter(|block| is_changed(block)))
                    .or_else(|| middle_of(solid()))
                    .or_else(|| middle_of(blocks.iter()))?;
                Some(Label { name: name.clone(), at })
            })
            .collect()
    }

    /// The chunks that change.
    pub fn chunks(&self) -> impl Iterator<Item = (i32, i32)> + '_ {
        self.chunks.keys().copied()
    }

    /// Changes with what is added to the chunk; `None` when nothing is.
    pub fn stamp(&self, place: (i32, i32)) -> Option<i64> {
        self.chunks.get(&place).map(|changes| changes.stamp)
    }

    /// Adds the buildings to the chunk read at `place` and to its block entities, or makes one
    /// if there is none.
    pub fn add_to(&self, place: (i32, i32), read: Option<(Chunk, Tag)>, textures: Option<&Textures>) -> Option<(Chunk, Tag)> {
        let Some(changes) = self.chunks.get(&place) else { return read };
        let (mut chunk, mut root) = read.unwrap_or_else(|| (Chunk::empty(), Tag::Compound(HashMap::new())));
        chunk.set_blocks(&changes.blocks, &self.states, textures);

        let is_old = root.get("Level").is_some();
        let Tag::Compound(root_map) = &mut root else { return Some((chunk, root)) };
        let level = match root_map.get_mut("Level") {
            Some(Tag::Compound(level)) if is_old => level,
            _ => root_map,
        };
        let key = if level.contains_key("TileEntities") { "TileEntities" } else { "block_entities" };
        if !changes.entities.is_empty()
            && let Tag::List(entities) = level.entry("Entities".to_owned()).or_insert_with(|| Tag::List(Vec::new()))
        {
            entities.extend(changes.entities.iter().cloned());
        }
        let Tag::List(entities) = level.entry(key.to_owned()).or_insert_with(|| Tag::List(Vec::new())) else {
            return Some((chunk, root));
        };
        let covered: HashSet<(usize, i32, usize)> = changes.blocks.iter().map(|(at, _)| *at).collect();
        entities.retain(|entity| {
            let [x, y, z] = ["x", "y", "z"].map(|key| entity.get(key).and_then(Tag::as_i64).unwrap_or(0) as i32);
            !covered.contains(&(x.rem_euclid(16) as usize, y, z.rem_euclid(16) as usize))
        });
        entities.extend(changes.data.iter().cloned());
        Some((chunk, root))
    }
}

/// The chunks of a world at `places`, but those missing or damaged.
fn chunks_of(files: &[RegionFile], places: &HashSet<(i32, i32)>) -> HashMap<(i32, i32), Chunk> {
    let regions: HashSet<(i32, i32)> = places.iter().map(|(x, z)| (x >> 5, z >> 5)).collect();
    let files: Vec<&RegionFile> = files.iter().filter(|(_, x, z)| regions.contains(&(*x, *z))).collect();
    let read = files.into_par_iter().flat_map_iter(|(path, region_x, region_z)| {
        let place = move |x: usize, z: usize| (region_x * 32 + x as i32, region_z * 32 + z as i32);
        let region = Region::open_only(path, *region_x, *region_z, |x, z| places.contains(&place(x, z))).ok();
        let wanted = (0..1024).map(|i| (i % 32, i / 32)).filter(move |&(x, z)| places.contains(&place(x, z)));
        wanted.filter_map(move |(x, z)| match Chunk::from_nbt(&region.as_ref()?.chunk(x, z).ok()??, None) {
            Loaded::Ready(chunk) => Some((place(x, z), chunk)),
            _ => None,
        })
    });
    read.collect()
}

/// The median along each axis: a few blocks far away do not move it.
fn middle_of<'a>(blocks: impl Iterator<Item = &'a ([i32; 3], usize)>) -> Option<[f64; 3]> {
    let mut places: Vec<[i32; 3]> = blocks.map(|(at, _)| *at).collect();
    let half = places.len() / 2;
    (!places.is_empty()).then(|| {
        std::array::from_fn(|axis| places.select_nth_unstable_by_key(half, |at| at[axis]).1[axis] as f64 + 0.5)
    })
}

/// Typos would otherwise leave a building badly placed without a word.
fn ensure_known(value: &Value, keys: &[&str]) -> Result<()> {
    let entries = value.as_object().context("expected an object { … }")?;
    match entries.iter().find(|(key, _)| !keys.contains(&key.as_str())) {
        Some((key, _)) => bail!("unknown setting \"{key}\", expected one of: {}", keys.join(", ")),
        None => Ok(()),
    }
}

fn whole_number(value: &Value) -> Result<i32> {
    let number = value.as_f64().filter(|n| n.fract() == 0.0 && n.abs() <= 3e7);
    number.map(|n| n as i32).with_context(|| format!("expected a whole number, not {value:?}"))
}

fn place_of(value: &Value) -> Result<[i32; 3]> {
    let numbers: Vec<i32> = value.as_array().context("expected [x, y, z]")?.iter().map(whole_number).collect::<Result<_>>()?;
    numbers.try_into().ok().context("expected [x, y, z]")
}

fn placement_of(entry: &Value) -> Result<Placement> {
    ensure_known(entry, &["schematic", "name", "x", "y", "z", "rotation", "mirror", "air", "omit", "progress"])?;
    let coordinate = |key: &str| whole_number(entry.get(key).with_context(|| format!("missing \"{key}\""))?);
    let degrees = entry.get("rotation").map(whole_number).transpose()?.unwrap_or(0);
    ensure!(degrees % 90 == 0, "\"rotation\" is in degrees clockwise: 0, 90, 180 or 270");
    let mirror = match entry.get("mirror") {
        None | Some(Value::Null) => None,
        Some(Value::String(axis)) if axis == "x" => Some(Mirror::X),
        Some(Value::String(axis)) if axis == "z" => Some(Mirror::Z),
        _ => bail!("\"mirror\" is \"x\" (swaps west and east) or \"z\" (swaps north and south)"),
    };
    let air = match entry.get("air") {
        None => false,
        Some(Value::Bool(air)) => *air,
        _ => bail!("\"air\" is true or false"),
    };
    let progress = entry.get("progress").map(|value| value.as_f64().context("\"progress\" is a number from 0 to 1")).transpose()?;
    Ok(Placement {
        corner: [coordinate("x")?, coordinate("y")?, coordinate("z")?],
        mirror,
        turns: (degrees / 90).rem_euclid(4) as u8,
        air,
        omit: entry.get("omit").and_then(Value::as_array).unwrap_or_default().iter().map(place_of).collect::<Result<_>>()?,
        progress: progress.filter(|share| *share < 1.0),
    })
}

/// A box of a single block. Returns what it lays.
fn add_box(site: &mut Site, entry: &Value) -> Result<Vec<([i32; 3], usize)>> {
    ensure_known(entry, &["block", "name", "from", "to"])?;
    let block = entry.get("block").and_then(Value::as_str).context("missing \"schematic\" or \"block\"")?;
    let from = place_of(entry.get("from").context("missing \"from\"")?)?;
    let to = entry.get("to").map(place_of).transpose()?.unwrap_or(from);
    let (low, high): ([i32; 3], [i32; 3]) = (std::array::from_fn(|k| from[k].min(to[k])), std::array::from_fn(|k| from[k].max(to[k])));
    let volume = (0..3).map(|k| (high[k] - low[k]) as i64 + 1).try_fold(1i64, |volume, side| volume.checked_mul(side));
    ensure!(volume.is_some_and(|volume| volume <= MAX_BOX), "the box is too large");
    let mut state = state_of_string(block);
    if !state.name.contains(':') {
        state.name = format!("minecraft:{}", state.name);
    }
    let state = site.state(state);
    let mut blocks = Vec::new();
    for y in low[1]..=high[1] {
        for z in low[2]..=high[2] {
            for x in low[0]..=high[0] {
                site.cells.insert([x, y, z], Cell { state, data: None });
                blocks.push(([x, y, z], state));
            }
        }
    }
    Ok(blocks)
}

#[derive(Clone)]
struct Cell {
    state: usize,
    data: Option<Tag>,
}

/// The buildings placed so far, block by block.
struct Site {
    states: Vec<BlockState>,
    index_of: HashMap<BlockState, usize>,
    cells: HashMap<[i32; 3], Cell>,
    entities: Vec<([f64; 3], Tag)>,
    named: Vec<Named>,
}

impl Default for Site {
    fn default() -> Site {
        let air = BlockState { name: "minecraft:air".to_owned(), properties: Vec::new() };
        Site { states: vec![air.clone()], index_of: HashMap::from([(air, AIR)]), cells: HashMap::new(), entities: Vec::new(), named: Vec::new() }
    }
}

impl Site {
    fn state(&mut self, state: BlockState) -> usize {
        let next = self.states.len();
        *self.index_of.entry(state.clone()).or_insert_with(|| {
            self.states.push(state);
            next
        })
    }

    /// Returns all that the schematic lays once built.
    fn place(&mut self, schematic: &Schematic, placement: &Placement) -> Vec<([i32; 3], usize)> {
        let Placement { corner, mirror, turns, .. } = *placement;
        let size = schematic.size.map(|side| side as i32);
        let states: Vec<usize> =
            schematic.states().iter().map(|state| self.state(turned_state(state, mirror, turns))).collect();
        let mut placed: Vec<([i32; 3], Cell)> = schematic
            .blocks()
            .filter_map(|(place, state)| {
                let at = place.map(|c| c as i32);
                let state = if placement.omit.contains(&at) { AIR } else { states[state] };
                if state == AIR && !placement.air {
                    return None;
                }
                let [x, z] = turned_place([at[0], at[2]], [size[0], size[2]], mirror, turns);
                let data = if state == AIR { None } else { schematic.data().get(&place).cloned() };
                Some(([corner[0] + x, corner[1] + at[1], corner[2] + z], Cell { state, data }))
            })
            .collect();
        let blocks = placed.iter().map(|(at, cell)| (*at, cell.state)).collect();
        if let Some(progress) = placement.progress {
            placed.retain(|(at, cell)| self.cells.get(at).map(|there| there.state) != Some(cell.state));
            // The blocks from the lowest, then the holes from the highest.
            placed.sort_by_key(|(at, cell)| if cell.state == AIR { (1, -at[1], at[0], at[2]) } else { (0, at[1], at[0], at[2]) });
            let done = (placed.len() as f64 * progress.max(0.0)) as usize;
            placed.truncate(done.min(placed.len().saturating_sub(1)));
        } else {
            // They only come once the building is done.
            self.entities.extend(schematic.entities().iter().filter_map(|entity| turned_entity(entity, size, placement)));
        }
        self.cells.extend(placed);
        blocks
    }

    fn finish(self) -> Buildings {
        let mut by_chunk: HashMap<(i32, i32), Vec<_>> = HashMap::new();
        for (at, cell) in self.cells {
            by_chunk.entry((at[0] >> 4, at[2] >> 4)).or_default().push((at, cell));
        }
        let mut entities_of: HashMap<(i32, i32), Vec<Tag>> = HashMap::new();
        for (position, entity) in self.entities {
            let reached = |k: usize| [-ENTITY_REACH, ENTITY_REACH].map(|side| (position[k] + side).floor() as i32 >> 4);
            let ([x0, x1], [z0, z1]) = (reached(0), reached(2));
            for place in (x0..=x1).flat_map(|x| (z0..=z1).map(move |z| (x, z))) {
                by_chunk.entry(place).or_default();
                entities_of.entry(place).or_default().push(entity.clone());
            }
        }
        let chunks = by_chunk
            .into_iter()
            .map(|(place, mut cells)| {
                let entities = entities_of.remove(&place).unwrap_or_default();
                cells.sort_by_key(|([x, y, z], _)| (*y, *z, *x));
                let mut hash = Hash::default();
                for (at, cell) in &cells {
                    let BlockState { name, properties } = &self.states[cell.state];
                    at.iter().for_each(|c| hash.add(&c.to_le_bytes()));
                    hash.text(name);
                    properties.iter().for_each(|(key, value)| (hash.text(key), hash.text(value)).1);
                    cell.data.iter().for_each(|data| hash.tag(data));
                }
                entities.iter().for_each(|entity| hash.tag(entity));
                let local = |[x, y, z]: [i32; 3]| ((x & 15) as usize, y, (z & 15) as usize);
                let changes = Changes {
                    stamp: hash.0 as i64,
                    blocks: cells.iter().map(|(at, cell)| (local(*at), cell.state)).collect(),
                    data: cells.iter().filter_map(|(at, cell)| Some(block_entity(cell.data.as_ref()?, *at))).collect(),
                    entities,
                };
                (place, changes)
            })
            .collect();
        Buildings { name: None, named: self.named, states: self.states, chunks }
    }
}

/// FNV-1a: kept between runs, it must not change with the version of Rust.
struct Hash(u64);

impl Default for Hash {
    fn default() -> Hash {
        Hash(0xCBF2_9CE4_8422_2325)
    }
}

impl Hash {
    fn add(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 = (self.0 ^ byte as u64).wrapping_mul(0x0100_0000_01B3);
        }
    }

    fn text(&mut self, text: &str) {
        self.add(text.as_bytes());
        self.add(&[0xFF]);
    }

    fn tag(&mut self, tag: &Tag) {
        match tag {
            Tag::Compound(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                for key in keys {
                    self.text(key);
                    self.tag(&map[key]);
                }
            }
            Tag::List(list) => list.iter().for_each(|tag| self.tag(tag)),
            other => self.text(&format!("{other:?}")),
        }
        self.add(&[0xFE]);
    }
}

/// Where column `[x, z]` of a box of `size` goes once mirrored, then turned.
fn turned_place([x, z]: [i32; 2], [size_x, size_z]: [i32; 2], mirror: Option<Mirror>, turns: u8) -> [i32; 2] {
    let (x, z) = match mirror {
        None => (x, z),
        Some(Mirror::X) => (size_x - 1 - x, z),
        Some(Mirror::Z) => (x, size_z - 1 - z),
    };
    match turns % 4 {
        0 => [x, z],
        1 => [size_z - 1 - z, x],
        2 => [size_x - 1 - x, size_z - 1 - z],
        _ => [z, size_x - 1 - x],
    }
}

/// An entity of a schematic of `size` and its position, once in the world.
fn turned_entity(entity: &Tag, [size_x, _, size_z]: [i32; 3], placement: &Placement) -> Option<([f64; 3], Tag)> {
    let Placement { corner, mirror, turns, .. } = *placement;
    let [x, y, z] = decor::entity_position(entity)?;
    let (width, depth) = (size_x as f64, size_z as f64);
    let (x, z) = match mirror {
        None => (x, z),
        Some(Mirror::X) => (width - x, z),
        Some(Mirror::Z) => (x, depth - z),
    };
    let (x, z) = match turns % 4 {
        0 => (x, z),
        1 => (depth - z, x),
        2 => (width - x, depth - z),
        _ => (z, width - x),
    };
    let position = [corner[0] as f64 + x, corner[1] as f64 + y, corner[2] as f64 + z];

    let Tag::Compound(mut turned) = entity.clone() else { return None };
    turned.insert("Pos".to_owned(), Tag::List(position.map(Tag::Double).to_vec()));
    if let Some(&[x, y, z]) = entity.get("block_pos").and_then(Tag::as_int_array) {
        let [x, z] = turned_place([x, z], [size_x, size_z], mirror, turns);
        turned.insert("block_pos".to_owned(), Tag::IntArray(vec![corner[0] + x, corner[1] + y, corner[2] + z]));
    }
    if let Some([yaw, pitch]) = entity.get("Rotation").and_then(Tag::as_list) {
        let yaw = yaw.as_f64().unwrap_or(0.0) as f32;
        let mirrored = match mirror {
            None => yaw,
            Some(Mirror::X) => -yaw,
            Some(Mirror::Z) => 180.0 - yaw,
        };
        turned.insert("Rotation".to_owned(), Tag::List(vec![Tag::Float(mirrored + 90.0 * turns as f32), pitch.clone()]));
    }
    // The side it faces, as the game numbers them for paintings and for frames.
    let sides: &[&str] = match decor::entity_id(entity).as_str() {
        "painting" => &["south", "west", "north", "east"],
        "item_frame" | "glow_item_frame" => &["down", "up", "north", "south", "west", "east"],
        _ => &[],
    };
    for key in ["facing", "Facing"] {
        let side = entity.get(key).and_then(Tag::as_i64).and_then(|side| sides.get(side as usize));
        let side = side.and_then(|side| turned_direction(side, mirror, turns));
        if let Some(side) = side.and_then(|side| sides.iter().position(|name| *name == side)) {
            turned.insert(key.to_owned(), Tag::Byte(side as i8));
        }
    }
    Some((position, Tag::Compound(turned)))
}

/// Clockwise seen from above.
const DIRECTIONS: [&str; 4] = ["north", "east", "south", "west"];

fn turned_direction(name: &str, mirror: Option<Mirror>, turns: u8) -> Option<&'static str> {
    let mut direction = DIRECTIONS.iter().position(|&direction| direction == name)?;
    direction = match mirror {
        None => direction,
        Some(Mirror::X) => (4 - direction) % 4,
        Some(Mirror::Z) => (6 - direction) % 4,
    };
    Some(DIRECTIONS[(direction + turns as usize) % 4])
}

/// The state of a block once mirrored, then turned.
pub fn turned_state(state: &BlockState, mirror: Option<Mirror>, turns: u8) -> BlockState {
    let turns = turns % 4;
    if (mirror.is_none() && turns == 0) || state.properties.is_empty() {
        return state.clone();
    }
    let turned = |name: &str| turned_direction(name, mirror, turns);
    let swap = |value: &str, [left, right]: [&str; 2]| {
        if mirror.is_none() {
            value.to_owned()
        } else if value.ends_with(left) {
            value.replace(left, right)
        } else {
            value.replace(right, left)
        }
    };
    let mut properties: Vec<(String, String)> = state
        .properties
        .iter()
        .map(|(key, value)| {
            // Fences, walls, vines, redstone: a property by side.
            let new_key = turned(key).unwrap_or(key).to_owned();
            let new_value = match key.as_str() {
                "facing" => turned(value).unwrap_or(value).to_owned(),
                "axis" if turns % 2 == 1 => match value.as_str() {
                    "x" => "z".to_owned(),
                    "z" => "x".to_owned(),
                    other => other.to_owned(),
                },
                // Signs, banners and heads: sixteenths of a turn, from the south.
                "rotation" => value.parse::<i32>().map_or_else(|_| value.clone(), |sixteenths| {
                    let mirrored = match mirror {
                        None => sixteenths,
                        Some(Mirror::X) => -sixteenths,
                        Some(Mirror::Z) => 8 - sixteenths,
                    };
                    (mirrored + 4 * turns as i32).rem_euclid(16).to_string()
                }),
                // Crafters and jigsaws, like `north_up`.
                "orientation" => value.split('_').map(|part| turned(part).unwrap_or(part)).collect::<Vec<_>>().join("_"),
                "shape" if value.ends_with("left") || value.ends_with("right") => swap(value, ["left", "right"]),
                "shape" => turned_rail(value, mirror, turns),
                "hinge" | "type" if matches!(value.as_str(), "left" | "right") => swap(value, ["left", "right"]),
                _ => value.clone(),
            };
            (new_key, new_value)
        })
        .collect();
    properties.sort();
    BlockState { name: state.name.clone(), properties }
}

/// `north_south`, `ascending_east` or, for a curve, `south_west`: always written in this order.
fn turned_rail(shape: &str, mirror: Option<Mirror>, turns: u8) -> String {
    let turned = |name: &str| turned_direction(name, mirror, turns);
    let Some((first, second)) = shape.split_once('_') else { return shape.to_owned() };
    match (turned(first), turned(second)) {
        (None, Some(up)) => format!("{first}_{up}"),
        (Some(a), Some(b)) => {
            let comes_first = |name: &str| matches!(name, "north" | "south");
            let swapped = match (comes_first(a), comes_first(b)) {
                (true, true) => a == "south",
                (false, false) => a == "west",
                (a_first, _) => !a_first,
            };
            if swapped { format!("{b}_{a}") } else { format!("{a}_{b}") }
        }
        _ => shape.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schematic::Builder;

    fn turned(text: &str, mirror: Option<Mirror>, turns: u8) -> String {
        let BlockState { name, properties } = turned_state(&state_of_string(text), mirror, turns);
        let properties: Vec<String> = properties.iter().map(|(key, value)| format!("{key}={value}")).collect();
        format!("{name}[{}]", properties.join(","))
    }

    fn cell(buildings: &Buildings, [x, y, z]: [i32; 3]) -> Option<&str> {
        let changes = buildings.chunks.get(&(x >> 4, z >> 4))?;
        let local = ((x & 15) as usize, y, (z & 15) as usize);
        let (_, state) = changes.blocks.iter().find(|(at, _)| *at == local)?;
        Some(&buildings.states[*state].name)
    }

    /// 4 × 2 × 2, stone in a corner and dirt in the opposite one, above.
    fn small() -> Schematic {
        let mut builder = Builder::new([4, 2, 2]).unwrap();
        let (stone, dirt) = (builder.state(state_of_string("stone")), builder.state(state_of_string("dirt")));
        builder.set([0, 0, 0], stone);
        builder.set([3, 1, 1], dirt);
        builder.finish()
    }

    #[test]
    fn columns_turn_clockwise() {
        let size = [4, 2];
        assert_eq!(turned_place([0, 0], size, None, 1), [1, 0]);
        assert_eq!(turned_place([3, 1], size, None, 1), [0, 3]);
        assert_eq!(turned_place([0, 0], size, None, 2), [3, 1]);
        assert_eq!(turned_place([0, 0], size, None, 3), [0, 3]);
        for turns in 0..4 {
            for (x, z) in (0..4).flat_map(|x| (0..2).map(move |z| (x, z))) {
                // One turn more is the same turn made once more.
                let [a, b] = turned_place([x, z], size, None, turns);
                let turned_size = if turns % 2 == 0 { [4, 2] } else { [2, 4] };
                assert_eq!(turned_place([a, b], turned_size, None, 1), turned_place([x, z], size, None, (turns + 1) % 4));
            }
        }
        assert_eq!(turned_place([0, 0], size, Some(Mirror::X), 0), [3, 0]);
        assert_eq!(turned_place([0, 0], size, Some(Mirror::Z), 1), [0, 0]);
    }

    #[test]
    fn states_turn_with_their_block() {
        let cases = [
            ("oak_stairs[facing=north,shape=inner_left]", 1, "oak_stairs[facing=east,shape=inner_left]"),
            ("oak_stairs[facing=west]", 1, "oak_stairs[facing=north]"),
            ("hopper[facing=down]", 1, "hopper[facing=down]"),
            ("oak_log[axis=x]", 1, "oak_log[axis=z]"),
            ("oak_log[axis=x]", 2, "oak_log[axis=x]"),
            ("oak_log[axis=y]", 3, "oak_log[axis=y]"),
            ("oak_sign[rotation=13]", 1, "oak_sign[rotation=1]"),
            ("oak_fence[east=false,north=true,south=false,west=false]", 1, "oak_fence[east=true,north=false,south=false,west=false]"),
            ("rail[shape=north_south]", 1, "rail[shape=east_west]"),
            ("rail[shape=ascending_north]", 1, "rail[shape=ascending_east]"),
            ("rail[shape=south_east]", 1, "rail[shape=south_west]"),
            ("rail[shape=south_east]", 2, "rail[shape=north_west]"),
            ("crafter[orientation=north_up]", 3, "crafter[orientation=west_up]"),
            ("oak_slab[type=bottom]", 1, "oak_slab[type=bottom]"),
        ];
        for (state, turns, expected) in cases {
            assert_eq!(turned(state, None, turns), expected);
        }
    }

    #[test]
    fn states_are_mirrored() {
        let cases = [
            ("oak_stairs[facing=north,shape=outer_left]", Mirror::X, "oak_stairs[facing=north,shape=outer_right]"),
            ("oak_stairs[facing=east]", Mirror::X, "oak_stairs[facing=west]"),
            ("oak_stairs[facing=north]", Mirror::Z, "oak_stairs[facing=south]"),
            ("oak_sign[rotation=4]", Mirror::X, "oak_sign[rotation=12]"),
            ("oak_sign[rotation=0]", Mirror::Z, "oak_sign[rotation=8]"),
            ("oak_door[facing=north,hinge=right]", Mirror::Z, "oak_door[facing=south,hinge=left]"),
            ("rail[shape=south_east]", Mirror::X, "rail[shape=south_west]"),
        ];
        for (state, mirror, expected) in cases {
            assert_eq!(turned(state, Some(mirror), 0), expected);
        }
    }

    #[test]
    fn the_lowest_corner_goes_to_the_place_given() {
        for (turns, stone, dirt) in [(0, [0, 0], [3, 1]), (1, [1, 0], [0, 3]), (2, [3, 1], [0, 0]), (3, [0, 3], [1, 0])] {
            let mut site = Site::default();
            let placement = Placement { corner: [-2, 70, 14], turns, ..Placement::default() };
            site.place(&small(), &placement);
            let buildings = site.finish();
            assert_eq!(cell(&buildings, [-2 + stone[0], 70, 14 + stone[1]]), Some("minecraft:stone"), "{turns} turns");
            assert_eq!(cell(&buildings, [-2 + dirt[0], 71, 14 + dirt[1]]), Some("minecraft:dirt"), "{turns} turns");
            assert_eq!(buildings.chunks.values().map(|changes| changes.blocks.len()).sum::<usize>(), 2, "air is left out");
        }
    }

    #[test]
    fn air_digs_when_asked() {
        let mut site = Site::default();
        site.place(&small(), &Placement { air: true, omit: HashSet::from([[3, 1, 1]]), ..Placement::default() });
        let buildings = site.finish();
        assert_eq!(cell(&buildings, [2, 1, 0]), Some("minecraft:air"));
        assert_eq!(cell(&buildings, [3, 1, 1]), Some("minecraft:air"), "left out");
        assert_eq!(cell(&buildings, [0, 0, 0]), Some("minecraft:stone"));
    }

    #[test]
    fn buildings_grow_from_the_ground() {
        for (progress, expected) in [(0.0, [None, None]), (0.5, [Some("minecraft:stone"), None]), (0.99, [Some("minecraft:stone"), None])] {
            let mut site = Site::default();
            site.place(&small(), &Placement { progress: Some(progress), ..Placement::default() });
            let buildings = site.finish();
            assert_eq!([cell(&buildings, [0, 0, 0]), cell(&buildings, [3, 1, 1])], expected, "{progress}");
        }
    }

    #[test]
    fn lists_are_read() {
        let buildings = |list: &str| Buildings::from_json(&format!("{{\"name\": \"Bob\", \"buildings\": [{list}]}}"), Path::new(""));
        let read = buildings(r#"{"block": "stone", "from": [1, 5, 1], "to": [-1, 4, 1], "name": "Wall"}"#).unwrap();
        assert_eq!(read.name.as_deref(), Some("Bob"));
        assert_eq!(read.labels(&[]), vec![Label { name: "Wall".into(), at: [0.5, 5.5, 1.5] }]);
        assert_eq!(read.chunks().count(), 2);
        assert_eq!(cell(&read, [-1, 5, 1]), Some("minecraft:stone"));
        for wrong in [
            r#"{"block": "stone"}"#,
            r#"{"block": "stone", "from": [1, 5]}"#,
            r#"{"block": "stone", "from": [1, 5, 1.5]}"#,
            r#"{"block": "stone", "from": [1, 5, 1], "form": 3}"#,
            r#"{"schematic": "missing.schem", "x": 1, "y": 2, "z": 3}"#,
        ] {
            assert!(buildings(wrong).is_err(), "{wrong}");
        }
        let placement = |entry: &str| placement_of(&json::parse(entry).unwrap());
        let read = placement(r#"{"schematic": "a", "x": 1, "y": 2, "z": 3, "rotation": -90, "mirror": "z", "air": true}"#).unwrap();
        assert_eq!((read.corner, read.turns, read.mirror, read.air), ([1, 2, 3], 3, Some(Mirror::Z), true));
        for wrong in [r#"{"x": 1, "y": 2}"#, r#"{"x": 1, "y": 2, "z": 3, "rotation": 45}"#, r#"{"x": 1, "y": 2, "z": 3, "mirror": "y"}"#] {
            assert!(placement(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn names_are_in_the_middle_of_the_blocks() {
        // A hut of 3 x 3 x 3 in the corner of a schematic of 40 x 30 x 40, and a lone torch at the other end.
        let mut builder = Builder::new([40, 30, 40]).unwrap();
        let planks = builder.state(state_of_string("minecraft:oak_planks"));
        (0..27).for_each(|i| builder.set([i % 3, i / 9, i / 3 % 3], planks));
        builder.set([39, 29, 39], planks);
        let schematic = builder.finish();
        for air in [false, true] {
            let mut site = Site::default();
            let blocks = site.place(&schematic, &Placement { corner: [100, 64, -50], air, ..Placement::default() });
            site.named.push(Named { name: "Hut".into(), blocks });
            assert_eq!(site.finish().labels(&[]), vec![Label { name: "Hut".into(), at: [101.5, 65.5, -48.5] }]);
        }
    }

    #[test]
    fn entities_turn_with_their_building() {
        let entity = |id: &str, [x, y, z]: [f64; 3], more: Vec<(&str, Tag)>| {
            let mut data = HashMap::from([("id".to_owned(), Tag::String(id.to_owned()))]);
            data.extend(more.into_iter().map(|(key, tag)| (key.to_owned(), tag)));
            (data, [x, y, z])
        };
        let mut builder = Builder::new([4, 2, 2]).unwrap();
        let rotation = |yaw: f32| ("Rotation", Tag::List(vec![Tag::Float(yaw), Tag::Float(0.0)]));
        let (stand, at) = entity("minecraft:armor_stand", [0.25, 1.0, 0.5], vec![rotation(0.0)]);
        builder.add_entity(stand, at, None);
        let (frame, at) = entity("minecraft:item_frame", [3.5, 1.5, 0.5], vec![("Facing", Tag::Byte(2))]);
        builder.add_entity(frame, at, Some([3, 1, 0]));
        let schematic = builder.finish();
        let placed = |mirror, turns, progress| {
            let mut site = Site::default();
            site.place(&schematic, &Placement { corner: [10, 64, -20], mirror, turns, progress, ..Placement::default() });
            site.entities
        };

        let [(stand_at, stand), (_, frame)] = &placed(None, 1, None)[..] else { panic!("two entities") };
        assert_eq!(*stand_at, [11.5, 65.0, -19.75]);
        assert_eq!(stand.get("Rotation").unwrap().as_list().unwrap()[0], Tag::Float(90.0));
        assert_eq!(frame.get("block_pos").and_then(Tag::as_int_array), Some(&[11, 65, -17][..]));
        assert_eq!(frame.get("Facing"), Some(&Tag::Byte(5)), "from north to east");
        let [(stand_at, stand), (_, frame)] = &placed(Some(Mirror::Z), 0, None)[..] else { panic!("two entities") };
        assert_eq!(*stand_at, [10.25, 65.0, -18.5]);
        assert_eq!(stand.get("Rotation").unwrap().as_list().unwrap()[0], Tag::Float(180.0));
        assert_eq!(frame.get("Facing"), Some(&Tag::Byte(3)));
        assert!(placed(None, 0, Some(0.5)).is_empty(), "not before the building is done");

        // From x = 15, a stand also shows in the next chunk; moving it changes both.
        let site = |x: i32| {
            let mut site = Site::default();
            site.place(&schematic, &Placement { corner: [x, 64, 5], ..Placement::default() });
            site.finish()
        };
        let buildings = site(15);
        assert_eq!(buildings.chunks[&(0, 0)].entities.len(), 1);
        assert_eq!(buildings.chunks[&(1, 0)].entities.len(), 2);
        assert_ne!(buildings.stamp((1, 0)), site(16).stamp((1, 0)));
        let (_, root) = buildings.add_to((1, 0), None, None).unwrap();
        assert_eq!(root.get("Entities").and_then(Tag::as_list).map(<[Tag]>::len), Some(2));
    }

    #[test]
    fn stamps_tell_what_changed() {
        let site = |corner: [i32; 3], turns: u8| {
            let mut site = Site::default();
            site.place(&small(), &Placement { corner, turns, ..Placement::default() });
            site.finish()
        };
        let first = site([0, 0, 0], 0);
        assert_eq!(first.stamp((0, 0)), site([0, 0, 0], 0).stamp((0, 0)));
        assert_ne!(first.stamp((0, 0)), site([0, 1, 0], 0).stamp((0, 0)));
        assert_ne!(first.stamp((0, 0)), site([0, 0, 0], 1).stamp((0, 0)));
        assert_eq!(first.stamp((1, 0)), None);
    }

    #[test]
    fn blocks_are_laid_over_the_chunk() {
        let chunk_of = |text: &str| {
            let mut chunk = Chunk::empty();
            chunk.set_blocks(&[((0, 64, 0), 0), ((5, 64, 5), 0), ((5, 100, 5), 0)], &[state_of_string(text)], None);
            chunk
        };
        let sign = |x: i32, text: &str| block_entity(&Tag::Compound(HashMap::from([("Text1".into(), Tag::String(text.into()))])), [x, 64, 5]);
        let root = Tag::Compound(HashMap::from([("block_entities".into(), Tag::List(vec![sign(5, "old"), sign(6, "kept")]))]));
        let mut site = Site::default();
        let stone = site.state(state_of_string("minecraft:stone"));
        site.cells.insert([5, 64, 5], Cell { state: stone, data: Some(sign(0, "new")) });
        site.cells.insert([3, -20, 3], Cell { state: stone, data: None });
        let buildings = site.finish();

        let (chunk, root) = buildings.add_to((0, 0), Some((chunk_of("minecraft:dirt"), root)), None).unwrap();
        let name = |x, y, z| chunk.block(x, y, z).map(|(_, name)| name);
        assert_eq!(name(0, 64, 0), Some("minecraft:dirt"));
        assert_eq!(name(5, 64, 5), Some("minecraft:stone"));
        assert_eq!(name(5, 100, 5), Some("minecraft:dirt"));
        assert_eq!(name(3, -20, 3), Some("minecraft:stone"));
        let texts = root.get("block_entities").and_then(Tag::as_list).unwrap().iter();
        assert_eq!(texts.filter_map(|entity| entity.get("Text1")?.as_str()).collect::<Vec<_>>(), ["kept", "new"]);

        assert!(buildings.add_to((0, 0), None, None).is_some(), "over the void");
        assert!(buildings.add_to((1, 0), None, None).is_none(), "nothing there");
    }
}
