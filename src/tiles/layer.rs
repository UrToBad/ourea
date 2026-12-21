//! One view of the map: its tiles at every level, drawn from the chunks that changed.
//!
//! Level 0 is drawn from the world; each level above halves the one below, until the tiles
//! span at most 2 × 2. A state file remembers the chunks the tiles were drawn from, and the
//! tiles left to draw when a run was interrupted.
//!
//! A layer can lie over the same one of another map: it then only holds the tiles that differ.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use rayon::prelude::*;

use super::codec::{Reader, Writer};
use super::geometry::{Place, TILE_PIXELS, Terrain, View};
use super::scan::{ChunkPlace, Heights, Scan, load_heights, save_heights};
use super::sea::{self, OpenSea};
use crate::iso::{Picture, Pieces, Shot};
use crate::render::{Canvas, Grid, Window, top_down_window};
use crate::textures::Textures;
use crate::{jpeg, textures};

/// Tiles are drawn by groups: those below one tile of this level.
pub const GROUP_LEVEL: u32 = 5;
/// Side of the pieces drawn at once, in tiles of level 0: as a power of two.
const PIECE_LEVEL: u32 = 2;

/// The tile of `level` holding `place` of the finest one.
fn above((x, y): Place, level: u32) -> Place {
    (x >> level, y >> level)
}

/// How a layer is drawn, and told to the page.
pub struct Settings<'a> {
    pub key: &'a str,
    pub description: String,
    pub sea: Option<OpenSea>,
    /// Writes next to each tile where the sea is seen.
    pub sea_mask: bool,
}

/// The layer of another map this one lies over.
pub struct Base {
    pub tiles_dir: PathBuf,
    pub state_path: PathBuf,
    /// The folder of that map, as this one's page reaches it.
    pub link: String,
}

impl Base {
    /// Its state, if it was drawn as this layer is.
    fn load(&self, key: &str) -> Result<State> {
        let name = self.state_path.file_stem().unwrap_or_default().to_string_lossy();
        let Some(state) = State::load(&self.state_path) else {
            bail!("the base map has no view {name}: draw it first, with the same options but without --buildings and --base-map")
        };
        if state.key != key {
            bail!("the view {name} of the base map was drawn from another world, with other textures, options or version: draw it again")
        }
        if state.has_pending() {
            bail!("the base map is not finished: run its command again")
        }
        Ok(state)
    }
}

/// What a layer holds when it lies over another.
#[derive(PartialEq, Debug, Default)]
pub struct Overlay {
    pub link: String,
    /// How many levels the other has.
    pub levels: u32,
    /// See [`State::version`].
    pub version: i64,
    /// The finest tiles that differ, empty ones included.
    pub own: HashSet<Place>,
    /// Those that could have, but came out the same.
    alike: HashSet<Place>,
}

/// What a layer's tiles were drawn from.
#[derive(Default, PartialEq, Debug)]
pub struct State {
    /// The settings and the game's textures: another makes all the tiles stale.
    pub key: String,
    /// Read by the page's maker: see [`super::page`].
    pub description: String,
    chunks: HashMap<ChunkPlace, (i64, Option<Heights>)>,
    /// The finest tiles that exist.
    pub tiles: HashSet<Place>,
    /// The finest tiles still to draw.
    pending: HashSet<Place>,
    /// Groups whose tiles above [`GROUP_LEVEL`] are still to draw.
    pending_groups: HashSet<Place>,
    pub overlay: Option<Overlay>,
    /// When tiles were last written, in milliseconds: pages ask for them again when it changes.
    pub version: i64,
}

type Drawn = HashMap<ChunkPlace, (i64, Option<Heights>)>;

/// The finest tiles to draw again for a world that went from `old` to `new`.
fn tiles_between(view: View, old: &Drawn, new: &Drawn, terrain: &Terrain) -> HashSet<Place> {
    let changed = |a: &Drawn, b: &Drawn| {
        a.iter().filter(|(place, chunk)| b.get(place) != Some(chunk)).map(|(&place, _)| place).collect::<Vec<_>>()
    };
    let mut tiles = terrain.tiles_touched_by(view, &changed(new, old));
    let gone = changed(old, new);
    if !gone.is_empty() {
        tiles.extend(terrain_of(old).tiles_touched_by(view, &gone));
    }
    tiles
}

fn terrain_of(chunks: &Drawn) -> Terrain {
    Terrain::new(chunks.iter().filter_map(|(&place, &(_, heights))| Some((place, heights?))))
}

