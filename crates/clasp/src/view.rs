//! Minimal Bead/Luau lock view. Authentication bytes never enter this module.

use bead_core::Value;
use bead_render::{Palette, Rect, Scene};
use bead_ui::Session;
use std::{
    collections::BTreeMap,
    error::Error,
    path::{Path, PathBuf},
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
    ("focus", ModelType::Number),
    ("active", ModelType::Bool),
    ("scale", ModelType::Number),
    ("can_restart", ModelType::Bool),
    ("can_power", ModelType::Bool),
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
}

impl View {
    pub fn new(root: PathBuf, palette: Palette) -> Result<Self, Box<dyn Error>> {
        bead_ui::plugins::configure(
            &root,
            bead_ui::plugins::Config {
                system: Vec::new(),
                user: None,
                state: None,
            },
        );
        let size = (1200, 800);
        let mut session = Session::new(
            root.clone(),
            Path::new("main.luau").to_path_buf(),
            root.join("../assets/palette.json"),
            palette,
            blank(size.0, size.1),
        );
        session.restore_on_start(default_model());
        session.set_viewport(size.0, size.1);
        let scene = session.reload()?;
        session.check_sources()?;
        session.commit(scene.clone());
        Ok(Self {
            session,
            scene,
            viewport: size,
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
        let model = checked_model(model)?;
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
        width: width as f32,
        slide: None,
        primitives: Vec::new(),
        offset: (0., 0.),
        bounds: Rect::new(0., 0., width as f32, height as f32),
    }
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
        ("focus".into(), Value::Number(0.)),
        ("active".into(), Value::Bool(true)),
        ("scale".into(), Value::Number(1.)),
        ("can_restart".into(), Value::Bool(false)),
        ("can_power".into(), Value::Bool(false)),
        ("mode".into(), Value::Text("bedtime".into())),
    ])
}

fn checked_model(
    model: BTreeMap<String, Value>,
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
            Value::Number(number) if key == "focus" && !(0.0..=3.0).contains(number) => {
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
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_editable_nodes_and_pearl_stays_fixed_on_error_and_caps() {
        let mut view = View::new(crate::ui_root(), crate::appearance::palette(None)).unwrap();
        let mut model = default_model();
        model.remove("mode");
        model.insert("scale".into(), Value::Number(1.5));
        view.render(1280, 960, model.clone()).unwrap();
        let pearl = "lock-frame.lower-lock-bar.auth-controls.password-pearl";
        let before = view
            .session
            .paint_bounds(pearl)
            .expect("password pearl must be drawn");
        assert!(before.w > 200. && before.h >= 60.);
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
}
