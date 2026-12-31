use crate::font_match::{self, Face};
use ab_glyph::{point, Font, FontVec};
use drmgreet_core::layout::CELL_WIDTH;
use drmgreet_core::Result;
use std::{collections::HashMap, fs, ops::Range};

const FONT_SIZE: f32 = 18.0;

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

    pub(crate) fn measure<'a>(&mut self, text: &'a str, max_width: i32) -> (&'a str, Range<i32>) {
        let mut origin = 0;
        let mut end = 0;
        let mut bounds = 0..0;
        for (index, ch) in text.char_indices() {
            if ch.is_control() {
                end = index + ch.len_utf8();
                continue;
            }
            let mut step = advance(ch);
            if ch != ' ' {
                let ink = &self.glyph(ch).ink;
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
    pub(crate) fn region(&mut self, shape: drmgreet_core::layout::Shape, tag: u8) {
        #[cfg(feature = "gles")]
        match &mut self.target {
            Target::Gles(painter) => {
                painter.flush();
                self.fill_shape(shape, tag, 0, [28, 22, 18, 0]);
            }
            #[cfg(test)]
            Target::Pixels { .. } => {}
        }
        #[cfg(not(feature = "gles"))]
        let _ = (shape, tag);
    }

    pub(crate) fn separator(&mut self, shape: drmgreet_core::layout::Shape, tag: u8) {
        #[cfg(feature = "gles")]
        self.region(
            drmgreet_core::layout::Shape {
                radius: 0.0,
                ..shape
            },
            tag,
        );
        self.fill_shape(shape, tag, 64, [85, 80, 77, 0]);
    }

    pub(crate) fn paint_pixel_background(
        &mut self,
        layout: &drmgreet_core::layout::Layout,
        focus: drmgreet_core::layout::Shape,
    ) {
        #[cfg(any(not(feature = "gles"), test))]
        if matches!(self.target, Target::Pixels { .. }) {
            for panel in &layout.panels {
                self.fill_shape(panel.shape, panel.tag, 0, [28, 22, 18, 0]);
            }
            self.fill_shape(focus, 0, 0, [61, 46, 36, 0]);
        }
        #[cfg(all(feature = "gles", not(test)))]
        let _ = (layout, focus);
    }

    fn fill_shape(
        &mut self,
        shape: drmgreet_core::layout::Shape,
        _tag: u8,
        _ink: u8,
        _color: [u8; 4],
    ) {
        drmgreet_core::layout::rounded_rows(
            shape.rect,
            shape.radius,
            self.width,
            self.height,
            |xs, ys| match &mut self.target {
                #[cfg(feature = "gles")]
                Target::Gles(painter) => painter.element_bounds(xs, ys, _tag, _ink),
                #[cfg(any(not(feature = "gles"), test))]
                Target::Pixels { pixels, pitch } => {
                    for y in ys {
                        for x in xs.clone() {
                            let offset = y as usize * *pitch + x as usize * 4;
                            pixels[offset..offset + 4].copy_from_slice(&_color);
                        }
                    }
                }
            },
        );
    }

    pub(crate) fn measure<'a>(&mut self, text: &'a str, max_width: i32) -> (&'a str, Range<i32>) {
        self.fonts.measure(text, max_width)
    }

    pub(crate) fn field_text_origin(
        &mut self,
        text: &str,
        rect: [f32; 4],
        padding: i32,
        align: drmgreet_core::config::Align,
    ) -> i32 {
        let [left, _, width, _] = rect.map(|value| value as i32);
        let (_, ink) = self.measure(text, i32::MAX);
        let text_width = ink.end - ink.start;
        let padding = padding.max(CELL_WIDTH as i32).min(width / 2);
        if text_width > width - 2 * padding {
            left + width - padding - ink.end
        } else {
            left + padding + align.offset(width - 2 * padding - text_width) - ink.start
        }
    }

    pub(crate) fn entry_text(
        &mut self,
        x: i32,
        baseline: i32,
        text: &str,
        brightness: u8,
        rect: [f32; 4],
    ) {
        let [left, top, width, height] = rect.map(|value| value as i32);
        let bounds = (left..left + width, top..top + height);
        self.paint_text(x, baseline, text, brightness, &bounds);
    }

    fn paint_text(
        &mut self,
        mut x: i32,
        baseline: i32,
        text: &str,
        brightness: u8,
        bounds: &(Range<i32>, Range<i32>),
    ) {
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
                            painter.glyph(
                                ch,
                                (glyph_x, glyph_y),
                                glyph.width,
                                &glyph.pixels,
                                brightness,
                                Some(bounds),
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
                                && bounds.0.contains(&px)
                                && bounds.1.contains(&py)
                            {
                                let pixel = py as usize * *pitch + px as usize * 4;
                                let alpha = (u16::from(alpha) * u16::from(brightness) + 127) / 255;
                                let foreground = alpha * 255;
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
