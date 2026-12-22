//! Models the game builds in its code out of boxes: chests, beds, heads, pots, hanging signs…
//! Each box takes its six faces from one image, laid out as if unfolded:
//!
//! ```text
//!        ┌───────┬────────┐
//!        │  top  │ bottom │
//! ┌──────┼───────┼──────┬─┴─────┐
//! │ side │ front │ side │ back  │
//! └──────┴───────┴──────┴───────┘
//! ```

use crate::textures::{Direction, Image, Maker, Quad, TILE, TextureId, multiply};
use crate::transform::Transform;

/// Where a model stands: its `origin` in blocks, then its axes, `right` being that of someone
/// facing its front.
#[derive(Debug, Clone, Copy)]
pub struct Placement {
    pub origin: [f32; 3],
    pub right: [f32; 3],
    pub up: [f32; 3],
    pub front: [f32; 3],
    /// Blocks per pixel of the model.
    pub unit: f32,
}

impl Placement {
    pub fn facing(front: [f32; 3], origin: [f32; 3]) -> Placement {
        Placement { origin, right: [front[2], 0.0, -front[0]], up: [0.0, 1.0, 0.0], front, unit: 1.0 / 16.0 }
    }

    fn direction(&self, [x, y, z]: [f32; 3]) -> [f32; 3] {
        std::array::from_fn(|k| self.right[k] * x + self.up[k] * y + self.front[k] * z)
    }

    fn vector(&self, v: [f32; 3]) -> [f32; 3] {
        self.direction(v).map(|c| c * self.unit)
    }

    fn point(&self, p: [f32; 3]) -> [f32; 3] {
        let offset = self.vector(p);
        std::array::from_fn(|k| self.origin[k] + offset[k])
    }
}

/// How the unfolded faces wrap the box.
#[derive(Debug, Clone, Copy)]
pub enum Wrap {
    Upright,
    /// Chests since 1.15: upside down, the front of the image at the back.
    UpsideDown,
    /// Beds: the front of the image on top, its top towards the model's front.
    Lying,
}

impl Wrap {
    /// Towards the image's right, its top, and out of its front face.
    fn axes(self) -> [[f32; 3]; 3] {
        match self {
            Wrap::Upright => [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            Wrap::UpsideDown => [[1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, -1.0]],
            Wrap::Lying => [[-1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]],
        }
    }
}

/// A box from `min` to `max`, in pixels of the model.
#[derive(Debug, Clone, Copy)]
pub struct ModelBox {
    pub min: [f32; 3],
    pub max: [f32; 3],
    /// Top left corner of its unfolded faces, outside the image when those there are missing.
    pub image_at: (i32, i32),
    pub wrap: Wrap,
    /// How far the box is blown up without its image growing, for hats.
    pub grown: f32,
}

impl ModelBox {
    pub fn new(image_at: (i32, i32), min: [f32; 3], size: [f32; 3]) -> ModelBox {
        ModelBox { min, max: std::array::from_fn(|k| min[k] + size[k]), image_at, wrap: Wrap::Upright, grown: 0.0 }
    }

    pub fn wrapped(self, wrap: Wrap) -> ModelBox {
        ModelBox { wrap, ..self }
    }

    pub fn grown(self, grown: f32) -> ModelBox {
        ModelBox { grown, ..self }
    }

    pub fn from_image(self, image_at: (i32, i32)) -> ModelBox {
        ModelBox { image_at, ..self }
    }

