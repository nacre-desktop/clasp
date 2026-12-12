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
use bead_render::{Damage, Renderer, RendererKind};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    output::{OutputHandler, OutputState},
    reexports::{
        calloop::{
            EventLoop, Interest, LoopHandle, Mode, PostAction,
            generic::Generic,
            ping::{Ping, make_ping},
        },
        calloop_wayland_source::WaylandSource,
        protocols::wp::{
            fractional_scale::v1::client::{
                wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
                wp_fractional_scale_v1::{self, WpFractionalScaleV1},
            },
            viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
        },
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{Capability, SeatHandler, SeatState},
    session_lock::{
        SessionLock, SessionLockHandler, SessionLockState, SessionLockSurface,
        SessionLockSurfaceConfigure,
    },
    shm::{
        Shm, ShmHandler,
        slot::{Buffer, CreateBufferError, SlotPool},
    },
};
use std::{
    collections::BTreeMap,
    io::Write,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    path::PathBuf,
    sync::mpsc::Receiver,
    time::{Duration, Instant},
};
use wayland_client::{
    Connection, Proxy, QueueHandle, WEnum,
    globals::registry_queue_init,
    protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_surface},
};

pub struct Options {
    pub wallpaper: Option<PathBuf>,
    pub palette: Option<PathBuf>,
    /// `--scale`: a UI zoom on top of the output's own scale.
    pub zoom: f32,
    pub reduced_motion: bool,
    pub accessibility: bool,
    pub ready: Option<std::os::unix::net::UnixStream>,
}
struct Output {
    output: wl_output::WlOutput,
    lock: SessionLockSurface,
    /// The configure size, in logical px.
    size: (u32, u32),
    /// The compositor's preferred scale in 120ths, 120 until it sends one, and the integer
    /// buffer scale last committed where it offers no fractional scale.
    scale: u32,
    buffer_scale: i32,
    fractional: Option<(WpFractionalScaleV1, WpViewport)>,
    view: Option<View>,
    backdrop: Option<Backdrop>,
    /// The backdrop being built off the loop, with the buffer size it is for.
    building: Option<((u32, u32), Receiver<Backdrop>)>,
    overlay: crate::view::Overlay,
    /// Each buffer with what changed since it was last drawn.
    buffers: Vec<(Buffer, Damage)>,
    pending_frame: bool,
    dirty: bool,
    healthy: bool,
}
impl Drop for Output {
    fn drop(&mut self) {
        // Before the fields drop the lock surface and its wl_surface.
        if let Some((fractional, viewport)) = &self.fractional {
            fractional.destroy();
            viewport.destroy();
        }
    }
}
struct NativeKeyboard;
struct NativePointer;
struct NativeScale;
struct NoEvents;
struct App {
    compositor: CompositorState,
    /// Both or neither: a fractional scale is drawn through a viewport.
    scaling: Option<(WpFractionalScaleManagerV1, WpViewporter)>,
    outputs: OutputState,
    registry: RegistryState,
    seats: SeatState,
    shm: Shm,
    pool: SlotPool,
    owner: Option<SessionLock>,
    surfaces: Vec<Output>,
    keyboards: Vec<(wl_seat::WlSeat, wl_keyboard::WlKeyboard)>,
    pointers: Vec<(wl_seat::WlSeat, wl_pointer::WlPointer)>,
    keyboard: Option<Keyboard>,
    /// The compositor's repeat (delay, gap), and the held key with its next repeat.
    repeat_info: Option<(Duration, Duration)>,
    repeat: Option<(u32, Instant)>,
    renderer: Box<dyn Renderer>,
    palette: bead_render::Palette,
    light: bool,
    faces: ((String, String, f64), Vec<std::path::PathBuf>),
    package: std::sync::Arc<bead_ui::UiPackage>,
    secret: SecretBuffer,
    attempt: Option<Attempt>,
    retry: Instant,
    focus: u32,
    active: Option<wl_surface::WlSurface>,
    prompt: String,
    status: String,
    locked: bool,
    exit: bool,
    /// A live PAM success, and when it arrived: it unlocks once every output is healthy.
    authenticated: bool,
    held: Instant,
    options: Options,
    wallpaper_rx: Receiver<Option<Wallpaper>>,
    wallpaper: Option<Wallpaper>,
    last_input: Instant,
    sharp: f32,
    last_tick: Instant,
    /// The last tick moved an animation, so the next one advances by real time.
    moving: bool,
    last_clock: libc::time_t,
    /// First key since rest: the field grows from here. None is the rest state.
    awake: Option<Instant>,
    /// The newest seed's start, and the failure's start with the knots it shows.
    seed_at: Instant,
    wrong: Option<(Instant, usize)>,
    /// Knot count of the secret sent to PAM (the count only, never the secret).
    submitted: usize,
    /// The field's (grow, seed, shake) as of the last tick.
    motion: [f32; 3],
    power_caps: Receiver<(bool, bool)>,
    can_power: (bool, bool),
    power_result: Option<Receiver<&'static str>>,
    confirm: Option<u32>,
    reveal: f32,
    a11y: Option<A11y>,
    a11y_status: Option<Receiver<bool>>,
    wake: Ping,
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
    // Before the compositor is asked: a lock that can't unlock strands the user.
    let package = crate::view::package(&crate::ui_root(), false);
    if let Some(reason) = refusal(
        package.is_ok(),
        crate::pam::dedicated_policy_available(),
        crate::pam::password_is_empty(),
    ) {
        crate::log(reason);
        return Err(reason.into());
    }
    let package = package?;
    let conn = Connection::connect_to_env()?;
    let (globals, queue) = registry_queue_init(&conn)?;
    let qh = queue.handle();
    let mut event_loop: EventLoop<App> = EventLoop::try_new()?;
    let wake = wake_source(&event_loop.handle())?;
    let minute = minute_timer(&event_loop.handle())?;
    rendezvous.wake_on_connect(&event_loop.handle())?;
    let shm = Shm::bind(&globals, &qh)?;
    let (palette, light) = appearance::theme(options.palette.as_deref());
    let loaded = wake.clone();
    let wallpaper_rx = appearance::load(options.wallpaper.clone(), move || loaded.ping());
    let now = Instant::now();
    // Lock acquisition and unlock never wait on the accessibility thread.
    let a11y_status = a11y::enabled(options.accessibility).then(|| a11y::status(wake.clone()));
    let mut app = App {
        compositor: CompositorState::bind(&globals, &qh)?,
        scaling: globals
            .bind(&qh, 1..=1, NoEvents)
            .ok()
            .zip(globals.bind(&qh, 1..=1, NoEvents).ok()),
        outputs: OutputState::new(&globals, &qh),
        registry: RegistryState::new(&globals),
        seats: SeatState::new(&globals, &qh),
        pool: SlotPool::new(4096, &shm)?,
        shm,
        owner: None,
        surfaces: vec![],
        keyboards: vec![],
        pointers: vec![],
        keyboard: None,
        repeat_info: None,
        repeat: None,
        renderer: bead_render::renderer(RendererKind::Cpu)?,
        palette,
        light,
        faces: crate::view::faces(),
        package,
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
        held: now,
        options,
        wallpaper_rx,
        wallpaper: None,
        last_input: now - Duration::from_secs(10),
        sharp: 0.,
        last_tick: now,
        moving: false,
        last_clock: clock_minute(),
        awake: None,
        seed_at: now,
        wrong: None,
        submitted: 0,
        motion: [0., 1., 0.],
        power_caps: crate::power::capabilities(wake.clone()),
        can_power: (false, false),
        power_result: None,
        confirm: None,
        reveal: 0.,
        a11y: None,
        a11y_status,
        wake,
    };
    app.owner = Some(SessionLockState::new(&globals, &qh).lock(&qh)?);
    for output in app.outputs.outputs() {
        app.add_output(output, &qh)?;
    }
    WaylandSource::new(conn.clone(), queue).insert(event_loop.handle())?;
    let mut timeout = None;
    while !app.exit {
        arm_minute(&minute, app.last_clock);
        event_loop.dispatch(timeout, &mut app)?;
        if !app.exit {
            timeout = app.tick(&qh);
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
        let fractional = self.scaling.as_ref().map(|(manager, viewporter)| {
            (
                manager.get_fractional_scale(&surface, qh, NativeScale),
                viewporter.get_viewport(&surface, qh, NoEvents),
            )
        });
        let lock = self
            .owner
            .as_ref()
            .ok_or("missing lock")?
            .create_lock_surface(surface, &output, qh);
        self.surfaces.push(Output {
            output,
            lock,
            size: (0, 0),
            scale: 120,
            buffer_scale: 1,
            fractional,
            view: std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                View::lock(
                    self.package.clone(),
                    self.palette.clone(),
                    self.faces.1.clone(),
                )
                .ok()
            }))
            .ok()
            .flatten(),
            backdrop: None,
            building: None,
            overlay: Default::default(),
            buffers: Vec::new(),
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
        self.repeat = None;
        self.authenticated = false;
        self.awake = None;
        self.wrong = None;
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
        // The knots are only a count of what was typed; the secret itself goes now.
        self.wrong = Some((Instant::now(), self.submitted));
        self.authenticated = false;
        self.secret.clear();
        self.attempt = None;
        self.retry = Instant::now() + Duration::from_secs(1);
        self.prompt = "Password".into();
        self.dirty();
    }
    fn key(&mut self, key: Key) {
        if !self.locked {
            return;
        }
        // Any key moves rest to typing and sharpens the wallpaper.
        let now = Instant::now();
        self.awake.get_or_insert(now);
        self.last_input = now;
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
            Key::Backspace | Key::Clear
                if self.focus == 0 && self.attempt.as_ref().is_none_or(|a| a.waiting) =>
            {
                if matches!(key, Key::Clear) {
                    self.secret.clear();
                } else {
                    self.secret.backspace();
                }
                self.wrong = None;
                if let Some(k) = &mut self.keyboard {
                    k.reset();
                }
            }
            Key::Character(codepoint)
                if self.focus == 0 && self.attempt.as_ref().is_none_or(|a| a.waiting) =>
            {
                self.secret.push_codepoint(codepoint);
                self.seed_at = now;
                self.wrong = None;
            }
            Key::Enter if self.focus == 0 => {
                if let Some(attempt) = &mut self.attempt {
                    if attempt.waiting {
                        crate::log("auth_response_submitted");
                        self.submitted = self.secret.char_count();
                        if attempt.respond(&mut self.secret).is_err() {
                            self.failure();
                        }
                    }
                } else if submit_starts_attempt(
                    self.secret.as_bytes().len(),
                    self.healthy(),
                    Instant::now() >= self.retry,
                ) {
                    self.submitted = self.secret.char_count();
                    self.authenticated = false;
                    self.status.clear();
                    match Attempt::start(self.wake.clone()) {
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
                        self.power_result =
                            Some(crate::power::request(self.focus == 2, self.wake.clone()));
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
    /// Returns how long the loop may sleep before the next tick.
    fn tick(&mut self, qh: &QueueHandle<Self>) -> Option<Duration> {
        self.a11y_actions();
        if let Some(on) = self.a11y_status.as_ref().and_then(|r| r.try_recv().ok()) {
            self.a11y_status = None;
            if on {
                self.a11y = Some(A11y::new(self.wake.clone()));
                self.dirty();
            }
        }
        if let Ok(caps) = self.power_caps.try_recv() {
            self.can_power = caps;
            self.dirty();
        }
        if let Some(status) = self.power_result.as_ref().and_then(|r| r.try_recv().ok()) {
            self.status = status.into();
            self.power_result = None;
            self.dirty();
        }
        if let Ok(wallpaper) = self.wallpaper_rx.try_recv() {
            self.wallpaper = wallpaper;
            self.dirty();
        }
        for output in &mut self.surfaces {
            if let Some(backdrop) = output
                .building
                .as_ref()
                .and_then(|(_, rx)| rx.try_recv().ok())
            {
                output.backdrop = Some(backdrop);
                output.building = None;
                output.dirty = true;
            }
        }
        let now = Instant::now();
        let mut delta = now.duration_since(self.last_tick).as_secs_f32();
        if !self.moving {
            // After an idle sleep an animation starts with one frame, not the whole sleep.
            delta = delta.min(FRAME.as_secs_f32());
        }
        self.last_tick = now;
        if let (Some((raw, at)), Some((_, gap))) = (self.repeat, self.repeat_info)
            && now >= at
        {
            // One repeat per tick: a stalled loop does not replay a burst.
            self.repeat = Some((raw, now + gap));
            if let Some(key) = self.keyboard.as_mut().map(|k| k.key(raw)).filter(repeats) {
                self.key(key);
            }
        }
        let duration = appearance::motion_token("transitionSeconds");
        let reveal = self.reveal;
        // The heads fade in together, once each has its backdrop.
        if self.wallpaper.is_some()
            && self
                .surfaces
                .iter()
                .all(|s| s.size.0 == 0 || s.backdrop.is_some())
        {
            self.reveal = if self.options.reduced_motion {
                1.
            } else {
                (self.reveal + delta / duration).min(1.)
            };
        }
        if reveal != self.reveal {
            self.dirty();
        }
        let typing_idle = self.last_input
            + Duration::from_secs_f32(appearance::motion_token("typingIdleSeconds"));
        let target = if !self.options.reduced_motion && now < typing_idle {
            1.
        } else {
            0.
        };
        let old = self.sharp;
        self.sharp += (target - self.sharp).clamp(-delta / duration, delta / duration);
        if old != self.sharp {
            self.dirty();
        }
        let minute = clock_minute();
        if self.last_clock != minute {
            self.last_clock = minute;
            self.dirty();
        }
        if self.wrong.is_some_and(|(at, _)| now >= at + WRONG) {
            self.wrong = None;
            self.dirty();
        }
        let field = field_motion(
            now,
            self.awake,
            self.seed_at,
            self.wrong.map(|(at, _)| at),
            self.options.reduced_motion,
        );
        let animating = field != self.motion;
        self.motion = field;
        if animating {
            self.dirty();
        }
        while let Some(event) = self.attempt.as_mut().and_then(Attempt::poll) {
            match event {
                Ok(WorkerEvent::Prompt(style, text)) => {
                    let answerable = matches!(style, PromptStyle::Secret | PromptStyle::Visible);
                    if answerable {
                        crate::log("auth_prompt");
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
                        crate::log("auth_response_submitted");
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
                Ok(WorkerEvent::Finished(0)) if self.locked => {
                    crate::log("auth_success");
                    self.secret.clear();
                    self.attempt = None;
                    self.authenticated = true;
                    self.held = now;
                    break;
                }
                event => {
                    let result = match event {
                        Ok(WorkerEvent::Finished(result)) => Some(result),
                        _ => None,
                    };
                    if let Some(status) = attempt_status(result) {
                        crate::log("auth_unavailable");
                        self.cancel();
                        self.status = status.into();
                    } else {
                        crate::log("auth_failed");
                        self.failure();
                    }
                    break;
                }
            }
        }
        for index in 0..self.surfaces.len() {
            if self.surfaces[index].dirty
                && !self.surfaces[index].pending_frame
                && self.surfaces[index].size.0 > 0
                && let Err(error) = self.paint(index, qh)
            {
                crate::log(format_args!("paint_failed: {error}"));
                // Never unlock on rendering failure. The compositor retains
                // the last opaque frame if even fallback allocation fails.
                let dropped = self.attempt.is_some() || self.authenticated;
                self.cancel();
                self.status = frame_failure_status(dropped).into();
            }
        }
        // After the paints: an output hot-plugged or back from resume during the check is
        // unhealthy until its first frame, and the success waits for it instead of reading as wrong.
        if self.authenticated {
            match held_success(self.healthy(), now.duration_since(self.held)) {
                Some(true) => self.exit = true,
                Some(false) => {
                    self.cancel();
                    self.status = frame_failure_status(true).into();
                }
                None => (),
            }
        }
        // A surface still dirty without a pending frame failed to allocate: retry each frame.
        self.moving = reveal != self.reveal
            || old != self.sharp
            || animating
            || self
                .surfaces
                .iter()
                .any(|s| s.dirty && !s.pending_frame && s.size.0 > 0);
        next_wakeup(
            Instant::now(),
            self.moving,
            [
                (target == 1.).then_some(typing_idle),
                self.attempt.as_ref().map(Attempt::deadline),
                self.wrong.map(|(at, _)| at + WRONG),
                self.authenticated.then_some(self.held + HOLD),
                self.repeat.map(|(_, at)| at),
            ],
        )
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
        let zoom = self.options.zoom;
        let ((mut width, mut height), view_size, mut raster) =
            frame_size(output.size, output.scale, zoom);
        // A released buffer of this size, else a new one (all stale); past three the oldest goes.
        let take = |pool: &mut SlotPool,
                    buffers: &mut Vec<(Buffer, Damage)>,
                    width: u32,
                    height: u32|
         -> Result<usize, CreateBufferError> {
            buffers.retain(|(b, _)| (b.stride(), b.height()) == (width as i32 * 4, height as i32));
            if let Some(slot) = buffers.iter().position(|(b, _)| b.canvas(pool).is_some()) {
                return Ok(slot);
            }
            if buffers.len() == 3 {
                buffers.remove(0);
            }
            let (buffer, _) = pool.create_buffer(
                width as i32,
                height as i32,
                width as i32 * 4,
                wayland_client::protocol::wl_shm::Format::Xrgb8888,
            )?;
            buffers.push((buffer, Damage::full(width, height)));
            Ok(buffers.len() - 1)
        };
        let slot = match take(&mut self.pool, &mut output.buffers, width, height) {
            // A buffer at the output's scale that fails to allocate falls back to scale 1.
            Err(_) if (width, height) != output.size => {
                ((width, height), _, raster) = frame_size(output.size, 120, zoom);
                take(&mut self.pool, &mut output.buffers, width, height)?
            }
            slot => slot?,
        };
        // Until the backdrop for this size is built the output shows the background alone.
        if let Some(wallpaper) = &self.wallpaper {
            if output
                .backdrop
                .as_ref()
                .is_some_and(|b| b.size() != (width, height))
            {
                output.backdrop = None;
            }
            if output.backdrop.is_none()
                && output
                    .building
                    .as_ref()
                    .is_none_or(|(size, _)| *size != (width, height))
            {
                let wake = self.wake.clone();
                let rx = appearance::backdrop(wallpaper, (width, height), self.light, move || {
                    wake.ping()
                });
                output.building = Some(((width, height), rx));
            }
        }
        let blend = output
            .backdrop
            .is_some()
            .then_some((self.sharp, self.reveal));
        let background = self.palette.get("background")?;
        let active = self
            .active
            .as_ref()
            .map_or(index == 0, |s| s == output.lock.wl_surface());
        let (hour, minute, period, date) = clock_at(unix_time(), c"%A %-d %B");
        let count = self.secret.char_count();
        let wrong = self.wrong.is_some();
        // An attempt is in flight and PAM, not the user, holds the next move.
        let checking = self.authenticated || self.attempt.as_ref().is_some_and(|a| !a.waiting);
        // The two-step power confirm text takes the label slot.
        let (prompt, status) = if self.confirm.is_some() {
            (self.status.clone(), String::new())
        } else {
            (self.prompt.clone(), self.status.clone())
        };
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
            (
                "bullets".into(),
                Value::Number(knots(self.wrong, checking, self.submitted, count) as f64),
            ),
            ("prompt".into(), Value::Text(prompt)),
            ("status".into(), Value::Text(status)),
            ("light".into(), Value::Bool(self.light)),
            ("awake".into(), Value::Bool(self.awake.is_some())),
            ("wrong".into(), Value::Bool(wrong)),
            ("checking".into(), Value::Bool(checking)),
            ("grow".into(), Value::Number(f64::from(self.motion[0]))),
            ("seed".into(), Value::Number(f64::from(self.motion[1]))),
            ("shake".into(), Value::Number(f64::from(self.motion[2]))),
            ("family".into(), Value::Text(self.faces.0.0.clone())),
            ("display".into(), Value::Text(self.faces.0.1.clone())),
            ("display_weight".into(), Value::Number(self.faces.0.2)),
            ("caps".into(), Value::Bool(caps)),
            ("layout".into(), Value::Text(layout.clone())),
            (
                "layout_count".into(),
                Value::Number(self.keyboard.as_ref().map_or(1, Keyboard::layout_count) as f64),
            ),
            ("focus".into(), Value::Number(f64::from(self.focus))),
            ("active".into(), Value::Bool(active)),
            ("can_restart".into(), Value::Bool(self.can_power.0)),
            ("can_power".into(), Value::Bool(self.can_power.1)),
        ]);
        let rendered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
            || -> Result<Vec<Damage>, Box<dyn std::error::Error>> {
                let scene = output.view.as_mut().ok_or("view unavailable")?.render(
                    view_size.0,
                    view_size.1,
                    model,
                )?;
                output
                    .overlay
                    .update(&mut *self.renderer, &scene, (width, height, raster), blend)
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
                    status: if wrong {
                        "Wrong password. Try again.".into()
                    } else if checking {
                        "Authenticating…".into()
                    } else {
                        self.status.clone()
                    },
                    session: String::new(),
                },
            );
        }
        let changed = match &rendered {
            Ok(changed) => changed.clone(),
            // A failed frame shows the backdrop alone and keeps nothing: the next one is full.
            Err(_) => {
                output.overlay = Default::default();
                vec![Damage::full(width, height)]
            }
        };
        if changed.is_empty() {
            // Nothing on this output changed: no commit, no frame callback.
            output.dirty = false;
            return Ok(());
        }
        let region = crate::view::age(&mut output.buffers, slot, &changed);
        let buffer = &output.buffers[slot].0;
        // take() found it released, so neither this nor attach_to fails; if one did, repaint in full.
        let Some(canvas) = buffer.canvas(&mut self.pool) else {
            output.overlay = Default::default();
            return Err("buffer unavailable".into());
        };
        crate::view::compose(
            canvas,
            width,
            region,
            background,
            output
                .backdrop
                .as_ref()
                .map(|b| (b, self.sharp, self.reveal)),
            rendered.is_ok().then_some(&output.overlay.pixels[..]),
        );
        output.lock.wl_surface().frame(
            qh,
            smithay_client_toolkit::compositor::FrameCallbackData(output.lock.wl_surface().clone()),
        );
        buffer
            .attach_to(output.lock.wl_surface())
            .inspect_err(|_| output.overlay = Default::default())?;
        // Without a fractional scale the buffer is a whole multiple of the surface: its buffer scale.
        let factor = (width / output.size.0) as i32;
        if output.fractional.is_none() && factor != output.buffer_scale {
            output.lock.wl_surface().set_buffer_scale(factor);
            output.buffer_scale = factor;
        }
        for rect in changed {
            output.lock.wl_surface().damage_buffer(
                rect.x as i32,
                rect.y as i32,
                rect.w as i32,
                rect.h as i32,
            );
        }
        output.lock.wl_surface().commit();
        output.pending_frame = true;
        output.dirty = false;
        output.healthy = rendered.is_ok();
        rendered.map(drop)
    }
}

/// Why a lock taken now could never be unlocked. The caller exits non-zero before the
/// compositor locks, so a wrapper can start another locker instead.
fn refusal(ui: bool, policy: bool, empty_password: bool) -> Option<&'static str> {
    if !ui {
        Some("lock_refused: the UI package failed to load")
    } else if !policy {
        Some("lock_refused: /etc/pam.d/clasp-lock is missing or unsafe")
    } else if empty_password {
        Some("lock_refused: this account has no password; set one to use the lock screen")
    } else {
        None
    }
}

/// Knots shown: the wrong state's, else the submitted count while PAM checks, else what is typed.
fn knots(wrong: Option<(Instant, usize)>, checking: bool, submitted: usize, typed: usize) -> usize {
    wrong.map_or(if checking { submitted } else { typed }, |w| w.1)
}

/// A PAM transaction starts only on a deliberate non-empty submit while the
/// lock is healthy and not backing off, never at lock time or on a bare Enter:
/// an unanswered conversation times out as a failure that pam_faillock counts
/// against the account.
fn submit_starts_attempt(secret_len: usize, healthy: bool, backoff_over: bool) -> bool {
    secret_len > 0 && healthy && backoff_over
}

/// The status for an attempt that ended without success, by the worker's result (None: the
/// worker died or timed out). None back is a wrong password, the only case with the shake and
/// the 1 s backoff.
fn attempt_status(result: Option<u8>) -> Option<&'static str> {
    match result {
        Some(1) => None,
        Some(3) => Some("Your password has expired"),
        Some(4) => Some("Account unavailable"),
        _ => Some("Can't check the password right now"),
    }
}

