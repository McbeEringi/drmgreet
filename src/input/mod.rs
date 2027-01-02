pub(crate) mod keybinds;
mod keyboard;

use crate::{
    config::KeyboardSettings,
    seat::{ManagedSeat, SeatDevice},
};
use crossterm::event::{KeyEvent, KeyEventKind};
use input::{
    event::{
        device::DeviceEvent,
        keyboard::{KeyState, KeyboardEvent, KeyboardEventTrait},
        Event, EventTrait,
    },
    DeviceCapability, Libinput, LibinputInterface,
};
pub(crate) use keyboard::system_layout;
use keyboard::Keyboard;
use rustix::event::{poll, PollFd, PollFlags};
use std::{
    collections::{HashMap, VecDeque},
    fs::File,
    io,
    os::fd::{AsRawFd, BorrowedFd, OwnedFd, RawFd},
    path::Path,
    time::{Duration, Instant},
};
use xkbcommon::xkb::KeyDirection;

const REPEAT_DELAY: Duration = Duration::from_millis(400);
const REPEAT_INTERVAL: Duration = Duration::from_millis(33);

struct Devices {
    seat: Option<ManagedSeat>,
    leases: HashMap<RawFd, SeatDevice>,
}

impl LibinputInterface for Devices {
    fn open_restricted(&mut self, path: &Path, flags: i32) -> Result<OwnedFd, i32> {
        let name = path.file_name().ok_or(-libc::ENODEV)?;
        let device = udev::Device::from_syspath(&Path::new("/sys/class/input").join(name))
            .map_err(|_| -libc::ENODEV)?;
        if !["ID_INPUT_KEYBOARD", "ID_INPUT_KEY"]
            .iter()
            .any(|property| {
                device
                    .property_value(property)
                    .is_some_and(|value| value == "1")
            })
        {
            return Err(-libc::ENODEV);
        }
        let opened = if let Some(seat) = &self.seat {
            seat.open_device(path).map(|(fd, lease)| {
                self.leases.insert(fd.as_raw_fd(), lease);
                fd
            })
        } else {
            let flags = rustix::fs::OFlags::from_bits_retain(flags as u32);
            rustix::fs::open(
                path,
                flags | rustix::fs::OFlags::CLOEXEC,
                rustix::fs::Mode::empty(),
            )
            .map_err(io::Error::from)
        };
        opened.map_err(|error| {
            crate::event_log::log(format_args!("could not open {}: {error}", path.display()));
            -error.raw_os_error().unwrap_or(libc::EIO)
        })
    }

    fn close_restricted(&mut self, fd: OwnedFd) {
        self.leases.remove(&fd.as_raw_fd());
        drop(fd);
    }
}

pub(crate) enum InputEvent {
    Key(KeyEvent),
    Activity,
}

pub(crate) struct Input {
    context: Libinput,
    seat: Option<ManagedSeat>,
    tty: File,
    keyboard: Keyboard,
    pending: VecDeque<InputEvent>,
    repeat: Option<(u32, Instant)>,
}

