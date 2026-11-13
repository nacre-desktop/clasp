// SPDX-License-Identifier: GPL-3.0-only
//! Real ext-session-lock owner. Only a current PAM success can call unlock.
use crate::{
    a11y::{self, A11y},
    appearance::{self, Backdrop, Wallpaper},
    auth::Attempt,
    keyboard::{Key, Keyboard},
    pam::{PromptStyle, WorkerEvent},
    secret::SecretBuffer,
    view::View,
};
use bead_core::Value;
use bead_render::{Damage, PixelFormat, Renderer, RendererKind, ShmTarget};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    output::{OutputHandler, OutputState},
    reexports::{calloop::EventLoop, calloop_wayland_source::WaylandSource},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{Capability, SeatHandler, SeatState},
    session_lock::{
        SessionLock, SessionLockHandler, SessionLockState, SessionLockSurface,
        SessionLockSurfaceConfigure,
    },
    shm::{Shm, ShmHandler, slot::SlotPool},
};
use std::{
    collections::BTreeMap,
    io::Write,
    path::PathBuf,
    sync::mpsc::Receiver,
    time::{Duration, Instant},
};
use wayland_client::{
    Connection, QueueHandle, WEnum,
    globals::registry_queue_init,
    protocol::{wl_keyboard, wl_output, wl_seat, wl_surface},
};

pub struct Options {
    pub wallpaper: Option<PathBuf>,
    pub palette: Option<PathBuf>,
    pub scale: f32,
    pub reduced_motion: bool,
    pub accessibility: bool,
    pub ready: Option<std::os::unix::net::UnixStream>,
}
struct Output {
    output: wl_output::WlOutput,
    lock: SessionLockSurface,
    size: (u32, u32),
    view: Option<View>,
    backdrop: Option<Backdrop>,
    pending_frame: bool,
    dirty: bool,
    healthy: bool,
}
struct NativeKeyboard;
struct App {
    compositor: CompositorState,
    outputs: OutputState,
    registry: RegistryState,
    seats: SeatState,
    shm: Shm,
    pool: SlotPool,
    owner: Option<SessionLock>,
    surfaces: Vec<Output>,
    keyboards: Vec<(wl_seat::WlSeat, wl_keyboard::WlKeyboard)>,
    keyboard: Option<Keyboard>,
    renderer: Box<dyn Renderer>,
    palette: bead_render::Palette,
    secret: SecretBuffer,
    attempt: Option<Attempt>,
    retry: Instant,
    focus: u32,
    active: Option<wl_surface::WlSurface>,
    prompt: String,
    status: String,
    locked: bool,
    exit: bool,
    authenticated: bool,
    options: Options,
    wallpaper_rx: Receiver<Option<Wallpaper>>,
    wallpaper: Option<Wallpaper>,
    last_input: Instant,
    sharp: f32,
    last_tick: Instant,
    last_clock: Instant,
    power_caps: Receiver<(bool, bool)>,
    can_power: (bool, bool),
    power_result: Option<Receiver<bool>>,
    confirm: Option<u32>,
    reveal: f32,
    a11y: Option<A11y>,
}

