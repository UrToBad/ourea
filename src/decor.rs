//! Decorations the game draws with code rather than block models: signs and their text, banners
//! with their patterns, chests, beds, heads, pots, paintings, item frames, armour stands… They
//! are made into looks of boxes, from the jar's entity textures, and laid over the chunk's blocks.
//!
//! The first ones are blocks, some with a block entity (in the chunk); [`DRAWN_ENTITIES`] are
//! entities (in `entities/` since 1.17, in the chunk before).

use std::collections::HashMap;

use crate::armor_stand::ArmorStand;
use crate::chunk::{BlockState, Chunk};
use crate::entity_model::{self, ChestHalf, Hanging, Placement};
use crate::nbt::Tag;
use crate::palette::{Block, Kind};
use crate::schematic::state_of_compound;
use crate::sign_text::{self, Lettering, Writing};
use crate::textures::{Direction, FaceTexture, Image, Look, LookId, Maker, Parts, Quad, Shape, TILE, TextureId, Textures, TintSource, turn_quad};
use crate::transform::Transform;

const DYES: [(&str, u32); 16] = [
    ("white", 0xF9FFFE),
    ("orange", 0xF9801D),
    ("magenta", 0xC74EBD),
    ("light_blue", 0x3AB3DA),
    ("yellow", 0xFED83D),
    ("lime", 0x80C71F),
    ("pink", 0xF38BAA),
    ("gray", 0x474F52),
    ("light_gray", 0x9D9D97),
    ("cyan", 0x169C9C),
    ("purple", 0x8932B8),
    ("blue", 0x3C44AA),
    ("brown", 0x835432),
    ("green", 0x5E7C16),
    ("red", 0xB02E26),
    ("black", 0x1D1D21),
];

/// The short codes of banner patterns before 1.20.5.
const PATTERN_CODES: [(&str, &str); 40] = [
    ("b", "base"), ("bs", "stripe_bottom"), ("ts", "stripe_top"), ("ls", "stripe_left"),
    ("rs", "stripe_right"), ("cs", "stripe_center"), ("ms", "stripe_middle"), ("drs", "stripe_downright"),
    ("dls", "stripe_downleft"), ("ss", "small_stripes"), ("cr", "cross"), ("sc", "straight_cross"),
    ("bt", "triangle_bottom"), ("tt", "triangle_top"), ("bts", "triangles_bottom"), ("tts", "triangles_top"),
    ("ld", "diagonal_left"), ("rd", "diagonal_up_right"), ("lud", "diagonal_up_left"), ("rud", "diagonal_right"),
    ("mc", "circle"), ("mr", "rhombus"), ("vh", "half_vertical"), ("hh", "half_horizontal"),
    ("vhr", "half_vertical_right"), ("hhb", "half_horizontal_bottom"), ("bl", "square_bottom_left"),
    ("br", "square_bottom_right"), ("tl", "square_top_left"), ("tr", "square_top_right"), ("bo", "border"),
    ("cbo", "curly_border"), ("gra", "gradient"), ("gru", "gradient_up"), ("bri", "bricks"), ("glb", "globe"),
    ("cre", "creeper"), ("sku", "skull"), ("flo", "flower"), ("moj", "mojang"),
];

/// The entities that show, as [`entity_id`] names them.
pub const DRAWN_ENTITIES: [&str; 6] = ["armor_stand", "block_display", "cushion", "glow_item_frame", "item_frame", "painting"];

/// Blocks partly or wholly drawn by code, by the end of their names.
const DRAWN_BLOCKS: [&str; 11] = [
    "sign", "banner", "chest", "bed", "skull", "head", "decorated_pot", "shulker_box", "conduit", "copper_golem_statue",
    "bell",
];

/// Banners are drawn at two thirds of their model's size, as in the game.
const BANNER_SCALE: f32 = 2.0 / 3.0 / 16.0;

