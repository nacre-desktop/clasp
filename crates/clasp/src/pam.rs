//! Same-UID PAM worker and bounded binary prompt protocol.
//!
//! Run `serve_worker` only in a dedicated child with a private UnixStream.
//! The parent protocol contains prompt text and opaque response bytes only;
//! it must never route response bytes through Luau, serde, or logging.

use std::{
    ffi::{CStr, CString},
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    ptr,
    time::Duration,
};

const MAX_FRAME: usize = 4096;
const MAX_PROMPTS: usize = 32;
const SERVICE: &[u8] = b"clasp-lock\0";
const PROMPT_OFF: i32 = 1;
const PROMPT_ON: i32 = 2;
const ERROR_MSG: i32 = 3;
const TEXT_INFO: i32 = 4;
const PAM_SUCCESS: i32 = 0;
const PAM_AUTH_ERR: i32 = 7;
const PAM_USER: i32 = 2;
const PAM_NEW_AUTHTOK_REQD: i32 = 12;
const PAM_CONV_ERR: i32 = 19;
const PAM_SILENT: i32 = 0x8000;
const PAM_DISALLOW_NULL_AUTHTOK: i32 = 0x0001;

#[repr(C)]
struct PamHandle {
    _private: [u8; 0],
}
#[repr(C)]
struct PamMessage {
    msg_style: i32,
    msg: *const libc::c_char,
}
#[repr(C)]
struct PamResponse {
    resp: *mut libc::c_char,
    resp_retcode: i32,
}
#[repr(C)]
struct PamConv {
    conv: Option<
        unsafe extern "C" fn(
            i32,
            *mut *const PamMessage,
            *mut *mut PamResponse,
            *mut libc::c_void,
        ) -> i32,
    >,
    appdata_ptr: *mut libc::c_void,
}

#[link(name = "pam")]
unsafe extern "C" {
    fn pam_start(
        service: *const libc::c_char,
        user: *const libc::c_char,
        conv: *const PamConv,
        handle: *mut *mut PamHandle,
    ) -> i32;
    fn pam_authenticate(handle: *mut PamHandle, flags: i32) -> i32;
    fn pam_acct_mgmt(handle: *mut PamHandle, flags: i32) -> i32;
    fn pam_get_item(
        handle: *const PamHandle,
        item_type: i32,
        item: *mut *const libc::c_void,
    ) -> i32;
    fn pam_end(handle: *mut PamHandle, status: i32) -> i32;
}

/// Worker entry point. The child should be killed by its parent on cancellation
/// using the exact recorded PID; this function never has an unlock capability.
pub fn serve_worker(mut stream: UnixStream) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(60)))?;
    stream.set_write_timeout(Some(Duration::from_secs(60)))?;
    // Linux-PAM otherwise falls back to "other" when a service is missing.
    if unsafe { libc::getuid() != libc::geteuid() || libc::getgid() != libc::getegid() }
        || !dedicated_policy_available()
    {
        return write_result(&mut stream, 2);
    }
    let username = current_username(unsafe { libc::getuid() })?;
    let mut context = Conversation {
        stream: &mut stream,
        prompts: 0,
    };
    let conv = PamConv {
        conv: Some(conversation),
        appdata_ptr: (&mut context as *mut Conversation<'_>).cast(),
    };
    let mut handle = ptr::null_mut();
    let start = unsafe {
        pam_start(
            SERVICE.as_ptr().cast(),
            username.as_ptr(),
            &conv,
            &mut handle,
        )
    };
    if start != PAM_SUCCESS || handle.is_null() {
        if !handle.is_null() {
            unsafe {
                pam_end(handle, start);
            }
        }
        return write_result(&mut stream, 2);
    }
    let mut status = unsafe { pam_authenticate(handle, PAM_SILENT | PAM_DISALLOW_NULL_AUTHTOK) };
    if status == PAM_SUCCESS && !same_identity(handle, &username) {
        status = PAM_AUTH_ERR;
    }
    let mut account = false;
    if status == PAM_SUCCESS {
        status = unsafe { pam_acct_mgmt(handle, PAM_SILENT) };
        account = status != PAM_SUCCESS;
    }
    if status == PAM_SUCCESS && !same_identity(handle, &username) {
        status = PAM_AUTH_ERR;
    }
    unsafe {
        pam_end(handle, status);
    }
    write_result(&mut stream, worker_result(status, account))
}

