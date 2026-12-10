//! Tela assistida desenhada direto na GPU.
//!
//! O decodificador entrega NV12; aqui ele sobe para duas texturas fixas (Y e UV, 1,5 byte por
//! pixel: 3 MB por quadro em 1080p) e o shader converte para RGB (BT.601 limitado, o mesmo do
//! codificador). Antes eram 8 MB de RGBA convertidos na CPU e uma textura nova por quadro.

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use eframe::egui_wgpu::{self, wgpu, CallbackResources, CallbackTrait, ScreenDescriptor};
use egui::Rect;

use crate::media::decode::VideoSlot;

const SHADER: &str = r#"
struct U {
    size: vec2<f32>,
    uv_min: vec2<f32>,
    uv_max: vec2<f32>,
    radius: f32,
    _pad: f32,
};
@group(0) @binding(0) var tex_y: texture_2d<f32>;
@group(0) @binding(1) var tex_uv: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
@group(0) @binding(3) var<uniform> u: U;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VsOut {
    let c = vec2<f32>(f32(i & 1u), f32(i >> 1u));
    var o: VsOut;
    o.pos = vec4<f32>(c.x * 2.0 - 1.0, 1.0 - c.y * 2.0, 0.0, 1.0);
    o.uv = mix(u.uv_min, u.uv_max, c);
    return o;
}

fn shade(uv: vec2<f32>) -> vec4<f32> {
    let y = (textureSample(tex_y, samp, uv).r - 0.0627451) * 1.164384;
    let c = textureSample(tex_uv, samp, uv).rg - vec2<f32>(0.5, 0.5);
    let rgb = clamp(vec3<f32>(y + 1.596027 * c.y, y - 0.391762 * c.x - 0.812968 * c.y, y + 2.017232 * c.x), vec3<f32>(0.0), vec3<f32>(1.0));
    // cantos arredondados
    let p = (uv - vec2<f32>(0.5, 0.5)) * u.size;
    let q = abs(p) - (u.size * 0.5 - vec2<f32>(u.radius, u.radius));
    let d = length(max(q, vec2<f32>(0.0, 0.0))) + min(max(q.x, q.y), 0.0) - u.radius;
    let a = clamp(0.5 - d, 0.0, 1.0);
    return vec4<f32>(rgb * a, a);
}

@fragment
fn fs(in: VsOut) -> @location(0) vec4<f32> {
    return shade(in.uv);
}

@fragment
fn fs_linear(in: VsOut) -> @location(0) vec4<f32> {
    let c = shade(in.uv);
    return vec4<f32>(pow(c.rgb, vec3<f32>(2.2)), c.a);
}
"#;

struct Gpu {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    entries: HashMap<usize, Entry>,
}

/// Texturas de uma tela (recriadas só quando a resolução muda).
struct Entry {
    slot: Weak<VideoSlot>,
    size: (u32, u32),
    y: wgpu::Texture,
    uv: wgpu::Texture,
    uniform: wgpu::Buffer,
    bind: wgpu::BindGroup,
}

/// Prepara o shader. Chamada uma vez, quando a janela abre.
pub fn init(rs: &egui_wgpu::RenderState) {
    let device = &rs.device;
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("tela"), source: wgpu::ShaderSource::Wgsl(SHADER.into()) });
    let texture = |binding| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture { multisampled: false, sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2 },
        count: None,
    };
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("tela"),
        entries: &[
            texture(0),
            texture(1),
            wgpu::BindGroupLayoutEntry { binding: 2, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            },
        ],
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("tela"), bind_group_layouts: &[Some(&layout)], immediate_size: 0 });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("tela"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), buffers: &[], compilation_options: wgpu::PipelineCompilationOptions::default() },
        primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some(if rs.target_format.is_srgb() { "fs_linear" } else { "fs" }),
            targets: &[Some(wgpu::ColorTargetState { format: rs.target_format, blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING), write_mask: wgpu::ColorWrites::ALL })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        multiview_mask: None,
        cache: None,
    });
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("tela"),
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });
    rs.renderer.write().callback_resources.insert(Gpu { pipeline, layout, sampler, entries: HashMap::new() });
}

/// Desenha a tela em `rect` (já no formato do vídeo), com cantos de raio `radius`.
pub fn show(ui: &egui::Ui, slot: &Arc<VideoSlot>, rect: Rect, radius: f32) {
    slot.mark_shown();
    ui.painter().add(egui_wgpu::Callback::new_paint_callback(rect, Paint { slot: slot.clone(), rect, radius }));
}

