//! Chunk decoding, whatever the age of the world.
//!
//! A chunk is 16×16 blocks wide, split vertically into 16×16×16 sections. Three formats exist:
//!
//! - **1.18 and later**: `sections[].block_states` holds a palette (the blocks present) and
//!   4096 palette indices packed into longs;
//! - **1.13 to 1.17**: the same under `Level.Sections[].Palette/BlockStates`; before 1.16 an
//!   index may span two longs;
//! - **before 1.13**: `Level.Sections[].Blocks` has one numeric id byte per block, extended by
//!   the 4-bit `Add` and `Data` arrays.
//!
//! In all three, the blocks of a section are ordered by Y, then Z, then X.

use std::collections::HashMap;

use crate::biome::Biome;
use crate::legacy;
use crate::nbt::Tag;
use crate::palette::{self, Block};
use crate::textures::Textures;

const SECTION_VOLUME: usize = 16 * 16 * 16;

enum Indices {
    /// The whole section is the palette's only block.
    Single,
    Packed { data: Vec<i64>, bits: u32, spanning: bool },
    /// Pre-1.13 numeric sections, converted to a palette when read.
    Direct(Vec<u16>),
}

pub struct Section {
    palette: Vec<Block>,
    names: Vec<String>,
    /// Of each palette entry.
    properties: Vec<Vec<(String, String)>>,
    indices: Indices,
}

pub struct Chunk {
    min_section: i32,
    sections: Vec<Option<Section>>,
    /// From the heightmap, indexed by `z * 16 + x`.
    highest_blocks: Option<Vec<i32>>,
    biomes: Biomes,
    /// Decorations drawn by the game's code rather than by models (banners, signs, paintings),
    /// by local `(x, y, z)`, over the blocks of the sections.
    decorations: HashMap<(usize, i32, usize), (Block, String)>,
}

/// Where the chunk's biomes are.
enum Biomes {
    Unknown,
    /// One per column, indexed by `z * 16 + x` (before 1.15).
    Columns(Vec<Biome>),
    /// One per cell of 4 × 4 × 4 blocks, by Y, then Z, then X; the lowest row of cells starts
    /// at `min_y`.
    Cells { min_y: i32, cells: Vec<Biome> },
}

impl Biomes {
    /// 1.18 and later: each section has a palette of biomes and 64 indices.
    fn of_sections(sections: &[Tag]) -> Biomes {
        let read: Vec<(i32, Vec<Biome>)> = sections
            .iter()
            .filter_map(|section| {
                let y = section.get("Y")?.as_i64()? as i32;
                let biomes = section.get("biomes")?;
                let palette: Vec<Biome> =
                    biomes.get("palette")?.as_list()?.iter().map(|name| Biome::by_name(name.as_str().unwrap_or(""))).collect();
                let bits = ceil_log2(palette.len());
                let cells = match biomes.get("data").and_then(Tag::as_long_array) {
                    Some(data) if bits > 0 => (0..64)
                        .map(|i| read_aligned(data, bits, i).and_then(|index| palette.get(index as usize).copied()).unwrap_or_default())
                        .collect(),
                    _ => vec![*palette.first()?; 64],
                };
                Some((y, cells))
            })
            .collect();
        let (Some(lowest), Some(highest)) = (read.iter().map(|r| r.0).min(), read.iter().map(|r| r.0).max()) else {
            return Biomes::Unknown;
        };
        let mut cells = vec![Biome::default(); (highest - lowest + 1) as usize * 64];
        for (y, section) in read {
            let start = (y - lowest) as usize * 64;
            cells[start..start + 64].copy_from_slice(&section);
        }
        Biomes::Cells { min_y: lowest * 16, cells }
    }

