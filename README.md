# bnblur

Hyprland's dual-Kawase blur as a headless CLI, for turning an image into a
blurred wallpaper or asset.

It ports Hyprland's SDR (no color management) blur path to WGSL:

- `blurprepare.glsl` + `gain.glsl`: contrast and brightness
- `blur1.glsl`: 5-tap downsample with HSL vibrancy
- `blur2.glsl`: 8-tap upsample
- `blurFinish.glsl`: noise and brightness

The pipeline mirrors Hyprland's too: the image is scaled to the monitor
resolution first, then blurred with `wgpu` (Vulkan) using two 8-bit
monitor-sized ping-pong buffers.

## Install

```sh
cargo install --path .
```

## Usage

```sh
bnblur <INPUT> <OUTPUT> [OPTIONS]
```

The input format is detected from the file's content, so extensions are
optional. The output format follows the output's extension. Without a
recognized one, it uses the input's format. JPEG is saved at quality 95.

| flag | default | Hyprland option |
|---|---|---|
| `--resolution` | `1920x1080` | monitor resolution, in physical pixels |
| `--size` | `8` | `decoration:blur:size` |
| `--passes` | `1` | `decoration:blur:passes` (clamped to 1..=8) |
| `--contrast` | `0.8916` | `decoration:blur:contrast` |
| `--brightness` | `1` | `decoration:blur:brightness` |
| `--noise` | `0.0117` | `decoration:blur:noise` |
| `--vibrancy` | `0.1696` | `decoration:blur:vibrancy` |
| `--vibrancy-darkness` | `0` | `decoration:blur:vibrancy_darkness` |

The image is scaled and center-cropped to `--resolution` before blurring.
On a rotated monitor, swap width and height.

## Examples

```sh
# Hyprland's default blur settings
bnblur wallpaper.png blurred.png

# Stronger blur on a 1440p monitor
bnblur wallpaper.png blurred.png --resolution 2560x1440 --size 10 --passes 3

# No extensions needed
bnblur wallpaper blurred
```

## Differences from Hyprland

- 10-bit and HDR output, and color management, are not supported.
- Your wallpaper daemon may scale or crop differently.
- The noise grain may not match pixel for pixel.
- Use PNG output when comparing, since JPEG alters the grain.
