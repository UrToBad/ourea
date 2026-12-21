//! The textures sent to the GPU: only those the meshes use, as layers of one texture array,
//! each with its smaller versions (mipmaps) so that distant blocks do not shimmer.

use std::collections::HashMap;

use super::mesh::ChunkMesh;
use crate::textures::{TILE, TILE_BYTES, Textures, WHITE_TEXTURE};

/// 16, 8, 4, 2 and 1 pixels.
pub const MIP_LEVELS: u32 = TILE.trailing_zeros() + 1;

/// Renumbers the vertices' texture ids into layers, layer 0 being plain white, and returns
/// each layer's pixels.
pub fn gather(meshes: &mut [ChunkMesh], textures: Option<&Textures>) -> Vec<Vec<u8>> {
    let mut layer_of = HashMap::from([(WHITE_TEXTURE, 0u32)]);
    let mut layers = vec![vec![255u8; TILE_BYTES]];
    for mesh in meshes.iter_mut() {
        for vertex in mesh.opaque.vertices.iter_mut().chain(mesh.water.vertices.iter_mut()) {
            let texture = vertex.layer;
            vertex.layer = *layer_of.entry(texture).or_insert_with(|| {
                let pixels = textures.map_or_else(|| vec![255; TILE_BYTES], |t| t.texture(texture).rgba.clone());
                layers.push(pixels);
                layers.len() as u32 - 1
            });
        }
    }
    layers
}

/// The layer followed by its mipmaps, smallest last.
pub fn with_mipmaps(rgba: &[u8]) -> Vec<u8> {
    let coverage = coverage(rgba, 1.0);
    let mut all = rgba.to_vec();
    let mut level = rgba.to_vec();
    let mut size = TILE;
    while size > 1 {
        size /= 2;
        level = halve(&level, size * 2);
        keep_coverage(&mut level, coverage);
        all.extend_from_slice(&level);
    }
    all
}

/// Each pixel is the mean of four, see-through pixels left out of the colour.
fn halve(rgba: &[u8], size: usize) -> Vec<u8> {
    let half = size / 2;
    let mut out = Vec::with_capacity(half * half * 4);
    for y in 0..half {
        for x in 0..half {
            let pixels = [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(dx, dy)| &rgba[((2 * y + dy) * size + 2 * x + dx) * 4..][..4]);
            let alpha_sum: u32 = pixels.iter().map(|p| p[3] as u32).sum();
            for c in 0..3 {
                let color = match alpha_sum {
                    0 => pixels.iter().map(|p| p[c] as u32).sum::<u32>() / 4,
                    _ => pixels.iter().map(|p| p[c] as u32 * p[3] as u32).sum::<u32>() / alpha_sum,
                };
                out.push(color as u8);
            }
            out.push((alpha_sum / 4) as u8);
        }
    }
    out
}

/// Share of the pixels the shader keeps (alpha at least one half) once alpha is scaled.
fn coverage(rgba: &[u8], alpha_scale: f32) -> f32 {
    let kept = rgba.chunks(4).filter(|p| p[3] as f32 * alpha_scale >= 127.5).count();
    kept as f32 / (rgba.len() / 4) as f32
}

/// Averaging alpha thins out leaves and grass in the distance: alpha is scaled up until the
/// same share of pixels is kept as in the full-size texture.
fn keep_coverage(rgba: &mut [u8], wanted: f32) {
    if coverage(rgba, 1.0) >= wanted {
        return;
    }
    let (mut low, mut high) = (1.0f32, 8.0f32);
    for _ in 0..12 {
        let middle = (low + high) / 2.0;
        if coverage(rgba, middle) < wanted { low = middle } else { high = middle }
    }
    for pixel in rgba.chunks_mut(4) {
        pixel[3] = (pixel[3] as f32 * high).min(255.0) as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mipmaps_go_down_to_one_pixel() {
        let all = with_mipmaps(&[200; TILE_BYTES]);
        let pixels: usize = (0..MIP_LEVELS).map(|level| (TILE >> level).pow(2)).sum();
        assert_eq!(all.len(), pixels * 4);
        assert_eq!(&all[all.len() - 4..], &[200; 4]);
    }

    #[test]
    fn see_through_pixels_do_not_darken_mipmaps() {
        // One opaque white pixel and three transparent black ones.
        let rgba = [255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(&halve(&rgba, 2)[..3], &[255, 255, 255]);
    }
}
