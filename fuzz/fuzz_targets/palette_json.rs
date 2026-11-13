// SPDX-License-Identifier: GPL-3.0-only
//! Palette JSON: the greeter's export validation (serde schema, roles, colours,
//! contrast) and the lock's `--palette` path, which hands raw bytes to Bead.
#![no_main]
use clasp_fuzz::appearance::validate_export_palette;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = validate_export_palette(data);
    let _ = bead_render::Palette::parse(data);
});
