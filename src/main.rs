use clap::Parser;
use image::{ImageFormat, ImageReader, codecs::jpeg::JpegEncoder, imageops::FilterType};
use std::{error::Error, fs::File, io::BufWriter, path::PathBuf};
use wgpu::util::DeviceExt;

#[derive(Parser, Debug)]
#[command(
    name = "bnblur",
    about = "Reproduce Hyprland's dual-Kawase blur on an image"
)]
struct Args {
    /// Input image path
    input: PathBuf,
    /// Output image path (no extension: same format as the input)
    output: PathBuf,
    /// Monitor resolution in physical pixels
    #[arg(long, value_parser = parse_resolution, default_value = "1920x1080")]
    resolution: (u32, u32),
    #[arg(long, default_value_t = 8.0)]
    size: f32,
    #[arg(long, default_value_t = 1)]
    passes: u32,
    #[arg(long, default_value_t = 0.8916)]
    contrast: f32,
    #[arg(long, default_value_t = 1.0)]
    brightness: f32,
    #[arg(long, default_value_t = 0.0117)]
    noise: f32,
    #[arg(long, default_value_t = 0.1696)]
    vibrancy: f32,
    #[arg(long, default_value_t = 0.0)]
    vibrancy_darkness: f32,
}

fn parse_resolution(s: &str) -> Result<(u32, u32), String> {
    let (w, h) = s.split_once('x').ok_or("expected WIDTHxHEIGHT")?;
    let parse = |v: &str| match v.parse::<u32>() {
        Ok(n) if n > 0 => Ok(n),
        _ => Err(format!("invalid dimension: {v}")),
    };
    Ok((parse(w)?, parse(h)?))
}

#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniforms {
    contrast: f32,
    brightness: f32,
    noise: f32,
    radius: f32,
    passes: f32,
    vibrancy: f32,
    vibrancy_darkness: f32,
    pad0: f32,
    halfpixel: [f32; 2],
    pad1: [f32; 2],
}

fn blur_image(
    rgba: &[u8],
    width: u32,
    height: u32,
    args: &Args,
) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::PRIMARY; // Vulkan on Linux, skips GL probing
    let instance = wgpu::Instance::new(desc);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))?;
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))?;

    let shader = device.create_shader_module(wgpu::include_wgsl!("shaders.wgsl"));

    // 8-bit like Hyprland's SDR framebuffers
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let size = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let texture = |usage| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
    };

    let input = texture(wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST);
    queue.write_texture(
        input.as_image_copy(),
        rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        },
        size,
    );

    // Two monitor-sized ping-pong buffers, like PMIRRORFB / PMIRRORSWAPFB
    let usage = wgpu::TextureUsages::TEXTURE_BINDING
        | wgpu::TextureUsages::RENDER_ATTACHMENT
        | wgpu::TextureUsages::COPY_SRC;
    let buffers = [texture(usage), texture(usage)];
    let input_view = input.create_view(&Default::default());
    let views = [
        buffers[0].create_view(&Default::default()),
        buffers[1].create_view(&Default::default()),
    ];

    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default() // address modes default to ClampToEdge
    });

    let pipeline = |entry: &str| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(entry),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                targets: &[Some(format.into())],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        })
    };
    let prepare = pipeline("fs_prepare");
    let down = pipeline("fs_blur1");
    let up = pipeline("fs_blur2");
    let finish = pipeline("fs_finish");

    let mut encoder = device.create_command_encoder(&Default::default());

    let mut pass = |pipeline: &wgpu::RenderPipeline,
                    src: &wgpu::TextureView,
                    dst: &wgpu::TextureView,
                    uniforms: Uniforms,
                    (sw, sh): (u32, u32)| {
        let ubuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::bytes_of(&uniforms),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(src),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: ubuf.as_entire_binding(),
                },
            ],
        });
        let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: dst,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load, // keep old pixels, Hyprland samples them
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        rp.set_pipeline(pipeline);
        rp.set_bind_group(0, &bind_group, &[]);
        rp.set_scissor_rect(0, 0, sw, sh);
        rp.draw(0..3, 0..1);
    };

    let passes = args.passes.clamp(1, 8);
    let (w, h) = (width as f32, height as f32);
    // Hyprland's damage expansion (dualKawaseDamageRadius)
    let margin = (2.0 * args.size.max(1.0) * ((1u32 << passes) - 1) as f32).ceil() as u32;
    let region = |level: u32| {
        (
            (width + margin).div_ceil(1 << level).min(width),
            (height + margin).div_ceil(1 << level).min(height),
        )
    };

    let base = Uniforms {
        contrast: args.contrast,
        brightness: args.brightness,
        noise: args.noise,
        radius: args.size,
        passes: passes as f32,
        vibrancy: args.vibrancy,
        vibrancy_darkness: args.vibrancy_darkness,
        ..Default::default()
    };

    let mut cur = 1;
    pass(&prepare, &input_view, &views[cur], base, (width, height));

    // halfpixel comes from the monitor size and is the same for every level
    let u = Uniforms {
        halfpixel: [0.5 / (w / 2.0), 0.5 / (h / 2.0)],
        ..base
    };
    for i in 1..=passes {
        pass(&down, &views[cur], &views[1 - cur], u, region(i));
        cur = 1 - cur;
    }
    let u = Uniforms {
        halfpixel: [0.5 / (w * 2.0), 0.5 / (h * 2.0)],
        ..base
    };
    for i in (0..passes).rev() {
        pass(&up, &views[cur], &views[1 - cur], u, region(i));
        cur = 1 - cur;
    }
    pass(&finish, &views[cur], &views[1 - cur], base, (width, height));
    cur = 1 - cur;

    let row = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: row as u64 * height as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        buffers[cur].as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(height),
            },
        },
        size,
    );
    queue.submit([encoder.finish()]);

    let slice = readback.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    device.poll(wgpu::PollType::wait_indefinitely())?;
    rx.recv()??;

    let mapped = slice.get_mapped_range()?;
    let mut out = Vec::with_capacity(width as usize * height as usize * 4);
    for line in mapped.chunks_exact(row as usize) {
        out.extend_from_slice(&line[..width as usize * 4]);
    }
    Ok(out)
}

fn run(args: &Args) -> Result<(), Box<dyn Error>> {
    // Detect the format from the file's content, not its name
    let reader = ImageReader::open(&args.input)?.with_guessed_format()?;
    let input_format = reader.format().ok_or("unknown input image format")?;

    // Scale and center-crop to the screen *before* blurring, like the wallpaper daemon
    let (w, h) = args.resolution;
    let img = reader
        .decode()?
        .resize_to_fill(w, h, FilterType::Triangle)
        .into_rgba8();
    let (width, height) = img.dimensions();
    let out = blur_image(img.as_raw(), width, height, args)?;
    let out = image::RgbaImage::from_raw(width, height, out).ok_or("bad buffer size")?;
    let out = image::DynamicImage::ImageRgba8(out);

    let format = ImageFormat::from_path(&args.output).unwrap_or(input_format);
    match format {
        ImageFormat::Jpeg => {
            let file = BufWriter::new(File::create(&args.output)?);
            // default quality (75) smears the noise
            out.into_rgb8()
                .write_with_encoder(JpegEncoder::new_with_quality(file, 95))?;
        }
        _ => out.save_with_format(&args.output, format)?,
    }
    Ok(())
}

fn main() {
    if let Err(e) = run(&Args::parse()) {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}
