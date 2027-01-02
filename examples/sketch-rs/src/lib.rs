//! A drawing pad, written with the Rust SDK. The page is a toolbar of
//! ordinary elements above a surface the app draws in: the browser lays the
//! surface out and reports its size, the pointer, the wheel and the keys, and
//! the app answers with a list of shapes.

use browser_ui::prelude::*;
use browser_ui::{Color, KeyPress, Role};

const INKS: [(u32, &str); 4] = [
    (0x1f2328, "Black"),
    (0xd1242f, "Red"),
    (0x2f6fb5, "Blue"),
    (0x1a7f37, "Green"),
];
const PAPER: u32 = 0xfdfdfb;
const GRID: u32 = 0xe4e6e8;
/// The most points kept; drawing stops at this until the pad is cleared.
const MAX_POINTS: usize = 20_000;

/// How wide the pen can be, in pixels.
const WIDTHS: std::ops::RangeInclusive<f32> = 1.0..=40.0;
/// How far the wheel scrolls to make the pen a pixel wider or narrower.
const SCROLL_PER_PIXEL: f32 = 20.0;

struct Stroke {
    ink: Color,
    width: f32,
    points: Vec<Point>,
}

struct Sketch {
    /// The surface's size, once the browser has laid it out.
    size: Option<Size>,
    strokes: Vec<Stroke>,
    ink: Color,
    /// The pen's width before it is rounded to whole pixels, so that a
    /// touchpad's small steps add up.
    width: f32,
    /// Whether the pointer is down and adding to the last stroke.
    drawing: bool,
}

impl Sketch {
    fn points(&self) -> usize {
        self.strokes.iter().map(|stroke| stroke.points.len()).sum()
    }

    fn on_pointer(&mut self, pointer: Pointer, cx: &mut Context) {
        match pointer {
            Pointer::Down(at) => {
                if self.points() < MAX_POINTS {
                    self.drawing = true;
                    self.strokes.push(Stroke {
                        ink: self.ink,
                        width: self.width.round(),
                        points: vec![at],
                    });
                    cx.notify();
                }
            }
            Pointer::Moved(at) => {
                if self.drawing
                    && self.points() < MAX_POINTS
                    && let Some(stroke) = self.strokes.last_mut()
                {
                    stroke.points.push(at);
                    cx.notify();
                }
            }
            Pointer::Up(_) => self.drawing = false,
        }
    }

    /// Scrolling up makes the pen wider, scrolling down narrower.
    fn on_wheel(&mut self, scrolled: Point, cx: &mut Context) {
        let width = self.width - scrolled.y / SCROLL_PER_PIXEL;
        self.width = width.clamp(*WIDTHS.start(), *WIDTHS.end());
        cx.notify();
    }

    /// Z or Backspace takes back the last stroke, and Escape all of them.
    fn on_key(&mut self, pressed: &KeyPress, cx: &mut Context) {
        match pressed.key.as_str() {
            "z" | "backspace" => {
                self.strokes.pop();
            }
            "escape" => self.strokes.clear(),
            _ => return,
        }
        self.drawing = false;
        cx.notify();
    }

    fn picture(&self) -> Drawing {
        let Some(size) = self.size else {
            return Drawing::new();
        };
        let mut picture = Drawing::new().rect(pt(0.0, 0.0), size.width, size.height, rgb(PAPER));
        // A grid of dots, as on dotted paper.
        let step = 24.0;
        let mut y = step;
        while y < size.height {
            let mut x = step;
            while x < size.width {
                picture = picture.rect(pt(x - 1.0, y - 1.0), 2.0, 2.0, rgb(GRID));
                x += step;
            }
            y += step;
        }
        for stroke in &self.strokes {
            picture = match stroke.points[..] {
                [only] => picture.circle(only, stroke.width / 2.0, stroke.ink),
                _ => picture.stroke(
                    Path::through(stroke.points.iter().copied()),
                    stroke.width,
                    stroke.ink,
                ),
            };
        }
        if self.strokes.is_empty() {
            picture = picture.text(
                pt(24.0, size.height / 2.0 - 12.0),
                "Press and drag to draw",
                20.0,
                rgb(0x8b949e),
            );
        }
        picture
    }

    fn swatch(&self, hex: u32, name: &str) -> Element<Self> {
        let ink = rgb(hex);
        let chosen = self.ink == ink;
        div()
            .role(Role::Button)
            .label(format!("{name} ink"))
            .w(28.0)
            .h(28.0)
            .rounded(14.0)
            .bg(ink)
            .border(3.0)
            .border_color(rgb(if chosen { 0xffffff } else { 0x30363d }))
            .cursor_pointer()
            .on_click(move |this: &mut Self, cx| {
                this.ink = ink;
                cx.notify();
            })
    }
}

impl Render for Sketch {
    fn render(&mut self) -> Element<Self> {
        let count = match self.strokes.len() {
            1 => "1 stroke".to_owned(),
            count => format!("{count} strokes"),
        };
        let toolbar = div()
            .items_center()
            .gap(10.0)
            .p_xy(16.0, 10.0)
            .bg(rgb(0x30363d))
            .text_color(rgb(0xffffff))
            .children(INKS.map(|(hex, name)| self.swatch(hex, name)))
            .child(div().flex_1())
            .child(text(format!("Pen {} px", self.width.round())))
            .child(text(count.clone()))
            .child(
                div()
                    .role(Role::Button)
                    .p_xy(12.0, 6.0)
                    .rounded(6.0)
                    .bg(rgb(0x57606a))
                    .hover(|style| style.bg(rgb(0x6e7781)))
                    .cursor_pointer()
                    .on_click(|this: &mut Self, cx| {
                        this.strokes.clear();
                        this.drawing = false;
                        cx.notify();
                    })
                    .child(text("Clear")),
            );

        // Around the toolbar too, so that keys are heard while a button has the keyboard.
        div()
            .size_full()
            .flex_col()
            .on_key(Self::on_key)
            .child(toolbar)
            .child(
                surface(self.picture())
                    .label(format!("Drawing pad with {count}"))
                    .role(Role::Image)
                    .w_full()
                    .flex_1()
                    .on_resize(|this: &mut Self, size, cx| {
                        this.size = Some(size);
                        cx.notify();
                    })
                    .on_pointer(Self::on_pointer)
                    .on_wheel(Self::on_wheel),
            )
    }
}

browser_ui::app!(Sketch, |_url| Sketch {
    size: None,
    strokes: Vec::new(),
    ink: rgb(INKS[0].0),
    width: 4.0,
    drawing: false,
});
