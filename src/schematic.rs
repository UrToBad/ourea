//! Schematics: builds saved apart from any world, by Litematica (`.litematic`), WorldEdit
//! (`.schem`, and MCEdit's older `.schematic`) or the game's structure blocks (`.nbt`).
//!
//! All are gzipped NBT:
//!
//! - **Litematica**: `Regions`, each with a `Position`, a `Size` (negative along an axis when
//!   it was selected backwards), a `BlockStatePalette` and its indices packed end to end into
//!   the longs of `BlockStates`, at least 2 bits each;
//! - **Sponge** (`.schem`): `Width`, `Height`, `Length`, a `Palette` from block strings such as
//!   `minecraft:oak_stairs[facing=east]` to numbers, and those numbers as varints in
//!   `BlockData`; version 3 moves everything under `Schematic`, the blocks under `Blocks`;
//! - **MCEdit** (`.schematic`): the pre-1.13 numeric ids in `Blocks`, `Data` and `AddBlocks`;
//! - **structure blocks** (`.nbt`): a `size`, a `palette` and the list of `blocks`, each with
//!   its `pos` and `state`; the places left out are structure voids.
//!
//! `.cuboid` files are read by [`cuboid`].
//!
//! Except in Litematica's regions, blocks are ordered by y, then z, then x. They are placed
//! from `(0, 0, 0)` and cut into chunks, which the views read as if they came from a world.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use rayon::prelude::*;

use crate::chunk::{BlockState, Chunk, Loaded, ceil_log2, read_spanning};
use crate::cuboid;
use crate::decor;
use crate::legacy;
use crate::nbt::{self, Tag};
use crate::textures::Textures;

const EXTENSIONS: [&str; 5] = ["litematic", "schem", "schematic", "nbt", cuboid::EXTENSION];
/// Guards against corrupted sizes: about 1 GB of indices.
const MAX_BLOCKS: usize = 1 << 28;
const AIR_NAMES: [&str; 4] = ["minecraft:air", "minecraft:cave_air", "minecraft:void_air", "minecraft:structure_void"];

pub struct Schematic {
    /// In blocks, along x, y and z.
    pub size: [usize; 3],
    /// The first is air.
    states: Vec<BlockState>,
    /// Indices in `states`, ordered by y, then z, then x.
    blocks: Vec<u32>,
    /// What signs, banners and others keep, by place.
    data: HashMap<[usize; 3], Tag>,
    /// Those that show, their `Pos` from the lowest corner.
    entities: Vec<Tag>,
}

/// A file whose extension is one of a schematic's.
pub fn is_schematic(path: &Path) -> bool {
    let extension = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    path.is_file() && extension.is_some_and(|e| EXTENSIONS.contains(&e.as_str()))
}

/// The NBT root of a schematic file, compressed or not.
pub fn read_root(path: &Path) -> Result<Tag> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let data = if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut data = Vec::new();
        flate2::read::GzDecoder::new(&bytes[..])
            .read_to_end(&mut data)
            .with_context(|| format!("decompressing {}", path.display()))?;
        data
    } else {
        bytes
    };
    Ok(nbt::parse(&data).with_context(|| format!("NBT of {}", path.display()))?.1)
}

impl Schematic {
    pub fn read(path: &Path) -> Result<Schematic> {
        if cuboid::is_cuboid(path) {
            return cuboid::read(path);
        }
        Self::from_nbt(&read_root(path)?).with_context(|| format!("schematic {}", path.display()))
    }

    pub fn from_nbt(root: &Tag) -> Result<Schematic> {
        if let Some(regions) = root.get("Regions") {
            from_litematic(regions)
        } else if let Some(schematic) = root.get("Schematic") {
            from_sponge(schematic)
        } else if root.get("BlockData").is_some() {
            from_sponge(root)
        } else if root.get("Blocks").and_then(Tag::as_byte_array).is_some() {
            from_mcedit(root)
        } else if root.get("blocks").is_some() {
            from_structure(root)
        } else {
            bail!("unknown format: neither Litematica, WorldEdit nor a structure block")
        }
    }

    /// Blocks other than air.
    pub fn block_count(&self) -> usize {
        self.blocks.iter().filter(|&&state| state != 0).count()
    }

    /// The first is air.
    pub fn states(&self) -> &[BlockState] {
        &self.states
    }

