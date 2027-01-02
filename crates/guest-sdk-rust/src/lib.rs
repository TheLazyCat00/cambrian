//! Write apps for the browser's app platform in Rust.
//!
//! An app is a view: a type that holds state and describes its interface in
//! [`Render::render`]. The description is rebuilt after a handler calls
//! [`Context::notify`], compared with the previous one, and only the
//! differences are sent to the browser.
//!
//! ```ignore
//! use browser_ui::prelude::*;
//!
//! struct Counter {
//!     count: i32,
//! }
//!
//! impl Render for Counter {
//!     fn render(&mut self) -> Element<Self> {
//!         div()
//!             .flex_col()
//!             .gap(12.0)
//!             .child(text(format!("Count: {}", self.count)))
//!             .child(
//!                 div()
//!                     .role(Role::Button)
//!                     .bg(rgb(0x2f6fb5))
//!                     .hover(|style| style.bg(rgb(0x3b82d0)))
//!                     .on_click(|this: &mut Self, cx| {
//!                         this.count += 1;
//!                         cx.notify();
//!                     })
//!                     .child(text("Add one")),
//!             )
//!     }
//! }
//!
//! browser_ui::app!(Counter, |_url| Counter { count: 0 });
//! ```
//!
//! Children are matched to the previous description by position, so a list
//! that changes in the middle re-sends what follows the change.

mod draw;
mod element;
mod reconcile;

#[doc(hidden)]
// The generated `on-event` takes every field of an event on its own.
#[allow(clippy::too_many_arguments)]
pub mod bindings {
    wit_bindgen::generate!({
        world: "app",
        path: "../../wit",
        additional_derives: [PartialEq],
        pub_export_macro: true,
        export_macro_name: "export_app",
    });
}

pub use bindings::browser::ui::http::{Method, Request, Response};
pub use bindings::browser::ui::types::{
    Align, Animation, Color, Cursor, Direction, DrawCommand, Edges, Event, EventKind, FilledPath,
    InteractionState, Justify, KeyPress, Keyframe, Length, NodeKind, PathSegment, Point, Rectangle,
    Role, Semantics, Size, StrokedPath, StyleProp, TextAlign, TextLine,
};
pub use draw::{Drawing, Path, Pointer, pt};
pub use element::{
    Animate, Element, Frame, Style, Styled, animation, auto, div, fraction, rgb, rgba, scroll,
    surface, text, text_input,
};
pub use reconcile::{Context, Render};

impl Request {
    /// A request for `url`: a path starting with `/`, or an absolute URL at
    /// the origin the app was loaded from. Other origins are refused.
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            method: Method::Get,
            url: url.into(),
            headers: Vec::new(),
            body: None,
        }
    }

    /// A request that sends `body` to `url`.
    pub fn post(url: impl Into<String>, body: impl Into<Vec<u8>>) -> Self {
        Self {
            method: Method::Post,
            body: Some(body.into()),
            ..Self::get(url)
        }
    }

    /// Adds a header. The browser leaves out those it sets itself, such as
    /// `Host`, `Content-Length` and `Accept-Encoding`.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }
}

impl Response {
    /// The body as text, if it is UTF-8.
    pub fn text(&self) -> Option<&str> {
        std::str::from_utf8(&self.body).ok()
    }
}

/// A small store of named values kept by the browser for the origin the app
/// was loaded from. Every app from that origin sees the same store.
pub mod storage {
    use crate::bindings::browser::ui::storage;

    pub fn get(key: &str) -> Option<Vec<u8>> {
        storage::get(key)
    }

    /// The value as text, if there is one and it is UTF-8.
    pub fn get_text(key: &str) -> Option<String> {
        String::from_utf8(get(key)?).ok()
    }

    /// Fails when the origin's store is full or the key is too long.
    pub fn set(key: &str, value: impl AsRef<[u8]>) -> Result<(), String> {
        storage::set(key, value.as_ref())
    }

    pub fn remove(key: &str) {
        storage::remove(key);
    }
}

/// Messages for whoever is developing the app. They are shown in the
/// browser's developer tools, in the Console, and nowhere on the page.
/// `println!`, `eprintln!` and a panic's message go to the same place.
///
/// ```ignore
/// use browser_ui::console;
/// console::warn(format!("no answer for request {id}"));
/// ```
pub mod console {
    use crate::bindings::browser::ui::console::{self, Level};

    pub fn debug(message: impl AsRef<str>) {
        console::log(Level::Debug, message.as_ref());
    }

