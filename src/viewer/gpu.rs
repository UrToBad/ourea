use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};
use wgpu::util::DeviceExt;
use winit::dpi::PhysicalSize;
use winit::window::Window;

use super::camera::Camera;
use super::daylight::Daylight;
use super::layers::{self, MIP_LEVELS};
use super::mesh::{ChunkMesh, Mesh, Vertex};
use super::panel::Picture;
use super::shadows::{self, Bounds, CASCADES, MAP_SIZE};
use crate::textures::TILE;

const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniforms {
    view_projection: [[f32; 4]; 4],
    view_directions: [[f32; 4]; 4],
    camera_position: [f32; 4],
    towards_sun: [f32; 4],
    towards_light: [f32; 4],
    direct_light: [f32; 4],
    sky_light: [f32; 4],
    block_light: [f32; 4],
    zenith: [f32; 4],
    horizon: [f32; 4],
    sun_glow: [f32; 4],
    cascades: [[[f32; 4]; 4]; CASCADES],
    cascade_sizes: [[f32; 4]; CASCADES],
}

struct GpuMesh {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    index_count: u32,
    bounds: Bounds,
}

/// A picture of the world from the sun, for what the camera sees up to some distance.
struct ShadowMap {
    view: wgpu::TextureView,
    view_projection: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    /// The one its picture was drawn with: it serves until that changes.
    drawn: Option<Mat4>,
}

/// The panel over the view, in its own pixels.
struct Panel {
    bind_group: wgpu::BindGroup,
    width: u32,
    height: u32,
}

/// Size of a pixel of the panel and its distance to the window's corner, on a screen at 100%.
const PANEL_SCALE: f64 = 2.0;
const PANEL_MARGIN: f64 = 12.0;

pub struct Gpu {
    pub window: Arc<Window>,
    pub adapter_name: String,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    depth: wgpu::TextureView,
    opaque_pipeline: wgpu::RenderPipeline,
    water_pipeline: wgpu::RenderPipeline,
    sky_pipeline: wgpu::RenderPipeline,
    shadow_pipeline: wgpu::RenderPipeline,
    /// One for each cascade; empty when shadows are off.
    shadow_maps: Vec<ShadowMap>,
    panel_pipeline: wgpu::RenderPipeline,
    panel: Option<Panel>,
    uniforms: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    opaque_meshes: Vec<GpuMesh>,
    water_meshes: Vec<GpuMesh>,
    world: Bounds,
    fog_distance: f32,
}

