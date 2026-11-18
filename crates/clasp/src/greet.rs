// SPDX-License-Identifier: GPL-3.0-only
//! Cage-hosted xdg greeter; greetd alone owns login and session creation.
use crate::{
    a11y::{self, A11y},
    appearance::{self, Backdrop},
    greet_ipc::{Client, Event},
    keyboard::{Key, Keyboard},
    pam::PromptStyle,
    secret::SecretBuffer,
    sessions::{self, Session},
    view::View,
};
use bead_core::Value;
use bead_render::{Renderer, RendererKind};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    output::{OutputHandler, OutputState},
    reexports::{
        calloop::{EventLoop, ping::Ping},
        calloop_wayland_source::WaylandSource,
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{Capability, SeatHandler, SeatState},
    shell::{
        WaylandSurface,
        xdg::{
            XdgShell,
            window::{Window, WindowConfigure, WindowDecorations, WindowHandler},
        },
    },
    shm::{Shm, ShmHandler, slot::SlotPool},
};
use std::{
    collections::BTreeMap,
    io,
    os::unix::net::UnixStream,
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};
use zeroize::{Zeroize, Zeroizing};

use wayland_client::{
    Connection, QueueHandle, WEnum,
    globals::registry_queue_init,
    protocol::{wl_keyboard, wl_output, wl_seat, wl_surface},
};

#[derive(Debug)]
pub struct NoUsableFont;
impl std::fmt::Display for NoUsableFont {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("no usable font found")
    }
}
impl std::error::Error for NoUsableFont {}

