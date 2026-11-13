// SPDX-License-Identifier: GPL-3.0-only
//! PAM worker frames as read by the lock UI: raw bytes and the same bytes framed.
#![no_main]
use clasp_fuzz::pam::read_prompt;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = read_prompt(&mut &data[..]);
    let (kind, body) = data.split_first().unwrap_or((&1, &[]));
    let mut framed = vec![*kind];
    framed.extend_from_slice(&(body.len() as u32).to_be_bytes());
    framed.extend_from_slice(body);
    let _ = read_prompt(&mut &framed[..]);
});
