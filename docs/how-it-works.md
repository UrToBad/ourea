# How it works

[← README](../README.md)

From region files to ray traced pixels.

1. **Regions** ([`region.rs`](../src/region.rs)): an `r.x.z.mca` file holds 32 × 32 compressed chunks,
   located by an 8 KiB header.
2. **NBT** ([`nbt.rs`](../src/nbt.rs)): each chunk is a tree of typed binary values, Minecraft's save
   format.
3. **Chunks** ([`chunk.rs`](../src/chunk.rs)): blocks are stored in 16³ sections as a palette and indices
   packed into 64-bit integers. The format changed three times (before 1.13, 1.13 to 1.17, since 1.18),
   and all three are read, as are the newest palettes, which write a block without properties as
   its bare name and the others as `id` and `properties`. Schematics ([`schematic.rs`](../src/schematic.rs)) are read apart: Litematica
   packs its regions like chunks, WorldEdit stores palette indices as varints, MCEdit keeps the old
   numeric ids and structure blocks list their blocks one by one. The result is cut into chunks, read
   from there on like a world.
4. **Colours** ([`palette.rs`](../src/palette.rs), [`legacy.rs`](../src/legacy.rs)): one colour per block,
   plus rules on names for the hundreds of variants (stairs, slabs, wool…).
5. **Textures** ([`textures.rs`](../src/textures.rs), [`zip.rs`](../src/zip.rs), [`json.rs`](../src/json.rs)):
   the game's `.jar` is a zip archive. For each block, a *blockstate* file picks a model from its
   properties (a log lying down is the upright log turned 90°), or puts several together (a fence post
   and its sides joined to its neighbours). The model, with those it inherits from, is made of boxes:
   each face has a texture and says whether it takes the biome tint. A flower is two planes turned 45°,
   a lily pad a box with no thickness. Biome tints ([`biome.rs`](../src/biome.rs)) are read from the
   jar's colour maps at each biome's temperature and rainfall, the biomes from the chunks (one per
   column before 1.15, then one per 4 × 4 × 4 cell). Signs, banners, chests, beds, heads,
   decorated pots, shulker boxes, conduits, bells, copper golem statues, cushions and paintings have no
   model in most versions ([`decor.rs`](../src/decor.rs)): they are built from the boxes of the game's
   entity models ([`entity_model.rs`](../src/entity_model.rs)), which wrap the jar's entity textures, and
   laid over the chunk's blocks. So are armour stands, with their pose and what they wear
   ([`armor_stand.rs`](../src/armor_stand.rs)), and block displays, whatever their size and angle
   ([`transform.rs`](../src/transform.rs)). Banners are painted layer by layer,
   and signs written with the jar's font ([`sign_text.rs`](../src/sign_text.rs)).
6. **Columns** ([`render.rs`](../src/render.rs)): each column is followed down through water to its
   first opaque block, keeping its colour and height and those of the blocks just below.
7. **Top-down view** ([`render.rs`](../src/render.rs)): one pixel per column, lit from the north-west by
   the slope; zoomed in, the texture of the block's top with the plant standing on it.
8. **Volume** ([`volume.rs`](../src/volume.rs)): for the iso view, each column keeps its real blocks from
   the highest down to 20 blocks below its ground (caves and ores included), and lower where needed,
   down to the foot of the neighbours whose side shows. The ground is the first layer at least 4 blocks
   thick, so a roof, a floor on stilts or a bridge does not hide it. Only region edges are filled with
   the column's lowest block; at the edge of the map, the world is cut like a sliced scale model. When
   the bottom of the world is empty (sky islands, the End), each column keeps all its blocks, so the
   undersides of islands and whatever lies below them show.
9. **Isometric view** ([`iso.rs`](../src/iso.rs)): a ray tracer, from one of the world's four corners
   (the sun turns with the view, so shadows always fall to the right of the image). Each pixel casts
   5 to 9 rays, the last 4 only where the first ones differ, for smooth edges. On the first face hit, the
   texture is read, filtered when the zoom shows it smaller than its texels; a hole (leaves, glass,
   flowers) lets the ray through. Inside foliage, the view goes through up to 4 holes, darker with
   depth, so trees are no longer solid cubes. The point is then lit in linear colour: a ray goes
   towards the sun, stopped by blocks (leaves let part of it through, water dims it); neighbouring
   blocks hide part of the sky, and corners darken as in the game. Water reflects the sky, foams along
   the shores and shows its bed, absorbing red first. A filmic curve (ACES) finally brings colours to
   the screen, and the bottom of the scene fades a little into the air. Each time of day has its sun
   (or moon), sky and background; by night, the light of blocks spreads through the air as in the
   game, one level less per block, and is smoothed between cells. For a turntable, the camera goes
   round the centre while the sun stands still; GIFs ([`gif.rs`](../src/gif.rs)) share one palette
   between their frames and only store the pixels that change. With `--size`, only the
   pixels of the frame are traced, around the centre's surface; the area read reaches as far as
   the frame can show, allowing for 128 blocks of relief.

   What makes it fast is work done once for many rays. Seen from a corner, the edges of all blocks
   fall on three families of parallel lines, which cut the screen into triangles: the rays of a
   triangle all cross the same blocks, so their way is found once. For a turntable, one ray goes
   ahead for each square of pixels and the others start where it met something. Empty space is
   crossed by cubes of 4 then 16 blocks ([`occupancy.rs`](../src/occupancy.rs)), the light of the sky
   is computed at 9 points of each face and blended in between, and a cell that sees the whole sun,
   or none of it, needs no ray to tell.