type Reply = (Client, io::Result<Outcome>);
const EXPIRED_PASSWORD_HINT: &str = "Password expired. Change it on tty2 (Ctrl+Alt+F2).";
fn take_retry(user: &mut Option<String>, now: Instant, after: Instant) -> Option<String> {
    if now >= after { user.take() } else { None }
}
fn text_blocked(busy: bool, retry_scheduled: bool, now: Instant, retry_after: Instant) -> bool {
    busy || retry_scheduled || now < retry_after
}
// A poisoned client fails every later request; greetd opens a fresh socket and session only for
// a new greeter process (DESIGN section 4), so the greeter exits non-zero. An accepted
// start_session never poisons, and an auth_error (Denied) retries in place.
fn connection_lost(client: &Client, result: &io::Result<Outcome>) -> bool {
    client.poisoned() || matches!(result, Ok(Outcome::Cancelled(false)))
}
const RESTART_DELAY: Duration = Duration::from_secs(2);
const AUTH_TIMEOUT: Duration = Duration::from_secs(120);
// Echo-on answers (user names, OTPs) are mirrored for display only. The cap plus one 4-byte char
// fits the preallocation, so typing never reallocates and leaves no unwiped copy behind.
const VISIBLE_MAX: usize = 508;
fn visible_answer() -> Zeroizing<String> {
    Zeroizing::new(String::with_capacity(VISIBLE_MAX + 4))
}
// Clear (Tab, layout, new prompt, focus loss) and cancel.
fn wipe_answer(input: &mut SecretBuffer, visible: &mut String) {
    input.clear();
    visible.zeroize();
}
fn submit_answer(input: &mut SecretBuffer, visible: &mut String) -> io::Result<SecretBuffer> {
    let answer = std::mem::replace(input, SecretBuffer::new(1024)?);
    visible.zeroize();
    Ok(answer)
}
// An AT request mid-answer would wipe it and send the next keys to the clear username field
// (C0030 R2-1), so while an answer is typed only the user's own keys (Tab, Escape) move focus.
fn a11y_focus(node: Option<&str>, answer: &SecretBuffer) -> Option<u32> {
    if !answer.as_bytes().is_empty() {
        return None;
    }
    match node? {
        "password-pearl" => Some(0),
        "layout-toggle" => Some(1),
        "restart" => Some(2),
        "poweroff" => Some(3),
        "username" => Some(4),
        "session-picker" => Some(5),
        _ => None,
    }
}
enum Outcome {
    Auth(Event),
    Started(bool),
    Cancelled(bool),
}
struct NativeKeyboard;
struct App {
    registry: RegistryState,
    seats: SeatState,
    outputs: OutputState,
    shm: Shm,
    window: Window,
    pool: SlotPool,
    renderer: Box<dyn Renderer>,
    view: View,
    palette: bead_render::Palette,
    backdrop: Option<Backdrop>,
    wallpaper: Option<appearance::Wallpaper>,
    size: (u32, u32),
    dirty: bool,
    pending_frame: bool,
    exit: bool,
    close_requested: bool,
    keyboards: Vec<(wl_seat::WlSeat, wl_keyboard::WlKeyboard)>,
    keyboard: Option<Keyboard>,
    input: SecretBuffer,
    username: String,
    visible: Zeroizing<String>,
    prompt: String,
    status: String,
    expired_password: bool,
    style: Option<PromptStyle>,
    focus: u32,
    picker: bool,
    sessions: Vec<Session>,
    selected: usize,
    launching: bool,
    client: Option<Client>,
    pending: Option<Receiver<Reply>>,
    cancelling: bool,
    remote_cancel: Option<Receiver<io::Result<()>>>,
    retry: Instant,
    retry_user: Option<String>,
    retrying: bool,
    restart_at: Option<Instant>,
    auth_started: Option<Instant>,
    power_caps: Receiver<(bool, bool)>,
    can_power: (bool, bool),
    power_result: Option<Receiver<&'static str>>,
    confirm: Option<u32>,
    last_clock: libc::time_t,
    a11y: Option<A11y>,
    wake: Ping,
}
fn connect() -> io::Result<Client> {
    let path =
        std::env::var_os("GREETD_SOCK").ok_or_else(|| io::Error::other("missing greetd socket"))?;
    Client::new(UnixStream::connect(path)?)
}
// Run before creating threads or invoking fontconfig/Bead. The greeter has no
// user configuration, font cache, or appearance lookup in a home directory.
pub fn run(accessibility: bool) -> Result<(), Box<dyn std::error::Error>> {
    if unsafe { libc::getuid() } == 0 {
        return Err("root greeter refused".into());
    }
    for (key, value) in [
        ("PATH", "/usr/local/bin:/usr/bin:/bin"),
        ("HOME", "/nonexistent"),
        ("XDG_CONFIG_HOME", "/nonexistent"),
        ("XDG_CACHE_HOME", "/nonexistent"),
        ("XDG_DATA_HOME", "/nonexistent"),
        ("XDG_STATE_HOME", "/nonexistent"),
        ("XDG_CONFIG_DIRS", "/etc/xdg"),
        ("XDG_DATA_DIRS", "/usr/local/share:/usr/share"),
        ("FONTCONFIG_FILE", "/etc/fonts/fonts.conf"),
        ("FONTCONFIG_PATH", "/etc/fonts"),
    ] {
        // main dispatch reaches this before any other application thread exists.
        unsafe {
            std::env::set_var(key, value);
        }
    }
    ensure_usable_font()?;
    let ui_root = system_ui()?;
    let client = connect()?;
    let conn = Connection::connect_to_env()?;
    let (globals, queue) = registry_queue_init(&conn)?;
    let qh = queue.handle();
    let mut event_loop: EventLoop<App> = EventLoop::try_new()?;
    let wake = crate::lock::wake_source(&event_loop.handle())?;
    let minute = crate::lock::minute_timer(&event_loop.handle())?;
    let compositor = CompositorState::bind(&globals, &qh)?;
    let shell = XdgShell::bind(&globals, &qh)?;
    let window = shell.create_window(compositor.create_surface(&qh), WindowDecorations::None, &qh);
    window.set_title("Clasp login");
    window.set_app_id("org.nacre.Clasp");
    window.set_fullscreen(None);
    window.commit();
    let shm = Shm::bind(&globals, &qh)?;
    let (palette, wallpaper) = appearance::greeter();
    let now = Instant::now();
    let sessions = sessions::discover();
    let selected = sessions
        .iter()
        .position(|s| s.unsupported.is_none())
        .unwrap_or(0);
    let mut app = App {
        registry: RegistryState::new(&globals),
        seats: SeatState::new(&globals, &qh),
        outputs: OutputState::new(&globals, &qh),
        pool: SlotPool::new(4096, &shm)?,
        shm,
        window,
        renderer: bead_render::renderer(RendererKind::Cpu)?,
        view: View::greeter(crate::view::package(&ui_root, true)?, palette.clone())?,
        palette,
        wallpaper,
        backdrop: None,
        size: (0, 0),
        dirty: true,
        pending_frame: false,
        exit: false,
        close_requested: false,
        keyboards: vec![],
        keyboard: None,
        input: SecretBuffer::new(1024)?,
        username: String::new(),
        visible: visible_answer(),
        prompt: "Username".into(),
        status: String::new(),
        expired_password: false,
        style: None,
        focus: 4,
        picker: false,
        sessions,
        selected,
        launching: false,
        client: Some(client),
        pending: None,
        cancelling: false,
        remote_cancel: None,
        retry: now,
        retry_user: None,
        retrying: false,
        restart_at: None,
        auth_started: None,
        power_caps: crate::power::capabilities(wake.clone()),
        can_power: (false, false),
        power_result: None,
        confirm: None,
        last_clock: crate::lock::clock_minute(),
        a11y: a11y::enabled(accessibility).then(|| A11y::new(wake.clone())),
        wake,
    };
    WaylandSource::new(conn.clone(), queue).insert(event_loop.handle())?;
    let mut timeout = None;
    while !app.exit {
        crate::lock::arm_minute(&minute, app.last_clock);
        event_loop.dispatch(timeout, &mut app)?;
        timeout = app.tick(&qh)?;
        conn.flush()?;
    }
    app.input.clear();
    Ok(())
}

