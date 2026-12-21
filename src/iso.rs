//! Isometric view: the world seen at an angle from one of its four corners (the south-east by
//! default), like a scale model in the light of a late-morning sun.
//!
//! The view works on the world turned so that it comes from the south-east ([`ViewFrom`]): there,
//! block `(x, y, z)` shows at `X = 2 (x − z)`, `Y = (x + z) − 2 y`, times the zoom: a cube
//! 4 pixels wide at zoom 1. Points landing on the same pixel lie along `(1, 1, 1)`, so each
//! pixel casts rays (several, for smooth edges) along `(−1, −1, −1)` through the blocks of
//! [`crate::volume`]. Where a ray meets a face, it reads the face's texture (the boxes of the
//! game's models, the crossed planes of plants; holes let it through), then lights the point:
//!
//! - **sun**: a ray goes from the point towards the sun; blocks in the way cast their shadow,
//!   leaves let light through their holes, water dims it with depth;
//! - **sky**: the blocks around the point hide part of the sky, and corners darken as in the
//!   game (ambient occlusion);
//! - **water**: the surface reflects the sky, with foam along the shores; below, the ray goes
//!   on, tinted more and more blue with depth.
//!
//! Light is computed in linear colours, then brought to the screen with a filmic curve.

use std::collections::HashMap;
use std::f32::consts::SQRT_2;

use rayon::prelude::*;

use crate::biome::Biome;
use crate::block_light;
use crate::fast_math::{exp_below_zero, floor, linear_to_srgb, srgb_to_linear};
use crate::occupancy::{Around, Occupancy, WIDENED, WIDENED_MARGIN};
use crate::palette::{Block, Kind};
use crate::render::{Canvas, Grid};
use crate::textures::{Direction, FaceTexture, Quad, Shape, TILE, TextureId, Textures, TintSource, random_turns};
use crate::volume::{AIR, Volume};

/// Half-width of the cone sun rays are drawn from, for soft shadow edges.
pub const SUN_SPREAD: f32 = 0.014;

/// Light given by lava, glowstone, lanterns…
const EMITTED_LIGHT: f32 = 1.6;
/// Light cast by them on their surroundings, at full strength (level 15).
const BLOCK_LIGHT: [f32; 3] = [2.4, 1.55, 0.75];

/// Absorbed by each block of water crossed, per colour: red goes first.
const WATER_ABSORPTION: [f32; 3] = [0.80, 0.30, 0.14];
/// Light scattered back by deep water.
const WATER_DEPTHS: [f32; 3] = [0.010, 0.060, 0.130];
/// Height of the water's surface in its block.
const WATER_LEVEL: f32 = 0.875;
/// Holes of leaves the view goes through, before seeing the next leaves as solid.
const LEAF_HOLES_SEEN_THROUGH: u32 = 4;
/// Light kept past each hole of leaves: inside the foliage, the other leaves screen the light
/// the sun and sky rays miss.
const LIGHT_PAST_LEAF_HOLE: f32 = 0.6;
/// Beyond, water hides what lies below.
const MAX_WATER_PATH: f32 = 28.0;
const WATER_REFLECTANCE: f32 = 0.10;
/// Opacity of the tinted film of water on the surface.
const WATER_FILM: f32 = 0.32;
/// Width of the foam along shores, in blocks.
const FOAM_WIDTH: f32 = 0.28;

/// How high above a cell to look for a wall that hides the sun from all of it.
const WALLS_SEARCHED: usize = 8;

/// Lower parts of the scene fade a little into the air.
const HAZE_STRENGTH: f32 = 0.10;

/// When the scene is lit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TimeOfDay {
    Morning,
    #[default]
    Noon,
    Sunset,
    /// Moonlight, with the light of torches, lanterns and lava cast around them.
    Night,
}

/// The light of a time of day.
#[derive(Debug, Clone, Copy)]
struct Sky {
    /// Towards the sun (or the moon), for a view from the south-east; it turns with the view.
    sun_towards: [f32; 3],
    sun: [f32; 3],
    sky: [f32; 3],
    /// Light bounced off the ground onto walls.
    bounced: [f32; 3],
    /// Seen in the water.
    reflected: [f32; 3],
    haze: [f32; 3],
    /// Background, top and bottom.
    background: ([u8; 3], [u8; 3]),
    exposure: f32,
    /// Above 1, colours come out more vivid, as with a good camera; the night greys them.
    saturation: f32,
    /// Share of the light blocks give cast on their surroundings.
    block_light: f32,
    /// Share of the noon light scattered back by deep water.
    ambient: f32,
}

impl TimeOfDay {
    fn sky(self) -> Sky {
        // At noon the sun stands high in the south-west: shadows fall to the right of the image.
        let noon = Sky {
            sun_towards: [-0.62, 0.70, 0.36],
            sun: [2.70, 2.30, 1.80],
            sky: [0.25, 0.34, 0.56],
            bounced: [0.22, 0.19, 0.14],
            reflected: [0.50, 0.68, 1.00],
            haze: [0.62, 0.74, 0.90],
            background: ([126, 170, 216], [226, 234, 242]),
            exposure: 0.74,
            saturation: 1.12,
            block_light: 0.0,
            ambient: 1.0,
        };
        match self {
            TimeOfDay::Noon => noon,
            TimeOfDay::Morning => Sky {
                // Low in the east: the east faces, on the right of the image, catch it.
                sun_towards: [0.88, 0.32, 0.06],
                sun: [2.75, 2.05, 1.40],
                sky: [0.26, 0.31, 0.50],
                bounced: [0.22, 0.17, 0.12],
                reflected: [0.70, 0.72, 0.95],
                haze: [0.88, 0.80, 0.78],
                background: ([139, 168, 214], [250, 218, 196]),
                exposure: 0.78,
                block_light: 0.05,
                ambient: 0.85,
                ..noon
            },
            TimeOfDay::Sunset => Sky {
                // Low in the south-west: long shadows towards the back of the image.
                sun_towards: [-0.52, 0.22, 0.82],
                sun: [3.00, 1.55, 0.72],
                sky: [0.27, 0.24, 0.40],
                bounced: [0.24, 0.15, 0.10],
                reflected: [0.95, 0.62, 0.58],
                haze: [0.95, 0.66, 0.52],
                background: ([66, 76, 138], [250, 172, 112]),
                exposure: 0.82,
                saturation: 1.12,
                block_light: 0.25,
                ambient: 0.6,
            },
            TimeOfDay::Night => Sky {
                sun_towards: [-0.35, 0.80, -0.48],
                sun: [0.13, 0.18, 0.36],
                sky: [0.030, 0.045, 0.095],
                bounced: [0.012, 0.012, 0.018],
                reflected: [0.07, 0.10, 0.19],
                haze: [0.06, 0.08, 0.16],
                background: ([7, 11, 28], [30, 40, 72]),
                exposure: 1.3,
                saturation: 0.75,
                block_light: 1.0,
                ambient: 0.12,
            },
        }
    }
}
/// Margin around the scene, in pixels at zoom 1.
const MARGIN: usize = 12;

/// The corner of the world the view comes from; the image shows the two sides of the blocks
/// facing it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewFrom {
    #[default]
    SouthEast,
    SouthWest,
    NorthWest,
    NorthEast,
}

impl ViewFrom {
    /// The point `(u, y, w)` of the world turned so that the view comes from the south-east, in
    /// the world, for a volume `width` × `height` columns (unturned).
    fn to_world(self, [u, y, w]: [f32; 3], (width, height): (f32, f32)) -> [f32; 3] {
        match self {
            ViewFrom::SouthEast => [u, y, w],
            ViewFrom::SouthWest => [width - w, y, u],
            ViewFrom::NorthWest => [width - u, y, height - w],
            ViewFrom::NorthEast => [w, y, height - u],
        }
    }

    fn vector_to_world(self, [u, y, w]: [f32; 3]) -> [f32; 3] {
        match self {
            ViewFrom::SouthEast => [u, y, w],
            ViewFrom::SouthWest => [-w, y, u],
            ViewFrom::NorthWest => [-u, y, -w],
            ViewFrom::NorthEast => [w, y, -u],
        }
    }

    /// The inverse of [`ViewFrom::to_world`].
    fn to_turned(self, [x, y, z]: [f32; 3], (width, height): (f32, f32)) -> [f32; 3] {
        match self {
            ViewFrom::SouthEast => [x, y, z],
            ViewFrom::SouthWest => [z, y, width - x],
            ViewFrom::NorthWest => [width - x, y, height - z],
            ViewFrom::NorthEast => [height - z, y, x],
        }
    }

    /// Width and height of a volume once turned.
    fn turned((width, height): (f32, f32), view: ViewFrom) -> (f32, f32) {
        match view {
            ViewFrom::SouthEast | ViewFrom::NorthWest => (width, height),
            ViewFrom::SouthWest | ViewFrom::NorthEast => (height, width),
        }
    }
}

/// Where the view comes from: a corner of the world, or any direction around its centre.
#[derive(Debug, Clone, Copy)]
enum Camera {
    Corner(ViewFrom),
    /// Degrees, clockwise seen from above, from the south-east.
    Orbit(f32),
}

impl Camera {
    /// For [`Camera::Orbit`], towards the camera along the ground, and towards the image's right.
    fn orbit_axes(angle: f32) -> ([f32; 2], [f32; 2]) {
        let (sin, cos) = (angle + 45.0).to_radians().sin_cos();
        ([cos, sin], [sin, -cos])
    }

    /// The ray through a point of the screen, from height `above`.
    fn ray(self, [big_x, big_y]: [f32; 2], above: f32, size: (f32, f32)) -> Ray {
        match self {
            Camera::Corner(view) => {
                let start = [(big_y + 2.0 * above + big_x / 2.0) / 2.0, above, (big_y + 2.0 * above - big_x / 2.0) / 2.0];
                Ray::new(view.to_world(start, size), normalize(view.vector_to_world([-1.0, -1.0, -1.0])))
            }
            Camera::Orbit(angle) => {
                let (towards, right) = Camera::orbit_axes(angle);
                let (across, along) = (big_x / (2.0 * SQRT_2), (big_y + 2.0 * above) / SQRT_2);
                let x = size.0 / 2.0 + right[0] * across + towards[0] * along;
                let z = size.1 / 2.0 + right[1] * across + towards[1] * along;
                let direction = normalize([-SQRT_2 * towards[0], -1.0, -SQRT_2 * towards[1]]);
                Ray::new([x, above, z], direction)
            }
        }
    }

    /// Where a point of the world shows on the screen: the inverse of [`Camera::ray`].
    fn on_screen(self, point: [f32; 3], size: (f32, f32)) -> [f32; 2] {
        match self {
            Camera::Corner(view) => {
                let [u, y, w] = view.to_turned(point, size);
                [2.0 * (u - w), (u + w) - 2.0 * y]
            }
            Camera::Orbit(angle) => {
                let (towards, right) = Camera::orbit_axes(angle);
                let (x, z) = (point[0] - size.0 / 2.0, point[2] - size.1 / 2.0);
                [2.0 * SQRT_2 * (x * right[0] + z * right[1]), SQRT_2 * (x * towards[0] + z * towards[1]) - 2.0 * point[1]]
            }
        }
    }
}

/// How an iso image is shot.
#[derive(Debug, Clone, Copy, Default)]
pub struct Shot {
    pub zoom: usize,
    pub view: ViewFrom,
    pub time: TimeOfDay,
}

pub fn render(grid: &Grid, textures: Option<&Textures>, Shot { zoom, view, time }: Shot) -> Canvas {
    let Some(volume) = grid.volume.as_ref().filter(|volume| !volume.is_empty()) else {
        return Canvas { width: 0, height: 0, rgba: Vec::new() };
    };
    let scene = Scene::new(volume, textures, (grid.origin_x, grid.origin_z), zoom, view, biomes_of(grid), time);
    let (w, h) = ViewFrom::turned((volume.width as f32, volume.height as f32), view);
    let relief = (volume.y_max + 1 - volume.y_min) as f32;
    let width = ((w + h) * 2.0 * zoom as f32).ceil() as usize;
    let height = ((w + h + 2.0 * relief) * zoom as f32).ceil() as usize;
    let screen_origin = [-2.0 * h, -2.0 * (volume.y_max + 1) as f32];
    let canvas = trace_screen(&scene, zoom, screen_origin, (width, height));
    on_background(canvas, Some(MARGIN * zoom), scene.sky.background)
}

fn passes_light(material: &Material<'_>) -> bool {
    match material.body {
        Body::Air | Body::Water(_) | Body::Quads(_) => true,
        Body::Cube { see_through, .. } => see_through,
        Body::Plain(_) => false,
    }
}

