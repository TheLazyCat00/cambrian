//! Drawing in a surface: a list of shapes and text the browser draws.

use crate::{
    Color, DrawCommand, FilledPath, PathSegment, Point, Rectangle, Size, StrokedPath, TextLine,
};

/// A point in a surface, in pixels from its top left corner.
pub fn pt(x: f32, y: f32) -> Point {
    Point { x, y }
}

/// What the pointer did in a surface or a box, and where.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pointer {
    /// The main button was pressed.
    Down(Point),
    /// The pointer moved, pressed or not.
    Moved(Point),
    /// The main button was released. A drag that leaves the surface still
    /// ends with this, at a point outside it.
    Up(Point),
}

/// An outline made of lines and curves, to fill or to stroke.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Path {
    segments: Vec<PathSegment>,
}

impl Path {
    pub fn new() -> Self {
        Self::default()
    }

    /// A path through `points` in order, with straight lines.
    pub fn through(points: impl IntoIterator<Item = Point>) -> Self {
        let mut points = points.into_iter();
        let mut path = Self::new();
        if let Some(first) = points.next() {
            path = path.move_to(first);
        }
        points.fold(path, Self::line_to)
    }

    /// A circle, as four curves.
    pub fn circle(center: Point, radius: f32) -> Self {
        // How far a control point sits along the tangent for a quarter turn.
        let k = radius * 0.552_284_8;
        let Point { x, y } = center;
        Self::new()
            .move_to(pt(x + radius, y))
            .cubic_to(
                pt(x + radius, y + k),
                pt(x + k, y + radius),
                pt(x, y + radius),
            )
            .cubic_to(
                pt(x - k, y + radius),
                pt(x - radius, y + k),
                pt(x - radius, y),
            )
            .cubic_to(
                pt(x - radius, y - k),
                pt(x - k, y - radius),
                pt(x, y - radius),
            )
            .cubic_to(
                pt(x + k, y - radius),
                pt(x + radius, y - k),
                pt(x + radius, y),
            )
            .close()
    }

    /// Starts a new outline at `to`.
    pub fn move_to(mut self, to: Point) -> Self {
        self.segments.push(PathSegment::MoveTo(to));
        self
    }

    pub fn line_to(mut self, to: Point) -> Self {
        self.segments.push(PathSegment::LineTo(to));
        self
    }

    /// A quadratic curve to `to`, bent towards `control`.
    pub fn quad_to(mut self, control: Point, to: Point) -> Self {
        self.segments.push(PathSegment::QuadTo((control, to)));
        self
    }

    /// A cubic curve to `to`, with two control points.
    pub fn cubic_to(mut self, first: Point, second: Point, to: Point) -> Self {
        self.segments
            .push(PathSegment::CubicTo((first, second, to)));
        self
    }

    /// Joins the outline back to where it started.
    pub fn close(mut self) -> Self {
        self.segments.push(PathSegment::Close);
        self
    }
}

/// What a surface shows. Things are drawn in the order they were added, later
/// over earlier, and nothing shows outside the surface.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Drawing {
    pub(crate) commands: Vec<DrawCommand>,
}

impl Drawing {
    pub fn new() -> Self {
        Self::default()
    }

    /// How many things have been added.
    pub fn len(&self) -> usize {
        self.commands.len()
    }

    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    /// A filled rectangle with its top left corner at `origin`.
    pub fn rect(self, origin: Point, width: f32, height: f32, color: Color) -> Self {
        self.rounded_rect(origin, width, height, 0.0, color)
    }

    pub fn rounded_rect(
        mut self,
        origin: Point,
        width: f32,
        height: f32,
        corner_radius: f32,
        color: Color,
    ) -> Self {
        self.commands.push(DrawCommand::Rectangle(Rectangle {
            origin,
            size: Size { width, height },
            corner_radius,
            fill: Some(color),
            border: None,
        }));
        self
    }

    /// The outline of a rectangle, drawn just inside its edge.
    pub fn rect_outline(
        mut self,
        origin: Point,
        width: f32,
        height: f32,
        corner_radius: f32,
        line_width: f32,
        color: Color,
    ) -> Self {
        self.commands.push(DrawCommand::Rectangle(Rectangle {
            origin,
            size: Size { width, height },
            corner_radius,
            fill: None,
            border: Some((line_width, color)),
        }));
        self
    }

    /// Fills the inside of `path`.
    pub fn fill(mut self, path: Path, color: Color) -> Self {
        self.commands.push(DrawCommand::FillPath(FilledPath {
            segments: path.segments,
            color,
        }));
        self
    }

    /// Draws along `path` with a line `width` pixels wide.
    pub fn stroke(mut self, path: Path, width: f32, color: Color) -> Self {
        self.commands.push(DrawCommand::StrokePath(StrokedPath {
            segments: path.segments,
            width,
            color,
        }));
        self
    }

    /// A straight line.
    pub fn line(self, from: Point, to: Point, width: f32, color: Color) -> Self {
        self.stroke(Path::through([from, to]), width, color)
    }

    /// A filled circle.
    pub fn circle(self, center: Point, radius: f32, color: Color) -> Self {
        self.fill(Path::circle(center, radius), color)
    }

    /// One line of regular-weight text with its top left corner at `origin`.
    pub fn text(self, origin: Point, text: impl Into<String>, size: f32, color: Color) -> Self {
        self.text_weighted(origin, text, size, 400, color)
    }

    /// One line of text; `weight` is 100 to 900, and 700 is bold.
    pub fn text_weighted(
        mut self,
        origin: Point,
        text: impl Into<String>,
        size: f32,
        weight: u16,
        color: Color,
    ) -> Self {
        self.commands.push(DrawCommand::Text(TextLine {
            origin,
            text: text.into(),
            size,
            weight,
            color,
        }));
        self
    }
}