    /// The box's faces; those of no area are left out.
    pub fn quads(&self, maker: &mut Maker, image: &Image, placement: &Placement) -> Vec<Quad> {
        let axes = self.wrap.axes();
        let side = |axis: [f32; 3]| (0..3).map(|k| axis[k].abs() * (self.max[k] - self.min[k])).sum::<f32>();
        let [w, h, d] = axes.map(|axis| side(axis).round() as i32);
        let (min, max) = (self.min.map(|c| c - self.grown), self.max.map(|c| c + self.grown));
        let origin: [f32; 3] =
            std::array::from_fn(|k| if axes.iter().map(|axis| axis[k]).sum::<f32>() > 0.0 { min[k] } else { max[k] });
        let [right, top, front] = axes.map(|axis| {
            let length = (0..3).map(|k| axis[k].abs() * (max[k] - min[k])).sum::<f32>();
            placement.vector(axis.map(|c| c * length))
        });
        let outwards = axes.map(|axis| placement.direction(axis));
        let start = placement.point(origin);
        let negated = |v: [f32; 3]| v.map(|c| -c);
        let at = |a: f32, b: f32, c: f32| -> [f32; 3] { std::array::from_fn(|k| start[k] + right[k] * a + top[k] * b + front[k] * c) };
        let (u, v) = self.image_at;

        // Bottom left corner, towards the right then the top of the image, out of the face.
        let faces = [
            (at(0.0, 0.0, 1.0), right, top, outwards[2], (u + d, v + d), (w, h)),
            (at(1.0, 0.0, 0.0), negated(right), top, negated(outwards[2]), (u + 2 * d + w, v + d), (w, h)),
            (at(0.0, 0.0, 0.0), front, top, negated(outwards[0]), (u, v + d), (d, h)),
            (at(1.0, 0.0, 1.0), negated(front), top, outwards[0], (u + d + w, v + d), (d, h)),
            (at(0.0, 1.0, 1.0), right, negated(front), outwards[1], (u + d, v), (w, d)),
            (at(0.0, 0.0, 1.0), right, negated(front), negated(outwards[1]), (u + d + w, v), (w, d)),
        ];
        faces
            .into_iter()
            .filter(|(.., (width, height))| width * height > 0)
            .map(|(corner, u, v, normal, from, size)| {
                let [from, size] = [from, size].map(|(x, y)| (x.max(0) as usize, y as usize));
                let texture = maker.texture_from(image, from, size);
                whole_texture(corner, u, v, normal, texture)
            })
            .collect()
    }
}

/// A face from its bottom left `corner`, showing a whole texture.
pub fn whole_texture(corner: [f32; 3], u: [f32; 3], v: [f32; 3], normal: [f32; 3], texture: TextureId) -> Quad {
    Quad { corner, u, v, normal, uv: [0.0, 1.0], du: [1.0, 0.0], dv: [0.0, -1.0], texture, tinted: false, cullface: None }
}

/// Of a rectangular face, in square blocks.
pub fn area(quad: &Quad) -> f32 {
    let squared = |v: [f32; 3]| v.iter().map(|c| c * c).sum::<f32>();
    (squared(quad.u) * squared(quad.v)).sqrt()
}

/// One of the two blocks of a double chest, as someone with their back to it would name them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChestHalf {
    Left,
    Right,
}

/// `name` is that of the chest's image: `normal`, `ender`…
pub fn chest(maker: &mut Maker, name: &str, half: Option<ChestHalf>, placement: &Placement) -> Option<Vec<Quad>> {
    let of_half = half.and_then(|half| {
        let side = if half == ChestHalf::Left { "left" } else { "right" };
        Some((half, maker.image(&format!("entity/chest/{name}_{side}"))?))
    });
    let (half, image) = match of_half {
        Some((half, image)) => (Some(half), image),
        None => (None, maker.image(&format!("entity/chest/{name}"))?),
    };
    // Their images were turned upside down when double chests were cut in two.
    let wrap = if maker.image("entity/chest/normal_left").is_some() { Wrap::UpsideDown } else { Wrap::Upright };
    let (left, width, lock, lock_width) = match half {
        None => (-7.0, 14.0, -1.0, 2.0),
        Some(ChestHalf::Left) => (-8.0, 15.0, -8.0, 1.0),
        Some(ChestHalf::Right) => (-7.0, 15.0, 7.0, 1.0),
    };
    let boxes = [
        ModelBox::new((0, 19), [left, 0.0, -7.0], [width, 10.0, 14.0]),
        ModelBox::new((0, 0), [left, 9.0, -7.0], [width, 5.0, 14.0]),
        ModelBox::new((0, 0), [lock, 7.0, 7.0], [lock_width, 4.0, 1.0]),
    ];
    Some(boxes.iter().flat_map(|part| part.wrapped(wrap).quads(maker, &image, placement)).collect())
}

