//! The game's own block textures, read from its `.jar`.
//!
//! The jar holds, for each block:
//!
//! - a **blockstate** (`assets/minecraft/blockstates/oak_log.json`) picking a model, and its
//!   rotation, from the block's properties (`axis=x` → the horizontal log, turned 90°);
//! - **models** (`models/block/oak_log.json`) inheriting from more generic ones (`cube_column`,
//!   then `cube`): together they give each face of the block a texture, and say which faces
//!   take the colour of the biome (grass, leaves, water);
//! - the **textures** themselves, 16 × 16 PNG images.
//!
//! Every blockstate is resolved once when the jar is opened. Nothing from the game is copied
//! into this project: the textures are read from the player's own installation.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Mutex;

use anyhow::{Context, Result, bail};
use rayon::prelude::*;

use crate::biome::{self, Biome, ColorMap, Tints};
use crate::json::{self, Value};
use crate::nbt;
use crate::palette::{Block, WATER_COLOR};
use crate::zip::Archive;

/// Side of a texture, in pixels.
pub const TILE: usize = 16;
pub const TILE_BYTES: usize = TILE * TILE * 4;

/// Plain white, for blocks drawn with their colour only.
pub const WHITE_TEXTURE: TextureId = 0;

pub type TextureId = u32;

/// In the order of the 3D viewer's faces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
    East,
    West,
    South,
    North,
}

impl Direction {
    pub const ALL: [Direction; 6] =
        [Direction::Up, Direction::Down, Direction::East, Direction::West, Direction::South, Direction::North];

    fn name(self) -> &'static str {
        match self {
            Direction::Up => "up",
            Direction::Down => "down",
            Direction::East => "east",
            Direction::West => "west",
            Direction::South => "south",
            Direction::North => "north",
        }
    }

    fn named(name: &str) -> Option<Direction> {
        Direction::ALL.into_iter().find(|d| d.name() == name)
    }

    pub fn vector(self) -> [i32; 3] {
        match self {
            Direction::Up => [0, 1, 0],
            Direction::Down => [0, -1, 0],
            Direction::East => [1, 0, 0],
            Direction::West => [-1, 0, 0],
            Direction::South => [0, 0, 1],
            Direction::North => [0, 0, -1],
        }
    }

    fn from_vector(vector: [i32; 3]) -> Direction {
        Direction::ALL.into_iter().find(|d| d.vector() == vector).unwrap_or(Direction::Up)
    }

    /// A blockstate's `x` rotation turns the model around the east-west axis, north going down.
    fn turned_around_x(self) -> Direction {
        let [x, y, z] = self.vector();
        Direction::from_vector([x, z, -y])
    }

    /// A blockstate's `y` rotation turns the model clockwise seen from above, north going east.
    fn turned_around_y(self) -> Direction {
        let [x, y, z] = self.vector();
        Direction::from_vector([-z, y, x])
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Shape {
    Cube,
    /// A cube whose textures have holes, like glass.
    Cutout,
    /// A cube of leaves: [`Look::faces`] have their holes filled, [`Look::sparse_faces`] keep
    /// them.
    Leaves,
    /// Two crossed planes: flowers, saplings, tall grass, crops.
    Cross,
    /// Anything else the model's boxes draw: slabs, lily pads, fences, torches…
    Model,
}

/// Small, since the isometric view keeps a few per column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LookId {
    index: u16,
    pub shape: Shape,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FaceTexture {
    pub texture: TextureId,
    /// Takes the block's tint, like the top of grass.
    pub tinted: bool,
}

/// How a block state looks.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    /// Indexed like [`Direction::ALL`]. For shapes other than cubes, the faces of the model's
    /// first box: they give the block its colour.
    pub faces: [FaceTexture; 6],
    /// In the plains; see `tint_source` for other biomes.
    pub tint: [u8; 3],
    pub tint_source: TintSource,
    pub shape: Shape,
    /// The game turns the top of these blocks at random (grass, sand…) to hide the tiling.
    pub random_rotation: bool,
    /// The faces of the model's boxes, for crosses and models.
    pub quads: Vec<Quad>,
    /// For leaves, whose `faces` have their holes filled: the textures with their holes.
    pub sparse_faces: Option<[FaceTexture; 6]>,
    /// The light it gives, from 0 to 15 as in the game: lava, glowstone, lanterns…
    pub light: u8,
    /// Stands on the block below when seen from above, like a chest: its upper face has holes
    /// where that block shows.
    pub stands_apart: bool,
}

/// Where a block's tint comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TintSource {
    /// The same everywhere (spruce and birch leaves, lily pads, redstone).
    Fixed,
    Grass,
    Foliage,
    Water,
}

/// One face of a model's box, in block coordinates (0 to 1).
///
/// The point `corner + a u + b v`, for `a` and `b` from 0 to 1, shows the texture pixel at
/// `uv + a du + b dv` (in texture widths).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quad {
    pub corner: [f32; 3],
    pub u: [f32; 3],
    pub v: [f32; 3],
    /// Unit vector, towards the side the face is seen from.
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub du: [f32; 2],
    pub dv: [f32; 2],
    pub texture: TextureId,
    pub tinted: bool,
    /// The face is hidden when the block on this side is opaque.
    pub cullface: Option<Direction>,
}

impl Quad {
    /// Texture coordinates (in texture widths) at `(a, b)` on the face.
    pub fn uv_at(&self, a: f32, b: f32) -> [f32; 2] {
        [self.uv[0] + a * self.du[0] + b * self.dv[0], self.uv[1] + a * self.du[1] + b * self.dv[1]]
    }
}

#[derive(Clone)]
pub struct Texture {
    /// `TILE × TILE` sRGB pixels, the first frame of animated textures.
    pub rgba: Vec<u8>,
    /// Mean colour of the opaque pixels.
    pub average: [u8; 3],
    has_holes: bool,
}

impl Texture {
    /// Whether some pixels let light through, even partly (glass, ice).
    pub fn is_translucent(&self) -> bool {
        self.rgba.chunks(4).any(|pixel| pixel[3] < 250)
    }
}

pub struct Textures {
    pub jar: PathBuf,
    textures: Vec<Texture>,
    looks: Vec<Look>,
    /// Keyed by namespaced block name.
    states: HashMap<String, Vec<Variant>>,
    tints: Tints,
    made: Mutex<Made>,
}

/// Looks made while worlds are read, from the jar's entity textures: banners with their
/// patterns, signs, paintings… They are leaked, to be lent out like the jar's own for as long
/// as the program runs.
struct Made {
    archive: Archive,
    looks: Vec<&'static Look>,
    textures: Vec<&'static Texture>,
    by_key: HashMap<String, Option<LookId>>,
    parts_by_key: HashMap<String, Parts>,
    image_sizes: HashMap<String, Option<(usize, usize)>>,
    /// Made textures by their pixels, so that each is made once.
    by_pixels: HashMap<Vec<u8>, TextureId>,
    /// What looks are made from, read once: the font of sign text…
    kept: HashMap<String, std::sync::Arc<dyn std::any::Any + Send + Sync>>,
}

/// The looks of something spread over several blocks, by their place from the first one.
pub type Parts = std::sync::Arc<[([i32; 3], LookId)]>;

/// Lets [`Textures::made_look`] build a look.
pub struct Maker<'a> {
    base: &'a Textures,
    made: &'a mut Made,
    first_texture: usize,
}