10. **Image files**: blocks repeat their textures exactly, so PNGs ([`png_writer.rs`](../src/png_writer.rs))
    take a single filter for the whole image, the one that compresses samples of it best, and their
    bands are compressed side by side. JPEGs ([`jpeg.rs`](../src/jpeg.rs)) have their own encoder, with
    Huffman codes made for the image.
11. **Zoomable map** ([`tiles/`](../src/tiles/mod.rs)): views are cut into 256-pixel tiles, with 16-pixel
    blocks from above and 32-pixel ones in iso (64 with `--fine`), then half the zoom at each level until the whole map
    fits on screen. A first pass ([`scan.rs`](../src/tiles/scan.rs)) notes for each chunk when the game
    last saved it, how high it reaches and the blocks to search. From there,
    [`geometry.rs`](../src/tiles/geometry.rs) tells which tiles depend on a chunk: those it shows in, those
    its shadow falls on, and those its lamps light. The same rule gives the tiles to redraw when a chunk
    changes and the chunks to read for a tile, so that tiles drawn apart fit together. The page draws the
    level that suits the zoom, coarser tiles standing in while finer ones load. With `--endless-sea` ([`sea.rs`](../src/tiles/sea.rs)), the most common water
    along the edges of the world fills what lies beyond, with the same light as the rest; far out, a single tile repeats, since a
    tile's side is a whole number of blocks. Over a base map
    (`--base-map`), the same rule gives the tiles that may differ from it; those that come out the same,
    but for their grain, are not kept. With `--watch` ([`watch.rs`](../src/watch.rs)), the headers of the
    region files are read every 2 seconds, and the map is updated once they stop changing. Open pages
    look at a small file that holds the map's version, and load again only the tiles in view whose
    layer was redrawn. Players online ([`live_players.rs`](../src/live_players.rs)) are asked to the server
    every second by a minimal RCON client. A small web server ([`serve.rs`](../src/serve.rs)) shows the maps:
    it only reads files, and browsers keep the tiles they have until a new version of the map.
12. **3D mesh** ([`viewer/mesh.rs`](../src/viewer/mesh.rs)): only faces touching air, water or a block
    with holes become triangles, darkened in the corners (ambient occlusion). Leaves keep their holes
    and the faces between them, as with the game's "fancy" graphics. Blocks that are not cubes take
    the faces of their model. Below the ground, only 24 blocks are kept so as not to mesh every cave;
    a column at the edge of the void (a floating island, the edge of the area) is meshed all the way
    down, leaving no hole.
13. **3D rendering** ([`viewer/gpu.rs`](../src/viewer/gpu.rs), [`viewer/shader.wgsl`](../src/viewer/shader.wgsl)):
    [wgpu](https://wgpu.rs) draws opaque blocks, then water with transparency, with a fog hiding the
    edges of the loaded area. The textures in use form a texture array, with their mipmaps
    ([`viewer/layers.rs`](../src/viewer/layers.rs)) so that far blocks do not flicker. Each
    corner also carries the light it gets from torches, lanterns and lava
    ([`block_light.rs`](../src/block_light.rs)), the mean of the cells touching it, as in the game: by
    night the shader adds it to the moonlight, so changing the hour rebuilds nothing.
14. **Sun and shadows** ([`viewer/daylight.rs`](../src/viewer/daylight.rs),
    [`viewer/shadows.rs`](../src/viewer/shadows.rs)): the hour gives the place of the sun and the moon, and
    the colours of the light and the sky. The world is drawn from the sun into four depth maps, the
    nearest to the camera being the sharpest; a point further from the sun than its map says is in the
    shade. The maps move in steps, so that they are only redrawn when the view has changed enough or
    the sun has moved, and chunks out of view are skipped.