/// Editing keys repeat while held; Enter, Escape, Tab and the layout key never do.
fn repeats(key: &Key) -> bool {
    matches!(key, Key::Backspace | Key::Character(_))
}

/// wl_keyboard.repeat_info (keys per second, ms before the first repeat) as (delay, gap), at
/// most one repeat per frame; None when the compositor disables repeat.
fn repeat_schedule(rate: i32, delay: i32) -> Option<(Duration, Duration)> {
    (rate > 0 && delay >= 0).then(|| {
        let gap = Duration::from_secs(1) / rate as u32;
        (Duration::from_millis(delay as u64), gap.max(FRAME))
    })
}

/// How long a PAM success waits for every output to turn healthy before it is dropped.
const HOLD: Duration = Duration::from_secs(10);

/// What a held success does: unlock (true) once every output is healthy, lapse (false) after
/// `HOLD` so a stale success can't unlock an unattended screen later, else wait.
fn held_success(healthy: bool, age: Duration) -> Option<bool> {
    if healthy {
        Some(true)
    } else {
        (age >= HOLD).then_some(false)
    }
}

/// The status a failed frame leaves: a message only when it dropped an attempt in flight.
fn frame_failure_status(dropped_attempt: bool) -> &'static str {
    if dropped_attempt {
        "Display error. Authentication cancelled."
    } else {
        ""
    }
}

