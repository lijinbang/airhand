//! 基于 Iced 0.14 `widget::shader` + `wgpu` 的 NV12 远程视频直出渲染器。
//!
//! * 仅在 `FrameSlot::generation()` 变化时通过 `queue.write_texture` 上传 Y/UV 平面；
//! * 在 WGSL 片元着色器中一次性完成 NV12→RGB、等比黑边裁剪与 Unsharp Mask 锐化；
//! * 直接处理视频画布内的鼠标移动、点击与滚轮事件并换算为归一化坐标。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use airhand_controller::input::{self, VideoFit};
use airhand_controller::{ColorSpace, FrameData, FrameSlot, InputEvent, MouseButton};
use bytemuck::{Pod, Zeroable};
use iced::mouse;
use iced::widget::shader::{self, Viewport};
use iced::wgpu;
use iced::Rectangle;

pub const SHADER_SOURCE: &str = include_str!("shaders/remote_video.wgsl");

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct Uniforms {
    pub video_rect: [f32; 4],
    pub texel_size: [f32; 2],
    pub sharpen_strength: f32,
    pub color_mode: u32,
    pub has_frame: u32,
    pub _pad0: u32,
    pub _pad1: u32,
    pub _pad2: u32,
}

/// 视频画布对外发出的输入事件消息。
#[derive(Debug, Clone)]
pub enum VideoInputMessage {
    Events(Vec<InputEvent>),
}

/// Iced `shader::Program` 实现：连接 `FrameSlot` 与鼠标交互。
pub struct RemoteVideoProgram {
    pub frame_slot: Arc<FrameSlot>,
    pub sharpen: f32,
    pub interactive: bool,
    pub stream: u8,
}

impl RemoteVideoProgram {
    pub fn new(frame_slot: Arc<FrameSlot>) -> Self {
        Self {
            frame_slot,
            sharpen: 0.25,
            interactive: false,
            stream: 0,
        }
    }
}

#[derive(Default)]
pub struct VideoInputState {
    last_move_at: Option<Instant>,
    last_norm: Option<(f32, f32)>,
}

impl shader::Program<VideoInputMessage> for RemoteVideoProgram {
    type State = VideoInputState;
    type Primitive = RemoteVideoPrimitive;

    fn draw(
        &self,
        _state: &Self::State,
        _cursor: mouse::Cursor,
        _bounds: Rectangle,
    ) -> Self::Primitive {
        RemoteVideoPrimitive {
            frame_slot: self.frame_slot.clone(),
            sharpen: self.sharpen,
        }
    }

