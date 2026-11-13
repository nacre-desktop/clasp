// SPDX-License-Identifier: GPL-3.0-only
//! greetd length-prefixed JSON frames: raw bytes and the same bytes framed.
#![no_main]
use clasp_fuzz::greet_ipc::read_response;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = read_response(&mut &data[..]);
    let mut framed = (data.len() as u32).to_ne_bytes().to_vec();
    framed.extend_from_slice(data);
    let _ = read_response(&mut &framed[..]);
});
