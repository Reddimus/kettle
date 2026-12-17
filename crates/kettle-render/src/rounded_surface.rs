//! Bounded filled and stroked rounded surfaces for ordered UI layers.
use crate::upload::{RetainedBytes, UploadCounters, UploadCounts, write_buffer_if_changed};
use bytemuck::{Pod, Zeroable};
/// `params.z` mode that rounds only the surface's top corners (leaving bottom
/// corners square), used by fullscreen modal scrims inside rounded CSD frames.
pub(crate) const SHAPE_TOP_ROUNDED: f32 = 5.0;
/// Fade the fill inward from the edge over `params.y` pixels.
pub(crate) const SHAPE_SHADOW: f32 = 6.0;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct RoundedSurface {
    pub pos: [f32; 2],
    pub size: [f32; 2],
    pub fill: [f32; 4],
    pub stroke: [f32; 4],
    pub params: [f32; 4],
}
/// The surfaces a layer draws a frame unless it asks for another limit.
pub(crate) const DEFAULT_CAPACITY: usize = 128;

/// Hard upper bound on rounded surfaces uploaded per pass so pathological
/// scenes fail bounded rather than allocating unbounded GPU/CPU buffers.
pub(crate) const MAX_CAPACITY: usize = 4096;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Screen {
    size: [f32; 2],
    _pad: [f32; 2],
}
const SHADER: &str = r#"
struct Screen { size:vec2<f32>, pad:vec2<f32> };
@group(0) @binding(0) var<uniform> screen:Screen;
struct Out {
 @builtin(position) clip:vec4<f32>,
 @location(0) local:vec2<f32>,
 @location(1) size:vec2<f32>,
 @location(2) fill:vec4<f32>,
 @location(3) stroke:vec4<f32>,
 @location(4) params:vec4<f32>,
};
@vertex fn vs(@builtin(vertex_index) vi:u32,@location(0) pos:vec2<f32>,@location(1) size:vec2<f32>,@location(2) fill:vec4<f32>,@location(3) stroke:vec4<f32>,@location(4) params:vec4<f32>) -> Out {
 var corners=array<vec2<f32>,4>(vec2<f32>(0.0,0.0),vec2<f32>(1.0,0.0),vec2<f32>(0.0,1.0),vec2<f32>(1.0,1.0));
 let local=corners[vi]*size;
 let px=pos+local;
 var out:Out;
 out.clip=vec4<f32>(px.x/screen.size.x*2.0-1.0,1.0-px.y/screen.size.y*2.0,0.0,1.0);
 out.local=local; out.size=size; out.fill=fill; out.stroke=stroke; out.params=params;
 return out;
}
fn linear(c:vec3<f32>) -> vec3<f32> {
 return select(c/12.92,pow((c+vec3<f32>(0.055))/vec3<f32>(1.055),vec3<f32>(2.4)),c>vec3<f32>(0.04045));
}
@fragment fn fs(in:Out) -> @location(0) vec4<f32> {
 let max_radius=clamp(in.params.x,0.0,min(in.size.x,in.size.y)*0.5);
 let radius=select(max_radius,0.0,in.params.z==5.0 && in.local.y>in.size.y*0.5);
 let q=abs(in.local-in.size*0.5)-(in.size*0.5-vec2<f32>(radius));
 var distance=length(max(q,vec2<f32>(0.0)))+min(max(q.x,q.y),0.0)-radius;
 let p=(in.local-in.size*0.5)/(in.size*0.5);
 if in.params.z == 1.0 {
  // Play is vertically centered with a small rightward optical offset.
  distance=max(-p.x-0.5416667,p.x+abs(p.y)*1.7777778-0.7916667)*min(in.size.x,in.size.y)*0.5;
 } else if in.params.z == 2.0 {
  // Four fullscreen corners, each an L with a transparent center.
  let a=abs(p);
  distance=max(max(a.x,a.y)-0.85,max(0.4-min(a.x,a.y),0.65-max(a.x,a.y)))*min(in.size.x,in.size.y)*0.5;
 } else if in.params.z == 3.0 {
  // Speaker body plus sound wave, or diagonal mute stroke.
  let body=max(max(abs(p.x+0.45)-0.25,abs(p.y)-0.3),-p.x-0.8);
  let cone=max(abs(p.x+0.15)-0.3,abs(p.y)-(p.x+0.8));
  var sound=max(abs(length(p-vec2<f32>(-0.25,0.0))-0.95)-0.07,0.35-p.x);
  if in.params.w == 1.0 {
   sound=max(abs(p.x+p.y)-0.09,max(abs(p.x),abs(p.y))-0.85);
  }
  distance=min(min(body,cone),sound)*min(in.size.x,in.size.y)*0.5;
 }
 let aa=max(fwidth(distance)*0.5,0.25);
 let outer=1.0-smoothstep(-aa,aa,distance);
 var inner=1.0-smoothstep(-aa,aa,distance+max(in.params.y,0.0));
 if in.params.z == 6.0 {
  inner=1.0-smoothstep(-in.params.y,0.0,distance);
 }
 let opacity=select(1.0,in.params.w,in.params.z==4.0);
 let fa=in.fill.a*inner*opacity;
 let sa=in.stroke.a*max(outer-inner,0.0);
 return vec4<f32>(linear(in.fill.rgb)*fa+linear(in.stroke.rgb)*sa,fa+sa);
}
"#;
pub struct RoundedSurfacePipeline {
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    screen_buf: wgpu::Buffer,
    instances: wgpu::Buffer,
    capacity: usize,
    count: u32,
    screen_held: RetainedBytes,
    instances_held: RetainedBytes,
    counters: UploadCounters,
}

