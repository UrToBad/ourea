//! Which cells of a volume hold something, one bit each: rays cross empty space in big steps
//! without looking at the blocks.
//!
//! Bits are grouped by cubes of 4 × 4 × 4 cells, one 64-bit word each, and those cubes, full
//! or empty, by 4 × 4 × 4 again.

use rayon::prelude::*;

const SMALL: usize = 4;
const LARGE: usize = 16;

/// Side of the cubes of [`Occupancy::widened`], in cells.
pub const WIDENED: usize = SMALL;
pub const WIDENED_MARGIN: usize = 2;

pub struct Occupancy {
    size: [i32; 3],
    y_min: i32,
    small: Level,
    large: Level,
}

/// A grid of cubes, 64 bits for each.
struct Level {
    wide: usize,
    high: usize,
    words: Vec<u64>,
}

impl Level {
    fn word(&self, [x, y, z]: [usize; 3]) -> u64 {
        self.words[(z * self.wide + x) * self.high + y]
    }
}

fn bit([x, y, z]: [usize; 3]) -> u64 {
    1 << ((y % 4) * 16 + (z % 4) * 4 + x % 4)
}

impl Occupancy {
    /// `column(x, z, mark)` calls `mark(low, high)` for the runs of filled cells of a column.
    pub fn new(
        width: usize,
        depth: usize,
        y_min: i32,
        y_max: i32,
        column: impl Fn(usize, usize, &mut dyn FnMut(i32, i32)) + Sync,
    ) -> Occupancy {
        let height = if y_min > y_max { 0 } else { (y_max - y_min + 1) as usize };
        let wide = width.div_ceil(LARGE) * SMALL;
        let deep = depth.div_ceil(LARGE) * SMALL;
        let high = height.div_ceil(LARGE) * SMALL;
        let mut small = Level { wide, high, words: vec![0; wide * deep * high] };
        small.words.par_chunks_mut((wide * high).max(1)).enumerate().for_each(|(row, words)| {
            for z in row * SMALL..((row + 1) * SMALL).min(depth) {
                for x in 0..width {
                    let cubes = &mut words[x / SMALL * high..][..high];
                    column(x, z, &mut |low, top| {
                        for y in (low - y_min) as usize..=(top - y_min) as usize {
                            cubes[y / SMALL] |= bit([x, y, z]);
                        }
                    });
                }
            }
        });
        Occupancy::of_cubes([width as i32, height as i32, depth as i32], y_min, small)
    }

    /// The cells this one leaves empty.
    pub fn inverted(&self) -> Occupancy {
        let words = self.small.words.iter().map(|word| !word).collect();
        Occupancy::of_cubes(self.size, self.y_min, Level { words, ..self.small })
    }

    /// A grid of the cubes of [`WIDENED`] cells that hold something, or whose neighbours do.
    /// Cube 0 is [`WIDENED_MARGIN`] cubes before the first cell, and as many follow the last.
    pub fn widened(&self) -> Occupancy {
        let cubes = self.size.map(|size| size.max(0) as usize).map(|size| size.div_ceil(SMALL) + 2 * WIDENED_MARGIN);
        let [width, height, depth] = cubes;
        let around = |c: usize, count: usize| c.saturating_sub(WIDENED_MARGIN + 1)..(c + 2).saturating_sub(WIDENED_MARGIN).min(count);
        let deep = self.small.words.len() / (self.small.wide * self.small.high).max(1);
        Occupancy::new(width, depth, 0, height as i32 - 1, |x, z, mark| {
            for y in 0..height {
                let is_near = around(z, deep).any(|z| {
                    around(x, self.small.wide).any(|x| around(y, self.small.high).any(|y| self.small.word([x, y, z]) != 0))
                });
                if is_near {
                    mark(y as i32, y as i32);
                }
            }
        })
    }

    /// Along x, y and z.
    pub fn size(&self) -> [i32; 3] {
        self.size
    }

    fn of_cubes(size: [i32; 3], y_min: i32, small: Level) -> Occupancy {
        let (wide, high) = (small.wide, small.high);
        let deep = small.words.len() / (wide * high).max(1);
        let (large_wide, large_deep, large_high) = (wide / SMALL, deep / SMALL, high / SMALL);
        let mut large = Level { wide: large_wide, high: large_high, words: vec![0; large_wide * large_deep * large_high] };
        for z in 0..deep {
            for x in 0..wide {
                for y in 0..high {
                    if small.word([x, y, z]) != 0 {
                        large.words[(z / SMALL * large_wide + x / SMALL) * large_high + y / SMALL] |= bit([x, y, z]);
                    }
                }
            }
        }
        Occupancy { size, y_min, small, large }
    }

    /// The place of `cell` in the grid, `None` outside.
    fn place(&self, [x, y, z]: [i32; 3]) -> Option<[usize; 3]> {
        let place = [x, y.wrapping_sub(self.y_min), z];
        (0..3).all(|k| (place[k] as u32) < self.size[k] as u32).then(|| place.map(|c| c as usize))
    }

    /// Whether the grid reaches `cell`.
    pub fn holds(&self, cell: [i32; 3]) -> bool {
        self.place(cell).is_some()
    }

    pub fn is_filled(&self, cell: [i32; 3]) -> bool {
        self.place(cell).is_some_and(|place| self.small.word(place.map(|c| c / SMALL)) & bit(place) != 0)
    }

    /// What lies around `cell`.
    pub fn around(&self, cell: [i32; 3]) -> Around {
        let Some(place) = self.place(cell) else { return Around::Outside };
        let word = self.small.word(place.map(|c| c / SMALL));
        if word & bit(place) != 0 {
            return Around::Filled;
        }
        let side = match word {
            0 if self.large.word(place.map(|c| c / LARGE)) == 0 => LARGE,
            0 => SMALL,
            _ => return Around::Empty { corner: cell, side: 1 },
        };
        let [x, y, z] = place.map(|c| (c / side * side) as i32);
        Around::Empty { corner: [x, y + self.y_min, z], side: side as i32 }
    }
}

pub enum Around {
    Outside,
    Filled,
    /// The cell lies in an empty cube.
    Empty { corner: [i32; 3], side: i32 },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_cubes_are_as_large_as_they_can() {
        let occupancy = Occupancy::new(40, 20, -10, 50, |x, z, mark| {
            if (x, z) == (5, 6) {
                mark(-10, -7);
                mark(30, 30);
            }
        });
        for (cell, filled) in
            [([5, -10, 6], true), ([5, -7, 6], true), ([5, -6, 6], false), ([5, 30, 6], true), ([4, 30, 6], false)]
        {
            assert_eq!(occupancy.is_filled(cell), filled, "{cell:?}");
        }
        let inverted = occupancy.inverted();
        assert!(!inverted.is_filled([5, -10, 6]) && inverted.is_filled([4, -10, 6]) && !inverted.is_filled([5, -11, 6]));
        assert!(matches!(occupancy.around([5, -11, 6]), Around::Outside));
        assert!(matches!(occupancy.around([40, 0, 6]), Around::Outside));
        assert!(matches!(occupancy.around([35, 0, 3]), Around::Empty { corner: [32, -10, 0], side: 16 }));
        assert!(matches!(occupancy.around([14, -8, 3]), Around::Empty { corner: [12, -10, 0], side: 4 }));
        assert!(matches!(occupancy.around([4, 30, 6]), Around::Empty { corner: [4, 30, 6], side: 1 }));
    }
}