/// A whole PNG image.
pub struct Image {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

impl Image {
    /// The pixel at `(x, y)`, transparent outside.
    pub fn pixel(&self, x: usize, y: usize) -> [u8; 4] {
        if x >= self.width || y >= self.height {
            return [0; 4];
        }
        let i = (y * self.width + x) * 4;
        [self.rgba[i], self.rgba[i + 1], self.rgba[i + 2], self.rgba[i + 3]]
    }
}

impl Maker<'_> {
    /// `path` inside `assets/minecraft/textures/`, without `.png`.
    pub fn image(&mut self, path: &str) -> Option<Image> {
        let data = self.made.archive.read(&format!("assets/minecraft/textures/{path}.png")).ok()??;
        decode_image(&data).ok()
    }

    /// Any file of the jar.
    pub fn file(&mut self, path: &str) -> Option<Vec<u8>> {
        self.made.archive.read(path).ok()?
    }

    /// What `make` gives, made once for `key`.
    pub fn kept<T: std::any::Any + Send + Sync>(&mut self, key: &str, make: impl FnOnce(&mut Maker) -> T) -> std::sync::Arc<T> {
        if let Some(kept) = self.made.kept.get(key).cloned().and_then(|kept| kept.downcast::<T>().ok()) {
            return kept;
        }
        let kept = std::sync::Arc::new(make(self));
        self.made.kept.insert(key.to_owned(), kept.clone());
        kept
    }

    /// The `width` × `height` pixels of `image` from `(x, y)`, stretched to a texture.
    pub fn texture_from(&mut self, image: &Image, (x, y): (usize, usize), (width, height): (usize, usize)) -> TextureId {
        let mut rgba = Vec::with_capacity(TILE_BYTES);
        for row in 0..TILE {
            for column in 0..TILE {
                rgba.extend_from_slice(&image.pixel(x + column * width / TILE, y + row * height / TILE));
            }
        }
        self.texture(rgba)
    }

    /// A texture of `TILE` × `TILE` RGBA pixels.
    pub fn texture(&mut self, rgba: Vec<u8>) -> TextureId {
        debug_assert_eq!(rgba.len(), TILE_BYTES);
        if let Some(&id) = self.made.by_pixels.get(&rgba) {
            return id;
        }
        let id = (self.first_texture + self.made.textures.len()) as TextureId;
        self.made.textures.push(Box::leak(Box::new(texture_from_rgba(rgba.clone()))));
        self.made.by_pixels.insert(rgba, id);
        id
    }

    /// A look of the jar, by block name and properties.
    pub fn jar_look(&self, name: &str, properties: &[(String, String)]) -> Option<&Look> {
        let id = self.base.look_of(name, properties)?;
        self.base.looks.get(id.index as usize)
    }

    /// The RGBA pixel of a texture at `uv`, in texture widths.
    pub fn texel(&self, texture: TextureId, [u, v]: [f32; 2]) -> [u8; 4] {
        let rgba = match (texture as usize).checked_sub(self.first_texture) {
            Some(made) => &self.made.textures[made].rgba,
            None => &self.base.textures[texture as usize].rgba,
        };
        let index = |c: f32| ((c * TILE as f32) as usize).min(TILE - 1);
        let i = (index(v) * TILE + index(u)) * 4;
        [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
    }
}

struct Variant {
    /// `property=value` pairs the block must have; empty for any block.
    conditions: Vec<(String, String)>,
    look: LookId,
}

/// A model placed by a blockstate, turned by `x` then `y` degrees.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Part {
    model: String,
    x: i32,
    y: i32,
}

const GRASS_TINT: [u8; 3] = biome::PLAINS_GRASS;
const FOLIAGE_TINT: [u8; 3] = biome::PLAINS_FOLIAGE;
const SPRUCE_TINT: [u8; 3] = [0x61, 0x99, 0x61];
const BIRCH_TINT: [u8; 3] = [0x80, 0xA7, 0x55];
const LILY_PAD_TINT: [u8; 3] = [0x20, 0x80, 0x30];
const REDSTONE_TINT: [u8; 3] = [0xC8, 0x18, 0x0C];
/// Of fallen leaves, which hardly change from a biome to another.
const DRY_FOLIAGE_TINT: [u8; 3] = [0xA3, 0x75, 0x46];
const GROWN_STEM_TINT: [u8; 3] = [0xE0, 0xC7, 0x1C];
const NO_TINT: [u8; 3] = [0xFF; 3];

/// Leaves are drawn opaque, as with the game's "fast" graphics: their holes take this share
/// of the texture's mean colour.
const LEAF_HOLE_BRIGHTNESS: f32 = 0.55;

impl Textures {
    pub fn load(jar: &Path) -> Result<Textures> {
        let archive = Archive::open(jar)?;
        // The files most looks need, decompressed and read on all cores.
        let files = |folder: &str, extension: &str| -> Vec<(String, &str)> {
            let named = archive.names().filter_map(|path| {
                let (namespace, rest) = path.strip_prefix("assets/")?.split_once('/')?;
                let name = rest.strip_prefix(folder)?.strip_prefix('/')?.strip_suffix(extension)?;
                Some((format!("{namespace}:{name}"), path))
            });
            named.collect()
        };
        let read_json = |path: &str| json::parse(&String::from_utf8_lossy(&archive.read(path).ok()??)).ok();
        let (blockstate_files, model_files, texture_files) =
            (files("blockstates", ".json"), files("models/block", ".json"), files("textures/block", ".png"));
        if blockstate_files.is_empty() {
            bail!("{} holds no block (is it the game's .jar?)", jar.display());
        }
        let (mut blockstates, (read_models, read_textures)) = rayon::join(
            || -> Vec<(String, Value)> {
                blockstate_files.into_par_iter().filter_map(|(block, path)| Some((block, read_json(path)?))).collect()
            },
            || {
                rayon::join(
                    || -> HashMap<String, Value> {
                        let read = model_files.into_par_iter();
                        read.filter_map(|(id, path)| Some((namespaced_in(&id, "block"), read_json(path)?))).collect()
                    },
                    || -> HashMap<String, Texture> {
                        let read = texture_files.into_par_iter();
                        read.filter_map(|(id, path)| {
                            Some((namespaced_in(&id, "block"), decode_texture(&archive.read(path).ok()??).ok()?))
                        })
                        .collect()
                    },
                )
            },
        );
        blockstates.sort_by(|a, b| a.0.cmp(&b.0));

        let files = JarFiles { archive, models: read_models, textures: read_textures };
        let per_thread = blockstates.len().div_ceil(2 * rayon::current_num_threads()).max(1);
        let built: Vec<BuiltLooks> =
            blockstates.par_chunks(per_thread).map(|blockstates| Loader::new(&files).build(blockstates)).collect();

        // Each part numbered its textures and looks from 0.
        let mut textures = vec![white_texture()];
        let mut texture_ids: HashMap<String, TextureId> = HashMap::new();
        let mut looks: Vec<Look> = Vec::new();
        let mut states = HashMap::new();
        for part in built {
            let mut ids: Vec<TextureId> = vec![0];
            for (key, texture) in part.textures {
                ids.push(*texture_ids.entry(key).or_insert_with(|| {
                    textures.push(texture);
                    (textures.len() - 1) as TextureId
                }));
            }
            let first_look = looks.len();
            looks.extend(part.looks.into_iter().map(|mut look| {
                let faces = look.faces.iter_mut().chain(look.sparse_faces.iter_mut().flatten()).map(|face| &mut face.texture);
                faces.chain(look.quads.iter_mut().map(|quad| &mut quad.texture)).for_each(|id| *id = ids[*id as usize]);
                look
            }));
            if looks.len() > u16::MAX as usize {
                bail!("too many block models in {}", jar.display());
            }
            for (block, mut variants) in part.states {
                variants.iter_mut().for_each(|variant| variant.look.index += first_look as u16);
                states.insert(block, variants);
            }
        }
        let color_map = |name: &str| {
            let data = files.archive.read(&format!("assets/minecraft/textures/colormap/{name}.png")).ok()??;
            decode_color_map(&data).ok()
        };
        let (grass_map, foliage_map) = (color_map("grass"), color_map("foliage"));
        let tints = Tints::new(grass_map.as_ref(), foliage_map.as_ref());
        let made = Mutex::new(Made { archive: files.archive, looks: Vec::new(), textures: Vec::new(), by_key: HashMap::new(), parts_by_key: HashMap::new(), image_sizes: HashMap::new(), by_pixels: HashMap::new(), kept: HashMap::new() });
        Ok(Textures { jar: jar.to_owned(), textures, looks, states, tints, made })
    }

