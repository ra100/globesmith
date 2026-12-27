//! The planet, the stars and the sun as separate pictures for Blender's
//! compositor, drawn as its camera sees them at the size of its render.
//!
//! From the back, a shot is the stars or any other sky, the sun added, and what
//! stands behind the planet; all that times what the air lets through, per color;
//! the planet's own light added; and what stands in front of the planet. The
//! depth tells behind from in front. Colors are linear, before the app's tone
//! curve.
//!
//! The planet's picture has an alpha too, for programs that only know that.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use wgpu::util::DeviceExt;

use crate::camera::Placed;
use crate::gpu::GpuContext;
use crate::openexr_writer::AtomicScanlineExrWriter;

pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const PIXEL_BYTES: u32 = 8;
/// Longest side of the square that is drawn around a picture.
const MAX_SIDE: u32 = 4096 + 512;

/// A picture that Blender asks for.
#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    /// Width and height in pixels, which are square.
    pub size: [u32; 2],
    /// Pixels from the camera's axis to the picture's middle, right and down:
    /// the lens shift.
    pub shift: [f32; 2],
    /// Its `half_width` belongs to the picture's width.
    pub camera: Placed,
    /// Unit vector to the star in the planet's frame.
    pub star: Option<[f32; 3]>,
    /// The camera's axes among the stars: right, up and back.
    pub sky: [[f32; 3]; 3],
    /// The planet's radius in Blender's units, for the depth.
    pub radius: f32,
}

/// Turns depths in planet radii into Blender's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Depth {
    /// Added first: parallel rays have their depth from the planet's middle.
    start: f32,
    radius: f32,
}

/// The square around the camera's axis that the planet's shader draws, and the
/// part of it that is the picture.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub side: u32,
    pub origin: [u32; 2],
    pub size: [u32; 2],
}

impl Picture {
    pub fn frame(&self) -> Result<(Frame, Placed), String> {
        let [width, height] = self.size.map(|side| side as f32);
        let reach = (width + 2.0 * self.shift[0].abs()).max(height + 2.0 * self.shift[1].abs());
        if self.size.contains(&0) || !reach.is_finite() || reach > MAX_SIDE as f32 {
            return Err(format!(
                "the app draws pictures up to {MAX_SIDE} pixels wide, with the lens shift"
            ));
        }
        let side = (reach.ceil() as u32).next_multiple_of(2);
        let origin = [(width, self.shift[0]), (height, self.shift[1])].map(|(length, shift)| {
            let start = (side as f32 - length) / 2.0 + shift;
            (start.round() as u32).min(side - length as u32)
        });
        let camera = Placed {
            half_width: self.camera.half_width * side as f32 / width,
            ..self.camera
        };
        let frame = Frame {
            side,
            origin,
            size: self.size,
        };
        Ok((frame, camera))
    }

    pub fn depth(&self) -> Depth {
        let Placed { place, axes, .. } = self.camera;
        let along_axis: f32 = place.iter().zip(axes[2]).map(|(a, b)| a * b).sum();
        Depth {
            start: if self.camera.parallel {
                along_axis
            } else {
                0.0
            },
            radius: self.radius,
        }
    }

    /// What `star_sky.wgsl` reads.
    fn sky_uniforms(&self) -> [[f32; 4]; 3] {
        // Parallel rays all meet the same star. As in the preview, the sky is
        // then that of a camera ten radii away.
        let half = self.camera.half_width / if self.camera.parallel { 10.0 } else { 1.0 };
        let step = 2.0 * half / self.size[0] as f32;
        let start = |axis: usize| (self.shift[axis] - 0.5 * self.size[axis] as f32) * step;
        let [right, up, back] = self.sky;
        [(right, start(0)), (up, start(1)), (back, step)].map(|([x, y, z], w)| [x, y, z, w])
    }
}

/// Draws the stars, which need nothing of the planet.
pub struct StarSky(wgpu::RenderPipeline);