impl State {
    pub fn load(path: &Path) -> Option<State> {
        let data = fs::read(path).ok()?;
        let mut input = Reader(&data);
        let (key, description) = (input.text()?, input.text()?);
        let mut chunks = HashMap::new();
        for _ in 0..input.count()? {
            chunks.insert((input.int()?, input.int()?), (input.number()?, load_heights(&mut input)?));
        }
        let mut places = || -> Option<HashSet<Place>> {
            let (count, mut last) = (input.count()?, (0, 0));
            let mut places = HashSet::with_capacity(count);
            for _ in 0..count {
                last = (last.0 + input.number()?, last.1 + input.number()?);
                places.insert(last);
            }
            Some(places)
        };
        let (tiles, pending, pending_groups) = (places()?, places()?, places()?);
        let (own, alike) = (places().unwrap_or_default(), places().unwrap_or_default());
        // Files written before there were overlays end here.
        let overlay = input.text().zip(input.number()).filter(|(link, _)| !link.is_empty());
        // And those written before there were versions, here.
        let (version, base_version) = (input.number().unwrap_or(0), input.number().unwrap_or(0));
        let overlay = overlay.map(|(link, levels)| Overlay { link, levels: levels as u32, version: base_version, own, alike });
        Some(State { key, description, chunks, tiles, pending, pending_groups, overlay, version })
    }

    fn save(&self, path: &Path) -> Result<()> {
        let mut out = Writer::default();
        out.text(&self.key);
        out.text(&self.description);
        out.number(self.chunks.len() as i64);
        for (&(x, z), &(stamp, heights)) in &self.chunks {
            [x as i64, z as i64, stamp].into_iter().for_each(|number| out.number(number));
            save_heights(&mut out, heights);
        }
        let none = Overlay::default();
        let overlay = self.overlay.as_ref().unwrap_or(&none);
        for places in [&self.tiles, &self.pending, &self.pending_groups, &overlay.own, &overlay.alike] {
            let sorted: BTreeSet<Place> = places.iter().copied().collect();
            out.number(sorted.len() as i64);
            // Neighbours are close in number.
            let mut last = (0, 0);
            for (x, y) in sorted {
                out.number(x - last.0);
                out.number(y - last.1);
                last = (x, y);
            }
        }
        out.text(&overlay.link);
        out.number(overlay.levels as i64);
        out.number(self.version);
        out.number(overlay.version);
        out.save(path)
    }

    fn has_pending(&self) -> bool {
        !self.pending.is_empty() || !self.pending_groups.is_empty()
    }
}

/// What to draw in a group, and the chunks that takes.
pub struct Task {
    pub group: Place,
    pub chunks: HashSet<ChunkPlace>,
    tiles: HashSet<Place>,
    /// Tiles that are again those of the base map.
    released: HashSet<Place>,
}

pub struct Layer {
    pub view: View,
    dir: PathBuf,
    /// The tiles of the base map.
    base_dir: Option<PathBuf>,
    state_path: PathBuf,
    pub state: State,
    haze_heights: (i32, i32),
    sea: Option<OpenSea>,
    sea_mask: bool,
    /// The tile of the sea at each level, once needed.
    sea_tiles: Vec<Canvas>,
    pub drawn: usize,
}

