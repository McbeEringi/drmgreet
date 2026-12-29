mod config;
mod display;
mod font_match;
mod form;
#[cfg(feature = "gles")]
mod gles;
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

fn run(preview: bool, no_gles: bool, started: Instant) -> Result<()> {
    let settings = Settings::load(preview)?;
    let mut connection = Connection::open(preview)?;
    let sessions = sessions::load(preview);
    if sessions.is_empty() {
        return Err("no Wayland sessions found".into());
    }
    let state = State::load(settings.state.as_deref());
    let mut screen = Screen::open(&settings, started, no_gles)?;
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
    let mut preview = false;
    let mut no_gles = false;
    for arg in env::args_os().skip(1) {
        if arg == "--preview" {
            preview = true;
        } else if arg == "--no-gles" {
            no_gles = true;
        } else {
            eprintln!("Usage: drmgreet [--preview] [--no-gles]");
            std::process::exit(2);
        }
    }
    if let Err(error) = run(preview, no_gles, started) {
        let _ = writeln!(io::stderr().lock(), "drmgreet: {error}");
        std::process::exit(1);
    }
    if preview {
        println!("Preview: demo login accepted. No session started.");
    }
}
