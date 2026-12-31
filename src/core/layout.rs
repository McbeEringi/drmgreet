use super::{
    config::{Align, Entry, PanelSettings, Settings},
    form::Field,
};

pub(crate) const CELL_HEIGHT: usize = 24;
pub(crate) const CELL_WIDTH: usize = 11;
pub(crate) const fn tag(panel: u8, entry: u8) -> u8 {
    (panel << 4) | entry
}

#[derive(Clone, Copy)]
struct Offset {
    fraction: f64,
    pixels: f64,
}

impl Offset {
    const START: Self = Self {
        fraction: 0.0,
        pixels: 0.0,
    };
    const CENTER: Self = Self {
        fraction: 0.5,
        pixels: 0.0,
    };
    const END: Self = Self {
        fraction: 1.0,
        pixels: 0.0,
    };

    fn parse(value: &str) -> Option<Self> {
        let (number, unit) = value
            .strip_suffix('%')
            .map(|n| (n, "%"))
            .or_else(|| value.strip_suffix("px").map(|n| (n, "px")))
            .or_else(|| (value == "0").then_some((value, "px")))?;
        let number: f64 = number.parse().ok()?;
        if !number.is_finite() {
            return None;
        }
        Some(if unit == "%" {
            Self {
                fraction: number / 100.0,
                pixels: 0.0,
            }
        } else {
            Self {
                fraction: 0.0,
                pixels: number,
            }
        })
    }

    fn at(self, available: i32) -> i32 {
        (f64::from(available) * self.fraction + self.pixels)
            .round()
            .clamp(0.0, f64::from(available.max(0))) as i32
    }
}

pub(crate) struct Position([Offset; 2]);

impl Position {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        #[derive(Clone, Copy)]
        enum Axis {
            Horizontal,
            Vertical,
            Either,
        }
        let token = |value: &str| match value {
            "left" => Some((Axis::Horizontal, Offset::START)),
            "right" => Some((Axis::Horizontal, Offset::END)),
            "top" => Some((Axis::Vertical, Offset::START)),
            "bottom" => Some((Axis::Vertical, Offset::END)),
            "center" => Some((Axis::Either, Offset::CENTER)),
            other => Some((Axis::Either, Offset::parse(other)?)),
        };
        let words: Vec<_> = value.split_ascii_whitespace().collect();
        if (3..=4).contains(&words.len()) {
            let mut words = words.into_iter().peekable();
            let mut axes = [None, None];
            while let Some(word) = words.next() {
                let (axis, edge) = token(word)?;
                let index = match axis {
                    Axis::Horizontal => 0,
                    Axis::Vertical => 1,
                    Axis::Either => return None,
                };
                if axes[index].is_some() {
                    return None;
                }
                let offset = words
                    .peek()
                    .and_then(|word| Offset::parse(word))
                    .inspect(|_| {
                        words.next();
                    });
                let direction = if edge.fraction == 0.0 { 1.0 } else { -1.0 };
                axes[index] = Some(offset.map_or(edge, |offset| Offset {
                    fraction: edge.fraction + direction * offset.fraction,
                    pixels: direction * offset.pixels,
                }));
            }
            return Some(Self([axes[0]?, axes[1]?]));
        }
        let [x, y] = match words.as_slice() {
            [word] => match token(word)? {
                (Axis::Vertical, y) => [Offset::CENTER, y],
                (_, x) => [x, Offset::CENTER],
            },
            [first, second] => match (token(first)?, token(second)?) {
                ((Axis::Vertical, _), (Axis::Vertical, _))
                | ((Axis::Horizontal, _), (Axis::Horizontal, _)) => return None,
                ((Axis::Vertical, y), (_, x)) | ((_, y), (Axis::Horizontal, x)) => [x, y],
                ((_, x), (_, y)) => [x, y],
            },
            _ => return None,
        };
        Some(Self([x, y]))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Shape {
    pub(crate) rect: [f32; 4],
    pub(crate) radius: f32,
}

pub(crate) enum Content<'a> {
    Text(&'a str, bool),
    Notice(Notice<'a>),
    Field(Field),
    Separator(u16),
}

pub(crate) struct Notice<'a> {
    layers: &'a [(Option<&'a str>, u8)],
    placeholder: &'a str,
    verifying: Option<&'a str>,
}