/// The light of blocks on the cells around them.
fn spread_block_light(volume: &Volume, materials: &[Material<'_>]) -> HashMap<[i32; 3], u8> {
    let (width, height) = (volume.width as i32, volume.height as i32);
    let mut sources = Vec::new();
    for z in 0..height {
        for x in 0..width {
            let Some(top) = volume.top(x, z) else { continue };
            for y in volume.y_min..=top {
                let level = materials[volume.get(x, y, z) as usize].light;
                if level > 0 {
                    sources.push(([x, y, z], level));
                }
            }
        }
    }
    block_light::spread(sources, |[x, y, z]| {
        let inside = (0..width).contains(&x) && (0..height).contains(&z) && (volume.y_min..=volume.y_max + 15).contains(&y);
        inside && passes_light(&materials[volume.get(x, y, z) as usize])
    })
}

fn biomes_of(grid: &Grid) -> Vec<Biome> {
    (0..grid.width * grid.height).map(|i| grid.get(i % grid.width, i / grid.width).map(|c| c.biome).unwrap_or_default()).collect()
}

/// A view framed on a place rather than the whole scale model.
#[derive(Debug, Clone, Copy)]
pub struct Frame {
    /// The column of the world at the image's centre, at the height of its surface.
    pub center: (i32, i32),
    pub width: usize,
    pub height: usize,
}

impl Frame {
    /// Radius, in blocks, of the area that fills the frame, for scenes whose relief stays
    /// within `relief` blocks of the centre's surface.
    pub fn radius_seen(&self, zoom: usize, relief: usize) -> u32 {
        // Across the image, a block is 4 pixels wide at zoom 1; down it, 2 pixels, and each
        // block of height moves the ground seen by a block along both axes.
        let across = self.width.div_ceil(4 * zoom);
        let down = self.height.div_ceil(2 * zoom);
        (across + down + relief) as u32
    }
}

/// `frame.width` × `frame.height` pixels around `frame.center`, the world filling the frame.
pub fn render_frame(grid: &Grid, textures: Option<&Textures>, Shot { zoom, view, time }: Shot, frame: Frame) -> Canvas {
    let Some(volume) = grid.volume.as_ref().filter(|volume| !volume.is_empty()) else {
        return Canvas { width: 0, height: 0, rgba: Vec::new() };
    };
    let scene = Scene::new(volume, textures, (grid.origin_x, grid.origin_z), zoom, view, biomes_of(grid), time);
    let screen_origin = frame_origin(grid, volume, scene.camera, zoom, frame);
    let canvas = trace_screen(&scene, zoom, screen_origin, (frame.width, frame.height));
    on_background(canvas, None, scene.sky.background)
}

/// Where a point of the world shows on an endless image, whatever the part of the world read.
/// At zoom 1, in pixels.
pub fn place_on_map(view: ViewFrom, [x, y, z]: [f64; 3]) -> [f64; 2] {
    let (u, w) = match view {
        ViewFrom::SouthEast => (x, z),
        ViewFrom::SouthWest => (z, -x),
        ViewFrom::NorthWest => (-x, -z),
        ViewFrom::NorthEast => (-z, x),
    };
    [2.0 * (u - w), u + w - 2.0 * y]
}

/// The way to the sun or the moon, in the world, and how far from a block, shadows aside, the
/// light changes with it.
pub fn light_reach(view: ViewFrom, time: TimeOfDay) -> ([f32; 3], i32) {
    let sky = time.sky();
    (normalize(view.vector_to_world(sky.sun_towards)), if sky.block_light > 0.0 { 16 } else { 5 })
}

/// Deep water that goes on around the world, as far as the eye can see.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sea {
    /// Of its highest blocks.
    pub level: i32,
    pub biome: Biome,
}

/// A piece of an endless image, and where the sea is seen in it when it has one: from black, nowhere, to white.
pub struct Picture {
    pub image: Canvas,
    pub sea: Option<Canvas>,
}

/// Pieces of an endless image, each drawn from the part of the world it shows.
pub struct Pieces<'a> {
    scene: Scene<'a>,
    zoom: usize,
    /// From the endless image to the scene's screen.
    shift: [f64; 2],
}

impl<'a> Pieces<'a> {
    /// `heights` are the lowest and highest blocks of the whole world: the air blurs what is
    /// far down alike in all the pieces. `None` when there is nothing to draw.
    pub fn new(
        grid: &'a Grid,
        textures: Option<&'a Textures>,
        shot: Shot,
        heights: (i32, i32),
        sea: Option<Sea>,
    ) -> Option<Pieces<'a>> {
        let volume = grid.volume.as_ref().filter(|volume| !volume.is_empty())?;
        let origin = (grid.origin_x, grid.origin_z);
        let mut scene = Scene::new(volume, textures, origin, shot.zoom, shot.view, biomes_of(grid), shot.time);
        scene.haze_heights = heights;
        scene.sea = sea;
        if sea.is_some() {
            scene.water_texture = scene.water_texture.or_else(|| still_water(textures?));
        }
        let on_screen = scene.camera.on_screen([0.0; 3], (volume.width as f32, volume.height as f32));
        let on_map = place_on_map(shot.view, [origin.0 as f64, 0.0, origin.1 as f64]);
        Some(Pieces { scene, zoom: shot.zoom, shift: [on_screen[0] as f64 - on_map[0], on_screen[1] as f64 - on_map[1]] })
    }

    /// The `width` × `height` pixels from `(left, top)`, see-through where there is nothing.
    pub fn draw(&self, (left, top): (i64, i64), size: (usize, usize)) -> Picture {
        let zoom = self.zoom as f64;
        let screen_origin = [self.shift[0] + left as f64 / zoom, self.shift[1] + top as f64 / zoom];
        trace_picture(&self.scene, self.zoom, screen_origin.map(|c| c as f32), size)
    }

    /// A square of open sea. It looks the same wherever it is cut on multiples of `side`,
    /// itself a multiple of 32 blocks across.
    pub fn open_sea(&self, side: usize) -> Canvas {
        let (width, height) = (self.scene.volume.width as f32, self.scene.volume.height as f32);
        let Camera::Corner(view) = self.scene.camera else { unreachable!("pieces are seen from a corner") };
        let (turned_width, turned_height) = ViewFrom::turned((width, height), view);
        // Beside the world, on the side of the sun: nothing shades it there.
        let [u, _, w] = self.scene.sky.sun_towards;
        let (edge, step) = if u >= w { (2.0 * turned_width, 2) } else { (-2.0 * turned_height, -3) };
        let beside = (edge as f64 - self.shift[0]) * self.zoom as f64;
        let level = (self.scene.volume.y_max as f64 - self.shift[1]) * self.zoom as f64;
        let line = |place: f64| (place / side as f64).floor() as i64 * side as i64;
        self.draw((line(beside) + step * side as i64, line(level)), (side, side)).image
    }
}

/// The texture of water that does not flow.
fn still_water(textures: &Textures) -> Option<TextureId> {
    let look = textures.look(textures.look_of("minecraft:water", &[("level".to_owned(), "0".to_owned())])?);
    (look.shape == Shape::Cube).then_some(look.faces[Direction::Up as usize].texture)
}

/// The screen point at the top left of `frame`.
fn frame_origin(grid: &Grid, volume: &Volume, camera: Camera, zoom: usize, frame: Frame) -> [f32; 2] {
    let (x, z) = (frame.center.0 - grid.origin_x, frame.center.1 - grid.origin_z);
    let column = usize::try_from(x).ok().zip(usize::try_from(z).ok()).and_then(|(x, z)| grid.get(x, z));
    let surface = column.map(|column| column.height).or_else(|| volume.top(x, z)).unwrap_or(volume.y_max);
    let point = [x as f32 + 0.5, (surface + 1) as f32, z as f32 + 0.5];
    let centre = camera.on_screen(point, (volume.width as f32, volume.height as f32));
    [centre[0] - frame.width as f32 / 2.0 / zoom as f32, centre[1] - frame.height as f32 / 2.0 / zoom as f32]
}

/// A scene seen from all around, its sun standing still: every view has the same size.
pub struct Orbit<'a> {
    grid: &'a Grid,
    scene: Scene<'a>,
    zoom: usize,
    start: f32,
    frame: Option<Frame>,
}

impl<'a> Orbit<'a> {
    /// `None` when there is nothing to draw. The turn starts from `shot.view`.
    pub fn new(grid: &'a Grid, textures: Option<&'a Textures>, shot: Shot, frame: Option<Frame>) -> Option<Orbit<'a>> {
        let volume = grid.volume.as_ref().filter(|volume| !volume.is_empty())?;
        let origin = (grid.origin_x, grid.origin_z);
        let mut scene = Scene::new(volume, textures, origin, shot.zoom, shot.view, biomes_of(grid), shot.time);
        scene.scout_map = Some(scene.occupancy.widened());
        let start = match shot.view {
            ViewFrom::SouthEast => 0.0,
            ViewFrom::SouthWest => 90.0,
            ViewFrom::NorthWest => 180.0,
            ViewFrom::NorthEast => 270.0,
        };
        Some(Orbit { grid, scene, zoom: shot.zoom, start, frame })
    }

    /// The view at `share` of the turn, from 0 to 1.
    pub fn view(&mut self, share: f32) -> Canvas {
        let camera = Camera::Orbit(self.start + share * 360.0);
        self.scene.look_from(camera);
        let (screen_origin, size) = match self.frame {
            Some(frame) => {
                (frame_origin(self.grid, self.scene.volume, camera, self.zoom, frame), (frame.width, frame.height))
            }
            None => self.whole_scene(),
        };
        let canvas = trace_screen(&self.scene, self.zoom, screen_origin, size);
        on_background(canvas, None, self.scene.sky.background)
    }

    /// The part of the screen the scene stays in all along the turn.
    fn whole_scene(&self) -> ([f32; 2], (usize, usize)) {
        let volume = self.scene.volume;
        let (mut reach, mut top) = (0.0f32, f32::MAX);
        for z in 0..volume.height as i32 {
            for x in 0..volume.width as i32 {
                let Some(highest) = volume.top(x, z) else { continue };
                let (dx, dz) = (x as f32 + 0.5 - volume.width as f32 / 2.0, z as f32 + 0.5 - volume.height as f32 / 2.0);
                // To the column's farthest corner.
                let distance = dx.hypot(dz) + SQRT_2 / 2.0;
                reach = reach.max(distance);
                top = top.min(-SQRT_2 * distance - 2.0 * (highest + 1) as f32);
            }
        }
        let margin = MARGIN as f32;
        let bottom = SQRT_2 * reach - 2.0 * volume.y_min as f32;
        let pixels = |length: f32| ((length + 2.0 * margin) * self.zoom as f32).ceil() as usize;
        ([-2.0 * SQRT_2 * reach - margin, top - margin], (pixels(4.0 * SQRT_2 * reach), pixels(bottom - top)))
    }
}

/// Rays cast through each pixel, per side of a square.
const SAMPLES_PER_SIDE: usize = 3;
const SAMPLES: usize = SAMPLES_PER_SIDE * SAMPLES_PER_SIDE;
/// The centre then the corners come first: they tell whether the sun lights all the pixel.
const SAMPLE_ORDER: [usize; SAMPLES] = [4, 0, 8, 2, 6, 1, 3, 5, 7];
const SAMPLES_TELLING_SUN: u32 = 3;
/// When these first ones show the same colour, give or take that much, the others would too.
const SAMPLES_TELLING_COLOR: usize = 5;
/// The same for the frames of a turn, which do not stay still.
const SAMPLES_TELLING_COLOR_IN_MOTION: usize = 3;
const SAME_COLOR: f32 = 0.012;

/// The pixels of the screen from `screen_origin` (in blocks), `width` × `height`.
fn trace_screen(scene: &Scene, zoom: usize, screen_origin: [f32; 2], size: (usize, usize)) -> Canvas {
    trace_picture(scene, zoom, screen_origin, size).image
}

fn trace_picture(scene: &Scene, zoom: usize, screen_origin: [f32; 2], (width, height): (usize, usize)) -> Picture {
    // The same places in every pixel: what repeats in the world repeats in the image.
    let samples = SAMPLE_ORDER.map(|sample| {
        let (i, j) = (sample % SAMPLES_PER_SIDE, sample / SAMPLES_PER_SIDE);
        // Each row and column of samples is spread over its third of the pixel.
        let spread = |across: usize| (across as f32 + 0.5) / SAMPLES_PER_SIDE as f32;
        let side = SAMPLES_PER_SIDE as f32;
        let place = [(i as f32 + spread(j)) / side, (j as f32 + spread(SAMPLES_PER_SIDE - 1 - i)) / side];
        // The sun's disc is split like the pixel, each sample taking another part of it.
        (place, scene.sun_ray([(i + j) % SAMPLES_PER_SIDE, j], SAMPLES_PER_SIDE))
    });
    // Squares of a few blocks, for the ways found to serve most of their pixels.
    let side = (8 * zoom).clamp(32, 128);
    let squares: Vec<(usize, usize)> =
        (0..height).step_by(side).flat_map(|top| (0..width).step_by(side).map(move |left| (left, top))).collect();
    let lens = scene.lens();
    let scouts = scene.scout_map.as_ref().and_then(|map| Scouts::new(map, scene.volume.y_min, &lens, zoom));
    let in_motion = matches!(scene.camera, Camera::Orbit(_));
    let samples_telling_color = if in_motion { SAMPLES_TELLING_COLOR_IN_MOTION } else { SAMPLES_TELLING_COLOR };
    let trace_square = |Workspace { ways, hits, lights }: &mut Workspace, (left, top): (usize, usize)| {
        let (wide, high) = (side.min(width - left), side.min(height - top));
        let mut pixels = vec![0u8; wide * high * 4];
        let mut seas = vec![0u8; if scene.sea.is_some() { wide * high } else { 0 }];
        let scouted = scouts.as_ref().map(|scouts| {
            let side = scouts.side;
            let at = |i: usize| [left + i % wide.div_ceil(side) * side, top + i / wide.div_ceil(side) * side];
            let count = wide.div_ceil(side) * high.div_ceil(side);
            let starts = (0..count).map(|i| {
                let screen = at(i).map(|c| (c as f32 + side as f32 / 2.0) / zoom as f32);
                scouts.empty_until(&lens.ray([screen_origin[0] + screen[0], screen_origin[1] + screen[1]]))
            });
            (side, starts.collect::<Vec<Option<f32>>>())
        });
        for (i, pixel) in pixels.chunks_mut(4).enumerate() {
            let (column, row) = (left + i % wide, top + i / wide);
            let start = match &scouted {
                Some((side, starts)) => starts[i / wide / side * wide.div_ceil(*side) + i % wide / side],
                None => Some(0.0),
            };
            let Some(start) = start else { continue };
            let mut sum = [0.0f32; 3];
            let mut coverage = 0.0;
            let mut sea_seen = 0.0;
            let mut taken = 0;
            let (mut darkest, mut lightest) = ([f32::INFINITY; 3], [0.0f32; 3]);
            lights.in_pixel.clear();
            for (place, sun) in &samples {
                let is_even = (0..3).all(|k| lightest[k] - darkest[k] < SAME_COLOR);
                if taken == samples_telling_color && is_even {
                    break;
                }
                taken += 1;
                let screen = [
                    screen_origin[0] + (column as f32 + place[0]) / zoom as f32,
                    screen_origin[1] + (row as f32 + place[1]) / zoom as f32,
                ];
                let ray = lens.ray(screen);
                let open_sea = scene.open_sea_on(&ray);
                let is_before_sea = |passage: &Passage| open_sea.is_none_or(|t| ray.within(passage).0 < t);
                let (mut light, mut alpha, water) = match ways {
                    Some(ways) => match ways.through(scene, screen) {
                        [] => ([0.0; 3], 0.0, None),
                        way => scene.trace_view(&ray, way.iter().copied().take_while(is_before_sea), *sun, hits, lights),
                    },
                    None => scene.trace_view(&ray, Way::of_view(scene, &ray, start).take_while(is_before_sea), *sun, hits, lights),
                };
                if let Some(sea) = scene.sea.filter(|_| alpha < 1.0) {
                    let behind = scene.sea_light(sea, &ray, open_sea, *sun, lights);
                    light = std::array::from_fn(|k| light[k] + behind[k] * (1.0 - alpha));
                    if water.is_none() {
                        sea_seen += 1.0 - alpha;
                    }
                    alpha = 1.0;
                }
                let shown = if alpha > 0.0 {
                    filmic(saturated(light.map(|c| c * scene.sky.exposure), scene.sky.saturation))
                } else {
                    [0.0; 3]
                };
                sum = add(sum, shown);
                coverage += alpha;
                sea_seen += water.unwrap_or(0.0);
                darkest = std::array::from_fn(|k| darkest[k].min(shown[k]));
                lightest = std::array::from_fn(|k| lightest[k].max(shown[k]));
            }
            if coverage > 0.0 {
                // Straight colour, for blending onto the background later.
                let color = sum.map(|c| linear_to_srgb(c / coverage));
                let alpha = (coverage / taken as f32 * 255.0).round() as u8;
                pixel.copy_from_slice(&[color[0], color[1], color[2], alpha]);
            }
            if let Some(sea) = seas.get_mut(i) {
                *sea = (sea_seen / taken as f32 * 255.0).round() as u8;
            }
        }
        (pixels, seas)
    };
    let drawn: Vec<(Vec<u8>, Vec<u8>)> =
        squares.par_iter().map_init(|| Workspace::new(scene), |space, &square| trace_square(space, square)).collect();

    let mut rgba = vec![0u8; width * height * 4];
    let mut sea = scene.sea.map(|_| Canvas { width, height, rgba: vec![255u8; width * height * 4] });
    for (&(left, top), (pixels, seas)) in squares.iter().zip(&drawn) {
        let wide = side.min(width - left);
        for (y, line) in pixels.chunks(wide * 4).enumerate() {
            rgba[((top + y) * width + left) * 4..][..line.len()].copy_from_slice(line);
        }
        if let Some(sea) = &mut sea {
            for (y, line) in seas.chunks(wide).enumerate() {
                let out = &mut sea.rgba[((top + y) * width + left) * 4..][..wide * 4];
                out.chunks_mut(4).zip(line).for_each(|(pixel, &seen)| pixel[..3].fill(seen));
            }
        }
    }
    Picture { image: Canvas { width, height, rgba }, sea }
}

