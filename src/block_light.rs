//! Light given by blocks (torches, lanterns, lava), as the game spreads it: one level less at
//! each step, from 15 at most.

use std::collections::{HashMap, VecDeque};

/// The light levels of the cells reached, from cells that glow at a given level. `passes` tells
/// whether light goes through a cell.
pub fn spread(sources: Vec<([i32; 3], u8)>, passes: impl Fn([i32; 3]) -> bool) -> HashMap<[i32; 3], u8> {
    let mut queue: VecDeque<[i32; 3]> = sources.iter().map(|(cell, _)| *cell).collect();
    let mut light: HashMap<[i32; 3], u8> = sources.into_iter().collect();
    while let Some(cell) = queue.pop_front() {
        let level = light[&cell];
        if level <= 1 {
            continue;
        }
        for step in [[1, 0, 0], [-1, 0, 0], [0, 1, 0], [0, -1, 0], [0, 0, 1], [0, 0, -1]] {
            let next: [i32; 3] = std::array::from_fn(|k| cell[k] + step[k]);
            if light.get(&next).is_some_and(|&lit| lit >= level - 1) {
                continue;
            }
            if passes(next) {
                light.insert(next, level - 1);
                queue.push_back(next);
            }
        }
    }
    light
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_fades_with_distance_and_goes_round_walls() {
        // A floor at y = 0, open air above, and a wall at x = 2 with a gap at z = 3.
        let passes = |[x, y, z]: [i32; 3]| y == 1 && (x != 2 || z == 3);
        let light = spread(vec![([0, 1, 0], 14)], passes);
        assert_eq!(light[&[0, 1, 0]], 14);
        assert_eq!(light[&[1, 1, 0]], 13);
        assert_eq!(light.get(&[2, 1, 0]), None);
        assert_eq!(light[&[3, 1, 0]], 14 - 9, "through the gap and back");
        assert_eq!(light.get(&[0, 0, 0]), None);
        assert_eq!(light.get(&[-14, 1, 0]), None);
    }
}