impl<'a> Notice<'a> {
    pub(crate) fn layers(&self) -> impl Iterator<Item = (&'a str, u8)> + '_ {
        self.layers.iter().map(|&(text, opacity)| {
            let text = match text {
                None => self.verifying.unwrap_or(self.placeholder),
                Some("") => self.placeholder,
                Some(text) => text,
            };
            (text, opacity)
        })
    }
}

pub(crate) struct PanelEntry<'a> {
    pub(crate) tag: u8,
    pub(crate) content: Content<'a>,
    pub(crate) shape: Shape,
    pub(crate) text_lines: Vec<&'a str>,
}

pub(crate) struct Panel<'a> {
    pub(crate) tag: u8,
    pub(crate) shape: Shape,
    pub(crate) padding: i32,
    pub(crate) align: Align,
    pub(crate) entries: Vec<PanelEntry<'a>>,
}

pub(crate) struct Layout<'a> {
    pub(crate) panels: Vec<Panel<'a>>,
}

impl<'a> Layout<'a> {
    pub(crate) fn new(
        size: (u16, u16),
        settings: &'a Settings,
        text: impl Fn(u8) -> &'a str,
        notice: &'a [(Option<&'a str>, u8)],
        fields: [(&str, &str); 3],
        mut measure: impl FnMut(&str, i32) -> (usize, i32),
    ) -> Self {
        let (width, height) = size;
        let inset =
            i32::from(settings.display_padding).min((i32::from(width.min(height)) - 1).max(0) / 2);
        let available = [i32::from(width) - 2 * inset, i32::from(height) - 2 * inset];
        let mut panels = Vec::new();
        for (index, style) in settings.panel.iter().enumerate() {
            let number = (index + 1) as u8;
            let entries = style.entry.iter().enumerate().map(|(index, entry)| {
                let id = tag(number, (index + 1) as u8);
                let content = match entry {
                    Entry::Text(_, wrap, _) => Content::Text(text(id), *wrap),
                    Entry::Notice {
                        placeholder,
                        verifying,
                    } => Content::Notice(Notice {
                        layers: notice,
                        placeholder,
                        verifying: verifying.as_deref(),
                    }),
                    Entry::Separator(thickness) => Content::Separator(*thickness),
                    field => Content::Field(field.field().expect("field entry")),
                };
                (id, content)
            });
            let position =
                Position::parse(&style.position).unwrap_or(Position([Offset::CENTER; 2]));
            if let Some(panel) = Panel::new(
                number,
                style,
                position,
                available,
                inset,
                entries,
                fields,
                &mut measure,
            ) {
                panels.push(panel);
            }
        }

        Self { panels }
    }

    pub(crate) fn focus(&self, position: f32) -> Shape {
        let position = position.clamp(0.0, 2.0);
        let find = |row| {
            self.panels
                .iter()
                .flat_map(|panel| &panel.entries)
                .find_map(|entry| match entry.content {
                    Content::Field(field) if field.row() == row => Some(entry.shape),
                    _ => None,
                })
                .unwrap_or(Shape {
                    rect: [0.; 4],
                    radius: 0.,
                })
        };
        let first = find(position.floor() as usize);
        let second = find(position.ceil() as usize);
        let fraction = position.fract();
        Shape {
            rect: std::array::from_fn(|i| {
                first.rect[i] + (second.rect[i] - first.rect[i]) * fraction
            }),
            radius: first.radius + (second.radius - first.radius) * fraction,
        }
    }
}