/// Lays the decorations of chunk `(chunk_x, chunk_z)` over its blocks: those of its blocks and
/// their block entities, in `root`, and `entities`.
pub fn decorate(chunk: &mut Chunk, root: &Tag, entities: &[Tag], (chunk_x, chunk_z): (i32, i32), textures: &Textures) {
    let level = root.get("Level").unwrap_or(root);
    let in_chunk = |x: i32, z: i32| {
        let (x, z) = (x - chunk_x * 16, z - chunk_z * 16);
        ((0..16).contains(&x) && (0..16).contains(&z)).then_some((x as usize, z as usize))
    };
    let mut placed: Vec<Placed> = Vec::new();

    let block_entities: HashMap<(usize, i32, usize), &Tag> = level
        .get("block_entities")
        .or_else(|| level.get("TileEntities"))
        .and_then(Tag::as_list)
        .unwrap_or_default()
        .iter()
        .filter_map(|entity| {
            let int = |key: &str| entity.get(key).and_then(Tag::as_i64).map(|v| v as i32);
            let (lx, lz) = in_chunk(int("x")?, int("z")?)?;
            Some(((lx, int("y")?, lz), entity))
        })
        .collect();
    for cell in chunk.find_blocks(|name| DRAWN_BLOCKS.iter().any(|end| name.ends_with(end))) {
        let Some((name, properties)) = chunk.state(cell.0, cell.1, cell.2) else { continue };
        let jar_look = chunk.block(cell.0, cell.1, cell.2).and_then(|(block, _)| block.look);
        let parts = block_parts(name, properties, block_entities.get(&cell).copied(), jar_look, textures);
        place_parts(&mut placed, &parts, (cell.0 as i32, cell.1, cell.2 as i32), name, false);
    }

    for entity in entities.iter().chain(level.get("Entities").and_then(Tag::as_list).unwrap_or_default()) {
        let id = entity_id(entity);
        if let Some((position, parts)) = standing_parts(&id, entity, textures) {
            let [x, y, z] = position.map(|c| c.floor() as i32);
            place_parts(&mut placed, &parts, (x - chunk_x * 16, y, z - chunk_z * 16), &format!("minecraft:{id}"), true);
            continue;
        }
        let hangs_in = hanging_position(entity);
        // Schematics may only tell where the middle of the entity is.
        let position = entity_position(entity);
        let Some([x, y, z]) = hangs_in.or_else(|| position.map(|p| p.map(|c| c.floor() as i32))) else { continue };
        match id.as_str() {
            "painting" => {
                let variant = entity
                    .get("variant")
                    .or_else(|| entity.get("Motive"))
                    .and_then(Tag::as_str)
                    .unwrap_or("")
                    .trim_start_matches("minecraft:")
                    .to_ascii_lowercase();
                let facing = entity.get("facing").or_else(|| entity.get("Facing")).and_then(Tag::as_i64).unwrap_or(0);
                let normal = horizontal_normal(facing);
                let Some((width, height)) = painting_size(textures, &variant) else { continue };
                let right = [normal[2], 0.0, -normal[0]];
                // The painting's centre, as the game places it from the block it hangs in.
                let offset = |size: usize| if size.is_multiple_of(2) { 0.5 } else { 0.0 };
                let from_block: [f32; 3] = std::array::from_fn(|k| {
                    [x, y, z][k] as f32 + 0.5 - normal[k] * 0.46875 + right[k] * offset(width) + [0.0, offset(height), 0.0][k]
                });
                let centre = if hangs_in.is_some() { from_block } else { position.map_or(from_block, |p| p.map(|c| c as f32)) };
                for column in 0..width {
                    for row in 0..height {
                        let piece: [f32; 3] = std::array::from_fn(|k| {
                            centre[k] + right[k] * (column as f32 + 0.5 - width as f32 / 2.0)
                                + [0.0, row as f32 + 0.5 - height as f32 / 2.0, 0.0][k]
                        });
                        let cell = piece.map(|c| c.floor() as i32);
                        let Some((lx, lz)) = in_chunk(cell[0], cell[2]) else { continue };
                        let local = std::array::from_fn(|k| piece[k] - cell[k] as f32);
                        let key = format!("painting {variant} {column} {row} {facing}");
                        let look = textures.made_look(&key, |maker| {
                            painting_look(maker, &variant, (column, height - 1 - row), local, normal, right)
                        });
                        placed.push(((lx, cell[1], lz), look, "minecraft:painting".to_owned(), true));
                    }
                }
            }
            "item_frame" | "glow_item_frame" => {
                let Some((lx, lz)) = in_chunk(x, z) else { continue };
                let facing = entity.get("Facing").or_else(|| entity.get("facing")).and_then(Tag::as_i64).unwrap_or(3);
                let item = entity
                    .get("Item")
                    .and_then(|item| item.get("id"))
                    .and_then(Tag::as_str)
                    .unwrap_or("")
                    .trim_start_matches("minecraft:")
                    .to_owned();
                let is_invisible = entity.get("Invisible").and_then(Tag::as_i64).unwrap_or(0) != 0;
                let key = format!("frame {id} {facing} {item} {is_invisible}");
                let look = textures.made_look(&key, |maker| frame_look(maker, &id, facing, &item, is_invisible));
                placed.push(((lx, y, lz), look, format!("minecraft:{id}"), true));
            }
            _ => {}
        }
    }

    for (cell, look, name, shares_cell) in placed {
        let Some(mut look) = look else { continue };
        let there = chunk.block(cell.0, cell.1, cell.2).map(|(block, _)| block).filter(Block::is_drawn);
        // Flowers and tall grass make way for what stands among them.
        let there = there.filter(|there| there.kind == Kind::Water || there.look.is_none_or(|look| look.shape != Shape::Cross));
        if let Some(there) = there.filter(|_| shares_cell) {
            // Carpets, slabs, other decorations: both show. Nothing shows inside full blocks.
            let Some(base_id) = there.look.filter(|base| base.shape == Shape::Model && there.kind != Kind::Water) else { continue };
            let (base, added) = (textures.look(base_id), textures.look(look));
            let both = textures.made_look(&format!("both {base_id:?} {look:?}"), |_| {
                let mut both = base.clone();
                both.quads.extend_from_slice(&added.quads);
                Some(both)
            });
            let Some(both) = both else { continue };
            look = both;
            chunk.decorate(cell, Block { look: Some(look), ..there }, name);
            continue;
        }
        let faces = textures.look(look).faces;
        // Seen from above if anything is.
        let texture = [faces[Direction::Up as usize], faces[Direction::Down as usize]]
            .map(|face| textures.texture(face.texture))
            .into_iter()
            .find(|texture| texture.rgba.chunks(4).any(|pixel| pixel[3] >= 128));
        let color = texture.map_or([128; 3], |texture| texture.average);
        let block = Block { color, kind: Kind::Solid, known: true, tree_part: false, look: Some(look) };
        chunk.decorate(cell, block, name);
    }
}

/// Places the parts of a decoration from `(x, y, z)`, in the chunk. Parts beyond the first
/// block, and all those of entities, share their cell with the block there.
fn place_parts(placed: &mut Vec<Placed>, parts: &Parts, (x, y, z): (i32, i32, i32), name: &str, is_entity: bool) {
    for (offset, look) in parts.iter() {
        let cell = (x + offset[0], y + offset[1], z + offset[2]);
        // What reaches into the next chunk is cut.
        if (0..16).contains(&cell.0) && (0..16).contains(&cell.2) {
            let shares_cell = is_entity || *offset != [0; 3];
            placed.push(((cell.0 as usize, cell.1, cell.2 as usize), Some(*look), name.to_owned(), shares_cell));
        }
    }
}

