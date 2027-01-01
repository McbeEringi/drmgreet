mod canvas;
mod capture;
mod font_match;
#[cfg(feature = "gles")]
mod gles;
mod hotplug;
mod kms;
mod vt;

pub(crate) use canvas::Canvas;
#[cfg(test)]
pub(crate) use canvas::{Fonts, Target};
pub(crate) use capture::Capture;
pub(crate) use kms::Display;
pub(crate) use vt::Vt;

pub(crate) const DEFAULT_SHADER: &str = include_str!("main.frag");
