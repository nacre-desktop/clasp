// SPDX-License-Identifier: GPL-3.0-only
//! Screen-reader tree over AccessKit/AT-SPI. It publishes roles, labels and a
//! character count; secret bytes, bullets and key events never enter it.
use accesskit::{Action, ActionRequest, Live, Node, NodeId, Role, TreeUpdate};
use bead_ui::accessibility::id;
use smithay_client_toolkit::reexports::calloop::ping::Ping;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

/// Public state the tree patch and the announcements derive from.
#[derive(Clone, Default, PartialEq)]
pub struct State {
    pub window: &'static str,
    /// Last path component of the focused view node.
    pub focus: &'static str,
    pub prompt: String,
    pub count: usize,
    /// Echo-on answer (user name, OTP) or message shown in the pearl; `None` for a secret.
    pub visible: Option<String>,
    pub username: Option<String>,
    pub caps: bool,
    pub layout: String,
    pub status: String,
    pub session: String,
}

pub struct A11y {
    adapter: accesskit_unix::Adapter,
    initial: Arc<Mutex<Option<TreeUpdate>>>,
    /// Set while an AT holds the tree; the greeting waits for it, since
    /// updates before activation never reach the bus.
    active: Arc<AtomicBool>,
    greeted: bool,
    actions: mpsc::Receiver<(u64, bool)>,
    prev: Option<(State, String)>,
    seq: u64,
}

struct Activation(Arc<Mutex<Option<TreeUpdate>>>, Arc<AtomicBool>);
impl accesskit::ActivationHandler for Activation {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        self.1.store(true, Ordering::Relaxed);
        self.0.lock().ok()?.clone()
    }
}
struct Actions(mpsc::Sender<(u64, bool)>, Ping);
impl accesskit::ActionHandler for Actions {
    fn do_action(&mut self, request: ActionRequest) {
        if let Some(click) = accepted(&request) {
            let _ = self.0.send((request.target_node.0, click));
            self.1.ping();
        }
    }
}
/// Focus (`false`) and Click (`true`) only; SetValue and everything else is dropped.
fn accepted(request: &ActionRequest) -> Option<bool> {
    match request.action {
        Action::Focus => Some(false),
        Action::Click => Some(true),
        _ => None,
    }
}
struct Deactivation(Arc<AtomicBool>);
impl accesskit::DeactivationHandler for Deactivation {
    fn deactivate_accessibility(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

/// Off with the kill switch or without a session bus, so a bare session never
/// starts the zbus thread. accesskit_unix publishes nothing unless an AT is enabled.
pub fn enabled(flag: bool) -> bool {
    flag && !killed(std::env::var_os("CLASP_NO_ACCESSIBILITY").as_deref()) && {
        std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some()
            || std::env::var_os("XDG_RUNTIME_DIR")
                .is_some_and(|dir| std::path::Path::new(&dir).join("bus").exists())
    }
}
/// Asks org.a11y.Status once, off-thread like power.rs; any error means off.
/// shortcut: a screen reader enabled while already locked is picked up at the next lock.
pub fn status(wake: Ping) -> mpsc::Receiver<bool> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let out = std::process::Command::new("busctl")
            .args([
                "--user",
                "--timeout=2",
                "get-property",
                "org.a11y.Bus",
                "/org/a11y/bus",
                "org.a11y.Status",
                "IsEnabled",
            ])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output();
        let _ = tx.send(out.is_ok_and(|o| o.status.success() && is_on(&o.stdout)));
        wake.ping();
    });
    rx
}
/// Only `b true` enables; garbage and empty output do not.
fn is_on(stdout: &[u8]) -> bool {
    stdout.trim_ascii() == b"b true"
}
fn killed(value: Option<&std::ffi::OsStr>) -> bool {
    value == Some(std::ffi::OsStr::new("1"))
}

/// The last path component of the view node an action targets.
pub fn target(nodes: &[bead_ui::Node], target: u64) -> Option<&str> {
    nodes
        .iter()
        .find(|n| id(&n.id).0 == target)
        .map(|n| key(&n.id))
}
fn key(path: &str) -> &str {
    path.rsplit('.').next().unwrap_or(path)
}

