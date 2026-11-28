//! Vulkan device and frame preparation. No native window handles cross threads.
use crate::video::{DisplayMode, HdrTransform, VideoFrame};
use anyhow::{Result, ensure};
use std::sync::Mutex;
use wgpu::{util::DeviceExt, *};

pub(super) struct Setup {
    pub instance: Instance,
    pub adapter: Adapter,
    pub device: Device,
    pub queue: Queue,
    pub canvas: ShaderModule,
}

pub(super) struct Renderer {
    pub surface: Setup,
    compute: ComputePipeline,
    curves: Buffer,
    source_buffer: Mutex<Option<Buffer>>,
}

pub(super) struct PreparedTexture(Texture);
impl PreparedTexture {
    pub(super) fn retained(&self) -> &Texture {
        &self.0
    }
    pub(super) fn into_inner(self) -> Texture {
        self.0
    }
}

pub(super) fn checked<T>(device: &Device, body: impl FnOnce() -> T) -> Result<T> {
    let oom = device.push_error_scope(ErrorFilter::OutOfMemory);
    let internal = device.push_error_scope(ErrorFilter::Internal);
    let validation = device.push_error_scope(ErrorFilter::Validation);
    let result = body();
    let errors = [validation, internal, oom].map(|scope| pollster::block_on(scope.pop()));
    if let Some(error) = errors.into_iter().flatten().next() {
        anyhow::bail!("wgpu HDR: {error}");
    }
    Ok(result)
}

impl Renderer {
    pub(super) fn new() -> Result<Self> {
        let instance = Instance::new(InstanceDescriptor {
            backends: Backends::VULKAN,
            ..InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
            power_preference: PowerPreference::None,
            ..Default::default()
        }))?;
        let limits = adapter.limits();
        let (device, queue) = super::vulkan_hdr_metadata::request_device(
            &adapter,
            &DeviceDescriptor {
                label: Some("vside HDR"),
                // A packed RGB32F UHD frame alone is ~95 MiB.
                required_limits: Limits {
                    max_texture_dimension_2d: limits.max_texture_dimension_2d.min(16384),
                    max_storage_buffer_binding_size: limits
                        .max_storage_buffer_binding_size
                        .min(256 * 1024 * 1024),
                    max_buffer_size: limits.max_buffer_size.min(256 * 1024 * 1024),
                    ..Limits::default()
                },
                ..Default::default()
            },
        )?;
        let (compute, canvas, curves) = checked(&device, || {
            let shader = device.create_shader_module(include_wgsl!("hdr.wgsl"));
            let compute = device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some("HDR frame conversion"),
                layout: None,
                module: &shader,
                entry_point: Some("prepare"),
                compilation_options: Default::default(),
                cache: None,
            });
            let canvas = device.create_shader_module(include_wgsl!("canvas.wgsl"));
            let tables: Vec<f32> = HdrTransform::lookup_tables()
                .into_iter()
                .flatten()
                .collect();
            let curves = device.create_buffer_init(&util::BufferInitDescriptor {
                label: Some("HDR transfer curves"),
                contents: bytemuck::cast_slice(&tables),
                usage: BufferUsages::STORAGE,
            });
            (compute, canvas, curves)
        })?;
        Ok(Self {
            surface: Setup {
                instance,
                adapter,
                device,
                queue,
                canvas,
            },
            compute,
            curves,
            source_buffer: Mutex::new(None),
        })
    }

    pub(super) fn prepare_texture(
        &self,
        frame: &VideoFrame,
        mode: DisplayMode,
        headroom: f64,
    ) -> Result<PreparedTexture> {
        let intent = HdrTransform::for_mode(frame, mode, headroom)?;
        let Setup { device, queue, .. } = &self.surface;
        let (width, height) = frame.dimensions();
        let limits = device.limits();
        let bytes = bytemuck::cast_slice(frame.rgb());
        ensure!(
            width > 0
                && height > 0
                && width <= limits.max_texture_dimension_2d
                && height <= limits.max_texture_dimension_2d
                && bytes.len() as u64 <= limits.max_storage_buffer_binding_size
                && bytes.len() as u64 <= limits.max_buffer_size,
            "Frame exceeds wgpu HDR limits"
        );
        // Serialize writes and compute submissions that share this buffer.
        // Queue ordering keeps each dispatch ahead of the next frame's upload.
        let mut cached = self.source_buffer.lock().unwrap_or_else(|e| e.into_inner());
        let source = cached
            .take()
            .filter(|source| source.size() == bytes.len() as u64);
        let (texture, source) = checked(device, || {
            let source = source.unwrap_or_else(|| {
                device.create_buffer(&BufferDescriptor {
                    label: Some("HDR source RGB"),
                    size: bytes.len() as u64,
                    usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            });
            queue.write_buffer(&source, 0, bytes);
            let uniform = device.create_buffer_init(&util::BufferInitDescriptor {
                label: Some("HDR intent"),
                contents: bytemuck::bytes_of(&intent.uniforms(width, height)),
                usage: BufferUsages::UNIFORM,
            });
            let usage = TextureUsages::STORAGE_BINDING | TextureUsages::TEXTURE_BINDING;
            #[cfg(test)]
            let usage = usage | TextureUsages::COPY_SRC;
            let texture = device.create_texture(&TextureDescriptor {
                label: Some("Linear Display P3 preview"),
                size: Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba16Float,
                usage,
                view_formats: &[],
            });
            let view = texture.create_view(&Default::default());
            let bind = device.create_bind_group(&BindGroupDescriptor {
                label: None,
                layout: &self.compute.get_bind_group_layout(0),
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: source.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: uniform.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: self.curves.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 3,
                        resource: BindingResource::TextureView(&view),
                    },
                ],
            });
            let mut commands = device.create_command_encoder(&Default::default());
            {
                let mut pass = commands.begin_compute_pass(&Default::default());
                pass.set_pipeline(&self.compute);
                pass.set_bind_group(0, &bind, &[]);
                pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
            }
            // Canvas submissions on this same queue see the finished texture.
            queue.submit([commands.finish()]);
            (texture, source)
        })?;
        *cached = Some(source);
        Ok(PreparedTexture(texture))
    }
}

#[cfg(test)]
#[test]
fn linux_hdr_shaders_parse_and_validate() {
    for shader in [include_str!("hdr.wgsl"), include_str!("canvas.wgsl")] {
        let module = naga::front::wgsl::parse_str(shader)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(shader)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{}", e.emit_to_string(shader)));
    }
}
