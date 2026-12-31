use std::collections::HashMap;
use std::sync::{Arc, Weak};

const SHADER: &str = r"
@group(0) @binding(0) var picture: texture_2d<f32>;
@group(0) @binding(1) var smooth_sampler: sampler;

struct VertexOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) index: u32, @location(0) corners: vec4<f32>, @location(1) uv: vec4<f32>) -> VertexOut {
    let corner = vec2<f32>(f32(index & 1u), f32((index >> 1u) & 1u));
    return VertexOut(
        vec4<f32>(mix(corners.xy, corners.zw, corner), 0.0, 1.0),
        mix(uv.xy, uv.zw, corner),
    );
}

@fragment
fn fs(input: VertexOut) -> @location(0) vec4<f32> {
    return textureSample(picture, smooth_sampler, input.uv);
}
";

const INSTANCE: u64 = 32;

#[derive(Debug, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    pub picture: Arc<Picture>,
    pub area: [f32; 4],
    pub clip: [f32; 4],
}

struct Loaded {
    source: Weak<Picture>,
    bind_group: wgpu::BindGroup,
}

pub(crate) struct ImageRenderer {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    instances: wgpu::Buffer,
    capacity: usize,
    loaded: HashMap<usize, Loaded>,
    order: Vec<usize>,
}

// Corners in clip space and texture coordinates of the part of an image inside its clip area.
fn visible(image: &Image, width: f32, height: f32) -> Option<[f32; 8]> {
    let [x, y, w, h] = image.area;
    let [cx, cy, cw, ch] = image.clip;
    let (left, top) = (x.max(cx), y.max(cy));
    let (right, bottom) = ((x + w).min(cx + cw), (y + h).min(cy + ch));
    if right <= left || bottom <= top || image.picture.width == 0 || image.picture.height == 0 {
        return None;
    }
    let ndc = |px: f32, py: f32| (px / width * 2.0 - 1.0, 1.0 - py / height * 2.0);
    let (l, t) = ndc(left, top);
    let (r, b) = ndc(right, bottom);
    let u = |px: f32| (px - x) / w;
    let v = |py: f32| (py - y) / h;
    Some([l, t, r, b, u(left), v(top), u(right), v(bottom)])
}

fn instance_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("image-instances"),
        size: capacity as u64 * INSTANCE,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

impl ImageRenderer {
    pub(crate) fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("images"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("images"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("images"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let attributes = wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("images"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: INSTANCE,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &attributes,
                })],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let capacity = 8;
        Self {
            pipeline,
            layout,
            sampler,
            instances: instance_buffer(device, capacity),
            capacity,
            loaded: HashMap::new(),
            order: Vec::new(),
        }
    }

    fn load(&self, device: &wgpu::Device, queue: &wgpu::Queue, picture: &Arc<Picture>) -> Loaded {
        let size = wgpu::Extent3d {
            width: picture.width,
            height: picture.height,
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("image"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            texture.as_image_copy(),
            &picture.rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(picture.width * 4),
                rows_per_image: None,
            },
            size,
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Loaded {
            source: Arc::downgrade(picture),
            bind_group: device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("image"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ],
            }),
        }
    }

    pub(crate) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        (width, height): (u32, u32),
        images: &[Image],
    ) {
        self.loaded.retain(|_, l| l.source.strong_count() > 0);
        self.order.clear();
        let mut bytes = Vec::new();
        for image in images {
            let picture = &image.picture;
            let size = picture.width as usize * picture.height as usize * 4;
            let Some(corners) = visible(image, width as f32, height as f32) else {
                continue;
            };
            if picture.rgba.len() != size {
                continue;
            }
            let key = Arc::as_ptr(picture) as usize;
            if !self.loaded.contains_key(&key) {
                let loaded = self.load(device, queue, picture);
                self.loaded.insert(key, loaded);
            }
            self.order.push(key);
            bytes.extend(corners.iter().flat_map(|v| v.to_ne_bytes()));
        }
        if self.order.len() > self.capacity {
            self.capacity = self.order.len().next_power_of_two();
            self.instances = instance_buffer(device, self.capacity);
        }
        if !bytes.is_empty() {
            queue.write_buffer(&self.instances, 0, &bytes);
        }
    }

    pub(crate) fn render(&self, pass: &mut wgpu::RenderPass<'_>) {
        if self.order.is_empty() {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_vertex_buffer(0, self.instances.slice(..));
        for (index, key) in (0..).zip(&self.order) {
            if let Some(loaded) = self.loaded.get(key) {
                pass.set_bind_group(0, &loaded.bind_group, &[]);
                pass.draw(0..4, index..index + 1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_part_inside_the_clip_area_is_drawn() {
        let picture = Arc::new(Picture {
            width: 1,
            height: 1,
            rgba: vec![0; 4],
        });
        let mut image = Image {
            picture,
            area: [0.0, -50.0, 100.0, 100.0],
            clip: [0.0, 0.0, 100.0, 100.0],
        };
        assert_eq!(
            visible(&image, 100.0, 100.0),
            Some([-1.0, 1.0, 1.0, 0.0, 0.0, 0.5, 1.0, 1.0])
        );
        image.area[1] = 200.0;
        assert_eq!(visible(&image, 100.0, 100.0), None);
    }
}
