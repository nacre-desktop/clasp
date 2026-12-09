//! README renders (tools/capture.md): the lock and greeter drawn by their own views and compose
//! path, headless. Runs only with CLASP_CAPTURE_DIR set to a directory holding <photo>.jpg files;
//! PNGs go to its out/ subdirectory.
use crate::{appearance, view};
use bead_core::Value;
use bead_render::{Damage, RendererKind};
use std::{collections::BTreeMap, path::Path};

type Model = BTreeMap<String, Value>;
const TXT: fn(&str) -> Value = |s| Value::Text(s.into());

/// Lock: the keys lock.rs `paint` sends, for a state (bullets, sharp, wrong, awake). Demo clock.
fn lock_model(bullets: f64, wrong: bool, awake: bool, light: bool) -> Model {
    let faces = view::faces().0;
    BTreeMap::from([
        ("hour".into(), TXT("09")),
        ("minute".into(), TXT("41")),
        ("period".into(), TXT("AM")),
        ("date".into(), TXT("Wednesday 9 December")),
        ("bullets".into(), Value::Number(bullets)),
        ("prompt".into(), TXT("Password")),
        ("status".into(), TXT("")),
        ("light".into(), Value::Bool(light)),
        ("awake".into(), Value::Bool(awake)),
        ("wrong".into(), Value::Bool(wrong)),
        ("checking".into(), Value::Bool(false)),
        ("grow".into(), Value::Number(f64::from(awake as u8))),
        ("seed".into(), Value::Number(1.)),
        ("shake".into(), Value::Number(0.)),
        ("family".into(), TXT(&faces.0)),
        ("display".into(), TXT(&faces.1)),
        ("display_weight".into(), Value::Number(faces.2)),
        ("caps".into(), Value::Bool(false)),
        ("layout".into(), TXT("English (US)")),
        ("layout_count".into(), Value::Number(2.)),
        ("focus".into(), Value::Number(0.)),
        ("active".into(), Value::Bool(true)),
        ("can_restart".into(), Value::Bool(true)),
        ("can_power".into(), Value::Bool(true)),
    ])
}

/// Greeter: the keys greet.rs `paint` sends; the session list is its own 3-row window format.
fn greeter_model(username: &str, prompt: &str, bullets: f64, focus: f64, picker: bool) -> Model {
    BTreeMap::from([
        ("hour".into(), TXT("09")),
        ("minute".into(), TXT("41")),
        ("period".into(), TXT("AM")),
        ("date".into(), TXT("Wednesday · 09 Dec")),
        ("username".into(), TXT(username)),
        ("visible_text".into(), TXT("")),
        ("prompt".into(), TXT(prompt)),
        ("status".into(), TXT("")),
        ("focus".into(), Value::Number(focus)),
        ("active".into(), Value::Bool(true)),
        ("scale".into(), Value::Number(1.)),
        ("caps".into(), Value::Bool(false)),
        ("layout".into(), TXT("English (US)")),
        ("layout_count".into(), Value::Number(2.)),
        ("can_restart".into(), Value::Bool(true)),
        ("can_power".into(), Value::Bool(true)),
        ("picker".into(), Value::Bool(picker)),
        ("session_name".into(), TXT("Nacre (niri)")),
        ("session_list".into(), TXT("Hyprland\n→ Nacre (niri)\nniri")),
        ("bullets".into(), Value::Number(bullets)),
    ])
}

/// Xrgb8888 canvas bytes (B, G, R, X) as an RGB PNG.
fn save(canvas: &[u8], (w, h): (u32, u32), path: &Path) {
    let rgb: Vec<u8> = canvas.chunks(4).flat_map(|p| [p[2], p[1], p[0]]).collect();
    image::RgbImage::from_raw(w, h, rgb)
        .unwrap()
        .save(path)
        .unwrap();
}

#[test]
#[ignore = "README renders; set CLASP_CAPTURE_DIR"]
fn readme_renders() {
    let Some(dir) = std::env::var_os("CLASP_CAPTURE_DIR").map(std::path::PathBuf::from) else {
        return;
    };
    let out = dir.join("out");
    std::fs::create_dir_all(&out).unwrap();
    let tools = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/capture/palettes");
    let mut renderer = bead_render::renderer(RendererKind::Cpu).unwrap();
    // (name, photo, greeter, model, backdrop sharpness): lock at 2560x1440 @ 2 (1280x720
    // logical), greeter at 1280x720 @ 1 as greet.rs draws (scale 1 into the configured size).
    let lock = |b, wrong, awake| lock_model(b, wrong, awake, false);
    let states: Vec<(&str, &str, bool, Model, f32)> = vec![
        ("lock-rest", "jellyfish", false, lock(0., false, false), 0.),
        ("lock-typing", "jellyfish", false, lock(7., false, true), 1.),
        ("lock-wrong", "jellyfish", false, lock(7., true, true), 1.),
        (
            "lock-light",
            "coast",
            false,
            lock_model(0., false, false, true),
            0.,
        ),
        (
            "greeter-username",
            "aurora",
            true,
            greeter_model("alex", "Username", 0., 4., false),
            0.,
        ),
        (
            "greeter-password",
            "aurora",
            true,
            greeter_model("alex", "Password", 8., 0., false),
            0.,
        ),
        (
            "greeter-sessions",
            "aurora",
            true,
            greeter_model("alex", "Password", 0., 5., true),
            0.,
        ),
    ];
    let package = |greeter| view::package(&crate::ui_root(), greeter).unwrap();
    for (name, photo, greeter, model, sharp) in states {
        let jpg = dir.join(format!("{photo}.jpg"));
        let palette_path = tools.join(format!("{photo}.json"));
        let (palette, light) = appearance::theme(Some(palette_path.as_path()));
        let json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&palette_path).unwrap()).unwrap();
        assert_eq!(
            light,
            json["mode"] == "light",
            "{name}: palette not accepted"
        );
        let wallpaper = appearance::load(Some(jpg), || {})
            .recv()
            .unwrap()
            .expect("wallpaper");
        let background = palette.get("background").unwrap();
        let (width, height) = if greeter { (1280, 720) } else { (2560, 1440) };
        let mut canvas = vec![0u8; width as usize * height as usize * 4];
        if greeter {
            let mut v = view::View::greeter(package(true), palette).unwrap();
            let scene = v.render(width, height, model).unwrap();
            let pixels = view::rasterize(&mut *renderer, &scene, width, height, 1.).unwrap();
            let backdrop = appearance::Backdrop::new(&wallpaper, width, height);
            view::compose(
                &mut canvas,
                width,
                Damage::full(width, height),
                background,
                Some((&backdrop, 0., 1.)),
                Some(&pixels),
            );
        } else {
            let files = view::faces().1;
            let mut v = view::View::lock(package(false), palette, files).unwrap();
            let scene = v.render(width / 2, height / 2, model).unwrap();
            let mut overlay = view::Overlay::default();
            overlay
                .update(
                    &mut *renderer,
                    &scene,
                    (width, height, 2.),
                    Some((sharp, 1.)),
                )
                .unwrap();
            let backdrop = appearance::backdrop(&wallpaper, (width, height), light, || {})
                .recv()
                .unwrap();
            view::compose(
                &mut canvas,
                width,
                Damage::full(width, height),
                background,
                Some((&backdrop, sharp, 1.)),
                Some(&overlay.pixels),
            );
        }
        save(&canvas, (width, height), &out.join(format!("{name}.png")));
    }
}