impl RoundedSurfacePipeline {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        Self::with_capacity(device, format, DEFAULT_CAPACITY)
    }

    /// A pipeline that draws at most `capacity` surfaces a frame.
    pub fn with_capacity(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        capacity: usize,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("kettle-rounded-surface"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let screen_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("kettle-rounded-surface-screen"),
            size: std::mem::size_of::<Screen>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("kettle-rounded-surface-bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("kettle-rounded-surface-bg"),
            layout: &bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: screen_buf.as_entire_binding(),
            }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("kettle-rounded-surface-layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("kettle-rounded-surface-pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<RoundedSurface>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4],
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let instances = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("kettle-rounded-surface-instances"),
            size: (capacity * std::mem::size_of::<RoundedSurface>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            pipeline,
            bind_group,
            screen_buf,
            instances,
            capacity,
            count: 0,
            screen_held: RetainedBytes::default(),
            instances_held: RetainedBytes::default(),
            counters: UploadCounters::default(),
        }
    }

    pub(crate) fn upload_counts(&self) -> UploadCounts {
        self.counters.snapshot()
    }

    /// The drawn instances, read from the retained upload copy.
    pub(crate) fn uploaded(&self) -> Option<impl Iterator<Item = RoundedSurface> + '_> {
        const SIZE: usize = std::mem::size_of::<RoundedSurface>();
        let bytes = self
            .instances_held
            .bytes()
            .get(..self.count as usize * SIZE)?;
        let (records, _) = bytes.as_chunks::<SIZE>();
        Some(
            records
                .iter()
                .map(|record| bytemuck::pod_read_unaligned(record)),
        )
    }

    pub fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen: [f32; 2],
        data: &[RoundedSurface],
    ) {
        write_buffer_if_changed(
            queue,
            &self.screen_buf,
            &mut self.screen_held,
            bytemuck::bytes_of(&Screen {
                size: screen,
                _pad: [0.0; 2],
            }),
            &self.counters,
        );
        if data.len() > MAX_CAPACITY {
            log::warn!(
                "rounded surface budget exceeded ({} > {MAX_CAPACITY}); skipping frame",
                data.len()
            );
            self.count = 0;
            return;
        }
        if data.len() > self.capacity {
            let grown = data.len().next_power_of_two().min(MAX_CAPACITY);
            let bytes = grown
                .checked_mul(std::mem::size_of::<RoundedSurface>())
                .and_then(|n| u64::try_from(n).ok());
            let Some(size) = bytes else {
                log::warn!("rounded surface buffer size overflow; skipping frame");
                self.count = 0;
                return;
            };
            self.instances = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("kettle-rounded-surface-instances"),
                size,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.capacity = grown;
            self.instances_held.invalidate();
        }
        write_buffer_if_changed(
            queue,
            &self.instances,
            &mut self.instances_held,
            bytemuck::cast_slice(data),
            &self.counters,
        );
        self.count = u32::try_from(data.len()).unwrap_or_else(|_| {
            log::warn!(
                "rounded surface instance count {} exceeds u32; skipping upload",
                data.len()
            );
            0
        });
    }

    pub fn draw_range(&self, pass: &mut wgpu::RenderPass<'_>, range: std::ops::Range<u32>) {
        let start = range.start.min(self.count);
        let end = range.end.min(self.count);
        if start >= end {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_vertex_buffer(0, self.instances.slice(..));
        pass.draw(0..4, start..end);
    }
}
