mod fonts;
mod images;
mod labels;
mod rects;
mod text;

use std::thread::JoinHandle;

use anyhow::{Context, Result};
use glyphon::FontSystem;

use images::ImageRenderer;
pub use images::{Image, Picture};
pub use labels::{Label, Span};
use rects::{Rect, RectRenderer};
use text::TextGrid;
pub use text::{CellSize, FontConfig};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GridCell {
    pub ch: char,
    pub fg: [u8; 3],
    pub bg: [u8; 3],
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub spacer: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridPlacement {
    pub x: f32,
    pub y: f32,
    pub cols: usize,
    pub rows: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quad {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub color: [u8; 3],
    pub radius: f32,
}

pub struct Capture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone, Copy)]
pub struct Frame<'a> {
    pub background: [u8; 3],
    pub cells: &'a [GridCell],
    pub grids: &'a [GridPlacement],
    pub quads: &'a [Quad],
    pub labels: &'a [Label],
    pub images: &'a [Image],
}

struct Gpu {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
}

enum Fonts {
    Loading(JoinHandle<(FontSystem, bool)>),
    Ready(Box<(FontSystem, bool)>),
}

impl Fonts {
    fn wait(self) -> (FontSystem, bool) {
        match self {
            Self::Loading(handle) => handle.join().unwrap_or_else(|_| fonts::font_system(None)),
            Self::Ready(fonts) => *fonts,
        }
    }
}

pub struct Preload {
    fonts: Fonts,
    gpu: Option<JoinHandle<Option<Gpu>>>,
}

impl Preload {
    pub fn start(font_family: Option<String>) -> Self {
        let fonts = std::thread::spawn(move || {
            let fonts = fonts::font_system(font_family.as_deref());
            diag::checkpoint("font system");
            fonts
        });
        // Linux backends may need the window's display connection.
        let gpu = cfg!(any(windows, target_os = "macos"))
            .then(|| std::thread::spawn(|| pollster::block_on(headless_gpu())));
        Self {
            fonts: Fonts::Loading(fonts),
            gpu,
        }
    }

    pub fn cell_size(self, font: &FontConfig, scale: f32) -> (Self, CellSize) {
        let mut fonts = self.fonts.wait();
        let cell = text::measure_cell(&mut fonts.0, font, scale);
        let preload = Self {
            fonts: Fonts::Ready(Box::new(fonts)),
            gpu: self.gpu,
        };
        (preload, cell)
    }

    fn finish(self) -> ((FontSystem, bool), Option<Gpu>) {
        let gpu = self.gpu.and_then(|h| h.join().ok().flatten());
        (self.fonts.wait(), gpu)
    }
}

async fn headless_gpu() -> Option<Gpu> {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
    desc.backends = backends();
    let instance = wgpu::Instance::new(desc);
    diag::checkpoint("instance");
    let adapter = instance
        .request_adapter(&adapter_options(None))
        .await
        .map_err(|e| log::warn!("preload adapter: {e}"))
        .ok()?;
    diag::checkpoint("adapter");
    let (device, queue) = request_device(&adapter)
        .await
        .map_err(|e| log::warn!("preload device: {e:#}"))
        .ok()?;
    diag::checkpoint("device");
    Some(Gpu {
        instance,
        adapter,
        device,
        queue,
    })
}

fn adapter_options<'a>(
    surface: Option<&'a wgpu::Surface<'a>>,
) -> wgpu::RequestAdapterOptions<'a, 'a> {
    wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower,
        compatible_surface: surface,
        force_fallback_adapter: false,
        apply_limit_buckets: false,
    }
}

async fn request_device(adapter: &wgpu::Adapter) -> Result<(wgpu::Device, wgpu::Queue)> {
    adapter
        .request_device(&wgpu::DeviceDescriptor {
            label: Some("argus"),
            required_limits: wgpu::Limits::downlevel_webgl2_defaults()
                .using_resolution(adapter.limits()),
            ..Default::default()
        })
        .await
        .context("request device")
}

