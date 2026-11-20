// SPDX-License-Identifier: GPL-3.0-only
//! Optional decoration. Its asynchronous loader has no lock/auth capability.
use bead_render::Palette;
use image::{ImageReader, RgbaImage};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read},
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::Path,
    sync::{
        Arc,
        mpsc::{self, Receiver},
    },
};

/// Load the administrator's immutable appearance export. Every path component
/// below the fixed system directory is opened relative to a verified root dir.
pub fn greeter() -> (Palette, Option<Wallpaper>) {
    let fallback = || {
        Palette::parse(include_bytes!("../../../assets/palette-neutral.json"))
            .expect("bundled neutral palette")
    };
    match exported_appearance_system() {
        Ok((palette, wallpaper)) => (palette, Some(wallpaper)),
        Err(_) => {
            let palette = fallback();
            let neutral = RgbaImage::from_pixel(
                1,
                1,
                image::Rgba(palette.get("background").expect("bundled background")),
            );
            (
                palette,
                Some(Wallpaper {
                    sharp: Arc::new(neutral.clone()),
                    blurred: Arc::new(neutral),
                }),
            )
        }
    }
}

fn exported_appearance_system() -> Result<(Palette, Wallpaper), Box<dyn std::error::Error>> {
    let base = open_path_dir(&system_dir()?, c"appearance", 0)?;
    exported_appearance_from_dir(base, 0)
}

/// `/var/lib/clasp`, opened one root-owned component at a time from `/`.
pub(crate) fn system_dir() -> io::Result<File> {
    let root = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open("/")?;
    let root_meta = root.metadata()?;
    if !root_meta.is_dir() || root_meta.uid() != 0 || root_meta.mode() & 0o022 != 0 {
        return Err(io::Error::other("unsafe filesystem root"));
    }
    let var = open_path_dir(&root, c"var", 0)?;
    let lib = open_path_dir(&var, c"lib", 0)?;
    open_path_dir(&lib, c"clasp", 0)
}

/// Test seam opens a temporary directory owned by the requested test uid.
#[cfg(test)]
pub(crate) fn exported_appearance_at(
    export: &Path,
    owner: u32,
) -> Result<(Palette, Wallpaper), Box<dyn std::error::Error>> {
    let base = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(export)?;
    exported_appearance_from_dir(base, owner)
}

pub(crate) fn open_path_dir(parent: &File, name: &std::ffi::CStr, owner: u32) -> io::Result<File> {
    use std::os::fd::AsRawFd;
    let file = openat_file(
        parent.as_raw_fd(),
        name,
        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
    )?;
    let meta = file.metadata()?;
    if !meta.is_dir() || meta.uid() != owner || meta.mode() & 0o022 != 0 {
        return Err(io::Error::other("unsafe appearance directory"));
    }
    Ok(file)
}