impl Layer {
    /// Compares the world to what was drawn last time. Tiles go to `dir`.
    pub fn plan(
        view: View,
        dir: PathBuf,
        state_path: PathBuf,
        Settings { key, description, sea, sea_mask }: Settings,
        scan: &Scan,
        base: Option<Base>,
    ) -> Result<(Layer, Vec<Task>)> {
        let chunks: Drawn = scan.chunks.iter().map(|(&place, chunk)| (place, (chunk.stamp, chunk.heights))).collect();
        let terrain = Terrain::new(scan.drawn());
        let haze_heights = scan.bounds();
        let (low, high) = haze_heights;
        let mut key = format!("{key} {low} {high} {}", view.finest_zoom());
        if let Some(OpenSea { sea, color }) = sea {
            key += &format!(" sea {} {} {color:?}", sea.level, sea.biome.index());
        }
        if sea_mask {
            key += " mask";
        }
        let mut old = State::load(&state_path).unwrap_or_default();
        let mut released = HashSet::new();
        let (key, stale, overlay) = match &base {
            None => {
                let mut stale = old.pending.clone();
                if old.key == key {
                    stale.extend(tiles_between(view, &old.chunks, &chunks, &terrain));
                } else {
                    stale.extend(&old.tiles);
                    stale.extend(terrain.tiles_touched_by(view, &terrain.chunks().collect::<Vec<_>>()));
                }
                (key, stale, None)
            }
            Some(base) => {
                let shared = base.load(&key)?;
                let key = format!("{key} over {}", base.tiles_dir.display());
                if old.key != key {
                    if dir.exists() {
                        fs::remove_dir_all(&dir).with_context(|| format!("removing {}", dir.display()))?;
                    }
                    old = State { chunks: shared.chunks.clone(), tiles: shared.tiles.clone(), ..State::default() };
                }
                let mut changed = tiles_between(view, &old.chunks, &chunks, &terrain);
                changed.extend(&old.pending);
                let had = old.overlay.take().unwrap_or_default();
                let mut own = tiles_between(view, &shared.chunks, &chunks, &terrain);
                let is_stale = |tile: &Place| changed.contains(tile) || !(had.own.contains(tile) || had.alike.contains(tile));
                let stale: HashSet<Place> = own.iter().copied().filter(is_stale).collect();
                released = changed.union(&had.own).copied().filter(|tile| !own.contains(tile)).collect();
                let alike: HashSet<Place> = had.alike.iter().copied().filter(|tile| own.contains(tile) && !stale.contains(tile)).collect();
                own.retain(|tile| !alike.contains(tile));
                for tile in &released {
                    if shared.tiles.contains(tile) { old.tiles.insert(*tile) } else { old.tiles.remove(tile) };
                }
                (key, stale, Some(Overlay { link: base.link.clone(), levels: level_count(&shared.tiles), version: shared.version, own, alike }))
            }
        };
        let tasks = tasks(&terrain, view, &stale, &released);
        let pending = stale.union(&released).copied().collect();
        let state = State { key, description, chunks, tiles: old.tiles, pending, pending_groups: old.pending_groups, overlay, version: old.version };
        let base_dir = base.map(|base| base.tiles_dir);
        let layer = Layer { view, dir, base_dir, state_path, state, haze_heights, sea, sea_mask, sea_tiles: Vec::new(), drawn: 0 };
        fs::create_dir_all(&layer.dir).with_context(|| format!("creating {}", layer.dir.display()))?;
        if !layer.state.pending.is_empty() {
            layer.state.save(&layer.state_path)?;
        }
        Ok((layer, tasks))
    }

    /// Draws the tiles of `tasks`, whose chunks are all in `grid` (`None` when they are empty).
    pub fn draw(&mut self, tasks: &[Task], grid: Option<&Grid>, textures: Option<&Textures>) -> Result<()> {
        let pieces = match (self.view, grid) {
            (View::Iso { from: view, time, .. }, Some(grid)) => {
                let shot = Shot { zoom: self.view.finest_zoom(), view, time };
                Pieces::new(grid, textures, shot, self.haze_heights, self.sea.map(|open| open.sea))
            }
            _ => None,
        };
        if self.sea_tiles.is_empty() && self.base_dir.is_none() {
            let finest = match (self.view, self.sea) {
                (View::Top, Some(open)) => Some(open.plain_tile()),
                (View::Iso { .. }, Some(_)) => pieces.as_ref().map(|pieces| pieces.open_sea(TILE_PIXELS)),
                (_, None) => None,
            };
            if let Some(finest) = finest {
                fs::create_dir_all(self.dir.join("0")).with_context(|| format!("creating {}", self.dir.display()))?;
                finest.write(&self.dir.join("0").join(sea::file(self.view)))?;
                self.sea_tiles = sea::tiles_by_level(finest);
            }
        }
        self.load_sea()?;
        let painter = Painter { view: self.view, pieces, grid, textures, sea: self.sea, sea_mask: self.sea_mask };
        for task in tasks {
            for level in 0..=GROUP_LEVEL {
                let level_dir = self.dir.join(level.to_string());
                fs::create_dir_all(&level_dir).with_context(|| format!("creating {}", level_dir.display()))?;
            }
            let stale = task.tiles.union(&task.released).copied().collect();
            let Branch { written, alike, .. } = self.draw_branch(GROUP_LEVEL, task.group, &stale, &painter)?;
            stale.iter().for_each(|tile| {
                self.state.pending.remove(tile);
            });
            task.tiles.iter().for_each(|tile| {
                self.state.tiles.remove(tile);
            });
            self.drawn += written.len();
            self.state.tiles.extend(written);
            if let Some(overlay) = &mut self.state.overlay {
                overlay.own.retain(|tile| !alike.contains(tile));
                overlay.alike.extend(alike);
            }
            self.state.pending_groups.insert(task.group);
        }
        self.state.save(&self.state_path)
    }

    /// Reads the tiles of the sea drawn by an earlier run, or for the base map.
    fn load_sea(&mut self) -> Result<()> {
        let Some(open) = self.sea.filter(|_| self.sea_tiles.is_empty()) else { return Ok(()) };
        let path = self.base_dir.as_ref().unwrap_or(&self.dir).join("0").join(sea::file(self.view));
        self.sea_tiles = sea::tiles_by_level(if path.exists() { read_tile(&path)? } else { open.plain_tile() });
        Ok(())
    }

