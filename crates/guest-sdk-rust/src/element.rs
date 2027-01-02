//! Describing an interface: elements and their styles.

use std::rc::Rc;

use crate::draw::{Drawing, Pointer};
use crate::reconcile::Context;
use crate::{
    Align, Animation, Color, Cursor, Direction, DrawCommand, Edges, Justify, KeyPress, Keyframe,
    Length, NodeKind, Point, Role, Semantics, Size, StyleProp, TextAlign,
};

pub(crate) type ClickHandler<V> = Rc<dyn Fn(&mut V, &mut Context)>;
pub(crate) type TextHandler<V> = Rc<dyn Fn(&mut V, &str, &mut Context)>;
pub(crate) type ResizeHandler<V> = Rc<dyn Fn(&mut V, Size, &mut Context)>;
pub(crate) type PointerHandler<V> = Rc<dyn Fn(&mut V, Pointer, &mut Context)>;
pub(crate) type WheelHandler<V> = Rc<dyn Fn(&mut V, Point, &mut Context)>;
pub(crate) type KeyHandler<V> = Rc<dyn Fn(&mut V, &KeyPress, &mut Context)>;

/// A description of one node and what is inside it, for a view of type `V`.
pub struct Element<V> {
    pub(crate) kind: NodeKind,
    pub(crate) text: String,
    pub(crate) style: Vec<StyleProp>,
    pub(crate) hover: Vec<StyleProp>,
    pub(crate) active: Vec<StyleProp>,
    pub(crate) focus: Vec<StyleProp>,
    pub(crate) semantics: Option<Semantics>,
    pub(crate) on_click: Option<ClickHandler<V>>,
    pub(crate) on_text_changed: Option<TextHandler<V>>,
    pub(crate) link: Option<String>,
    pub(crate) drawing: Vec<DrawCommand>,
    pub(crate) on_resize: Option<ResizeHandler<V>>,
    pub(crate) on_pointer: Option<PointerHandler<V>>,
    pub(crate) on_wheel: Option<WheelHandler<V>>,
    pub(crate) on_key: Option<KeyHandler<V>>,
    pub(crate) children: Vec<Element<V>>,
}

fn element<V>(kind: NodeKind, text: String) -> Element<V> {
    Element {
        kind,
        text,
        style: Vec::new(),
        hover: Vec::new(),
        active: Vec::new(),
        focus: Vec::new(),
        semantics: None,
        on_click: None,
        on_text_changed: None,
        link: None,
        drawing: Vec::new(),
        on_resize: None,
        on_pointer: None,
        on_wheel: None,
        on_key: None,
        children: Vec::new(),
    }
}

/// A container. Its children are laid out with flexbox, in a row by default.
pub fn div<V>() -> Element<V> {
    element(NodeKind::Box, String::new())
}

/// A run of text. It takes its colour, size and weight from the nearest
/// enclosing element that sets them.
pub fn text<V>(text: impl Into<String>) -> Element<V> {
    element(NodeKind::Text, text.into())
}

/// A container whose content scrolls vertically when it does not fit.
pub fn scroll<V>() -> Element<V> {
    element(NodeKind::Scroll, String::new())
}

/// A single-line text field showing `value`. The browser does the editing;
/// keep the value in the view and update it in [`Element::on_text_changed`].
pub fn text_input<V>(value: impl Into<String>) -> Element<V> {
    element(NodeKind::TextInput, value.into())
}

/// An area showing `drawing`. It is laid out like any other element, so give
/// it a size (or let it grow); to draw to fit, keep the size
/// [`Element::on_resize`] reports in the view. Give it a
/// [`label`](Element::label): a drawing says nothing to assistive technology.
pub fn surface<V>(drawing: Drawing) -> Element<V> {
    let mut surface = element(NodeKind::Surface, String::new());
    surface.drawing = drawing.commands;
    surface
}

impl<V> Element<V> {
    /// Adds a child. Text, text inputs and surfaces cannot have children.
    pub fn child(mut self, child: Element<V>) -> Self {
        self.children.push(child);
        self
    }

    pub fn children(mut self, children: impl IntoIterator<Item = Element<V>>) -> Self {
        self.children.extend(children);
        self
    }

    /// Style applied over the element's own while the pointer is over it.
    pub fn hover(mut self, style: impl FnOnce(Style) -> Style) -> Self {
        self.hover = style(Style::default()).props;
        self
    }

    /// Style applied over the element's own while it is being pressed.
    pub fn active(mut self, style: impl FnOnce(Style) -> Style) -> Self {
        self.active = style(Style::default()).props;
        self
    }

