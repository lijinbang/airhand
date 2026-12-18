//! 视频画布等比缩放（`VideoFit`）与输入坐标归一化工具（对应原 `client/src/lib/fit.ts`）。

use airhand_proto::session::{InputEvent, MouseButton};

/// 远程视频在窗口视口中的实际绘制矩形（等比缩放 + 居中黑边）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VideoFit {
    /// 视口内视频区域左上角 X（像素）
    pub x: f32,
    /// 视口内视频区域左上角 Y（像素）
    pub y: f32,
    /// 视口内视频区域宽度（像素）
    pub width: f32,
    /// 视口内视频区域高度（像素）
    pub height: f32,
}

impl VideoFit {
    /// 计算 `video_w × video_h` 等比适配进 `viewport_w × viewport_h` 的居中矩形。
    pub fn contain(viewport_w: f32, viewport_h: f32, video_w: u32, video_h: u32) -> Self {
        if viewport_w <= 0.0 || viewport_h <= 0.0 || video_w == 0 || video_h == 0 {
            return Self {
                x: 0.0,
                y: 0.0,
                width: viewport_w.max(0.0),
                height: viewport_h.max(0.0),
            };
        }
        let vw = video_w as f32;
        let vh = video_h as f32;
        let scale = (viewport_w / vw).min(viewport_h / vh);
        let draw_w = vw * scale;
        let draw_h = vh * scale;
        Self {
            x: (viewport_w - draw_w) * 0.5,
            y: (viewport_h - draw_h) * 0.5,
            width: draw_w,
            height: draw_h,
        }
    }

    /// 将视口局部坐标 `(px, py)` 换算为被控端归一化坐标 `(0.0..=1.0, 0.0..=1.0)`。
    /// 若点落在黑边外，按边界夹紧（`clamp`），避免拖选窗口时指针在边缘卡死。
    pub fn to_normalized(&self, px: f32, py: f32) -> Option<(f32, f32)> {
        if self.width <= 0.0 || self.height <= 0.0 {
            return None;
        }
        let nx = ((px - self.x) / self.width).clamp(0.0, 1.0);
        let ny = ((py - self.y) / self.height).clamp(0.0, 1.0);
        Some((nx, ny))
    }

    /// 返回归一化 UV 偏移与缩放 `[offset_x, offset_y, scale_x, scale_y]`，供 WGSL 着色器做黑边裁剪。
    pub fn normalized_rect(&self, viewport_w: f32, viewport_h: f32) -> [f32; 4] {
        if viewport_w <= 0.0 || viewport_h <= 0.0 {
            return [0.0, 0.0, 1.0, 1.0];
        }
        [
            self.x / viewport_w,
            self.y / viewport_h,
            self.width / viewport_w,
            self.height / viewport_h,
        ]
    }
}

pub fn mouse_move(x: f32, y: f32, stream: u8) -> InputEvent {
    InputEvent::MouseMove {
        x: x.clamp(0.0, 1.0),
        y: y.clamp(0.0, 1.0),
        stream,
    }
}

pub fn mouse_button(button: MouseButton, down: bool) -> InputEvent {
    InputEvent::MouseButton { button, down }
}

pub fn wheel(dx: i16, dy: i16) -> InputEvent {
    InputEvent::Wheel { dx, dy }
}

pub fn key(code: impl Into<String>, down: bool) -> InputEvent {
    InputEvent::Key {
        code: code.into(),
        down,
    }
}