    pub fn info(message: impl AsRef<str>) {
        console::log(Level::Info, message.as_ref());
    }

    pub fn warn(message: impl AsRef<str>) {
        console::log(Level::Warn, message.as_ref());
    }

    pub fn error(message: impl AsRef<str>) {
        console::log(Level::Error, message.as_ref());
    }
}

pub mod prelude {
    pub use crate::{
        Context, Drawing, Element, Path, Point, Pointer, Render, Request, Response, Role, Size,
        Styled, animation, auto, div, fraction, pt, rgb, rgba, scroll, surface, text, text_input,
    };
}

use std::any::Any;
use std::cell::RefCell;

use bindings::browser::ui::{http, tree};
use reconcile::{Runtime, Sink};

/// Declares the app: the view type and how to make one from the URL the app
/// was loaded from. Use once, in the crate that builds the component.
#[macro_export]
macro_rules! app {
    ($view:ty, $new:expr) => {
        struct __BrowserUiApp;

        impl $crate::bindings::Guest for __BrowserUiApp {
            fn init(url: String) {
                let new: fn(String) -> $view = $new;
                $crate::__start(new(url));
            }

            fn on_event(id: u32, event: $crate::Event) {
                $crate::__on_event::<$view>(id, event);
            }

            fn on_response(id: u32, response: Result<$crate::Response, String>) {
                $crate::__on_response::<$view>(id, response);
            }
        }

        $crate::bindings::export_app!(__BrowserUiApp with_types_in $crate::bindings);
    };
}

thread_local! {
    /// The running app: a `Runtime<V, Browser>` for the app's view type `V`.
    static RUNTIME: RefCell<Option<Box<dyn Any>>> = const { RefCell::new(None) };
}

#[doc(hidden)]
pub fn __start<V: Render>(view: V) {
    let mut runtime = Runtime::new(view, Browser);
    runtime.start();
    RUNTIME.with(|slot| *slot.borrow_mut() = Some(Box::new(runtime)));
}

#[doc(hidden)]
pub fn __on_event<V: Render>(id: u32, event: Event) {
    RUNTIME.with(|slot| {
        let mut slot = slot.borrow_mut();
        if let Some(runtime) = slot
            .as_mut()
            .and_then(|any| any.downcast_mut::<Runtime<V, Browser>>())
        {
            runtime.dispatch(id, event);
        }
    });
}

#[doc(hidden)]
pub fn __on_response<V: Render>(id: u32, response: Result<Response, String>) {
    RUNTIME.with(|slot| {
        let mut slot = slot.borrow_mut();
        if let Some(runtime) = slot
            .as_mut()
            .and_then(|any| any.downcast_mut::<Runtime<V, Browser>>())
        {
            runtime.respond(id, response);
        }
    });
}

/// Sends changes to the browser.
struct Browser;

impl Sink for Browser {
    fn create_node(&mut self, id: u32, kind: NodeKind) {
        tree::create_node(id, kind);
    }

    fn set_text(&mut self, id: u32, text: &str) {
        tree::set_text(id, text);
    }

    fn set_style(&mut self, id: u32, style: &[StyleProp]) {
        tree::set_style(id, style);
    }

    fn set_state_style(&mut self, id: u32, state: InteractionState, style: &[StyleProp]) {
        tree::set_state_style(id, state, style);
    }

    fn set_semantics(&mut self, id: u32, semantics: &Semantics) {
        tree::set_semantics(id, semantics);
    }

    fn set_drawing(&mut self, id: u32, commands: &[DrawCommand]) {
        tree::set_drawing(id, commands);
    }

    fn set_link(&mut self, id: u32, url: Option<&str>) {
        tree::set_link(id, url);
    }

    fn append_child(&mut self, parent: u32, child: u32) {
        tree::append_child(parent, child);
    }

    fn insert_before(&mut self, parent: u32, child: u32, before: u32) {
        tree::insert_before(parent, child, before);
    }

    fn remove(&mut self, id: u32) {
        tree::remove(id);
    }

    fn listen(&mut self, id: u32, kind: EventKind) {
        tree::listen(id, kind);
    }

    fn unlisten(&mut self, id: u32, kind: EventKind) {
        tree::unlisten(id, kind);
    }

    fn commit(&mut self) {
        tree::commit();
    }

    fn fetch(&mut self, id: u32, request: &Request) {
        http::fetch(id, request);
    }
}
