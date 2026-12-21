//! The page to browse the map, and the files it loads.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use super::geometry::{Place, TILE_PIXELS, View};
use super::layer::{self, GROUP_LEVEL, State};
use super::scan::Scan;
use super::sea::OpenSea;
use super::{Map, from_name, time_name};
use crate::render::Options;

const PAGE: &str = include_str!("page.html");

/// What a layer is, for the page: kept with the layer, as later runs may only draw others.
pub fn describe(map: &Map, view: View, (scan, extent): (&str, [i32; 5]), options: Options, sea: Option<OpenSea>) -> String {
    let (kind, from, time) = match view {
        View::Top => ("top", "", ""),
        View::Iso { from, time, .. } => ("iso", from_name(from), time_name(time)),
    };
    let max_y = options.max_y.map_or("null".to_owned(), |y| y.to_string());
    let sea = sea.map(|sea| format!("\"sea\":\"rgb({})\",", sea.color.map(|c| c.to_string()).join(","))).unwrap_or_default();
    let mask = if map.has_sea_mask(view) { "\"seaMask\":true," } else { "" };
    // From the world to the plane tiles are laid on: what one block along x, y or z adds.
    let axis = |point: [f64; 3]| view.place_of(point).map(|c| c.to_string()).join(",");
    format!(
        "{}\n\"view\":\"{kind}\",\"from\":\"{from}\",\"time\":\"{time}\",\"dimension\":\"{}\",\"maxY\":{max_y},\"cut\":{},\
         {sea}{mask}\"extent\":{extent:?},\"data\":\"{scan}\",\"finestZoom\":{},\"extension\":\"{}\",\"axes\":[[{}],[{}],[{}]]",
        map.world.replace('\n', " "),
        map.dimension.name(),
        options.cut,
        view.finest_zoom(),
        layer::extension(view),
        axis([1.0, 0.0, 0.0]),
        axis([0.0, 1.0, 0.0]),
        axis([0.0, 0.0, 1.0]),
    )
}

/// Writes the page for all the layers in the folder, `first` shown at the start. Returns how
/// many there are.
pub fn write(dir: &Path, map: &Map, first: &str) -> Result<usize> {
    let state_dir = dir.join("state");
    let entries = fs::read_dir(&state_dir).with_context(|| format!("reading {}", state_dir.display()))?;
    let mut files: Vec<PathBuf> = entries.filter_map(|entry| Some(entry.ok()?.path())).collect();
    files.sort();
    let mut layers = Vec::new();
    for path in files.iter().filter(|path| path.extension().is_some_and(|extension| extension == "layer")) {
        let (Some(state), Some(id)) = (State::load(path), path.file_stem().and_then(|stem| stem.to_str())) else { continue };
        let Some((world, about)) = state.description.split_once('\n') else { continue };
        if world == map.world.replace('\n', " ") && !state.tiles.is_empty() {
            let over = state.overlay.as_ref().map(|over| {
                let (link, own) = (json_string(&over.link), groups_json(&over.own));
                format!(",\"base\":{link},\"baseLevels\":{},\"baseVersion\":{},\"own\":{{{own}}}", over.levels, over.version)
            });
            let scan = about.split_once("\"data\":\"").and_then(|(_, rest)| rest.split('"').next()).unwrap_or_default();
            let has_blocks = dir.join("data").join(blocks_file(scan)).exists();
            let tiles = tiles_json(&state.tiles);
            let over = over.unwrap_or_default();
            let (id, version) = (json_string(id), state.version);
            layers.push(format!("{{\"id\":{id},\"version\":{version},{about},\"hasBlocks\":{has_blocks},{tiles}{over}}}"));
        }
    }
    let markers: Vec<String> = map
        .markers
        .iter()
        .map(|marker| {
            let y = marker.y.map_or("null".to_owned(), |y| y.to_string());
            format!(
                "{{\"kind\":\"{}\",\"name\":{},\"dimension\":\"{}\",\"x\":{},\"y\":{y},\"z\":{}}}",
                marker.kind.name(),
                json_string(&marker.name),
                marker.dimension.name(),
                marker.x,
                marker.z
            )
        })
        .collect();
    let players = map.live_players.map(|address| format!("\"players\":{},", json_string(address))).unwrap_or_default();
    let heads = map.player_heads.filter(|_| map.live_players.is_some());
    let heads = heads.map(|address| format!("\"heads\":{},", json_string(address))).unwrap_or_default();
    let widest = map.widest_view.map(|blocks| format!("\"widestView\":{blocks},")).unwrap_or_default();
    let content = format!(
        "{players}{heads}{widest}\"title\":{},\"tile\":{TILE_PIXELS},\"groupLevel\":{GROUP_LEVEL},\"first\":{},\n\"markers\":[{}],\n\"layers\":[{}]}}",
        json_string(map.title),
        json_string(first),
        markers.join(",\n"),
        layers.join(",\n")
    );
    let mut hasher = DefaultHasher::new();
    content.hash(&mut hasher);
    let version = format!("{:x}", hasher.finish());
    let content = format!("{{\"version\":\"{version}\",{content}");
    let save = |name: &str, content: String| {
        let path = dir.join(name);
        fs::write(&path, content).with_context(|| format!("writing {}", path.display()))
    };
    save("index.html", PAGE.replace("/*MAP*/{}", &content))?;
    // Open pages look at the second file now and then, and load the first when it changed: it
    // has to come last.
    save("data/map.js", format!("onMap({content});\n"))?;
    save("data/version.js", format!("onVersion(\"{version}\");\n"))?;
    Ok(layers.len())
}

