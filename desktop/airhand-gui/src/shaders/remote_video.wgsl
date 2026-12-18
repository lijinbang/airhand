// Airhand 远程桌面视频着色器：NV12 -> RGB（BT.709 / BT.601 / BT.2020）+ 等比黑边 + 轻量锐化（对应原 enhance.ts）

struct Uniforms {
    // [offset_x, offset_y, scale_x, scale_y] 归一化视口矩形
    video_rect: vec4<f32>,
    // [1.0 / tex_w, 1.0 / tex_h]
    texel_size: vec2<f32>,
    // 锐化强度 0.0..=1.0
    sharpen_strength: f32,
    // 0 = BT.709 Limited, 1 = BT.709 Full, 2 = BT.601 Limited, 3 = BT.2020 Limited
    color_mode: u32,
    // 1 = 有有效视频帧，0 = 等待首帧（绘制纯底色）
    has_frame: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
};

@group(0) @binding(0) var y_tex: texture_2d<f32>;
@group(0) @binding(1) var uv_tex: texture_2d<f32>;
@group(0) @binding(2) var linear_sampler: sampler;
@group(0) @binding(3) var<uniform> u: Uniforms;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

// 全屏大三角形，无需顶点缓冲
@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {
    var out: VsOut;
    let x = f32(i32(vid & 1u) * 4 - 1);
    let y = f32(i32(vid & 2u) * 2 - 1);
    out.pos = vec4<f32>(x, -y, 0.0, 1.0);
    out.uv = vec2<f32>((x + 1.0) * 0.5, (y + 1.0) * 0.5);
    return out;
}

fn nv12_to_rgb(uv: vec2<f32>) -> vec3<f32> {
    let raw_y = textureSample(y_tex, linear_sampler, uv).r;
    let raw_uv = textureSample(uv_tex, linear_sampler, uv).rg;

    var y = raw_y;
    var cb = raw_uv.x - 0.5;
    var cr = raw_uv.y - 0.5;

    if (u.color_mode != 1u) {
        // Limited range (16..235 / 16..240)
        y = max(raw_y - 16.0 / 255.0, 0.0) * (255.0 / 219.0);
        cb = (raw_uv.x - 128.0 / 255.0) * (255.0 / 224.0);
        cr = (raw_uv.y - 128.0 / 255.0) * (255.0 / 224.0);
    }

    var rgb: vec3<f32>;
    if (u.color_mode == 2u) {
        // BT.601
        rgb = vec3<f32>(
            y + 1.402 * cr,
            y - 0.344136 * cb - 0.714136 * cr,
            y + 1.772 * cb
        );
    } else if (u.color_mode == 3u) {
        // BT.2020
        rgb = vec3<f32>(
            y + 1.4746 * cr,
            y - 0.164553 * cb - 0.571353 * cr,
            y + 1.8814 * cb
        );
    } else {
        // BT.709 (default)
        rgb = vec3<f32>(
            y + 1.5748 * cr,
            y - 0.187324 * cb - 0.468124 * cr,
            y + 1.8556 * cb
        );
    }
    return clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0));
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // 窗口暗色背景（对应 theme::background_rgba(true) = [5, 15, 29]）
    let bg = vec4<f32>(5.0 / 255.0, 15.0 / 255.0, 29.0 / 255.0, 1.0);
    if (u.has_frame == 0u) {
        return bg;
    }

    let video_uv = (in.uv - u.video_rect.xy) / u.video_rect.zw;
    if (video_uv.x < 0.0 || video_uv.x > 1.0 || video_uv.y < 0.0 || video_uv.y > 1.0) {
        return bg;
    }

    let center = nv12_to_rgb(video_uv);
    if (u.sharpen_strength <= 0.001) {
        return vec4<f32>(center, 1.0);
    }

    // 4-tap Unsharp Mask 锐化，提升文字与高 DPI 桌面清晰度
    let n = nv12_to_rgb(clamp(video_uv + vec2<f32>(0.0, -u.texel_size.y), vec2<f32>(0.0), vec2<f32>(1.0)));
    let s = nv12_to_rgb(clamp(video_uv + vec2<f32>(0.0,  u.texel_size.y), vec2<f32>(0.0), vec2<f32>(1.0)));
    let e = nv12_to_rgb(clamp(video_uv + vec2<f32>( u.texel_size.x, 0.0), vec2<f32>(0.0), vec2<f32>(1.0)));
    let w = nv12_to_rgb(clamp(video_uv + vec2<f32>(-u.texel_size.x, 0.0), vec2<f32>(0.0), vec2<f32>(1.0)));
    let sharpened = center + (center * 4.0 - (n + s + e + w)) * (u.sharpen_strength * 0.35);
    return vec4<f32>(clamp(sharpened, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