/// Half a bed, facing from its foot to its head.
pub fn bed(maker: &mut Maker, color: &str, is_head: bool, placement: &Placement) -> Option<Vec<Quad>> {
    let image = maker.image(&format!("entity/bed/{color}"))?;
    let (mattress, legs, legs_end) = if is_head { ((0, 0), [(50, 0), (50, 12)], 5.0) } else { ((0, 22), [(50, 6), (50, 18)], -8.0) };
    let boxes = [
        ModelBox::new(mattress, [-8.0, 3.0, -8.0], [16.0, 6.0, 16.0]).wrapped(Wrap::Lying),
        ModelBox::new(legs[0], [-8.0, 0.0, legs_end], [3.0, 3.0, 3.0]),
        ModelBox::new(legs[1], [5.0, 0.0, legs_end], [3.0, 3.0, 3.0]),
    ];
    Some(boxes.iter().flat_map(|part| part.quads(maker, &image, placement)).collect())
}

/// The head of `creature`, its origin at the middle of its bottom.
pub fn head(maker: &mut Maker, creature: &str, placement: &Placement) -> Option<Vec<Quad>> {
    let cube = ModelBox::new((0, 0), [-4.0, 0.0, -4.0], [8.0, 8.0, 8.0]);
    let hat = ModelBox { image_at: (32, 0), ..cube }.grown(0.25);
    let (images, boxes): (&[&str], Vec<ModelBox>) = match creature {
        "skeleton" => (&["entity/skeleton/skeleton"], vec![cube]),
        "wither_skeleton" => (&["entity/skeleton/wither_skeleton"], vec![cube]),
        "creeper" => (&["entity/creeper/creeper"], vec![cube]),
        "zombie" => (&["entity/zombie/zombie"], vec![cube, hat]),
        // Skins are on Mojang's servers: every player gets the default one.
        "player" => (&["entity/player/wide/steve", "entity/steve"], vec![cube, hat]),
        "piglin" => (
            &["entity/piglin/piglin"],
            vec![
                ModelBox::new((0, 0), [-5.0, 0.0, -4.0], [10.0, 8.0, 8.0]),
                ModelBox::new((31, 1), [-2.0, 0.0, 4.0], [4.0, 4.0, 1.0]),
                ModelBox::new((2, 4), [2.0, 0.0, 4.0], [1.0, 2.0, 1.0]),
                ModelBox::new((2, 0), [-3.0, 0.0, 4.0], [1.0, 2.0, 1.0]),
            ],
        ),
        "dragon" => {
            let boxes = vec![
                ModelBox::new((112, 30), [-8.0, 2.65, -6.0], [16.0, 16.0, 16.0]),
                ModelBox::new((176, 44), [-6.0, 6.65, 8.0], [12.0, 5.0, 16.0]),
                ModelBox::new((176, 65), [-6.0, 2.65, 8.0], [12.0, 4.0, 16.0]),
                ModelBox::new((0, 0), [-5.0, 18.65, -2.0], [2.0, 4.0, 6.0]),
                ModelBox::new((0, 0), [3.0, 18.65, -2.0], [2.0, 4.0, 6.0]),
                ModelBox::new((112, 0), [-5.0, 11.65, 18.0], [2.0, 2.0, 4.0]),
                ModelBox::new((112, 0), [3.0, 11.65, 18.0], [2.0, 2.0, 4.0]),
            ];
            (&["entity/enderdragon/dragon"], boxes)
        }
        _ => return None,
    };
    let image = images.iter().find_map(|path| maker.image(path))?;
    let placement = Placement { unit: if creature == "dragon" { placement.unit * 0.75 } else { placement.unit }, ..*placement };
    Some(boxes.iter().flat_map(|part| part.quads(maker, &image, &placement)).collect())
}

/// A box as the game's code gives it: from its lowest corner, with y going down and the front
/// towards -z.
pub fn game_box(image_at: (i32, i32), min: [f32; 3], size: [f32; 3]) -> ModelBox {
    ModelBox::new(image_at, [min[0], -min[1] - size[1], -min[2] - size[2]], size)
}

/// Where [`game_box`]es stand in the space of their part.
const IN_PART: Placement =
    Placement { origin: [0.0; 3], right: [1.0, 0.0, 0.0], up: [0.0, -1.0, 0.0], front: [0.0, 0.0, -1.0], unit: 1.0 / 16.0 };

/// `part` in the space of `place`, its image mirrored.
pub fn mirrored(place: Transform, part: ModelBox) -> (Transform, Vec<ModelBox>) {
    let [[_, y0, z0], [_, y1, z1]] = [part.min, part.max];
    let part = ModelBox { min: [-part.max[0], y0, z0], max: [-part.min[0], y1, z1], ..part };
    (place.scaled([-1.0, 1.0, 1.0]), vec![part])
}

