//! A zoomable map: views of the world cut into tiles at every zoom, and a page to browse them.
//!
//! The map's folder holds:
//! - `index.html`, the page ([`page`]);
//! - `tiles/<layer>/<level>/<x>_<y>.png` (or `.jpg`): each run adds or updates the layers asked
//!   for, and the page lets one go from a layer to another. With `<x>_<y>.sea.png` next to them
//!   when asked for: where the sea is seen;
//! - `data/`: what the page loads besides tiles: the sought blocks, the ground's height, and what
//!   it needs to follow the changes of the map while it is open;
//! - `state/`: what the map was drawn from. The next run only draws what changed.
//!
//! Large worlds are drawn part by part: only the chunks a part depends on ([`geometry`]) are in
//! memory, and those of the next one.

mod codec;
mod geometry;
mod layer;
mod page;
mod scan;
mod sea;

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use rayon::prelude::*;

pub use geometry::View;
pub use page::json_string;
pub use scan::Sought;

use crate::iso::{TimeOfDay, ViewFrom};
use crate::markers::Marker;
use crate::render::{self, Grid, Options, Stats};
use crate::textures::Textures;
use crate::world::{Dimension, RegionFile};
use layer::{Base, Layer, Settings, Task};
use scan::{ChunkPlace, Scan};
use sea::OpenSea;

/// Where the blocks come from.
pub enum Source<'a> {
    /// `options` without the textures, which are only loaded if there is something to draw.
    World { files: &'a [RegionFile], options: Options<'a>, load_textures: &'a (dyn Fn() -> Option<&'a Textures> + Sync) },
    /// A schematic, read whole. `stamp` changes with its content.
    Schematic { grid: &'a Grid, options: Options<'a>, stamp: i64 },
}

impl Source<'_> {
    fn options(&self) -> Options<'_> {
        match self {
            Source::World { options, .. } | Source::Schematic { options, .. } => *options,
        }
    }
}

pub struct Map<'a> {
    pub title: &'a str,
    /// Tells worlds apart: the layers of another one left in the folder are not shown.
    pub world: String,
    pub dimension: Dimension,
    pub views: Vec<View>,
    pub source: Source<'a>,
    /// Names the textures used: others make every tile stale.
    pub textures: String,
    /// `None`: the page only searches places.
    pub sought: Option<Sought>,
    pub markers: Vec<Marker>,
    /// Where the page finds the players online, if it shows them.
    pub live_players: Option<&'a str>,
    /// The image of the head of a player, with `{name}` in its address.
    pub player_heads: Option<&'a str>,
    /// Carries the sea around the world on to the horizon.
    pub endless_sea: bool,
    /// Tells next to each iso tile where the sea is seen. Needs `endless_sea`.
    pub sea_mask: bool,
    /// The farthest the page zooms out: until a square of this many blocks fits the screen.
    pub widest_view: Option<u32>,
    /// The folder of a map of the same world: only the tiles that differ from its own are
    /// written, and the page takes the others there.
    pub base: Option<&'a Path>,
}

pub struct Written {
    /// Tiles drawn from the world, at the finest level.
    pub tiles: usize,
    pub chunks: usize,
    /// Those read again because they changed.
    pub changed: usize,
    pub layers: usize,
    pub stats: Stats,
}

/// Chunks of the smallest rectangle around those held in memory at once, unless a single group
/// of tiles takes more, and those along its sides.
const MAX_CHUNKS_HELD: i64 = 8192;
const MAX_SIDE_HELD: i64 = 128;
/// Changes with the way tiles are drawn.
const DRAWING_VERSION: u32 = 5;