const BLOCK_BOTTOM: [f32; 3] = [0.5, 0.0, 0.5];

/// The looks of one of [`DRAWN_BLOCKS`], none when the jar draws it already.
fn block_parts(name: &str, properties: &[(String, String)], entity: Option<&Tag>, jar_look: Option<LookId>, textures: &Textures) -> Parts {
    let nothing = || Parts::from([]);
    let name = name.trim_start_matches("minecraft:");
    let property = |key: &str| properties.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
    let facing = property("facing").map(facing_normal);
    let stand = match (facing, property("rotation")) {
        (Some(normal), _) => Some(Stand::Wall(normal)),
        (None, Some(rotation)) => Some(Stand::Floor(rotation.parse().unwrap_or(0))),
        _ => None,
    };
    if name.ends_with("sign") {
        let Some(stand) = stand else { return nothing() };
        let writing = entity.map(Writing::of_sign).unwrap_or_default();
        let is_joined = property("attached") == Some("true");
        let key = format!("{name} {stand:?} {is_joined} {writing:?}");
        let jar_quads = jar_look.map(|id| textures.look(id).quads.clone());
        return textures.made_parts(&key, |maker| {
            sign_quads(maker, name, stand, is_joined, jar_quads, &writing).map(|quads| spread(maker, quads)).unwrap_or_default()
        });
    }
    let key = format!("{name} {properties:?}");
    let made = |key: &str, make: &dyn Fn(&mut Maker) -> Option<Vec<Quad>>| {
        textures.made_parts(key, |maker| make(maker).map(|quads| spread(maker, quads)).unwrap_or_default())
    };
    if name == "bell" {
        // The jar only has what holds it.
        let holder = jar_look.map(|id| textures.look(id).quads.clone()).unwrap_or_default();
        return made(&key, &|maker| Some([holder.clone(), entity_model::bell(maker)?].concat()));
    }
    if jar_look.is_some() {
        return nothing();
    }
    if name.ends_with("banner") {
        let base = DYES.iter().position(|(dye, _)| name.trim_end_matches("_banner").trim_end_matches("_wall") == *dye);
        let (Some(stand), Some(base)) = (stand, base) else { return nothing() };
        let patterns = entity.map(banner_patterns).unwrap_or_default();
        return textures.made_parts(&format!("{key} {patterns:?}"), |maker| {
            banner_quads(maker, stand, base, &patterns).map(|quads| spread(maker, quads)).unwrap_or_default()
        });
    }
    let front = facing.unwrap_or([0.0, 0.0, 1.0]);
    if name == "decorated_pot" {
        let sherds = entity.map(pot_sherds).unwrap_or_default();
        return made(&format!("{key} {sherds:?}"), &|maker| entity_model::decorated_pot(maker, &sherds, front));
    }
    if name == "conduit" {
        return made(name, &entity_model::conduit);
    }
    if let Some(color) = name.strip_suffix("shulker_box") {
        let color = Some(color.trim_end_matches('_')).filter(|color| !color.is_empty());
        return made(&key, &|maker| entity_model::shulker_box(maker, color, property("facing").unwrap_or("up")));
    }
    if let Some(stage) = name.strip_suffix("copper_golem_statue") {
        let stage = stage.trim_start_matches("waxed_").trim_end_matches('_');
        let pose = property("copper_golem_pose").unwrap_or("standing");
        return made(&key, &|maker| entity_model::copper_golem(maker, stage, pose, front));
    }
    let standing = Placement::facing(front, BLOCK_BOTTOM);
    if name.ends_with("chest") {
        let half = match property("type") {
            Some("left") => Some(ChestHalf::Left),
            Some("right") => Some(ChestHalf::Right),
            _ => None,
        };
        let image = match name.trim_start_matches("waxed_") {
            "chest" => "normal",
            "trapped_chest" => "trapped",
            "ender_chest" => "ender",
            "copper_chest" => "copper",
            "exposed_copper_chest" => "copper_exposed",
            "weathered_copper_chest" => "copper_weathered",
            "oxidized_copper_chest" => "copper_oxidized",
            _ => return nothing(),
        };
        return textures.made_parts(&key, |maker| entity_model::chest(maker, image, half, &standing).map(|quads| spread(maker, quads)).unwrap_or_default());
    }
    if let Some(color) = name.strip_suffix("_bed") {
        let is_head = property("part") == Some("head");
        return textures.made_parts(&key, |maker| entity_model::bed(maker, color, is_head, &standing).map(|quads| spread(maker, quads)).unwrap_or_default());
    }
    let Some(creature) = name.strip_suffix("_skull").or_else(|| name.strip_suffix("_head")) else { return nothing() };
    let placement = match stand {
        Some(Stand::Wall(front)) => Placement::facing(front, [0.5 - front[0] * 0.25, 0.25, 0.5 - front[2] * 0.25]),
        // Unlike signs, heads are turned by where the one placing them looks.
        Some(stand) => Placement::facing(stand.axes().0.map(|c| -c), BLOCK_BOTTOM),
        None => standing,
    };
    let creature = creature.trim_end_matches("_wall");
    textures.made_parts(&key, |maker| entity_model::head(maker, creature, &placement).map(|quads| spread(maker, quads)).unwrap_or_default())
}

