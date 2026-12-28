use crate::Result;
use fontdue::{Font, FontSettings, Metrics};
use std::{collections::HashMap, env, fs, ops::Range, path::PathBuf, process::Command};

const FONT_SIZE: f32 = 18.0;
const CELL_HEIGHT: usize = 24;
pub(crate) const CELL_WIDTH: usize = 11;

struct Glyph {
    metrics: Metrics,
    pixels: Vec<u8>,
    ink: Range<i32>,
}

impl Glyph {
    fn new((metrics, pixels): (Metrics, Vec<u8>)) -> Self {
        let mut left = metrics.width;
        let mut right = 0;
        for (index, &coverage) in pixels.iter().enumerate() {
            if coverage != 0 {
                let x = index % metrics.width;
                left = left.min(x);
                right = right.max(x + 1);
            }
        }
        let ink = if left < right {
            metrics.xmin + left as i32..metrics.xmin + right as i32
        } else {
            0..0
        };
        Self {
            metrics,
            pixels,
            ink,
        }
    }
}

fn advance(ch: char) -> i32 {
    use unicode_width::UnicodeWidthChar;
    (ch.width().unwrap_or(0) * CELL_WIDTH) as i32
}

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
            self.glyphs.insert(ch, Glyph::new(glyph));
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
    pub(crate) fn rows(&self) -> u16 {
        self.height / CELL_HEIGHT as u16
    }

    pub(crate) fn baseline(&self, row: i32) -> i32 {
        let inset = (i32::from(self.height) - i32::from(self.rows()) * CELL_HEIGHT as i32) / 2;
        inset + row * CELL_HEIGHT as i32 + 18
    }

    pub(crate) fn measure<'a>(&mut self, text: &'a str, max_width: i32) -> (&'a str, Range<i32>) {
        let mut origin = 0;
        let mut end = 0;
        let mut bounds = 0..0;
        for (index, ch) in text.char_indices() {
            if ch != ' ' {
                let ink = &self.fonts.glyph(ch).ink;
                if !ink.is_empty() {
                    let left = origin + ink.start;
                    let right = origin + ink.end;
                    let next = if bounds.is_empty() {
                        left..right
                    } else {
                        bounds.start.min(left)..bounds.end.max(right)
                    };
                    if next.end - next.start > max_width {
                        break;
                    }
                    bounds = next;
                }
            }
            origin += advance(ch);
            end = index + ch.len_utf8();
        }
        (&text[..end], bounds)
    }

    pub(crate) fn text(&mut self, mut x: i32, baseline: i32, text: &str, brightness: u8) {
        for ch in text.chars() {
            if ch != ' ' {
                let glyph = self.fonts.glyph(ch);
                let metrics = &glyph.metrics;
                let glyph_x = x + metrics.xmin;
                let glyph_y = baseline - metrics.ymin - metrics.height as i32;
                for (offset, alpha) in glyph
                    .pixels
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
                        let value = (u16::from(alpha) * u16::from(brightness)).div_ceil(255) as u8;
                        self.pixels[pixel..pixel + 4].copy_from_slice(&[value, value, value, 0]);
                    }
                }
            }
            x += advance(ch);
        }
    }
}
