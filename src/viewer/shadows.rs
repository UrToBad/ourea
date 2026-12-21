//! Where shadow maps are drawn from: pictures of the world as the sun sees it, which tell what it
//! reaches. Several of them follow each other from the camera, the near ones the sharpest.

use glam::{Mat4, Vec3, Vec4};

use super::camera::Camera;

pub const CASCADES: usize = 4;
pub const MAP_SIZE: u32 = 2048;

/// Maps only move by this share of their size. Their pixels then never slide over the blocks,
/// and a map can serve for many frames.
const STEPS_PER_MAP: f32 = 16.0;
/// Room left around what a map must cover: more than one step.
const MARGIN: f32 = 1.125;

/// A box around some blocks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    pub min: Vec3,
    pub max: Vec3,
}

impl Bounds {
    pub const EMPTY: Bounds = Bounds { min: Vec3::INFINITY, max: Vec3::NEG_INFINITY };

    pub fn around(points: impl Iterator<Item = Vec3>) -> Bounds {
        points.fold(Bounds::EMPTY, |bounds, point| Bounds { min: bounds.min.min(point), max: bounds.max.max(point) })
    }

    pub fn union(self, other: Bounds) -> Bounds {
        Bounds { min: self.min.min(other.min), max: self.max.max(other.max) }
    }

    fn corners(self) -> [Vec3; 8] {
        std::array::from_fn(|i| {
            let side = |axis: usize| if i >> axis & 1 == 1 { self.max[axis] } else { self.min[axis] };
            Vec3::new(side(0), side(1), side(2))
        })
    }

    /// May be `true` for a few boxes out of view, close to its corners.
    pub fn in_view(self, view_projection: &Mat4) -> bool {
        let corners = self.corners().map(|corner| *view_projection * corner.extend(1.0));
        let outside: [fn(&Vec4) -> bool; 6] =
            [|p| p.x < -p.w, |p| p.x > p.w, |p| p.y < -p.w, |p| p.y > p.w, |p| p.z < 0.0, |p| p.z > p.w];
        !outside.iter().any(|is_outside| corners.iter().all(is_outside))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cascade {
    pub view_projection: Mat4,
    /// Size of one of its pixels, in blocks.
    pub texel: f32,
    /// Blocks from its nearest depth to its farthest.
    pub depth: f32,
}

/// The maps for what `camera` sees of `world`, up to `far` blocks away, nearest first.
pub fn cascades(camera: &Camera, aspect: f32, far: f32, world: Bounds, towards_light: Vec3) -> [Cascade; CASCADES] {
    // From high above, nothing is close: the maps start where the world does.
    let nearest = camera.position.distance(camera.position.clamp(world.min, world.max)).max(6.0);
    let farthest = world.corners().map(|corner| corner.distance(camera.position)).into_iter().fold(0.0, f32::max).min(far);
    // In rough steps, so that moving a little changes nothing.
    let nearest = (nearest.log2() * 2.0).floor() / 2.0;
    let farthest = ((farthest.log2() * 2.0).ceil() / 2.0).max(nearest + 1.0);
    let split = |index: usize| (nearest + (farthest - nearest) * index as f32 / CASCADES as f32).exp2();

    let world_center = (world.min + world.max) / 2.0;
    let world_radius = world.min.distance(world.max) / 2.0;
    let spread = camera.corner_spread(aspect);
    let to_light_space = Mat4::look_to_rh(Vec3::ZERO, -towards_light, Vec3::Y);
    let depths = world.corners().map(|corner| to_light_space.transform_point3(corner).z);
    let (deepest, shallowest) = depths.iter().fold((f32::MAX, f32::MIN), |(a, b), &z| (a.min(z), b.max(z)));

    std::array::from_fn(|index| {
        let start = if index == 0 { 0.0 } else { split(index) };
        let (center, radius) = view_sphere(camera, spread, start, split(index + 1));
        let (center, radius) = if radius < world_radius { (center, radius) } else { (world_center, world_radius) };

        let size = radius * 2.0 * MARGIN;
        let step = size / STEPS_PER_MAP;
        let center = (to_light_space.transform_point3(center) / step).round() * step;
        let half = size / 2.0;
        let projection = Mat4::orthographic_rh(
            center.x - half,
            center.x + half,
            center.y - half,
            center.y + half,
            -shallowest - 1.0,
            -deepest + 1.0,
        );
        Cascade {
            view_projection: projection * to_light_space,
            texel: size / MAP_SIZE as f32,
            depth: shallowest - deepest + 2.0,
        }
    })
}

/// The smallest sphere holding what `camera` sees between two distances. Its size does not
/// depend on where the camera looks.
fn view_sphere(camera: &Camera, spread: f32, start: f32, end: f32) -> (Vec3, f32) {
    let middle = ((start + end) / 2.0 * (1.0 + spread * spread)).min(end);
    let radius = Vec3::new(end * spread, end - middle, 0.0).length();
    (camera.position + camera.forward() * middle, radius)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORLD: Bounds = Bounds { min: Vec3::new(-300.0, 0.0, -300.0), max: Vec3::new(300.0, 120.0, 300.0) };
    const LIGHT: Vec3 = Vec3::new(0.48, 0.64, 0.6);

    fn camera() -> Camera {
        Camera::looking_at(Vec3::new(10.0, 70.0, 20.0), Vec3::new(60.0, 60.0, -30.0))
    }

    fn is_inside(cascade: &Cascade, point: Vec3) -> bool {
        let p = cascade.view_projection.project_point3(point);
        p.x.abs() <= 1.0 && p.y.abs() <= 1.0 && (0.0..=1.0).contains(&p.z)
    }

    #[test]
    fn everything_in_view_is_in_a_map() {
        let camera = camera();
        let maps = cascades(&camera, 1.6, 600.0, WORLD, LIGHT);
        assert!(maps.windows(2).all(|pair| pair[0].texel <= pair[1].texel));
        let (forward, right) = camera.horizontal_axes();
        for distance in [1.0, 5.0, 20.0, 80.0, 250.0] {
            for side in [-1.0, 0.0, 1.0] {
                let point = camera.position + forward * distance + right * distance * side;
                if point.clamp(WORLD.min, WORLD.max) == point {
                    assert!(maps.iter().any(|map| is_inside(map, point)), "{point}");
                }
            }
        }
        // Sharp next to the camera.
        assert!(is_inside(&maps[0], camera.position + camera.forward()) && maps[0].texel < 0.05);
    }

    #[test]
    fn small_moves_keep_the_maps() {
        let mut camera = camera();
        let maps = cascades(&camera, 1.6, 600.0, WORLD, LIGHT);
        let mut changes = 0;
        for _ in 0..100 {
            camera.position += Vec3::new(0.01, 0.0, 0.01);
            changes += (cascades(&camera, 1.6, 600.0, WORLD, LIGHT)[0] != maps[0]) as u32;
        }
        assert!(changes < 100);
        assert_eq!(cascades(&camera, 1.6, 600.0, WORLD, LIGHT)[3], maps[3]);
    }

    #[test]
    fn boxes_behind_the_camera_are_out_of_view() {
        let camera = Camera::looking_at(Vec3::ZERO, Vec3::X);
        let view = camera.view_projection(1.0, 100.0);
        let chunk_at = |x: f32| Bounds { min: Vec3::new(x, -8.0, -8.0), max: Vec3::new(x + 16.0, 8.0, 8.0) };
        assert!(chunk_at(20.0).in_view(&view) && chunk_at(-8.0).in_view(&view));
        assert!(!chunk_at(-40.0).in_view(&view) && !chunk_at(120.0).in_view(&view));
    }
}
