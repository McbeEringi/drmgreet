use super::event_log;
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

const FOLLOW_UP_DELAY: Duration = Duration::from_millis(1200);

#[derive(Default)]
#[cfg_attr(test, derive(Debug, PartialEq))]
pub(crate) struct BatterySettings {
    pub(crate) device: Option<String>,
    pub(crate) status: [String; 5],
    pub(crate) glyph: Vec<String>,
}

impl BatterySettings {
    pub(crate) fn glyph(&self, capacity: u8) -> Option<&str> {
        let last = self.glyph.len().checked_sub(1)?;
        let index = (usize::from(capacity) * last + 50) / 100;
        self.glyph.get(index).map(String::as_str)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Charging,
    Discharging,
    Full,
    NotCharging,
    Unknown,
}

impl Status {
    pub(crate) fn named(name: &str) -> Option<Self> {
        Some(match name {
            "charging" => Self::Charging,
            "discharging" => Self::Discharging,
            "full" => Self::Full,
            "not-charging" => Self::NotCharging,
            "unknown" => Self::Unknown,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Reading {
    pub(crate) capacity: Option<u8>,
    pub(crate) status: Option<Status>,
}

#[derive(Default)]
pub(crate) struct Battery {
    reading: Option<Reading>,
    retry_at: Option<Instant>,
}

impl Battery {
    pub(crate) fn update(&mut self, name: Option<&str>, changed: bool) -> Reading {
        if let Some(reason) = self.sample_reason(Instant::now(), changed) {
            let reading = read(Path::new("/sys/class/power_supply"), name);
            event_log::log(format_args!(
                "battery sample: reason={reason}, selected by config={name:?}, previous={:?}, current={reading:?}",
                self.reading
            ));
            self.reading = Some(reading);
        }
        self.reading.unwrap_or_default()
    }

    fn sample_reason(&mut self, now: Instant, changed: bool) -> Option<&'static str> {
        if changed {
            self.retry_at = Some(now + FOLLOW_UP_DELAY);
            Some("event")
        } else if self.retry_at.is_some_and(|deadline| now >= deadline) {
            self.retry_at = None;
            Some("event follow-up")
        } else if self.reading.is_none() {
            Some("initial")
        } else {
            None
        }
    }
}

fn read(root: &Path, name: Option<&str>) -> Reading {
    if let Some(name) = name {
        return read_device(&root.join(name), false).unwrap_or_default();
    }
    let Ok(entries) = fs::read_dir(root) else {
        return Reading::default();
    };
    let mut paths: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort_unstable();
    paths
        .iter()
        .find_map(|path| read_device(path, true).filter(|reading| reading.capacity.is_some()))
        .unwrap_or_default()
}

fn read_device(path: &Path, auto: bool) -> Option<Reading> {
    let attr = |name| fs::read_to_string(path.join(name)).ok();
    if attr("type")?.trim() != "Battery"
        || attr("present").is_some_and(|value| value.trim() == "0")
        || (auto && attr("scope").is_some_and(|value| value.trim() == "Device"))
    {
        return None;
    }
    let capacity = attr("capacity")
        .and_then(|value| value.trim().parse::<u8>().ok())
        .filter(|value| *value <= 100);
    let status = match attr("status").as_deref().map(str::trim) {
        Some("Charging") => Status::Charging,
        Some("Discharging") => Status::Discharging,
        Some("Full") => Status::Full,
        Some("Not charging") => Status::NotCharging,
        _ => Status::Unknown,
    };
    event_log::log(format_args!(
        "battery device {}: capacity={capacity:?}, status={status:?}",
        path.display()
    ));
    Some(Reading {
        capacity,
        status: Some(status),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retries_once_after_the_latest_power_event() {
        let mut battery = Battery::default();
        let start = Instant::now();
        assert_eq!(battery.sample_reason(start, false), Some("initial"));
        battery.reading = Some(Reading::default());
        assert_eq!(battery.sample_reason(start, false), None);
        assert_eq!(battery.sample_reason(start, true), Some("event"));
        let latest = start + Duration::from_millis(100);
        assert_eq!(battery.sample_reason(latest, true), Some("event"));
        assert_eq!(battery.sample_reason(start + FOLLOW_UP_DELAY, false), None);
        assert_eq!(
            battery.sample_reason(latest + FOLLOW_UP_DELAY, false),
            Some("event follow-up")
        );
        assert_eq!(
            battery.sample_reason(latest + FOLLOW_UP_DELAY * 2, false),
            None
        );
    }

    #[test]
    fn discovers_a_system_battery_and_respects_explicit_selection() -> std::io::Result<()> {
        let root = std::env::temp_dir().join(format!("drmgreet-battery-{}", std::process::id()));
        for (name, scope, capacity, status) in [
            ("BAT0", "Device", "70", "Discharging"),
            ("BAT1", "System", "0", "Charging"),
            ("BAT2", "System", "101", "Unknown"),
        ] {
            let device = root.join(name);
            fs::create_dir_all(&device)?;
            fs::write(device.join("type"), "Battery\n")?;
            fs::write(device.join("scope"), scope)?;
            fs::write(device.join("capacity"), capacity)?;
            fs::write(device.join("status"), status)?;
        }
        let automatic = read(&root, None);
        let explicit = read(&root, Some("BAT0"));
        let invalid = read(&root, Some("BAT2"));
        fs::remove_dir_all(root)?;

        assert_eq!(
            automatic,
            Reading {
                capacity: Some(0),
                status: Some(Status::Charging)
            }
        );
        assert_eq!(
            explicit,
            Reading {
                capacity: Some(70),
                status: Some(Status::Discharging)
            }
        );
        assert_eq!(
            invalid,
            Reading {
                capacity: None,
                status: Some(Status::Unknown)
            }
        );
        Ok(())
    }
}
