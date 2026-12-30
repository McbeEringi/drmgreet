pub(crate) const CELL_HEIGHT: usize = 24;
const SCREEN_MARGIN: i32 = 8;

use crate::config::Settings;

pub(crate) struct FormLayout {
    first: [f32; 4],
    step: f32,
    pub(crate) panel: [f32; 4],
    pub(crate) field_radius: f32,
    pub(crate) panel_radius: f32,
}

impl FormLayout {
    pub(crate) fn new(width: u16, height: u16, settings: &Settings) -> Self {
        let width = i32::from(width);
        let height = i32::from(height);
        let available_width = (width - 2 * SCREEN_MARGIN).max(0);
        let padding = i32::from(settings.panel_padding).min((available_width - 1).max(0) / 2);
        let field_width = (available_width - 2 * padding).min(settings.field_width.get().into());
        let field_height = CELL_HEIGHT as i32 + 2 * i32::from(settings.field_padding);
        let step = field_height + i32::from(settings.field_gap);
        let panel_height = field_height + 2 * step + 2 * padding;
        let left = (width - field_width) / 2;
        let top = (height - panel_height).div_euclid(2);
        let field_radius = f32::from(settings.field_radius)
            .min(field_width as f32 / 2.0)
            .min(field_height as f32 / 2.0);
        Self {
            first: [
                left as f32,
                (top + padding) as f32,
                field_width as f32,
                field_height as f32,
            ],
            step: step as f32,
            panel: [
                (left - padding) as f32,
                top as f32,
                (field_width + 2 * padding) as f32,
                panel_height as f32,
            ],
            field_radius,
            panel_radius: field_radius + padding as f32,
        }
    }

    pub(crate) fn field(&self, position: f32) -> [f32; 4] {
        let mut rect = self.first;
        rect[1] += position * self.step;
        rect
    }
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

#[cfg(not(feature = "gles"))]
pub(crate) fn paint_rounded(
    pixels: &mut [u8],
    pitch: usize,
    height: u16,
    rect: [f32; 4],
    radius: f32,
    color: [u8; 4],
) {
    let [left, top, width, box_height] = rect;
    let radius = radius.min(width / 2.0).min(box_height / 2.0);
    for y in
        (top.floor().max(0.0) as usize)..((top + box_height).ceil().min(height.into()) as usize)
    {
        for x in (left as usize)..((left + width) as usize) {
            let dx =
                ((x as f32 + 0.5 - left - width / 2.0).abs() - (width / 2.0 - radius)).max(0.0);
            let dy = ((y as f32 + 0.5 - top - box_height / 2.0).abs()
                - (box_height / 2.0 - radius))
                .max(0.0);
            if dx * dx + dy * dy <= radius * radius {
                let offset = y * pitch + x * 4;
                pixels[offset..offset + 4].copy_from_slice(&color);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_width_is_shared_and_clamped_to_screen_margins() -> crate::Result<()> {
        let defaults = crate::config::Settings::default();
        assert_eq!(FormLayout::new(800, 600, &defaults).field(0.0)[2], 320.0);
        let custom = toml::from_str("field_width = 400\nfield_padding = 3\nfield_gap = 6\nfield_radius = 7\npanel_padding = 10")?;
        let layout = FormLayout::new(800, 600, &custom);
        assert_eq!(layout.field(1.0), [200.0, 285.0, 400.0, 30.0]);
        assert_eq!(layout.panel, [190.0, 239.0, 420.0, 122.0]);
        assert_eq!(layout.panel_radius, 17.0);
        assert_eq!(FormLayout::new(300, 600, &custom).field(1.5)[2], 264.0);
        assert!(toml::from_str::<crate::config::Settings>("field_width = 0").is_err());
        Ok(())
    }
}