    /// Every place with its state, an index in [`Schematic::states`], ordered by y, then z, then x.
    pub fn blocks(&self) -> impl Iterator<Item = ([usize; 3], usize)> + '_ {
        let [size_x, _, size_z] = self.size;
        let places = self.blocks.iter().enumerate();
        places.map(move |(i, &state)| ([i % size_x, i / (size_x * size_z), i / size_x % size_z], state as usize))
    }

    /// What the signs, banners and others keep, by place.
    pub fn data(&self) -> &HashMap<[usize; 3], Tag> {
        &self.data
    }

    /// The entities that show, as the game writes them, but for their `Pos` from the lowest corner.
    /// Those that hang have a `block_pos` from there too, or none.
    pub fn entities(&self) -> &[Tag] {
        &self.entities
    }

    /// The chunks holding blocks, by position.
    pub fn chunks(&self, textures: Option<&Textures>) -> Vec<((i32, i32), Chunk)> {
        let [size_x, size_y, size_z] = self.size;
        let positions: Vec<(usize, usize)> =
            (0..size_z.div_ceil(16)).flat_map(|z| (0..size_x.div_ceil(16)).map(move |x| (x, z))).collect();
        let data = self.data.iter().map(|(place, data)| block_entity(data, place.map(|c| c as i32))).collect();
        let data = Tag::Compound(HashMap::from([("block_entities".to_owned(), Tag::List(data))]));
        positions
            .into_par_iter()
            .filter_map(|(chunk_x, chunk_z)| {
                let state_at = |x: usize, y: usize, z: usize| {
                    let (x, z) = (chunk_x * 16 + x, chunk_z * 16 + z);
                    if x < size_x && z < size_z { self.blocks[(y * size_z + z) * size_x + x] as usize } else { 0 }
                };
                match Chunk::from_states(&self.states, size_y, state_at, textures) {
                    Loaded::Ready(mut chunk) => {
                        let place = (chunk_x as i32, chunk_z as i32);
                        if let Some(textures) = textures {
                            decor::decorate(&mut chunk, &data, &self.entities, place, textures);
                        }
                        Some((place, chunk))
                    }
                    Loaded::Unfinished | Loaded::Unsupported => None,
                }
            })
            .collect()
    }
}

/// What a block keeps, as chunks hold it.
pub(crate) fn block_entity(data: &Tag, [x, y, z]: [i32; 3]) -> Tag {
    let mut entity = match data {
        Tag::Compound(map) => map.clone(),
        _ => HashMap::new(),
    };
    for (key, coordinate) in [("x", x), ("y", y), ("z", z)] {
        entity.insert(key.to_owned(), Tag::Int(coordinate));
    }
    Tag::Compound(entity)
}

/// Gathers the blocks while reading.
pub(crate) struct Builder {
    size: [usize; 3],
    states: Vec<BlockState>,
    index_of: HashMap<BlockState, u32>,
    blocks: Vec<u32>,
    data: HashMap<[usize; 3], Tag>,
    entities: Vec<Tag>,
}

impl Builder {
    pub fn new(size: [usize; 3]) -> Result<Builder> {
        let volume = size.iter().try_fold(1usize, |volume, &side| volume.checked_mul(side));
        ensure!(volume.is_some_and(|v| v > 0 && v <= MAX_BLOCKS), "invalid size: {size:?}");
        let air = BlockState { name: AIR_NAMES[0].to_owned(), properties: Vec::new() };
        Ok(Builder {
            size,
            states: vec![air],
            index_of: HashMap::new(),
            blocks: vec![0; size[0] * size[1] * size[2]],
            data: HashMap::new(),
            entities: Vec::new(),
        })
    }

    pub fn state(&mut self, mut state: BlockState) -> u32 {
        if !state.name.contains(':') {
            state.name = format!("minecraft:{}", state.name);
        }
        if AIR_NAMES.contains(&state.name.as_str()) {
            return 0;
        }
        let next = self.states.len() as u32;
        *self.index_of.entry(state.clone()).or_insert_with(|| {
            self.states.push(state);
            next
        })
    }

    /// Ignores blocks outside the schematic.
    pub fn set(&mut self, [x, y, z]: [i64; 3], state: u32) {
        let [size_x, size_y, size_z] = self.size.map(|side| side as i64);
        if (0..size_x).contains(&x) && (0..size_y).contains(&y) && (0..size_z).contains(&z) {
            self.blocks[((y * size_z + z) * size_x + x) as usize] = state;
        }
    }

