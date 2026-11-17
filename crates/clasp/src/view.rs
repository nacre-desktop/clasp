//! Minimal Bead/Luau lock view. Authentication bytes never enter this module.

use crate::appearance::Backdrop;
use bead_core::Value;
use bead_render::{Damage, Palette, PixelFormat, Rect, Renderer, Scene, ShmTarget};
use bead_ui::{Session, UiPackage};
use std::{collections::BTreeMap, error::Error, path::Path, sync::Arc};

const INPUTS: &[(&str, ModelType)] = &[
    ("hour", ModelType::Text),
    ("minute", ModelType::Text),
    ("period", ModelType::Text),
    ("date", ModelType::Text),
    ("bullets", ModelType::Number),
    ("prompt", ModelType::Text),
    ("status", ModelType::Text),
    ("caps", ModelType::Bool),
    ("layout", ModelType::Text),
    ("layout_count", ModelType::Number),
    ("focus", ModelType::Number),
    ("active", ModelType::Bool),
    ("scale", ModelType::Number),
    ("can_restart", ModelType::Bool),
    ("can_power", ModelType::Bool),
    ("greeter", ModelType::Bool),
    ("username", ModelType::Text),
    ("visible_text", ModelType::Text),
    ("session_name", ModelType::Text),
    ("session_list", ModelType::Text),
    ("picker", ModelType::Bool),
];

#[derive(Clone, Copy)]
enum ModelType {
    Text,
    Number,
    Bool,
}

/// One reload-free Luau session. Calls commit each accepted scene before the
/// next model update so no authentication state can be staged across frames.
pub struct View {
    session: Session,
    scene: Scene,
    viewport: (u32, u32),
    greeter: bool,
}

/// Reads the lock or greeter UI once; every view is built from this snapshot, so files an
/// upgrade replaces afterwards never reach a running process.
pub fn package(root: &Path, greeter: bool) -> Result<Arc<UiPackage>, Box<dyn Error>> {
    let (entry, palette) = if greeter {
        ("greeter.luau", "../assets/palette-neutral.json")
    } else {
        ("main.luau", "../assets/palette.json")
    };
    Ok(UiPackage::load(root, Path::new(entry), Path::new(palette))?)
}

impl View {
    pub fn new(package: Arc<UiPackage>, palette: Palette) -> Result<Self, Box<dyn Error>> {
        Self::create(package, palette, default_model(), false)
    }

    pub fn greeter(package: Arc<UiPackage>, palette: Palette) -> Result<Self, Box<dyn Error>> {
        let mut model = default_model();
        model.insert("greeter".into(), Value::Bool(true));
        model.insert("username".into(), Value::Text(String::new()));
        model.insert("visible_text".into(), Value::Text(String::new()));
        model.insert("session_name".into(), Value::Text("Wayland session".into()));
        model.insert("session_list".into(), Value::Text(String::new()));
        model.insert("picker".into(), Value::Bool(false));
        model.insert("focus".into(), Value::Number(4.));
        Self::create(package, palette, model, true)
    }

    fn create(
        package: Arc<UiPackage>,
        palette: Palette,
        model: BTreeMap<String, Value>,
        greeter: bool,
    ) -> Result<Self, Box<dyn Error>> {
        bead_ui::plugins::configure(
            package.root(),
            bead_ui::plugins::Config {
                system: Vec::new(),
                user: None,
                state: None,
            },
        );
        let size = (1200, 800);
        let mut session = Session::from_package(package, blank(size.0, size.1))?;
        session.restore_on_start(model);
        session.set_accessibility_label(if greeter { "Login" } else { "Screen locked" });
        session.set_viewport(size.0, size.1);
        let mut scene = session.reload()?;
        session.check_sources()?;
        session.commit(scene.clone());
        // Both views resolve palette roles from the runtime appearance snapshot.
        // The bundled file provides the shared default role set; applying the
        // supplied palette here keeps the lock and greeter on the same path.
        if let Some(updated) = session.set_runtime_palette(palette)? {
            session.check_sources()?;
            session.commit(updated.clone());
            scene = updated;
        }
        Ok(Self {
            session,
            scene,
            viewport: size,
            greeter,
        })
    }