fn exported_appearance_from_dir(
    base: File,
    owner: u32,
) -> Result<(Palette, Wallpaper), Box<dyn std::error::Error>> {
    use std::os::fd::AsRawFd;
    let meta = base.metadata()?;
    if !meta.is_dir() || meta.uid() != owner || meta.mode() & 0o022 != 0 {
        return Err("unsafe export root".into());
    }
    let mut target = [0u8; 128];
    let target_len = unsafe {
        libc::readlinkat(
            base.as_raw_fd(),
            c"current".as_ptr(),
            target.as_mut_ptr().cast(),
            target.len(),
        )
    };
    if target_len < 0 {
        return Err(io::Error::last_os_error().into());
    }
    let mut link_stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    if unsafe {
        libc::fstatat(
            base.as_raw_fd(),
            c"current".as_ptr(),
            link_stat.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } < 0
    {
        return Err(io::Error::last_os_error().into());
    }
    let link_stat = unsafe { link_stat.assume_init() };
    if link_stat.st_uid != owner || link_stat.st_mode & libc::S_IFMT != libc::S_IFLNK {
        return Err("unsafe appearance link".into());
    }
    let link = &target[..target_len as usize];
    const PREFIX: &[u8] = b"generations/";
    if link.len() != PREFIX.len() + 64
        || !link.starts_with(PREFIX)
        || !link[PREFIX.len()..]
            .iter()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
    {
        return Err("invalid appearance generation link".into());
    }
    let generations = open_path_dir(&base, c"generations", owner)?;
    let name = std::ffi::CString::new(&link[PREFIX.len()..])?;
    let generation = open_path_dir(&generations, &name, owner)?;
    let palette_bytes = read_export_file(generation.as_raw_fd(), c"palette.json", 65536, owner)?;
    let image_bytes = read_export_file(
        generation.as_raw_fd(),
        c"wallpaper.png",
        128 * 1024 * 1024,
        owner,
    )?;
    let mut digest = Sha256::new();
    digest.update(&image_bytes);
    digest.update([0]);
    digest.update(&palette_bytes);
    let actual = format!("{:x}", digest.finalize());
    if actual.as_bytes() != &link[PREFIX.len()..] {
        return Err("appearance digest mismatch".into());
    }
    let parsed = validate_export_palette(&palette_bytes)?;
    Ok((parsed, wallpaper(decode_export_png(&image_bytes)?)))
}

/// The contract's wallpaper rules, shared by the greeter and the export writer.
pub(crate) fn decode_export_png(
    bytes: &[u8],
) -> Result<image::DynamicImage, Box<dyn std::error::Error>> {
    // IHDR is the first PNG chunk; only truecolour RGB/RGBA exports are accepted.
    // The PNG decoder below verifies the signature, chunks and image payload.
    if !matches!(bytes.get(25).copied(), Some(2 | 6)) {
        return Err("unsupported wallpaper colour type".into());
    }
    let mut reader = ImageReader::with_format(io::Cursor::new(bytes), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode()?;
    if image.width() == 0
        || image.height() == 0
        || image.width() > 16384
        || image.height() > 16384
        || u64::from(image.width()) * u64::from(image.height()) > 64_000_000
    {
        return Err("invalid wallpaper dimensions".into());
    }
    Ok(image)
}

pub(crate) fn read_export_file(
    dirfd: i32,
    name: &std::ffi::CStr,
    limit: u64,
    owner: u32,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let (file, len) = owned_file(dirfd, name, limit, owner)?;
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err("export file too large".into());
    }
    Ok(bytes)
}

/// A regular file of `owner` below `dirfd` (`AT_FDCWD` for a path), opened without
/// following links, not group/other-writable and at most `limit` bytes, with its size.
pub(crate) fn owned_file(
    dirfd: i32,
    name: &std::ffi::CStr,
    limit: u64,
    owner: u32,
) -> io::Result<(File, u64)> {
    let file = openat_file(
        dirfd,
        name,
        libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
    )?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.uid() != owner || meta.mode() & 0o022 != 0 || meta.len() > limit {
        return Err(io::Error::other("invalid export file"));
    }
    Ok((file, meta.len()))
}

pub(crate) fn openat_file(dirfd: i32, name: &std::ffi::CStr, flags: i32) -> io::Result<File> {
    use std::os::fd::FromRawFd;
    let fd = unsafe { libc::openat(dirfd, name.as_ptr(), flags) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

pub fn validate_export_palette(bytes: &[u8]) -> Result<Palette, Box<dyn std::error::Error>> {
    let document: ExportPalette = serde_json::from_slice(bytes)?;
    if document.format_version != 1 || !matches!(document.mode.as_str(), "dark" | "light") {
        return Err("invalid palette document".into());
    }
    for (name, colour) in document.colours {
        if !name.starts_with(|c: char| c.is_ascii_alphabetic())
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            || colour.len() != 6
            || !colour.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("invalid palette colour".into());
        }
    }
    validate_palette_content(
        bytes,
        &[
            "background",
            "surface",
            "surfaceContainer",
            "surfaceContainerHigh",
            "surfaceContainerHighest",
            "primary",
            "onPrimary",
            "onSurface",
            "onSurfaceVariant",
            "outline",
            "outlineVariant",
            "error",
        ],
        &[
            ("onSurface", "surface", 4.5),
            ("primary", "surface", 4.5),
            ("error", "surface", 4.5),
            ("onSurfaceVariant", "surfaceContainerHigh", 4.5),
            ("onSurface", "surfaceContainerHigh", 4.5),
            ("onSurface", "surfaceContainerHighest", 4.5),
            ("primary", "surfaceContainerHigh", 3.0),
        ],
    )
}

fn validate_palette_content(
    bytes: &[u8],
    roles: &[&str],
    pairs: &[(&str, &str, f64)],
) -> Result<Palette, Box<dyn std::error::Error>> {
    let palette = Palette::parse(bytes)?;
    for role in roles {
        palette.get(role)?;
    }
    for (ink, paper, minimum) in pairs {
        if contrast(palette.get(ink)?, palette.get(paper)?) < *minimum {
            return Err("insufficient palette contrast".into());
        }
    }
    Ok(palette)
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ExportPalette {
    format_version: u32,
    mode: String,
    #[serde(deserialize_with = "unique_colours")]
    colours: std::collections::BTreeMap<String, String>,
}
fn unique_colours<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<std::collections::BTreeMap<String, String>, D::Error> {
    use serde::de::{MapAccess, Visitor};
    struct Colours;
    impl<'de> Visitor<'de> for Colours {
        type Value = std::collections::BTreeMap<String, String>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("unique palette colours")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut out = std::collections::BTreeMap::new();
            while let Some((key, value)) = map.next_entry::<String, String>()? {
                if out.insert(key, value).is_some() {
                    return Err(serde::de::Error::custom("duplicate palette role"));
                }
            }
            Ok(out)
        }
    }
    deserializer.deserialize_map(Colours)
}

pub fn motion_token(name: &str) -> f32 {
    static TOKENS: std::sync::LazyLock<serde_json::Value> = std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!("../../../assets/motion.json"))
            .expect("bundled motion tokens")
    });
    TOKENS[name].as_f64().expect("motion number") as f32
}

