// SPDX-License-Identifier: GPL-3.0-only
//! Optional decoration. Its asynchronous loader has no lock/auth capability.
use bead_render::Palette;
use image::{ImageReader, RgbaImage};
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
        let palette = Palette::parse(&bytes)?;
        for role in [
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
        ] {
            palette.get(role)?;
        }
        for (ink, paper, minimum) in [
            ("onSurface", "surface", 4.5),
            ("primary", "surface", 4.5),
            ("error", "surface", 4.5),
            ("onSurfaceVariant", "surfaceContainerHigh", 4.5),
            ("onSurface", "surfaceContainerHigh", 4.5),
            ("onSurface", "surfaceContainerHighest", 4.5),
            ("onSurface", "primaryContainer", 4.5),
            ("primary", "surfaceContainerHigh", 3.0),
        ] {
            if contrast(palette.get(ink)?, palette.get(paper)?) < minimum {
                return Err("insufficient palette contrast".into());
            }
        }
        Ok(palette)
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
}
