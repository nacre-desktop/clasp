// SPDX-License-Identifier: GPL-3.0-only
mod a11y;
mod appearance;
mod auth;
#[cfg(test)]
mod capture;
mod export;
mod greet;
mod greet_ipc;
mod keyboard;
mod lock;
mod media;
mod pam;
mod power;
mod rendezvous;
mod secret;
mod sessions;
mod view;

use std::{
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{net::UnixStream, process::CommandExt},
    },
    path::PathBuf,
    process::{Command, Stdio},
    time::Duration,
};

fn ui_root() -> PathBuf {
    // Packages build with CLASP_UI_DIR=/usr/share/clasp/ui; source builds use the checkout.
    PathBuf::from(
        option_env!("CLASP_UI_DIR").unwrap_or(concat!(env!("CARGO_MANIFEST_DIR"), "/../../ui")),
    )
}

/// This running image again, never its path: a package upgrade replaces or deletes the
/// installed file under a running lock, and the PAM worker must match the lock's version.
fn self_command() -> Command {
    let mut command = Command::new("/proc/self/exe");
    command.arg0("clasp");
    command
}

/// A fixed diagnostic line. `eprintln!` panics when stderr is gone (a closed terminal), and a
/// panic on the auth path leaves the session locked with no client.
fn log(line: impl std::fmt::Display) {
    let _ = writeln!(io::stderr(), "clasp: {line}");
}

fn protect_process() -> io::Result<()> {
    if unsafe { libc::getuid() != libc::geteuid() || libc::getgid() != libc::getegid() } {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "privileged execution refused",
        ));
    }
    let limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    if unsafe { libc::setrlimit(libc::RLIMIT_CORE, &limit) } != 0
        || unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0) } != 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn main() {
    // Do not print arbitrary errors: PAM, key, source and asset payloads never
    // become diagnostic strings on the authentication path.
    if let Err(error) = run() {
        std::process::exit(report_error(error.as_ref(), &mut io::stderr().lock()));
    }
}

