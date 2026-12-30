pub(crate) const CELL_HEIGHT: usize = 24;
const FIELD_WIDTH: i32 = 440;
const SCREEN_MARGIN: i32 = 8;

pub(crate) fn field_rect(width: u16, height: u16, position: f32) -> [f32; 4] {
    let width = i32::from(width);
    let height = i32::from(height);
    let cell = CELL_HEIGHT as i32;
    let rows = height / cell;
    let inset = (height - rows * cell) / 2;
    let field_width = (width - 2 * SCREEN_MARGIN).clamp(0, FIELD_WIDTH);
    [
        ((width - field_width) / 2) as f32,
        (inset + (rows / 2 - 1) * cell + 1) as f32 + position * cell as f32,
        field_width as f32,
        (cell - 2) as f32,
    ]
}

#[cfg(not(feature = "gles"))]
pub(crate) fn paint_focus(pixels: &mut [u8], pitch: usize, height: u16, rect: [f32; 4]) {
    let [left, top, width, box_height] = rect;
    let radius = 6.0_f32.min(width / 2.0).min(box_height / 2.0);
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
                pixels[offset..offset + 4].copy_from_slice(&[61, 46, 36, 0]);
            }
        }
    }
}
