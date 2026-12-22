<h1 align="center">ourea</h1>

<p align="center">
  <strong>Turn a Minecraft world into an image, a web map or a 3D view.</strong><br>
  A fast renderer for Java Edition worlds and schematics, written in Rust.
</p>

<p align="center">
  <img alt="Rust 2024" src="https://img.shields.io/badge/rust-2024_edition-orange?logo=rust">
  <img alt="Minecraft Java 1.2 to 26.x" src="https://img.shields.io/badge/minecraft-java_1.2_→_26.x-62b47a">
  <img alt="Schematics" src="https://img.shields.io/badge/schematics-litematic_·_schem_·_nbt-blue">
  <a href="LICENSE"><img alt="MIT license" src="https://img.shields.io/badge/license-MIT-lightgrey"></a>
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> ·
  <a href="#gallery">Gallery</a> ·
  <a href="#features">Features</a> ·
  <a href="#usage">Usage</a> ·
  <a href="docs/maps.md">Zoomable maps</a> ·
  <a href="#docker">Docker</a> ·
  <a href="docs/how-it-works.md">How it works</a>
</p>

<p align="center">
  <img src="docs/island.jpg" alt="A floating island with its village, ray traced by ourea" width="100%">
</p>

Give ourea a save folder and choose how to look at it:

| | |
|---|---|
| **Isometric** | The world as a sunlit scale model, ray traced with soft shadows and see-through water |
| **From above** | One pixel per block or whole textures, shaded like a topographic map |
| **Zoomable map** | The whole world in a web page, updated live as people play |
| **3D viewer** | A window to fly freely over the world, by day or by night |

Blocks wear the game's own textures and shapes, read from the Minecraft installed on your machine.
Schematics open the same way as worlds.

*In Greek mythology, the Ourea are the primordial gods of mountains.*

## Quick start