    /// Style applied over the element's own while it has keyboard focus.
    pub fn focus(mut self, style: impl FnOnce(Style) -> Style) -> Self {
        self.focus = style(Style::default()).props;
        self
    }

    /// What the element is, for assistive technology.
    pub fn role(mut self, role: Role) -> Self {
        self.semantics_mut().role = role;
        self
    }

    /// The element's accessible name, when the text inside it is not enough.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.semantics_mut().label = Some(label.into());
        self
    }

    fn semantics_mut(&mut self) -> &mut Semantics {
        self.semantics.get_or_insert(Semantics {
            role: Role::None,
            label: None,
        })
    }

    /// Makes the element a link: a click takes the tab to `url`, which may be
    /// relative to the URL the app was loaded from. The browser follows it
    /// without calling the app.
    pub fn link(mut self, url: impl Into<String>) -> Self {
        self.link = Some(url.into());
        self
    }

    /// Runs `handler` when the element is clicked. Call [`Context::notify`]
    /// in it after changing the view, so the interface is described again.
    pub fn on_click(mut self, handler: impl Fn(&mut V, &mut Context) + 'static) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }

    /// Runs `handler` with a text input's whole new text when the user edits it.
    pub fn on_text_changed(
        mut self,
        handler: impl Fn(&mut V, &str, &mut Context) + 'static,
    ) -> Self {
        self.on_text_changed = Some(Rc::new(handler));
        self
    }

    /// Runs `handler` with the size of a surface or a box once it is laid out, and again
    /// whenever its size changes.
    pub fn on_resize(mut self, handler: impl Fn(&mut V, Size, &mut Context) + 'static) -> Self {
        self.on_resize = Some(Rc::new(handler));
        self
    }

    /// Runs `handler` when the pointer is pressed, moved or released in a
    /// surface or a box.
    pub fn on_pointer(mut self, handler: impl Fn(&mut V, Pointer, &mut Context) + 'static) -> Self {
        self.on_pointer = Some(Rc::new(handler));
        self
    }

    /// Runs `handler` with how far the wheel scrolled over a surface or a box.
    pub fn on_wheel(mut self, handler: impl Fn(&mut V, Point, &mut Context) + 'static) -> Self {
        self.on_wheel = Some(Rc::new(handler));
        self
    }

    /// Runs `handler` when a key is pressed while the keyboard is in the
    /// element, or nowhere in the page.
    pub fn on_key(mut self, handler: impl Fn(&mut V, &KeyPress, &mut Context) + 'static) -> Self {
        self.on_key = Some(Rc::new(handler));
        self
    }
}

/// A set of style properties on their own, as used for hover and pressed styles.
#[derive(Default)]
pub struct Style {
    pub(crate) props: Vec<StyleProp>,
}

impl Styled for Style {
    fn props_mut(&mut self) -> &mut Vec<StyleProp> {
        &mut self.props
    }
}

impl<V> Styled for Element<V> {
    fn props_mut(&mut self) -> &mut Vec<StyleProp> {
        &mut self.style
    }
}

/// A length in pixels.
impl From<f32> for Length {
    fn from(pixels: f32) -> Self {
        Length::Px(pixels)
    }
}

/// A fraction of the parent's size, from 0 to 1.
pub fn fraction(fraction: f32) -> Length {
    Length::Fraction(fraction)
}

pub fn auto() -> Length {
    Length::Auto
}

/// A look that changes over time by itself, for [`Styled::animate`]. One
/// run takes `millis`; the node passes through the frames given, going
/// evenly from each to the next, and is as its own style has it before
/// the first and after the last.
///
/// ```ignore
/// div().animate(animation(1200).forever().alternate().frame(100.0, |at| at.opacity(0.3)))
/// ```
pub fn animation(millis: u32) -> Animate {
    Animate(Animation {
        duration: millis,
        repeat: 1,
        alternate: false,
        frames: Vec::new(),
    })
}

/// An animation being described.
#[derive(Debug, Clone, PartialEq)]
pub struct Animate(Animation);

impl Animate {
    /// Runs for as long as the node is there.
    pub fn forever(mut self) -> Self {
        self.0.repeat = 0;
        self
    }

    /// Runs so many times and comes to rest.
    pub fn times(mut self, runs: u32) -> Self {
        self.0.repeat = runs.max(1);
        self
    }

    /// Every second run goes backwards.
    pub fn alternate(mut self) -> Self {
        self.0.alternate = true;
        self
    }

