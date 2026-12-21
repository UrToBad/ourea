//! Block colours, as seen from above.
//!
//! Colours roughly average the vanilla textures. The hundreds of derived blocks (stairs, slabs,
//! dyed blocks…) are matched by the words in their name: `red_concrete_stairs` takes the red dye,
//! `spruce_slab` the spruce planks. Blocks left without a colour are flagged with `known == false`.
//!
//! With the game's textures ([`crate::textures`]), blocks left without a colour take the mean
//! colour of their texture.

use crate::textures::{LookId, Shape};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Seen through: air, small plants, torches…
    Invisible,
    /// Water and underwater plants.
    Water,
    Solid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Block {
    pub color: [u8; 3],
    pub kind: Kind,
    pub known: bool,
    /// Leaves, logs and other parts of (giant) trees, which stand above the real ground.
    pub tree_part: bool,
    /// Set when the game's textures are loaded.
    pub look: Option<LookId>,
}

impl Block {
    /// Air and the like are not drawn; small plants and torches are, with the game's textures.
    pub fn is_drawn(&self) -> bool {
        self.kind != Kind::Invisible || self.look.is_some()
    }

    /// Drawn as two crossed planes in 3D: flowers, saplings, grass tufts.
    pub fn is_cross(&self) -> bool {
        self.look.is_some_and(|look| look.shape == Shape::Cross)
    }
}

pub const WATER_COLOR: [u8; 3] = [63, 118, 228];

const fn solid(r: u8, g: u8, b: u8) -> Block {
    Block { color: [r, g, b], kind: Kind::Solid, known: true, tree_part: false, look: None }
}

const fn solid_color(color: [u8; 3]) -> Block {
    solid(color[0], color[1], color[2])
}

const INVISIBLE: Block = Block { color: [0, 0, 0], kind: Kind::Invisible, known: true, tree_part: false, look: None };
const WATER: Block = Block { color: WATER_COLOR, kind: Kind::Water, known: true, tree_part: false, look: None };
pub const AIR: Block = INVISIBLE;
const UNKNOWN: Block = Block { color: [128, 128, 128], kind: Kind::Solid, known: false, tree_part: false, look: None };

/// Longest names first, so that `light_gray` matches before `gray`.
const DYE_COLORS: [(&str, [u8; 3]); 16] = [
    ("light_blue", [58, 175, 217]),
    ("light_gray", [142, 142, 134]),
    ("magenta", [189, 68, 179]),
    ("orange", [240, 118, 19]),
    ("yellow", [248, 197, 39]),
    ("purple", [121, 42, 172]),
    ("white", [233, 236, 236]),
    ("brown", [114, 71, 40]),
    ("green", [84, 109, 27]),
    ("black", [20, 21, 25]),
    ("lime", [112, 185, 25]),
    ("pink", [237, 141, 172]),
    ("gray", [62, 68, 71]),
    ("cyan", [21, 137, 145]),
    ("blue", [53, 57, 157]),
    ("red", [160, 39, 34]),
];

/// Longest names first, so that `dark_oak` matches before `oak`.
const PLANK_COLORS: [(&str, [u8; 3]); 13] = [
    ("dark_oak", [66, 43, 20]),
    ("pale_oak", [227, 217, 213]),
    ("mangrove", [117, 54, 48]),
    ("crimson", [101, 48, 70]),
    ("warped", [43, 104, 99]),
    ("bamboo", [193, 173, 80]),
    ("cherry", [226, 178, 172]),
    ("spruce", [114, 84, 48]),
    ("acacia", [168, 90, 50]),
    ("jungle", [160, 115, 80]),
    ("poplar", [149, 137, 127]),
    ("birch", [192, 175, 121]),
    ("oak", [162, 130, 78]),
];

