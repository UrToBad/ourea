//! The blocks near the surface, in three dimensions, for the isometric view.
//!
//! Each column keeps its real blocks from the highest one down to its floor: `DEPTH` blocks
//! below its ground, or lower, down to the ground of its four neighbours, whose side the view
//! shows (from whichever corner it comes). The ground is the top of the first layer of blocks at least
//! `THICK_GROUND` deep, leaving out trees and plants: a roof, the floor of a house on stilts or a
//! bridge are thinner, and the ground below them is kept too. Neither does a floor open onto air,
//! under a thick roof, an arch or in a cave: the ground further down is kept instead.
//!
//! Over the void (nothing at the bottom of the world: islands in the sky, the End), a column
//! keeps all its blocks, down to the lowest: the view goes under the islands, to what lies
//! below them.
//!
//! ```text
//!   top     ██   leaves, logs…
//!           ░░
//!   ground  ██
//!           ██   the real blocks, caves and ores included
//!   floor   ██
//!           ▒▒   filler, at the edges of regions only
//!   base    ▒▒
//! ```
//!
//! A region's columns do not see their neighbours in the next region: there, the column's
//! lowest block fills in, down to the neighbour's ground. Along the edges of the map and of a
//! void, nothing fills in: the view shows the real blocks down to the floor, like a slice of the
//! world.

use std::collections::HashMap;

use crate::chunk::Chunk;
use crate::occupancy::Occupancy;
use crate::palette::{self, Block, Kind};
use crate::textures::Shape;

/// Material of empty space.
pub const AIR: u16 = 0;
const DEPTH: i32 = 20;
const MAX_GROUND_SEARCH: i32 = 128;
const THICK_GROUND: i32 = 4;
const MAX_CLIFF_HEIGHT: i32 = 96;

/// One column's blocks.
#[derive(Debug, Clone, Copy)]
struct Stack {
    top: i16,
    ground: i16,
    floor: i16,
    base: i16,
    filler: u16,
    /// Of the block at `top`; the ones below follow.
    offset: u32,
}

const EMPTY_STACK: Stack = Stack { top: i16::MIN, ground: i16::MIN, floor: 0, base: 0, filler: AIR, offset: 0 };

impl Stack {
    fn is_empty(&self) -> bool {
        self.top == i16::MIN
    }
}

/// Top and ground of a column, measured before its blocks are read.
#[derive(Debug, Clone, Copy)]
pub struct Measure {
    top: i32,
    ground: i32,
    /// Its lowest block, when nothing lies at the bottom of the world.
    over_void: Option<i32>,
}

impl Measure {
    pub fn top(&self) -> i32 {
        self.top
    }

    /// The column may show down to there, but for the cliffs its neighbours make it show.
    pub fn lowest_shown(&self) -> i32 {
        self.over_void.unwrap_or(self.ground - DEPTH)
    }
}

/// The columns of one region, while it is read. Each column is first measured, then read once
/// its four neighbours are: it keeps its real blocks down to their ground, the sides the view
/// shows of it.
pub struct RegionVolume {
    /// Columns along a side of the region; column `(x, z)` is at index `z * width + x`.
    width: usize,
    measures: Vec<Option<Measure>>,
    stacks: Vec<Stack>,
    voxels: Vec<u16>,
    materials: Vec<Block>,
    material_ids: HashMap<Block, u16>,
}

impl RegionVolume {
    pub fn new(width: usize) -> RegionVolume {
        let air = palette::lookup("minecraft:air");
        RegionVolume {
            width,
            measures: vec![None; width * width],
            stacks: vec![EMPTY_STACK; width * width],
            voxels: Vec::new(),
            materials: vec![air],
            material_ids: HashMap::from([(air, AIR)]),
        }
    }

    /// Keeps the measures of the chunk whose first column is at `(left, top)`.
    pub fn keep_measures(&mut self, (left, top): (usize, usize), measures: &[Option<Measure>]) {
        for (z, row) in measures.chunks(CHUNK_WIDTH).enumerate() {
            self.measures[(top + z) * self.width + left..][..CHUNK_WIDTH].copy_from_slice(row);
        }
    }

