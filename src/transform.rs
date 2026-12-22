//! Moves, turns and scales faces, as the game's code does for what it draws without block models.
//!
//! Like the game's pose stack, each step is made in the space left by those before: the last one
//! written is the first applied to the faces.

use crate::nbt::Tag;
use crate::textures::Quad;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transform {
    /// Where the x, y and z axes go.
    axes: [[f32; 3]; 3],
    origin: [f32; 3],
}

impl Transform {
    pub const NONE: Transform = Transform { axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], origin: [0.0; 3] };

    pub fn direction(&self, v: [f32; 3]) -> [f32; 3] {
        std::array::from_fn(|k| (0..3).map(|axis| self.axes[axis][k] * v[axis]).sum())
    }

    pub fn point(&self, p: [f32; 3]) -> [f32; 3] {
        let moved = self.direction(p);
        std::array::from_fn(|k| self.origin[k] + moved[k])
    }

    fn after(self, first: Transform) -> Transform {
        Transform { axes: first.axes.map(|axis| self.direction(axis)), origin: self.point(first.origin) }
    }

    pub fn moved(self, by: [f32; 3]) -> Transform {
        Transform { origin: self.point(by), ..self }
    }

    pub fn scaled(self, by: [f32; 3]) -> Transform {
        Transform { axes: std::array::from_fn(|k| self.axes[k].map(|c| c * by[k])), ..self }
    }

    /// Around the x (0), y (1) or z (2) axis.
    pub fn turned(self, axis: usize, degrees: f32) -> Transform {
        let (sin, cos) = degrees.to_radians().sin_cos();
        let axes = match axis {
            0 => [[1.0, 0.0, 0.0], [0.0, cos, sin], [0.0, -sin, cos]],
            1 => [[cos, 0.0, -sin], [0.0, 1.0, 0.0], [sin, 0.0, cos]],
            _ => [[cos, sin, 0.0], [-sin, cos, 0.0], [0.0, 0.0, 1.0]],
        };
        self.after(Transform { axes, origin: [0.0; 3] })
    }

    /// To the space of a part of a model: from its `pivot`, in pixels, turned by `degrees` around
    /// each axis.
    pub fn joint(self, pivot: [f32; 3], degrees: [f32; 3]) -> Transform {
        self.moved(pivot.map(|c| c / 16.0)).turned(2, degrees[2]).turned(1, degrees[1]).turned(0, degrees[0])
    }

    /// By a quaternion `[x, y, z, w]`.
    fn rotated(self, quaternion: [f32; 4]) -> Transform {
        let length = quaternion.iter().map(|c| c * c).sum::<f32>().sqrt();
        if length < 1e-6 {
            return self;
        }
        let [x, y, z, w] = quaternion.map(|c| c / length);
        let axes = [
            [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y + z * w), 2.0 * (x * z - y * w)],
            [2.0 * (x * y - z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z + x * w)],
            [2.0 * (x * z + y * w), 2.0 * (y * z - x * w), 1.0 - 2.0 * (x * x + y * y)],
        ];
        self.after(Transform { axes, origin: [0.0; 3] })
    }

    /// The `transformation` of a display entity: a matrix of 16 numbers, row by row, or a
    /// translation, a rotation, a scale and another rotation.
    pub fn of_display(self, tag: &Tag) -> Transform {
        let numbers = |tag: Option<&Tag>| -> Vec<f32> {
            tag.and_then(Tag::as_list).unwrap_or_default().iter().filter_map(Tag::as_f64).map(|n| n as f32).collect()
        };
        if let Ok(m) = <[f32; 16]>::try_from(numbers(Some(tag))) {
            let axes = std::array::from_fn(|column| std::array::from_fn(|row| m[row * 4 + column]));
            return self.after(Transform { axes, origin: [m[3], m[7], m[11]] });
        }
        let vector = |key: &str, missing: [f32; 3]| <[f32; 3]>::try_from(numbers(tag.get(key))).unwrap_or(missing);
        let rotation = |key: &str| -> [f32; 4] {
            let Some(rotation) = tag.get(key) else { return [0.0, 0.0, 0.0, 1.0] };
            // Also written as an angle, in radians, around an axis.
            let around = <[f32; 3]>::try_from(numbers(rotation.get("axis"))).ok();
            if let (Some(axis), Some(angle)) = (around, rotation.get("angle").and_then(Tag::as_f64)) {
                let length = axis.iter().map(|c| c * c).sum::<f32>().sqrt().max(1e-6);
                let (sin, cos) = (angle as f32 / 2.0).sin_cos();
                let [x, y, z] = axis.map(|c| c / length * sin);
                return [x, y, z, cos];
            }
            <[f32; 4]>::try_from(numbers(Some(rotation))).unwrap_or([0.0, 0.0, 0.0, 1.0])
        };
        self.moved(vector("translation", [0.0; 3]))
            .rotated(rotation("left_rotation"))
            .scaled(vector("scale", [1.0; 3]))
            .rotated(rotation("right_rotation"))
    }

    /// `None` when nothing is left of the face.
    pub fn place(&self, quad: &Quad) -> Option<Quad> {
        let (u, v) = (self.direction(quad.u), self.direction(quad.v));
        let across = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
        let length = across.iter().map(|c| c * c).sum::<f32>().sqrt();
        if length < 1e-9 {
            return None;
        }
        // On the side the face was seen from, which mirrors swap.
        let outwards = self.direction(quad.normal);
        let side = if (0..3).map(|k| across[k] * outwards[k]).sum::<f32>() < 0.0 { -length } else { length };
        Some(Quad { corner: self.point(quad.corner), u, v, normal: across.map(|c| c / side), cullface: None, ..*quad })
    }

    pub fn place_all(&self, quads: &[Quad]) -> Vec<Quad> {
        quads.iter().filter_map(|quad| self.place(quad)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snbt;

    fn close(a: [f32; 3], b: [f32; 3]) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() < 1e-5)
    }

    #[test]
    fn the_last_step_comes_first() {
        let both = Transform::NONE.moved([1.0, 0.0, 0.0]).turned(1, 90.0).scaled([2.0, 1.0, 1.0]);
        assert!(close(both.point([1.0, 0.0, 0.0]), [1.0, 0.0, -2.0]));
        assert!(close(Transform::NONE.turned(0, 90.0).point([0.0, 1.0, 0.0]), [0.0, 0.0, 1.0]));
        assert!(close(Transform::NONE.turned(2, 90.0).point([1.0, 0.0, 0.0]), [0.0, 1.0, 0.0]));
    }

    #[test]
    fn displays_are_given_in_two_ways() {
        let half = std::f32::consts::FRAC_1_SQRT_2;
        let parts = format!(
            "{{translation:[1f,2f,3f],left_rotation:[0f,{half}f,0f,{half}f],scale:[2f,1f,1f],right_rotation:[0f,0f,0f,1f]}}"
        );
        let parts = Transform::NONE.of_display(&snbt::parse(&parts).unwrap());
        let angle = "{translation:[1f,2f,3f],left_rotation:{angle:1.5707964f,axis:[0f,1f,0f]},scale:[2f,1f,1f]}";
        let angle = Transform::NONE.of_display(&snbt::parse(angle).unwrap());
        let matrix = "[0f,0f,1f,1f, 0f,1f,0f,2f, -2f,0f,0f,3f, 0f,0f,0f,1f]";
        let matrix = Transform::NONE.of_display(&snbt::parse(matrix).unwrap());
        for (x, expected) in [([1.0, 0.0, 0.0], [1.0, 2.0, 1.0]), ([0.0, 1.0, 1.0], [2.0, 3.0, 3.0])] {
            assert!(close(parts.point(x), expected) && close(matrix.point(x), expected) && close(angle.point(x), expected));
        }
    }
}
