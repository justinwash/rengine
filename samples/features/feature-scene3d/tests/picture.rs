use std::path::PathBuf;
use std::process::Command;

#[test]
fn the_scene_shows_up_the_right_way_round() {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("scene3d.png");
    let status = Command::new(env!("CARGO_BIN_EXE_rengine-feature-scene3d"))
        .arg("--capture")
        .arg(&path)
        .status()
        .expect("failed to run the sample");
    assert!(status.success());
    let picture = image::open(&path).expect("capture missing").to_rgba8();
    let at = |x: f32, y: f32| {
        let (w, h) = picture.dimensions();
        picture
            .get_pixel((w as f32 * x) as u32, (h as f32 * y) as u32)
            .0
    };
    let sky = at(0.5, 0.18);
    let ground = at(0.5, 0.8);
    assert!(sky[2] > sky[0], "sky should be on top: {sky:?}");
    assert!(ground[1] > ground[2], "grass should be below: {ground:?}");
}