fn ensure_usable_font() -> Result<(), NoUsableFont> {
    crate::view::has_usable_fonts()
        .then_some(())
        .ok_or(NoUsableFont)
}
impl App {
    fn busy(&self) -> bool {
        self.pending.is_some() || self.cancelling
    }
    fn focusable(&self, index: u32) -> bool {
        match index {
            0 => self.style.is_some(),
            1 => self.keyboard.as_ref().is_some_and(|k| k.layout_count() > 1),
            2 => self.can_power.0,
            3 => self.can_power.1,
            4 | 5 => true,
            _ => false,
        }
    }
    /// Screen-reader Focus/Click requests take the keyboard path; Click never
    /// reaches a text pearl, so no request can submit an answer.
    fn a11y_actions(&mut self) {
        let Some(actions) = self.a11y.as_mut().map(A11y::actions) else {
            return;
        };
        for (target, click) in actions {
            let Some(index) = a11y_focus(a11y::target(self.view.nodes(), target), &self.input)
            else {
                continue;
            };
            self.key(Key::Focus(index));
            if click && index != 0 && index != 4 && self.focus == index && !self.picker {
                self.key(Key::Enter);
            }
        }
    }
    fn request(&mut self, op: impl FnOnce(&mut Client) -> io::Result<Outcome> + Send + 'static) {
        if self.busy() {
            return;
        }
        if let Some(mut client) = self.client.take() {
            let (tx, rx) = mpsc::channel();
            self.pending = Some(rx);
            let wake = self.wake.clone();
            std::thread::spawn(move || {
                let result = op(&mut client);
                let _ = tx.send((client, result));
                wake.ping();
            });
        }
    }
    fn cancel(&mut self) {
        self.auth_started = None;
        self.expired_password = false;
        wipe_answer(&mut self.input, &mut self.visible);
        self.style = None;
        self.prompt = "Username".into();
        self.focus = 4;
        self.picker = false;
        self.confirm = None;
        if let Some(k) = &mut self.keyboard {
            k.reset();
        }
        if self.pending.is_some() && !self.cancelling {
            // Context is global in greetd. Request cancellation on a second
            // connection (it can wait for busy PAM); consume the first reply.
            let (tx, rx) = mpsc::channel();
            self.remote_cancel = Some(rx);
            self.cancelling = true;
            let wake = self.wake.clone();
            std::thread::spawn(move || {
                let result = connect().and_then(|mut c| c.cancel_remote());
                let _ = tx.send(result);
                wake.ping();
            });
        } else if !self.cancelling {
            self.request(|c| Ok(Outcome::Cancelled(c.cancel().is_ok())));
            self.cancelling = true;
        }
        self.dirty = true;
    }
    fn failure(&mut self) {
        self.launching = false;
        self.retry_user = None;
        self.retrying = false;
        self.cancel();
        self.retry = Instant::now() + Duration::from_secs(1);
        self.status = "Login failed. Check your details and try again.".into();
    }
    fn key(&mut self, key: Key) {
        // start_session commits the handoff; greetd cannot cancel a scheduled
        // session. Consume its reply before allowing any further login action.
        // A lost greetd connection only waits to exit.
        if self.launching || self.restart_at.is_some() {
            return;
        }
        if text_blocked(
            self.busy(),
            self.retry_user.is_some(),
            Instant::now(),
            self.retry,
        ) && matches!(key, Key::Character(_) | Key::Backspace | Key::Clear)
        {
            return;
        }
        match key {
            Key::Escape => {
                self.retry_user = None;
                self.retrying = false;
                self.cancel();
                self.status.clear();
            }
            Key::Tab(reverse) if self.picker => {
                if !self.sessions.is_empty() {
                    self.selected = (self.selected
                        + self.sessions.len()
                        + if reverse { self.sessions.len() - 1 } else { 1 })
                        % self.sessions.len();
                }
            }
            Key::Tab(reverse) => {
                let mut next = self.focus;
                loop {
                    next = (next + if reverse { 5 } else { 1 }) % 6;
                    if self.focusable(next) {
                        break;
                    }
                }
                self.key(Key::Focus(next));
            }
            Key::Focus(index) if !self.picker && self.focusable(index) => {
                wipe_answer(&mut self.input, &mut self.visible);
                self.confirm = None;
                self.focus = index;
            }
            Key::Layout => {
                wipe_answer(&mut self.input, &mut self.visible);
                if let Some(k) = &mut self.keyboard {
                    k.switch_layout();
                }
            }
            Key::Enter if self.picker => {
                self.picker = false;
                self.focus = 5;
                self.status = self
                    .sessions
                    .get(self.selected)
                    .and_then(|s| s.unsupported.clone())
                    .unwrap_or_default();
            }
            Key::Enter if self.focus == 5 => {
                self.cancel();
                self.picker = true;
                self.focus = 5;
            }
            Key::Enter if self.focus == 1 => {
                wipe_answer(&mut self.input, &mut self.visible);
                if let Some(k) = &mut self.keyboard {
                    k.switch_layout();
                }
            }
            Key::Enter if self.focus == 2 || self.focus == 3 => {
                self.input.clear();
                if self.confirm == Some(self.focus) {
                    self.power_result =
                        Some(crate::power::request(self.focus == 2, self.wake.clone()));
                    self.confirm = None;
                } else {
                    self.confirm = Some(self.focus);
                    self.status = "Enter confirms power action · Escape cancels".into();
                }
            }
            // The greeter keeps its one-character Backspace for Ctrl+Backspace too.
            Key::Backspace | Key::Clear if !self.busy() => {
                if self.focus == 4 {
                    if self.style.is_some() {
                        self.cancel();
                    }
                    self.username.pop();
                } else if self.focus == 0 {
                    self.input.backspace();
                    if self.style == Some(PromptStyle::Visible) {
                        self.visible.pop();
                    }
                }
            }
            Key::Character(codepoint) if !self.busy() => {
                if self.focus == 4 {
                    if self.style.is_some() {
                        self.cancel();
                    }
                    if self.username.len() < 128
                        && let Some(ch) = char::from_u32(codepoint)
                    {
                        self.username.push(ch);
                    }
                } else if self.focus == 0
                    && matches!(self.style, Some(PromptStyle::Secret | PromptStyle::Visible))
                    && (self.style != Some(PromptStyle::Visible)
                        || self.visible.len() < VISIBLE_MAX)
                    && self.input.push_codepoint(codepoint)
                    && self.style == Some(PromptStyle::Visible)
                    && let Some(ch) = char::from_u32(codepoint)
                {
                    self.visible.push(ch);
                }
            }
            Key::Enter
                if !self.busy() && self.retry_user.is_none() && Instant::now() >= self.retry =>
            {
                if self.focus == 4 && !self.username.is_empty() {
                    if self
                        .sessions
                        .get(self.selected)
                        .is_none_or(|s| s.unsupported.is_some())
                    {
                        self.status = "Choose a supported session first".into();
                    } else {
                        let username = self.username.clone();
                        self.auth_started = Some(Instant::now());
                        self.status = "Authenticating…".into();
                        self.request(move |c| c.create(&username).map(Outcome::Auth));
                    }
                } else if self.focus == 0 {
                    match self.style {
                        Some(PromptStyle::Info | PromptStyle::Error) => {
                            self.request(|c| c.acknowledge().map(Outcome::Auth))
                        }
                        Some(PromptStyle::Secret | PromptStyle::Visible) => {
                            if let Ok(mut input) = submit_answer(&mut self.input, &mut self.visible)
                            {
                                self.request(move |c| c.respond(&mut input).map(Outcome::Auth));
                            } else {
                                self.failure();
                            }
                        }
                        _ => (),
                    }
                }
            }
            _ => (),
        }
        self.dirty = true;
    }
    /// Returns how long the loop may sleep before the next tick.
    fn tick(
        &mut self,
        qh: &QueueHandle<Self>,
    ) -> Result<Option<Duration>, Box<dyn std::error::Error>> {
        if self.restart_at.is_some_and(|t| Instant::now() >= t) {
            return Err("greetd connection lost".into());
        }
        self.a11y_actions();
        if !self.launching
            && self
                .auth_started
                .is_some_and(|t| t.elapsed() > AUTH_TIMEOUT)
        {
            self.cancel();
            self.status = "Login timed out. Try again.".into();
        }
        if let Some(result) = self.remote_cancel.as_ref().and_then(|r| r.try_recv().ok()) {
            self.remote_cancel = None;
            if result.is_err() {
                return Err("greetd cancellation failed".into());
            }
        }
        if let Some((client, result)) = self.pending.as_ref().and_then(|r| r.try_recv().ok()) {
            self.pending = None;
            let lost = connection_lost(&client, &result);
            self.client = (!lost).then_some(client);
            if lost {
                // Show the fixed failure status briefly; no further request can be made.
                self.failure();
                self.restart_at = Some(Instant::now() + RESTART_DELAY);
            } else if !self.cancelling {
                match result {
                    Ok(Outcome::Auth(Event::Prompt(style, text))) => {
                        let retry_prompt = self.retrying;
                        self.retrying = false;
                        wipe_answer(&mut self.input, &mut self.visible);
                        self.style = Some(style);
                        self.focus = 0;
                        if style == PromptStyle::Error && expired_password_message(&text) {
                            self.expired_password = true;
                        }
                        self.prompt = display(&text, 160);
                        if !retry_prompt {
                            self.status = if matches!(style, PromptStyle::Info | PromptStyle::Error)
                            {
                                if self.expired_password {
                                    EXPIRED_PASSWORD_HINT.into()
                                } else {
                                    "Enter to acknowledge".into()
                                }
                            } else {
                                String::new()
                            };
                        }
                    }
                    Ok(Outcome::Auth(Event::Denied)) => {
                        let expired_password = self.expired_password;
                        self.expired_password = false;
                        if self.retrying {
                            self.failure();
                        } else {
                            let username = self.username.clone();
                            // The client already cancelled greetd's failed session; this one is local.
                            self.failure();
                            if expired_password {
                                self.status = EXPIRED_PASSWORD_HINT.into();
                            }
                            self.retry_user = (!username.is_empty()).then_some(username);
                        }
                    }
                    Ok(Outcome::Auth(Event::Authenticated)) => {
                        self.input.clear();
                        self.style = None;
                        // Re-read administrator entries immediately before launch.
                        let fresh = sessions::discover();
                        if let Some(old) = self.sessions.get(self.selected) {
                            if let Some(session) = fresh.into_iter().find(|s| {
                                s.name == old.name
                                    && s.command == old.command
                                    && s.env == old.env
                                    && s.unsupported.is_none()
                            }) {
                                self.launching = true;
                                self.status = "Starting session…".into();
                                self.request(move |c| {
                                    c.start(&session.command, &session.env)
                                        .map(Outcome::Started)
                                });
                            } else {
                                self.failure();
                            }
                        } else {
                            self.failure();
                        }
                    }
                    Ok(Outcome::Started(true)) => {
                        self.input.clear();
                        self.exit = true;
                    }
                    Ok(Outcome::Cancelled(true)) => (),
                    _ => self.failure(),
                }
            }
            self.dirty = true;
        }
        if self.cancelling && self.pending.is_none() && self.remote_cancel.is_none() {
            self.cancelling = false;
        }
        if !self.busy()
            && let Some(username) = take_retry(&mut self.retry_user, Instant::now(), self.retry)
        {
            self.retrying = true;
            self.auth_started = Some(Instant::now());
            self.request(move |c| c.create(&username).map(Outcome::Auth));
        }
        if self.close_requested && !self.busy() {
            self.exit = true;
        }
        if let Ok(caps) = self.power_caps.try_recv() {
            self.can_power = caps;
            self.dirty = true;
        }
        if let Some(status) = self.power_result.as_ref().and_then(|r| r.try_recv().ok()) {
            self.power_result = None;
            self.status = status.into();
            self.dirty = true;
        }
        let minute = crate::lock::clock_minute();
        if self.last_clock != minute {
            self.last_clock = minute;
            self.dirty = true;
        }
        if self.dirty && !self.pending_frame && self.size.0 > 0 {
            self.paint(qh)?;
        }
        // Replies wake the loop; only these timers are left.
        Ok(crate::lock::next_wakeup(
            Instant::now(),
            false,
            [
                self.restart_at,
                self.auth_started
                    .filter(|_| !self.launching)
                    .map(|t| t + AUTH_TIMEOUT),
                (self.retry_user.is_some() && !self.busy()).then_some(self.retry),
            ],
        ))
    }
    fn paint(&mut self, qh: &QueueHandle<Self>) -> Result<(), Box<dyn std::error::Error>> {
        let (w, h) = self.size;
        let (hour, minute, period, date) = crate::lock::clock();
        let caps = self.keyboard.as_ref().is_some_and(Keyboard::caps);
        let layout = self
            .keyboard
            .as_ref()
            .map(|k| display(&k.layout(), 64))
            .unwrap_or_else(|| "Keyboard".into());
        let session_name = self
            .sessions
            .get(self.selected)
            .map(|s| display(&s.name, 60))
            .unwrap_or_else(|| "No sessions installed".into());
        let count = if self.style == Some(PromptStyle::Secret) {
            self.input.char_count()
        } else {
            0
        };
        let mut model = BTreeMap::from([
            ("hour".into(), Value::Text(hour)),
            ("minute".into(), Value::Text(minute)),
            ("period".into(), Value::Text(period)),
            ("date".into(), Value::Text(date)),
            ("username".into(), Value::Text(self.username.clone())),
            (
                "visible_text".into(),
                Value::Text(self.visible.as_str().into()),
            ),
            ("prompt".into(), Value::Text(self.prompt.clone())),
            ("status".into(), Value::Text(self.status.clone())),
            ("focus".into(), Value::Number(self.focus as f64)),
            ("active".into(), Value::Bool(true)),
            ("scale".into(), Value::Number(1.)),
            ("caps".into(), Value::Bool(caps)),
            ("layout".into(), Value::Text(layout.clone())),
            (
                "layout_count".into(),
                Value::Number(self.keyboard.as_ref().map_or(1, Keyboard::layout_count) as f64),
            ),
            ("can_restart".into(), Value::Bool(self.can_power.0)),
            ("can_power".into(), Value::Bool(self.can_power.1)),
            ("picker".into(), Value::Bool(self.picker)),
            ("session_name".into(), Value::Text(session_name.clone())),
            (
                "session_list".into(),
                Value::Text(
                    self.sessions
                        .iter()
                        .enumerate()
                        .skip(self.selected.saturating_sub(1))
                        .take(3)
                        .map(|(i, s)| {
                            format!(
                                "{}{}{}",
                                if i == self.selected { "→ " } else { "" },
                                display(&s.name, 40),
                                s.unsupported
                                    .as_ref()
                                    .map(|r| format!(" (unsupported: {})", display(r, 50)))
                                    .unwrap_or_default()
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n"),
                ),
            ),
        ]);
        model.insert("bullets".into(), Value::Number(count as f64));
        let overlay = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
            || -> Result<_, Box<dyn std::error::Error>> {
                let scene = self.view.render(w, h, model)?;
                crate::view::rasterize(&mut *self.renderer, &scene, w, h, 1.)
            },
        ))
        .unwrap_or_else(|_| Err("view rendering failed".into()))?;
        if let Some(a11y) = &mut self.a11y {
            a11y.publish(
                self.view.accessibility_tree(),
                self.view.nodes(),
                a11y::State {
                    window: "Login",
                    focus: [
                        "password-pearl",
                        "layout-toggle",
                        "restart",
                        "poweroff",
                        "username",
                        "session-picker",
                    ][self.focus as usize % 6],
                    prompt: self.prompt.clone(),
                    count,
                    // Echo-on answers and PAM messages are public (SECURITY-REVIEW finding 4).
                    visible: (self.style.is_some() && self.style != Some(PromptStyle::Secret))
                        .then(|| self.visible.as_str().to_owned()),
                    username: Some(self.username.clone()),
                    caps,
                    layout,
                    status: self.status.clone(),
                    session: if self.picker {
                        format!(
                            "{session_name}, {} of {}",
                            self.selected + 1,
                            self.sessions.len()
                        )
                    } else {
                        String::new()
                    },
                },
            );
        }
        let (buffer, canvas) = self.pool.create_buffer(
            w as i32,
            h as i32,
            w as i32 * 4,
            wayland_client::protocol::wl_shm::Format::Xrgb8888,
        )?;
        crate::view::compose(
            canvas,
            w,
            bead_render::Damage::full(w, h),
            self.palette.get("background")?,
            self.backdrop.as_ref().map(|b| (b, 0., 1.)),
            Some(&overlay[..]),
        );
        let surface = self.window.wl_surface();
        surface.frame(
            qh,
            smithay_client_toolkit::compositor::FrameCallbackData(surface.clone()),
        );
        buffer.attach_to(surface)?;
        surface.damage_buffer(0, 0, w as i32, h as i32);
        self.window.commit();
        self.pending_frame = true;
        self.dirty = false;
        Ok(())
    }
}
impl WindowHandler for App {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window) {
        if !self.launching {
            self.cancel();
            self.close_requested = true;
        }
    }
    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &Window,
        c: WindowConfigure,
        _: u32,
    ) {
        let size = (
            c.new_size.0.map_or(1280, |n| n.get()),
            c.new_size.1.map_or(960, |n| n.get()),
        );
        if size.0 > 16384 || size.1 > 16384 || u64::from(size.0) * u64::from(size.1) > 64_000_000 {
            self.exit = true;
            return;
        }
        self.size = size;
        self.backdrop = self
            .wallpaper
            .as_ref()
            .map(|w| Backdrop::new(w, size.0, size.1));
        self.pending_frame = false;
        self.dirty = true;
    }
}
impl CompositorHandler for App {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: i32,
    ) {
        self.dirty = true;
    }
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
        self.dirty = true;
    }
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        self.pending_frame = false;
    }
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}
impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.input.clear();
    }
}
impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState,];
}
impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}
impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard {
            let k = seat.get_keyboard(qh, NativeKeyboard);
            self.keyboards.push((seat, k));
        }
    }
    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard {
            self.input.clear();
            self.keyboards.retain(|(s, k)| {
                if *s == seat {
                    k.release();
                    false
                } else {
                    true
                }
            });
            self.keyboard = None;
        }
    }
    fn remove_seat(&mut self, c: &Connection, q: &QueueHandle<Self>, s: wl_seat::WlSeat) {
        self.remove_capability(c, q, s, Capability::Keyboard);
    }
}
impl smithay_client_toolkit::dispatch2::Dispatch2<wl_keyboard::WlKeyboard, App> for NativeKeyboard {
    fn event(
        &self,
        app: &mut App,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
        match event {
            wl_keyboard::Event::Keymap {
                format: WEnum::Value(wl_keyboard::KeymapFormat::XkbV1),
                fd,
                size,
            } => {
                app.input.clear();
                app.keyboard = Keyboard::new(fd, size).ok();
            }
            wl_keyboard::Event::Leave { .. } => {
                wipe_answer(&mut app.input, &mut app.visible);
                if let Some(k) = &mut app.keyboard {
                    k.reset();
                }
            }
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                if let Some(k) = &mut app.keyboard {
                    k.modifiers(mods_depressed, mods_latched, mods_locked, group);
                }
            }
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(wl_keyboard::KeyState::Pressed),
                ..
            } => {
                if let Some(k) = &mut app.keyboard {
                    let key = k.key(key);
                    app.key(key);
                }
            }
            _ => (),
        }
        app.dirty = true;
    }
}
smithay_client_toolkit::delegate_registry!(App);
smithay_client_toolkit::delegate_dispatch2!(App);

