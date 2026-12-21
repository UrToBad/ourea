//! The sea around an island, which the map carries on past what was drawn: tiles all alike.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use super::geometry::{TILE_PIXELS, View};
use super::layer::shrink_into_one;
use super::scan::{ChunkPlace, Scan};
use crate::iso::Sea;
use crate::render::{Canvas, Column, Grid};

/// The levels tiles are kept for; further ones look like the last.
const LEVELS: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OpenSea {
    pub sea: Sea,
    /// Seen from above.
    pub color: [u8; 3],
}

impl OpenSea {
    /// The most common water among `columns`, unless most of them are dry.
    fn among(columns: impl Iterator<Item = Column>) -> Option<OpenSea> {
        let mut count = 0;
        let mut waters: BTreeMap<(usize, i32), (Sea, [usize; 3], usize)> = BTreeMap::new();
        for column in columns {
            count += 1;
            if column.water {
                let sea = Sea { level: column.height, biome: column.biome };
                let (_, sum, seen) = waters.entry((column.biome.index(), column.height)).or_insert((sea, [0; 3], 0));
                (0..3).for_each(|k| sum[k] += column.color[k] as usize);
                *seen += 1;
            }
        }
        let wet: usize = waters.values().map(|(_, _, seen)| seen).sum();
        let (sea, sum, seen) = waters.into_values().max_by_key(|(_, _, seen)| *seen)?;
        (2 * wet > count).then(|| OpenSea { sea, color: sum.map(|c| (c / seen) as u8) })
    }

    /// Of a grid holding the outermost chunks only.
    pub fn in_grid(grid: &Grid) -> Option<OpenSea> {
        OpenSea::among((0..grid.width * grid.height).filter_map(|i| grid.get(i % grid.width, i / grid.width)))
    }

    /// Along the sides of `grid`.
    pub fn around(grid: &Grid) -> Option<OpenSea> {
        let (right, bottom) = (grid.width - 1, grid.height - 1);
        let rows = (0..grid.width).flat_map(|x| [(x, 0), (x, bottom)]);
        let sides = rows.chain((0..grid.height).flat_map(|z| [(0, z), (right, z)]));
        OpenSea::among(sides.filter_map(|(x, z)| grid.get(x, z)))
    }

    /// A tile of level 0 seen from above, `drawn` lying over it.
    pub fn under(&self, drawn: &mut Canvas) {
        for pixel in drawn.rgba.chunks_mut(4) {
            let alpha = pixel[3] as u32;
            (0..3).for_each(|k| pixel[k] = ((pixel[k] as u32 * alpha + self.color[k] as u32 * (255 - alpha)) / 255) as u8);
            pixel[3] = 255;
        }
    }

    pub fn plain_tile(&self) -> Canvas {
        let [r, g, b] = self.color;
        Canvas { width: TILE_PIXELS, height: TILE_PIXELS, rgba: [r, g, b, 255].repeat(TILE_PIXELS * TILE_PIXELS) }
    }
}

/// The outermost chunks of the world, without the buildings added: the furthest in eight directions.
pub fn outermost_chunks(scan: &Scan) -> HashSet<ChunkPlace> {
    let places: Vec<ChunkPlace> = scan.chunks.iter().filter(|(_, chunk)| chunk.bare.is_some()).map(|(&place, _)| place).collect();
    let directions = [(1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (-1, -1), (0, -1), (1, -1)];
    let furthest = |(dx, dz): (i32, i32)| places.iter().copied().max_by_key(|&(x, z)| (x * dx + z * dz, x, z));
    directions.into_iter().filter_map(furthest).collect()
}

/// The tile of open sea at each level, from that of the first.
pub fn tiles_by_level(finest: Canvas) -> Vec<Canvas> {
    let mut tiles = vec![finest];
    while tiles.len() < LEVELS {
        let below = tiles.last();
        let above = shrink_into_one((0, 0), &[], below);
        tiles.push(above);
    }
    tiles
}

/// Where the sea is seen in a tile there is not: everywhere.
pub static ALL_SEA: LazyLock<Canvas> =
    LazyLock::new(|| Canvas { width: TILE_PIXELS, height: TILE_PIXELS, rgba: vec![255; TILE_PIXELS * TILE_PIXELS * 4] });

/// The image telling where the sea is seen in the one at `tile`.
pub fn mask_of(tile: &Path) -> PathBuf {
    tile.with_extension("sea.png")
}

pub fn file(view: View) -> String {
    format!("sea.{}", super::layer::extension(view))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::biome::PLAINS;

    fn column(water: bool, height: i32) -> Column {
        Column { color: [10, 20, height as u8], height, water, look: None, plant: None, biome: PLAINS }
    }

    #[test]
    fn the_sea_is_the_most_common_water() {
        let columns = [column(true, 62), column(true, 62), column(true, 80), column(false, 64)];
        let found = OpenSea::among(columns.into_iter()).unwrap();
        assert_eq!((found.sea.level, found.color), (62, [10, 20, 62]));
        let dry = [column(true, 62), column(false, 64), column(false, 64)];
        assert_eq!(OpenSea::among(dry.into_iter()), None);
    }

    #[test]
    fn open_sea_fills_what_was_not_drawn() {
        let sea = OpenSea { sea: Sea { level: 62, biome: PLAINS }, color: [0, 0, 200] };
        let mut drawn = Canvas { width: 3, height: 1, rgba: vec![0, 0, 0, 0, 100, 50, 0, 255, 100, 0, 0, 51] };
        sea.under(&mut drawn);
        assert_eq!(drawn.rgba, [0, 0, 200, 255, 100, 50, 0, 255, 20, 0, 160, 255]);
        let levels = tiles_by_level(sea.plain_tile());
        assert!(levels.len() == LEVELS && levels.iter().all(|tile| tile.rgba == sea.plain_tile().rgba));
    }
}