/// The allocation bound for one buffer, in px.
fn bounded(width: u64, height: u64) -> bool {
    width > 0 && height > 0 && width <= 16384 && height <= 16384 && width * height <= 64_000_000
}

/// The buffer size, layout size and raster scale of a `logical` lock surface at the compositor's
/// preferred `scale` (in 120ths) under the `--scale` `zoom`. The buffer rounds half away from
/// zero as the fractional-scale protocol asks; one past the allocation bound falls back to scale 1.
fn frame_size(logical: (u32, u32), scale: u32, zoom: f32) -> ((u32, u32), (u32, u32), f32) {
    let physical = |px: u32| (u64::from(px) * u64::from(scale) + 60) / 120;
    let (width, height) = (physical(logical.0), physical(logical.1));
    let (buffer, s) = if bounded(width, height) {
        ((width as u32, height as u32), scale as f32 / 120.)
    } else {
        (logical, 1.)
    };
    let layout = |px: u32| (px as f32 / zoom).round() as u32;
    (buffer, (layout(logical.0), layout(logical.1)), s * zoom)
}

/// Parses `--scale`, the UI zoom.
pub fn zoom(value: &str) -> Result<f32, Box<dyn std::error::Error>> {
    let zoom: f32 = value.parse()?;
    if !zoom.is_finite() || !(1.0..=1.5).contains(&zoom) {
        return Err("scale outside 1..1.5".into());
    }
    Ok(zoom)
}

