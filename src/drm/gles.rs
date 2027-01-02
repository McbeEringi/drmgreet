use super::DEFAULT_SHADER;
use crate::{
    battery::{Reading, Status},
    Result,
};
use gbm::{AsRaw, BufferObject, BufferObjectFlags, Device, Format, Surface};
use glow::HasContext;
use image::{DynamicImage, ImageDecoder, ImageReader, Limits, RgbaImage};
use khronos_egl as egl;
use std::{
    collections::HashMap,
    ffi::c_void,
    fs::{self, File},
    io,
    ops::Range,
    path::Path,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};

const PLATFORM_GBM: egl::Enum = 0x31d7;
const SHADER_PATH: &str = "/etc/drmgreet/main.frag";
const ATLAS_SIZE: i32 = 1024;
const MAX_BACKGROUND_TEXTURE_BYTES: u64 = 64 * 1024 * 1024;

struct Egl {
    display: egl::Display,
    context: Option<egl::Context>,
    windows: Vec<egl::Surface>,
}

impl Egl {
    fn open(display: egl::Display) -> Result<Self> {
        egl::API.initialize(display)?;
        Ok(Self {
            display,
            context: None,
            windows: Vec::new(),
        })
    }

    fn config(&self, surface: egl::Int, visual: Option<Format>) -> Result<egl::Config> {
        let mut configs = Vec::with_capacity(egl::API.get_config_count(self.display)?);
        egl::API.choose_config(
            self.display,
            &[
                egl::SURFACE_TYPE,
                surface,
                egl::RENDERABLE_TYPE,
                egl::OPENGL_ES3_BIT,
                egl::RED_SIZE,
                8,
                egl::GREEN_SIZE,
                8,
                egl::BLUE_SIZE,
                8,
                egl::NONE,
            ],
            &mut configs,
        )?;
        configs
            .into_iter()
            .find(|&config| {
                visual.is_none_or(|format| {
                    egl::API
                        .get_config_attrib(self.display, config, egl::NATIVE_VISUAL_ID)
                        .is_ok_and(|id| id as u32 == format as u32)
                })
            })
            .ok_or_else(|| {
                "no EGL configuration for OpenGL ES 3 and the selected pixel format".into()
            })
    }

    fn activate(&mut self, config: egl::Config) -> Result<glow::Context> {
        egl::API.bind_api(egl::OPENGL_ES_API)?;
        let ctx = egl::API.create_context(
            self.display,
            config,
            None,
            &[egl::CONTEXT_CLIENT_VERSION, 3, egl::NONE],
        )?;
        self.context = Some(ctx);
        self.make_current(0)?;
        // The context is now current and its lifetime is tied to this Egl object.
        Ok(unsafe {
            glow::Context::from_loader_function(|name| {
                egl::API
                    .get_proc_address(name)
                    .map_or(std::ptr::null(), |address| address as *const c_void)
            })
        })
    }
    fn make_current(&self, index: usize) -> std::result::Result<(), egl::Error> {
        let window = self.windows[index];
        egl::API.make_current(self.display, Some(window), Some(window), self.context)
    }
}

impl Drop for Egl {
    fn drop(&mut self) {
        let _ = egl::API.make_current(self.display, None, None, None);
        for surface in self.windows.drain(..) {
            let _ = egl::API.destroy_surface(self.display, surface);
        }
        if let Some(context) = self.context.take() {
            let _ = egl::API.destroy_context(self.display, context);
        }
        let _ = egl::API.terminate(self.display);
    }
}

pub(crate) struct Renderer {
    pub(crate) painter: Painter,
    // EGL must release the window before GBM destroys it.
    egl: Egl,
    surfaces: Vec<Surface<()>>,
    _device: Device<File>,
    current: usize,
}

impl Renderer {
    pub(crate) fn open(file: File, sizes: &[(u16, u16)]) -> Result<Self> {
        let device = Device::new(file)?;
        let format = Format::Xrgb8888;
        let surfaces = sizes
            .iter()
            .map(|&(width, height)| {
                device.create_surface(
                    width.into(),
                    height.into(),
                    format,
                    BufferObjectFlags::SCANOUT | BufferObjectFlags::RENDERING,
                )
            })
            .collect::<io::Result<Vec<_>>>()?;
        // Native handles belong to the same GBM device and outlive EGL.
        let display = unsafe {
            egl::API.get_platform_display(
                PLATFORM_GBM,
                device.as_raw_mut().cast(),
                &[egl::ATTRIB_NONE],
            )?
        };
        let mut egl = Egl::open(display)?;
        let config = egl.config(egl::WINDOW_BIT, Some(format))?;
        for surface in &surfaces {
            let window = unsafe {
                egl::API.create_platform_window_surface(
                    display,
                    config,
                    surface.as_raw_mut().cast(),
                    &[egl::ATTRIB_NONE],
                )?
            };
            egl.windows.push(window);
        }
        let gl = egl.activate(config)?;
        let _ = egl::API.swap_interval(display, 0);
        let painter = Painter::new(
            gl,
            sizes,
            Some(Path::new(SHADER_PATH)),
            Path::new("/etc/drmgreet"),
        )?;
        Ok(Self {
            painter,
            egl,
            surfaces,
            _device: device,
            current: 0,
        })
    }

