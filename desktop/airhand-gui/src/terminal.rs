//! 基于 `alacritty_terminal 0.26` + Iced `Canvas` 的远程终端视图（对应原 `TerminalView.tsx`）。
//!
//! * 使用 `alacritty_terminal::Term` 解析远端 PTY 的 VT100/ANSI 字节流；
//! * 在 `iced::widget::Canvas` 中以等宽字体逐行绘制字符网格、ANSI 颜色与光标。

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::Config;
use alacritty_terminal::vte::ansi::{Color as AnsiColor, NamedColor, Processor};
use iced::mouse;
use iced::widget::canvas::{self, Geometry, Text};
use iced::{Color, Font, Point, Rectangle, Renderer, Size, Theme};

#[derive(Clone, Copy)]
struct TermDims {
    cols: usize,
    rows: usize,
}

impl Dimensions for TermDims {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

#[derive(Default, Clone)]
struct NullListener;

impl EventListener for NullListener {
    fn send_event(&self, _event: Event) {}
}

/// 单个远程终端标签页的解析与网格状态。
pub struct TerminalState {
    term: Term<NullListener>,
    parser: Processor,
    cols: usize,
    rows: usize,
}

impl TerminalState {
    pub fn new(cols: usize, rows: usize) -> Self {
        let cols = cols.clamp(20, 400);
        let rows = rows.clamp(5, 200);
        let dims = TermDims { cols, rows };
        let term = Term::new(Config::default(), &dims, NullListener);
        Self {
            term,
            parser: Processor::new(),
            cols,
            rows,
        }
    }

    /// 喂入来自远端 PTY 的原始字节流（`SessionEvent::TerminalOutput`）。
    pub fn feed(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.term, bytes);
    }

    #[allow(dead_code)]
    pub fn resize(&mut self, cols: usize, rows: usize) {
        let cols = cols.clamp(20, 400);
        let rows = rows.clamp(5, 200);
        if cols == self.cols && rows == self.rows {
            return;
        }
        self.cols = cols;
        self.rows = rows;
        self.term.resize(TermDims { cols, rows });
    }

    pub fn dimensions(&self) -> (usize, usize) {
        (self.cols, self.rows)
    }

    /// 读取指定行文本（去除尾部空格，供测试与剪贴板复制使用）。
    #[allow(dead_code)]
    pub fn line_text(&self, row: usize) -> String {
        if row >= self.rows {
            return String::new();
        }
        let grid = self.term.grid();
        let line = Line(row as i32);
        let mut s = String::with_capacity(self.cols);
        for col in 0..self.cols {
            s.push(grid[line][Column(col)].c);
        }
        s.trim_end().to_string()
    }
}

/// Iced `Canvas` 终端渲染程序。
pub struct TerminalCanvas<'a> {
    pub state: &'a TerminalState,
    pub font_size: f32,
}

impl<'a, Message> canvas::Program<Message> for TerminalCanvas<'a> {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let bg = Color::from_rgb8(10, 14, 23);
        frame.fill_rectangle(Point::ORIGIN, bounds.size(), bg);

        let cell_h = self.font_size * 1.35;
        let cell_w = self.font_size * 0.6;
        let pad_x = 10.0;
        let pad_y = 8.0;

        let grid = self.state.term.grid();
        let (cols, rows) = self.state.dimensions();
        let cursor_pt = grid.cursor.point;

        for r in 0..rows {
            let y = pad_y + r as f32 * cell_h;
            if y > bounds.height {
                break;
            }
            let line = Line(r as i32);
            // 按相同前景色分段绘制，避免整行被最后一个非空字符染成同一颜色
            let mut seg_start = 0usize;
            let mut seg_text = String::new();
            let mut seg_fg = Color::from_rgb8(226, 232, 240);
            for c in 0..cols {
                let cell = &grid[line][Column(c)];
                let fg = ansi_to_color(cell.fg, true);
                if seg_text.is_empty() {
                    seg_start = c;
                    seg_fg = fg;
                    seg_text.push(cell.c);
                } else if fg == seg_fg {
                    seg_text.push(cell.c);
                } else {
                    let trimmed = seg_text.trim_end();
                    if !trimmed.is_empty() {
                        frame.fill_text(Text {
                            content: trimmed.to_string(),
                            position: Point::new(pad_x + seg_start as f32 * cell_w, y),
                            color: seg_fg,
                            size: self.font_size.into(),
                            font: Font::MONOSPACE,
                            ..Text::default()
                        });
                    }
                    seg_text.clear();
                    seg_start = c;
                    seg_fg = fg;
                    seg_text.push(cell.c);
                }
            }
            let trimmed = seg_text.trim_end();
            if !trimmed.is_empty() {
                frame.fill_text(Text {
                    content: trimmed.to_string(),
                    position: Point::new(pad_x + seg_start as f32 * cell_w, y),
                    color: seg_fg,
                    size: self.font_size.into(),
                    font: Font::MONOSPACE,
                    ..Text::default()
                });
            }

            if cursor_pt.line.0 == r as i32 {
                let cx = pad_x + cursor_pt.column.0 as f32 * cell_w;
                frame.fill_rectangle(
                    Point::new(cx, y),
                    Size::new(cell_w.max(2.0), cell_h),
                    Color::from_rgba8(96, 165, 250, 0.7),
                );
            }
        }

        vec![frame.into_geometry()]
    }
}

fn ansi_to_color(color: AnsiColor, is_fg: bool) -> Color {
    match color {
        AnsiColor::Spec(rgb) => Color::from_rgb8(rgb.r, rgb.g, rgb.b),
        AnsiColor::Named(named) => match named {
            NamedColor::Black => Color::from_rgb8(15, 23, 42),
            NamedColor::Red => Color::from_rgb8(248, 113, 113),
            NamedColor::Green => Color::from_rgb8(74, 222, 128),
            NamedColor::Yellow => Color::from_rgb8(250, 204, 21),
            NamedColor::Blue => Color::from_rgb8(96, 165, 250),
            NamedColor::Magenta => Color::from_rgb8(192, 132, 252),
            NamedColor::Cyan => Color::from_rgb8(34, 211, 238),
            NamedColor::White | NamedColor::Foreground | NamedColor::BrightForeground => {
                Color::from_rgb8(226, 232, 240)
            }
            NamedColor::Background => Color::from_rgb8(10, 14, 23),
            _ if is_fg => Color::from_rgb8(226, 232, 240),
            _ => Color::from_rgb8(10, 14, 23),
        },
        AnsiColor::Indexed(_) => {
            if is_fg {
                Color::from_rgb8(226, 232, 240)
            } else {
                Color::from_rgb8(10, 14, 23)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ansi_output_and_cursor_movement() {
        let mut term = TerminalState::new(80, 24);
        term.feed(b"\x1b[32mairhand@linux\x1b[0m:~$ echo ok\r\nok");
        assert_eq!(term.line_text(0), "airhand@linux:~$ echo ok");
        assert_eq!(term.line_text(1), "ok");
    }
}
