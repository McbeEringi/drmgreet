use std::{
    fs::OpenOptions,
    io::{self, BufWriter, Write},
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) struct Capture {
    pub(super) width: u16,
    pub(super) height: u16,
    pub(super) rgb: Vec<u8>,
}

impl Capture {
    #[cfg(not(feature = "gles"))]
    pub(super) fn from_xrgb(width: u16, height: u16, pitch: usize, pixels: &[u8]) -> Self {
        let rgb = pixels
            .chunks_exact(pitch)
            .take(usize::from(height))
            .flat_map(|row| row[..usize::from(width) * 4].chunks_exact(4))
            .flat_map(|pixel| {
                let pixel = u32::from_ne_bytes([pixel[0], pixel[1], pixel[2], pixel[3]]);
                [(pixel >> 16) as u8, (pixel >> 8) as u8, pixel as u8]
            })
            .collect();
        Self { width, height, rgb }
    }

    pub(super) fn save(&self, path: &str) -> io::Result<String> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?;
        let path = path.replace("{}", &now.as_millis().to_string());
        use std::os::unix::fs::OpenOptionsExt;
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        let mut file = BufWriter::new(file);
        let result = (|| -> io::Result<()> {
            let mut encoder = png::Encoder::new(&mut file, self.width.into(), self.height.into());
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header()?;
            writer.write_image_data(&self.rgb)?;
            writer.finish()?;
            file.flush()
        })();
        if let Err(error) = result {
            drop(file);
            let _ = std::fs::remove_file(&path);
            return Err(error);
        }
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_png_and_preserves_existing_files() -> io::Result<()> {
        let path = format!("/tmp/drmgreet-capture-test-{}-{{}}.png", std::process::id());
        let image = Capture {
            width: 1,
            height: 1,
            rgb: vec![10, 20, 30],
        };
        let saved = image.save(&path)?;
        let png = std::fs::read(&saved)?;
        let collision = image.save(&saved).unwrap_err();
        let after_collision = std::fs::read(&saved)?;
        std::fs::remove_file(saved)?;
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(collision.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(png, after_collision);
        Ok(())
    }

    #[cfg(not(feature = "gles"))]
    #[test]
    fn converts_xrgb_pixels_and_skips_stride_padding() {
        let pixels: Vec<_> = [0x00123456u32, 0, 0x00789abcu32, 0]
            .into_iter()
            .flat_map(u32::to_ne_bytes)
            .collect();
        let img = Capture::from_xrgb(1, 2, 8, &pixels);
        assert_eq!(img.rgb, [0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc]);
    }
}
