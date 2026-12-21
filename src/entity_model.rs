//! Models the game builds in its code out of boxes: chests, beds, heads, armour stands and
//! hanging signs. Each box takes its six faces from one image, laid out as if unfolded:
//!
//! ```text
//!        ┌───────┬────────┐
//!        │  top  │ bottom │
//! ┌──────┼───────┼──────┬─┴─────┐
//! │ side │ front │ side │ back  │
//! └──────┴───────┴──────┴───────┘
//! ```

use crate::textures::{Image, Maker, Quad, TextureId};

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
    /// Top left corner of its unfolded faces.
    pub image_at: (usize, usize),
    pub wrap: Wrap,
    /// How far the box is blown up without its image growing, for hats.
    pub grown: f32,
}

impl ModelBox {
    pub fn new(image_at: (usize, usize), min: [f32; 3], size: [f32; 3]) -> ModelBox {
        ModelBox { min, max: std::array::from_fn(|k| min[k] + size[k]), image_at, wrap: Wrap::Upright, grown: 0.0 }
    }

    pub fn wrapped(self, wrap: Wrap) -> ModelBox {
        ModelBox { wrap, ..self }
    }

    pub fn grown(self, grown: f32) -> ModelBox {
        ModelBox { grown, ..self }
    }

    /// The box's faces; those of no area are left out.
    pub fn quads(&self, maker: &mut Maker, image: &Image, placement: &Placement) -> Vec<Quad> {
        let axes = self.wrap.axes();
        let side = |axis: [f32; 3]| (0..3).map(|k| axis[k].abs() * (self.max[k] - self.min[k])).sum::<f32>();
        let [w, h, d] = axes.map(|axis| side(axis).round() as usize);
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

/// An armour stand in its usual pose, its origin between its feet.
pub fn armor_stand(maker: &mut Maker, has_arms: bool, has_base: bool, placement: &Placement) -> Option<Vec<Quad>> {
    let image = maker.image("entity/armorstand/wood").or_else(|| maker.image("entity/armorstand/armorstand"))?;
    let mut boxes = vec![
        ModelBox::new((0, 0), [-1.0, 23.0, -1.0], [2.0, 7.0, 2.0]),
        ModelBox::new((0, 26), [-6.0, 21.0, -1.5], [12.0, 3.0, 3.0]),
        ModelBox::new((16, 0), [-3.0, 14.0, -1.0], [2.0, 7.0, 2.0]),
        ModelBox::new((48, 16), [1.0, 14.0, -1.0], [2.0, 7.0, 2.0]),
        ModelBox::new((0, 48), [-4.0, 12.0, -1.0], [8.0, 2.0, 2.0]),
        ModelBox::new((8, 0), [-2.9, 1.0, -1.0], [2.0, 11.0, 2.0]),
        ModelBox::new((40, 16), [0.9, 1.0, -1.0], [2.0, 11.0, 2.0]),
    ];
    if has_arms {
        boxes.push(ModelBox::new((24, 0), [-7.0, 12.0, -1.0], [2.0, 12.0, 2.0]));
        boxes.push(ModelBox::new((32, 16), [5.0, 12.0, -1.0], [2.0, 12.0, 2.0]));
    }
    if has_base {
        boxes.push(ModelBox::new((0, 32), [-6.0, 0.0, -6.0], [12.0, 1.0, 12.0]));
    }
    Some(boxes.iter().flat_map(|part| part.quads(maker, &image, placement)).collect())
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