impl Map<'_> {
    /// Draws what changed since the last run, calling `progress(done, total)` after each part.
    pub fn write(&self, dir: &Path, progress: impl Fn(usize, usize)) -> Result<Written> {
        let state_dir = dir.join("state");
        fs::create_dir_all(&state_dir).with_context(|| format!("creating {}", state_dir.display()))?;
        let options = self.source.options();
        let heights = heights_suffix(options);
        let scan_id = format!("{}{heights}", self.dimension.name());
        let scan_path = state_dir.join(format!("{scan_id}.scan"));
        let link = match self.base {
            Some(base) => {
                ensure!(std::path::absolute(base)? != std::path::absolute(dir)?, "the base map needs a folder of its own");
                page::link_between(dir, base)?
            }
            None => String::new(),
        };
        let old_scan = || Scan::load(&scan_path).or_else(|| Scan::load(&self.base?.join("state").join(format!("{scan_id}.scan"))));
        let (scan, mut stats) = match &self.source {
            Source::World { files, .. } => Scan::of_world(files, options.area, options, self.sought.as_ref(), old_scan()),
            Source::Schematic { grid, stamp, .. } => (Scan::of_grid(grid, *stamp), Stats::default()),
        };
        let changed = stats.chunks;
        scan.save(&scan_path)?;

        let sea = if self.endless_sea { self.find_sea(&scan)? } else { None };
        let key = format!("{DRAWING_VERSION} {} {}", self.world, self.textures);
        let mut layers = Vec::new();
        let mut batches: Vec<Batch> = Vec::new();
        for &view in &self.views {
            let id = format!("{}{}{heights}", dimension_prefix(self.dimension), view_id(view));
            let description = page::describe(self, view, (&scan_id, scan.extent()), options, sea);
            let settings = Settings { key: &key, description, sea, sea_mask: self.has_sea_mask(view) };
            let tiles_dir = dir.join("tiles").join(&id);
            let state_name = format!("{id}.layer");
            let base = self.base.map(|base| Base {
                tiles_dir: base.join("tiles").join(&id),
                state_path: base.join("state").join(&state_name),
                link: link.clone(),
            });
            let (layer, tasks) = Layer::plan(view, tiles_dir, state_dir.join(state_name), settings, &scan, base)?;
            for task in tasks {
                Batch::add(&mut batches, layers.len(), task);
            }
            layers.push((id, layer));
        }

        let textures = match &self.source {
            Source::World { load_textures, .. } if batches.iter().any(|batch| !batch.chunks.is_empty()) => load_textures(),
            _ => None,
        };
        let options = Options { textures: textures.or(options.textures), ..options };
        let load = |batch: &Batch| match &self.source {
            Source::World { files, .. } => read_only(files, &batch.chunks, options),
            Source::Schematic { .. } => (None, Stats::default()),
        };
        let mut loaded = batches.first().map(load);
        for (i, batch) in batches.iter().enumerate() {
            let Some((read, read_stats)) = loaded.take() else { break };
            for (name, count) in read_stats.unknown {
                *stats.unknown.entry(name).or_default() += count;
            }
            let grid = match &self.source {
                Source::World { .. } => read.as_ref(),
                Source::Schematic { grid, .. } => Some(*grid),
            };
            let (drawn, next) =
                rayon::join(|| batch.draw(&mut layers, grid, options.textures), || batches.get(i + 1).map(load));
            drawn?;
            loaded = next;
            progress(i + 1, batches.len());
        }
        for (_, layer) in &mut layers {
            layer.finish()?;
        }
        page::write_data(dir, &scan_id, &scan, self.sought.is_some())?;
        let first = layers.first().map_or("", |(id, _)| id);
        let shown = page::write(dir, self, first)?;
        Ok(Written {
            tiles: layers.iter().map(|(_, layer)| layer.drawn).sum(),
            chunks: scan.chunks.len(),
            changed,
            layers: shown,
            stats,
        })
    }

    fn has_sea_mask(&self, view: View) -> bool {
        self.sea_mask && self.endless_sea && matches!(view, View::Iso { .. })
    }

    /// `None` when there is nothing to draw.
    fn find_sea(&self, scan: &Scan) -> Result<Option<OpenSea>> {
        let outermost = sea::outermost_chunks(scan);
        if outermost.is_empty() {
            return Ok(None);
        }
        let found = match &self.source {
            Source::Schematic { grid, .. } => OpenSea::around(grid),
            Source::World { files, options, .. } => {
                let options = Options { buildings: None, with_volume: false, ..*options };
                read_only(files, &outermost, options).0.as_ref().and_then(OpenSea::in_grid)
            }
        };
        match found {
            Some(sea) => Ok(Some(sea)),
            None => bail!("--endless-sea needs a map that ends in the sea on all sides: try another --radius"),
        }
    }
}