    fn sea_tile(&self, level: u32) -> Option<&Canvas> {
        self.sea_tiles.get(level as usize).or(self.sea_tiles.last())
    }

    /// Draws the `stale` tiles under `place`, then that tile.
    fn draw_branch(&self, level: u32, place: Place, stale: &HashSet<Place>, painter: &Painter) -> Result<Branch> {
        if level == PIECE_LEVEL {
            return self.draw_piece(place, stale, painter);
        }
        let branches: Vec<(Place, Branch)> = quarters(place)
            .into_par_iter()
            .map(|quarter| {
                let is_stale = stale.iter().any(|&tile| above(tile, level - 1) == quarter);
                let branch = if is_stale { self.draw_branch(level - 1, quarter, stale, painter)? } else { self.unchanged(level - 1, quarter)? };
                Ok((quarter, branch))
            })
            .collect::<Result<_>>()?;
        self.shrink(level, place, branches)
    }

    fn unchanged(&self, level: u32, place: Place) -> Result<Branch> {
        let picture = self.kept(level, place).map(|path| self.read(&path)).transpose()?;
        Ok(Branch { picture, is_own: self.is_own(level, place), ..Branch::default() })
    }

    /// Writes a tile just drawn, unless it looks like the one of the base map.
    fn keep(&self, tile: Place, picture: Option<Picture>) -> Result<Branch> {
        self.write(0, tile, picture.as_ref())?;
        let written = if picture.is_some() { vec![tile] } else { Vec::new() };
        if let Some(base) = &self.base_dir {
            let path = base.join(self.file(0, tile));
            let shared = if path.exists() { Some(self.read(&path)?) } else { None };
            let is_alike = match (&picture, &shared) {
                (Some(_), Some(shared)) => look_alike(&read_tile(&self.path(0, tile))?, &shared.image),
                (drawn, shared) => drawn.is_none() && shared.is_none(),
            };
            if is_alike {
                self.write(0, tile, None)?;
                return Ok(Branch { picture: shared, is_own: false, written, alike: vec![tile] });
            }
        }
        Ok(Branch { picture, is_own: true, written, alike: Vec::new() })
    }

    /// Whether this layer holds the tile itself, rather than the one it lies over.
    fn is_own(&self, level: u32, place: Place) -> bool {
        self.state.overlay.as_ref().is_none_or(|overlay| {
            level >= overlay.levels || overlay.own.iter().any(|&tile| above(tile, level) == place)
        })
    }

    /// Where a tile already drawn is, in this map or the base one.
    fn kept(&self, level: u32, place: Place) -> Option<PathBuf> {
        let path = match &self.base_dir {
            Some(base) if !self.is_own(level, place) => base.join(self.file(level, place)),
            _ => self.path(level, place),
        };
        path.exists().then_some(path)
    }

    /// The tile `place` of `level`, from those below.
    fn shrink(&self, level: u32, place: Place, branches: Vec<(Place, Branch)>) -> Result<Branch> {
        let is_shared = |base: &PathBuf| {
            let has_level = self.state.overlay.as_ref().is_some_and(|overlay| level < overlay.levels);
            (has_level && branches.iter().all(|(_, branch)| !branch.is_own)).then(|| base.join(self.file(level, place)))
        };
        let shared = self.base_dir.as_ref().and_then(is_shared);
        let picture = match &shared {
            Some(path) => if path.exists() { Some(self.read(path)?) } else { None },
            None => {
                let quarters: Vec<(Place, &Picture)> =
                    branches.iter().filter_map(|(place, branch)| Some((*place, branch.picture.as_ref()?))).collect();
                (!quarters.is_empty()).then(|| {
                    let images: Vec<(Place, &Canvas)> = quarters.iter().map(|(place, picture)| (*place, &picture.image)).collect();
                    let seas: Vec<(Place, &Canvas)> =
                        quarters.iter().filter_map(|(place, picture)| Some((*place, picture.sea.as_ref()?))).collect();
                    Picture {
                        image: shrink_into_one(place, &images, self.sea_tile(level - 1)),
                        sea: self.sea_mask.then(|| shrink_into_one(place, &seas, Some(&sea::ALL_SEA))),
                    }
                })
            }
        };
        self.write(level, place, picture.as_ref().filter(|_| shared.is_none()))?;
        let mut shrunk = Branch { picture, is_own: shared.is_none(), ..Branch::default() };
        for (_, branch) in branches {
            shrunk.written.extend(branch.written);
            shrunk.alike.extend(branch.alike);
        }
        Ok(shrunk)
    }