/// The loop's period while something animates.
pub const FRAME: Duration = Duration::from_millis(16);

/// Field grow, newest seed, shake, and how long the wrong-password message stays.
const GROW: Duration = Duration::from_millis(300);
const SEED: Duration = Duration::from_millis(160);
const SHAKE: Duration = Duration::from_millis(300);
const WRONG: Duration = Duration::from_secs(2);

/// CSS `cubic-bezier(x1, y1, x2, y2)` at progress `p`.
fn bezier(p: f32, [x1, y1, x2, y2]: [f32; 4]) -> f32 {
    let at = |a: f32, b: f32, t: f32| {
        3. * a * (1. - t).powi(2) * t + 3. * b * (1. - t) * t * t + t.powi(3)
    };
    let (mut lo, mut hi) = (0., 1.);
    for _ in 0..16 {
        let mid = (lo + hi) / 2.;
        if at(x1, x2, mid) < p {
            lo = mid
        } else {
            hi = mid
        }
    }
    at(y1, y2, (lo + hi) / 2.)
}

/// The field's (grow, newest seed scale, shake in logical px) at `now`. All settle at
/// (1, 1, 0), at once under reduced motion; the loop draws frames only while this changes.
fn field_motion(
    now: Instant,
    awake: Option<Instant>,
    seed_at: Instant,
    wrong: Option<Instant>,
    reduced: bool,
) -> [f32; 3] {
    if reduced {
        return [1., 1., 0.];
    }
    let phase = |from: Instant, span: Duration| {
        (now.saturating_duration_since(from).as_secs_f32() / span.as_secs_f32()).min(1.)
    };
    let grow = awake.map_or(0., |at| bezier(phase(at, GROW), [0.2, 0.9, 0.25, 1.]));
    let seed = 0.2 + 0.8 * bezier(phase(seed_at, SEED), [0.3, 1.4, 0.5, 1.]);
    // The design's keyframes (-7, 6, -4, 2 px on its 1440 board), as logical px.
    let swing = [0., -9.33, 8., -5.33, 2.67, 0.];
    let shake = wrong.map_or(0., |at| {
        let at = phase(at, SHAKE) * 5.;
        let i = (at as usize).min(4);
        swing[i] + (swing[i + 1] - swing[i]) * (at - i as f32)
    });
    [grow, seed, shake]
}

