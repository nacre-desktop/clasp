// SPDX-License-Identifier: GPL-3.0-only
//! Fixed logind methods; polkit policy remains owned by the system.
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
pub fn capabilities() -> Receiver<(bool, bool)> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send((call("CanReboot", &[]), call("CanPowerOff", &[])));
    });
    rx
}
pub fn request(restart: bool) -> Receiver<bool> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(call(
            if restart { "Reboot" } else { "PowerOff" },
            &["b", "false"],
        ));
    });
    rx
}