    /// Before 1.18: numeric ids, one per column or per cell of 4 blocks from `y = 0`.
    fn of_level(level: &Tag) -> Biomes {
        let ids: Vec<i32> = match level.get("Biomes") {
            Some(Tag::IntArray(ids)) => ids.clone(),
            Some(Tag::ByteArray(ids)) => ids.iter().map(|&id| id as u8 as i32).collect(),
            _ => return Biomes::Unknown,
        };
        let biomes = ids.into_iter().map(Biome::by_number).collect::<Vec<_>>();
        match biomes.len() {
            256 => Biomes::Columns(biomes),
            len if len > 0 && len % 16 == 0 => Biomes::Cells { min_y: 0, cells: biomes },
            _ => Biomes::Unknown,
        }
    }
}

/// A block and its properties, as a palette names them.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BlockState {
    pub name: String,
    pub properties: Vec<(String, String)>,
}

pub enum Loaded {
    Ready(Chunk),
    /// Still being generated, at the edge of the explored world.
    Unfinished,
    Unsupported,
}

impl Chunk {
    /// With `textures`, blocks get their look and their texture's colour.
    pub fn from_nbt(root: &Tag, textures: Option<&Textures>) -> Loaded {
        if let Some(level) = root.get("Level") {
            return Self::from_level(level, textures);
        }
        let status = root.get("Status").and_then(Tag::as_str).unwrap_or("");
        if status.trim_start_matches("minecraft:") != "full" {
            return Loaded::Unfinished;
        }
        let Some(list) = root.get("sections").and_then(Tag::as_list) else {
            return Loaded::Unsupported;
        };
        let decoded = list
            .iter()
            .filter_map(|tag| {
                let y = tag.get("Y")?.as_i64()? as i32;
                let states = tag.get("block_states")?;
                let data = states.get("data").and_then(Tag::as_long_array);
                Some((y, Section::from_palette(states.get("palette")?.as_list()?, data, textures)?))
            })
            .collect();
        let min_section = root.get("yPos").and_then(Tag::as_i64).map(|y| y as i32);
        Self::assemble(decoded, min_section, Biomes::of_sections(list), |min_section| {
            let longs = root.get("Heightmaps")?.get("WORLD_SURFACE")?.as_long_array()?;
            let values = unpack_heightmap(longs, 256)?;
            Some(values.into_iter().map(|v| min_section * 16 + v as i32 - 1).collect())
        })
    }

    /// A chunk `height` blocks tall from `y = 0`, given block by block: `state_at(x, y, z)` is
    /// an index in `states`, where `0` is air. Used for schematics.
    pub fn from_states(
        states: &[BlockState],
        height: usize,
        state_at: impl Fn(usize, usize, usize) -> usize,
        textures: Option<&Textures>,
    ) -> Loaded {
        let mut decoded = Vec::new();
        for section_y in 0..height.div_ceil(16) {
            // Each section gets a palette of the states it holds, air first.
            let mut local_index_of = vec![u16::MAX; states.len()];
            local_index_of[0] = 0;
            let mut used = vec![0];
            let mut indices = Vec::with_capacity(SECTION_VOLUME);
            for i in 0..SECTION_VOLUME {
                let (x, y, z) = (i % 16, section_y * 16 + i / 256, i / 16 % 16);
                let state = if y < height { state_at(x, y, z) } else { 0 };
                if local_index_of[state] == u16::MAX {
                    local_index_of[state] = used.len() as u16;
                    used.push(state);
                }
                indices.push(local_index_of[state]);
            }
            if used.len() == 1 {
                continue;
            }
            let names = used.iter().map(|&state| states[state].name.clone()).collect();
            let palette =
                used.iter().map(|&state| block_of(&states[state].name, &states[state].properties, textures)).collect();
            let properties = used.iter().map(|&state| states[state].properties.clone()).collect();
            decoded.push((section_y as i32, Section { palette, names, properties, indices: Indices::Direct(indices) }));
        }
        Self::assemble(decoded, Some(0), Biomes::Unknown, |_| None)
    }

