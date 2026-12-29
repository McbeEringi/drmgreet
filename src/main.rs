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
    let result = match args.as_slice() {
        [] => run(false, started),
        [arg] if arg == "--preview" => run(true, started).map(|()| {
            println!("Preview: demo login accepted. No session started.");
        }),
        [arg] if arg == "--print-default-config" => Settings::default_config_toml()
            .and_then(|config| Ok(io::stdout().lock().write_all(config.as_bytes())?)),
        [arg] if arg == "--print-default-shader" => io::stdout()
            .lock()
            .write_all(DEFAULT_SHADER.as_bytes())
            .map_err(Into::into),
        _ => {
            eprintln!(
                "Usage: drmgreet [--preview | --print-default-config | --print-default-shader]"
            );
            std::process::exit(2);
        }
    };
    if let Err(error) = result {
        let _ = writeln!(io::stderr().lock(), "drmgreet: {error}");
        std::process::exit(1);
    }
}

const DEFAULT_SHADER: &str = include_str!("default.frag");
