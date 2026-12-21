//! Which tiles show a chunk, or feel its presence.
//!
//! Tiles are laid on an endless plane: the map drawn at zoom 1, in pixels. A chunk is seen in
//! some of them; it also casts its shadow, hides a part of the sky and lights its surroundings
//! in others. The same rule tells which tiles to draw again when a chunk changes, and which
//! chunks to read to draw a tile.

use std::collections::{HashMap, HashSet};

use rayon::prelude::*;

use super::scan::{ChunkPlace, Heights};
use crate::iso::{self, TimeOfDay, ViewFrom};

pub const TILE_PIXELS: usize = 256;

/// A tile's place in its level.
pub type Place = (i64, i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Top,
    /// With blocks twice as wide when `fine`.
    Iso { from: ViewFrom, time: TimeOfDay, fine: bool },
}

impl View {
    /// Of the finest tiles: blocks are 16 pixels wide from above, 32 in iso or 64 when fine.
    pub fn finest_zoom(self) -> usize {
        match self {
            View::Top => 16,
            View::Iso { fine, .. } => if fine { 16 } else { 8 },
        }
    }

    /// The side of the finest tiles on the plane.
    fn tile_side(self) -> f64 {
        (TILE_PIXELS / self.finest_zoom()) as f64
    }

    /// On the plane.
    pub fn place_of(self, [x, y, z]: [f64; 3]) -> [f64; 2] {
        match self {
            View::Top => [x, z],
            View::Iso { from, .. } => iso::place_on_map(from, [x, y, z]),
        }
    }

    /// Lists the finest tiles that show a part of the box between `min` and `max`.
    fn add_tiles_over(self, min: [f64; 3], max: [f64; 3], out: &mut Vec<Place>) {
        // Seen from a corner, a box is a hexagon: two upright sides, and four of slope 1/2,
        // along which `x ± 2y` is constant.
        let measures = |[x, y]: [f64; 2]| [x, y, x + 2.0 * y, x - 2.0 * y];
        let (mut low, mut high) = ([f64::MAX; 4], [f64::MIN; 4]);
        for corner in 0..8 {
            let point = std::array::from_fn(|k| if corner >> k & 1 == 0 { min[k] } else { max[k] });
            let place = measures(self.place_of(point));
            (0..4).for_each(|k| (low[k], high[k]) = (low[k].min(place[k]), high[k].max(place[k])));
        }
        let side = self.tile_side();
        let tiles = |k: usize| (low[k] / side).floor() as i64..(high[k] / side).ceil() as i64;
        for ty in tiles(1) {
            for tx in tiles(0) {
                let [x, y] = [tx as f64 * side, ty as f64 * side];
                let touches = match self {
                    View::Top => true,
                    View::Iso { .. } => {
                        let sloped = [(2, x + 2.0 * y), (3, x - 2.0 * (y + side))];
                        sloped.into_iter().all(|(k, start)| start < high[k] && start + 3.0 * side > low[k])
                    }
                };
                if touches {
                    out.push((tx, ty));
                }
            }
        }
    }
}

/// The chunks of a world that have something to draw.
pub struct Terrain {
    /// `low` reaching down to the foot of the cliffs, drawn as far as the ground of the chunks
    /// around.
    heights: HashMap<ChunkPlace, Heights>,
    /// Lowest and highest blocks, rounded outwards: building a little higher changes neither.
    pub bounds: (i32, i32),
}

/// Shadows are followed this many blocks of height at a time.
const SHADOW_STEP: i32 = 8;
/// How much deeper than its neighbours' ground a cliff is drawn.
const MAX_CLIFF: i16 = 96;

impl Terrain {
    pub fn new(chunks: impl Iterator<Item = (ChunkPlace, Heights)>) -> Terrain {
        let heights: HashMap<_, _> = chunks.collect();
        let with_cliffs = heights.iter().map(|(&place, &own)| {
            let around = (0..9).filter_map(|i| heights.get(&(place.0 + i % 3 - 1, place.1 + i / 3 - 1)));
            let lowest: i16 = around.map(|near| near.low).min().unwrap_or(own.low);
            (place, Heights { low: lowest.max(own.low - MAX_CLIFF), ..own })
        });
        let heights: HashMap<_, _> = with_cliffs.collect();
        let low = heights.values().map(|heights| heights.low as i32).min().unwrap_or(0);
        let high = heights.values().map(|heights| heights.top as i32).max().unwrap_or(0);
        let step = 32;
        Terrain { heights, bounds: (low.div_euclid(step) * step, (high.div_euclid(step) + 1) * step) }
    }

