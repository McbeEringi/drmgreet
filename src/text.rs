use crate::{
    font_match::{self, Face},
    layout::CELL_HEIGHT,
    Result,
};
use ab_glyph::{point, Font, FontVec};
use std::{collections::HashMap, fs, ops::Range};

const FONT_SIZE: f32 = 18.0;
pub(crate) const CELL_WIDTH: usize = 11;

#[derive(Default)]
struct Glyph {
    left: i32,
    top: i32,
    width: usize,
    pixels: Vec<u8>,
    ink: Range<i32>,
}

impl Glyph {
    fn rasterize(font: &FontVec, ch: char) -> Option<Self> {
        let id = font.glyph_id(ch);
        if id.0 == 0 {
            return None;
        }
        // ab_glyph's scale is ascent minus descent. Keep FONT_SIZE in pixels per em.
        let scale = FONT_SIZE * font.height_unscaled() / font.units_per_em()?;
        let outline = font.outline_glyph(id.with_scale_and_position(scale, point(0.0, 0.0)))?;
        let bounds = outline.px_bounds();
        let left = bounds.min.x as i32;
        let top = bounds.min.y as i32;
        let width = bounds.width() as usize;
        let height = bounds.height() as usize;
        let mut pixels = vec![0; width * height];
        let mut first = width;
        let mut last = 0;
        outline.draw(|x, y, coverage| {
            let value = (coverage.clamp(0.0, 1.0) * 255.0).round() as u8;
            if value != 0 {
                let x = x as usize;
                pixels[y as usize * width + x] = value;
                first = first.min(x);
                last = last.max(x + 1);
            }
        });
        (first < last).then(|| Self {
            left,
            top,
            width,
            pixels,
            ink: left + first as i32..left + last as i32,
        })
    }
}

fn advance(ch: char) -> i32 {
    use unicode_width::UnicodeWidthChar;
    (ch.width().unwrap_or(0) * CELL_WIDTH) as i32
}

enum LoadedFont {
    Pending,
    Loaded(FontVec),
    Unavailable,
}

struct Candidate {
    face: Face,
    loaded: LoadedFont,
}

