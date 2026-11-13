// SPDX-License-Identifier: GPL-3.0-only
//! Optional decoration. Its asynchronous loader has no lock/auth capability.
use bead_render::Palette;
use image::{ImageReader, RgbaImage};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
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
    let generations = openat_file(
        base.as_raw_fd(),
        c"generations",
        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
    )?;
    let gen_meta = generations.metadata()?;
    if !gen_meta.is_dir() || gen_meta.uid() != owner || gen_meta.mode() & 0o022 != 0 {
        return Err("unsafe generation directory".into());
    }
    let name = std::ffi::CString::new(&link[PREFIX.len()..])?;
    let generation = openat_file(
        generations.as_raw_fd(),
        &name,
        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
    )?;
    let gen_meta = generation.metadata()?;
    if !gen_meta.is_dir() || gen_meta.uid() != owner || gen_meta.mode() & 0o022 != 0 {
        return Err("unsafe appearance generation".into());
    }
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
    let mut sharp = decode_export_png(&image_bytes)?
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
    Ok((
        parsed,
        Wallpaper {
            sharp: Arc::new(sharp),
            blurred: Arc::new(blurred),
        },
    ))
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
    let file = openat_file(
        dirfd,
        name,
        libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
    )?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.uid() != owner || meta.mode() & 0o022 != 0 || meta.len() > limit {
        return Err("invalid export file".into());
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err("export file too large".into());
    }
    Ok(bytes)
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

fn owned_file(path: &Path, limit: u64) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.uid() != unsafe { libc::getuid() }
        || meta.mode() & 0o022 != 0
        || meta.len() > limit
    {
        return Err(io::Error::other("invalid user appearance snapshot"));
    }
    Ok(file)
}

pub fn palette(path: Option<&Path>) -> Palette {
    let read = || -> Result<Palette, Box<dyn std::error::Error>> {
        let mut bytes = Vec::new();
        owned_file(path.ok_or("no palette")?, 65536)?
            .take(65537)
            .read_to_end(&mut bytes)?;
        if bytes.len() > 65536 {
            return Err("palette too large".into());
        }
        validate_palette_content(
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
        )
    };
    read().unwrap_or_else(|_| {
        Palette::parse(include_bytes!("../../../assets/palette.json")).expect("bundled palette")
    })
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

pub struct Wallpaper {
    pub sharp: Arc<RgbaImage>,
    pub blurred: Arc<RgbaImage>,
}

pub fn load(path: Option<std::path::PathBuf>) -> Receiver<Option<Wallpaper>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = (|| -> Result<Wallpaper, Box<dyn std::error::Error>> {
            let file = owned_file(&path.ok_or("no wallpaper")?, 32 * 1024 * 1024)?;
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
            // Bound decorative CPU/memory cost independently of source resolution.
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
            Ok(Wallpaper {
                sharp: Arc::new(sharp),
                blurred: Arc::new(blurred),
            })
        })()
        .ok();
        let _ = tx.send(result);
    });
    rx
}

pub struct Backdrop {
    sharp: RgbaImage,
    blurred: RgbaImage,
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
    pub fn paint(&self, pixels: &mut [u8], amount: f32, reveal: f32) {
        let mix = (amount.clamp(0., 1.) * 255.) as u16;
        // Bead CPU target uses premultiplied RGBA; both wallpapers are opaque.
        for ((out, a), b) in pixels
            .iter_mut()
            .zip(self.blurred.as_raw())
            .zip(self.sharp.as_raw())
        {
            let color = ((u16::from(*a) * (255 - mix) + u16::from(*b) * mix) / 255) as f32;
            *out = (f32::from(*out) * (1. - reveal) + color * reveal) as u8;
        }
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
}
