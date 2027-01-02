#[cfg(feature = "gles")]
use super::gles::Renderer;
use super::{
    canvas::{Canvas, Fonts, Target},
    capture::Capture,
    hotplug::{Monitor, Probe},
    vt::Vt,
};
use crate::Result;
use crate::{
    config::Settings,
    event_log,
    seat::{ManagedSeat, SeatDevice},
    ui::layout::{Layout, Shape},
};
#[cfg(feature = "gles")]
use drm::{buffer::PlanarBuffer, control::FbCmd2Flags};
#[cfg(not(feature = "gles"))]
use drm::{
    buffer::{Buffer, DrmFourcc},
    control::dumbbuffer::DumbBuffer,
};
use drm::{
    control::{connector, crtc, framebuffer, Device as ControlDevice, Event, Mode, PageFlipFlags},
    Device,
};
use rustix::event::{poll, PollFd, PollFlags};
use std::{
    fs::{self, File},
    io,
    os::{
        fd::{AsFd, BorrowedFd},
        unix::fs::MetadataExt,
    },
    time::{Duration, Instant},
};

struct Card {
    // The logind backend needs the fd to stay open while releasing the device.
    seat_device: Option<SeatDevice>,
    file: File,
}

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }
}

impl Device for Card {}
impl ControlDevice for Card {}

#[derive(Clone, Copy, PartialEq)]
struct Output {
    connector: connector::Handle,
    crtc: crtc::Handle,
    mode: Mode,
}

impl Output {
    fn find(card: &Card, probe: Probe) -> io::Result<Vec<Self>> {
        let resources = card.resource_handles()?;
        let mut connectors = Vec::new();
        let mut candidates = Vec::new();
        for &handle in resources.connectors() {
            let force_probe = probe == Probe::All || probe == Probe::Connector(u32::from(handle));
            let info = match card.get_connector(handle, force_probe) {
                Ok(info) => info,
                // A dynamic connector can disappear after resource enumeration.
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    event_log::log(format_args!(
                        "DRM connector {handle:?} disappeared during scan"
                    ));
                    continue;
                }
                Err(error) => return Err(error),
            };
            event_log::log(format_args!(
                "DRM connector {handle:?} {:?}-{}: {:?}, {} modes, force_probe={force_probe}",
                info.interface(),
                info.interface_id(),
                info.state(),
                info.modes().len()
            ));
            if info.state() != connector::State::Connected || info.modes().is_empty() {
                continue;
            }
            let current = info
                .current_encoder()
                .and_then(|handle| card.get_encoder(handle).ok())
                .and_then(|encoder| encoder.crtc());
            let mut possible: Vec<_> = current.into_iter().collect();
            for encoder in info
                .encoders()
                .iter()
                .filter_map(|&id| card.get_encoder(id).ok())
            {
                for crtc in resources.filter_crtcs(encoder.possible_crtcs()) {
                    if !possible.contains(&crtc) {
                        possible.push(crtc);
                    }
                }
            }
            candidates.push(
                possible
                    .into_iter()
                    .filter_map(|crtc| resources.crtcs().iter().position(|&id| id == crtc))
                    .collect(),
            );
            connectors.push((info, current));
        }

        let mut owners = vec![None; resources.crtcs().len()];
        for index in 0..connectors.len() {
            let mut visited = vec![false; owners.len()];
            assign_crtc(index, &candidates, &mut owners, &mut visited);
        }
        // Use connector order even when a CRTC had to be reassigned.
        let mut assigned = vec![None; connectors.len()];
        for (crtc, owner) in resources.crtcs().iter().copied().zip(owners) {
            if let Some(index) = owner {
                assigned[index] = Some(crtc);
            }
        }
        Ok(connectors
            .into_iter()
            .zip(assigned)
            .filter_map(|((connector, current), crtc)| {
                let crtc = crtc?;
                let mode = current
                    .and_then(|crtc| card.get_crtc(crtc).ok()?.mode())
                    .filter(|mode| connector.modes().contains(mode))
                    .unwrap_or(connector.modes()[0]);
                Some(Self {
                    connector: connector.handle(),
                    crtc,
                    mode,
                })
            })
            .collect())
    }
}

// Find an augmenting path when two connectors need the same CRTC.
fn assign_crtc(
    connector: usize,
    candidates: &[Vec<usize>],
    owners: &mut [Option<usize>],
    visited: &mut [bool],
) -> bool {
    for &crtc in &candidates[connector] {
        if !visited[crtc] && owners[crtc].is_none() {
            owners[crtc] = Some(connector);
            return true;
        }
    }
    for &crtc in &candidates[connector] {
        if !std::mem::replace(&mut visited[crtc], true)
            && owners[crtc].is_some_and(|other| assign_crtc(other, candidates, owners, visited))
        {
            owners[crtc] = Some(connector);
            return true;
        }
    }
    false
}