impl Gpu {
    /// `texture_layers` are the textures' pixels, in the order of the vertices' layers.
    pub async fn new(
        window: Arc<Window>,
        meshes: &[ChunkMesh],
        texture_layers: &[Vec<u8>],
        fog_distance: f32,
        with_shadows: bool,
    ) -> Result<Gpu> {
        let instance = wgpu::Instance::default();
        let surface = instance.create_surface(window.clone()).context("creating the window surface")?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
            })
            .await
            .context("no compatible graphics card")?;
        let adapter_name = adapter.get_info().name;
        let required_limits = wgpu::Limits {
            max_texture_array_layers: adapter.limits().max_texture_array_layers,
            ..Default::default()
        };
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor { label: Some("ourea"), required_limits, ..Default::default() })
            .await
            .context("opening the graphics card")?;

        // The shader outputs linear colours, so the surface must be sRGB.
        let capabilities = surface.get_capabilities(&adapter);
        let format = capabilities.formats.iter().copied().find(|f| f.is_srgb()).unwrap_or(capabilities.formats[0]);
        let size = window.inner_size();
        let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | (capabilities.usages & wgpu::TextureUsages::COPY_SRC);
        let config = wgpu::SurfaceConfiguration {
            usage,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::AutoVsync,
            desired_maximum_frame_latency: 2,
            alpha_mode: capabilities.alpha_modes[0],
            view_formats: vec![],
        };
        surface.configure(&device, &config);
        let depth = create_depth_view(&device, &config);

        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("uniforms"),
            size: std::mem::size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let textures = create_texture_array(&device, &queue, texture_layers);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("blocks"),
            // Sharp pixels up close, smooth mipmaps in the distance.
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let shadow_texture = create_shadow_texture(&device, with_shadows);
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("shadows"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let bind_group_layout = create_layout(
            &device,
            "blocks",
            &[
                UNIFORM_BUFFER,
                texture_array(wgpu::TextureSampleType::Float { filterable: true }),
                wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                texture_array(wgpu::TextureSampleType::Depth),
                wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
            ],
        );
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("blocks"),
            layout: &bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&textures) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&sampler) },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&view_layers(&shadow_texture, 0, CASCADES)),
                },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(&shadow_sampler) },
            ],
        });

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("blocks"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("blocks"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });
        let vertex_buffers = [wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2, 2 => Uint32, 3 => Unorm8x4, 4 => Unorm8x4],
        }];
        let create_pipeline = |[vertex_entry, fragment_entry]: [&str; 2], blend: Option<wgpu::BlendState>, writes_depth: bool| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fragment_entry),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vertex_entry),
                    compilation_options: Default::default(),
                    // The sky makes up its own triangle.
                    buffers: if vertex_entry == "vs_main" { &vertex_buffers } else { &[] },
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fragment_entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })],
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    // Faces are not wound consistently.
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: writes_depth,
                    depth_compare: wgpu::CompareFunction::LessEqual,
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                multiview: None,
                cache: None,
            })
        };
        let opaque_pipeline = create_pipeline(["vs_main", "fs_main"], None, true);
        let water_pipeline = create_pipeline(["vs_main", "fs_water"], Some(wgpu::BlendState::ALPHA_BLENDING), false);
        let sky_pipeline = create_pipeline(["vs_sky", "fs_sky"], None, false);

        let shadow_layout = create_layout(
            &device,
            "shadows",
            &[
                UNIFORM_BUFFER,
                texture_array(wgpu::TextureSampleType::Float { filterable: true }),
                wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            ],
        );
        let shadow_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("shadows"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shadow.wgsl").into()),
        });
        let shadow_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shadows"),
            layout: Some(&device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("shadows"),
                bind_group_layouts: &[&shadow_layout],
                push_constant_ranges: &[],
            })),
            vertex: wgpu::VertexState {
                module: &shadow_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &vertex_buffers,
            },
            fragment: Some(wgpu::FragmentState {
                module: &shadow_shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[],
            }),
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: true,
                depth_compare: wgpu::CompareFunction::Less,
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            multiview: None,
            cache: None,
        });
        let shadow_maps = (0..if with_shadows { CASCADES } else { 0 })
            .map(|index| {
                let view_projection = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("shadows"),
                    size: std::mem::size_of::<Mat4>() as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("shadows"),
                    layout: &shadow_layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: view_projection.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&textures) },
                        wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&sampler) },
                    ],
                });
                ShadowMap { view: view_layers(&shadow_texture, index, 1), view_projection, bind_group, drawn: None }
            })
            .collect();
        let panel_pipeline = create_panel_pipeline(&device, format);

        let upload = |mesh: &Mesh| GpuMesh {
            vertices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("vertices"),
                contents: bytemuck::cast_slice(&mesh.vertices),
                usage: wgpu::BufferUsages::VERTEX,
            }),
            indices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("indices"),
                contents: bytemuck::cast_slice(&mesh.indices),
                usage: wgpu::BufferUsages::INDEX,
            }),
            index_count: mesh.indices.len() as u32,
            bounds: Bounds::around(mesh.vertices.iter().map(|vertex| Vec3::from(vertex.position))),
        };
        let opaque_meshes: Vec<GpuMesh> =
            meshes.iter().filter(|m| !m.opaque.is_empty()).map(|m| upload(&m.opaque)).collect();
        let water_meshes: Vec<GpuMesh> =
            meshes.iter().filter(|m| !m.water.is_empty()).map(|m| upload(&m.water)).collect();
        let world = opaque_meshes.iter().chain(&water_meshes).fold(Bounds::EMPTY, |all, mesh| all.union(mesh.bounds));

        Ok(Gpu {
            window,
            adapter_name,
            surface,
            device,
            queue,
            config,
            depth,
            opaque_pipeline,
            water_pipeline,
            sky_pipeline,
            shadow_pipeline,
            shadow_maps,
            panel_pipeline,
            panel: None,
            uniforms,
            bind_group,
            opaque_meshes,
            water_meshes,
            world,
            fog_distance,
        })
    }

    pub fn resize(&mut self, size: PhysicalSize<u32>) {
        if size.width == 0 || size.height == 0 {
            return;
        }
        self.config.width = size.width;
        self.config.height = size.height;
        self.surface.configure(&self.device, &self.config);
        self.depth = create_depth_view(&self.device, &self.config);
    }

    /// What to show over the view from now on.
    pub fn set_panel(&mut self, picture: Option<&Picture>) {
        self.panel = picture.map(|picture| {
            let (width, height) = (picture.width as u32, picture.height as u32);
            let texture = self.device.create_texture_with_data(
                &self.queue,
                &wgpu::TextureDescriptor {
                    label: Some("panel"),
                    size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8UnormSrgb,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                &picture.rgba,
            );
            let view = texture.create_view(&Default::default());
            let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("panel"),
                layout: &self.panel_pipeline.get_bind_group_layout(0),
                entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) }],
            });
            Panel { bind_group, width, height }
        });
    }

    /// With `screenshot`, the frame is also saved there as a PNG, without the panel.
    pub fn render(&mut self, camera: &Camera, daylight: &Daylight, screenshot: Option<&Path>) -> Result<()> {
        let frame = match self.surface.get_current_texture() {
            Ok(frame) => frame,
            Err(error) => {
                if matches!(error, wgpu::SurfaceError::Outdated | wgpu::SurfaceError::Lost) {
                    self.surface.configure(&self.device, &self.config);
                }
                if screenshot.is_some() {
                    bail!("frame not drawn ({error}), retrying");
                }
                return Ok(());
            }
        };
        let view = frame.texture.create_view(&Default::default());

        let aspect = self.config.width as f32 / self.config.height as f32;
        let far = self.fog_distance * 1.5;
        let view_projection = camera.view_projection(aspect, far);
        let cascades = shadows::cascades(camera, aspect, self.fog_distance, self.world, daylight.towards_light);
        let has_shadows = if self.shadow_maps.is_empty() { 0.0 } else { 1.0 };
        let uniforms = Uniforms {
            view_projection: view_projection.to_cols_array_2d(),
            view_directions: camera.view_directions(aspect, far).to_cols_array_2d(),
            camera_position: camera.position.extend(self.fog_distance).to_array(),
            towards_sun: daylight.towards_sun.extend(daylight.glow).to_array(),
            towards_light: daylight.towards_light.extend(daylight.stars).to_array(),
            direct_light: daylight.direct_light.extend(has_shadows).to_array(),
            sky_light: daylight.sky_light.extend(0.0).to_array(),
            block_light: daylight.block_light.extend(0.0).to_array(),
            zenith: daylight.zenith.extend(0.0).to_array(),
            horizon: daylight.horizon.extend(0.0).to_array(),
            sun_glow: daylight.sun_glow.extend(0.0).to_array(),
            cascades: cascades.map(|cascade| cascade.view_projection.to_cols_array_2d()),
            cascade_sizes: cascades.map(|cascade| [cascade.texel, cascade.depth, 0.0, 0.0]),
        };
        self.queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&uniforms));

        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.draw_shadow_maps(&mut encoder, &cascades.map(|cascade| cascade.view_projection));
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("world"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.set_pipeline(&self.opaque_pipeline);
            draw_in_view(&mut pass, &self.opaque_meshes, &view_projection);
            pass.set_pipeline(&self.sky_pipeline);
            pass.draw(0..3, 0..1);
            // Water is see-through, so it goes after everything it may cover.
            pass.set_pipeline(&self.water_pipeline);
            draw_in_view(&mut pass, &self.water_meshes, &view_projection);
        }

        if let Some(panel) = self.panel.as_ref().filter(|_| screenshot.is_none()) {
            self.draw_panel(&mut encoder, &view, panel);
        }

        let readback = match screenshot {
            Some(_) if !self.config.usage.contains(wgpu::TextureUsages::COPY_SRC) => {
                bail!("this graphics card cannot copy the screen back")
            }
            Some(_) => Some(self.copy_to_readback_buffer(&mut encoder, &frame.texture)),
            None => None,
        };

        self.queue.submit(std::iter::once(encoder.finish()));
        self.window.pre_present_notify();
        frame.present();

        match (screenshot, readback) {
            (Some(path), Some(readback)) => self.save_png(path, readback),
            _ => Ok(()),
        }
    }

    /// In the top left corner, smaller in a small window, and left out if there is no room at all.
    fn draw_panel(&self, encoder: &mut wgpu::CommandEncoder, view: &wgpu::TextureView, panel: &Panel) {
        let screen_scale = self.window.scale_factor();
        let margin = (PANEL_MARGIN * screen_scale).round() as u32;
        let room = (self.config.width.saturating_sub(2 * margin) / panel.width)
            .min(self.config.height.saturating_sub(2 * margin) / panel.height);
        // Whole pixels, so that letters stay sharp.
        let scale = ((PANEL_SCALE * screen_scale).round() as u32).min(room);
        if scale == 0 {
            return;
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("panel"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        });
        let (left, width, height) = (margin as f32, (panel.width * scale) as f32, (panel.height * scale) as f32);
        pass.set_viewport(left, left, width, height, 0.0, 1.0);
        pass.set_pipeline(&self.panel_pipeline);
        pass.set_bind_group(0, &panel.bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Only those whose view changed. Water lets the light through.
    fn draw_shadow_maps(&mut self, encoder: &mut wgpu::CommandEncoder, views: &[Mat4; CASCADES]) {
        for (index, (map, view_projection)) in self.shadow_maps.iter_mut().zip(views).enumerate() {
            // Once a map covers the whole world, the next ones are the same and never read.
            if map.drawn == Some(*view_projection) || (index > 0 && views[index - 1] == *view_projection) {
                continue;
            }
            map.drawn = Some(*view_projection);
            self.queue.write_buffer(&map.view_projection, 0, bytemuck::bytes_of(&view_projection.to_cols_array_2d()));
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("shadows"),
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &map.view,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_pipeline(&self.shadow_pipeline);
            pass.set_bind_group(0, &map.bind_group, &[]);
            draw_in_view(&mut pass, &self.opaque_meshes, view_projection);
        }
    }

    fn copy_to_readback_buffer(&self, encoder: &mut wgpu::CommandEncoder, texture: &wgpu::Texture) -> Readback {
        let (width, height) = (self.config.width, self.config.height);
        let padded_row_bytes =
            (width * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("screenshot"),
            size: padded_row_bytes as u64 * height as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row_bytes),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        );
        Readback { buffer, padded_row_bytes }
    }

    fn save_png(&self, path: &Path, readback: Readback) -> Result<()> {
        let slice = readback.buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        self.device.poll(wgpu::PollType::Wait).context("waiting for the graphics card")?;
        let (width, height) = (self.config.width as usize, self.config.height as usize);
        let is_bgra = matches!(self.config.format, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb);
        let mut rgba = Vec::with_capacity(width * height * 4);
        {
            let data = slice.get_mapped_range();
            for row in data.chunks(readback.padded_row_bytes as usize).take(height) {
                for pixel in row[..width * 4].chunks(4) {
                    let (red, blue) = if is_bgra { (pixel[2], pixel[0]) } else { (pixel[0], pixel[2]) };
                    rgba.extend_from_slice(&[red, pixel[1], blue, 255]);
                }
            }
        }
        readback.buffer.unmap();

        let file = std::fs::File::create(path).with_context(|| format!("creating {}", path.display()))?;
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width as u32, height as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header()?.write_image_data(&rgba)?;
        Ok(())
    }
}

