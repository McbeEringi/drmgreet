use drmgreet_core::event_log;
use std::{
    io,
    mem::{size_of, zeroed},
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
};

pub(crate) struct Monitor(OwnedFd);

#[derive(Default)]
pub(crate) struct Changes {
    pub(crate) outputs: Option<Probe>,
    pub(crate) power: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Probe {
    All,
    Connector(u32),
}

impl Changes {
    fn record(&mut self, message: &[u8], device: libc::dev_t) {
        if let Some(probe) = drm_hotplug(message, device) {
            self.outputs = Some(match self.outputs {
                None => probe,
                Some(queued) if queued == probe => probe,
                Some(_) => Probe::All,
            });
        }
        self.power |= is_power_change(message);
    }
}

impl Monitor {
    pub(crate) fn open() -> io::Result<Self> {
        // Subscribe to the kernel multicast group before the initial device scan.
        // SAFETY: The socket address is initialized and the owned fd is transferred once.
        unsafe {
            let fd = libc::socket(
                libc::AF_NETLINK,
                libc::SOCK_DGRAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
                libc::NETLINK_KOBJECT_UEVENT,
            );
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            let fd = OwnedFd::from_raw_fd(fd);
            let mut address: libc::sockaddr_nl = zeroed();
            address.nl_family = libc::AF_NETLINK as libc::sa_family_t;
            address.nl_groups = 1;
            if libc::bind(
                fd.as_raw_fd(),
                (&address as *const libc::sockaddr_nl).cast(),
                size_of::<libc::sockaddr_nl>() as libc::socklen_t,
            ) < 0
            {
                return Err(io::Error::last_os_error());
            }
            if event_log::enabled() {
                let mut length = size_of::<libc::sockaddr_nl>() as libc::socklen_t;
                if libc::getsockname(
                    fd.as_raw_fd(),
                    (&mut address as *mut libc::sockaddr_nl).cast(),
                    &mut length,
                ) == 0
                {
                    event_log::log(format_args!(
                        "subscribed to kernel uevents: fd={}, port={}, groups={:#x}",
                        fd.as_raw_fd(),
                        address.nl_pid,
                        address.nl_groups
                    ));
                } else {
                    event_log::log(format_args!(
                        "subscribed to kernel uevents, but getsockname failed: {}",
                        io::Error::last_os_error()
                    ));
                }
            }
            Ok(Self(fd))
        }
    }

