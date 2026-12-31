use std::{
    io,
    mem::{size_of, zeroed},
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
};

pub(crate) struct Monitor(OwnedFd);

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
            Ok(Self(fd))
        }
    }

    pub(crate) fn changed(&self, device: libc::dev_t) -> io::Result<bool> {
        self.receive(|message| is_hotplug(message, device))
    }

    pub(crate) fn power_changed(&self) -> io::Result<bool> {
        self.receive(is_power_change)
    }

    fn receive(&self, matches: impl Fn(&[u8]) -> bool) -> io::Result<bool> {
        let mut changed = false;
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
                    Some(libc::EAGAIN) => return Ok(changed),
                    Some(libc::EINTR) => continue,
                    // Devices may have changed while events were lost.
                    Some(libc::ENOBUFS) => {
                        changed = true;
                        continue;
                    }
                    _ => return Err(error),
                }
            }
            if sender_len as usize == size_of::<libc::sockaddr_nl>() && sender.nl_pid == 0 {
                let length = length as usize;
                changed |= length > buffer.len() || matches(&buffer[..length]);
            }
        }
    }
}

fn is_power_change(message: &[u8]) -> bool {
    let fields = || message.split(|&byte| byte == 0);
    fields().any(|field| field == b"SUBSYSTEM=power_supply")
        && fields()
            .any(|field| matches!(field, b"ACTION=add" | b"ACTION=change" | b"ACTION=remove"))
}

fn is_hotplug(message: &[u8], device: libc::dev_t) -> bool {
    let (mut action, mut subsystem, mut hotplug) = (false, false, false);
    let (mut major, mut minor) = (None, None);
    for field in message.split(|&byte| byte == 0) {
        match field {
            b"ACTION=change" => action = true,
            b"SUBSYSTEM=drm" => subsystem = true,
            b"HOTPLUG=1" => hotplug = true,
            _ => {
                if let Some(value) = field.strip_prefix(b"MAJOR=") {
                    major = Some(value);
                } else if let Some(value) = field.strip_prefix(b"MINOR=") {
                    minor = Some(value);
                }
            }
        }
    }
    action
        && subsystem
        && hotplug
        && major.is_none_or(|value| value == libc::major(device).to_string().as_bytes())
        && minor.is_none_or(|value| value == libc::minor(device).to_string().as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn recognizes_drm_hotplug_changes_for_the_selected_card() {
        let card = libc::makedev(226, 1);
        assert!(is_hotplug(
            b"change@/devices/drm/card1\0ACTION=change\0SUBSYSTEM=drm\0HOTPLUG=1\0MAJOR=226\0MINOR=1\0",
            card,
        ));
        assert!(!is_hotplug(
            b"ACTION=change\0SUBSYSTEM=drm\0HOTPLUG=1\0MAJOR=226\0MINOR=0\0",
            card,
        ));
        assert!(!is_hotplug(
            b"ACTION=change\0SUBSYSTEM=drm\0HOTPLUG=0\0",
            card
        ));
        assert!(!is_hotplug(
            b"ACTION=change\0SUBSYSTEM=usb\0HOTPLUG=1\0",
            card
        ));
        assert!(!is_hotplug(b"ACTION=add\0SUBSYSTEM=drm\0HOTPLUG=1\0", card));
    }
}
