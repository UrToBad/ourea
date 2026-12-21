//! Chunks of the loaded area, kept in memory for meshing.

use std::collections::HashMap;
use std::path::Path;

use anyhow::Result;
use rayon::prelude::*;

use crate::block_light;
use crate::chunk::{Chunk, Loaded};
use crate::palette::{Block, Kind};
use crate::region::Region;
use crate::textures::Textures;
use crate::world::{Area, RegionFile};

pub struct Blocks {
    chunks: HashMap<(i32, i32), LoadedChunk>,
}

struct LoadedChunk {
    chunk: Chunk,
    /// Indexed by `z * 16 + x`; `None` for a column with no visible block.
    columns: Vec<Option<Column>>,
}

/// Heights of the visible blocks of one column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Column {
    /// Highest visible block, water, tree canopies and plants included.
    pub top: i32,
    /// Highest solid block that is not part of a tree.
    pub ground: i32,
    /// The bottom of the world is empty here, so the column's underside can be seen
    /// (floating islands, the End).
    pub open_below: bool,
}

#[derive(Default, Debug)]
pub struct LoadStats {
    pub chunks: usize,
    pub unfinished: usize,
    pub errors: usize,
}

impl Blocks {
    pub fn load(files: &[RegionFile], area: Area, textures: Option<&Textures>) -> Result<(Blocks, LoadStats)> {
        let per_region: Vec<(Vec<((i32, i32), LoadedChunk)>, LoadStats)> = files
            .par_iter()
            .filter(|(_, x, z)| area.touches_region(*x, *z))
            .map(|(path, x, z)| load_region(path, *x, *z, area, textures))
            .collect::<Result<_>>()?;

        let mut chunks = HashMap::new();
        let mut stats = LoadStats::default();
        for (loaded, region_stats) in per_region {
            stats.chunks += region_stats.chunks;
            stats.unfinished += region_stats.unfinished;
            stats.errors += region_stats.errors;
            chunks.extend(loaded);
        }
        Ok((Blocks { chunks }, stats))
    }

    /// A schematic's chunks. It floats in the void, seen from every side: its columns are
    /// meshed down to the bottom.
    pub fn from_schematic(chunks: Vec<((i32, i32), Chunk)>) -> Blocks {
        let chunks = chunks
            .into_iter()
            .map(|(place, chunk)| {
                let columns = (0..256)
                    .map(|i| scan_column(&chunk, i % 16, i / 16).map(|column| Column { open_below: true, ..column }))
                    .collect();
                (place, LoadedChunk { chunk, columns })
            })
            .collect();
        Blocks { chunks }
    }

    pub fn chunk_coords(&self) -> Vec<(i32, i32)> {
        self.chunks.keys().copied().collect()
    }

    pub fn chunk(&self, chunk_x: i32, chunk_z: i32) -> Option<&Chunk> {
        self.chunks.get(&(chunk_x, chunk_z)).map(|loaded| &loaded.chunk)
    }

    /// The chunk holding the world column `(x, z)`, and the column's local coordinates in it.
    pub fn locate(&self, x: i32, z: i32) -> Option<(&Chunk, usize, usize)> {
        let chunk = self.chunk(x.div_euclid(16), z.div_euclid(16))?;
        Some((chunk, x.rem_euclid(16) as usize, z.rem_euclid(16) as usize))
    }

    /// `None` when the column is outside the loaded area or has no visible block.
    pub fn column(&self, x: i32, z: i32) -> Option<Column> {
        let loaded = self.chunks.get(&(x.div_euclid(16), z.div_euclid(16)))?;
        loaded.columns[(z.rem_euclid(16) * 16 + x.rem_euclid(16)) as usize]
    }
}

impl Blocks {
    fn block(&self, [x, y, z]: [i32; 3]) -> Option<Block> {
        let (chunk, local_x, local_z) = self.locate(x, z)?;
        chunk.block(local_x, y, local_z).map(|(block, _)| block)
    }

