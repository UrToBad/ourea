//! Chunk meshing: turns blocks into triangles.
//!
//! A face is emitted only where a solid block touches air, water or a see-through block.
//! Meshing every cave would cost far more triangles than the visible terrain, so a column is
//! meshed only down to `SHELL_DEPTH` blocks below the lowest ground around it, and deeper
//! blocks count as hidden. Columns next to a void, or to the edge of the loaded area, are
//! meshed all the way down so that their sides and undersides show no holes.
//!
//! With the game's textures, each face carries its texture, and blocks that are not cubes take
//! the shape of their model's boxes: slabs, lily pads, fences, torches, plants' crossed planes.

use std::collections::HashMap;

use bytemuck::{Pod, Zeroable};

use super::scene::{Blocks, Column};
use crate::chunk::Chunk;
use crate::biome::Biome;
use crate::palette::{Block, Kind};
use crate::textures::{Direction, Quad, Shape, TextureId, Textures, WHITE_TEXTURE, random_turns};

pub const SHELL_DEPTH: i32 = 24;

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct Vertex {
    pub position: [f32; 3],
    pub uv: [f32; 2],
    /// A texture id while meshing, then a layer of the GPU's texture array.
    pub layer: u32,
    /// sRGB tint, then how open the corner is (darker between blocks).
    pub color: [u8; 4],
    /// Light from the blocks around, 255 for blocks that glow themselves, then the normal.
    pub light: [u8; 4],
}

/// Light levels of cells, in world coordinates: from 1 to 15 where the light of blocks reaches.
pub type LightLevels = HashMap<[i32; 3], u8>;

#[derive(Default)]
pub struct Mesh {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
}

impl Mesh {
    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }
}

pub struct ChunkMesh {
    /// Holes in textures (glass, plants) are cut out by the shader.
    pub opaque: Mesh,
    /// Drawn in a separate, blended pass.
    pub water: Mesh,
    pub highest_block: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cell {
    Air,
    Water(Block),
    Solid(Block),
    /// A cube with holes, like glass: the faces behind it show.
    Cutout(Block),
    /// Leaves, with their holes: unlike glass, touching leaves still show the faces between
    /// them, as with the game's fancy graphics.
    Leaves(Block),
    /// Built from its model's faces (plants, slabs, fences…), hiding nothing.
    Model(Block),
    /// Below the meshed shell: solid, never drawn.
    Hidden,
}

impl Cell {
    fn is_opaque(self) -> bool {
        matches!(self, Cell::Solid(_) | Cell::Hidden)
    }

