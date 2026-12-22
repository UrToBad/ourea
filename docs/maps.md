# Zoomable maps

[← README](../README.md)

<img src="map.jpg" alt="The page of a zoomable map, with places pinned on an island">

```sh
# From above: open map/index.html in a browser
ourea "My World" --tiles map

# Add the iso views to the same map, then the Nether: the page switches between them
ourea "My World" --tiles map --view iso --all-corners
ourea "My World" --tiles map --view iso --dimension nether

# To look at blocks closely: twice the detail, about four times the size and the time
ourea "My World" --tiles map --view iso --fine

# Later, the same commands only redraw what changed
ourea "My World" --tiles map

# A live map, from above and in iso: it follows the world until you stop it with Ctrl+C
ourea "My World" --tiles map --view top,iso --watch
```

The page needs no server: it works from the folder, or from any web host once copied there. Drag to
move, scroll to zoom, and share the address, which keeps the place and the view. It is in English or in French, as the
browser is.

- **Markers**: where each player last was and where they sleep, read from the save.
  Names come from the `usercache.json` of the game or the server. Use `--no-players` before sharing a
  map if players should not be found.
- **Spawn**: `--spawn 120,64,-450` points it out, as `x,y,z`, or `x,z` at the height of the ground around.
- **Places**: `--places places.txt` adds your own, one per line:

  ```
  # x,z name  or  x,y,z name
  120,-450 Village
  -80,12,300 Spider farm
  nether: 15,-60 Portal hub
  ```

- **Search**: type a name to jump to a place. With `--search-blocks`, type a block to see all of them and
  go from one to the next: every block that keeps data can be found (chests, barrels, spawners, beacons,
  signs, beds…); `--find` adds others, with `*` for any text. The list covers the whole height of the world, underground included. (Worlds only, not schematics.)
- **Updates**: each run compares the save with what the map was drawn from, chunk by chunk, and redraws
  the tiles that show a changed chunk or its shadow. A run that was stopped goes on where it was. Give
  the same `--fine`, `--spawn`, `--places`, `--search-blocks` and `--find` each time: without `--fine`, a fine view is drawn again at the
  usual detail, and the page shows the places and blocks of the last run.
- **Live maps**: with `--watch`, ourea keeps running and redraws what changed a few seconds after each save
  of the world. Pages already open follow by themselves, and keep their place, view and search. The game
  saves every few minutes; on a server, `/save-all` does it at once. The files of `--places` and `--buildings`
  are followed too, as are schematics. It watches the views it is given (`--view`, `--all-corners`…).
- **Part of a world**: `--radius 400` only draws the chunks within 400 blocks of `--center` (`0,0` by default), to
  leave out what was generated around an island. Give it each time.
- **Islands**: `--endless-sea` carries the sea around the island on to the horizon, instead of ending the map with a cut
  block of water. The map must end in the sea on all sides: choose `--radius` for that.
- **How far to zoom out**: `--widest-view 400` stops when a square of 400 × 400 blocks fits the screen, whatever its size,
  and opens the map there. The view then stays around the map. By default, one zooms out until the whole map shows.
- **Large worlds**: the map is drawn part by part, so memory does not grow with the world. Iso tiles take
  longer than flat ones.

## Keys

| Key | Action |
|---|---|
| <kbd>+</kbd> / <kbd>-</kbd> / <kbd>0</kbd> | Zoom in / out / show the whole map |
| Arrows | Move |
| <kbd>/</kbd> | Search |
| <kbd>M</kbd> | Show or hide the markers |

## In your own site

Show the map in an `<iframe>`, and suit it to the page with its address:

```html
<iframe src="/map/?embed&accent=ffd166&lang=en"></iframe>
```

| Option | Effect |
|---|---|
| `embed` | The map without its title, the search closed behind a button, and all buttons at the bottom right: the rest is free for yours |
| `accent=RRGGBB` | Colour of the pins, and of what is chosen |
| `lang=en`, `lang=fr` | Language, instead of the browser's |

## In another program

A game, an app or a page of yours can show the tiles itself, from the map's folder or its address:

- `data/version.js` holds the version of the map, `onVersion("…")`: read it now and then, and `data/map.js` again when it
  changed.
- `data/map.js` tells the layers, `onMap({…})`: their tiles, in `tiles/<layer>/<level>/<x>_<y>.jpg`, each level half as
  sharp as the one before. A block at `x, y, z` is at `x·axes[0] + y·axes[1] + z·axes[2]`, times `finestZoom` for its
  pixel at level 0. Over a base map, `own` has the tiles that differ, and the others are in the folder `base`.
