use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::net::SocketAddr;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::{Parser, ValueEnum};
use rayon::prelude::*;

use ourea::buildings::{self, Buildings};
use ourea::chunk::Chunk;
use ourea::iso::{Frame, Shot, TimeOfDay, ViewFrom};
use ourea::render::{self, Grid, Options, RegionColumns, Stats};
use ourea::schematic::{self, Schematic};
use ourea::textures::Textures;
use ourea::world::{Area, Dimension, RegionFile, find_region_dir, parse_center, region_files};
use ourea::tiles::{self, Sought};
use ourea::watch::{self, Watcher};
use ourea::{iso, leftovers, live_players, markers, nbt, region, serve, textures, turntable};

const NETHER_DEFAULT_MAX_Y: i32 = 100;

#[derive(Parser, Clone)]
#[command(
    name = "ourea",
    version,
    about = "Map renderer for Minecraft worlds (Java Edition, 1.2 to 26.x) and schematics, top-down or isometric."
)]
struct Args {
    #[arg(
        help = "World folder (the one holding level.dat), a `region` folder, or a schematic (.litematic, .schem, .schematic, .nbt)"
    )]
    world: PathBuf,

    #[arg(short, long, default_value = "map.png", help = "Image to write: a .png (nothing lost), a .jpg (far lighter), or a .gif with --turntable")]
    output: PathBuf,

    #[arg(short, long, value_enum, default_value_t = Dimension::Overworld, help = "Dimension to draw")]
    dimension: Dimension,

    #[arg(
        long = "view",
        value_enum,
        default_values_t = [View::Top],
        value_delimiter = ',',
        help = "Kind of view, or with --tiles several of them: `top,iso`"
    )]
    views: Vec<View>,

    #[arg(
        long,
        value_enum,
        default_value_t = Corner::SouthEast,
        help = "Iso view: the corner of the world it is seen from"
    )]
    from: Corner,

    #[arg(long, requires = "tiles", conflicts_with = "from", help = "With --tiles: the iso view from each of the four corners")]
    all_corners: bool,

    #[arg(long, requires = "tiles", help = "With --tiles: iso blocks up to 64 pixels wide instead of 32, for a map about four times as heavy")]
    fine: bool,

    #[arg(long, value_enum, default_value_t = Time::Noon, help = "Iso view: the time of day it is lit at")]
    time: Time,

    #[arg(long, help = "Iso view: an animation going once round the scene, a GIF or a PNG by the extension of --output")]
    turntable: bool,

    #[arg(
        long,
        default_value_t = 48,
        value_parser = clap::value_parser!(u32).range(4..=240),
        requires = "turntable",
        help = "Number of images in the turn of --turntable"
    )]
    frames: u32,

    #[arg(
        long,
        value_name = "SECONDS",
        default_value_t = 4.8,
        value_parser = parse_turn_time,
        requires = "turntable",
        help = "How long the turn of --turntable lasts: less is faster (add --frames to keep slow turns smooth)"
    )]
    turn_time: f32,

    #[arg(
        long,
        allow_negative_numbers = true,
        help = "Height to start looking down from (100 by default in the Nether, below its bedrock roof)"
    )]
    max_y: Option<i32>,

    #[arg(
        long,
        value_name = "Y",
        allow_negative_numbers = true,
        conflicts_with = "max_y",
        help = "Cut the world at this height and draw what lies below, caves, mines and redstone included"
    )]
    cut: Option<i32>,

    #[arg(
        long,
        value_parser = parse_center,
        allow_hyphen_values = true,
        default_value = "0,0",
        help = "Centre of the area to draw, in block coordinates `x,z`"
    )]
    center: (i32, i32),

    #[arg(short, long, help = "Only draw the regions within this many blocks of the centre")]
    radius: Option<u32>,

    #[arg(
        long,
        value_name = "WIDTHxHEIGHT",
        value_parser = parse_size,
        conflicts_with_all = ["radius", "tiles"],
        help = "Image size in pixels, e.g. 1920x1080: the image is framed on --center and the world around fills it"
    )]
    size: Option<(usize, usize)>,

    #[arg(long, default_value_t = 10, help = "Number of blocks without a colour to list at the end")]
    unknown: usize,

    #[arg(long, help = "Game jar to read textures from (default: the world's version, found next to saves/)")]
    jar: Option<PathBuf>,

    #[arg(long, help = "Flat colours, without the game's textures")]
    no_textures: bool,

    #[arg(
        short,
        long,
        default_value_t = 1,
        value_parser = clap::value_parser!(u32).range(1..=64),
        help = "Scale: each block is zoom × zoom pixels (16 shows whole textures; 4 is good for iso, which goes up to 64)"
    )]
    zoom: u32,

    #[arg(
        long,
        value_name = "BLOCKS",
        value_parser = parse_shrink,
        conflicts_with_all = ["zoom", "size", "tiles"],
        help = "Top-down view: each pixel stands for BLOCKS × BLOCKS blocks (2, 4, 8… 64), to fit a whole world in one image"
    )]
    shrink: Option<usize>,

    #[arg(
        long,
        value_name = "FILE",
        help = "Schematics to add to the world before drawing it, listed in a JSON file with their place and rotation \
                (see the README): the world itself is not changed. With --tiles, a folder of such files makes a map of \
                each, in a folder of its name, over a map of the world alone in `base`"
    )]
    buildings: Option<PathBuf>,

    #[arg(
        long,
        value_name = "DIR",
        requires_all = ["tiles", "buildings"],
        help = "With --tiles and --buildings: the map of the world without the buildings, drawn with the same options. \
                Only the tiles that differ are drawn and written, the page takes the others there"
    )]
    base_map: Option<PathBuf>,

    #[arg(long, help = "Print the NBT tree of the first chunk found (or of the schematic) instead of drawing")]
    inspect: bool,

    #[arg(
        long,
        value_name = "DIR",
        conflicts_with_all = ["output", "zoom"],
        help = "Write a zoomable map into this folder instead of an image: open its index.html in a browser. \
                Run it again to draw only what changed, or with another view, time or dimension to add it to the map"
    )]
    tiles: Option<PathBuf>,

    #[arg(
        long,
        requires = "tiles",
        help = "With --tiles: carry the sea around an island on to the horizon, instead of ending the map with what is drawn"
    )]
    endless_sea: bool,

    #[arg(
        long,
        requires = "endless_sea",
        help = "With --endless-sea --view iso: write next to each tile an image telling where the sea is seen, for other \
                programs to draw their own"
    )]
    sea_mask: bool,

    #[arg(
        long,
        value_name = "BLOCKS",
        requires = "tiles",
        value_parser = clap::value_parser!(u32).range(16..),
        help = "With --tiles: how far the page zooms out, until an area of BLOCKS × BLOCKS fits the screen (default: the whole map)"
    )]
    widest_view: Option<u32>,

    #[arg(
        long,
        requires = "tiles",
        help = "With --tiles: keep running, and update the map each time the world is saved. Pages already open follow"
    )]
    watch: bool,

    #[arg(
        long,
        value_name = "[ADDRESS:]PORT",
        requires = "tiles",
        value_parser = serve::parse_address,
        help = "With --tiles: keep running, and show the map at this port to the browsers of this computer, or of others \
                with 0.0.0.0:PORT"
    )]
    serve: Option<SocketAddr>,

    #[arg(
        long,
        value_name = "SOURCE",
        requires = "tiles",
        value_parser = live_players::parse_source,
        help = "With --tiles: show the players online as they move. They come from a server, with rcon://HOST:PORT and its \
                password in OUREA_RCON_PASSWORD, or from the address of a JSON list that the page reads every second \
                (see the README). `{map}` in it stands for the name of the map, with a folder of buildings"
    )]
    live_players: Option<live_players::Source>,

    #[arg(
        long,
        value_name = "ADDRESS",
        requires = "live_players",
        value_parser = live_players::parse_heads,
        help = "With --live-players: show the heads of the players, from the address of an image where `{name}` stands for \
                the name of the player"
    )]
    player_heads: Option<String>,

    #[arg(
        long,
        value_name = "FILE",
        requires = "tiles",
        help = "With --tiles: places to point out, one `x,z name` by line (after `nether:` or `end:` for those dimensions)"
    )]
    places: Option<PathBuf>,

    #[arg(
        long,
        value_name = "LOCATION",
        requires = "tiles",
        value_parser = markers::parse_spawn,
        allow_hyphen_values = true,
        help = "With --tiles: point out the spawn, at `x,y,z` or `x,z` (after `nether:` or `end:` for those dimensions)"
    )]
    spawn: Option<markers::Marker>,

    #[arg(
        long,
        requires = "tiles",
        help = "With --tiles: let the page search blocks too, not only places: chests, spawners, beacons and all blocks \
                that keep data"
    )]
    search_blocks: bool,

    #[arg(
        long,
        value_name = "BLOCKS",
        requires = "tiles",
        value_delimiter = ',',
        help = "Like --search-blocks, with more blocks, e.g. diamond_ore,*_log"
    )]
    find: Vec<String>,

    #[arg(long, requires = "tiles", help = "With --tiles: leave out where players were last, and their beds")]
    no_players: bool,
}