/// How long the loop may sleep after a tick: a frame while something moves, else until the
/// earliest deadline, else until an event (the clock minute is its own timer). A deadline is
/// passed only while the tick that consumes it is pending, so a due one wakes at once.
pub fn next_wakeup(
    now: Instant,
    moving: bool,
    deadlines: impl IntoIterator<Item = Option<Instant>>,
) -> Option<Duration> {
    deadlines
        .into_iter()
        .chain([moving.then(|| now + FRAME)])
        .flatten()
        .min()
        .map(|at| at.saturating_duration_since(now))
}

/// Ends an idle dispatch for thread messages: each sender pings after it sends.
pub fn wake_source<D>(handle: &LoopHandle<'_, D>) -> Result<Ping, Box<dyn std::error::Error>> {
    let (ping, source) = make_ping()?;
    handle.insert_source(source, |_, _, _| ())?;
    Ok(ping)
}

/// The clock minute as a CLOCK_REALTIME timer. A dispatch timeout counts monotonic time, which
/// stops in suspend, so the clock would show the time before suspend after resume.
pub fn minute_timer<D>(handle: &LoopHandle<'_, D>) -> Result<OwnedFd, Box<dyn std::error::Error>> {
    let fd = unsafe {
        libc::timerfd_create(libc::CLOCK_REALTIME, libc::TFD_NONBLOCK | libc::TFD_CLOEXEC)
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let timer = unsafe { OwnedFd::from_raw_fd(fd) };
    // Firing only ends the dispatch; arm_minute before the next one clears it.
    let source = Generic::new(timer.try_clone()?, Interest::READ, Mode::Level);
    handle.insert_source(source, |_, _, _| Ok(PostAction::Continue))?;
    Ok(timer)
}

/// Due when the minute after `minute` (the one on screen) starts, after resume, or when the
/// clock is set.
pub fn arm_minute(timer: &OwnedFd, minute: libc::time_t) {
    let mut at: libc::itimerspec = unsafe { std::mem::zeroed() };
    at.it_value.tv_sec = (minute + 1) * 60;
    unsafe {
        libc::timerfd_settime(
            timer.as_raw_fd(),
            libc::TFD_TIMER_ABSTIME | libc::TFD_TIMER_CANCEL_ON_SET,
            &at,
            std::ptr::null_mut(),
        )
    };
}

/// CLOCK_REALTIME as the minute timer counts it; time(2) can lag it by a tick.
fn unix_time() -> libc::time_t {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as libc::time_t)
}
/// The clock text changes only when this does: UTC offsets are whole minutes.
pub fn clock_minute() -> libc::time_t {
    unix_time() / 60
}
/// The greeter's clock, its date in the uppercase `Weekday · 17 Nov` form.
pub fn clock() -> (String, String, String, String) {
    clock_at(unix_time(), c"%A · %d %b")
}
/// Hour, minute, period and the date in `date_format`; unlike the date the period is uppercased.
fn clock_at(time: libc::time_t, date_format: &std::ffi::CStr) -> (String, String, String, String) {
    let mut local: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&time, &mut local) };
    let format = |f: &std::ffi::CStr| {
        let mut bytes = [0u8; 96];
        let n =
            unsafe { libc::strftime(bytes.as_mut_ptr().cast(), bytes.len(), f.as_ptr(), &local) };
        String::from_utf8_lossy(&bytes[..n]).into_owned()
    };
    (
        format(c"%I"),
        format(c"%M"),
        format(c"%p").to_uppercase(),
        format(date_format),
    )
}