pub fn palette(path: Option<&Path>) -> Palette {
    theme(path).0
}

/// The lock's palette and whether its `mode` is light. v6 token keys an older palette lacks
/// come from a legacy role or a literal: this one table is all to delete once no supported Shell export lacks them.
const V6_FALLBACK: &[(&str, &str)] = &[
    ("ink", "onSurface"),
    ("ink2", "onSurfaceVariant"),
    ("icon", "primary"),
    ("signal", "error"),
    ("orientRose", "#f3c7d7"),
    ("orientLilac", "#d4c6f3"),
    ("orientIce", "#b9d5f3"),
    ("orientMint", "#bfe9d9"),
];

pub fn theme(path: Option<&Path>) -> (Palette, bool) {
    let read = || -> Result<(Palette, bool), Box<dyn std::error::Error>> {
        let path = std::ffi::CString::new(path.ok_or("no palette")?.as_os_str().as_bytes())?;
        let bytes = read_export_file(libc::AT_FDCWD, &path, 65536, unsafe { libc::getuid() })?;
        // Nacre's ~/.local/state/nacre/presentation.json names its version `version`; mode and colours match.
        let mut document: serde_json::Value = serde_json::from_slice(&bytes)?;
        if document.get("formatVersion").is_none() && document["version"] == 1 {
            document["formatVersion"] = 1.into();
        }
        let bytes = serde_json::to_vec(&document)?;
        let palette = validate_palette_content(
            &bytes,
            &[
                "background",
                "surface",
                "onSurface",
                "primary",
                "onPrimary",
                "outlineVariant",
                "surfaceContainerHigh",
                "surfaceContainerHighest",
                "onSurfaceVariant",
                "error",
                "primaryContainer",
                "surfaceContainer",
            ],
            &[
                ("onSurface", "surface", 4.5),
                ("primary", "surface", 4.5),
                ("error", "surface", 4.5),
                ("onSurfaceVariant", "surfaceContainerHigh", 4.5),
                ("onSurface", "surfaceContainerHigh", 4.5),
                ("onSurface", "surfaceContainerHighest", 4.5),
                ("onSurface", "primaryContainer", 4.5),
                ("primary", "surfaceContainerHigh", 3.0),
            ],
        )?;
        let light = document["mode"] == "light";
        Ok((palette, light))
    };
    let (mut palette, light) = read().unwrap_or_else(|_| {
        let bundled = include_bytes!("../../../assets/palette.json");
        (Palette::parse(bundled).expect("bundled palette"), false)
    });
    for (key, from) in V6_FALLBACK {
        if !palette.0.contains_key(*key) {
            let colour = match from.strip_prefix('#') {
                Some(hex) => {
                    let n = u32::from_str_radix(hex, 16).expect("literal fallback");
                    [(n >> 16) as u8, (n >> 8) as u8, n as u8, 255]
                }
                None => palette.get(from).expect("validated legacy role"),
            };
            Arc::make_mut(&mut palette.0).insert((*key).into(), colour);
        }
    }
    (palette, light)
}

