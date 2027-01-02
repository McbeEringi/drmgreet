use super::template::{Template, TemplateRevision, TextFrame};

#[derive(Default)]
pub(crate) struct TextOutput {
    text: String,
    condition_revision: Option<TemplateRevision>,
    condition_visible: bool,
    template_revision: Option<TemplateRevision>,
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
        if !revision.1 || self.template_revision == Some(revision) {
            return false;
        }
        self.template_revision = Some(revision);
        let next = settings.render(frame);
        if self.text == next {
            return false;
        }
        self.text = next;
        true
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
            "${keybind.cmd.reboot} reboot [${keybind.focus-session}] ${keybind.confirm}",
        )?;
        let settings = Settings::parse(r#"keybinds { cmd.reboot "F4" "Ctrl+r"; focus-session; }"#)?;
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
    fn shares_command_output_with_visible_if_across_entries() -> crate::Result<()> {
        use super::super::commands::Commands;
        use crate::config::Settings;
        use std::time::{Duration, Instant};

        let settings = Settings::parse(
            r##"
panel {
    session
    user
    password
    text "First: ${cmd.status}" visible-if="${cmd.status}"
    text "Second" visible-if="${cmd.status}"
}
cmd status update=0 {
    script #"printf '%s' "${STARTUP_TIME}""#
}
cmd unused update=0 {
    script "true"
}
"##,
        )?;
        let mut commands = Commands::new(&settings);
        assert!(commands.output("unused").is_none());
        let mut entries = [TextOutput::default(), TextOutput::default()];
        let update = |entries: &mut [TextOutput], commands: &Commands<'_>, startup| {
            let mut frame = TextFrame::at(0, startup);
            frame.commands = Some(commands);
            for (output, entry) in entries.iter_mut().zip(&settings.panel[0].entry[3..]) {
                if let crate::config::Entry::Text(body, _, condition) = entry {
                    output.update_entry(body, condition.as_ref(), &frame);
                }
            }
        };

        commands.update(None);
        update(&mut entries, &commands, None);
        assert!(entries.iter().all(|entry| entry.displayed().is_empty()));
        assert_eq!(commands.output("status"), Some(""));
        let deadline = Instant::now() + Duration::from_secs(2);
        while commands.output("status") != Some("25") {
            commands.update(Some("25"));
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        update(&mut entries, &commands, Some("25"));
        assert_eq!(entries[0].displayed(), "First: 25");
        assert_eq!(entries[1].displayed(), "Second");
        assert_eq!(commands.revision(), 1);
        Ok(())
    }
}