impl<'a> Panel<'a> {
    fn new(
        number: u8,
        style: &PanelSettings,
        position: Position,
        available: [i32; 2],
        inset: i32,
        entries: impl IntoIterator<Item = (u8, Content<'a>)>,
        fields: [(&str, &str); 3],
        measure: &mut impl FnMut(&str, i32) -> (usize, i32),
    ) -> Option<Self> {
        let entries: Vec<_> = entries.into_iter().collect();
        let reserved = entries
            .iter()
            .filter(|(_, entry)| matches!(entry, Content::Field(_) | Content::Notice(..)))
            .count() as i32;
        let cell = CELL_HEIGHT as i32;
        let fixed = (reserved.max(1) * cell).min(available[1]);
        let margin = i32::from(style.margin)
            .min((available[1] - fixed).max(0) / 2)
            .min((available[0] - 1).max(0) / 2);
        let max_width = available[0] - 2 * margin;
        let padding = i32::from(style.padding)
            .min((available[1] - 2 * margin - fixed).max(0) / (reserved.max(1) * 2));
        let width = match style.width {
            Some(width) => i32::from(width.get()),
            None => entries
                .iter()
                .filter_map(|(_, entry)| {
                    let inset = if matches!(entry, Content::Field(_)) {
                        padding.max(CELL_WIDTH as i32)
                    } else {
                        padding
                    }
                    .min(max_width / 2);
                    let limit = max_width - 2 * inset;
                    let mut widest = |text: &str| {
                        text.lines()
                            .map(|line| {
                                let (fitted, width) = measure(line, limit);
                                if fitted < line.len() {
                                    limit
                                } else {
                                    width
                                }
                            })
                            .max()
                            .unwrap_or(0)
                    };
                    let natural = match entry {
                        Content::Text("", _) | Content::Separator(_) => return None,
                        Content::Text(text, _) => widest(text),
                        Content::Notice(notice) => notice
                            .layers()
                            .map(|(text, _)| widest(text))
                            .max()
                            .unwrap_or(0),
                        Content::Field(field) => {
                            let (label, value) = fields[field.row()];
                            widest(label).max(widest(value))
                        }
                    };
                    Some(natural + 2 * inset)
                })
                .max()?
                .max(1),
        }
        .min(max_width);
        let text_width = width - 2 * padding.min(width / 2);
        let gap = i32::from(style.gap);
        let mut remaining = available[1] - 2 * margin - reserved * (cell + 2 * padding);
        let mut offset = 0;
        let mut placed = Vec::new();
        let mut reserved_left = reserved;
        for (id, content) in entries {
            let reserve = matches!(content, Content::Field(_) | Content::Notice(..));
            let entry_gap = if offset == 0 {
                0
            } else if reserve {
                gap.min(remaining.max(0))
            } else {
                gap
            };
            let mut text_lines = Vec::new();
            let height = match content {
                Content::Field(_) => {
                    reserved_left -= 1;
                    remaining -= entry_gap;
                    cell + 2 * padding
                }
                Content::Notice(ref notice) => {
                    reserved_left -= 1;
                    let extra_space = (remaining - entry_gap - gap * reserved_left).max(0);
                    let extra_lines = notice
                        .layers()
                        .map(|(text, _)| {
                            text.lines()
                                .skip(1)
                                .take((extra_space / cell) as usize)
                                .count()
                        })
                        .max()
                        .unwrap_or(0) as i32;
                    let extra_height = extra_lines * cell;
                    remaining -= extra_height + entry_gap;
                    cell + 2 * padding + extra_height
                }
                Content::Separator(thickness) => {
                    let height = i32::from(thickness);
                    let required = height + entry_gap;
                    if text_width == 0 || required + gap * reserved_left > remaining {
                        continue;
                    }
                    remaining -= required;
                    height
                }
                Content::Text(text, wrap) => {
                    if text.is_empty() {
                        continue;
                    }
                    let future_gap = gap.saturating_mul(reserved_left);
                    let budget = (remaining - entry_gap - future_gap - 2 * padding).max(0);
                    let limit = (budget / cell) as usize;
                    if wrap {
                        for line in text.split('\n') {
                            let mut rest = Some(line);
                            while text_lines.len() < limit {
                                let Some(line) = wrap_line(&mut rest, text_width, measure) else {
                                    break;
                                };
                                text_lines.push(line);
                            }
                            if text_lines.len() == limit {
                                break;
                            }
                        }
                    } else {
                        text_lines.extend(text.split('\n').take(limit));
                    }
                    if text_lines.is_empty() {
                        continue;
                    }
                    let height = text_lines.len() as i32 * cell + 2 * padding;
                    remaining -= height + entry_gap;
                    height
                }
            };
            offset += entry_gap;
            placed.push(PanelEntry {
                tag: id,
                content,
                text_lines,
                shape: Shape {
                    rect: [0.0, offset as f32, 0.0, height as f32],
                    radius: f32::from(style.radius),
                },
            });
            offset += height;
        }
        if placed.is_empty() {
            return None;
        }
        let size = [width + 2 * margin, offset + 2 * margin];
        let x = inset + position.0[0].at(available[0] - size[0]);
        let y = inset + position.0[1].at(available[1] - size[1]);
        for entry in &mut placed {
            entry.shape.rect[0] = (x + margin) as f32;
            entry.shape.rect[2] = width as f32;
            if let Content::Separator(thickness) = entry.content {
                entry.shape.rect[0] += padding.min(width / 2) as f32;
                entry.shape.rect[2] = text_width as f32;
                entry.shape.radius = (entry.shape.radius - padding.min(width / 2) as f32)
                    .max(f32::from(thickness) / 2.0);
            }
            entry.shape.rect[1] += (y + margin) as f32;
        }
        Some(Self {
            tag: tag(number, 0),
            shape: Shape {
                rect: [x as f32, y as f32, size[0] as f32, size[1] as f32],
                radius: f32::from(style.radius) + margin as f32,
            },
            padding,
            align: style.align,
            entries: placed,
        })
    }
}

fn wrap_line<'a>(
    remaining: &mut Option<&'a str>,
    width: i32,
    measure: &mut impl FnMut(&str, i32) -> (usize, i32),
) -> Option<&'a str> {
    let line = remaining.take()?;
    let (fitted, _) = measure(line, width);
    if fitted == line.len() {
        return Some(line);
    }
    // Advance even when one glyph is wider than the available space.
    let first_char = line.chars().next()?.len_utf8();
    let hard_break = fitted.max(first_char);
    let split = if line[hard_break..].starts_with(char::is_whitespace) {
        hard_break
    } else {
        line[..hard_break]
            .rfind(char::is_whitespace)
            .filter(|&index| !line[..index].trim().is_empty())
            .unwrap_or(hard_break)
    };
    let tail = line[split..].trim_start();
    *remaining = (!tail.is_empty()).then_some(tail);
    Some(line[..split].trim_end())
}