#[derive(Clone, Copy, ValueEnum)]
enum Corner {
    #[value(name = "south-east")]
    SouthEast,
    #[value(name = "south-west")]
    SouthWest,
    #[value(name = "north-west")]
    NorthWest,
    #[value(name = "north-east")]
    NorthEast,
}

#[derive(Clone, Copy, ValueEnum)]
enum Time {
    Morning,
    Noon,
    Sunset,
    #[value(help = "Moonlight, with torches, lanterns and lava lighting their surroundings")]
    Night,
}

impl From<Time> for TimeOfDay {
    fn from(time: Time) -> TimeOfDay {
        match time {
            Time::Morning => TimeOfDay::Morning,
            Time::Noon => TimeOfDay::Noon,
            Time::Sunset => TimeOfDay::Sunset,
            Time::Night => TimeOfDay::Night,
        }
    }
}

impl From<Corner> for ViewFrom {
    fn from(corner: Corner) -> ViewFrom {
        match corner {
            Corner::SouthEast => ViewFrom::SouthEast,
            Corner::SouthWest => ViewFrom::SouthWest,
            Corner::NorthWest => ViewFrom::NorthWest,
            Corner::NorthEast => ViewFrom::NorthEast,
        }
    }
}

impl Args {
    /// The only view, but for maps.
    fn view(&self) -> View {
        self.views[0]
    }

