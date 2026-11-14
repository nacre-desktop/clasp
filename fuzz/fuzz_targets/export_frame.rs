// SPDX-License-Identifier: GPL-3.0-only
//! Root's side of the appearance export: the CLASPRAW frame reader and the palette
//! re-validation that follows it. Raw bytes, then an exact frame built from fuzzed sizes
//! so the pixel and palette paths run; a built frame is accepted iff it is within limits.
#![no_main]
use clasp_fuzz::{appearance::validate_export_palette, export::read_frame};
use libfuzzer_sys::fuzz_target;

const PALETTE: &[u8] = include_bytes!("../../assets/palette-neutral.json");

/// Root's steps on the decode child's output, with the contract checked on acceptance.
fn root_reads(frame: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let (image, palette) = read_frame(&mut &frame[..]).ok()?;
    let (width, height) = (image.width(), image.height());
    let channels = usize::from(image.color().channel_count());
    assert!((1..=16384).contains(&width) && (1..=16384).contains(&height));
    assert!(u64::from(width) * u64::from(height) <= 64_000_000);
    assert!(matches!(channels, 3 | 4));
    let pixels = width as usize * height as usize * channels;
    assert_eq!(image.as_bytes().len(), pixels);
    assert!((1..=65536).contains(&palette.len()));
    assert_eq!(frame.len(), 24 + pixels + palette.len());
    let _ = validate_export_palette(&palette);
    Some((image.into_bytes(), palette))
}

fuzz_target!(|data: &[u8]| {
    root_reads(data);
    // flags: bit 0 RGBA, bit 1 the bundled valid palette, bits 2-3 = 1/2 one byte extra/missing.
    let [flags, w0, w1, h0, h1, rest @ ..] = data else {
        return;
    };
    let width = u32::from(u16::from_le_bytes([*w0, *w1]));
    let height = u32::from(u16::from_le_bytes([*h0, *h1]));
    let channels = 3 + u32::from(flags & 1);
    let len = width as usize * height as usize * channels as usize;
    // Lying headers are the raw path's job; built frames stay small.
    if len > 1 << 22 {
        return;
    }
    let mut pixels = rest.to_vec();
    pixels.resize(len, 0);
    let palette = if flags & 2 != 0 { PALETTE } else { rest };
    let mut frame = b"CLASPRAW".to_vec();
    for field in [width, height, channels, palette.len() as u32] {
        frame.extend_from_slice(&field.to_le_bytes());
    }
    frame.extend_from_slice(&pixels);
    frame.extend_from_slice(palette);
    let mutation = (flags >> 2) & 3;
    match mutation {
        1 => frame.push(0),
        2 => frame.truncate(frame.len() - 1),
        _ => {}
    }
    let valid = !matches!(mutation, 1 | 2)
        && (1..=16384).contains(&width)
        && (1..=16384).contains(&height)
        && (1..=65536).contains(&palette.len());
    let read = root_reads(&frame);
    assert_eq!(read.is_some(), valid);
    if let Some((got_pixels, got_palette)) = read {
        assert!(got_pixels == pixels && got_palette == palette);
        assert!(flags & 2 == 0 || validate_export_palette(&got_palette).is_ok());
    }
});