pub(crate) fn rounded_rows(
    rect: [f32; 4],
    radius: f32,
    width: u16,
    height: u16,
    mut paint: impl FnMut(std::ops::Range<i32>, std::ops::Range<i32>),
) {
    let [left, top, w, h] = rect;
    let radius = radius.min(w / 2.0).min(h / 2.0);
    let first = ((top - 0.5).ceil() as i32).max(0);
    let end = ((top + h - 0.5).floor() as i32 + 1).min(height.into());
    let mut run = (0..0, first);
    for y in first..end {
        let dy = ((y as f32 + 0.5 - top - h / 2.0).abs() - (h / 2.0 - radius)).max(0.0);
        let inset = radius - (radius * radius - dy * dy).max(0.0).sqrt();
        let start = ((left + inset - 0.5).ceil() as i32).max(0);
        let stop = ((left + w - inset - 0.5).floor() as i32 + 1).min(width.into());
        let span = start..stop;
        if span != run.0 {
            if !run.0.is_empty() {
                paint(run.0, run.1..y);
            }
            run = (span, y);
        }
    }
    if !run.0.is_empty() {
        paint(run.0, run.1..end);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_notice_keeps_its_region_and_log_panel_collapses_when_empty() {
        let config = Settings::default();
        let build = |notice, log| {
            Layout::new(
                (800, 600),
                &config,
                |id| match id {
                    0x11 => "Welcome",
                    0x21 => log,
                    _ => "",
                },
                notice,
                [("", ""); 3],
                |line, _| (line.len(), 0),
            )
        };
        let blank = build(&[(Some(""), 255)], "");
        let with_notice = build(&[(Some("Preview mode"), 255)], "Shader failed");
        let empty_entry = &blank.panels[0].entries[0];
        let notice_entry = &with_notice.panels[0].entries[0];
        assert_eq!(empty_entry.tag, 0x11);
        let Content::Notice(ref notice) = empty_entry.content else {
            panic!("expected the welcome notice");
        };
        assert_eq!(
            notice.layers().collect::<Vec<_>>(),
            [("Welcome back!", 255)]
        );
        assert_eq!(empty_entry.shape.rect, notice_entry.shape.rect);
        let verifying = build(&[(None, 255)], "");
        let Content::Notice(ref notice) = verifying.panels[0].entries[0].content else {
            panic!("expected the verification notice");
        };
        assert_eq!(notice.layers().collect::<Vec<_>>(), [("...", 255)]);
        assert_eq!(blank.panels.len(), 1);
        let log = &with_notice.panels[1];
        assert_eq!(log.entries[0].tag, 0x21);
        assert_eq!(log.shape.rect[..2], [16.0, 16.0]);
    }

    #[test]
    fn automatic_width_measures_only_entries_that_are_placed() -> crate::Result<()> {
        let settings = Settings::parse(
            r#"
panel width=320 { session; user; password; }
panel position="bottom right" width=#null {
    text template="${log}"
    text "Second line"
}
panel position="left" { text template="${log}"; }
"#,
        )?;
        let layout = Layout::new(
            (800, 600),
            &settings,
            |id| if id == 0x22 { "Second line" } else { "" },
            &[],
            [("", ""); 3],
            |line, _| {
                assert_eq!(line, "Second line");
                (line.len(), 90)
            },
        );
        assert_eq!(layout.panels.len(), 2);
        let panel = &layout.panels[1];
        assert_eq!(panel.entries.len(), 1);
        assert_eq!(panel.entries[0].tag, 0x22);
        assert_eq!(panel.entries[0].shape.rect[2], 98.0);
        assert_eq!(panel.shape.rect[2], 114.0);
        assert_eq!(panel.shape.rect[0] + panel.shape.rect[2], 784.0);
        Ok(())
    }

    #[test]
    fn wraps_after_resolving_fixed_and_automatic_widths() -> crate::Result<()> {
        let settings = Settings::parse(
            r#"
panel width=320 { session; user; password; }
panel width=58 { text "fixed" wrap=#true; }
panel width=#null { text "automatic" wrap=#true; }
panel width=#null { text "short" wrap=#true; }
"#,
        )?;
        let layout = Layout::new(
            (110, 400),
            &settings,
            |id| match id {
                0x21 => "ab cd ef\n日本語日本語",
                0x31 => "one two three four",
                0x41 => "short",
                _ => "",
            },
            &[],
            [("", ""); 3],
            |line, width| {
                let chars = (width.max(0) / 10) as usize;
                let fit = line
                    .char_indices()
                    .nth(chars)
                    .map_or(line.len(), |(index, _)| index);
                (fit, line[..fit].chars().count() as i32 * 10)
            },
        );
        let fixed = &layout.panels[1].entries[0];
        assert_eq!(fixed.text_lines, ["ab cd", "ef", "日本語日本", "語"]);
        assert_eq!(fixed.shape.rect[3], 104.0);
        let automatic = &layout.panels[2].entries[0];
        assert_eq!(automatic.shape.rect[2], 62.0);
        assert_eq!(automatic.text_lines, ["one", "two", "three", "four"]);
        let short = &layout.panels[3].entries[0];
        assert_eq!(short.shape.rect[2], 58.0);
        assert_eq!(short.text_lines, ["short"]);
        Ok(())
    }

    #[test]
    fn separators_use_padding_and_gap_and_text_keeps_final_blank_lines() -> crate::Result<()> {
        let settings = Settings::parse(
            r#"
panel width=120 padding=4 gap=8 radius=10 {
    text "first"
    separator thickness=2
    text "second" wrap=#true
    session
    user
    password
}
panel { separator; }
panel width=120 radius=0 { separator; }
"#,
        )?;
        let layout = Layout::new(
            (800, 600),
            &settings,
            |id| match id {
                0x11 => "first\n\n",
                0x13 => "second\n",
                _ => "",
            },
            &[],
            [("", ""); 3],
            |line, _| (line.len(), line.len() as i32),
        );
        assert_eq!(layout.panels.len(), 2);
        let entries = &layout.panels[0].entries;
        assert_eq!(entries[0].text_lines, ["first", "", ""]);
        assert_eq!(entries[2].text_lines, ["second", ""]);
        let [left, top, width, height] = entries[0].shape.rect;
        assert_eq!(height, 80.0);
        assert_eq!(entries[1].shape.radius, 6.0);
        assert_eq!(entries[1].tag, 0x12);
        assert_eq!(
            entries[1].shape.rect,
            [left + 4.0, top + height + 8.0, width - 8.0, 2.0]
        );
        assert_eq!(entries[2].shape.rect[1], top + height + 8.0 + 2.0 + 8.0);
        assert_eq!(layout.panels[1].entries[0].tag, 0x31);
        assert_eq!(layout.panels[1].entries[0].shape.rect[3], 1.0);
        assert_eq!(layout.panels[1].entries[0].shape.radius, 0.5);
        Ok(())
    }

    #[test]
    fn positions_support_css_keywords_percentages_and_edge_offsets() {
        let offsets = |position| {
            Position::parse(position)
                .unwrap()
                .0
                .map(|offset| offset.at(200))
        };
        assert_eq!(offsets("bottom"), [100, 200]);
        assert_eq!(offsets("25% 75%"), [50, 150]);
        assert_eq!(offsets("right 12px bottom 20%"), [188, 160]);
        assert!(Position::parse("left right").is_none());
    }

    #[test]
    fn lays_out_multiple_panels_and_keeps_multiline_text_in_one_entry() -> crate::Result<()> {
        let config = Settings::parse(
            r#"
display-padding 16

panel position="left top" width=200 margin=8 {
    text cmd="ignored by layout"
    session
}

panel position="right bottom" width=300 margin=8 {
    user
    password
}
"#,
        )?;
        let text = |id| if id == 0x11 { "first\nsecond" } else { "" };
        let layout = Layout::new(
            (800, 600),
            &config,
            text,
            &[(Some("Preview mode"), 255)],
            [("", ""); 3],
            |line, _| (line.len(), 0),
        );
        let [first, second] = layout.panels.as_slice() else {
            panic!("expected two configured panels");
        };
        assert_eq!(first.shape.rect[..2], [16.0, 16.0]);
        assert_eq!(first.entries.len(), 2);
        assert_eq!(first.entries[0].tag, 0x11);
        assert_eq!(first.entries[0].shape.rect[3], 56.0);
        assert_eq!(first.entries[1].tag, 0x12);
        assert_eq!(first.entries[1].shape.rect[1], 84.0);
        assert_eq!(second.shape.rect, [468.0, 500.0, 316.0, 84.0]);
        assert_eq!(layout.focus(1.0).rect, second.entries[0].shape.rect);
        assert_eq!(layout.focus(2.0).rect, second.entries[1].shape.rect);
        Ok(())
    }
}