    pub(crate) fn select_output(&mut self, index: usize) -> io::Result<()> {
        if self.current != index {
            self.egl.make_current(index).map_err(io::Error::other)?;
            self.current = index;
            let _ = egl::API.swap_interval(self.egl.display, 0);
        }
        Ok(())
    }

    pub(crate) fn shader_animated(&self) -> bool {
        self.painter.time.is_some() || self.painter.image_fade_animation.is_some()
    }

    pub(crate) fn swap(
        &mut self,
        focus_rect: [f32; 4],
        focus_radius: f32,
        time: f32,
        idle_image_opacity: f32,
        capture: Option<(u16, u16)>,
    ) -> io::Result<(BufferObject<()>, Option<super::capture::Capture>)> {
        self.painter.finish(
            self.current,
            focus_rect,
            focus_radius,
            time,
            idle_image_opacity,
        );
        let captured = capture.map(|(width, height)| {
            let width_px = usize::from(width);
            let height_px = usize::from(height);
            let mut rgba = vec![0; width_px * height_px * 4];
            // The compositor has just drawn into the default framebuffer.
            unsafe {
                self.painter.gl.read_pixels(
                    0,
                    0,
                    i32::from(width),
                    i32::from(height),
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelPackData::Slice(Some(&mut rgba)),
                );
            }
            let rgb = rgba
                .chunks_exact(width_px * 4)
                .rev()
                .flat_map(|row| row.chunks_exact(4))
                .flat_map(|pixel| [pixel[0], pixel[1], pixel[2]])
                .collect();
            super::capture::Capture { width, height, rgb }
        });
        egl::API
            .swap_buffers(self.egl.display, self.egl.windows[self.current])
            .map_err(io::Error::other)?;
        // Legacy KMS cannot accept an explicit input fence, so complete GPU
        // rendering and any work queued by swap before handing it to KMS.
        unsafe { self.painter.gl.finish() };
        // There is exactly one lock following each successful EGL swap.
        let buffer =
            unsafe { self.surfaces[self.current].lock_front_buffer() }.map_err(io::Error::other)?;
        Ok((buffer, captured))
    }
}

const TEXT_VERTEX: &str = "#version 300 es
layout(location=0) in vec2 position;
layout(location=1) in vec2 uv;
layout(location=2) in float brightness;
out vec2 v_uv;
flat out float v_brightness;
void main() {
    gl_Position = vec4(position, 0., 1.);
    v_uv = uv;
    v_brightness = brightness;
}
";

const TEXT_FRAGMENT: &str = "#version 300 es
precision highp float;
uniform sampler2D atlas;
in vec2 v_uv;
flat in float v_brightness;
out vec4 mask;
void main() {
    float coverage = texture(atlas, v_uv).r * v_brightness;
    if (coverage == 0.0) discard;
    mask = vec4(coverage, 0.0, 0.0, coverage);
}
";

const COMPOSITE_VERTEX: &str = "#version 300 es
void main() {
    vec2 vertex = vec2(float((gl_VertexID & 1) * 2), float((gl_VertexID >> 1) * 2));
    gl_Position = vec4(vertex - 1.0, 0.0, 1.0);
}
";

fn compile_program(gl: &glow::Context, vertex: &str, fragment: &str) -> Result<glow::Program> {
    // SAFETY: The caller has made this OpenGL context current on the thread.
    unsafe {
        let program = gl.create_program()?;
        let result = (|| -> std::result::Result<(), String> {
            for (stage, source) in [
                (glow::VERTEX_SHADER, vertex),
                (glow::FRAGMENT_SHADER, fragment),
            ] {
                let shader = gl.create_shader(stage)?;
                gl.shader_source(shader, source);
                gl.compile_shader(shader);
                if !gl.get_shader_compile_status(shader) {
                    let log = gl.get_shader_info_log(shader);
                    gl.delete_shader(shader);
                    return Err(log);
                }
                gl.attach_shader(program, shader);
                gl.delete_shader(shader);
            }
            gl.link_program(program);
            if !gl.get_program_link_status(program) {
                return Err(gl.get_program_info_log(program));
            }
            Ok(())
        })();
        if let Err(error) = result {
            gl.delete_program(program);
            return Err(error.into());
        }
        Ok(program)
    }
}

fn active_uniform_location(
    gl: &glow::Context,
    program: glow::Program,
    name: &str,
    uniform_type: u32,
) -> Option<glow::UniformLocation> {
    // SAFETY: The program belongs to the OpenGL context current on this thread.
    unsafe {
        (0..gl.get_active_uniforms(program))
            .any(|index| {
                gl.get_active_uniform(program, index)
                    .is_some_and(|uniform| {
                        uniform.name == name && uniform.utype == uniform_type && uniform.size == 1
                    })
            })
            .then(|| gl.get_uniform_location(program, name))
            .flatten()
    }
}