    /// The tiles of level 0 under `place`, drawn at once, and those up to it.
    fn draw_piece(&self, place: Place, stale: &HashSet<Place>, painter: &Painter) -> Result<Branch> {
        let side = 1i64 << PIECE_LEVEL;
        let (left, top) = (place.0 * side, place.1 * side);
        let inside = (0..side * side).map(|i| (left + i % side, top + i / side)).filter(|tile| stale.contains(tile));
        let (wanted, released): (Vec<Place>, Vec<Place>) = inside.partition(|&tile| self.is_own(0, tile));
        released.iter().try_for_each(|&tile| self.write(0, tile, None))?;
        let (mut min, mut max) = ((i64::MAX, i64::MAX), (i64::MIN, i64::MIN));
        for &(x, y) in &wanted {
            (min, max) = ((min.0.min(x), min.1.min(y)), (max.0.max(x), max.1.max(y)));
        }
        let drawn = if wanted.is_empty() {
            None
        } else {
            painter.draw(min, ((max.0 - min.0 + 1) as usize, (max.1 - min.1 + 1) as usize))
        };
        let drawn = drawn.as_ref();
        let mut level: Vec<(Place, Branch)> = (0..side * side)
            .into_par_iter()
            .map(|i| {
                let tile = (left + i % side, top + i / side);
                if !wanted.contains(&tile) {
                    return Ok((tile, self.unchanged(0, tile)?));
                }
                let at = ((tile.0 - min.0) as usize, (tile.1 - min.1) as usize);
                let picture = drawn.and_then(|drawn| {
                    Some(Picture { image: cut_out(&drawn.image, at)?, sea: drawn.sea.as_ref().and_then(|sea| cut_out(sea, at)) })
                });
                Ok((tile, self.keep(tile, picture)?))
            })
            .collect::<Result<_>>()?;
        for above_level in 1..=PIECE_LEVEL {
            let mut parents: BTreeMap<Place, Vec<(Place, Branch)>> = BTreeMap::new();
            for (tile, branch) in level {
                parents.entry(above(tile, 1)).or_default().push((tile, branch));
            }
            level = parents
                .into_par_iter()
                .map(|(place, branches)| Ok((place, self.shrink(above_level, place, branches)?)))
                .collect::<Result<_>>()?;
        }
        level.pop().map(|(_, branch)| branch).context("a piece has no tile")
    }

    /// Draws the levels above the groups. Returns how many levels the layer has.
    pub fn finish(&mut self) -> Result<u32> {
        if !self.state.pending_groups.is_empty() {
            let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_millis() as i64);
            self.state.version = now.max(self.state.version + 1);
            self.load_sea()?;
        }
        let mut existing: HashSet<Place> = self.state.tiles.iter().map(|&tile| above(tile, GROUP_LEVEL)).collect();
        let mut stale = self.state.pending_groups.clone();
        let mut level = GROUP_LEVEL;
        while !fits_on_screen(&existing) {
            level += 1;
            existing = existing.into_iter().map(|tile| above(tile, 1)).collect();
            stale = stale.into_iter().map(|tile| above(tile, 1)).collect();
            // All of them when the world grew into a new level.
            stale.extend(existing.iter().filter(|&&tile| self.kept(level, tile).is_none()));
            let level_dir = self.dir.join(level.to_string());
            fs::create_dir_all(&level_dir).with_context(|| format!("creating {}", level_dir.display()))?;
            stale.par_iter().try_for_each(|&place| {
                let branches = quarters(place).into_iter().map(|quarter| Ok((quarter, self.unchanged(level - 1, quarter)?)));
                self.shrink(level, place, branches.collect::<Result<_>>()?).map(|_| ())
            })?;
        }
        if self.base_dir.is_none() {
            for (sea_level, tile) in (0..=level).zip(&self.sea_tiles).skip(1) {
                tile.write(&self.dir.join(sea_level.to_string()).join(sea::file(self.view)))?;
            }
        }
        self.state.pending_groups.clear();
        self.state.save(&self.state_path)?;
        Ok(level + 1)
    }

    fn path(&self, level: u32, place: Place) -> PathBuf {
        self.dir.join(self.file(level, place))
    }

    fn file(&self, level: u32, (x, y): Place) -> PathBuf {
        Path::new(&level.to_string()).join(format!("{x}_{y}.{}", extension(self.view)))
    }

    /// Writes a tile, or removes the one that was there when there is nothing to show.
    fn write(&self, level: u32, place: Place, picture: Option<&Picture>) -> Result<()> {
        let path = self.path(level, place);
        write_or_remove(&sea::mask_of(&path), picture.and_then(|picture| picture.sea.as_ref()))?;
        write_or_remove(&path, picture.map(|picture| &picture.image))
    }

    /// The tile at `path`, of this map or the base one.
    fn read(&self, path: &Path) -> Result<Picture> {
        let sea = if self.sea_mask { Some(read_tile(&sea::mask_of(path))?) } else { None };
        Ok(Picture { image: read_tile(path)?, sea })
    }
}

