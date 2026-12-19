//! 屏幕批注透明矢量覆盖层（对应原 `Annotation.tsx`）：
//! 通过 `iced::widget::stack` 叠加在 `RemoteVideoProgram` 之上，采集自由画笔轨迹并转换为
//! 协议坐标 `0..=65535` 的 `airhand_proto::session::Annotation::Stroke`。

use airhand_controller::{Annotation, VideoFit};
use iced::mouse;
use iced::widget::canvas::{self, Geometry, Path, Stroke};
use iced::{Color, Point, Rectangle, Renderer, Theme};

/// 单条已完成的归一化折线笔迹（坐标范围 `0.0..=1.0`）。
#[derive(Debug, Clone)]
pub struct LocalStroke {
    pub color_rgb: u32,
    pub width: u8,
    pub points: Vec<(f32, f32)>,
}

impl LocalStroke {
    /// 转换为协议层的 `Annotation::Stroke`（0..=65535 定点坐标）。
    pub fn to_protocol(&self, display: u8) -> Annotation {
        let points = self
            .points
            .iter()
            .map(|(x, y)| {
                (
                    (x.clamp(0.0, 1.0) * 65535.0).round() as u16,
                    (y.clamp(0.0, 1.0) * 65535.0).round() as u16,
                )
            })
            .collect();
        Annotation::Stroke {
            display,
            color: self.color_rgb,
            width: self.width,
            points,
        }
    }

    fn iced_color(&self) -> Color {
        let r = ((self.color_rgb >> 16) & 0xff) as f32 / 255.0;
        let g = ((self.color_rgb >> 8) & 0xff) as f32 / 255.0;
        let b = (self.color_rgb & 0xff) as f32 / 255.0;
        Color::from_rgb(r, g, b)
    }
}

#[derive(Debug, Clone)]
pub enum AnnotationMessage {
    CommitStroke(LocalStroke),
}

#[derive(Default)]
pub struct DrawingState {
    active_points: Vec<(f32, f32)>,
}

/// 透明批注画布程序。
pub struct AnnotationOverlay<'a> {
    pub strokes: &'a [LocalStroke],
    pub color_rgb: u32,
    pub width: u8,
    pub video_size: (u32, u32),
    /// 仅在开启批注模式时捕获鼠标输入；关闭后仅负责只读绘制已有笔迹
    pub interactive: bool,
}

impl<'a> canvas::Program<AnnotationMessage> for AnnotationOverlay<'a> {
    type State = DrawingState;

    fn update(
        &self,
        state: &mut Self::State,
        event: &iced::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<AnnotationMessage>> {
        if !self.interactive {
            state.active_points.clear();
            return None;
        }
        let iced::Event::Mouse(mouse_ev) = event else {
            return None;
        };
        let (vw, vh) = self.video_size;
        let fit = VideoFit::contain(bounds.width, bounds.height, vw.max(1), vh.max(1));

        match mouse_ev {
            mouse::Event::ButtonPressed(mouse::Button::Left) => {
                let pos = cursor.position_in(bounds)?;
                let norm = fit.to_normalized(pos.x, pos.y)?;
                state.active_points.clear();
                state.active_points.push(norm);
                Some(canvas::Action::request_redraw().and_capture())
            }
            mouse::Event::CursorMoved { .. } => {
                if state.active_points.is_empty() {
                    return None;
                }
                let pos = cursor.position_in(bounds)?;
                let norm = fit.to_normalized(pos.x, pos.y)?;
                if let Some(last) = state.active_points.last() {
                    let dx = norm.0 - last.0;
                    let dy = norm.1 - last.1;
                    if dx * dx + dy * dy < 1e-6 {
                        return None;
                    }
                }
                state.active_points.push(norm);
                Some(canvas::Action::request_redraw().and_capture())
            }
            mouse::Event::ButtonReleased(mouse::Button::Left) => {
                if state.active_points.is_empty() {
                    return None;
                }
                let points = std::mem::take(&mut state.active_points);
                let stroke = LocalStroke {
                    color_rgb: self.color_rgb,
                    width: self.width,
                    points,
                };
                Some(
                    canvas::Action::publish(AnnotationMessage::CommitStroke(stroke)).and_capture(),
                )
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let (vw, vh) = self.video_size;
        let fit = VideoFit::contain(bounds.width, bounds.height, vw.max(1), vh.max(1));

        let draw_polyline = |frame: &mut canvas::Frame,
                             pts: &[(f32, f32)],
                             color: Color,
                             width: f32| {
            if pts.is_empty() {
                return;
            }
            let path = Path::new(|b| {
                let first = Point::new(fit.x + pts[0].0 * fit.width, fit.y + pts[0].1 * fit.height);
                b.move_to(first);
                for &(nx, ny) in &pts[1..] {
                    b.line_to(Point::new(fit.x + nx * fit.width, fit.y + ny * fit.height));
                }
            });
            frame.stroke(
                &path,
                Stroke::default()
                    .with_color(color)
                    .with_width(width)
                    .with_line_cap(canvas::LineCap::Round)
                    .with_line_join(canvas::LineJoin::Round),
            );
        };

        for s in self.strokes {
            draw_polyline(&mut frame, &s.points, s.iced_color(), s.width as f32);
        }
        if !state.active_points.is_empty() {
            let preview = LocalStroke {
                color_rgb: self.color_rgb,
                width: self.width,
                points: Vec::new(),
            };
            draw_polyline(
                &mut frame,
                &state.active_points,
                preview.iced_color(),
                self.width as f32,
            );
        }

        vec![frame.into_geometry()]
    }
}