    /// Keeps what the block at `place` holds; ignored outside the schematic.
    pub fn keep(&mut self, place: [i64; 3], data: Tag) {
        if (0..3).all(|k| (0..self.size[k] as i64).contains(&place[k])) {
            self.data.insert(place.map(|c| c as usize), data);
        }
    }

    /// Adds an entity standing at `position`, or hanging in `block`, if it shows.
    pub fn add_entity(&mut self, mut entity: HashMap<String, Tag>, position: [f64; 3], block: Option<[i32; 3]>) {
        // Its own places are those of the world it comes from.
        ["TileX", "TileY", "TileZ", "block_pos"].iter().for_each(|key| drop(entity.remove(*key)));
        entity.insert("Pos".to_owned(), Tag::List(position.map(Tag::Double).to_vec()));
        if let Some(block) = block {
            entity.insert("block_pos".to_owned(), Tag::IntArray(block.to_vec()));
        }
        let entity = Tag::Compound(entity);
        if decor::DRAWN_ENTITIES.contains(&decor::entity_id(&entity).as_str()) {
            self.entities.push(entity);
        }
    }

    pub fn finish(self) -> Schematic {
        Schematic { size: self.size, states: self.states, blocks: self.blocks, data: self.data, entities: self.entities }
    }
}

fn from_litematic(regions: &Tag) -> Result<Schematic> {
    let Tag::Compound(regions) = regions else { bail!("Regions is not a Compound") };
    let vector = |tag: Option<&Tag>| -> Result<[i64; 3]> {
        let tag = tag.context("missing Position or Size")?;
        let axis = |key| tag.get(key).and_then(Tag::as_i64).context("missing coordinate");
        Ok([axis("x")?, axis("y")?, axis("z")?])
    };
    // Each region's lowest corner and its size.
    let mut boxes = Vec::new();
    for region in regions.values() {
        let (position, size) = (vector(region.get("Position"))?, vector(region.get("Size"))?);
        let corner: [i64; 3] = std::array::from_fn(|k| if size[k] < 0 { position[k] + size[k] + 1 } else { position[k] });
        boxes.push((region, corner, size.map(i64::abs)));
    }
    ensure!(!boxes.is_empty(), "no region");
    let low: [i64; 3] = std::array::from_fn(|k| boxes.iter().map(|(_, corner, _)| corner[k]).min().unwrap_or(0));
    let high: [i64; 3] =
        std::array::from_fn(|k| boxes.iter().map(|(_, corner, size)| corner[k] + size[k]).max().unwrap_or(0));
    let mut builder = Builder::new(std::array::from_fn(|k| (high[k] - low[k]) as usize))?;

    for (region, corner, [size_x, size_y, size_z]) in boxes {
        for entity in region.get("TileEntities").and_then(Tag::as_list).unwrap_or_default() {
            let Some(place) = place_of(entity) else { continue };
            builder.keep(std::array::from_fn(|k| corner[k] - low[k] + place[k]), entity.clone());
        }
        // Theirs is from the corner where the selection began.
        let origin = vector(region.get("Position"))?;
        for entity in region.get("Entities").and_then(Tag::as_list).unwrap_or_default() {
            let (Tag::Compound(data), Some(position)) = (entity, decor::entity_position(entity)) else { continue };
            builder.add_entity(data.clone(), std::array::from_fn(|k| position[k] + (origin[k] - low[k]) as f64), None);
        }
        let palette = region.get("BlockStatePalette").and_then(Tag::as_list).context("missing BlockStatePalette")?;
        let states: Vec<u32> = palette.iter().map(|entry| builder.state(state_of_compound(entry))).collect();
        let Some(data) = region.get("BlockStates").and_then(Tag::as_long_array) else { continue };
        let bits = ceil_log2(states.len()).max(2);
        for i in 0..(size_x * size_y * size_z) as usize {
            let state = read_spanning(data, bits, i).and_then(|index| states.get(index as usize)).copied().unwrap_or(0);
            if state == 0 {
                continue;
            }
            let (x, z, y) = (i as i64 % size_x, i as i64 / size_x % size_z, i as i64 / (size_x * size_z));
            builder.set([corner[0] - low[0] + x, corner[1] - low[1] + y, corner[2] - low[2] + z], state);
        }
    }
    Ok(builder.finish())
}