fn write_or_remove(path: &Path, canvas: Option<&Canvas>) -> Result<()> {
    match canvas {
        Some(canvas) => canvas.write(path),
        None if path.exists() => fs::remove_file(path).with_context(|| format!("removing {}", path.display())),
        None => Ok(()),
    }
}

/// Views from above are made of flat squares, which a PNG keeps sharp; iso ones are far lighter
/// in JPEG.
pub fn extension(view: View) -> &'static str {
    match view {
        View::Top => "png",
        View::Iso { .. } => "jpg",
    }
}

#[derive(Default)]
struct Branch {
    /// `None` when nothing shows.
    picture: Option<Picture>,
    /// Not the tile of the base map.
    is_own: bool,
    /// The finest tiles drawn that show something.
    written: Vec<Place>,
    /// Those that look like the base map's.
    alike: Vec<Place>,
}

fn quarters((x, y): Place) -> Vec<Place> {
    vec![(2 * x, 2 * y), (2 * x + 1, 2 * y), (2 * x, 2 * y + 1), (2 * x + 1, 2 * y + 1)]
}

/// Groups the `stale` tiles, with the chunks each group depends on, and the `released` ones.
fn tasks(terrain: &Terrain, view: View, stale: &HashSet<Place>, released: &HashSet<Place>) -> Vec<Task> {
    let mut by_group: BTreeMap<Place, HashSet<Place>> = BTreeMap::new();
    for &tile in stale {
        by_group.entry(above(tile, GROUP_LEVEL)).or_default().insert(tile);
    }
    if by_group.is_empty() && released.is_empty() {
        return Vec::new();
    }
    let all: Vec<ChunkPlace> = if stale.is_empty() { Vec::new() } else { terrain.chunks().collect() };
    let needs: Vec<(Place, ChunkPlace)> = all
        .par_chunks(256)
        .flat_map_iter(|chunks| {
            let (mut pairs, mut touched) = (Vec::new(), Vec::new());
            for &place in chunks {
                terrain.tiles_touched(view, place, &mut touched);
                let groups: BTreeSet<Place> =
                    touched.drain(..).filter(|tile| stale.contains(tile)).map(|tile| above(tile, GROUP_LEVEL)).collect();
                pairs.extend(groups.into_iter().map(|group| (group, place)));
            }
            pairs
        })
        .collect();
    let mut tasks: BTreeMap<Place, Task> = by_group
        .into_iter()
        .map(|(group, tiles)| (group, Task { group, tiles, chunks: HashSet::new(), released: HashSet::new() }))
        .collect();
    for &tile in released {
        let group = above(tile, GROUP_LEVEL);
        let none = || Task { group, tiles: HashSet::new(), chunks: HashSet::new(), released: HashSet::new() };
        tasks.entry(group).or_insert_with(none).released.insert(tile);
    }
    for (group, chunk) in needs {
        if let Some(task) = tasks.get_mut(&group) {
            task.chunks.insert(chunk);
        }
    }
    tasks.into_values().collect()
}

struct Painter<'a> {
    view: View,
    pieces: Option<Pieces<'a>>,
    grid: Option<&'a Grid>,
    textures: Option<&'a Textures>,
    sea: Option<OpenSea>,
    sea_mask: bool,
}

impl Painter<'_> {
    /// The `columns` × `rows` tiles of level 0 from `(x, y)`, in one image.
    fn draw(&self, (x, y): Place, (columns, rows): (usize, usize)) -> Option<Picture> {
        let side = TILE_PIXELS as i64;
        if let Some(pieces) = &self.pieces {
            let drawn = pieces.draw((x * side, y * side), (columns * TILE_PIXELS, rows * TILE_PIXELS));
            return Some(Picture { sea: drawn.sea.filter(|_| self.sea_mask), ..drawn });
        }
        let (grid, View::Top) = (self.grid?, self.view) else { return None };
        let zoom = self.view.finest_zoom();
        let blocks = TILE_PIXELS / zoom;
        let window = Window {
            left: x * blocks as i64 - grid.origin_x as i64,
            top: y * blocks as i64 - grid.origin_z as i64,
            width: columns * blocks,
            height: rows * blocks,
        };
        let mut drawn = top_down_window(grid, self.textures, zoom, window, true);
        if let Some(open) = self.sea {
            open.under(&mut drawn);
        }
        Some(Picture { image: drawn, sea: None })
    }
}