    pub fn block_count(&self) -> usize {
        self.states.len()
    }

    pub fn texture_count(&self) -> usize {
        self.textures.len() + self.made().textures.len()
    }

    pub fn texture(&self, id: TextureId) -> &Texture {
        match self.textures.get(id as usize) {
            Some(texture) => texture,
            None => self.made().textures[id as usize - self.textures.len()],
        }
    }

    pub fn look(&self, id: LookId) -> &Look {
        match self.looks.get(id.index as usize) {
            Some(look) => look,
            None => self.made().looks[id.index as usize - self.looks.len()],
        }
    }

    fn made(&self) -> std::sync::MutexGuard<'_, Made> {
        self.made.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Width and height of an image of `assets/minecraft/textures/`.
    pub fn image_size(&self, path: &str) -> Option<(usize, usize)> {
        let mut made = self.made();
        if let Some(&size) = made.image_sizes.get(path) {
            return size;
        }
        let data = made.archive.read(&format!("assets/minecraft/textures/{path}.png")).ok().flatten();
        let size = data.and_then(|data| decode_image(&data).ok()).map(|image| (image.width, image.height));
        made.image_sizes.insert(path.to_owned(), size);
        size
    }

    /// The look made once for `key` by `make`, which may return `None` when the jar lacks
    /// what it needs.
    pub fn made_look(&self, key: &str, make: impl FnOnce(&mut Maker) -> Option<Look>) -> Option<LookId> {
        let mut made = self.made();
        if let Some(&id) = made.by_key.get(key) {
            return id;
        }
        let first_texture = self.textures.len();
        let look = make(&mut Maker { base: self, made: &mut made, first_texture });
        let id = look.and_then(|look| self.keep(&mut made, look));
        made.by_key.insert(key.to_owned(), id);
        id
    }

    /// Like [`Textures::made_look`], for what reaches over several blocks.
    pub fn made_parts(&self, key: &str, make: impl FnOnce(&mut Maker) -> Vec<([i32; 3], Look)>) -> Parts {
        let mut made = self.made();
        if let Some(parts) = made.parts_by_key.get(key) {
            return parts.clone();
        }
        let first_texture = self.textures.len();
        let looks = make(&mut Maker { base: self, made: &mut made, first_texture });
        let parts: Parts = looks.into_iter().filter_map(|(place, look)| Some((place, self.keep(&mut made, look)?))).collect();
        made.parts_by_key.insert(key.to_owned(), parts.clone());
        parts
    }

    fn keep(&self, made: &mut Made, look: Look) -> Option<LookId> {
        let index = u16::try_from(self.looks.len() + made.looks.len()).ok()?;
        let id = LookId { index, shape: look.shape };
        made.looks.push(Box::leak(Box::new(look)));
        Some(id)
    }

    /// `name` is namespaced (`minecraft:oak_log`); without properties, the first variant is taken.
    pub fn look_of(&self, name: &str, properties: &[(String, String)]) -> Option<LookId> {
        let variants = self.states.get(name).or_else(|| self.states.get(renamed_block(name)?))?;
        let matches = |variant: &&Variant| {
            variant.conditions.iter().all(|(key, value)| properties.iter().any(|(k, v)| k == key && v == value))
        };
        variants.iter().find(matches).or(variants.first()).map(|variant| variant.look)
    }

    pub fn tints(&self) -> &Tints {
        &self.tints
    }

    /// The block's tint in `biome`.
    pub fn tint(&self, id: LookId, biome: Biome) -> [u8; 3] {
        let look = self.look(id);
        match look.tint_source {
            TintSource::Fixed => look.tint,
            TintSource::Grass => self.tints.grass(biome),
            TintSource::Foliage => self.tints.foliage(biome),
            TintSource::Water => biome.water(),
        }
    }

    /// Mean colour of one face, tinted for `biome`.
    pub fn face_color_in(&self, id: LookId, direction: Direction, biome: Biome) -> [u8; 3] {
        let face = self.look(id).faces[direction as usize];
        let average = self.texture(face.texture).average;
        if face.tinted { multiply(average, self.tint(id, biome)) } else { average }
    }

    /// Pixel `texel` of one face, tinted for `biome`; `None` in a hole.
    pub fn texel_in(&self, id: LookId, direction: Direction, texel: usize, biome: Biome) -> Option<[u8; 3]> {
        let face = self.look(id).faces[direction as usize];
        let rgba = &self.texture(face.texture).rgba[texel * 4..][..4];
        if rgba[3] < 128 {
            return None;
        }
        let color = [rgba[0], rgba[1], rgba[2]];
        Some(if face.tinted { multiply(color, self.tint(id, biome)) } else { color })
    }

    /// Mean colour of one face, tinted.
    pub fn face_color(&self, id: LookId, direction: Direction) -> [u8; 3] {
        let look = self.look(id);
        let face = look.faces[direction as usize];
        let average = self.texture(face.texture).average;
        if face.tinted { multiply(average, look.tint) } else { average }
    }

    /// Pixel `texel` (`row * TILE + column`) of one face, tinted; `None` in a hole.
    pub fn texel(&self, id: LookId, direction: Direction, texel: usize) -> Option<[u8; 3]> {
        let look = self.look(id);
        let face = look.faces[direction as usize];
        let rgba = &self.texture(face.texture).rgba[texel * 4..][..4];
        if rgba[3] < 128 {
            return None;
        }
        let color = [rgba[0], rgba[1], rgba[2]];
        Some(if face.tinted { multiply(color, look.tint) } else { color })
    }

    /// Gives `block` its look. A block the palette does not know also takes the colour of its
    /// top: the hand-picked colours are livelier than the textures' means.
    pub fn dress(&self, block: Block, name: &str, properties: &[(String, String)]) -> Block {
        let Some(id) = self.look_of(name, properties) else { return block };
        let mut dressed = Block { look: Some(id), ..block };
        if !block.known {
            dressed.color = self.face_color(id, Direction::Up);
            dressed.known = true;
        }
        dressed
    }
}