/// The name of an entity, spelled as today, without `minecraft:`.
pub fn entity_id(entity: &Tag) -> String {
    let id = entity.get("id").and_then(Tag::as_str).unwrap_or("").trim_start_matches("minecraft:").to_ascii_lowercase();
    match id.as_str() {
        "armorstand" => "armor_stand".to_owned(),
        "itemframe" => "item_frame".to_owned(),
        _ => id,
    }
}

fn numbers(entity: &Tag, key: &str) -> Option<Vec<f64>> {
    entity.get(key)?.as_list()?.iter().map(Tag::as_f64).collect()
}

pub fn entity_position(entity: &Tag) -> Option<[f64; 3]> {
    numbers(entity, "Pos")?.try_into().ok()
}

/// The position and looks of an armour stand, a cushion or a block display.
fn standing_parts(id: &str, entity: &Tag, textures: &Textures) -> Option<([f64; 3], Parts)> {
    if !matches!(id, "armor_stand" | "cushion" | "block_display") {
        return None;
    }
    let position = entity_position(entity)?;
    let angle = |i: usize| numbers(entity, "Rotation").and_then(|rotation| rotation.get(i).copied()).unwrap_or(0.0);
    let yaw = angle(0).rem_euclid(360.0).round() as f32;
    // Rounded to a sixteenth of a pixel, for entities alike to share their looks.
    let origin = position.map(|c| ((c - c.floor()) * 256.0).round() as f32 / 256.0);
    let place = Transform::NONE.moved(origin);
    let parts = match id {
        "armor_stand" => {
            let stand = ArmorStand::of_entity(entity, yaw);
            if !stand.shows() {
                return Some((position, Parts::from([])));
            }
            textures.made_parts(&format!("{origin:?} {stand:?}"), |maker| {
                stand.quads(maker).map(|quads| spread(maker, place.place_all(&quads))).unwrap_or_default()
            })
        }
        "cushion" => {
            let color = match entity.get("color") {
                Some(Tag::String(color)) => color.as_str(),
                Some(number) => DYES[number.as_i64().unwrap_or(0).clamp(0, 15) as usize].0,
                None => "white",
            };
            let facing = horizontal_normal((yaw / 90.0).round() as i64);
            textures.made_parts(&format!("cushion {origin:?} {color} {facing:?}"), |maker| {
                entity_model::cushion(maker, color, facing).map(|quads| spread(maker, place.place_all(&quads))).unwrap_or_default()
            })
        }
        _ => {
            let BlockState { name, properties } = state_of_compound(entity.get("block_state")?);
            let turned = place.turned(1, -yaw).turned(0, angle(1) as f32);
            let shown = entity.get("transformation").map_or(turned, |transformation| turned.of_display(transformation));
            textures.made_parts(&format!("display {name} {properties:?} {shown:?}"), |maker| {
                let quads = entity_model::block(maker, &name, &properties);
                spread(maker, shown.place_all(&quads))
            })
        }
    };
    Some((position, parts))
}

/// Of a decorated pot: at the back, left, right and front.
fn pot_sherds(entity: &Tag) -> [String; 4] {
    // `shards` in 1.19.4.
    let list = entity.get("sherds").or_else(|| entity.get("shards")).and_then(Tag::as_list).unwrap_or_default();
    std::array::from_fn(|side| list.get(side).and_then(Tag::as_str).unwrap_or("").trim_start_matches("minecraft:").to_owned())
}

/// Shares `quads` between the blocks they reach, at most [`REACH`] away: cut at their heights,
/// and given whole to each of the blocks side by side, where only their own part is seen.
/// Leaning faces are not cut either.
fn spread(maker: &mut Maker, quads: Vec<Quad>) -> Vec<([i32; 3], Look)> {
    let mut parts = Vec::new();
    // Less than this over the edge does not count.
    const EDGE: f32 = 0.04;
    let cells: [std::ops::RangeInclusive<i32>; 3] = std::array::from_fn(|k| {
        let (low, high) = quads.iter().map(|quad| extent(quad, k)).fold((0.0, 0.0), |(low, high): (f32, f32), of| (low.min(of.0), high.max(of.1)));
        (low.floor() as i32).max(-REACH)..=(high.floor() as i32).min(REACH)
    });
    for y in cells[1].clone() {
        let layer = clip_to_block(&quads, y as f32);
        for x in cells[0].clone() {
            for z in cells[2].clone() {
                let reaches = |quad: &Quad, k: usize, cell: i32| {
                    let (low, high) = extent(quad, k);
                    let edge = if cell == 0 { 0.0 } else { EDGE };
                    high >= cell as f32 + edge && low <= (cell + 1) as f32 - edge
                };
                let moved: Vec<Quad> = layer
                    .iter()
                    .filter(|quad| reaches(quad, 0, x) && reaches(quad, 2, z))
                    .map(|quad| Quad { corner: [quad.corner[0] - x as f32, quad.corner[1], quad.corner[2] - z as f32], ..*quad })
                    .collect();
                let area = |quad: &Quad| entity_model::area(quad);
                let Some(main) = moved.iter().max_by(|a, b| area(a).total_cmp(&area(b))).map(|quad| quad.texture) else { continue };
                if let Some(mut look) = look_of_quads(maker, moved, main) {
                    // From above, the parts below show around this one.
                    let down_from_here: Vec<Quad> = quads
                        .iter()
                        .filter(|quad| quad.corner[1] <= (y + 1) as f32 + 1e-3)
                        .map(|quad| Quad { corner: [quad.corner[0] - x as f32, quad.corner[1], quad.corner[2] - z as f32], ..*quad })
                        .collect();
                    show_from_above(&mut look, seen_from_above(maker, &down_from_here));
                    parts.push(([x, y, z], look));
                }
            }
        }
    }
    parts
}