fn open_card(seat: Option<&ManagedSeat>) -> Result<(Card, Vec<Output>)> {
    let mut candidates: Vec<_> = fs::read_dir("/dev/dri")
        .map_err(|error| io::Error::new(error.kind(), format!("cannot list /dev/dri: {error}")))?
        .filter_map(|entry| entry.ok())
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .and_then(|name| name.strip_prefix("card"))
                .is_some_and(|number| number.parse::<u32>().is_ok())
        })
        .map(|entry| entry.path())
        .collect();
    candidates.sort();
    let mut errors = Vec::new();
    for path in candidates {
        let opened = (|| {
            let card = if let Some(seat) = seat {
                let (fd, lease) = seat.open_device(&path)?;
                Card {
                    file: File::from(fd),
                    seat_device: Some(lease),
                }
            } else {
                let card = Card {
                    file: File::options().read(true).write(true).open(&path)?,
                    seat_device: None,
                };
                card.acquire_master_lock()?;
                card
            };
            let outputs = Output::find(&card, Probe::All)?;
            if outputs.is_empty() {
                return Err(io::Error::other(
                    "no connected DRM output with a usable display mode",
                ));
            }
            Ok((card, outputs))
        })();
        match opened {
            Ok(opened) => return Ok(opened),
            Err(error) => errors.push(format!("{}: {error}", path.display())),
        }
    }
    if errors.is_empty() {
        return Err("no DRM card devices found".into());
    }
    Err(format!("could not open a DRM output: {}", errors.join("; ")).into())
}

#[cfg(not(feature = "gles"))]
struct Frame {
    buffer: DumbBuffer,
    framebuffer: framebuffer::Handle,
}

#[cfg(not(feature = "gles"))]
impl Frame {
    fn new(card: &Card, size: (u16, u16)) -> io::Result<Self> {
        let buffer =
            card.create_dumb_buffer((size.0.into(), size.1.into()), DrmFourcc::Xrgb8888, 32)?;
        let framebuffer = match card.add_framebuffer(&buffer, 24, 32) {
            Ok(framebuffer) => framebuffer,
            Err(error) => {
                let _ = card.destroy_dumb_buffer(buffer);
                return Err(error);
            }
        };
        Ok(Self {
            buffer,
            framebuffer,
        })
    }

    fn destroy(&self, card: &Card) {
        let _ = card.destroy_framebuffer(self.framebuffer);
        let _ = card.destroy_dumb_buffer(self.buffer);
    }
}

#[cfg(feature = "gles")]
struct Scanout {
    // Keep the GBM buffer locked until KMS retires the framebuffer.
    _buffer: gbm::BufferObject<()>,
    id: framebuffer::Handle,
}

struct OutputState {
    output: Output,
    page_flips: bool,
    #[cfg(not(feature = "gles"))]
    frames: [Frame; 2],
    #[cfg(not(feature = "gles"))]
    front: usize,
    #[cfg(feature = "gles")]
    front: Option<Scanout>,
    #[cfg(feature = "gles")]
    pending: Option<Scanout>,
}

impl OutputState {
    fn open(_card: &Card, output: Output) -> io::Result<Self> {
        #[cfg(not(feature = "gles"))]
        let frames = {
            let first = Frame::new(_card, output.mode.size())?;
            let second = match Frame::new(_card, output.mode.size()) {
                Ok(frame) => frame,
                Err(error) => {
                    first.destroy(_card);
                    return Err(error);
                }
            };
            [first, second]
        };
        Ok(Self {
            output,
            page_flips: true,
            #[cfg(not(feature = "gles"))]
            frames,
            #[cfg(not(feature = "gles"))]
            front: 1,
            #[cfg(feature = "gles")]
            front: None,
            #[cfg(feature = "gles")]
            pending: None,
        })
    }

    fn destroy(self, card: &Card) {
        #[cfg(feature = "gles")]
        for frame in [self.pending, self.front].into_iter().flatten() {
            let _ = card.destroy_framebuffer(frame.id);
        }
        #[cfg(not(feature = "gles"))]
        for frame in self.frames {
            frame.destroy(card);
        }
    }
}

