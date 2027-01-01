use super::template::{CommandSpec, Template, TemplateRevision, TextFrame};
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
    text: String,
    condition_revision: Option<TemplateRevision>,
    condition_visible: bool,
    template_revision: Option<TemplateRevision>,
    commands: Vec<CommandOutput>,
}

#[derive(Default)]
struct CommandOutput {
    text: String,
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
            Some(status) if status.success() => {
                Ok(Some(String::from_utf8_lossy(&self.output).into_owned()))
            }
            Some(_) => Err(io::Error::other("text command failed")),
            None => Ok(None),
        }
    }
}

impl TextOutput {
    pub(crate) fn displayed(&self) -> &str {
        if self.condition_visible {
            &self.text
        } else {
            ""
        }
    }

    pub(crate) fn update_entry(
        &mut self,
        settings: &Template,
        condition: Option<&Template>,
        frame: &TextFrame,
    ) -> bool {
        let was_visible = !self.displayed().is_empty();
        if let Some(condition) = condition {
            let revision = condition.revision(frame);
            if self.condition_revision != Some(revision) {
                self.condition_revision = Some(revision);
                self.condition_visible = revision.1 && !condition.render(frame).is_empty();
            }
        } else {
            self.condition_visible = true;
        }
        let changed = self.update(settings, frame);
        let visible = !self.displayed().is_empty();
        was_visible != visible || (visible && changed)
    }

    fn update(&mut self, settings: &Template, frame: &TextFrame) -> bool {
        let revision = settings.revision(frame);
        let mut commands_changed = false;
        if let Some(startup) = frame.startup_time.filter(|_| settings.has_commands()) {
            self.commands
                .resize_with(settings.commands().len(), CommandOutput::default);
            let now = Instant::now();
            for (output, command) in self.commands.iter_mut().zip(settings.commands()) {
                commands_changed |= output.update(command, startup, now);
            }
        }
        if !revision.1 || (!commands_changed && self.template_revision == Some(revision)) {
            return false;
        }
        self.template_revision = Some(revision);
        let next = settings.render_with_commands(frame, |index| {
            self.commands
                .get(index)
                .map_or("", |output| output.text.as_str())
        });
        if self.text == next {
            return false;
        }
        self.text = next;
        true
    }
}