    /// Leaves let light through their holes, yet darken the corners next to them.
    fn darkens_corners(self) -> bool {
        matches!(self, Cell::Solid(_) | Cell::Hidden | Cell::Leaves(_))
    }
}

/// `u` and `v` span the face's plane.
struct Face {
    normal: [i32; 3],
    u: [i32; 3],
    v: [i32; 3],
}

/// In the order of [`Direction::ALL`].
const FACES: [Face; 6] = [
    Face { normal: [0, 1, 0], u: [1, 0, 0], v: [0, 0, 1] },
    Face { normal: [0, -1, 0], u: [1, 0, 0], v: [0, 0, 1] },
    Face { normal: [1, 0, 0], u: [0, 1, 0], v: [0, 0, 1] },
    Face { normal: [-1, 0, 0], u: [0, 1, 0], v: [0, 0, 1] },
    Face { normal: [0, 0, 1], u: [1, 0, 0], v: [0, 1, 0] },
    Face { normal: [0, 0, -1], u: [1, 0, 0], v: [0, 1, 0] },
];

/// Indexed by how many of the three blocks touching a corner are open.
const CORNER_BRIGHTNESS: [f32; 4] = [0.55, 0.72, 0.86, 1.0];

const FULLY_OPEN: [u8; 4] = [3; 4];

/// Spreads the levels of light, up to 15, over a byte.
const LEVEL_STEP: u8 = 17;

/// What a face is painted with.
#[derive(Debug, Clone, Copy)]
struct Paint {
    texture: TextureId,
    color: [u8; 3],
    /// Quarter turns of the texture.
    turns: u8,
}

impl Paint {
    fn of(block: Block, direction: Direction, textures: Option<&Textures>, position: [i32; 3], biome: Biome) -> Paint {
        let plain_color = if block.kind == Kind::Water { biome.water() } else { block.color };
        let Some((id, textures)) = block.look.zip(textures) else {
            return Paint { texture: WHITE_TEXTURE, color: plain_color, turns: 0 };
        };
        let look = textures.look(id);
        let faces = if look.shape == Shape::Leaves { look.sparse_faces.unwrap_or(look.faces) } else { look.faces };
        let face = faces[direction as usize];
        let turns = if look.random_rotation && direction == Direction::Up { random_turns(position) } else { 0 };
        Paint { texture: face.texture, color: if face.tinted { textures.tint(id, biome) } else { [255; 3] }, turns }
    }
}

/// The chunk with a one-block border taken from its neighbours, so that faces on the
/// chunk's edges know whether they are hidden.
struct PaddedChunk {
    y_min: i32,
    height: i32,
    cells: Vec<Cell>,
}

const PADDED_WIDTH: usize = 18;

impl PaddedChunk {
    /// `x` and `z` go from -1 to 16.
    fn get(&self, x: i32, y: i32, z: i32) -> Cell {
        if y < self.y_min {
            return Cell::Hidden;
        }
        if y >= self.y_min + self.height {
            return Cell::Air;
        }
        self.cells[Self::index(x, y - self.y_min, z)]
    }

