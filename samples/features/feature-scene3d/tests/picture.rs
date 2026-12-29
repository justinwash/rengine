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
    let lantern = picture
        .enumerate_pixels()
        .max_by_key(|(_, _, p)| p.0[0] as u32 + p.0[1] as u32 + p.0[2] as u32)
        .map(|(x, _, _)| x as f32 / picture.width() as f32);
    assert!(
        lantern.is_some_and(|x| (0.3..0.7).contains(&x)),
        "the lantern should be the brightest thing: {lantern:?}"
    );
    let darkest_grass = picture
        .enumerate_pixels()
        .filter(|(_, y, p)| *y > picture.height() / 2 && p.0[1] > p.0[0] && p.0[0] > p.0[2])
        .map(|(_, _, p)| p.0[1])
        .min();
    assert!(
        darkest_grass.is_some_and(|green| green < ground[1] / 4 * 3),
        "the gate should throw a shadow on the grass: {darkest_grass:?} {ground:?}"
    );
}