fn from_sponge(schematic: &Tag) -> Result<Schematic> {
    // Sizes are unsigned shorts.
    let side = |key| schematic.get(key).and_then(Tag::as_i64).map(|v| v as u16 as usize).context("missing size");
    let mut builder = Builder::new([side("Width")?, side("Height")?, side("Length")?])?;
    let (palette, data) = match schematic.get("Blocks") {
        Some(blocks) => (blocks.get("Palette"), blocks.get("Data")),
        None => (schematic.get("Palette"), schematic.get("BlockData")),
    };
    let Some(Tag::Compound(palette)) = palette else { bail!("missing Palette") };
    let state_of_number: HashMap<i64, u32> = palette
        .iter()
        .filter_map(|(key, number)| Some((number.as_i64()?, builder.state(state_of_string(key)))))
        .collect();
    let data = data.and_then(Tag::as_byte_array).context("missing BlockData")?;

    let mut bytes = data.iter().map(|&b| b as u8);
    for i in 0..builder.blocks.len() {
        let Some(number) = read_varint(&mut bytes) else { break };
        builder.blocks[i] = state_of_number.get(&number).copied().unwrap_or(0);
    }
    let entities = schematic.get("Blocks").unwrap_or(schematic).get("BlockEntities").and_then(Tag::as_list);
    for entity in entities.unwrap_or_default() {
        let Some(&[x, y, z]) = entity.get("Pos").and_then(Tag::as_int_array) else { continue };
        // Version 3 keeps what the game wrote apart.
        let mut data = entity.get("Data").unwrap_or(entity).clone();
        if let (Tag::Compound(data), Some(id)) = (&mut data, entity.get("Id")) {
            data.insert("id".to_owned(), id.clone());
        }
        builder.keep([x as i64, y as i64, z as i64], data);
    }
    // Some writers of version 2 leave them where they were in their world.
    let offset = schematic.get("Offset").and_then(Tag::as_int_array).and_then(|offset| <[i32; 3]>::try_from(offset).ok());
    let size = builder.size;
    let is_inside = |position: &[f64; 3]| (0..3).all(|k| (-2.0..=size[k] as f64 + 2.0).contains(&position[k]));
    for entity in schematic.get("Entities").and_then(Tag::as_list).unwrap_or_default() {
        let Some(position) = decor::entity_position(entity) else { continue };
        let from_offset = offset.map(|offset| std::array::from_fn(|k| position[k] - offset[k] as f64));
        let Some(position) = [Some(position), from_offset].into_iter().flatten().find(is_inside) else { continue };
        let Tag::Compound(mut data) = entity.get("Data").unwrap_or(entity).clone() else { continue };
        if let Some(id) = entity.get("Id") {
            data.insert("id".to_owned(), id.clone());
        }
        builder.add_entity(data, position, None);
    }
    Ok(builder.finish())
}

fn from_mcedit(root: &Tag) -> Result<Schematic> {
    let side = |key| root.get(key).and_then(Tag::as_i64).map(|v| v as u16 as usize).context("missing size");
    let mut builder = Builder::new([side("Width")?, side("Height")?, side("Length")?])?;
    let blocks = root.get("Blocks").and_then(Tag::as_byte_array).context("missing Blocks")?;
    let data = root.get("Data").and_then(Tag::as_byte_array);
    let add = root.get("AddBlocks").and_then(Tag::as_byte_array);

    let mut state_of_id: HashMap<(u16, u8), u32> = HashMap::new();
    for (i, &block) in blocks.iter().enumerate().take(builder.blocks.len()) {
        // The extra id bits: high nibble for even blocks, low nibble for odd ones.
        let extra = add.and_then(|add| add.get(i / 2)).map_or(0, |&b| if i % 2 == 0 { (b as u8) >> 4 } else { b as u8 & 15 });
        let id = block as u8 as u16 | (extra as u16) << 8;
        let variant = data.and_then(|data| data.get(i)).map_or(0, |&d| d as u8 & 15);
        let state = *state_of_id.entry((id, variant)).or_insert_with(|| {
            builder.state(BlockState { name: legacy::modern_name(id, variant), properties: Vec::new() })
        });
        builder.blocks[i] = state;
    }
    for entity in root.get("TileEntities").and_then(Tag::as_list).unwrap_or_default() {
        let Some(place) = place_of(entity) else { continue };
        builder.keep(place, entity.clone());
    }
    Ok(builder.finish())
}