    /// Reads the columns of `chunk`, whose first one is at `(left, top)`, once they and their
    /// neighbours are measured.
    pub fn read(&self, chunk: &Chunk, (left, top): (usize, usize)) -> ChunkColumns {
        let mut read = ChunkColumns { stacks: Vec::with_capacity(CHUNK_WIDTH * CHUNK_WIDTH), voxels: Vec::new(), materials: Vec::new() };
        let mut ids = HashMap::new();
        for z in 0..CHUNK_WIDTH {
            for x in 0..CHUNK_WIDTH {
                let stack = self.read_column((top + z) * self.width + left + x, chunk, (x, z), &mut read, &mut ids);
                read.stacks.push(stack.unwrap_or(EMPTY_STACK));
            }
        }
        read
    }

    fn read_column(
        &self,
        index: usize,
        chunk: &Chunk,
        (x, z): (usize, usize),
        read: &mut ChunkColumns,
        ids: &mut HashMap<Block, u16>,
    ) -> Option<Stack> {
        let Measure { top, ground, over_void } = self.measures[index]?;
        let bottom = chunk.min_y();
        let block_at = |y: i32| chunk.block(x, y, z).map_or(palette::AIR, |(block, _)| block);
        let is_solid = |y: i32| is_solid_ground(block_at(y));
        let (column, row) = (index % self.width, index / self.width);
        let neighbours = [
            (column + 1 < self.width).then(|| index + 1),
            (row + 1 < self.width).then(|| index + self.width),
            (column > 0).then(|| index - 1),
            (row > 0).then(|| index - self.width),
        ];
        let lowest_neighbour = neighbours.into_iter().flatten().filter_map(|i| self.measures[i]).map(|m| m.ground).min();
        let needed = lowest_neighbour.map_or(ground - DEPTH, |lowest| lowest.max(ground - MAX_CLIFF_HEIGHT).min(ground - DEPTH));
        // The ground stays as measured: the neighbours to the west and north went by it.
        let floor = match over_void {
            Some(lowest) => lowest,
            None => find_floor(ground, needed, bottom, is_solid).1,
        };

        let offset = read.voxels.len() as u32;
        // Blocks often lie on others of their kind.
        let mut last = (palette::AIR, AIR);
        for y in (floor..=top).rev() {
            let block = block_at(y);
            if block != last.0 {
                let id = if block.is_drawn() {
                    *ids.entry(block).or_insert_with(|| {
                        read.materials.push(block);
                        read.materials.len() as u16
                    })
                } else {
                    AIR
                };
                last = (block, id);
            }
            read.voxels.push(last.1);
        }
        let filler = if is_solid(floor) && over_void.is_none() { last.1 } else { AIR };
        Some(Stack { top: top as i16, ground: ground as i16, floor: floor as i16, base: floor as i16, filler, offset })
    }

    /// Adds the columns read from the chunk whose first one is at `(left, top)`.
    pub fn add(&mut self, read: &ChunkColumns, (left, top): (usize, usize)) {
        let mut ids = vec![AIR];
        ids.extend(read.materials.iter().map(|&block| self.material_id(block)));
        let start = self.voxels.len() as u32;
        self.voxels.extend(read.voxels.iter().map(|&id| ids[id as usize]));
        for (i, stack) in read.stacks.iter().enumerate().filter(|(_, stack)| !stack.is_empty()) {
            let index = (top + i / CHUNK_WIDTH) * self.width + left + i % CHUNK_WIDTH;
            self.stacks[index] = Stack { offset: start + stack.offset, filler: ids[stack.filler as usize], ..*stack };
        }
    }

    fn material_id(&mut self, block: Block) -> u16 {
        if let Some(&id) = self.material_ids.get(&block) {
            return id;
        }
        let id = u16::try_from(self.materials.len()).unwrap_or(AIR);
        if id != AIR {
            self.materials.push(block);
            self.material_ids.insert(block, id);
        }
        id
    }
}

/// The columns of one chunk, by `z * 16 + x`.
pub struct ChunkColumns {
    stacks: Vec<Stack>,
    /// Their blocks, as places in `materials` from 1, or [`AIR`].
    voxels: Vec<u16>,
    materials: Vec<Block>,
}

const CHUNK_WIDTH: usize = 16;