struct Readback {
    buffer: wgpu::Buffer,
    /// Copied rows are padded to a multiple of 256 bytes.
    padded_row_bytes: u32,
}

fn draw_in_view(pass: &mut wgpu::RenderPass, meshes: &[GpuMesh], view_projection: &Mat4) {
    for mesh in meshes.iter().filter(|mesh| mesh.bounds.in_view(view_projection)) {
        pass.set_vertex_buffer(0, mesh.vertices.slice(..));
        pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..mesh.index_count, 0, 0..1);
    }
}

fn create_panel_pipeline(device: &wgpu::Device, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("panel"),
        source: wgpu::ShaderSource::Wgsl(include_str!("panel.wgsl").into()),
    });
    let blend = Some(wgpu::BlendState::ALPHA_BLENDING);
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("panel"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })],
        }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview: None,
        cache: None,
    })
}

const UNIFORM_BUFFER: wgpu::BindingType = wgpu::BindingType::Buffer {
    ty: wgpu::BufferBindingType::Uniform,
    has_dynamic_offset: false,
    min_binding_size: None,
};

const fn texture_array(sample_type: wgpu::TextureSampleType) -> wgpu::BindingType {
    wgpu::BindingType::Texture { sample_type, view_dimension: wgpu::TextureViewDimension::D2Array, multisampled: false }
}

