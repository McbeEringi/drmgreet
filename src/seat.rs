use libseat::{Device, Seat, SeatEvent};
use std::{
    cell::RefCell,
    collections::VecDeque,
    io,
    os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd, RawFd},
    path::Path,
    rc::Rc,
};

#[derive(Clone)]
pub(crate) struct Seatd {
    seat: Rc<RefCell<Seat>>,
    events: Rc<RefCell<VecDeque<SeatEvent>>>,
}

pub(crate) struct SeatDevice {
    seat: Seatd,
    device: Option<Device>,
}

impl Seatd {
    pub(crate) fn open() -> io::Result<Self> {
        let events = Rc::new(RefCell::new(VecDeque::new()));
        let listener = Rc::clone(&events);
        let seat = Seat::open(move |_, event| listener.borrow_mut().push_back(event))
            .map_err(|error| io::Error::other(format!("could not open seatd seat: {error}")))?;
        let result = Self {
            seat: Rc::new(RefCell::new(seat)),
            events,
        };
        result.seat.borrow_mut().dispatch(0)?;
        match result.events.borrow_mut().pop_front() {
            Some(SeatEvent::Enable) => {}
            _ => return Err(io::Error::other("seatd did not enable the active VT")),
        }
        Ok(result)
    }

    pub(crate) fn name(&self) -> String {
        self.seat.borrow_mut().name().to_owned()
    }

    pub(crate) fn fd(&self) -> io::Result<RawFd> {
        Ok(self.seat.borrow_mut().get_fd()?.as_raw_fd())
    }

    pub(crate) fn next_event(&self) -> io::Result<Option<SeatEvent>> {
        self.seat.borrow_mut().dispatch(0)?;
        Ok(self.events.borrow_mut().pop_front())
    }

    pub(crate) fn open_device(&self, path: &Path) -> io::Result<(OwnedFd, SeatDevice)> {
        let device = self.seat.borrow_mut().open_device(&path)?;
        // libseat owns the device registration. The caller owns the returned fd.
        let fd = unsafe { OwnedFd::from_raw_fd(device.as_fd().as_raw_fd()) };
        let lease = SeatDevice {
            seat: self.clone(),
            device: Some(device),
        };
        Ok((fd, lease))
    }

    pub(crate) fn disable(&self) -> io::Result<()> {
        Ok(self.seat.borrow_mut().disable()?)
    }

    pub(crate) fn switch_vt(&self, number: u32) -> io::Result<()> {
        Ok(self.seat.borrow_mut().switch_session(number as i32)?)
    }
}

impl Drop for SeatDevice {
    fn drop(&mut self) {
        if let Some(device) = self.device.take() {
            if let Err(error) = self.seat.seat.borrow_mut().close_device(device) {
                crate::event_log::log(format_args!("seatd could not close device: {error}"));
            }
        }
    }
}