    /// How the node looks `percent` of the way through a run.
    pub fn frame(mut self, percent: f32, look: impl FnOnce(Frame) -> Frame) -> Self {
        let frame = look(Frame(Keyframe {
            at: (percent / 100.0).clamp(0.0, 1.0),
            background: None,
            border_color: None,
            text_color: None,
            opacity: None,
            corner_radius: None,
            border_width: None,
            offset_x: None,
            offset_y: None,
            width: None,
            height: None,
            rotate: None,
        }));
        self.0.frames.push(frame.0);
        self
    }
}

/// One moment of an animation. What it does not say is as the node's own
/// style has it.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame(Keyframe);

impl Frame {
    pub fn bg(mut self, color: Color) -> Self {
        self.0.background = Some(color);
        self
    }
    pub fn border_color(mut self, color: Color) -> Self {
        self.0.border_color = Some(color);
        self
    }
    pub fn text_color(mut self, color: Color) -> Self {
        self.0.text_color = Some(color);
        self
    }
    pub fn opacity(mut self, opacity: f32) -> Self {
        self.0.opacity = Some(opacity);
        self
    }
    pub fn rounded(mut self, radius: f32) -> Self {
        self.0.corner_radius = Some(radius);
        self
    }
    pub fn border(mut self, width: f32) -> Self {
        self.0.border_width = Some(width);
        self
    }
    pub fn offset_x(mut self, pixels: f32) -> Self {
        self.0.offset_x = Some(pixels);
        self
    }
    pub fn offset_y(mut self, pixels: f32) -> Self {
        self.0.offset_y = Some(pixels);
        self
    }
    pub fn w(mut self, pixels: f32) -> Self {
        self.0.width = Some(pixels);
        self
    }
    pub fn h(mut self, pixels: f32) -> Self {
        self.0.height = Some(pixels);
        self
    }
    pub fn rotate(mut self, degrees: f32) -> Self {
        self.0.rotate = Some(degrees);
        self
    }
}

/// An opaque colour from `0xRRGGBB`.
pub fn rgb(hex: u32) -> Color {
    Color {
        r: (hex >> 16) as u8,
        g: (hex >> 8) as u8,
        b: hex as u8,
        a: 255,
    }
}

/// A colour from `0xRRGGBBAA`.
pub fn rgba(hex: u32) -> Color {
    Color {
        r: (hex >> 24) as u8,
        g: (hex >> 16) as u8,
        b: (hex >> 8) as u8,
        a: hex as u8,
    }
}

fn all(pixels: f32) -> Edges {
    Edges {
        top: pixels,
        right: pixels,
        bottom: pixels,
        left: pixels,
    }
}

/// Style setters, shared by elements and state styles. Setting a property
/// again replaces its earlier value.
pub trait Styled: Sized {
    #[doc(hidden)]
    fn props_mut(&mut self) -> &mut Vec<StyleProp>;

    /// Sets one property.
    fn style(mut self, prop: StyleProp) -> Self {
        let props = self.props_mut();
        props.retain(|existing| std::mem::discriminant(existing) != std::mem::discriminant(&prop));
        props.push(prop);
        self
    }

