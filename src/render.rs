//! Reads every column of the world into a grid of surface colours and heights, used by
//! all image views: top-down here, isometric in [`crate::iso`].

use std::collections::{HashMap, HashSet};
use std::path::Path;

use anyhow::{Context, Result};
use rayon::prelude::*;

use crate::biome::Biome;
use crate::buildings::Buildings;
use crate::chunk::{Chunk, Loaded};
use crate::decor;
use crate::nbt::Tag;
use crate::jpeg;
use crate::palette::{self, Block, Kind};
use crate::png_writer;
use crate::region::{self, Region};
use crate::textures::{Direction, LookId, TILE, Textures, random_turns};
use crate::volume::{self, Measure, Placed, RegionVolume, Volume};
use crate::world::Area;

/// In blocks: 32 chunks of 16.
pub const REGION_WIDTH: usize = 512;

/// Below this, the bottom of the water is not looked for.
const MAX_WATER_DEPTH: u32 = 24;
const DEEP_WATER_COLOR: [u8; 3] = [20, 40, 100];

#[derive(Clone, Copy, Default)]
pub struct Options<'a> {
    /// Height to start looking down from, e.g. to get under the Nether's bedrock roof.
    pub max_y: Option<i32>,
    /// `max_y` cuts the world there, like a slice, instead of starting in the first air below.
    pub cut: bool,
    /// The blocks in 3D, for the isometric view only.
    pub with_volume: bool,
    pub textures: Option<&'a Textures>,
    /// Chunks outside are skipped.
    pub area: Option<Area>,
    /// When given, only these chunks are read.
    pub only: Option<&'a HashSet<(i32, i32)>>,
    /// Added to the world.
    pub buildings: Option<&'a Buildings>,
    /// Each column of the grid stands for `shrink` × `shrink` blocks (0 is read as 1).
    pub shrink: usize,
}

#[derive(Default)]
pub struct Stats {
    pub chunks: usize,
    pub unfinished: usize,
    pub unsupported: usize,
    pub errors: Vec<String>,
    /// Blocks without a colour, and how many columns show them.
    pub unknown: HashMap<String, u64>,
}