pub struct Renderer {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    text: TextGrid,
    rects: RectRenderer,
    images: Option<ImageRenderer>,
    rect_scratch: Vec<Rect>,
}

impl Renderer {
    pub async fn new<W>(
        window: W,
        width: u32,
        height: u32,
        scale: f32,
        font: FontConfig,
        preload: Preload,
    ) -> Result<Self>
    where
        W: wgpu::wgt::WgpuHasDisplayHandle + Clone + Into<wgpu::SurfaceTarget<'static>>,
    {
        let (fonts, gpu) = preload.finish();
        let preloaded = gpu.and_then(|gpu| {
            let surface = gpu.instance.create_surface(window.clone()).ok()?;
            if gpu.adapter.is_surface_supported(&surface) {
                Some((surface, gpu.adapter, gpu.device, gpu.queue))
            } else {
                log::warn!("preloaded adapter cannot present to the window");
                None
            }
        });
        let (surface, adapter, device, queue) = match preloaded {
            Some(gpu) => gpu,
            None => {
                let preferred = backends();
                let (surface, adapter) = match init_gpu(window.clone(), preferred).await {
                    Ok(gpu) => gpu,
                    Err(e) => {
                        log::warn!("{preferred:?} unavailable ({e:#}), trying every backend");
                        init_gpu(window, wgpu::Backends::all()).await?
                    }
                };
                let (device, queue) = request_device(&adapter).await?;
                diag::checkpoint("device");
                (surface, adapter, device, queue)
            }
        };
        log::info!("adapter: {:?}", adapter.get_info());
        diag::checkpoint("surface");

        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(wgpu::TextureFormat::is_srgb)
            .unwrap_or(caps.formats[0]);

        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: width.max(1),
            height: height.max(1),
            present_mode: wgpu::PresentMode::AutoVsync,
            desired_maximum_frame_latency: 2,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&device, &config);
        let text = TextGrid::new(&device, &queue, format, font, scale, fonts);
        diag::checkpoint("text grid");
        let rects = RectRenderer::new(&device, format);
        diag::checkpoint("pipelines");