/// `bindings` are numbered in their order.
fn create_layout(device: &wgpu::Device, label: &str, bindings: &[wgpu::BindingType]) -> wgpu::BindGroupLayout {
    let entries: Vec<wgpu::BindGroupLayoutEntry> = (0..)
        .zip(bindings)
        .map(|(binding, &ty)| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty,
            count: None,
        })
        .collect();
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some(label), entries: &entries })
}

/// One layer for each cascade, reduced to a pixel when shadows are off.
fn create_shadow_texture(device: &wgpu::Device, with_shadows: bool) -> wgpu::Texture {
    let size = if with_shadows { MAP_SIZE } else { 1 };
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("shadows"),
        size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: CASCADES as u32 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: DEPTH_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}

fn view_layers(texture: &wgpu::Texture, first: usize, count: usize) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(if count == 1 { wgpu::TextureViewDimension::D2 } else { wgpu::TextureViewDimension::D2Array }),
        base_array_layer: first as u32,
        array_layer_count: Some(count as u32),
        ..Default::default()
    })
}

/// Layers beyond what the GPU can hold are dropped: their blocks show another texture.
fn create_texture_array(device: &wgpu::Device, queue: &wgpu::Queue, layers: &[Vec<u8>]) -> wgpu::TextureView {
    let max_layers = device.limits().max_texture_array_layers as usize;
    if layers.len() > max_layers {
        eprintln!("⚠ {} textures, the graphics card only takes {max_layers}", layers.len());
    }
    let layers = &layers[..layers.len().min(max_layers)];
    let data: Vec<u8> = layers.iter().flat_map(|layer| layers::with_mipmaps(layer)).collect();
    let texture = device.create_texture_with_data(
        queue,
        &wgpu::TextureDescriptor {
            label: Some("blocks"),
            size: wgpu::Extent3d { width: TILE as u32, height: TILE as u32, depth_or_array_layers: layers.len() as u32 },
            mip_level_count: MIP_LEVELS,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        &data,
    );
    texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    })
}

fn create_depth_view(device: &wgpu::Device, config: &wgpu::SurfaceConfiguration) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("depth"),
            size: wgpu::Extent3d { width: config.width, height: config.height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
        .create_view(&Default::default())
}
