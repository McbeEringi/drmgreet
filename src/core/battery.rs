use super::event_log;
use std::{fs, path::Path};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Reading {
    pub(crate) capacity: Option<u8>,
    pub(crate) charging: Option<bool>,
}

#[derive(Default)]
pub(crate) struct Battery {
    reading: Option<Reading>,
}

impl Battery {
    pub(crate) fn update(&mut self, name: Option<&str>, changed: bool) -> Reading {
        if changed || self.reading.is_none() {
            let reading = read(Path::new("/sys/class/power_supply"), name);
            event_log::log(format_args!(
                "battery sample: event={changed}, selected by config={name:?}, previous={:?}, current={reading:?}",
                self.reading
            ));
            self.reading = Some(reading);
        }
        self.reading.unwrap_or_default()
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
    event_log::log(format_args!(
        "battery device {}: capacity={capacity:?}, charging={charging:?}",
        path.display()
    ));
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