/// Blocks renamed since older worlds were saved.
fn renamed_block(name: &str) -> Option<&'static str> {
    match name {
        "minecraft:grass" => Some("minecraft:short_grass"),
        "minecraft:short_grass" => Some("minecraft:grass"),
        _ => None,
    }
}

/// Quarter turns for a block whose look turns at random: the same at every launch, like the
/// game's own.
pub fn random_turns([x, y, z]: [i32; 3]) -> u8 {
    let mut hash = (x as i64).wrapping_mul(3_129_871) ^ (z as i64).wrapping_mul(116_129_781) ^ y as i64;
    hash = hash.wrapping_mul(hash).wrapping_mul(42_317_861).wrapping_add(hash.wrapping_mul(11));
    ((hash >> 16) & 3) as u8
}

pub fn multiply(color: [u8; 3], tint: [u8; 3]) -> [u8; 3] {
    std::array::from_fn(|i| ((color[i] as u32 * tint[i] as u32 + 127) / 255) as u8)
}

fn tint_of(block: &str) -> ([u8; 3], TintSource) {
    let name = block.split_once(':').map_or(block, |(_, name)| name);
    match name {
        "water" | "bubble_column" | "water_cauldron" => (WATER_COLOR, TintSource::Water),
        "spruce_leaves" => (SPRUCE_TINT, TintSource::Fixed),
        "birch_leaves" => (BIRCH_TINT, TintSource::Fixed),
        "lily_pad" => (LILY_PAD_TINT, TintSource::Fixed),
        "redstone_wire" => (REDSTONE_TINT, TintSource::Fixed),
        "leaf_litter" => (DRY_FOLIAGE_TINT, TintSource::Fixed),
        "attached_melon_stem" | "attached_pumpkin_stem" => (GROWN_STEM_TINT, TintSource::Fixed),
        // Their models ask for a tint, but the game has none for them.
        "cherry_leaves" | "pale_oak_leaves" | "stonecutter" | "lava_cauldron" | "powder_snow_cauldron" => {
            (NO_TINT, TintSource::Fixed)
        }
        _ if name.ends_with("leaves") || name == "vine" => (FOLIAGE_TINT, TintSource::Foliage),
        _ => (GRASS_TINT, TintSource::Grass),
    }
}

/// A 256 × 256 colour map of `textures/colormap`.
fn decode_color_map(png_data: &[u8]) -> Result<ColorMap> {
    let mut decoder = png::Decoder::new(png_data);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info()?;
    let mut buffer = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buffer)?;
    if (info.width, info.height) != (256, 256) {
        bail!("colour map of {} × {} pixels", info.width, info.height);
    }
    let channels = info.color_type.samples();
    Ok(buffer.chunks(channels).take(256 * 256).map(|p| if channels >= 3 { [p[0], p[1], p[2]] } else { [p[0]; 3] }).collect())
}

fn white_texture() -> Texture {
    Texture { rgba: vec![255; TILE_BYTES], average: [255; 3], has_holes: false }
}

/// A model with what it inherits from its parents.
struct Model {
    /// Texture variables (`"all": "minecraft:block/stone"`, `"up": "#all"`), the model's own first.
    textures: Vec<(String, String)>,
    /// Its boxes, or its closest parent's.
    elements: Vec<Value>,
    /// The model and its parents, namespaced.
    lineage: Vec<String>,
}

impl Model {
    fn descends_from(&self, any_of: &[&str]) -> bool {
        self.lineage.iter().any(|model| any_of.contains(&model.as_str()))
    }

    fn resolve_texture(&self, reference: &str) -> Option<String> {
        let mut reference = reference.to_owned();
        for _ in 0..16 {
            let variable = reference.strip_prefix('#');
            // A few models leave out the `#`.
            let value = self.textures.iter().find(|(key, _)| key == variable.unwrap_or(&reference));
            match value {
                Some((_, value)) => reference = value.clone(),
                None if variable.is_none() => return Some(namespaced(&reference)),
                None => return None,
            }
        }
        None
    }
}

const CROSS_MODELS: [&str; 3] = ["minecraft:block/cross", "minecraft:block/tinted_cross", "minecraft:block/crop"];
const LEAVES_MODEL: &str = "minecraft:block/leaves";
const MAX_MODEL_DEPTH: usize = 32;
/// Beyond, a multipart block only shows its parts that need no property.
const MAX_MULTIPART_COMBINATIONS: usize = 4096;

/// The jar, with the files most blocks need read ahead, by id.
struct JarFiles {
    archive: Archive,
    models: HashMap<String, Value>,
    textures: HashMap<String, Texture>,
}

/// Builds the looks of some of the blocks.
struct Loader<'a> {
    files: &'a JarFiles,
    models: HashMap<String, Option<Rc<Model>>>,
    texture_ids: HashMap<String, TextureId>,
    /// With their key in `texture_ids`; numbered from 1, after the white one.
    textures: Vec<(String, Texture)>,
    looks: Vec<Look>,
    look_ids: HashMap<(String, Vec<Part>), LookId>,
}

struct BuiltLooks {
    textures: Vec<(String, Texture)>,
    looks: Vec<Look>,
    states: Vec<(String, Vec<Variant>)>,
}

