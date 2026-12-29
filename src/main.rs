mod config;
mod display;
mod font_match;
mod form;
#[cfg(feature = "gles")]
mod gles;
mod hotplug;
mod ipc;
mod login;
mod screen;
mod sessions;
mod state;
mod text;
mod vt;

use config::Settings;
use ipc::Connection;
use login::login;
use screen::Screen;
use state::State;
use std::{
    env,
    io::{self, Write},
    time::Instant,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn run(preview: bool, started: Instant) -> Result<()> {
    let settings = Settings::load(preview)?;
    let mut connection = Connection::open(preview)?;
    let sessions = sessions::load(preview, settings.session_dirs.as_deref());
    if sessions.is_empty() {
        return Err("no Wayland sessions found".into());
    }
    let state = State::load(settings.state.as_deref());
    let mut screen = Screen::open(&settings, started)?;
    login(
        &mut screen,
        &settings,
        |message| connection.send(message),
        &sessions,
        state,
    )
}

fn main() {
    let started = Instant::now();
    let args: Vec<_> = env::args_os().skip(1).collect();
    let preview = match args.as_slice() {
        [] => false,
        [arg] if arg == "--preview" => true,
        [arg] if arg == "--print-default-config" => {
            if let Err(error) = print_default_config() {
                let _ = writeln!(io::stderr().lock(), "drmgreet: {error}");
                std::process::exit(1);
            }
            return;
        }
        _ => {
            eprintln!("Usage: drmgreet [--preview | --print-default-config]");
            std::process::exit(2);
        }
    };
    if let Err(error) = run(preview, started) {
        let _ = writeln!(io::stderr().lock(), "drmgreet: {error}");
        std::process::exit(1);
    }
    if preview {
        println!("Preview: demo login accepted. No session started.");
    }
}

fn print_default_config() -> Result<()> {
    let config = Settings::default_config_toml()?;
    io::stdout().lock().write_all(config.as_bytes())?;
    Ok(())
}