fn display(text: &str, limit: usize) -> String {
    let mut out = String::new();
    for ch in text.chars().filter(|c| !c.is_control()) {
        if out.len() + ch.len_utf8() > limit {
            break;
        }
        out.push(ch);
    }
    out
}

fn expired_password_message(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    text.contains("password has expired")
        || text.contains("password expired")
        || text.contains("password must be changed")
        || text.contains("change password immediately")
        || text.contains("change your password immediately")
}

fn system_ui() -> io::Result<std::path::PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let root = std::path::Path::new("/usr/share/clasp");
    fn check(path: &std::path::Path) -> io::Result<()> {
        use std::os::unix::fs::MetadataExt;
        let m = std::fs::symlink_metadata(path)?;
        if m.uid() != 0 || m.mode() & 0o022 != 0 || m.file_type().is_symlink() {
            return Err(io::Error::other("untrusted greeter assets"));
        }
        if m.is_dir() {
            for entry in std::fs::read_dir(path)? {
                check(&entry?.path())?;
            }
        } else if !m.is_file() {
            return Err(io::Error::other("invalid greeter asset"));
        }
        Ok(())
    }
    for path in ["/usr", "/usr/share"] {
        let m = std::fs::symlink_metadata(path)?;
        if !m.is_dir() || m.uid() != 0 || m.mode() & 0o022 != 0 {
            return Err(io::Error::other("untrusted package directory"));
        }
    }
    check(root)?;
    Ok(root.join("ui"))
}

