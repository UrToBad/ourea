//! Biomes, and the colours they give to grass, leaves and water.
//!
//! The game colours grass and leaves from two colour maps of its jar
//! (`textures/colormap/grass.png` and `foliage.png`), read at the biome's temperature and
//! rainfall; some biomes set their own colour instead. Water takes a colour of each biome.

/// A vanilla biome, as an index in [`BIOMES`]. Unknown biomes (from mods) count as plains.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Biome(u8);

pub const PLAINS: Biome = Biome(0);

/// How a biome changes the grass colour of the colour map.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Grass {
    Map,
    Fixed(u32),
    /// Darker: halfway to a dark green.
    DarkForest,
}

struct Info {
    name: &'static str,
    temperature: f32,
    downfall: f32,
    grass: Grass,
    foliage: Option<u32>,
    water: u32,
}

const fn biome(name: &'static str, temperature: f32, downfall: f32, water: u32) -> Info {
    Info { name, temperature, downfall, grass: Grass::Map, foliage: None, water }
}

const WATER: u32 = 0x3F76E4;
const COLD_WATER: u32 = 0x3D57D6;
const FROZEN_WATER: u32 = 0x3938C9;
const SWAMP_GRASS: u32 = 0x6A7039;
const BADLANDS_GRASS: u32 = 0x90814D;
const BADLANDS_FOLIAGE: u32 = 0x9E814D;

/// Plains first: it is the default.
const BIOMES: &[Info] = &[
    biome("plains", 0.8, 0.4, WATER),
    biome("sunflower_plains", 0.8, 0.4, WATER),
    biome("snowy_plains", 0.0, 0.5, WATER),
    biome("ice_spikes", 0.0, 0.5, WATER),
    biome("desert", 2.0, 0.0, WATER),
    Info { grass: Grass::Fixed(SWAMP_GRASS), foliage: Some(SWAMP_GRASS), ..biome("swamp", 0.8, 0.9, 0x617B64) },
    Info { grass: Grass::Fixed(SWAMP_GRASS), foliage: Some(0x8DB127), ..biome("mangrove_swamp", 0.8, 0.9, 0x3A7A6A) },
    biome("forest", 0.7, 0.8, WATER),
    biome("flower_forest", 0.7, 0.8, WATER),
    biome("birch_forest", 0.6, 0.6, WATER),
    biome("old_growth_birch_forest", 0.6, 0.6, WATER),
    Info { grass: Grass::DarkForest, ..biome("dark_forest", 0.7, 0.8, WATER) },
    Info { grass: Grass::Fixed(0x778272), foliage: Some(0x878D76), ..biome("pale_garden", 0.7, 0.8, 0x76889D) },
    biome("old_growth_pine_taiga", 0.3, 0.8, WATER),
    biome("old_growth_spruce_taiga", 0.25, 0.8, WATER),
    biome("taiga", 0.25, 0.8, WATER),
    biome("snowy_taiga", -0.5, 0.4, COLD_WATER),
    biome("savanna", 2.0, 0.0, WATER),
    biome("savanna_plateau", 2.0, 0.0, WATER),
    biome("windswept_hills", 0.2, 0.3, WATER),
    biome("windswept_gravelly_hills", 0.2, 0.3, WATER),
    biome("windswept_forest", 0.2, 0.3, WATER),
    biome("windswept_savanna", 2.0, 0.0, WATER),
    biome("jungle", 0.95, 0.9, WATER),
    biome("sparse_jungle", 0.95, 0.8, WATER),
    biome("bamboo_jungle", 0.95, 0.9, WATER),
    Info { grass: Grass::Fixed(BADLANDS_GRASS), foliage: Some(BADLANDS_FOLIAGE), ..biome("badlands", 2.0, 0.0, WATER) },
    Info { grass: Grass::Fixed(BADLANDS_GRASS), foliage: Some(BADLANDS_FOLIAGE), ..biome("eroded_badlands", 2.0, 0.0, WATER) },
    Info { grass: Grass::Fixed(BADLANDS_GRASS), foliage: Some(BADLANDS_FOLIAGE), ..biome("wooded_badlands", 2.0, 0.0, WATER) },
    biome("meadow", 0.5, 0.8, 0x0E4ECF),
    Info { grass: Grass::Fixed(0xB6DB61), foliage: Some(0xB6DB61), ..biome("cherry_grove", 0.5, 0.8, 0x5DB7EF) },
    biome("grove", -0.2, 0.8, WATER),
    biome("snowy_slopes", -0.3, 0.9, WATER),
    biome("frozen_peaks", -0.7, 0.9, WATER),
    biome("jagged_peaks", -0.7, 0.9, WATER),
    biome("stony_peaks", 1.0, 0.3, WATER),
    biome("river", 0.5, 0.5, WATER),
    biome("frozen_river", 0.0, 0.5, FROZEN_WATER),
    biome("beach", 0.8, 0.4, WATER),
    biome("snowy_beach", 0.05, 0.3, COLD_WATER),
    biome("stony_shore", 0.2, 0.3, WATER),
    biome("warm_ocean", 0.5, 0.5, 0x43D5EE),
    biome("lukewarm_ocean", 0.5, 0.5, 0x45ADF2),
    biome("deep_lukewarm_ocean", 0.5, 0.5, 0x45ADF2),
    biome("ocean", 0.5, 0.5, WATER),
    biome("deep_ocean", 0.5, 0.5, WATER),
    biome("cold_ocean", 0.5, 0.5, COLD_WATER),
    biome("deep_cold_ocean", 0.5, 0.5, COLD_WATER),
    biome("frozen_ocean", 0.0, 0.5, FROZEN_WATER),
    biome("deep_frozen_ocean", 0.5, 0.5, FROZEN_WATER),
    biome("mushroom_fields", 0.9, 1.0, WATER),
    biome("dripstone_caves", 0.8, 0.4, WATER),
    biome("lush_caves", 0.5, 0.5, WATER),
    biome("deep_dark", 0.8, 0.4, WATER),
    biome("nether_wastes", 2.0, 0.0, WATER),
    biome("soul_sand_valley", 2.0, 0.0, WATER),
    biome("crimson_forest", 2.0, 0.0, WATER),
    biome("warped_forest", 2.0, 0.0, WATER),
    biome("basalt_deltas", 2.0, 0.0, WATER),
    biome("the_end", 0.5, 0.5, WATER),
];

