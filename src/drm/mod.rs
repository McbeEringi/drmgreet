mod capture;
mod font_match;
#[cfg(feature = "gles")]
mod gles;
mod hotplug;
mod input;
mod keyboard;
mod kms;
mod screen;
mod text;
mod vt;

pub(crate) use screen::Screen;

pub(crate) const DEFAULT_SHADER: &str = include_str!("main.frag");
