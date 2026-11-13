// SPDX-License-Identifier: GPL-3.0-only
//! greetd secret JSON escaping (length and decode round trip) and SecretBuffer
//! editing (bounded, always whole UTF-8 scalars).
#![no_main]
use clasp_fuzz::greet_ipc::{escaped_len, write_escaped};
use clasp_fuzz::secret::SecretBuffer;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let mut out = Vec::new();
    write_escaped(&mut out, data).unwrap();
    assert_eq!(out.len(), escaped_len(data));
    if let Ok(text) = std::str::from_utf8(data) {
        let mut json = vec![b'"'];
        json.extend_from_slice(&out);
        json.push(b'"');
        assert_eq!(serde_json::from_slice::<String>(&json).unwrap(), text);
    }
    let mut secret = SecretBuffer::new(64).unwrap();
    for chunk in data.chunks(4) {
        let mut word = [0u8; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        let value = u32::from_le_bytes(word);
        if value % 7 == 0 {
            secret.backspace();
        } else {
            secret.push_codepoint(value);
        }
        assert!(secret.as_bytes().len() <= 64);
        assert!(std::str::from_utf8(secret.as_bytes()).is_ok());
    }
});