/// A block on the way of a ray. Air is left out, except on the way out of water; deep water too.
#[derive(Debug, Clone, Copy)]
struct Passage {
    cell: [i32; 3],
    id: u16,
    /// The axis whose boundary the ray crosses to enter; `None` for the first block.
    entered_by: Option<usize>,
    /// The ray crossed air since the passage before.
    after_air: bool,
}

/// The blocks a ray goes through, in order.
struct Way<'s, 'a> {
    scene: &'s Scene<'a>,
    ray: &'s Ray,
    walk: Option<Walk>,
    after_air: bool,
    /// Below the water's surface: nothing to see in the blocks of water that follow.
    in_deep_water: bool,
}

impl<'s, 'a> Way<'s, 'a> {
    /// There is nothing on `ray` before `start`.
    fn of_view(scene: &'s Scene<'a>, ray: &'s Ray, start: f32) -> Way<'s, 'a> {
        let walk = scene.entering_walk(ray, start);
        Way { scene, ray, walk, after_air: true, in_deep_water: false }
    }
}

impl Iterator for Way<'_, '_> {
    type Item = Passage;

    fn next(&mut self) -> Option<Passage> {
        let walk = self.walk.as_mut()?;
        if self.in_deep_water {
            while let Around::Empty { corner, side } = self.scene.all_but_water.around(walk.cell) {
                walk.leave_cube(self.ray, corner, side);
            }
            self.in_deep_water = false;
            if !self.scene.occupancy.is_filled(walk.cell) {
                return Some(Passage { cell: walk.cell, id: AIR, entered_by: walk.entered_by, after_air: false });
            }
        }
        loop {
            match self.scene.occupancy.around(walk.cell) {
                Around::Outside => {
                    self.walk = None;
                    return None;
                }
                Around::Empty { corner, side } => {
                    walk.leave_cube(self.ray, corner, side);
                    self.after_air = true;
                }
                Around::Filled => break,
            }
        }
        let cell = walk.cell;
        let passage = Passage {
            cell,
            id: self.scene.volume.get(cell[0], cell[1], cell[2]),
            entered_by: walk.entered_by,
            after_air: self.after_air,
        };
        walk.step();
        self.after_air = false;
        let is_water = |id: u16| self.scene.materials[id as usize].is_water();
        self.in_deep_water = is_water(passage.id) && is_water(self.scene.volume.get(cell[0], cell[1] + 1, cell[2]));
        Some(passage)
    }
}

/// Seen from a corner, the edges of all the blocks fall on three families of parallel lines,
/// which cut the screen into triangles. All the rays through a triangle go through the same
/// blocks: their way is only looked for once.
struct SharedWays {
    /// By place in the cache: the triangle held there and its blocks, up to the first that
    /// hides all the rest.
    ways: Vec<([i32; 3], Vec<Passage>)>,
}

impl SharedWays {
    const CACHED: usize = 1024;

    fn through(&mut self, scene: &Scene, [x, y]: [f32; 2]) -> &[Passage] {
        // x − z and z − y in the turned world, whole numbers along two families of lines;
        // their sum, x − y, is whole along the third.
        let (a, b) = (x / 2.0, (y - x / 2.0) / 2.0);
        let (column, row) = (floor(a), floor(b));
        let half = (a - column as f32 + b - row as f32 >= 1.0) as i32;
        let triangle = [column, row, half];
        let (held, way) = &mut self.ways[cache_place(triangle, SharedWays::CACHED)];
        if *held != triangle {
            let middle = (1 + half) as f32 / 3.0;
            let (a, b) = (column as f32 + middle, row as f32 + middle);
            let ray = scene.view_ray([2.0 * a, 2.0 * b + a]);
            *held = triangle;
            way.clear();
            for passage in Way::of_view(scene, &ray, 0.0) {
                way.push(passage);
                if passage.entered_by.is_some() && scene.materials[passage.id as usize].hides_all() {
                    break;
                }
            }
        }
        way
    }
}

/// Rays sent ahead, one for a square of pixels, to find how far there is nothing to see: the
/// others start from there.
struct Scouts<'a> {
    map: &'a Occupancy,
    y_min: i32,
    /// Of the squares, in pixels.
    side: usize,
}

impl<'a> Scouts<'a> {
    /// `None` when the rays of neighbouring pixels are too far apart.
    fn new(map: &'a Occupancy, y_min: i32, lens: &Lens, zoom: usize) -> Option<Scouts<'a>> {
        // The map tells about the cubes around: the others must stay within one of their sides.
        let apart = (0..3).map(|k| lens.across[k].abs() + lens.down[k].abs()).fold(0.0, f32::max) / zoom as f32;
        let side = [16, 8, 4, 2].into_iter().find(|&side| apart * side as f32 / 2.0 < WIDENED as f32 * 0.95)?;
        Some(Scouts { map, y_min, side })
    }

    /// How far all the rays around `ray` are sure to meet nothing; `None` when they never do.
    fn empty_until(&self, ray: &Ray) -> Option<f32> {
        let cube = WIDENED as f32;
        let corner = [0.0, self.y_min as f32, 0.0];
        let origin = std::array::from_fn(|k| (ray.origin[k] - corner[k]) / cube + WIDENED_MARGIN as f32);
        // The same distances along it, in cubes.
        let ray = Ray::new(origin, ray.direction.map(|d| d / cube));
        let (start, axis) = enter_box(&ray, [0.0; 3], self.map.size().map(|size| size as f32))?;
        let mut walk = Walk::new(&ray, start + 1e-3, axis);
        loop {
            match self.map.around(walk.cell) {
                Around::Outside => return None,
                Around::Filled => return Some(walk.t - 0.01),
                Around::Empty { corner, side } => walk.leave_cube(&ray, corner, side),
            }
        }
    }
}

/// What a thread keeps from one ray to the next.
struct Workspace {
    /// `None` when the view does not come from a corner: each ray has its own way.
    ways: Option<SharedWays>,
    hits: Vec<Hit>,
    lights: Lights,
}

impl Workspace {
    fn new(scene: &Scene) -> Workspace {
        let is_corner = matches!(scene.camera, Camera::Corner(_));
        let ways = is_corner.then(|| SharedWays { ways: vec![(NOWHERE, Vec::new()); SharedWays::CACHED] });
        let (faces, sun_ways) = if scene.shares_light {
            (vec![FaceLight { cell: NOWHERE, direction: Direction::Up, grid: [[0.0; 3]; 9] }; Lights::CACHED], vec![(NOWHERE, SunWay::Mixed); Lights::CACHED])
        } else {
            (Vec::new(), Vec::new())
        };
        Workspace { ways, hits: Vec::new(), lights: Lights { in_pixel: Vec::new(), faces, sun_ways } }
    }
}

/// The cell of unused places in caches.
const NOWHERE: [i32; 3] = [i32::MIN; 3];

/// The place of `cell` in a cache of `size` (a power of two).
fn cache_place([x, y, z]: [i32; 3], size: usize) -> usize {
    let mixed = (x as u32).wrapping_mul(0x9E37_79B1) ^ (y as u32).wrapping_mul(0x85EB_CA77) ^ (z as u32).wrapping_mul(0xC2B2_AE3D);
    (mixed ^ (mixed >> 15)) as usize & (size - 1)
}

/// Light found already, to serve again.
struct Lights {
    /// On the faces met by the samples of the current pixel.
    in_pixel: Vec<Shade>,
    /// Caches by cell; empty when blocks are too small in the image to be worth it.
    faces: Vec<FaceLight>,
    sun_ways: Vec<([i32; 3], SunWay)>,
}

impl Lights {
    const CACHED: usize = 1024;
}

/// The light of the sky and lamps on the face of a full block, at its corners, the middles of
/// its sides and its centre: in between, it is blended.
#[derive(Clone)]
struct FaceLight {
    cell: [i32; 3],
    direction: Direction,
    grid: [[f32; 3]; 9],
}

/// What lies between a whole cell and the sun.
#[derive(Debug, Clone, Copy, PartialEq)]
enum SunWay {
    /// Nothing, but for water up to the top of that height.
    Clear { water_top: Option<i32> },
    /// A wall.
    Closed,
    /// It depends on the point of the cell.
    Mixed,
}

/// The light on a face within a pixel, shared by its samples.
struct Shade {
    cell: [i32; 3],
    face: u16,
    /// From the sky and the blocks that glow.
    steady: [f32; 3],
    /// Of the water's surface: see [`Scene::shores`].
    shores: u8,
    sun: SunShare,
}

/// The sun's light reaching a face within a pixel: once the first samples agree, the others
/// are taken to.
#[derive(Default)]
struct SunShare {
    taken: u32,
    first: [f32; 3],
    is_mixed: bool,
}

/// What a block is drawn as.
enum Body<'a> {
    Air,
    /// A cube of one colour, without textures.
    Plain([f32; 3]),
    Cube {
        faces: [FaceTexture; 6],
        /// Some pixels let light through (leaves, glass, ice).
        see_through: bool,
        /// Touching blocks of the same glass show no face between them.
        merges_with_same: bool,
        random_rotation: bool,
        /// For leaves: their faces with the holes filled, shown once the view went through a
        /// hole already, so that canopies keep some depth without turning to noise.
        filled_faces: Option<[FaceTexture; 6]>,
    },
    Quads(&'a [Quad]),
    /// With the plant growing in it, if any.
    Water(&'a [Quad]),
}

struct Material<'a> {
    body: Body<'a>,
    /// The faces of models turned towards the camera.
    seen_quads: Vec<Quad>,
    /// Linear, in the plains.
    tint: [f32; 3],
    tint_source: TintSource,
    emissive: bool,
    /// From 0 to 15.
    light: u8,
    /// Lit from both sides, like a leaf.
    plant: bool,
    /// How much of the sky the block hides, from 0 to 1.
    occlusion: f32,
}

impl<'a> Material<'a> {
    fn new(block: &Block, textures: Option<&'a Textures>) -> Material<'a> {
        let look = block.look.zip(textures).map(|(id, textures)| (textures.look(id), textures));
        let mut material = Material {
            body: Body::Plain(srgb_color_to_linear(block.color)),
            seen_quads: Vec::new(),
            tint: [1.0; 3],
            tint_source: TintSource::Fixed,
            emissive: false,
            light: 0,
            plant: false,
            occlusion: 1.0,
        };
        if let Some((look, _)) = look {
            material.tint = srgb_color_to_linear(look.tint);
            material.tint_source = look.tint_source;
            material.emissive = look.light > 0;
            material.light = look.light;
        }
        if block.kind == Kind::Water {
            let plant = look.map_or(&[][..], |(look, _)| match look.shape {
                Shape::Cross | Shape::Model => &look.quads[..],
                _ => &[],
            });
            material.body = Body::Water(plant);
            material.plant = true;
            material.occlusion = if plant.is_empty() { 0.0 } else { 0.1 };
            return material;
        }
        let Some((look, textures)) = look else {
            if block.kind == Kind::Invisible {
                material.body = Body::Air;
                material.occlusion = 0.0;
            }
            return material;
        };
        match look.shape {
            Shape::Cube | Shape::Cutout | Shape::Leaves => {
                let faces = look.sparse_faces.unwrap_or(look.faces);
                let see_through = faces.iter().any(|face| textures.texture(face.texture).is_translucent());
                let is_leaves = look.sparse_faces.is_some();
                material.occlusion = match (see_through, is_leaves) {
                    (false, _) => 1.0,
                    (true, true) => 0.8,
                    (true, false) => 0.3,
                };
                material.plant = is_leaves;
                material.body = Body::Cube {
                    faces,
                    see_through,
                    merges_with_same: see_through && !is_leaves,
                    random_rotation: look.random_rotation,
                    filled_faces: is_leaves.then_some(look.faces),
                };
            }
            Shape::Cross => {
                material.body = Body::Quads(&look.quads);
                material.plant = true;
                material.occlusion = 0.12;
            }
            Shape::Model => {
                material.body = Body::Quads(&look.quads);
                material.occlusion = 0.35;
            }
        }
        material
    }

    fn is_water(&self) -> bool {
        matches!(self.body, Body::Water(_))
    }

    /// Nothing shows behind, wherever the view enters it.
    fn hides_all(&self) -> bool {
        matches!(self.body, Body::Plain(_) | Body::Cube { see_through: false, .. })
    }
}

/// A point of a surface a ray met.
#[derive(Debug, Clone, Copy)]
struct Hit {
    t: f32,
    normal: [f32; 3],
    /// Linear colour.
    albedo: [f32; 3],
    alpha: f32,
    /// Tells apart the faces of a block.
    face: u16,
    /// For faces of full blocks: the face, and the point within the block.
    cube_face: Option<(Direction, [f32; 3])>,
}

struct Ray {
    origin: [f32; 3],
    direction: [f32; 3],
    /// 1 over each coordinate of the direction.
    inverse: [f32; 3],
}

/// The rays of all the points of the screen: they are parallel.
struct Lens {
    start: Ray,
    across: [f32; 3],
    down: [f32; 3],
}

impl Lens {
    fn ray(&self, [x, y]: [f32; 2]) -> Ray {
        let origin = std::array::from_fn(|k| self.start.origin[k] + self.across[k] * x + self.down[k] * y);
        Ray { origin, ..self.start }
    }
}

impl Ray {
    fn new(origin: [f32; 3], direction: [f32; 3]) -> Ray {
        Ray { origin, direction, inverse: direction.map(|d| 1.0 / d) }
    }