impl A11y {
    pub fn new(wake: Ping) -> Self {
        let initial = Arc::new(Mutex::new(None));
        let active = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let mut adapter = accesskit_unix::Adapter::new(
            Activation(initial.clone(), active.clone()),
            Actions(tx, wake),
            Deactivation(active.clone()),
        );
        adapter.update_window_focus_state(true);
        Self {
            adapter,
            initial,
            active,
            greeted: false,
            actions: rx,
            prev: None,
            seq: 0,
        }
    }
    /// Pending (target node id, click) requests; Focus requests carry `false`.
    pub fn actions(&mut self) -> Vec<(u64, bool)> {
        self.actions.try_iter().collect()
    }
    pub fn publish(&mut self, mut tree: TreeUpdate, nodes: &[bead_ui::Node], state: State) {
        let focus = patch(&mut tree, nodes, &state);
        let active = self.active.load(Ordering::Relaxed);
        let greet = active && !self.greeted;
        // The first publish can become the AT's initial tree, which announces nothing.
        self.greeted = active && self.prev.is_some();
        let messages = announcements(self.prev.as_ref(), &state, &focus, greet);
        self.prev = Some((state, focus));
        for (text, assertive) in messages {
            self.seq += 1;
            // A fresh id per message, so a repeated text is announced again.
            let node_id = id(&format!("announce-{}", self.seq));
            let mut node = Node::new(Role::Status);
            node.set_label(text);
            node.set_live(if assertive {
                Live::Assertive
            } else {
                Live::Polite
            });
            tree.nodes.push((node_id, node));
            if let Some((_, root)) = tree.nodes.iter_mut().find(|(i, _)| *i == NodeId(1)) {
                root.push_child(node_id);
            }
        }
        if let Ok(mut initial) = self.initial.lock() {
            *initial = Some(tree.clone());
        }
        self.adapter.update_if_active(|| tree);
    }
}

/// Patch Bead's tree by node id: the pearls become input roles with Focus only
/// and no text runs, so no Text or EditableText interface exists on the bus.
/// Returns the focused control's spoken label.
fn patch(tree: &mut TreeUpdate, nodes: &[bead_ui::Node], state: &State) -> String {
    let mut focus = String::new();
    for view in nodes {
        let key = key(&view.id);
        let node_id = id(&view.id);
        let Some((_, node)) = tree.nodes.iter_mut().find(|(i, _)| *i == node_id) else {
            continue;
        };
        match key {
            "password-pearl" => {
                node.clear_actions();
                node.add_action(Action::Focus);
                let prompt = state.prompt.trim().trim_end_matches(':').trim();
                node.set_label(if prompt.is_empty() {
                    "Password"
                } else {
                    prompt
                });
                node.clear_description();
                if let Some(text) = &state.visible {
                    node.set_role(Role::TextInput);
                    node.set_value(text.clone());
                } else {
                    node.set_role(Role::PasswordInput);
                    node.set_description(format!("{} characters", state.count));
                }
            }
            "username" => {
                node.clear_actions();
                node.add_action(Action::Focus);
                node.set_role(Role::TextInput);
                node.set_label("User name");
                node.set_value(state.username.clone().unwrap_or_default());
            }
            _ => (),
        }
        if key == state.focus {
            tree.focus = node_id;
            let role = match node.role() {
                Role::PasswordInput => "password field",
                Role::TextInput => "text field",
                _ => "button",
            };
            focus = format!(
                "{}, {role}",
                node.label().unwrap_or_default().trim_end_matches('.')
            );
        }
    }
    focus
}