impl StarSky {
    pub fn new(gpu: &GpuContext) -> Self {
        let shader = gpu
            .device
            .create_shader_module(wgpu::include_wgsl!("shaders/star_sky.wgsl"));
        Self(
            gpu.device
                .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("star sky pipeline"),
                    layout: None,
                    vertex: wgpu::VertexState {
                        module: &shader,
                        entry_point: Some("vs_main"),
                        buffers: &[],
                        compilation_options: Default::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &shader,
                        entry_point: Some("fs_main"),
                        targets: &[Some(FORMAT.into())],
                        compilation_options: Default::default(),
                    }),
                    primitive: Default::default(),
                    depth_stencil: None,
                    multisample: Default::default(),
                    multiview: None,
                    cache: None,
                }),
        )
    }

    pub fn draw(&self, gpu: &GpuContext, picture: &Picture) -> Readback {
        let [width, height] = picture.size;
        let target = target(gpu, width, height);
        let uniforms = gpu
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("star sky uniforms"),
                contents: bytemuck::cast_slice(&picture.sky_uniforms()),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let bind_group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("star sky bind group"),
            layout: &self.0.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniforms.as_entire_binding(),
            }],
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let view = target.create_view(&Default::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("star sky pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations::default(),
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.0);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.draw(0..3, 0..1);
        drop(pass);
        let whole = Frame {
            side: width.max(height),
            origin: [0, 0],
            size: picture.size,
        };
        let readback = Readback::encode(gpu, &mut encoder, &target, whole);
        gpu.queue.submit(Some(encoder.finish()));
        readback
    }
}

/// A picture for [`Readback::encode`] to copy from.
pub fn target(gpu: &GpuContext, width: u32, height: u32) -> wgpu::Texture {
    gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("layer"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

/// The picture on its way from the GPU.
pub struct Readback {
    buffer: wgpu::Buffer,
    size: [u32; 2],
}

fn padded_row_bytes(width: u32) -> u32 {
    (width * PIXEL_BYTES).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
}

impl Readback {
    pub fn encode(
        gpu: &GpuContext,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        Frame { origin, size, .. }: Frame,
    ) -> Self {
        let [width, height] = size;
        let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("layer readback"),
            size: u64::from(padded_row_bytes(width)) * u64::from(height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: origin[0],
                    y: origin[1],
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row_bytes(width)),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        Self { buffer, size }
    }

    /// The rows from the top, RGBA.
    pub async fn rows(&self, gpu: &GpuContext) -> Result<Vec<Vec<f32>>, String> {
        crate::gpu::map_read(gpu, self.buffer.slice(..), None).await?;
        let mapped = self.buffer.slice(..).get_mapped_range();
        let [width, _] = self.size;
        let row_bytes = (width * PIXEL_BYTES) as usize;
        Ok(mapped
            .chunks_exact(padded_row_bytes(width) as usize)
            .map(|row| {
                row[..row_bytes]
                    .as_chunks()
                    .0
                    .iter()
                    .map(|&bytes| half::f16::from_le_bytes(bytes).to_f32())
                    .collect()
            })
            .collect())
    }
}

/// Writes `rows` of RGBA with the channels `names`, which `pick` takes from a pixel.
fn write_picture<const N: usize>(
    path: &Path,
    rows: &[Vec<f32>],
    names: [&str; N],
    pick: impl Fn([f32; 4]) -> [f32; N],
) -> Result<(), String> {
    let width = rows.first().map_or(0, |row| row.len() / 4);
    let mut writer =
        AtomicScanlineExrWriter::create(path, width as u32, rows.len() as u32, &names)?;
    for row in rows {
        let kept: Vec<f32> = row
            .as_chunks()
            .0
            .iter()
            .flat_map(|&pixel| pick(pixel))
            .collect();
        writer.write_scanline(&kept)?;
    }
    writer.finish()
}

/// All layers of one frame.
pub struct Layers {
    pub planet: Readback,
    /// With the depth in its alpha.
    pub air: Readback,
    /// Its alpha is 0, so that laying it over something adds it.
    pub sun: Readback,
    pub stars: Readback,
    pub depth: Depth,
}

impl Layers {
    /// Writes `planet_0001.exr` and the others for frame 1 into `folder`.
    pub async fn write(
        self,
        gpu: Arc<GpuContext>,
        folder: PathBuf,
        frame: i32,
    ) -> Result<(), String> {
        std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        let path = |name| folder.join(format!("{name}_{frame:04}.exr"));
        let whole = |pixel| pixel;
        let color = |[r, g, b, _]: [f32; 4]| [r, g, b];
        let names = ["R", "G", "B", "A"];
        let planet = self.planet.rows(&gpu).await?;
        write_picture(&path("planet"), &planet, names, whole)?;
        let air = self.air.rows(&gpu).await?;
        write_picture(&path("air"), &air, ["R", "G", "B"], color)?;
        let Depth { start, radius } = self.depth;
        // As grey, which every program shows the same.
        let depth = |[_, _, _, depth]: [f32; 4]| [(start + depth) * radius; 3];
        write_picture(&path("depth"), &air, ["R", "G", "B"], depth)?;
        write_picture(&path("sun"), &self.sun.rows(&gpu).await?, names, whole)?;
        let stars = self.stars.rows(&gpu).await?;
        write_picture(&path("stars"), &stars, ["R", "G", "B"], color)
    }
}