    fn at(&self, t: f32) -> [f32; 3] {
        std::array::from_fn(|k| self.origin[k] + self.direction[k] * t)
    }

    /// Where the ray enters and leaves the block of `passage`.
    fn within(&self, passage: &Passage) -> (f32, f32) {
        let crossing = |k: usize, leaving: bool| {
            let boundary = passage.cell[k] + (leaving == (self.direction[k] > 0.0)) as i32;
            (boundary as f32 - self.origin[k]) * self.inverse[k]
        };
        let leave = (0..3).filter(|&k| self.direction[k] != 0.0).map(|k| crossing(k, true)).fold(f32::INFINITY, f32::min);
        (passage.entered_by.map_or(0.0, |k| crossing(k, false)), leave)
    }

    /// Normal of the face the ray enters the block of `passage` through.
    fn entry_normal(&self, passage: &Passage) -> [f32; 3] {
        let mut normal = [0.0; 3];
        if let Some(k) = passage.entered_by {
            normal[k] = -self.direction[k].signum();
        }
        normal
    }
}

struct Scene<'a> {
    volume: &'a Volume,
    materials: Vec<Material<'a>>,
    /// Linear colours and alpha of each texture, as the zoom shows it: `texture_side` squared.
    texels: Vec<[f32; 4]>,
    texture_side: usize,
    /// Mean brightness of each texture, to read the ripples of the water's surface.
    texture_brightness: Vec<f32>,
    /// Nothing is blurred by the air at the second one, and it is most blurred at the first.
    haze_heights: (i32, i32),
    /// The cells that are not air.
    occupancy: Occupancy,
    /// For views from any side: see [`Scouts`].
    scout_map: Option<Occupancy>,
    sun_clearance: SunClearance,
    /// Where the rays that leave a cell for the sun pass, for each height above it: from and to
    /// which cell (included), along x then z.
    sun_spans: Vec<[[i32; 2]; 2]>,
    /// Blocks are large enough in the image for the light found at a point to serve others.
    shares_light: bool,
    /// The cells that are not water, or hold a plant as well.
    all_but_water: Occupancy,
    /// World coordinates of column `(0, 0)`.
    origin: (i32, i32),
    camera: Camera,
    sun: [f32; 3],
    sky_kernel: Vec<[f32; 3]>,
    /// The still water's, for the ripples of its surface.
    water_texture: Option<TextureId>,
    /// Fills the columns that hold nothing.
    sea: Option<Sea>,
    /// Of each column, by `z * width + x`.
    biomes: Vec<Biome>,
    /// Linear grass, foliage and water colours of each biome.
    biome_tints: Vec<[[f32; 3]; 3]>,
    sky: Sky,
    /// Light levels given by blocks, from 1 to 15, of the cells it reaches; empty by day.
    block_light: HashMap<[i32; 3], u8>,
}

impl<'a> Scene<'a> {
    fn new(
        volume: &'a Volume,
        textures: Option<&'a Textures>,
        origin: (i32, i32),
        zoom: usize,
        view: ViewFrom,
        biomes: Vec<Biome>,
        time: TimeOfDay,
    ) -> Scene<'a> {
        let sky = time.sky();
        let materials: Vec<Material> = volume.materials.iter().map(|block| Material::new(block, textures)).collect();
        let shrink = texture_shrink(zoom);
        let texture_side = if shrink <= 0.0 { TILE } else { BLENDED_SIDE };
        let shown: Vec<(Vec<[f32; 4]>, f32)> = (0..textures.map_or(0, Textures::texture_count))
            .into_par_iter()
            .filter_map(|id| Some(shown_texture(&textures?.texture(id as TextureId).rgba, shrink)))
            .collect();
        let texels = shown.iter().flat_map(|(texels, _)| texels).copied().collect();
        let texture_brightness = shown.iter().map(|(_, brightness)| *brightness).collect();
        let occupancy = volume.occupancy(|id| !matches!(materials[id as usize].body, Body::Air));
        let sun = normalize(view.vector_to_world(sky.sun_towards));
        let sun_spans = sun_spans(sun, volume.y_max - volume.y_min + 1);
        let all_but_water = volume.occupancy(|id| matches!(materials[id as usize].body, Body::Water([]))).inverted();
        let water_texture = volume.materials.iter().find_map(|block| {
            let look = textures?.look(block.look?);
            (block.kind == Kind::Water && look.shape == Shape::Cube).then_some(look.faces[Direction::Up as usize].texture)
        });
        let biome_tints = Biome::all()
            .map(|biome| {
                let (grass, foliage) = match textures {
                    Some(textures) => (textures.tints().grass(biome), textures.tints().foliage(biome)),
                    None => (crate::biome::PLAINS_GRASS, crate::biome::PLAINS_FOLIAGE),
                };
                [grass, foliage, biome.water()].map(srgb_color_to_linear)
            })
            .collect();
        let block_light = if sky.block_light > 0.0 { spread_block_light(volume, &materials) } else { HashMap::new() };
        let mut scene = Scene {
            sky,
            block_light,
            biomes,
            biome_tints,
            water_texture,
            sea: None,
            volume,
            materials,
            texels,
            texture_side,
            scout_map: None,
            haze_heights: (volume.y_min, volume.y_max),
            sun_spans,
            shares_light: zoom >= 3,
            texture_brightness,
            occupancy,
            all_but_water,
            sun_clearance: SunClearance::new(volume, sun),
            origin,
            camera: Camera::Corner(view),
            sun,
            sky_kernel: sky_kernel(),
        };
        scene.look_from(scene.camera);
        scene
    }

    /// Light from blocks at `point`, from 0 to 1, read in the air in front of the face
    /// (in the block itself for models and plants), smoothed between cells.
    fn block_light_at(&self, point: [f32; 3], normal: [f32; 3], cell: [i32; 3], cube_face: bool) -> f32 {
        if self.block_light.is_empty() {
            return 0.0;
        }
        let at = if cube_face { add(point, normal.map(|c| c * 0.5)) } else { point };
        let base = at.map(|c| floor(c - 0.5) as f32);
        let fraction: [f32; 3] = std::array::from_fn(|k| at[k] - 0.5 - base[k]);
        let (mut sum, mut weights) = (0.0, 0.0);
        for corner in 0..8 {
            let offset = [corner & 1, corner >> 1 & 1, corner >> 2 & 1];
            let neighbour: [i32; 3] = std::array::from_fn(|k| base[k] as i32 + offset[k]);
            if neighbour != cell && !passes_light(self.material_at(neighbour).1) {
                continue;
            }
            let weight: f32 = (0..3).map(|k| if offset[k] == 1 { fraction[k] } else { 1.0 - fraction[k] }).product();
            sum += weight * self.block_light.get(&neighbour).copied().unwrap_or(0) as f32;
            weights += weight;
        }
        if weights > 1e-4 { sum / weights / 15.0 } else { 0.0 }
    }

    /// The tint of `material` in the column of `cell`.
    fn tint(&self, material: &Material<'a>, cell: [i32; 3]) -> [f32; 3] {
        let slot = match material.tint_source {
            TintSource::Fixed => return material.tint,
            TintSource::Grass => 0,
            TintSource::Foliage => 1,
            TintSource::Water => 2,
        };
        self.biome_tints[self.biome_at(cell).index()][slot]
    }

    fn biome_at(&self, [x, _, z]: [i32; 3]) -> Biome {
        let (width, height) = (self.volume.width as i32, self.volume.height as i32);
        if (0..width).contains(&x) && (0..height).contains(&z) {
            self.biomes.get((z * width + x) as usize).copied().unwrap_or_default()
        } else {
            Biome::default()
        }
    }

    fn material_at(&self, cell: [i32; 3]) -> (u16, &Material<'a>) {
        let id = self.volume.get(cell[0], cell[1], cell[2]);
        (id, &self.materials[id as usize])
    }

    fn texel(&self, texture: TextureId, [u, v]: [f32; 2]) -> [f32; 4] {
        if self.texels.is_empty() {
            return [1.0; 4];
        }
        let side = self.texture_side;
        // Sides are powers of two.
        let [s, t] = [u, v].map(|c| floor(c * side as f32) as usize & (side - 1));
        self.texels[(texture as usize * side + t) * side + s]
    }

    /// A direction towards a point of the sun's disc, in part `cell` of a `side × side` grid.
    fn sun_ray(&self, cell: [usize; 2], side: usize) -> [f32; 3] {
        let (tangent, bitangent) = basis(self.sun);
        let [a, b] = cell.map(|c| ((c as f32 + 0.5) / side as f32 * 2.0 - 1.0) * SUN_SPREAD);
        normalize(std::array::from_fn(|k| self.sun[k] + tangent[k] * a + bitangent[k] * b))
    }

    fn look_from(&mut self, camera: Camera) {
        self.camera = camera;
        let towards = self.view_ray([0.0; 2]).direction;
        for material in &mut self.materials {
            if let Body::Quads(quads) | Body::Water(quads) = material.body {
                material.seen_quads = quads.iter().filter(|quad| dot(towards, quad.normal) <= -1e-5).copied().collect();
            }
        }
    }

    /// The ray through point `screen` of the screen (in blocks).
    fn view_ray(&self, screen: [f32; 2]) -> Ray {
        let above = (self.volume.y_max + 2) as f32;
        self.camera.ray(screen, above, (self.volume.width as f32, self.volume.height as f32))
    }

    fn lens(&self) -> Lens {
        // Two points far apart, for precise steps.
        const FAR: f32 = 1024.0;
        let [start, right, down] = [[0.0, 0.0], [FAR, 0.0], [0.0, FAR]].map(|screen| self.view_ray(screen));
        let step = |end: Ray| std::array::from_fn(|k| (end.origin[k] - start.origin[k]) / FAR);
        Lens { across: step(right), down: step(down), start }
    }

    /// Light reaching the eye along `ray`, which goes through the blocks of `way`, and how much
    /// of it comes from the scene rather than the background. Then, if the ray meets water, how much
    /// is seen there of the sea: nothing when that water is not at its level.
    fn trace_view(
        &self,
        ray: &Ray,
        way: impl Iterator<Item = Passage>,
        sun: [f32; 3],
        hits: &mut Vec<Hit>,
        lights: &mut Lights,
    ) -> ([f32; 3], f32, Option<f32>) {
        let mut light = [0.0f32; 3];
        let mut through = [1.0f32; 3];
        let mut sea_seen: Option<f32> = None;
        let mut haze_height: Option<f32> = None;
        // Where the ray went underwater, while it is.
        let mut underwater_since: Option<f32> = None;
        let mut water_path = 0.0;
        let mut previous = AIR;
        let mut leaf_holes = 0;

        let go_underwater_to = |t: f32, since: &mut Option<f32>, light: &mut [f32; 3], through: &mut [f32; 3], path: &mut f32| {
            if let Some(start) = *since {
                let length = (t - start).max(0.0);
                let kept = WATER_ABSORPTION.map(|a| exp_below_zero(-a * length));
                for k in 0..3 {
                    light[k] += through[k] * (1.0 - kept[k]) * WATER_DEPTHS[k];
                    through[k] *= kept[k];
                }
                *path += length;
                *since = Some(t);
            }
        };

        for passage in way {
            if max3(through) < 0.01 {
                break;
            }
            let Passage { cell, id, after_air, .. } = passage;
            if after_air {
                previous = AIR;
                underwater_since = None;
            }
            let material = &self.materials[id as usize];
            let (t_in, t_out) = ray.within(&passage);
            hits.clear();

            match material.body {
                // The way out of water.
                Body::Air => {
                    go_underwater_to(t_in, &mut underwater_since, &mut light, &mut through, &mut water_path);
                    if !self.occupancy.holds(cell) {
                        break;
                    }
                    underwater_since = None;
                }
                Body::Water(_) => {
                    let above_is_water = self.material_at([cell[0], cell[1] + 1, cell[2]]).1.is_water();
                    let level = cell[1] as f32 + if above_is_water { 1.0 } else { WATER_LEVEL };
                    let t_level = (level - ray.origin[1]) / ray.direction[1];
                    let t_wet = t_in.max(t_level);
                    if underwater_since.is_none() && t_wet < t_out {
                        let is_sea = self.sea.is_some_and(|sea| sea.level == cell[1]);
                        sea_seen.get_or_insert(if is_sea { (through[0] + through[1] + through[2]) / 3.0 } else { 0.0 });
                        let normal = if t_level > t_in { [0.0, 1.0, 0.0] } else { ray.entry_normal(&passage) };
                        let point = ray.at(t_wet);
                        let tint = self.biome_tints[self.biome_at(cell).index()][2];
                        let (sent, kept) = self.water_surface(point, normal, cell, tint, sun, lights);
                        for k in 0..3 {
                            light[k] += through[k] * sent[k];
                            through[k] *= kept[k];
                        }
                        haze_height.get_or_insert(point[1]);
                        underwater_since = Some(t_wet);
                    }
                    self.quad_hits(&material.seen_quads, cell, ray, (t_wet.min(t_out), t_out), material, hits);
                }
                _ => {
                    let leaves_solid = leaf_holes >= LEAF_HOLES_SEEN_THROUGH;
                    self.surface_hits(ray, &passage, (t_in, t_out), (previous, leaves_solid), hits);
                    if hits.is_empty() && matches!(material.body, Body::Cube { filled_faces: Some(_), .. }) {
                        leaf_holes += 1;
                    }
                }
            }

            for hit in hits.iter() {
                go_underwater_to(hit.t, &mut underwater_since, &mut light, &mut through, &mut water_path);
                let point = ray.at(hit.t);
                let foliage_shade = LIGHT_PAST_LEAF_HOLE.powi(leaf_holes as i32);
                let lit = self.light(point, hit, cell, material, sun, lights).map(|c| c * foliage_shade);
                for k in 0..3 {
                    light[k] += through[k] * hit.alpha * lit[k];
                    through[k] *= 1.0 - hit.alpha;
                }
                if hit.alpha > 0.5 {
                    haze_height.get_or_insert(point[1]);
                }
                if max3(through) < 0.01 {
                    break;
                }
            }
            if underwater_since.is_some() {
                go_underwater_to(t_out, &mut underwater_since, &mut light, &mut through, &mut water_path);
                if water_path > MAX_WATER_PATH {
                    through = [0.0; 3];
                }
            }
            previous = id;
        }
        if underwater_since.is_some() {
            // Past the world, the sea goes on as deep as inside.
            let dimmed = if self.sea.is_some() { 1.0 } else { self.sky.ambient };
            for k in 0..3 {
                light[k] += through[k] * WATER_DEPTHS[k] * dimmed;
            }
            through = [0.0; 3];
        }
        let alpha = 1.0 - (through[0] + through[1] + through[2]) / 3.0;
        if let Some(height) = haze_height {
            light = self.hazed(light, alpha, height);
        }
        (light, alpha, sea_seen)
    }

