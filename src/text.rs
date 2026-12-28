use crate::Result;
use fontdue::{Font, FontSettings, Metrics};
use std::{collections::HashMap, env, fs, path::PathBuf, process::Command};

const FONT_SIZE: f32 = 18.0;
pub(crate) const CELL_HEIGHT: usize = 24;
pub(crate) const CELL_WIDTH: usize = 11;

type Glyph = (Metrics, Vec<u8>);

pub(crate) struct Fonts {
    candidates: Vec<(PathBuf, u32)>,
    fonts: Vec<Font>,
    glyphs: HashMap<char, Glyph>,
}

impl Fonts {
    pub(crate) fn load() -> Result<Self> {
        let family = env::var("GREETER_FONT").unwrap_or_else(|_| "monospace".into());
        let matched = Command::new("fc-match")
            .args(["--sort", "--format", "%{file}\t%{index}\n", "--"])
            .arg(family)
            .output()?;
        if !matched.status.success() {
            return Err("Fontconfig could not match GREETER_FONT".into());
        }
        let mut candidates: Vec<_> = String::from_utf8(matched.stdout)?
            .lines()
            .filter_map(|line| {
                let (path, index) = line.rsplit_once('\t')?;
                Some((PathBuf::from(path), index.parse().ok()?))
            })
            .collect();
        candidates.reverse();
        let mut fonts = Self {
            candidates,
            fonts: Vec::new(),
            glyphs: HashMap::new(),
        };
        if !fonts.load_next() {
            return Err("Fontconfig found no usable font".into());
        }
        Ok(fonts)
    }

    fn load_next(&mut self) -> bool {
        while let Some((path, collection_index)) = self.candidates.pop() {
            if let Ok(data) = fs::read(path) {
                if let Ok(font) = Font::from_bytes(
                    data,
                    FontSettings {
                        collection_index,
                        ..FontSettings::default()
                    },
                ) {
                    self.fonts.push(font);
                    return true;
                }
            }
        }
        false
    }

    fn glyph(&mut self, ch: char) -> &Glyph {
        if !self.glyphs.contains_key(&ch) {
            let mut index = self.fonts.iter().position(|font| font.has_glyph(ch));
            while index.is_none() && self.load_next() {
                let last = self.fonts.len() - 1;
                if self.fonts[last].has_glyph(ch) {
                    index = Some(last);
                }
            }
            let glyph = match index {
                Some(index) => self.fonts[index].rasterize(ch, FONT_SIZE),
                None => self.fonts[0].rasterize('?', FONT_SIZE),
            };
            self.glyphs.insert(ch, glyph);
        }
        &self.glyphs[&ch]
    }
}

pub(crate) struct Canvas<'a> {
    pub(crate) pixels: &'a mut [u8],
    pub(crate) pitch: usize,
    pub(crate) width: u16,
    pub(crate) height: u16,
    pub(crate) fonts: &'a mut Fonts,
}

impl Canvas<'_> {
    pub(crate) fn dimensions(&self) -> (u16, u16) {
        (
            self.width / CELL_WIDTH as u16,
            self.height / CELL_HEIGHT as u16,
        )
    }

    pub(crate) fn text(&mut self, x: u16, y: u16, text: &str, brightness: u8) {
        use unicode_width::UnicodeWidthChar;
        let (columns, rows) = self.dimensions();
        let inset_x = (usize::from(self.width) - usize::from(columns) * CELL_WIDTH) / 2;
        let inset_y = (usize::from(self.height) - usize::from(rows) * CELL_HEIGHT) / 2;
        let mut column = usize::from(x);
        let baseline = inset_y + usize::from(y) * CELL_HEIGHT + 18;
        for ch in text.chars() {
            let cells = ch.width().unwrap_or(0);
            if ch != ' ' {
                let (metrics, bitmap) = self.fonts.glyph(ch);
                let glyph_x = inset_x as i32 + (column * CELL_WIDTH) as i32 + metrics.xmin;
                let glyph_y = baseline as i32 - metrics.ymin - metrics.height as i32;
                for (offset, alpha) in bitmap
                    .iter()
                    .copied()
                    .enumerate()
                    .filter(|(_, alpha)| *alpha != 0)
                {
                    let px = glyph_x + (offset % metrics.width) as i32;
                    let py = glyph_y + (offset / metrics.width) as i32;
                    if px >= 0
                        && px < i32::from(self.width)
                        && py >= 0
                        && py < i32::from(self.height)
                    {
                        let pixel = py as usize * self.pitch + px as usize * 4;
                        let value = (u16::from(alpha) * u16::from(brightness) / 255) as u8;
                        self.pixels[pixel..pixel + 4].copy_from_slice(&[value, value, value, 0]);
                    }
                }
            }
            column += cells;
        }
    }
}