pub(crate) struct Display {
    card: Card,
    outputs: Vec<OutputState>,
    #[cfg(feature = "gles")]
    renderer: Option<Renderer>,
    fonts: Fonts,
    active: bool,
    hotplug: Monitor,
    card_device: libc::dev_t,
    needs_modeset: bool,
    pub(crate) idle_image_opacity: f32,
    // Restore the VT after releasing the DRM device.
    vt: Vt,
}

impl Display {
    pub(crate) fn open(settings: &Settings, vt: Vt) -> Result<Self> {
        let hotplug = Monitor::open()?;
        let (card, outputs) = open_card(vt.seat())?;
        let card_device = card.file.metadata()?.rdev();
        event_log::log(format_args!(
            "selected DRM card {}:{}",
            libc::major(card_device),
            libc::minor(card_device)
        ));
        let fonts = Fonts::load(&settings.font)?;
        let mut display = Self {
            card,
            outputs: Vec::new(),
            #[cfg(feature = "gles")]
            renderer: None,
            fonts,
            active: true,
            hotplug,
            card_device,
            needs_modeset: false,
            idle_image_opacity: 1.0,
            vt,
        };
        display.configure(outputs)?;
        Ok(display)
    }

    fn configure(&mut self, outputs: Vec<Output>) -> io::Result<()> {
        if self
            .outputs
            .iter()
            .map(|state| state.output)
            .eq(outputs.iter().copied())
        {
            return Ok(());
        }
        // Disable retired scanouts before removing their framebuffers. RMFB
        // alone may leave the CRTC and its DisplayPort link active.
        for state in &self.outputs {
            let old = state.output;
            if outputs
                .iter()
                .any(|output| output.crtc == old.crtc && output.connector == old.connector)
            {
                continue;
            }
            event_log::log(format_args!(
                "DRM disabling CRTC {:?} for removed connector {:?}",
                old.crtc, old.connector
            ));
            if let Err(error) = self.card.set_crtc(old.crtc, None, (0, 0), &[], None) {
                event_log::log(format_args!(
                    "DRM disabling CRTC {:?} failed: {error}",
                    old.crtc
                ));
                return Err(error);
            }
            event_log::log(format_args!(
                "DRM disabled CRTC {:?}: SETCRTC succeeded",
                old.crtc
            ));
            if event_log::enabled() {
                match self.card.get_crtc(old.crtc) {
                    Ok(info) => event_log::log(format_args!(
                        "DRM CRTC {:?} after disable: mode_valid={}",
                        old.crtc,
                        info.mode().is_some()
                    )),
                    Err(error) => event_log::log(format_args!(
                        "DRM CRTC {:?} readback failed: {error}",
                        old.crtc
                    )),
                }
            }
        }
        self.clear_outputs();
        #[cfg(feature = "gles")]
        if !outputs.is_empty() {
            let sizes: Vec<_> = outputs.iter().map(|output| output.mode.size()).collect();
            self.renderer = Some(Renderer::open(self.card.file.try_clone()?, &sizes).map_err(
                |error| {
                    io::Error::other(format!("could not start GLES on the DRM device: {error}"))
                },
            )?);
        }
        for output in outputs {
            self.outputs.push(OutputState::open(&self.card, output)?);
        }
        self.needs_modeset = !self.outputs.is_empty();
        Ok(())
    }

    fn clear_outputs(&mut self) {
        for output in self.outputs.drain(..) {
            output.destroy(&self.card);
        }
        #[cfg(feature = "gles")]
        {
            self.renderer = None;
        }
    }

    pub(crate) fn update(
        &mut self,
        mut set_input_active: impl FnMut(bool) -> io::Result<()>,
    ) -> io::Result<bool> {
        let mut acquired = false;
        while let Some(event) = self.vt.next_event()? {
            match event {
                libseat::SeatEvent::Disable if self.active => {
                    set_input_active(false)?;
                    if self.card.seat_device.is_none() {
                        self.card.release_master_lock()?;
                    }
                    self.active = false;
                    self.vt.acknowledge_release()?;
                    acquired = false;
                }
                libseat::SeatEvent::Enable if !self.active => {
                    self.vt.acknowledge_acquire()?;
                    if self.card.seat_device.is_none() {
                        self.card.acquire_master_lock()?;
                    }
                    set_input_active(true)?;
                    self.active = true;
                    self.needs_modeset = !self.outputs.is_empty();
                    acquired = true;
                }
                _ => {}
            }
        }
        let changes = self.hotplug.changes(self.card_device)?;
        let probe = if acquired {
            Some(Probe::All)
        } else {
            changes.outputs
        };
        if let Some(probe) = probe {
            event_log::log(format_args!(
                "DRM rescan decision: probe={probe:?}, VT acquired={acquired}, VT active={}",
                self.active
            ));
            if !self.active {
                return Ok(false);
            }
            self.configure(Output::find(&self.card, probe)?)?;
            event_log::log(format_args!(
                "DRM rescan complete: {} outputs, modeset={}",
                self.outputs.len(),
                self.needs_modeset
            ));
        }
        Ok(self.active)
    }

