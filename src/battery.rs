use crate::event_log;
use crate::Result;
use futures_lite::{
    future::{block_on, race},
    StreamExt,
};
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex},
    thread,
};
use zbus::{
    message::Type,
    zvariant::{OwnedObjectPath, OwnedValue},
    Connection, MatchRule, MessageStream,
};

const SERVICE: &str = "org.freedesktop.UPower";
const ROOT: &str = "/org/freedesktop/UPower";
const DEVICE: &str = "org.freedesktop.UPower.Device";
const DISPLAY: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

#[derive(Default)]
#[cfg_attr(test, derive(Debug, PartialEq))]
pub(crate) struct BatterySettings {
    pub(crate) device: Option<String>,
    pub(crate) state: [String; 7],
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
    Unknown = 0,
    Charging = 1,
    Discharging = 2,
    Empty = 3,
    Full = 4,
    PendingCharge = 5,
    PendingDischarge = 6,
}

impl Status {
    pub(crate) fn named(name: &str) -> Option<Self> {
        Some(match name {
            "charging" => Self::Charging,
            "discharging" => Self::Discharging,
            "empty" => Self::Empty,
            "fully-charged" => Self::Full,
            "pending-charge" => Self::PendingCharge,
            "pending-discharge" => Self::PendingDischarge,
            "unknown" => Self::Unknown,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Reading {
    pub(crate) percentage: Option<u8>,
    pub(crate) state: Option<Status>,
}

pub(crate) struct Battery(Arc<Mutex<Reading>>);

impl Battery {
    pub(crate) fn start(device: Option<String>) -> std::io::Result<Self> {
        let reading = Arc::new(Mutex::new(Reading::default()));
        let shared = reading.clone();
        thread::Builder::new()
            .name("drmgreet-upower".into())
            .spawn(move || {
                if let Err(error) = block_on(watch(device.as_deref(), &shared)) {
                    eprintln!("drmgreet: UPower: {error}");
                }
                publish(&shared, Reading::default());
            })?;
        Ok(Self(reading))
    }

    pub(crate) fn reading(&self) -> Reading {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

fn publish(shared: &Mutex<Reading>, value: Reading) {
    let mut previous = shared
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if *previous != value {
        *previous = value;
        drop(previous);
        event_log::log(format_args!("UPower battery: {value:?}"));
    }
}

type Properties = HashMap<String, OwnedValue>;

async fn properties(connection: &Connection, path: &str) -> Result<Properties> {
    Ok(connection
        .call_method(Some(SERVICE), path, Some(PROPERTIES), "GetAll", &(DEVICE,))
        .await?
        .body()
        .deserialize()?)
}

fn reading(properties: &Properties) -> Reading {
    if properties
        .get("IsPresent")
        .and_then(|value| bool::try_from(value).ok())
        != Some(true)
    {
        return Reading::default();
    }
    let percentage = properties
        .get("Percentage")
        .and_then(|value| f64::try_from(value).ok())
        .filter(|value| (0.0..=100.0).contains(value))
        .map(|value| value.round() as u8);
    let state = match properties
        .get("State")
        .and_then(|value| u32::try_from(value).ok())
    {
        Some(1) => Status::Charging,
        Some(2) => Status::Discharging,
        Some(3) => Status::Empty,
        Some(4) => Status::Full,
        Some(5) => Status::PendingCharge,
        Some(6) => Status::PendingDischarge,
        _ => Status::Unknown,
    };
    Reading {
        percentage,
        state: Some(state),
    }
}

async fn select(connection: &Connection, name: Option<&str>) -> Result<Option<(String, Reading)>> {
    let Some(name) = name else {
        return Ok(Some((
            DISPLAY.into(),
            reading(&properties(connection, DISPLAY).await?),
        )));
    };
    let devices: Vec<OwnedObjectPath> = connection
        .call_method(Some(SERVICE), ROOT, Some(SERVICE), "EnumerateDevices", &())
        .await?
        .body()
        .deserialize()?;
    for path in devices {
        let Ok(values) = properties(connection, path.as_str()).await else {
            continue;
        };
        let native = values
            .get("NativePath")
            .and_then(|value| <&str>::try_from(value).ok());
        let kind = values
            .get("Type")
            .and_then(|value| u32::try_from(value).ok());
        if kind == Some(2)
            && native
                .and_then(|path| Path::new(path).file_name())
                .is_some_and(|file| file == name)
        {
            return Ok(Some((path.to_string(), reading(&values))));
        }
    }
    Ok(None)
}

async fn watch(name: Option<&str>, shared: &Mutex<Reading>) -> Result<()> {
    let connection = Connection::system().await?;
    let mut events = MessageStream::for_match_rule(
        MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(SERVICE)?
            .path_namespace(ROOT)?
            .build(),
        &connection,
        None,
    )
    .await?;
    let mut owners = MessageStream::for_match_rule(
        MatchRule::builder()
            .msg_type(Type::Signal)
            .sender("org.freedesktop.DBus")?
            .interface("org.freedesktop.DBus")?
            .member("NameOwnerChanged")?
            .arg(0, SERVICE)?
            .build(),
        &connection,
        None,
    )
    .await?;

    // Install both subscriptions before requesting the first snapshot.
    let mut selected = None;
    let mut refresh = true;
    loop {
        if refresh {
            selected = match select(&connection, name).await {
                Ok(selected) => selected,
                Err(error) => {
                    event_log::log(format_args!("UPower snapshot unavailable: {error}"));
                    None
                }
            };
            publish(
                shared,
                selected
                    .as_ref()
                    .map_or_else(Reading::default, |(_, value)| *value),
            );
        }

        let (owner, message) = race(async { (false, events.next().await) }, async {
            (true, owners.next().await)
        })
        .await;
        let Some(message) = message else {
            return Ok(());
        };
        let message = message?;
        refresh = if owner {
            let (_, _, new_owner): (String, String, String) = message.body().deserialize()?;
            if new_owner.is_empty() {
                selected = None;
                publish(shared, Reading::default());
            }
            !new_owner.is_empty()
        } else {
            let header = message.header();
            match header.member().map(|member| member.as_str()) {
                Some("DeviceAdded" | "DeviceRemoved") => name.is_some(),
                Some("PropertiesChanged") => header.path().is_some_and(|path| {
                    if name.is_none() {
                        path.as_str() == DISPLAY
                    } else {
                        selected
                            .as_ref()
                            .is_none_or(|(selected, _)| path.as_str() == selected)
                    }
                }),
                _ => false,
            }
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_percentage_and_all_upower_states() {
        let mut values = Properties::from([
            ("IsPresent".into(), true.into()),
            ("Percentage".into(), 45.6f64.into()),
        ]);
        for (state, expected) in [
            Status::Unknown,
            Status::Charging,
            Status::Discharging,
            Status::Empty,
            Status::Full,
            Status::PendingCharge,
            Status::PendingDischarge,
        ]
        .into_iter()
        .enumerate()
        {
            values.insert("State".into(), (state as u32).into());
            assert_eq!(
                reading(&values),
                Reading {
                    percentage: Some(46),
                    state: Some(expected)
                }
            );
        }
        values.insert("IsPresent".into(), false.into());
        assert_eq!(reading(&values), Reading::default());
    }
}