fn report_error(error: &(dyn std::error::Error + 'static), stderr: &mut impl io::Write) -> i32 {
    if error.is::<greet::NoUsableFont>() {
        let _ = writeln!(
            stderr,
            "clasp greet: no usable font found; install a font package (e.g. ttf-dejavu)"
        );
        2
    } else {
        let _ = writeln!(stderr, "clasp: operation failed");
        1
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    // A self-spawn from /proc/self/exe is named "exe"; keep `clasp` for ps, pgrep and the journal.
    unsafe { libc::prctl(libc::PR_SET_NAME, c"clasp".as_ptr()) };
    protect_process()?;
    std::panic::set_hook(Box::new(|_| {
        log("internal failure; authentication cancelled")
    }));
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args == ["--pam-worker"] {
        if unsafe { libc::fcntl(3, libc::F_GETFD) } < 0 {
            return Err("missing worker descriptor".into());
        }
        // Descriptor 3 is inherited only by the exact child launched by Attempt.
        return Ok(pam::serve_worker(unsafe { UnixStream::from_raw_fd(3) })?);
    }
    if args == ["--check"] {
        return check();
    }
    if args.first().is_some_and(|a| a == "greet") {
        return match &args[1..] {
            [] => greet::run(true),
            [flag] if flag == "--no-accessibility" => greet::run(false),
            _ => Err("unknown option".into()),
        };
    }
    if args == ["decode-appearance"] {
        // Started by export-appearance as the inbox owner; descriptors 3 and 4 are inherited.
        if let Err(error) = export::decode() {
            eprintln!("clasp decode-appearance: rejected: {error}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if let [command, uid] = &args[..]
        && command == "export-appearance"
    {
        // Root-run by clasp-appearance@UID.service; its errors are fixed strings or errnos.
        match export::run(uid.parse()?) {
            Ok(name) => println!("clasp export-appearance: exported {name}"),
            Err(error) => {
                eprintln!("clasp export-appearance: rejected: {error}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    if args.is_empty() || args == ["--help"] {
        println!(
            "clasp lock [--wait-ready] [--wallpaper FILE] [--palette FILE] [--scale ZOOM] [--reduced-motion] [--no-accessibility]\nclasp greet [--no-accessibility]\nclasp export-appearance UID\nclasp --check\nCLASP_NO_ACCESSIBILITY=1 also disables the screen-reader tree."
        );
        return Ok(());
    }
    if args[0] != "lock" {
        return Err("expected lock".into());
    }
    let mut options = lock::Options {
        wallpaper: None,
        palette: None,
        zoom: 1.,
        reduced_motion: false,
        accessibility: true,
        ready: None,
    };
    let mut wait = false;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--wait-ready" => wait = true,
            "--reduced-motion" => options.reduced_motion = true,
            "--no-accessibility" => options.accessibility = false,
            "--wallpaper" | "--palette" | "--scale" => {
                i += 1;
                let value = args.get(i).ok_or("missing option value")?;
                match args[i - 1].as_str() {
                    "--wallpaper" => options.wallpaper = Some(value.into()),
                    "--palette" => options.palette = Some(value.into()),
                    _ => options.zoom = lock::zoom(value)?,
                }
            }
            "--ready-fd" => {
                if options.ready.is_some() {
                    return Err("duplicate ready descriptor".into());
                }
                i += 1;
                if args.get(i).map(String::as_str) != Some("3") {
                    return Err("invalid ready descriptor".into());
                }
                // Inherited without CLOEXEC; keep it out of busctl and other children.
                if unsafe { libc::fcntl(3, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
                    return Err("missing ready descriptor".into());
                }
                options.ready = Some(unsafe { UnixStream::from_raw_fd(3) });
            }
            _ => return Err("unknown option".into()),
        }
        i += 1;
    }
    if wait {
        if options.ready.is_some() {
            return Err("conflicting readiness modes".into());
        }
        return wait_ready(args);
    }
    lock::run(options)
}

fn wait_ready(args: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    let (mut caller, owner) = UnixStream::pair()?;
    caller.set_read_timeout(Some(Duration::from_secs(15)))?;
    let fd = owner.as_raw_fd();
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    let keep = unsafe { libc::fstat(2, &mut stat) } == 0 && lock_keeps_stderr(stat.st_mode);
    let mut command = self_command();
    command
        .args(args.into_iter().filter(|a| a != "--wait-ready"))
        .args(["--ready-fd", "3"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(if keep {
            Stdio::inherit()
        } else {
            Stdio::null()
        });
    unsafe {
        command.pre_exec(move || {
            if libc::setsid() < 0 || libc::dup2(fd, 3) < 0 || libc::fcntl(3, libc::F_SETFD, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn()?;
    drop(owner);
    let mut ready = [0];
    if caller.read_exact(&mut ready).is_err() || ready != *b"L" {
        let _ = child.kill();
        let _ = child.wait();
        return Err("lock was not confirmed".into());
    }
    let _ = writeln!(io::stdout(), "locked");
    Ok(())
}

/// The lock keeps the caller's stderr (a journal stream, tty or file) but not a pipe or FIFO,
/// whose reader may wait for an EOF the lock would hold until unlock.
fn lock_keeps_stderr(mode: libc::mode_t) -> bool {
    mode & libc::S_IFMT != libc::S_IFIFO
}

fn check() -> Result<(), Box<dyn std::error::Error>> {
    use bead_core::Value;
    use bead_render::RendererKind;
    use std::collections::BTreeMap;
    let mut view = view::View::new(view::package(&ui_root(), false)?, appearance::palette(None))?;
    let mut renderer = bead_render::renderer(RendererKind::Cpu)?;
    let mut secret = secret::SecretBuffer::new(64)?;
    for codepoint in "clasp-boundary-sentinel".chars() {
        secret.push_codepoint(codepoint as u32);
    }
    for (caps, status, scale) in [
        (false, "", 1.),
        (false, "Authentication failed. Try again.", 1.),
        (true, "", 1.5),
    ] {
        let mut model = BTreeMap::new();
        for (key, text) in [
            ("hour", "10"),
            ("minute", "42"),
            ("period", "PM"),
            ("date", "WEDNESDAY · 11 NOV"),
            ("prompt", "Password"),
            ("status", status),
            ("layout", "English (US)"),
        ] {
            model.insert(key.into(), Value::Text(text.into()));
        }
        model.insert("caps".into(), Value::Bool(caps));
        model.insert("active".into(), Value::Bool(true));
        model.insert("focus".into(), Value::Number(0.));
        model.insert("scale".into(), Value::Number(scale));
        model.insert("can_restart".into(), Value::Bool(true));
        model.insert("can_power".into(), Value::Bool(true));
        model.insert(
            "bullets".into(),
            Value::Number(secret.as_bytes().len() as f64),
        );
        let scene = view.render(1280, 960, model)?;
        for expected in ["10:42", "PM", "WEDNESDAY · 11 NOV"] {
            if !scene
                .primitives
                .iter()
                .any(|p| matches!(p,bead_render::Primitive::Text{text,..} if text==expected))
            {
                return Err("required auth content was not rendered".into());
            }
        }
        view::rasterize(&mut *renderer, &scene, 1280, 960, 1.)?;
        if view.state_summary().contains("clasp-boundary-sentinel") {
            return Err("secret boundary violated".into());
        }
    }
    secret.clear();
    view::check_greeter()?;
    println!("CLASP_CHECK_OK states=idle,error,caps scale=1,1.5 secret_stores=absent backend=cpu");
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn headless_auth_states_render_without_secret_stores() {
        super::check().unwrap();
    }

    #[test]
    fn the_lock_keeps_stderr_unless_it_is_a_pipe() {
        assert!(!super::lock_keeps_stderr(libc::S_IFIFO | 0o600));
        for kind in [libc::S_IFSOCK, libc::S_IFCHR, libc::S_IFREG] {
            assert!(super::lock_keeps_stderr(kind | 0o620), "{kind:o}");
        }
    }

    /// Regression (audit 1212 item 4): `eprintln!` on the auth path panicked once the terminal
    /// that started the lock had closed. /dev/full fails every write, as a dead tty does.
    #[test]
    fn logging_survives_a_broken_stderr() {
        const CHILD: &str = "CLASP_BROKEN_STDERR_CHILD";
        if std::env::var_os(CHILD).is_some() {
            return super::log("probe");
        }
        let full = std::fs::OpenOptions::new().write(true).open("/dev/full");
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::logging_survives_a_broken_stderr",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .stdout(std::process::Stdio::null())
            .stderr(full.unwrap())
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn no_font_error_has_fixed_diagnostic_and_distinct_status() {
        let mut stderr = Vec::new();
        let status = super::report_error(&super::greet::NoUsableFont, &mut stderr);
        assert_eq!(status, 2);
        assert_eq!(
            stderr,
            b"clasp greet: no usable font found; install a font package (e.g. ttf-dejavu)\n"
        );
    }

    /// An upgrade while locked deletes the running binary's path (C0032 check 2a); a self-spawn
    /// from a deleted copy must still start this image.
    #[test]
    fn self_spawn_survives_a_deleted_binary() {
        const CHILD: &str = "CLASP_SELF_SPAWN_CHILD";
        let rerun = |command: &mut std::process::Command, mode: &str| {
            command
                .args(["--exact", "tests::self_spawn_survives_a_deleted_binary"])
                .env(CHILD, mode)
                .output()
                .unwrap()
        };
        let output = match std::env::var(CHILD).as_deref() {
            Ok("respawned") => return,
            Ok("copy") => {
                std::fs::remove_file(std::env::current_exe().unwrap()).unwrap();
                rerun(&mut super::self_command(), "respawned")
            }
            _ => {
                let exe = std::env::current_exe().unwrap();
                let copy = exe.with_file_name(format!("clasp-self-spawn-{}", std::process::id()));
                std::fs::hard_link(&exe, &copy).unwrap();
                let output = rerun(&mut std::process::Command::new(&copy), "copy");
                let _ = std::fs::remove_file(&copy);
                output
            }
        };
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "child failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