impl<'a> Loader<'a> {
    fn new(files: &'a JarFiles) -> Loader<'a> {
        Loader {
            files,
            models: HashMap::new(),
            texture_ids: HashMap::new(),
            textures: Vec::new(),
            looks: Vec::new(),
            look_ids: HashMap::new(),
        }
    }

    fn build(mut self, blockstates: &[(String, Value)]) -> BuiltLooks {
        let read = blockstates.iter().map(|(block, blockstate)| (block.clone(), self.variants(block, blockstate)));
        let states = read.filter(|(_, variants)| !variants.is_empty()).collect();
        BuiltLooks { textures: self.textures, looks: self.looks, states }
    }

    fn variants(&mut self, block: &str, blockstate: &Value) -> Vec<Variant> {
        let mut variants = Vec::new();
        if let Some(entries) = blockstate.get("variants").and_then(Value::as_object) {
            for (key, choices) in entries {
                let conditions = key
                    .split(',')
                    .filter_map(|pair| pair.split_once('='))
                    .map(|(k, v)| (k.to_owned(), v.to_owned()))
                    .collect();
                let Some((part, random_rotation)) = part_of_choices(choices) else { continue };
                if let Some(look) = self.look_of_parts(block, vec![part], random_rotation) {
                    variants.push(Variant { conditions, look });
                }
            }
        } else if let Some(parts) = blockstate.get("multipart").and_then(Value::as_array) {
            variants = self.multipart_variants(block, parts);
        }
        variants
    }

    /// A multipart block (fence, wall, pane) shows every part whose `when` its properties
    /// match. One variant is made for each combination of the values the conditions name,
    /// plus "any other value", which leaves its property out: being tried last, it only
    /// matches what the others do not.
    fn multipart_variants(&mut self, block: &str, parts: &[Value]) -> Vec<Variant> {
        let parts: Vec<(Option<&Value>, Part)> = parts
            .iter()
            .filter_map(|part| Some((part.get("when"), part_of_choices(part.get("apply")?)?.0)))
            .collect();
        let mut properties: Vec<(String, Vec<String>)> = Vec::new();
        for (when, _) in &parts {
            if let Some(when) = when {
                collect_condition_values(when, &mut properties);
            }
        }
        let combinations: usize = properties.iter().map(|(_, values)| values.len() + 1).product();
        if combinations > MAX_MULTIPART_COMBINATIONS {
            properties.clear();
        }

        let mut variants = Vec::new();
        let mut choice = vec![0; properties.len()];
        loop {
            let assignment: Vec<(String, String)> = properties
                .iter()
                .zip(&choice)
                .map(|((key, values), &i)| (key.clone(), values.get(i).cloned().unwrap_or_default()))
                .collect();
            let shown: Vec<Part> = parts
                .iter()
                .filter(|(when, _)| when.is_none_or(|when| condition_holds(when, &assignment)))
                .map(|(_, part)| part.clone())
                .collect();
            if let Some(look) = self.look_of_parts(block, shown, false) {
                let conditions = assignment.into_iter().filter(|(_, value)| !value.is_empty()).collect();
                variants.push(Variant { conditions, look });
            }
            // Next combination, the last property changing fastest.
            let Some(position) = (0..choice.len()).rev().find(|&i| choice[i] < properties[i].1.len()) else {
                break;
            };
            choice[position] += 1;
            choice[position + 1..].fill(0);
        }
        variants
    }

    fn look_of_parts(&mut self, block: &str, parts: Vec<Part>, random_rotation: bool) -> Option<LookId> {
        if parts.is_empty() {
            return None;
        }
        let key = (block.to_owned(), parts);
        if let Some(&id) = self.look_ids.get(&key) {
            return Some(id);
        }
        let look = self.build_look(block, &key.1, random_rotation)?;
        let id = LookId { index: u16::try_from(self.looks.len()).ok()?, shape: look.shape };
        self.looks.push(look);
        self.look_ids.insert(key, id);
        Some(id)
    }

    fn build_look(&mut self, block: &str, parts: &[Part], random_rotation: bool) -> Option<Look> {
        let models: Vec<(Rc<Model>, &Part)> =
            parts.iter().filter_map(|part| Some((self.model(&part.model, 0)?, part))).collect();
        let (first_model, first_part) = models.first().cloned()?;
        let is_cross = models.iter().any(|(model, _)| model.descends_from(&CROSS_MODELS));
        // Leaves that are never tinted (azalea, poplar) have the model of a plain cube.
        let is_leaves = block.ends_with("_leaves") || models.iter().any(|(model, _)| model.descends_from(&[LEAVES_MODEL]));

        let mut quads = Vec::new();
        for (model, part) in &models {
            for element in &model.elements {
                self.push_element_quads(&mut quads, model, element, part);
            }
        }
        let is_full_cube = models.len() == 1 && first_model.elements.len() == 1 && is_full_cube(&first_model.elements[0]);

        let first_element_faces = |loader: &mut Loader, fill_holes: bool| {
            let mut faces: [Option<FaceTexture>; 6] = [None; 6];
            if let Some(element_faces) = first_model.elements.first().and_then(|element| element.get("faces")) {
                for direction in Direction::ALL {
                    let Some(face) = element_faces.get(direction.name()) else { continue };
                    let texture = face.get("texture").and_then(Value::as_str).and_then(|r| first_model.resolve_texture(r));
                    let Some(texture) = texture.and_then(|texture| loader.texture_id(&texture, fill_holes)) else {
                        continue;
                    };
                    faces[direction as usize] = Some(FaceTexture { texture, tinted: face.get("tintindex").is_some() });
                }
            } else if matches!(block, "minecraft:water" | "minecraft:lava") {
                let texture = first_model.resolve_texture("#particle").and_then(|p| loader.texture_id(&p, false));
                if let Some(texture) = texture {
                    faces = [Some(FaceTexture { texture, tinted: block == "minecraft:water" }); 6];
                }
            }
            // Faces the element leaves out (a cross has only two) take one of the others.
            let any_face = faces.iter().flatten().next().copied()?;
            let faces = faces.map(|face| face.unwrap_or(any_face));
            Some(if is_cross { faces } else { turned_faces(faces, first_part.x, first_part.y) })
        };
        let faces = first_element_faces(self, is_leaves)?;
        let sparse_faces = if is_leaves { first_element_faces(self, false) } else { None };

        let shape = if is_cross {
            Shape::Cross
        } else if is_full_cube || first_model.elements.is_empty() {
            if is_leaves {
                Shape::Leaves
            } else if faces.iter().any(|face| self.textures[face.texture as usize - 1].1.has_holes) {
                Shape::Cutout
            } else {
                Shape::Cube
            }
        } else {
            Shape::Model
        };
        if matches!(shape, Shape::Cube | Shape::Cutout | Shape::Leaves) {
            quads.clear();
        }
        let (tint, tint_source) = tint_of(block);
        Some(Look { faces, tint, tint_source, shape, random_rotation, quads, sparse_faces, light: light_level(block), stands_apart: false })
    }

    fn push_element_quads(&mut self, quads: &mut Vec<Quad>, model: &Model, element: &Value, part: &Part) {
        let (Some(from), Some(to)) = (vec3(element.get("from")), vec3(element.get("to"))) else { return };
        let Some(faces) = element.get("faces") else { return };
        let rotation = element.get("rotation");
        for direction in Direction::ALL {
            let Some(face) = faces.get(direction.name()) else { continue };
            let texture = face.get("texture").and_then(Value::as_str).and_then(|r| model.resolve_texture(r));
            let Some(texture) = texture.and_then(|texture| self.texture_id(&texture, false)) else { continue };
            let mut quad = box_face(direction, from, to, face.get("uv").and_then(Value::as_array));
            quad.texture = texture;
            quad.tinted = face.get("tintindex").is_some();
            let quarter_turns = face.get("rotation").and_then(Value::as_f64).unwrap_or(0.0) as i32 / 90;
            for _ in 0..quarter_turns.rem_euclid(4) {
                (quad.uv, quad.du, quad.dv) = ([quad.uv[0] + quad.dv[0], quad.uv[1] + quad.dv[1]], quad.dv.map(|c| -c), quad.du);
            }
            quad.cullface = face.get("cullface").and_then(Value::as_str).and_then(Direction::named);
            if let Some(rotation) = rotation {
                rotate_element(&mut quad, rotation);
            }
            turn_quad(&mut quad, part.x, part.y);
            quads.push(quad);
        }
    }

    fn model(&mut self, id: &str, depth: usize) -> Option<Rc<Model>> {
        if let Some(cached) = self.models.get(id) {
            return cached.clone();
        }
        if depth > MAX_MODEL_DEPTH {
            return None;
        }
        let model = self.read_model(id, depth).map(Rc::new);
        self.models.insert(id.to_owned(), model.clone());
        model
    }

    fn read_model(&mut self, id: &str, depth: usize) -> Option<Model> {
        let (namespace, path) = id.split_once(':')?;
        let read;
        let json = match self.files.models.get(id) {
            Some(json) => json,
            None => {
                let data = self.files.archive.read(&format!("assets/{namespace}/models/{path}.json")).ok()??;
                read = json::parse(&String::from_utf8_lossy(&data)).ok()?;
                &read
            }
        };

        let parent = match json.get("parent").and_then(Value::as_str) {
            Some(parent) if !parent.starts_with("builtin/") => self.model(&namespaced(parent), depth + 1),
            _ => None,
        };
        let mut textures: Vec<(String, String)> = json
            .get("textures")
            .and_then(Value::as_object)
            .map(|entries| {
                entries.iter().filter_map(|(key, value)| Some((key.clone(), texture_path(value)?.to_owned()))).collect()
            })
            .unwrap_or_default();
        let mut elements = json.get("elements").and_then(Value::as_array).map(<[Value]>::to_vec);
        let mut lineage = vec![id.to_owned()];
        if let Some(parent) = parent {
            textures.extend(parent.textures.iter().cloned());
            elements = elements.or_else(|| Some(parent.elements.clone()));
            lineage.extend(parent.lineage.iter().cloned());
        }
        Some(Model { textures, elements: elements.unwrap_or_default(), lineage })
    }

    /// Leaves get a copy of their texture with the holes filled.
    fn texture_id(&mut self, id: &str, fill_holes: bool) -> Option<TextureId> {
        let key = if fill_holes { format!("{id}#filled") } else { id.to_owned() };
        if let Some(&texture) = self.texture_ids.get(&key) {
            return Some(texture);
        }
        let (namespace, path) = id.split_once(':')?;
        let mut texture = match self.files.textures.get(id) {
            Some(texture) => texture.clone(),
            None => decode_texture(&self.files.archive.read(&format!("assets/{namespace}/textures/{path}.png")).ok()??).ok()?,
        };
        if fill_holes {
            fill_texture_holes(&mut texture);
        }
        self.textures.push((key.clone(), texture));
        let texture_id = self.textures.len() as TextureId;
        self.texture_ids.insert(key, texture_id);
        Some(texture_id)
    }
}

/// A model's texture: its path, or since 26.1 an object that also says how to blend it (glass).
fn texture_path(value: &Value) -> Option<&str> {
    value.as_str().or_else(|| value.get("sprite")?.as_str())
}

/// `choices` is one model, or a list the game picks from at random: the first is taken, and
/// a list says the block's look turns at random.
fn part_of_choices(choices: &Value) -> Option<(Part, bool)> {
    let (first, random_rotation) = match choices {
        Value::Array(list) => (list.first()?, list.len() > 1),
        single => (single, false),
    };
    let degrees = |key: &str| first.get(key).and_then(Value::as_f64).unwrap_or(0.0) as i32;
    let model = namespaced(first.get("model")?.as_str()?);
    Some((Part { model, x: degrees("x"), y: degrees("y") }, random_rotation))
}

/// `{"north": "side|up"}`, possibly nested in `OR` and `AND` lists.
fn collect_condition_values(when: &Value, properties: &mut Vec<(String, Vec<String>)>) {
    let Some(entries) = when.as_object() else { return };
    for (key, value) in entries {
        if key == "OR" || key == "AND" {
            for nested in value.as_array().unwrap_or_default() {
                collect_condition_values(nested, properties);
            }
            continue;
        }
        let index = match properties.iter().position(|(name, _)| name == key) {
            Some(index) => index,
            None => {
                properties.push((key.clone(), Vec::new()));
                properties.len() - 1
            }
        };
        for option in condition_text(value).split('|') {
            if !properties[index].1.iter().any(|known| known == option) {
                properties[index].1.push(option.to_owned());
            }
        }
    }
}

/// An empty value in `assignment` stands for a value no condition names.
fn condition_holds(when: &Value, assignment: &[(String, String)]) -> bool {
    let Some(entries) = when.as_object() else { return false };
    entries.iter().all(|(key, value)| match key.as_str() {
        "OR" => value.as_array().unwrap_or_default().iter().any(|nested| condition_holds(nested, assignment)),
        "AND" => value.as_array().unwrap_or_default().iter().all(|nested| condition_holds(nested, assignment)),
        _ => {
            let actual = assignment.iter().find(|(name, _)| name == key).map_or("", |(_, v)| v.as_str());
            !actual.is_empty() && condition_text(value).split('|').any(|option| option == actual)
        }
    })
}

fn condition_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

fn vec3(value: Option<&Value>) -> Option<[f32; 3]> {
    let list = value?.as_array()?;
    if list.len() != 3 {
        return None;
    }
    let mut out = [0.0; 3];
    for (slot, item) in out.iter_mut().zip(list) {
        *slot = item.as_f64()? as f32;
    }
    Some(out)
}

fn is_full_cube(element: &Value) -> bool {
    vec3(element.get("from")) == Some([0.0; 3])
        && vec3(element.get("to")) == Some([16.0; 3])
        && element.get("rotation").is_none()
}

/// Faces of a model turned by a blockstate: `faces[d]` goes to the direction `d` turns to.
fn turned_faces(model_faces: [FaceTexture; 6], x_rotation: i32, y_rotation: i32) -> [FaceTexture; 6] {
    let mut faces = model_faces;
    for direction in Direction::ALL {
        let mut turned = direction;
        for _ in 0..x_rotation.rem_euclid(360) / 90 {
            turned = turned.turned_around_x();
        }
        for _ in 0..y_rotation.rem_euclid(360) / 90 {
            turned = turned.turned_around_y();
        }
        faces[turned as usize] = model_faces[direction as usize];
    }
    faces
}

/// The face of the box from `from` to `to` (in sixteenths) on side `direction`, its texture
/// upright as the game draws it: `uv` is `[u0, v0, u1, v1]` in sixteenths, by default the
/// face's own outline projected on the texture.
fn box_face(direction: Direction, from: [f32; 3], to: [f32; 3], uv: Option<&[Value]>) -> Quad {
    let [fx, fy, fz] = from;
    let [tx, ty, tz] = to;
    let (corner, u, v, default_uv) = match direction {
        Direction::Up => ([fx, ty, fz], [tx - fx, 0.0, 0.0], [0.0, 0.0, tz - fz], [fx, fz, tx, tz]),
        Direction::Down => ([fx, fy, tz], [tx - fx, 0.0, 0.0], [0.0, 0.0, fz - tz], [fx, 16.0 - tz, tx, 16.0 - fz]),
        Direction::North => {
            ([tx, ty, fz], [fx - tx, 0.0, 0.0], [0.0, fy - ty, 0.0], [16.0 - tx, 16.0 - ty, 16.0 - fx, 16.0 - fy])
        }
        Direction::South => ([fx, ty, tz], [tx - fx, 0.0, 0.0], [0.0, fy - ty, 0.0], [fx, 16.0 - ty, tx, 16.0 - fy]),
        Direction::West => ([fx, ty, fz], [0.0, 0.0, tz - fz], [0.0, fy - ty, 0.0], [fz, 16.0 - ty, tz, 16.0 - fy]),
        Direction::East => {
            ([tx, ty, tz], [0.0, 0.0, fz - tz], [0.0, fy - ty, 0.0], [16.0 - tz, 16.0 - ty, 16.0 - fz, 16.0 - fy])
        }
    };
    let explicit_uv = uv.filter(|uv| uv.len() == 4).and_then(|uv| {
        let mut out = [0.0; 4];
        for (slot, item) in out.iter_mut().zip(uv) {
            *slot = item.as_f64()? as f32;
        }
        Some(out)
    });
    let [u0, v0, u1, v1] = explicit_uv.unwrap_or(default_uv);
    let sixteenth = |p: [f32; 3]| p.map(|c| c / 16.0);
    Quad {
        corner: sixteenth(corner),
        u: sixteenth(u),
        v: sixteenth(v),
        normal: direction.vector().map(|c| c as f32),
        uv: [u0 / 16.0, v0 / 16.0],
        du: [(u1 - u0) / 16.0, 0.0],
        dv: [0.0, (v1 - v0) / 16.0],
        texture: WHITE_TEXTURE,
        tinted: false,
        cullface: None,
    }
}

/// An element's own rotation: `angle` degrees around `axis` through `origin`, stretched back
/// to the block's width with `rescale` (crosses' planes span the block's diagonal). Newer models
/// may give an angle for each axis instead.
fn rotate_element(quad: &mut Quad, rotation: &Value) {
    let angle = |key: &str| rotation.get(key).and_then(Value::as_f64).unwrap_or(0.0) as f32;
    let turns = match rotation.get("axis").and_then(Value::as_str) {
        Some("x") => [angle("angle"), 0.0, 0.0],
        Some("z") => [0.0, 0.0, angle("angle")],
        Some(_) => [0.0, angle("angle"), 0.0],
        None => ["x", "y", "z"].map(angle),
    };
    for (axis, angle) in turns.into_iter().enumerate().filter(|(_, angle)| *angle != 0.0) {
        rotate_around(quad, axis, angle, rotation);
    }
}

fn rotate_around(quad: &mut Quad, axis: usize, angle: f32, rotation: &Value) {
    let origin = vec3(rotation.get("origin")).unwrap_or([8.0; 3]).map(|c| c / 16.0);
    let rescale = rotation.get("rescale").is_some_and(|r| matches!(r, Value::Bool(true)));
    let (sin, cos) = angle.to_radians().sin_cos();
    let stretch = if rescale { 1.0 / cos.abs() } else { 1.0 };
    let (a, b) = match axis {
        0 => (1, 2),
        1 => (2, 0),
        _ => (0, 1),
    };
    let turn_vector = |vector: [f32; 3], is_point: bool| {
        let mut out = vector;
        let scale = if is_point { stretch } else { 1.0 };
        let (va, vb) = (vector[a] * scale, vector[b] * scale);
        out[a] = va * cos - vb * sin;
        out[b] = va * sin + vb * cos;
        out
    };
    let turn_point = |point: [f32; 3]| {
        let relative: [f32; 3] = std::array::from_fn(|k| point[k] - origin[k]);
        let turned = turn_vector(relative, true);
        std::array::from_fn(|k| turned[k] + origin[k])
    };
    let corner = turn_point(quad.corner);
    let along_u = turn_point(std::array::from_fn(|k| quad.corner[k] + quad.u[k]));
    let along_v = turn_point(std::array::from_fn(|k| quad.corner[k] + quad.v[k]));
    quad.u = std::array::from_fn(|k| along_u[k] - corner[k]);
    quad.v = std::array::from_fn(|k| along_v[k] - corner[k]);
    quad.corner = corner;
    quad.normal = turn_vector(quad.normal, false);
}

/// A blockstate's rotation of the whole model, around the block's centre.
pub(crate) fn turn_quad(quad: &mut Quad, x_rotation: i32, y_rotation: i32) {
    for (around_x, degrees) in [(true, x_rotation), (false, y_rotation)] {
        let rotate = |[x, y, z]: [f32; 3]| if around_x { [x, z, -y] } else { [-z, y, x] };
        for _ in 0..degrees.rem_euclid(360) / 90 {
            quad.corner = rotate(quad.corner.map(|c| c - 0.5)).map(|c| c + 0.5);
            quad.u = rotate(quad.u);
            quad.v = rotate(quad.v);
            quad.normal = rotate(quad.normal);
            quad.cullface =
                quad.cullface.map(|face| if around_x { face.turned_around_x() } else { face.turned_around_y() });
        }
    }
}

fn light_level(block: &str) -> u8 {
    let name = block.split_once(':').map_or(block, |(_, name)| name);
    match name {
        "magma_block" => 3,
        "sea_pickle" => 6,
        "redstone_torch" | "redstone_wall_torch" => 7,
        "soul_fire" | "soul_campfire" | "soul_torch" | "soul_wall_torch" | "soul_lantern" | "crying_obsidian" => 10,
        "end_rod" => 14,
        "lava" | "glowstone" | "sea_lantern" | "shroomlight" | "jack_o_lantern" | "fire" | "campfire" | "beacon" => 15,
        _ if name.ends_with("torch") => 14,
        _ if name.ends_with("lantern") || name.ends_with("froglight") => 15,
        _ => 0,
    }
}

/// `minecraft:stone` in `block` is `minecraft:block/stone`.
fn namespaced_in(id: &str, folder: &str) -> String {
    id.split_once(':').map_or_else(String::new, |(namespace, name)| format!("{namespace}:{folder}/{name}"))
}

fn namespaced(id: &str) -> String {
    if id.contains(':') { id.to_owned() } else { format!("minecraft:{id}") }
}

/// Keeps the first frame of animated textures (frames are stacked vertically), and brings
/// larger textures down to `TILE` pixels.
fn decode_texture(png_data: &[u8]) -> Result<Texture> {
    let mut decoder = png::Decoder::new(png_data);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info()?;
    let mut buffer = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buffer)?;
    let (width, height) = (info.width as usize, info.height as usize);
    let channels = info.color_type.samples();
    if width == 0 || height < width {
        bail!("texture of {width} × {height} pixels");
    }
    let pixel = |x: usize, y: usize| -> [u8; 4] {
        let i = (y * width + x) * channels;
        match info.color_type {
            png::ColorType::Grayscale => [buffer[i], buffer[i], buffer[i], 255],
            png::ColorType::GrayscaleAlpha => [buffer[i], buffer[i], buffer[i], buffer[i + 1]],
            png::ColorType::Rgb => [buffer[i], buffer[i + 1], buffer[i + 2], 255],
            _ => [buffer[i], buffer[i + 1], buffer[i + 2], buffer[i + 3]],
        }
    };

