mod display;
mod font_match;
#[cfg(feature = "gles")]
mod gles;
mod hotplug;
mod screen;
mod text;
mod vt;

pub use screen::Screen;

pub const DEFAULT_SHADER: &str = include_str!("main.frag");