    /// `light` from a point at `height`, once through the air.
    fn hazed(&self, light: [f32; 3], alpha: f32, height: f32) -> [f32; 3] {
        let (lowest, highest) = self.haze_heights;
        let depth = ((highest as f32 - height) / (highest - lowest + 1) as f32).clamp(0.0, 1.0);
        let haze = HAZE_STRENGTH * depth * depth.sqrt();
        std::array::from_fn(|k| light[k] * (1.0 - haze) + self.sky.haze[k] * haze * alpha)
    }

    /// Where `ray` meets the sea around the world, unless a column of the world is there.
    fn open_sea_on(&self, ray: &Ray) -> Option<f32> {
        let t = (self.sea?.level as f32 + WATER_LEVEL - ray.origin[1]) / ray.direction[1];
        let [x, _, z] = ray.at(t).map(floor);
        self.volume.top(x, z).is_none().then_some(t)
    }

    /// The light of `sea`, met at `open` or behind all that the ray went through.
    fn sea_light(&self, sea: Sea, ray: &Ray, open: Option<f32>, sun: [f32; 3], lights: &mut Lights) -> [f32; 3] {
        let light = match open {
            Some(t) => {
                let point = ray.at(t);
                let cell = [floor(point[0]), sea.level, floor(point[2])];
                let tint = self.biome_tints[sea.biome.index()][2];
                let (sent, kept) = self.water_surface(point, [0.0, 1.0, 0.0], cell, tint, sun, lights);
                std::array::from_fn(|k| sent[k] + kept[k] * WATER_DEPTHS[k])
            }
            None => WATER_DEPTHS,
        };
        self.hazed(light, 1.0, sea.level as f32 + WATER_LEVEL)
    }

    /// Faces of the block in `cell` the ray meets between `t_in` and `t_out`, nearest first.
    fn surface_hits(
        &self,
        ray: &Ray,
        passage: &Passage,
        (t_in, t_out): (f32, f32),
        (previous, leaves_solid): (u16, bool),
        hits: &mut Vec<Hit>,
    ) {
        let &Passage { cell, id, entered_by, .. } = passage;
        let material = &self.materials[id as usize];
        match material.body {
            Body::Air | Body::Water(_) => {}
            Body::Plain(color) => {
                if entered_by.is_some() {
                    let normal = ray.entry_normal(passage);
                    let direction = direction_of(normal);
                    let cube_face = Some((direction, local_point(ray.at(t_in), cell)));
                    hits.push(Hit { t: t_in, normal, albedo: color, alpha: 1.0, face: direction as u16, cube_face });
                }
            }
            Body::Cube { faces, see_through, merges_with_same, random_rotation, filled_faces } => {
                if entered_by.is_none() || (merges_with_same && previous == id) {
                    return;
                }
                let (faces, see_through) = match filled_faces {
                    Some(filled) if leaves_solid => (filled, false),
                    _ => (faces, see_through),
                };
                let normal = ray.entry_normal(passage);
                let direction = direction_of(normal);
                let local = local_point(ray.at(t_in), cell);
                let mut uv = face_uv(direction, local);
                if random_rotation && direction == Direction::Up {
                    let world = [cell[0] + self.origin.0, cell[1], cell[2] + self.origin.1];
                    uv = (0..random_turns(world)).fold(uv, |[u, v], _| [1.0 - v, u]);
                }
                let face = faces[direction as usize];
                let texel = self.texel(face.texture, uv);
                let alpha = if see_through { texel[3] } else { 1.0 };
                if alpha < 0.02 {
                    return;
                }
                let albedo = tinted(texel, face.tinted, self.tint(material, cell));
                hits.push(Hit { t: t_in, normal, albedo, alpha, face: direction as u16, cube_face: Some((direction, local)) });
            }
            Body::Quads(_) => self.quad_hits(&material.seen_quads, cell, ray, (t_in, t_out), material, hits),
        }
    }

    fn quad_hits(&self, quads: &[Quad], cell: [i32; 3], ray: &Ray, (t_in, t_out): (f32, f32), material: &Material<'a>, hits: &mut Vec<Hit>) {
        let first = hits.len();
        for (index, quad) in quads.iter().enumerate() {
            let facing = dot(ray.direction, quad.normal);
            if facing > -1e-5 {
                continue;
            }
            let Some((t, texel)) = self.cross_quad(quad, cell, ray, facing) else { continue };
            if t < t_in - 1e-4 || t > t_out + 1e-4 || texel[3] < 0.02 {
                continue;
            }
            let albedo = tinted(texel, quad.tinted, self.tint(material, cell));
            hits.push(Hit { t, normal: quad.normal, albedo, alpha: texel[3], face: FIRST_QUAD + index as u16, cube_face: None });
        }
        hits[first..].sort_by(|a, b| a.t.total_cmp(&b.t));
    }

    /// Where the ray crosses the quad's plane, if inside the quad, and the texture there.
    fn cross_quad(&self, quad: &Quad, cell: [i32; 3], ray: &Ray, facing: f32) -> Option<(f32, [f32; 4])> {
        let corner: [f32; 3] = std::array::from_fn(|k| cell[k] as f32 + quad.corner[k]);
        let t = dot(sub(corner, ray.origin), quad.normal) / facing;
        let relative = sub(ray.at(t), corner);
        let a = dot(relative, quad.u) / dot(quad.u, quad.u).max(1e-9);
        let b = dot(relative, quad.v) / dot(quad.v, quad.v).max(1e-9);
        if !(0.0..=1.0).contains(&a) || !(0.0..=1.0).contains(&b) {
            return None;
        }
        Some((t, self.texel(quad.texture, quad.uv_at(a.min(0.9999), b.min(0.9999)))))
    }

    /// Light leaving `point` towards the eye.
    fn light(
        &self,
        point: [f32; 3],
        hit: &Hit,
        cell: [i32; 3],
        material: &Material<'a>,
        sun: [f32; 3],
        lights: &mut Lights,
    ) -> [f32; 3] {
        let normal = hit.normal;
        let Lights { in_pixel, faces, sun_ways } = lights;
        let shade = shade_of(in_pixel, cell, hit.face, || {
            let steady = match hit.cube_face {
                Some((direction, local)) if self.shares_light => self.light_on_face(faces, cell, direction, local),
                _ => self.steady_light(point, normal, hit.cube_face, cell),
            };
            (steady, 0)
        });
        let facing_sun = dot(normal, sun);
        let sunlit = if material.plant {
            // Thin leaves let light through: lit from both sides, a little less from behind.
            if facing_sun > 0.0 { 0.35 + 0.65 * facing_sun } else { 0.35 - 0.2 * facing_sun }
        } else {
            facing_sun.max(0.0)
        };
        let mut light = shade.steady;
        if sunlit > 0.0 {
            let lift = if material.plant { 0.02 } else { 1e-3 };
            let start: [f32; 3] = std::array::from_fn(|k| point[k] + normal[k] * lift + sun[k] * 1e-3);
            let reaching = shade.sun.sample(|| self.sun_seen(start, sun, sun_ways));
            light = std::array::from_fn(|k| light[k] + self.sky.sun[k] * reaching[k] * sunlit);
        }
        if material.emissive {
            light = light.map(|c| c * 0.35 + EMITTED_LIGHT);
        }
        std::array::from_fn(|k| hit.albedo[k] * light[k])
    }

    /// Light on a face from the sky, its surroundings and the blocks that glow.
    fn steady_light(
        &self,
        point: [f32; 3],
        normal: [f32; 3],
        cube_face: Option<(Direction, [f32; 3])>,
        cell: [i32; 3],
    ) -> [f32; 3] {
        let corners = cube_face.map_or(1.0, |(direction, local)| self.corner_shade(cell, direction, local));
        let sky = self.sky_seen(point, normal) * corners;
        let upward = normal[1].clamp(-1.0, 1.0);
        let sky_share = 0.72 + 0.28 * upward;
        let bounced_share = 0.3 + (1.0 - upward) * 0.35;
        let lamps = self.block_light_at(point, normal, cell, cube_face.is_some());
        let strength = self.sky.block_light * lamps * lamps;
        std::array::from_fn(|k| {
            (self.sky.sky[k] * sky_share + self.sky.bounced[k] * bounced_share) * sky + BLOCK_LIGHT[k] * strength
        })
    }

    /// The same at `local` on the face of a full block, blended from the points of its grid.
    fn light_on_face(&self, faces: &mut [FaceLight], cell: [i32; 3], direction: Direction, local: [f32; 3]) -> [f32; 3] {
        let normal = direction.vector();
        let axis = normal.iter().position(|&c| c != 0).unwrap_or(1);
        let (u_axis, v_axis) = ((axis + 1) % 3, (axis + 2) % 3);
        let place = cache_place([cell[0], cell[1], cell[2] * 8 + direction as i32], faces.len());
        let face = &mut faces[place];
        if face.cell != cell || face.direction != direction {
            let grid = std::array::from_fn(|i| {
                let mut local = [0.0; 3];
                local[axis] = normal[axis].max(0) as f32;
                (local[u_axis], local[v_axis]) = ((i % 3) as f32 / 2.0, (i / 3) as f32 / 2.0);
                let point = std::array::from_fn(|k| cell[k] as f32 + local[k]);
                self.steady_light(point, normal.map(|c| c as f32), Some((direction, local)), cell)
            });
            *face = FaceLight { cell, direction, grid };
        }
        let [u, v] = [local[u_axis] * 2.0, local[v_axis] * 2.0];
        let [i, j] = [(u >= 1.0) as usize, (v >= 1.0) as usize];
        let (a, b) = (u - i as f32, v - j as f32);
        let grid = &face.grid[j * 3 + i..];
        std::array::from_fn(|k| {
            (grid[0][k] * (1.0 - a) + grid[1][k] * a) * (1.0 - b) + (grid[3][k] * (1.0 - a) + grid[4][k] * a) * b
        })
    }

    /// What [`Scene::sun_reaching`] finds, without following the ray when its whole cell sees
    /// the sun, or none of it.
    fn sun_seen(&self, start: [f32; 3], sun: [f32; 3], sun_ways: &mut [([i32; 3], SunWay)]) -> [f32; 3] {
        match self.sun_way(start.map(floor), sun_ways) {
            SunWay::Clear { water_top: None } => [1.0; 3],
            SunWay::Clear { water_top: Some(top) } => water_light(((top + 1) as f32 - start[1]) / sun[1]),
            SunWay::Closed => [0.0; 3],
            SunWay::Mixed => self.sun_reaching(start, sun),
        }
    }

    fn sun_way(&self, cell: [i32; 3], sun_ways: &mut [([i32; 3], SunWay)]) -> SunWay {
        if sun_ways.is_empty() {
            return SunWay::Mixed;
        }
        let place = cache_place(cell, sun_ways.len());
        if sun_ways[place].0 != cell {
            sun_ways[place] = (cell, self.find_sun_way(cell));
        }
        sun_ways[place].1
    }

    /// The walk of a ray from `start`, or from where it enters the volume when that is further.
    fn entering_walk(&self, ray: &Ray, start: f32) -> Option<Walk> {
        let volume = self.volume;
        let first = [0, volume.y_min, 0];
        let past = [volume.width as i32, volume.y_max + 1, volume.height as i32];
        enter_box(ray, first.map(|c| c as f32), past.map(|c| c as f32)).map(|(t, axis)| {
            if start > t { Walk::new(ray, start, None) } else { Walk::new(ray, t + 1e-4, axis).kept_between(ray, first, past) }
        })
    }

    fn find_sun_way(&self, [x, y, z]: [i32; 3]) -> SunWay {
        let mut is_mixed = false;
        let mut water_top = None;
        for (rise, [along_x, along_z]) in self.sun_spans.iter().enumerate() {
            let height = y + rise as i32;
            if height > self.volume.y_max {
                break;
            }
            let (mut all_above, mut all_hidden, mut water, mut count) = (true, rise > 0, 0, 0);
            for dz in along_z[0]..=along_z[1] {
                for dx in along_x[0]..=along_x[1] {
                    let cell = [x + dx, height, z + dz];
                    count += 1;
                    all_above &= self.sun_clearance.is_above(cell);
                    if !self.occupancy.is_filled(cell) {
                        all_hidden = false;
                    } else if !self.all_but_water.is_filled(cell) {
                        all_hidden = false;
                        water += 1;
                    } else {
                        is_mixed = true;
                        all_hidden &= self.material_at(cell).1.hides_all();
                    }
                }
            }
            if all_hidden {
                return SunWay::Closed;
            }
            if all_above {
                break;
            }
            if water > 0 {
                // Water is crossed up to one height, the same for all the rays.
                let goes_on = rise == 0 || water_top == Some(height - 1);
                is_mixed |= water < count || !goes_on;
                water_top = Some(height);
            }
            if is_mixed && rise >= WALLS_SEARCHED {
                break;
            }
        }
        if is_mixed { SunWay::Mixed } else { SunWay::Clear { water_top } }
    }