    let mut rgba = Vec::with_capacity(TILE_BYTES);
    for y in 0..TILE {
        for x in 0..TILE {
            rgba.extend_from_slice(&pixel(x * width / TILE, y * width / TILE));
        }
    }
    Ok(texture_from_rgba(rgba))
}

/// Any PNG, as RGBA.
pub(crate) fn decode_image(png_data: &[u8]) -> Result<Image> {
    let mut decoder = png::Decoder::new(png_data);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info()?;
    let mut buffer = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buffer)?;
    let (width, height) = (info.width as usize, info.height as usize);
    let channels = info.color_type.samples();
    let mut rgba = Vec::with_capacity(width * height * 4);
    for pixel in buffer.chunks(channels).take(width * height) {
        rgba.extend_from_slice(&match info.color_type {
            png::ColorType::Grayscale => [pixel[0], pixel[0], pixel[0], 255],
            png::ColorType::GrayscaleAlpha => [pixel[0], pixel[0], pixel[0], pixel[1]],
            png::ColorType::Rgb => [pixel[0], pixel[1], pixel[2], 255],
            _ => [pixel[0], pixel[1], pixel[2], pixel[3]],
        });
    }
    Ok(Image { width, height, rgba })
}

fn texture_from_rgba(rgba: Vec<u8>) -> Texture {
    let opaque: Vec<&[u8]> = rgba.chunks(4).filter(|p| p[3] >= 128).collect();
    let has_holes = opaque.len() < TILE * TILE;
    let counted: Vec<&[u8]> = if opaque.is_empty() { rgba.chunks(4).collect() } else { opaque };
    let average = std::array::from_fn(|c| {
        let sum: u32 = counted.iter().map(|p| p[c] as u32).sum();
        (sum / counted.len() as u32) as u8
    });
    Texture { rgba, average, has_holes }
}

