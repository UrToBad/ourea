//! Armour stands: their pose, the armour they wear and what sits on their head.

use crate::entity_model::{self, Placement, game_box, mirrored, model_quads};
use crate::nbt::Tag;
use crate::textures::{Image, Maker, Quad};
use crate::transform::Transform;

/// The angles of the head, body, left arm, right arm, left leg and right leg, in degrees.
type Pose = [[f32; 3]; 6];

const LIMBS: [&str; 6] = ["Head", "Body", "LeftArm", "RightArm", "LeftLeg", "RightLeg"];
const USUAL_POSE: Pose =
    [[0.0; 3], [0.0; 3], [-10.0, 0.0, -10.0], [-15.0, 0.0, 10.0], [-1.0, 0.0, -1.0], [1.0, 0.0, 1.0]];

/// Of undyed leather.
const LEATHER: u32 = 0xA06540;

/// What shows of an armour stand; stands alike share their looks.
#[derive(Debug, Clone, PartialEq)]
pub struct ArmorStand {
    pub yaw: f32,
    is_small: bool,
    is_invisible: bool,
    has_arms: bool,
    has_base: bool,
    pose: Pose,
    /// On the feet, legs, chest and head.
    worn: [Option<Worn>; 4],
}

#[derive(Debug, Clone, PartialEq)]
struct Worn {
    /// Without `minecraft:`.
    item: String,
    dye: Option<u32>,
}

impl ArmorStand {
    pub fn of_entity(entity: &Tag, yaw: f32) -> ArmorStand {
        let flag = |key: &str| entity.get(key).and_then(Tag::as_i64).unwrap_or(0) != 0;
        let pose = std::array::from_fn(|limb| {
            let angles = entity.get("Pose").and_then(|pose| pose.get(LIMBS[limb])?.as_list());
            match angles {
                Some([x, y, z]) => [x, y, z].map(|angle| angle.as_f64().unwrap_or(0.0).round() as f32),
                _ => USUAL_POSE[limb],
            }
        });
        ArmorStand {
            yaw,
            is_small: flag("Small"),
            is_invisible: flag("Invisible"),
            has_arms: flag("ShowArms"),
            has_base: !flag("NoBasePlate"),
            pose,
            worn: std::array::from_fn(|slot| Worn::by(entity, slot)),
        }
    }

    pub fn shows(&self) -> bool {
        !self.is_invisible || self.worn.iter().any(Option::is_some)
    }