/// The result byte (see `WorkerEvent`) for the final PAM status; `account` when pam_acct_mgmt
/// returned it.
fn worker_result(status: i32, account: bool) -> u8 {
    match status {
        PAM_SUCCESS => 0,
        PAM_CONV_ERR => 2,
        PAM_NEW_AUTHTOK_REQD if account => 3,
        _ if account => 4,
        _ => 1,
    }
}

pub fn dedicated_policy_available() -> bool {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open("/etc/pam.d/clasp-lock")
        .and_then(|file| file.metadata())
        .is_ok_and(|m| m.is_file() && m.uid() == 0 && m.mode() & 0o022 == 0)
}

/// pam_unix's own unprivileged blank-password test: its setuid helper accepts an empty password
/// under `nullok` only for an account that has none, and logs nothing for the test. A password,
/// a non-local account or no helper all read as "has a password".
pub fn password_is_empty() -> bool {
    let Ok(user) = current_username(unsafe { libc::getuid() }) else {
        return false;
    };
    // Arch's path, then Debian's.
    let helpers = ["/usr/bin/unix_chkpwd", "/usr/sbin/unix_chkpwd"];
    blank_accepted(&helpers, user.as_bytes(), Duration::from_secs(2))
}

/// Asks the first helper that spawns, whatever it answers: on Arch both paths are one file,
/// and each run hashes a password. No answer within `limit` reads as "has a password".
fn blank_accepted(helpers: &[&str], user: &[u8], limit: Duration) -> bool {
    use std::{os::unix::ffi::OsStrExt, process::Stdio};
    let Some(mut child) = helpers.iter().find_map(|helper| {
        std::process::Command::new(helper)
            .arg(std::ffi::OsStr::from_bytes(user))
            .arg("nullok")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()
    }) else {
        return false;
    };
    // The password as pam_unix sends it: NUL-terminated, here empty.
    let _ = child.stdin.take().map(|mut stdin| stdin.write_all(&[0]));
    let deadline = std::time::Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5))
            }
            _ => {
                // A hung helper must not hang the lock request. Our own child, by its handle.
                let _ = child.kill();
                let _ = child.wait();
                // Not crate::log: the fuzz crate compiles this file without main.rs.
                let _ = writeln!(io::stderr(), "clasp: password_check_timed_out");
                return false;
            }
        }
    }
}

fn same_identity(handle: *mut PamHandle, expected: &CStr) -> bool {
    let mut item = ptr::null();
    if unsafe { pam_get_item(handle, PAM_USER, &mut item) } != PAM_SUCCESS || item.is_null() {
        return false;
    }
    let bytes = expected.to_bytes();
    let text = item.cast::<libc::c_char>();
    unsafe {
        libc::strnlen(text, bytes.len() + 1) == bytes.len()
            && std::slice::from_raw_parts(item.cast::<u8>(), bytes.len()) == bytes
    }
}

/// Prompt styles exposed to the UI. Secret prompt response contents are bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PromptStyle {
    Secret = 1,
    Visible = 2,
    Info = 3,
    Error = 4,
}

/// One bounded worker event. Prompt content is public PAM text; never render
/// it as markup. Finished status is 0 success, 1 authentication denial, 2 worker, policy or
/// conversation failure, 3 expired password, 4 another account-stage denial.
pub enum WorkerEvent {
    Prompt(PromptStyle, Vec<u8>),
    Finished(u8),
}

pub fn read_prompt<R: Read>(stream: &mut R) -> io::Result<WorkerEvent> {
    let (kind, payload) = read_frame(stream)?;
    if kind == 5 {
        if payload.len() != 1 || payload[0] > 4 {
            return Err(invalid_data("invalid worker result"));
        }
        return Ok(WorkerEvent::Finished(payload[0]));
    }
    let style = match kind {
        1 => PromptStyle::Secret,
        2 => PromptStyle::Visible,
        3 => PromptStyle::Info,
        4 => PromptStyle::Error,
        _ => return Err(invalid_data("unexpected worker frame")),
    };
    Ok(WorkerEvent::Prompt(style, payload))
}

