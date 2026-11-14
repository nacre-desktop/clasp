// SPDX-License-Identifier: GPL-3.0-only
//! `clasp export-appearance UID`, run as root by `clasp-appearance@UID.service`: turns
//! the pair UID staged in /var/lib/clasp/inbox/UID into a login appearance generation
//! (docs/appearance-export.md, Writer). Reads only that inbox, writes only below
//! /var/lib/clasp/appearance, and never follows a name the user controls. Root never
//! decodes the staged bytes: `clasp decode-appearance`, a child running as UID, reads the
//! pair and returns a fixed raw frame (header, pixels, palette) over a pipe.
use crate::appearance::{
    decode_export_png, open_path_dir, openat_file, read_export_file, system_dir,
    validate_export_palette,
};
use image::DynamicImage;
use sha2::{Digest, Sha256};
use std::{
    ffi::{CStr, CString},
    fs::{File, Permissions},
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            fs::{MetadataExt, PermissionsExt},
            process::CommandExt,
        },
    },
    path::PathBuf,
    process::{Command, Stdio},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const DIR: i32 = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
const WALLPAPER_LIMIT: u64 = 128 * 1024 * 1024;
const PALETTE_LIMIT: u32 = 65536;
/// Raw frame: magic, then little-endian u32 width, height, channels (3 or 4) and palette
/// length, then exactly width × height × channels pixel bytes and the palette bytes.
const RAW_MAGIC: &[u8; 8] = b"CLASPRAW";
/// The decode child reads the inbox from descriptor 3 and writes the frame to 4.
const INBOX_FD: i32 = 3;
const FRAME_FD: i32 = 4;

pub fn run(uid: u32) -> Result<String> {
    // setuid(0) is a no-op: the decode child would parse the staged bytes as root.
    if uid == 0 {
        return Err("uid 0 refused".into());
    }
    export(&system_dir()?, uid, 0)
}

/// `clasp decode-appearance`: the unprivileged step, started only by [`export`].
pub fn decode() -> Result<()> {
    for fd in [INBOX_FD, FRAME_FD] {
        if unsafe { libc::fcntl(fd, libc::F_GETFD) } < 0 {
            return Err("missing descriptor".into());
        }
    }
    decode_step(INBOX_FD, &mut unsafe { File::from_raw_fd(FRAME_FD) })
}

/// Reads the pair as the inbox owner (our own uid after the drop) and writes the raw frame.
fn decode_step(inbox: i32, frame: &mut impl Write) -> Result<()> {
    let uid = unsafe { libc::geteuid() };
    let palette = read_export_file(inbox, c"palette.json", u64::from(PALETTE_LIMIT), uid)
        .map_err(|_| "missing or unsafe staged palette.json")?;
    validate_export_palette(&palette).map_err(|_| "invalid palette")?;
    let wallpaper = read_export_file(inbox, c"wallpaper.png", WALLPAPER_LIMIT, uid)
        .map_err(|_| "missing or unsafe staged wallpaper.png")?;
    // The staged bytes are freed once decoded (peak memory stays under the unit's cap).
    let image = decode_export_png(&wallpaper).map_err(|_| "invalid wallpaper")?;
    drop(wallpaper);
    let (width, height) = (image.width(), image.height());
    let (channels, pixels) = if image.color().has_alpha() {
        (4, image.into_rgba8().into_raw())
    } else {
        (3, image.into_rgb8().into_raw())
    };
    frame.write_all(RAW_MAGIC)?;
    for field in [width, height, channels, palette.len() as u32] {
        frame.write_all(&field.to_le_bytes())?;
    }
    frame.write_all(&pixels)?;
    frame.write_all(&palette)?;
    Ok(frame.flush()?)
}