    /// Pre-1.18 formats, where everything sits under `Level`.
    fn from_level(level: &Tag, textures: Option<&Textures>) -> Loaded {
        let finished = match level.get("Status").and_then(Tag::as_str) {
            Some(status) => matches!(
                status.trim_start_matches("minecraft:"),
                "full" | "fullchunk" | "postprocessed" | "finalized" | "mobs_spawned"
            ),
            // Before 1.13, a chunk without its trees and ores yet is not "populated".
            None => level.get("TerrainPopulated").and_then(Tag::as_i64) != Some(0),
        };
        if !finished {
            return Loaded::Unfinished;
        }
        let Some(list) = level.get("Sections").and_then(Tag::as_list) else {
            return Loaded::Unsupported;
        };
        let decoded = list
            .iter()
            .filter_map(|tag| {
                let y = tag.get("Y")?.as_i64()? as i32;
                let section = match tag.get("Palette").and_then(Tag::as_list) {
                    Some(palette) => {
                        Section::from_palette(palette, tag.get("BlockStates").and_then(Tag::as_long_array), textures)?
                    }
                    None => Section::from_numeric(tag, textures)?,
                };
                Some((y, section))
            })
            .collect();
        // The old HeightMap ignores transparent blocks, so scans start from the highest section.
        Self::assemble(decoded, None, Biomes::of_level(level), |_| None)
    }

    fn assemble(
        decoded: Vec<(i32, Section)>,
        min_section: Option<i32>,
        biomes: Biomes,
        highest_blocks: impl FnOnce(i32) -> Option<Vec<i32>>,
    ) -> Loaded {
        let (Some(lowest), Some(highest)) =
            (decoded.iter().map(|(y, _)| *y).min(), decoded.iter().map(|(y, _)| *y).max())
        else {
            return Loaded::Unfinished;
        };
        let min_section = min_section.unwrap_or(lowest).min(lowest);
        let mut sections: Vec<Option<Section>> = Vec::new();
        sections.resize_with((highest - min_section + 1) as usize, || None);
        for (y, section) in decoded {
            sections[(y - min_section) as usize] = Some(section);
        }
        Loaded::Ready(Chunk {
            min_section,
            sections,
            highest_blocks: highest_blocks(min_section),
            biomes,
            decorations: HashMap::new(),
        })
    }

    /// A chunk without any block yet.
    pub fn empty() -> Chunk {
        Chunk { min_section: 0, sections: Vec::new(), highest_blocks: None, biomes: Biomes::Unknown, decorations: HashMap::new() }
    }

    /// Replaces blocks, given by their local place from the lowest to the highest, with the
    /// index of their state in `states`.
    pub fn set_blocks(&mut self, blocks: &[((usize, i32, usize), usize)], states: &[BlockState], textures: Option<&Textures>) {
        for in_section in blocks.chunk_by(|a, b| a.0.1.div_euclid(16) == b.0.1.div_euclid(16)) {
            let section_y = in_section[0].0.1.div_euclid(16);
            if self.sections.is_empty() {
                self.min_section = section_y;
            }
            let missing_below = (self.min_section - section_y).max(0);
            self.sections.splice(0..0, (0..missing_below).map(|_| None));
            self.min_section -= missing_below;
            let index = (section_y - self.min_section) as usize;
            if index >= self.sections.len() {
                self.sections.resize_with(index + 1, || None);
            }
            let section = self.sections[index].get_or_insert_with(Section::of_air);
            let mut indices: Vec<u16> =
                (0..SECTION_VOLUME).map(|i| section.palette_index(i % 16, i / 256, i / 16 % 16) as u16).collect();
            let mut added: HashMap<usize, u16> = HashMap::new();
            for &((x, y, z), state) in in_section {
                let in_palette = *added.entry(state).or_insert_with(|| {
                    let BlockState { name, properties } = &states[state];
                    section.palette.push(block_of(name, properties, textures));
                    section.names.push(name.clone());
                    section.properties.push(properties.clone());
                    (section.palette.len() - 1) as u16
                });
                indices[(y.rem_euclid(16) as usize * 16 + z) * 16 + x] = in_palette;
            }
            section.indices = Indices::Direct(indices);
        }
        if let Some(heights) = self.highest_blocks.as_mut() {
            for &((x, y, z), _) in blocks {
                heights[z * 16 + x] = heights[z * 16 + x].max(y);
            }
        }
    }

