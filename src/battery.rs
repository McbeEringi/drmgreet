use crate::hotplug::Monitor;
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

const INTERVAL: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Reading {
    pub(crate) capacity: Option<u8>,
    pub(crate) charging: Option<bool>,
}

pub(crate) struct Battery {
    monitor: Option<Monitor>,
    sampled_at: Option<Instant>,
    reading: Reading,
}

impl Battery {
    pub(crate) fn new() -> Self {
        Self {
            monitor: Monitor::open().ok(),
            sampled_at: None,
            reading: Reading::default(),
        }
    }

    pub(crate) fn update(&mut self, name: Option<&str>) -> Reading {
        let now = Instant::now();
        let changed = match self.monitor.as_ref().map(Monitor::power_changed) {
            Some(Ok(changed)) => changed,
            Some(Err(_)) => {
                self.monitor = None;
                true
            }
            None => false,
        };
        if changed || self.sampled_at.is_none_or(|last| now - last >= INTERVAL) {
            self.sampled_at = Some(now);
            self.reading = read(Path::new("/sys/class/power_supply"), name);
        }
        self.reading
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
    let charging = attr("status").and_then(|value| match value.trim() {
        "Charging" => Some(true),
        "Discharging" | "Not charging" | "Full" => Some(false),
        _ => None,
    });
    Some(Reading { capacity, charging })
}

#[cfg(test)]
mod tests {
    use super::*;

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
                charging: Some(true)
            }
        );
        assert_eq!(
            explicit,
            Reading {
                capacity: Some(70),
                charging: Some(false)
            }
        );
        assert_eq!(invalid, Reading::default());
        Ok(())
    }
}