#[cfg(test)]
mod tests {
    use super::{
        Event, Outcome, VISIBLE_MAX, a11y_focus, connection_lost, expired_password_message,
        submit_answer, take_retry, text_blocked, visible_answer, wipe_answer,
    };
    use crate::{
        greet_ipc::tests::{greetd_0_10_3, pair, recv, send},
        secret::SecretBuffer,
    };
    use std::{
        fs,
        process::Command,
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };

    #[test]
    fn retry_waits_then_yields_the_same_user_once() {
        let after = Instant::now() + Duration::from_secs(1);
        let mut user = Some("alice".to_owned());
        assert_eq!(
            take_retry(&mut user, after - Duration::from_millis(1), after),
            None
        );
        assert_eq!(take_retry(&mut user, after, after), Some("alice".into()));
        assert_eq!(take_retry(&mut user, after, after), None);
    }

    #[test]
    fn text_is_blocked_during_backoff_or_pending_request() {
        let now = Instant::now();
        assert!(text_blocked(
            false,
            false,
            now,
            now + Duration::from_secs(1)
        ));
        assert!(text_blocked(true, false, now, now));
        assert!(text_blocked(false, true, now, now));
        assert!(!text_blocked(false, false, now, now));
    }

    #[test]
    fn lost_greetd_connection_restarts_but_denied_retries_in_place() {
        // auth_error: the same client cancels greetd's failed session and logs in on retry.
        let (mut c, p) = pair();
        let greetd = std::thread::spawn(move || greetd_0_10_3(p, "right"));
        let mut secret = SecretBuffer::new(16).unwrap();
        assert!(matches!(c.create("alice"), Ok(Event::Prompt(..))));
        assert!(secret.push_utf8("wrong"));
        let denied = c.respond(&mut secret).map(Outcome::Auth);
        assert!(matches!(denied, Ok(Outcome::Auth(Event::Denied))));
        assert!(!connection_lost(&c, &denied));
        assert!(matches!(c.create("alice"), Ok(Event::Prompt(..))));
        assert!(secret.push_utf8("right"));
        assert_eq!(c.respond(&mut secret).unwrap(), Event::Authenticated);
        let started = c.start(&["niri-session".into()], &[]).map(Outcome::Started);
        assert!(matches!(started, Ok(Outcome::Started(true))));
        assert!(!connection_lost(&c, &started));
        drop(c);
        greetd.join().unwrap();

        // An unexpected error reply (greetd refusing create_session before C0024) poisons.
        let (mut c, mut p) = pair();
        let greetd = std::thread::spawn(move || {
            assert_eq!(recv(&mut p)["type"], "create_session");
            send(
                &mut p,
                r#"{"type":"error","error_type":"error","description":"a session is already being configured"}"#,
            );
        });
        let refused = c.create("alice").map(Outcome::Auth);
        assert!(refused.is_err() && connection_lost(&c, &refused));
        greetd.join().unwrap();

        // An IPC failure: greetd's end of the socket is gone.
        let (mut c, p) = pair();
        drop(p);
        let failed = c.create("alice").map(Outcome::Auth);
        assert!(failed.is_err() && connection_lost(&c, &failed));
    }

