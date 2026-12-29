use std::path::PathBuf;
use std::process::Command;

fn capture(name: &str, extra: &[&str]) -> image::RgbaImage {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let status = Command::new(env!("CARGO_BIN_EXE_rengine-fps"))
        .args(["--headless", "--capture"])
        .arg(&path)
        .args(extra)
        .status()
        .expect("failed to run rengine-fps");
    assert!(status.success());
    image::open(&path).expect("capture missing").to_rgba8()
}

#[test]
fn drawing_a_viewmodel_leaves_the_world_alone() {
    let with_gun = capture("with_gun.png", &[]);
    let without_gun = capture("without_gun.png", &["--no-viewmodel"]);
    assert_eq!(with_gun.dimensions(), without_gun.dimensions());

    let gun_starts_at = with_gun.width() * 11 / 20;
    let (mut left, mut right) = (0, 0);
    for (x, y, pixel) in with_gun.enumerate_pixels() {
        if pixel != without_gun.get_pixel(x, y) {
            if x < gun_starts_at {
                left += 1;
            } else {
                right += 1;
            }
        }
    }
    assert_eq!(left, 0, "the viewmodel changed world pixels");
    assert!(right > 0, "the viewmodel was not drawn");
}