impl Candidate {
    fn load(&mut self) -> Option<&FontVec> {
        if matches!(self.loaded, LoadedFont::Pending) {
            self.loaded = fs::read(&self.face.path)
                .ok()
                .and_then(|data| {
                    // Fontconfig stores the named-instance number in the high bits.
                    FontVec::try_from_vec_and_index(data, self.face.index & 0xffff).ok()
                })
                .map_or(LoadedFont::Unavailable, LoadedFont::Loaded);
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
        Glyph::rasterize(self.load()?, ch)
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
    pub(crate) fn load(pattern: &str) -> Result<Self> {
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
                .or_else(|| self.rasterize('?'))
                .unwrap_or_default();
            if private_use(ch) && glyph.ink.start < 0 {
                let offset = -glyph.ink.start;
                glyph.left += offset;
                glyph.ink = 0..glyph.ink.end + offset;
            }
            self.glyphs.insert(ch, glyph);
        }
        &self.glyphs[&ch]
    }
}

// Public shader IDs stored in the green channel of the UI texture.
#[derive(Clone, Copy)]
#[repr(u8)]
pub(crate) enum UiElement {
    Greeting = 1,
    Clock = 2,
    Session = 3,
    User = 4,
    Password = 5,
    Notice = 7,
    Preview = 8,
    Help = 9,
    Startup = 10,
}

impl UiElement {
    #[cfg(feature = "gles")]
    pub(crate) fn tag(self) -> u8 {
        let region = match self {
            Self::Session => 2,
            Self::User => 3,
            Self::Password => 4,
            _ => 0,
        };
        ((self as u8) << 3) | region
    }
}

pub(crate) enum Target<'a> {
    #[cfg(any(not(feature = "gles"), test))]
    Pixels { pixels: &'a mut [u8], pitch: usize },
    #[cfg(feature = "gles")]
    Gles(&'a mut crate::gles::Painter),
}

pub(crate) struct Canvas<'a> {
    pub(crate) target: Target<'a>,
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

    pub(crate) fn panel_bounds(&mut self, _rect: [f32; 4]) {
        #[cfg(feature = "gles")]
        match &mut self.target {
            Target::Gles(painter) => {
                let [x, y, width, height] = _rect.map(|value| value as i32);
                painter.element_bounds(x..x + width, y..y + height, 1);
            }
            #[cfg(test)]
            Target::Pixels { .. } => {}
        }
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

    pub(crate) fn text(
        &mut self,
        x: i32,
        baseline: i32,
        text: &str,
        element: UiElement,
        brightness: u8,
    ) {
        self.paint_text(x, baseline, text, element, brightness, None);
    }

    pub(crate) fn field_text_origin(&mut self, text: &str, rect: [f32; 4]) -> i32 {
        let [left, _, width, _] = rect.map(|value| value as i32);
        let (_, ink) = self.measure(text, i32::MAX);
        let text_width = ink.end - ink.start;
        let padding = (CELL_WIDTH as i32).min(width / 2);
        if text_width > width - 2 * padding {
            left + width - padding - ink.end
        } else {
            (i32::from(self.width) - text_width) / 2 - ink.start
        }
    }

    pub(crate) fn field_text(
        &mut self,
        x: i32,
        baseline: i32,
        text: &str,
        element: UiElement,
        brightness: u8,
        rect: [f32; 4],
    ) {
        let [left, top, width, height] = rect.map(|value| value as i32);
        let bounds = (left..left + width, top..top + height);
        self.paint_text(x, baseline, text, element, brightness, Some(bounds));
    }

    fn paint_text(
        &mut self,
        mut x: i32,
        baseline: i32,
        text: &str,
        _element: UiElement,
        brightness: u8,
        _field_bounds: Option<(Range<i32>, Range<i32>)>,
    ) {
        #[cfg(feature = "gles")]
        let mut bounds: Option<(Range<i32>, Range<i32>)> = None;
        for ch in text.chars() {
            let mut step = advance(ch);
            if ch != ' ' {
                let glyph = self.fonts.glyph(ch);
                if private_use(ch) {
                    step = step.max(glyph.ink.end);
                }
                let glyph_x = x + glyph.left;
                let glyph_y = baseline + glyph.top;
                match &mut self.target {
                    #[cfg(feature = "gles")]
                    Target::Gles(painter) => {
                        if !glyph.ink.is_empty() {
                            if _field_bounds.is_none() {
                                let horizontal = x + glyph.ink.start..x + glyph.ink.end;
                                let vertical =
                                    glyph_y..glyph_y + (glyph.pixels.len() / glyph.width) as i32;
                                if let Some((xs, ys)) = &mut bounds {
                                    xs.start = xs.start.min(horizontal.start);
                                    xs.end = xs.end.max(horizontal.end);
                                    ys.start = ys.start.min(vertical.start);
                                    ys.end = ys.end.max(vertical.end);
                                } else {
                                    bounds = Some((horizontal, vertical));
                                }
                            }
                            painter.glyph(
                                ch,
                                (glyph_x, glyph_y),
                                glyph.width,
                                &glyph.pixels,
                                brightness,
                                _field_bounds.as_ref().map(|(_, ys)| ys),
                            );
                        }
                    }
                    #[cfg(any(not(feature = "gles"), test))]
                    Target::Pixels { pixels, pitch } => {
                        for (offset, alpha) in glyph
                            .pixels
                            .iter()
                            .copied()
                            .enumerate()
                            .filter(|(_, alpha)| *alpha != 0)
                        {
                            let px = glyph_x + (offset % glyph.width) as i32;
                            let py = glyph_y + (offset / glyph.width) as i32;
                            if px >= 0
                                && px < i32::from(self.width)
                                && py >= 0
                                && py < i32::from(self.height)
                                && _field_bounds
                                    .as_ref()
                                    .is_none_or(|(xs, ys)| xs.contains(&px) && ys.contains(&py))
                            {
                                let pixel = py as usize * *pitch + px as usize * 4;
                                let alpha = u16::from(alpha);
                                let foreground = alpha * u16::from(brightness);
                                for channel in &mut pixels[pixel..pixel + 3] {
                                    let background = (255 - alpha) * u16::from(*channel);
                                    *channel = (foreground + background).div_ceil(255) as u8;
                                }
                            }
                        }
                    }
                }
            }
            x += step;
        }
        #[cfg(feature = "gles")]
        if let (Target::Gles(painter), Some((xs, ys))) =
            (&mut self.target, _field_bounds.or(bounds))
        {
            painter.element_bounds(xs, ys, _element.tag());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires DejaVu Sans Mono, a CJK font and a Nerd Font"]
    fn rasterizes_cjk_and_nerd_icons_through_fallback() -> Result<()> {
        let mut fonts = Fonts::load("DejaVu Sans Mono:style=Book")?;
        for ch in ['日', 'あ', '\u{e0b0}', '\u{f0001}'] {
            assert!(
                fonts.primary.load().unwrap().glyph_id(ch).0 == 0,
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