    /// Share of the sun's light reaching `start`, per colour.
    fn sun_reaching(&self, start: [f32; 3], sun: [f32; 3]) -> [f32; 3] {
        let ray = Ray::new(start, sun);
        let mut walk = Walk::new(&ray, 0.0, None);
        if matches!(self.occupancy.around(walk.cell), Around::Outside) {
            // Beside the volume, the sun may still be on its other side.
            match self.entering_walk(&ray, 0.0) {
                Some(entering) => walk = entering,
                None => return [1.0; 3],
            }
        }
        let mut through = [1.0f32; 3];
        let mut water_path = 0.0;
        let mut previous = AIR;
        loop {
            let cell = walk.cell;
            match self.occupancy.around(cell) {
                _ if self.sun_clearance.is_above(cell) => break,
                Around::Outside => break,
                Around::Empty { corner, side } => {
                    walk.leave_cube(&ray, corner, side);
                    previous = AIR;
                    continue;
                }
                Around::Filled => {}
            }
            let (t_in, t_out) = (walk.t, walk.exit());
            let (id, material) = self.material_at(cell);
            match material.body {
                Body::Air => {}
                Body::Plain(_) => {
                    if walk.entered_by.is_some() {
                        return [0.0; 3];
                    }
                }
                Body::Cube { faces, see_through, merges_with_same, .. } => {
                    if walk.entered_by.is_some() && !(merges_with_same && previous == id) {
                        if !see_through {
                            return [0.0; 3];
                        }
                        let direction = direction_of(entry_normal(&walk));
                        let uv = face_uv(direction, local_point(ray.at(t_in), cell));
                        let alpha = self.texel(faces[direction as usize].texture, uv)[3];
                        through = through.map(|c| c * (1.0 - alpha));
                    }
                }
                Body::Quads(quads) => {
                    for quad in quads {
                        let facing = dot(sun, quad.normal);
                        if facing.abs() < 1e-5 {
                            continue;
                        }
                        if let Some((t, texel)) = self.cross_quad(quad, cell, &ray, facing)
                            && t > 1e-3
                            && t >= t_in - 1e-4
                            && t <= t_out + 1e-4
                        {
                            through = through.map(|c| c * (1.0 - texel[3]));
                        }
                    }
                }
                Body::Water(_) => {
                    if let Around::Empty { corner, side } = self.all_but_water.around(cell) {
                        walk.leave_cube(&ray, corner, side);
                    } else {
                        walk.step();
                    }
                    water_path += walk.t - t_in;
                    previous = id;
                    continue;
                }
            }
            if max3(through) < 0.01 {
                return [0.0; 3];
            }
            previous = id;
            walk.step();
        }
        if water_path > 0.0 {
            let kept = water_light(water_path);
            through = std::array::from_fn(|k| through[k] * kept[k]);
        }
        through
    }

    /// Share of the sky seen from `point`: how many of the blocks around, on the side the
    /// surface faces, are empty.
    fn sky_seen(&self, point: [f32; 3], normal: [f32; 3]) -> f32 {
        let (tangent, bitangent) = basis(normal);
        let centre: [f32; 3] = std::array::from_fn(|k| point[k] + normal[k] * 0.5);
        let mut hidden = 0.0;
        for offset in &self.sky_kernel {
            let sample: [f32; 3] = std::array::from_fn(|k| {
                centre[k] + tangent[k] * offset[0] + normal[k] * offset[1] + bitangent[k] * offset[2]
            });
            hidden += self.occlusion_near(sample);
        }
        (1.0 - hidden / self.sky_kernel.len() as f32).clamp(0.0, 1.0)
    }

    /// The blocks' occlusion, blended between block centres.
    fn occlusion_near(&self, point: [f32; 3]) -> f32 {
        let shifted = point.map(|c| c - 0.5);
        let base = shifted.map(floor);
        let f: [f32; 3] = std::array::from_fn(|k| shifted[k] - base[k] as f32);
        let mut sum = 0.0;
        for corner in 0..8 {
            let offset = [corner & 1, (corner >> 1) & 1, (corner >> 2) & 1];
            let weight: f32 = (0..3).map(|k| if offset[k] == 1 { f[k] } else { 1.0 - f[k] }).product();
            let cell = std::array::from_fn(|k| base[k] + offset[k]);
            if weight > 0.0 && self.occupancy.is_filled(cell) {
                sum += weight * self.material_at(cell).1.occlusion;
            }
        }
        sum
    }

    /// Corners of a face darken where blocks meet, as in the game: for each corner, the three
    /// blocks touching it in front of the face; blended across the face.
    fn corner_shade(&self, cell: [i32; 3], direction: Direction, local: [f32; 3]) -> f32 {
        let normal = direction.vector();
        let axis = normal.iter().position(|&c| c != 0).unwrap_or(1);
        let (u_axis, v_axis) = ((axis + 1) % 3, (axis + 2) % 3);
        let front: [i32; 3] = std::array::from_fn(|k| cell[k] + normal[k]);
        let blocks = |du: i32, dv: i32| {
            let mut p = front;
            p[u_axis] += du;
            p[v_axis] += dv;
            (self.material_at(p).1.occlusion >= 0.75) as u8
        };
        let corner = |du: i32, dv: i32| {
            let (side_u, side_v, diagonal) = (blocks(du, 0), blocks(0, dv), blocks(du, dv));
            if side_u == 1 && side_v == 1 { 0.0 } else { (3 - side_u - side_v - diagonal) as f32 }
        };
        let (a, b) = (local[u_axis].clamp(0.0, 1.0), local[v_axis].clamp(0.0, 1.0));
        let low = corner(-1, -1) * (1.0 - a) + corner(1, -1) * a;
        let high = corner(-1, 1) * (1.0 - a) + corner(1, 1) * a;
        let openness = (low * (1.0 - b) + high * b) / 3.0;
        0.5 + 0.5 * openness
    }

    /// Light the water's surface sends towards the eye at `point`, and the share of the light
    /// from below that goes through it. As in the game, the surface is a film of the water's
    /// texture, tinted blue and partly opaque; it also reflects the sky.
    fn water_surface(
        &self,
        point: [f32; 3],
        normal: [f32; 3],
        cell: [i32; 3],
        tint: [f32; 3],
        sun: [f32; 3],
        lights: &mut Lights,
    ) -> ([f32; 3], [f32; 3]) {
        let local = local_point(point, cell);
        let (film, ripple) = match self.water_texture {
            Some(texture) => {
                let texel = self.texel(texture, face_uv(direction_of(normal), local));
                let ripple = brightness([texel[0], texel[1], texel[2]]) / self.texture_brightness[texture as usize] - 1.0;
                (tinted(texel, true, tint), ripple)
            }
            None => (tint.map(|c| c * 0.6), 0.0),
        };
        let face = WATER_FACES + direction_of(normal) as u16;
        let known = shade_of(&mut lights.in_pixel, cell, face, || ([0.0; 3], self.shores(cell)));
        let sunlit = known.sun.sample(|| {
            let start = add(point, normal.map(|c| c * 0.01));
            if normal[1] < 0.5 {
                return self.sun_seen(start, sun, &mut lights.sun_ways);
            }
            // Out of the block of water, which its surface does not fill.
            let out = ((cell[1] + 1) as f32 - start[1]).max(0.0) / sun[1];
            let above: [f32; 3] = std::array::from_fn(|k| start[k] + sun[k] * (out + 1e-3));
            let above = above.map(floor);
            if above != [cell[0], cell[1] + 1, cell[2]] {
                // The bank may hide the sun on the way.
                return self.sun_reaching(start, sun);
            }
            match self.sun_way(above, &mut lights.sun_ways) {
                SunWay::Clear { water_top: None } => water_light(out),
                SunWay::Closed => [0.0; 3],
                _ => self.sun_reaching(start, sun),
            }
        });
        let foam = shore_foam(known.shores, local);
        let shade = (sunlit[0] + sunlit[1] + sunlit[2]) / 3.0;
        let film_light: [f32; 3] =
            std::array::from_fn(|k| film[k] * (self.sky.sun[k] * self.sun[1].max(0.0) * sunlit[k] + self.sky.sky[k]));
        let reflected: [f32; 3] =
            std::array::from_fn(|k| self.sky.reflected[k] * (0.8 + 0.2 * shade) * (1.0 + 0.5 * ripple));
        let mut reflectance = (WATER_REFLECTANCE * (1.0 + 0.8 * ripple)).clamp(0.03, 0.3);
        if normal[1] < 0.5 {
            reflectance *= 0.5;
        }
        let mut sent: [f32; 3] = std::array::from_fn(|k| {
            reflected[k] * reflectance + film_light[k] * WATER_FILM * (1.0 - reflectance)
        });
        let mut kept = (1.0 - reflectance) * (1.0 - WATER_FILM);

        if foam > 0.0 {
            let foam_light: [f32; 3] = std::array::from_fn(|k| (self.sky.sun[k] * 0.6 * shade + self.sky.sky[k]) * 0.8);
            sent = std::array::from_fn(|k| sent[k] * (1.0 - foam) + foam_light[k] * foam);
            kept *= 1.0 - foam;
        }
        (sent, [kept; 3])
    }

    /// Which of the blocks around the water in `cell`, at its level, are solid: a bit each, in
    /// the order of [`SHORES`].
    fn shores(&self, [x, y, z]: [i32; 3]) -> u8 {
        SHORES.iter().enumerate().fold(0, |shores, (i, &(dx, dz))| {
            let neighbour = self.material_at([x + dx, y, z + dz]).1;
            let is_solid = neighbour.occlusion >= 0.75 && !neighbour.is_water();
            shores | (is_solid as u8) << i
        })
    }
}

const SHORES: [(i32, i32); 8] = [(-1, -1), (0, -1), (1, -1), (-1, 0), (1, 0), (-1, 1), (0, 1), (1, 1)];

/// Foam fades in near solid blocks at the water's level.
fn shore_foam(shores: u8, local: [f32; 3]) -> f32 {
    if shores == 0 {
        return 0.0;
    }
    let gap = |d: i32, c: f32| match d {
        -1 => c,
        1 => 1.0 - c,
        _ => 0.0,
    };
    let solid = SHORES.iter().enumerate().filter(|(i, _)| shores >> i & 1 == 1);
    let closest = solid.map(|(_, &(dx, dz))| {
        let (x, z) = (gap(dx, local[0]), gap(dz, local[2]));
        (x * x + z * z).sqrt()
    }).fold(f32::INFINITY, f32::min);
    let foam = (1.0 - closest / FOAM_WIDTH).clamp(0.0, 1.0);
    foam * foam * 0.85
}

/// Share of the light left after `length` blocks of water, per colour.
fn water_light(length: f32) -> [f32; 3] {
    if length > MAX_WATER_PATH { [0.0; 3] } else { WATER_ABSORPTION.map(|a| exp_below_zero(-a * length)) }
}

/// See [`Scene::sun_spans`].
fn sun_spans(sun: [f32; 3], height: i32) -> Vec<[[i32; 2]; 2]> {
    // The edges of the sun are a little further in its corners.
    let spread = SUN_SPREAD * 1.5;
    let span = |rise: i32, k: usize| {
        // They leave from anywhere in the cell: they are at that height once 1 block lower to
        // 1 block higher.
        let distances = [(rise - 1).max(0) as f32, (rise + 1) as f32];
        let ends = [-spread, spread].into_iter().flat_map(|along| {
            [-spread, spread].into_iter().flat_map(move |up| {
                let slope = (sun[k] + along) / (sun[1] + up).max(0.05);
                distances.map(|distance| slope * distance)
            })
        });
        let (first, last) = ends.fold((f32::MAX, f32::MIN), |(first, last), end| (first.min(end), last.max(end)));
        [floor(first), -floor(-(1.0 + last)) - 1]
    };
    (0..height).map(|rise| [span(rise, 0), span(rise, 2)]).collect()
}

/// How high the sun's rays are sure to meet nothing more, by squares of columns.
struct SunClearance {
    squares_wide: usize,
    heights: Vec<i32>,
}

impl SunClearance {
    const SIDE: i32 = 8;
    /// Sideways, for the rays that go towards the sun's edge.
    const MARGIN: f32 = 6.0;

    fn new(volume: &Volume, sun: [f32; 3]) -> SunClearance {
        let side = SunClearance::SIDE;
        let (wide, deep) = ((volume.width as i32).div_euclid(side) + 1, (volume.height as i32).div_euclid(side) + 1);
        let square = |index: usize| (index as i32 % wide, index as i32 / wide);
        let columns = |start: i32, end: usize| start * side..((start + 1) * side).min(end as i32);
        let tops: Vec<i32> = (0..(wide * deep) as usize)
            .into_par_iter()
            .map(|index| {
                let (x, z) = square(index);
                let rows = columns(z, volume.height);
                rows.flat_map(|z| columns(x, volume.width).filter_map(move |x| volume.top(x, z))).max().unwrap_or(i32::MIN)
            })
            .collect();
        let along_ground = (sun[0] * sun[0] + sun[2] * sun[2]).sqrt().max(1e-3);
        // Rays towards the sun's edge rise a little less.
        let rise = (sun[1] / along_ground - 2.0 * SUN_SPREAD).max(0.05) * side as f32;
        let ahead = [sun[0], sun[2]].map(|c| c / along_ground * side as f32);
        let heights = (0..tops.len())
            .into_par_iter()
            .map(|index| {
                let (x, z) = square(index);
                let mut height = tops[index];
                let mut step = 0;
                // Further, the rays are above everything.
                while volume.y_max as f32 - step as f32 * rise > height as f32 {
                    // The squares met between that step and the next, from anywhere in the first.
                    let met = |start: i32, ahead: f32, count: i32| {
                        let (a, b) = (ahead * step as f32, ahead * (step + 1) as f32);
                        let low = (start * side) as f32 + a.min(b) - SunClearance::MARGIN;
                        let high = ((start + 1) * side) as f32 + a.max(b) + SunClearance::MARGIN;
                        let squares = [low, high].map(|c| (c / side as f32).floor() as i32);
                        squares[0].max(0)..(squares[1] + 1).min(count)
                    };
                    let (rows, columns) = (met(z, ahead[1], deep), met(x, ahead[0], wide));
                    if rows.is_empty() || columns.is_empty() {
                        break;
                    }
                    let top = rows.flat_map(|z| columns.clone().map(move |x| (z * wide + x) as usize)).map(|i| tops[i]).max();
                    if let Some(top) = top.filter(|&top| top != i32::MIN) {
                        height = height.max((top as f32 - step as f32 * rise).ceil() as i32);
                    }
                    step += 1;
                }
                height
            })
            .collect();
        SunClearance { squares_wide: wide as usize, heights }
    }