fn decode_background(path: &Path, max_size: u32) -> Result<RgbaImage> {
    if !fs::metadata(path)?.is_file() {
        return Err("expected a regular image file".into());
    }
    let mut reader = ImageReader::open(path)?.with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(max_size);
    limits.max_image_height = Some(max_size);
    limits.max_alloc = Some(2 * MAX_BACKGROUND_TEXTURE_BYTES);
    reader.limits(limits);
    let decoder = reader.into_decoder()?;
    let (width, height) = decoder.dimensions();
    let texture_bytes = u64::from(width) * u64::from(height) * 4;
    if width == 0 || height == 0 || texture_bytes > MAX_BACKGROUND_TEXTURE_BYTES {
        return Err("background image exceeds the texture size budget or is empty".into());
    }
    let mut image = DynamicImage::from_decoder(decoder)?.into_rgba8();
    image::imageops::flip_vertical_in_place(&mut image);
    Ok(image)
}

type Background = std::result::Result<Option<RgbaImage>, String>;

fn load_background(directory: &Path, max_size: u32) -> Background {
    let entry = fs::read_dir(directory).ok().and_then(|entries| {
        entries
            .flatten()
            .find(|entry| entry.file_name().as_encoded_bytes().starts_with(b"image."))
    });
    let Some(entry) = entry else {
        return Ok(None);
    };
    let path = entry.path();
    decode_background(&path, max_size)
        .map(Some)
        .map_err(|error| format!("background image {}: {error}", path.display()))
}

fn install_background(
    gl: &glow::Context,
    program: glow::Program,
    load: impl FnOnce(u32) -> Option<RgbaImage>,
) -> Result<Option<glow::Texture>> {
    let Some(sampler) = active_uniform_location(gl, program, "image", glow::SAMPLER_2D) else {
        return Ok(None);
    };
    let resolution = active_uniform_location(gl, program, "image_resolution", glow::FLOAT_VEC2);
    // SAFETY: The compositing program and texture belong to the current context.
    unsafe {
        let max_size = gl.get_parameter_i32(glow::MAX_TEXTURE_SIZE).clamp(1, 8192) as u32;
        let image = load(max_size);
        let (width, height, pixels) = image.as_ref().map_or((1, 1, &[0; 4][..]), |image| {
            (
                image.width() as i32,
                image.height() as i32,
                image.as_raw().as_slice(),
            )
        });
        let texture = gl.create_texture()?;
        gl.active_texture(glow::TEXTURE1);
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        for name in [glow::TEXTURE_MIN_FILTER, glow::TEXTURE_MAG_FILTER] {
            gl.tex_parameter_i32(glow::TEXTURE_2D, name, glow::LINEAR as i32);
        }
        for name in [glow::TEXTURE_WRAP_S, glow::TEXTURE_WRAP_T] {
            gl.tex_parameter_i32(glow::TEXTURE_2D, name, glow::CLAMP_TO_EDGE as i32);
        }
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA8 as i32,
            width,
            height,
            0,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(Some(pixels)),
        );
        gl.active_texture(glow::TEXTURE0);
        gl.use_program(Some(program));
        gl.uniform_1_i32(Some(&sampler), 1);
        let (width, height) = image.as_ref().map_or((0, 0), RgbaImage::dimensions);
        gl.uniform_2_f32(resolution.as_ref(), width as f32, height as f32);
        Ok(Some(texture))
    }
}

fn composite_program(gl: &glow::Context, shader: Option<&Path>) -> Result<glow::Program> {
    if let Some(path) = shader {
        let custom = (|| -> Result<Option<glow::Program>> {
            let source = match fs::read_to_string(path) {
                Ok(source) => source,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error.into()),
            };
            let program = compile_program(gl, COMPOSITE_VERTEX, &source)?;
            if active_uniform_location(gl, program, "ui_texture", glow::SAMPLER_2D).is_none() {
                unsafe { gl.delete_program(program) };
                return Err("expected an active sampler2D uniform named ui_texture".into());
            }
            Ok(Some(program))
        })();
        match custom {
            Ok(Some(program)) => return Ok(program),
            Ok(None) => {}
            Err(error) => crate::ui::log::report(format!(
                "drmgreet: UI shader {}: {error}; using the built-in shader",
                path.display(),
            )),
        }
    }
    compile_program(gl, COMPOSITE_VERTEX, DEFAULT_SHADER)
}

struct UiTarget {
    size: (u16, u16),
    texture: glow::Texture,
    framebuffer: glow::Framebuffer,
}