    fn index(x: i32, dy: i32, z: i32) -> usize {
        (dy as usize * PADDED_WIDTH + (z + 1) as usize) * PADDED_WIDTH + (x + 1) as usize
    }
}

/// The light of torches, lanterns and lava on the blocks that will be meshed.
pub fn light_levels(blocks: &Blocks, textures: &Textures) -> LightLevels {
    let lowest = |x: i32, z: i32, column: Column| {
        let world_bottom = blocks.locate(x, z).map_or(0, |(chunk, ..)| chunk.min_y());
        lowest_meshed_y(blocks, x, z, column, world_bottom)
    };
    blocks.spread_light(textures, lowest, |block| cell_of(block).is_opaque())
}

/// Positions are relative to `origin` (in blocks) to keep floats precise far from the world's centre.
pub fn build(
    blocks: &Blocks,
    chunk_x: i32,
    chunk_z: i32,
    origin: (i32, i32),
    textures: Option<&Textures>,
    levels: &LightLevels,
) -> Option<ChunkMesh> {
    let cells = pad_chunk(blocks, chunk_x, chunk_z)?;
    let chunk = blocks.chunk(chunk_x, chunk_z)?;
    let mut mesh = ChunkMesh { opaque: Mesh::default(), water: Mesh::default(), highest_block: i32::MIN };
    // Seagrass and kelp are water with a plant in it: the water is painted as water.
    let water_look = textures.and_then(|textures| textures.look_of("minecraft:water", &[]));

    for y in cells.y_min..cells.y_min + cells.height {
        for z in 0..16 {
            for x in 0..16 {
                let cell = cells.get(x, y, z);
                let block = match cell {
                    Cell::Water(block)
                    | Cell::Solid(block)
                    | Cell::Cutout(block)
                    | Cell::Leaves(block)
                    | Cell::Model(block) => block,
                    Cell::Air | Cell::Hidden => continue,
                };
                mesh.highest_block = mesh.highest_block.max(y);
                let world_position = [chunk_x * 16 + x, y, chunk_z * 16 + z];
                let biome = chunk.biome(x as usize, y, z as usize);
                let position = [world_position[0] - origin.0, y, world_position[2] - origin.1];
                let glows = block.look.zip(textures).is_some_and(|(id, textures)| textures.look(id).light > 0);
                let glow = if glows { 255 } else { 0 };
                let level_at = |x: i32, y: i32, z: i32| {
                    if levels.is_empty() { 0 } else { levels.get(&[chunk_x * 16 + x, y, chunk_z * 16 + z]).copied().unwrap_or(0) }
                };
                if let Cell::Model(_) | Cell::Water(_) = cell {
                    if let Some((id, textures)) = block.look.zip(textures) {
                        let look = textures.look(id);
                        let is_hidden = |side: Direction| {
                            let [dx, dy, dz] = side.vector();
                            cells.get(x + dx, y + dy, z + dz).is_opaque()
                        };
                        if matches!(look.shape, Shape::Cross | Shape::Model) {
                            for quad in look.quads.iter().filter(|quad| !quad.cullface.is_some_and(is_hidden)) {
                                let tint = if quad.tinted { textures.tint(id, biome) } else { [255; 3] };
                                // Plants are lit like the ground they stand on, from all sides.
                                let normal = if look.shape == Shape::Cross { [0.0, 1.0, 0.0] } else { quad.normal };
                                let [a, b] = pack_normal(normal);
                                let light = [level_at(x, y, z) * LEVEL_STEP, glow, a, b];
                                push_quad(&mut mesh.opaque, position, quad, tint, light);
                            }
                        }
                    }
                    if let Cell::Model(_) = cell {
                        continue;
                    }
                }
                for (face, direction) in FACES.iter().zip(Direction::ALL) {
                    let front = [x + face.normal[0], y + face.normal[1], z + face.normal[2]];
                    let neighbour = cells.get(front[0], front[1], front[2]);
                    let paint = || Paint::of(block, direction, textures, world_position, biome);
                    let [a, b] = pack_normal(face.normal.map(|n| n as f32));
                    let lights = || corner_light(&cells, front, face, level_at).map(|level| [level, glow, a, b]);
                    match cell {
                        Cell::Water(_) => {
                            if matches!(neighbour, Cell::Air | Cell::Model(_) | Cell::Cutout(_) | Cell::Leaves(_)) {
                                let water = Block { look: water_look.or(block.look), ..block };
                                push_face(&mut mesh.water, position, face, Paint::of(water, direction, textures, world_position, biome), FULLY_OPEN, lights());
                            }
                        }
                        _ if shows_face_against(cell, neighbour) => {
                            let openness = corner_openness(&cells, front, face);
                            push_face(&mut mesh.opaque, position, face, paint(), openness, lights());
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    (!mesh.opaque.is_empty() || !mesh.water.is_empty()).then_some(mesh)
}

/// For a solid, cutout or leaves `cell`: two touching panes of the same glass hide each other.
fn shows_face_against(cell: Cell, neighbour: Cell) -> bool {
    match neighbour {
        Cell::Air | Cell::Water(_) | Cell::Model(_) | Cell::Leaves(_) => true,
        Cell::Cutout(other) => match cell {
            Cell::Cutout(own) => own.look != other.look,
            _ => true,
        },
        Cell::Solid(_) | Cell::Hidden => false,
    }
}

struct MeshedColumn<'a> {
    chunk: &'a Chunk,
    local_x: usize,
    local_z: usize,
    top: i32,
    lowest_meshed: i32,
}

fn pad_chunk(blocks: &Blocks, chunk_x: i32, chunk_z: i32) -> Option<PaddedChunk> {
    let world_bottom = blocks.chunk(chunk_x, chunk_z)?.min_y();
    let mut columns: Vec<Option<MeshedColumn>> = Vec::with_capacity(PADDED_WIDTH * PADDED_WIDTH);
    for z in -1..=16 {
        for x in -1..=16 {
            let (world_x, world_z) = (chunk_x * 16 + x, chunk_z * 16 + z);
            let meshed = blocks.locate(world_x, world_z).zip(blocks.column(world_x, world_z)).map(
                |((chunk, local_x, local_z), column)| MeshedColumn {
                    chunk,
                    local_x,
                    local_z,
                    top: column.top,
                    lowest_meshed: lowest_meshed_y(blocks, world_x, world_z, column, world_bottom),
                },
            );
            columns.push(meshed);
        }
    }

    let own_columns = || {
        (0..16).flat_map(|z| (0..16).map(move |x| PaddedChunk::index(x, 0, z))).filter_map(|i| columns[i].as_ref())
    };
    let highest = own_columns().map(|column| column.top).max()?;
    let lowest = own_columns().map(|column| column.lowest_meshed).min()?;
    // One extra layer below and above, so that the faces there know what they touch.
    let y_min = lowest - 1;
    let height = highest + 2 - y_min;

    let mut cells = vec![Cell::Air; PADDED_WIDTH * PADDED_WIDTH * height as usize];
    for (i, column) in columns.iter().enumerate() {
        let Some(column) = column else { continue };
        for dy in 0..height {
            let y = y_min + dy;
            let cell = if y > column.top {
                Cell::Air
            } else if y < column.lowest_meshed {
                Cell::Hidden
            } else {
                match column.chunk.block(column.local_x, y, column.local_z) {
                    Some((block, _)) => cell_of(block),
                    None => Cell::Air,
                }
            };
            cells[dy as usize * PADDED_WIDTH * PADDED_WIDTH + i] = cell;
        }
    }
    Some(PaddedChunk { y_min, height, cells })
}

fn cell_of(block: Block) -> Cell {
    match (block.kind, block.look.map(|look| look.shape)) {
        (Kind::Water, _) => Cell::Water(block),
        (_, Some(Shape::Cross | Shape::Model)) => Cell::Model(block),
        (Kind::Invisible, _) => Cell::Air,
        (Kind::Solid, Some(Shape::Cutout)) => Cell::Cutout(block),
        (Kind::Solid, Some(Shape::Leaves)) => Cell::Leaves(block),
        (Kind::Solid, _) => Cell::Solid(block),
    }
}

fn lowest_meshed_y(blocks: &Blocks, x: i32, z: i32, column: Column, world_bottom: i32) -> i32 {
    if column.open_below {
        return world_bottom;
    }
    let mut lowest_ground = column.ground;
    for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        match blocks.column(x + dx, z + dz) {
            Some(neighbour) if !neighbour.open_below => lowest_ground = lowest_ground.min(neighbour.ground),
            _ => return world_bottom,
        }
    }
    (lowest_ground - SHELL_DEPTH).max(world_bottom)
}

/// For the corners (0,0), (1,0), (1,1), (0,1) along the face's `u` and `v` axes: how many of
/// the three blocks touching the corner, in front of the face, are open (0 to 3).
fn corner_openness(cells: &PaddedChunk, front: [i32; 3], face: &Face) -> [u8; 4] {
    let is_opaque = |du: i32, dv: i32| {
        let p: [i32; 3] = std::array::from_fn(|k| front[k] + face.u[k] * du + face.v[k] * dv);
        cells.get(p[0], p[1], p[2]).darkens_corners() as u8
    };
    [(0, 0), (1, 0), (1, 1), (0, 1)].map(|(a, b)| {
        let (du, dv) = (if a == 1 { 1 } else { -1 }, if b == 1 { 1 } else { -1 });
        let (side_u, side_v, diagonal) = (is_opaque(du, 0), is_opaque(0, dv), is_opaque(du, dv));
        // Two opaque sides close the corner, whatever the diagonal block.
        if side_u == 1 && side_v == 1 { 0 } else { 3 - side_u - side_v - diagonal }
    })
}

/// For the same corners: the mean light of the cells touching them in front of the face.
fn corner_light(cells: &PaddedChunk, front: [i32; 3], face: &Face, level_at: impl Fn(i32, i32, i32) -> u8) -> [u8; 4] {
    // `None` in blocks that stop light.
    let light: [[Option<u8>; 3]; 3] = std::array::from_fn(|a| {
        std::array::from_fn(|b| {
            let p: [i32; 3] = std::array::from_fn(|k| front[k] + face.u[k] * (a as i32 - 1) + face.v[k] * (b as i32 - 1));
            (!cells.get(p[0], p[1], p[2]).is_opaque()).then(|| level_at(p[0], p[1], p[2]))
        })
    });
    [(0, 0), (2, 0), (2, 2), (0, 2)].map(|(a, b): (usize, usize)| {
        let (side_u, side_v) = (light[a][1], light[1][b]);
        // Out of reach behind two blocks.
        let diagonal = if side_u.is_none() && side_v.is_none() { None } else { light[a][b] };
        let touching = [light[1][1], side_u, side_v, diagonal];
        let sum: u32 = touching.iter().flatten().map(|&level| level as u32 * LEVEL_STEP as u32).sum();
        (sum / touching.iter().flatten().count().max(1) as u32) as u8
    })
}

fn push_face(mesh: &mut Mesh, block: [i32; 3], face: &Face, paint: Paint, openness: [u8; 4], lights: [[u8; 4]; 4]) {
    let first_vertex = mesh.vertices.len() as u32;
    let positive_side = face.normal.map(|n| n.max(0));
    for (corner, (a, b)) in [(0, 0), (1, 0), (1, 1), (0, 1)].into_iter().enumerate() {
        let local: [i32; 3] = std::array::from_fn(|k| positive_side[k] + face.u[k] * a + face.v[k] * b);
        let position = std::array::from_fn(|k| (block[k] + local[k]) as f32);
        let [r, g, b] = paint.color;
        let brightness = CORNER_BRIGHTNESS[openness[corner] as usize];
        mesh.vertices.push(Vertex {
            position,
            uv: turn(face_uv(face.normal, local), paint.turns),
            layer: paint.texture,
            color: [r, g, b, (brightness * 255.0).round() as u8],
            light: lights[corner],
        });
    }
    // Split the quad along the diagonal that keeps the shading gradient smooth.
    let triangles: [u32; 6] = if openness[0] as u16 + openness[2] as u16 >= openness[1] as u16 + openness[3] as u16 {
        [0, 1, 2, 0, 2, 3]
    } else {
        [1, 2, 3, 1, 3, 0]
    };
    mesh.indices.extend(triangles.map(|i| first_vertex + i));
}

/// One face of a model, its texture upright as the game draws it.
fn push_quad(mesh: &mut Mesh, block: [i32; 3], quad: &Quad, tint: [u8; 3], light: [u8; 4]) {
    let color = [tint[0], tint[1], tint[2], 255];
    let first_vertex = mesh.vertices.len() as u32;
    for (a, b) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] {
        let position = std::array::from_fn(|k| block[k] as f32 + quad.corner[k] + quad.u[k] * a + quad.v[k] * b);
        mesh.vertices.push(Vertex { position, uv: quad.uv_at(a, b), layer: quad.texture, color, light });
    }
    mesh.indices.extend([0, 1, 2, 0, 2, 3].map(|i| first_vertex + i));
}

/// A direction in two bytes: the sphere folded into a square (an octahedron, the lower half
/// opened out), exact for the six sides of a block.
fn pack_normal([x, y, z]: [f32; 3]) -> [u8; 2] {
    let length = x.abs() + y.abs() + z.abs();
    let (mut a, mut b) = (x / length, z / length);
    if y < 0.0 {
        (a, b) = ((1.0 - b.abs()) * 1f32.copysign(a), (1.0 - a.abs()) * 1f32.copysign(b));
    }
    [a, b].map(|c| (c * 127.0 + 127.0).round() as u8)
}

/// Texture coordinates of a face's corner, `local` being the corner within the block: textures
/// are seen upright from outside the block, the top ones with north up.
fn face_uv(normal: [i32; 3], local: [i32; 3]) -> [f32; 2] {
    let [x, y, z] = local.map(|c| c as f32);
    match normal {
        [0, 1, 0] => [x, z],
        [0, -1, 0] => [x, 1.0 - z],
        [1, 0, 0] => [1.0 - z, 1.0 - y],
        [-1, 0, 0] => [z, 1.0 - y],
        [0, 0, 1] => [x, 1.0 - y],
        _ => [1.0 - x, 1.0 - y],
    }
}

fn turn(uv: [f32; 2], quarter_turns: u8) -> [f32; 2] {
    (0..quarter_turns).fold(uv, |[u, v], _| [1.0 - v, u])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn top_face_sits_on_top_of_its_block() {
        let mut mesh = Mesh::default();
        let paint = Paint { texture: WHITE_TEXTURE, color: [100; 3], turns: 0 };
        push_face(&mut mesh, [0, 0, 0], &FACES[0], paint, FULLY_OPEN, [[0; 4]; 4]);
        assert_eq!(mesh.vertices.len(), 4);
        assert!(mesh.vertices.iter().all(|v| v.position[1] == 1.0));
        assert_eq!(mesh.indices, vec![0, 1, 2, 0, 2, 3]);
    }

    #[test]
    fn corner_between_two_solid_sides_is_closed() {
        let stone = crate::palette::lookup("minecraft:stone");
        let cells = PaddedChunk { y_min: 0, height: 3, cells: vec![Cell::Solid(stone); 18 * 18 * 3] };
        assert_eq!(corner_openness(&cells, [5, 1, 5], &FACES[0]), [0; 4]);
    }

    #[test]
    fn corners_take_the_light_of_the_open_cells_around() {
        let stone = crate::palette::lookup("minecraft:stone");
        let mut cells = PaddedChunk { y_min: 0, height: 3, cells: vec![Cell::Air; 18 * 18 * 3] };
        // A wall along x = 6, east of the cell in front of a top face at (5, 0, 5).
        (4..=6).for_each(|z| cells.cells[PaddedChunk::index(6, 1, z)] = Cell::Solid(stone));
        let level_at = |x: i32, _, _| if x == 6 { 0 } else { x as u8 };
        assert_eq!(corner_light(&cells, [5, 1, 5], &FACES[0], level_at), [76, 85, 85, 76]);
    }

    #[test]
    fn normals_fit_in_two_bytes() {
        // As in shader.wgsl.
        let unpack = |packed: [u8; 2]| {
            let [x, z] = packed.map(|c| (c as f32 - 127.0) / 127.0);
            let y = 1.0 - x.abs() - z.abs();
            let fold = (-y).max(0.0);
            let moved = |c: f32| if c >= 0.0 { c - fold } else { c + fold };
            glam::Vec3::new(moved(x), y, moved(z)).normalize()
        };
        for face in &FACES {
            let normal = face.normal.map(|n| n as f32);
            assert_eq!(unpack(pack_normal(normal)), glam::Vec3::from(normal));
        }
        for normal in [[0.6, 0.0, -0.8], [0.48, -0.64, 0.6], [-0.48, 0.64, -0.6], [-0.36, -0.48, -0.8]] {
            assert!(unpack(pack_normal(normal)).distance(normal.into()) < 0.02, "{normal:?}");
        }
    }

    #[test]
    fn side_textures_stand_upright() {
        // On the south face, the texture's top row (v = 0) is at the top of the block.
        assert_eq!(face_uv([0, 0, 1], [0, 1, 1]), [0.0, 0.0]);
        assert_eq!(face_uv([0, 0, 1], [1, 0, 1]), [1.0, 1.0]);
    }

    #[test]
    fn four_quarter_turns_change_nothing() {
        assert_eq!(turn([0.25, 0.0], 4), [0.25, 0.0]);
        assert_eq!(turn([0.0, 0.0], 1), [1.0, 0.0]);
    }
}