/// Reads `chunks` from the regions that hold some.
fn read_only(files: &[RegionFile], chunks: &HashSet<ChunkPlace>, options: Options) -> (Option<Grid>, Stats) {
    let regions: HashSet<(i32, i32)> = chunks.iter().map(|&(x, z)| (x >> 5, z >> 5)).collect();
    let options = Options { only: Some(chunks), ..options };
    let read: Vec<_> = files
        .par_iter()
        .filter(|(_, x, z)| regions.contains(&(*x, *z)))
        .filter_map(|(path, x, z)| render::read_region(path, *x, *z, options).ok())
        .collect();
    let mut stats = Stats::default();
    let mut regions = Vec::with_capacity(read.len());
    for (region, region_stats) in read {
        stats.merge(region_stats);
        regions.push(region);
    }
    (Grid::assemble(&regions), stats)
}

fn heights_suffix(options: Options) -> String {
    match options.max_y {
        Some(y) if options.cut => format!("-cut{y}"),
        Some(y) => format!("-below{y}"),
        None => String::new(),
    }
}

fn dimension_prefix(dimension: Dimension) -> String {
    if dimension == Dimension::Overworld { String::new() } else { format!("{}-", dimension.name()) }
}

fn view_id(view: View) -> String {
    let View::Iso { from, time, .. } = view else { return "top".to_owned() };
    let time = if time == TimeOfDay::Noon { String::new() } else { format!("-{}", time_name(time)) };
    format!("iso-{}{time}", from_name(from))
}

fn from_name(from: ViewFrom) -> &'static str {
    match from {
        ViewFrom::SouthEast => "south-east",
        ViewFrom::SouthWest => "south-west",
        ViewFrom::NorthWest => "north-west",
        ViewFrom::NorthEast => "north-east",
    }
}

fn time_name(time: TimeOfDay) -> &'static str {
    match time {
        TimeOfDay::Morning => "morning",
        TimeOfDay::Noon => "noon",
        TimeOfDay::Sunset => "sunset",
        TimeOfDay::Night => "night",
    }
}

/// Tiles drawn from chunks read together.
struct Batch {
    /// By layer: its place among those drawn.
    tasks: Vec<(usize, Vec<Task>)>,
    chunks: HashSet<ChunkPlace>,
    /// First and last chunks, along x then z.
    bounds: [i32; 4],
}

const NO_BOUNDS: [i32; 4] = [i32::MAX, i32::MIN, i32::MAX, i32::MIN];

fn joined(a: [i32; 4], b: [i32; 4]) -> [i32; 4] {
    [a[0].min(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].max(b[3])]
}

fn chunks_in([x0, x1, z0, z1]: [i32; 4]) -> i64 {
    if x0 > x1 { 0 } else { (x1 as i64 - x0 as i64 + 1) * (z1 as i64 - z0 as i64 + 1) }
}

impl Batch {
    /// Puts `task` with those that read about the same place.
    fn add(batches: &mut Vec<Batch>, layer: usize, task: Task) {
        let bounds = task.chunks.iter().fold(NO_BOUNDS, |bounds, &(x, z)| joined(bounds, [x, x, z, z]));
        let best = (0..batches.len())
            .map(|i| (joined(batches[i].bounds, bounds), i))
            .filter(|(both, _)| {
                let [x0, x1, z0, z1] = both.map(i64::from);
                chunks_in(*both) <= MAX_CHUNKS_HELD && x1 - x0 < MAX_SIDE_HELD && z1 - z0 < MAX_SIDE_HELD
            })
            .min_by_key(|(both, i)| chunks_in(*both) - chunks_in(batches[*i].bounds))
            .map(|(_, i)| i);
        let i = best.unwrap_or_else(|| {
            batches.push(Batch { tasks: Vec::new(), chunks: HashSet::new(), bounds: NO_BOUNDS });
            batches.len() - 1
        });
        let batch = &mut batches[i];
        batch.bounds = joined(batch.bounds, bounds);
        batch.chunks.extend(&task.chunks);
        match batch.tasks.iter_mut().find(|(index, _)| *index == layer) {
            Some((_, tasks)) => tasks.push(task),
            None => batch.tasks.push((layer, vec![task])),
        }
    }

    fn draw(&self, layers: &mut [(String, Layer)], grid: Option<&Grid>, textures: Option<&Textures>) -> Result<()> {
        self.tasks.iter().try_for_each(|(layer, tasks)| layers[*layer].1.draw(tasks, grid, textures))
    }
}