    pub fn min_y(&self) -> i32 {
        self.min_section * 16
    }

    /// Highest `y` worth looking at in column `(x, z)`.
    pub fn top_y(&self, x: usize, z: usize) -> i32 {
        let ceiling = (self.min_section + self.sections.len() as i32) * 16 - 1;
        match &self.highest_blocks {
            Some(heights) => heights[z * 16 + x].min(ceiling),
            None => ceiling,
        }
    }

    /// The id and properties of the block of the sections at `(x, y, z)`.
    pub fn state(&self, x: usize, y: i32, z: usize) -> Option<(&str, &[(String, String)])> {
        let index = usize::try_from(y.div_euclid(16) - self.min_section).ok()?;
        let section = self.sections.get(index)?.as_ref()?;
        let i = section.palette_index(x, y.rem_euclid(16) as usize, z);
        Some((section.names.get(i)?, section.properties.get(i)?))
    }

    /// Where the blocks `wanted` picks by name stand.
    pub fn find_blocks(&self, wanted: impl Fn(&str) -> bool) -> Vec<(usize, i32, usize)> {
        let mut found = Vec::new();
        for (index, section) in self.sections.iter().enumerate() {
            let Some(section) = section else { continue };
            let picked: Vec<bool> = section.names.iter().map(|name| wanted(name)).collect();
            if !picked.contains(&true) {
                continue;
            }
            let bottom = (self.min_section + index as i32) * 16;
            for i in 0..16 * 16 * 16 {
                let (x, y, z) = (i % 16, i / 256, i / 16 % 16);
                if picked.get(section.palette_index(x, y, z)) == Some(&true) {
                    found.push((x, bottom + y as i32, z));
                }
            }
        }
        found
    }

    /// Draws `block` at `(x, y, z)`, over what the sections hold there.
    pub fn decorate(&mut self, (x, y, z): (usize, i32, usize), block: Block, name: String) {
        if let Some(heights) = self.highest_blocks.as_mut() {
            heights[z * 16 + x] = heights[z * 16 + x].max(y);
        }
        // The views do not look above the sections.
        let section_y = y.div_euclid(16);
        if self.sections.is_empty() {
            self.min_section = section_y;
        }
        let index = section_y - self.min_section;
        let known = self.sections.len() as i32;
        if (known..known + 2).contains(&index) {
            self.sections.resize_with(index as usize + 1, || None);
        }
        self.decorations.insert((x, y, z), (block, name));
    }

    /// Biome at local column `(x, z)` and absolute height `y`; plains when unknown.
    pub fn biome(&self, x: usize, y: i32, z: usize) -> Biome {
        match &self.biomes {
            Biomes::Unknown => Biome::default(),
            Biomes::Columns(columns) => columns[z * 16 + x],
            Biomes::Cells { min_y, cells } => {
                let rows = cells.len() / 16;
                let row = ((y - min_y).div_euclid(4)).clamp(0, rows as i32 - 1) as usize;
                cells[row * 16 + z / 4 * 4 + x / 4]
            }
        }
    }

    /// Block at local column `(x, z)` and absolute height `y`, with its id.
    pub fn block(&self, x: usize, y: i32, z: usize) -> Option<(Block, &str)> {
        if !self.decorations.is_empty()
            && let Some((block, name)) = self.decorations.get(&(x, y, z))
        {
            return Some((*block, name));
        }
        let index = usize::try_from(y.div_euclid(16) - self.min_section).ok()?;
        let section = self.sections.get(index)?.as_ref()?;
        let i = section.palette_index(x, y.rem_euclid(16) as usize, z);
        Some((*section.palette.get(i)?, section.names.get(i)?))
    }
}

impl Section {
    fn of_air() -> Section {
        Section {
            palette: vec![palette::AIR],
            names: vec!["minecraft:air".to_owned()],
            properties: vec![Vec::new()],
            indices: Indices::Single,
        }
    }