    fn update(
        &self,
        state: &mut Self::State,
        event: &iced::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<shader::Action<VideoInputMessage>> {
        if !self.interactive {
            return None;
        }
        let iced::Event::Mouse(mouse_event) = event else {
            return None;
        };

        let (_, latest) = self.frame_slot.latest();
        let (vid_w, vid_h) = latest
            .as_ref()
            .map(|f| f.dimensions())
            .unwrap_or((1920, 1080));
        let fit = VideoFit::contain(bounds.width, bounds.height, vid_w, vid_h);

        match mouse_event {
            mouse::Event::CursorMoved { .. } => {
                let pos = cursor.position_in(bounds)?;
                let (nx, ny) = fit.to_normalized(pos.x, pos.y)?;
                // 去重 + 轻量节流（~125Hz），避免高回报率鼠标刷爆 Iced 主循环
                if let Some((lx, ly)) = state.last_norm {
                    if (nx - lx).abs() < 1e-4 && (ny - ly).abs() < 1e-4 {
                        return None;
                    }
                }
                let now = Instant::now();
                if let Some(prev) = state.last_move_at {
                    if now.duration_since(prev).as_millis() < 8 {
                        return None;
                    }
                }
                state.last_move_at = Some(now);
                state.last_norm = Some((nx, ny));
                Some(shader::Action::publish(VideoInputMessage::Events(vec![
                    input::mouse_move(nx, ny, self.stream),
                ])))
            }
            mouse::Event::ButtonPressed(btn) => {
                let pos = cursor.position_in(bounds)?;
                let mapped = map_mouse_button(*btn)?;
                let mut events = Vec::with_capacity(2);
                if let Some((nx, ny)) = fit.to_normalized(pos.x, pos.y) {
                    state.last_move_at = Some(Instant::now());
                    state.last_norm = Some((nx, ny));
                    events.push(input::mouse_move(nx, ny, self.stream));
                }
                events.push(input::mouse_button(mapped, true));
                Some(
                    shader::Action::publish(VideoInputMessage::Events(events))
                        .and_capture(),
                )
            }
            mouse::Event::ButtonReleased(btn) => {
                let mapped = map_mouse_button(*btn)?;
                Some(shader::Action::publish(VideoInputMessage::Events(vec![
                    input::mouse_button(mapped, false),
                ])))
            }
            mouse::Event::WheelScrolled { delta } => {
                let _ = cursor.position_in(bounds)?;
                let (dx, dy) = match delta {
                    mouse::ScrollDelta::Lines { x, y } => {
                        ((*x * 120.0) as i16, (*y * 120.0) as i16)
                    }
                    mouse::ScrollDelta::Pixels { x, y } => {
                        ((*x * 1.5) as i16, (*y * 1.5) as i16)
                    }
                };
                if dx == 0 && dy == 0 {
                    return None;
                }
                Some(
                    shader::Action::publish(VideoInputMessage::Events(vec![input::wheel(dx, dy)]))
                        .and_capture(),
                )
            }
            _ => None,
        }
    }
}

fn map_mouse_button(btn: mouse::Button) -> Option<MouseButton> {
    match btn {
        mouse::Button::Left => Some(MouseButton::Left),
        mouse::Button::Right => Some(MouseButton::Right),
        mouse::Button::Middle => Some(MouseButton::Middle),
        mouse::Button::Back => Some(MouseButton::Back),
        mouse::Button::Forward => Some(MouseButton::Forward),
        mouse::Button::Other(_) => None,
    }
}

#[derive(Debug)]
pub struct RemoteVideoPrimitive {
    frame_slot: Arc<FrameSlot>,
    sharpen: f32,
}

impl RemoteVideoPrimitive {
    fn slot_key(&self) -> usize {
        Arc::as_ptr(&self.frame_slot) as usize
    }
}

/// 单个会话独立的 GPU 纹理与 Uniform 资源，避免多标签/Popout 窗口串台。
struct SessionGpuState {
    uniform_buffer: wgpu::Buffer,
    y_texture: wgpu::Texture,
    uv_texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    tex_size: (u32, u32),
    uploaded_gen: u64,
    has_frame: bool,
    color_mode: u32,
}

impl SessionGpuState {
    fn new(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
    ) -> Self {
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("airhand-video-uniforms"),
            size: std::mem::size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let (y_texture, uv_texture, bind_group) =
            create_nv12_textures(device, layout, sampler, &uniform_buffer, 2, 2);
        Self {
            uniform_buffer,
            y_texture,
            uv_texture,
            bind_group,
            tex_size: (2, 2),
            uploaded_gen: 0,
            has_frame: false,
            color_mode: 0,
        }
    }

    fn ensure_textures(
        &mut self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        width: u32,
        height: u32,
    ) {
        let w = width.max(2);
        let h = height.max(2);
        if self.tex_size == (w, h) {
            return;
        }
        let (y_tex, uv_tex, bg) =
            create_nv12_textures(device, layout, sampler, &self.uniform_buffer, w, h);
        self.y_texture = y_tex;
        self.uv_texture = uv_tex;
        self.bind_group = bg;
        self.tex_size = (w, h);
    }
}

/// 持久化在 `shader::Storage` 中的 `wgpu` 渲染管线与按会话隔离的 NV12 双纹理池。
pub struct VideoGpuPipeline {
    render_pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    sessions: HashMap<usize, SessionGpuState>,
}

impl VideoGpuPipeline {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("airhand-remote-video-shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER_SOURCE.into()),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("airhand-video-bgl"),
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
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("airhand-video-pipeline-layout"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });

        let render_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("airhand-video-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("airhand-video-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });

        Self {
            render_pipeline,
            bind_group_layout,
            sampler,
            sessions: HashMap::new(),
        }
    }
}

