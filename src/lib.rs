//! Reads Minecraft Java Edition worlds and renders them.
//!
//! - reading: [`region`] → [`nbt`] → [`chunk`], with [`legacy`] for pre-1.13 ids and
//!   [`decor`] for the signs, banners, pots, armour stands, displays and paintings the game draws with code;
//! - colours: [`palette`], [`biome`] tints, and the game's own textures with [`textures`] (read from its jar
//!   with [`zip`] and [`json`]);
//! - images: [`render`] (top-down), [`volume`] and [`iso`] (isometric), [`tiles`] (a zoomable map, kept up to date by
//!   [`watch`], with the [`live_players`], and shown by [`serve`]), [`turntable`];
//! - places to show on the map (spawn, players, beds): [`markers`];
//! - schematics (Litematica, WorldEdit, structure blocks): [`schematic`], cut into chunks, or added to a world with
//!   [`buildings`];
//! - 3D viewer: [`viewer`], behind the `viewer` feature (on by default).

mod armor_stand;
pub mod biome;
mod block_light;
pub mod buildings;
pub mod chunk;
pub mod cuboid;
pub mod decor;
pub mod entity_model;
mod fast_math;
pub mod gif;
pub mod iso;
mod jpeg;
pub mod json;
pub mod leftovers;
pub mod legacy;
pub mod live_players;
pub mod markers;
pub mod nbt;
pub mod occupancy;
pub mod palette;
mod png_writer;
pub mod region;
pub mod render;
pub mod schematic;
pub mod serve;
pub mod sign_text;
mod snbt;
pub mod textures;
pub mod tiles;
mod transform;
pub mod turntable;
pub mod volume;
pub mod watch;
pub mod world;
pub mod zip;

#[cfg(feature = "viewer")]
pub mod viewer;
