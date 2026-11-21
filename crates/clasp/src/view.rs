//! Minimal Bead/Luau lock view. Authentication bytes never enter this module.

use crate::appearance::Backdrop;
use bead_core::Value;
use bead_render::{
    Damage, Palette, PixelFormat, Rect, Renderer, Scene, ShmTarget, damage::FrameDamage,
};
use bead_ui::{Session, UiPackage};
use std::{
    collections::BTreeMap,
    error::Error,
    path::{Path, PathBuf},
    sync::Arc,
};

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
    ("light", ModelType::Bool),
    ("awake", ModelType::Bool),
    ("wrong", ModelType::Bool),
    ("checking", ModelType::Bool),
    ("grow", ModelType::Number),
    ("seed", ModelType::Number),
    ("shake", ModelType::Number),
    ("family", ModelType::Text),
    ("display", ModelType::Text),
    ("display_weight", ModelType::Number),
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
    /// Bead measures (through its font picker) and draws with exactly these files, none meaning system fonts.
    font_files: Vec<PathBuf>,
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
        Self::create(package, palette, default_model(), false, Vec::new())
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
        Self::create(package, palette, model, true, Vec::new())
    }

    fn create(
        package: Arc<UiPackage>,
        palette: Palette,
        model: BTreeMap<String, Value>,
        greeter: bool,
        font_files: Vec<PathBuf>,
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
        let mut session = Session::from_package(
            package,
            Scene {
                font_files: font_files.clone(),
                ..blank(size.0, size.1)
            },
        )?;
        if !font_files.is_empty() {
            let picked = font_files.clone();
            session.set_font_picker_if_missing(Arc::new(move |_| picked.clone()));
        }
        session.restore_on_start(model);
        session.set_accessibility_label(if greeter { "Login" } else { "Screen locked" });
        session.set_viewport(size.0, size.1);
        let mut scene = session.reload()?;
        scene.font_files = font_files.clone();
        session.check_sources()?;
        session.commit(scene.clone());
        // Both views resolve palette roles from the runtime appearance snapshot.
        // The bundled file provides the shared default role set; applying the
        // supplied palette here keeps the lock and greeter on the same path.
        if let Some(mut updated) = session.set_runtime_palette(palette)? {
            updated.font_files = font_files.clone();
            session.check_sources()?;
            session.commit(updated.clone());
            scene = updated;
        }
        Ok(Self {
            session,
            scene,
            viewport: size,
            greeter,
            font_files,
        })
    }

    /// The lock view: Bead measures and draws text with exactly these font files (see `faces`).
    pub fn lock(
        package: Arc<UiPackage>,
        palette: Palette,
        font_files: Vec<PathBuf>,
    ) -> Result<Self, Box<dyn Error>> {
        Self::create(package, palette, default_model(), false, font_files)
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
            if let Some(mut scene) = self.session.relayout()? {
                scene.font_files = self.font_files.clone();
                self.session.check_sources()?;
                self.session.commit(scene.clone());
                self.scene = scene;
            }
            self.viewport = (width, height);
        }
        if let Some(mut scene) = self.session.update_model(model)? {
            scene.font_files = self.font_files.clone();
            self.session.check_sources()?;
            self.session.commit(scene.clone());
            self.scene = scene;
        }
        let mut scene = self.scene.clone();
        if !self.greeter {
            // Bead reserves a 32 px shadow margin around a scene; the lock fills its surface, so lay it flush.
            scene.offset = (0., 0.);
            scene.bounds = Rect::new(0., 0., width as f32, height as f32);
        }
        Ok(scene)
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
        palette_at_rest: false,
        width: width as f32,
        slide: None,
        primitives: Vec::new(),
        offset: (0., 0.),
        bounds: Rect::new(0., 0., width as f32, height as f32),
    }
}

/// CPU-renders `scene` (laid out in logical px) at `scale` into premultiplied RGBA pixels
/// of `width` x `height`.
pub fn rasterize(
    renderer: &mut dyn Renderer,
    scene: &Scene,
    width: u32,
    height: u32,
    scale: f32,
) -> Result<Vec<u8>, Box<dyn Error>> {
    renderer.prepare(scene, scale)?;
    let mut pixels = vec![0; width as usize * height as usize * 4];
    renderer.render(
        scene,
        ShmTarget {
            bytes: &mut pixels,
            width,
            height,
            scale,
            format: PixelFormat::Rgba,
        },
        Damage::full(width, height),
    )?;
    Ok(pixels)
}