    /// Its faces, from between its feet.
    pub fn quads(&self, maker: &mut Maker) -> Option<Vec<Quad>> {
        let stand = Transform::NONE.turned(1, 180.0 - self.yaw).scaled([-1.0, -1.0, 1.0]).moved([0.0, -1.501, 0.0]);
        // Small ones keep a large head.
        let (body, head) = if self.is_small {
            (stand.scaled([0.5; 3]).moved([0.0, 1.5, 0.0]), stand.scaled([0.75; 3]).moved([0.0, 1.0, 0.0]))
        } else {
            (stand, stand)
        };
        let [of_head, of_body, of_left_arm, of_right_arm, of_left_leg, of_right_leg] = self.pose;
        let head = head.joint([0.0, 1.0, 0.0], of_head);
        let chest = body.joint([0.0; 3], of_body);
        let left_arm = body.joint([5.0, 2.0, 0.0], of_left_arm);
        let right_arm = body.joint([-5.0, 2.0, 0.0], of_right_arm);

        let mut quads = Vec::new();
        if !self.is_invisible {
            let image = maker.image("entity/armorstand/wood").or_else(|| maker.image("entity/armorstand/armorstand"))?;
            let left_leg = body.joint([1.9, 12.0, 0.0], of_left_leg);
            let right_leg = body.joint([-1.9, 12.0, 0.0], of_right_leg);
            let mut parts = vec![
                (head, vec![game_box((0, 0), [-1.0, -7.0, -1.0], [2.0, 7.0, 2.0])]),
                (
                    chest,
                    vec![
                        game_box((0, 26), [-6.0, 0.0, -1.5], [12.0, 3.0, 3.0]),
                        game_box((16, 0), [-3.0, 3.0, -1.0], [2.0, 7.0, 2.0]),
                        game_box((48, 16), [1.0, 3.0, -1.0], [2.0, 7.0, 2.0]),
                        game_box((0, 48), [-4.0, 10.0, -1.0], [8.0, 2.0, 2.0]),
                    ],
                ),
                (right_leg, vec![game_box((8, 0), [-1.0, 0.0, -1.0], [2.0, 11.0, 2.0])]),
                mirrored(left_leg, game_box((40, 16), [-1.0, 0.0, -1.0], [2.0, 11.0, 2.0])),
            ];
            if self.has_arms {
                parts.push((right_arm, vec![game_box((24, 0), [-2.0, -2.0, -1.0], [2.0, 12.0, 2.0])]));
                parts.push(mirrored(left_arm, game_box((32, 16), [0.0, -2.0, -1.0], [2.0, 12.0, 2.0])));
            }
            if self.has_base {
                // It does not turn with the stand.
                let base = body.joint([0.0, 12.0, 0.0], [0.0, -self.yaw, 0.0]);
                parts.push((base, vec![game_box((0, 32), [-6.0, 11.0, -6.0], [12.0, 1.0, 12.0])]));
            }
            quads.extend(model_quads(maker, &image, &parts));
        }

        for (slot, worn) in self.worn.iter().enumerate() {
            let Some(worn) = worn else { continue };
            let Some(image) = worn.armor(maker, slot == 1) else {
                if slot == 3 {
                    quads.extend(worn.on_head(maker, head));
                }
                continue;
            };
            let grown = if slot == 1 { 0.5 } else { 1.0 };
            let trunk = || (chest, vec![game_box((16, 16), [-4.0, 0.0, -2.0], [8.0, 12.0, 4.0]).grown(grown)]);
            let legs = || {
                let leg = game_box((0, 16), [-2.0, 0.0, -2.0], [4.0, 12.0, 4.0]).grown(grown - 0.1);
                let [left, right] = [(1.9, of_left_leg), (-1.9, of_right_leg)].map(|(x, turn)| body.joint([x, 11.0, 0.0], turn));
                [(right, vec![leg]), mirrored(left, leg)]
            };
            let parts = match slot {
                0 => legs().to_vec(),
                1 => [vec![trunk()], legs().to_vec()].concat(),
                2 => {
                    let arm = |x: f32| game_box((40, 16), [x, -2.0, -2.0], [4.0, 12.0, 4.0]).grown(grown);
                    vec![trunk(), (right_arm, vec![arm(-3.0)]), mirrored(left_arm, arm(-1.0))]
                }
                _ => {
                    let helmet = game_box((0, 0), [-4.0, -8.0, -4.0], [8.0, 8.0, 8.0]);
                    vec![(head, vec![helmet.grown(grown), helmet.from_image((32, 0)).grown(grown + 0.5)])]
                }
            };
            quads.extend(model_quads(maker, &image, &parts));
        }
        Some(quads)
    }
}

impl Worn {
    /// `slot` goes from the feet to the head.
    fn by(entity: &Tag, slot: usize) -> Option<Worn> {
        let kept = entity.get("equipment").and_then(|worn| worn.get(["feet", "legs", "chest", "head"][slot]));
        // `ArmorItems` before 1.21.5, `Equipment`, after what is in hand, before 1.9.
        let old = || entity.get("ArmorItems")?.as_list()?.get(slot);
        let older = || entity.get("Equipment")?.as_list()?.get(slot + 1);
        let item = kept.or_else(old).or_else(older)?;
        let id = item.get("id").and_then(Tag::as_str)?.trim_start_matches("minecraft:");
        let dye = || {
            let color = match item.get("components").and_then(|kept| kept.get("minecraft:dyed_color")) {
                Some(color) => color.get("rgb").unwrap_or(color),
                None => item.get("tag")?.get("display")?.get("color")?,
            };
            Some(color.as_i64()? as u32 & 0xFF_FFFF)
        };
        (!id.is_empty() && id != "air").then(|| Worn { item: id.to_owned(), dye: dye() })
    }