/// The faces of [`game_box`]es, each in the space of its part.
pub fn model_quads(maker: &mut Maker, image: &Image, parts: &[(Transform, Vec<ModelBox>)]) -> Vec<Quad> {
    let of_part = |(place, boxes): &(Transform, Vec<ModelBox>)| {
        let quads: Vec<Quad> = boxes.iter().flat_map(|part| part.quads(maker, image, &IN_PART)).collect();
        place.place_all(&quads)
    };
    parts.iter().flat_map(of_part).collect()
}

/// The turn, in degrees, from south to `facing`, clockwise seen from above.
pub fn yaw_of(facing: [f32; 3]) -> f32 {
    (-facing[0]).atan2(facing[2]).to_degrees()
}

/// A decorated pot with its `sherds`, bricks for plain sides: at the back, left, right and front.
pub fn decorated_pot(maker: &mut Maker, sherds: &[String; 4], facing: [f32; 3]) -> Option<Vec<Quad>> {
    let base = maker.image("entity/decorated_pot/decorated_pot_base")?;
    let plain = maker.image("entity/decorated_pot/decorated_pot_side")?;
    let pot = Transform::NONE.moved([0.5; 3]).turned(1, 180.0 - yaw_of(facing)).moved([-0.5; 3]);
    let lid = game_box((-14, 13), [0.0; 3], [14.0, 0.0, 14.0]);
    let neck = vec![
        game_box((0, 0), [4.0, 17.0, 4.0], [8.0, 3.0, 8.0]).grown(-0.1),
        game_box((0, 5), [5.0, 20.0, 5.0], [6.0, 1.0, 6.0]).grown(0.2),
    ];
    let parts = [
        (pot.joint([0.0, 37.0, 16.0], [180.0, 0.0, 0.0]), neck),
        (pot.joint([1.0, 16.0, 1.0], [0.0; 3]), vec![lid]),
        (pot.joint([1.0, 0.0, 1.0], [0.0; 3]), vec![lid]),
    ];
    let mut quads = model_quads(maker, &base, &parts);
    let sides = [
        ([15.0, 16.0, 1.0], [0.0, 0.0, 180.0]),
        ([1.0, 16.0, 1.0], [0.0, -90.0, 180.0]),
        ([15.0, 16.0, 15.0], [0.0, 90.0, 180.0]),
        ([1.0, 16.0, 15.0], [180.0, 0.0, 0.0]),
    ];
    for (sherd, (pivot, turn)) in sherds.iter().zip(sides) {
        let pattern = sherd.strip_suffix("_pottery_sherd");
        let pattern = pattern.and_then(|name| maker.image(&format!("entity/decorated_pot/{name}_pottery_pattern")));
        // Only the front of these flat boxes shows.
        let side = game_box((1, 0), [0.0; 3], [14.0, 16.0, 0.0]).quads(maker, pattern.as_ref().unwrap_or(&plain), &IN_PART);
        quads.extend(pot.joint(pivot, turn).place_all(&side[..1]));
    }
    Some(quads)
}

/// A closed shulker box, `color` being that of its dye, its lid towards `facing`.
pub fn shulker_box(maker: &mut Maker, color: Option<&str>, facing: &str) -> Option<Vec<Quad>> {
    let image = maker.image(&color.map_or("entity/shulker/shulker".to_owned(), |color| format!("entity/shulker/shulker_{color}")))?;
    let (x, z) = match facing {
        "down" => (180.0, 0.0),
        "north" => (90.0, 180.0),
        "south" => (90.0, 0.0),
        "west" => (90.0, 90.0),
        "east" => (90.0, -90.0),
        _ => (0.0, 0.0),
    };
    let shell = Transform::NONE.moved([0.5; 3]).scaled([0.9995; 3]).turned(0, x).turned(2, z).scaled([1.0, -1.0, -1.0]).moved([0.0, 0.5, 0.0]);
    // The lid first: it shows where both are.
    let boxes = vec![
        game_box((0, 0), [-8.0, -16.0, -8.0], [16.0, 12.0, 16.0]),
        game_box((0, 28), [-8.0, -8.0, -8.0], [16.0, 8.0, 16.0]),
    ];
    Some(model_quads(maker, &image, &[(shell, boxes)]))
}