/// Respond to the current prompt. Secret slices must be passed directly from
/// protected storage and cleared immediately by the caller afterwards.
pub fn write_response(stream: &mut UnixStream, response: &[u8]) -> io::Result<()> {
    if response.len() > MAX_FRAME || response.contains(&0) {
        return Err(invalid_data("invalid response length or NUL"));
    }
    write_frame(stream, 0x80, response)
}

/// Acknowledge an information or error message with an empty frame.
pub fn acknowledge_message(stream: &mut UnixStream) -> io::Result<()> {
    write_frame(stream, 0x81, &[])
}

struct Conversation<'a> {
    stream: &'a mut UnixStream,
    prompts: usize,
}

unsafe extern "C" fn conversation(
    count: i32,
    messages: *mut *const PamMessage,
    responses: *mut *mut PamResponse,
    data: *mut libc::c_void,
) -> i32 {
    if count <= 0
        || count as usize > MAX_PROMPTS
        || messages.is_null()
        || responses.is_null()
        || data.is_null()
    {
        return PAM_CONV_ERR;
    }
    unsafe {
        *responses = ptr::null_mut();
    }
    let ctx = unsafe { &mut *(data.cast::<Conversation<'_>>()) };
    ctx.prompts = ctx.prompts.saturating_add(count as usize);
    if ctx.prompts > MAX_PROMPTS {
        return PAM_CONV_ERR;
    }
    let mut out = Vec::<PamResponse>::new();
    if out.try_reserve(count as usize).is_err() {
        return PAM_CONV_ERR;
    }
    for index in 0..count as usize {
        let Some(response) = answer(ctx, unsafe { *messages.add(index) }) else {
            wipe_responses(&mut out);
            return PAM_CONV_ERR;
        };
        out.push(response);
    }
    let raw = unsafe { libc::calloc(out.len(), std::mem::size_of::<PamResponse>()) }
        .cast::<PamResponse>();
    if raw.is_null() {
        wipe_responses(&mut out);
        return PAM_CONV_ERR;
    }
    // PAM's conversation ABI transfers these malloc allocations to libpam.
    // We cannot reliably wipe them after this point: PAM modules may retain or
    // free them internally. The worker exits after pam_end to bound lifetime.
    unsafe {
        ptr::copy_nonoverlapping(out.as_ptr(), raw, out.len());
        *responses = raw;
    }
    PAM_SUCCESS
}

/// Relays one PAM message to the UI; `None` fails the whole conversation.
fn answer(ctx: &mut Conversation<'_>, msg: *const PamMessage) -> Option<PamResponse> {
    if msg.is_null() {
        return None;
    }
    let (style, message) = unsafe { ((*msg).msg_style, (*msg).msg) };
    let text_len = if message.is_null() {
        0
    } else {
        unsafe { libc::strnlen(message, MAX_FRAME + 1) }
    };
    if text_len > MAX_FRAME {
        return None;
    }
    let text = if text_len == 0 {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(message.cast::<u8>(), text_len) }
    };
    match style {
        PROMPT_OFF | PROMPT_ON => {
            write_frame(ctx.stream, if style == PROMPT_OFF { 1 } else { 2 }, text).ok()?;
            let (0x80, length) = read_header(ctx.stream).ok()? else {
                return None;
            };
            let mut bytes = crate::secret::SecretBuffer::new(MAX_FRAME).ok()?;
            if bytes.read_exact_from(ctx.stream, length).is_err() || bytes.as_bytes().contains(&0) {
                return None;
            }
            let secret = bytes.as_bytes();
            let mem = unsafe { libc::malloc(secret.len() + 1) }.cast::<u8>();
            if mem.is_null() {
                return None;
            }
            unsafe {
                ptr::copy_nonoverlapping(secret.as_ptr(), mem, secret.len());
                *mem.add(secret.len()) = 0;
            }
            Some(PamResponse {
                resp: mem.cast(),
                resp_retcode: 0,
            })
        }
        TEXT_INFO | ERROR_MSG => {
            write_frame(ctx.stream, if style == TEXT_INFO { 3 } else { 4 }, text).ok()?;
            // Every message is acknowledged so repeated/info-only exchanges
            // have bounded framing and cancellation semantics.
            let Ok((0x81, 0)) = read_header(ctx.stream) else {
                return None;
            };
            Some(PamResponse {
                resp: ptr::null_mut(),
                resp_retcode: 0,
            })
        }
        _ => None,
    }
}

fn current_username(uid: libc::uid_t) -> io::Result<CString> {
    let mut storage = vec![0u8; 16 * 1024];
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut found = ptr::null_mut();
    let rc = unsafe {
        libc::getpwuid_r(
            uid,
            &mut entry,
            storage.as_mut_ptr().cast(),
            storage.len(),
            &mut found,
        )
    };
    if rc != 0 || found.is_null() || entry.pw_name.is_null() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "cannot resolve current UID",
        ));
    }
    let name = unsafe { CStr::from_ptr(entry.pw_name) }.to_bytes();
    CString::new(name)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid account name"))
}