impl UiTarget {
    fn open(gl: &glow::Context, size: (u16, u16)) -> Result<Self> {
        // SAFETY: The EGL context is current, and these resources are owned by its painter.
        unsafe {
            let texture = gl.create_texture()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.tex_storage_2d(glow::TEXTURE_2D, 1, glow::RG8, size.0.into(), size.1.into());
            for parameter in [glow::TEXTURE_MIN_FILTER, glow::TEXTURE_MAG_FILTER] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, parameter, glow::NEAREST as i32);
            }
            for parameter in [glow::TEXTURE_WRAP_S, glow::TEXTURE_WRAP_T] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, parameter, glow::CLAMP_TO_EDGE as i32);
            }
            let framebuffer = gl.create_framebuffer()?;
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(texture),
                0,
            );
            let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
            if status != glow::FRAMEBUFFER_COMPLETE {
                return Err(format!("RG8 UI framebuffer is incomplete: {status:#x}").into());
            }
            Ok(Self {
                size,
                texture,
                framebuffer,
            })
        }
    }
}

pub(crate) struct Painter {
    gl: glow::Context,
    program: glow::Program,
    composite: glow::Program,
    resolution: Option<glow::UniformLocation>,
    focus_rect: Option<glow::UniformLocation>,
    focus_radius: Option<glow::UniformLocation>,
    time: Option<glow::UniformLocation>,
    atlas: glow::Texture,
    background: Option<glow::Texture>,
    background_job: Option<Receiver<Background>>,
    image_fade: Option<glow::UniformLocation>,
    battery_percentage: Option<glow::UniformLocation>,
    battery_status: Option<glow::UniformLocation>,
    battery: Reading,
    image_opacity: f32,
    image_fade_animation: Option<(Instant, Duration)>,
    targets: Vec<UiTarget>,
    vao: glow::VertexArray,
    vertex_buffer: glow::Buffer,
    size: (u16, u16),
    slots: HashMap<char, (i32, i32)>,
    cursor: (i32, i32),
    shelf_height: i32,
    vertices: Vec<u8>,
}