pub fn conduit(maker: &mut Maker) -> Option<Vec<Quad>> {
    let image = maker.image("entity/conduit/base")?;
    let middle = Transform::NONE.moved([0.5; 3]);
    Some(model_quads(maker, &image, &[(middle, vec![game_box((0, 0), [-3.0; 3], [6.0; 3])])]))
}

/// The part of a bell that swings; the rest has a block model.
pub fn bell(maker: &mut Maker) -> Option<Vec<Quad>> {
    let image = maker.image("entity/bell/bell_body")?;
    let boxes = vec![game_box((0, 0), [5.0, 6.0, 5.0], [6.0, 7.0, 6.0]), game_box((0, 13), [4.0, 4.0, 4.0], [8.0, 2.0, 8.0])];
    Some(model_quads(maker, &image, &[(Transform::NONE, boxes)]))
}

/// A cushion, its origin at the middle of its bottom.
pub fn cushion(maker: &mut Maker, color: &str, facing: [f32; 3]) -> Option<Vec<Quad>> {
    let image = maker.image(&format!("entity/cushion/{color}_cushion"))?;
    let place = Transform::NONE.turned(1, 180.0 - yaw_of(facing)).turned(0, 180.0).moved([0.0, -0.25, 0.0]).joint([23.0, 4.0, -7.0], [0.0; 3]);
    Some(model_quads(maker, &image, &[(place, vec![game_box((0, 0), [-31.0, -4.0, -1.0], [16.0, 4.0, 16.0]).grown(-0.005)])]))
}

/// The faces of a block of the jar, in its colours of the plains.
pub fn block(maker: &mut Maker, name: &str, properties: &[(String, String)]) -> Vec<Quad> {
    let Some(look) = maker.jar_look(name, properties) else { return Vec::new() };
    let (tint, faces, mut quads) = (look.tint, look.faces, look.quads.clone());
    if quads.is_empty() {
        let of_face = |direction: Direction| {
            let normal = direction.vector().map(|c| c as f32);
            // The top of the image is to the north on the top and to the south on the bottom.
            let (u, v) = match normal[1] {
                0.0 => ([normal[2], 0.0, -normal[0]], [0.0, 1.0, 0.0]),
                up => ([1.0, 0.0, 0.0], [0.0, 0.0, -up]),
            };
            let corner = std::array::from_fn(|k| 0.5 + (normal[k] - u[k] - v[k]) / 2.0);
            let face = faces[direction as usize];
            Quad { tinted: face.tinted, ..whole_texture(corner, u, v, normal, face.texture) }
        };
        quads = Direction::ALL.map(of_face).to_vec();
    }
    for quad in &mut quads {
        quad.cullface = None;
        if std::mem::take(&mut quad.tinted) {
            let texels = (0..TILE * TILE).map(|i| [i % TILE, i / TILE].map(|c| (c as f32 + 0.5) / TILE as f32));
            let rgba = texels.flat_map(|uv| {
                let [r, g, b, alpha] = maker.texel(quad.texture, uv);
                let [r, g, b] = multiply([r, g, b], tint);
                [r, g, b, alpha]
            });
            let rgba = rgba.collect();
            quad.texture = maker.texture(rgba);
        }
    }
    quads
}

/// Pivots and turns, in radians, from the model to a part, then the part's boxes: the corner of
/// their image, their lowest corner and their size.
type GolemPart = (&'static [([f32; 3], [f32; 3])], &'static [((i32, i32), [f32; 3], [f32; 3])]);

const STILL: [f32; 3] = [0.0; 3];

const STANDING: [GolemPart; 6] = [
    (&[([0.0, -5.0, 0.0], STILL)], &[((0, 15), [-4.0, -6.0, -3.0], [8.0, 6.0, 6.0])]),
    (
        &[([0.0, -11.0, 0.0], STILL)],
        &[
            ((0, 0), [-4.0, -5.0, -5.0], [8.0, 5.0, 10.0]),
            ((56, 0), [-1.0, -2.0, -6.0], [2.0, 3.0, 2.0]),
            ((37, 8), [-1.0, -9.0, -1.0], [2.0, 4.0, 2.0]),
            ((37, 0), [-2.0, -13.0, -2.0], [4.0, 4.0, 4.0]),
        ],
    ),
    (&[([-4.0, -11.0, 0.0], STILL)], &[((36, 16), [-3.0, -1.0, -2.0], [3.0, 10.0, 4.0])]),
    (&[([4.0, -11.0, 0.0], STILL)], &[((50, 16), [0.0, -1.0, -2.0], [3.0, 10.0, 4.0])]),
    (&[([0.0, -5.0, 0.0], STILL)], &[((0, 27), [-4.0, 0.0, -2.0], [4.0, 5.0, 4.0])]),
    (&[([0.0, -5.0, 0.0], STILL)], &[((16, 27), [0.0, 0.0, -2.0], [4.0, 5.0, 4.0])]),
];

