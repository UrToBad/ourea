//! Maps pre-1.13 numeric block ids to modern names, so old worlds share the same palette.
//!
//! Before 1.13 ("The Flattening"), a block was an id (0–4095) plus 4 bits of "data" picking
//! the variant: wool colour, wood type, and so on.

const COLORS: [&str; 16] = [
    "white", "orange", "magenta", "light_blue", "yellow", "lime", "pink", "gray",
    "light_gray", "cyan", "purple", "blue", "brown", "green", "red", "black",
];

const WOODS: [&str; 6] = ["oak", "spruce", "birch", "jungle", "acacia", "dark_oak"];

/// `legacy:<id>:<data>` for ids missing from the table.
pub fn modern_name(id: u16, data: u8) -> String {
    let color = COLORS[(data & 15) as usize];
    let wood = WOODS.get((data & 7) as usize).copied().unwrap_or("oak");
    let name = match id {
        0 => "air",
        1 => match data {
            1 => "granite",
            2 => "polished_granite",
            3 => "diorite",
            4 => "polished_diorite",
            5 => "andesite",
            6 => "polished_andesite",
            _ => "stone",
        },
        2 => "grass_block",
        3 => match data {
            1 => "coarse_dirt",
            2 => "podzol",
            _ => "dirt",
        },
        4 => "cobblestone",
        5 | 125 => return format!("minecraft:{wood}_planks"),
        6 => "oak_sapling",
        7 => "bedrock",
        8 | 9 => "water",
        10 | 11 => "lava",
        12 => if data == 1 { "red_sand" } else { "sand" },
        13 => "gravel",
        14 => "gold_ore",
        15 => "iron_ore",
        16 => "coal_ore",
        17 => return format!("minecraft:{}_log", WOODS[(data & 3) as usize]),
        18 => return format!("minecraft:{}_leaves", WOODS[(data & 3) as usize]),
        20 => "glass",
        21 => "lapis_ore",
        22 => "lapis_block",
        24 => "sandstone",
        30 => "cobweb",
        31 => "short_grass",
        32 => "dead_bush",
        35 => return format!("minecraft:{color}_wool"),
        37 => "dandelion",
        38 => match data {
            1 => "blue_orchid",
            2 => "allium",
            3 => "azure_bluet",
            4 => "red_tulip",
            5 => "orange_tulip",
            6 => "white_tulip",
            7 => "pink_tulip",
            8 => "oxeye_daisy",
            _ => "poppy",
        },
        39 => "brown_mushroom",
        40 => "red_mushroom",
        41 => "gold_block",
        42 => "iron_block",
        43 | 44 => "smooth_stone",
        45 => "bricks",
        47 => "bookshelf",
        48 => "mossy_cobblestone",
        49 => "obsidian",
        50 => "torch",
        51 => "fire",
        53 => "oak_stairs",
        54 | 146 => "chest",
        55 => "redstone_wire",
        56 => "diamond_ore",
        57 => "diamond_block",
        58 => "crafting_table",
        59 => "wheat",
        60 => "farmland",
        61 | 62 => "furnace",
        63 | 68 => "oak_sign",
        64 => "oak_door",
        65 => "ladder",
        66 => "rail",
        67 => "cobblestone_stairs",
        69 => "lever",
        73 | 74 => "redstone_ore",
        75 | 76 => "redstone_torch",
        78 => "snow",
        79 | 212 => "ice",
        80 => "snow_block",
        81 => "cactus",
        82 => "clay",
        83 => "sugar_cane",
        85 => "oak_fence",
        86 | 91 => "pumpkin",
        87 => "netherrack",
        88 => "soul_sand",
        89 => "glowstone",
        90 => "nether_portal",
        95 => return format!("minecraft:{color}_stained_glass"),
        96 => "oak_trapdoor",
        97 | 98 => "stone_bricks",
        99 => "brown_mushroom_block",
        100 => "red_mushroom_block",
        102 => "glass_pane",
        103 => "melon",
        106 => "vine",
        108 => "brick_stairs",
        109 => "stone_brick_stairs",
        110 => "mycelium",
        111 => "lily_pad",
        112 => "nether_bricks",
        121 => "end_stone",
        126 => return format!("minecraft:{wood}_slab"),
        128 => "sandstone_stairs",
        129 => "emerald_ore",
        133 => "emerald_block",
        134 => "spruce_stairs",
        135 => "birch_stairs",
        136 => "jungle_stairs",
        137 => "command_block",
        139 => "cobblestone_wall",
        141 => "carrots",
        142 => "potatoes",
        152 => "redstone_block",
        155 => "quartz_block",
        159 => return format!("minecraft:{color}_terracotta"),
        160 => return format!("minecraft:{color}_stained_glass_pane"),
        161 => return format!("minecraft:{}_leaves", if data & 1 == 0 { "acacia" } else { "dark_oak" }),
        162 => return format!("minecraft:{}_log", if data & 1 == 0 { "acacia" } else { "dark_oak" }),
        163 => "acacia_stairs",
        164 => "dark_oak_stairs",
        168 => "prismarine",
        170 => "hay_block",
        171 => return format!("minecraft:{color}_carpet"),
        172 => "terracotta",
        174 => "packed_ice",
        175 => match data {
            0 => "sunflower",
            1 => "lilac",
            4 => "rose_bush",
            5 => "peony",
            // Tall grass, large ferns, and the upper halves of all double plants.
            _ => "tall_grass",
        },
        179 => "red_sandstone",
        201 => "purpur_block",
        206 => "end_stone_bricks",
        207 => "beetroots",
        208 => "dirt_path",
        213 => "magma_block",
        214 => "nether_wart_block",
        216 => "bone_block",
        219..=234 => return format!("minecraft:{}_shulker_box", COLORS[(id - 219) as usize]),
        235..=250 => return format!("minecraft:{}_glazed_terracotta", COLORS[(id - 235) as usize]),
        251 => return format!("minecraft:{color}_concrete"),
        252 => return format!("minecraft:{color}_concrete_powder"),
        _ => return format!("legacy:{id}:{data}"),
    };
    format!("minecraft:{name}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_ids() {
        assert_eq!(modern_name(2, 0), "minecraft:grass_block");
        assert_eq!(modern_name(35, 14), "minecraft:red_wool");
        // Bit 4 is the leaves' decay flag.
        assert_eq!(modern_name(18, 2 | 4), "minecraft:birch_leaves");
        assert_eq!(modern_name(161, 1), "minecraft:dark_oak_leaves");
        assert_eq!(modern_name(4000, 0), "legacy:4000:0");
    }
}
