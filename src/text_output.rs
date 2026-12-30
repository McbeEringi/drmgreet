use crate::config::TextSettings;
use std::{
    io::{self, Read},
    os::{fd::AsRawFd, unix::process::CommandExt},
    process::{Child, ChildStdout, Command, Stdio},
    time::{Duration, Instant},
};

const OUTPUT_LIMIT: usize = 16 * 1024;
const TIME_LIMIT: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(crate) struct TextOutput {
    pub(crate) text: String,
    last_run: Option<Instant>,
    running: Option<Running>,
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
            Some(status) if status.success() => Ok(Some(
                String::from_utf8_lossy(&self.output)
                    .trim_end_matches(['\r', '\n'])
                    .into(),
            )),
            Some(_) => Err(io::Error::other("text command failed")),
            None => Ok(None),
        }
    }
}

impl TextOutput {
    pub(crate) fn update(&mut self, settings: &TextSettings, startup_time: &str) -> bool {
        let now = Instant::now();
        if let Some(running) = &mut self.running {
            match running.poll() {
                Ok(Some(text)) => {
                    self.running = None;
                    if self.text != text {
                        self.text = text;
                        return true;
                    }
                }
                Ok(None) if self.last_run.is_some_and(|start| now - start < TIME_LIMIT) => {}
                _ => self.running = None,
            }
        } else if !settings.cmd.is_empty()
            && self.last_run.is_none_or(|start| {
                settings.update > 0 && now - start >= Duration::from_secs(settings.update.into())
            })
        {
            self.last_run = Some(now);
            self.running = Running::start(&settings.cmd, startup_time).ok();
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_multiple_lines_and_runs_once_when_update_is_zero() {
        let settings = TextSettings {
            cmd: "printf '%s\\n' 'Welcome back!'; echo Startup: $STARTUP_TIME".into(),
            update: 0,
        };
        let mut greeting = TextOutput::default();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !greeting.update(&settings, "25 ms") {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(greeting.text, "Welcome back!\nStartup: 25 ms");
        assert!(!greeting.update(&settings, "25 ms"));
        assert!(greeting.running.is_none());
    }
}