    fn flex_row(self) -> Self {
        self.style(StyleProp::Direction(Direction::Row))
    }
    fn flex_col(self) -> Self {
        self.style(StyleProp::Direction(Direction::Column))
    }
    fn flex_wrap(self) -> Self {
        self.style(StyleProp::Wrap(true))
    }
    /// Grows and shrinks to share the space left in its parent.
    fn flex_1(self) -> Self {
        self.style(StyleProp::Grow(1.0))
            .style(StyleProp::Shrink(1.0))
    }
    fn flex_grow(self, factor: f32) -> Self {
        self.style(StyleProp::Grow(factor))
    }
    fn flex_shrink(self, factor: f32) -> Self {
        self.style(StyleProp::Shrink(factor))
    }
    fn justify_start(self) -> Self {
        self.style(StyleProp::Justify(Justify::Start))
    }
    fn justify_center(self) -> Self {
        self.style(StyleProp::Justify(Justify::Center))
    }
    fn justify_end(self) -> Self {
        self.style(StyleProp::Justify(Justify::End))
    }
    fn justify_between(self) -> Self {
        self.style(StyleProp::Justify(Justify::SpaceBetween))
    }
    fn justify_around(self) -> Self {
        self.style(StyleProp::Justify(Justify::SpaceAround))
    }
    fn items_start(self) -> Self {
        self.style(StyleProp::AlignItems(Align::Start))
    }
    fn items_center(self) -> Self {
        self.style(StyleProp::AlignItems(Align::Center))
    }
    fn items_end(self) -> Self {
        self.style(StyleProp::AlignItems(Align::End))
    }
    fn items_stretch(self) -> Self {
        self.style(StyleProp::AlignItems(Align::Stretch))
    }
    /// Space between children, in pixels.
    fn gap(self, pixels: f32) -> Self {
        self.style(StyleProp::Gap(pixels))
    }
    fn w(self, width: impl Into<Length>) -> Self {
        self.style(StyleProp::Width(width.into()))
    }
    fn h(self, height: impl Into<Length>) -> Self {
        self.style(StyleProp::Height(height.into()))
    }
    fn w_full(self) -> Self {
        self.w(fraction(1.0))
    }
    fn h_full(self) -> Self {
        self.h(fraction(1.0))
    }
    fn size_full(self) -> Self {
        self.w_full().h_full()
    }
    fn min_w(self, width: impl Into<Length>) -> Self {
        self.style(StyleProp::MinWidth(width.into()))
    }
    fn min_h(self, height: impl Into<Length>) -> Self {
        self.style(StyleProp::MinHeight(height.into()))
    }
    fn max_w(self, width: impl Into<Length>) -> Self {
        self.style(StyleProp::MaxWidth(width.into()))
    }
    fn max_h(self, height: impl Into<Length>) -> Self {
        self.style(StyleProp::MaxHeight(height.into()))
    }
    /// Padding on every side, in pixels.
    fn p(self, pixels: f32) -> Self {
        self.style(StyleProp::Padding(all(pixels)))
    }
    /// Padding left and right of `x` and above and below of `y`, in pixels.
    fn p_xy(self, x: f32, y: f32) -> Self {
        self.style(StyleProp::Padding(Edges {
            top: y,
            right: x,
            bottom: y,
            left: x,
        }))
    }
    fn padding(self, edges: Edges) -> Self {
        self.style(StyleProp::Padding(edges))
    }
    /// Margin on every side, in pixels.
    fn m(self, pixels: f32) -> Self {
        self.style(StyleProp::Margin(all(pixels)))
    }
    fn margin(self, edges: Edges) -> Self {
        self.style(StyleProp::Margin(edges))
    }
    fn bg(self, color: Color) -> Self {
        self.style(StyleProp::Background(color))
    }
    /// A border of this width in pixels on every side.
    fn border(self, width: f32) -> Self {
        self.style(StyleProp::BorderWidth(width))
    }
    fn border_color(self, color: Color) -> Self {
        self.style(StyleProp::BorderColor(color))
    }
    /// Corner radius in pixels.
    fn rounded(self, radius: f32) -> Self {
        self.style(StyleProp::CornerRadius(radius))
    }
    fn opacity(self, opacity: f32) -> Self {
        self.style(StyleProp::Opacity(opacity))
    }

    /// Eases the node from one look to another, over this many
    /// milliseconds, whenever its colours, opacity, corner radius or
    /// border width change: on a new render, or under the pointer.
    fn transition(self, millis: u32) -> Self {
        self.style(StyleProp::Transition(millis))
    }

    /// Fades the node in, over this many milliseconds, when it first shows.
    fn appear(self, millis: u32) -> Self {
        self.style(StyleProp::Appear(millis))
    }

    /// Draws the node this many pixels to the right of where it is laid
    /// out, moving nothing else.
    fn offset_x(self, pixels: f32) -> Self {
        self.style(StyleProp::OffsetX(pixels))
    }

    /// Draws the node this many pixels below where it is laid out.
    fn offset_y(self, pixels: f32) -> Self {
        self.style(StyleProp::OffsetY(pixels))
    }

    /// Cuts what is in the node off at its edges.
    fn clip(self) -> Self {
        self.style(StyleProp::Clip(true))
    }

    /// Turns what the node draws this many degrees clockwise about its
    /// middle: a surface's shapes, or a box with nothing in it.
    fn rotate(self, degrees: f32) -> Self {
        self.style(StyleProp::Rotate(degrees))
    }

    /// Has the node's look change over time by itself: see [`animation`].
    fn animate(self, animation: Animate) -> Self {
        self.style(StyleProp::Animation(animation.0))
    }
    fn cursor_pointer(self) -> Self {
        self.style(StyleProp::Cursor(Cursor::Pointer))
    }
    fn text_color(self, color: Color) -> Self {
        self.style(StyleProp::TextColor(color))
    }
    /// Text size in pixels.
    fn text_size(self, pixels: f32) -> Self {
        self.style(StyleProp::TextSize(pixels))
    }
    /// 100 to 900; 400 is regular.
    fn font_weight(self, weight: u16) -> Self {
        self.style(StyleProp::TextWeight(weight))
    }
    fn bold(self) -> Self {
        self.font_weight(700)
    }
    fn text_center(self) -> Self {
        self.style(StyleProp::TextAlign(TextAlign::Center))
    }
}