    pub(crate) fn changes(&self, device: libc::dev_t) -> io::Result<Changes> {
        let mut changes = Changes::default();
        let mut buffer = [0; 8192];
        loop {
            // SAFETY: recvfrom receives valid writable buffers with their lengths.
            let mut sender: libc::sockaddr_nl = unsafe { zeroed() };
            let mut sender_len = size_of::<libc::sockaddr_nl>() as libc::socklen_t;
            let length = unsafe {
                libc::recvfrom(
                    self.0.as_raw_fd(),
                    buffer.as_mut_ptr().cast(),
                    buffer.len(),
                    libc::MSG_TRUNC,
                    (&mut sender as *mut libc::sockaddr_nl).cast(),
                    &mut sender_len,
                )
            };
            if length < 0 {
                let error = io::Error::last_os_error();
                match error.raw_os_error() {
                    Some(libc::EAGAIN) => return Ok(changes),
                    Some(libc::EINTR) => continue,
                    // Devices may have changed while events were lost.
                    Some(libc::ENOBUFS) => {
                        event_log::log(format_args!(
                            "kernel uevent queue overflow; refreshing DRM and battery"
                        ));
                        changes.outputs = Some(Probe::All);
                        changes.power = true;
                        continue;
                    }
                    _ => return Err(error),
                }
            }
            let length = length as usize;
            let kernel =
                sender_len as usize == size_of::<libc::sockaddr_nl>() && sender.nl_pid == 0;
            if event_log::enabled() {
                log_message(
                    &buffer[..length.min(buffer.len())],
                    sender.nl_pid,
                    sender.nl_groups,
                    kernel,
                    device,
                );
            }
            if kernel {
                if length > buffer.len() {
                    event_log::log(format_args!(
                        "truncated kernel uevent ({length} bytes); refreshing DRM and battery"
                    ));
                    changes.outputs = Some(Probe::All);
                    changes.power = true;
                } else {
                    changes.record(&buffer[..length], device);
                }
            }
        }
    }
}

fn log_message(message: &[u8], port: u32, groups: u32, kernel: bool, device: libc::dev_t) {
    let fields: Vec<_> = message.split(|byte| *byte == 0).collect();
    if kernel
        && !fields
            .iter()
            .any(|field| matches!(*field, b"SUBSYSTEM=drm" | b"SUBSYSTEM=power_supply"))
    {
        return;
    }
    let details = [
        b"SEQNUM=".as_slice(),
        b"ACTION=",
        b"SUBSYSTEM=",
        b"DEVPATH=",
        b"DEVTYPE=",
        b"DEVNAME=",
        b"SYNTH_ARG_LogindSeatEvent=",
        b"MAJOR=",
        b"MINOR=",
        b"HOTPLUG=",
        b"CONNECTOR=",
        b"PROPERTY=",
        b"POWER_SUPPLY_NAME=",
        b"POWER_SUPPLY_TYPE=",
        b"POWER_SUPPLY_ONLINE=",
        b"POWER_SUPPLY_STATUS=",
        b"POWER_SUPPLY_CAPACITY=",
    ]
    .iter()
    .filter_map(|prefix| fields.iter().find(|field| field.starts_with(prefix)))
    .map(|field| String::from_utf8_lossy(field))
    .collect::<Vec<_>>()
    .join(" ");
    event_log::log(format_args!(
        "uevent port={port} groups={groups:#x} kernel={kernel} drm={} power={}: {details}",
        kernel && drm_hotplug(message, device).is_some(),
        kernel && is_power_change(message)
    ));
}

fn is_power_change(message: &[u8]) -> bool {
    let fields = || message.split(|&byte| byte == 0);
    fields().any(|field| field == b"SUBSYSTEM=power_supply")
        && fields()
            .any(|field| matches!(field, b"ACTION=add" | b"ACTION=change" | b"ACTION=remove"))
}

fn drm_hotplug(message: &[u8], device: libc::dev_t) -> Option<Probe> {
    let (mut action, mut subsystem, mut hotplug) = (false, false, false);
    let (mut major, mut minor, mut connector) = (None, None, None);
    for field in message.split(|&byte| byte == 0) {
        match field {
            b"ACTION=change" => action = true,
            b"SUBSYSTEM=drm" => subsystem = true,
            b"HOTPLUG=1" => hotplug = true,
            _ => {
                let number = |prefix| {
                    std::str::from_utf8(field.strip_prefix(prefix)?)
                        .ok()?
                        .parse::<u32>()
                        .ok()
                };
                major = major.or_else(|| number(b"MAJOR=".as_slice()));
                minor = minor.or_else(|| number(b"MINOR=".as_slice()));
                connector = connector.or_else(|| number(b"CONNECTOR=".as_slice()));
            }
        }
    }
    if action
        && subsystem
        && hotplug
        && major == Some(libc::major(device))
        && minor == Some(libc::minor(device))
    {
        return Some(match connector {
            Some(id) if id != 0 => Probe::Connector(id),
            _ => Probe::All,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accumulates_power_and_drm_changes_in_the_same_batch() {
        let card = libc::makedev(226, 1);
        let mut changes = Changes::default();
        changes.record(
            b"ACTION=change\0SUBSYSTEM=power_supply\0POWER_SUPPLY_NAME=CMB1\0POWER_SUPPLY_STATUS=Charging\0",
            card,
        );
        assert!(changes.power);
        assert_eq!(changes.outputs, None);
        changes.record(
            b"ACTION=change\0SUBSYSTEM=drm\0HOTPLUG=1\0MAJOR=226\0MINOR=1\0",
            card,
        );
        assert_eq!(changes.outputs, Some(Probe::All));
        assert!(changes.power);
    }

    #[test]
    fn recognizes_power_supply_events() {
        for action in ["add", "change", "remove"] {
            let event = format!("ACTION={action}\0SUBSYSTEM=power_supply\0");
            assert!(is_power_change(event.as_bytes()));
        }
        assert!(!is_power_change(
            b"ACTION=change\0SUBSYSTEM=drm\0HOTPLUG=1\0"
        ));
        assert!(!is_power_change(b"ACTION=bind\0SUBSYSTEM=power_supply\0"));
    }

    #[test]
    fn accepts_only_hotplug_for_the_selected_card_and_batches_probes() {
        let card = libc::makedev(226, 1);
        let first = b"ACTION=change\0SUBSYSTEM=drm\0HOTPLUG=1\0MAJOR=226\0MINOR=1\0CONNECTOR=530\0";
        let second =
            b"ACTION=change\0SUBSYSTEM=drm\0HOTPLUG=1\0MAJOR=226\0MINOR=1\0CONNECTOR=540\0";
        assert_eq!(drm_hotplug(first, card), Some(Probe::Connector(530)));
        assert_eq!(drm_hotplug(first, libc::makedev(226, 0)), None);
        assert_eq!(
            drm_hotplug(
                b"ACTION=change\0SUBSYSTEM=drm\0MAJOR=226\0MINOR=1\0SYNTH_ARG_LogindSeatEvent=1\0",
                card
            ),
            None
        );
        let mut changes = Changes::default();
        changes.record(first, card);
        changes.record(first, card);
        assert_eq!(changes.outputs, Some(Probe::Connector(530)));
        changes.record(second, card);
        assert_eq!(changes.outputs, Some(Probe::All));
    }
}