/// Finds the top and the ground of column `(x, z)` of `chunk`, from `start` down. With
/// `seeking_air`, the column starts at the first air below `start`.
pub fn measure(chunk: &Chunk, (x, z): (usize, usize), start: i32, seeking_air: bool) -> Option<Measure> {
    let bottom = chunk.min_y();
    let block_at = |y: i32| chunk.block(x, y, z).map_or(palette::AIR, |(block, _)| block);
    let mut y = start;
    if seeking_air {
        while y >= bottom && block_at(y).kind != Kind::Invisible {
            y -= 1;
        }
    }
    while y >= bottom && !block_at(y).is_drawn() {
        y -= 1;
    }
    if y < bottom {
        return None;
    }
    let top = y;
    let ground = find_ground(top, (top - MAX_GROUND_SEARCH).max(bottom), |y| is_ground(block_at(y)));
    let (ground, _) = find_floor(ground, ground - DEPTH, bottom, |y| is_solid_ground(block_at(y)));
    let over_void = (!block_at(bottom).is_drawn()).then(|| (bottom..=top).find(|&y| block_at(y).is_drawn())).flatten();
    Some(Measure { top, ground, over_void })
}

/// The top of the first layer of ground at least `THICK_GROUND` deep, scanning from `top` down
/// to `lowest`; failing that, the top of the last layer met, or `top`.
fn find_ground(top: i32, lowest: i32, is_ground: impl Fn(i32) -> bool) -> i32 {
    let mut layer_top = None;
    let mut last_layer_top = None;
    for y in (lowest..=top).rev() {
        if !is_ground(y) {
            layer_top = None;
            continue;
        }
        let start = *layer_top.get_or_insert(y);
        last_layer_top = Some(start);
        if start - y + 1 >= THICK_GROUND {
            return start;
        }
    }
    last_layer_top.unwrap_or(top)
}

/// The ground and the floor, the lowest block kept, at `needed` or below. Below the floor the
/// column is taken as solid; when it is open there (under a thick roof, an arch or in a cave),
/// the ground further down is taken instead, and the floor `DEPTH` blocks below it.
fn find_floor(mut ground: i32, needed: i32, bottom: i32, is_solid: impl Fn(i32) -> bool) -> (i32, i32) {
    let mut floor = needed.max(bottom);
    while floor > bottom && !is_solid(floor) {
        let Some(lower) = ((floor - MAX_GROUND_SEARCH).max(bottom)..floor).rev().find(|&y| is_solid(y)) else { break };
        ground = lower;
        floor = (lower - DEPTH).max(bottom);
    }
    (ground, floor)
}

fn is_solid_ground(block: Block) -> bool {
    block.kind == Kind::Solid && is_ground(block)
}

fn is_ground(block: Block) -> bool {
    match block.kind {
        Kind::Water => true,
        Kind::Solid => !block.tree_part && !matches!(block.look.map(|look| look.shape), Some(Shape::Cross)),
        Kind::Invisible => false,
    }
}

/// The blocks of the drawn area. Column `(x, z)` is the grid's.
pub struct Volume {
    pub width: usize,
    pub height: usize,
    stacks: Vec<Stack>,
    voxels: Vec<u16>,
    /// Indexed by the ids [`Volume::get`] returns; [`AIR`] first.
    pub materials: Vec<Block>,
    /// Lowest and highest block of all.
    pub y_min: i32,
    pub y_max: i32,
}

/// A region's columns, and where they go: column `(x, z)` of the region is column
/// `(x - left, z - top)` of the volume.
pub struct Placed<'a> {
    pub region: &'a RegionVolume,
    pub region_width: usize,
    pub left: i64,
    pub top: i64,
}