    pub fn render(
        &mut self,
        width: u32,
        height: u32,
        model: BTreeMap<String, Value>,
    ) -> Result<Scene, Box<dyn Error>> {
        if width == 0 || height == 0 || width > 16384 || height > 16384 {
            return Err("invalid auth-view dimensions".into());
        }
        let model = checked_model(model, self.greeter)?;
        if self.viewport != (width, height) && self.session.set_viewport(width, height) {
            if let Some(scene) = self.session.relayout()? {
                self.session.check_sources()?;
                self.session.commit(scene.clone());
                self.scene = scene;
            }
            self.viewport = (width, height);
        }
        if let Some(scene) = self.session.update_model(model)? {
            self.session.check_sources()?;
            self.session.commit(scene.clone());
            self.scene = scene;
        }
        Ok(self.scene.clone())
    }

    pub fn state_summary(&self) -> String {
        self.session.state_summary()
    }

    /// Bead's tree for the committed scene; a11y.rs patches it before publishing.
    pub fn accessibility_tree(&self) -> accesskit::TreeUpdate {
        self.session.accessibility_tree()
    }
    pub fn nodes(&self) -> &[bead_ui::Node] {
        self.session.view_nodes()
    }
}

pub fn blank(width: u32, height: u32) -> Scene {
    Scene {
        opacity: 1.,
        motion: None,
        resource_revision: 0,
        asset_data: Default::default(),
        clips: Default::default(),
        layers: Vec::new(),
        prepared: Default::default(),
        font_files: Vec::new(),
        input_islands: None,
        key_repeat: None,
        width: width as f32,
        slide: None,
        primitives: Vec::new(),
        offset: (0., 0.),
        bounds: Rect::new(0., 0., width as f32, height as f32),
    }
}

/// CPU-renders `scene` into premultiplied RGBA pixels.
pub fn rasterize(
    renderer: &mut dyn Renderer,
    scene: &Scene,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, Box<dyn Error>> {
    renderer.prepare(scene, 1.)?;
    let mut pixels = vec![0; width as usize * height as usize * 4];
    renderer.render(
        scene,
        ShmTarget {
            bytes: &mut pixels,
            width,
            height,
            scale: 1.,
            format: PixelFormat::Rgba,
        },
        Damage::full(width, height),
    )?;
    Ok(pixels)
}

/// Fills an Xrgb8888 `canvas`: background, then the backdrop at (sharpness, reveal),
/// then the rasterized `overlay` on top.
pub fn compose(
    canvas: &mut [u8],
    background: [u8; 4],
    backdrop: Option<(&Backdrop, f32, f32)>,
    overlay: Option<&[u8]>,
) {
    for pixel in canvas.as_chunks_mut::<4>().0 {
        pixel.copy_from_slice(&background);
    }
    if let Some((backdrop, sharp, reveal)) = backdrop {
        backdrop.paint(canvas, sharp, reveal);
    }
    if let Some(overlay) = overlay {
        for (out, front) in canvas
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(overlay.as_chunks::<4>().0)
        {
            let alpha = u16::from(front[3]);
            for c in 0..3 {
                out[c] =
                    (u16::from(front[c]) + u16::from(out[c]) * (255 - alpha) / 255).min(255) as u8;
            }
        }
    }
    for pixel in canvas.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        pixel[3] = 255;
    }
}

/// Whether Fontconfig can resolve at least one parseable system font face.
pub fn has_usable_fonts() -> bool {
    let mut fonts = fontdb::Database::new();
    fonts.load_system_fonts();
    !fonts.is_empty()
}

