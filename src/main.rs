mod battery;
mod config;
mod drm;
mod event_log;
mod input;
mod login;
mod seat;
mod ui;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

use crate::config::{Settings, DEFAULT_CONFIG};
use crate::drm::DEFAULT_SHADER;
use crate::login::{login, Connection, LoginData};
use crate::seat::SeatMode;
use crate::ui::Screen;
use std::{
    env,
    io::{self, Write},
    time::{Duration, Instant},
};

fn run(preview_delay: Option<Duration>, started: Instant, seat_mode: SeatMode) -> Result<()> {
    let preview = preview_delay.is_some();
    let settings = Settings::load();
    let connection = Connection::open(preview_delay)?;
    let (mut screen, data) = std::thread::scope(|scope| -> Result<_> {
        let data = scope.spawn(|| LoginData::load(preview, &settings));
        let screen = Screen::open(&settings, started, preview, seat_mode)?;
        let data = data
            .join()
            .map_err(|_| "login data initialization panicked")?;
        event_log::log(format_args!("display and login data ready"));
        Ok((screen, data))
    })?;
    login(
        connection,
        data,
        preview,
        &settings,
        |form, sessions, redraw| screen.key(form, sessions, redraw),
    )
}

fn run_preview(delay: Duration, started: Instant, seat_mode: SeatMode) -> Result<()> {
    run(Some(delay), started, seat_mode)?;
    println!("Preview: demo login accepted. No session started.");
    Ok(())
}

fn main() {
    let started = Instant::now();
    let mut args: Vec<_> = env::args_os().skip(1).collect();
    if let Some(index) = args.iter().position(|arg| arg == "--debug-events") {
        args.remove(index);
        event_log::enable(started);
        event_log::log(format_args!("build time: {}", env!("DRMGREET_BUILD_TIME")));
    }
    let seatd = args.iter().position(|arg| arg == "--seatd");
    let direct = args.iter().position(|arg| arg == "--direct");
    let seat_mode = match (seatd, direct) {
        (Some(_), Some(_)) => {
            eprintln!("drmgreet: --seatd and --direct cannot be combined");
            std::process::exit(2);
        }
        (Some(index), None) => {
            args.remove(index);
            // Select the backend before spawning any application threads.
            env::set_var("LIBSEAT_BACKEND", "seatd");
            SeatMode::Managed
        }
        (None, Some(index)) => {
            args.remove(index);
            SeatMode::Direct
        }
        (None, None) if env::var_os("LIBSEAT_BACKEND").is_some() => SeatMode::Managed,
        (None, None) => SeatMode::Auto,
    };
    if event_log::enabled() {
        libseat::set_log_level(libseat::LogLevel::Debug);
    }
    let result = match args.as_slice() {
        [] => run(None, started, seat_mode),
        [arg] if arg == "--preview" => run_preview(Duration::ZERO, started, seat_mode),
        [preview, option, delay] if preview == "--preview" && option == "--auth-delay-ms" => delay
            .to_str()
            .and_then(|value| value.parse::<u32>().ok())
            .ok_or_else(|| "--auth-delay-ms expects an unsigned integer".into())
            .and_then(|ms| run_preview(Duration::from_millis(ms.into()), started, seat_mode)),
        [arg] if arg == "--print-default-config" => io::stdout()
            .lock()
            .write_all(DEFAULT_CONFIG.as_bytes())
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
                "Usage: drmgreet [--debug-events] [--seatd | --direct] [--preview [--auth-delay-ms MS] | --print-default-config | --print-config-font PATH | --print-default-shader]"
            );
            std::process::exit(2);
        }
    };
    if let Err(error) = result {
        let _ = writeln!(io::stderr().lock(), "drmgreet: {error}");
        std::process::exit(1);
    }
}