impl Input {
    pub(crate) fn open_devices(seat: Option<ManagedSeat>) -> io::Result<Libinput> {
        let name = seat.as_ref().map(ManagedSeat::name).unwrap_or_else(|| {
            std::env::var("XDG_SEAT")
                .ok()
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "seat0".into())
        });
        let mut context = Libinput::new_with_udev(Devices {
            seat,
            leases: HashMap::new(),
        });
        context
            .udev_assign_seat(&name)
            .map_err(|()| io::Error::other(format!("could not initialize libinput on {name}")))?;
        Ok(context)
    }

    pub(crate) fn new(
        context: Libinput,
        seat: Option<ManagedSeat>,
        config: &KeyboardSettings,
        system_layout: KeyboardSettings,
    ) -> io::Result<Self> {
        let keyboard = Keyboard::open(config, system_layout)?;
        let mut input = Self {
            context,
            seat,
            tty: File::open("/dev/tty")?,
            keyboard,
            pending: VecDeque::new(),
            repeat: None,
        };
        input.dispatch()?;
        Ok(input)
    }

    pub(crate) fn set_active(&mut self, active: bool) -> io::Result<()> {
        if active {
            self.context
                .resume()
                .map_err(|()| io::Error::other("could not resume libinput"))?;
        } else {
            self.context.suspend();
            for _ in &mut self.context {}
            self.keyboard.reset();
            self.pending.clear();
            self.repeat = None;
        }
        Ok(())
    }

    fn dispatch(&mut self) -> io::Result<()> {
        self.context.dispatch()?;
        for event in &mut self.context {
            match event {
                Event::Device(DeviceEvent::Added(event)) => {
                    let device = event.device();
                    if device.has_capability(DeviceCapability::Keyboard) {
                        crate::event_log::log(format_args!(
                            "libinput keyboard added: {}",
                            device.name()
                        ));
                    }
                }
                Event::Keyboard(KeyboardEvent::Key(event)) => {
                    let code = event.key();
                    let count = event.seat_key_count();
                    match event.key_state() {
                        KeyState::Pressed if count == 1 => {
                            if let (Some(seat), Some(number)) =
                                (&self.seat, self.keyboard.vt_switch(code))
                            {
                                if let Err(error) = seat.switch_vt(number) {
                                    crate::event_log::log(format_args!(
                                        "libseat could not switch to VT {number}: {error}"
                                    ));
                                }
                                self.repeat = None;
                                self.pending.clear();
                                continue;
                            }
                            let events = self.keyboard.press(code);
                            self.keyboard.update(code, KeyDirection::Down);
                            if events.is_empty() {
                                self.pending.push_back(InputEvent::Activity);
                            } else {
                                self.repeat = self
                                    .keyboard
                                    .repeats(code)
                                    .then(|| (code, Instant::now() + REPEAT_DELAY));
                                self.pending.extend(events.into_iter().map(InputEvent::Key));
                            }
                        }
                        KeyState::Released if count == 0 => {
                            self.keyboard.update(code, KeyDirection::Up);
                            if self.repeat.is_some_and(|(held, _)| held == code) {
                                self.repeat = None;
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub(crate) fn read(&mut self, timeout: Duration) -> io::Result<Option<InputEvent>> {
        if let Some(event) = self.pending.pop_front() {
            return Ok(Some(event));
        }
        let timeout = self.repeat.map_or(timeout, |(_, due)| {
            timeout.min(due.saturating_duration_since(Instant::now()))
        });
        let millis = timeout.as_millis() as i32 + i32::from(!timeout.is_zero());
        let mut fds = [
            PollFd::new(&self.context, PollFlags::IN),
            PollFd::new(&self.tty, PollFlags::IN),
            PollFd::new(&self.tty, PollFlags::empty()),
        ];
        let count = if let Some(seat) = &self.seat {
            // The seat stays alive through poll and owns the connection fd.
            let fd = unsafe { BorrowedFd::borrow_raw(seat.fd()?) };
            fds[2] = PollFd::from_borrowed_fd(fd, PollFlags::IN);
            3
        } else {
            2
        };
        match poll(&mut fds[..count], millis) {
            Ok(_) => {}
            Err(rustix::io::Errno::INTR) => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        if count == 3 && !fds[2].revents().is_empty() {
            return Ok(None);
        }
        if fds[..count].iter().any(|fd| {
            fd.revents()
                .intersects(PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL)
        }) {
            return Err(io::Error::other("libinput or controlling VT disconnected"));
        }
        let input_ready = fds[0].revents().contains(PollFlags::IN);
        if fds[1].revents().contains(PollFlags::IN) {
            // Leave the kernel keymap enabled for VT switching, but discard its text input.
            if unsafe { libc::tcflush(self.tty.as_raw_fd(), libc::TCIFLUSH) } < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        if input_ready {
            self.dispatch()?;
        }
        let now = Instant::now();
        if self.pending.is_empty() {
            if let Some((code, due)) = self.repeat {
                if now >= due {
                    self.repeat = Some((code, now + REPEAT_INTERVAL));
                    self.pending
                        .extend(self.keyboard.press(code).into_iter().map(|mut event| {
                            event.kind = KeyEventKind::Repeat;
                            InputEvent::Key(event)
                        }));
                }
            }
        }
        Ok(self.pending.pop_front())
    }
}