pub fn run(mut options: Options) -> Result<(), Box<dyn std::error::Error>> {
    // Declare before Wayland resources so the flock outlives their teardown.
    let mut rendezvous = crate::rendezvous::Rendezvous::open()?;
    if !rendezvous.is_owner() {
        if options.ready.is_none() {
            return Err("lock owner already exists".into());
        }
        rendezvous = rendezvous.wait_or_retry(Instant::now() + Duration::from_secs(15))?;
        if !rendezvous.is_owner() {
            options.ready.take().unwrap().write_all(b"L")?;
            return Ok(());
        }
    }
    let conn = Connection::connect_to_env()?;
    let (globals, queue) = registry_queue_init(&conn)?;
    let qh = queue.handle();
    let mut event_loop: EventLoop<App> = EventLoop::try_new()?;
    let shm = Shm::bind(&globals, &qh)?;
    let palette = appearance::palette(options.palette.as_deref());
    let wallpaper_rx = appearance::load(options.wallpaper.clone());
    let now = Instant::now();
    // Lock acquisition and unlock never wait on the accessibility thread.
    let a11y = a11y::enabled(options.accessibility).then(A11y::new);
    let mut app = App {
        compositor: CompositorState::bind(&globals, &qh)?,
        outputs: OutputState::new(&globals, &qh),
        registry: RegistryState::new(&globals),
        seats: SeatState::new(&globals, &qh),
        pool: SlotPool::new(4096, &shm)?,
        shm,
        owner: None,
        surfaces: vec![],
        keyboards: vec![],
        keyboard: None,
        renderer: bead_render::renderer(RendererKind::Cpu)?,
        palette,
        secret: SecretBuffer::new(1024)?,
        attempt: None,
        retry: now,
        focus: 0,
        active: None,
        prompt: "Password".into(),
        status: String::new(),
        locked: false,
        exit: false,
        authenticated: false,
        options,
        wallpaper_rx,
        wallpaper: None,
        last_input: now - Duration::from_secs(10),
        sharp: 0.,
        last_tick: now,
        last_clock: now,
        power_caps: crate::power::capabilities(),
        can_power: (false, false),
        power_result: None,
        confirm: None,
        reveal: 0.,
        a11y,
    };
    app.owner = Some(SessionLockState::new(&globals, &qh).lock(&qh)?);
    for output in app.outputs.outputs() {
        app.add_output(output, &qh)?;
    }
    WaylandSource::new(conn.clone(), queue).insert(event_loop.handle())?;
    while !app.exit {
        event_loop.dispatch(Duration::from_millis(16), &mut app)?;
        if !app.exit {
            app.tick(&qh);
            if app.exit {
                rendezvous.stop();
            } else {
                rendezvous.poll(app.locked);
            }
        }
        conn.flush()?;
    }
    rendezvous.stop();
    if app.authenticated && app.locked {
        app.secret.clear();
        app.attempt = None;
        app.owner.as_ref().ok_or("missing lock owner")?.unlock();
        conn.roundtrip()?;
        Ok(())
    } else {
        Err("lock request refused or connection lost".into())
    }
}