/// The only parser root runs on the child's output: fixed header, exact byte counts, EOF.
pub fn read_frame(frame: &mut impl Read) -> Result<(DynamicImage, Vec<u8>)> {
    let mut header = [0; 24];
    frame.read_exact(&mut header)?;
    let field = |i: usize| u32::from_le_bytes(header[8 + 4 * i..12 + 4 * i].try_into().unwrap());
    let (width, height, channels, palette_len) = (field(0), field(1), field(2), field(3));
    if header[..8] != *RAW_MAGIC
        || !(1..=16384).contains(&width)
        || !(1..=16384).contains(&height)
        || u64::from(width) * u64::from(height) > 64_000_000
        || !matches!(channels, 3 | 4)
        || !(1..=PALETTE_LIMIT).contains(&palette_len)
    {
        return Err("invalid frame header".into());
    }
    let mut pixels = vec![0; (width * height * channels) as usize];
    frame.read_exact(&mut pixels)?;
    let mut palette = vec![0; palette_len as usize];
    frame.read_exact(&mut palette)?;
    if frame.read(&mut [0])? != 0 {
        return Err("trailing frame bytes".into());
    }
    let image = if channels == 4 {
        DynamicImage::ImageRgba8(image::RgbaImage::from_raw(width, height, pixels).unwrap())
    } else {
        DynamicImage::ImageRgb8(image::RgbImage::from_raw(width, height, pixels).unwrap())
    };
    Ok((image, palette))
}

fn decode_command() -> Command {
    // The running image, like main's self_command (this file is also built into fuzz/).
    let mut command = Command::new("/proc/self/exe");
    command.env_clear();
    #[cfg(not(test))]
    command.arg("decode-appearance");
    // The test binary stands in for the installed one; its decode_child test is the step.
    #[cfg(test)]
    command
        .args(["--exact", "export::tests::decode_child"])
        .env("CLASP_DECODE_CHILD", "1");
    command
}