        Ok(Self {
            surface,
            device,
            queue,
            config,
            text,
            rects,
            images: None,
            rect_scratch: Vec::new(),
        })
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
    }

    pub fn cell_size(&self) -> CellSize {
        self.text.cell()
    }

    pub fn size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    pub fn set_scale(&mut self, scale: f32) {
        self.text.set_scale(scale);
    }

    pub fn set_font(&mut self, font: FontConfig) -> bool {
        self.text.set_font(font)
    }

    pub fn measure(&mut self, label: &Label) -> (f32, f32) {
        self.text.measure(label)
    }

    pub fn caret(&mut self, label: &Label, at: usize) -> (f32, f32) {
        self.text.caret(label, at)
    }

    pub fn offset_at(&mut self, label: &Label, x: f32, y: f32) -> usize {
        self.text.offset_at(label, x, y)
    }

    pub fn fit(&mut self, label: &mut Label) {
        self.text.fit(label);
    }

    pub fn render(&mut self, frame: Frame<'_>) -> Result<bool> {
        self.prepare(&frame)?;
        let texture = self.surface.get_current_texture();
        if !matches!(texture, wgpu::CurrentSurfaceTexture::Success(_)) {
            log::debug!("surface texture: {texture:?}");
        }
        let (output, suboptimal) = match texture {
            wgpu::CurrentSurfaceTexture::Success(output) => (output, false),
            wgpu::CurrentSurfaceTexture::Suboptimal(output) => (output, true),
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.config);
                return Ok(false);
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(false);
            }
            wgpu::CurrentSurfaceTexture::Validation => anyhow::bail!("surface validation error"),
        };
        let view = output
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let encoder = self.encode(&view, frame.background)?;
        self.queue.submit([encoder.finish()]);
        self.queue.present(output);
        self.text.trim();
        if suboptimal {
            self.surface.configure(&self.device, &self.config);
        }
        Ok(true)
    }

    pub fn capture(&mut self, frame: Frame<'_>) -> Result<Capture> {
        let (width, height) = self.size();
        self.prepare(&frame)?;
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("capture"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.config.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self.encode(&view, frame.background)?;
        let stride = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("capture"),
            size: u64::from(stride * height),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: None,
                },
            },
            size,
        );
        self.queue.submit([encoder.finish()]);
        self.text.trim();
        buffer.map_async(wgpu::MapMode::Read, .., |_| {});
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| anyhow::anyhow!("capture: {e}"))?;
        let data = buffer
            .get_mapped_range(..)
            .map_err(|e| anyhow::anyhow!("capture: {e:?}"))?;
        let bgra = matches!(
            self.config.format,
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
        );
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for row in data.chunks(stride as usize) {
            for px in row[..(width * 4) as usize].as_chunks::<4>().0 {
                let [r, g, b] = if bgra {
                    [px[2], px[1], px[0]]
                } else {
                    [px[0], px[1], px[2]]
                };
                rgba.extend_from_slice(&[r, g, b, 255]);
            }
        }
        drop(data);
        buffer.unmap();
        Ok(Capture {
            width,
            height,
            rgba,
        })
    }

    fn prepare(&mut self, frame: &Frame<'_>) -> Result<()> {
        let (width, height) = (self.config.width, self.config.height);
        build_rects(frame, self.text.cell(), &mut self.rect_scratch);
        self.rects
            .prepare(&self.device, &self.queue, width, height, &self.rect_scratch);
        if !frame.images.is_empty() || self.images.is_some() {
            let format = self.config.format;
            self.images
                .get_or_insert_with(|| ImageRenderer::new(&self.device, format))
                .prepare(&self.device, &self.queue, (width, height), frame.images);
        }
        self.text.prepare(
            &self.device,
            &self.queue,
            (width, height),
            frame.cells,
            frame.grids,
            frame.labels,
        )
    }

    fn encode(
        &mut self,
        view: &wgpu::TextureView,
        background: [u8; 3],
    ) -> Result<wgpu::CommandEncoder> {
        let [r, g, b, a] = linear(background);
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("grid"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: f64::from(r),
                            g: f64::from(g),
                            b: f64::from(b),
                            a: f64::from(a),
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            self.rects.render(&mut pass);
            if let Some(images) = &self.images {
                images.render(&mut pass);
            }
            self.text.render(&mut pass)?;
        }
        Ok(encoder)
    }
}

// Not WGPU_BACKEND: Warp exports it to its shells, and a second backend adds ~200 ms to startup.
fn backends() -> wgpu::Backends {
    std::env::var("ARGUS_GPU_BACKEND")
        .map(|names| wgpu::Backends::from_comma_list(&names))
        .ok()
        .filter(|backends| !backends.is_empty())
        .unwrap_or(native_backend())
}

// Initializing every backend loads unused drivers (e.g. OpenGL on Windows).
fn native_backend() -> wgpu::Backends {
    if cfg!(target_os = "macos") {
        wgpu::Backends::METAL
    } else {
        wgpu::Backends::VULKAN
    }
}

