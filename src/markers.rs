//! Places to point out on a map: where players last were and where they sleep, the spawn when
//! it is given, and the places a file names.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};

use crate::json;
use crate::nbt::{self, Tag};
use crate::world::Dimension;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Spawn,
    Player,
    Bed,
    Place,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Spawn => "spawn",
            Kind::Player => "player",
            Kind::Bed => "bed",
            Kind::Place => "place",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Marker {
    pub kind: Kind,
    pub name: String,
    pub dimension: Dimension,
    pub x: f64,
    /// `None` stands for the surface.
    pub y: Option<f64>,
    pub z: f64,
}

/// Where the save in `world` last saw its players, and their beds.
pub fn of_players(world: &Path) -> Vec<Marker> {
    let Some(root) = nbt::read_file(&world.join("level.dat")).ok() else { return Vec::new() };
    let level = root.get("Data").unwrap_or(&root);
    players(world, level).iter().flat_map(|(name, player)| of_player(name, player)).collect()
}

/// The files and folders [`of_players`] reads.
pub fn player_files(world: &Path) -> Vec<PathBuf> {
    ["level.dat"].into_iter().chain(PLAYER_DIRS).map(|name| world.join(name)).collect()
}

/// The spawn at `x,z` or `x,y,z`, after `nether:` or `end:` for the other dimensions.
pub fn parse_spawn(location: &str) -> Result<Marker, String> {
    let marker = parse_place(&format!("{} Spawn", location.trim())).filter(|marker| marker.name == "Spawn");
    marker.map(|marker| Marker { kind: Kind::Spawn, ..marker }).ok_or("expected format: x,z or x,y,z (for example 120,64,-450)".into())
}

fn of_player(name: &str, player: &Tag) -> Vec<Marker> {
    let mut markers = Vec::new();
    if let Some(([x, y, z], dimension)) = player.get("Pos").and_then(point).zip(dimension_of(player.get("Dimension"))) {
        markers.push(Marker { kind: Kind::Player, name: name.to_owned(), dimension, x, y: Some(y), z });
    }
    // Grouped under `respawn` since 1.21.5.
    let bed = match player.get("respawn") {
        Some(respawn) => respawn.get("pos").and_then(point).zip(dimension_of(respawn.get("dimension"))),
        None => point_at(player, ["SpawnX", "SpawnY", "SpawnZ"]).zip(dimension_of(player.get("SpawnDimension"))),
    };
    if let Some(([x, y, z], dimension)) = bed {
        let name = format!("{name}'s bed");
        markers.push(Marker { kind: Kind::Bed, name, dimension, x: x + 0.5, y: Some(y), z: z + 0.5 });
    }
    markers
}

/// The folder changed place in 26.1; before 1.7.6, files bore the players' names.
const PLAYER_DIRS: [&str; 3] = ["players/data", "playerdata", "players"];

/// Each player once, with a name.
fn players(world: &Path, level: &Tag) -> Vec<(String, Tag)> {
    let names = known_names(world);
    let mut players = Vec::new();
    let mut ids = Vec::new();
    for dir in PLAYER_DIRS {
        let Ok(entries) = fs::read_dir(world.join(dir)) else { continue };
        for path in entries.filter_map(|entry| Some(entry.ok()?.path())) {
            if path.extension().is_none_or(|extension| extension != "dat") {
                continue;
            }
            let (Some(stem), Ok(player)) = (path.file_stem().map(|stem| stem.to_string_lossy().into_owned()), nbt::read_file(&path))
            else {
                continue;
            };
            let id = simple_id(&stem);
            let name = match names.get(&id) {
                Some(name) => name.clone(),
                None if id.len() == 32 => format!("Player {}", &id[..8]),
                None => stem,
            };
            if !ids.contains(&id) {
                ids.push(id);
                players.push((name, player));
            }
        }
    }
    // A world played alone keeps its player there as well.
    if let Some(player) = level.get("Player") {
        let id = id_of(player).unwrap_or_default();
        if players.is_empty() || (!id.is_empty() && !ids.contains(&id)) {
            players.push((names.get(&id).cloned().unwrap_or_else(|| "Player".into()), player.clone()));
        }
    }
    players.sort_by(|a, b| a.0.cmp(&b.0));
    players
}

fn simple_id(text: &str) -> String {
    text.replace('-', "").to_lowercase()
}

fn id_of(player: &Tag) -> Option<String> {
    if let Some(parts) = player.get("UUID").and_then(Tag::as_int_array) {
        return Some(parts.iter().map(|part| format!("{part:08x}")).collect());
    }
    let half = |key: &str| player.get(key).and_then(Tag::as_i64);
    Some(format!("{:016x}{:016x}", half("UUIDMost")?, half("UUIDLeast")?))
}

/// The names of the players the game or the server met, by id. Servers keep the list beside
/// their worlds, the game in its folder.
fn known_names(world: &Path) -> HashMap<String, String> {
    let lists = world.ancestors().skip(1).take(3).filter_map(|dir| fs::read_to_string(dir.join("usercache.json")).ok());
    let mut names = HashMap::new();
    for list in lists.filter_map(|text| json::parse(&text).ok()) {
        for entry in list.as_array().unwrap_or_default() {
            let field = |key: &str| entry.get(key).and_then(json::Value::as_str);
            if let (Some(id), Some(name)) = (field("uuid"), field("name")) {
                names.entry(simple_id(id)).or_insert_with(|| name.to_owned());
            }
        }
    }
    names
}