/// A lock surface's overlay, kept between frames so Bead repaints only where its scene changed.
#[derive(Default)]
pub struct Overlay {
    /// Premultiplied RGBA at the buffer size.
    pub pixels: Vec<u8>,
    tracker: FrameDamage,
    /// The backdrop's (sharpness, reveal) in the last frame.
    blend: Option<(f32, f32)>,
}

impl Overlay {
    /// Rasterizes `scene` at `scale` where it changed since the last frame, and returns where the
    /// composed frame changed: all of it on a new size or scale or a moved backdrop `blend`, none
    /// when nothing did. After an error the caller drops the overlay, so the next frame is full.
    pub fn update(
        &mut self,
        renderer: &mut dyn Renderer,
        scene: &Scene,
        (width, height, scale): (u32, u32, f32),
        blend: Option<(f32, f32)>,
    ) -> Result<Vec<Damage>, Box<dyn Error>> {
        renderer.prepare(scene, scale)?;
        // A new size is new to the tracker too, which then damages all of it.
        self.pixels.resize(width as usize * height as usize * 4, 0);
        let frame = renderer.prepared_frame().ok_or("unprepared frame")?;
        let mut changed =
            self.tracker
                .update(&frame, scene.offset, scene.opacity, width, height)?;
        for &rect in &changed {
            renderer.render(
                scene,
                ShmTarget {
                    bytes: &mut self.pixels,
                    width,
                    height,
                    scale,
                    format: PixelFormat::Rgba,
                },
                rect,
            )?;
        }
        if self.blend != blend {
            self.blend = blend;
            changed = vec![Damage::full(width, height)];
        }
        Ok(changed)
    }
}

/// Buffer age: every buffer misses this frame's `changed` rects; returns the region buffer `slot`
/// must repaint to show the frame.
pub fn age<T>(buffers: &mut [(T, Damage)], slot: usize, changed: &[Damage]) -> Damage {
    let bound = changed.iter().fold(Damage::full(0, 0), |a, &b| a.union(b));
    for (_, stale) in buffers.iter_mut() {
        *stale = stale.union(bound);
    }
    std::mem::replace(&mut buffers[slot].1, Damage::full(0, 0))
}

/// Fills `rect` of an Xrgb8888 `canvas` `width` px wide in one pass: the backdrop at
/// (sharpness, reveal) over the background, then the rasterized `overlay` of the same size on top.
pub fn compose(
    canvas: &mut [u8],
    width: u32,
    rect: Damage,
    background: [u8; 4],
    backdrop: Option<(&Backdrop, f32, f32)>,
    overlay: Option<&[u8]>,
) {
    // Both wallpapers are opaque; the lerps are the old f32 ones in integers (within 1 of them).
    let (mix, reveal) = backdrop.map_or((0, 0), |(_, sharp, reveal)| {
        (
            (sharp.clamp(0., 1.) * 255.) as u32,
            (reveal.clamp(0., 1.) * 255. + 0.5) as u32,
        )
    });
    let len = rect.w as usize * 4;
    for y in rect.y..rect.y + rect.h {
        let start = (y as usize * width as usize + rect.x as usize) * 4;
        let span = start..start + len;
        let row = canvas[span.clone()].as_chunks_mut::<4>().0;
        let front = overlay.map(|o| o[span].as_chunks::<4>().0);
        match backdrop {
            Some((b, ..)) if reveal > 0 => {
                let (blurred, sharp) = b.rows(start, len);
                let (blurred, sharp) = (blurred.as_chunks::<4>().0, sharp.as_chunks::<4>().0);
                if reveal == 255 && mix == 0 {
                    pixels(row, front, |i| {
                        [blurred[i][0], blurred[i][1], blurred[i][2]]
                    });
                } else if reveal == 255 && mix == 255 {
                    pixels(row, front, |i| [sharp[i][0], sharp[i][1], sharp[i][2]]);
                } else {
                    pixels(row, front, |i| {
                        std::array::from_fn(|c| {
                            let color = (u32::from(blurred[i][c]) * (255 - mix)
                                + u32::from(sharp[i][c]) * mix)
                                / 255;
                            ((u32::from(background[c]) * (255 - reveal) + color * reveal) / 255)
                                as u8
                        })
                    });
                }
            }
            _ => pixels(row, front, |_| {
                [background[0], background[1], background[2]]
            }),
        }
    }
}