/// Headless CPU coverage for the non-editable greeter presentation boundary.
pub fn check_greeter() -> Result<(), Box<dyn Error>> {
    let mut view = View::greeter(
        package(&crate::ui_root(), true)?,
        crate::appearance::greeter().0,
    )?;
    let mut renderer = bead_render::renderer(bead_render::RendererKind::Cpu)?;
    let mut secret = crate::secret::SecretBuffer::new(64)?;
    for ch in "protected-secret-sentinel".chars() {
        secret.push_codepoint(ch as u32);
    }
    let mask = "•".repeat(secret.as_bytes().len());
    let states = [
        ("username", "Username", "", "Username", "", false),
        ("secret prompt", "alice", "", "Password:", "", false),
        (
            "error",
            "alice",
            "",
            "Password:",
            "Authentication failed",
            false,
        ),
        (
            "session picker",
            "alice",
            "",
            "Password:",
            "Wayland session\nUnsupported session: missing executable",
            true,
        ),
        ("power controls", "Username", "", "Username", "", false),
    ];
    for (name, username, visible_text, prompt, status, picker) in states {
        let model = BTreeMap::from([
            ("username".into(), Value::Text(username.into())),
            ("visible_text".into(), Value::Text(visible_text.into())),
            (
                "bullets".into(),
                Value::Number(if name == "secret prompt" {
                    secret.as_bytes().len() as f64
                } else {
                    0.
                }),
            ),
            ("prompt".into(), Value::Text(prompt.into())),
            ("status".into(), Value::Text(status.into())),
            ("session_name".into(), Value::Text("Wayland session".into())),
            ("layout_count".into(), Value::Number(2.)),
            (
                "session_list".into(),
                Value::Text("Wayland session\nUnsupported session: missing executable".into()),
            ),
            ("picker".into(), Value::Bool(picker)),
            ("can_restart".into(), Value::Bool(name == "power controls")),
            ("can_power".into(), Value::Bool(name == "power controls")),
            ("focus".into(), Value::Number(if picker { 5. } else { 4. })),
        ]);
        let scene = view.render(1280, 960, model)?;
        let text: Vec<&str> = scene
            .primitives
            .iter()
            .filter_map(|p| match p {
                bead_render::Primitive::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        let pearl = if name == "username" {
            "Password"
        } else if name == "secret prompt" {
            mask.as_str()
        } else if visible_text.is_empty() {
            prompt
        } else {
            visible_text
        };
        for expected in [
            username,
            pearl,
            "English (US) · F12",
            "Wayland session · Tab",
            if name == "power controls" {
                "Restart"
            } else {
                ""
            },
            if name == "power controls" {
                "Power off"
            } else {
                ""
            },
            status,
            if picker {
                "Unsupported session: missing executable"
            } else {
                ""
            },
        ] {
            if !expected.is_empty() && !text.iter().any(|line| line.contains(expected)) {
                return Err(format!("greeter {name} state omitted visible text").into());
            }
        }
        if view.state_summary().contains("protected-secret-sentinel")
            || text
                .iter()
                .any(|line| line.contains("protected-secret-sentinel"))
        {
            return Err("greeter secret sentinel entered rendered text".into());
        }
        if view
            .session
            .view_nodes()
            .iter()
            .any(|node| node.input.is_some())
        {
            return Err("greeter created a store-backed text input".into());
        }
        rasterize(&mut *renderer, &scene, 1280, 960)?;
    }
    println!(
        "CLASP_GREETER_CHECK_OK states=username,secret_prompt,error,session_picker backend=cpu inputs=absent"
    );
    Ok(())
}

fn default_model() -> BTreeMap<String, Value> {
    BTreeMap::from([
        ("hour".into(), Value::Text("12".into())),
        ("minute".into(), Value::Text("00".into())),
        ("period".into(), Value::Text("AM".into())),
        ("date".into(), Value::Text("".into())),
        ("bullets".into(), Value::Number(0.)),
        (
            "prompt".into(),
            Value::Text("Enter your password  →".into()),
        ),
        ("status".into(), Value::Text("".into())),
        ("caps".into(), Value::Bool(false)),
        ("layout".into(), Value::Text("English (US)".into())),
        ("layout_count".into(), Value::Number(1.)),
        ("focus".into(), Value::Number(0.)),
        ("active".into(), Value::Bool(true)),
        ("scale".into(), Value::Number(1.)),
        ("can_restart".into(), Value::Bool(false)),
        ("can_power".into(), Value::Bool(false)),
        ("mode".into(), Value::Text("bedtime".into())),
        ("greeter".into(), Value::Bool(false)),
        ("username".into(), Value::Text(String::new())),
        ("visible_text".into(), Value::Text(String::new())),
        ("session_name".into(), Value::Text("Wayland session".into())),
        ("session_list".into(), Value::Text(String::new())),
        ("picker".into(), Value::Bool(false)),
    ])
}

fn checked_model(
    model: BTreeMap<String, Value>,
    greeter: bool,
) -> Result<BTreeMap<String, Value>, Box<dyn Error>> {
    for (key, value) in &model {
        let expected = INPUTS
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, kind)| *kind)
            .ok_or("unknown auth-view model field")?;
        let valid = matches!(
            (expected, value),
            (ModelType::Text, Value::Text(_))
                | (ModelType::Number, Value::Number(_))
                | (ModelType::Bool, Value::Bool(_))
        );
        if !valid {
            return Err("invalid auth-view model field type".into());
        }
        match value {
            Value::Text(text) if text.len() > 512 => {
                return Err("auth-view text exceeds limit".into());
            }
            Value::Number(number) if !number.is_finite() => {
                return Err("non-finite auth-view number".into());
            }
            Value::Number(number) if key == "bullets" && !(0.0..=1024.0).contains(number) => {
                return Err("invalid bullet count".into());
            }
            Value::Number(number)
                if key == "focus" && !(0.0..=if greeter { 5.0 } else { 3.0 }).contains(number) =>
            {
                return Err("invalid focus index".into());
            }
            Value::Number(number) if key == "scale" && !(0.75..=1.5).contains(number) => {
                return Err("invalid auth-view scale".into());
            }
            _ => (),
        }
    }
    let mut values = default_model();
    values.extend(model);
    values.insert("greeter".into(), Value::Bool(greeter));
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render_layout_case(greeter: bool, count: f64, expected: Option<&str>) {
        let palette = crate::appearance::palette(None);
        let mut view = if greeter {
            View::greeter(package(&crate::ui_root(), true).unwrap(), palette).unwrap()
        } else {
            View::new(package(&crate::ui_root(), false).unwrap(), palette).unwrap()
        };
        let mut model = default_model();
        model.remove("mode");
        model.insert("layout".into(), Value::Text("Norwegian".into()));
        model.insert("layout_count".into(), Value::Number(count));
        let scene = view.render(1280, 960, model).unwrap();
        let text: Vec<&str> = scene
            .primitives
            .iter()
            .filter_map(|primitive| match primitive {
                bead_render::Primitive::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        match expected {
            Some(name) => assert!(
                text.iter()
                    .any(|line| line.contains(name) && line.contains("F12")),
                "layout chip missing in greeter={greeter}"
            ),
            None => assert!(
                !text.iter().any(|line| line.contains("F12")),
                "layout chip unexpectedly visible in greeter={greeter}"
            ),
        }
    }

    #[test]
    fn layout_chip_shows_name_only_for_multiple_layouts_in_lock_and_greeter() {
        for greeter in [false, true] {
            render_layout_case(greeter, 1., None);
            render_layout_case(greeter, 2., Some("Norwegian"));
        }
    }

    #[test]
    fn runtime_palette_reaches_lock_clock_and_overlay_stays_transparent_outside_ui() {
        let mut palette = crate::appearance::palette(None);
        let expected = [0x66, 0x93, 0xb0, 0xff];
        std::sync::Arc::make_mut(&mut palette.0).insert("primary".into(), expected);
        let mut view = View::new(package(&crate::ui_root(), false).unwrap(), palette).unwrap();
        let mut model = default_model();
        model.remove("mode");
        let scene = view.render(1280, 960, model).unwrap();
        let clock_color = scene
            .primitives
            .iter()
            .find_map(|primitive| match primitive {
                bead_render::Primitive::Text { text, color, .. } if text == "12" => Some(*color),
                _ => None,
            });
        assert_eq!(clock_color, Some(expected));
        assert_eq!(scene.opacity, 1.);
        assert!(!scene.primitives.iter().any(|primitive| matches!(
            primitive,
            bead_render::Primitive::Rounded { rect, fill, .. }
                if rect.x <= 0. && rect.y <= 0. && rect.w >= 1280. && rect.h >= 960. && fill[3] == 255
        )), "lock overlay must not add an opaque full-viewport background");

        let mut renderer = bead_render::renderer(bead_render::RendererKind::Cpu).unwrap();
        let pixels = rasterize(&mut *renderer, &scene, 1280, 960).unwrap();
        for (x, y) in [(0, 0), (1279, 0), (0, 959), (1279, 959)] {
            assert_eq!(
                pixels[(y * 1280 + x) * 4 + 3],
                0,
                "overlay corner ({x},{y}) must stay transparent"
            );
        }
    }

    #[test]
    fn plain_password_prompt_uses_placeholder_and_other_prompts_remain_visible() {
        let mut view = View::new(
            package(&crate::ui_root(), false).unwrap(),
            crate::appearance::palette(None),
        )
        .unwrap();
        let mut model = default_model();
        model.remove("mode");
        model.insert("prompt".into(), Value::Text(" Password: ".into()));
        let scene = view.render(1280, 960, model.clone()).unwrap();
        let placeholder_height = scene
            .primitives
            .iter()
            .find_map(|primitive| match primitive {
                bead_render::Primitive::Text { text, rect, .. }
                    if text == "Enter your password  →" =>
                {
                    Some(rect.h)
                }
                _ => None,
            });
        assert!(placeholder_height.is_some_and(|height| height >= 18.));

        model.insert("prompt".into(), Value::Text(String::new()));
        let scene = view.render(1280, 960, model.clone()).unwrap();
        assert!(scene.primitives.iter().any(|primitive| matches!(
            primitive,
            bead_render::Primitive::Text { text, .. } if text == "Enter your password  →"
        )));

        model.insert("prompt".into(), Value::Text("Password".into()));
        model.insert("bullets".into(), Value::Number(1.));
        let scene = view.render(1280, 960, model.clone()).unwrap();
        assert!(scene.primitives.iter().any(|primitive| matches!(
            primitive,
            bead_render::Primitive::Text { text, rect, .. }
                if text == "●" && rect.h >= 18.
        )));

        model.insert("bullets".into(), Value::Number(0.));
        model.insert("prompt".into(), Value::Text("One-time code:".into()));
        let scene = view.render(1280, 960, model).unwrap();
        assert!(scene.primitives.iter().any(|primitive| matches!(
            primitive,
            bead_render::Primitive::Text { text, .. } if text == "One-time code:"
        )));
    }

    #[test]
    fn no_editable_nodes_and_pearl_stays_fixed_on_error_and_caps() {
        let mut view = View::new(
            package(&crate::ui_root(), false).unwrap(),
            crate::appearance::palette(None),
        )
        .unwrap();
        let mut model = default_model();
        model.remove("mode");
        model.insert("scale".into(), Value::Number(1.5));
        view.render(1280, 960, model.clone()).unwrap();
        let pearl = "lock-frame.auth-controls.password-pearl-position.password-pearl";
        let before = view
            .session
            .paint_bounds(pearl)
            .expect("password pearl must be drawn");
        assert!((230. ..260.).contains(&before.w));
        assert!((40. ..48.).contains(&before.h));
        assert!(before.y >= 0. && before.y + before.h <= 960.);
        assert!(
            view.session
                .view_nodes()
                .iter()
                .all(|node| node.input.is_none()),
            "authentication must never create a store-backed input"
        );
        model.insert("caps".into(), Value::Bool(true));
        model.insert(
            "status".into(),
            Value::Text("Authentication failed. Try again.".into()),
        );
        view.render(1280, 960, model).unwrap();
        let after = view.session.paint_bounds(pearl).unwrap();
        assert_eq!(
            (before.x, before.y, before.w, before.h),
            (after.x, after.y, after.w, after.h)
        );
    }

    #[test]
    fn views_built_after_the_ui_dir_is_deleted_still_render() {
        let dir = std::env::temp_dir().join(format!("clasp-ui-pkg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let src = crate::ui_root();
        std::fs::create_dir_all(dir.join("ui")).unwrap();
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        for entry in std::fs::read_dir(&src).unwrap().flatten() {
            if entry.path().is_file() {
                std::fs::copy(entry.path(), dir.join("ui").join(entry.file_name())).unwrap();
            }
        }
        std::fs::copy(
            src.join("../assets/palette.json"),
            dir.join("assets/palette.json"),
        )
        .unwrap();
        let pkg = package(&dir.join("ui"), false).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let mut view = View::new(pkg, crate::appearance::palette(None)).unwrap();
        let mut model = default_model();
        model.remove("mode");
        let scene = view.render(1280, 960, model).unwrap();
        assert!(!scene.primitives.is_empty());
    }
}
