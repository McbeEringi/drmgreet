use crate::config::{CommandSpec, Settings};
use std::{
    collections::BTreeMap,
    io::{self, Read},
    os::{fd::AsRawFd, unix::process::CommandExt},
    process::{Child, ChildStdout, Command, Stdio},
    time::{Duration, Instant},
};

const OUTPUT_LIMIT: usize = 16 * 1024;
const TIME_LIMIT: Duration = Duration::from_secs(5);

pub(crate) struct Commands<'a> {
    entries: BTreeMap<&'a str, (&'a CommandSpec, CommandOutput)>,
    revision: u64,
}

impl<'a> Commands<'a> {
    pub(in crate::ui) fn new(settings: &'a Settings) -> Self {
        let entries = settings
            .command_ids()
            .map(|id| (id, (&settings.commands[id], CommandOutput::default())))
            .collect();
        Self {
            entries,
            revision: 0,
        }
    }

    pub(in crate::ui) fn trigger(&mut self, id: &str) {
        if let Some((_, output)) = self.entries.get_mut(id) {
            output.queued = true;
        }
    }

    pub(in crate::ui) fn update(&mut self, startup_time: Option<&str>) -> Option<String> {
        let startup_time = startup_time?;
        if self.entries.is_empty() {
            return None;
        }
        let now = Instant::now();
        let mut changed = false;
        let mut notices = Vec::new();
        for (&id, (spec, output)) in &mut self.entries {
            let (updated, error) = output.update(spec, startup_time, now);
            changed |= updated;
            if let Some(error) = error {
                notices.push(format!("Command {id} failed: {error}"));
            }
        }
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
        (!notices.is_empty()).then(|| notices.join(" | "))
    }

    pub(super) fn revision(&self) -> u64 {
        self.revision
    }

    pub(super) fn output(&self, id: &str) -> Option<&str> {
        self.entries.get(id).map(|(_, output)| output.text.as_str())
    }
}

#[derive(Default)]
struct CommandOutput {
    text: String,
    last_run: Option<Instant>,
    running: Option<Running>,
    queued: bool,
    manual: bool,
}

struct Running {
    child: Child,
    stdout: ChildStdout,
    output: Vec<u8>,
    reaped: bool,
}

impl Drop for Running {
    fn drop(&mut self) {
        // The shell and commands it started share a separate process group.
        if !self.reaped {
            unsafe { libc::kill(-(self.child.id() as i32), libc::SIGKILL) };
            let _ = self.child.wait();
        }
    }
}

impl Running {
    fn start(cmd: &str, startup_time: &str) -> io::Result<Self> {
        let mut child = Command::new("/bin/sh")
            .args(["-c", cmd])
            .env("STARTUP_TIME", startup_time)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()?;
        let stdout = child.stdout.take().expect("piped stdout");
        let running = Self {
            child,
            stdout,
            output: Vec::new(),
            reaped: false,
        };
        let fd = running.stdout.as_raw_fd();
        if unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(running)
    }

    fn poll(&mut self) -> io::Result<Option<String>> {
        let mut buffer = [0; 4096];
        loop {
            match self.stdout.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) if self.output.len() + n <= OUTPUT_LIMIT => {
                    self.output.extend_from_slice(&buffer[..n]);
                }
                Ok(_) => return Err(io::Error::other("text command output is too large")),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                Err(error) => return Err(error),
            }
        }
        let status = self.child.try_wait()?;
        self.reaped = status.is_some();
        match status {
            Some(status) if status.success() => {
                Ok(Some(String::from_utf8_lossy(&self.output).into_owned()))
            }
            Some(status) => Err(io::Error::other(format!("exited with {status}"))),
            None => Ok(None),
        }
    }
}

impl CommandOutput {
    fn update(
        &mut self,
        command: &CommandSpec,
        startup_time: &str,
        now: Instant,
    ) -> (bool, Option<io::Error>) {
        if let Some(running) = &mut self.running {
            let result = match running.poll() {
                Ok(None) if self.last_run.is_some_and(|start| now - start < TIME_LIMIT) => {
                    return (false, None)
                }
                Ok(None) => Err(io::Error::new(io::ErrorKind::TimedOut, "timed out")),
                result => result,
            };
            self.running = None;
            return match result {
                Ok(Some(text)) if self.text != text => {
                    self.text = text;
                    (true, None)
                }
                Err(error) if self.manual => (false, Some(error)),
                _ => (false, None),
            };
        }

        let due = command.interval.is_some_and(|interval| {
            self.last_run.is_none_or(|start| {
                interval > 0 && now - start >= Duration::from_secs(interval.into())
            })
        });
        if self.queued || due {
            self.manual = std::mem::take(&mut self.queued);
            self.last_run = Some(now);
            match Running::start(&command.script, startup_time) {
                Ok(running) => self.running = Some(running),
                Err(error) if self.manual => return (false, Some(error)),
                Err(_) => {}
            }
        }
        (false, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_only_command_waits_for_a_trigger() -> crate::Result<()> {
        let settings = Settings::parse(
            r#"
cmd brighten { script "printf adjusted"; }
keybinds { cmd.brighten "XF86MonBrightnessUp"; }
"#,
        )?;
        let mut commands = Commands::new(&settings);
        commands.update(Some("25"));
        assert!(commands.entries["brighten"].1.running.is_none());
        commands.trigger("brighten");
        commands.update(Some("25"));
        assert!(commands.entries["brighten"].1.running.is_some());
        commands.trigger("brighten");
        commands.trigger("brighten");
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            commands.update(Some("25"));
            let output = &commands.entries["brighten"].1;
            if output.running.is_none() && !output.queued {
                assert_eq!(output.text, "adjusted");
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }

    #[test]
    fn each_command_uses_its_own_interval_and_retains_output_until_replaced() {
        let command = |interval| CommandSpec {
            script: "true".into(),
            interval: Some(interval),
            confirm: None,
        };
        let now = Instant::now();
        let mut fast = CommandOutput {
            last_run: Some(now),
            text: "old".into(),
            ..Default::default()
        };
        let mut slow = CommandOutput {
            last_run: Some(now),
            ..Default::default()
        };
        let due = now + Duration::from_secs(1);
        assert!(!fast.update(&command(1), "25", due).0);
        assert!(!slow.update(&command(5), "25", due).0);
        assert!(fast.running.is_some());
        assert!(slow.running.is_none());
        assert_eq!(fast.text, "old");
    }
}