/// Writes `base(i)` over the overlay pixel `i` of `front` to Xrgb8888 `row`.
#[inline(always)]
fn pixels(row: &mut [[u8; 4]], front: Option<&[[u8; 4]]>, base: impl Fn(usize) -> [u8; 3]) {
    for (i, out) in row.iter_mut().enumerate() {
        let mut c = base(i);
        if let Some([r, g, b, alpha]) = front.map(|f| f[i]) {
            match alpha {
                0 => (),
                255 => c = [r, g, b],
                alpha => {
                    for (c, front) in c.iter_mut().zip([r, g, b]) {
                        *c = (u16::from(front) + u16::from(*c) * (255 - u16::from(alpha)) / 255)
                            .min(255) as u8;
                    }
                }
            }
        }
        *out = [c[2], c[1], c[0], 255];
    }
}

/// Shell's two faces, written to its own data dir; not Fontconfig fonts, so they are loaded by path.
const SHELL_FACES: [(&str, &str); 2] = [
    ("Commissioner.ttf", "Commissioner"),
    ("Commissioner-Display.ttf", "Commissioner Display"),
];

/// The files of `wanted` (file, family) in `dir` that are the user's, not group/other-writable, small
/// and parse as their family, with their bytes. A file that vanishes later is skipped by Bead (B0344),
/// which falls back to system fonts when none load. shortcut: Bead reopens the path later, so a swap in
/// between is not caught; Shell replaces them by rename in the user's own dir, upgrade if that changes.
fn accepted_faces(dir: &Path, owner: u32, wanted: &[(&str, &str)]) -> Vec<(PathBuf, Vec<u8>)> {
    use std::io::Read;
    let mut accepted = Vec::new();
    for (file, family) in wanted {
        let path = dir.join(file);
        let Ok(name) = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()) else {
            continue;
        };
        let Ok((file, _)) =
            crate::appearance::owned_file(libc::AT_FDCWD, &name, 4 * 1024 * 1024, owner)
        else {
            continue;
        };
        let mut bytes = Vec::new();
        if file.take(4 * 1024 * 1024).read_to_end(&mut bytes).is_err() {
            continue;
        }
        let mut probe = fontdb::Database::new();
        probe.load_font_data(bytes.clone());
        if probe
            .faces()
            .any(|f| f.families.iter().any(|(name, _)| name == family))
        {
            accepted.push((path, bytes));
        }
    }
    accepted
}

/// The lock's faces (text, clock, clock weight) and the font files Bead must load for them:
/// Commissioner Display for the clock and Commissioner for text, from Shell's data dir or the
/// system, else Clasp's own family. This is the one place the fallback lives; Bead draws a family
/// it cannot find in its generic face, so the choice is made here. Bead given files ignores the
/// system fonts, so files are used only with the text face present.
pub fn faces() -> ((String, String, f64), Vec<PathBuf>) {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            let home = PathBuf::from(std::env::var_os("HOME")?);
            home.is_absolute().then(|| home.join(".local/share"))
        });
    let owner = unsafe { libc::getuid() };
    let shell = data.map_or_else(Vec::new, |d| {
        accepted_faces(&d.join("nacre/fonts"), owner, &SHELL_FACES)
    });
    faces_from(shell)
}

/// System families the lock still draws once Bead is given font files: the icon font of
/// `ui/tokens.luau` and a Latin fallback for glyphs Commissioner lacks.
const SYSTEM_FACES: [&str; 2] = ["Material Symbols Rounded", "IBM Plex Sans"];

/// The files Fontconfig lists for exactly `family` (`fc-list` does not substitute fallbacks).
fn fontconfig_files(family: &str) -> Option<Vec<PathBuf>> {
    use std::os::unix::ffi::OsStrExt;
    let out = std::process::Command::new("/usr/bin/fc-list")
        .args(["--format=%{file}\n", family])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|out| out.status.success())?;
    Some(
        out.stdout
            .split(|b| *b == b'\n')
            .map(|line| PathBuf::from(std::ffi::OsStr::from_bytes(line)))
            .filter(|path| path.is_absolute())
            .collect(),
    )
}

/// The file `family` is drawn from among `listed`: the same weight/style pick a scan of those
/// files alone would make, so a listed file that does not carry the family is never chosen.
fn best_file(listed: Vec<PathBuf>, family: &str) -> Option<PathBuf> {
    let mut db = fontdb::Database::new();
    for path in listed {
        let _ = db.load_font_file(path);
    }
    best_in(&db, family)
}

fn best_in(db: &fontdb::Database, family: &str) -> Option<PathBuf> {
    let query = fontdb::Query {
        families: &[fontdb::Family::Name(family)],
        ..Default::default()
    };
    match &db.face(db.query(&query)?)?.source {
        fontdb::Source::File(path) => Some(path.clone()),
        _ => None,
    }
}