You need [Rust](https://rustup.rs) and Git:

```sh
git clone https://github.com/UrToBad/ourea.git
cd ourea
cargo install --path .
```

This installs `ourea` (images and maps) and `ourea-3d` (the viewer). Then:

```sh
# An isometric image of what surrounds a place
ourea "path/to/.minecraft/saves/My World" --view iso --center 250,-1200 --radius 200 --zoom 4 -o world.png

# A map to browse: open map/index.html
ourea "path/to/.minecraft/saves/My World" --tiles map

# Fly over it
ourea-3d "path/to/.minecraft/saves/My World" --center 250,-1200
```

<details>
<summary>Images only, and Windows with the GNU toolchain</summary>

<br>To build the images and maps alone, without the graphics dependencies of the viewer:

```sh
cargo install --path . --no-default-features
```

> [!NOTE]
> **Windows with the GNU toolchain** (`x86_64-pc-windows-gnu`): `Cargo.lock` pins `libloading` 0.8.6,
> `parking_lot` 0.12.3, `parking_lot_core` 0.9.10 and `winapi-util` 0.1.9. Their next versions depend
> on `windows-link` 0.2, which needs `dlltool`, missing from that Rust install. Keep `Cargo.lock` as it
> is (no `cargo update`), or use the MSVC toolchain.

</details>

## Gallery

Every picture shows the same island, as ourea draws it.

<p align="center">
  <img src="docs/turntable.gif" alt="The camera going round the island" width="640">
  <br><sub>All the way round, with <code>--turntable</code></sub>
</p>

<table>
  <tr>
    <td width="33%"><img src="docs/morning.jpg" alt="The island in the morning"></td>
    <td width="33%"><img src="docs/sunset.jpg" alt="The island at sunset"></td>
    <td width="33%"><img src="docs/night.jpg" alt="The island at night"></td>
  </tr>
  <tr>
    <td align="center"><sub><code>--time morning</code></sub></td>
    <td align="center"><sub><code>--time sunset</code></sub></td>
    <td align="center"><sub><code>--time night</code></sub></td>
  </tr>
</table>

<table>
  <tr>
    <td width="50%"><img src="docs/close-up.jpg" alt="Stalls, lamps and crates of the village, close up"></td>
    <td width="50%"><img src="docs/from-above.jpg" alt="The village seen from above"></td>
  </tr>
  <tr>
    <td align="center"><sub>Close up: <code>--view iso --zoom 12 --size 1920x1080</code></sub></td>
    <td align="center"><sub>From above: <code>--zoom 8 --size 1920x1080</code></sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/map.jpg" alt="The page of the zoomable map, with four places pinned"></td>
    <td width="50%"><img src="docs/viewer-3d.png" alt="The village in the 3D viewer, with the shadows of the morning"></td>
  </tr>
  <tr>
    <td align="center"><sub>The zoomable map: <code>--tiles map --all-corners --places places.txt</code></sub></td>
    <td align="center"><sub>The 3D viewer: <code>ourea-3d --time 9:00</code></sub></td>
  </tr>
</table>

## Features

**Images**

- **Ray traced light**: the sun casts the shadows of trees and houses, softened by the holes of their
  leaves. Corners get darker; water shows its bed, turns bluer with depth and foams along the shores.
- **Four corners, four times of day**: the view comes from any corner of the world, in the morning, at noon,
  at sunset, or at night by the light of torches, lanterns and lava.
- **The game's look**: textures, block shapes, biome colours, and what the game draws with code: signs
  and their text, banners, chests, beds, heads, decorated pots, shulker boxes, bells, statues, paintings,
  item frames, block displays, and armour stands with what they wear.
- **Cross-sections**: `--cut` slices the world at a height, to show caves, mines and redstone.
- **Fast and light**: on a 16-core processor, a map of 12,500 chunks takes a quarter of a second, and a ray
  traced 2560 × 1440 view about half a second. PNGs lose nothing; `.jpg` is several times lighter.

**[Zoomable maps](docs/maps.md)**

- **From the whole world to a single block**, from above and in iso, in one page that needs no server.
- **Live**: with `--watch`, only what changed is drawn again, in pages already open. It can also show the
  [players online](docs/maps.md#live-players) as they move.
- **Search**: places, and every chest, spawner or beacon of the world.
- **Yours**: [embed the page in a site](docs/maps.md#in-your-own-site), limit how far it zooms out, carry the
  sea on to the horizon, or [lay buildings over the world](docs/maps.md#adding-buildings-to-a-world) without
  changing it.

**Worlds**

- **Every era**, from 1.2 (numeric block ids) up to 26.x.
- **Schematics**: `.litematic`, `.schem` (Sponge v2 and v3), legacy `.schematic`, structure `.nbt` and `.cuboid`.
- **Modded worlds**: unknown blocks get a colour guessed from their name (`peat_grass_block` → grass), and
  those that remain unknown are listed.
- **Built from scratch**: the NBT reader, the region and chunk decoders and the zip reader take no Minecraft
  library.

## Usage

### Images

```sh
# The whole explored world, from above
ourea "My World" -o map.png

# A 2,000-block area around a point
ourea "My World" --center 250,-1200 --radius 2000

# A framed shot: 2560 × 1440, centred on a place, the world around filling the frame
ourea "My World" --view iso --center 205,0 --zoom 8 --size 2560x1440

# From another corner, at night by torchlight
ourea "My World" --view iso --center 250,-1200 --radius 100 --zoom 4 --from north-west --time night

# The camera going once round the scene, as a GIF (or an animated PNG, with all the colours)
ourea "My World" --view iso --center 250,-1200 --radius 60 --turntable -o tour.gif

# The world cut at Y = 30: caves, mines and redstone show in the slice
ourea "My World" --view iso --center 250,-1200 --radius 100 --zoom 2 --cut 30

# A whole large world in one image: one pixel for 4 × 4 blocks
ourea "My World" --shrink 4

# The Nether (seen from Y = 100, below its bedrock roof)
ourea "My World" --dimension nether

# A schematic: no centre or radius, all of it is drawn
ourea house.litematic --view iso --zoom 6 -o house.png
```

An iso image is about 4 times wider than the same area from above: keep areas smaller, or use a map.

<details>
<summary><strong>All the options of <code>ourea</code></strong></summary>

<br>

| Option | Description |
|---|---|
| `-o, --output <FILE>` | Image to write (default: `map.png`): `.png` loses nothing, `.jpg` is several times lighter |
| `-d, --dimension <DIM>` | `overworld`, `nether` or `end` |
| `--view <VIEW>` | `top` (default) or `iso`; with `--tiles`, `top,iso` draws both |
| `--from <CORNER>` | Iso viewpoint: `south-east` (default), `south-west`, `north-west`, `north-east` |
| `--time <TIME>` | Iso light: `morning`, `noon` (default), `sunset` or `night` |
| `--turntable` | Iso: the camera going once round the scene, from `--from`: a GIF or an animated PNG, by the extension of `--output` |
| `--turn-time <SECONDS>` | How long the turn of `--turntable` lasts (default: 4.8): less is faster |
| `--frames <4-240>` | Number of images in that turn (default: 48): more is smoother, and heavier |
| `--center <X,Z>` | Centre of the area to draw, in block coordinates |
| `-r, --radius <BLOCKS>` | Only draw this far from the centre (a must for pre-generated worlds) |
| `-z, --zoom <1-64>` | Size of a block in pixels (default: 1); up to 16 from above |
| `--size <WIDTHxHEIGHT>` | Frame the image on `--center` at this size, the surroundings filling it, instead of drawing a cut-out area |
| `--tiles <DIR>` | Write a [zoomable map](docs/maps.md) into this folder instead of an image, or update the one there |
| `--watch` | With `--tiles`: keep running, and update the map each time the world is saved |
| `--serve <[ADDRESS:]PORT>` | With `--tiles`: keep running, and show the map at `http://localhost:PORT` (`0.0.0.0:PORT` for other computers too) |
| `--live-players <SOURCE>` | With `--tiles`: show the [players online](docs/maps.md#live-players), from `rcon://HOST:PORT` or the address of a JSON list |
| `--player-heads <ADDRESS>` | With `--live-players`: show the [heads of the players](docs/maps.md#heads), from the address of an image with `{name}` in it |
| `--all-corners` | With `--tiles --view iso`: the views from all four corners |
| `--fine` | With `--tiles --view iso`: draw blocks up to 64 pixels wide instead of 32, for a map about four times as heavy |
| `--endless-sea` | With `--tiles`: carry the sea around an island on to the horizon |
| `--sea-mask` | With `--endless-sea --view iso`: tell [where the sea is seen](docs/maps.md#in-another-program) next to each tile, for other programs |
| `--widest-view <BLOCKS>` | With `--tiles`: how far the page zooms out, until `BLOCKS` × `BLOCKS` blocks fit the screen |
| `--buildings <FILE or DIR>` | Lay [schematics over the world](docs/maps.md#adding-buildings-to-a-world), without changing it |
| `--base-map <DIR>` | With `--tiles`: keep only the tiles that [differ from this map](docs/maps.md#many-maps-of-one-world) |
| `--places <FILE>` | With `--tiles`: places to point out on the map |
| `--spawn <LOCATION>` | With `--tiles`: point out the spawn, at `x,y,z` or `x,z` |
| `--search-blocks` | With `--tiles`: the page searches blocks too, not only places |
| `--find <BLOCKS>` | Like `--search-blocks`, with more blocks, such as `diamond_ore,*_log` |
| `--no-players` | With `--tiles`: leave out players and their beds |
| `--shrink <BLOCKS>` | Top-down: one pixel for `BLOCKS` × `BLOCKS` blocks (2, 4, 8… 64) |
| `--cut <Y>` | Slice the world at this height and draw what lies below |
| `--jar <FILE>` | Game jar to read textures from (default: found automatically, see below) |
| `--no-textures` | Flat colours, without the game's textures |
| `--max-y <Y>` | Height to start looking down from, to see below a roof |
| `--unknown <N>` | How many blocks without a colour to list |
| `--inspect` | Print the NBT tree of the first chunk instead of drawing |

</details>

### Zoomable maps

```sh
# From above and in iso, in the same page: open map/index.html in a browser
ourea "My World" --tiles map --view top,iso

# A live map at http://localhost:8080, which follows the world until you stop it with Ctrl+C
ourea "My World" --tiles map --view top,iso --watch --serve 8080
```

Run the same command again later: only what changed is drawn. Markers, search, live players, your own site,
buildings laid over the world: everything is in **[the guide to maps](docs/maps.md)**.

### 3D viewer

```sh
# Load 256 blocks around the centre and open a window
ourea-3d "My World" --center 250,-1200 --radius 256

# From sunrise on, a whole day lasting 5 minutes
ourea-3d "My World" --center 250,-1200 --time 6:00 --cycle 5

# A schematic
ourea-3d house.schem

# Save the view from a given point, then quit
ourea-3d "My World" --center 250,-1200 --camera 250,150,-1000 --screenshot view.png
```

| Key | Action |
|---|---|
| <kbd>W</kbd> <kbd>A</kbd> <kbd>S</kbd> <kbd>D</kbd> (or <kbd>Z</kbd> <kbd>Q</kbd> <kbd>S</kbd> <kbd>D</kbd>, or the arrows) | Move |
| <kbd>Space</kbd> / <kbd>Shift</kbd> | Up / down |
| Hold right mouse button | Look around |
| <kbd>Ctrl</kbd> | Go 5 times faster |
| Mouse wheel | Set the speed |
| <kbd>N</kbd> | Noon or midnight |
| <kbd>Page Up</kbd> / <kbd>Page Down</kbd> | Later / earlier in the day |
| <kbd>C</kbd> | Let time go by, or stop it |
| <kbd>H</kbd> | Hide or show the panel listing these keys |
| <kbd>F2</kbd> | Screenshot (`ourea-<timestamp>.png`), without the panel |
| <kbd>Esc</kbd> | Quit |

<details>
<summary><strong>All the options of <code>ourea-3d</code></strong></summary>

<br>

| Option | Description |
|---|---|
| `-d, --dimension <DIM>` | `overworld`, `nether` or `end` |
| `--center <X,Z>` / `-r, --radius <BLOCKS>` | Area to load (radius 256 by default, 2,048 at most) |
| `--camera <X,Y,Z>` | Starting camera position, looking at the centre |
| `--time <TIME>` | Start at `morning`, `noon` (default), `sunset`, `night`, or an hour like `16:30` |
| `--cycle <MINUTES>` | Let time go by from the start, a whole day lasting this many minutes (20 in the game) |
| `--no-shadows` | No sun shadows, for slower graphics cards |
| `--screenshot <FILE>` | Save the starting view as a PNG, then quit |
| `--jar` / `--no-textures` | As for `ourea` |

</details>

### Docker

The image holds `ourea` alone, without the 3D viewer. [`compose.yaml`](compose.yaml) keeps the live map of a world at
<http://localhost:8080>: say where the world and the game are in an `.env` file beside it, then start it.

```sh
WORLD=/srv/minecraft/world
GAME_JAR=/srv/minecraft/client-26.3.jar
```

```sh
docker compose up -d --build
```

The game's `.jar` is the client's (`.minecraft/versions/26.3/26.3.jar`), which cannot be shipped in the image. Any other
command works too, its folders being mounted:

```sh
docker build -t ourea .
docker run --rm -v "/srv/minecraft/world:/world:ro" -v "/srv/client.jar:/game.jar:ro" -v "$PWD:/out" \
  ourea /world --jar /game.jar --view iso --radius 300 -o /out/island.png
```

Each version is also published as an image, ready to use on a server: `ghcr.io/urtobad/ourea:0.5.0`.
[A workflow](.github/workflows/docker.yml) builds it when a version tag is pushed:

```sh
git tag v0.5.0
git push origin v0.5.0
```

- It runs as user 1000, who must be allowed to read the world and write to the folder of the image or map. Otherwise,
  add `--user "$(id -u):$(id -g)"`. Docker volumes, like the one of `compose.yaml`, need nothing.
- Drawing takes all the cores it is given: limit them with `--cpus` (`cpus:` in a compose file).
- To reach the RCON of a server on the same machine, use `host.docker.internal`; on Linux, this takes
  `--add-host host.docker.internal:host-gateway`.
- `compose.yaml` only opens the map to the machine itself. To publish it, put it behind your web server, with HTTPS and
  whatever access control you need: `--serve` has neither.

### Textures

Textures come from the game's `.jar` and are never copied into this project. When the world sits in
`.minecraft/saves/`, ourea takes the version that saved it if it is installed, or else the nearest
one; elsewhere, it looks in the launcher's default folder. With no game installed, blocks keep flat
colours. To choose one: `--jar ".minecraft/versions/1.21.1/1.21.1.jar"`.

Grass, leaves and water take the colour of their biome (modded biomes count as plains). Modded
blocks keep a flat colour.

## Roadmap

- [ ] 3D viewer: export an area as a 3D model (glTF or OBJ) for Blender
- [ ] LZ4 chunk compression

<details>
<summary>Done</summary>

<br>

- [x] Isometric view: real 3D blocks, ray traced light (sun shadows, ambient occlusion, see-through water)
- [x] Iso: four viewpoints, and framed shots of a place (`--size`)
- [x] Blocks of every version up to 26.3 (poplar, sulfur, cinnabar, wool and concrete stairs and slabs)
- [x] The game's textures (read from the version's `.jar`) and block shapes (slabs, stairs, panes, fences, torches)
- [x] **Interactive 3D viewer** (wgpu) to walk around a world
- [x] 3D viewer: sun shadows and a day–night cycle
- [x] 3D viewer: the keys listed in the window
- [x] Schematics (Litematica, WorldEdit, MCEdit, structure blocks), as images and in 3D
- [x] Zoomable map in the browser, from above or in iso from any of the four corners
- [x] Map markers: players' last positions and beds, read from the save; the spawn and named places when given
- [x] Map search: find every chest, spawner or beacon and jump to it
- [x] Incremental map updates: only what changed since the last run is redrawn
- [x] Live maps (`--watch`): redrawn each time the world is saved, in pages already open
- [x] Players online on the map, moving live, with or without a plugin (`--live-players`)
- [x] Docker image, and a web server in the program (`--serve`)
- [x] Maps of worlds too large to hold in memory at once, drawn part by part
- [x] Schematics laid over a world (`--buildings`), and maps that share the tiles of a base one (`--base-map`)
- [x] Biome tints for grass, foliage and water
- [x] Time of day for the iso view: morning, sunset, and night lit by torches, lanterns and lava
- [x] Turntable: a smooth turn round the scene, as a GIF or an animated PNG
- [x] Cross-sections: cut the world at a height (`--cut`)
- [x] Signs and their text, banners, chests, beds, heads, armour stands, paintings and item frames
- [x] Decorated pots, shulker boxes, conduits, bells, copper golem statues, cushions, block displays, and worn armour
- [x] The decorations kept in schematics
- [x] Downscaling (`--shrink`) to fit a whole world in one image
- [x] JPEG images, several times lighter than PNG

</details>

## License

[MIT](LICENSE) © [UrToBad](https://github.com/UrToBad)