/// The tile in column `x`, row `y` of `drawn`; `None` when it is empty.
fn cut_out(drawn: &Canvas, (x, y): (usize, usize)) -> Option<Canvas> {
    let mut rgba = Vec::with_capacity(TILE_PIXELS * TILE_PIXELS * 4);
    for line in 0..TILE_PIXELS {
        let start = ((y * TILE_PIXELS + line) * drawn.width + x * TILE_PIXELS) * 4;
        rgba.extend_from_slice(&drawn.rgba[start..start + TILE_PIXELS * 4]);
    }
    rgba.iter().skip(3).step_by(4).any(|&alpha| alpha > 0).then_some(Canvas { width: TILE_PIXELS, height: TILE_PIXELS, rgba })
}

fn read_tile(path: &Path) -> Result<Canvas> {
    let data = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let read = if path.extension().is_some_and(|extension| extension == "jpg") {
        jpeg::read(&data)
    } else {
        textures::decode_image(&data).map(|image| (image.rgba, (image.width, image.height)))
    };
    let (rgba, (width, height)) = read.with_context(|| format!("reading {}", path.display()))?;
    anyhow::ensure!((width, height) == (TILE_PIXELS, TILE_PIXELS), "{} is not a tile", path.display());
    Ok(Canvas { width, height, rgba })
}

/// Whether two tiles only differ by their grain, which changes with the chunks they were drawn
/// with: no square of 8 × 8 pixels changes by more than 4 levels of 255 on average.
fn look_alike(a: &Canvas, b: &Canvas) -> bool {
    const SIDE: usize = 8;
    const MAX_CHANGE: i32 = 4 * (SIDE * SIDE) as i32;
    (0..a.width * a.height / (SIDE * SIDE)).all(|square| {
        let (left, top) = (square % (a.width / SIDE) * SIDE, square / (a.width / SIDE) * SIDE);
        (0..4).all(|channel| {
            let pixels = (0..SIDE * SIDE).map(|i| ((top + i / SIDE) * a.width + left + i % SIDE) * 4 + channel);
            pixels.map(|at| a.rgba[at] as i32 - b.rgba[at] as i32).sum::<i32>().abs() <= MAX_CHANGE
        })
    })
}

/// Whether the tiles span at most 2 × 2: they are aligned on the world's coordinates, so a map
/// straddling `x = 0` never fits in a single one.
fn fits_on_screen(tiles: &HashSet<Place>) -> bool {
    let (mut x0, mut x1, mut y0, mut y1) = (i64::MAX, i64::MIN, i64::MAX, i64::MIN);
    for &(x, y) in tiles {
        (x0, x1, y0, y1) = (x0.min(x), x1.max(x), y0.min(y), y1.max(y));
    }
    tiles.is_empty() || (x1 - x0 <= 1 && y1 - y0 <= 1)
}

/// How many levels these finest tiles make.
fn level_count(tiles: &HashSet<Place>) -> u32 {
    let mut level = GROUP_LEVEL;
    let mut existing: HashSet<Place> = tiles.iter().map(|&tile| above(tile, level)).collect();
    while !fits_on_screen(&existing) {
        level += 1;
        existing = existing.into_iter().map(|tile| above(tile, 1)).collect();
    }
    level + 1
}

/// The tile `place` of a level, from its quarters in the level below, each halved. `missing`
/// takes the place of those there are not.
pub fn shrink_into_one(place: Place, drawn: &[(Place, &Canvas)], missing: Option<&Canvas>) -> Canvas {
    let half = TILE_PIXELS / 2;
    let mut rgba = vec![0u8; TILE_PIXELS * TILE_PIXELS * 4];
    for (tx, ty) in quarters(place) {
        let found = drawn.iter().find(|(quarter, _)| *quarter == (tx, ty)).map(|(_, canvas)| *canvas);
        let Some(quarter) = found.or(missing) else { continue };
        let (left, top) = ((tx - place.0 * 2) as usize * half, (ty - place.1 * 2) as usize * half);
        for y in 0..half {
            for x in 0..half {
                let at = ((top + y) * TILE_PIXELS + left + x) * 4;
                rgba[at..at + 4].copy_from_slice(&halved_pixel(quarter, x, y));
            }
        }
    }
    Canvas { width: TILE_PIXELS, height: TILE_PIXELS, rgba }
}