impl Painter {
    fn new(
        gl: glow::Context,
        sizes: &[(u16, u16)],
        shader: Option<&Path>,
        background_dir: &Path,
    ) -> Result<Self> {
        // All GL calls use the EGL context bound on this thread.
        unsafe {
            let program = compile_program(&gl, TEXT_VERTEX, TEXT_FRAGMENT)?;
            let composite = composite_program(&gl, shader)?;
            let resolution = gl.get_uniform_location(composite, "resolution");
            let focus_rect = gl.get_uniform_location(composite, "focus_rect");
            let focus_radius = gl.get_uniform_location(composite, "focus_radius");
            let time = active_uniform_location(&gl, composite, "time", glow::FLOAT);
            let battery_percentage =
                active_uniform_location(&gl, composite, "battery.percentage", glow::FLOAT);
            let battery_status =
                active_uniform_location(&gl, composite, "battery.status", glow::INT);
            let image_fade = active_uniform_location(&gl, composite, "image_fade", glow::FLOAT);
            let atlas = gl.create_texture()?;
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(atlas));
            gl.tex_storage_2d(glow::TEXTURE_2D, 1, glow::R8, ATLAS_SIZE, ATLAS_SIZE);
            for parameter in [glow::TEXTURE_MIN_FILTER, glow::TEXTURE_MAG_FILTER] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, parameter, glow::NEAREST as i32);
            }
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            let vao = gl.create_vertex_array()?;
            let vertex_buffer = gl.create_buffer()?;
            gl.bind_vertex_array(Some(vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vertex_buffer));
            for (location, count, offset) in [(0, 2, 0), (1, 2, 8), (2, 1, 16)] {
                gl.enable_vertex_attrib_array(location);
                gl.vertex_attrib_pointer_f32(location, count, glow::FLOAT, false, 20, offset);
            }
            gl.use_program(Some(composite));
            gl.uniform_1_i32(gl.get_uniform_location(composite, "ui_texture").as_ref(), 0);
            gl.disable(glow::BLEND);
            // Dithering or blending would change the byte representing the UI element ID.
            gl.disable(glow::DITHER);
            let targets = sizes
                .iter()
                .map(|&size| UiTarget::open(&gl, size))
                .collect::<Result<Vec<_>>>()?;
            let mut background_job = None;
            let background = install_background(&gl, composite, |max_size| {
                let directory = background_dir.to_owned();
                let (sender, receiver) = mpsc::channel();
                match thread::Builder::new()
                    .name("drmgreet-wallpaper".into())
                    .spawn(move || {
                        let _ = sender.send(load_background(&directory, max_size));
                    }) {
                    Ok(_) => background_job = Some(receiver),
                    Err(error) => crate::ui::log::report(format!(
                        "drmgreet: could not start background image loader: {error}"
                    )),
                }
                None
            })?;
            Ok(Self {
                gl,
                program,
                composite,
                resolution,
                focus_rect,
                focus_radius,
                time,
                atlas,
                background,
                background_job,
                image_fade,
                battery_percentage,
                battery_status,
                battery: Reading::default(),
                image_opacity: 0.0,
                image_fade_animation: None,
                targets,
                vao,
                vertex_buffer,
                size: sizes[0],
                slots: HashMap::new(),
                cursor: (0, 0),
                shelf_height: 0,
                vertices: Vec::new(),
            })
        }
    }

    pub(crate) fn uses_battery(&self) -> bool {
        self.battery_percentage.is_some() || self.battery_status.is_some()
    }

    pub(crate) fn update_battery(&mut self, reading: Reading) -> bool {
        let previous = std::mem::replace(&mut self.battery, reading);
        (self.battery_percentage.is_some() && previous.percentage != reading.percentage)
            || (self.battery_status.is_some() && previous.state != reading.state)
    }

    pub(crate) fn poll_background(&mut self, fade_duration: Duration) -> bool {
        let Some(job) = &self.background_job else {
            return false;
        };
        let result = match job.try_recv() {
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => Err("background image loader disconnected".into()),
            Ok(result) => result,
        };
        self.background_job = None;
        match result {
            Ok(Some(image)) => {
                match install_background(&self.gl, self.composite, |_| Some(image)) {
                    Ok(texture) => {
                        if let Some(old) = std::mem::replace(&mut self.background, texture) {
                            unsafe { self.gl.delete_texture(old) };
                        }
                        if self.image_fade.is_some() && !fade_duration.is_zero() {
                            self.image_fade_animation = Some((Instant::now(), fade_duration));
                        } else {
                            self.image_opacity = 1.0;
                        }
                        crate::event_log::log(format_args!("background image uploaded"));
                        true
                    }
                    Err(error) => {
                        crate::ui::log::report(format!(
                            "drmgreet: background image upload: {error}"
                        ));
                        false
                    }
                }
            }
            Ok(None) => false,
            Err(error) => {
                crate::ui::log::report(format!("drmgreet: {error}"));
                false
            }
        }
    }

    pub(crate) fn begin(&mut self, index: usize) {
        let target = &self.targets[index];
        self.size = target.size;
        unsafe {
            self.gl
                .bind_framebuffer(glow::FRAMEBUFFER, Some(target.framebuffer));
            self.gl.bind_texture(glow::TEXTURE_2D, Some(self.atlas));
            self.gl
                .viewport(0, 0, self.size.0.into(), self.size.1.into());
            self.gl.clear_color(0., 0., 0., 1.);
            self.gl.clear(glow::COLOR_BUFFER_BIT);
            self.gl.color_mask(true, false, false, false);
            self.gl.use_program(Some(self.program));
            self.gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
            self.gl.enable(glow::BLEND);
        }
    }

    pub(crate) fn element_bounds(&mut self, xs: Range<i32>, ys: Range<i32>, tag: u8, ink: u8) {
        let (width, height) = (i32::from(self.size.0), i32::from(self.size.1));
        let left = xs.start.max(0);
        let right = xs.end.min(width);
        let top = ys.start.max(0);
        let bottom = ys.end.min(height);
        if left >= right || top >= bottom {
            return;
        }
        // A foreground region replaces the coverage and ID below it.
        unsafe {
            self.gl.color_mask(true, true, false, false);
            self.gl.enable(glow::SCISSOR_TEST);
            self.gl
                .scissor(left, height - bottom, right - left, bottom - top);
            self.gl
                .clear_color(f32::from(ink) / 255., f32::from(tag) / 255., 0., 1.);
            self.gl.clear(glow::COLOR_BUFFER_BIT);
            self.gl.disable(glow::SCISSOR_TEST);
            self.gl.color_mask(true, false, false, false);
        }
    }

    pub(crate) fn glyph(
        &mut self,
        ch: char,
        position: (i32, i32),
        width: usize,
        pixels: &[u8],
        brightness: u8,
        clip: Option<&(Range<i32>, Range<i32>)>,
    ) {
        if width == 0 || pixels.is_empty() {
            return;
        }
        let (w, h) = (width as i32, (pixels.len() / width) as i32);
        let (x, y) = position;
        let (left, top, right, bottom) = clip.map_or((x, y, x + w, y + h), |(xs, ys)| {
            (
                x.max(xs.start),
                y.max(ys.start),
                (x + w).min(xs.end),
                (y + h).min(ys.end),
            )
        });
        if w > ATLAS_SIZE
            || h > ATLAS_SIZE
            || left >= right
            || top >= bottom
            || x + w <= 0
            || x >= i32::from(self.size.0)
        {
            return;
        }
        let (tx, ty) = if let Some(&slot) = self.slots.get(&ch) {
            slot
        } else {
            if self.cursor.0 + w > ATLAS_SIZE {
                self.cursor = (0, self.cursor.1 + self.shelf_height);
                self.shelf_height = 0;
            }
            if self.cursor.1 + h > ATLAS_SIZE {
                // Draw queued glyphs before reusing their atlas slots.
                self.flush();
                self.cursor = (0, 0);
                self.shelf_height = 0;
                self.slots.clear();
            }
            let (x, y) = self.cursor;
            unsafe {
                self.gl.tex_sub_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    x,
                    y,
                    w,
                    h,
                    glow::RED,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(Some(pixels)),
                );
            }
            self.slots.insert(ch, (x, y));
            self.cursor.0 += w;
            self.shelf_height = self.shelf_height.max(h);
            (x, y)
        };
        let (l, r) = (
            2. * left as f32 / f32::from(self.size.0) - 1.,
            2. * right as f32 / f32::from(self.size.0) - 1.,
        );
        let (t, b) = (
            1. - 2. * top as f32 / f32::from(self.size.1),
            1. - 2. * bottom as f32 / f32::from(self.size.1),
        );
        let (u, v) = (
            (tx + left - x) as f32 / ATLAS_SIZE as f32,
            (ty + top - y) as f32 / ATLAS_SIZE as f32,
        );
        let (u2, v2) = (
            (tx + right - x) as f32 / ATLAS_SIZE as f32,
            (ty + bottom - y) as f32 / ATLAS_SIZE as f32,
        );
        let brightness = f32::from(brightness) / 255.;
        for vertex in [
            [l, t, u, v, brightness],
            [r, t, u2, v, brightness],
            [l, b, u, v2, brightness],
            [l, b, u, v2, brightness],
            [r, t, u2, v, brightness],
            [r, b, u2, v2, brightness],
        ] {
            for value in vertex {
                self.vertices.extend_from_slice(&value.to_ne_bytes());
            }
        }
    }

    pub(crate) fn flush(&mut self) {
        if self.vertices.is_empty() {
            return;
        }
        unsafe {
            self.gl
                .buffer_data_u8_slice(glow::ARRAY_BUFFER, &self.vertices, glow::STREAM_DRAW);
            self.gl
                .draw_arrays(glow::TRIANGLES, 0, (self.vertices.len() / 20) as i32);
        }
        self.vertices.clear();
    }

    fn finish(
        &mut self,
        index: usize,
        focus_rect: [f32; 4],
        focus_radius: f32,
        time: f32,
        idle_image_opacity: f32,
    ) {
        self.flush();
        if let Some((started, duration)) = self.image_fade_animation {
            let elapsed = started.elapsed();
            self.image_opacity = (elapsed.as_secs_f64() / duration.as_secs_f64()).min(1.0) as f32;
            if elapsed >= duration {
                self.image_fade_animation = None;
            }
        }
        let target = &self.targets[index];
        let bottom_left = |[x, top, width, height]: [f32; 4]| {
            [x, f32::from(target.size.1) - top - height, width, height]
        };
        unsafe {
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            self.gl.bind_texture(glow::TEXTURE_2D, Some(target.texture));
            self.gl
                .viewport(0, 0, target.size.0.into(), target.size.1.into());
            self.gl.color_mask(true, true, true, true);
            self.gl.clear_color(0., 0., 0., 1.);
            self.gl.clear(glow::COLOR_BUFFER_BIT);
            self.gl.use_program(Some(self.composite));
            self.gl.disable(glow::BLEND);
            self.gl.uniform_2_f32(
                self.resolution.as_ref(),
                target.size.0.into(),
                target.size.1.into(),
            );
            self.gl
                .uniform_4_f32_slice(self.focus_rect.as_ref(), &bottom_left(focus_rect));
            self.gl
                .uniform_1_f32(self.focus_radius.as_ref(), focus_radius);
            if let Some(location) = &self.time {
                self.gl.uniform_1_f32(Some(location), time);
            }
            self.gl.uniform_1_f32(
                self.image_fade.as_ref(),
                self.image_opacity * idle_image_opacity,
            );
            self.gl.uniform_1_f32(
                self.battery_percentage.as_ref(),
                self.battery.percentage.map_or(-1.0, f32::from),
            );
            self.gl.uniform_1_i32(
                self.battery_status.as_ref(),
                self.battery.state.unwrap_or(Status::Unknown) as i32,
            );
            self.gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
            // The legacy KMS page-flip path has no explicit input fence.
            self.gl.finish();
        }
    }
}