impl SessionLockHandler for App {
    fn locked(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLock) {
        self.locked = true;
        if let Some(mut ready) = self.options.ready.take() {
            let _ = ready.write_all(b"L");
        }
        let _ = writeln!(std::io::stdout(), "locked");
        crate::media::pause_playing();
    }
    fn finished(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLock) {
        self.authenticated = false;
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
        if !bounded(w.into(), h.into()) {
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
            // Each configure is answered with a full frame, as before damage.
            output.overlay = Default::default();
            if let Some((_, viewport)) = &output.fractional {
                viewport.set_destination(w as i32, h as i32);
            }
            if let Err(error) = self.paint(index, qh) {
                crate::log(format_args!("paint_failed: {error}"));
            }
        }
    }
}
impl CompositorHandler for App {
    /// The integer scale, followed only where there is no fractional one (set_buffer_scale is v3).
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        factor: i32,
    ) {
        if let Some(output) = self
            .surfaces
            .iter_mut()
            .find(|s| s.lock.wl_surface() == surface)
            && output.fractional.is_none()
            && surface.version() >= 3
        {
            output.scale = (factor.max(0) as u32).saturating_mul(120);
        }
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
        if self.owner.is_some()
            && let Err(error) = self.add_output(output, qh)
        {
            crate::log(format_args!("output_unavailable: {error}"));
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
        } else if capability == Capability::Pointer {
            let pointer = seat.get_pointer(qh, NativePointer);
            self.pointers.push((seat, pointer));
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
        } else if capability == Capability::Pointer {
            self.pointers.retain(|(s, p)| {
                if *s == seat {
                    p.release();
                    false
                } else {
                    true
                }
            });
        }
    }
    fn remove_seat(&mut self, conn: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        self.remove_capability(conn, qh, seat.clone(), Capability::Pointer);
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
                app.repeat = None;
                app.authenticated = false;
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
            wl_keyboard::Event::RepeatInfo { rate, delay } => {
                app.repeat_info = repeat_schedule(rate, delay);
                app.repeat = None;
            }
            wl_keyboard::Event::Key {
                key: raw,
                state: WEnum::Value(state),
                ..
            } => {
                use wl_keyboard::KeyState::{Pressed, Released};
                // A press replaces the repeating key; only that key's release stops it.
                if state != Released || app.repeat.is_some_and(|(held, _)| held == raw) {
                    app.repeat = None;
                }
                if state != Released
                    && let Some(k) = &mut app.keyboard
                {
                    let key = k.key(raw);
                    let repeats = repeats(&key);
                    if state == Pressed
                        && repeats
                        && let Some((delay, _)) = app.repeat_info
                    {
                        app.repeat = Some((raw, Instant::now() + delay));
                    }
                    // Since wl_seat 10 the compositor may send the repeats itself.
                    if state == Pressed || repeats {
                        app.key(key);
                    }
                }
            }
            _ => (),
        }
    }
}
/// The field follows the pointer to the output it enters. Only a keyboard focus change clears
/// the secret, but niri moves keyboard focus with the pointer, so crossing outputs clears it.
impl smithay_client_toolkit::dispatch2::Dispatch2<wl_pointer::WlPointer, App> for NativePointer {
    fn event(
        &self,
        app: &mut App,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
        if let wl_pointer::Event::Enter { surface, .. } = event
            && app.active.as_ref() != Some(&surface)
        {
            app.active = Some(surface);
            app.dirty();
        }
    }
}
/// A new preferred scale only marks its surface dirty: nothing waits for one.
impl smithay_client_toolkit::dispatch2::Dispatch2<WpFractionalScaleV1, App> for NativeScale {
    fn event(
        &self,
        app: &mut App,
        fractional: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event
            && let Some(output) = app
                .surfaces
                .iter_mut()
                .find(|s| s.fractional.as_ref().is_some_and(|(f, _)| f == fractional))
            && output.scale != scale
        {
            output.scale = scale;
            output.dirty = true;
        }
    }
}
/// The viewporter, the fractional-scale manager and viewports send no events.
impl<I: Proxy> smithay_client_toolkit::dispatch2::Dispatch2<I, App> for NoEvents {
    fn event(&self, _: &mut App, _: &I, _: I::Event, _: &Connection, _: &QueueHandle<App>) {}
}
smithay_client_toolkit::delegate_registry!(App);
smithay_client_toolkit::delegate_dispatch2!(App);