/// Blocks whose slabs, stairs, walls and bricks share a colour, found by a part of their name:
/// the most precise first.
const FAMILY_COLORS: [(&str, [u8; 3]); 18] = [
    ("potent_sulfur", [211, 208, 97]),
    ("sulfur", [188, 171, 94]),
    ("cinnabar_brick", [148, 55, 53]),
    ("polished_cinnabar", [152, 57, 55]),
    ("chiseled_cinnabar", [146, 55, 54]),
    ("cinnabar", [151, 82, 78]),
    ("resin_brick", [205, 88, 24]),
    ("dark_prismarine", [51, 91, 75]),
    ("end_stone", [219, 222, 158]),
    ("diorite", [190, 190, 191]),
    ("granite", [152, 105, 87]),
    ("purpur", [169, 125, 169]),
    ("amethyst", [133, 97, 191]),
    ("sculk_sensor", [7, 70, 84]),
    ("sculk_shrieker", [30, 54, 55]),
    ("sculk", [13, 27, 33]),
    ("potted_", [124, 68, 53]),
    ("flower_pot", [124, 68, 53]),
];

/// `id` may belong to a mod (`some_mod:peat_grass_block`): it goes through the same name rules.
pub fn lookup(id: &str) -> Block {
    let name = id.split_once(':').map_or(id, |(_, name)| name);
    let block = known_block(name).or_else(|| guess_from_name(name)).unwrap_or(UNKNOWN);
    Block { tree_part: block.kind == Kind::Solid && is_tree_part(name), ..block }
}

fn is_tree_part(name: &str) -> bool {
    ["_leaves", "_log", "_wood", "_stem", "_hyphae", "mushroom_block", "_roots"]
        .iter()
        .any(|suffix| name.ends_with(suffix))
        || name == "bamboo"
}