    /// The image it wraps the body in, if it is armour.
    fn armor(&self, maker: &mut Maker, is_leggings: bool) -> Option<Image> {
        let (material, piece) = self.item.rsplit_once('_')?;
        if !matches!(piece, "helmet" | "chestplate" | "leggings" | "boots") {
            return None;
        }
        let material = if material == "golden" { "gold" } else { material };
        let (layer, old_layer) = if is_leggings { ("humanoid_leggings", 2) } else { ("humanoid", 1) };
        let new_name = if material == "turtle" { "turtle_scute" } else { material };
        let mut image = maker
            .image(&format!("entity/equipment/{layer}/{new_name}"))
            .or_else(|| maker.image(&format!("models/armor/{material}_layer_{old_layer}")))?;
        if material == "leather" {
            let dye = self.dye.unwrap_or(LEATHER).to_be_bytes();
            for pixel in image.rgba.chunks_mut(4) {
                (0..3).for_each(|k| pixel[k] = (pixel[k] as u16 * dye[k + 1] as u16 / 255) as u8);
            }
            let overlay = maker
                .image(&format!("entity/equipment/{layer}/leather_overlay"))
                .or_else(|| maker.image(&format!("models/armor/leather_layer_{old_layer}_overlay")));
            for (pixel, over) in image.rgba.chunks_mut(4).zip(overlay.iter().flat_map(|overlay| overlay.rgba.chunks(4))) {
                if over[3] >= 128 {
                    pixel.copy_from_slice(over);
                }
            }
        }
        Some(image)
    }

    /// Heads and blocks, the only other things that show on a head.
    fn on_head(&self, maker: &mut Maker, head: Transform) -> Vec<Quad> {
        if let Some(creature) = self.item.strip_suffix("_skull").or_else(|| self.item.strip_suffix("_head")) {
            let placement = Placement::facing([0.0, 0.0, 1.0], [0.0; 3]);
            let quads = entity_model::head(maker, creature, &placement).unwrap_or_default();
            return head.scaled([1.1875, -1.1875, -1.1875]).place_all(&quads);
        }
        let facing = [("facing".to_owned(), "north".to_owned())];
        let quads = entity_model::block(maker, &format!("minecraft:{}", self.item), &facing);
        let placed = head.moved([0.0, -0.25, 0.0]).turned(1, 180.0).scaled([0.625, -0.625, -0.625]).moved([-0.5; 3]);
        placed.place_all(&quads)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snbt;

    #[test]
    fn what_stands_wear_is_read_in_every_version() {
        let worn = |text: &str| ArmorStand::of_entity(&snbt::parse(text).unwrap(), 0.0).worn;
        let boots = Some(Worn { item: "leather_boots".into(), dye: Some(0x3C44AA) });
        let helmet = Some(Worn { item: "iron_helmet".into(), dye: None });
        let expected = [boots, None, None, helmet];
        for text in [
            r#"{equipment:{feet:{id:"minecraft:leather_boots",components:{"minecraft:dyed_color":3949738}},head:{id:"minecraft:iron_helmet"},mainhand:{id:"minecraft:stick"}}}"#,
            r#"{ArmorItems:[{id:"minecraft:leather_boots",components:{"minecraft:dyed_color":{rgb:3949738}}},{},{},{id:"minecraft:iron_helmet"}]}"#,
            r#"{Equipment:[{id:"minecraft:stick"},{id:"minecraft:leather_boots",tag:{display:{color:3949738}}},{},{},{id:"minecraft:iron_helmet"}]}"#,
        ] {
            assert_eq!(worn(text), expected, "{text}");
        }
    }

    #[test]
    fn stands_may_be_posed_and_hidden() {
        let stand = |text: &str| ArmorStand::of_entity(&snbt::parse(text).unwrap(), 0.0);
        let posed = stand("{Pose:{Head:[10f,0f,5.2f]}}");
        assert_eq!((posed.pose[0], posed.pose[2]), ([10.0, 0.0, 5.0], USUAL_POSE[2]));
        assert!(posed.shows());
        assert!(!stand("{Invisible:1b}").shows());
        assert!(stand(r#"{Invisible:1b,equipment:{head:{id:"minecraft:stone"}}}"#).shows());
    }
}