fn create_nv12_textures(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    uniform_buffer: &wgpu::Buffer,
    width: u32,
    height: u32,
) -> (wgpu::Texture, wgpu::Texture, wgpu::BindGroup) {
    let uv_w = width.div_ceil(2).max(1);
    let uv_h = height.div_ceil(2).max(1);

    let y_texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("airhand-nv12-y"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });

    let uv_texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("airhand-nv12-uv"),
        size: wgpu::Extent3d {
            width: uv_w,
            height: uv_h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rg8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });

    let y_view = y_texture.create_view(&wgpu::TextureViewDescriptor::default());
    let uv_view = uv_texture.create_view(&wgpu::TextureViewDescriptor::default());

    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("airhand-video-bg"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&y_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&uv_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: uniform_buffer.as_entire_binding(),
            },
        ],
    });

    (y_texture, uv_texture, bind_group)
}

impl shader::Primitive for RemoteVideoPrimitive {
    type Pipeline = VideoGpuPipeline;

    fn prepare(
        &self,
        pipeline: &mut Self::Pipeline,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        bounds: &Rectangle,
        _viewport: &Viewport,
    ) {
        let key = self.slot_key();
        let current_gen = self.frame_slot.generation();
        let layout = &pipeline.bind_group_layout;
        let sampler = &pipeline.sampler;
        if pipeline.sessions.len() >= 4 && !pipeline.sessions.contains_key(&key) {
            pipeline.sessions.clear();
        }
        let sess = pipeline
            .sessions
            .entry(key)
            .or_insert_with(|| SessionGpuState::new(device, layout, sampler));

        if current_gen != sess.uploaded_gen {
            let (latest_gen, maybe_frame) = self.frame_slot.latest();
            sess.uploaded_gen = latest_gen;

            match maybe_frame {
                Some(frame) => {
                    sess.color_mode = match frame.color_space {
                        ColorSpace::Bt709Limited => 0,
                        ColorSpace::Bt709Full => 1,
                        ColorSpace::Bt601Limited => 2,
                        ColorSpace::Bt2020Limited => 3,
                    };
                    if let FrameData::Cpu(planes) = &frame.data {
                        sess.ensure_textures(device, layout, sampler, planes.width, planes.height);
                        queue.write_texture(
                            wgpu::TexelCopyTextureInfo {
                                texture: &sess.y_texture,
                                mip_level: 0,
                                origin: wgpu::Origin3d::ZERO,
                                aspect: wgpu::TextureAspect::All,
                            },
                            &planes.y_plane,
                            wgpu::TexelCopyBufferLayout {
                                offset: 0,
                                bytes_per_row: Some(planes.y_stride),
                                rows_per_image: Some(planes.height),
                            },
                            wgpu::Extent3d {
                                width: planes.width,
                                height: planes.height,
                                depth_or_array_layers: 1,
                            },
                        );

                        let uv_w = planes.width.div_ceil(2);
                        let uv_h = planes.height.div_ceil(2);
                        queue.write_texture(
                            wgpu::TexelCopyTextureInfo {
                                texture: &sess.uv_texture,
                                mip_level: 0,
                                origin: wgpu::Origin3d::ZERO,
                                aspect: wgpu::TextureAspect::All,
                            },
                            &planes.uv_plane,
                            wgpu::TexelCopyBufferLayout {
                                offset: 0,
                                bytes_per_row: Some(planes.uv_stride),
                                rows_per_image: Some(uv_h),
                            },
                            wgpu::Extent3d {
                                width: uv_w,
                                height: uv_h,
                                depth_or_array_layers: 1,
                            },
                        );
                        sess.has_frame = true;
                    }
                }
                None => {
                    sess.has_frame = false;
                }
            }
        }

        let (tex_w, tex_h) = sess.tex_size;
        let fit = VideoFit::contain(bounds.width, bounds.height, tex_w, tex_h);
        let uniforms = Uniforms {
            video_rect: fit.normalized_rect(bounds.width, bounds.height),
            texel_size: [1.0 / tex_w.max(1) as f32, 1.0 / tex_h.max(1) as f32],
            sharpen_strength: self.sharpen.clamp(0.0, 1.0),
            color_mode: sess.color_mode,
            has_frame: u32::from(sess.has_frame),
            _pad0: 0,
            _pad1: 0,
            _pad2: 0,
        };
        queue.write_buffer(&sess.uniform_buffer, 0, bytemuck::bytes_of(&uniforms));
    }