/// The address of the folder `to`, from a page in the folder `from`.
pub fn link_between(from: &Path, to: &Path) -> Result<String> {
    let parts = |path: &Path| -> Result<Vec<String>> {
        let path = std::path::absolute(path)?;
        Ok(path.components().map(|part| part.as_os_str().to_string_lossy().into_owned()).collect())
    };
    let (from, to) = (parts(from)?, parts(to)?);
    let shared = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let escaped = |part: &String| {
        part.bytes().fold(String::new(), |mut out, byte| {
            match byte {
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => out.push(byte as char),
                _ => {
                    let _ = write!(out, "%{byte:02X}");
                }
            }
            out
        })
    };
    if shared == 0 {
        // Another drive.
        let rest: Vec<String> = to.iter().skip(1).filter(|part| !matches!(part.as_str(), "\\" | "/")).map(escaped).collect();
        return Ok(format!("file:///{}/{}", to[0], rest.join("/")));
    }
    let up = from[shared..].iter().map(|_| "..".to_owned());
    Ok(up.chain(to[shared..].iter().map(escaped)).collect::<Vec<_>>().join("/"))
}

/// Which tiles exist, and the smallest rectangle around them.
fn tiles_json(tiles: &HashSet<Place>) -> String {
    let mut bounds = [i64::MAX, i64::MAX, i64::MIN, i64::MIN];
    for &(x, y) in tiles {
        bounds = [bounds[0].min(x), bounds[1].min(y), bounds[2].max(x + 1), bounds[3].max(y + 1)];
    }
    format!("\"bounds\":[{}],\"groups\":{{{}}}", bounds.map(|c| c.to_string()).join(","), groups_json(tiles))
}

/// For each group, a bit by tile of level 0, or 1 when it has them all.
fn groups_json(tiles: &HashSet<Place>) -> String {
    let side = 1i64 << GROUP_LEVEL;
    let mut groups: BTreeMap<Place, Vec<u8>> = BTreeMap::new();
    for &(x, y) in tiles {
        let bits = groups.entry((x >> GROUP_LEVEL, y >> GROUP_LEVEL)).or_insert_with(|| vec![0; (side * side / 8) as usize]);
        let bit = (y.rem_euclid(side) * side + x.rem_euclid(side)) as usize;
        bits[bit / 8] |= 1 << (bit % 8);
    }
    let groups: Vec<String> = groups
        .iter()
        .map(|((x, y), bits)| {
            if bits.iter().all(|&byte| byte == 255) { format!("\"{x},{y}\":1") } else { format!("\"{x},{y}\":\"{}\"", base64(bits)) }
        })
        .collect();
    groups.join(",")
}