    /// `data` is missing when the palette holds a single block.
    fn from_palette(palette_tags: &[Tag], data: Option<&[i64]>, textures: Option<&Textures>) -> Option<Section> {
        let names: Vec<String> = palette_tags
            .iter()
            .map(|entry| block_name(entry).unwrap_or("minecraft:air").to_owned())
            .collect();
        let properties: Vec<Vec<(String, String)>> = palette_tags
            .iter()
            .map(|entry| match block_properties(entry) {
                Some(Tag::Compound(map)) => {
                    map.iter().filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned()))).collect()
                }
                _ => Vec::new(),
            })
            .collect();
        if names.is_empty() {
            return None;
        }
        let indices = match data {
            Some(data) if names.len() > 1 && !data.is_empty() => {
                let bits = ceil_log2(names.len()).max(4);
                let aligned_len = SECTION_VOLUME.div_ceil((64 / bits) as usize);
                let spanning_len = (SECTION_VOLUME * bits as usize).div_ceil(64);
                // When `bits` divides 64 both lengths are equal, and so are both layouts.
                let spanning = match data.len() {
                    len if len == aligned_len => false,
                    len if len == spanning_len => true,
                    _ => return None,
                };
                Indices::Packed { data: data.to_vec(), bits, spanning }
            }
            _ => Indices::Single,
        };
        let palette = names.iter().zip(&properties).map(|(name, properties)| block_of(name, properties, textures)).collect();
        Some(Section { palette, names, properties, indices })
    }

    fn from_numeric(tag: &Tag, textures: Option<&Textures>) -> Option<Section> {
        let blocks = tag.get("Blocks")?.as_byte_array()?;
        if blocks.len() != SECTION_VOLUME {
            return None;
        }
        let add = tag.get("Add").and_then(Tag::as_byte_array);
        let data = tag.get("Data").and_then(Tag::as_byte_array);
        let nibble = |array: Option<&[i8]>, i: usize| {
            array.and_then(|a| a.get(i / 2)).map_or(0, |&b| ((b as u8) >> ((i % 2) * 4)) & 15)
        };

        let mut palette_index_of: HashMap<u16, u16> = HashMap::new();
        let mut names = Vec::new();
        let mut indices = Vec::with_capacity(SECTION_VOLUME);
        for (i, &block) in blocks.iter().enumerate() {
            let id = block as u8 as u16 | (nibble(add, i) as u16) << 8;
            let id_and_data = id << 4 | nibble(data, i) as u16;
            let index = *palette_index_of.entry(id_and_data).or_insert_with(|| {
                names.push(legacy::modern_name(id, nibble(data, i)));
                (names.len() - 1) as u16
            });
            indices.push(index);
        }
        let palette = names.iter().map(|name| block_of(name, &[], textures)).collect();
        let properties = vec![Vec::new(); names.len()];
        Some(Section { palette, names, properties, indices: Indices::Direct(indices) })
    }

    fn palette_index(&self, x: usize, y: usize, z: usize) -> usize {
        let i = (y * 16 + z) * 16 + x;
        match &self.indices {
            Indices::Single => 0,
            Indices::Direct(indices) => indices[i] as usize,
            Indices::Packed { data, bits, spanning: false } => read_aligned(data, *bits, i).unwrap_or(0) as usize,
            Indices::Packed { data, bits, spanning: true } => read_spanning(data, *bits, i).unwrap_or(0) as usize,
        }
    }
}

/// A palette entry is a compound with `Name` (and `Properties`). Recent versions write `id` and
/// `properties` instead, or, for a block without properties, just its name.
pub(crate) fn block_name(entry: &Tag) -> Option<&str> {
    entry.as_str().or_else(|| entry.get("Name").or_else(|| entry.get("id"))?.as_str())
}

pub(crate) fn block_properties(entry: &Tag) -> Option<&Tag> {
    entry.get("Properties").or_else(|| entry.get("properties"))
}

