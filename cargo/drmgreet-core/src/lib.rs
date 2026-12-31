pub mod battery;
pub mod config;
pub mod event_log;
pub mod form;
pub mod keybinds;
pub mod layout;
pub mod sessions;
pub mod text_output;
pub mod text_template;
pub mod ui_log;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