/// The mean of 2 × 2 pixels, weighted by their opacity so that empty ones do not darken it.
fn halved_pixel(canvas: &Canvas, x: usize, y: usize) -> [u8; 4] {
    let (mut color, mut alpha) = ([0u32; 3], 0u32);
    for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
        let at = ((2 * y + dy) * canvas.width + 2 * x + dx) * 4;
        let p = &canvas.rgba[at..at + 4];
        let a = p[3] as u32;
        (0..3).for_each(|k| color[k] += p[k] as u32 * a);
        alpha += a;
    }
    if alpha == 0 {
        return [0; 4];
    }
    let [r, g, b] = color.map(|c| ((c + alpha / 2) / alpha) as u8);
    [r, g, b, (alpha / 4) as u8]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled(color: [u8; 4]) -> Canvas {
        Canvas { width: TILE_PIXELS, height: TILE_PIXELS, rgba: color.repeat(TILE_PIXELS * TILE_PIXELS) }
    }

    #[test]
    fn empty_pixels_do_not_darken_their_neighbours() {
        let mut canvas = filled([0; 4]);
        canvas.rgba[..4].copy_from_slice(&[200, 100, 50, 255]);
        assert_eq!(halved_pixel(&canvas, 0, 0), [200, 100, 50, 63]);
        assert_eq!(halved_pixel(&canvas, 1, 0), [0; 4]);
    }

    #[test]
    fn quarters_land_in_their_corner() {
        // Tile (-1, 0) of the level above holds (-2, 0), (-1, 0), (-2, 1), (-1, 1).
        assert_eq!(quarters((-1, 0)), [(-2, 0), (-1, 0), (-2, 1), (-1, 1)]);
        let tile = shrink_into_one((-1, 0), &[((-1, 1), &filled([10, 20, 30, 255]))], None);
        let at = |x: usize, y: usize| &tile.rgba[(y * TILE_PIXELS + x) * 4..][..4];
        assert_eq!(at(200, 200), [10, 20, 30, 255]);
        assert_eq!(at(10, 10), [0, 0, 0, 0]);
        assert_eq!(at(200, 10), [0, 0, 0, 0]);
        let at_sea = shrink_into_one((-1, 0), &[((-1, 1), &filled([10, 20, 30, 255]))], Some(&filled([0, 0, 90, 255])));
        assert_eq!((&at_sea.rgba[..4], at_sea.rgba.last_chunk()), (&[0, 0, 90, 255][..], Some(&[10, 20, 30, 255])));
    }

    #[test]
    fn maps_straddling_the_origin_stop_shrinking() {
        assert!(fits_on_screen(&HashSet::from([(-1, -1), (0, 0)])));
        assert!(!fits_on_screen(&HashSet::from([(-1, 0), (1, 0)])));
        assert!(fits_on_screen(&HashSet::new()));
    }

    #[test]
    fn grain_is_told_from_changes() {
        let plain = filled([100, 100, 100, 255]);
        let changed = |change: &dyn Fn(usize) -> i32| {
            let mut tile = filled([100, 100, 100, 255]);
            tile.rgba.chunks_mut(4).enumerate().for_each(|(i, pixel)| pixel[1] = (100 + change(i)) as u8);
            tile
        };
        assert!(look_alike(&plain, &changed(&|i| if i % 2 == 0 { 30 } else { -30 })));
        // A thin post, four pixels high, in the last square.
        let post = |i: usize| if i % TILE_PIXELS == TILE_PIXELS - 1 && i / TILE_PIXELS >= TILE_PIXELS - 4 { 90 } else { 0 };
        assert!(!look_alike(&plain, &changed(&post)));
    }

    #[test]
    fn levels_stop_once_the_map_fits() {
        assert_eq!(level_count(&HashSet::from([(-1, 0), (31, 63)])), GROUP_LEVEL + 1);
        // Groups 0 to 4, then 0 to 2, then 0 and 1.
        assert_eq!(level_count(&HashSet::from([(0, 0), (4 * 32, 0)])), GROUP_LEVEL + 3);
    }

    #[test]
    fn states_are_read_back() {
        let heights = Some(Heights { top: 100, low: 30, surface: 64 });
        let state = State {
            key: "a key".into(),
            description: "d".into(),
            chunks: HashMap::from([((1, -2), (12, heights)), ((0, 0), (-9, None))]),
            tiles: HashSet::from([(-5, 3), (10, 10), (10, -400)]),
            pending: HashSet::from([(1, 1)]),
            pending_groups: HashSet::new(),
            overlay: Some(Overlay { link: "../base".into(), levels: 7, version: 5, own: HashSet::from([(10, 10)]), alike: HashSet::from([(2, 3)]) }),
            version: 1_790_000_000_000,
        };
        let path = std::env::temp_dir().join(format!("ourea-state-{}.bin", std::process::id()));
        state.save(&path).unwrap();
        let read = State::load(&path);
        fs::remove_file(&path).unwrap();
        assert_eq!(read, Some(state));
    }
}
