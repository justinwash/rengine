use rengine::{Engine3D, InputState};
use winit::keyboard::KeyCode;

use crate::state::FpsInput;
use crate::MOUSE_SENSITIVITY;

pub struct LocalInput {
    pub yaw: f32,
    pub pitch: f32,
    held: u8,
    latched: u8,
}

impl LocalInput {
    pub fn new(yaw: f32, pitch: f32) -> Self {
        Self {
            yaw,
            pitch,
            held: 0,
            latched: 0,
        }
    }

    pub fn sample(&mut self, engine: &Engine3D) {
        self.sample_state(engine.input());
    }

    fn sample_state(&mut self, input: &InputState) {
        let max_pitch = 89.0_f32.to_radians();
        let (dx, dy) = input.mouse_delta();
        self.yaw = (self.yaw + dx as f32 * MOUSE_SENSITIVITY).rem_euclid(std::f32::consts::TAU);
        self.pitch = (self.pitch - dy as f32 * MOUSE_SENSITIVITY).clamp(-max_pitch, max_pitch);

        self.held = 0;
        for (key, flag) in [
            (KeyCode::KeyW, FpsInput::FORWARD),
            (KeyCode::KeyS, FpsInput::BACK),
            (KeyCode::KeyA, FpsInput::LEFT),
            (KeyCode::KeyD, FpsInput::RIGHT),
        ] {
            if input.is_key_down(key) {
                self.held |= flag;
            }
        }
        if input.is_mouse_down(0) {
            self.held |= FpsInput::SHOOT;
        }
        if input.is_mouse_pressed(0) {
            self.latched |= FpsInput::SHOOT;
        }
        if input.is_key_pressed(KeyCode::Space) {
            self.latched |= FpsInput::JUMP;
        }
    }

    pub fn for_tick(&self) -> FpsInput {
        let (yaw, pitch) = FpsInput::encode_view(self.yaw, self.pitch);
        FpsInput {
            flags: self.held | self.latched,
            yaw,
            pitch,
            ..Default::default()
        }
    }

    pub fn tick_sent(&mut self) {
        self.latched = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame_with(motion: f64, jump: bool) -> InputState {
        let mut input = InputState::new();
        input.inject_mouse_motion(motion, 0.0);
        if jump {
            input.inject_key_press(KeyCode::Space);
        }
        input
    }

    #[test]
    fn frames_between_ticks_keep_their_input() {
        let mut local = LocalInput::new(1.0, 0.0);
        local.sample_state(&frame_with(10.0, true));
        local.sample_state(&frame_with(15.0, false));
        local.sample_state(&frame_with(5.0, false));

        let sent = local.for_tick();
        let expected = 1.0 + 30.0 * MOUSE_SENSITIVITY;
        assert!((sent.view_yaw() - expected).abs() < 1e-3);
        assert!(sent.jump());

        local.tick_sent();
        let next = local.for_tick();
        assert_eq!(next.yaw, sent.yaw);
        assert!(!next.jump());
    }

    #[test]
    fn view_survives_encoding() {
        for (yaw, pitch) in [(0.0, 0.0), (3.1, 1.5), (6.283, -1.5), (-0.5, 0.2)] {
            let (y, p) = FpsInput::encode_view(yaw, pitch);
            let sent = FpsInput {
                yaw: y,
                pitch: p,
                ..Default::default()
            };
            let turn = (sent.view_yaw() - yaw).rem_euclid(std::f32::consts::TAU);
            assert!(turn.min(std::f32::consts::TAU - turn) < 1e-3);
            assert!((sent.view_pitch() - pitch).abs() < 1e-3);
        }
    }
}