    pub(crate) fn turn_off_outputs(&mut self) -> io::Result<()> {
        self.needs_modeset = !self.outputs.is_empty();
        for state in &self.outputs {
            self.card
                .set_crtc(state.output.crtc, None, (0, 0), &[], None)?;
        }
        Ok(())
    }

    pub(crate) fn has_outputs(&self) -> bool {
        !self.outputs.is_empty()
    }

    pub(crate) fn needs_modeset(&self) -> bool {
        self.needs_modeset
    }

    pub(crate) fn shader_animated(&self) -> bool {
        #[cfg(feature = "gles")]
        {
            self.renderer
                .as_ref()
                .is_some_and(Renderer::shader_animated)
        }
        #[cfg(not(feature = "gles"))]
        {
            false
        }
    }

    pub(crate) fn uses_battery(&self) -> bool {
        #[cfg(feature = "gles")]
        {
            self.renderer
                .as_ref()
                .is_some_and(|renderer| renderer.painter.uses_battery())
        }
        #[cfg(not(feature = "gles"))]
        {
            false
        }
    }

    pub(crate) fn update_battery(&mut self, _reading: crate::battery::Reading) -> bool {
        #[cfg(feature = "gles")]
        {
            self.renderer
                .as_mut()
                .is_some_and(|renderer| renderer.painter.update_battery(_reading))
        }
        #[cfg(not(feature = "gles"))]
        {
            false
        }
    }

    pub(crate) fn poll_background(&mut self, _fade_duration: std::time::Duration) -> bool {
        #[cfg(feature = "gles")]
        {
            self.renderer
                .as_mut()
                .is_some_and(|renderer| renderer.painter.poll_background(_fade_duration))
        }
        #[cfg(not(feature = "gles"))]
        {
            false
        }
    }

    pub(crate) fn draw<'ui>(
        &mut self,
        focus: f32,
        _redraw_ui: bool,
        _time: f32,
        capture: bool,
        mut layout: impl FnMut((u16, u16), &mut Fonts) -> Layout<'ui>,
        mut paint: impl FnMut(&mut Canvas, &Layout<'ui>, Shape),
    ) -> io::Result<Option<Capture>> {
        let mut flips = Vec::new();
        let mut captured = None;
        if self.needs_modeset {
            event_log::log(format_args!(
                "applying DRM modeset for {} outputs",
                self.outputs.len()
            ));
        }
        for (index, state) in self.outputs.iter_mut().enumerate() {
            let (width, height) = state.output.mode.size();
            let layout = layout((width, height), &mut self.fonts);
            let focus_shape = layout.focus(focus);
            #[cfg(not(feature = "gles"))]
            let framebuffer = {
                let frame = &mut state.frames[1 - state.front];
                let pitch = frame.buffer.pitch() as usize;
                let mut mapping = self.card.map_dumb_buffer(&mut frame.buffer)?;
                mapping.as_mut().fill(0);
                paint(
                    &mut Canvas {
                        target: Target::Pixels {
                            pixels: mapping.as_mut(),
                            pitch,
                        },
                        width,
                        height,
                        fonts: &mut self.fonts,
                    },
                    &layout,
                    focus_shape,
                );
                if capture && index == 0 {
                    captured = Some(Capture::from_xrgb(width, height, pitch, mapping.as_mut()));
                }
                frame.framebuffer
            };
            #[cfg(feature = "gles")]
            let framebuffer = {
                let renderer = self
                    .renderer
                    .as_mut()
                    .expect("configured outputs have a renderer");
                renderer.select_output(index)?;
                if _redraw_ui {
                    renderer.painter.begin(index);
                    paint(
                        &mut Canvas {
                            target: Target::Gles(&mut renderer.painter),
                            width,
                            height,
                            fonts: &mut self.fonts,
                        },
                        &layout,
                        focus_shape,
                    );
                }
                let (buffer, image) = renderer.swap(
                    focus_shape.rect,
                    focus_shape.radius,
                    _time,
                    self.idle_image_opacity,
                    (capture && index == 0).then_some((width, height)),
                )?;
                if image.is_some() {
                    captured = image;
                }
                let frame = register_scanout(&self.card, buffer)?;
                let id = frame.id;
                state.pending = Some(frame);
                id
            };
            if present(&self.card, state, self.needs_modeset, framebuffer)? {
                flips.push(state.output.crtc);
            }
        }
        self.wait_for_flips(&mut flips)?;
        for state in &mut self.outputs {
            #[cfg(not(feature = "gles"))]
            {
                state.front = 1 - state.front;
            }
            #[cfg(feature = "gles")]
            if let Some(previous) = std::mem::replace(&mut state.front, state.pending.take()) {
                let _ = self.card.destroy_framebuffer(previous.id);
            }
        }
        self.needs_modeset = false;
        Ok(captured)
    }

