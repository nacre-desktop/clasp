// SPDX-License-Identifier: GPL-3.0-only
//! Fixed logind methods; polkit policy remains owned by the system.
use smithay_client_toolkit::reexports::calloop::ping::Ping;
use std::{
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver},
};

fn call(method: &str, args: &[&str]) -> bool {
    let output = Command::new("busctl")
        .args([
            "--system",
            "--timeout=2",
            "call",
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
            method,
        ])
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    output
        .is_ok_and(|out| out.status.success() && (!args.is_empty() || out.stdout == b"s \"yes\"\n"))
}
pub fn capabilities(wake: Ping) -> Receiver<(bool, bool)> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send((call("CanReboot", &[]), call("CanPowerOff", &[])));
        wake.ping();
    });
    rx
}
/// Sends the status line to show once logind answers.
pub fn request(restart: bool, wake: Ping) -> Receiver<&'static str> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let requested = call(if restart { "Reboot" } else { "PowerOff" }, &["b", "false"]);
        let _ = tx.send(if requested {
            "Power action requested"
        } else {
            "Power action denied"
        });
        wake.ping();
    });
    rx
}
