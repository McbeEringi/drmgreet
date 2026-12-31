mod battery;
mod config;
mod display;
mod event_log;
mod font_match;
mod form;
#[cfg(feature = "gles")]
mod gles;
mod hotplug;
mod ipc;
mod keybinds;
mod layout;
mod login;
mod screen;
mod sessions;
mod state;
mod text;
mod text_output;
mod text_template;
mod ui_log;
mod vt;

use config::Settings;
use ipc::Connection;
use login::login;
use screen::Screen;
use std::{
    env,
    io::{self, Write},
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn run(preview_delay: Option<Duration>, started: Instant) -> Result<()> {
    let preview = preview_delay.is_some();
    let settings = Settings::load();
    let connection = Connection::open(preview_delay)?;
    let sessions = sessions::load(preview, settings.session_dirs.as_deref());
    let mut screen = Screen::open(&settings, started)?;
    login(&mut screen, connection, &sessions, preview, &settings)
}

fn run_preview(delay: Duration, started: Instant) -> Result<()> {
    run(Some(delay), started)?;
    println!("Preview: demo login accepted. No session started.");
    Ok(())
}

fn main() {
    let started = Instant::now();
    let mut args: Vec<_> = env::args_os().skip(1).collect();
    if let Some(index) = args.iter().position(|arg| arg == "--debug-events") {
        args.remove(index);
        event_log::enable(started);
    }
    let result = match args.as_slice() {
        [] => run(None, started),
        [arg] if arg == "--preview" => run_preview(Duration::ZERO, started),
        [preview, option, delay] if preview == "--preview" && option == "--auth-delay-ms" => delay
            .to_str()
            .and_then(|value| value.parse::<u32>().ok())
            .ok_or_else(|| "--auth-delay-ms expects an unsigned integer".into())
            .and_then(|ms| run_preview(Duration::from_millis(ms.into()), started)),
        [arg] if arg == "--print-default-config" => io::stdout()
            .lock()
            .write_all(config::DEFAULT_CONFIG.as_bytes())
            .map_err(Into::into),
        [arg, path] if arg == "--print-config-font" => {
            let settings = Settings::load_from(std::path::Path::new(path));
            io::stdout()
                .lock()
                .write_all(settings.font.as_bytes())
                .map_err(Into::into)
        }
        [arg] if arg == "--print-default-shader" => io::stdout()
            .lock()
            .write_all(DEFAULT_SHADER.as_bytes())
            .map_err(Into::into),
        _ => {
            eprintln!(
                "Usage: drmgreet [--debug-events] [--preview [--auth-delay-ms MS] | --print-default-config | --print-config-font PATH | --print-default-shader]"
            );
            std::process::exit(2);
        }
    };
    if let Err(error) = result {
        let _ = writeln!(io::stderr().lock(), "drmgreet: {error}");
        std::process::exit(1);
    }
}

const DEFAULT_SHADER: &str = include_str!("main.frag");