/// The overworld when nothing is said; `None` for the dimensions of mods.
fn dimension_of(tag: Option<&Tag>) -> Option<Dimension> {
    let Some(tag) = tag else { return Some(Dimension::Overworld) };
    // A number until 1.16.
    match (tag.as_i64(), tag.as_str()) {
        (Some(0), _) | (_, Some("minecraft:overworld")) => Some(Dimension::Overworld),
        (Some(-1), _) | (_, Some("minecraft:the_nether")) => Some(Dimension::Nether),
        (Some(1), _) | (_, Some("minecraft:the_end")) => Some(Dimension::End),
        _ => None,
    }
}

fn point(tag: &Tag) -> Option<[f64; 3]> {
    let numbers: Vec<f64> = match tag.as_int_array() {
        Some(numbers) => numbers.iter().map(|&n| n as f64).collect(),
        None => tag.as_list()?.iter().filter_map(Tag::as_f64).collect(),
    };
    numbers.try_into().ok().filter(|point: &[f64; 3]| point.iter().all(|c| c.is_finite()))
}

fn point_at(tag: &Tag, keys: [&str; 3]) -> Option<[f64; 3]> {
    let [x, y, z] = keys.map(|key| tag.get(key).and_then(Tag::as_f64));
    Some([x?, y?, z?])
}

/// The places a file names, one by line: `x,z name` or `x,y,z name`, after `nether:` or `end:`
/// for the other dimensions. Empty lines and those starting with `#` are skipped.
pub fn of_file(path: &Path) -> Result<Vec<Marker>> {
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let lines = text.trim_start_matches('\u{feff}').lines().enumerate();
    lines
        .map(|(i, line)| (i, line.trim()))
        .filter(|(_, line)| !line.is_empty() && !line.starts_with('#'))
        .map(|(i, line)| {
            parse_place(line).ok_or_else(|| {
                anyhow!("{}, line {}: expected `x,z name` or `x,y,z name`, for example `120,-450 Village`", path.display(), i + 1)
            })
        })
        .collect()
}

fn parse_place(line: &str) -> Option<Marker> {
    let dimensions = [("overworld:", Dimension::Overworld), ("nether:", Dimension::Nether), ("end:", Dimension::End)];
    let (line, dimension) = dimensions
        .into_iter()
        .find_map(|(prefix, dimension)| Some((line.strip_prefix(prefix)?.trim_start(), dimension)))
        .unwrap_or((line, Dimension::Overworld));
    let (place, name) = line.split_once(char::is_whitespace)?;
    let numbers: Vec<f64> = place.split(',').map(|c| c.parse().ok().filter(|c: &f64| c.is_finite())).collect::<Option<_>>()?;
    let (x, y, z) = match numbers[..] {
        [x, z] => (x, None, z),
        [x, y, z] => (x, Some(y), z),
        _ => return None,
    };
    let name = name.trim().to_owned();
    (!name.is_empty()).then_some(Marker { kind: Kind::Place, name, dimension, x, y, z })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compound(entries: &[(&str, Tag)]) -> Tag {
        Tag::Compound(entries.iter().map(|(key, tag)| (key.to_string(), tag.clone())).collect())
    }

    #[test]
    fn places_are_read_from_lines() {
        let place = parse_place("120,-450 Old village").unwrap();
        assert_eq!((place.x, place.y, place.z, place.name.as_str()), (120.0, None, -450.0, "Old village"));
        let place = parse_place("nether: 1,70,-3.5 Fortress").unwrap();
        assert_eq!((place.dimension, place.y, place.z), (Dimension::Nether, Some(70.0), -3.5));
        for line in ["120 Village", "1,2,3,4 Village", "1,2", "a,b Village", "1,nan Village"] {
            assert_eq!(parse_place(line), None, "{line}");
        }
    }

    #[test]
    fn the_spawn_is_where_it_is_told() {
        let spawn = parse_spawn("-144,65,-34").unwrap();
        assert_eq!((spawn.kind, spawn.name.as_str(), spawn.x, spawn.y, spawn.z), (Kind::Spawn, "Spawn", -144.0, Some(65.0), -34.0));
        assert_eq!(parse_spawn("nether:1,2").unwrap().dimension, Dimension::Nether);
        for wrong in ["", "12", "1, 2", "1,2 here"] {
            assert!(parse_spawn(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn players_of_all_ages_are_placed() {
        let position = Tag::List([10.5, 64.0, -3.25].map(Tag::Double).to_vec());
        let old = compound(&[("Pos", position.clone()), ("Dimension", Tag::Int(-1)), ("SpawnX", Tag::Int(1)), ("SpawnY", Tag::Int(2)), ("SpawnZ", Tag::Int(3))]);
        let respawn = compound(&[("pos", Tag::IntArray(vec![1, 2, 3])), ("dimension", Tag::String("minecraft:overworld".into()))]);
        let new = compound(&[("Pos", position), ("Dimension", Tag::String("minecraft:the_nether".into())), ("respawn", respawn)]);
        let markers = of_player("Steve", &old);
        assert_eq!(markers, of_player("Steve", &new));
        assert_eq!((markers[0].kind, markers[0].dimension, markers[0].z), (Kind::Player, Dimension::Nether, -3.25));
        assert_eq!((markers[1].kind, markers[1].dimension, markers[1].x), (Kind::Bed, Dimension::Overworld, 1.5));
    }

    #[test]
    fn ids_are_the_same_however_they_are_stored() {
        let new = compound(&[("UUID", Tag::IntArray(vec![703699704, 935020311, -1178441249, 1624949222]))]);
        assert_eq!(id_of(&new).unwrap(), simple_id("29f19af8-37bb-4717-b9c2-69df60dac1e6"));
        let old = compound(&[("UUIDMost", Tag::Long(-7153496627933459828)), ("UUIDLeast", Tag::Long(-4764110268486305777))]);
        assert_eq!(id_of(&old).unwrap().len(), 32);
    }
}