    fn is_above(&self, [x, y, z]: [i32; 3]) -> bool {
        let (column, row) = (x.div_euclid(SunClearance::SIDE), z.div_euclid(SunClearance::SIDE));
        column >= 0
            && row >= 0
            && (column as usize) < self.squares_wide
            && self.heights.get(row as usize * self.squares_wide + column as usize).is_some_and(|&height| y > height)
    }
}

/// Numbers of the faces of models, then of the water's surface, after those of full blocks.
const FIRST_QUAD: u16 = 6;
const WATER_FACES: u16 = u16::MAX - 6;

/// The light on a face; `steady` gives that of the sky for a face not met yet in the pixel.
fn shade_of(shades: &mut Vec<Shade>, cell: [i32; 3], face: u16, steady: impl FnOnce() -> ([f32; 3], u8)) -> &mut Shade {
    let known = shades.iter().position(|shade| shade.face == face && shade.cell == cell);
    let index = known.unwrap_or_else(|| {
        let (steady, shores) = steady();
        shades.push(Shade { cell, face, steady, shores, sun: SunShare::default() });
        shades.len() - 1
    });
    &mut shades[index]
}

impl SunShare {
    fn sample(&mut self, trace: impl FnOnce() -> [f32; 3]) -> [f32; 3] {
        if self.taken >= SAMPLES_TELLING_SUN && !self.is_mixed {
            return self.first;
        }
        let reaching = trace();
        if self.taken == 0 {
            self.first = reaching;
        }
        self.is_mixed |= (0..3).any(|k| (reaching[k] - self.first[k]).abs() > 0.02);
        self.taken += 1;
        reaching
    }
}

/// A walk along a ray from block to block (Amanatides and Woo).
struct Walk {
    cell: [i32; 3],
    step: [i32; 3],
    /// Distance along the ray to the next boundary on each axis.
    next: [f32; 3],
    delta: [f32; 3],
    /// Where the walk entered the current block.
    t: f32,
    /// The axis whose boundary it crossed to enter; `None` for the first block.
    entered_by: Option<usize>,
}

impl Walk {
    fn new(ray: &Ray, t: f32, entered_by: Option<usize>) -> Walk {
        let point = ray.at(t);
        let cell = point.map(floor);
        let mut walk = Walk { cell, step: [0; 3], next: [f32::INFINITY; 3], delta: [f32::INFINITY; 3], t, entered_by };
        for k in 0..3 {
            let d = ray.direction[k];
            if d > 0.0 {
                walk.step[k] = 1;
                walk.next[k] = t + ((cell[k] + 1) as f32 - point[k]) / d;
                walk.delta[k] = 1.0 / d;
            } else if d < 0.0 {
                walk.step[k] = -1;
                walk.next[k] = t + (cell[k] as f32 - point[k]) / d;
                walk.delta[k] = -1.0 / d;
            }
        }
        walk
    }

    /// Brings back inside a walk that starts right at the edge of the cells from `first` up to
    /// `past`: far from the origin, rounding may leave it on the other side.
    fn kept_between(mut self, ray: &Ray, first: [i32; 3], past: [i32; 3]) -> Walk {
        for k in 0..3 {
            let inside = self.cell[k].clamp(first[k], past[k] - 1);
            if inside != self.cell[k] {
                self.cell[k] = inside;
                if self.step[k] != 0 {
                    let boundary = inside + (self.step[k] > 0) as i32;
                    self.next[k] = (boundary as f32 - ray.origin[k]) * ray.inverse[k];
                }
            }
        }
        self
    }

    fn exit(&self) -> f32 {
        self.next[0].min(self.next[1]).min(self.next[2])
    }

    /// Moves to the first block past the cube of `side` blocks from `corner`, which holds the
    /// current one.
    fn leave_cube(&mut self, ray: &Ray, corner: [i32; 3], side: i32) {
        if side == 1 {
            self.step();
            return;
        }
        let (mut leave, mut axis) = (f32::INFINITY, 0);
        for k in 0..3 {
            if self.step[k] != 0 {
                let boundary = corner[k] + if self.step[k] > 0 { side } else { 0 };
                let t = (boundary as f32 - ray.origin[k]) * ray.inverse[k];
                if t < leave {
                    (leave, axis) = (t, k);
                }
            }
        }
        for k in 0..3 {
            self.cell[k] = if k == axis {
                if self.step[k] > 0 { corner[k] + side } else { corner[k] - 1 }
            } else {
                floor(ray.origin[k] + ray.direction[k] * leave).clamp(corner[k], corner[k] + side - 1)
            };
            if self.step[k] != 0 {
                let boundary = self.cell[k] + (self.step[k] > 0) as i32;
                self.next[k] = (boundary as f32 - ray.origin[k]) * ray.inverse[k];
            }
        }
        self.t = leave;
        self.entered_by = Some(axis);
    }

    fn step(&mut self) {
        let k = if self.next[0] <= self.next[1] && self.next[0] <= self.next[2] {
            0
        } else if self.next[1] <= self.next[2] {
            1
        } else {
            2
        };
        self.t = self.next[k];
        self.cell[k] += self.step[k];
        self.next[k] += self.delta[k];
        self.entered_by = Some(k);
    }
}

/// Normal of the face the walk entered its block through.
fn entry_normal(walk: &Walk) -> [f32; 3] {
    let mut normal = [0.0; 3];
    if let Some(k) = walk.entered_by {
        normal[k] = -walk.step[k] as f32;
    }
    normal
}

/// Where the ray enters the box, and the axis of the face it enters through.
fn enter_box(ray: &Ray, min: [f32; 3], max: [f32; 3]) -> Option<(f32, Option<usize>)> {
    let (mut near, mut far, mut axis) = (f32::NEG_INFINITY, f32::INFINITY, None);
    for k in 0..3 {
        let d = ray.direction[k];
        if d == 0.0 {
            if ray.origin[k] < min[k] || ray.origin[k] > max[k] {
                return None;
            }
            continue;
        }
        let (a, b) = ((min[k] - ray.origin[k]) / d, (max[k] - ray.origin[k]) / d);
        let (t0, t1) = (a.min(b), a.max(b));
        if t0 > near {
            near = t0;
            axis = Some(k);
        }
        far = far.min(t1);
    }
    (near < far && far > 0.0).then_some((near.max(0.0), axis))
}

fn local_point(point: [f32; 3], cell: [i32; 3]) -> [f32; 3] {
    std::array::from_fn(|k| (point[k] - cell[k] as f32).clamp(0.0, 1.0))
}

/// The face a normal along an axis belongs to.
fn direction_of([x, y, z]: [f32; 3]) -> Direction {
    if x.abs() > 0.5 {
        if x > 0.0 { Direction::East } else { Direction::West }
    } else if z.abs() > 0.5 {
        if z > 0.0 { Direction::South } else { Direction::North }
    } else if y < 0.0 {
        Direction::Down
    } else {
        Direction::Up
    }
}

/// Texture coordinates at `local` on a full block's face, as the game draws them: upright on
/// the sides, north up on top.
fn face_uv(direction: Direction, [x, y, z]: [f32; 3]) -> [f32; 2] {
    match direction {
        Direction::Up => [x, z],
        Direction::Down => [x, 1.0 - z],
        Direction::East => [1.0 - z, 1.0 - y],
        Direction::West => [z, 1.0 - y],
        Direction::South => [x, 1.0 - y],
        Direction::North => [1.0 - x, 1.0 - y],
    }
}

const TEXTURE_LEVELS: usize = TILE.trailing_zeros() as usize + 1;

/// Where level `level` (`TILE >> level` texels wide) of a texture starts among its texels.
const fn level_start(level: usize) -> usize {
    let mut start = 0;
    let mut l = 0;
    while l < level {
        start += (TILE >> l) * (TILE >> l);
        l += 1;
    }
    start
}

/// A block's side is about `2 × zoom` pixels across in the image, so its texels are as many per
/// pixel as `TILE / (2 × zoom)`. The textures are shrunk half a level less: the samples of a
/// pixel blend the rest, and the details stay sharp.
fn texture_shrink(zoom: usize) -> f32 {
    let texels_per_pixel = TILE as f32 / (2.0 * zoom.max(1) as f32);
    texels_per_pixel.log2() - 0.5
}

/// Side of the textures once blended down: more than their own, as they are read at the texel
/// closest to each point.
const BLENDED_SIDE: usize = 2 * TILE;

/// The linear texels of a texture shrunk by `shrink` levels of halving: shown smaller than a
/// texel per pixel, it would read as noise. At 0 or below, its own texels, sharp. Also gives
/// its mean brightness.
fn shown_texture(rgba: &[u8], shrink: f32) -> (Vec<[f32; 4]>, f32) {
    let linear = |p: &[u8]| {
        let [r, g, b] = srgb_color_to_linear([p[0], p[1], p[2]]);
        [r, g, b, p[3] as f32 / 255.0]
    };
    let full: Vec<[f32; 4]> = rgba.chunks(4).map(linear).collect();
    let mean = full.iter().map(|t| brightness([t[0], t[1], t[2]])).sum::<f32>() / (TILE * TILE) as f32;
    if shrink <= 0.0 {
        return (full, mean.max(1e-4));
    }
    // Pixels either opaque or holes (leaves, flowers) are made one or the other again once
    // blended, as in the game.
    let is_cutout = full.iter().all(|t| t[3] < 0.02 || t[3] > 0.98);
    let levels = texture_levels(full);
    let last = TEXTURE_LEVELS - 1;
    let finer = (shrink as usize).min(last);
    let shown = (0..BLENDED_SIDE * BLENDED_SIDE).map(|i| {
        let uv = [i % BLENDED_SIDE, i / BLENDED_SIDE].map(|c| (c as f32 + 0.5) / BLENDED_SIDE as f32);
        let fine = blended_texel(&levels, finer, uv);
        let blended =
            if finer == last { fine } else { mix_texels(fine, blended_texel(&levels, finer + 1, uv), shrink - finer as f32) };
        let alpha = if is_cutout { (blended[3] >= 0.5) as u8 as f32 } else { blended[3] };
        [blended[0], blended[1], blended[2], alpha]
    });
    (shown.collect(), mean.max(1e-4))
}

/// The four texels of level `level` around `uv`, blended by their distance (bilinear filtering).
fn blended_texel(texels: &[[f32; 4]], level: usize, [u, v]: [f32; 2]) -> [f32; 4] {
    let size = TILE >> level;
    let level = &texels[level_start(level)..];
    let (x, y) = (u * size as f32 - 0.5, v * size as f32 - 0.5);
    let (x0, y0) = (floor(x), floor(y));
    let at = |dx: i32, dy: i32| {
        // Sizes are powers of two.
        let [s, t] = [x0 + dx, y0 + dy].map(|c| c as usize & (size - 1));
        level[t * size + s]
    };
    let top = mix_texels(at(0, 0), at(1, 0), x - x0 as f32);
    let bottom = mix_texels(at(0, 1), at(1, 1), x - x0 as f32);
    mix_texels(top, bottom, y - y0 as f32)
}

/// `a` towards `b` by `share`, colours weighted by their alpha.
fn mix_texels(a: [f32; 4], b: [f32; 4], share: f32) -> [f32; 4] {
    let (wa, wb) = (a[3] * (1.0 - share), b[3] * share);
    let alpha = wa + wb;
    let color: [f32; 3] = if alpha > 0.0 {
        std::array::from_fn(|k| (a[k] * wa + b[k] * wb) / alpha)
    } else {
        std::array::from_fn(|k| a[k] * (1.0 - share) + b[k] * share)
    };
    [color[0], color[1], color[2], alpha]
}

/// A texture followed by its halvings down to one texel. Colours are averaged weighted by their
/// alpha, so that the holes of leaves or flowers do not darken their edges.
fn texture_levels(full: Vec<[f32; 4]>) -> Vec<[f32; 4]> {
    let mut all = full.clone();
    let mut level = full;
    let mut size = TILE;
    while size > 1 {
        let half = size / 2;
        let next: Vec<[f32; 4]> = (0..half * half)
            .map(|i| {
                let (s, t) = (i % half * 2, i / half * 2);
                let four = [level[t * size + s], level[t * size + s + 1], level[(t + 1) * size + s], level[(t + 1) * size + s + 1]];
                let alpha: f32 = four.iter().map(|p| p[3]).sum();
                let color: [f32; 3] = if alpha > 0.0 {
                    std::array::from_fn(|k| four.iter().map(|p| p[k] * p[3]).sum::<f32>() / alpha)
                } else {
                    std::array::from_fn(|k| four.iter().map(|p| p[k]).sum::<f32>() / 4.0)
                };
                [color[0], color[1], color[2], alpha / 4.0]
            })
            .collect();
        all.extend_from_slice(&next);
        level = next;
        size = half;
    }
    all
}

fn tinted(texel: [f32; 4], is_tinted: bool, tint: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|k| if is_tinted { texel[k] * tint[k] } else { texel[k] })
}

/// Points around a surface, in the half-space above it (`y` along its normal), denser near
/// the normal: the blocks there hide the sky.
fn sky_kernel() -> Vec<[f32; 3]> {
    const COUNT: usize = 12;
    const DISTANCES: [f32; 4] = [0.9, 1.7, 2.7, 4.0];
    (0..COUNT)
        .map(|i| {
            let share = (i as f32 + 0.5) / COUNT as f32;
            let (radius, height) = (share.sqrt(), (1.0 - share).sqrt());
            let angle = i as f32 * 2.399_963;
            let distance = DISTANCES[i % DISTANCES.len()];
            [radius * angle.cos() * distance, height * distance, radius * angle.sin() * distance]
        })
        .collect()
}