struct Paint {
    slot: Arc<VideoSlot>,
    rect: Rect,
    radius: f32,
}

impl Paint {
    fn key(&self) -> usize {
        Arc::as_ptr(&self.slot) as usize
    }
}

fn entry(device: &wgpu::Device, gpu: &Gpu, slot: &Arc<VideoSlot>, (w, h): (u32, u32)) -> Entry {
    let texture = |label, width, height, format| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        })
    };
    let y = texture("tela-y", w, h, wgpu::TextureFormat::R8Unorm);
    let uv = texture("tela-uv", w.div_ceil(2), h.div_ceil(2), wgpu::TextureFormat::Rg8Unorm);
    let uniform = device.create_buffer(&wgpu::BufferDescriptor { label: Some("tela"), size: 32, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
    let (yv, uvv) = (y.create_view(&Default::default()), uv.create_view(&Default::default()));
    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("tela"),
        layout: &gpu.layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&yv) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&uvv) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&gpu.sampler) },
            wgpu::BindGroupEntry { binding: 3, resource: uniform.as_entire_binding() },
        ],
    });
    Entry { slot: Arc::downgrade(slot), size: (w, h), y, uv, uniform, bind }
}

fn upload(queue: &wgpu::Queue, texture: &wgpu::Texture, data: &[u8], width: u32, height: u32, bytes_per_pixel: u32) {
    queue.write_texture(
        wgpu::TexelCopyTextureInfo { texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        data,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(width * bytes_per_pixel), rows_per_image: Some(height) },
        wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
    );
}

impl CallbackTrait for Paint {
    fn prepare(&self, device: &wgpu::Device, queue: &wgpu::Queue, screen: &ScreenDescriptor, _: &mut wgpu::CommandEncoder, res: &mut CallbackResources) -> Vec<wgpu::CommandBuffer> {
        let Some(gpu) = res.get_mut::<Gpu>() else { return vec![] };
        // telas que ninguém mais assiste liberam a memória da GPU
        gpu.entries.retain(|_, e| e.slot.strong_count() > 0);
        let key = self.key();
        {
            let mut s = self.slot.lock();
            if s.fresh {
                s.fresh = false;
                if let Some(f) = &s.frame {
                    let size = (f.width as u32, f.height as u32);
                    if gpu.entries.get(&key).is_none_or(|e| e.size != size) {
                        let e = entry(device, gpu, &self.slot, size);
                        gpu.entries.insert(key, e);
                    }
                    let e = &gpu.entries[&key];
                    upload(queue, &e.y, &f.y, size.0, size.1, 1);
                    upload(queue, &e.uv, &f.uv, size.0.div_ceil(2), size.1.div_ceil(2), 2);
                }
            }
        }
        if let Some(e) = gpu.entries.get(&key) {
            // o egui corta a área de desenho na borda da janela: o shader recebe o pedaço
            // visível do vídeo para a imagem não esticar
            let ppp = screen.pixels_per_point;
            let full = [self.rect.min.x * ppp, self.rect.min.y * ppp, self.rect.max.x * ppp, self.rect.max.y * ppp];
            let (sw, sh) = (screen.size_in_pixels[0] as f32, screen.size_in_pixels[1] as f32);
            let left = full[0].round().clamp(0.0, sw);
            let top = full[1].round().clamp(0.0, sh);
            let right = full[2].round().clamp(left, sw);
            let bottom = full[3].round().clamp(top, sh);
            let (w, h) = ((full[2] - full[0]).max(1.0), (full[3] - full[1]).max(1.0));
            let values = [w, h, (left - full[0]) / w, (top - full[1]) / h, (right - full[0]) / w, (bottom - full[1]) / h, self.radius * ppp, 0.0];
            let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
            queue.write_buffer(&e.uniform, 0, &bytes);
        }
        vec![]
    }

    fn paint(&self, _: egui::PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, res: &CallbackResources) {
        let Some(gpu) = res.get::<Gpu>() else { return };
        let Some(e) = gpu.entries.get(&self.key()) else { return };
        pass.set_pipeline(&gpu.pipeline);
        pass.set_bind_group(0, &e.bind, &[]);
        pass.draw(0..4, 0..1);
    }
}