impl App {
    fn add_output(
        &mut self,
        output: wl_output::WlOutput,
        qh: &QueueHandle<Self>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        if self.surfaces.iter().any(|s| s.output == output) {
            return Ok(());
        }
        let surface = self.compositor.create_surface(qh);
        let lock = self
            .owner
            .as_ref()
            .ok_or("missing lock")?
            .create_lock_surface(surface, &output, qh);
        self.surfaces.push(Output {
            output,
            lock,
            size: (0, 0),
            view: std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                View::new(crate::ui_root(), self.palette.clone())
            }))
            .ok()
            .and_then(Result::ok),
            backdrop: None,
            pending_frame: false,
            dirty: true,
            healthy: false,
        });
        Ok(())
    }
    fn dirty(&mut self) {
        for output in &mut self.surfaces {
            output.dirty = true;
        }
    }
    fn healthy(&self) -> bool {
        !self.surfaces.is_empty() && self.surfaces.iter().all(|s| s.healthy)
    }
    fn focusable(&self, index: u32) -> bool {
        match index {
            0 => true,
            1 => self.keyboard.as_ref().is_some_and(|k| k.layout_count() > 1),
            2 => self.can_power.0,
            3 => self.can_power.1,
            _ => false,
        }
    }
    fn cancel(&mut self) {
        self.secret.clear();
        self.attempt = None;
        self.retry = Instant::now() + Duration::from_millis(250);
        self.prompt = "Password".into();
        self.status.clear();
        self.confirm = None;
        if let Some(keyboard) = &mut self.keyboard {
            keyboard.reset();
        }
        self.dirty();
    }
    fn failure(&mut self) {
        self.secret.clear();
        self.attempt = None;
        self.retry = Instant::now() + Duration::from_secs(1);
        self.prompt = "Password".into();
        self.status = "Authentication failed. Try again.".into();
        self.dirty();
    }
    fn key(&mut self, key: Key) {
        if !self.locked {
            return;
        }
        match key {
            Key::Escape => {
                self.cancel();
                self.focus = 0;
            }
            Key::Tab(reverse) => {
                let mut next = self.focus;
                loop {
                    next = (next + if reverse { 3 } else { 1 }) % 4;
                    if self.focusable(next) {
                        break;
                    }
                }
                self.key(Key::Focus(next));
            }
            Key::Focus(index) if self.focusable(index) => {
                self.secret.clear();
                self.confirm = None;
                if let Some(k) = &mut self.keyboard {
                    k.reset();
                }
                self.focus = index;
            }
            Key::Layout => {
                self.secret.clear();
                if let Some(k) = &mut self.keyboard {
                    k.switch_layout();
                }
            }
            Key::Backspace
                if self.focus == 0 && self.attempt.as_ref().is_none_or(|a| a.waiting) =>
            {
                self.secret.backspace();
                if let Some(k) = &mut self.keyboard {
                    k.reset();
                }
            }
            Key::Character(codepoint)
                if self.focus == 0 && self.attempt.as_ref().is_none_or(|a| a.waiting) =>
            {
                self.secret.push_codepoint(codepoint);
                self.last_input = Instant::now();
            }
            Key::Enter if self.focus == 0 => {
                if let Some(attempt) = &mut self.attempt {
                    if attempt.waiting {
                        eprintln!("clasp: auth_response_submitted");
                        if attempt.respond(&mut self.secret).is_err() {
                            self.failure();
                        }
                    }
                } else if submit_starts_attempt(
                    self.secret.as_bytes().len(),
                    self.healthy(),
                    Instant::now() >= self.retry,
                ) {
                    match Attempt::start() {
                        Ok(mut attempt) => {
                            attempt.prefilled = true;
                            self.attempt = Some(attempt);
                        }
                        Err(_) => self.failure(),
                    }
                }
            }
            Key::Enter if self.focus == 1 => {
                self.secret.clear();
                if let Some(k) = &mut self.keyboard {
                    k.switch_layout();
                }
            }
            Key::Enter if self.focus >= 2 => {
                self.secret.clear();
                if (self.focus == 2 && self.can_power.0) || (self.focus == 3 && self.can_power.1) {
                    if self.confirm == Some(self.focus) {
                        self.power_result = Some(crate::power::request(self.focus == 2));
                        self.confirm = None;
                        self.status = "Requesting power action…".into();
                    } else {
                        self.confirm = Some(self.focus);
                        self.status = if self.focus == 2 {
                            "Restart? Enter confirms · Escape cancels"
                        } else {
                            "Power off? Enter confirms · Escape cancels"
                        }
                        .into();
                    }
                }
            }
            _ => (),
        }
        self.dirty();
    }
    fn tick(&mut self, qh: &QueueHandle<Self>) {
        self.a11y_actions();
        if let Ok(caps) = self.power_caps.try_recv() {
            self.can_power = caps;
            self.dirty();
        }
        if let Some(result) = self.power_result.as_ref().and_then(|r| r.try_recv().ok()) {
            self.status = if result {
                "Power action requested"
            } else {
                "Power action denied"
            }
            .into();
            self.power_result = None;
            self.dirty();
        }
        if let Ok(wallpaper) = self.wallpaper_rx.try_recv() {
            self.wallpaper = wallpaper;
            if let Some(wallpaper) = &self.wallpaper {
                for output in &mut self.surfaces {
                    if output.size.0 > 0 {
                        output.backdrop =
                            Some(Backdrop::new(wallpaper, output.size.0, output.size.1));
                    }
                }
            }
            self.dirty();
        }
        let now = Instant::now();
        let delta = now.duration_since(self.last_tick).as_secs_f32();
        self.last_tick = now;
        let duration = appearance::motion_token("transitionSeconds");
        let reveal = self.reveal;
        if self.wallpaper.is_some() {
            self.reveal = if self.options.reduced_motion {
                1.
            } else {
                (self.reveal + delta / duration).min(1.)
            };
        }
        if reveal != self.reveal {
            self.dirty();
        }
        let target = if !self.options.reduced_motion
            && self.last_input.elapsed().as_secs_f32()
                < appearance::motion_token("typingIdleSeconds")
        {
            1.
        } else {
            0.
        };
        let old = self.sharp;
        self.sharp += (target - self.sharp).clamp(-delta / duration, delta / duration);
        if old != self.sharp {
            self.dirty();
        }
        if self.last_clock.elapsed() >= Duration::from_secs(1) {
            self.last_clock = now;
            self.dirty();
        }
        let healthy = self.healthy();
        while let Some(event) = self.attempt.as_mut().and_then(Attempt::poll) {
            match event {
                Ok(WorkerEvent::Prompt(style, text)) => {
                    let answerable = matches!(style, PromptStyle::Secret | PromptStyle::Visible);
                    if answerable {
                        eprintln!("clasp: auth_prompt");
                        self.prompt = String::from_utf8_lossy(&text)
                            .chars()
                            .filter(|c| !c.is_control())
                            .take(160)
                            .collect();
                    }
                    // Info/error payloads are neither logged nor retained.
                    let Some(attempt) = self.attempt.as_mut() else {
                        break;
                    };
                    if attempt.prefilled && style == PromptStyle::Secret {
                        // Focus or layout changes clear the buffer; never send it empty.
                        if self.secret.as_bytes().is_empty() {
                            self.cancel();
                            break;
                        }
                        attempt.prefilled = false;
                        eprintln!("clasp: auth_response_submitted");
                        if attempt.respond(&mut self.secret).is_err() {
                            self.failure();
                            break;
                        }
                    } else if !attempt.prefilled || answerable {
                        // A visible prompt (user name, OTP) never receives the typed password.
                        attempt.prefilled = false;
                        self.secret.clear();
                    }
                    self.dirty();
                }
                Ok(WorkerEvent::Finished(0)) if self.locked && healthy => {
                    eprintln!("clasp: auth_success");
                    self.secret.clear();
                    self.authenticated = true;
                    self.exit = true;
                    break;
                }
                _ => {
                    eprintln!("clasp: auth_failed");
                    self.failure();
                    break;
                }
            }
        }
        for index in 0..self.surfaces.len() {
            if self.surfaces[index].dirty
                && !self.surfaces[index].pending_frame
                && self.surfaces[index].size.0 > 0
                && self.paint(index, qh).is_err()
            {
                // Never unlock on rendering failure. The compositor retains
                // the last opaque frame if even fallback allocation fails.
                self.cancel();
                self.status = "Display error. Authentication cancelled.".into();
            }
        }
    }
    /// Screen-reader Focus/Click requests take the keyboard path; Click never
    /// reaches the password pearl, so no request can submit a secret.
    fn a11y_actions(&mut self) {
        let Some(actions) = self.a11y.as_mut().map(A11y::actions) else {
            return;
        };
        for (target, click) in actions {
            let view = self.surfaces.iter().find_map(|o| o.view.as_ref());
            let index = match view.and_then(|v| a11y::target(v.nodes(), target)) {
                Some("password-pearl") => 0,
                Some("layout-toggle") => 1,
                Some("restart") => 2,
                Some("poweroff") => 3,
                _ => continue,
            };
            self.key(Key::Focus(index));
            if click && index > 0 && self.focus == index {
                self.key(Key::Enter);
            }
        }
    }
    fn paint(
        &mut self,
        index: usize,
        qh: &QueueHandle<Self>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let output = &mut self.surfaces[index];
        let (width, height) = output.size;
        let active = self
            .active
            .as_ref()
            .map_or(index == 0, |s| s == output.lock.wl_surface());
        let (hour, minute, period, date) = clock();
        let count = self
            .secret
            .as_bytes()
            .iter()
            .filter(|b| **b & 0xc0 != 0x80)
            .count();
        let caps = self.keyboard.as_ref().is_some_and(Keyboard::caps);
        let layout = self
            .keyboard
            .as_ref()
            .map(Keyboard::layout)
            .unwrap_or_else(|| "Keyboard".into());
        let model = BTreeMap::from([
            ("hour".into(), Value::Text(hour)),
            ("minute".into(), Value::Text(minute)),
            ("period".into(), Value::Text(period)),
            ("date".into(), Value::Text(date)),
            ("bullets".into(), Value::Number(count as f64)),
            ("prompt".into(), Value::Text(self.prompt.clone())),
            ("status".into(), Value::Text(self.status.clone())),
            ("caps".into(), Value::Bool(caps)),
            ("layout".into(), Value::Text(layout.clone())),
            (
                "layout_count".into(),
                Value::Number(self.keyboard.as_ref().map_or(1, Keyboard::layout_count) as f64),
            ),
            ("focus".into(), Value::Number(f64::from(self.focus))),
            ("active".into(), Value::Bool(active)),
            ("scale".into(), Value::Number(f64::from(self.options.scale))),
            ("can_restart".into(), Value::Bool(self.can_power.0)),
            ("can_power".into(), Value::Bool(self.can_power.1)),
        ]);
        let mut overlay = vec![0; width as usize * height as usize * 4];
        let rendered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
            || -> Result<(), Box<dyn std::error::Error>> {
                let scene = output
                    .view
                    .as_mut()
                    .ok_or("view unavailable")?
                    .render(width, height, model)?;
                self.renderer.prepare(&scene, 1.)?;
                self.renderer.render(
                    &scene,
                    ShmTarget {
                        bytes: &mut overlay,
                        width,
                        height,
                        scale: 1.,
                        format: PixelFormat::Rgba,
                    },
                    Damage::full(width, height),
                )?;
                Ok(())
            },
        ))
        .unwrap_or_else(|_| Err("view rendering failed".into()));
        if active
            && rendered.is_ok()
            && let (Some(a11y), Some(view)) = (&mut self.a11y, &output.view)
        {
            a11y.publish(
                view.accessibility_tree(),
                view.nodes(),
                a11y::State {
                    window: "Screen locked",
                    focus: ["password-pearl", "layout-toggle", "restart", "poweroff"]
                        [self.focus as usize % 4],
                    prompt: self.prompt.clone(),
                    count,
                    visible: None,
                    username: None,
                    caps,
                    layout,
                    status: self.status.clone(),
                    session: String::new(),
                },
            );
        }
        let (buffer, canvas) = self.pool.create_buffer(
            width as i32,
            height as i32,
            width as i32 * 4,
            wayland_client::protocol::wl_shm::Format::Xrgb8888,
        )?;
        let background = self.palette.get("background")?;
        for pixel in canvas.as_chunks_mut::<4>().0 {
            pixel.copy_from_slice(&background);
        }
        if let Some(backdrop) = &output.backdrop {
            backdrop.paint(canvas, self.sharp, self.reveal);
        }
        if rendered.is_ok() {
            for (out, front) in canvas
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(overlay.as_chunks::<4>().0)
            {
                let alpha = u16::from(front[3]);
                for c in 0..3 {
                    out[c] = (u16::from(front[c]) + u16::from(out[c]) * (255 - alpha) / 255)
                        .min(255) as u8;
                }
            }
        }
        for pixel in canvas.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
            pixel[3] = 255;
        }
        output.lock.wl_surface().frame(
            qh,
            smithay_client_toolkit::compositor::FrameCallbackData(output.lock.wl_surface().clone()),
        );
        buffer.attach_to(output.lock.wl_surface())?;
        output
            .lock
            .wl_surface()
            .damage_buffer(0, 0, width as i32, height as i32);
        output.lock.wl_surface().commit();
        output.pending_frame = true;
        output.dirty = false;
        output.healthy = rendered.is_ok();
        rendered
    }
}

