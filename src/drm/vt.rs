use std::{
    fs::File,
    io,
    os::fd::AsRawFd,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

const KDSETMODE: libc::c_ulong = 0x4b3a;
const KDGETMODE: libc::c_ulong = 0x4b3b;
const KD_GRAPHICS: libc::c_int = 1;
const VT_GETMODE: libc::c_ulong = 0x5601;
const VT_SETMODE: libc::c_ulong = 0x5602;
const VT_GETSTATE: libc::c_ulong = 0x5603;
const VT_RELDISP: libc::c_ulong = 0x5605;
const VT_PROCESS: u8 = 1;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Mode {
    mode: u8,
    wait: u8,
    release: i16,
    acquire: i16,
    unused: i16,
}

#[repr(C)]
#[derive(Default)]
struct Status {
    active: u16,
    signal: u16,
    state: u16,
}

pub(crate) struct Vt {
    terminal: File,
    original: Mode,
    display_mode: libc::c_int,
    raw_enabled: bool,
    release: Arc<AtomicBool>,
    acquire: Arc<AtomicBool>,
}

fn ioctl_result(code: libc::c_int) -> io::Result<()> {
    if code == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

impl Vt {
    pub(crate) fn open() -> io::Result<Self> {
        let terminal = File::options().read(true).write(true).open("/dev/tty")?;
        let fd = terminal.as_raw_fd();
        let mut device: libc::c_uint = 0;
        let mut status = Status::default();
        let mut original = Mode::default();
        let mut display_mode: libc::c_int = 0;
        // The kernel writes these structures synchronously into the supplied storage.
        unsafe {
            ioctl_result(libc::ioctl(fd, libc::TIOCGDEV, &mut device))?;
            ioctl_result(libc::ioctl(fd, VT_GETSTATE, &mut status))?;
            ioctl_result(libc::ioctl(fd, VT_GETMODE, &mut original))?;
            ioctl_result(libc::ioctl(fd, KDGETMODE, &mut display_mode))?;
        }
        if libc::major(device.into()) != 4 || libc::minor(device.into()) != u32::from(status.active)
        {
            return Err(io::Error::other(
                "the controlling VT is not the active Linux console",
            ));
        }
        if original.mode != 0 || display_mode != 0 {
            return Err(io::Error::other(
                "the Linux VT is already under graphics or process control",
            ));
        }
        let release = Arc::new(AtomicBool::new(false));
        let acquire = Arc::new(AtomicBool::new(false));
        signal_hook::flag::register(libc::SIGUSR1, release.clone())?;
        signal_hook::flag::register(libc::SIGUSR2, acquire.clone())?;
        let mut vt = Self {
            terminal,
            original,
            display_mode,
            raw_enabled: false,
            release,
            acquire,
        };
        let mode = Mode {
            mode: VT_PROCESS,
            release: libc::SIGUSR1 as i16,
            acquire: libc::SIGUSR2 as i16,
            ..Mode::default()
        };
        // VT_SETMODE reads a struct vt_mode; KDSETMODE takes an integer value.
        unsafe {
            ioctl_result(libc::ioctl(fd, VT_SETMODE, &mode))?;
            ioctl_result(libc::ioctl(fd, KDSETMODE, KD_GRAPHICS))?;
        }
        crossterm::terminal::enable_raw_mode()?;
        vt.raw_enabled = true;
        Ok(vt)
    }

    pub(crate) fn release_requested(&self) -> bool {
        self.release.swap(false, Ordering::Relaxed)
    }

    pub(crate) fn acquire_requested(&self) -> bool {
        self.acquire.swap(false, Ordering::Relaxed)
    }

    pub(crate) fn acknowledge_release(&self) -> io::Result<()> {
        self.acknowledge(1)
    }

    pub(crate) fn acknowledge_acquire(&self) -> io::Result<()> {
        self.acknowledge(2)
    }

    fn acknowledge(&self, operation: libc::c_int) -> io::Result<()> {
        // VT_RELDISP takes an integer operation, not a pointer.
        ioctl_result(unsafe { libc::ioctl(self.terminal.as_raw_fd(), VT_RELDISP, operation) })
    }
}

impl Drop for Vt {
    fn drop(&mut self) {
        let fd = self.terminal.as_raw_fd();
        if self.raw_enabled {
            // The kernel still feeds the tty while libinput handles keyboard events.
            unsafe { libc::tcflush(fd, libc::TCIFLUSH) };
            let _ = crossterm::terminal::disable_raw_mode();
        }
        // Both saved values came from this VT and live through the calls.
        unsafe {
            libc::ioctl(fd, KDSETMODE, self.display_mode);
            // A release signal can arrive just before normal process exit.
            libc::ioctl(fd, VT_RELDISP, 1 as libc::c_int);
            libc::ioctl(fd, VT_SETMODE, &self.original);
        }
    }
}