/// Block displays may be of any size: what goes further than this is left out.
const REACH: i32 = 8;

/// The lowest and highest of a face along axis `k`.
fn extent(quad: &Quad, k: usize) -> (f32, f32) {
    let ends = [0.0, quad.u[k], quad.v[k], quad.u[k] + quad.v[k]].map(|c| quad.corner[k] + c);
    (ends.iter().copied().fold(f32::MAX, f32::min), ends.iter().copied().fold(f32::MIN, f32::max))
}

/// A decoration's cell, its look, its name, and whether it leaves the block already there.
type Placed = ((usize, i32, usize), Option<LookId>, String, bool);

/// How a sign or banner stands: on the floor, turned by sixteenths of a turn from facing
/// south, or on a wall, facing away from it.
#[derive(Debug, Clone, Copy)]
enum Stand {
    Floor(u8),
    Wall([f32; 3]),
}

impl Stand {
    /// Towards the front, and to the right of someone facing it.
    fn axes(self) -> ([f32; 3], [f32; 3]) {
        let normal = match self {
            Stand::Floor(rotation) => {
                let angle = rotation as f32 * std::f32::consts::PI / 8.0;
                [-angle.sin(), 0.0, angle.cos()]
            }
            Stand::Wall(normal) => normal,
        };
        (normal, [normal[2], 0.0, -normal[0]])
    }
}

fn facing_normal(facing: &str) -> [f32; 3] {
    match facing {
        "north" => [0.0, 0.0, -1.0],
        "west" => [-1.0, 0.0, 0.0],
        "east" => [1.0, 0.0, 0.0],
        _ => [0.0, 0.0, 1.0],
    }
}

/// The 2D directions of hanging entities: south, west, north, east.
fn horizontal_normal(facing: i64) -> [f32; 3] {
    match facing.rem_euclid(4) {
        1 => [-1.0, 0.0, 0.0],
        2 => [0.0, 0.0, -1.0],
        3 => [1.0, 0.0, 0.0],
        _ => [0.0, 0.0, 1.0],
    }
}

/// The block a painting or an item frame hangs in.
fn hanging_position(entity: &Tag) -> Option<[i32; 3]> {
    if let Some(Tag::IntArray(position)) = entity.get("block_pos")
        && let [x, y, z] = position[..]
    {
        return Some([x, y, z]);
    }
    let int = |key: &str| entity.get(key).and_then(Tag::as_i64).map(|v| v as i32);
    Some([int("TileX")?, int("TileY")?, int("TileZ")?])
}

/// `(pattern, dye)` pairs, in the order they are painted.
fn banner_patterns(entity: &Tag) -> Vec<(String, usize)> {
    let list = entity.get("patterns").or_else(|| entity.get("Patterns")).and_then(Tag::as_list).unwrap_or_default();
    list.iter()
        .filter_map(|layer| {
            let dye = match layer.get("color").or_else(|| layer.get("Color"))? {
                Tag::String(name) => DYES.iter().position(|(dye, _)| dye == name)?,
                number => number.as_i64()?.clamp(0, 15) as usize,
            };
            let pattern = layer.get("pattern").or_else(|| layer.get("Pattern")).and_then(Tag::as_str)?;
            let pattern = pattern.trim_start_matches("minecraft:");
            let pattern = PATTERN_CODES.iter().find(|(code, _)| *code == pattern).map_or(pattern, |(_, name)| name);
            Some((pattern.to_owned(), dye))
        })
        .collect()
}

fn rgb(color: u32) -> [f32; 3] {
    [(color >> 16) as u8, (color >> 8) as u8, color as u8].map(|c| c as f32 / 255.0)
}

/// A rectangle from `corner` along `u` then `v`, showing the texture's `[u0, v0, u1, v1]`
/// with `v1` at `corner` (textures run downwards, `v` upwards).
fn rectangle(corner: [f32; 3], u: [f32; 3], v: [f32; 3], normal: [f32; 3], texture: TextureId, [u0, v0, u1, v1]: [f32; 4]) -> Quad {
    Quad {
        corner,
        u,
        v,
        normal,
        uv: [u0, v1],
        du: [u1 - u0, 0.0],
        dv: [0.0, v0 - v1],
        texture,
        tinted: false,
        cullface: None,
    }
}

/// A box centred on `centre`, `width` along `right`, `depth` along `normal`, from `bottom` to
/// `top`: its front and back show `front` and `back`, its sides and top `edge`.
#[allow(clippy::too_many_arguments)]
fn slab(
    centre: [f32; 3],
    (normal, right): ([f32; 3], [f32; 3]),
    (width, depth): (f32, f32),
    (bottom, top): (f32, f32),
    front: TextureId,
    back: TextureId,
    edge: TextureId,
) -> Vec<Quad> {
    let at = |side: f32, out: f32, y: f32| -> [f32; 3] {
        std::array::from_fn(|k| centre[k] + right[k] * side * width / 2.0 + normal[k] * out * depth / 2.0 + [0.0, y, 0.0][k])
    };
    let up = [0.0, top - bottom, 0.0];
    let scaled = |vector: [f32; 3], by: f32| vector.map(|c| c * by);
    let whole = [0.0, 0.0, 1.0, 1.0];
    vec![
        rectangle(at(-1.0, 1.0, bottom), scaled(right, width), up, normal, front, whole),
        rectangle(at(1.0, -1.0, bottom), scaled(right, -width), up, normal.map(|c| -c), back, whole),
        rectangle(at(1.0, 1.0, bottom), scaled(normal, -depth), up, right, edge, whole),
        rectangle(at(-1.0, -1.0, bottom), scaled(normal, depth), up, right.map(|c| -c), edge, whole),
        rectangle(at(-1.0, 1.0, top), scaled(right, width), scaled(normal, -depth), [0.0, 1.0, 0.0], edge, whole),
    ]
}

