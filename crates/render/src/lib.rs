mod fonts;
mod rects;
mod text;

use anyhow::{Context, Result};

use rects::{Rect, RectRenderer};
use text::TextGrid;
pub use text::{CellSize, FontConfig};

/// One terminal cell, colors in sRGB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GridCell {
    pub ch: char,
    pub fg: [u8; 3],
    pub bg: [u8; 3],
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    /// Second half of a double-width character; nothing to draw.
    pub spacer: bool,
}

/// Where a grid of cells is drawn, its top-left corner in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridPlacement {
    pub x: f32,
    pub y: f32,
    pub cols: usize,
    pub rows: usize,
}

/// Solid rectangle in physical pixels, color in sRGB.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quad {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub color: [u8; 3],
}

#[derive(Debug, Clone, Copy)]
pub struct Frame<'a> {
    pub background: [u8; 3],
    /// Row-major cells of every grid, back to back in the order of `grids`.
    pub cells: &'a [GridCell],
    pub grids: &'a [GridPlacement],
    /// Drawn below the cells.
    pub quads: &'a [Quad],
}

pub struct Renderer {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    text: TextGrid,
    rects: RectRenderer,
    rect_scratch: Vec<Rect>,
}

impl Renderer {
    pub async fn new<W>(
        window: W,
        width: u32,
        height: u32,
        scale: f32,
        font: FontConfig,
    ) -> Result<Self>
    where
        W: wgpu::wgt::WgpuHasDisplayHandle + Clone + Into<wgpu::SurfaceTarget<'static>>,
    {
        let preferred = wgpu::Backends::from_env().unwrap_or(native_backend());
        let (surface, adapter) = match init_gpu(window.clone(), preferred).await {
            Ok(gpu) => gpu,
            Err(e) => {
                log::warn!("{preferred:?} unavailable ({e:#}), trying every backend");
                init_gpu(window, wgpu::Backends::all()).await?
            }
        };
        log::info!("adapter: {:?}", adapter.get_info());
        diag::checkpoint("adapter");

        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("argus"),
                required_limits: wgpu::Limits::downlevel_webgl2_defaults()
                    .using_resolution(adapter.limits()),
                ..Default::default()
            })
            .await
            .context("request device")?;
        diag::checkpoint("device");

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
        let text = TextGrid::new(&device, &queue, format, font, scale);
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

    /// Returns whether the font changed, and with it the cell size.
    pub fn set_font(&mut self, font: FontConfig) -> bool {
        self.text.set_font(font)
    }

    /// Returns whether a frame reached the screen; `false` means it should be retried.
    pub fn render(&mut self, frame: Frame<'_>) -> Result<bool> {
        let (width, height) = (self.config.width, self.config.height);
        build_rects(&frame, self.text.cell(), &mut self.rect_scratch);
        self.rects
            .prepare(&self.device, &self.queue, width, height, &self.rect_scratch);
        self.text.prepare(
            &self.device,
            &self.queue,
            width,
            height,
            frame.cells,
            frame.grids,
        )?;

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

        let [r, g, b, a] = linear(frame.background);
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("grid"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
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
            self.text.render(&mut pass)?;
        }
        self.queue.submit([encoder.finish()]);
        self.queue.present(output);
        self.text.trim();
        if suboptimal {
            self.surface.configure(&self.device, &self.config);
        }
        Ok(true)
    }
}

/// Initializing every backend also loads drivers that are never used (e.g. OpenGL on Windows).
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
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        })
        .await
        .context("request adapter")?;
    Ok((surface, adapter))
}

/// Quads, then cell backgrounds that differ from the default (merged per row) and underlines.
fn build_rects(frame: &Frame<'_>, cell: CellSize, out: &mut Vec<Rect>) {
    out.clear();
    out.extend(frame.quads.iter().map(|q| Rect {
        pos: [q.x, q.y],
        size: [q.w, q.h],
        color: linear(q.color),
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
            }],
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