#[cfg(test)]
mod tests {
    use super::{
        FRAME, GROW, HOLD, SEED, SHAKE, WRONG, arm_minute, attempt_status, bezier, clock_at,
        clock_minute, field_motion, frame_failure_status, frame_size, held_success, knots,
        minute_timer, next_wakeup, refusal, repeat_schedule, repeats, submit_starts_attempt,
        wake_source, zoom,
    };
    use smithay_client_toolkit::reexports::calloop::EventLoop;
    use std::{
        os::fd::AsRawFd,
        time::{Duration, Instant},
    };

    #[test]
    fn idle_loop_sleeps_until_the_earliest_deadline() {
        // Regression: the lock and greeter woke every 16 ms with nothing to do.
        let now = Instant::now();
        let s = Duration::from_secs;
        assert_eq!(next_wakeup(now, false, [None, None]), None);
        assert_eq!(
            next_wakeup(now, true, [Some(now + s(3)), None]),
            Some(FRAME)
        );
        // Typing-idle end (blur returns), backoff retry, auth timeout: the earliest.
        let deadlines = [Some(now + s(120)), Some(now + s(3)), Some(now + s(1))];
        assert_eq!(next_wakeup(now, false, deadlines), Some(s(1)));
        let soon = Duration::from_millis(5);
        assert_eq!(next_wakeup(now, true, [Some(now + soon)]), Some(soon));
        // A due deadline wakes at once rather than being skipped.
        assert_eq!(
            next_wakeup(now, false, [Some(now - s(1))]),
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn minute_timer_wakes_an_idle_loop_at_the_next_minute_only() {
        let mut event_loop: EventLoop<()> = EventLoop::try_new().unwrap();
        let timer = minute_timer(&event_loop.handle()).unwrap();
        let minute = clock_minute();
        arm_minute(&timer, minute);
        let mut left: libc::itimerspec = unsafe { std::mem::zeroed() };
        assert_eq!(
            unsafe { libc::timerfd_gettime(timer.as_raw_fd(), &mut left) },
            0
        );
        assert!(left.it_value.tv_sec < 60 && left.it_interval.tv_sec == 0);
        // Due: the minute on screen is over.
        arm_minute(&timer, minute - 1);
        let start = Instant::now();
        event_loop
            .dispatch(Duration::from_secs(10), &mut ())
            .unwrap();
        assert!(start.elapsed() < Duration::from_secs(1));
        // Re-arming clears the level-triggered source: no busy loop between minutes.
        let minute = clock_minute();
        arm_minute(&timer, minute);
        let start = Instant::now();
        event_loop
            .dispatch(Duration::from_millis(100), &mut ())
            .unwrap();
        assert!(start.elapsed() >= Duration::from_millis(90) || clock_minute() != minute);
    }

    #[test]
    fn thread_message_wakes_an_idle_loop() {
        let mut event_loop: EventLoop<()> = EventLoop::try_new().unwrap();
        let wake = wake_source(&event_loop.handle()).unwrap();
        let wallpaper = crate::appearance::load(None, move || wake.ping());
        let start = Instant::now();
        event_loop
            .dispatch(Duration::from_secs(10), &mut ())
            .unwrap();
        assert!(start.elapsed() < Duration::from_secs(1));
        assert!(matches!(wallpaper.try_recv(), Ok(None)));
    }

    #[test]
    fn clock_text_changes_only_with_the_minute() {
        // Regression: the lock and greeter repainted the full screen every second for an HH:MM clock.
        let start = 1_790_000_000 / 60 * 60;
        for time in (start..start + 3 * 3600).step_by(7) {
            assert_eq!(
                clock_at(time, c"%A %-d %B"),
                clock_at(time / 60 * 60, c"%A %-d %B"),
                "{time}"
            );
        }
    }

    #[test]
    fn surfaces_draw_at_the_output_scale_and_fall_back_to_scale_one() {
        // No scale from the compositor (120): the configure size, laid out and rasterized as before.
        for zoom in [1f32, 1.25, 1.5] {
            let layout = ((1920. / zoom).round() as u32, (1080. / zoom).round() as u32);
            assert_eq!(
                frame_size((1920, 1080), 120, zoom),
                ((1920, 1080), layout, zoom)
            );
        }
        // The laptop: preferred_scale 180 is 1.5, so 1920x1200 logical draws 2880x1800.
        assert_eq!(
            frame_size((1920, 1200), 180, 1.),
            ((2880, 1800), (1920, 1200), 1.5)
        );
        // Zoom lays out smaller and rasterizes larger into the same buffer; integer scale 2.
        assert_eq!(
            frame_size((1920, 1200), 180, 1.25),
            ((2880, 1800), (1536, 960), 1.875)
        );
        assert_eq!(
            frame_size((1280, 800), 240, 1.),
            ((2560, 1600), (1280, 800), 2.)
        );
        // Half away from zero: 1366 x 1.25 = 1707.5, 769 x 1.25 = 961.25, 1001 x 1.5 = 1501.5.
        assert_eq!(frame_size((1366, 769), 150, 1.).0, (1708, 961));
        assert_eq!(frame_size((1001, 1), 180, 1.).0, (1502, 2));
        // Past the bound (a side over 16384 or over 64 Mpx), or a zero or absurd scale: scale 1.
        for (logical, scale) in [
            ((12000, 1000), 180),
            ((7000, 7000), 180),
            ((1920, 1080), 0),
            ((16384, 16384), u32::MAX),
        ] {
            assert_eq!(frame_size(logical, scale, 1.), (logical, logical, 1.));
        }
    }

    #[test]
    fn zoom_is_one_to_one_and_a_half() {
        for value in ["1", "1.0", "1.25", "1.5"] {
            assert!(zoom(value).is_ok(), "{value}");
        }
        for value in ["0.99", "1.51", "2", "-1", "NaN", "inf", "", "x"] {
            assert!(zoom(value).is_err(), "{value}");
        }
    }

    #[test]
    fn knots_stay_while_pam_checks() {
        let wrong = Some((Instant::now(), 6));
        assert_eq!(knots(None, false, 6, 3), 3);
        // The secret is gone once sent: typed is 0, the submitted count stays.
        assert_eq!(knots(None, true, 6, 0), 6);
        assert_eq!(knots(wrong, false, 6, 0), 6);
        assert_eq!(knots(None, false, 6, 0), 0);
    }

    #[test]
    fn a_failed_frame_reports_cancelled_only_for_an_attempt_it_dropped() {
        // Regression (C0053): a failed frame while typing showed this for the rest of the lock.
        assert_eq!(frame_failure_status(false), "");
        assert_eq!(
            frame_failure_status(true),
            "Display error. Authentication cancelled."
        );
    }

    #[test]
    fn the_field_lays_out_through_its_grow() {
        // Regression (C0053): with seeds typed early in the grow their gap went negative, Bead
        // refused the layout and the frame failed. The thread is first shown at 14 px (grow 17/421).
        use crate::view::{View, package};
        use bead_core::Value;
        let mut view = View::new(
            package(&crate::ui_root(), false).unwrap(),
            crate::appearance::palette(None),
        )
        .unwrap();
        for (grow, bullets) in [(17.5 / 421., 1.), (0.1, 4.), (0.3, 20.)] {
            let model = std::collections::BTreeMap::from([
                ("awake".into(), Value::Bool(true)),
                ("grow".into(), Value::Number(grow)),
                ("bullets".into(), Value::Number(bullets)),
            ]);
            if let Err(error) = view.render(1920, 1200, model) {
                panic!("grow {grow} bullets {bullets}: {error}");
            }
        }
    }

    #[test]
    fn a_lock_that_could_not_unlock_is_refused() {
        // Regression (audit 1212 items 2 and 3): these locked, and no password could unlock.
        assert_eq!(refusal(true, true, false), None);
        for (ui, policy, empty) in [
            (false, true, false),
            (true, false, false),
            (true, true, true),
        ] {
            assert!(refusal(ui, policy, empty).is_some_and(|r| r.starts_with("lock_refused: ")));
        }
    }

    #[test]
    fn a_success_waits_for_unhealthy_outputs_then_lapses() {
        // Regression (audit 1212 item 5): a correct password read as wrong while an output
        // was unhealthy.
        let s = Duration::from_secs;
        assert_eq!(held_success(true, s(0)), Some(true));
        assert_eq!(held_success(false, s(0)), None);
        assert_eq!(held_success(false, HOLD - s(1)), None);
        assert_eq!(held_success(false, HOLD), Some(false));
        // Healthy in time wins; the loop wakes for the lapse.
        assert_eq!(held_success(true, HOLD), Some(true));
        let now = Instant::now();
        assert_eq!(next_wakeup(now, false, [Some(now + HOLD)]), Some(HOLD));
    }

    #[test]
    fn held_editing_keys_repeat_on_the_compositors_schedule() {
        // Regression (audit 1212 item 6): holding Backspace deleted one character.
        use crate::keyboard::Key;
        let ms = Duration::from_millis;
        assert_eq!(repeat_schedule(25, 600), Some((ms(600), ms(40))));
        // Rate 0 disables repeat; an absurd rate is one repeat per frame, never a busy loop.
        assert_eq!(repeat_schedule(0, 600), None);
        assert_eq!(repeat_schedule(-1, 600), None);
        assert_eq!(repeat_schedule(25, -1), None);
        assert_eq!(repeat_schedule(i32::MAX, 0), Some((ms(0), FRAME)));
        assert!(repeats(&Key::Backspace) && repeats(&Key::Character(97)));
        for key in [
            Key::Enter,
            Key::Escape,
            Key::Clear,
            Key::Tab(false),
            Key::Layout,
        ] {
            assert!(!repeats(&key));
        }
        // The next repeat is a loop deadline.
        let now = Instant::now();
        assert_eq!(next_wakeup(now, false, [Some(now + ms(40))]), Some(ms(40)));
    }

    #[test]
    fn only_a_wrong_password_reads_as_wrong() {
        // Regression (audit 1212 item 7): every failure read "Wrong password. Try again."
        assert_eq!(attempt_status(Some(1)), None);
        assert_eq!(attempt_status(Some(3)), Some("Your password has expired"));
        assert_eq!(attempt_status(Some(4)), Some("Account unavailable"));
        for result in [Some(2), None] {
            assert_eq!(
                attempt_status(result),
                Some("Can't check the password right now")
            );
        }
    }

    #[test]
    fn pam_starts_only_on_a_non_empty_submit_while_healthy() {
        // Regression: the worker used to start at `locked`, so an idle lock
        // screen produced a PAM_CONV_ERR every 60 s that pam_faillock counted.
        assert!(!submit_starts_attempt(0, true, true));
        assert!(!submit_starts_attempt(8, false, true));
        assert!(!submit_starts_attempt(8, true, false));
        assert!(submit_starts_attempt(1, true, true));
    }

    #[test]
    fn field_animations_run_then_settle_and_the_message_deadline_wakes_the_loop() {
        let now = Instant::now();
        let ms = Duration::from_millis;
        assert!(bezier(0., [0.2, 0.9, 0.25, 1.]) < 0.001);
        assert!((bezier(1., [0.2, 0.9, 0.25, 1.]) - 1.).abs() < 0.001);
        assert!(bezier(0.5, [0.3, 1.4, 0.5, 1.]) > 1., "the seed overshoots");
        // Rest: the field is not grown; a key starts the grow, which ends after 300 ms.
        let at =
            |t: Duration, awake, wrong| field_motion(now + t, awake, now - ms(9000), wrong, false);
        assert_eq!(at(ms(50), None, None)[0], 0.);
        let mid = at(ms(50), Some(now), None)[0];
        assert!(0. < mid && mid < 1.);
        assert_eq!(at(GROW, Some(now), None), [1., 1., 0.]);
        // A new seed starts at .2 and settles; the shake is off at both ends and moves between.
        let seed = |t| field_motion(now + t, None, now, None, false)[1];
        assert!((seed(ms(0)) - 0.2).abs() < 0.001 && seed(SEED) == 1.);
        let shake = |t| field_motion(now + t, None, now - ms(9000), Some(now), false)[2];
        assert_eq!((shake(ms(0)), shake(SHAKE)), (0., 0.));
        assert!(shake(ms(60)) < -9. && shake(ms(120)) > 7.);
        // Reduced motion: everything settled at once.
        assert_eq!(
            field_motion(now, Some(now), now, Some(now), true),
            [1., 1., 0.]
        );
        // The 2 s message ends the sleep exactly then, and counts nothing once cleared.
        assert_eq!(next_wakeup(now, false, [Some(now + WRONG)]), Some(WRONG));
        assert_eq!(next_wakeup(now, false, [None]), None);
    }
}