    pub fn chunks(&self) -> impl Iterator<Item = ChunkPlace> + '_ {
        self.heights.keys().copied()
    }

    /// The finest tiles whose drawing depends on the chunk at `place`, some of them listed
    /// several times. None when there is nothing to draw there.
    pub fn tiles_touched(&self, view: View, place: ChunkPlace, out: &mut Vec<Place>) {
        let Some(&own) = self.heights.get(&place) else { return };
        let (x, z) = (place.0 as f64 * 16.0, place.1 as f64 * 16.0);
        let View::Iso { from, time, .. } = view else {
            // The blocks to the south and the east are shaded by the slope down to this chunk.
            return view.add_tiles_over([x, 0.0, z], [x + 17.0, 0.0, z + 17.0], out);
        };
        let (sun, reach) = iso::light_reach(from, time);
        let reach = reach as f64;

        // The foot of the cliffs around depends on this chunk's ground, wherever they show.
        let around = (0..9).filter_map(|i| self.heights.get(&(place.0 + i % 3 - 1, place.1 + i / 3 - 1)));
        let (low, top) = around.fold((own.low, own.top), |(low, top), near| (low.min(near.low), top.max(near.top)));
        let around = |low: f64, top: f64| ([x - reach, low, z - reach], [x + 16.0 + reach, top, z + 16.0 + reach]);
        let (min, max) = around(low as f64 - reach, top as f64 + 1.0 + reach);
        view.add_tiles_over(min, max, out);

        // The shadow moves away from the sun as it goes down.
        let drift = [-(sun[0] / sun[1]) as f64, -(sun[2] / sun[1]) as f64];
        for fallen in (0..own.top as i32 - self.bounds.0).step_by(SHADOW_STEP as usize) {
            let (start, end) = (fallen as f64, (fallen + SHADOW_STEP) as f64);
            // The sun is a disc: shadows blur as they go.
            let blur = 1.0 + end * iso::SUN_SPREAD as f64 * (1.0 / sun[1] as f64).powi(2);
            let span = |from: f64, drift: f64| {
                (from + (drift * start).min(drift * end) - blur, from + 16.0 + blur + (drift * start).max(drift * end))
            };
            let ((x0, x1), (z0, z1)) = (span(x, drift[0]), span(z, drift[1]));
            let (shadow_low, shadow_top) = (own.low as i32 - fallen - SHADOW_STEP, own.top as i32 - fallen + blur as i32);
            let chunks = |from: f64, to: f64| (from / 16.0).floor() as i32..=(to / 16.0).floor() as i32;
            for (cx, cz) in chunks(x0, x1).flat_map(|cx| chunks(z0, z1).map(move |cz| (cx, cz))) {
                let Some(shaded) = self.heights.get(&(cx, cz)) else { continue };
                let (low, top) = (shadow_low.max(shaded.low as i32), shadow_top.min(shaded.top as i32));
                if low > top {
                    continue;
                }
                let (left, back) = (cx as f64 * 16.0, cz as f64 * 16.0);
                let min = [x0.max(left), low as f64, z0.max(back)];
                let max = [x1.min(left + 16.0), top as f64 + 1.0, z1.min(back + 16.0)];
                view.add_tiles_over(min, max, out);
            }
        }
    }

    /// All the finest tiles that depend on one of `chunks`.
    pub fn tiles_touched_by(&self, view: View, chunks: &[ChunkPlace]) -> HashSet<Place> {
        let sets = chunks.par_chunks(256).map(|chunks| {
            let (mut tiles, mut touched) = (HashSet::new(), Vec::new());
            for &place in chunks {
                self.tiles_touched(view, place, &mut touched);
                tiles.extend(touched.drain(..));
            }
            tiles
        });
        sets.reduce(HashSet::new, |a, b| {
            let (mut large, small) = if a.len() < b.len() { (b, a) } else { (a, b) };
            large.extend(small);
            large
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touched(terrain: &Terrain, view: View, place: ChunkPlace) -> HashSet<Place> {
        terrain.tiles_touched_by(view, &[place])
    }

    fn flat(top: i16) -> Heights {
        Heights { top, low: 40, surface: top }
    }

    #[test]
    fn from_above_a_tile_is_a_chunk() {
        let terrain = Terrain::new([((2, -3), flat(60))].into_iter());
        assert_eq!(touched(&terrain, View::Top, (2, -3)), HashSet::from([(2, -3), (3, -3), (2, -2), (3, -2)]));
        assert!(touched(&terrain, View::Top, (0, 0)).is_empty(), "nothing there");
    }

    #[test]
    fn boxes_are_seen_where_their_points_are() {
        let view = View::Iso { from: ViewFrom::SouthWest, time: TimeOfDay::Noon, fine: false };
        let (min, max) = ([-16.0, 50.0, 32.0], [0.0, 70.0, 48.0]);
        let mut tiles = Vec::new();
        view.add_tiles_over(min, max, &mut tiles);
        let mut seen = HashSet::new();
        for i in 0..40 * 40 * 40 {
            let share = [i % 40, i / 40 % 40, i / 1600].map(|i| (i as f64 + 0.5) / 40.0);
            let point = std::array::from_fn(|k| min[k] + (max[k] - min[k]) * share[k]);
            let [x, y] = view.place_of(point).map(|c| (c / view.tile_side()).floor() as i64);
            seen.insert((x, y));
        }
        assert_eq!(tiles.into_iter().collect::<HashSet<_>>(), seen);
    }

    #[test]
    fn towers_touch_the_ground_they_shade() {
        let view = View::Iso { from: ViewFrom::SouthEast, time: TimeOfDay::Sunset, fine: false };
        let ground = (-14..=14).flat_map(|x| (-14..=14).map(move |z| ((x, z), flat(60))));
        let low = Terrain::new(ground.clone());
        let high = Terrain::new(ground.chain([((0, 0), flat(110))]));
        // The sun is in the south-west: the shadow goes north-east, 4.4 blocks for one of height.
        let mut shaded = Vec::new();
        view.add_tiles_over([124.0, 60.0, -178.0], [126.0, 61.0, -176.0], &mut shaded);
        let tower = touched(&high, view, (0, 0));
        assert!(shaded.iter().all(|tile| tower.contains(tile)));
        assert!(!shaded.iter().any(|tile| touched(&low, view, (0, 0)).contains(tile)));
    }
}
