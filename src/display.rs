use crate::{
    text::{Canvas, Fonts},
    vt::Vt,
    Result,
};
use drm::{
    buffer::{Buffer, DrmFourcc},
    control::{
        connector, crtc, dumbbuffer::DumbBuffer, framebuffer, Device as ControlDevice, Mode,
    },
    Device,
};
use std::{
    env,
    fs::{self, File},
    io,
    os::fd::{AsFd, BorrowedFd},
    path::PathBuf,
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

pub(crate) struct Display {
    card: Card,
    output: Output,
    buffer: DumbBuffer,
    framebuffer: framebuffer::Handle,
    fonts: Fonts,
    active: bool,
    needs_modeset: bool,
    // Restore the VT after releasing the DRM device.
    vt: Vt,
}

impl Display {
    pub(crate) fn open() -> Result<Self> {
        let fonts = Fonts::load()?;
        let vt = Vt::open().map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("DRM needs a controlling Linux text VT: {error}"),
            )
        })?;
        let (card, output) = open_card()?;
        let (width, height) = output.mode.size();
        let buffer =
            card.create_dumb_buffer((width.into(), height.into()), DrmFourcc::Xrgb8888, 32)?;
        let framebuffer = card.add_framebuffer(&buffer, 24, 32)?;
        Ok(Self {
            card,
            output,
            buffer,
            framebuffer,
            fonts,
            active: true,
            needs_modeset: true,
            vt,
        })
    }

    pub(crate) fn update_vt(&mut self) -> io::Result<bool> {
        if self.vt.release_requested() && self.active {
            self.card.release_master_lock()?;
            self.active = false;
            self.vt.acknowledge_release()?;
        }
        if self.vt.acquire_requested() {
            self.vt.acknowledge_acquire()?;
            self.card.acquire_master_lock()?;
            self.active = true;
            self.needs_modeset = true;
        }
        Ok(self.active)
    }

    pub(crate) fn needs_modeset(&self) -> bool {
        self.needs_modeset
    }

    pub(crate) fn draw(&mut self, paint: impl FnOnce(&mut Canvas)) -> io::Result<()> {
        let (width, height) = self.output.mode.size();
        let pitch = self.buffer.pitch() as usize;
        let mut mapping = self.card.map_dumb_buffer(&mut self.buffer)?;
        mapping.as_mut().fill(0);
        paint(&mut Canvas {
            pixels: mapping.as_mut(),
            pitch,
            width,
            height,
            fonts: &mut self.fonts,
        });
        if self.needs_modeset {
            self.card.set_crtc(
                self.output.crtc,
                Some(self.framebuffer),
                (0, 0),
                &[self.output.connector],
                Some(self.output.mode),
            )?;
            self.needs_modeset = false;
        }
        Ok(())
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        let _ = self.card.destroy_framebuffer(self.framebuffer);
        let _ = self.card.destroy_dumb_buffer(self.buffer);
        if self.active {
            let _ = self.card.release_master_lock();
        }
    }
}