fn contrast(a: [u8; 4], b: [u8; 4]) -> f64 {
    let luminance = |c: [u8; 4]| {
        let linear = |v: u8| {
            let s = f64::from(v) / 255.;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(c[0]) + 0.7152 * linear(c[1]) + 0.0722 * linear(c[2])
    };
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[derive(Clone)]
pub struct Wallpaper {
    pub sharp: Arc<RgbaImage>,
    pub blurred: Arc<RgbaImage>,
}

/// Dimmed sharp and blurred copies, bounded in CPU and memory cost independently of
/// the source resolution.
fn wallpaper(image: image::DynamicImage) -> Wallpaper {
    let mut sharp = image
        .resize(1920, 1920, image::imageops::FilterType::Triangle)
        .to_rgba8();
    let dim = motion_token("dimPercent") / 100.;
    for pixel in sharp.pixels_mut() {
        for channel in &mut pixel.0[..3] {
            *channel = (f32::from(*channel) * dim) as u8;
        }
        pixel.0[3] = 255;
    }
    let blurred = image::imageops::blur(&sharp, motion_token("blurRadius"));
    Wallpaper {
        sharp: Arc::new(sharp),
        blurred: Arc::new(blurred),
    }
}

/// `wake` runs after the send; a callback, as the fuzz crate builds this file without calloop.
pub fn load(
    path: Option<std::path::PathBuf>,
    wake: impl FnOnce() + Send + 'static,
) -> Receiver<Option<Wallpaper>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = (|| -> Result<Wallpaper, Box<dyn std::error::Error>> {
            let path =
                std::ffi::CString::new(path.ok_or("no wallpaper")?.into_os_string().into_vec())?;
            let uid = unsafe { libc::getuid() };
            let (file, _) = owned_file(libc::AT_FDCWD, &path, 32 * 1024 * 1024, uid)?;
            let mut reader = ImageReader::new(io::BufReader::new(file)).with_guessed_format()?;
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(8192);
            limits.max_image_height = Some(8192);
            limits.max_alloc = Some(256 * 1024 * 1024);
            reader.limits(limits);
            let image = reader.decode()?;
            if u64::from(image.width()) * u64::from(image.height()) > 32_000_000 {
                return Err("wallpaper dimensions".into());
            }
            Ok(wallpaper(image))
        })()
        .ok();
        let _ = tx.send(result);
        wake();
    });
    rx
}

