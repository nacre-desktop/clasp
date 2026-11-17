// SPDX-License-Identifier: GPL-3.0-only
//! One owned PAM process per attempt; replacing it discards its entire channel.
use crate::{
    pam::{self, PromptStyle, WorkerEvent},
    secret::SecretBuffer,
};
use smithay_client_toolkit::reexports::calloop::ping::Ping;
use std::{
    io,
    os::{
        fd::AsRawFd,
        unix::{net::UnixStream, process::CommandExt},
    },
    process::{Child, Stdio},
    sync::mpsc::{self, Receiver},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub struct Attempt {
    child: Child,
    stream: UnixStream,
    events: Receiver<io::Result<WorkerEvent>>,
    reader: Option<JoinHandle<()>>,
    started: Instant,
    pub waiting: bool,
    /// The caller's secret buffer already answers the first secret prompt.
    pub prefilled: bool,
}

impl Attempt {
    pub fn start(wake: Ping) -> io::Result<Self> {
        let (stream, worker) = UnixStream::pair()?;
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
        stream.set_read_timeout(Some(Duration::from_secs(120)))?;
        let fd = worker.as_raw_fd();
        let mut read_stream = stream.try_clone()?;
        let parent = std::process::id();
        let mut command = crate::self_command();
        command
            .arg("--pam-worker")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // Only the inherited socket descriptor is passed; never response bytes.
        unsafe {
            command.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) < 0
                    || libc::getppid() != parent as libc::pid_t
                {
                    return Err(io::Error::other("authentication parent disappeared"));
                }
                if libc::dup2(fd, 3) < 0 || libc::fcntl(3, libc::F_SETFD, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command.spawn()?;
        drop(worker);
        let (sender, events) = mpsc::channel();
        let reader = thread::Builder::new()
            .name("pam-events".into())
            .spawn(move || {
                loop {
                    let event = pam::read_prompt(&mut read_stream);
                    let finished = matches!(event, Ok(WorkerEvent::Finished(_)) | Err(_));
                    let gone = sender.send(event).is_err();
                    wake.ping();
                    if gone || finished {
                        break;
                    }
                }
            });
        let reader = match reader {
            Ok(reader) => reader,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        Ok(Self {
            child,
            stream,
            events,
            reader: Some(reader),
            started: Instant::now(),
            waiting: false,
            prefilled: false,
        })
    }
    /// From then on poll() reports a timeout.
    pub fn deadline(&self) -> Instant {
        self.started + Duration::from_secs(120)
    }
    pub fn poll(&mut self) -> Option<io::Result<WorkerEvent>> {
        if Instant::now() >= self.deadline() {
            return Some(Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "authentication timed out",
            )));
        }
        let event = self.events.try_recv().ok()?;
        if let Ok(WorkerEvent::Prompt(style, _)) = &event {
            self.waiting = matches!(style, PromptStyle::Secret | PromptStyle::Visible);
            if !self.waiting
                && let Err(error) = pam::acknowledge_message(&mut self.stream)
            {
                return Some(Err(error));
            }
        }
        Some(event)
    }
    pub fn respond(&mut self, secret: &mut SecretBuffer) -> io::Result<()> {
        if !self.waiting {
            secret.clear();
            return Ok(());
        }
        self.waiting = false;
        let result = pam::write_response(&mut self.stream, secret.as_bytes());
        secret.clear();
        result
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
        // Child owns exactly the PID we started; never a process-name kill.
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}