fn block_of(name: &str, properties: &[(String, String)], textures: Option<&Textures>) -> Block {
    let block = palette::lookup(name);
    match textures {
        Some(textures) => textures.dress(block, name, properties),
        None => block,
    }
}

pub(crate) fn ceil_log2(n: usize) -> u32 {
    if n <= 1 { 0 } else { usize::BITS - (n - 1).leading_zeros() }
}

/// Since 1.16 a value never spans two longs: each long holds `64 / bits` values.
fn read_aligned(data: &[i64], bits: u32, i: usize) -> Option<u64> {
    let per_long = (64 / bits) as usize;
    let long = *data.get(i / per_long)? as u64;
    let shift = (i % per_long) as u32 * bits;
    Some((long >> shift) & ((1u64 << bits) - 1))
}

/// Before 1.16 values are packed end to end and may span two longs.
pub(crate) fn read_spanning(data: &[i64], bits: u32, i: usize) -> Option<u64> {
    let bit = i * bits as usize;
    let (index, offset) = (bit / 64, (bit % 64) as u32);
    let mut value = *data.get(index)? as u64 >> offset;
    if offset + bits > 64 {
        value |= (*data.get(index + 1)? as u64) << (64 - offset);
    }
    Some(value & ((1u64 << bits) - 1))
}

/// The bits per value follow from the array's length.
pub(crate) fn unpack_heightmap(data: &[i64], count: usize) -> Option<Vec<u64>> {
    if data.is_empty() {
        return None;
    }
    let bits = 64 / count.div_ceil(data.len()) as u32;
    if !(1..=32).contains(&bits) {
        return None;
    }
    (0..count).map(|i| read_aligned(data, bits, i)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_entries_of_every_version_are_read() {
        use std::collections::HashMap;
        let text = |s: &str| Tag::String(s.to_owned());
        let compound = |pairs: Vec<(&str, Tag)>| Tag::Compound(pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect::<HashMap<_, _>>());
        let older = compound(vec![("Name", text("minecraft:oak_log")), ("Properties", compound(vec![("axis", text("x"))]))]);
        let newer = compound(vec![("id", text("minecraft:oak_log")), ("properties", compound(vec![("axis", text("x"))]))]);
        let bare = text("minecraft:stone");
        assert_eq!(block_name(&older), Some("minecraft:oak_log"));
        assert_eq!(block_name(&newer), Some("minecraft:oak_log"));
        assert_eq!(block_name(&bare), Some("minecraft:stone"));
        assert!(block_properties(&newer).and_then(|p| p.get("axis")).is_some());
        assert!(block_properties(&bare).is_none());
    }

    #[test]
    fn ceil_log2_of_small_numbers() {
        assert_eq!(ceil_log2(1), 0);
        assert_eq!(ceil_log2(2), 1);
        assert_eq!(ceil_log2(16), 4);
        assert_eq!(ceil_log2(17), 5);
    }

    #[test]
    fn aligned_values_are_read_from_one_long() {
        let long = 1 | (2 << 9) | (3 << 18);
        assert_eq!(read_aligned(&[long], 9, 0), Some(1));
        assert_eq!(read_aligned(&[long], 9, 1), Some(2));
        assert_eq!(read_aligned(&[long], 9, 2), Some(3));
    }

    #[test]
    fn spanning_value_is_read_across_two_longs() {
        // On 5 bits, value 12 takes bits 60 to 64.
        let value: u64 = 0b10110;
        let first = (value << 60) as i64;
        let second = (value >> 4) as i64;
        assert_eq!(read_spanning(&[first, second], 5, 12), Some(value));
    }

    #[test]
    fn heightmap_of_a_384_block_tall_world() {
        // 9 bits per value, 7 values per long, 37 longs for 256 columns.
        let mut longs = vec![0i64; 37];
        longs[0] = 100 | (101 << 9);
        let values = unpack_heightmap(&longs, 256).unwrap();
        assert_eq!(&values[..3], &[100, 101, 0]);
    }
}