fn from_structure(root: &Tag) -> Result<Schematic> {
    let numbers = |tag: Option<&Tag>| -> Option<[i64; 3]> {
        let list = tag?.as_list()?;
        Some([list.first()?.as_i64()?, list.get(1)?.as_i64()?, list.get(2)?.as_i64()?])
    };
    let size = numbers(root.get("size")).context("missing size")?;
    let mut builder = Builder::new(size.map(|side| side.max(0) as usize))?;
    // Several palettes are variants of the same structure: the first will do.
    let palette = root
        .get("palette")
        .and_then(Tag::as_list)
        .or_else(|| root.get("palettes")?.as_list()?.first()?.as_list())
        .context("missing palette")?;
    let states: Vec<u32> = palette.iter().map(|entry| builder.state(state_of_compound(entry))).collect();
    for block in root.get("blocks").and_then(Tag::as_list).context("missing blocks")? {
        let (Some(position), Some(index)) = (numbers(block.get("pos")), block.get("state").and_then(Tag::as_i64)) else {
            continue;
        };
        builder.set(position, states.get(index as usize).copied().unwrap_or(0));
        if let Some(data) = block.get("nbt") {
            builder.keep(position, data.clone());
        }
    }
    for entity in root.get("entities").and_then(Tag::as_list).unwrap_or_default() {
        let position = entity.get("pos").and_then(Tag::as_list).map(|list| list.iter().filter_map(Tag::as_f64).collect::<Vec<_>>());
        let Some(Ok(position)) = position.map(<[f64; 3]>::try_from) else { continue };
        let Some(Tag::Compound(data)) = entity.get("nbt") else { continue };
        builder.add_entity(data.clone(), position, None);
    }
    Ok(builder.finish())
}

fn place_of(entity: &Tag) -> Option<[i64; 3]> {
    let [x, y, z] = ["x", "y", "z"].map(|key| entity.get(key).and_then(Tag::as_i64));
    Some([x?, y?, z?])
}

/// A palette entry: `Name`, and `Properties` holding strings, or just the name.
pub(crate) fn state_of_compound(entry: &Tag) -> BlockState {
    let name = crate::chunk::block_name(entry).unwrap_or(AIR_NAMES[0]).to_owned();
    let properties = match crate::chunk::block_properties(entry) {
        Some(Tag::Compound(map)) => {
            let mut properties: Vec<(String, String)> =
                map.iter().filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned()))).collect();
            properties.sort();
            properties
        }
        _ => Vec::new(),
    };
    BlockState { name, properties }
}

/// `minecraft:oak_stairs[facing=east,half=bottom]`.
pub(crate) fn state_of_string(text: &str) -> BlockState {
    let (name, properties) = match text.split_once('[') {
        Some((name, rest)) => {
            let mut properties: Vec<(String, String)> = rest
                .trim_end_matches(']')
                .split(',')
                .filter_map(|pair| pair.split_once('='))
                .map(|(key, value)| (key.trim().to_owned(), value.trim().to_owned()))
                .collect();
            properties.sort();
            (name, properties)
        }
        None => (text, Vec::new()),
    };
    BlockState { name: name.trim().to_owned(), properties }
}

