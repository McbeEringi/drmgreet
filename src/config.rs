use crate::Result;
use std::{env, path::PathBuf};

pub(crate) struct Settings {
    pub(crate) greeting: String,
    pub(crate) time_format: String,
    pub(crate) default_session: String,
    pub(crate) state: Option<PathBuf>,
}

impl Settings {
    pub(crate) fn load(preview: bool) -> Result<Self> {
        let state = if preview {
            None
        } else {
            Some(
                env::var_os("GREETER_STATE")
                    .map(PathBuf::from)
                    .or_else(|| {
                        let cache =
                            env::var_os("XDG_CACHE_HOME")
                                .map(PathBuf::from)
                                .or_else(|| {
                                    env::var_os("HOME")
                                        .map(|home| PathBuf::from(home).join(".cache"))
                                })?;
                        let state = cache.join("drmgreet/state.json");
                        let legacy = cache.join("minimal-greeter/state.json");
                        Some(if !state.exists() && legacy.is_file() {
                            legacy
                        } else {
                            state
                        })
                    })
                    .ok_or("set GREETER_STATE or HOME")?,
            )
        };
        Ok(Self {
            greeting: env::var("GREETER_GREETING").unwrap_or_else(|_| "Welcome back!".into()),
            time_format: env::var("GREETER_TIME_FORMAT").unwrap_or_else(|_| "%F %R".into()),
            default_session: env::var("GREETER_DEFAULT_SESSION")
                .unwrap_or_else(|_| "hyprland".into()),
            state,
        })
    }
}