fn faces_from(shell: Vec<(PathBuf, Vec<u8>)>) -> ((String, String, f64), Vec<PathBuf>) {
    let mut fonts = fontdb::Database::new();
    let mut files = Vec::new();
    // Bead given files sees only those, so they count only with the text face; else it sees the system's.
    if shell
        .first()
        .is_some_and(|(p, _)| p.ends_with(SHELL_FACES[0].0))
    {
        for (path, bytes) in shell {
            fonts.load_font_data(bytes);
            files.push(path);
        }
        // Fontconfig knows where the two families are; scanning every system font for them costs
        // ~0.2 s and ~170 MB of page cache on a cold machine. The full scan stays as the fallback.
        let mut scan = None;
        for family in SYSTEM_FACES {
            files.extend(
                fontconfig_files(family)
                    .and_then(|listed| best_file(listed, family))
                    .or_else(|| {
                        let system = scan.get_or_insert_with(|| {
                            let mut db = fontdb::Database::new();
                            db.load_system_fonts();
                            db
                        });
                        best_in(system, family)
                    }),
            );
        }
    } else {
        fonts.load_system_fonts();
    }
    let has = |name: &str| {
        fonts
            .faces()
            .any(|face| face.families.iter().any(|(family, _)| family == name))
    };
    let faces = match (has("Commissioner Display"), has("Commissioner")) {
        (true, true) => ("Commissioner".into(), "Commissioner Display".into(), 300.),
        (_, true) => ("Commissioner".into(), "Commissioner".into(), 300.),
        _ => ("IBM Plex Sans".into(), "IBM Plex Sans".into(), 400.),
    };
    (faces, files)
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
        rasterize(&mut *renderer, &scene, 1280, 960, 1.)?;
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
        ("light".into(), Value::Bool(false)),
        ("awake".into(), Value::Bool(false)),
        ("wrong".into(), Value::Bool(false)),
        ("checking".into(), Value::Bool(false)),
        ("grow".into(), Value::Number(0.)),
        ("seed".into(), Value::Number(1.)),
        ("shake".into(), Value::Number(0.)),
        ("family".into(), Value::Text("IBM Plex Sans".into())),
        ("display".into(), Value::Text("IBM Plex Sans".into())),
        ("display_weight".into(), Value::Number(400.)),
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
            Value::Number(number)
                if (key == "grow" && !(0.0..=1.0).contains(number))
                    || (key == "seed" && !(0.0..=2.0).contains(number))
                    || (key == "shake" && !(-40.0..=40.0).contains(number))
                    || (key == "display_weight" && !(1.0..=1000.0).contains(number)) =>
            {
                return Err("invalid field animation value".into());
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

    fn texts(scene: &Scene) -> Vec<String> {
        scene
            .primitives
            .iter()
            .filter_map(|primitive| match primitive {
                bead_render::Primitive::Text { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    fn lock_scene(view: &mut View, edit: impl FnOnce(&mut BTreeMap<String, Value>)) -> Scene {
        let mut model = default_model();
        edit(&mut model);
        // The laptop: 2880x1800 physical at scale 1.5 is a 1920x1200 logical view.
        view.render(1920, 1200, model).unwrap()
    }

    fn lock_view() -> View {
        View::new(
            package(&crate::ui_root(), false).unwrap(),
            crate::appearance::palette(None),
        )
        .unwrap()
    }

    fn render_layout_case(greeter: bool, count: f64, expected: Option<&str>) {
        let palette = crate::appearance::palette(None);
        let mut view = if greeter {
            View::greeter(package(&crate::ui_root(), true).unwrap(), palette).unwrap()
        } else {
            View::new(package(&crate::ui_root(), false).unwrap(), palette).unwrap()
        };
        let mut model = default_model();
        model.insert("layout".into(), Value::Text("Norwegian".into()));
        model.insert("layout_count".into(), Value::Number(count));
        let text = texts(&view.render(1280, 960, model).unwrap());
        match expected {
            // The lock's pill shows the layout code; the greeter's chip names the layout.
            Some(_) if !greeter => assert!(text.iter().any(|line| line == "NO"), "{text:?}"),
            Some(name) => assert!(
                text.iter()
                    .any(|line| line.contains(name) && line.contains("F12")),
                "layout chip missing in greeter={greeter}"
            ),
            None => assert!(
                !text.iter().any(|line| line.contains("F12") || line == "NO"),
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
        std::sync::Arc::make_mut(&mut palette.0).insert("ink".into(), expected);
        let mut view = View::new(package(&crate::ui_root(), false).unwrap(), palette).unwrap();
        let model = default_model();
        let scene = view.render(1280, 960, model).unwrap();
        let clock_color = scene
            .primitives
            .iter()
            .find_map(|primitive| match primitive {
                bead_render::Primitive::Text { text, color, .. } if text == "12:00" => Some(*color),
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
        let pixels = rasterize(&mut *renderer, &scene, 1280, 960, 1.).unwrap();
        for (x, y) in [(0, 0), (1279, 0), (0, 959), (1279, 959)] {
            assert_eq!(
                pixels[(y * 1280 + x) * 4 + 3],
                0,
                "overlay corner ({x},{y}) must stay transparent"
            );
        }
    }

    #[test]
    fn lock_states_choose_their_labels_chip_message_and_seed_count() {
        let mut view = lock_view();
        let has = |scene: &Scene, line: &str| texts(scene).iter().any(|t| t == line);
        // Rest: the pearl waits with "Type to unlock"; no chip, no message.
        let scene = lock_scene(&mut view, |_| {});
        assert!(has(&scene, "Type to unlock") && !has(&scene, "Password"));
        // Typing: "Password" for a plain prompt, other PAM prompts shown as they are.
        let typing = |view: &mut View, prompt: &str, count: f64, extra: &[(&str, Value)]| {
            let extra = extra.to_vec();
            lock_scene(view, |m| {
                m.insert("awake".into(), Value::Bool(true));
                m.insert("grow".into(), Value::Number(1.));
                m.insert("prompt".into(), Value::Text(prompt.into()));
                m.insert("bullets".into(), Value::Number(count));
                m.extend(extra.into_iter().map(|(k, v)| (k.to_string(), v)));
            })
        };
        let scene = typing(&mut view, " Password: ", 4., &[]);
        assert!(
            has(&scene, "Password") && !has(&scene, "Type to unlock") && !has(&scene, "Caps Lock")
        );
        assert!(has(
            &typing(&mut view, "One-time code:", 0., &[]),
            "One-time code:"
        ));
        // Caps Lock chip, and the wrong-password message in the message slot.
        let scene = typing(&mut view, "Password", 4., &[("caps", Value::Bool(true))]);
        assert!(has(&scene, "Caps Lock") && has(&scene, "Password"));
        let scene = typing(&mut view, "Password", 4., &[("wrong", Value::Bool(true))]);
        assert!(has(&scene, "Wrong password. Try again."));
        let scene = typing(
            &mut view,
            "Password",
            4.,
            &[("checking", Value::Bool(true))],
        );
        assert!(has(&scene, "Authenticating…") && !has(&scene, "Password"));
        let scene = typing(
            &mut view,
            "Password",
            0.,
            &[("status", Value::Text("Display error".into()))],
        );
        assert!(has(&scene, "Display error"));
        // At most 20 seeds are drawn, whatever the length.
        let seeds = |scene: &Scene| {
            scene
                .primitives
                .iter()
                .filter(|p| matches!(p, bead_render::Primitive::Rounded { radial: Some(_), rect, .. } if rect.w < 20. && rect.w > 11.))
                .count()
        };
        assert_eq!(seeds(&typing(&mut view, "Password", 4., &[])), 4 + 1);
        assert_eq!(seeds(&typing(&mut view, "Password", 25., &[])), 20 + 1);
        // A second output shows the note and no field.
        let scene = lock_scene(&mut view, |m| {
            m.insert("active".into(), Value::Bool(false));
        });
        assert!(has(&scene, "Locked. Unlock on the main screen."));
        assert!(
            view.session
                .paint_bounds("lock-frame.auth-controls")
                .is_none()
        );
    }

    #[test]
    fn no_editable_nodes_and_pearl_stays_fixed_on_error_and_caps() {
        let mut view = lock_view();
        let awake = |m: &mut BTreeMap<String, Value>| {
            m.insert("awake".into(), Value::Bool(true));
            m.insert("grow".into(), Value::Number(1.));
        };
        lock_scene(&mut view, awake);
        let pearl = "lock-frame.auth-controls.field-row.password-pearl";
        let before = view
            .session
            .paint_bounds(pearl)
            .expect("password pearl must be drawn");
        assert_eq!((before.w, before.h), (496., 75.));
        assert!(before.y >= 0. && before.y + before.h <= 1200.);
        assert!(
            view.session
                .view_nodes()
                .iter()
                .all(|node| node.input.is_none()),
            "authentication must never create a store-backed input"
        );
        lock_scene(&mut view, |m| {
            awake(m);
            m.insert("caps".into(), Value::Bool(true));
            m.insert("wrong".into(), Value::Bool(true));
        });
        let after = view.session.paint_bounds(pearl).unwrap();
        assert_eq!(
            (before.x, before.y, before.w, before.h),
            (after.x, after.y, after.w, after.h)
        );
    }

    #[test]
    fn compose_matches_the_float_blend() {
        // The old four-pass float compose (ff33c1f), as the reference for the integer one.
        let old =
            |canvas: &mut [u8], b: &Backdrop, bg: [u8; 4], sharp: f32, reveal: f32, over: &[u8]| {
                let mix = (sharp.clamp(0., 1.) * 255.) as u16;
                for (i, px) in canvas.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    px.copy_from_slice(&bg);
                    let (blurred, sharp) = b.rows(i * 4, 4);
                    for c in 0..4 {
                        let color = ((u16::from(blurred[c]) * (255 - mix)
                            + u16::from(sharp[c]) * mix)
                            / 255) as f32;
                        px[c] = (f32::from(px[c]) * (1. - reveal) + color * reveal) as u8;
                    }
                    let o = &over[i * 4..i * 4 + 4];
                    let alpha = u16::from(o[3]);
                    for c in 0..3 {
                        px[c] = (u16::from(o[c]) + u16::from(px[c]) * (255 - alpha) / 255).min(255)
                            as u8;
                    }
                    px.swap(0, 2);
                    px[3] = 255;
                }
            };
        let picture = |k: u32| {
            Arc::new(image::RgbaImage::from_fn(97, 61, |x, y| {
                image::Rgba([(x * k) as u8, (y * 5) as u8, ((x ^ y) * k) as u8, 255])
            }))
        };
        let wallpaper = crate::appearance::Wallpaper {
            sharp: picture(3),
            blurred: picture(7),
        };
        let (w, h) = (130u32, 70u32);
        let backdrop = Backdrop::new(&wallpaper, w, h).veiled(false);
        // Premultiplied, as Bead rasterizes: alpha 0, 255 and between, colour never above alpha.
        let mut over: Vec<u8> = (0..w * h * 4)
            .map(|i| (i.wrapping_mul(2654435761) >> 24) as u8)
            .collect();
        for (i, px) in over.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            px[3] = [0, 255, px[3]][i / 9 % 3];
            let alpha = px[3];
            px[..3].iter_mut().for_each(|c| *c = (*c).min(alpha));
        }
        let bg = [16, 18, 24, 255];
        for (sharp, reveal, exact) in [
            (0., 1., true),
            (1., 1., true),
            (0., 0., true),
            (0.5, 1., true),
            (0., 0.3, false),
            (0.5, 0.77, false),
            (1., 0.999, false),
        ] {
            let mut expected = vec![0; (w * h * 4) as usize];
            old(&mut expected, &backdrop, bg, sharp, reveal, &over);
            let mut got = vec![0; expected.len()];
            compose(
                &mut got,
                w,
                Damage::full(w, h),
                bg,
                Some((&backdrop, sharp, reveal)),
                Some(&over),
            );
            let delta = got
                .iter()
                .zip(&expected)
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap();
            assert!(
                delta <= u8::from(!exact),
                "sharp {sharp} reveal {reveal}: delta {delta}"
            );
        }
    }

    #[test]
    fn partial_frames_equal_full_repaints() {
        // The lock's two outputs on one renderer: the laptop's 2880x1800 at 1.5 and a 1280x800 at 1,
        // each drawn into two alternating buffers and checked against a full repaint at every step.
        let palette = crate::appearance::palette(None);
        let background = palette.get("background").unwrap();
        let picture = |k: u32| {
            Arc::new(image::RgbaImage::from_fn(640, 400, |x, y| {
                image::Rgba([(x * k) as u8, (y * 3) as u8, ((x ^ y) + k) as u8, 255])
            }))
        };
        let wallpaper = crate::appearance::Wallpaper {
            sharp: picture(3),
            blurred: picture(5),
        };
        let mut renderer = bead_render::renderer(bead_render::RendererKind::Cpu).unwrap();
        let mut full = bead_render::renderer(bead_render::RendererKind::Cpu).unwrap();
        let mut outputs = [(2880u32, 1800u32, 1.5f32), (1280, 800, 1.)].map(|(w, h, s)| {
            let blank = || (vec![0u8; w as usize * h as usize * 4], Damage::full(w, h));
            let backdrop = Backdrop::new(&wallpaper, w, h).veiled(false);
            (
                lock_view(),
                Overlay::default(),
                [blank(), blank()],
                0,
                backdrop,
                (w, h, s),
            )
        });
        let (n, b) = (Value::Number, Value::Bool);
        let steps = [
            ("rest", 0., true, vec![]),
            (
                "first key",
                0.3,
                true,
                vec![
                    ("awake", b(true)),
                    ("bullets", n(1.)),
                    ("grow", n(0.35)),
                    ("seed", n(0.2)),
                ],
            ),
            ("grow", 0.7, true, vec![("grow", n(0.8)), ("seed", n(1.08))]),
            ("grown", 1., true, vec![("grow", n(1.)), ("seed", n(1.))]),
            (
                "seed 2",
                1.,
                true,
                vec![("bullets", n(2.)), ("seed", n(0.2))],
            ),
            (
                "seed 3",
                1.,
                true,
                vec![("bullets", n(3.)), ("seed", n(0.6))],
            ),
            (
                "seed 4",
                1.,
                true,
                vec![("bullets", n(4.)), ("seed", n(1.08))],
            ),
            ("seed 4 settled", 1., true, vec![("seed", n(1.))]),
            ("unchanged", 1., true, vec![]),
            ("caps", 1., true, vec![("caps", b(true))]),
            ("checking", 1., true, vec![("checking", b(true))]),
            ("verdict", 1., true, vec![("checking", b(false))]),
            (
                "wrong",
                1.,
                true,
                vec![("wrong", b(true)), ("shake", n(-9.33))],
            ),
            ("shake", 1., true, vec![("shake", n(8.))]),
            ("shake back", 1., true, vec![("shake", n(-2.5))]),
            ("settled", 1., true, vec![("shake", n(0.))]),
            (
                "message gone",
                1.,
                true,
                vec![("wrong", b(false)), ("bullets", n(0.))],
            ),
            ("blur back", 0.6, true, vec![]),
            ("blurred", 0., true, vec![]),
            (
                "minute",
                0.,
                true,
                vec![("minute", Value::Text("01".into()))],
            ),
            ("field to output 2", 0., false, vec![]),
        ];
        let mut model = default_model();
        for (name, sharp, first, edits) in steps {
            model.extend(edits.into_iter().map(|(k, v)| (k.to_string(), v)));
            for (i, (view, overlay, buffers, commits, backdrop, (w, h, s))) in
                outputs.iter_mut().enumerate()
            {
                let (w, h, s) = (*w, *h, *s);
                let mut model = model.clone();
                model.insert("active".into(), Value::Bool(first == (i == 0)));
                let layout = ((w as f32 / s) as u32, (h as f32 / s) as u32);
                let scene = view.render(layout.0, layout.1, model).unwrap();
                let blend = Some((sharp, 1.));
                let changed = overlay
                    .update(&mut *renderer, &scene, (w, h, s), blend)
                    .unwrap();
                let area: u32 = changed.iter().map(|r| r.w * r.h).sum();
                if !changed.is_empty() {
                    let slot = *commits % 2;
                    let region = age(buffers, slot, &changed);
                    let canvas = &mut buffers[slot].0;
                    let blend = Some((&*backdrop, sharp, 1.));
                    compose(canvas, w, region, background, blend, Some(&overlay.pixels));
                    *commits += 1;
                }
                let shown = &buffers[(*commits + 1) % 2].0;
                let pixels = rasterize(&mut *full, &scene, w, h, s).unwrap();
                let mut expected = vec![0; pixels.len()];
                let blend = Some((&*backdrop, sharp, 1.));
                compose(
                    &mut expected,
                    w,
                    Damage::full(w, h),
                    background,
                    blend,
                    Some(&pixels),
                );
                let delta = shown
                    .iter()
                    .zip(&expected)
                    .map(|(a, b)| a.abs_diff(*b))
                    .max();
                assert_eq!(delta, Some(0), "{name} output {i}: {changed:?}");
                // Field steps repaint a small part of the field's output and nothing on the other.
                if name.starts_with("seed") || name.starts_with("shake") {
                    let small = area < w * h / 8;
                    assert!(
                        if first == (i == 0) { small } else { area == 0 },
                        "{name} output {i}: {changed:?}"
                    );
                }
                if name == "unchanged" {
                    assert!(changed.is_empty(), "{name} output {i}: {changed:?}");
                }
            }
        }
        // A new size or scale repaints in full, with the backdrop as it was.
        let (view, overlay, ..) = &mut outputs[0];
        let scene = view.render(1920, 1200, model).unwrap();
        for (w, h, s) in [(1920, 1200, 1.), (1920, 1200, 1.25)] {
            let changed = overlay.update(&mut *renderer, &scene, (w, h, s), Some((0., 1.)));
            assert_eq!(changed.unwrap(), [Damage::full(w, h)]);
        }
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
        let scene = view.render(1280, 960, default_model()).unwrap();
        assert!(!scene.primitives.is_empty());
    }

    /// A real font file from the system, standing in for Commissioner (which is not committed).
    fn system_font() -> Option<(Vec<u8>, String)> {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        db.faces().find_map(|face| match &face.source {
            fontdb::Source::File(path) => {
                Some((std::fs::read(path).ok()?, face.families.first()?.0.clone()))
            }
            _ => None,
        })
    }

    #[test]
    fn shell_faces_are_taken_only_when_owned_safe_and_the_expected_family() {
        use std::os::unix::fs::PermissionsExt;
        let Some((bytes, family)) = system_font() else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("clasp-faces-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let owner = unsafe { libc::getuid() };
        let wanted = [("a.ttf", family.as_str()), ("b.ttf", "No Such Family")];
        let pick = |wanted: &[(&str, &str)]| {
            accepted_faces(&dir, owner, wanted)
                .into_iter()
                .map(|(path, _)| path.file_name().unwrap().to_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        assert!(pick(&wanted).is_empty(), "missing files");
        std::fs::write(dir.join("a.ttf"), &bytes).unwrap();
        std::fs::write(dir.join("b.ttf"), &bytes).unwrap();
        assert_eq!(pick(&wanted), ["a.ttf"], "wrong family is refused");
        std::fs::set_permissions(dir.join("a.ttf"), std::fs::Permissions::from_mode(0o664))
            .unwrap();
        assert!(pick(&wanted).is_empty(), "group-writable is refused");
        std::fs::set_permissions(dir.join("a.ttf"), std::fs::Permissions::from_mode(0o644))
            .unwrap();
        assert!(
            accepted_faces(&dir, owner + 1, &wanted).is_empty(),
            "foreign owner"
        );
        std::fs::write(dir.join("a.ttf"), b"not a font at all").unwrap();
        assert!(pick(&wanted).is_empty(), "garbage bytes");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_listed_file_without_the_family_is_skipped_and_none_confirmed_is_none() {
        let Some((bytes, family)) = system_font() else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("clasp-listed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (junk, real) = (dir.join("junk.ttf"), dir.join("real.ttf"));
        std::fs::write(&junk, b"not a font").unwrap();
        std::fs::write(&real, &bytes).unwrap();
        let missing = dir.join("gone.ttf");
        assert_eq!(
            best_file(vec![missing, junk.clone(), real.clone()], &family),
            Some(real.clone())
        );
        assert_eq!(best_file(vec![real], "No Such Family"), None);
        assert_eq!(best_file(vec![junk], &family), None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn faces_fall_back_without_the_text_face() {
        let (faces, files) = faces_from(Vec::new());
        assert!(files.is_empty());
        assert!(!faces.0.is_empty());
        // The display face alone is never handed to Bead: it would hide every system font.
        let alone = vec![(PathBuf::from("/x/Commissioner-Display.ttf"), Vec::new())];
        assert!(faces_from(alone).1.is_empty());
    }

    #[test]
    fn a_vanished_font_file_still_draws() {
        let Some((bytes, _)) = system_font() else {
            return;
        };
        let path = std::env::temp_dir().join(format!("clasp-vanish-{}.ttf", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        let mut view = View::lock(
            package(&crate::ui_root(), false).unwrap(),
            crate::appearance::palette(None),
            vec![path.clone()],
        )
        .unwrap();
        // A fresh renderer per draw: a long-lived one keeps its font system until a resource changes.
        let draw = |view: &mut View, minute: &str| -> Result<Vec<u8>, Box<dyn Error>> {
            let mut renderer = bead_render::renderer(bead_render::RendererKind::Cpu)?;
            let mut model = default_model();
            model.insert("minute".into(), Value::Text(minute.into()));
            let scene = view.render(400, 300, model)?;
            rasterize(&mut *renderer, &scene, 400, 300, 1.)
        };
        draw(&mut view, "01").unwrap();
        std::fs::remove_file(&path).unwrap();
        // A failed frame would turn the output unhealthy and refuse unlock.
        draw(&mut view, "02").unwrap();
    }

    #[test]
    fn a_view_made_with_a_missing_font_file_still_draws() {
        let mut view = View::lock(
            package(&crate::ui_root(), false).unwrap(),
            crate::appearance::palette(None),
            vec![std::env::temp_dir().join("clasp-no-such-font.ttf")],
        )
        .unwrap();
        let draw = |view: &mut View| -> Result<Vec<u8>, Box<dyn Error>> {
            let mut renderer = bead_render::renderer(bead_render::RendererKind::Cpu)?;
            let scene = view.render(400, 300, default_model())?;
            rasterize(&mut *renderer, &scene, 400, 300, 1.)
        };
        draw(&mut view).unwrap();
    }
}
