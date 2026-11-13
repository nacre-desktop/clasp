// SPDX-License-Identifier: GPL-3.0-only
//! Small, bounded client for greetd's length-prefixed JSON IPC.
//!
//! Authentication responses are written directly from protected storage. They
//! are never converted to `String` or passed through the JSON serializer.

use crate::{pam::PromptStyle, secret::SecretBuffer};
use serde::Deserialize;
use std::{
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    time::Duration,
};
use zeroize::Zeroize;

const MAX_FRAME: usize = 64 * 1024;
const MAX_TEXT: usize = 16 * 1024;
const MAX_STEPS: usize = 64;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Response {
    Success,
    Error {
        error_type: String,
        #[serde(rename = "description")]
        _description: String,
    },
    AuthMessage {
        auth_message_type: String,
        auth_message: String,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    Prompt(PromptStyle, String),
    Authenticated,
    Denied,
}

pub struct Client {
    stream: UnixStream,
    active_user: Option<String>,
    authenticated: bool,
    steps: usize,
    pending: Option<PromptStyle>,
    poisoned: bool,
}

impl Client {
    pub fn new(stream: UnixStream) -> io::Result<Self> {
        stream.set_read_timeout(Some(Duration::from_secs(60)))?;
        stream.set_write_timeout(Some(Duration::from_secs(60)))?;
        Ok(Self {
            stream,
            active_user: None,
            authenticated: false,
            steps: 0,
            pending: None,
            poisoned: false,
        })
    }

    /// Start authentication, cancelling a prior account's in-flight session.
    pub fn create(&mut self, username: &str) -> io::Result<Event> {
        if username.is_empty() || username.len() > MAX_TEXT || username.contains('\0') {
            return Err(invalid("invalid username"));
        }
        if self.active_user.is_some() {
            self.cancel()?;
        }
        self.active_user = Some(username.to_owned());
        self.authenticated = false;
        self.steps = 0;
        self.pending = None;
        let result = self.request(&format!(
            "{{\"type\":\"create_session\",\"username\":{}}}",
            quote(username)
        ));
        self.event_result(result)
    }

    pub fn respond(&mut self, secret: &mut SecretBuffer) -> io::Result<Event> {
        let sent = (|| {
            self.require_prompt(PromptStyle::Secret, PromptStyle::Visible)?;
            let bytes = secret.as_bytes();
            std::str::from_utf8(bytes).map_err(|_| invalid("secret is not UTF-8"))?;
            self.send_secret(bytes)
        })();
        // Erase immediately after the last write, before waiting on greetd.
        secret.clear();
        match sent {
            Ok(()) => {
                let response = read_response(&mut self.stream);
                self.event_result(response)
            }
            Err(e) => {
                self.poison();
                Err(e)
            }
        }
    }

    pub fn acknowledge(&mut self) -> io::Result<Event> {
        self.require_prompt(PromptStyle::Info, PromptStyle::Error)?;
        let v = self.request(r#"{"type":"post_auth_message_response"}"#);
        self.event_result(v)
    }

    pub fn cancel(&mut self) -> io::Result<()> {
        if self.active_user.is_none() {
            self.authenticated = false;
            self.steps = 0;
            self.pending = None;
            return Ok(());
        }
        self.cancel_remote()?;
        self.active_user = None;
        self.authenticated = false;
        self.steps = 0;
        self.pending = None;
        Ok(())
    }

    /// Cancel greetd's globally configuring session, including one owned by a
    /// different Client while its authentication request is in flight.
    pub fn cancel_remote(&mut self) -> io::Result<()> {
        let response = match self.request(r#"{"type":"cancel_session"}"#) {
            Ok(response) => response,
            Err(error) => {
                self.poison();
                return Err(error);
            }
        };
        if !matches!(response, Response::Success) {
            self.poison();
            return Err(invalid("greetd rejected cancel_session"));
        }
        self.active_user = None;
        self.authenticated = false;
        self.steps = 0;
        self.pending = None;
        Ok(())
    }

    /// `false` means greetd rejected start_session; authentication is not
    /// treated as a successful login and the caller remains at the greeter.
    pub fn start(&mut self, cmd: &[String], env: &[String]) -> io::Result<bool> {
        if !self.authenticated {
            return Err(invalid("session is not authenticated"));
        }
        if cmd.is_empty() || cmd.len() > 256 || env.len() > 256 {
            return Err(invalid("invalid session command"));
        }
        for item in cmd.iter().chain(env) {
            if item.len() > MAX_TEXT || item.contains('\0') {
                return Err(invalid("session argument too long"));
            }
        }
        let mut keys = std::collections::BTreeSet::new();
        for item in env {
            let (key, value) = item
                .split_once('=')
                .ok_or_else(|| invalid("invalid session environment"))?;
            let valid = match key {
                "XDG_SESSION_TYPE" => value == "wayland",
                "XDG_CURRENT_DESKTOP" => value.is_empty() || value.split(':').all(desktop_identity),
                "XDG_SESSION_DESKTOP" => value.is_empty() || desktop_identity(value),
                _ => false,
            };
            if !valid || !keys.insert(key) {
                return Err(invalid("invalid session environment"));
            }
        }
        let mut body = String::from("{\"type\":\"start_session\",\"cmd\":[");
        for (i, item) in cmd.iter().enumerate() {
            if i != 0 {
                body.push(',');
            }
            body.push_str(&quote(item));
        }
        body.push_str("],\"env\":[");
        for (i, item) in env.iter().enumerate() {
            if i != 0 {
                body.push(',');
            }
            body.push_str(&quote(item));
        }
        body.push_str("]}");
        let response = match self.request(&body) {
            Ok(v) => v,
            Err(e) => {
                self.poison();
                return Err(e);
            }
        };
        match response {
            Response::Success => {
                self.active_user = None;
                self.authenticated = false;
                self.pending = None;
                Ok(true)
            }
            Response::Error { .. } => {
                self.authenticated = false;
                self.pending = None;
                Ok(false)
            }
            Response::AuthMessage { .. } => {
                self.poison();
                Err(invalid("unexpected start_session response"))
            }
        }
    }

    fn require_prompt(&self, a: PromptStyle, b: PromptStyle) -> io::Result<()> {
        if self.active_user.is_some() && self.pending.is_some_and(|p| p == a || p == b) {
            Ok(())
        } else {
            Err(invalid("response does not match pending prompt"))
        }
    }

    /// The socket is shut; only a new greeter process gets a fresh greetd connection.
    pub fn poisoned(&self) -> bool {
        self.poisoned
    }

    fn poison(&mut self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
        self.poisoned = true;
        self.authenticated = false;
        self.active_user = None;
        self.pending = None;
    }

    fn event_result(&mut self, result: io::Result<Response>) -> io::Result<Event> {
        match result {
            Ok(v) => match self.event(v) {
                Ok(e) => Ok(e),
                Err(e) => {
                    self.poison();
                    Err(e)
                }
            },
            Err(e) => {
                self.poison();
                Err(e)
            }
        }
    }

    fn event(&mut self, v: Response) -> io::Result<Event> {
        match v {
            Response::Success => {
                self.authenticated = true;
                self.pending = None;
                Ok(Event::Authenticated)
            }
            Response::AuthMessage {
                auth_message_type,
                auth_message,
            } => {
                self.authenticated = false;
                self.steps += 1;
                if self.steps > MAX_STEPS {
                    return Err(invalid("too many authentication prompts"));
                }
                let style = match auth_message_type.as_str() {
                    "visible" => PromptStyle::Visible,
                    "secret" => PromptStyle::Secret,
                    "info" => PromptStyle::Info,
                    "error" => PromptStyle::Error,
                    _ => return Err(invalid("unknown authentication message type")),
                };
                self.pending = Some(style);
                if auth_message.len() > MAX_TEXT {
                    return Err(invalid("invalid authentication message"));
                }
                Ok(Event::Prompt(style, auth_message))
            }
            Response::Error {
                error_type,
                _description: _,
            } => {
                self.authenticated = false;
                if error_type == "auth_error" {
                    // greetd 0.10.3 keeps the failed session configuring and refuses the next
                    // create_session, so cancel it like agreety. greetd drops it before
                    // signalling the exited worker, so an error reply still means cancelled.
                    if let Response::AuthMessage { .. } =
                        self.request(r#"{"type":"cancel_session"}"#)?
                    {
                        return Err(invalid("unexpected cancel_session response"));
                    }
                    self.active_user = None;
                    self.steps = 0;
                    self.pending = None;
                    Ok(Event::Denied)
                } else {
                    self.active_user = None;
                    Err(invalid("greetd IPC error"))
                }
            }
        }
    }

    fn request(&mut self, json: &str) -> io::Result<Response> {
        write_frame(&mut self.stream, json.as_bytes())?;
        read_response(&mut self.stream)
    }

    fn send_secret(&mut self, secret: &[u8]) -> io::Result<()> {
        let prefix = b"{\"type\":\"post_auth_message_response\",\"response\":\"";
        let suffix = b"\"}";
        let escaped = escaped_len(secret);
        let len = prefix
            .len()
            .checked_add(escaped)
            .and_then(|n| n.checked_add(suffix.len()))
            .ok_or_else(|| invalid("frame overflow"))?;
        if len > MAX_FRAME {
            return Err(invalid("frame too large"));
        }
        let mut head = (len as u32).to_ne_bytes();
        let sent_head = self.stream.write_all(&head);
        head.fill(0);
        sent_head?;
        self.stream.write_all(prefix)?;
        write_escaped(&mut self.stream, secret)?;
        self.stream.write_all(suffix)
    }
}

fn desktop_identity(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn write_frame(stream: &mut UnixStream, payload: &[u8]) -> io::Result<()> {
    if payload.len() > MAX_FRAME {
        return Err(invalid("frame too large"));
    }
    stream.write_all(&(payload.len() as u32).to_ne_bytes())?;
    stream.write_all(payload)
}
pub fn read_response<R: Read>(stream: &mut R) -> io::Result<Response> {
    let mut n = [0; 4];
    stream.read_exact(&mut n)?;
    let len = u32::from_ne_bytes(n) as usize;
    if len == 0 || len > MAX_FRAME {
        return Err(invalid("invalid greetd frame length"));
    }
    let mut data = vec![0; len];
    stream.read_exact(&mut data)?;
    serde_json::from_slice(&data).map_err(|_| invalid("malformed or ambiguous greetd JSON"))
}
fn quote(text: &str) -> String {
    serde_json::to_string(text).expect("string serialization cannot fail")
}
pub fn escaped_len(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .map(|b| {
            if *b == b'"' || *b == b'\\' {
                2
            } else if *b < 0x20 {
                6
            } else {
                1
            }
        })
        .sum()
}
pub fn write_escaped<W: Write>(out: &mut W, bytes: &[u8]) -> io::Result<()> {
    // The source byte is transient in a register/stack slot during this loop;
    // encoded scratch bytes are explicitly erased even when a write fails.
    for &b in bytes {
        let n = if b == b'"' || b == b'\\' {
            2
        } else if b < 0x20 {
            6
        } else {
            1
        };
        let mut esc = [0; 6];
        match b {
            b'"' => esc[..2].copy_from_slice(b"\\\""),
            b'\\' => esc[..2].copy_from_slice(b"\\\\"),
            0..=0x1f => esc.copy_from_slice(&[
                b'\\',
                b'u',
                b'0',
                b'0',
                b"0123456789abcdef"[(b >> 4) as usize],
                b"0123456789abcdef"[(b & 15) as usize],
            ]),
            _ => esc[0] = b,
        }
        let result = out.write_all(&esc[..n]);
        esc.zeroize();
        result?;
    }
    Ok(())
}
fn invalid(msg: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::Value;
    use std::{os::unix::net::UnixStream, thread};

    pub(crate) fn pair() -> (Client, UnixStream) {
        let (a, b) = UnixStream::pair().unwrap();
        (Client::new(a).unwrap(), b)
    }
    pub(crate) fn recv(s: &mut UnixStream) -> Value {
        let mut n = [0; 4];
        s.read_exact(&mut n).unwrap();
        let len = u32::from_ne_bytes(n) as usize;
        assert!(len <= MAX_FRAME);
        let mut b = vec![0; len];
        s.read_exact(&mut b).unwrap();
        serde_json::from_slice(&b).unwrap()
    }
    pub(crate) fn send(s: &mut UnixStream, v: &str) {
        write_frame(s, v.as_bytes()).unwrap();
    }
    fn success(s: &mut UnixStream) {
        send(s, r#"{"type":"success"}"#);
    }

    #[test]
    fn multiple_prompts_info_error_ack_and_secret_response() {
        let (mut c, mut peer) = pair();
        let t = thread::spawn(move || {
            assert_eq!(recv(&mut peer)["type"], "create_session");
            send(
                &mut peer,
                r#"{"type":"auth_message","auth_message_type":"info","auth_message":"welcome"}"#,
            );
            let ack = recv(&mut peer);
            assert_eq!(ack["type"], "post_auth_message_response");
            assert!(ack.get("response").is_none());
            send(
                &mut peer,
                r#"{"type":"auth_message","auth_message_type":"secret","auth_message":"Password"}"#,
            );
            let req = recv(&mut peer);
            assert_eq!(req["response"], "p\"w\nø");
            send(
                &mut peer,
                r#"{"type":"auth_message","auth_message_type":"error","auth_message":"try again"}"#,
            );
            let ack = recv(&mut peer);
            assert_eq!(ack["type"], "post_auth_message_response");
            assert!(ack.get("response").is_none());
            send(
                &mut peer,
                r#"{"type":"auth_message","auth_message_type":"visible","auth_message":"OTP"}"#,
            );
            assert_eq!(recv(&mut peer)["response"], "123");
            send(
                &mut peer,
                r#"{"type":"auth_message","auth_message_type":"secret","auth_message":"Second factor"}"#,
            );
            assert_eq!(recv(&mut peer)["response"], "456");
            success(&mut peer);
        });
        assert_eq!(
            c.create("alice").unwrap(),
            Event::Prompt(PromptStyle::Info, "welcome".into())
        );
        assert_eq!(
            c.acknowledge().unwrap(),
            Event::Prompt(PromptStyle::Secret, "Password".into())
        );
        let mut secret = SecretBuffer::new(32).unwrap();
        assert!(secret.push_utf8("p\"w\nø"));
        assert_eq!(
            c.respond(&mut secret).unwrap(),
            Event::Prompt(PromptStyle::Error, "try again".into())
        );
        assert!(secret.as_bytes().is_empty());
        assert_eq!(
            c.acknowledge().unwrap(),
            Event::Prompt(PromptStyle::Visible, "OTP".into())
        );
        assert!(secret.push_utf8("123"));
        assert_eq!(
            c.respond(&mut secret).unwrap(),
            Event::Prompt(PromptStyle::Secret, "Second factor".into())
        );
        assert!(secret.push_utf8("456"));
        assert_eq!(c.respond(&mut secret).unwrap(), Event::Authenticated);
        t.join().unwrap();
    }

    #[test]
    fn auth_failure_retry_cancel_account_change_and_start_failure() {
        let (mut c, mut p) = pair();
        let t = thread::spawn(move || {
            assert_eq!(recv(&mut p)["username"], "alice");
            send(
                &mut p,
                r#"{"type":"auth_message","auth_message_type":"secret","auth_message":"Password"}"#,
            );
            assert_eq!(recv(&mut p)["response"], "wrong");
            send(
                &mut p,
                r#"{"type":"error","error_type":"auth_error","description":"denied"}"#,
            );
            assert_eq!(recv(&mut p)["type"], "cancel_session");
            success(&mut p);
            assert_eq!(recv(&mut p)["username"], "alice");
            success(&mut p);
            assert_eq!(recv(&mut p)["type"], "start_session");
            send(
                &mut p,
                r#"{"type":"error","error_type":"error","description":"failed"}"#,
            );
            assert_eq!(recv(&mut p)["type"], "cancel_session");
            success(&mut p);
            assert_eq!(recv(&mut p)["username"], "bob");
            send(
                &mut p,
                r#"{"type":"auth_message","auth_message_type":"secret","auth_message":"Password"}"#,
            );
            assert_eq!(recv(&mut p)["type"], "cancel_session");
            success(&mut p);
            assert_eq!(recv(&mut p)["username"], "carol");
            success(&mut p);
        });
        assert_eq!(
            c.create("alice").unwrap(),
            Event::Prompt(PromptStyle::Secret, "Password".into())
        );
        let mut secret = SecretBuffer::new(16).unwrap();
        assert!(secret.push_utf8("wrong"));
        assert_eq!(c.respond(&mut secret).unwrap(), Event::Denied);
        assert!(secret.as_bytes().is_empty());
        assert_eq!(c.create("alice").unwrap(), Event::Authenticated);
        assert!(!c.start(&["session".into()], &[]).unwrap());
        assert_eq!(
            c.create("bob").unwrap(),
            Event::Prompt(PromptStyle::Secret, "Password".into())
        );
        // Account change explicitly cancels the old session before create.
        assert_eq!(c.create("carol").unwrap(), Event::Authenticated);
        t.join().unwrap();
    }

    /// greetd 0.10.3's context.rs: a failed session stays configuring, so create_session is
    /// refused until cancel_session, which replies with an error once the worker has exited.
    pub(crate) fn greetd_0_10_3(mut p: UnixStream, password: &str) {
        let (mut configuring, mut n): (Option<&str>, _) = (None, [0; 4]);
        while p.read_exact(&mut n).is_ok() {
            let mut b = vec![0; u32::from_ne_bytes(n) as usize];
            p.read_exact(&mut b).unwrap();
            let req: Value = serde_json::from_slice(&b).unwrap();
            let (next, reply) = match (req["type"].as_str().unwrap(), configuring) {
                ("create_session", None) => (
                    Some("question"),
                    r#"{"type":"auth_message","auth_message_type":"secret","auth_message":"Password:"}"#,
                ),
                ("create_session", Some(_)) => (
                    configuring,
                    r#"{"type":"error","error_type":"error","description":"a session is already being configured"}"#,
                ),
                ("post_auth_message_response", Some("question")) if req["response"] == password => {
                    (Some("ready"), r#"{"type":"success"}"#)
                }
                ("post_auth_message_response", Some("question")) => (
                    Some("failed"),
                    r#"{"type":"error","error_type":"auth_error","description":"pam_authenticate: AUTH_ERR"}"#,
                ),
                ("cancel_session", Some("failed")) => (
                    None,
                    r#"{"type":"error","error_type":"error","description":"unable to send message: Connection refused (os error 111)"}"#,
                ),
                ("cancel_session", _) | ("start_session", Some("ready")) => {
                    (None, r#"{"type":"success"}"#)
                }
                (other, state) => panic!("greetd: unexpected {other} in {state:?}"),
            };
            configuring = next;
            send(&mut p, reply);
        }
    }

    #[test]
    fn wrong_password_then_automatic_retry_logs_in_on_greetd_0_10_3() {
        let (mut c, p) = pair();
        let greetd = thread::spawn(move || greetd_0_10_3(p, "right"));
        let prompt = Event::Prompt(PromptStyle::Secret, "Password:".into());
        let mut secret = SecretBuffer::new(16).unwrap();
        assert_eq!(c.create("alice").unwrap(), prompt);
        assert!(secret.push_utf8("wrong"));
        assert_eq!(c.respond(&mut secret).unwrap(), Event::Denied);
        // The greeter's failure path, then its automatic create_session after the backoff.
        c.cancel().unwrap();
        assert_eq!(c.create("alice").unwrap(), prompt);
        assert!(secret.push_utf8("right"));
        assert_eq!(c.respond(&mut secret).unwrap(), Event::Authenticated);
        assert!(c.start(&["niri-session".into()], &[]).unwrap());
        drop(c);
        greetd.join().unwrap();
    }

    #[test]
    fn malformed_oversized_truncated_and_disconnect_fail_closed() {
        for mode in 0..6 {
            let (mut c, mut p) = pair();
            let t = thread::spawn(move || {
                let _ = recv(&mut p);
                match mode {
                    0 => {
                        p.write_all(&0u32.to_ne_bytes()).unwrap();
                    }
                    1 => {
                        p.write_all(&((MAX_FRAME + 1) as u32).to_ne_bytes())
                            .unwrap();
                    }
                    2 => {
                        p.write_all(&4u32.to_ne_bytes()).unwrap();
                        p.write_all(b"{").unwrap();
                    }
                    3 => {
                        p.write_all(&4u32.to_ne_bytes()).unwrap();
                        p.write_all(b"{\"x").unwrap();
                    }
                    4 => {
                        p.write_all(&1u32.to_ne_bytes()).unwrap();
                        p.write_all(b"x").unwrap();
                    }
                    _ => {
                        let raw=br#"{"type":"success","type":"error","error_type":"auth_error","description":"bad"}"#;
                        p.write_all(&(raw.len() as u32).to_ne_bytes()).unwrap();
                        p.write_all(raw).unwrap();
                    }
                }
            });
            assert!(c.create("alice").is_err());
            t.join().unwrap();
        }
        let (mut c, mut p) = pair();
        let t = thread::spawn(move || {
            let _ = recv(&mut p);
            let _ = p.write_all(&3u32.to_ne_bytes());
        });
        assert!(c.create("alice").is_err());
        t.join().unwrap();
    }

    #[test]
    fn start_requires_authentication_and_cancel_clears_state() {
        let (mut c, mut p) = pair();
        let t = thread::spawn(move || {
            assert_eq!(recv(&mut p)["type"], "create_session");
            success(&mut p);
            assert_eq!(recv(&mut p)["type"], "cancel_session");
            success(&mut p);
        });
        assert!(c.start(&["x".into()], &[]).is_err());
        assert_eq!(c.create("u").unwrap(), Event::Authenticated);
        c.cancel().unwrap();
        assert!(c.acknowledge().is_err());
        t.join().unwrap();
    }

    #[test]
    fn cancel_without_active_session_does_not_send_ipc() {
        let (mut c, mut peer) = pair();
        peer.set_nonblocking(true).unwrap();
        c.cancel().unwrap();
        let mut byte = [0];
        assert_eq!(
            peer.read(&mut byte).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn disconnect_during_authentication_clears_secret_and_is_not_success() {
        let (mut c, mut p) = pair();
        let t = thread::spawn(move || {
            let _ = recv(&mut p);
            send(
                &mut p,
                r#"{"type":"auth_message","auth_message_type":"secret","auth_message":"Password"}"#,
            );
            let _ = recv(&mut p);
        });
        assert_eq!(
            c.create("u").unwrap(),
            Event::Prompt(PromptStyle::Secret, "Password".into())
        );
        let mut secret = SecretBuffer::new(8).unwrap();
        assert!(secret.push_utf8("pw"));
        assert!(c.respond(&mut secret).is_err());
        assert!(secret.as_bytes().is_empty());
        t.join().unwrap();
    }

    #[test]
    fn auth_message_during_start_is_never_success_or_retryable() {
        let (mut c, mut p) = pair();
        let t = thread::spawn(move || {
            let _ = recv(&mut p);
            success(&mut p);
            let _ = recv(&mut p);
            send(
                &mut p,
                r#"{"type":"auth_message","auth_message_type":"secret","auth_message":"late"}"#,
            );
        });
        assert_eq!(c.create("u").unwrap(), Event::Authenticated);
        assert!(c.start(&["cmd".into()], &[]).is_err());
        assert!(c.start(&["cmd".into()], &[]).is_err());
        t.join().unwrap();
    }

    #[test]
    fn successful_start_preserves_quoted_command_and_environment() {
        let (mut c, mut p) = pair();
        let t = thread::spawn(move || {
            let create = recv(&mut p);
            assert_eq!(create["type"], "create_session");
            success(&mut p);
            let start = recv(&mut p);
            assert_eq!(start["type"], "start_session");
            assert_eq!(
                start["cmd"],
                serde_json::json!([
                    "/usr/bin/env",
                    "a b",
                    "O'Reilly",
                    "$x",
                    "`id`",
                    "semi;",
                    "line\nnext",
                    "",
                    "\\'"
                ])
            );
            assert_eq!(
                start["env"],
                serde_json::json!(["XDG_SESSION_TYPE=wayland", "XDG_CURRENT_DESKTOP=Nacre"])
            );
            success(&mut p);
        });
        assert_eq!(c.create("alice").unwrap(), Event::Authenticated);
        for bad in [
            "HOME=/home/greeter",
            "LD_PRELOAD=x",
            "WAYLAND_DISPLAY=x",
            "DEBUG=1",
            "XDG_SESSION_TYPE=x11",
            "XDG_CURRENT_DESKTOP=a;id",
            "bad",
        ] {
            assert!(c.start(&["'session'".into()], &[bad.into()]).is_err());
        }
        let cmd = vec![
            "/usr/bin/env".into(),
            "a b".into(),
            "O'Reilly".into(),
            "$x".into(),
            "`id`".into(),
            "semi;".into(),
            "line\nnext".into(),
            String::new(),
            "\\'".into(),
        ];
        let env = vec![
            "XDG_SESSION_TYPE=wayland".into(),
            "XDG_CURRENT_DESKTOP=Nacre".into(),
        ];
        assert!(c.start(&cmd, &env).unwrap());
        t.join().unwrap();
    }
}