impl Biome {
    /// `minecraft:dark_forest`, or a name from before 1.18 (`giant_tree_taiga`, `desert_hills`).
    pub fn by_name(name: &str) -> Biome {
        let mut name = name.strip_prefix("minecraft:").unwrap_or(name);
        if name.contains(':') {
            return PLAINS;
        }
        loop {
            if let Some(index) = BIOMES.iter().position(|info| info.name == name) {
                return Biome(index as u8);
            }
            if let Some(modern) = renamed(name) {
                name = modern;
                continue;
            }
            // Variants of a biome that later merged into it: `taiga_hills`, `modified_jungle`.
            let shorter = ["_hills", "_mountains", "_plateau", "_lakes", "_shore", "_edge"]
                .iter()
                .find_map(|suffix| name.strip_suffix(suffix))
                .or_else(|| ["modified_", "tall_", "deep_"].iter().find_map(|prefix| name.strip_prefix(prefix)));
            match shorter {
                Some(shorter) => name = shorter,
                None => return PLAINS,
            }
        }
    }

    /// The numeric ids of worlds before 1.18.
    pub fn by_number(id: i32) -> Biome {
        let name = match id {
            0 => "ocean",
            1 => "plains",
            2 | 17 | 130 => "desert",
            3 | 20 => "windswept_hills",
            4 | 18 => "forest",
            5 | 19 | 133 => "taiga",
            6 | 134 => "swamp",
            7 => "river",
            8 => "nether_wastes",
            9 | 40..=43 => "the_end",
            10 => "frozen_ocean",
            11 => "frozen_river",
            12 | 13 => "snowy_plains",
            14 | 15 => "mushroom_fields",
            16 => "beach",
            21 | 22 | 149 => "jungle",
            23 | 151 => "sparse_jungle",
            24 => "deep_ocean",
            25 => "stony_shore",
            26 => "snowy_beach",
            27 | 28 => "birch_forest",
            29 | 157 => "dark_forest",
            30 | 31 | 158 => "snowy_taiga",
            32 | 33 => "old_growth_pine_taiga",
            34 => "windswept_forest",
            35 => "savanna",
            36 => "savanna_plateau",
            37 | 39 | 167 => "badlands",
            38 | 166 => "wooded_badlands",
            44 | 47 => "warm_ocean",
            45 => "lukewarm_ocean",
            48 => "deep_lukewarm_ocean",
            46 => "cold_ocean",
            49 => "deep_cold_ocean",
            50 => "deep_frozen_ocean",
            129 => "sunflower_plains",
            131 | 162 => "windswept_gravelly_hills",
            132 => "flower_forest",
            140 => "ice_spikes",
            155 | 156 => "old_growth_birch_forest",
            160 | 161 => "old_growth_spruce_taiga",
            163 | 164 => "windswept_savanna",
            165 => "eroded_badlands",
            168 | 169 => "bamboo_jungle",
            170 => "soul_sand_valley",
            171 => "crimson_forest",
            172 => "warped_forest",
            173 => "basalt_deltas",
            174 => "dripstone_caves",
            175 => "lush_caves",
            _ => "plains",
        };
        Biome::by_name(name)
    }

    /// Every biome, by index.
    pub fn all() -> impl Iterator<Item = Biome> {
        (0..BIOMES.len()).map(|index| Biome(index as u8))
    }

    pub fn index(self) -> usize {
        self.0 as usize
    }

    pub fn name(self) -> &'static str {
        BIOMES[self.0 as usize].name
    }

    fn info(self) -> &'static Info {
        &BIOMES[self.0 as usize]
    }

    /// The water's colour, in sRGB.
    pub fn water(self) -> [u8; 3] {
        rgb(self.info().water)
    }
}