/// A PAM transaction starts only on a deliberate non-empty submit while the
/// lock is healthy and not backing off, never at lock time or on a bare Enter:
/// an unanswered conversation times out as a failure that pam_faillock counts
/// against the account.
fn submit_starts_attempt(secret_len: usize, healthy: bool, backoff_over: bool) -> bool {
    secret_len > 0 && healthy && backoff_over
}

pub fn clock() -> (String, String, String, String) {
    let mut time: libc::time_t = 0;
    let mut local: libc::tm = unsafe { std::mem::zeroed() };
    unsafe {
        libc::time(&mut time);
        libc::localtime_r(&time, &mut local);
    }
    let format = |f: &std::ffi::CStr| {
        let mut bytes = [0u8; 96];
        let n =
            unsafe { libc::strftime(bytes.as_mut_ptr().cast(), bytes.len(), f.as_ptr(), &local) };
        String::from_utf8_lossy(&bytes[..n]).to_uppercase()
    };
    (
        format(c"%I"),
        format(c"%M"),
        format(c"%p"),
        format(c"%A · %d %b"),
    )
}

impl SessionLockHandler for App {
    fn locked(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLock) {
        self.locked = true;
        if let Some(mut ready) = self.options.ready.take() {
            let _ = ready.write_all(b"L");
        }
        println!("locked");
    }
    fn finished(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLock) {
        self.exit = true;
    }
    fn configure(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        surface: SessionLockSurface,
        configure: SessionLockSurfaceConfigure,
        _: u32,
    ) {
        let (w, h) = configure.new_size;
        // Bounded allocations; invalid dimensions leave the compositor's safe frame.
        if w == 0 || h == 0 || w > 16384 || h > 16384 || u64::from(w) * u64::from(h) > 64_000_000 {
            return;
        }
        if let Some(index) = self
            .surfaces
            .iter()
            .position(|s| s.lock.wl_surface() == surface.wl_surface())
        {
            let output = &mut self.surfaces[index];
            output.size = (w, h);
            output.pending_frame = false;
            output.dirty = true;
            output.backdrop = self
                .wallpaper
                .as_ref()
                .map(|wallpaper| Backdrop::new(wallpaper, w, h));
            let _ = self.paint(index, qh);
        }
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
        self.dirty();
    }
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
        self.dirty();
    }
    fn frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        _: u32,
    ) {
        if let Some(s) = self
            .surfaces
            .iter_mut()
            .find(|s| s.lock.wl_surface() == surface)
        {
            s.pending_frame = false;
        }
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
    fn new_output(&mut self, _: &Connection, qh: &QueueHandle<Self>, output: wl_output::WlOutput) {
        if self.owner.is_some() && self.add_output(output, qh).is_err() {
            self.status = "Output unavailable".into();
        }
    }
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.dirty();
    }
    fn output_destroyed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        self.cancel();
        self.active = None;
        self.surfaces.retain(|s| s.output != output);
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
            let keyboard = seat.get_keyboard(qh, NativeKeyboard);
            self.keyboards.push((seat, keyboard));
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
            self.cancel();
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
    fn remove_seat(&mut self, conn: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        self.remove_capability(conn, qh, seat, Capability::Keyboard);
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
                app.keyboard = Keyboard::new(fd, size).ok();
                app.cancel();
            }
            wl_keyboard::Event::Enter { surface, .. } => {
                if app.active.as_ref() != Some(&surface) {
                    app.secret.clear();
                    if let Some(k) = &mut app.keyboard {
                        k.reset();
                    }
                    app.active = Some(surface);
                    app.dirty();
                }
            }
            wl_keyboard::Event::Leave { .. } => {
                app.secret.clear();
                if let Some(k) = &mut app.keyboard {
                    k.reset();
                }
                app.dirty();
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
                app.dirty();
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
    }
}
smithay_client_toolkit::delegate_registry!(App);
smithay_client_toolkit::delegate_dispatch2!(App);

#[cfg(test)]
mod tests {
    use super::submit_starts_attempt;

    #[test]
    fn pam_starts_only_on_a_non_empty_submit_while_healthy() {
        // Regression: the worker used to start at `locked`, so an idle lock
        // screen produced a PAM_CONV_ERR every 60 s that pam_faillock counted.
        assert!(!submit_starts_attempt(0, true, true));
        assert!(!submit_starts_attempt(8, false, true));
        assert!(!submit_starts_attempt(8, true, false));
        assert!(submit_starts_attempt(1, true, true));
    }
}