/// `main` gives the block its colour.
fn look_of_quads(maker: &mut Maker, quads: Vec<Quad>, main: TextureId) -> Option<Look> {
    if quads.is_empty() {
        return None;
    }
    let from_above = seen_from_above(maker, &quads);
    let mut look = Look {
        faces: [FaceTexture { texture: main, tinted: false }; 6],
        tint: [255; 3],
        tint_source: TintSource::Fixed,
        shape: Shape::Model,
        random_rotation: false,
        quads,
        sparse_faces: None,
        light: 0,
        stands_apart: true,
    };
    show_from_above(&mut look, from_above);
    Some(look)
}

/// The top-down view shows what stands on a block by its side, as it does flowers.
fn show_from_above(look: &mut Look, texture: TextureId) {
    for side in [Direction::Up, Direction::North] {
        look.faces[side as usize].texture = texture;
    }
}

/// What `quads` look like from above, with holes around them.
fn seen_from_above(maker: &mut Maker, quads: &[Quad]) -> TextureId {
    let mut rgba = Vec::with_capacity(TILE * TILE * 4);
    for i in 0..TILE * TILE {
        let point = [(i % TILE) as f32 + 0.5, (i / TILE) as f32 + 0.5].map(|c| c / TILE as f32);
        let mut highest = (f32::MIN, [0u8; 4]);
        for quad in quads.iter().filter(|quad| quad.normal[1] > 0.5) {
            let squared = |v: [f32; 3]| (v[0] * v[0] + v[2] * v[2]).max(1e-9);
            let along = |v: [f32; 3]| ((point[0] - quad.corner[0]) * v[0] + (point[1] - quad.corner[2]) * v[2]) / squared(v);
            let (a, b) = (along(quad.u), along(quad.v));
            if !(0.0..=1.0).contains(&a) || !(0.0..=1.0).contains(&b) || quad.corner[1] < highest.0 {
                continue;
            }
            let texel = maker.texel(quad.texture, quad.uv_at(a, b));
            if texel[3] >= 128 {
                highest = (quad.corner[1], texel);
            }
        }
        rgba.extend_from_slice(&highest.1);
    }
    maker.texture(rgba)
}

/// Keeps the parts of `quads` between heights `low` and `low + 1`, moved down into that block.
/// Those neither vertical nor horizontal are kept whole.
fn clip_to_block(quads: &[Quad], low: f32) -> Vec<Quad> {
    quads
        .iter()
        .filter_map(|quad| {
            let flat = |v: [f32; 3]| v[1].abs() < 1e-4;
            let vertical = |v: [f32; 3]| v[0].abs().max(v[2].abs()) < 1e-4;
            if !(flat(quad.u) && (flat(quad.v) || vertical(quad.v))) {
                let (bottom, top) = extent(quad, 1);
                let [x, y, z] = quad.corner;
                return (top > low + 1e-4 && bottom < low + 1.0 - 1e-4).then_some(Quad { corner: [x, y - low, z], ..*quad });
            }
            let mut quad = sign_text::upright(*quad);
            if flat(quad.v) {
                // A face between two blocks goes with the one it closes.
                let height = quad.corner[1] - quad.normal[1] * 5e-5;
                return (height >= low && height < low + 1.0).then(|| {
                    quad.corner[1] -= low;
                    quad
                });
            }
            let (bottom, height) = (quad.corner[1], quad.v[1]);
            let (from, to) = (bottom.max(low), (bottom + height).min(low + 1.0));
            if to - from < 1e-4 {
                return None;
            }
            let (b0, b1) = ((from - bottom) / height, (to - bottom) / height);
            quad.uv = [quad.uv[0] + quad.dv[0] * b0, quad.uv[1] + quad.dv[1] * b0];
            quad.dv = quad.dv.map(|c| c * (b1 - b0));
            quad.corner[1] = from - low;
            quad.v = [0.0, to - from, 0.0];
            Some(quad)
        })
        .collect()
}

/// Pixels `[x0, y0, x1, y1]` of the front and back of a sign's board.
const BOARD_FACES: [[f32; 4]; 2] = [[2.0, 2.0, 26.0, 14.0], [28.0, 2.0, 52.0, 14.0]];

const LETTERING: Lettering = Lettering { pixel: 1.0 / 96.0, line_height: 10.0, texels: 1.0 };
const HANGING_LETTERING: Lettering = Lettering { pixel: 0.9 / 64.0, line_height: 9.0, texels: 2.0 };