    #[test]
    fn visible_answer_is_wiped_in_place_on_clear_cancel_and_submit() {
        let mut input = SecretBuffer::new(1024).unwrap();
        let mut visible = visible_answer();
        let home = (visible.as_ptr(), visible.capacity());
        // The key handler's push path, up to the cap with 4-byte chars, then a backspace.
        let fill = |input: &mut SecretBuffer, visible: &mut String| {
            for ch in std::iter::once('a').chain(std::iter::repeat('😀')) {
                if visible.len() >= VISIBLE_MAX {
                    break;
                }
                assert!(input.push_codepoint(ch.into()));
                visible.push(ch);
            }
            visible.pop();
            input.backspace();
        };
        // Whole allocation, including the popped char now in spare capacity.
        let zeroed = |visible: &String| {
            unsafe { std::slice::from_raw_parts(visible.as_ptr(), visible.capacity()) }
                .iter()
                .all(|b| *b == 0)
        };
        fill(&mut input, &mut visible);
        wipe_answer(&mut input, &mut visible);
        assert!(visible.is_empty() && input.as_bytes().is_empty() && zeroed(&visible));
        fill(&mut input, &mut visible);
        let answer = submit_answer(&mut input, &mut visible).unwrap();
        assert!(answer.as_bytes().starts_with(b"a\xf0\x9f\x98\x80"));
        assert!(visible.is_empty() && input.as_bytes().is_empty() && zeroed(&visible));
        assert_eq!((visible.as_ptr(), visible.capacity()), home);
    }

