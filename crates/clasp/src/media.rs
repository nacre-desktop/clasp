// SPDX-License-Identifier: GPL-3.0-only
//! Pauses the MPRIS players that are playing once the lock is up. Unlock resumes nothing.
use std::process::{Command, Stdio};

fn busctl(args: &[&str]) -> Option<Vec<u8>> {
    let out = Command::new("busctl")
        .args(["--user", "--timeout=2"])
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status.success().then_some(out.stdout)
}

const PLAYER: &str = "org.mpris.MediaPlayer2.Player";

/// Always `call`: busctl's --timeout applies to nothing else, so `get-property` waits 25 s on a hung player.
fn player(name: &str, interface: &str, method: &[&str]) -> Option<Vec<u8>> {
    busctl(
        &[
            &["call", name, "/org/mpris/MediaPlayer2", interface][..],
            method,
        ]
        .concat(),
    )
}

/// The MPRIS names in ListNames' `as N "name" ...` reply (bus names never contain quotes).
fn players(reply: &str) -> impl Iterator<Item = &str> {
    reply
        .split('"')
        .skip(1)
        .step_by(2)
        .filter(|name| name.starts_with("org.mpris.MediaPlayer2."))
}

pub fn pause_playing() {
    std::thread::spawn(|| {
        let Some(reply) = busctl(&[
            "call",
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "ListNames",
        ]) else {
            return;
        };
        let reply = String::from_utf8_lossy(&reply);
        for name in players(&reply) {
            let status = player(
                name,
                "org.freedesktop.DBus.Properties",
                &["Get", "ss", PLAYER, "PlaybackStatus"],
            );
            if status.as_deref() == Some(&b"v s \"Playing\"\n"[..]) {
                player(name, PLAYER, &["Pause"]);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn players_are_the_mpris_names() {
        let reply = "as 4 \"org.freedesktop.DBus\" \":1.7\" \"org.mpris.MediaPlayer2.spotify\" \"org.mpris.MediaPlayer2.brave.instance4618\"\n";
        assert_eq!(
            super::players(reply).collect::<Vec<_>>(),
            [
                "org.mpris.MediaPlayer2.spotify",
                "org.mpris.MediaPlayer2.brave.instance4618"
            ]
        );
    }
}