    fn render(
        &self,
        pipeline: &Self::Pipeline,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        clip_bounds: &Rectangle<u32>,
    ) {
        let Some(sess) = pipeline.sessions.get(&self.slot_key()) else {
            return;
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("airhand-video-render-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });

        pass.set_scissor_rect(
            clip_bounds.x,
            clip_bounds.y,
            clip_bounds.width,
            clip_bounds.height,
        );
        pass.set_viewport(
            clip_bounds.x as f32,
            clip_bounds.y as f32,
            clip_bounds.width as f32,
            clip_bounds.height as f32,
            0.0,
            1.0,
        );
        pass.set_pipeline(&pipeline.render_pipeline);
        pass.set_bind_group(0, &sess.bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
impl VideoGpuPipeline {
    /// 供端到端 GPU 验收测试使用：上传一帧 NV12 并离屏执行完整 `remote_video.wgsl` 渲染管线，返回 RGBA/BGRA 像素。
    pub fn render_nv12_offscreen(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame: &airhand_controller::DecodedFrame,
        viewport_w: u32,
        viewport_h: u32,
        sharpen: f32,
    ) -> Vec<u8> {
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut pipeline = VideoGpuPipeline::new(device, format);
        let FrameData::Cpu(planes) = &frame.data else {
            panic!("expected CPU NV12 frame");
        };
        let layout = &pipeline.bind_group_layout;
        let sampler = &pipeline.sampler;
        let sess = pipeline
            .sessions
            .entry(1)
            .or_insert_with(|| SessionGpuState::new(device, layout, sampler));
        sess.ensure_textures(device, layout, sampler, planes.width, planes.height);
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &sess.y_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &planes.y_plane,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(planes.y_stride),
                rows_per_image: Some(planes.height),
            },
            wgpu::Extent3d {
                width: planes.width,
                height: planes.height,
                depth_or_array_layers: 1,
            },
        );
        let uv_w = planes.width.div_ceil(2);
        let uv_h = planes.height.div_ceil(2);
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &sess.uv_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &planes.uv_plane,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(planes.uv_stride),
                rows_per_image: Some(uv_h),
            },
            wgpu::Extent3d {
                width: uv_w,
                height: uv_h,
                depth_or_array_layers: 1,
            },
        );

        let fit = VideoFit::contain(viewport_w as f32, viewport_h as f32, planes.width, planes.height);
        let uniforms = Uniforms {
            video_rect: fit.normalized_rect(viewport_w as f32, viewport_h as f32),
            texel_size: [1.0 / planes.width as f32, 1.0 / planes.height as f32],
            sharpen_strength: sharpen,
            color_mode: 0,
            has_frame: 1,
            _pad0: 0,
            _pad1: 0,
            _pad2: 0,
        };
        queue.write_buffer(&sess.uniform_buffer, 0, bytemuck::bytes_of(&uniforms));

        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("offscreen-target"),
            size: wgpu::Extent3d {
                width: viewport_w,
                height: viewport_h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = target.create_view(&wgpu::TextureViewDescriptor::default());

        let bytes_per_row = (viewport_w * 4).div_ceil(256) * 256;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("offscreen-readback"),
            size: (bytes_per_row * viewport_h) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("offscreen-encoder"),
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("offscreen-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(&pipeline.render_pipeline);
            pass.set_bind_group(0, &sess.bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bytes_per_row),
                    rows_per_image: Some(viewport_h),
                },
            },
            wgpu::Extent3d {
                width: viewport_w,
                height: viewport_h,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(Some(encoder.finish()));

        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        });
        rx.recv().unwrap().unwrap();
        let data = slice.get_mapped_range();
        let mut pixels = Vec::with_capacity((viewport_w * viewport_h * 4) as usize);
        for row in 0..viewport_h as usize {
            let start = row * bytes_per_row as usize;
            pixels.extend_from_slice(&data[start..start + (viewport_w as usize * 4)]);
        }
        drop(data);
        readback.unmap();
        pixels
    }
}

impl shader::Pipeline for VideoGpuPipeline {
    fn new(device: &wgpu::Device, _queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        VideoGpuPipeline::new(device, format)
    }
}