    fn has_iso(&self) -> bool {
        self.views.contains(&View::Iso)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum View {
    #[value(help = "Seen from above, one pixel per block")]
    Top,
    #[value(help = "Isometric, ray traced: each block is a cube 4 pixels wide")]
    Iso,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let start = Instant::now();
    let is_schematic = schematic::is_schematic(&args.world);
    if args.inspect {
        return if is_schematic { print_schematic(&args.world) } else { print_first_chunk(&args.world, args.dimension) };
    }
    if args.buildings.is_some() && is_schematic {
        bail!("--buildings adds to a world, not to a schematic");
    }
    if args.tiles.is_none() && args.views.len() > 1 {
        bail!("an image shows one view: several are for --tiles");
    }
    if args.all_corners && !args.has_iso() {
        bail!("--all-corners is for the iso view: add --view iso");
    }
    if args.fine && !args.has_iso() {
        bail!("--fine is for the iso view, the one from above already shows whole textures: add --view iso");
    }
    if args.sea_mask && !args.has_iso() {
        bail!("--sea-mask is for the iso view: add --view iso");
    }
    if args.tiles.is_some() && args.turntable {
        bail!("--turntable writes an image: leave out --tiles");
    }
    if args.turntable && !args.has_iso() {
        bail!("--turntable goes round the iso view: add --view iso");
    }
    let shortest = turntable::shortest_turn(args.frames as usize);
    if args.turntable && args.turn_time < shortest - 1e-4 {
        bail!("{} images cannot be shown in less than {shortest:.2} s: lower --frames", args.frames);
    }
    if args.turntable && render::is_jpeg(&args.output) {
        bail!("a JPEG cannot move: give --output a .gif or .png name");
    }
    if !args.turntable && turntable::is_gif(&args.output) {
        bail!("only --turntable writes GIFs: give --output a .png or .jpg name");
    }
    if args.zoom > 16 && !args.has_iso() {
        bail!("the top-down view shows whole textures at zoom 16: more is for --view iso");
    }
    if args.shrink.is_some() && args.has_iso() {
        bail!("--shrink is for the top-down view: leave out --view iso");
    }
    if let Some(dir) = &args.tiles {
        return write_maps(&args, dir, start);
    }
    let zoom = args.zoom as usize;
    let frame = args.size.map(|(width, height)| Frame { center: args.center, width, height });
    if let Some(frame) = frame
        && frame.width as f64 * frame.height as f64 > MAX_PIXELS
    {
        bail!("an image of {} × {} pixels is too large to hold in memory", frame.width, frame.height);
    }
    // A frame needs the world it shows, and around it the blocks seen in the distance.
    let radius = match frame {
        Some(frame) => Some(match args.view() {
            View::Top => (frame.width.max(frame.height).div_ceil(2 * zoom) + 1) as u32,
            View::Iso => frame.radius_seen(zoom, FRAMED_RELIEF),
        }),
        None => args.radius,
    };
    let (regions, stats, textures) =
        if is_schematic { read_schematic(&args, zoom)? } else { read_world(&args, zoom, radius, frame.is_some())? };

    let grid = Grid::assemble(&regions);
    drop(regions);
    println!(
        "{} chunks read ({} still generating, skipped) in {:.2} s",
        stats.chunks,
        stats.unfinished,
        start.elapsed().as_secs_f64()
    );
    report_problems(&stats, args.unknown);

    let grid = grid.context("no finished chunk to draw")?;
    println!(
        "Area drawn: blocks x {} to {}, z {} to {}",
        grid.origin_x,
        grid.origin_x + (grid.width * grid.blocks_per_column) as i32 - 1,
        grid.origin_z,
        grid.origin_z + (grid.height * grid.blocks_per_column) as i32 - 1
    );
    let shot = Shot { zoom, view: args.from.into(), time: args.time.into() };
    if args.turntable {
        let mut orbit = iso::Orbit::new(&grid, textures.as_ref(), shot, frame).context("nothing to draw")?;
        let (width, height) = turntable::write_turntable(&args.output, args.frames as usize, args.turn_time, |share| orbit.view(share))?;
        println!(
            "Wrote a turn of {} frames of {width}×{height} pixels to {} ({:.2} s in all)",
            args.frames,
            args.output.display(),
            start.elapsed().as_secs_f64()
        );
        return Ok(());
    }
    let canvas = match (args.view(), frame) {
        (View::Top, None) => render::top_down(&grid, textures.as_ref(), zoom),
        (View::Top, Some(frame)) => top_down_frame(&grid, textures.as_ref(), zoom, frame),
        (View::Iso, None) => iso::render(&grid, textures.as_ref(), shot),
        (View::Iso, Some(frame)) => iso::render_frame(&grid, textures.as_ref(), shot, frame),
    };
    drop(grid);
    canvas.write(&args.output)?;
    println!(
        "Wrote a {}×{} image to {} ({:.2} s in all)",
        canvas.width,
        canvas.height,
        args.output.display(),
        start.elapsed().as_secs_f64()
    );
    Ok(())
}

/// A map among those `--buildings` asks for with a folder, or the only one.
struct MapToDraw {
    /// Only told when there are several.
    name: Option<String>,
    args: Args,
    dir: PathBuf,
}

/// What became of a map last time.
struct LastTime {
    watcher: Watcher,
    problems: Vec<String>,
    are_told: bool,
}

const BASE: &str = "base";
/// Between two looks at the files, however long they take to read.
const LONGEST_PAUSE: Duration = Duration::from_secs(30);

/// How long a file has to be away for its map to be removed.
const AWAY: Duration = Duration::from_secs(60);

/// For a folder of buildings, the map of the world alone, then one by file over it.
fn maps_to_draw(args: &Args, dir: &Path, folder: Option<&Path>) -> Result<Vec<MapToDraw>> {
    let Some(folder) = folder else {
        return Ok(vec![MapToDraw { name: None, args: args.clone(), dir: dir.to_owned() }]);
    };
    let map_of = |name: &str, buildings: Option<PathBuf>| {
        let live_players = match &args.live_players {
            Some(live_players::Source::Address(address)) if address.contains("{map}") => {
                let address = address.replace("{map}", name);
                buildings.is_some().then_some(live_players::Source::Address(address))
            }
            source => source.clone(),
        };
        let base_map = buildings.is_some().then(|| dir.join(BASE));
        MapToDraw { name: Some(name.to_owned()), args: Args { buildings, base_map, live_players, ..args.clone() }, dir: dir.join(name) }
    };
    let entries = std::fs::read_dir(folder).with_context(|| format!("reading {}", folder.display()))?;
    let mut files: Vec<PathBuf> = entries.filter_map(|entry| Some(entry.ok()?.path())).collect();
    files.retain(|path| path.extension().is_some_and(|extension| extension == "json"));
    files.sort();
    let mut maps = vec![map_of(BASE, None)];
    for path in files {
        let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        // Hidden files are drafts.
        if !name.starts_with('.') && !name.eq_ignore_ascii_case(BASE) {
            maps.push(map_of(&name, Some(path)));
        }
    }
    Ok(maps)
}

/// A file that cannot have a map: its name is taken.
fn refused_file(folder: Option<&Path>) -> Option<PathBuf> {
    let entries = std::fs::read_dir(folder?).ok()?;
    let is_refused = |path: &PathBuf| path.file_name().is_some_and(|name| name.eq_ignore_ascii_case(format!("{BASE}.json")));
    entries.filter_map(|entry| Some(entry.ok()?.path())).find(is_refused)
}

fn report_refused(file: &Path) {
    println!("⚠ {}: this name is for the map without buildings, choose another", file.display());
}

fn remove_leftover(dir: &Path) {
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    match leftovers::remove(dir) {
        Ok(()) => println!("{name}: map removed, its file is gone"),
        Err(error) => println!("⚠ {name}: {error:#}"),
    }
}

fn write_maps(args: &Args, dir: &Path, start: Instant) -> Result<()> {
    // Looked at once: a folder that goes away for a moment is still one.
    let folder = args.buildings.as_deref().filter(|path| path.is_dir());
    if folder.is_some() && args.base_map.is_some() {
        bail!("with a folder of buildings, the base map is made with the others: leave out --base-map");
    }
    let rcon = match &args.live_players {
        Some(live_players::Source::Rcon(server)) => {
            if !args.watch && args.serve.is_none() {
                bail!("players are followed for as long as ourea runs: add --watch");
            }
            if folder.is_some() {
                bail!("the maps of a folder of buildings cannot all show the players of one server: give an address with {{map}} in it");
            }
            Some((server.clone(), live_players::password()?))
        }
        _ => None,
    };
    if let Some(address) = args.serve {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        let address = serve::start(address, dir)?;
        let host = if address.ip().is_unspecified() { "localhost".to_owned() } else { address.ip().to_string() };
        println!("Map at http://{host}:{}", address.port());
    }
    let textures = OnceLock::new();
    let mut last_times: HashMap<PathBuf, LastTime> = HashMap::new();
    // Before drawing: what changes meanwhile is for the next time.
    let mut world = world_stamp(args);
    if !schematic::is_schematic(&args.world) {
        println!("{}", describe_files(&world_files(args, args.radius, None)?));
    }
    let maps = maps_to_draw(args, dir, folder)?;
    let mut failures = 0;
    let mut refused = refused_file(folder);
    if let Some(file) = &refused {
        failures += 1;
        report_refused(file);
    }
    for map in &maps {
        let watcher = Watcher::new(watch::both(world, own_stamp(&map.args)));
        let (problems, are_told) = match draw_first(map, start, &textures) {
            Ok(problems) => (problems, true),
            // The others can still be drawn.
            Err(error) if map.name.as_deref().is_some_and(|name| name != BASE) => {
                failures += 1;
                println!("⚠ {}{error:#}", prefix(map));
                (vec![format!("{error:#}")], true)
            }
            Err(error) => return Err(error),
        };
        last_times.insert(map.dir.clone(), LastTime { watcher, problems: sorted(problems), are_told });
    }
    if let Some((server, password)) = rcon {
        let dir = dir.to_owned();
        std::thread::spawn(move || live_players::follow(&server, &password, &dir));
    }
    if !args.watch {
        if let Some(folder) = folder {
            leftovers::find(dir, folder)?.iter().for_each(|map| remove_leftover(map));
        }
        if args.serve.is_some() {
            println!("Ctrl+C to stop");
            loop {
                std::thread::park();
            }
        }
        if failures > 0 {
            bail!("{failures} of {} maps could not be drawn", maps.len() + usize::from(refused.is_some()));
        }
        return Ok(());
    }
    println!("Watching {} for changes (Ctrl+C to stop)", args.world.display());
    let mut pause = watch::PAUSE;
    let mut away_since: HashMap<PathBuf, Instant> = HashMap::new();
    loop {
        std::thread::sleep(pause.min(LONGEST_PAUSE));
        let start = Instant::now();
        world = world_stamp(args);
        // The folder may be away for a moment.
        let maps = maps_to_draw(args, dir, folder).unwrap_or_default();
        let now_refused = refused_file(folder);
        if now_refused != refused {
            now_refused.iter().for_each(|file| report_refused(file));
            refused = now_refused;
        }
        let leftovers = folder.and_then(|folder| leftovers::find(dir, folder).ok()).unwrap_or_default();
        away_since.retain(|map, _| leftovers.contains(map));
        for map in leftovers {
            let since = away_since.entry(map.clone()).or_insert(start);
            if start.duration_since(*since) >= AWAY {
                // A removal that fails is tried again later.
                *since = start;
                last_times.remove(&map);
                remove_leftover(&map);
            }
        }
        let looks: Vec<_> = maps.iter().map(|map| watch::both(world, own_stamp(&map.args))).collect();
        // Looking and drawing leave the computer free most of the time.
        pause = watch::PAUSE.max(start.elapsed() * 10);
        for (map, stamp) in maps.iter().zip(looks) {
            // A map that is not known yet has everything to draw.
            let new = || LastTime { watcher: Watcher::new(!stamp), problems: Vec::new(), are_told: true };
            let last_time = last_times.entry(map.dir.clone()).or_insert_with(new);
            if last_time.watcher.is_due(stamp, start) {
                draw_again(map, stamp, last_time, &textures);
            }
        }
        pause = pause.max(start.elapsed());
    }
}

fn prefix(map: &MapToDraw) -> String {
    map.name.as_ref().map(|name| format!("{name}: ")).unwrap_or_default()
}

/// Returns the problems met, already told.
fn draw_first(map: &MapToDraw, start: Instant, textures: &OnceLock<Option<Textures>>) -> Result<Vec<String>> {
    let written = update_map(map, start, textures)?;
    report_problems(&written.stats, map.args.unknown);
    if written.chunks == 0 {
        bail!("no finished chunk to draw");
    }
    let seconds = start.elapsed().as_secs_f64();
    if map.name.is_some() {
        println!("{}{} tiles drawn ({seconds:.2} s in all)", prefix(map), written.tiles);
        return Ok(written.stats.errors);
    }
    println!("{} chunks, {} of them new or changed since the last run", written.chunks, written.changed);
    println!(
        "{} tiles drawn into {}, a map of {} {} ({seconds:.2} s in all): open its index.html",
        written.tiles,
        map.dir.display(),
        written.layers,
        if written.layers == 1 { "view" } else { "views" },
    );
    Ok(written.stats.errors)
}

fn draw_again(map: &MapToDraw, stamp: u64, last_time: &mut LastTime, textures: &OnceLock<Option<Textures>>) {
    let start = Instant::now();
    let errors = match update_map(map, start, textures) {
        Ok(written) => {
            if written.tiles > 0 {
                let plural = if written.tiles == 1 { "" } else { "s" };
                println!("{}{} tile{plural} drawn again in {:.2} s", prefix(map), written.tiles, start.elapsed().as_secs_f64());
            }
            written.stats.errors
        }
        Err(error) => vec![format!("{error:#}")],
    };
    // A file caught in the middle of a save is read again: only a lasting problem is told, once.
    let errors = sorted(errors);
    if errors != last_time.problems {
        last_time.are_told = errors.is_empty();
        if !last_time.are_told {
            last_time.watcher = Watcher::new(!stamp);
        }
    } else if !last_time.are_told {
        errors.iter().take(5).for_each(|error| println!("⚠ {}{error}", prefix(map)));
        last_time.are_told = true;
    }
    last_time.problems = errors;
}

fn sorted(mut errors: Vec<String>) -> Vec<String> {
    errors.sort();
    errors
}

/// Changes with the world and what all maps share.
fn world_stamp(args: &Args) -> u64 {
    let mut others: Vec<PathBuf> = args.places.iter().cloned().collect();
    if schematic::is_schematic(&args.world) {
        others.push(args.world.clone());
        return watch::stamp(&[], &others);
    }
    if !args.no_players {
        others.extend(markers::player_files(&args.world));
    }
    watch::stamp(&world_files(args, args.radius, None).unwrap_or_default(), &others)
}

/// Changes with what is laid over the world.
fn own_stamp(args: &Args) -> u64 {
    let mut files: Vec<PathBuf> = args.buildings.iter().cloned().collect();
    files.extend(args.buildings.iter().flat_map(|path| buildings::schematics_of(path)));
    files.extend(args.base_map.iter().map(|base| base.join("state")));
    watch::stamp(&[], &files)
}

/// Draws what changed since the last run, or everything the first time.
fn update_map(map: &MapToDraw, start: Instant, textures: &OnceLock<Option<Textures>>) -> Result<tiles::Written> {
    let written = write_map(map, start, textures)?;
    if let (Some(_), Some(file)) = (&map.name, &map.args.buildings) {
        leftovers::remember(&map.dir, file)?;
    }
    Ok(written)
}

fn write_map(map: &MapToDraw, start: Instant, loaded: &OnceLock<Option<Textures>>) -> Result<tiles::Written> {
    let MapToDraw { args, dir, .. } = map;
    let iso = |from: Corner| tiles::View::Iso { from: from.into(), time: args.time.into(), fine: args.fine };
    let mut views = Vec::new();
    if args.views.contains(&View::Top) {
        views.push(tiles::View::Top);
    }
    if args.has_iso() {
        let corners = if args.all_corners { Corner::value_variants() } else { &[args.from] };
        views.extend(corners.iter().map(|&from| iso(from)));
    }
    let is_schematic = schematic::is_schematic(&args.world);
    let mut markers = args.places.as_deref().map(markers::of_file).transpose()?.unwrap_or_default();
    markers.extend(args.spawn.clone());
    let path = std::path::absolute(&args.world)?;
    let buildings = read_buildings(args)?;
    let title = path.file_stem().map_or_else(|| "Minecraft".to_owned(), |name| name.to_string_lossy().into_owned());
    let jar = if args.no_textures { None } else { args.jar.clone().or_else(|| textures::find_jar(&args.world)) };
    let textures = jar.as_ref().map_or_else(|| "none".to_owned(), |jar| jar.display().to_string());
    let sought = (args.search_blocks || !args.find.is_empty()).then(|| Sought(args.find.clone()));
    let world = path.display().to_string();

    let live_players = args.live_players.as_ref().map(|source| match source {
        live_players::Source::Address(address) => address.as_str(),
        live_players::Source::Rcon(_) => live_players::FILE,
    });

    let player_heads = args.player_heads.as_deref();

    if is_schematic && sought.is_some() {
        bail!("blocks are only searched in worlds, not in schematics");
    }
    if is_schematic {
        let (regions, _, loaded) = read_schematic(args, 1)?;
        let grid = Grid::assemble(&regions).context("the schematic is empty")?;
        drop(regions);
        let modified = std::fs::metadata(&path)?.modified()?.duration_since(std::time::UNIX_EPOCH)?;
        let options = Options { textures: loaded.as_ref(), ..options(args, None) };
        let source = tiles::Source::Schematic { grid: &grid, options, stamp: modified.as_nanos() as i64 };
        let base = None;
        let (endless_sea, sea_mask, widest_view) = (args.endless_sea, args.sea_mask, args.widest_view);
        let map = tiles::Map {
            title: &title, world, dimension: args.dimension, views, source, textures, sought, markers, live_players, player_heads, endless_sea, sea_mask, widest_view, base,
        };
        map.write(dir, |_, _| ())
    } else {
        if !args.no_players {
            markers.splice(0..0, markers::of_players(&args.world));
        }
        let title = buildings.as_ref().and_then(|buildings| buildings.name.clone()).unwrap_or(title);
        let files = world_files(args, args.radius, buildings.as_ref())?;
        for buildings::Label { name, at: [x, y, z] } in buildings.iter().flat_map(|buildings| buildings.labels(&files)) {
            markers.push(markers::Marker { kind: markers::Kind::Place, name, dimension: args.dimension, x, y: Some(y), z });
        }
        let options = Options { buildings: buildings.as_ref(), ..options(args, args.radius) };
        let load_textures = || loaded.get_or_init(|| textures::load_for_world(&args.world, Some(jar.as_deref()?))).as_ref();
        let source = tiles::Source::World { files: &files, options, load_textures: &load_textures };
        let base = args.base_map.as_deref();
        let (endless_sea, sea_mask, widest_view) = (args.endless_sea, args.sea_mask, args.widest_view);
        let map = tiles::Map {
            title: &title, world, dimension: args.dimension, views, source, textures, sought, markers, live_players, player_heads, endless_sea, sea_mask, widest_view, base,
        };
        map.write(dir, |done, total| {
            if total > 1 {
                println!("  part {done} of {total} drawn ({:.1} s)", start.elapsed().as_secs_f64());
            }
        })
    }
}

/// Blocks above or below the centre's surface still seen whole in a framed iso view.
const FRAMED_RELIEF: usize = 128;

fn top_down_frame(grid: &Grid, textures: Option<&Textures>, zoom: usize, frame: Frame) -> render::Canvas {
    let (columns, rows) = (frame.width.div_ceil(zoom), frame.height.div_ceil(zoom));
    let window = render::Window {
        left: (frame.center.0 - grid.origin_x) as i64 - columns as i64 / 2,
        top: (frame.center.1 - grid.origin_z) as i64 - rows as i64 / 2,
        width: columns,
        height: rows,
    };
    let drawn = render::top_down_window(grid, textures, zoom, window, false);
    let mut rgba = Vec::with_capacity(frame.width * frame.height * 4);
    for row in drawn.rgba.chunks(drawn.width * 4).take(frame.height) {
        rgba.extend_from_slice(&row[..frame.width * 4]);
    }
    render::Canvas { width: frame.width, height: frame.height, rgba }
}

fn parse_turn_time(text: &str) -> Result<f32, String> {
    let seconds = text.trim_end_matches('s').parse::<f32>().ok().filter(|seconds| (0.1..=600.0).contains(seconds));
    seconds.ok_or_else(|| "expected a number of seconds from 0.1 to 600".to_owned())
}

fn parse_shrink(value: &str) -> Result<usize, String> {
    match value.parse::<usize>() {
        Ok(n) if n.is_power_of_two() && (2..=64).contains(&n) => Ok(n),
        Ok(_) => Err("expected a power of two from 2 to 64".to_owned()),
        Err(e) => Err(e.to_string()),
    }
}

fn parse_size(value: &str) -> Result<(usize, usize), String> {
    let (width, height) = value.split_once(['x', 'X', '×']).ok_or("expected format: WIDTHxHEIGHT (for example 1920x1080)")?;
    let parse = |s: &str| match s.trim().parse::<usize>() {
        Ok(0) => Err("the size cannot be 0".to_owned()),
        Ok(n) => Ok(n),
        Err(e) => Err(format!("'{s}': {e}")),
    };
    Ok((parse(width)?, parse(height)?))
}

fn read_buildings(args: &Args) -> Result<Option<Buildings>> {
    args.buildings.as_deref().map(Buildings::read).transpose()
}

/// The region files to draw, with those missing under the buildings.
fn world_files(args: &Args, radius: Option<u32>, buildings: Option<&Buildings>) -> Result<Vec<RegionFile>> {
    let dir = find_region_dir(&args.world, args.dimension)?;
    let mut files = region_files(&dir)?;
    for (x, z) in buildings.iter().flat_map(|buildings| buildings.chunks()).map(|(x, z)| (x >> 5, z >> 5)) {
        if !files.iter().any(|file| (file.1, file.2) == (x, z)) {
            files.push((dir.join(format!("r.{x}.{z}.mca")), x, z));
        }
    }
    if files.is_empty() {
        bail!("no region file in {}", dir.display());
    }
    if let Some(radius) = radius {
        let area = Area::around(args.center, radius);
        files.retain(|(_, x, z)| area.touches_region(*x, *z));
    }
    Ok(files)
}

fn describe_files(files: &[RegionFile]) -> String {
    let dir = files.first().and_then(|(path, ..)| path.parent()).unwrap_or(Path::new(""));
    format!("{} regions to draw from {}", files.len(), dir.display())
}

/// Without the textures.
fn options(args: &Args, radius: Option<u32>) -> Options<'static> {
    let is_in_nether = matches!(args.dimension, Dimension::Nether) && !schematic::is_schematic(&args.world);
    Options {
        max_y: args.cut.or(args.max_y).or(is_in_nether.then_some(NETHER_DEFAULT_MAX_Y)),
        cut: args.cut.is_some(),
        with_volume: args.has_iso(),
        textures: None,
        area: radius.map(|radius| Area::around(args.center, radius)),
        only: None,
        buildings: None,
        shrink: args.shrink.unwrap_or(1),
    }
}

fn read_world(
    args: &Args,
    zoom: usize,
    radius: Option<u32>,
    framed: bool,
) -> Result<(Vec<RegionColumns>, Stats, Option<Textures>)> {
    let buildings = read_buildings(args)?;
    let files = world_files(args, radius, buildings.as_ref())?;
    println!("{}", describe_files(&files));
    if !framed {
        ensure_image_fits_in_memory(&files, radius, args.view(), zoom, args.shrink.unwrap_or(1))?;
    }

    let textures = load_textures(args);
    let options = Options { textures: textures.as_ref(), buildings: buildings.as_ref(), ..options(args, radius) };
    let results: Vec<_> = files.par_iter().map(|(path, x, z)| render::read_region(path, *x, *z, options)).collect();
    let (regions, stats) = gather(results);
    Ok((regions, stats, textures))
}

/// The schematic's blocks start at `(0, 0, 0)`: its chunks are read like a world's.
fn read_schematic(args: &Args, zoom: usize) -> Result<(Vec<RegionColumns>, Stats, Option<Textures>)> {
    let schematic = Schematic::read(&args.world)?;
    let [size_x, size_y, size_z] = schematic.size;
    println!("Schematic of {size_x} × {size_y} × {size_z} blocks, {} of them not air", schematic.block_count());
    if estimated_pixels(args.view(), size_x as f64, size_z as f64, zoom as f64) > MAX_PIXELS {
        bail!("the schematic is {size_x} × {size_z} blocks, too large for one image at this zoom: try a smaller zoom");
    }
    let textures = load_textures(args);
    let options = Options { textures: textures.as_ref(), ..options(args, None) };
    let mut by_region: HashMap<(i32, i32), HashMap<(usize, usize), Chunk>> = HashMap::new();
    for ((chunk_x, chunk_z), chunk) in schematic.chunks(textures.as_ref()) {
        let place = (chunk_x.rem_euclid(32) as usize, chunk_z.rem_euclid(32) as usize);
        by_region.entry((chunk_x.div_euclid(32), chunk_z.div_euclid(32))).or_default().insert(place, chunk);
    }
    drop(schematic);
    let results: Vec<_> = by_region
        .into_par_iter()
        .map(|((x, z), chunks)| {
            let chunks = Mutex::new(chunks);
            let chunk_at = |chunk_x, chunk_z, _: &mut Stats| chunks.lock().ok()?.remove(&(chunk_x, chunk_z));
            Ok(render::read_chunks(x, z, options, chunk_at))
        })
        .collect();
    let (regions, stats) = gather(results);
    Ok((regions, stats, textures))
}

fn load_textures(args: &Args) -> Option<Textures> {
    if args.no_textures { None } else { textures::load_for_world(&args.world, args.jar.as_deref()) }
}

fn gather(results: Vec<Result<(RegionColumns, Stats)>>) -> (Vec<RegionColumns>, Stats) {
    let mut stats = Stats::default();
    let mut regions = Vec::new();
    for result in results {
        match result {
            Ok((columns, region_stats)) => {
                regions.push(columns);
                stats.merge(region_stats);
            }
            Err(error) => stats.errors.push(format!("{error:#}")),
        }
    }
    (regions, stats)
}

fn print_schematic(path: &Path) -> Result<()> {
    println!("Schematic {} :", path.display());
    print_tag(&schematic::read_root(path)?, 0, 2);
    Ok(())
}

/// Helps understand a chunk format that is not supported yet.
fn print_first_chunk(world: &Path, dimension: Dimension) -> Result<()> {
    let dir = find_region_dir(world, dimension)?;
    let files = region_files(&dir)?;
    for (path, x, z) in &files {
        let region = region::Region::open(path, *x, *z)?;
        for i in 0..1024 {
            if let Some(root) = region.whole_chunk(i % 32, i / 32)? {
                println!("First chunk of {} (in {}):", path.display(), dir.display());
                print_tag(&root, 0, 2);
                return Ok(());
            }
        }
    }
    bail!("no chunk found")
}

fn print_tag(tag: &nbt::Tag, indent: usize, max_depth: usize) {
    use nbt::Tag;
    let pad = "  ".repeat(indent + 1);
    match tag {
        Tag::Compound(map) => {
            let mut keys: Vec<_> = map.keys().collect();
            keys.sort();
            for key in keys {
                let child = &map[key];
                match child {
                    Tag::Compound(_) | Tag::List(_) if indent < max_depth => {
                        println!("{pad}{key}:");
                        print_tag(child, indent + 1, max_depth);
                    }
                    _ => println!("{pad}{key}: {}", summary(child)),
                }
            }
        }
        Tag::List(list) => {
            println!("{pad}[{} items]", list.len());
            if let Some(first) = list.first() {
                print_tag(first, indent + 1, max_depth);
            }
        }
        other => println!("{pad}{}", summary(other)),
    }
}

fn summary(tag: &nbt::Tag) -> String {
    use nbt::Tag;
    match tag {
        Tag::String(s) => format!("\"{s}\""),
        Tag::List(list) => format!("list of {}", list.len()),
        Tag::Compound(map) => format!("compound of {} keys", map.len()),
        Tag::ByteArray(v) => format!("byte[{}]", v.len()),
        Tag::IntArray(v) => format!("int[{}]", v.len()),
        Tag::LongArray(v) => format!("long[{}]", v.len()),
        other => other.as_i64().map_or_else(|| format!("{other:?}"), |v| v.to_string()),
    }
}

fn report_problems(stats: &Stats, unknown_limit: usize) {
    if stats.unsupported > 0 {
        println!("⚠ {} chunks in an unsupported format skipped", stats.unsupported);
    }
    if !stats.errors.is_empty() {
        println!("⚠ {} unreadable chunks, for example:", stats.errors.len());
        for error in stats.errors.iter().take(3) {
            println!("    {error}");
        }
    }
    report_unknown_blocks(stats, unknown_limit);
}

/// About 8000 × 8000 pixels.
const MAX_PIXELS: f64 = 64e6;
/// Height range assumed for the isometric view: its image grows with the terrain's relief.
const TYPICAL_RELIEF: f64 = 256.0;

fn estimated_pixels(view: View, width_in_blocks: f64, height_in_blocks: f64, zoom: f64) -> f64 {
    match view {
        View::Top => width_in_blocks * height_in_blocks * zoom * zoom,
        View::Iso => {
            let diagonal = width_in_blocks + height_in_blocks;
            diagonal * 2.0 * (diagonal + 2.0 * TYPICAL_RELIEF) * zoom * zoom
        }
    }
}

fn ensure_image_fits_in_memory(
    files: &[RegionFile],
    radius: Option<u32>,
    view: View,
    zoom: usize,
    shrink: usize,
) -> Result<()> {
    let span = |values: Vec<i32>| {
        let (min, max) = (values.iter().min().copied().unwrap_or(0), values.iter().max().copied().unwrap_or(0));
        (max - min + 1) as f64 * 512.0
    };
    let area_side = radius.map_or(f64::INFINITY, |radius| 2.0 * radius as f64 + 1.0);
    let width = span(files.iter().map(|f| f.1).collect()).min(area_side);
    let height = span(files.iter().map(|f| f.2).collect()).min(area_side);
    let shrunk = shrink as f64;
    if estimated_pixels(view, width / shrunk, height / shrunk, zoom as f64) > MAX_PIXELS {
        let enough_shrink = (1..=6)
            .map(|power| 1usize << power)
            .find(|&n| estimated_pixels(View::Top, width / n as f64, height / n as f64, 1.0) <= MAX_PIXELS);
        if let (View::Top, 1, Some(n)) = (view, zoom, enough_shrink) {
            bail!(
                "the area is {width} × {height} blocks, too large for one image.\n\
                 Draw it smaller with --shrink {n} (one pixel for {n} × {n} blocks), or part of it with --radius"
            );
        }
        // The largest square area that fits.
        let suggested_radius = (1..20_000).rev().find(|&r| {
            let side = 2.0 * r as f64 + 1.0;
            estimated_pixels(view, side / shrunk, side / shrunk, zoom as f64) <= MAX_PIXELS
        });
        bail!(
            "the area is {width} × {height} blocks, too large for one image at this zoom.\n\
             Draw part of the world with --radius, for example: --center 0,0 --radius {}",
            suggested_radius.unwrap_or(1)
        );
    }
    Ok(())
}

fn report_unknown_blocks(stats: &Stats, limit: usize) {
    if stats.unknown.is_empty() || limit == 0 {
        return;
    }
    let mut unknown: Vec<_> = stats.unknown.iter().collect();
    unknown.sort_by(|a, b| b.1.cmp(a.1));
    println!("Blocks without a colour (drawn grey):");
    for (name, count) in unknown.iter().take(limit) {
        println!("    {name:<40} {count} pixels");
    }
}