/// Runs the decode step as `uid` (and the inbox's group; no capabilities, inside the unit's
/// sandbox) and reads its frame back. Only the inbox descriptor and the pipe are inherited.
fn decode_as(uid: u32, inbox: &File) -> Result<(DynamicImage, Vec<u8>)> {
    let (mut reader, writer) = io::pipe()?;
    let mut command = decode_command();
    command
        .uid(uid)
        .gid(inbox.metadata()?.gid())
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    // Both descriptors sit above FRAME_FD, so the dup2 pair cannot clobber each other; the
    // parent closes its copies after the spawn, or the reader would never see EOF.
    let (inbox_dup, frame_dup) = (above(inbox.as_raw_fd())?, above(writer.as_raw_fd())?);
    let (inbox_fd, frame_fd) = (inbox_dup.as_raw_fd(), frame_dup.as_raw_fd());
    unsafe {
        command.pre_exec(move || {
            if libc::dup2(inbox_fd, INBOX_FD) < 0 || libc::dup2(frame_fd, FRAME_FD) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn()?;
    drop((writer, inbox_dup, frame_dup));
    let frame = read_frame(&mut reader);
    drop(reader);
    if !child.wait()?.success() {
        return Err("decode step failed".into());
    }
    frame
}

fn above(fd: i32) -> io::Result<File> {
    let fd = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, FRAME_FD + 1) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

/// `clasp` is /var/lib/clasp, owned by `owner` (root outside tests). Every error is a fixed
/// string or an errno: staged bytes never reach the journal.
fn export(clasp: &File, uid: u32, owner: u32) -> Result<String> {
    let inbox = open_path_dir(clasp, c"inbox", owner)
        .and_then(|inbox| open_path_dir(&inbox, &CString::new(uid.to_string())?, uid))
        .map_err(|_| "missing or unsafe inbox")?;
    let appearance = open_path_dir(clasp, c"appearance", owner)?;
    let generations = open_path_dir(&appearance, c"generations", owner)?;
    // Consume the trigger first: a pair staged while this runs starts the next run.
    unlink(&inbox, c"ready");
    let decoded = decode_as(uid, &inbox);
    // Staged names are consumed even when rejected; unlinkat removes a link, never its target.
    unlink(&inbox, c"palette.json");
    unlink(&inbox, c"wallpaper.png");
    let (pixels, palette) = decoded.map_err(|_| "invalid staged pair")?;
    // Root validates the palette again with the greeter's own validator.
    validate_export_palette(&palette).map_err(|_| "invalid palette")?;
    // Only pixels cross: a fresh 8-bit PNG with no ancillary chunks, encoded here.
    let mut png = Vec::new();
    pixels.write_to(&mut io::Cursor::new(&mut png), image::ImageFormat::Png)?;
    if png.len() as u64 > WALLPAPER_LIMIT {
        return Err("re-encoded wallpaper above the size limit".into());
    }
    let mut digest = Sha256::new();
    digest.update(&png);
    digest.update([0]);
    digest.update(&palette);
    let name = format!("{:x}", digest.finalize());
    // Instances for different users serialise here (last export wins).
    if unsafe { libc::flock(generations.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    write_generation(&generations, &name, &png, &palette)?;
    swap_current(&appearance, &name)?;
    prune(&generations, &name);
    Ok(name)
}

fn unlink(dir: &File, name: &CStr) {
    unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), 0) };
}

fn check(status: i32) -> io::Result<()> {
    if status != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn fd_path(dir: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()))
}

/// Builds the generation in `.staging` and renames it into place complete and flushed;
/// an existing `<name>` is therefore complete and immutable.
fn write_generation(generations: &File, name: &str, png: &[u8], palette: &[u8]) -> Result<()> {
    let name = CString::new(name)?;
    let fd = generations.as_raw_fd();
    if openat_file(fd, &name, DIR).is_ok() {
        return Ok(());
    }
    // Left by an interrupted run; only root writes below generations/.
    let _ = std::fs::remove_dir_all(fd_path(generations).join(".staging"));
    check(unsafe { libc::mkdirat(fd, c".staging".as_ptr(), 0o700) })?;
    let staging = openat_file(fd, c".staging", DIR)?;
    for (file, bytes) in [(c"wallpaper.png", png), (c"palette.json", palette)] {
        let flags =
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        let raw = unsafe { libc::openat(staging.as_raw_fd(), file.as_ptr(), flags, 0o600) };
        if raw < 0 {
            return Err(io::Error::last_os_error().into());
        }
        let mut out = unsafe { File::from_raw_fd(raw) };
        out.write_all(bytes)?;
        out.set_permissions(Permissions::from_mode(0o644))?;
        out.sync_all()?;
    }
    staging.set_permissions(Permissions::from_mode(0o755))?;
    staging.sync_all()?;
    check(unsafe { libc::renameat(fd, c".staging".as_ptr(), fd, name.as_ptr()) })?;
    Ok(generations.sync_all()?)
}

/// The only step that changes what the greeter shows: one atomic rename.
fn swap_current(appearance: &File, name: &str) -> Result<()> {
    let fd = appearance.as_raw_fd();
    unlink(appearance, c".current");
    let target = CString::new(format!("generations/{name}"))?;
    check(unsafe { libc::symlinkat(target.as_ptr(), fd, c".current".as_ptr()) })?;
    check(unsafe { libc::renameat(fd, c".current".as_ptr(), fd, c"current".as_ptr()) })?;
    Ok(appearance.sync_all()?)
}

/// Keeps `current` and the two newest older generations, so a greeter that resolved the
/// previous link a moment ago can still open it. Failures only leave extra generations.
/// A generation is renamed out of the digest namespace before it is deleted, so an interrupted
/// delete leaves a `.pruning` the next run clears, never a partial `<digest>` to reuse.
fn prune(generations: &File, current: &str) {
    let dir = fd_path(generations);
    let _ = std::fs::remove_dir_all(dir.join(".pruning"));
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    let mut old: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let is_generation = name.len() == 64
                && name
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
            if !is_generation || name == current {
                return None;
            }
            let meta = entry.metadata().ok()?;
            Some(((meta.mtime(), meta.mtime_nsec()), name))
        })
        .collect();
    old.sort_unstable_by(|a, b| b.cmp(a));
    for (_, name) in old.into_iter().skip(2) {
        if std::fs::rename(dir.join(name), dir.join(".pruning")).is_ok()
            && generations.sync_all().is_ok()
        {
            let _ = std::fs::remove_dir_all(dir.join(".pruning"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::appearance::exported_appearance_at;
    use std::{
        os::unix::fs::{OpenOptionsExt, symlink},
        path::Path,
    };

    struct Root(PathBuf);
    impl Drop for Root {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    impl Root {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let root = std::env::temp_dir().join(format!(
                "clasp-writer-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            std::fs::create_dir_all(root.join("appearance/generations")).unwrap();
            std::fs::create_dir_all(root.join(format!("inbox/{}", uid()))).unwrap();
            for dir in ["", "appearance", "appearance/generations", "inbox"] {
                std::fs::set_permissions(root.join(dir), Permissions::from_mode(0o755)).unwrap();
            }
            let root = Self(root);
            std::fs::set_permissions(root.inbox(), Permissions::from_mode(0o700)).unwrap();
            root
        }
        fn inbox(&self) -> PathBuf {
            self.0.join(format!("inbox/{}", uid()))
        }
        fn stage(&self, png: &[u8], palette: &[u8]) {
            self.stage_in(&self.inbox(), png, palette);
        }
        fn stage_in(&self, inbox: &Path, png: &[u8], palette: &[u8]) {
            for (name, bytes) in [("wallpaper.png", png), ("palette.json", palette)] {
                std::fs::write(inbox.join(name), bytes).unwrap();
                std::fs::set_permissions(inbox.join(name), Permissions::from_mode(0o644)).unwrap();
            }
            std::fs::write(inbox.join("ready"), b"").unwrap();
        }
        fn export(&self) -> Result<String> {
            let clasp = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(DIR)
                .open(&self.0)
                .unwrap();
            export(&clasp, uid(), uid())
        }
        fn current(&self) -> PathBuf {
            std::fs::read_link(self.0.join("appearance/current")).unwrap()
        }
        fn generations(&self) -> usize {
            std::fs::read_dir(self.0.join("appearance/generations"))
                .unwrap()
                .count()
        }
        fn accepted(&self) -> bool {
            exported_appearance_at(&self.0.join("appearance"), uid()).is_ok()
        }
    }
    fn uid() -> u32 {
        unsafe { libc::geteuid() }
    }
    fn palette() -> Vec<u8> {
        include_bytes!("../../../assets/palette-neutral.json").to_vec()
    }
    fn png(shade: u8) -> Vec<u8> {
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(3, 2, image::Rgb([shade; 3])))
            .write_to(&mut io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        png
    }
    fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut crc = !0u32;
        for byte in kind.iter().chain(data) {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    0xedb8_8320 ^ (crc >> 1)
                } else {
                    crc >> 1
                };
            }
        }
        let mut out = (data.len() as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        out.extend_from_slice(&(!crc).to_be_bytes());
        out
    }
    /// 16000 x 16000 RGBA needs 1 GiB: refused by the decoder limits, never allocated.
    fn huge_png() -> Vec<u8> {
        let mut header = 16000u32.to_be_bytes().repeat(2);
        header.extend_from_slice(&[8, 6, 0, 0, 0]);
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        for part in [
            chunk(b"IHDR", &header),
            chunk(b"IDAT", &[0x78, 0x9c, 3, 0]),
            chunk(b"IEND", &[]),
        ] {
            png.extend(part);
        }
        png
    }
    fn chunk_types(png: &[u8]) -> Vec<String> {
        let (mut at, mut types) = (8, Vec::new());
        while at + 8 <= png.len() {
            let len = u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
            types.push(String::from_utf8_lossy(&png[at + 4..at + 8]).into_owned());
            at += 12 + len;
        }
        types
    }

    /// Not a test of its own: the body of the child `decode_command` spawns under `cargo test`.
    #[test]
    fn decode_child() {
        if std::env::var_os("CLASP_DECODE_CHILD").is_none() {
            return;
        }
        decode_step(INBOX_FD, &mut unsafe { File::from_raw_fd(FRAME_FD) }).unwrap();
    }

    fn frame(width: u32, height: u32, channels: u32, pixels: &[u8], palette: &[u8]) -> Vec<u8> {
        let mut out = RAW_MAGIC.to_vec();
        for field in [width, height, channels, palette.len() as u32] {
            out.extend_from_slice(&field.to_le_bytes());
        }
        out.extend_from_slice(pixels);
        out.extend_from_slice(palette);
        out
    }

    #[test]
    fn root_reads_only_an_exact_frame() {
        let good = frame(2, 1, 3, &[1, 2, 3, 4, 5, 6], b"{}");
        let (image, palette) = read_frame(&mut io::Cursor::new(&good)).unwrap();
        assert_eq!(
            (image.width(), image.height(), palette),
            (2, 1, b"{}".to_vec())
        );
        assert_eq!(image.as_bytes(), [1, 2, 3, 4, 5, 6]);
        let rgba = frame(1, 1, 4, &[1, 2, 3, 4], b"{}");
        assert!(
            read_frame(&mut io::Cursor::new(&rgba))
                .unwrap()
                .0
                .color()
                .has_alpha()
        );
        let mut trailing = good.clone();
        trailing.push(0);
        let mut magic = good.clone();
        magic[0] = b'X';
        let mut truncated = good.clone();
        truncated.truncate(30);
        let mut no_pixels = good.clone();
        no_pixels.truncate(24);
        for (case, bytes) in [
            ("empty", Vec::new()),
            ("header only", good[..24].to_vec()),
            ("truncated pixels", truncated),
            ("no pixels", no_pixels),
            ("trailing bytes", trailing),
            ("bad magic", magic),
            ("zero width", frame(0, 1, 3, &[], b"{}")),
            ("zero height", frame(1, 0, 3, &[], b"{}")),
            ("width over limit", frame(16385, 1, 3, &[0; 3], b"{}")),
            ("over 64 megapixels", frame(8001, 8000, 3, &[0; 3], b"{}")),
            ("bad channels", frame(1, 1, 5, &[0; 5], b"{}")),
            ("fewer bytes than w*h*c", frame(2, 2, 4, &[0; 15], b"{}")),
            ("more bytes than w*h*c", frame(2, 2, 4, &[0; 17], b"{}")),
            ("empty palette", frame(1, 1, 3, &[0; 3], b"")),
            (
                "oversize palette",
                frame(1, 1, 3, &[0; 3], &[b' '; PALETTE_LIMIT as usize + 1]),
            ),
        ] {
            assert!(
                read_frame(&mut io::Cursor::new(&bytes)).is_err(),
                "{case} was accepted"
            );
        }
    }

    #[test]
    fn decode_step_rejects_hostile_pairs_without_a_frame() {
        let root = Root::new();
        let inbox = File::options()
            .read(true)
            .custom_flags(DIR)
            .open(root.inbox())
            .unwrap();
        let text = String::from_utf8(palette()).unwrap();
        let bad_colour = text.replacen("\"surface\": \"", "\"surface\": \"#", 1);
        for (case, png, palette) in [
            (
                "malformed png",
                b"\x89PNG\r\n\x1a\nnot an image".to_vec(),
                palette(),
            ),
            ("huge dimensions", huge_png(), palette()),
            ("palette colour", png(40), bad_colour.into_bytes()),
            ("empty palette", png(40), Vec::new()),
        ] {
            root.stage(&png, &palette);
            let mut out = Vec::new();
            assert!(decode_step(inbox.as_raw_fd(), &mut out).is_err(), "{case}");
            assert!(out.is_empty(), "{case} wrote a partial frame");
        }
        root.stage(&png(40), &palette());
        let mut out = Vec::new();
        decode_step(inbox.as_raw_fd(), &mut out).unwrap();
        let (image, palette_out) = read_frame(&mut io::Cursor::new(&out)).unwrap();
        assert_eq!(
            (image.width(), image.height(), palette_out),
            (3, 2, palette())
        );
    }

    #[test]
    fn staged_pair_becomes_a_generation_the_greeter_accepts() {
        let root = Root::new();
        // Metadata after IHDR must not survive the re-encode.
        let mut input = png(40);
        let text = chunk(b"tEXt", b"Comment\0private-metadata");
        input.splice(33..33, text);
        root.stage(&input, &palette());
        let name = root.export().unwrap();
        assert!(root.accepted());
        assert_eq!(root.current(), Path::new("generations").join(&name));
        assert_eq!(std::fs::read_dir(root.inbox()).unwrap().count(), 0);
        let generation = root.0.join("appearance/generations").join(&name);
        let written = std::fs::read(generation.join("wallpaper.png")).unwrap();
        assert_eq!(chunk_types(&written), ["IHDR", "IDAT", "IEND"]);
        assert!(!written.windows(7).any(|w| w == b"private"));
        // The name is the digest of exactly the bytes on disk, never of the input.
        let mut digest = Sha256::new();
        digest.update(&written);
        digest.update([0]);
        digest.update(std::fs::read(generation.join("palette.json")).unwrap());
        assert_eq!(format!("{:x}", digest.finalize()), name);
        for (path, mode) in [
            (generation.clone(), 0o755),
            (generation.join("wallpaper.png"), 0o644),
            (generation.join("palette.json"), 0o644),
        ] {
            let meta = std::fs::metadata(path).unwrap();
            assert_eq!((meta.mode() & 0o7777, meta.uid()), (mode, uid()));
        }
        // Re-exporting identical content reuses the immutable generation.
        root.stage(&input, &palette());
        assert_eq!(root.export().unwrap(), name);
        assert_eq!(root.generations(), 1);
    }

    #[test]
    fn hostile_staging_is_rejected_and_keeps_the_previous_export() {
        let root = Root::new();
        root.stage(&png(40), &palette());
        root.export().unwrap();
        let good = root.current();
        let outside = root.0.join("outside");
        std::fs::write(&outside, b"another file's secret").unwrap();
        let (wallpaper, palette_json) = (
            root.inbox().join("wallpaper.png"),
            root.inbox().join("palette.json"),
        );
        let replace = |path: &Path, bytes: &[u8]| std::fs::write(path, bytes).unwrap();
        for attempt in [
            "symlinked wallpaper",
            "symlinked palette",
            "fifo",
            "directory",
            "group-writable",
            "oversize palette",
            "oversize wallpaper",
            "malformed png",
            "huge dimensions",
            "palette colour",
            "duplicate palette key",
            "missing palette",
        ] {
            root.stage(&png(90), &palette());
            let text = String::from_utf8(palette()).unwrap();
            match attempt {
                "symlinked wallpaper" | "symlinked palette" => {
                    let staged = if attempt.ends_with("wallpaper") {
                        &wallpaper
                    } else {
                        &palette_json
                    };
                    std::fs::remove_file(staged).unwrap();
                    symlink(&outside, staged).unwrap();
                }
                "fifo" => {
                    std::fs::remove_file(&wallpaper).unwrap();
                    let path =
                        CString::new(wallpaper.clone().into_os_string().into_encoded_bytes())
                            .unwrap();
                    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o644) }, 0);
                }
                "directory" => {
                    std::fs::remove_file(&palette_json).unwrap();
                    std::fs::create_dir(&palette_json).unwrap();
                }
                "group-writable" => {
                    std::fs::set_permissions(&palette_json, Permissions::from_mode(0o664)).unwrap()
                }
                "oversize palette" => replace(&palette_json, &[b' '; 65537]),
                "oversize wallpaper" => File::options()
                    .write(true)
                    .open(&wallpaper)
                    .unwrap()
                    .set_len(WALLPAPER_LIMIT + 1)
                    .unwrap(),
                "malformed png" => replace(&wallpaper, b"\x89PNG\r\n\x1a\nnot an image"),
                "huge dimensions" => replace(&wallpaper, &huge_png()),
                "palette colour" => replace(
                    &palette_json,
                    text.replacen("\"surface\": \"", "\"surface\": \"#", 1)
                        .as_bytes(),
                ),
                "duplicate palette key" => replace(
                    &palette_json,
                    text.replacen(
                        "\"colours\": {",
                        "\"colours\": {\"surface\": \"101318\",",
                        1,
                    )
                    .as_bytes(),
                ),
                _ => std::fs::remove_file(&palette_json).unwrap(),
            }
            assert!(root.export().is_err(), "{attempt} was accepted");
            assert_eq!(root.current(), good, "{attempt} moved current");
            assert_eq!(root.generations(), 1, "{attempt} left a generation");
            for staged in [root.inbox().join("ready"), wallpaper.clone()] {
                assert!(
                    std::fs::symlink_metadata(staged).is_err(),
                    "{attempt} kept a staged name"
                );
            }
            let _ = std::fs::remove_dir(&palette_json);
        }
        assert_eq!(std::fs::read(&outside).unwrap(), b"another file's secret");
        // The untouched generation still passes the greeter's checks (slow in debug: once).
        assert!(root.accepted());
    }

    #[test]
    fn inbox_must_be_a_real_directory_owned_by_the_exporting_user() {
        let root = Root::new();
        root.stage(&png(40), &palette());
        root.export().unwrap();
        let good = root.current();
        // An inbox symlinked to another directory holding a valid pair.
        let elsewhere = root.0.join("elsewhere");
        std::fs::rename(root.inbox(), &elsewhere).unwrap();
        symlink(&elsewhere, root.inbox()).unwrap();
        root.stage(&png(90), &palette());
        assert!(root.export().is_err());
        assert!(elsewhere.join("wallpaper.png").exists());
        std::fs::remove_file(root.inbox()).unwrap();
        std::fs::rename(&elsewhere, root.inbox()).unwrap();
        // Another user's inbox name holding a valid pair, but owned by us.
        let foreign = root.0.join(format!("inbox/{}", uid() + 1));
        std::fs::rename(root.inbox(), &foreign).unwrap();
        root.stage_in(&foreign, &png(90), &palette());
        let clasp = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(DIR)
            .open(&root.0)
            .unwrap();
        assert!(export(&clasp, uid() + 1, uid()).is_err());
        assert!(foreign.join("wallpaper.png").exists());
        std::fs::remove_dir_all(&foreign).unwrap();
        std::fs::create_dir(root.inbox()).unwrap();
        std::fs::set_permissions(root.inbox(), Permissions::from_mode(0o700)).unwrap();
        // As root: a staged file owned by someone else, and a device node.
        if uid() == 0 {
            root.stage(&png(90), &palette());
            std::os::unix::fs::chown(root.inbox().join("palette.json"), Some(4242), None).unwrap();
            assert!(root.export().is_err());
            root.stage(&png(90), &palette());
            let dev = CString::new(
                root.inbox()
                    .join("wallpaper.png")
                    .into_os_string()
                    .into_encoded_bytes(),
            )
            .unwrap();
            std::fs::remove_file(root.inbox().join("wallpaper.png")).unwrap();
            let node = libc::S_IFCHR | 0o644;
            // Skipped where the sandbox forbids mknod; the FIFO and directory cases still run.
            if unsafe { libc::mknod(dev.as_ptr(), node, libc::makedev(1, 3)) } == 0 {
                assert!(root.export().is_err());
            }
        }
        // A group-writable inbox lets others plant names: refused before anything is read.
        root.stage(&png(90), &palette());
        std::fs::set_permissions(root.inbox(), Permissions::from_mode(0o770)).unwrap();
        assert!(root.export().is_err());
        assert!(root.inbox().join("wallpaper.png").exists());
        assert_eq!(root.current(), good);
        assert!(root.accepted());
    }

    #[test]
    fn an_interrupted_run_keeps_the_old_current_and_the_next_run_recovers() {
        let root = Root::new();
        root.stage(&png(40), &palette());
        root.export().unwrap();
        let good = root.current();
        let generations = File::options()
            .read(true)
            .custom_flags(DIR)
            .open(root.0.join("appearance/generations"))
            .unwrap();
        // Crash after the generation rename, before the link swap.
        write_generation(&generations, &"0".repeat(64), &png(50), &palette()).unwrap();
        // Crash halfway through writing the next staging directory.
        std::fs::create_dir(root.0.join("appearance/generations/.staging")).unwrap();
        std::fs::write(
            root.0.join("appearance/generations/.staging/wallpaper.png"),
            b"partial",
        )
        .unwrap();
        std::fs::write(root.0.join("appearance/.current"), b"").unwrap();
        assert_eq!(root.current(), good);
        root.stage(&png(60), &palette());
        let name = root.export().unwrap();
        assert_eq!(root.current(), Path::new("generations").join(&name));
        assert!(root.accepted());
        assert!(!root.0.join("appearance/generations/.staging").exists());
        assert!(!root.0.join("appearance/.current").exists());
    }

    #[test]
    fn uid_0_is_refused_before_anything_else() {
        assert_eq!(run(0).unwrap_err().to_string(), "uid 0 refused");
    }

    #[test]
    fn an_interrupted_prune_never_leaves_a_partial_generation() {
        let root = Root::new();
        root.stage(&png(70), &palette());
        let name = root.export().unwrap();
        let generations = root.0.join("appearance/generations");
        // Killed inside prune's delete: the generation was renamed first, then half removed.
        std::fs::rename(generations.join(&name), generations.join(".pruning")).unwrap();
        std::fs::remove_file(generations.join(".pruning/wallpaper.png")).unwrap();
        // The same pair is rebuilt complete instead of reused; the leftover is not a
        // generation and is removed.
        root.stage(&png(70), &palette());
        assert_eq!(root.export().unwrap(), name);
        assert!(root.accepted());
        assert!(!generations.join(".pruning").exists());
        assert_eq!(root.generations(), 1);
    }

    #[test]
    fn pruning_keeps_current_and_two_older_generations() {
        let root = Root::new();
        let names: Vec<_> = (0..5)
            .map(|shade| {
                // Directory mtimes order generations; keep them apart on coarse-clock filesystems.
                std::thread::sleep(std::time::Duration::from_millis(20));
                root.stage(&png(shade * 30), &palette());
                root.export().unwrap()
            })
            .collect();
        assert_eq!(root.generations(), 3);
        for (name, kept) in names.iter().zip([false, false, true, true, true]) {
            assert_eq!(
                root.0.join("appearance/generations").join(name).exists(),
                kept
            );
        }
        assert!(root.accepted());
    }
}
