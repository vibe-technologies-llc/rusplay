use rusplay_core::{Matrix3, Resolution};
use wgpu::util::DeviceExt;

use super::LINEAR_FORMAT;

const SHADER: &str = include_str!("place.wgsl");
const WORKGROUP_SIDE: u32 = 8;
const PARAMS_BYTES: u64 = 16;
const CONVERSION_BYTES: u64 = 48;

pub(crate) struct Canvas {
    pub resolution: Resolution,
    pub origins: Vec<(u32, u32)>,
    pub view: wgpu::TextureView,
}

impl Canvas {
    pub(crate) fn new(device: &wgpu::Device, resolution: Resolution) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rusplay-host-canvas"),
            size: wgpu::Extent3d {
                width: resolution.width,
                height: resolution.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: LINEAR_FORMAT,
            usage: wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });

        Self {
            resolution,
            origins: Vec::new(),
            view: texture.create_view(&wgpu::TextureViewDescriptor::default()),
        }
    }

    pub(crate) fn clear_if_moved(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        origins: &[(u32, u32)],
    ) {
        if self.origins == origins {
            return;
        }

        drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("rusplay-host-canvas-clear"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        }));
        self.origins = origins.to_vec();
    }
}

pub(crate) struct Placement<'a> {
    pub display: usize,
    pub source: &'a wgpu::TextureView,
    pub origin: (u32, u32),
    pub size: Resolution,
    pub conversion: Option<&'a PlaceConversion>,
}

pub(crate) struct PlaceConversion {
    group: wgpu::BindGroup,
}

struct ConvertingPipeline {
    pipeline: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
}

pub(crate) struct Placer {
    module: wgpu::ShaderModule,
    pipeline: wgpu::ComputePipeline,
    converting: Option<ConvertingPipeline>,
    layout: wgpu::BindGroupLayout,
    params: Vec<wgpu::Buffer>,
}

impl Placer {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rusplay-host-place"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rusplay-host-place"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: LINEAR_FORMAT,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
                uniform_entry(2, PARAMS_BYTES),
            ],
        });

        let pipeline = create_pipeline(device, &module, "place", &[Some(&layout)]);

        Self {
            module,
            pipeline,
            converting: None,
            layout,
            params: Vec::new(),
        }
    }

    pub(crate) fn conversion(
        &mut self,
        device: &wgpu::Device,
        matrix: &Matrix3,
    ) -> PlaceConversion {
        let converting = self.converting.get_or_insert_with(|| {
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("rusplay-host-place-conversion"),
                entries: &[uniform_entry(0, CONVERSION_BYTES)],
            });

            ConvertingPipeline {
                pipeline: create_pipeline(
                    device,
                    &self.module,
                    "place_converted",
                    &[Some(&self.layout), Some(&layout)],
                ),
                layout,
            }
        });
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("rusplay-host-place-conversion"),
            contents: &matrix_bytes(matrix),
            usage: wgpu::BufferUsages::UNIFORM,
        });

        PlaceConversion {
            group: device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("rusplay-host-place-conversion"),
                layout: &converting.layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                }],
            }),
        }
    }

    pub(crate) fn encode(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        canvas: &wgpu::TextureView,
        placement: &Placement<'_>,
    ) {
        let Placement {
            display,
            source,
            origin,
            size,
            conversion,
        } = *placement;

        while self.params.len() <= display {
            self.params
                .push(device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("rusplay-host-place-params"),
                    size: PARAMS_BYTES,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
        }

        let params = &self.params[display];
        let words = [origin.0, origin.1, size.width, size.height];
        let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();

        queue.write_buffer(params, 0, &bytes);

        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rusplay-host-place"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(source),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(canvas),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: params.as_entire_binding(),
                },
            ],
        });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("rusplay-host-place"),
            timestamp_writes: None,
        });

        match conversion.zip(self.converting.as_ref()) {
            Some((conversion, converting)) => {
                pass.set_pipeline(&converting.pipeline);
                pass.set_bind_group(1, &conversion.group, &[]);
            }

            None => pass.set_pipeline(&self.pipeline),
        }

        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(
            size.width.div_ceil(WORKGROUP_SIDE),
            size.height.div_ceil(WORKGROUP_SIDE),
            1,
        );
    }
}

fn uniform_entry(binding: u32, bytes: u64) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(bytes),
        },
        count: None,
    }
}

fn create_pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    entry_point: &str,
    layouts: &[Option<&wgpu::BindGroupLayout>],
) -> wgpu::ComputePipeline {
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("rusplay-host-place"),
        bind_group_layouts: layouts,
        immediate_size: 0,
    });

    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("rusplay-host-place"),
        layout: Some(&layout),
        module,
        entry_point: Some(entry_point),
        compilation_options: wgpu::PipelineCompilationOptions::default(),
        cache: None,
    })
}

fn matrix_bytes(matrix: &Matrix3) -> Vec<u8> {
    matrix
        .rows()
        .iter()
        .flat_map(|[red, green, blue]| [*red, *green, *blue, 0.0])
        .flat_map(|value| {
            #[allow(clippy::cast_possible_truncation)]
            let narrowed = value as f32;
            narrowed.to_ne_bytes()
        })
        .collect()
}