fn fill_texture_holes(texture: &mut Texture) {
    let hole_color = texture.average.map(|c| (c as f32 * LEAF_HOLE_BRIGHTNESS) as u8);
    for pixel in texture.rgba.chunks_mut(4) {
        if pixel[3] < 128 {
            pixel.copy_from_slice(&[hole_color[0], hole_color[1], hole_color[2], 255]);
        }
        pixel[3] = 255;
    }
    texture.has_holes = false;
}

/// The jar of the game version that saved `world`, or the closest installed one.
///
/// The game's folder is the one above `saves/` when the world lies there, else the launcher's
/// default folder.
pub fn find_jar(world: &Path) -> Option<PathBuf> {
    // A Paper server also has a folder of versions, without the game.
    let installed = world
        .ancestors()
        .map(installed_versions)
        .find(|installed| !installed.is_empty())
        .or_else(|| Some(installed_versions(&default_game_dir()?)))?;

    let wanted = world_version(world);
    if let Some((_, jar)) = installed.iter().find(|(name, _)| Some(name) == wanted.as_ref()) {
        return Some(jar.clone());
    }
    // Releases only (`26.3`, not `26.3-snapshot-10`): the oldest one at least as recent as the
    // world, else the most recent one.
    let mut releases: Vec<(Vec<u32>, &PathBuf)> =
        installed.iter().filter_map(|(name, jar)| Some((release_number(name)?, jar))).collect();
    releases.sort();
    let wanted = wanted.as_deref().and_then(release_number);
    let newer = wanted.and_then(|wanted| releases.iter().find(|(number, _)| *number >= wanted));
    newer
        .or(releases.last())
        .map(|(_, jar)| (*jar).clone())
        .or_else(|| installed.first().map(|(_, jar)| jar.clone()))
}