/// Seven bits per byte, low bits first; the high bit says that another byte follows.
fn read_varint(bytes: &mut impl Iterator<Item = u8>) -> Option<i64> {
    let mut value = 0i64;
    for shift in (0..35).step_by(7) {
        let byte = bytes.next()?;
        value |= ((byte & 0x7f) as i64) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compound(entries: Vec<(&str, Tag)>) -> Tag {
        Tag::Compound(entries.into_iter().map(|(key, tag)| (key.to_owned(), tag)).collect())
    }

    fn string(text: &str) -> Tag {
        Tag::String(text.to_owned())
    }

    fn ints(values: [i32; 3]) -> Tag {
        Tag::List(values.into_iter().map(Tag::Int).collect())
    }

    fn name_at(schematic: &Schematic, [x, y, z]: [usize; 3]) -> &str {
        let [size_x, _, size_z] = schematic.size;
        &schematic.states[schematic.blocks[(y * size_z + z) * size_x + x] as usize].name
    }

    #[test]
    fn block_strings_give_name_and_properties() {
        let state = state_of_string("minecraft:oak_stairs[half=bottom,facing=east]");
        assert_eq!(state.name, "minecraft:oak_stairs");
        assert_eq!(state.properties, vec![("facing".into(), "east".into()), ("half".into(), "bottom".into())]);
        assert_eq!(state_of_string("stone").properties, vec![]);
    }

    #[test]
    fn varints_take_seven_bits_per_byte() {
        assert_eq!(read_varint(&mut [0x05].into_iter()), Some(5));
        assert_eq!(read_varint(&mut [0xac, 0x02].into_iter()), Some(300));
        assert_eq!(read_varint(&mut [0x80].into_iter()), None);
    }

    #[test]
    fn sponge_schematic_is_read_by_y_then_z_then_x() {
        // 2 × 2 × 2: stone everywhere but glass at x = 1, y = 1, z = 0, block 5.
        let mut data = vec![0i8; 8];
        data[5] = 1;
        let root = compound(vec![
            ("Width", Tag::Short(2)),
            ("Height", Tag::Short(2)),
            ("Length", Tag::Short(2)),
            ("Palette", compound(vec![("minecraft:stone", Tag::Int(0)), ("minecraft:glass", Tag::Int(1))])),
            ("BlockData", Tag::ByteArray(data)),
        ]);
        let schematic = Schematic::from_nbt(&root).unwrap();
        assert_eq!(name_at(&schematic, [1, 1, 0]), "minecraft:glass");
        assert_eq!(name_at(&schematic, [0, 1, 0]), "minecraft:stone");
        assert_eq!(schematic.block_count(), 8);
    }

    #[test]
    fn sponge_version_3_keeps_its_blocks_apart() {
        let root = compound(vec![(
            "Schematic",
            compound(vec![
                ("Version", Tag::Int(3)),
                ("Width", Tag::Short(1)),
                ("Height", Tag::Short(1)),
                ("Length", Tag::Short(1)),
                (
                    "Blocks",
                    compound(vec![
                        ("Palette", compound(vec![("minecraft:dirt", Tag::Int(0))])),
                        ("Data", Tag::ByteArray(vec![0])),
                    ]),
                ),
            ]),
        )]);
        assert_eq!(name_at(&Schematic::from_nbt(&root).unwrap(), [0, 0, 0]), "minecraft:dirt");
    }

    #[test]
    fn litematica_regions_selected_backwards_are_placed_by_their_lowest_corner() {
        // A 3 × 1 × 1 region from x = 10 back to x = 8: air, stone, dirt on 2 bits.
        let packed = 1i64 << 2 | 2i64 << 4;
        let palette = Tag::List(vec![
            compound(vec![("Name", string("minecraft:air"))]),
            compound(vec![("Name", string("minecraft:stone"))]),
            compound(vec![("Name", string("minecraft:dirt"))]),
        ]);
        let region = compound(vec![
            ("Position", compound(vec![("x", Tag::Int(10)), ("y", Tag::Int(0)), ("z", Tag::Int(0))])),
            ("Size", compound(vec![("x", Tag::Int(-3)), ("y", Tag::Int(1)), ("z", Tag::Int(1))])),
            ("BlockStatePalette", palette),
            ("BlockStates", Tag::LongArray(vec![packed])),
        ]);
        let root = compound(vec![("Regions", compound(vec![("maison", region)]))]);
        let schematic = Schematic::from_nbt(&root).unwrap();
        assert_eq!(schematic.size, [3, 1, 1]);
        assert_eq!(name_at(&schematic, [0, 0, 0]), "minecraft:air");
        assert_eq!(name_at(&schematic, [2, 0, 0]), "minecraft:dirt");
    }

    #[test]
    fn structure_blocks_leave_voids_as_air() {
        let palette = Tag::List(vec![
            compound(vec![
                ("Name", string("minecraft:oak_log")),
                ("Properties", compound(vec![("axis", string("x"))])),
            ]),
            compound(vec![("Name", string("minecraft:structure_void"))]),
        ]);
        let block = |pos, state| compound(vec![("pos", ints(pos)), ("state", Tag::Int(state))]);
        let root = compound(vec![
            ("size", ints([2, 1, 1])),
            ("palette", palette),
            ("blocks", Tag::List(vec![block([0, 0, 0], 0), block([1, 0, 0], 1)])),
        ]);
        let schematic = Schematic::from_nbt(&root).unwrap();
        assert_eq!(name_at(&schematic, [0, 0, 0]), "minecraft:oak_log");
        assert_eq!(schematic.states[1].properties, vec![("axis".into(), "x".into())]);
        assert_eq!(schematic.block_count(), 1);
    }

    #[test]
    fn entities_that_show_are_kept_from_the_lowest_corner() {
        let doubles = |values: [f64; 3]| Tag::List(values.map(Tag::Double).to_vec());
        let id = || ("id", string("minecraft:armor_stand"));
        let position = |schematic: &Schematic| schematic.entities().iter().map(|entity| decor::entity_position(entity).unwrap()).collect::<Vec<_>>();
        let stone = || Tag::List(vec![compound(vec![("Name", string("minecraft:stone"))])]);

        let structure = compound(vec![
            ("size", ints([2, 1, 1])),
            ("palette", stone()),
            ("blocks", Tag::List(vec![])),
            (
                "entities",
                Tag::List(vec![
                    compound(vec![("pos", doubles([1.5, 0.0, 0.5])), ("nbt", compound(vec![id(), ("Pos", doubles([900.5, 64.0, 7.5]))]))]),
                    compound(vec![("pos", doubles([0.5, 0.0, 0.5])), ("nbt", compound(vec![("id", string("minecraft:cow"))]))]),
                ]),
            ),
        ]);
        assert_eq!(position(&Schematic::from_nbt(&structure).unwrap()), [[1.5, 0.0, 0.5]]);

        let sponge = |at: [f64; 3]| {
            let entity = compound(vec![("Id", string("minecraft:armor_stand")), ("Pos", doubles(at))]);
            compound(vec![
                ("Width", Tag::Short(2)),
                ("Height", Tag::Short(1)),
                ("Length", Tag::Short(1)),
                ("Offset", Tag::IntArray(vec![100, 64, -8])),
                ("Palette", compound(vec![("minecraft:stone", Tag::Int(0))])),
                ("BlockData", Tag::ByteArray(vec![0, 0])),
                ("Entities", Tag::List(vec![entity])),
            ])
        };
        for at in [[1.5, 0.0, 0.5], [101.5, 64.0, -7.5]] {
            assert_eq!(position(&Schematic::from_nbt(&sponge(at)).unwrap()), [[1.5, 0.0, 0.5]]);
        }

        // Selected from x = 10 back to x = 8.
        let place = |x: i32| compound(vec![("x", Tag::Int(x)), ("y", Tag::Int(0)), ("z", Tag::Int(0))]);
        let size = compound(vec![("x", Tag::Int(-3)), ("y", Tag::Int(1)), ("z", Tag::Int(1))]);
        let region = compound(vec![
            ("Position", place(10)),
            ("Size", size),
            ("BlockStatePalette", stone()),
            ("Entities", Tag::List(vec![compound(vec![id(), ("Pos", doubles([-0.5, 0.0, 0.5]))])])),
        ]);
        let litematic = compound(vec![("Regions", compound(vec![("house", region)]))]);
        assert_eq!(position(&Schematic::from_nbt(&litematic).unwrap()), [[1.5, 0.0, 0.5]]);
    }

    #[test]
    fn mcedit_ids_become_modern_names() {
        let root = compound(vec![
            ("Width", Tag::Short(2)),
            ("Height", Tag::Short(1)),
            ("Length", Tag::Short(1)),
            ("Materials", string("Alpha")),
            ("Blocks", Tag::ByteArray(vec![1, 35])),
            ("Data", Tag::ByteArray(vec![0, 14])),
        ]);
        let schematic = Schematic::from_nbt(&root).unwrap();
        assert_eq!(name_at(&schematic, [0, 0, 0]), "minecraft:stone");
        assert_eq!(name_at(&schematic, [1, 0, 0]), "minecraft:red_wool");
    }

    #[test]
    fn chunks_hold_the_blocks_at_their_place() {
        let mut builder = Builder::new([20, 3, 1]).unwrap();
        let stone = builder.state(state_of_string("stone"));
        builder.set([17, 2, 0], stone);
        let chunks = builder.finish().chunks(None);
        assert_eq!(chunks.len(), 1, "the first chunk only holds air");
        let ((chunk_x, chunk_z), chunk) = &chunks[0];
        assert_eq!((*chunk_x, *chunk_z), (1, 0));
        assert_eq!(chunk.block(1, 2, 0).map(|(_, name)| name), Some("minecraft:stone"));
        assert_eq!(chunk.block(1, 1, 0).map(|(_, name)| name), Some("minecraft:air"));
    }
}