/// The height of the ground and the sought blocks, loaded by the page as scripts: pages opened
/// from a folder may not read other files.
pub fn write_data(dir: &Path, id: &str, scan: &Scan, with_blocks: bool) -> Result<()> {
    let data_dir = dir.join("data");
    fs::create_dir_all(&data_dir).with_context(|| format!("creating {}", data_dir.display()))?;
    let save = |name: String, content: String| {
        let path = data_dir.join(name);
        fs::write(&path, content).with_context(|| format!("writing {}", path.display()))
    };

    let mut regions: BTreeMap<(i32, i32), Vec<u8>> = BTreeMap::new();
    for ((x, z), heights) in scan.drawn() {
        let surfaces = regions.entry((x >> 5, z >> 5)).or_insert_with(|| vec![0; 1024]);
        // Two blocks by step from y = -130; 0 for a chunk not drawn.
        surfaces[((z & 31) * 32 + (x & 31)) as usize] = ((heights.surface as i32 + 130) / 2).clamp(1, 255) as u8;
    }
    let surfaces: Vec<String> = regions.iter().map(|((x, z), surfaces)| format!("\"{x},{z}\":\"{}\"", base64(surfaces))).collect();
    save(format!("{id}-surface.js"), format!("onSurface({},{{{}}});\n", json_string(id), surfaces.join(",\n")))?;

    let blocks_path = data_dir.join(blocks_file(id));
    if !with_blocks {
        return if blocks_path.exists() {
            fs::remove_file(&blocks_path).with_context(|| format!("removing {}", blocks_path.display()))
        } else {
            Ok(())
        };
    }
    let mut by_name: BTreeMap<&str, Vec<[i32; 3]>> = BTreeMap::new();
    for (name, at) in scan.chunks.values().flat_map(|chunk| &chunk.found) {
        by_name.entry(&scan.names[*name as usize]).or_default().push(*at);
    }
    let mut found = format!("onFound({},{{", json_string(id));
    for (i, (name, places)) in by_name.iter_mut().enumerate() {
        places.sort_unstable();
        let _ = write!(found, "{}{}:[", if i > 0 { ",\n" } else { "" }, json_string(name));
        for (j, [x, y, z]) in places.iter().enumerate() {
            let _ = write!(found, "{}{x},{y},{z}", if j > 0 { "," } else { "" });
        }
        found.push(']');
    }
    found.push_str("});\n");
    save(blocks_file(id), found)
}

/// Where the sought blocks of a scan are, when the page searches them.
fn blocks_file(scan: &str) -> String {
    format!("{scan}-blocks.js")
}

fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for group in bytes.chunks(3) {
        let bits = (0..3).fold(0u32, |bits, i| bits << 8 | group.get(i).copied().unwrap_or(0) as u32);
        for i in 0..4 {
            out.push(if i <= group.len() { DIGITS[(bits >> (18 - 6 * i)) as usize & 63] as char } else { '=' });
        }
    }
    out
}

pub fn json_string(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            // Keeps the page's script from being closed early.
            '<' => out.push_str("\\u003c"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_cannot_close_the_script() {
        assert_eq!(json_string("a\"</script>"), "\"a\\\"\\u003c/script>\"");
    }

    #[test]
    fn maps_are_linked_from_one_folder_to_another() {
        let link = |from: &str, to: &str| link_between(Path::new(from), Path::new(to)).unwrap();
        assert_eq!(link("maps/islands/bob", "maps/base"), "../../base");
        assert_eq!(link("maps", "maps/the base #1"), "the%20base%20%231");
    }

    #[test]
    fn bytes_are_written_in_base64() {
        for (text, expected) in [("", ""), ("M", "TQ=="), ("Ma", "TWE="), ("Man", "TWFu"), ("Many", "TWFueQ==")] {
            assert_eq!(base64(text.as_bytes()), expected);
        }
    }

    #[test]
    fn full_groups_take_no_room() {
        let mut tiles: HashSet<Place> = (0..1024).map(|i| (i % 32 - 32, i / 32)).collect();
        assert_eq!(tiles_json(&tiles), "\"bounds\":[-32,0,0,32],\"groups\":{\"-1,0\":1}");
        tiles.insert((1, 0));
        assert!(tiles_json(&tiles).contains("\"0,0\":\"AgAA"));
    }
}