    fn wait_for_flips(&self, pending: &mut Vec<crtc::Handle>) -> io::Result<()> {
        let deadline = Instant::now() + Duration::from_millis(500);
        let mut event_fd = [PollFd::new(&self.card, PollFlags::IN)];
        while !pending.is_empty() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "DRM page flip did not complete",
                ));
            }
            let timeout = remaining.as_millis().max(1) as i32;
            match poll(&mut event_fd, timeout) {
                Ok(0) | Err(rustix::io::Errno::INTR) => continue,
                Ok(_) => {}
                Err(error) => return Err(error.into()),
            }
            if event_fd[0]
                .revents()
                .intersects(PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL)
            {
                return Err(io::Error::other(
                    "DRM device disconnected during a page flip",
                ));
            }
            if event_fd[0].revents().contains(PollFlags::IN) {
                for event in self.card.receive_events()? {
                    if let Event::PageFlip(flip) = event {
                        pending.retain(|&crtc| crtc != flip.crtc);
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(feature = "gles")]
fn register_scanout(card: &Card, buffer: gbm::BufferObject<()>) -> io::Result<Scanout> {
    let modifier = PlanarBuffer::modifier(&buffer);
    let flags = if modifier.is_some_and(|modifier| modifier != gbm::Modifier::Invalid) {
        FbCmd2Flags::MODIFIERS
    } else {
        FbCmd2Flags::empty()
    };
    let id = card
        .add_planar_framebuffer(&buffer, flags)
        .or_else(|error| {
            // Some drivers, including 2D virtio-gpu, accept linear buffers
            // but reject the explicit modifier flag.
            if modifier == Some(gbm::Modifier::Linear)
                && buffer.plane_count().ok() == Some(1)
                && buffer.offset(0).ok() == Some(0)
                && error.raw_os_error() == Some(libc::EINVAL)
            {
                card.add_framebuffer(&buffer, 24, 32)
            } else {
                Err(error)
            }
        })
        .map_err(|error| {
            io::Error::new(error.kind(), format!("register GBM framebuffer: {error}"))
        })?;
    Ok(Scanout {
        _buffer: buffer,
        id,
    })
}

fn present(
    card: &Card,
    state: &mut OutputState,
    needs_modeset: bool,
    framebuffer: framebuffer::Handle,
) -> io::Result<bool> {
    let output = &state.output;
    if !needs_modeset && state.page_flips {
        match card.page_flip(output.crtc, framebuffer, PageFlipFlags::EVENT, None) {
            Ok(()) => return Ok(true),
            Err(error)
                if matches!(
                    error.raw_os_error(),
                    Some(libc::EINVAL | libc::ENOSYS | libc::EOPNOTSUPP)
                ) =>
            {
                state.page_flips = false;
            }
            Err(error) => return Err(error),
        }
    }
    card.set_crtc(
        output.crtc,
        Some(framebuffer),
        (0, 0),
        &[output.connector],
        Some(output.mode),
    )?;
    Ok(false)
}

impl Drop for Display {
    fn drop(&mut self) {
        self.clear_outputs();
        if self.active && self.card.seat_device.is_none() {
            let _ = self.card.release_master_lock();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::assign_crtc;

    #[test]
    fn reassigns_a_crtc_to_make_room_for_another_connector() {
        let candidates = vec![vec![0, 1], vec![0], vec![0]];
        let mut owners = vec![None; 2];
        assert!(assign_crtc(0, &candidates, &mut owners, &mut [false; 2]));
        assert!(assign_crtc(1, &candidates, &mut owners, &mut [false; 2]));
        assert!(!assign_crtc(2, &candidates, &mut owners, &mut [false; 2]));
        assert_eq!(owners, [Some(1), Some(0)]);
    }
}