const RUNNING: [GolemPart; 6] = [
    (
        &[([-1.064, -5.0, 0.0], STILL), ([1.1, 0.1, 0.7], [0.1204, -0.0064, -0.0779])],
        &[((0, 15), [-4.02, -6.116, -3.5], [8.0, 6.0, 6.0])],
    ),
    (
        &[([-0.364, -10.6, -1.8], STILL)],
        &[
            ((0, 0), [-4.0, -5.1, -5.0], [8.0, 5.0, 10.0]),
            ((56, 0), [-1.02, -2.1, -6.0], [2.0, 3.0, 2.0]),
            ((37, 8), [-1.02, -9.1, -1.0], [2.0, 4.0, 2.0]),
            ((37, 0), [-2.0, -13.1, -2.0], [4.0, 4.0, 4.0]),
        ],
    ),
    (
        &[([-5.064, -11.0, 0.0], STILL), ([0.7, -0.248, -1.62], [1.0036, 0.0, 0.0])],
        &[((36, 16), [-3.052, -1.11, -2.036], [3.0, 10.0, 4.0])],
    ),
    (
        &[([2.936, -11.0, 0.0], STILL), ([0.732, 0.0, 0.0], [-0.8715, -0.0535, -0.0449])],
        &[((50, 16), [0.032, -1.1, -2.0], [3.0, 10.0, 4.0])],
    ),
    (
        &[([-3.064, -5.0, 0.0], STILL), ([1.048, 0.0, -0.9], [-0.8727, 0.0, 0.0])],
        &[((0, 27), [-1.856, -0.1, -1.09], [4.0, 5.0, 4.0])],
    ),
    (
        &[([0.936, -5.0, 0.0], STILL), ([1.0, 0.0, 0.0], [std::f32::consts::FRAC_PI_4, 0.0, 0.0])],
        &[((16, 27), [-2.088, -0.1, -2.0], [4.0, 5.0, 4.0])],
    ),
];

const SITTING: [GolemPart; 7] = [
    (
        &[([0.0, -3.0, 2.325], STILL)],
        &[((3, 19), [-3.0, -4.0, -4.525], [6.0, 1.0, 6.0]), ((0, 15), [-4.0, -3.0, -3.525], [8.0, 6.0, 6.0])],
    ),
    (
        &[([0.0, -4.0, -2.0], [0.0, 0.0, -std::f32::consts::PI])],
        &[((3, 18), [-4.0, -3.0, -2.2], [8.0, 6.0, 3.0])],
    ),
    (
        &[([0.0, -9.0, 2.125], STILL)],
        &[
            ((37, 8), [-1.0, -7.0, -3.3], [2.0, 4.0, 2.0]),
            ((37, 0), [-2.0, -11.0, -4.3], [4.0, 4.0, 4.0]),
            ((0, 0), [-4.0, -3.0, -7.325], [8.0, 5.0, 10.0]),
            ((56, 0), [-1.0, 0.0, -8.325], [2.0, 3.0, 2.0]),
        ],
    ),
    (
        &[([-4.0, -8.6, 0.525], [0.4363, 0.0, 0.0]), ([0.0, 0.0893, 0.1198], [-std::f32::consts::FRAC_PI_3, 0.0, 0.0])],
        &[((36, 16), [-3.075, -0.9733, -1.9966], [3.0, 10.0, 4.0])],
    ),
    (
        &[([4.0, -8.6, 0.625], [0.4363, 0.0, 0.0]), ([0.0, -0.0015, -0.0808], [-std::f32::consts::FRAC_PI_3, 0.0, 0.0])],
        &[((50, 16), [0.075, -1.0443, -1.8997], [3.0, 10.0, 4.0])],
    ),
    (
        &[([-2.1, -2.1, -2.075], STILL), ([0.05, -1.9, 1.075], [-std::f32::consts::FRAC_PI_2, 0.0, 0.0])],
        &[((0, 27), [-2.0, 0.975, 0.0], [4.0, 5.0, 4.0])],
    ),
    (
        &[([2.0, -2.0, -2.075], STILL), ([0.05, -2.0, 1.075], [-std::f32::consts::FRAC_PI_2, 0.0, 0.0])],
        &[((16, 27), [-2.0, 0.975, 0.0], [4.0, 5.0, 4.0])],
    ),
];