- With `--endless-sea`, `sea.jpg` stands for the tiles there are not.

With `--sea-mask` too, `<x>_<y>.sea.png` next to each tile tells where the sea is seen in it: white, or black where
something hides it, with shades of grey in between. Use it to draw a sea of your own. The water of rivers and lakes above
the sea is left black.

## Live players

`--live-players` shows who is online, where they are and which way they look, every second. Click a player to
follow them. Players who left stay in grey where the save last saw them, unless `--no-players` is given.

From any server since 1.13, with no plugin: set `enable-rcon=true` and `rcon.password` in its `server.properties`, then

```sh
export OUREA_RCON_PASSWORD="…"      # or OUREA_RCON_PASSWORD_FILE, the file that holds it
ourea "world" --tiles map --watch --live-players rcon://localhost:25575
```

Spectators are not shown. Keep the RCON port closed to the outside: whoever has its password controls the server.

Or from your own plugin or API: give an address, that the page itself reads every second (`/api/players`, or a whole
`https://` one if it allows other sites to read it). It answers with a list; `yaw`, `y` and `dimension` (`overworld`,
`nether` or `end`) are optional:

```json
[{ "name": "Alice", "x": 12.5, "y": 64, "z": -30.2, "yaw": 90, "dimension": "overworld" }]
```

Everyone who can open the map sees the players: choose whom you share it with.

### Heads

Players are green dots. To show their heads instead, with a beam towards what they look at, tell where the images are:

```sh
ourea "world" --tiles map --watch --live-players rcon://localhost:25575 \
  --player-heads "https://mc-heads.net/avatar/{name}/64"
```

`{name}` stands for the name of the player. Any square image will do, from a public service or your own. Browsers ask for
it themselves: the service sees the addresses of the visitors and the names of the players, but not the address of the map.
A player whose image cannot be loaded stays a dot. If your site sends a `Content-Security-Policy`, allow the service in
its `img-src`.

## Adding buildings to a world

`--buildings FILE` lays schematics over the world before drawing it, without changing its files. It works for images and
for `--tiles`, where the next run only redraws around the buildings added, moved or removed.

```json
{
  "name": "Bob's island",
  "buildings": [
    { "schematic": "forge.schem", "x": 12, "y": 64, "z": -30, "rotation": 90, "name": "Forge" },
    { "block": "minecraft:oak_planks", "from": [0, 64, 0], "to": [8, 64, 0] }
  ]
}
```

`x`, `y`, `z` is where the lowest corner of the schematic goes once turned; `rotation` is in degrees clockwise seen from
above. Paths are relative to the JSON file, and later buildings cover earlier ones. Optional: `name` (shown on the map, in
the middle of the blocks that differ from the world),
`mirror` (`"x"` swaps west and east, `"z"` north and south, before the turn), `air` (`true`: the schematic's air digs the
ground), `omit` (places `[x, y, z]` of the schematic to leave out) and `progress` (0 to 1: a building under construction).
The decorations kept in schematics (paintings, item frames, armour stands, cushions, block displays) turn with the
building, and show once it is finished.

### Many maps of one world

When each player has their own buildings on the same island, `--base-map` keeps in each map only the tiles that
differ from those of the bare island, and the page takes the others there:

```sh
# Once, the island alone
ourea "Island" --view iso --tiles maps/base

# Then for each player, the first time as when a building changes
ourea "Island" --view iso --tiles maps/bob --base-map maps/base --buildings bob.json
```

Give both the same options (view, `--radius`, `--fine`…). Put online, the folders must keep their places relative to each other.
When the island itself changes, or `ourea` is updated, draw the base map first, then the others.

One command can also do it all: give `--buildings` a folder, with a JSON file for each map.

```sh
ourea "Island" --view iso --tiles maps --buildings houses --watch --serve 8080
```

It draws the island in `maps/base`, then `houses/bob.json` in `maps/bob`, shown at `http://localhost:8080/bob/`. With
`--watch`, add or change a file and its map follows in a few seconds. A file that cannot be read is reported and leaves
the other maps alone; write it under another name first (`.draft`), then rename it. `base.json` is refused: that name is
taken. When a file is deleted, its map is removed too, a minute later with `--watch`; if no file is left at all, the
maps are kept, as the folder may only be away. In the address of `--live-players`, `{map}` stands for the name of the map:
`--live-players "https://example.com/houses/{map}/players"`.