/// The faces of sign `name`, those of the jar when it has a model for it, written on.
fn sign_quads(
    maker: &mut Maker,
    name: &str,
    stand: Stand,
    is_joined: bool,
    jar_quads: Option<Vec<Quad>>,
    writing: &[Option<Writing>; 2],
) -> Option<Vec<Quad>> {
    let is_hanging = name.ends_with("_hanging_sign");
    let wood = name.trim_end_matches("_sign").trim_end_matches("_hanging").trim_end_matches("_wall");
    let (normal, _) = stand.axes();
    let in_jar = jar_quads.is_some();
    let (mut quads, image, faces) = match jar_quads {
        Some(quads) => {
            let image = maker.image(&format!("block/{wood}{}", if is_hanging { "_hanging_sign" } else { "_sign" }));
            (quads, image, BOARD_FACES)
        }
        None if is_hanging => {
            let image = maker.image(&format!("entity/signs/hanging/{wood}"))?;
            let hanging = match stand {
                Stand::Wall(_) => Hanging::Wall,
                _ if is_joined => Hanging::Joined,
                _ => Hanging::Chains,
            };
            let quads = entity_model::hanging_sign(maker, &image, hanging, &Placement::facing(normal, BLOCK_BOTTOM));
            (quads, Some(image), entity_model::HANGING_BOARD_FACES)
        }
        None => {
            // Before 1.14, all signs were of oak.
            let image = maker.image(&format!("entity/signs/{wood}")).or_else(|| maker.image("entity/sign"))?;
            (own_sign_quads(maker, &image, stand), Some(image), BOARD_FACES)
        }
    };
    let lettering = if is_hanging { HANGING_LETTERING } else { LETTERING };
    let (Some(image), true) = (image, writing.iter().any(Option::is_some)) else { return Some(quads) };
    for (side, writing) in writing.iter().enumerate() {
        let Some(writing) = writing else { continue };
        let towards = if side == 0 { normal } else { normal.map(|c| -c) };
        // The board is the largest face on its side.
        let board = (0..quads.len())
            .filter(|&i| (0..3).map(|k| quads[i].normal[k] * towards[k]).sum::<f32>() > 0.99)
            .max_by(|&a, &b| entity_model::area(&quads[a]).total_cmp(&entity_model::area(&quads[b])));
        let Some(board) = board else { continue };
        let face = quads.swap_remove(board);
        let pixels = if in_jar {
            let face = sign_text::upright(face);
            let (width, height) = (image.width as f32, image.height as f32);
            [face.uv[0] * width, (face.uv[1] + face.dv[1]) * height, (face.uv[0] + face.du[0]) * width, face.uv[1] * height]
        } else {
            faces[side]
        };
        quads.extend(sign_text::write_on(maker, &face, &image, pixels, writing, lettering));
    }
    Some(quads)
}

fn own_sign_quads(maker: &mut Maker, image: &Image, stand: Stand) -> Vec<Quad> {
    let front = maker.texture_from(image, (2, 2), (24, 12));
    let back = maker.texture_from(image, (28, 2), (24, 12));
    let edge = maker.texture_from(image, (0, 2), (2, 12));
    let post = maker.texture_from(image, (2, 16), (2, 14));
    let axes = stand.axes();
    let (normal, _) = axes;
    let thickness = 1.0 / 12.0;
    let pixels = |p: f32| p / 24.0;
    match stand {
        Stand::Floor(_) => {
            let mut quads = slab([0.5, 0.0, 0.5], axes, (1.0, thickness), (pixels(14.0), pixels(26.0)), front, back, edge);
            quads.extend(slab([0.5, 0.0, 0.5], axes, (thickness, thickness), (0.0, pixels(14.0)), post, post, post));
            quads
        }
        Stand::Wall(_) => {
            let from_wall = 0.5 - 1.0 / 48.0 - thickness / 2.0;
            let centre = [0.5 - normal[0] * from_wall, 0.0, 0.5 - normal[2] * from_wall];
            slab(centre, axes, (1.0, thickness), (pixels(6.5), pixels(18.5)), front, back, edge)
        }
    }
}

fn banner_quads(maker: &mut Maker, stand: Stand, base: usize, patterns: &[(String, usize)]) -> Option<Vec<Quad>> {
    let frame = maker.image("entity/banner_base").or_else(|| maker.image("entity/banner/banner_base"))?;
    // The cloth's front: 20 × 40 pixels from (1, 1), painted layer by layer.
    let mut cloth = Image { width: 20, height: 40, rgba: Vec::with_capacity(20 * 40 * 4) };
    for y in 0..40 {
        for x in 0..20 {
            cloth.rgba.extend_from_slice(&frame.pixel(1 + x, 1 + y));
        }
    }
    let layers = std::iter::once(("base".to_owned(), base)).chain(patterns.iter().cloned());
    for (pattern, dye) in layers {
        let Some(mask) = maker.image(&format!("entity/banner/{pattern}")) else { continue };
        let color = rgb(DYES[dye].1);
        for y in 0..40 {
            for x in 0..20 {
                let texel = mask.pixel(1 + x, 1 + y);
                let alpha = texel[3] as f32 / 255.0;
                let i = (y * 20 + x) * 4;
                for k in 0..3 {
                    let painted = texel[k] as f32 * color[k];
                    cloth.rgba[i + k] = (cloth.rgba[i + k] as f32 * (1.0 - alpha) + painted * alpha).round() as u8;
                }
            }
        }
    }
    let upper = maker.texture_from(&cloth, (0, 0), (20, 20));
    let lower = maker.texture_from(&cloth, (0, 20), (20, 20));
    let wood = maker.texture_from(&frame, (44, 0), (2, 42));
    let axes = stand.axes();
    let (normal, _) = axes;
    let (width, half) = (20.0 * BANNER_SCALE, 20.0 * BANNER_SCALE);
    let thickness = BANNER_SCALE;
    let (centre, cloth_top, pole) = match stand {
        Stand::Floor(_) => ([0.5, 0.0, 0.5], 42.0 * BANNER_SCALE - 2.0 * BANNER_SCALE, true),
        Stand::Wall(_) => ([0.5 - normal[0] * 0.43, 0.0, 0.5 - normal[2] * 0.43], 1.0 - 2.0 * BANNER_SCALE, false),
    };
    let cloth_centre: [f32; 3] = std::array::from_fn(|k| centre[k] + normal[k] * if pole { 1.5 * thickness } else { 0.0 });
    let mut quads = slab(cloth_centre, axes, (width, thickness), (cloth_top - half, cloth_top), upper, upper, upper);
    quads.extend(slab(cloth_centre, axes, (width, thickness), (cloth_top - 2.0 * half, cloth_top - half), lower, lower, lower));
    // The bar the cloth hangs from, and the pole of a standing banner.
    quads.extend(slab(cloth_centre, axes, (width, 2.0 * BANNER_SCALE), (cloth_top, cloth_top + 2.0 * BANNER_SCALE), wood, wood, wood));
    if pole {
        quads.extend(slab(centre, axes, (2.0 * BANNER_SCALE, 2.0 * BANNER_SCALE), (0.0, 42.0 * BANNER_SCALE), wood, wood, wood));
    }
    Some(quads)
}