/// The versions of the game in its folder `game_dir`, by name, with their jar.
fn installed_versions(game_dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(game_dir.join("versions")) else { return Vec::new() };
    let jars = entries.filter_map(|entry| {
        let entry = entry.ok()?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let jar = entry.path().join(format!("{name}.jar"));
        jar.is_file().then_some((name, jar))
    });
    jars.collect()
}

fn release_number(name: &str) -> Option<Vec<u32>> {
    name.split('.').map(|part| part.parse().ok()).collect()
}

fn default_game_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        return std::env::var_os("APPDATA").map(|appdata| PathBuf::from(appdata).join(".minecraft"));
    }
    let home = PathBuf::from(std::env::var_os("HOME")?);
    if cfg!(target_os = "macos") {
        Some(home.join("Library/Application Support/minecraft"))
    } else {
        Some(home.join(".minecraft"))
    }
}

/// From `level.dat`, since 1.9.
fn world_version(world: &Path) -> Option<String> {
    let root = nbt::read_file(&world.join("level.dat")).ok()?;
    Some(root.get("Data")?.get("Version")?.get("Name")?.as_str()?.to_owned())
}

/// Loads the textures of `jar`, or of the jar found for `world`. `None`, with the reason
/// printed, when there are none: the views then use plain colours.
pub fn load_for_world(world: &Path, jar: Option<&Path>) -> Option<Textures> {
    let jar = match jar {
        Some(jar) => jar.to_owned(),
        None => match find_jar(world) {
            Some(jar) => jar,
            None => {
                println!("⚠ Game not found: flat colours (give its .jar with --jar)");
                return None;
            }
        },
    };
    match Textures::load(&jar).with_context(|| format!("textures of {}", jar.display())) {
        Ok(textures) => {
            println!(
                "Textures from {}: {} blocks, {} images",
                jar.display(),
                textures.block_count(),
                textures.texture_count()
            );
            Some(textures)
        }
        Err(error) => {
            println!("⚠ {error:#}: flat colours");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotations_follow_the_game() {
        // A piston facing down is its north-facing model turned by x = 90.
        assert_eq!(Direction::North.turned_around_x(), Direction::Down);
        assert_eq!(Direction::Up.turned_around_x(), Direction::North);
        // A furnace facing east is its north-facing model turned by y = 90.
        assert_eq!(Direction::North.turned_around_y(), Direction::East);
        assert_eq!(Direction::East.turned_around_y(), Direction::South);
    }

    #[test]
    fn texture_variables_are_followed() {
        let model = Model {
            textures: vec![("up".into(), "#all".into()), ("all".into(), "block/stone".into())],
            elements: Vec::new(),
            lineage: Vec::new(),
        };
        assert_eq!(model.resolve_texture("#up").as_deref(), Some("minecraft:block/stone"));
        assert_eq!(model.resolve_texture("#missing"), None);
    }

    #[test]
    fn textures_may_say_how_to_blend() {
        let textures = json::parse(r##"{"all": {"sprite": "block/glass", "force_translucent": true}, "top": "#all"}"##).unwrap();
        assert_eq!(textures.get("all").and_then(texture_path), Some("block/glass"));
        assert_eq!(textures.get("top").and_then(texture_path), Some("#all"));
    }

    #[test]
    fn elements_turn_around_several_axes() {
        let turned = |rotation: &str| {
            let mut quad = box_face(Direction::North, [2.0, 10.0, 4.0], [6.0, 16.0, 4.0], None);
            rotate_element(&mut quad, &json::parse(rotation).unwrap());
            (quad.corner, quad.u, quad.v, quad.normal)
        };
        // Two half turns around x and z are one around y.
        let (several, single) = (
            turned(r#"{"x": 180, "y": -67.5, "z": -180, "origin": [8, 0, 8]}"#),
            turned(r#"{"axis": "y", "angle": 247.5, "origin": [8, 0, 8]}"#),
        );
        for (a, b) in [(several.0, single.0), (several.1, single.1), (several.2, single.2), (several.3, single.3)] {
            assert!((0..3).all(|k| (a[k] - b[k]).abs() < 1e-5), "{several:?} {single:?}");
        }
    }

    #[test]
    fn server_folders_are_not_the_game() {
        let dir = std::env::temp_dir().join(format!("ourea-game-{}", std::process::id()));
        let versions = |jar: &str| {
            let folder = dir.join(jar).join("versions").join("26.3");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join(format!("{jar}.jar")), "").unwrap();
            installed_versions(&dir.join(jar)).len()
        };
        let found = (versions("paper-26.3"), versions("26.3"));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found, (0, 1));
    }

    #[test]
    fn releases_are_told_from_snapshots() {
        assert_eq!(release_number("1.21.11"), Some(vec![1, 21, 11]));
        assert_eq!(release_number("26.3-snapshot-10"), None);
        assert!(release_number("26.3").unwrap() > release_number("1.21.11").unwrap());
    }

    #[test]
    fn leaf_holes_are_filled_with_a_darker_colour() {
        let mut rgba = vec![200; TILE_BYTES];
        rgba[3] = 0;
        let mut texture = texture_from_rgba(rgba);
        assert!(texture.has_holes);
        fill_texture_holes(&mut texture);
        assert!(!texture.has_holes);
        assert_eq!(&texture.rgba[..4], &[110, 110, 110, 255]);
    }
}