fn announcements(
    prev: Option<&(State, String)>,
    state: &State,
    focus: &str,
    greet: bool,
) -> Vec<(String, bool)> {
    let Some((prev, prev_focus)) = prev else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if greet {
        out.push((format!("{}. {focus}", state.window), false));
    }
    let status = state.status != prev.status && !state.status.is_empty();
    // Orca speaks focus moves itself. Counts are announced per keystroke (the
    // description alone is not re-read); an echo-on field speaks its public character.
    fn typed(s: &State) -> Option<&str> {
        match s.focus {
            "username" => s.username.as_deref(),
            "password-pearl" => s.visible.as_deref(),
            _ => None,
        }
    }
    if focus == prev_focus {
        let (n, m) = match (typed(state), typed(prev)) {
            (Some(now), Some(before)) if now.chars().count() == before.chars().count() + 1 => {
                out.push((now.chars().last().unwrap_or(' ').to_string(), false));
                return out;
            }
            (Some(now), Some(before)) => (now.chars().count(), before.chars().count()),
            _ => (state.count, prev.count),
        };
        // One character or one Backspace; a cleared or submitted field says nothing.
        if (n == m + 1 || n + 1 == m) && !status {
            out.push((
                if n == 0 {
                    "empty".to_owned()
                } else {
                    n.to_string()
                },
                false,
            ));
        }
    }
    if state.caps != prev.caps {
        out.push((
            format!("Caps Lock {}", if state.caps { "on" } else { "off" }),
            false,
        ));
    }
    if state.layout != prev.layout {
        out.push((format!("Keyboard layout {}", state.layout), false));
    }
    if state.session != prev.session && !state.session.is_empty() {
        out.push((format!("Session {}", state.session), false));
    }
    if status {
        out.push((state.status.clone(), true));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_true_enables() {
        assert!(is_on(b"b true\n"));
        assert!(!is_on(b"b false\n") && !is_on(b"garbage") && !is_on(b""));
    }

    #[test]
    fn kill_switch_disables() {
        assert!(killed(Some("1".as_ref())));
        assert!(!killed(Some("0".as_ref())) && !killed(None));
        // SAFETY: single test touching this variable.
        unsafe { std::env::set_var("CLASP_NO_ACCESSIBILITY", "1") };
        assert!(!enabled(true));
    }
    use crate::view::View;
    use bead_core::Value;
    use std::collections::BTreeMap;

    const CANARY: &str = "Ж7Ω-canary";

    fn lock_state(count: usize) -> State {
        State {
            window: "Screen locked",
            focus: "password-pearl",
            prompt: "Password".into(),
            count,
            layout: "English (US)".into(),
            ..State::default()
        }
    }

    fn texts(node: &Node) -> String {
        format!(
            "{}|{}|{}",
            node.label().unwrap_or_default(),
            node.value().unwrap_or_default(),
            node.description().unwrap_or_default()
        )
    }

    fn assert_no_secret_text(tree: &TreeUpdate) {
        for (_, node) in &tree.nodes {
            let text = texts(node);
            assert!(
                !text.contains(CANARY) && !text.contains('●') && !text.contains('•'),
                "secret-derived text reached the tree: {text:?}"
            );
            assert!(node.character_lengths().is_empty(), "text runs in {text:?}");
        }
    }

    fn node<'a>(tree: &'a TreeUpdate, nodes: &[bead_ui::Node], key: &str) -> &'a Node {
        let view = nodes.iter().find(|n| super::key(&n.id) == key).unwrap();
        &tree
            .nodes
            .iter()
            .find(|(i, _)| *i == id(&view.id))
            .unwrap()
            .1
    }

    #[test]
    fn lock_password_node_is_a_counted_password_input_without_text() {
        let mut secret = crate::secret::SecretBuffer::new(64).unwrap();
        for ch in CANARY.chars() {
            secret.push_codepoint(ch as u32);
        }
        let count = secret.char_count();
        let mut view = View::new(
            crate::view::package(&crate::ui_root(), false).unwrap(),
            crate::appearance::palette(None),
        )
        .unwrap();
        let model = BTreeMap::from([
            ("bullets".into(), Value::Number(count as f64)),
            ("prompt".into(), Value::Text("Password:".into())),
            ("layout_count".into(), Value::Number(2.)),
            ("can_restart".into(), Value::Bool(true)),
            ("can_power".into(), Value::Bool(true)),
        ]);
        view.render(1280, 960, model).unwrap();
        let mut tree = view.accessibility_tree();
        let focus = patch(&mut tree, view.nodes(), &lock_state(count));
        assert_eq!(focus, "Password, password field");
        assert_eq!(tree.nodes[0].1.label(), Some("Screen locked"));
        let pearl = node(&tree, view.nodes(), "password-pearl");
        assert_eq!(pearl.role(), Role::PasswordInput);
        assert_eq!(
            pearl.description(),
            Some(format!("{count} characters").as_str())
        );
        assert_eq!(pearl.value(), None);
        assert!(pearl.supports_action(Action::Focus));
        assert!(!pearl.supports_action(Action::Click));
        assert!(!pearl.supports_action(Action::SetValue));
        assert_eq!(
            tree.focus,
            id(&view
                .nodes()
                .iter()
                .find(|n| n.id.ends_with("password-pearl"))
                .unwrap()
                .id)
        );
        assert!(node(&tree, view.nodes(), "restart").supports_action(Action::Click));
        assert_no_secret_text(&tree);
        assert!(!view.state_summary().contains(CANARY));
    }

    #[test]
    fn greeter_visible_prompts_are_text_inputs_and_secret_prompts_are_not() {
        let mut view = View::greeter(
            crate::view::package(&crate::ui_root(), true).unwrap(),
            crate::appearance::palette(None),
        )
        .unwrap();
        let mut model = BTreeMap::from([
            ("username".into(), Value::Text("alice".into())),
            ("visible_text".into(), Value::Text("123456".into())),
            ("prompt".into(), Value::Text("One-time code:".into())),
            ("bullets".into(), Value::Number(0.)),
        ]);
        view.render(1280, 960, model.clone()).unwrap();
        let mut tree = view.accessibility_tree();
        let mut state = State {
            window: "Login",
            focus: "username",
            prompt: "One-time code:".into(),
            visible: Some("123456".into()),
            username: Some("alice".into()),
            ..State::default()
        };
        assert_eq!(
            patch(&mut tree, view.nodes(), &state),
            "User name, text field"
        );
        let pearl = node(&tree, view.nodes(), "password-pearl");
        assert_eq!(
            (pearl.role(), pearl.label(), pearl.value()),
            (Role::TextInput, Some("One-time code"), Some("123456"))
        );
        let user = node(&tree, view.nodes(), "username");
        assert_eq!(
            (user.role(), user.value()),
            (Role::TextInput, Some("alice"))
        );
        assert!(!user.supports_action(Action::SetValue) && !user.supports_action(Action::Click));

        model.insert("visible_text".into(), Value::Text(String::new()));
        model.insert("prompt".into(), Value::Text("Password: ".into()));
        model.insert("bullets".into(), Value::Number(3.));
        view.render(1280, 960, model).unwrap();
        let mut tree = view.accessibility_tree();
        state.visible = None;
        state.count = 3;
        state.focus = "password-pearl";
        state.prompt = "Password: ".into();
        assert_eq!(
            patch(&mut tree, view.nodes(), &state),
            "Password, password field"
        );
        let pearl = node(&tree, view.nodes(), "password-pearl");
        assert_eq!(
            (pearl.role(), pearl.value(), pearl.description()),
            (Role::PasswordInput, None, Some("3 characters"))
        );
        assert_no_secret_text(&tree);
    }

    #[test]
    fn announcements_follow_state_in_order() {
        let a = lock_state(0);
        let focus = "Password, password field".to_owned();
        // Nothing on the first publish (it may be the AT's initial tree) or before the
        // AT activates; the greeting comes with the next active publish.
        assert_eq!(announcements(None, &a, &focus, true), vec![]);
        assert_eq!(
            announcements(
                Some(&(a.clone(), focus.clone())),
                &lock_state(1),
                &focus,
                true
            ),
            vec![
                ("Screen locked. Password, password field".to_owned(), false),
                ("1".to_owned(), false),
            ]
        );
        // One character or Backspace announces the count; focus moves are left to the AT.
        assert_eq!(
            announcements(
                Some(&(lock_state(1), focus.clone())),
                &lock_state(2),
                &focus,
                false
            ),
            vec![("2".to_owned(), false)]
        );
        assert_eq!(
            announcements(
                Some(&(lock_state(1), focus.clone())),
                &lock_state(0),
                &focus,
                false
            ),
            vec![("empty".to_owned(), false)]
        );
        assert_eq!(
            announcements(
                Some(&(lock_state(5), focus.clone())),
                &lock_state(0),
                "Restart, button",
                false
            ),
            vec![]
        );
        let mut b = lock_state(0);
        b.caps = true;
        b.layout = "Norwegian".into();
        b.session = "Hyprland, 2 of 3".into();
        b.status = "Authentication failed. Try again.".into();
        assert_eq!(
            announcements(Some(&(lock_state(5), focus.clone())), &b, &focus, false),
            vec![
                ("Caps Lock on".to_owned(), false),
                ("Keyboard layout Norwegian".to_owned(), false),
                ("Session Hyprland, 2 of 3".to_owned(), false),
                (b.status.clone(), true),
            ]
        );
        // Echo-on fields speak the typed public character, Backspace the count.
        let user = |name: &str| State {
            focus: "username",
            username: Some(name.into()),
            ..lock_state(0)
        };
        let f = "User name, text field";
        assert_eq!(
            announcements(Some(&(user("al"), f.into())), &user("ali"), f, false),
            vec![("i".to_owned(), false)]
        );
        assert_eq!(
            announcements(Some(&(user("ali"), f.into())), &user("al"), f, false),
            vec![("2".to_owned(), false)]
        );
        assert_eq!(
            announcements(Some(&(user("a"), f.into())), &user(""), f, false),
            vec![("empty".to_owned(), false)]
        );
        assert_eq!(
            announcements(Some(&(user("alice"), f.into())), &user(""), f, false),
            vec![]
        );
    }

    #[test]
    fn only_focus_and_click_actions_are_accepted() {
        let request = |action, data| ActionRequest {
            action,
            target_tree: accesskit::TreeId::ROOT,
            target_node: NodeId(7),
            data,
        };
        assert_eq!(accepted(&request(Action::Focus, None)), Some(false));
        assert_eq!(accepted(&request(Action::Click, None)), Some(true));
        assert_eq!(
            accepted(&request(
                Action::SetValue,
                Some(accesskit::ActionData::Value("x".into()))
            )),
            None
        );
        assert_eq!(accepted(&request(Action::ReplaceSelectedText, None)), None);
        assert!(killed(Some(std::ffi::OsStr::new("1"))));
        assert!(!killed(None));
        assert!(!enabled(false));
    }
}