impl Stats {
    pub fn merge(&mut self, other: Stats) {
        self.chunks += other.chunks;
        self.unfinished += other.unfinished;
        self.unsupported += other.unsupported;
        self.errors.extend(other.errors);
        for (name, count) in other.unknown {
            *self.unknown.entry(name).or_default() += count;
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Column {
    /// Seen from above: under water, the floor tinted by the water.
    pub color: [u8; 3],
    /// The water's surface, if any.
    pub height: i32,
    pub water: bool,
    /// The look of the block seen from above, under the plant if there is one.
    pub look: Option<LookId>,
    /// A flower or a tuft of grass standing on the block, drawn over it when zoomed in.
    pub plant: Option<LookId>,
    /// At the surface.
    pub biome: Biome,
}

pub struct RegionColumns {
    pub x: i32,
    pub z: i32,
    /// Columns per side: [`REGION_WIDTH`], or fewer when shrunk.
    width: usize,
    columns: Vec<Option<Column>>,
    /// Only with `Options::with_volume`.
    volume: Option<RegionVolume>,
}

/// The file may be missing where there are only buildings.
pub fn read_region(path: &Path, x: i32, z: i32, options: Options<'_>) -> Result<(RegionColumns, Stats)> {
    let (region, entities) = match options.only {
        _ if options.buildings.is_some() && !path.exists() => (Region::empty(x, z), None),
        None => (Region::open(path, x, z)?, options.textures.and_then(|_| entities_region(path, x, z))),
        Some(only) => {
            let open = |path: &Path| {
                Region::open_only(path, x, z, |chunk_x, chunk_z| only.contains(&(x * 32 + chunk_x as i32, z * 32 + chunk_z as i32)))
            };
            (open(path)?, options.textures.and_then(|_| open(&region::entities_path(path)?).ok()))
        }
    };
    Ok(read_chunks(x, z, options, |chunk_x, chunk_z, stats| {
        let read = match region.chunk(chunk_x, chunk_z).map(|root| root.map(|root| (Chunk::from_nbt(&root, options.textures), root))) {
            Ok(Some((Loaded::Ready(chunk), root))) => Some((chunk, root)),
            Ok(Some((Loaded::Unfinished, _))) => {
                stats.unfinished += 1;
                None
            }
            Ok(Some((Loaded::Unsupported, _))) => {
                stats.unsupported += 1;
                None
            }
            Ok(None) => None,
            Err(error) => {
                stats.errors.push(format!("{}: {error:#}", path.display()));
                return None;
            }
        };
        let place = (x * 32 + chunk_x as i32, z * 32 + chunk_z as i32);
        let (mut chunk, root) = match options.buildings {
            Some(buildings) => buildings.add_to(place, read, options.textures),
            None => read,
        }?;
        if let Some(textures) = options.textures {
            let entities = entities.as_ref().and_then(|region| region.chunk(chunk_x, chunk_z).ok().flatten());
            let list = entities.as_ref().and_then(|root| root.get("Entities")).and_then(Tag::as_list).unwrap_or_default();
            decor::decorate(&mut chunk, &root, list, place, textures);
        }
        Some(chunk)
    }))
}

/// The entities of region `(x, z)`, kept apart from its blocks since 1.17.
pub fn entities_region(region_path: &Path, x: i32, z: i32) -> Option<Region> {
    Region::open(&region::entities_path(region_path)?, x, z).ok()
}

/// The columns of region `(x, z)`, whose chunks `chunk_at` gives by their place in it.
pub fn read_chunks(
    x: i32,
    z: i32,
    options: Options<'_>,
    chunk_at: impl Fn(usize, usize, &mut Stats) -> Option<Chunk> + Sync,
) -> (RegionColumns, Stats) {
    let mut stats = Stats::default();
    let mut columns = vec![None; REGION_WIDTH * REGION_WIDTH];
    let mut volume = options.with_volume.then(|| RegionVolume::new(REGION_WIDTH));
    let read_chunk = |index: usize| {
        let (chunk_x, chunk_z) = (index % 32, index / 32);
        let mut stats = Stats::default();
        let is_outside =
            options.area.is_some_and(|area| !area.touches_chunk(x * 32 + chunk_x as i32, z * 32 + chunk_z as i32))
                || options.only.is_some_and(|only| !only.contains(&(x * 32 + chunk_x as i32, z * 32 + chunk_z as i32)));
        let chunk = if is_outside { None } else { chunk_at(chunk_x, chunk_z, &mut stats) };
        let read = chunk.map(|chunk| {
            stats.chunks += 1;
            let places = || (0..16 * 16).map(|i| (i % 16, i / 16));
            let columns = places().map(|(x, z)| scan_column(&chunk, x, z, options, &mut stats.unknown)).collect();
            let measures = places().map(|(x, z)| match options.max_y {
                Some(max_y) => volume::measure(&chunk, (x, z), max_y, !options.cut),
                None => volume::measure(&chunk, (x, z), chunk.top_y(x, z), false),
            });
            let measures = if options.with_volume { measures.collect() } else { Vec::new() };
            ReadChunk { place: (chunk_x * 16, chunk_z * 16), chunk, columns, measures }
        });
        (stats, read)
    };
    // Chunks take room until their blocks are in the volume: a few rows at a time.
    let rows = if options.with_volume { 8 } else { 32 };
    // The last row waits for the next to be measured: its columns keep their blocks down to
    // the ground of their neighbours to the south (those to the north were measured before).
    let mut waiting: Vec<ReadChunk> = Vec::new();
    for first_row in (0..32).step_by(rows) {
        let end = first_row + rows;
        let read: Vec<_> = (first_row * 32..end * 32).into_par_iter().map(read_chunk).collect();
        for (chunk_stats, read) in read {
            stats.merge(chunk_stats);
            let Some(read) = read else { continue };
            let (left, top) = read.place;
            for (local_z, row) in read.columns.chunks(16).enumerate() {
                columns[(top + local_z) * REGION_WIDTH + left..][..16].copy_from_slice(row);
            }
            if let Some(volume) = volume.as_mut() {
                volume.keep_measures(read.place, &read.measures);
                waiting.push(read);
            }
        }
        let Some(volume) = volume.as_mut() else { continue };
        let last_row = if end == 32 { 32 } else { end - 1 };
        let ready = waiting.partition_point(|read| read.place.1 < last_row * 16);
        let ready: Vec<ReadChunk> = waiting.drain(..ready).collect();
        let read: Vec<_> = ready.into_par_iter().map(|read| (volume.read(&read.chunk, read.place), read.place)).collect();
        read.iter().for_each(|(read, place)| volume.add(read, *place));
    }
    let shrink = options.shrink.max(1);
    let columns = if shrink > 1 { shrink_columns(&columns, REGION_WIDTH, shrink) } else { columns };
    (RegionColumns { x, z, width: REGION_WIDTH / shrink, columns, volume }, stats)
}

/// One column for each `shrink` × `shrink` square of a `width`-wide square of columns: the
/// average of those read, the water if most of them are water.
fn shrink_columns(columns: &[Option<Column>], width: usize, shrink: usize) -> Vec<Option<Column>> {
    let small = width / shrink;
    let mut out = Vec::with_capacity(small * small);
    for z in 0..small {
        for x in 0..small {
            let (mut color, mut height, mut water, mut count, mut biome) = ([0u32; 3], 0i64, 0, 0, Biome::default());
            for dz in 0..shrink {
                for dx in 0..shrink {
                    let Some(column) = columns[(z * shrink + dz) * width + x * shrink + dx] else { continue };
                    (0..3).for_each(|k| color[k] += column.color[k] as u32);
                    height += column.height as i64;
                    water += column.water as u32;
                    count += 1;
                    biome = column.biome;
                }
            }
            out.push((count > 0).then(|| Column {
                color: color.map(|c| (c / count) as u8),
                height: (height / count as i64) as i32,
                water: 2 * water > count,
                look: None,
                plant: None,
                biome,
            }));
        }
    }
    out
}

struct ReadChunk {
    /// Of its first column, in the region.
    place: (usize, usize),
    chunk: Chunk,
    columns: Vec<Option<Column>>,
    /// When the volume is read.
    measures: Vec<Option<Measure>>,
}

/// Walks down to the first solid block, through water.
fn scan_column(
    chunk: &Chunk,
    x: usize,
    z: usize,
    options: Options<'_>,
    unknown: &mut HashMap<String, u64>,
) -> Option<Column> {
    let mut y = chunk.top_y(x, z);
    // A forced start height is often inside rock: the scan only begins once it reaches air.
    let mut seeking_air = false;
    if let Some(max_y) = options.max_y {
        y = max_y;
        seeking_air = !options.cut;
    }

    let mut water_top: Option<i32> = None;
    let mut water_depth = 0;
    // Plants are only known with the game's textures; flowers give their colour to the column.
    let mut plant: Option<(Block, i32)> = None;
    while y >= chunk.min_y() {
        let (block, name) = chunk.block(x, y, z).unwrap_or((palette::AIR, "minecraft:air"));
        if seeking_air {
            seeking_air = block.kind != Kind::Invisible;
            y -= 1;
            continue;
        }
        if block.is_cross() && water_top.is_none() {
            plant.get_or_insert((block, y));
            y -= 1;
            continue;
        }
        let stands_apart = block.look.zip(options.textures).is_some_and(|(id, textures)| textures.look(id).stands_apart);
        if stands_apart && water_top.is_none() {
            plant.get_or_insert((block, y));
            y -= 1;
            continue;
        }
        match block.kind {
            Kind::Invisible => {}
            Kind::Water => {
                water_top.get_or_insert(y);
                water_depth += 1;
                if water_depth >= MAX_WATER_DEPTH {
                    break;
                }
            }
            Kind::Solid => {
                if !block.known {
                    *unknown.entry(name.to_owned()).or_default() += 1;
                }
                let biome = chunk.biome(x, water_top.unwrap_or(y), z);
                let color = in_biome(block, options.textures, biome);
                return Some(match (water_top, plant) {
                    (Some(top), _) => Column {
                        color: seen_through_water(color, water_depth, biome),
                        height: top,
                        water: true,
                        look: block.look,
                        plant: None,
                        biome,
                    },
                    (None, Some((flower, flower_y))) if flower.kind == Kind::Solid => Column {
                        color: in_biome(flower, options.textures, biome),
                        height: flower_y,
                        water: false,
                        look: block.look,
                        plant: flower.look,
                        biome,
                    },
                    (None, plant) => Column {
                        color,
                        height: y,
                        water: false,
                        look: block.look,
                        plant: plant.and_then(|(p, _)| p.look),
                        biome,
                    },
                });
            }
        }
        y -= 1;
    }
    water_top.map(|top| {
        let biome = chunk.biome(x, top, z);
        Column { color: deep_water(biome), height: top, water: true, look: None, plant: None, biome }
    })
}

fn seen_through_water(floor: [u8; 3], depth: u32, biome: Biome) -> [u8; 3] {
    let water_share = 0.55 + 0.4 * (depth.min(12) as f32 / 12.0);
    let deep_share = depth.saturating_sub(8) as f32 / (MAX_WATER_DEPTH - 8) as f32;
    palette::mix(palette::mix(floor, biome.water(), water_share), deep_water(biome), deep_share.min(1.0))
}

/// Where the bottom is out of sight.
fn deep_water(biome: Biome) -> [u8; 3] {
    palette::mix(biome.water(), DEEP_WATER_COLOR, 0.45)
}

/// The block's colour, its tint turned from the plains' to the biome's.
fn in_biome(block: Block, textures: Option<&Textures>, biome: Biome) -> [u8; 3] {
    let Some((look, textures)) = block.look.zip(textures) else { return block.color };
    if !textures.look(look).faces[Direction::Up as usize].tinted {
        return block.color;
    }
    let (plains, here) = (textures.look(look).tint, textures.tint(look, biome));
    std::array::from_fn(|k| (block.color[k] as u32 * here[k] as u32 / plains[k].max(1) as u32).min(255) as u8)
}

/// The drawn area, cropped to what was explored. Cell `(x, z)` is the world column
/// `(origin_x + x, origin_z + z)` (times `blocks_per_column` when shrunk).
pub struct Grid {
    pub width: usize,
    pub height: usize,
    /// Each column stands for this many blocks along both axes: 1 unless shrunk.
    pub blocks_per_column: usize,
    /// In blocks.
    pub origin_x: i32,
    pub origin_z: i32,
    columns: Vec<Option<Column>>,
    /// The blocks in 3D, when read.
    pub volume: Option<Volume>,
}

impl Grid {
    pub fn get(&self, x: usize, z: usize) -> Option<Column> {
        if x < self.width && z < self.height { self.columns[z * self.width + x] } else { None }
    }

    /// Places the regions side by side, then crops to the columns that were read.
    pub fn assemble(regions: &[RegionColumns]) -> Option<Grid> {
        let min_x = regions.iter().map(|r| r.x).min()?;
        let min_z = regions.iter().map(|r| r.z).min()?;
        let region_width = regions[0].width;
        let place = |region: &RegionColumns| {
            ((region.x - min_x) as usize * region_width, (region.z - min_z) as usize * region_width)
        };

        // The bounds of what was read: first and last columns, along x then z.
        let bounds = regions.par_iter().flat_map_iter(|region| {
            let (left, top) = place(region);
            let read = region.columns.iter().enumerate().filter(|(_, column)| column.is_some());
            read.map(move |(i, _)| [left + i % region_width, left + i % region_width, top + i / region_width, top + i / region_width])
        });
        let [x0, x1, z0, z1] =
            bounds.reduce_with(|a, b| [a[0].min(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].max(b[3])])?;
        let (width, height) = (x1 - x0 + 1, z1 - z0 + 1);
        let mut columns = vec![None; width * height];
        columns.par_chunks_mut(width).enumerate().for_each(|(z, row)| {
            for region in regions {
                let (left, top) = place(region);
                let Some(line) = (z + z0).checked_sub(top).filter(|&line| line < region_width) else { continue };
                let (start, end) = (left.max(x0), (left + region_width).min(x1 + 1));
                if start < end {
                    let source = &region.columns[line * region_width..][start - left..end - left];
                    row[start - x0..end - x0].copy_from_slice(source);
                }
            }
        });
        let placed: Vec<Placed> = regions
            .iter()
            .filter_map(|region| {
                Some(Placed {
                    region: region.volume.as_ref()?,
                    region_width: REGION_WIDTH,
                    left: x0 as i64 - (region.x - min_x) as i64 * REGION_WIDTH as i64,
                    top: z0 as i64 - (region.z - min_z) as i64 * REGION_WIDTH as i64,
                })
            })
            .collect();
        let volume = (!placed.is_empty()).then(|| Volume::assemble(width, height, &placed));
        let blocks_per_column = REGION_WIDTH / region_width;
        Some(Grid {
            width,
            height,
            blocks_per_column,
            origin_x: min_x * REGION_WIDTH as i32 + (x0 * blocks_per_column) as i32,
            origin_z: min_z * REGION_WIDTH as i32 + (z0 * blocks_per_column) as i32,
            columns,
            volume,
        })
    }
}

pub fn is_jpeg(path: &Path) -> bool {
    path.extension().is_some_and(|extension| ["jpg", "jpeg"].iter().any(|jpeg| extension.eq_ignore_ascii_case(jpeg)))
}

pub struct Canvas {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

impl Canvas {
    /// A PNG, or a JPEG when `path` ends in `.jpg` or `.jpeg`.
    pub fn write(&self, path: &Path) -> Result<()> {
        let file = std::fs::File::create(path).with_context(|| format!("creating {}", path.display()))?;
        let mut file = std::io::BufWriter::new(file);
        if is_jpeg(path) {
            jpeg::write(&mut file, &self.rgba, (self.width, self.height))
        } else {
            png_writer::write(&mut file, &self.rgba, (self.width, self.height))
        }
    }
}

/// `zoom × zoom` pixels per column, shaded by slope. Zoomed in, blocks show their texture
/// (16 pixels show all of it), except under water.
pub fn top_down(grid: &Grid, textures: Option<&Textures>, zoom: usize) -> Canvas {
    top_down_window(grid, textures, zoom, Window { left: 0, top: 0, width: grid.width, height: grid.height }, false)
}

/// Columns of the grid to draw; those outside it are left transparent.
#[derive(Debug, Clone, Copy)]
pub struct Window {
    pub left: i64,
    pub top: i64,
    pub width: usize,
    pub height: usize,
}

impl Window {
    pub fn is_empty_in(&self, grid: &Grid) -> bool {
        (0..self.height).all(|z| (0..self.width).all(|x| self.column(grid, x, z).is_none()))
    }

    fn column(&self, grid: &Grid, x: usize, z: usize) -> Option<(usize, usize, Column)> {
        let (gx, gz) = (usize::try_from(self.left + x as i64).ok()?, usize::try_from(self.top + z as i64).ok()?);
        Some((gx, gz, grid.get(gx, gz)?))
    }
}

/// [`top_down`] for part of the grid. With `filtered`, a texture shown smaller than its pixels
/// is averaged down rather than sampled, so that it does not turn to noise.
pub fn top_down_window(grid: &Grid, textures: Option<&Textures>, zoom: usize, window: Window, filtered: bool) -> Canvas {
    let width = window.width * zoom;
    let mut rgba = vec![0u8; width * window.height * zoom * 4];
    let texels_per_pixel = if filtered { (TILE / zoom).max(1) } else { 1 };
    rgba.par_chunks_mut(width * zoom * 4).enumerate().for_each(|(z, lines)| {
        for x in 0..window.width {
            let Some((gx, gz, column)) = window.column(grid, x, z) else { continue };
            let brightness = if column.water { 1.0 } else { slope_brightness(grid, gx, gz, column) };
            let position = [grid.origin_x + gx as i32, column.height, grid.origin_z + gz as i32];
            for j in 0..zoom {
                for i in 0..zoom {
                    let color = match textures {
                        Some(textures) if zoom > 1 && !column.water => {
                            let (s, t) = (i * TILE / zoom, j * TILE / zoom);
                            let mut sum = [0u32; 3];
                            for dt in 0..texels_per_pixel {
                                for ds in 0..texels_per_pixel {
                                    let texel = textured_pixel(textures, column, position, (s + ds, t + dt));
                                    (0..3).for_each(|k| sum[k] += texel[k] as u32);
                                }
                            }
                            let count = (texels_per_pixel * texels_per_pixel) as u32;
                            sum.map(|c| (c / count) as u8)
                        }
                        _ => column.color,
                    };
                    let color = scale(color, brightness);
                    let at = (j * width + x * zoom + i) * 4;
                    lines[at..at + 4].copy_from_slice(&[color[0], color[1], color[2], 255]);
                }
            }
        }
    });
    Canvas { width, height: window.height * zoom, rgba }
}

/// `(s, t)`: the texture pixel's column and row, north up.
fn textured_pixel(textures: &Textures, column: Column, position: [i32; 3], (s, t): (usize, usize)) -> [u8; 3] {
    let plant_pixel = column.plant.and_then(|plant| textures.texel_in(plant, Direction::North, t * TILE + s, column.biome));
    if let Some(color) = plant_pixel {
        return color;
    }
    let Some(look) = column.look else { return column.color };
    let turns = if textures.look(look).random_rotation { random_turns(position) } else { 0 };
    let (s, t) = (0..turns).fold((s, t), |(s, t), _| (TILE - 1 - t, s));
    textures.texel_in(look, Direction::Up, t * TILE + s, column.biome).unwrap_or(column.color)
}

/// Light comes from the north-west: slopes rising towards the south-east are brighter.
fn slope_brightness(grid: &Grid, x: usize, z: usize, column: Column) -> f32 {
    let height_at = |nx: usize, nz: usize| grid.get(nx, nz).map_or(column.height, |c| c.height);
    let north = if z > 0 { height_at(x, z - 1) } else { column.height };
    let west = if x > 0 { height_at(x - 1, z) } else { column.height };
    let slope = ((column.height - north) + (column.height - west)) as f32 / grid.blocks_per_column as f32;
    1.0 + slope.clamp(-8.0, 8.0) * 0.04
}

pub fn scale(color: [u8; 3], factor: f32) -> [u8; 3] {
    color.map(|c| (c as f32 * factor).round().clamp(0.0, 255.0) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(color: u8, height: i32, water: bool) -> Option<Column> {
        Some(Column { color: [color; 3], height, water, look: None, plant: None, biome: Biome::default() })
    }

    #[test]
    fn shrunk_columns_average_those_read() {
        // 4 × 4 columns into 2 × 2: the top-left square has a missing column and one of water.
        let mut columns = vec![column(100, 64, false); 16];
        columns[0] = None;
        columns[1] = column(40, 61, true);
        columns[10] = column(0, 0, true);
        let shrunk = shrink_columns(&columns, 4, 2);
        assert_eq!(shrunk.len(), 4);
        let top_left = shrunk[0].unwrap();
        assert_eq!((top_left.color, top_left.height, top_left.water), ([80; 3], 63, false));
        let bottom_right = shrunk[3].unwrap();
        assert_eq!((bottom_right.color, bottom_right.height, bottom_right.water), ([75; 3], 48, false));
        assert!(shrink_columns(&[None; 4], 2, 2)[0].is_none());
    }
}
