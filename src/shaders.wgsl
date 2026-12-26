// Port of Hyprland's blur shaders (SDR / no color-management path):
//   src/render/shaders/glsl/blurprepare.glsl
//   src/render/shaders/glsl/blur1.glsl
//   src/render/shaders/glsl/blur2.glsl
//   src/render/shaders/glsl/blurFinish.glsl
//   src/render/shaders/glsl/gain.glsl

struct Uniforms {
    contrast: f32,
    brightness: f32,
    noise: f32,
    radius: f32,
    passes: f32,
    vibrancy: f32,
    vibrancy_darkness: f32,
    pad0: f32,
    halfpixel: vec2f,
    pad1: vec2f,
};

@group(0) @binding(0) var tex: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var<uniform> u: Uniforms;

struct VsOut {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> VsOut {
    var positions = array<vec2f, 3>(
        vec2f(-1.0, -1.0),
        vec2f(3.0, -1.0),
        vec2f(-1.0, 3.0),
    );
    let p = positions[vi];
    var out: VsOut;
    out.pos = vec4f(p, 0.0, 1.0);
    // Top-left origin UV, matching wgpu texture coordinates.
    out.uv = vec2f(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}

// --- gain.glsl -------------------------------------------------------------

fn gain(src: vec3f, k: f32) -> vec3f {
    let x = clamp(src, vec3f(0.0), vec3f(1.0));
    let t = step(vec3f(0.5), x);
    let y = mix(x, vec3f(1.0) - x, t);
    let a = 0.5 * pow(2.0 * y, vec3f(k));
    return mix(a, vec3f(1.0) - a, t);
}

// --- blurprepare.glsl ------------------------------------------------------

@fragment
fn fs_prepare(in: VsOut) -> @location(0) vec4f {
    var pixColor = textureSample(tex, samp, in.uv);

    if (pixColor.a <= 0.0) {
        return vec4f(0.0);
    }

    // contrast
    if (u.contrast != 1.0) {
        pixColor = vec4f(gain(pixColor.rgb / pixColor.a, u.contrast) * pixColor.a, pixColor.a);
    }

    // brightness
    pixColor = vec4f(pixColor.rgb * max(1.0, u.brightness), pixColor.a);

    return pixColor;
}

// --- blur1.glsl ------------------------------------------------------------

const PR: f32 = 0.299;
const PG: f32 = 0.587;
const PB: f32 = 0.114;

const A: f32 = 0.93;
const B: f32 = 0.11;
const C: f32 = 0.66;

fn doubleCircleSigmoid(x: f32, a_in: f32) -> f32 {
    let a = clamp(a_in, 0.0, 1.0);
    if (x <= a) {
        return a - sqrt(a * a - x * x);
    }
    return a + sqrt(pow(1.0 - a, 2.0) - pow(x - 1.0, 2.0));
}

fn rgb2hsl(col: vec3f) -> vec3f {
    let red = col.r;
    let green = col.g;
    let blue = col.b;

    let minc = min(col.r, min(col.g, col.b));
    let maxc = max(col.r, max(col.g, col.b));
    let delta = maxc - minc;

    let lum = (minc + maxc) * 0.5;
    var sat = 0.0;
    var hue = 0.0;

    if (lum > 0.0 && lum < 1.0) {
        let mul = select(1.0 - lum, lum, lum < 0.5);
        sat = delta / (mul * 2.0);
    }

    if (delta > 0.0) {
        let maxcVec = vec3f(maxc);
        let masks = vec3f(
            select(0.0, 1.0, maxcVec.r == col.r) * select(0.0, 1.0, maxcVec.r != green),
            select(0.0, 1.0, maxcVec.g == col.g) * select(0.0, 1.0, maxcVec.g != blue),
            select(0.0, 1.0, maxcVec.b == col.b) * select(0.0, 1.0, maxcVec.b != red),
        );
        let adds = vec3f(0.0, 2.0, 4.0) + vec3f(green - blue, blue - red, red - green) / delta;

        hue += dot(adds, masks);
        hue /= 6.0;

        if (hue < 0.0) {
            hue += 1.0;
        }
    }

    return vec3f(hue, sat, lum);
}

fn hsl2rgb(col: vec3f) -> vec3f {
    let onethird = 1.0 / 3.0;
    let twothird = 2.0 / 3.0;
    let rcpsixth = 6.0;

    let hue = col.x;
    let sat = col.y;
    let lum = col.z;

    var xt = vec3f(0.0);

    if (hue < onethird) {
        xt.r = rcpsixth * (onethird - hue);
        xt.g = rcpsixth * hue;
        xt.b = 0.0;
    } else if (hue < twothird) {
        xt.r = 0.0;
        xt.g = rcpsixth * (twothird - hue);
        xt.b = rcpsixth * (hue - onethird);
    } else {
        xt = vec3f(rcpsixth * (hue - twothird), 0.0, rcpsixth * (1.0 - hue));
    }

    xt = min(xt, vec3f(1.0));

    let sat2 = 2.0 * sat;
    let satinv = 1.0 - sat;
    let luminv = 1.0 - lum;
    let lum2m1 = (2.0 * lum) - 1.0;
    let ct = (sat2 * xt) + satinv;

    var rgb: vec3f;
    if (lum >= 0.5) {
        rgb = (luminv * ct) + lum2m1;
    } else {
        rgb = lum * ct;
    }

    return rgb;
}

@fragment
fn fs_blur1(in: VsOut) -> @location(0) vec4f {
    let uv = in.uv * 2.0;

    var sum = textureSample(tex, samp, uv) * 4.0;
    sum += textureSample(tex, samp, uv - u.halfpixel * u.radius);
    sum += textureSample(tex, samp, uv + u.halfpixel * u.radius);
    sum += textureSample(tex, samp, uv + vec2f(u.halfpixel.x, -u.halfpixel.y) * u.radius);
    sum += textureSample(tex, samp, uv - vec2f(u.halfpixel.x, -u.halfpixel.y) * u.radius);

    var color = sum / 8.0;

    if (u.vibrancy == 0.0 || color.a <= 0.0) {
        return color;
    }

    color = vec4f(color.rgb / color.a, color.a);

    // Invert it so that it correctly maps to the config setting
    let vibrancy_darkness1 = 1.0 - u.vibrancy_darkness;

    // Decrease the RGB components based on their perceived brightness, to prevent visually dark colors from overblowing the rest.
    let hsl = rgb2hsl(color.rgb);
    // Calculate perceived brightness, as not boost visually dark colors like deep blue as much as equally saturated yellow
    let perceivedBrightness = doubleCircleSigmoid(
        sqrt(color.r * color.r * PR + color.g * color.g * PG + color.b * color.b * PB),
        0.8 * vibrancy_darkness1,
    );

    let b1 = B * vibrancy_darkness1;
    var boostBase = 0.0;
    if (hsl.y > 0.0) {
        let base = 1.0 - (pow(1.0 - hsl.y * cos(A), 2.0) + pow(1.0 - perceivedBrightness * sin(A), 2.0));
        boostBase = smoothstep(b1 - C * 0.5, b1 + C * 0.5, base);
    }

    let saturation = clamp(hsl.y + (boostBase * u.vibrancy) / u.passes, 0.0, 1.0);

    let newColor = hsl2rgb(vec3f(hsl.x, saturation, hsl.z));

    return vec4f(newColor * color.a, color.a);
}

// --- blur2.glsl ------------------------------------------------------------

@fragment
fn fs_blur2(in: VsOut) -> @location(0) vec4f {
    let uv = in.uv / 2.0;

    var sum = textureSample(tex, samp, uv + vec2f(-u.halfpixel.x * 2.0, 0.0) * u.radius);

    sum += textureSample(tex, samp, uv + vec2f(-u.halfpixel.x, u.halfpixel.y) * u.radius) * 2.0;
    sum += textureSample(tex, samp, uv + vec2f(0.0, u.halfpixel.y * 2.0) * u.radius);
    sum += textureSample(tex, samp, uv + vec2f(u.halfpixel.x, u.halfpixel.y) * u.radius) * 2.0;
    sum += textureSample(tex, samp, uv + vec2f(u.halfpixel.x * 2.0, 0.0) * u.radius);
    sum += textureSample(tex, samp, uv + vec2f(u.halfpixel.x, -u.halfpixel.y) * u.radius) * 2.0;
    sum += textureSample(tex, samp, uv + vec2f(0.0, -u.halfpixel.y * 2.0) * u.radius);
    sum += textureSample(tex, samp, uv + vec2f(-u.halfpixel.x, -u.halfpixel.y) * u.radius) * 2.0;

    return sum / 12.0;
}

// --- blurFinish.glsl -------------------------------------------------------

fn hash(p: vec2f) -> f32 {
    var p3 = fract(vec3f(p.x, p.y, p.x) * 1689.1984);
    p3 += dot(p3, p3.yzx + vec3f(33.33));
    return fract((p3.x + p3.y) * p3.z);
}

@fragment
fn fs_finish(in: VsOut) -> @location(0) vec4f {
    var pixColor = textureSample(tex, samp, in.uv);

    let brightnessMultiplier = min(1.0, u.brightness);

    // noise
    let noiseHash = hash(in.uv);
    let noiseAmount = noiseHash - 0.5;
    pixColor = vec4f(pixColor.rgb + noiseAmount * u.noise * pixColor.a, pixColor.a);

    // brightness
    pixColor = vec4f(pixColor.rgb * brightnessMultiplier, pixColor.a);

    return pixColor;
}