fn known_block(name: &str) -> Option<Block> {
    Some(match name {
        "air" | "cave_air" | "void_air" | "barrier" | "light" | "structure_void" => INVISIBLE,
        // `grass` was renamed `short_grass` in 1.20.3.
        "grass" | "short_grass" | "tall_grass" | "fern" | "large_fern" | "dead_bush" | "short_dry_grass"
        | "tall_dry_grass" | "bush" | "leaf_litter" | "vine" | "glow_lichen" | "sculk_vein"
        | "torch" | "wall_torch" | "soul_torch" | "soul_wall_torch" | "redstone_torch"
        | "redstone_wall_torch" | "redstone_wire" | "tripwire" | "tripwire_hook" | "lever"
        | "ladder" | "rail" | "powered_rail" | "detector_rail" | "activator_rail"
        | "cobweb" | "string" | "nether_portal" | "end_gateway" | "fire" | "soul_fire"
        | "brown_mushroom" | "red_mushroom" | "shelf_mushroom" | "copper_torch" | "copper_wall_torch"
        | "firefly_bush" | "resin_clump" | "pale_hanging_moss" | "hanging_roots" | "nether_sprouts"
        | "cave_vines" | "cave_vines_plant" | "weeping_vines" | "weeping_vines_plant"
        | "twisting_vines" | "twisting_vines_plant" | "item_frame" | "glow_item_frame" => INVISIBLE,

        "water" | "bubble_column" | "seagrass" | "tall_seagrass" | "kelp" | "kelp_plant" => WATER,
        "lava" => solid(207, 92, 20),

        // Soils
        "grass_block" => solid(95, 159, 53),
        "dirt" => solid(134, 96, 67),
        "coarse_dirt" => solid(119, 85, 59),
        "rooted_dirt" => solid(144, 103, 76),
        "podzol" => solid(91, 63, 24),
        "mycelium" => solid(111, 99, 105),
        "dirt_path" => solid(148, 122, 65),
        "farmland" => solid(82, 44, 15),
        "mud" => solid(60, 57, 60),
        "moss_block" | "moss_carpet" => solid(89, 109, 45),
        "pale_moss_block" | "pale_moss_carpet" => solid(107, 113, 105),
        "clay" => solid(160, 166, 179),
        "gravel" | "suspicious_gravel" => solid(131, 127, 126),
        "sand" | "suspicious_sand" => solid(219, 207, 163),
        "red_sand" => solid(190, 102, 33),
        "snow" | "snow_block" | "powder_snow" => solid(249, 254, 254),
        "muddy_mangrove_roots" => solid(68, 58, 48),
        "ice" | "frosted_ice" => solid(145, 183, 253),
        "packed_ice" => solid(141, 180, 250),
        "blue_ice" => solid(116, 167, 253),

        // Stones
        "stone" => solid(125, 125, 125),
        "cobblestone" => solid(127, 127, 127),
        "mossy_cobblestone" => solid(110, 118, 94),
        "granite" => solid(149, 103, 85),
        "diorite" => solid(188, 188, 188),
        "andesite" => solid(136, 136, 136),
        "deepslate" => solid(80, 80, 82),
        "tuff" => solid(108, 109, 102),
        "calcite" => solid(223, 224, 220),
        "bedrock" => solid(85, 85, 85),
        "obsidian" | "crying_obsidian" => solid(15, 10, 24),
        "terracotta" => solid(152, 94, 67),
        "magma_block" => solid(142, 63, 31),

        // Nether and End
        "netherrack" => solid(97, 38, 38),
        "soul_sand" => solid(81, 62, 50),
        "soul_soil" => solid(75, 57, 46),
        "basalt" | "polished_basalt" | "smooth_basalt" => solid(80, 81, 86),
        "blackstone" => solid(42, 36, 41),
        "crimson_nylium" => solid(130, 31, 31),
        "warped_nylium" => solid(43, 114, 101),
        "nether_wart_block" => solid(114, 2, 2),
        "warped_wart_block" => solid(22, 119, 121),
        "glowstone" => solid(171, 131, 84),
        "ancient_debris" => solid(94, 66, 58),
        "nether_quartz_ore" => solid(117, 65, 62),
        "nether_gold_ore" => solid(115, 54, 42),
        "nether_wart" => solid(117, 18, 21),
        "shroomlight" => solid(240, 146, 70),
        "respawn_anchor" => solid(33, 21, 52),
        "bone_block" => solid(229, 225, 207),
        "ochre_froglight" => solid(245, 233, 181),
        "pearlescent_froglight" => solid(235, 224, 228),
        "verdant_froglight" => solid(211, 234, 208),
        "chorus_plant" => solid(93, 57, 93),
        "chorus_flower" => solid(151, 120, 151),
        "end_rod" => solid(207, 198, 187),
        "end_portal" => solid(12, 16, 24),
        "end_portal_frame" => solid(91, 120, 97),
        "dragon_egg" => solid(12, 9, 15),

        "birch_log" | "birch_wood" => solid(216, 215, 210),
        "creaking_heart" => solid(149, 84, 49),
        "resin_block" => solid(217, 99, 25),

        // Leaves, without biome tint for now
        "oak_leaves" => solid(55, 95, 30),
        "birch_leaves" => solid(80, 106, 47),
        "spruce_leaves" => solid(48, 80, 48),
        "jungle_leaves" => solid(48, 113, 20),
        "acacia_leaves" => solid(60, 100, 25),
        "dark_oak_leaves" => solid(40, 80, 20),
        "mangrove_leaves" => solid(60, 110, 30),
        "cherry_leaves" => solid(229, 172, 194),
        "azalea_leaves" => solid(90, 117, 44),
        "flowering_azalea_leaves" => solid(100, 111, 61),
        "pale_oak_leaves" => solid(160, 166, 155),

        // Plants
        "lily_pad" => solid(32, 128, 48),
        "sugar_cane" => solid(148, 192, 101),
        "cactus" => solid(85, 127, 43),
        "pumpkin" => solid(198, 118, 24),
        "melon" => solid(111, 145, 30),
        "petrified_oak_slab" => solid(162, 130, 78),
        "hay_block" => solid(166, 136, 38),
        "wheat" => solid(170, 150, 60),
        "carrots" | "potatoes" | "beetroots" => solid(70, 140, 40),
        "dandelion" | "sunflower" => solid(255, 236, 79),
        "golden_dandelion" => solid(230, 160, 40),
        "wildflowers" => solid(237, 213, 117),
        "cactus_flower" => solid(209, 120, 135),
        "closed_eyeblossom" => solid(108, 98, 101),
        "open_eyeblossom" => solid(214, 130, 60),
        "red_shrub" => solid(121, 35, 21),
        "wither_rose" => solid(41, 44, 23),
        "pitcher_plant" | "pitcher_crop" => solid(104, 126, 93),
        "torchflower_crop" => solid(28, 97, 67),
        "sweet_berry_bush" => solid(42, 89, 56),
        "bamboo" => solid(93, 144, 19),
        "mangrove_propagule" => solid(96, 174, 83),
        "azalea" | "flowering_azalea" => solid(105, 123, 52),
        "big_dripleaf" | "small_dripleaf" | "spore_blossom" => solid(108, 138, 50),
        "cocoa" => solid(133, 134, 62),
        "sea_pickle" => solid(90, 97, 39),
        "frogspawn" => solid(110, 95, 86),
        "dried_kelp_block" => solid(50, 58, 38),
        "sponge" => solid(195, 192, 74),
        "wet_sponge" => solid(171, 181, 70),
        "poppy" | "rose_bush" | "red_tulip" => solid(237, 48, 44),
        "blue_orchid" | "cornflower" => solid(42, 122, 228),
        "allium" | "lilac" => solid(190, 137, 236),
        "azure_bluet" | "oxeye_daisy" | "lily_of_the_valley" | "white_tulip" => solid(240, 240, 230),
        "orange_tulip" | "torchflower" => solid(241, 128, 35),
        "pink_tulip" | "peony" | "pink_petals" => solid(236, 160, 200),
        "red_mushroom_block" => solid(200, 46, 45),
        "brown_mushroom_block" => solid(149, 111, 81),
        "mushroom_stem" => solid(203, 196, 185),

        // Built and utility blocks
        "chest" | "trapped_chest" | "barrel" => solid(160, 110, 40),
        "ender_chest" => solid(24, 40, 40),
        "crafting_table" => solid(120, 80, 45),
        "furnace" | "blast_furnace" | "smoker" | "dispenser" | "dropper" => solid(110, 110, 110),
        "bookshelf" | "chiseled_bookshelf" => solid(117, 94, 59),
        "enchanting_table" => solid(130, 40, 40),
        "iron_bars" | "chain" => solid(110, 112, 110),
        "anvil" | "chipped_anvil" | "damaged_anvil" | "cauldron" => solid(72, 72, 72),
        "gold_block" => solid(246, 208, 61),
        "iron_block" => solid(220, 220, 220),
        "diamond_block" => solid(98, 219, 214),
        "emerald_block" => solid(42, 203, 87),
        "lapis_block" => solid(30, 67, 140),
        "redstone_block" => solid(175, 24, 5),
        "coal_block" => solid(16, 15, 15),
        "slime_block" => solid(111, 192, 91),
        "honey_block" => solid(251, 185, 52),
        "sea_lantern" => solid(172, 199, 190),
        "lantern" | "soul_lantern" | "campfire" | "soul_campfire" => solid(110, 90, 60),
        "tnt" => solid(200, 50, 40),
        "jack_o_lantern" | "carved_pumpkin" => solid(214, 140, 40),
        "straw_bed" => solid(151, 123, 25),
        "tinted_glass" => solid(46, 34, 52),
        "beacon" | "conduit" => solid(140, 205, 210),
        "netherite_block" => solid(66, 61, 63),
        "raw_gold_block" => solid(221, 169, 46),
        "raw_iron_block" => solid(166, 135, 107),
        "honeycomb_block" => solid(229, 148, 29),
        "bee_nest" | "beehive" => solid(190, 152, 82),
        "cake" => solid(248, 222, 214),
        "target" => solid(226, 170, 157),
        "repeater" | "comparator" => solid(160, 157, 156),
        "redstone_lamp" => solid(95, 54, 30),
        "piston" | "sticky_piston" | "moving_piston" | "observer" => solid(97, 96, 96),
        "hopper" | "iron_chain" | "heavy_core" => solid(54, 56, 62),
        "lava_cauldron" | "water_cauldron" | "powder_snow_cauldron" => solid(73, 72, 74),
        "iron_door" | "iron_trapdoor" => solid(200, 199, 199),
        "lectern" | "loom" | "daylight_detector" | "scaffolding" => solid(152, 124, 84),
        "fletching_table" => solid(197, 180, 133),
        "cartography_table" | "composter" | "jukebox" | "note_block" | "bell" => solid(98, 70, 46),
        "smithing_table" => solid(57, 58, 70),
        "brewing_stand" | "crafter" => solid(122, 108, 92),
        "shulker_box" => solid(140, 98, 140),
        "decorated_pot" => solid(138, 76, 56),
        "spawner" | "trial_spawner" | "vault" => solid(48, 62, 78),
        "turtle_egg" => solid(228, 226, 191),
        "sniffer_egg" => solid(135, 105, 67),
        "dried_ghast" => solid(159, 145, 145),
        "jigsaw" | "structure_block" => solid(60, 50, 62),
        "test_block" | "test_instance_block" => solid(128, 150, 118),
        "command_block" | "chain_command_block" | "repeating_command_block" => solid(181, 136, 108),

        _ => return None,
    })
}

