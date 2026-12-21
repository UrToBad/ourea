use glam::{Mat4, Vec2, Vec3};

const VERTICAL_FIELD: f32 = 70f32.to_radians();

/// Just short of straight up or down, where the view direction would flip.
const MAX_PITCH: f32 = 1.55;

pub struct Camera {
    pub position: Vec3,
    /// Radians; 0 looks towards +X (east), -π/2 towards -Z (north).
    pub yaw: f32,
    /// Radians; positive looks up.
    pub pitch: f32,
}

impl Camera {
    pub fn looking_at(position: Vec3, target: Vec3) -> Camera {
        let direction = target - position;
        let horizontal = Vec2::new(direction.x, direction.z).length();
        Camera {
            position,
            yaw: direction.z.atan2(direction.x),
            pitch: direction.y.atan2(horizontal).clamp(-MAX_PITCH, MAX_PITCH),
        }
    }

    pub fn forward(&self) -> Vec3 {
        Vec3::new(self.yaw.cos() * self.pitch.cos(), self.pitch.sin(), self.yaw.sin() * self.pitch.cos())
    }

    /// Forward and right directions, ignoring pitch.
    pub fn horizontal_axes(&self) -> (Vec3, Vec3) {
        let forward = Vec3::new(self.yaw.cos(), 0.0, self.yaw.sin());
        let right = Vec3::new(-self.yaw.sin(), 0.0, self.yaw.cos());
        (forward, right)
    }

    pub fn turn(&mut self, yaw_delta: f32, pitch_delta: f32) {
        self.yaw += yaw_delta;
        self.pitch = (self.pitch - pitch_delta).clamp(-MAX_PITCH, MAX_PITCH);
    }

    pub fn view_projection(&self, aspect: f32, far: f32) -> Mat4 {
        projection(aspect, far) * Mat4::look_to_rh(self.position, self.forward(), Vec3::Y)
    }

    /// From a point of the screen to the direction seen there.
    pub fn view_directions(&self, aspect: f32, far: f32) -> Mat4 {
        (projection(aspect, far) * Mat4::look_to_rh(Vec3::ZERO, self.forward(), Vec3::Y)).inverse()
    }

    /// How far the corners of the view are from its middle, one block ahead.
    pub fn corner_spread(&self, aspect: f32) -> f32 {
        (VERTICAL_FIELD / 2.0).tan() * Vec2::new(1.0, aspect).length()
    }
}

fn projection(aspect: f32, far: f32) -> Mat4 {
    Mat4::perspective_rh(VERTICAL_FIELD, aspect, 0.1, far)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yaw_of_minus_half_pi_faces_north() {
        let camera = Camera { position: Vec3::ZERO, yaw: -std::f32::consts::FRAC_PI_2, pitch: 0.0 };
        assert!(camera.forward().abs_diff_eq(Vec3::NEG_Z, 1e-6));
        let (forward, right) = camera.horizontal_axes();
        assert!(forward.abs_diff_eq(Vec3::NEG_Z, 1e-6));
        assert!(right.abs_diff_eq(Vec3::X, 1e-6));
    }

    #[test]
    fn the_middle_of_the_screen_looks_forward() {
        let camera = Camera::looking_at(Vec3::new(300.0, 80.0, -40.0), Vec3::new(0.0, 60.0, 10.0));
        let middle = camera.view_directions(1.6, 900.0) * glam::Vec4::W;
        assert!(middle.truncate().normalize().abs_diff_eq(camera.forward(), 1e-5));
    }

    #[test]
    fn looking_at_a_target_faces_it() {
        let camera = Camera::looking_at(Vec3::new(0.0, 10.0, 10.0), Vec3::ZERO);
        assert!(camera.forward().abs_diff_eq(Vec3::new(0.0, -1.0, -1.0).normalize(), 1e-6));
    }
}