/// Two unit vectors perpendicular to `normal` and to each other.
fn basis(normal: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let helper = if normal[1].abs() < 0.9 { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] };
    let tangent = normalize(cross(helper, normal));
    (tangent, cross(normal, tangent))
}

fn saturated(color: [f32; 3], saturation: f32) -> [f32; 3] {
    let grey = brightness(color);
    color.map(|c| (grey + (c - grey) * saturation).max(0.0))
}

/// The film-like curve of ACES (Narkowicz's fit): highlights roll off instead of clipping.
fn filmic(color: [f32; 3]) -> [f32; 3] {
    color.map(|x| ((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14)).clamp(0.0, 1.0))
}

fn srgb_color_to_linear(color: [u8; 3]) -> [f32; 3] {
    color.map(srgb_to_linear)
}

fn brightness(color: [f32; 3]) -> f32 {
    0.2126 * color[0] + 0.7152 * color[1] + 0.0722 * color[2]
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|k| a[k] + b[k])
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|k| a[k] - b[k])
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let length = dot(v, v).sqrt().max(1e-12);
    v.map(|c| c / length)
}

fn max3(v: [f32; 3]) -> f32 {
    v[0].max(v[1]).max(v[2])
}

/// Crops to the scene plus a margin, and lays it on a sky-coloured gradient.
/// Lays the scene on a sky. With `margin`, the image is first cropped to the scene, plus that
/// margin around it; without, it is kept whole.
fn on_background(canvas: Canvas, margin: Option<usize>, (top, bottom): ([u8; 3], [u8; 3])) -> Canvas {
    let covered = |x: usize, y: usize| canvas.rgba[(y * canvas.width + x) * 4 + 3] != 0;
    let (x0, x1, y0, y1, margin) = match margin {
        Some(margin) => {
            let rows: Vec<usize> = (0..canvas.height).filter(|&y| (0..canvas.width).any(|x| covered(x, y))).collect();
            let (Some(&y0), Some(&y1)) = (rows.first(), rows.last()) else { return canvas };
            let x0 = (0..canvas.width).find(|&x| (y0..=y1).any(|y| covered(x, y))).unwrap_or(0);
            let x1 = (0..canvas.width).rev().find(|&x| (y0..=y1).any(|y| covered(x, y))).unwrap_or(canvas.width - 1);
            (x0, x1, y0, y1, margin)
        }
        None if canvas.width == 0 || canvas.height == 0 => return canvas,
        None => (0, canvas.width - 1, 0, canvas.height - 1, 0),
    };

    let (width, height) = (x1 - x0 + 1 + 2 * margin, y1 - y0 + 1 + 2 * margin);
    let mut rgba = vec![0u8; width * height * 4];
    rgba.par_chunks_mut(width * 4).enumerate().for_each(|(y, line)| {
        let share = y as f32 / height.max(2) as f32;
        let background: [f32; 3] =
            std::array::from_fn(|k| top[k] as f32 * (1.0 - share) + bottom[k] as f32 * share);
        for x in 0..width {
            let source = (y as isize - margin as isize + y0 as isize, x as isize - margin as isize + x0 as isize);
            let pixel = match source {
                (sy, sx) if sy >= 0 && sx >= 0 && (sy as usize) < canvas.height && (sx as usize) < canvas.width => {
                    let i = (sy as usize * canvas.width + sx as usize) * 4;
                    [canvas.rgba[i], canvas.rgba[i + 1], canvas.rgba[i + 2], canvas.rgba[i + 3]]
                }
                _ => [0; 4],
            };
            let alpha = pixel[3] as f32 / 255.0;
            for k in 0..3 {
                line[x * 4 + k] = (pixel[k] as f32 * alpha + background[k] * (1.0 - alpha)).round() as u8;
            }
            line[x * 4 + 3] = 255;
        }
    });
    Canvas { width, height, rgba }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walk_goes_through_each_block_on_the_way() {
        let ray = Ray::new([0.5, 0.5, 0.5], normalize([1.0, 0.3, 0.0]));
        let mut walk = Walk::new(&ray, 0.0, None);
        let mut cells = vec![walk.cell];
        for _ in 0..4 {
            walk.step();
            cells.push(walk.cell);
        }
        assert_eq!(cells, vec![[0, 0, 0], [1, 0, 0], [2, 0, 0], [2, 1, 0], [3, 1, 0]]);
        assert_eq!(entry_normal(&walk), [-1.0, 0.0, 0.0]);
    }

    #[test]
    fn rays_enter_wide_scenes_by_their_sides() {
        for width in [100, 1440, 6000] {
            let edge = width as f32;
            let ray = Ray::new([edge + 40.25, 90.0, 33.5], normalize([-1.0, -1.0, -0.25]));
            let (t, axis) = enter_box(&ray, [0.0; 3], [edge, 64.0, edge]).unwrap();
            assert_eq!(axis, Some(0));
            let walk = Walk::new(&ray, t + 1e-4, axis).kept_between(&ray, [0; 3], [width, 64, width]);
            assert_eq!(walk.cell, [width - 1, 49, 23], "{width} blocks");
            assert!(walk.exit() > t, "{width} blocks");
        }
    }

    #[test]
    fn rays_enter_the_box_from_above() {
        let ray = Ray::new([15.0, 20.0, 15.0], normalize([-1.0, -1.0, -1.0]));
        let (t, axis) = enter_box(&ray, [0.0, 0.0, 0.0], [10.0, 10.0, 10.0]).unwrap();
        assert_eq!(axis, Some(1));
        assert!((ray.at(t)[1] - 10.0).abs() < 1e-4);
    }

    #[test]
    fn the_sides_of_the_volume_away_from_the_sun_are_in_the_dark() {
        let stone = crate::palette::lookup("minecraft:stone");
        let volume = Volume::of_columns(20, 20, &[Some(8i16); 20 * 20], stone);
        let scene = Scene::new(&volume, None, (0, 0), 8, ViewFrom::SouthEast, Vec::new(), TimeOfDay::Noon);
        let sun = scene.sun;
        let beside = |towards_sun: bool| if (sun[0] > 0.0) == towards_sun { 20.01 } else { -0.01 };
        assert_eq!(scene.sun_reaching([beside(false), 8.5, 10.5], sun), [0.0; 3]);
        assert_eq!(scene.sun_reaching([beside(true), 8.5, 10.5], sun), [1.0; 3]);
    }

    #[test]
    fn the_sea_shows_no_seam_where_the_world_ends() {
        let water = crate::palette::lookup("minecraft:water");
        let volume = Volume::of_columns(24, 24, &[Some(40i16); 24 * 24], water);
        for view in [ViewFrom::SouthEast, ViewFrom::NorthEast] {
            for time in [TimeOfDay::Morning, TimeOfDay::Noon, TimeOfDay::Sunset, TimeOfDay::Night] {
                let mut scene = Scene::new(&volume, None, (0, 0), 4, view, Vec::new(), time);
                scene.sea = Some(Sea { level: 40, biome: Biome::default() });
                // The whole block of water, and open sea around.
                let canvas = trace_screen(&scene, 4, [-80.0, -40.0], (640, 480));
                let first = canvas.rgba[..4].to_vec();
                assert_eq!(first[3], 255);
                let tile = Pieces { scene, zoom: 4, shift: [0.0; 2] }.open_sea(128);
                let pixels = canvas.rgba.chunks(4).chain(tile.rgba.chunks(4));
                let furthest = pixels.map(|pixel| (0..4).map(|k| pixel[k].abs_diff(first[k])).max()).max().flatten();
                // The grain of the light within a block.
                assert!(furthest <= Some(4), "{view:?} {time:?}: {furthest:?} apart");
            }
        }
    }

    #[test]
    fn the_sea_is_told_from_what_hides_it() {
        let (water, stone) = (crate::palette::lookup("minecraft:water"), crate::palette::lookup("minecraft:stone"));
        let seen = |block, sea_level: i32| {
            let volume = Volume::of_columns(24, 24, &[Some(40i16); 24 * 24], block);
            let mut scene = Scene::new(&volume, None, (0, 0), 4, ViewFrom::SouthEast, Vec::new(), TimeOfDay::Noon);
            assert!(trace_picture(&scene, 4, [0.0; 2], (8, 8)).sea.is_none());
            scene.sea = Some(Sea { level: sea_level, biome: Biome::default() });
            let sea = trace_picture(&scene, 4, [-80.0, -40.0], (640, 480)).sea.unwrap();
            let count = |level: u8| sea.rgba.chunks(4).filter(|pixel| pixel[0] == level).count();
            (count(0), count(255))
        };
        let all = 640 * 480;
        assert_eq!(seen(water, 40), (0, all));
        let (hidden, shown) = seen(stone, 40);
        assert!(hidden > 0 && shown > 0 && hidden + shown > all * 9 / 10);
        // A lake above the sea.
        let (lake, around) = seen(water, 20);
        assert!(lake > 0 && around > 0);
    }

    #[test]
    fn a_pillar_casts_its_shadow_away_from_the_sun() {
        let stone = crate::palette::lookup("minecraft:stone");
        let mut tops = vec![Some(0i16); 20 * 20];
        tops[10 * 20 + 10] = Some(8);
        let volume = Volume::of_columns(20, 20, &tops, stone);
        let scene = Scene::new(&volume, None, (0, 0), 8, ViewFrom::SouthEast, Vec::new(), TimeOfDay::Noon);
        let sun = scene.sun;
        // On the ground, away from the sun: in the shadow.
        let reach = 4.0 / sun[1];
        let behind = [10.5 - sun[0] * reach, 1.0 + 1e-3, 10.5 - sun[2] * reach];
        assert_eq!(scene.sun_reaching(behind, sun), [0.0; 3]);
        // On the sunny side.
        let before = [10.5 + sun[0] * 3.0, 1.0 + 1e-3, 10.5 + sun[2] * 3.0];
        assert_eq!(scene.sun_reaching(before, sun), [1.0; 3]);
    }

    #[test]
    fn turned_views_land_in_the_volume_and_look_down_at_it() {
        let size = (10.0, 4.0);
        for view in [ViewFrom::SouthEast, ViewFrom::SouthWest, ViewFrom::NorthWest, ViewFrom::NorthEast] {
            let (w, h) = ViewFrom::turned(size, view);
            // The corners of the turned volume are the volume's.
            for corner in [[0.0, 0.0, 0.0], [w, 0.0, 0.0], [0.0, 0.0, h], [w, 0.0, h]] {
                let [x, _, z] = view.to_world(corner, size);
                assert!((x == 0.0 || x == 10.0) && (z == 0.0 || z == 4.0), "{view:?} {corner:?}");
            }
            // A step along the turned axes is a step along the world's.
            let along = view.vector_to_world([1.0, 0.0, 0.0]);
            let moved = view.to_world([1.0, 0.0, 0.0], size);
            let start = view.to_world([0.0; 3], size);
            assert_eq!(along, [moved[0] - start[0], 0.0, moved[2] - start[2]], "{view:?}");
        }
        let towards_camera = |view: ViewFrom| view.vector_to_world([1.0, 1.0, 1.0]);
        assert_eq!(towards_camera(ViewFrom::SouthWest), [-1.0, 1.0, 1.0]);
        assert_eq!(towards_camera(ViewFrom::NorthEast), [1.0, 1.0, -1.0]);
    }

    #[test]
    fn an_orbit_goes_through_the_corners_and_finds_its_points_back() {
        let size = (10.0, 10.0);
        let close = |a: &[f32], b: &[f32]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3);
        for (angle, view) in [(0.0, ViewFrom::SouthEast), (90.0, ViewFrom::SouthWest), (180.0, ViewFrom::NorthWest), (270.0, ViewFrom::NorthEast)] {
            let (corner, orbit) = (Camera::Corner(view).ray([3.0, 4.0], 20.0, size), Camera::Orbit(angle).ray([3.0, 4.0 - 10.0], 20.0, size));
            assert!(close(&corner.origin, &orbit.origin) && close(&corner.direction, &orbit.direction), "{view:?}");
        }
        let camera = Camera::Orbit(33.0);
        let ray = camera.ray([3.0, 4.0], 20.0, size);
        assert!(close(&camera.on_screen(ray.at(0.0), size), &[3.0, 4.0]) && close(&camera.on_screen(ray.at(7.0), size), &[3.0, 4.0]));
    }

    #[test]
    fn turning_back_finds_the_same_point() {
        let size = (10.0, 4.0);
        for view in [ViewFrom::SouthEast, ViewFrom::SouthWest, ViewFrom::NorthWest, ViewFrom::NorthEast] {
            let point = [3.5, 7.0, 1.5];
            assert_eq!(view.to_world(view.to_turned(point, size), size), point, "{view:?}");
        }
    }

    #[test]
    fn textures_are_halved_down_to_one_texel() {
        let checker: Vec<[f32; 4]> =
            (0..TILE * TILE).map(|i| if (i % TILE + i / TILE).is_multiple_of(2) { [1.0, 0.0, 0.0, 1.0] } else { [0.0, 0.0, 1.0, 0.0] }).collect();
        let levels = texture_levels(checker);
        assert_eq!(levels.len(), level_start(TEXTURE_LEVELS));
        let last = levels[level_start(TEXTURE_LEVELS - 1)];
        // Only the opaque red counts towards the colour; half the texels are holes.
        assert_eq!(last, [1.0, 0.0, 0.0, 0.5]);
        assert!(texture_shrink(8) <= 0.0);
        assert!(texture_shrink(1) > 2.0);
    }

    #[test]
    fn filmic_curve_keeps_black_and_rolls_off_highlights() {
        assert_eq!(filmic([0.0; 3]), [0.0; 3]);
        assert!(filmic([10.0; 3])[0] > 0.95);
        assert!(filmic([0.5; 3])[0] < 0.7);
    }

    #[test]
    fn colours_survive_the_round_trip_to_linear() {
        for c in [0u8, 1, 50, 128, 200, 255] {
            assert_eq!(linear_to_srgb(srgb_to_linear(c)), c);
        }
    }
}