fn guess_from_name(name: &str) -> Option<Block> {
    if let Some(&(_, color)) = FAMILY_COLORS.iter().find(|(part, _)| name.contains(part)) {
        return Some(solid_color(color));
    }
    // 26.3 poplar leaves carry their colour variant in their name.
    if name.contains("poplar") && name.contains("leaves") {
        return Some(if name.contains("red") {
            solid(178, 52, 34)
        } else if name.contains("yellow") {
            solid(222, 176, 40)
        } else {
            solid(214, 112, 36)
        });
    }
    if name.ends_with("_leaves") {
        return Some(solid(55, 95, 30));
    }
    // Soils and grasses of biome mods.
    if name.ends_with("grass_block") {
        return Some(solid(95, 159, 53));
    }
    if name.ends_with("_grass") || name.ends_with("_fern") {
        return Some(INVISIBLE);
    }
    if name.contains("podzol") {
        return Some(solid(91, 63, 24));
    }
    // Whole words: a repeater is not made of peat.
    if name.ends_with("dirt") || name.ends_with("_mud") || name.split('_').any(|word| word == "peat" || word == "silt") {
        return Some(solid(134, 96, 67));
    }
    if name.ends_with("mushroom_block") {
        return Some(solid(149, 111, 81));
    }
    if name.contains("daisy") {
        return Some(solid(240, 240, 230));
    }
    if name.contains("coral") {
        return Some(if name.starts_with("dead_") {
            solid(124, 118, 114)
        } else if name.contains("tube") {
            solid(49, 87, 206)
        } else if name.contains("bubble") {
            solid(165, 26, 162)
        } else if name.contains("fire") {
            solid(163, 35, 46)
        } else if name.contains("horn") {
            solid(216, 199, 66)
        } else {
            solid(207, 91, 159)
        });
    }
    if name.ends_with("_flower") || name.ends_with("_sapling") || name.ends_with("_tulip") {
        return Some(solid(110, 150, 60));
    }
    if name.ends_with("_carpet") || name.contains("wool") || name.contains("concrete")
        || name.contains("terracotta") || name.contains("stained_glass")
        || name.ends_with("_bed") || name.ends_with("_banner") || name.contains("shulker_box")
    {
        if let Some(&(_, dye)) = DYE_COLORS.iter().find(|(dye, _)| name.starts_with(dye)) {
            const TERRACOTTA: [u8; 3] = [152, 94, 67];
            let dulled_by_terracotta = if name.contains("terracotta") { mix(dye, TERRACOTTA, 0.45) } else { dye };
            return Some(solid_color(dulled_by_terracotta));
        }
    }
    // Without its bark, a trunk is the colour of its planks.
    if let Some(bare) = name.strip_prefix("stripped_")
        && let Some(&(_, planks)) = PLANK_COLORS.iter().find(|(wood, _)| bare.starts_with(wood))
    {
        return Some(solid_color(planks));
    }
    if name.ends_with("_log") || name.ends_with("_wood") || name.ends_with("_stem") || name.ends_with("_hyphae") {
        return Some(solid(102, 81, 49));
    }
    if let Some(&(_, planks)) = PLANK_COLORS.iter().find(|(wood, _)| name.starts_with(wood)) {
        return Some(solid_color(planks));
    }
    if name.contains("deepslate") {
        return Some(solid(80, 80, 82));
    }
    if name.contains("copper") || name.contains("lightning_rod") {
        return Some(if name.contains("oxidized") {
            solid(82, 162, 132)
        } else if name.contains("weathered") {
            solid(108, 153, 110)
        } else if name.contains("exposed") {
            solid(161, 125, 103)
        } else {
            solid(192, 107, 79)
        });
    }
    if name.contains("sandstone") {
        return Some(if name.contains("red_sandstone") { solid(186, 99, 29) } else { solid(216, 203, 155) });
    }
    if name.contains("quartz") {
        return Some(solid(235, 229, 222));
    }
    if name.contains("prismarine") {
        return Some(solid(99, 156, 151));
    }
    if name.contains("nether_brick") {
        return Some(solid(44, 22, 26));
    }
    if name.contains("blackstone") {
        return Some(solid(42, 36, 41));
    }
    if name.contains("glass") {
        return Some(solid(175, 213, 219));
    }
    if name.contains("brick") && !name.contains("stone") {
        return Some(solid(150, 97, 83));
    }
    if name.contains("stone") || name.ends_with("_ore") || name.contains("andesite") || name.contains("tuff") {
        return Some(solid(122, 121, 122));
    }
    if name.contains("button") || name.contains("pressure_plate") || name.contains("sign")
        || name.contains("candle") || name.ends_with("_head") || name.ends_with("_skull")
    {
        return Some(INVISIBLE);
    }
    None
}