    /// Light levels of the cells that torches, lanterns or lava reach. Only looks for them from
    /// `lowest(x, z)` up. `is_opaque` tells the blocks that stop light.
    pub fn spread_light(
        &self,
        textures: &Textures,
        lowest: impl Fn(i32, i32, Column) -> i32 + Sync,
        is_opaque: impl Fn(Block) -> bool,
    ) -> HashMap<[i32; 3], u8> {
        let sources = self
            .chunks
            .par_iter()
            .flat_map_iter(|(&(chunk_x, chunk_z), loaded)| {
                let mut found = Vec::new();
                for (i, column) in loaded.columns.iter().enumerate() {
                    let Some(column) = column else { continue };
                    let (local_x, local_z) = (i % 16, i / 16);
                    let (x, z) = (chunk_x * 16 + local_x as i32, chunk_z * 16 + local_z as i32);
                    for y in lowest(x, z, *column)..=column.top {
                        let look = loaded.chunk.block(local_x, y, local_z).and_then(|(block, _)| block.look);
                        let level = look.map_or(0, |id| textures.look(id).light);
                        if level > 0 {
                            found.push(([x, y, z], level));
                        }
                    }
                }
                found
            })
            .collect();
        block_light::spread(sources, |cell| {
            self.chunks.contains_key(&(cell[0].div_euclid(16), cell[2].div_euclid(16)))
                && !self.block(cell).is_some_and(&is_opaque)
        })
    }
}

fn scan_column(chunk: &Chunk, x: usize, z: usize) -> Option<Column> {
    let block_at = |y: i32| chunk.block(x, y, z).map(|(block, _)| block);
    let is_visible = |y: i32| block_at(y).is_some_and(|block| block.is_drawn());
    let is_ground = |y: i32| block_at(y).is_some_and(|block| block.kind == Kind::Solid && !block.tree_part);

    let world_bottom = chunk.min_y();
    let top = (world_bottom..=chunk.top_y(x, z)).rev().find(|&y| is_visible(y))?;
    let ground = (world_bottom..=top).rev().find(|&y| is_ground(y)).unwrap_or(world_bottom);
    Some(Column { top, ground, open_below: !is_visible(world_bottom) })
}

fn load_region(
    path: &Path,
    x: i32,
    z: i32,
    area: Area,
    textures: Option<&Textures>,
) -> Result<(Vec<((i32, i32), LoadedChunk)>, LoadStats)> {
    let region = Region::open(path, x, z)?;
    let entities = textures.and_then(|_| crate::render::entities_region(path, x, z));
    let mut chunks = Vec::new();
    let mut stats = LoadStats::default();
    for local_z in 0..32 {
        for local_x in 0..32 {
            let (chunk_x, chunk_z) = (x * 32 + local_x as i32, z * 32 + local_z as i32);
            if !area.touches_chunk(chunk_x, chunk_z) {
                continue;
            }
            match region.chunk(local_x, local_z) {
                Ok(Some(root)) => match Chunk::from_nbt(&root, textures) {
                    Loaded::Ready(mut chunk) => {
                        if let Some(textures) = textures {
                            let entities = entities.as_ref().and_then(|region| region.chunk(local_x, local_z).ok().flatten());
                            let list = entities.as_ref().and_then(|root| root.get("Entities")).and_then(crate::nbt::Tag::as_list);
                            crate::decor::decorate(&mut chunk, &root, list.unwrap_or_default(), (chunk_x, chunk_z), textures);
                        }
                        stats.chunks += 1;
                        let columns = (0..256).map(|i| scan_column(&chunk, i % 16, i / 16)).collect();
                        chunks.push(((chunk_x, chunk_z), LoadedChunk { chunk, columns }));
                    }
                    Loaded::Unfinished | Loaded::Unsupported => stats.unfinished += 1,
                },
                Ok(None) => {}
                Err(_) => stats.errors += 1,
            }
        }
    }
    Ok((chunks, stats))
}
