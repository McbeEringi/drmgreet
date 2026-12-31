use std::{fmt, sync::OnceLock, time::Instant};

static START: OnceLock<Instant> = OnceLock::new();

pub(crate) fn enable(started: Instant) {
    let _ = START.set(started);
}

pub(crate) fn enabled() -> bool {
    START.get().is_some()
}

pub(crate) fn log(message: fmt::Arguments<'_>) {
    if let Some(started) = START.get() {
        eprintln!(
            "drmgreet events +{} ms: {message}",
            started.elapsed().as_millis()
        );
    }
}
