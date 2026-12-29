#[cfg(feature = "gles")]
use crate::gles::Renderer;
use crate::{
    text::{Canvas, Fonts, Target},
    vt::Vt,
    Result,
};
#[cfg(feature = "gles")]
use drm::{buffer::PlanarBuffer, control::FbCmd2Flags};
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
    env,
    fs::{self, File},
    io,
    os::fd::{AsFd, BorrowedFd},
    path::PathBuf,
    time::{Duration, Instant},
};

struct Card(File);

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl Device for Card {}
impl ControlDevice for Card {}

struct Output {
    connector: connector::Handle,
    crtc: crtc::Handle,
    mode: Mode,
}

impl Output {
    fn find(card: &Card) -> io::Result<Self> {
        let resources = card.resource_handles()?;
        for &handle in resources.connectors() {
            let info = card.get_connector(handle, false)?;
            if info.state() != connector::State::Connected {
                continue;
            }
            let Some(&mode) = info.modes().first() else {
                continue;
            };
            let current = info
                .current_encoder()
                .and_then(|handle| card.get_encoder(handle).ok())
                .and_then(|encoder| encoder.crtc());
            let crtc = current.or_else(|| {
                info.encoders()
                    .iter()
                    .filter_map(|&id| card.get_encoder(id).ok())
                    .find_map(|encoder| {
                        resources
                            .filter_crtcs(encoder.possible_crtcs())
                            .first()
                            .copied()
                    })
            });
            if let Some(crtc) = crtc {
                let mode = card
                    .get_crtc(crtc)
                    .ok()
                    .and_then(|info| info.mode())
                    .filter(|current| info.modes().contains(current))
                    .unwrap_or(mode);
                return Ok(Self {
                    connector: handle,
                    crtc,
                    mode,
                });
            }
        }
        Err(io::Error::other(
            "no connected DRM output with a usable display mode",
        ))
    }
}