fn write_result(stream: &mut UnixStream, result: u8) -> io::Result<()> {
    write_frame(stream, 5, &[result])
}
fn write_frame(stream: &mut UnixStream, kind: u8, body: &[u8]) -> io::Result<()> {
    if body.len() > MAX_FRAME {
        return Err(invalid_data("frame too large"));
    }
    stream.write_all(&[kind])?;
    stream.write_all(&(body.len() as u32).to_be_bytes())?;
    stream.write_all(body)
}
fn read_header<R: Read>(stream: &mut R) -> io::Result<(u8, usize)> {
    let mut head = [0u8; 5];
    stream.read_exact(&mut head)?;
    let len = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
    if len > MAX_FRAME {
        return Err(invalid_data("frame too large"));
    }
    Ok((head[0], len))
}
fn read_frame<R: Read>(stream: &mut R) -> io::Result<(u8, Vec<u8>)> {
    let (kind, len) = read_header(stream)?;
    let mut body = vec![0; len];
    stream.read_exact(&mut body)?;
    Ok((kind, body))
}
fn invalid_data(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
fn wipe_responses(responses: &mut [PamResponse]) {
    for response in responses {
        if !response.resp.is_null() {
            unsafe {
                let len = libc::strnlen(response.resp, MAX_FRAME + 1).min(MAX_FRAME);
                for i in 0..=len {
                    ptr::write_volatile(response.resp.cast::<u8>().add(i), 0);
                }
                libc::free(response.resp.cast());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    fn allow_throwaway_container_pam() {
        assert_eq!(
            std::env::var("CLASP_CONTAINER_PAM_TEST").as_deref(),
            Ok("1")
        );
        assert_eq!(unsafe { libc::getuid() }, unsafe { libc::geteuid() });
        assert_eq!(
            current_username(unsafe { libc::getuid() })
                .unwrap()
                .as_bytes(),
            b"clasp-test"
        );
    }

    fn run_throwaway_pam(response: &'static [u8]) -> u8 {
        let (mut parent, child) = UnixStream::pair().unwrap();
        let worker = thread::spawn(move || serve_worker(child).unwrap());
        loop {
            match read_prompt(&mut parent).unwrap() {
                WorkerEvent::Prompt(PromptStyle::Secret | PromptStyle::Visible, _) => {
                    write_response(&mut parent, response).unwrap()
                }
                WorkerEvent::Prompt(PromptStyle::Info | PromptStyle::Error, _) => {
                    acknowledge_message(&mut parent).unwrap()
                }
                WorkerEvent::Finished(result) => {
                    worker.join().unwrap();
                    return result;
                }
            }
        }
    }

    #[test]
    fn repeated_prompts_and_info_ack_round_trip() {
        let (mut ui, mut worker) = UnixStream::pair().unwrap();
        let join = thread::spawn(move || {
            write_frame(&mut worker, 1, b"Password:").unwrap();
            let (kind, first) = read_frame(&mut worker).unwrap();
            assert_eq!(kind, 0x80);
            assert_eq!(first, b"first-response");
            write_frame(&mut worker, 3, b"Insert token:").unwrap();
            assert_eq!(read_frame(&mut worker).unwrap(), (0x81, Vec::new()));
            write_frame(&mut worker, 1, b"Token:").unwrap();
            let (kind, second) = read_frame(&mut worker).unwrap();
            assert_eq!(kind, 0x80);
            assert_eq!(second, b"second-response");
            write_result(&mut worker, 0).unwrap();
        });

        assert!(
            matches!(read_prompt(&mut ui).unwrap(), WorkerEvent::Prompt(PromptStyle::Secret, text) if text == b"Password:")
        );
        write_response(&mut ui, b"first-response").unwrap();
        assert!(
            matches!(read_prompt(&mut ui).unwrap(), WorkerEvent::Prompt(PromptStyle::Info, text) if text == b"Insert token:")
        );
        acknowledge_message(&mut ui).unwrap();
        assert!(
            matches!(read_prompt(&mut ui).unwrap(), WorkerEvent::Prompt(PromptStyle::Secret, text) if text == b"Token:")
        );
        write_response(&mut ui, b"second-response").unwrap();
        assert!(matches!(
            read_prompt(&mut ui).unwrap(),
            WorkerEvent::Finished(0)
        ));
        join.join().unwrap();
    }

    #[test]
    fn pam_statuses_map_to_distinct_results() {
        // Regression (audit 1212 item 7): an expired password and a lost policy read as 1.
        const PAM_ACCT_EXPIRED: i32 = 13;
        assert_eq!(worker_result(PAM_SUCCESS, false), 0);
        assert_eq!(worker_result(PAM_AUTH_ERR, false), 1);
        assert_eq!(worker_result(PAM_CONV_ERR, false), 2);
        assert_eq!(worker_result(PAM_CONV_ERR, true), 2);
        assert_eq!(worker_result(PAM_NEW_AUTHTOK_REQD, true), 3);
        assert_eq!(worker_result(PAM_ACCT_EXPIRED, true), 4);
    }

    #[test]
    fn the_blank_password_check_asks_one_helper_and_is_bounded() {
        // Stub helpers: `true` accepts, `false` refuses, `yes` never answers.
        let s = Duration::from_secs;
        assert!(blank_accepted(&["/usr/bin/true"], b"x", s(10)));
        assert!(blank_accepted(
            &["/nonexistent", "/usr/bin/true"],
            b"x",
            s(10)
        ));
        // The first that spawns decides: its refusal is not retried on the next path.
        assert!(!blank_accepted(
            &["/usr/bin/false", "/usr/bin/true"],
            b"x",
            s(10)
        ));
        assert!(!blank_accepted(&["/nonexistent"], b"x", s(10)));
        let start = std::time::Instant::now();
        assert!(!blank_accepted(
            &["/usr/bin/yes"],
            b"x",
            Duration::from_millis(50)
        ));
        assert!(start.elapsed() < s(5));
    }

    #[test]
    fn disconnected_parent_cancels_pending_response() {
        let (ui, mut worker) = UnixStream::pair().unwrap();
        drop(ui);
        assert!(read_header(&mut worker).is_err());
    }

    /// Run inside the private CI container with its throwaway clasp-test account
    /// and only after installing the fixture `clasp-lock` service policy.
    #[test]
    #[ignore = "requires a private container PAM policy and throwaway account"]
    fn real_pam_correct_and_incorrect_password() {
        allow_throwaway_container_pam();
        assert!(!password_is_empty());
        assert_eq!(run_throwaway_pam(b"clasp-test-only"), 0);
        assert_eq!(run_throwaway_pam(b"wrong-throwaway-password"), 1);
    }

    #[test]
    #[ignore = "requires the throwaway account with its password deleted"]
    fn real_account_without_a_password_is_detected() {
        allow_throwaway_container_pam();
        assert!(password_is_empty());
    }

    /// The private fixture PAM module issues secret, visible, info and error
    /// messages before success; no host PAM policy or account is consulted.
    #[test]
    #[ignore = "requires the private multi-prompt PAM fixture module"]
    fn real_pam_multiple_prompts() {
        allow_throwaway_container_pam();
        assert_eq!(run_throwaway_pam(b"clasp-test-only"), 0);
    }

    #[test]
    #[ignore = "requires the private PAM identity-change fixture"]
    fn real_pam_identity_change_is_denied() {
        allow_throwaway_container_pam();
        assert_eq!(run_throwaway_pam(b"clasp-test-only"), 1);
    }

    #[test]
    #[ignore = "requires the dedicated service to be absent in the test container"]
    fn real_pam_missing_policy_is_refused() {
        allow_throwaway_container_pam();
        assert_eq!(run_throwaway_pam(b"clasp-test-only"), 2);
    }
}
