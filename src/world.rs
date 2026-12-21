//! Finds a world's region files, and the ones covering an area.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::ValueEnum;

use crate::region;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Dimension {
    Overworld,
    Nether,
    End,
}

impl Dimension {
    /// As the command line and the map's files call it.
    pub fn name(self) -> &'static str {
        match self {
            Dimension::Overworld => "overworld",
            Dimension::Nether => "nether",
            Dimension::End => "end",
        }
    }

    /// Old save layout first, then the new one.
    fn region_dir_candidates(self) -> [&'static str; 2] {
        match self {
            Dimension::Overworld => ["region", "dimensions/minecraft/overworld/region"],
            Dimension::Nether => ["DIM-1/region", "dimensions/minecraft/the_nether/region"],
            Dimension::End => ["DIM1/region", "dimensions/minecraft/the_end/region"],
        }
    }
}

/// A `r.<x>.<z>.mca` file and its region coordinates.
pub type RegionFile = (PathBuf, i32, i32);

/// `world` may also be the `region` folder itself.
pub fn find_region_dir(world: &Path, dimension: Dimension) -> Result<PathBuf> {
    if world.file_name().is_some_and(|name| name == "region") {
        return Ok(world.to_owned());
    }
    dimension
        .region_dir_candidates()
        .iter()
        .map(|dir| world.join(dir))
        .find(|dir| dir.is_dir())
        .with_context(|| format!("no region folder for this dimension in {}", world.display()))
}

pub fn region_files(dir: &Path) -> Result<Vec<RegionFile>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry?.path();
        let coords = path.file_name().and_then(|n| n.to_str()).and_then(region::parse_file_name);
        if let Some((x, z)) = coords {
            files.push((path, x, z));
        }
    }
    Ok(files)
}

/// A square of block columns, bounds included.
#[derive(Debug, Clone, Copy)]
pub struct Area {
    pub min_x: i32,
    pub max_x: i32,
    pub min_z: i32,
    pub max_z: i32,
}

impl Area {
    pub fn around((x, z): (i32, i32), radius: u32) -> Area {
        let r = radius as i32;
        Area { min_x: x - r, max_x: x + r, min_z: z - r, max_z: z + r }
    }

    pub fn touches_region(&self, region_x: i32, region_z: i32) -> bool {
        self.touches_square(region_x * 512, region_z * 512, 512)
    }

    pub fn touches_chunk(&self, chunk_x: i32, chunk_z: i32) -> bool {
        self.touches_square(chunk_x * 16, chunk_z * 16, 16)
    }

    fn touches_square(&self, min_x: i32, min_z: i32, width: i32) -> bool {
        min_x <= self.max_x && min_x + width - 1 >= self.min_x && min_z <= self.max_z && min_z + width - 1 >= self.min_z
    }
}

/// Parses `x,z`.
pub fn parse_center(value: &str) -> Result<(i32, i32), String> {
    let (x, z) = value.split_once(',').ok_or("expected format: x,z (for example 120,-450)")?;
    let parse = |s: &str| s.trim().parse::<i32>().map_err(|e| format!("'{s}': {e}"));
    Ok((parse(x)?, parse(z)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn area_touches_regions_and_chunks() {
        let area = Area::around((0, 0), 100);
        assert!(area.touches_region(0, 0));
        assert!(area.touches_region(-1, -1));
        assert!(!area.touches_region(1, 0));
        assert!(area.touches_chunk(6, -7));
        assert!(!area.touches_chunk(7, 0));
    }

    #[test]
    fn center_is_parsed_from_x_comma_z() {
        assert_eq!(parse_center("120,-450"), Ok((120, -450)));
        assert!(parse_center("120").is_err());
    }
}