fn open_card() -> Result<(Card, Output)> {
    let candidates = if let Some(path) = env::var_os("GREETER_DRM_DEVICE") {
        vec![PathBuf::from(path)]
    } else {
        let mut devices: Vec<_> = fs::read_dir("/dev/dri")
            .map_err(|error| {
                io::Error::new(error.kind(), format!("cannot list /dev/dri: {error}"))
            })?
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
        devices.sort();
        devices
    };
    let mut errors = Vec::new();
    for path in candidates {
        let opened = (|| {
            let card = Card(File::options().read(true).write(true).open(&path)?);
            card.acquire_master_lock()?;
            let output = Output::find(&card)?;
            Ok::<_, io::Error>((card, output))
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

struct Frame {
    buffer: DumbBuffer,
    framebuffer: framebuffer::Handle,
}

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

enum Backend {
    Cpu {
        frames: [Frame; 2],
        front: Option<usize>,
    },
    #[cfg(feature = "gles")]
    Gles {
        front: Option<Scanout>,
        renderer: Box<Renderer>,
    },
}

struct Kms {
    card: Card,
    output: Output,
    page_flips: bool,
    needs_modeset: bool,
}

pub(crate) struct Display {
    kms: Kms,
    backend: Backend,
    fonts: Fonts,
    active: bool,
    // Restore the VT after releasing the DRM device.
    vt: Vt,
}

impl Display {
    pub(crate) fn open(no_gles: bool) -> Result<Self> {
        let fonts = Fonts::load()?;
        let vt = Vt::open().map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("DRM needs a controlling Linux text VT: {error}"),
            )
        })?;
        let (card, output) = open_card()?;
        let size = output.mode.size();
        #[cfg(feature = "gles")]
        let backend = if no_gles {
            Backend::cpu(&card, size)?
        } else {
            let renderer = Renderer::open(card.0.try_clone()?, size)
                .map_err(|error| format!("could not start GLES on the DRM device: {error}"))?;
            Backend::Gles {
                front: None,
                renderer: Box::new(renderer),
            }
        };
        #[cfg(not(feature = "gles"))]
        let backend = {
            let _ = no_gles;
            Backend::cpu(&card, size)?
        };
        Ok(Self {
            kms: Kms {
                card,
                output,
                page_flips: true,
                needs_modeset: true,
            },
            backend,
            fonts,
            active: true,
            vt,
        })
    }

    pub(crate) fn update_vt(&mut self) -> io::Result<bool> {
        if self.vt.release_requested() && self.active {
            self.kms.card.release_master_lock()?;
            self.active = false;
            self.vt.acknowledge_release()?;
        }
        if self.vt.acquire_requested() {
            self.vt.acknowledge_acquire()?;
            self.kms.card.acquire_master_lock()?;
            self.active = true;
            self.kms.needs_modeset = true;
        }
        Ok(self.active)
    }

    pub(crate) fn needs_modeset(&self) -> bool {
        self.kms.needs_modeset
    }

    pub(crate) fn draw(&mut self, paint: impl FnOnce(&mut Canvas)) -> io::Result<()> {
        let (width, height) = self.kms.output.mode.size();
        match &mut self.backend {
            Backend::Cpu { frames, front } => {
                let next = front.map_or(0, |front| 1 - front);
                let frame = &mut frames[next];
                let pitch = frame.buffer.pitch() as usize;
                {
                    let mut mapping = self.kms.card.map_dumb_buffer(&mut frame.buffer)?;
                    mapping.as_mut().fill(0);
                    paint(&mut Canvas {
                        target: Target::Pixels {
                            pixels: mapping.as_mut(),
                            pitch,
                        },
                        width,
                        height,
                        fonts: &mut self.fonts,
                    });
                }
                self.kms.present(frame.framebuffer)?;
                *front = Some(next);
                Ok(())
            }
            #[cfg(feature = "gles")]
            Backend::Gles { front, renderer } => {
                renderer.painter.begin();
                paint(&mut Canvas {
                    target: Target::Gles(&mut renderer.painter),
                    width,
                    height,
                    fonts: &mut self.fonts,
                });
                self.kms.present_gles(front, renderer.swap()?)
            }
        }
    }
}

impl Backend {
    fn cpu(card: &Card, size: (u16, u16)) -> io::Result<Self> {
        let first = Frame::new(card, size)?;
        let second = match Frame::new(card, size) {
            Ok(frame) => frame,
            Err(error) => {
                first.destroy(card);
                return Err(error);
            }
        };
        Ok(Self::Cpu {
            frames: [first, second],
            front: None,
        })
    }
}

impl Kms {
    #[cfg(feature = "gles")]
    fn present_gles(
        &mut self,
        front: &mut Option<Scanout>,
        buffer: gbm::BufferObject<()>,
    ) -> io::Result<()> {
        let modifier = PlanarBuffer::modifier(&buffer);
        let flags = if modifier.is_some_and(|modifier| modifier != gbm::Modifier::Invalid) {
            FbCmd2Flags::MODIFIERS
        } else {
            FbCmd2Flags::empty()
        };
        let id = self
            .card
            .add_planar_framebuffer(&buffer, flags)
            .or_else(|error| {
                // Some drivers, including 2D virtio-gpu, accept linear buffers
                // but reject the explicit modifier flag.
                if modifier == Some(gbm::Modifier::Linear)
                    && buffer.plane_count().ok() == Some(1)
                    && buffer.offset(0).ok() == Some(0)
                    && error.raw_os_error() == Some(libc::EINVAL)
                {
                    self.card.add_framebuffer(&buffer, 24, 32)
                } else {
                    Err(error)
                }
            })
            .map_err(|error| {
                io::Error::new(error.kind(), format!("register GBM framebuffer: {error}"))
            })?;
        if let Err(error) = self.present(id) {
            let _ = self.card.destroy_framebuffer(id);
            return Err(io::Error::new(
                error.kind(),
                format!("present GBM framebuffer: {error}"),
            ));
        }
        if let Some(previous) = front.replace(Scanout {
            _buffer: buffer,
            id,
        }) {
            let _ = self.card.destroy_framebuffer(previous.id);
        }
        Ok(())
    }

    fn present(&mut self, framebuffer: framebuffer::Handle) -> io::Result<()> {
        if !self.needs_modeset && self.page_flips {
            // Modifying the current scanout buffer in place is not a KMS
            // update. Submit a different framebuffer on every redraw.
            match self
                .card
                .page_flip(self.output.crtc, framebuffer, PageFlipFlags::EVENT, None)
            {
                Ok(()) => return self.wait_for_flip(),
                Err(error)
                    if matches!(
                        error.raw_os_error(),
                        Some(libc::EINVAL | libc::ENOSYS | libc::EOPNOTSUPP)
                    ) =>
                {
                    self.page_flips = false;
                }
                Err(error) => return Err(error),
            }
        }
        self.card.set_crtc(
            self.output.crtc,
            Some(framebuffer),
            (0, 0),
            &[self.output.connector],
            Some(self.output.mode),
        )?;
        self.needs_modeset = false;
        Ok(())
    }

    fn wait_for_flip(&self) -> io::Result<()> {
        let deadline = Instant::now() + Duration::from_millis(500);
        let mut event_fd = [PollFd::new(&self.card, PollFlags::IN)];
        loop {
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
            if event_fd[0].revents().contains(PollFlags::IN)
                && self
                    .card
                    .receive_events()?
                    .any(|event| matches!(event, Event::PageFlip(_)))
            {
                return Ok(());
            }
        }
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        match &mut self.backend {
            Backend::Cpu { frames, .. } => {
                for frame in frames {
                    frame.destroy(&self.kms.card);
                }
            }
            #[cfg(feature = "gles")]
            Backend::Gles { front, .. } => {
                if let Some(scanout) = front.take() {
                    let _ = self.kms.card.destroy_framebuffer(scanout.id);
                }
            }
        }
        if self.active {
            let _ = self.kms.card.release_master_lock();
        }
    }
}