impl Drop for Painter {
    fn drop(&mut self) {
        unsafe {
            self.gl.delete_buffer(self.vertex_buffer);
            self.gl.delete_vertex_array(self.vao);
            for target in &self.targets {
                self.gl.delete_framebuffer(target.framebuffer);
                self.gl.delete_texture(target.texture);
            }
            self.gl.delete_texture(self.atlas);
            if let Some(background) = self.background {
                self.gl.delete_texture(background);
            }
            self.gl.delete_program(self.program);
            self.gl.delete_program(self.composite);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_png_background_and_falls_back_on_decode_error() -> Result<()> {
        let directory =
            std::env::temp_dir().join(format!("drmgreet-background-{}", std::process::id()));
        fs::create_dir(&directory)?;
        let path = directory.join("image.png");
        let result = (|| -> Result<()> {
            let image = RgbaImage::from_fn(1, 2, |_, y| image::Rgba([0, y as u8, 0, 255]));
            image.save(&path)?;
            let decoded = load_background(&directory, 8)?.expect("decoded background");
            assert_eq!(decoded.dimensions(), (1, 2));
            assert_eq!(decoded.get_pixel(0, 0).0, [0, 1, 0, 255]);
            fs::write(&path, b"invalid PNG")?;
            assert!(load_background(&directory, 8).is_err());
            Ok(())
        })();
        let _ = fs::remove_file(path);
        let _ = fs::remove_dir(directory);
        result
    }

    #[test]
    #[ignore = "requires a Mesa surfaceless EGL driver"]
    fn composites_rg8_coverage_and_element_tags() -> Result<()> {
        const PLATFORM_SURFACELESS_MESA: egl::Enum = 0x31dd;
        // This platform uses no native window or device.
        let display = unsafe {
            egl::API.get_platform_display(
                PLATFORM_SURFACELESS_MESA,
                std::ptr::null_mut(),
                &[egl::ATTRIB_NONE],
            )?
        };
        let mut egl = Egl::open(display)?;
        let config = egl.config(egl::PBUFFER_BIT, None)?;
        let surface = egl::API.create_pbuffer_surface(
            display,
            config,
            &[egl::WIDTH, 32, egl::HEIGHT, 32, egl::NONE],
        )?;
        egl.windows.push(surface);
        let custom_shader = std::env::temp_dir().join(format!(
            "drmgreet-invalid-shader-{}.frag",
            std::process::id()
        ));
        fs::write(&custom_shader, "#version 300 es\ninvalid fragment shader")?;
        let painter = Painter::new(
            egl.activate(config)?,
            &[(32, 32)],
            Some(&custom_shader),
            Path::new("/dev/null"),
        );
        fs::remove_file(custom_shader)?;
        let mut painter = painter?;
        let diagnostics = crate::ui::log::take();
        assert!(diagnostics.contains("UI shader"));
        assert!(diagnostics.contains("using the built-in shader"));
        assert!(
            painter.time.is_none(),
            "the built-in shader leaves time unused"
        );
        painter.begin(0);
        painter.element_bounds(2..20, 3..11, 16, 0);
        painter.element_bounds(4..10, 5..8, 17, 0);
        painter.element_bounds(7..8, 7..8, 16, 0);
        painter.element_bounds(12..14, 5..7, 33, 0);
        painter.glyph('x', (4, 5), 2, &[255, 0, 0, 128], 255, None);
        painter.glyph('x', (8, 5), 2, &[255, 0, 0, 128], 128, None);
        painter.glyph('x', (12, 5), 2, &[255, 0, 0, 128], 0, None);
        painter.glyph('x', (17, 5), 2, &[255, 0, 0, 128], 255, None);
        // Two half-opacity notice layers overlap without replacing each other's coverage.
        painter.element_bounds(20..22, 5..7, 17, 0);
        painter.element_bounds(1..4, 19..20, 34, 64);
        painter.glyph('x', (20, 5), 2, &[255, 0, 0, 128], 128, None);
        painter.glyph('x', (20, 5), 2, &[255, 0, 0, 128], 128, None);
        painter.flush();

        let read_frame = |painter: &Painter| {
            let mut rgba = [0u8; 32 * 32 * 4];
            unsafe {
                painter.gl.read_pixels(
                    0,
                    0,
                    32,
                    32,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelPackData::Slice(Some(&mut rgba)),
                );
                assert_eq!(painter.gl.get_error(), glow::NO_ERROR);
            }
            rgba
        };
        let pixel = |x: usize, y: usize| ((31 - y) * 32 + x) * 4;
        let mask = read_frame(&painter);
        assert_eq!(&mask[pixel(4, 5)..][..2], &[255, 17]);
        assert_eq!(&mask[pixel(5, 5)..][..2], &[0, 17]);
        assert_eq!(&mask[pixel(6, 7)..][..2], &[0, 17]);
        assert_eq!(&mask[pixel(7, 7)..][..2], &[0, 16]);
        assert_eq!(&mask[pixel(5, 6)..][..2], &[128, 17]);
        assert_eq!(&mask[pixel(8, 5)..][..2], &[128, 17]);
        assert_eq!(&mask[pixel(9, 6)..][..2], &[64, 17]);
        assert_eq!(&mask[pixel(12, 5)..][..2], &[0, 33]);
        assert_eq!(&mask[pixel(17, 5)..][..2], &[255, 16]);

        assert!((191..=192).contains(&mask[pixel(20, 5)]));
        assert_eq!(mask[pixel(20, 5) + 1], 17);
        assert_eq!(&mask[pixel(2, 19)..][..2], &[64, 34]);

        painter.finish(0, [0.0; 4], 6.0, 0.0, 1.0);
        let rgba = read_frame(&painter);
        let red = |x, y| rgba[pixel(x, y)];
        assert_eq!(red(4, 5), 255);
        assert_eq!(red(5, 5), 20);
        assert!((137..=139).contains(&red(5, 6)));
        assert!((137..=139).contains(&red(8, 5)));
        assert_eq!(red(3, 5), 20);
        assert_eq!(red(17, 5), 20);

        // Recompose the same UI texture at another focus position without repainting it.
        painter.finish(0, [1.0, 12.0, 25.0, 8.0], 6.0, 0.0, 1.0);
        let frame = read_frame(&painter);
        assert!((25..=26).contains(&frame[pixel(10, 15)]));
        assert_eq!(frame[pixel(4, 5)], 255);
        painter.finish(0, [1.0, 22.0, 25.0, 8.0], 6.0, 0.0, 1.0);
        let frame = read_frame(&painter);
        assert_eq!(frame[pixel(10, 15)], 0);
        assert!((25..=26).contains(&frame[pixel(10, 25)]));
        assert_eq!(frame[pixel(4, 5)], 255);

        let (sender, receiver) = mpsc::channel();
        painter.background_job = Some(receiver);
        assert!(
            !painter.poll_background(Duration::ZERO),
            "pending image leaves the first frame intact"
        );
        sender.send(Ok(Some(RgbaImage::from_fn(4, 2, |x, y| {
            image::Rgba(if x == 0 || x == 3 {
                [255, 0, 0, 255]
            } else if y == 0 {
                [0, 0, 255, 255]
            } else {
                [0, 255, 0, 255]
            })
        }))))?;
        let duration = Duration::from_secs(60);
        assert!(
            painter.poll_background(duration),
            "completed image requests a redraw"
        );
        assert!(
            !painter.poll_background(Duration::ZERO),
            "image is only uploaded once"
        );
        assert_eq!(painter.image_opacity, 0.0);
        painter.image_fade_animation = Some((Instant::now() - duration / 2, duration));
        painter.finish(0, [0.0; 4], 0.0, 0.0, 1.0);
        let halfway_alpha = (255.0 * 0.5_f32.powf(0.2)).round() as u8;
        let actual_alpha = read_frame(&painter)[pixel(16, 0) + 1];
        assert!(actual_alpha.abs_diff(halfway_alpha) <= 2);
        assert!(painter.image_fade_animation.is_some());

        painter.image_fade_animation = Some((Instant::now() - duration, duration));
        painter.finish(0, [0.0; 4], 0.0, 0.0, 1.0);
        assert!(painter.image_fade_animation.is_none());
        let frame = read_frame(&painter);
        assert_eq!(&frame[pixel(16, 0)..][..3], &[0, 255, 0]);
        assert_eq!(&frame[pixel(16, 31)..][..3], &[0, 0, 255]);
        assert!(
            frame[pixel(0, 0)] < 128,
            "cover crops the red outer columns"
        );

        painter.finish(0, [0.0; 4], 0.0, 0.0, 0.5);
        let faded_alpha = read_frame(&painter)[pixel(16, 0) + 1];
        assert!(faded_alpha.abs_diff(halfway_alpha) <= 2);
        painter.finish(0, [0.0; 4], 0.0, 0.0, 0.0);
        assert_eq!(read_frame(&painter)[pixel(16, 0) + 1], 0);
        assert_eq!(painter.image_opacity, 1.0);

        let animated = compile_program(
            &painter.gl,
            COMPOSITE_VERTEX,
            r#"#version 300 es
precision highp float;
uniform sampler2D ui_texture;
uniform float time;
struct Battery {
    float percentage;
    int status;
};
uniform Battery battery;
out vec4 color;
void main() {
    float ink = texelFetch(ui_texture, ivec2(gl_FragCoord.xy), 0).r;
    color = vec4(time, ink, (battery.percentage + float(battery.status)) / 255.0, 1.0);
}
"#,
        )?;
        let old = std::mem::replace(&mut painter.composite, animated);
        unsafe { painter.gl.delete_program(old) };
        painter.resolution = None;
        painter.focus_rect = None;
        painter.focus_radius = None;
        painter.time = active_uniform_location(&painter.gl, animated, "time", glow::FLOAT);
        painter.image_fade = None;
        assert!(painter.time.is_some());
        assert!(active_uniform_location(&painter.gl, animated, "time", glow::FLOAT_VEC2).is_none());
        painter.battery_percentage =
            active_uniform_location(&painter.gl, animated, "battery.percentage", glow::FLOAT);
        painter.battery_status =
            active_uniform_location(&painter.gl, animated, "battery.status", glow::INT);
        assert!(painter.uses_battery());
        let reading = Reading {
            percentage: Some(84),
            state: Some(Status::Discharging),
        };
        assert!(painter.update_battery(reading));
        assert!(!painter.update_battery(reading));
        for (time, expected) in [(0.25, 64), (0.75, 191)] {
            painter.finish(0, [0.0; 4], 0.0, time, 1.0);
            let frame = read_frame(&painter);
            assert_eq!(&frame[pixel(4, 5)..][..3], &[expected, 255, 86]);
        }

        Ok(())
    }
}