async fn init_gpu<W>(
    window: W,
    backends: wgpu::Backends,
) -> Result<(wgpu::Surface<'static>, wgpu::Adapter)>
where
    W: wgpu::wgt::WgpuHasDisplayHandle + Clone + Into<wgpu::SurfaceTarget<'static>>,
{
    let mut desc =
        wgpu::InstanceDescriptor::new_with_display_handle_from_env(Box::new(window.clone()));
    desc.backends = backends;
    let instance = wgpu::Instance::new(desc);
    diag::checkpoint("instance");
    let surface = instance.create_surface(window).context("create surface")?;
    diag::checkpoint("surface");
    let adapter = instance
        .request_adapter(&adapter_options(Some(&surface)))
        .await
        .context("request adapter")?;
    Ok((surface, adapter))
}

fn build_rects(frame: &Frame<'_>, cell: CellSize, out: &mut Vec<Rect>) {
    out.clear();
    out.extend(frame.quads.iter().map(|q| Rect {
        pos: [q.x, q.y],
        size: [q.w, q.h],
        color: linear(q.color),
        radius: q.radius,
    }));
    let underline_h = (cell.height / 16.0).max(1.0).round();
    let mut offset = 0;
    for grid in frame.grids {
        let len = grid.cols * grid.rows;
        let Some(cells) = frame.cells.get(offset..offset + len) else {
            break;
        };
        offset += len;
        for (row, cells) in cells.chunks(grid.cols.max(1)).enumerate() {
            let top = grid.y + row as f32 * cell.height;
            let mut col = 0;
            while col < cells.len() {
                let bg = cells[col].bg;
                let start = col;
                while col < cells.len() && cells[col].bg == bg {
                    col += 1;
                }
                if bg != frame.background {
                    out.push(Rect {
                        pos: [grid.x + start as f32 * cell.width, top],
                        size: [(col - start) as f32 * cell.width, cell.height],
                        color: linear(bg),
                        radius: 0.0,
                    });
                }
            }
            for (col, c) in cells.iter().enumerate() {
                if c.underline && !c.spacer {
                    out.push(Rect {
                        pos: [
                            grid.x + col as f32 * cell.width,
                            top + cell.height - underline_h,
                        ],
                        size: [cell.width, underline_h],
                        color: linear(c.fg),
                        radius: 0.0,
                    });
                }
            }
        }
    }
}

fn linear(srgb: [u8; 3]) -> [f32; 4] {
    let ch = |v: u8| {
        let c = f32::from(v) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    [ch(srgb[0]), ch(srgb[1]), ch(srgb[2]), 1.0]
}

#[cfg(test)]
mod tests {
    use super::*;

    const BG: [u8; 3] = [10, 10, 10];

    fn cell(bg: [u8; 3]) -> GridCell {
        GridCell {
            ch: ' ',
            fg: [200, 200, 200],
            bg,
            bold: false,
            italic: false,
            underline: false,
            spacer: false,
        }
    }

    #[test]
    fn adjacent_backgrounds_merge_and_default_is_skipped() {
        let red = [200, 0, 0];
        let cells = [cell(red), cell(red), cell(BG), cell(red), cell(red)];
        let frame = Frame {
            background: BG,
            cells: &cells,
            grids: &[
                GridPlacement {
                    x: 0.0,
                    y: 0.0,
                    cols: 4,
                    rows: 1,
                },
                GridPlacement {
                    x: 100.0,
                    y: 50.0,
                    cols: 1,
                    rows: 1,
                },
            ],
            quads: &[Quad {
                x: 1.0,
                y: 2.0,
                w: 3.0,
                h: 4.0,
                color: red,
                radius: 0.0,
            }],
            labels: &[],
            images: &[],
        };
        let size = CellSize {
            width: 10.0,
            height: 20.0,
        };
        let mut rects = Vec::new();
        build_rects(&frame, size, &mut rects);
        assert_eq!(rects.len(), 4);
        assert_eq!(rects[0].pos, [1.0, 2.0]);
        assert_eq!(rects[1].size, [20.0, 20.0]);
        assert_eq!(rects[2].pos, [30.0, 0.0]);
        assert_eq!(rects[3].pos, [100.0, 50.0]);
    }

    #[test]
    fn srgb_to_linear_endpoints() {
        assert_eq!(linear([0, 0, 0]), [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(linear([255, 255, 255]), [1.0, 1.0, 1.0, 1.0]);
    }
}