impl Volume {
    pub fn assemble(width: usize, height: usize, regions: &[Placed<'_>]) -> Volume {
        let mut volume = Volume {
            width,
            height,
            stacks: vec![EMPTY_STACK; width * height],
            voxels: Vec::new(),
            materials: vec![palette::lookup("minecraft:air")],
            y_min: i32::MAX,
            y_max: i32::MIN,
        };
        let mut global_ids: HashMap<Block, u16> = HashMap::from([(volume.materials[0], AIR)]);
        for placed in regions {
            let remap: Vec<u16> = placed
                .region
                .materials
                .iter()
                .map(|&block| {
                    *global_ids.entry(block).or_insert_with(|| {
                        volume.materials.push(block);
                        u16::try_from(volume.materials.len() - 1).unwrap_or(AIR)
                    })
                })
                .collect();
            for (i, stack) in placed.region.stacks.iter().enumerate() {
                if stack.is_empty() {
                    continue;
                }
                let x = (i % placed.region_width) as i64 - placed.left;
                let z = (i / placed.region_width) as i64 - placed.top;
                if x < 0 || z < 0 || x >= width as i64 || z >= height as i64 {
                    continue;
                }
                let length = (stack.top - stack.floor) as usize + 1;
                let source = &placed.region.voxels[stack.offset as usize..][..length];
                let offset = volume.voxels.len() as u32;
                volume.voxels.extend(source.iter().map(|&id| remap[id as usize]));
                volume.stacks[z as usize * width + x as usize] =
                    Stack { offset, filler: remap[stack.filler as usize], ..*stack };
            }
        }
        volume.fill_below_floors();
        volume
    }

    /// Extends each column down to the ground of its lower neighbours, whose sides the view
    /// shows.
    fn fill_below_floors(&mut self) {
        for z in 0..self.height {
            for x in 0..self.width {
                let stack = self.stacks[z * self.width + x];
                if stack.is_empty() {
                    continue;
                }
                let mut base = stack.floor as i32;
                if stack.filler != AIR {
                    let (x, z) = (x as i32, z as i32);
                    for (nx, nz) in [(x + 1, z), (x, z + 1), (x - 1, z), (x, z - 1)] {
                        if let Some(neighbour) = self.stack(nx, nz) {
                            base = base.min(neighbour.ground as i32);
                        }
                    }
                    base = base.max(stack.ground as i32 - MAX_CLIFF_HEIGHT);
                }
                self.stacks[z * self.width + x].base = base as i16;
                self.y_min = self.y_min.min(base);
                self.y_max = self.y_max.max(stack.top as i32);
            }
        }
    }

    fn stack(&self, x: i32, z: i32) -> Option<&Stack> {
        if x < 0 || z < 0 || x as usize >= self.width || z as usize >= self.height {
            return None;
        }
        Some(&self.stacks[z as usize * self.width + x as usize]).filter(|stack| !stack.is_empty())
    }

    pub fn is_empty(&self) -> bool {
        self.y_min > self.y_max
    }

    /// The cells whose material `is_seen`.
    pub fn occupancy(&self, is_seen: impl Fn(u16) -> bool + Sync) -> Occupancy {
        Occupancy::new(self.width, self.height, self.y_min, self.y_max, |x, z, mark| {
            let Some(stack) = self.stack(x as i32, z as i32) else { return };
            if stack.base < stack.floor && is_seen(stack.filler) {
                mark(stack.base as i32, stack.floor as i32 - 1);
            }
            for y in stack.floor as i32..=stack.top as i32 {
                if is_seen(self.voxels[stack.offset as usize + (stack.top as i32 - y) as usize]) {
                    mark(y, y);
                }
            }
        })
    }

    /// Material of the block at `(x, y, z)`.
    pub fn get(&self, x: i32, y: i32, z: i32) -> u16 {
        let Some(stack) = self.stack(x, z) else { return AIR };
        if y > stack.top as i32 {
            AIR
        } else if y >= stack.floor as i32 {
            self.voxels[stack.offset as usize + (stack.top as i32 - y) as usize]
        } else if y >= stack.base as i32 {
            stack.filler
        } else {
            AIR
        }
    }

    /// A volume of plain columns: `tops[z * width + x]` is the height of a column of `block`
    /// standing on a floor at `y = 0`, or `None` for void.
    #[cfg(test)]
    pub fn of_columns(width: usize, height: usize, tops: &[Option<i16>], block: Block) -> Volume {
        let mut region = RegionVolume::new(width.max(height));
        let id = region.material_id(block);
        for (index, top) in tops.iter().enumerate() {
            let Some(top) = *top else { continue };
            let offset = region.voxels.len() as u32;
            region.voxels.extend(std::iter::repeat_n(id, top as usize + 1));
            region.stacks[index] = Stack { top, ground: top, floor: 0, base: 0, filler: id, offset };
        }
        Volume::assemble(width, height, &[Placed { region: &region, region_width: width, left: 0, top: 0 }])
    }

    /// Highest block of column `(x, z)`.
    pub fn top(&self, x: i32, z: i32) -> Option<i32> {
        self.stack(x, z).map(|stack| stack.top as i32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region_with(columns: &[(usize, i16, i16, Vec<u16>)], materials: Vec<Block>) -> RegionVolume {
        let mut region = RegionVolume::new(2);
        region.materials = materials;
        for (index, top, ground, voxels) in columns {
            let floor = top + 1 - voxels.len() as i16;
            let offset = region.voxels.len() as u32;
            region.voxels.extend(voxels);
            region.stacks[*index] = Stack { top: *top, ground: *ground, floor, base: floor, filler: 1, offset };
        }
        region
    }

    #[test]
    fn ground_lies_below_roofs_and_floors() {
        // From y = 20 down: a roof, air, a floor on stilts, air, then the ground at y = 10.
        let solid = |y: i32| y == 20 || y == 16 || (0..=10).contains(&y);
        assert_eq!(find_ground(20, 0, solid), 10);
        // A thin layer down to the end of the search is still taken.
        assert_eq!(find_ground(20, 15, solid), 16);
        assert_eq!(find_ground(20, 0, |_| false), 20);
    }

    #[test]
    fn floors_do_not_open_onto_air() {
        // A roof 10 blocks thick at y = 60..=51, air below, the ground from y = 30 down.
        let solid = |y: i32| (51..=60).contains(&y) || y <= 30;
        assert_eq!(find_floor(60, 40, -64, solid), (30, 30 - DEPTH));
        // Solid all the way: the floor stays where it is needed.
        assert_eq!(find_floor(60, 40, -64, |_| true), (60, 40));
        // Nothing below: the floor stays, over the void.
        assert_eq!(find_floor(60, 40, -64, |y| y > 50), (60, 40));
    }

    #[test]
    fn over_the_void_columns_keep_the_ground_below_their_island() {
        use crate::chunk::{BlockState, Loaded};
        let states = [("minecraft:air"), ("minecraft:stone")]
            .map(|name| BlockState { name: name.to_owned(), properties: Vec::new() });
        // Nothing at y = 0 and 1, a floor from y = 2 to 6, air, an island from y = 20 to 39.
        let state_at = |_, y: usize, _| usize::from((2..=6).contains(&y) || y >= 20);
        let Loaded::Ready(chunk) = Chunk::from_states(&states, 40, state_at, None) else { panic!("empty chunk") };
        let mut region = RegionVolume::new(CHUNK_WIDTH);
        let measures: Vec<_> =
            (0..CHUNK_WIDTH * CHUNK_WIDTH).map(|i| measure(&chunk, (i % CHUNK_WIDTH, i / CHUNK_WIDTH), 39, false)).collect();
        region.keep_measures((0, 0), &measures);
        let columns = region.read(&chunk, (0, 0));
        region.add(&columns, (0, 0));
        assert_eq!((region.stacks[0].top, region.stacks[0].floor), (39, 2));
        assert_eq!(region.stacks[0].filler, AIR);
    }

    #[test]
    fn cliffs_are_filled_down_to_the_lower_neighbour() {
        let stone = palette::lookup("minecraft:stone");
        let air = palette::lookup("minecraft:air");
        // A 2 × 2 region: a high column at (0, 0), low ground to its east.
        let region = region_with(&[(0, 80, 80, vec![1, 1]), (1, 50, 50, vec![1])], vec![air, stone]);
        let volume = Volume::assemble(2, 2, &[Placed { region: &region, region_width: 2, left: 0, top: 0 }]);
        assert_eq!(volume.get(0, 80, 0), 1);
        assert_eq!(volume.get(0, 81, 0), AIR);
        assert_eq!(volume.get(0, 60, 0), 1, "the cliff is filled");
        assert_eq!(volume.get(0, 49, 0), AIR, "nothing below the neighbour's ground");
        assert_eq!(volume.get(1, 50, 0), 1);
        assert_eq!(volume.get(1, 49, 0), AIR, "nothing fills in along the edge");
        assert_eq!((volume.y_min, volume.y_max), (50, 80));
    }

    #[test]
    fn cliffs_facing_west_are_filled_too() {
        let stone = palette::lookup("minecraft:stone");
        let air = palette::lookup("minecraft:air");
        // Low ground at (0, 0), a high column to its east: its west side shows from the west.
        let region = region_with(&[(0, 50, 50, vec![1]), (1, 80, 80, vec![1, 1])], vec![air, stone]);
        let volume = Volume::assemble(2, 2, &[Placed { region: &region, region_width: 2, left: 0, top: 0 }]);
        assert_eq!(volume.get(1, 60, 0), 1, "the cliff is filled");
        assert_eq!(volume.get(1, 49, 0), AIR);
    }
}