/// `t = 0` gives `a`, `t = 1` gives `b`.
pub fn mix(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    std::array::from_fn(|i| (a[i] as f32 * (1.0 - t) + b[i] as f32 * t).round() as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_blocks() {
        assert_eq!(lookup("minecraft:air").kind, Kind::Invisible);
        assert_eq!(lookup("minecraft:water").kind, Kind::Water);
        assert_eq!(lookup("minecraft:grass_block").color, [95, 159, 53]);
    }

    #[test]
    fn derived_blocks_are_guessed_from_their_name() {
        assert_eq!(lookup("minecraft:light_gray_wool").color, [142, 142, 134]);
        assert_eq!(lookup("minecraft:gray_concrete_stairs").color, [62, 68, 71]);
        assert_eq!(lookup("minecraft:dark_oak_slab").color, [66, 43, 20]);
        assert_eq!(lookup("minecraft:oak_stairs").color, [162, 130, 78]);
        assert!(lookup("minecraft:red_poplar_leaves").known);
    }

    #[test]
    fn blocks_of_26_3_are_known() {
        let dye = |name: &str| DYE_COLORS.iter().find(|(dye, _)| *dye == name).unwrap().1;
        for (name, _) in DYE_COLORS {
            for derived in ["wool_stairs", "wool_slab", "concrete_stairs", "concrete_slab"] {
                assert_eq!(lookup(&format!("minecraft:{name}_{derived}")).color, dye(name), "{name}_{derived}");
            }
        }
        for name in ["orange_poplar_leaves", "red_poplar_leaves", "yellow_poplar_leaves", "stripped_poplar_log"] {
            let block = lookup(name);
            assert!(block.known && block.tree_part, "{name}");
        }
        assert_ne!(lookup("red_poplar_leaves").color, lookup("yellow_poplar_leaves").color);
        for name in ["poplar_shelf", "straw_bed", "shelf_mushroom", "red_shrub", "sulfur_spike", "polished_cinnabar_wall"] {
            assert!(lookup(name).known, "{name}");
        }
    }

    #[test]
    fn names_are_not_taken_for_others_they_contain() {
        assert_eq!(lookup("repeater").color, lookup("comparator").color);
        assert_eq!(lookup("some_mod:peat_bricks").color, lookup("dirt").color);
        assert_eq!(lookup("cut_red_sandstone_slab").color, lookup("red_sandstone").color);
        assert_eq!(lookup("sulfur_brick_stairs").color, lookup("sulfur").color);
        assert_eq!(lookup("stripped_dark_oak_log").color, lookup("dark_oak_planks").color);
    }

    #[test]
    fn unknown_blocks_are_flagged() {
        assert!(!lookup("minecraft:imaginary_block").known);
    }

    #[test]
    fn tree_parts_are_recognised() {
        assert!(lookup("minecraft:oak_leaves").tree_part);
        assert!(lookup("minecraft:stripped_spruce_log").tree_part);
        assert!(lookup("biomeswevegone:green_mushroom_block").tree_part);
        assert!(!lookup("minecraft:grass_block").tree_part);
        assert!(!lookup("minecraft:oak_planks").tree_part);
    }
}