const STAR: [GolemPart; 6] = [
    STANDING[0],
    STANDING[1],
    (&[([-3.0, -10.0, 0.0], [0.0, 0.0, 1.9199])], &[((36, 16), [-1.5, -5.0, -2.0], [3.0, 10.0, 4.0])]),
    (&[([3.0, -10.0, 0.0], [0.0, 0.0, -1.9199])], &[((50, 16), [-1.5, -5.0, -2.0], [3.0, 10.0, 4.0])]),
    (&[([-2.65, -3.0, 0.01], [0.0, 0.0, 0.2618])], &[((0, 27), [-2.0, -2.5, -2.0], [4.0, 5.0, 4.0])]),
    (&[([2.65, -3.0, 0.0], [0.0, 0.0, -0.2618])], &[((16, 27), [-2.0, -2.5, -2.0], [4.0, 5.0, 4.0])]),
];

/// The statue of a copper golem, `stage` being `exposed`, `weathered`, `oxidized` or empty.
pub fn copper_golem(maker: &mut Maker, stage: &str, pose: &str, facing: [f32; 3]) -> Option<Vec<Quad>> {
    let stage = if stage.is_empty() { String::new() } else { format!("_{stage}") };
    let image = maker.image(&format!("entity/copper_golem/copper_golem{stage}"))?;
    let parts: &[GolemPart] = match pose {
        "sitting" => &SITTING,
        "running" => &RUNNING,
        "star" => &STAR,
        _ => &STANDING,
    };
    let golem = Transform::NONE.moved([0.5, 0.0, 0.5]).turned(1, 180.0 - yaw_of(facing)).turned(2, 180.0);
    let parts: Vec<(Transform, Vec<ModelBox>)> = parts
        .iter()
        .map(|(joints, boxes)| {
            let place = joints.iter().fold(golem, |place, (pivot, turn)| place.joint(*pivot, turn.map(f32::to_degrees)));
            (place, boxes.iter().map(|(image_at, min, size)| game_box(*image_at, *min, *size)).collect())
        })
        .collect();
    Some(model_quads(maker, &image, &parts))
}

/// How a hanging sign holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hanging {
    /// From a bar between walls.
    Wall,
    /// By two chains from the block above.
    Chains,
    /// By chains that meet under a thin block.
    Joined,
}

/// A hanging sign of `image`; the first two faces are the front and back of its board, at
/// [`HANGING_BOARD_FACES`].
pub fn hanging_sign(maker: &mut Maker, image: &Image, hanging: Hanging, placement: &Placement) -> Vec<Quad> {
    let mut quads = ModelBox::new((0, 12), [-7.0, 0.0, -1.0], [14.0, 10.0, 2.0]).quads(maker, image, placement);
    if hanging == Hanging::Wall {
        quads.extend(ModelBox::new((0, 0), [-8.0, 14.0, -2.0], [16.0, 2.0, 4.0]).quads(maker, image, placement));
    }
    if hanging == Hanging::Joined {
        quads.extend(ModelBox::new((14, 6), [-6.0, 10.0, 0.0], [12.0, 6.0, 0.0]).quads(maker, image, placement));
        return quads;
    }
    let half = std::f32::consts::FRAC_1_SQRT_2;
    for x in [-5.0, 5.0] {
        for (image_at, turn) in [((0, 6), half), ((6, 6), -half)] {
            let front = placement.direction([turn, 0.0, half]);
            let chain = Placement { origin: placement.point([x, 0.0, 0.0]), unit: placement.unit, ..Placement::facing(front, [0.0; 3]) };
            quads.extend(ModelBox::new(image_at, [-1.5, 10.0, 0.0], [3.0, 6.0, 0.0]).quads(maker, image, &chain));
        }
    }
    quads
}

/// Pixels `[x0, y0, x1, y1]` of the front and back of a hanging sign's board.
pub const HANGING_BOARD_FACES: [[f32; 4]; 2] = [[2.0, 14.0, 16.0, 24.0], [18.0, 14.0, 32.0, 24.0]];