/// Biomes renamed in 1.18.
fn renamed(name: &str) -> Option<&'static str> {
    Some(match name {
        "mountains" | "mountain_edge" => "windswept_hills",
        "gravelly_mountains" | "modified_gravelly_mountains" => "windswept_gravelly_hills",
        "wooded_mountains" => "windswept_forest",
        "shattered_savanna" | "shattered_savanna_plateau" => "windswept_savanna",
        "snowy_tundra" | "snowy_mountains" => "snowy_plains",
        "giant_tree_taiga" | "giant_tree_taiga_hills" => "old_growth_pine_taiga",
        "giant_spruce_taiga" | "giant_spruce_taiga_hills" => "old_growth_spruce_taiga",
        "tall_birch_forest" | "tall_birch_hills" => "old_growth_birch_forest",
        "wooded_badlands_plateau" | "modified_wooded_badlands_plateau" => "wooded_badlands",
        "jungle_edge" | "modified_jungle_edge" => "sparse_jungle",
        "stone_shore" => "stony_shore",
        "mushroom_field_shore" => "mushroom_fields",
        "nether" => "nether_wastes",
        "small_end_islands" | "end_midlands" | "end_highlands" | "end_barrens" => "the_end",
        _ => return None,
    })
}

fn rgb(color: u32) -> [u8; 3] {
    [(color >> 16) as u8, (color >> 8) as u8, color as u8]
}

/// The grass and leaf colours of every biome.
#[derive(Debug, Clone)]
pub struct Tints {
    grass: Vec<[u8; 3]>,
    foliage: Vec<[u8; 3]>,
}

/// A 256 × 256 colour map of the game: column from the temperature, row from the rainfall.
pub type ColorMap = Vec<[u8; 3]>;

impl Tints {
    /// From the game's colour maps; without them, every biome takes the colours of the plains.
    pub fn new(grass_map: Option<&ColorMap>, foliage_map: Option<&ColorMap>) -> Tints {
        let read = |map: Option<&ColorMap>, info: &Info, plains: [u8; 3]| {
            let Some(map) = map.filter(|map| map.len() == 256 * 256) else { return plains };
            let temperature = info.temperature.clamp(0.0, 1.0);
            let downfall = info.downfall.clamp(0.0, 1.0) * temperature;
            let (x, y) = (((1.0 - temperature) * 255.0) as usize, ((1.0 - downfall) * 255.0) as usize);
            map[y * 256 + x]
        };
        let grass = BIOMES
            .iter()
            .map(|info| match info.grass {
                Grass::Map => read(grass_map, info, PLAINS_GRASS),
                Grass::Fixed(color) => rgb(color),
                Grass::DarkForest => {
                    let color = read(grass_map, info, PLAINS_GRASS);
                    let dark = rgb(0x28340A);
                    std::array::from_fn(|k| (((color[k] as u16 & 0xFE) + dark[k] as u16) >> 1) as u8)
                }
            })
            .collect();
        let foliage = BIOMES
            .iter()
            .map(|info| info.foliage.map_or_else(|| read(foliage_map, info, PLAINS_FOLIAGE), rgb))
            .collect();
        Tints { grass, foliage }
    }

    pub fn grass(&self, biome: Biome) -> [u8; 3] {
        self.grass[biome.0 as usize]
    }

    pub fn foliage(&self, biome: Biome) -> [u8; 3] {
        self.foliage[biome.0 as usize]
    }
}

pub const PLAINS_GRASS: [u8; 3] = [0x91, 0xBD, 0x59];
pub const PLAINS_FOLIAGE: [u8; 3] = [0x77, 0xAB, 0x2F];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_every_age_are_found() {
        assert_eq!(Biome::by_name("minecraft:dark_forest").name(), "dark_forest");
        assert_eq!(Biome::by_name("minecraft:giant_tree_taiga_hills").name(), "old_growth_pine_taiga");
        assert_eq!(Biome::by_name("desert_hills").name(), "desert");
        assert_eq!(Biome::by_name("modified_jungle").name(), "jungle");
        assert_eq!(Biome::by_name("biomesoplenty:lavender_field"), PLAINS);
        assert_eq!(Biome::by_number(29).name(), "dark_forest");
        assert_eq!(Biome::by_number(6).water(), [0x61, 0x7B, 0x64]);
    }

    #[test]
    fn colour_maps_are_read_at_the_biome_climate() {
        // A map whose pixel tells where it was read.
        let map: ColorMap = (0..256 * 256).map(|i| [(i % 256) as u8, (i / 256) as u8, 0]).collect();
        let tints = Tints::new(Some(&map), Some(&map));
        // Plains: temperature 0.8, rainfall 0.4 × 0.8; like the game, the column is rounded down.
        assert_eq!(tints.grass(PLAINS), [50, 173, 0]);
        assert_eq!(tints.foliage(Biome::by_name("badlands")), [0x9E, 0x81, 0x4D]);
        let plain = Tints::new(None, None);
        assert_eq!(plain.grass(Biome::by_name("jungle")), PLAINS_GRASS);
    }
}
