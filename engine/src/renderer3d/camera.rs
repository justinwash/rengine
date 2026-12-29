use glam::{Mat4, Quat, Vec2, Vec3};

#[derive(Debug, Clone)]
pub struct Camera3D {
    pub position: Vec3,

    pub yaw: f32,

    pub pitch: f32,

    /// Tilts the picture around its middle. Positive leans to the right.
    pub roll: f32,

    pub fov_y: f32,

    pub z_near: f32,

    pub z_far: f32,
}

impl Camera3D {
    pub fn new() -> Self {
        Self {
            position: Vec3::ZERO,
            yaw: 0.0,
            pitch: 0.0,
            roll: 0.0,
            fov_y: std::f32::consts::FRAC_PI_3,
            z_near: 0.1,
            z_far: 500.0,
        }
    }

    pub fn forward(&self) -> Vec3 {
        Vec3::new(
            self.yaw.sin() * self.pitch.cos(),
            self.pitch.sin(),
            -self.yaw.cos() * self.pitch.cos(),
        )
        .normalize()
    }

    pub fn right(&self) -> Vec3 {
        self.forward().cross(Vec3::Y).normalize()
    }

    pub fn view_matrix(&self) -> Mat4 {
        let forward = self.forward();
        let up = Quat::from_axis_angle(forward, self.roll) * Vec3::Y;
        Mat4::look_at_rh(self.position, self.position + forward, up)
    }

    pub fn projection_matrix(&self, aspect_ratio: f32) -> Mat4 {
        Mat4::perspective_rh(self.fov_y, aspect_ratio, self.z_near, self.z_far)
    }

    pub fn view_projection(&self, aspect_ratio: f32) -> Mat4 {
        self.projection_matrix(aspect_ratio) * self.view_matrix()
    }

    pub fn screen_ray(&self, ndc: Vec2, aspect_ratio: f32) -> Vec3 {
        let forward = self.forward();
        let right = self.right();
        let up = right.cross(forward);
        let half = (self.fov_y * 0.5).tan();
        (forward + right * ndc.x * half * aspect_ratio + up * ndc.y * half).normalize()
    }

    pub fn project(&self, point: Vec3, aspect_ratio: f32) -> Option<Vec2> {
        let clip = self.view_projection(aspect_ratio) * point.extend(1.0);
        (clip.w > self.z_near).then(|| Vec2::new(clip.x, clip.y) / clip.w)
    }

    pub fn mouse_look(&mut self, dx: f64, dy: f64, sensitivity: f32) {
        self.yaw += dx as f32 * sensitivity;
        self.pitch -= dy as f32 * sensitivity;

        let max_pitch = 89.0f32.to_radians();
        self.pitch = self.pitch.clamp(-max_pitch, max_pitch);
    }
}

impl Default for Camera3D {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_point_on_a_screen_ray_projects_back_to_where_it_came_from() {
        let mut camera = Camera3D::new();
        camera.position = Vec3::new(3.0, 2.0, -5.0);
        camera.yaw = 0.7;
        camera.pitch = -0.4;
        let at = Vec2::new(-0.6, 0.35);
        let point = camera.position + camera.screen_ray(at, 1.6) * 12.0;
        assert!(camera.project(point, 1.6).unwrap().abs_diff_eq(at, 1e-4));
        assert!(camera
            .project(camera.position - camera.forward(), 1.6)
            .is_none());
    }
}