impl CommandOutput {
    fn update(&mut self, command: &CommandSpec, startup_time: &str, now: Instant) -> bool {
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
        } else if self.last_run.is_none_or(|start| {
            command.interval > 0 && now - start >= Duration::from_secs(command.interval.into())
        }) {
            self.last_run = Some(now);
            self.running = Running::start(&command.script, startup_time).ok();
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_text_only_displays_in_preview_mode() -> crate::Result<()> {
        let settings = Template::parse("${preview}")?;
        let mut frame = TextFrame::at(0, None);
        let mut normal = TextOutput::default();
        assert!(!normal.update_entry(&settings, None, &frame));
        assert_eq!(normal.displayed(), "");
        frame.preview = true;
        let mut preview = TextOutput::default();
        assert!(preview.update_entry(&settings, None, &frame));
        assert_eq!(preview.displayed(), "preview mode");
        Ok(())
    }

    #[test]
    fn build_template_displays_a_fixed_utc_timestamp() -> crate::Result<()> {
        use crate::ui::text::template::Template;

        let settings = Template::parse("${build}")?;
        let mut output = TextOutput::default();
        assert!(output.update(&settings, &TextFrame::at(0, None)));
        let bytes = output.text.as_bytes();
        assert_eq!(bytes.len(), 20);
        for (index, byte) in bytes.iter().copied().enumerate() {
            match index {
                4 | 7 => assert_eq!(byte, b'-'),
                10 => assert_eq!(byte, b'T'),
                13 | 16 => assert_eq!(byte, b':'),
                19 => assert_eq!(byte, b'Z'),
                _ => assert!(byte.is_ascii_digit()),
            }
        }
        assert!(!output.update(&settings, &TextFrame::at(100, Some("1"))));
        Ok(())
    }

    #[test]
    fn expands_template_objects_as_lines_of_available_properties() -> crate::Result<()> {
        use crate::{
            battery::{Reading, Status},
            config::Settings,
        };

        let settings =
            Settings::parse(r#"battery { state fully-charged="Full"; glyph "low" "high"; }"#)?;
        let battery = Template::parse("[${battery}]")?;
        let mut frame = TextFrame::at(0, None);
        frame.battery_settings = Some(&settings.battery);
        assert!(battery.uses_battery());
        assert_eq!(battery.render(&frame), "[]");
        frame.battery = Reading {
            percentage: Some(100),
            state: Some(Status::Full),
        };
        assert_eq!(
            battery.render(&frame),
            "[state : Full\npercentage : 100\nglyph : high]"
        );
        assert_eq!(Template::parse("${battery.glyph}")?.render(&frame), "high");
        Ok(())
    }

    #[test]
    fn visibility_template_refreshes_without_a_clock_tick() -> crate::Result<()> {
        let text = Template::parse("Battery")?;
        let condition = Template::parse("${battery.percentage}")?;
        let mut output = TextOutput::default();
        let mut frame = TextFrame::at(0, None);
        assert!(!output.update_entry(&text, Some(&condition), &frame));
        frame.battery.percentage = Some(0);
        assert!(output.update_entry(&text, Some(&condition), &frame));
        assert_eq!(output.displayed(), "Battery");
        assert!(!output.update_entry(&text, Some(&condition), &frame));
        frame.battery.percentage = None;
        assert!(output.update_entry(&text, Some(&condition), &frame));
        assert_eq!(output.displayed(), "");
        assert_eq!(
            Template::parse("$${literal} ${log}")?.render(&frame),
            "${literal} "
        );
        Ok(())
    }

    #[test]
    fn keybind_template_shows_effective_keys_in_configuration_order() -> crate::Result<()> {
        use crate::{config::Settings, ui::text::template::Template};

        let text = Template::parse(
            "${keybind.reboot} reboot [${keybind.focus-session}] ${keybind.confirm}",
        )?;
        let settings = Settings::parse(r#"keybinds { reboot "F4" "Ctrl+r"; focus-session; }"#)?;
        let mut frame = TextFrame::at(0, None);
        frame.keybinds = Some(&settings.keybinds);
        let mut output = TextOutput::default();
        assert!(output.update(&text, &frame));
        assert_eq!(output.text, "F4 / Ctrl+r reboot [] Enter");
        assert!(Template::parse("${keybind.unknown}").is_err());
        Ok(())
    }

    #[test]
    fn templates_refresh_per_second_but_redraw_only_when_text_changes() -> crate::Result<()> {
        use crate::ui::text::template::Template;

        let date = Template::parse("Today: ${date:%F}")?;
        let seconds = Template::parse("${date:%s}")?;
        let startup = Template::parse("Startup: ${startup_time} ms")?;
        let first = TextFrame::at(1_700_000_000, None);
        let next = TextFrame::at(1_700_000_001, Some("25"));
        let mut daily = TextOutput::default();
        assert!(daily.update(&date, &first));
        assert!(!daily.update(&date, &next));
        let mut clock = TextOutput::default();
        assert!(clock.update(&seconds, &first));
        assert_eq!(clock.text, "1700000000");
        assert!(clock.update(&seconds, &next));
        assert_eq!(clock.text, "1700000001");
        let mut timing = TextOutput::default();
        assert!(!timing.update(&startup, &first));
        assert!(timing.update(&startup, &next));
        assert_eq!(timing.text, "Startup: 25 ms");
        Ok(())
    }

    #[test]
    fn log_template_changes_without_a_clock_tick() -> crate::Result<()> {
        use crate::ui::text::template::Template;

        let settings = Template::parse("${log}")?;
        let mut log = TextOutput::default();
        let mut frame = TextFrame::at(0, None);
        assert!(!log.update(&settings, &frame));
        frame.log = "Shader did not compile";
        frame.log_revision = 1;
        assert!(log.update(&settings, &frame));
        assert_eq!(log.text, frame.log);
        assert!(!log.update(&settings, &frame));
        frame.log = "";
        frame.log_revision = 2;
        assert!(log.update(&settings, &frame));
        assert!(log.text.is_empty());
        Ok(())
    }

    #[test]
    fn expands_multiple_command_outputs_after_startup() -> crate::Result<()> {
        let settings = Template::parse(
            r#"${cmd:0:printf '%s\n' 'Welcome back!'}Startup: ${cmd:0:printf '%s' "${STARTUP_TIME\}"} ms | ${cmd:0:printf '12:30'}"#,
        )?;
        let mut greeting = TextOutput::default();
        greeting.update(&settings, &TextFrame::at(0, None));
        assert!(greeting.commands.is_empty());
        let deadline = Instant::now() + Duration::from_secs(2);
        let frame = TextFrame::at(0, Some("25"));
        while greeting.text != "Welcome back!\nStartup: 25 ms | 12:30" {
            greeting.update(&settings, &frame);
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(!greeting.update(&settings, &frame));
        assert!(greeting
            .commands
            .iter()
            .all(|command| command.running.is_none()));
        Ok(())
    }

    #[test]
    fn each_command_uses_its_own_interval_and_retains_output_until_replaced() {
        let command = |interval| CommandSpec {
            script: "true".into(),
            interval,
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
        assert!(!fast.update(&command(1), "25", due));
        assert!(!slow.update(&command(5), "25", due));
        assert!(fast.running.is_some());
        assert!(slow.running.is_none());
        assert_eq!(fast.text, "old");
    }
}