    #[test]
    fn at_focus_cannot_move_a_typed_answer_out_of_its_field() {
        let mut answer = SecretBuffer::new(1024).unwrap();
        assert_eq!(a11y_focus(Some("username"), &answer), Some(4));
        assert_eq!(a11y_focus(Some("password-pearl"), &answer), Some(0));
        assert_eq!(a11y_focus(Some("status"), &answer), None);
        assert!(answer.push_utf8("hunter2"));
        // Mid-password every request is dropped: focus stays on the pearl, the answer (and its
        // announced count) is not wiped, and the next keys still go to the answer.
        for node in [
            "username",
            "password-pearl",
            "layout-toggle",
            "restart",
            "poweroff",
            "session-picker",
        ] {
            assert_eq!(a11y_focus(Some(node), &answer), None, "{node}");
        }
        assert_eq!(answer.as_bytes(), b"hunter2");
        answer.clear();
        assert_eq!(a11y_focus(Some("username"), &answer), Some(4));
    }

    #[test]
    fn expired_password_hint_matches_pam_wording_without_account_details() {
        assert!(expired_password_message("Your password has expired."));
        assert!(expired_password_message(
            "You are required to change your password immediately (administrator enforced)."
        ));
        assert!(expired_password_message("Password must be changed."));
        assert!(!expired_password_message("Authentication failure"));
        assert!(!expired_password_message("User alice does not exist"));
    }

    #[test]
    fn empty_fontconfig_takes_clean_error_path() {
        const CHILD: &str = "CLASP_EMPTY_FONTCONFIG_CHILD";
        if std::env::var_os(CHILD).is_some() {
            assert!(super::ensure_usable_font().is_err());
            return;
        }

        let id = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("clasp-font-check-{}-{id}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let empty_fonts = dir.join("fonts");
        let cache = dir.join("cache");
        fs::create_dir_all(&empty_fonts).unwrap();
        fs::create_dir_all(&cache).unwrap();
        let config = dir.join("fonts.conf");
        fs::write(
            &config,
            format!(
                "<fontconfig><dir>{}</dir><cachedir>{}</cachedir></fontconfig>",
                empty_fonts.display(),
                cache.display()
            ),
        )
        .unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "greet::tests::empty_fontconfig_takes_clean_error_path",
            ])
            .env(CHILD, "1")
            .env("FONTCONFIG_FILE", config)
            .env("FONTCONFIG_PATH", &dir)
            .output()
            .unwrap();
        let _ = fs::remove_dir_all(&dir);
        assert!(
            output.status.success(),
            "child failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
