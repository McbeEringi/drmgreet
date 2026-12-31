use std::{
    collections::HashMap,
    env, fs,
    path::{Path, PathBuf},
};

#[derive(PartialEq)]
pub(crate) struct Session {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) argv: Vec<String>,
    pub(crate) desktop: String,
}

// The editable command supports quoted arguments and backslash escapes.
pub(crate) fn parse_command(command: &str) -> Option<Vec<String>> {
    let mut args = Vec::new();
    let mut word = None::<String>;
    let mut quote = None;
    let mut chars = command.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' if quote != Some('\'') => word.get_or_insert_with(String::new).push(chars.next()?),
            '\'' | '"' if quote.is_none() => {
                quote = Some(ch);
                word.get_or_insert_with(String::new);
            }
            ch if quote == Some(ch) => quote = None,
            ch if ch.is_ascii_whitespace() && quote.is_none() => {
                args.extend(word.take());
            }
            ch => word.get_or_insert_with(String::new).push(ch),
        }
    }
    if quote.is_some() || command.contains('\0') {
        return None;
    }
    args.extend(word);
    if args.first().is_some_and(String::is_empty) {
        return None;
    }
    Some(args)
}

pub(crate) fn quote_arg(arg: &str) -> String {
    if !arg.is_empty()
        && arg
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_@%+=:,./-".contains(&byte))
    {
        arg.to_owned()
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}

pub(crate) fn display_command(args: &[String]) -> String {
    args.iter()
        .map(|arg| quote_arg(arg))
        .collect::<Vec<_>>()
        .join(" ")
}

// Parse the common desktop-entry Exec syntax without invoking a shell.
fn exec_args(command: &str, name: &str, path: &Path, icon: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut active = false;
    let mut quoted = false;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                active = true;
            }
            '\\' => {
                word.push(chars.next()?);
                active = true;
            }
            c if c.is_ascii_whitespace() && !quoted => {
                if active {
                    words.push(std::mem::take(&mut word));
                    active = false;
                }
            }
            c => {
                word.push(c);
                active = true;
            }
        }
    }
    if quoted {
        return None;
    }
    if active {
        words.push(word);
    }
    let mut argv = Vec::new();
    for word in words {
        match word.as_str() {
            "%f" | "%F" | "%u" | "%U" => {}
            "%c" => argv.push(name.into()),
            "%k" => argv.push(path.to_str()?.into()),
            "%i" if icon.is_empty() => {}
            "%i" => argv.extend(["--icon".into(), icon.into()]),
            _ => {
                let arg = word.replace("%%", "\0");
                if arg.contains('%') {
                    return None;
                }
                argv.push(arg.replace('\0', "%"));
            }
        }
    }
    argv.first().filter(|arg| !arg.is_empty())?;
    Some(argv)
}

fn discover(dirs: &[PathBuf]) -> Vec<Session> {
    let mut sessions = Vec::<Session>::new();
    for dir in dirs {
        let Ok(files) = fs::read_dir(dir) else {
            continue;
        };
        for file in files.flatten() {
            let path = file.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("desktop") {
                continue;
            }
            let Some(id) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            if sessions.iter().any(|s| s.id == id) {
                continue;
            }
            let Ok(data) = fs::read_to_string(&path) else {
                continue;
            };
            let values: HashMap<_, _> = data
                .lines()
                .map(str::trim)
                .skip_while(|line| *line != "[Desktop Entry]")
                .skip(1)
                .take_while(|line| !line.starts_with('['))
                .filter(|line| !line.starts_with('#'))
                .filter_map(|line| line.split_once('='))
                .collect();
            if values.get("Hidden") == Some(&"true") || values.get("NoDisplay") == Some(&"true") {
                continue;
            }
            let name = values.get("Name").copied().unwrap_or(id);
            let decode = |value: &str| {
                let mut out = String::new();
                let mut chars = value.chars();
                while let Some(c) = chars.next() {
                    if c == '\\' {
                        match chars.next() {
                            Some('s') => out.push(' '),
                            Some('n') => out.push('\n'),
                            Some('t') => out.push('\t'),
                            Some('r') => out.push('\r'),
                            Some('\\') => out.push('\\'),
                            Some(other) => {
                                out.push('\\');
                                out.push(other);
                            }
                            None => out.push('\\'),
                        }
                    } else {
                        out.push(c);
                    }
                }
                out
            };
            let name = decode(name);
            let Some(argv) = values.get("Exec").and_then(|cmd| {
                exec_args(
                    &decode(cmd),
                    &name,
                    &path,
                    values.get("Icon").unwrap_or(&""),
                )
            }) else {
                continue;
            };
            sessions.push(Session {
                id: id.into(),
                name,
                argv,
                desktop: values
                    .get("DesktopNames")
                    .unwrap_or(&"")
                    .trim_end_matches(';')
                    .replace(';', ":"),
            });
        }
    }
    sessions.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
    sessions
}

pub(crate) fn load(preview: bool, dirs: Option<&[PathBuf]>) -> Vec<Session> {
    if preview {
        [("hyprland", "Hyprland"), ("sway", "Sway")]
            .into_iter()
            .map(|(id, name)| Session {
                id: id.into(),
                name: name.into(),
                argv: vec![id.into()],
                desktop: name.into(),
            })
            .collect()
    } else {
        let default_dirs;
        let dirs = match dirs {
            Some(dirs) => dirs,
            None => {
                let data_dirs = env::var_os("XDG_DATA_DIRS")
                    .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
                default_dirs = env::split_paths(&data_dirs)
                    .filter(|dir| !dir.as_os_str().is_empty())
                    .map(|dir| dir.join("wayland-sessions"))
                    .collect::<Vec<_>>();
                &default_dirs
            }
        };
        discover(dirs)
    }
}