/// Width and height in blocks, from the size of its image (16 pixels a block).
fn painting_size(textures: &Textures, variant: &str) -> Option<(usize, usize)> {
    let (width, height) = textures.image_size(&format!("painting/{variant}"))?;
    Some((width.div_ceil(16).max(1), height.div_ceil(16).max(1)))
}

/// One block of a painting: piece `(column, row)` from its top left, centred at `local` in
/// its block, against the wall behind `normal`.
fn painting_look(
    maker: &mut Maker,
    variant: &str,
    (column, row): (usize, usize),
    local: [f32; 3],
    normal: [f32; 3],
    right: [f32; 3],
) -> Option<Look> {
    let image = maker.image(&format!("painting/{variant}"))?;
    let tile = (image.width / image.width.div_ceil(16).max(1)).max(1);
    let picture = maker.texture_from(&image, (column * tile, row * tile), (tile, tile));
    let back = maker.image("painting/back").map(|back| maker.texture_from(&back, (0, 0), (back.width, back.height)));
    let centre = [local[0], 0.0, local[2]];
    let bottom = local[1] - 0.5;
    let quads = slab(centre, (normal, right), (1.0, 1.0 / 16.0), (bottom, bottom + 1.0), picture, back.unwrap_or(picture), back.unwrap_or(picture));
    look_of_quads(maker, quads, picture)
}

/// An item frame facing `facing` (down, up, north, south, west, east), with `item` in it.
fn frame_look(maker: &mut Maker, frame: &str, facing: i64, item: &str, is_invisible: bool) -> Option<Look> {
    let properties = [("map".to_owned(), "false".to_owned())];
    let model = maker.jar_look(&format!("minecraft:{frame}"), &properties)?;
    let mut quads = if is_invisible { Vec::new() } else { model.quads.clone() };
    let main = model.faces[0].texture;
    if !item.is_empty() {
        let texture = match maker.image(&format!("item/{item}")) {
            Some(image) => Some(maker.texture_from(&image, (0, 0), (image.width, image.width))),
            None => maker.jar_look(&format!("minecraft:{item}"), &[]).map(|look| look.faces[2].texture),
        };
        if let Some(texture) = texture {
            // Flat, before the frame's back, which lies against the south side of the block.
            let depth = 14.9 / 16.0;
            quads.push(rectangle([0.75, 0.25, depth], [-0.5, 0.0, 0.0], [0.0, 0.5, 0.0], [0.0, 0.0, -1.0], texture, [0.0, 0.0, 1.0, 1.0]));
        }
    }
    // The model faces north: turned like the blockstates of blocks that face every way.
    let (x, y) = match facing {
        0 => (90, 0),
        1 => (270, 0),
        3 => (0, 180),
        4 => (0, 270),
        5 => (0, 90),
        _ => (0, 0),
    };
    for quad in &mut quads {
        turn_quad(quad, x, y);
    }
    look_of_quads(maker, quads, main)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaning_faces_are_given_whole_to_the_blocks_they_cross() {
        let face = |u: [f32; 3], v: [f32; 3]| rectangle([0.0, 0.5, 0.0], u, v, [0.0, 0.0, 1.0], 0, [0.0, 0.0, 1.0, 1.0]);
        let leaning = face([0.8, 0.6, 0.0], [-0.6, 0.8, 0.0]);
        for (low, corner) in [(0.0, 0.5), (1.0, -0.5)] {
            let kept = clip_to_block(&[leaning], low);
            assert_eq!(kept.len(), 1);
            assert_eq!((kept[0].corner[1], kept[0].v), (corner, leaning.v));
        }
        assert!(clip_to_block(&[leaning], 2.0).is_empty());

        let upright = face([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        let kept = clip_to_block(&[upright], 1.0);
        assert_eq!((kept[0].corner[1], kept[0].v[1]), (0.0, 0.5), "upright ones are cut");

        // The top of a helmet: a hair above the edge of a block, where the views look for it.
        let level = |y: f32| Quad { normal: [0.0, 1.0, 0.0], ..rectangle([0.0, y, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0; 3], 0, [0.0, 0.0, 1.0, 1.0]) };
        for (y, low) in [(2.001, 2.0), (2.0, 1.0)] {
            assert_eq!([1.0, 2.0].map(|low| clip_to_block(&[level(y)], low).len()), [(low == 1.0) as usize, (low == 2.0) as usize], "{y}");
        }
    }

    #[test]
    fn entities_are_named_as_today() {
        let named = |id: &str| entity_id(&Tag::Compound(HashMap::from([("id".to_owned(), Tag::String(id.to_owned()))])));
        assert_eq!(["ArmorStand", "minecraft:armor_stand", "ItemFrame", "Painting"].map(named), ["armor_stand", "armor_stand", "item_frame", "painting"]);
    }
}
