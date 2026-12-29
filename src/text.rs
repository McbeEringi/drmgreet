use crate::{
    font_match::{self, Face},
    Result,
};
use fontdue::{Font, FontSettings, Metrics};
use std::{collections::HashMap, env, fs, ops::Range};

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

enum LoadedFont {
    Pending,
    Loaded(Box<Font>),
    Unavailable,
}

struct Candidate {
    face: Face,
    loaded: LoadedFont,
}

impl Candidate {
    fn load(&mut self) -> Option<&Font> {
        if matches!(self.loaded, LoadedFont::Pending) {
            self.loaded = fs::read(&self.face.path)
                .ok()
                .and_then(|data| {
                    Font::from_bytes(
                        data,
                        FontSettings {
                            // Fontconfig stores the named-instance number in the high bits.
                            collection_index: self.face.index & 0xffff,
                            ..FontSettings::default()
                        },
                    )
                    .ok()
                })
                .map_or(LoadedFont::Unavailable, |font| {
                    LoadedFont::Loaded(Box::new(font))
                });
        }
        match &self.loaded {
            LoadedFont::Loaded(font) => Some(font),
            _ => None,
        }
    }

    fn rasterize(&mut self, ch: char) -> Option<Glyph> {
        if !self.face.might_contain(ch) {
            return None;
        }
        let font = self.load()?;
        font.has_glyph(ch)
            .then(|| Glyph::new(font.rasterize(ch, FONT_SIZE)))
    }
}

fn private_use(ch: char) -> bool {
    matches!(ch as u32, 0xe000..=0xf8ff | 0xf0000..=0xffffd | 0x100000..=0x10fffd)
}

pub(crate) struct Fonts {
    primary: Candidate,
    fallbacks: Vec<Candidate>,
    glyphs: HashMap<char, Glyph>,
}

impl Fonts {
    pub(crate) fn load() -> Result<Self> {
        let pattern = env::var("GREETER_FONT").unwrap_or_else(|_| "monospace".into());
        Self::from_pattern(&pattern)
    }

    fn from_pattern(pattern: &str) -> Result<Self> {
        let mut candidates: Vec<_> = font_match::sorted(pattern)?
            .into_iter()
            .map(|face| Candidate {
                face,
                loaded: LoadedFont::Pending,
            })
            .collect();
        let index = candidates
            .iter_mut()
            .position(|candidate| candidate.load().is_some())
            .ok_or("Fontconfig found no usable font")?;
        let primary = candidates.remove(index);
        Ok(Self {
            primary,
            fallbacks: candidates,
            glyphs: HashMap::new(),
        })
    }

    fn rasterize(&mut self, ch: char) -> Option<Glyph> {
        self.primary
            .rasterize(ch)
            .or_else(|| {
                if private_use(ch) {
                    self.fallbacks
                        .iter_mut()
                        .filter(|candidate| candidate.face.nerd)
                        .find_map(|candidate| candidate.rasterize(ch))
                } else {
                    None
                }
            })
            .or_else(|| {
                self.fallbacks
                    .iter_mut()
                    .find_map(|candidate| candidate.rasterize(ch))
            })
    }

    fn glyph(&mut self, ch: char) -> &Glyph {
        if !self.glyphs.contains_key(&ch) {
            let mut glyph = self
                .rasterize(ch)
                .or_else(|| self.rasterize('□'))
                .unwrap_or_else(|| {
                    Glyph::new(
                        self.primary
                            .load()
                            .expect("primary font is loaded")
                            .rasterize('?', FONT_SIZE),
                    )
                });
            if private_use(ch) && glyph.ink.start < 0 {
                let offset = -glyph.ink.start;
                glyph.metrics.xmin += offset;
                glyph.ink = 0..glyph.ink.end + offset;
            }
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
            let mut step = advance(ch);
            if ch != ' ' {
                let ink = &self.fonts.glyph(ch).ink;
                if private_use(ch) {
                    step = step.max(ink.end);
                }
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
            origin += step;
            end = index + ch.len_utf8();
        }
        (&text[..end], bounds)
    }

    pub(crate) fn text(&mut self, mut x: i32, baseline: i32, text: &str, brightness: u8) {
        for ch in text.chars() {
            let mut step = advance(ch);
            if ch != ' ' {
                let glyph = self.fonts.glyph(ch);
                if private_use(ch) {
                    step = step.max(glyph.ink.end);
                }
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
            x += step;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires DejaVu Sans Mono, a CJK font and a Nerd Font"]
    fn rasterizes_cjk_and_nerd_icons_through_fallback() -> Result<()> {
        let mut fonts = Fonts::from_pattern("DejaVu Sans Mono:style=Book")?;
        for ch in ['日', 'あ', '\u{e0b0}', '\u{f0001}'] {
            assert!(
                !fonts.primary.load().unwrap().has_glyph(ch),
                "{ch} must exercise fallback"
            );
            let glyph = fonts
                .rasterize(ch)
                .unwrap_or_else(|| panic!("no glyph for U+{:X}", ch as u32));
            assert!(!glyph.ink.is_empty(), "blank glyph for U+{:X}", ch as u32);
        }
        assert_eq!(advance('日'), 2 * CELL_WIDTH as i32);
        assert_eq!(advance('\u{f0001}'), CELL_WIDTH as i32);
        Ok(())
    }
}