pub struct Backdrop {
    sharp: RgbaImage,
    blurred: RgbaImage,
}
/// One output's veiled backdrop, built on its own thread so the loop keeps serving keys and frames;
/// `wake` runs after the send.
pub fn backdrop(
    wallpaper: &Wallpaper,
    (width, height): (u32, u32),
    light: bool,
    wake: impl FnOnce() + Send + 'static,
) -> Receiver<Backdrop> {
    let (tx, rx) = mpsc::channel();
    let wallpaper = wallpaper.clone();
    std::thread::spawn(move || {
        let _ = tx.send(Backdrop::new(&wallpaper, width, height).veiled(light));
        wake();
    });
    rx
}
impl Backdrop {
    pub fn new(wallpaper: &Wallpaper, width: u32, height: u32) -> Self {
        let fit = |image: &RgbaImage| {
            image::DynamicImage::ImageRgba8(image.clone())
                .resize_to_fill(width, height, image::imageops::FilterType::Triangle)
                .to_rgba8()
        };
        Self {
            sharp: fit(&wallpaper.sharp),
            blurred: fit(&wallpaper.blurred),
        }
    }
    /// Bakes the lock veil into both images, once with the blur cache: a left-to-right gradient
    /// over a bottom one, in the design's dark or light tone.
    pub fn veiled(mut self, light: bool) -> Self {
        let (tone, left, bottom) = if light {
            ([250., 246., 248.], [0.70, 0.16, 0.30], 0.62)
        } else {
            ([5., 6., 9.], [0.66, 0.16, 0.30], 0.60)
        };
        let (width, height) = self.sharp.dimensions();
        let across = |x: f32| match x {
            x if x < 0.62 => left[0] + (left[1] - left[0]) * x / 0.62,
            x => left[1] + (left[2] - left[1]) * (x - 0.62) / 0.38,
        };
        for image in [&mut self.sharp, &mut self.blurred] {
            for (x, y, pixel) in image.enumerate_pixels_mut() {
                let up = 1. - y as f32 / height as f32;
                let below = bottom * (1. - up / 0.42).max(0.);
                let alpha = 1. - (1. - across(x as f32 / width as f32)) * (1. - below);
                for (c, tone) in pixel.0[..3].iter_mut().zip(tone) {
                    *c = (f32::from(*c) * (1. - alpha) + tone * alpha) as u8;
                }
            }
        }
        self
    }
    pub fn size(&self) -> (u32, u32) {
        self.sharp.dimensions()
    }
    /// The blurred and sharp bytes of `len` from byte `at` of a frame of this size.
    pub fn rows(&self, at: usize, len: usize) -> (&[u8], &[u8]) {
        (
            &self.blurred.as_raw()[at..at + len],
            &self.sharp.as_raw()[at..at + len],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unreadable_theme_falls_back_to_the_bundled_palette() {
        let path = std::env::temp_dir().join(format!(
            "clasp-palette-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut data: serde_json::Value =
            serde_json::from_slice(include_bytes!("../../../assets/palette.json")).unwrap();
        data["colours"]["background"] = "010203".into();
        std::fs::write(&path, serde_json::to_vec(&data).unwrap()).unwrap();
        assert_eq!(
            palette(Some(&path)).get("background").unwrap(),
            [1, 2, 3, 255]
        );
        // Nacre's presentation.json shape: `version` instead of `formatVersion`, extra keys, light mode.
        let mut shell = data.clone();
        shell.as_object_mut().unwrap().remove("formatVersion");
        shell["version"] = 1.into();
        shell["mode"] = "light".into();
        shell["poster"] = "/x.png".into();
        std::fs::write(&path, serde_json::to_vec(&shell).unwrap()).unwrap();
        let (accepted, light) = theme(Some(&path));
        assert_eq!(accepted.get("background").unwrap(), [1, 2, 3, 255]);
        assert!(light);
        shell["version"] = 2.into();
        std::fs::write(&path, serde_json::to_vec(&shell).unwrap()).unwrap();
        let (fallback, light) = theme(Some(&path));
        assert_eq!(
            fallback.get("background").unwrap(),
            palette(None).get("background").unwrap(),
            "an unknown version falls back"
        );
        assert!(!light);
        data["colours"]["onSurface"] = data["colours"]["surface"].clone();
        std::fs::write(&path, serde_json::to_vec(&data).unwrap()).unwrap();
        assert_eq!(
            palette(Some(&path)).get("background").unwrap(),
            palette(None).get("background").unwrap()
        );
        std::fs::remove_file(path).unwrap();
    }

    fn export_fixture() -> (std::path::PathBuf, std::path::PathBuf, Vec<u8>) {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!(
            "clasp-export-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let generation_root = root.join("generations");
        std::fs::create_dir_all(&generation_root).unwrap();
        let palette = include_bytes!("../../../assets/palette-neutral.json").to_vec();
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
            2,
            2,
            image::Rgba([20, 24, 30, 255]),
        ))
        .write_to(&mut io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
        let mut digest = Sha256::new();
        digest.update(&png);
        digest.update([0]);
        digest.update(&palette);
        let hash = format!("{:x}", digest.finalize());
        let generation = generation_root.join(&hash);
        std::fs::create_dir(&generation).unwrap();
        std::fs::write(generation.join("palette.json"), &palette).unwrap();
        std::fs::write(generation.join("wallpaper.png"), &png).unwrap();
        for path in [&root, &generation_root, &generation] {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        for path in [
            generation.join("palette.json"),
            generation.join("wallpaper.png"),
        ] {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        std::os::unix::fs::symlink(format!("generations/{hash}"), root.join("current")).unwrap();
        (root, generation, png)
    }

    #[test]
    fn exported_appearance_validates_digest_owner_and_link() {
        let (root, generation, png) = export_fixture();
        let owner = unsafe { libc::geteuid() };
        assert!(exported_appearance_at(&root, owner).is_ok());
        std::fs::write(generation.join("wallpaper.png"), b"tampered").unwrap();
        assert!(exported_appearance_at(&root, owner).is_err());
        std::fs::write(generation.join("wallpaper.png"), png).unwrap();
        assert!(exported_appearance_at(&root, owner.saturating_add(1)).is_err());
        std::fs::remove_file(root.join("current")).unwrap();
        std::os::unix::fs::symlink("../outside", root.join("current")).unwrap();
        assert!(exported_appearance_at(&root, owner).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn duplicate_palette_keys_are_rejected() {
        let duplicate = include_str!("../../../assets/palette-neutral.json").replacen(
            "\"formatVersion\": 1,",
            "\"formatVersion\": 1, \"formatVersion\": 1,",
            1,
        );
        assert!(validate_export_palette(duplicate.as_bytes()).is_err());
        let duplicate_role = include_str!("../../../assets/palette-neutral.json").replacen(
            "\"colours\": {",
            "\"colours\": {\"background\":\"101318\",",
            1,
        );
        assert!(validate_export_palette(duplicate_role.as_bytes()).is_err());
    }

    #[test]
    fn a_138_role_palette_validates() {
        let bytes = include_bytes!("../../../assets/palette.json");
        let roles = serde_json::from_slice::<serde_json::Value>(bytes).unwrap()["colours"]
            .as_object()
            .unwrap()
            .len();
        assert!(roles >= 138);
        validate_export_palette(bytes).unwrap();
    }
}
