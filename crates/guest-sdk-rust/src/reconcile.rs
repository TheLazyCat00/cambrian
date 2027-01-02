//! Turning descriptions into changes: keeps what is on screen, compares each
//! new description with it, and emits only what differs.

use std::any::Any;
use std::collections::HashMap;

use crate::draw::Pointer;
use crate::element::{
    ClickHandler, Element, KeyHandler, PointerHandler, ResizeHandler, TextHandler, WheelHandler,
};
use crate::{DrawCommand, Event, EventKind, InteractionState, NodeKind, Semantics, StyleProp};
use crate::{Request, Response};

/// A view: state that can describe its interface.
pub trait Render: Sized + 'static {
    /// Describes the interface for the view's current state.
    fn render(&mut self) -> Element<Self>;

    /// Called once, before the interface is first described. The place to
    /// make the requests the view needs to begin with.
    fn start(&mut self, _cx: &mut Context) {}
}

/// Passed to handlers.
#[derive(Default)]
pub struct Context {
    notified: bool,
    /// Whether the view asked not to be described until it says it changed.
    waits: bool,
    /// Requests made by the handler, each with a `ResponseHandler<V>` for
    /// the view type it was written for.
    requests: Vec<(Request, Box<dyn Any>)>,
}

type ResponseHandler<V> = Box<dyn FnOnce(&mut V, Result<Response, String>, &mut Context)>;

impl Context {
    /// Asks the browser to make `request` and runs `then` on the view with
    /// the answer. Only the origin the app was loaded from can be asked.
    pub fn fetch<V: 'static>(
        &mut self,
        request: Request,
        then: impl FnOnce(&mut V, Result<Response, String>, &mut Context) + 'static,
    ) {
        let then: ResponseHandler<V> = Box::new(then);
        self.requests.push((request, Box::new(then)));
    }

    /// Says the view changed, so its interface is described again once the
    /// handler returns.
    pub fn notify(&mut self) {
        self.notified = true;
    }

    /// For `start`: the view has nothing worth showing until something it
    /// asked for arrives, so it is first described when it next says it
    /// changed, and not as soon as `start` returns. Until then the browser
    /// shows what was there before: the page the visitor came from, or the
    /// document's own nodes for a box an app was given.
    ///
    /// Whatever the view waits for must end in `notify`, failure included,
    /// or nothing is ever shown.
    pub fn wait_to_render(&mut self) {
        self.waits = true;
    }
}

/// Where changes go: the browser, or a recorder in tests.
pub(crate) trait Sink {
    fn create_node(&mut self, id: u32, kind: NodeKind);
    fn set_text(&mut self, id: u32, text: &str);
    fn set_style(&mut self, id: u32, style: &[StyleProp]);
    fn set_state_style(&mut self, id: u32, state: InteractionState, style: &[StyleProp]);
    fn set_semantics(&mut self, id: u32, semantics: &Semantics);
    fn set_drawing(&mut self, id: u32, commands: &[DrawCommand]);
    fn set_link(&mut self, id: u32, url: Option<&str>);
    fn append_child(&mut self, parent: u32, child: u32);
    fn insert_before(&mut self, parent: u32, child: u32, before: u32);
    fn remove(&mut self, id: u32);
    fn listen(&mut self, id: u32, kind: EventKind);
    fn unlisten(&mut self, id: u32, kind: EventKind);
    fn commit(&mut self);
    fn fetch(&mut self, id: u32, request: &Request);
}

const ROOT: u32 = 0;

/// A node the browser has, with the description it was last given.
struct Mounted<V> {
    id: u32,
    kind: NodeKind,
    text: String,
    style: Vec<StyleProp>,
    hover: Vec<StyleProp>,
    active: Vec<StyleProp>,
    focus: Vec<StyleProp>,
    semantics: Option<Semantics>,
    on_click: Option<ClickHandler<V>>,
    on_text_changed: Option<TextHandler<V>>,
    link: Option<String>,
    drawing: Vec<DrawCommand>,
    on_resize: Option<ResizeHandler<V>>,
    on_pointer: Option<PointerHandler<V>>,
    on_wheel: Option<WheelHandler<V>>,
    on_key: Option<KeyHandler<V>>,
    children: Vec<Mounted<V>>,
}

pub(crate) struct Runtime<V, S> {
    view: V,
    /// What is inside the root node: the view's element, once rendered.
    mounted: Vec<Mounted<V>>,
    ids: Ids<S>,
    /// What to run when each request still out is answered.
    awaiting: HashMap<u32, ResponseHandler<V>>,
    next_request: u32,
}

/// Hands out node numbers and carries the sink the changes are written to.
struct Ids<S> {
    sink: S,
    next: u32,
    free: Vec<u32>,
}

impl<S: Sink> Ids<S> {
    fn allocate(&mut self) -> u32 {
        self.free.pop().unwrap_or_else(|| {
            self.next += 1;
            self.next
        })
    }

    /// Removes a node from the browser's tree and takes back its numbers.
    fn remove<V>(&mut self, node: Mounted<V>) {
        self.sink.remove(node.id);
        let mut freed = vec![node];
        while let Some(node) = freed.pop() {
            self.free.push(node.id);
            freed.extend(node.children);
        }
    }

    fn create<V>(&mut self, element: Element<V>) -> Mounted<V> {
        let id = self.allocate();
        self.sink.create_node(id, element.kind);
        if !element.text.is_empty() {
            self.sink.set_text(id, &element.text);
        }
        if !element.style.is_empty() {
            self.sink.set_style(id, &element.style);
        }
        for (state, style) in [
            (InteractionState::Hover, &element.hover),
            (InteractionState::Active, &element.active),
            (InteractionState::Focus, &element.focus),
        ] {
            if !style.is_empty() {
                self.sink.set_state_style(id, state, style);
            }
        }
        if let Some(semantics) = &element.semantics {
            self.sink.set_semantics(id, semantics);
        }
        if element.on_click.is_some() {
            self.sink.listen(id, EventKind::Click);
        }
        if element.on_text_changed.is_some() {
            self.sink.listen(id, EventKind::TextChanged);
        }
        if !element.drawing.is_empty() {
            self.sink.set_drawing(id, &element.drawing);
        }
        if let Some(url) = &element.link {
            self.sink.set_link(id, Some(url));
        }
        if element.on_resize.is_some() {
            self.sink.listen(id, EventKind::Resized);
        }
        if element.on_pointer.is_some() {
            self.sink.listen(id, EventKind::Pointer);
        }
        if element.on_wheel.is_some() {
            self.sink.listen(id, EventKind::Wheel);
        }
        if element.on_key.is_some() {
            self.sink.listen(id, EventKind::Keys);
        }
        let children = element
            .children
            .into_iter()
            .map(|child| {
                let child = self.create(child);
                self.sink.append_child(id, child.id);
                child
            })
            .collect();
        Mounted {
            id,
            kind: element.kind,
            text: element.text,
            style: element.style,
            hover: element.hover,
            active: element.active,
            focus: element.focus,
            semantics: element.semantics,
            on_click: element.on_click,
            on_text_changed: element.on_text_changed,
            link: element.link,
            drawing: element.drawing,
            on_resize: element.on_resize,
            on_pointer: element.on_pointer,
            on_wheel: element.on_wheel,
            on_key: element.on_key,
            children,
        }
    }

    /// Brings a node in line with a new description of the same kind.
    fn patch<V>(&mut self, node: &mut Mounted<V>, element: Element<V>) {
        let id = node.id;
        if node.text != element.text {
            self.sink.set_text(id, &element.text);
            node.text = element.text;
        }
        if node.style != element.style {
            self.sink.set_style(id, &element.style);
            node.style = element.style;
        }
        for (state, old, new) in [
            (InteractionState::Hover, &mut node.hover, element.hover),
            (InteractionState::Active, &mut node.active, element.active),
            (InteractionState::Focus, &mut node.focus, element.focus),
        ] {
            if *old != new {
                self.sink.set_state_style(id, state, &new);
                *old = new;
            }
        }
        if node.semantics != element.semantics {
            // A description that drops its semantics goes back to the default.
            let none = Semantics {
                role: crate::Role::None,
                label: None,
            };
            self.sink
                .set_semantics(id, element.semantics.as_ref().unwrap_or(&none));
            node.semantics = element.semantics;
        }
        for (kind, was, is) in [
            (
                EventKind::Click,
                node.on_click.is_some(),
                element.on_click.is_some(),
            ),
            (
                EventKind::TextChanged,
                node.on_text_changed.is_some(),
                element.on_text_changed.is_some(),
            ),
            (
                EventKind::Resized,
                node.on_resize.is_some(),
                element.on_resize.is_some(),
            ),
            (
                EventKind::Pointer,
                node.on_pointer.is_some(),
                element.on_pointer.is_some(),
            ),
            (
                EventKind::Wheel,
                node.on_wheel.is_some(),
                element.on_wheel.is_some(),
            ),
            (
                EventKind::Keys,
                node.on_key.is_some(),
                element.on_key.is_some(),
            ),
        ] {
            match (was, is) {
                (false, true) => self.sink.listen(id, kind),
                (true, false) => self.sink.unlisten(id, kind),
                _ => {}
            }
        }
        node.on_click = element.on_click;
        node.on_text_changed = element.on_text_changed;
        node.on_resize = element.on_resize;
        node.on_pointer = element.on_pointer;
        node.on_wheel = element.on_wheel;
        node.on_key = element.on_key;
        if node.link != element.link {
            self.sink.set_link(id, element.link.as_deref());
            node.link = element.link;
        }
        if node.drawing != element.drawing {
            self.sink.set_drawing(id, &element.drawing);
            node.drawing = element.drawing;
        }
        self.reconcile(id, &mut node.children, element.children);
    }

    /// Brings a node's children in line with new descriptions, matching them
    /// by position.
    fn reconcile<V>(&mut self, parent: u32, old: &mut Vec<Mounted<V>>, new: Vec<Element<V>>) {
        let new_len = new.len();
        for (index, element) in new.into_iter().enumerate() {
            match old.get_mut(index) {
                Some(node) if node.kind == element.kind => self.patch(node, element),
                Some(node) => {
                    let replacement = self.create(element);
                    self.sink.insert_before(parent, replacement.id, node.id);
                    let replaced = std::mem::replace(node, replacement);
                    self.remove(replaced);
                }
                None => {
                    let node = self.create(element);
                    self.sink.append_child(parent, node.id);
                    old.push(node);
                }
            }
        }
        for node in old.drain(new_len..) {
            self.remove(node);
        }
    }
}

impl<V: Render, S: Sink> Runtime<V, S> {
    pub(crate) fn new(view: V, sink: S) -> Self {
        Self {
            view,
            mounted: Vec::new(),
            ids: Ids {
                sink,
                next: ROOT,
                free: Vec::new(),
            },
            awaiting: HashMap::new(),
            next_request: 0,
        }
    }

    /// Describes the view again and sends what changed.
    pub(crate) fn render(&mut self) {
        let element = self.view.render();
        self.ids.reconcile(ROOT, &mut self.mounted, vec![element]);
        self.ids.sink.commit();
    }

    /// Lets the view begin its work, then describes it for the first time.
    pub(crate) fn start(&mut self) {
        let mut cx = Context::default();
        self.view.start(&mut cx);
        self.send_requests(&mut cx);
        if !cx.waits || cx.notified {
            self.render();
        }
    }

    /// Runs what was waiting for the answer to a request.
    pub(crate) fn respond(&mut self, id: u32, response: Result<Response, String>) {
        let Some(then) = self.awaiting.remove(&id) else {
            return;
        };
        let mut cx = Context::default();
        then(&mut self.view, response, &mut cx);
        self.finish(cx);
    }

    fn finish(&mut self, mut cx: Context) {
        self.send_requests(&mut cx);
        if cx.notified {
            self.render();
        }
    }

    fn send_requests(&mut self, cx: &mut Context) {
        for (request, then) in cx.requests.drain(..) {
            // A handler written for another view type has nothing to run on.
            let Ok(then) = then.downcast::<ResponseHandler<V>>() else {
                continue;
            };
            let id = self.next_request;
            self.next_request = self.next_request.wrapping_add(1);
            self.awaiting.insert(id, *then);
            self.ids.sink.fetch(id, &request);
        }
    }

    /// Runs the handler for an event from the browser.
    pub(crate) fn dispatch(&mut self, id: u32, event: Event) {
        let Some(node) = find(&mut self.mounted, id) else {
            return;
        };
        let mut cx = Context::default();
        match event {
            Event::Click => {
                if let Some(handler) = node.on_click.clone() {
                    handler(&mut self.view, &mut cx);
                }
            }
            Event::TextChanged(text) => {
                // The browser already shows the new text. Recording it means
                // a view that keeps the old value puts the old text back.
                node.text.clone_from(&text);
                if let Some(handler) = node.on_text_changed.clone() {
                    handler(&mut self.view, &text, &mut cx);
                }
                // Described again even without a notify, for the same reason.
                cx.notified = true;
            }
            Event::Resized(size) => {
                if let Some(handler) = node.on_resize.clone() {
                    handler(&mut self.view, size, &mut cx);
                }
            }
            Event::PointerDown(at) | Event::PointerMoved(at) | Event::PointerUp(at) => {
                let pointer = match event {
                    Event::PointerDown(_) => Pointer::Down(at),
                    Event::PointerUp(_) => Pointer::Up(at),
                    _ => Pointer::Moved(at),
                };
                if let Some(handler) = node.on_pointer.clone() {
                    handler(&mut self.view, pointer, &mut cx);
                }
            }
            Event::Wheel(by) => {
                if let Some(handler) = node.on_wheel.clone() {
                    handler(&mut self.view, by, &mut cx);
                }
            }
            Event::KeyDown(press) => {
                if let Some(handler) = node.on_key.clone() {
                    handler(&mut self.view, &press, &mut cx);
                }
            }
        }
        self.finish(cx);
    }
}

fn find<V>(nodes: &mut [Mounted<V>], id: u32) -> Option<&mut Mounted<V>> {
    for node in nodes {
        if node.id == id {
            return Some(node);
        }
        if let Some(found) = find(&mut node.children, id) {
            return Some(found);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prelude::*;

    /// Records changes as text, one per line, and clears on read.
    #[derive(Default)]
    struct Recorder(Vec<String>);

    impl Sink for Recorder {
        fn create_node(&mut self, id: u32, kind: NodeKind) {
            self.0.push(format!("create {id} {kind:?}"));
        }
        fn set_text(&mut self, id: u32, text: &str) {
            self.0.push(format!("text {id} {text:?}"));
        }
        fn set_style(&mut self, id: u32, style: &[StyleProp]) {
            self.0.push(format!("style {id} {style:?}"));
        }
        fn set_state_style(&mut self, id: u32, state: InteractionState, style: &[StyleProp]) {
            self.0.push(format!("state-style {id} {state:?} {style:?}"));
        }
        fn set_semantics(&mut self, id: u32, semantics: &Semantics) {
            self.0.push(format!(
                "semantics {id} {:?} {:?}",
                semantics.role, semantics.label
            ));
        }
        fn set_drawing(&mut self, id: u32, commands: &[DrawCommand]) {
            let kinds: Vec<&str> = commands
                .iter()
                .map(|command| match command {
                    DrawCommand::Rectangle(_) => "rectangle",
                    DrawCommand::FillPath(_) => "fill",
                    DrawCommand::StrokePath(_) => "stroke",
                    DrawCommand::Text(_) => "text",
                })
                .collect();
            self.0.push(format!("drawing {id} {kinds:?}"));
        }
        fn set_link(&mut self, id: u32, url: Option<&str>) {
            self.0.push(format!("link {id} {url:?}"));
        }
        fn append_child(&mut self, parent: u32, child: u32) {
            self.0.push(format!("append {parent} {child}"));
        }
        fn insert_before(&mut self, parent: u32, child: u32, before: u32) {
            self.0
                .push(format!("insert {parent} {child} before {before}"));
        }
        fn remove(&mut self, id: u32) {
            self.0.push(format!("remove {id}"));
        }
        fn listen(&mut self, id: u32, kind: EventKind) {
            self.0.push(format!("listen {id} {kind:?}"));
        }
        fn unlisten(&mut self, id: u32, kind: EventKind) {
            self.0.push(format!("unlisten {id} {kind:?}"));
        }
        fn commit(&mut self) {
            self.0.push("commit".into());
        }
        fn fetch(&mut self, id: u32, request: &Request) {
            self.0
                .push(format!("fetch {id} {:?} {}", request.method, request.url));
        }
    }

    struct Loader {
        items: Option<Result<String, String>>,
        reloads: u32,
    }

    impl Loader {
        fn load(&mut self, cx: &mut Context) {
            cx.fetch(Request::get("/items"), |this: &mut Self, response, cx| {
                this.items =
                    Some(response.map(|response| response.text().unwrap_or("").to_owned()));
                cx.notify();
            });
        }
    }

    impl Render for Loader {
        fn start(&mut self, cx: &mut Context) {
            self.load(cx);
        }

        fn render(&mut self) -> Element<Self> {
            let shown = match &self.items {
                None => "Loading".to_owned(),
                Some(Ok(items)) => items.clone(),
                Some(Err(error)) => format!("Failed: {error}"),
            };
            div().child(text(shown)).on_click(|this: &mut Self, cx| {
                this.reloads += 1;
                this.load(cx);
            })
        }
    }

    #[test]
    fn requests_are_sent_and_their_answers_reach_the_view() {
        let mut runtime = Runtime::new(
            Loader {
                items: None,
                reloads: 0,
            },
            Recorder(Vec::new()),
        );
        runtime.start();
        let sent = changes(&mut runtime);
        assert_eq!(sent[0], "fetch 0 Method::Get /items");
        assert!(sent.contains(&"text 2 \"Loading\"".to_owned()), "{sent:?}");

        let response = Response {
            status: 200,
            headers: Vec::new(),
            body: b"apples".to_vec(),
        };
        runtime.respond(0, Ok(response));
        assert_eq!(changes(&mut runtime), ["text 2 \"apples\"", "commit"]);

        // An answer nobody is waiting for, or a second one, changes nothing.
        runtime.respond(0, Err("late".into()));
        runtime.respond(99, Err("unknown".into()));
        assert_eq!(changes(&mut runtime), [] as [&str; 0]);

        // A handler can ask again; a failure reaches the view as one.
        runtime.dispatch(1, Event::Click);
        assert_eq!(changes(&mut runtime), ["fetch 1 Method::Get /items"]);
        runtime.respond(1, Err("refused".into()));
        assert_eq!(
            changes(&mut runtime),
            ["text 2 \"Failed: refused\"", "commit"]
        );
    }

    fn changes<V: Render>(runtime: &mut Runtime<V, Recorder>) -> Vec<String> {
        std::mem::take(&mut runtime.ids.sink.0)
    }

    struct Counter {
        count: i32,
    }

    impl Render for Counter {
        fn render(&mut self) -> Element<Self> {
            div()
                .flex_col()
                .child(text(format!("Count: {}", self.count)))
                .child(
                    div()
                        .role(Role::Button)
                        .label("Add one")
                        .hover(|style| style.bg(rgb(0x112233)))
                        .on_click(|this: &mut Self, cx| {
                            this.count += 1;
                            cx.notify();
                        })
                        .child(text("+")),
                )
                .child(div().on_click(|this: &mut Self, _| this.count = 100))
        }
    }

    #[test]
    fn first_render_creates_everything_and_commits_once() {
        let mut runtime = Runtime::new(Counter { count: 0 }, Recorder::default());
        runtime.render();
        assert_eq!(
            changes(&mut runtime),
            [
                "create 1 NodeKind::Box",
                "style 1 [StyleProp::Direction(Direction::Column)]",
                "create 2 NodeKind::Text",
                "text 2 \"Count: 0\"",
                "append 1 2",
                "create 3 NodeKind::Box",
                "state-style 3 InteractionState::Hover [StyleProp::Background(Color { r: 17, g: 34, b: 51, a: 255 })]",
                "semantics 3 Role::Button Some(\"Add one\")",
                "listen 3 EventKind::Click",
                "create 4 NodeKind::Text",
                "text 4 \"+\"",
                "append 3 4",
                "append 1 3",
                "create 5 NodeKind::Box",
                "listen 5 EventKind::Click",
                "append 1 5",
                "append 0 1",
                "commit",
            ]
        );
    }

    #[test]
    fn a_view_that_waits_is_first_described_when_its_answer_comes() {
        struct Waits(Option<String>);
        impl Render for Waits {
            fn start(&mut self, cx: &mut Context) {
                cx.wait_to_render();
                cx.fetch(Request::get("/words"), |this: &mut Self, response, cx| {
                    this.0 = Some(match response {
                        Ok(_) => "here".to_owned(),
                        Err(error) => error,
                    });
                    cx.notify();
                });
            }
            fn render(&mut self) -> Element<Self> {
                div().child(text(self.0.clone().unwrap_or_else(|| "waiting".into())))
            }
        }
        let mut runtime = Runtime::new(Waits(None), Recorder::default());
        runtime.start();
        // Asked for, and nothing drawn: not even the words for waiting.
        let sent = std::mem::take(&mut runtime.ids.sink.0);
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert!(sent[0].starts_with("fetch"), "{sent:?}");

        runtime.respond(0, Err("no answer".into()));
        let sent = &runtime.ids.sink.0;
        assert!(
            sent.iter().any(|change| change.contains("no answer")),
            "{sent:?}"
        );
        assert!(
            !sent.iter().any(|change| change.contains("waiting")),
            "{sent:?}"
        );
        assert_eq!(sent.last().map(String::as_str), Some("commit"));
    }

    #[test]
    fn a_click_sends_only_what_changed() {
        let mut runtime = Runtime::new(Counter { count: 0 }, Recorder::default());
        runtime.render();
        changes(&mut runtime);

        runtime.dispatch(3, Event::Click);
        assert_eq!(runtime.view.count, 1);
        assert_eq!(changes(&mut runtime), ["text 2 \"Count: 1\"", "commit"]);
    }

    #[test]
    fn a_handler_that_does_not_notify_sends_nothing() {
        let mut runtime = Runtime::new(Counter { count: 0 }, Recorder::default());
        runtime.render();
        changes(&mut runtime);

        runtime.dispatch(5, Event::Click);
        assert_eq!(runtime.view.count, 100);
        assert_eq!(changes(&mut runtime), [] as [&str; 0]);
        // Events for nodes that are gone or never existed are ignored.
        runtime.dispatch(99, Event::Click);
        assert_eq!(changes(&mut runtime), [] as [&str; 0]);
    }

    /// Shows a list whose length and first item's kind depend on the state.
    struct List {
        items: usize,
        boxed_first: bool,
        clickable: bool,
    }

    impl Render for List {
        fn render(&mut self) -> Element<Self> {
            let first = if self.boxed_first {
                div().child(text("in a box"))
            } else {
                text("first")
            };
            let rest = (1..self.items).map(|index| text(format!("item {index}")));
            let list = div().child(first).children(rest);
            if self.clickable {
                list.on_click(|_, _| {})
            } else {
                list
            }
        }
    }

    #[test]
    fn children_are_added_removed_and_replaced_in_place() {
        let view = List {
            items: 2,
            boxed_first: false,
            clickable: true,
        };
        let mut runtime = Runtime::new(view, Recorder::default());
        runtime.render();
        changes(&mut runtime);

        // Growing appends; nothing existing is touched.
        runtime.view.items = 3;
        runtime.render();
        assert_eq!(
            changes(&mut runtime),
            [
                "create 4 NodeKind::Text",
                "text 4 \"item 2\"",
                "append 1 4",
                "commit"
            ]
        );

        // A child of a different kind replaces the old one where it stood,
        // and the old one's number is free to be used again.
        runtime.view.boxed_first = true;
        runtime.render();
        assert_eq!(
            changes(&mut runtime),
            [
                "create 5 NodeKind::Box",
                "create 6 NodeKind::Text",
                "text 6 \"in a box\"",
                "append 5 6",
                "insert 1 5 before 2",
                "remove 2",
                "commit"
            ]
        );

        // Shrinking removes from the end; a dropped handler stops listening.
        runtime.view.items = 1;
        runtime.view.clickable = false;
        runtime.render();
        assert_eq!(
            changes(&mut runtime),
            [
                "unlisten 1 EventKind::Click",
                "remove 3",
                "remove 4",
                "commit"
            ]
        );

        runtime.view.items = 2;
        runtime.render();
        let reused = changes(&mut runtime);
        assert!(
            [
                "create 2 NodeKind::Text",
                "create 3 NodeKind::Text",
                "create 4 NodeKind::Text"
            ]
            .contains(&&*reused[0]),
            "{reused:?}"
        );
    }

    /// A surface that draws a dot where it was last pressed, on a background
    /// that fits its size.
    struct Pad {
        size: Option<Size>,
        dot: Option<Point>,
        moves: u32,
    }

    impl Render for Pad {
        fn render(&mut self) -> Element<Self> {
            let mut drawing = Drawing::new();
            if let Some(size) = self.size {
                drawing = drawing.rect(pt(0.0, 0.0), size.width, size.height, rgb(0xffffff));
            }
            if let Some(dot) = self.dot {
                drawing = drawing.circle(dot, 4.0, rgb(0x000000));
            }
            surface(drawing)
                .label("Pad")
                .on_resize(|this: &mut Self, size, cx| {
                    this.size = Some(size);
                    cx.notify();
                })
                .on_pointer(|this: &mut Self, pointer, cx| match pointer {
                    Pointer::Down(at) => {
                        this.dot = Some(at);
                        cx.notify();
                    }
                    Pointer::Moved(_) => this.moves += 1,
                    Pointer::Up(_) => {}
                })
        }
    }

    #[test]
    fn a_surface_sends_its_drawing_only_when_it_changes() {
        let pad = Pad {
            size: None,
            dot: None,
            moves: 0,
        };
        let mut runtime = Runtime::new(pad, Recorder::default());
        runtime.render();
        assert_eq!(
            changes(&mut runtime),
            [
                "create 1 NodeKind::Surface",
                "semantics 1 Role::None Some(\"Pad\")",
                "listen 1 EventKind::Resized",
                "listen 1 EventKind::Pointer",
                "append 0 1",
                "commit",
            ]
        );

        let size = Size {
            width: 300.0,
            height: 200.0,
        };
        runtime.dispatch(1, Event::Resized(size));
        assert_eq!(
            changes(&mut runtime),
            ["drawing 1 [\"rectangle\"]", "commit"]
        );

        runtime.dispatch(1, Event::PointerDown(pt(10.0, 20.0)));
        assert_eq!(runtime.view.dot, Some(pt(10.0, 20.0)));
        assert_eq!(
            changes(&mut runtime),
            ["drawing 1 [\"rectangle\", \"fill\"]", "commit"]
        );

        // Pressing the same place describes the same drawing: nothing to send
        // but the commit. A move the view only counts sends nothing at all.
        runtime.dispatch(1, Event::PointerDown(pt(10.0, 20.0)));
        assert_eq!(changes(&mut runtime), ["commit"]);
        runtime.dispatch(1, Event::PointerMoved(pt(11.0, 20.0)));
        runtime.dispatch(1, Event::PointerUp(pt(11.0, 20.0)));
        assert_eq!(runtime.view.moves, 1);
        assert_eq!(changes(&mut runtime), [] as [&str; 0]);
    }

    struct Menu {
        signed_in: bool,
    }

    impl Render for Menu {
        fn render(&mut self) -> Element<Self> {
            let account = text("Account");
            if self.signed_in {
                account.link("/account")
            } else {
                account
            }
        }
    }

    #[test]
    fn links_are_set_changed_and_taken_away() {
        let mut runtime = Runtime::new(Menu { signed_in: true }, Recorder::default());
        runtime.render();
        let sent = changes(&mut runtime);
        assert!(
            sent.contains(&"link 1 Some(\"/account\")".to_owned()),
            "{sent:?}"
        );
        runtime.render();
        assert_eq!(changes(&mut runtime), ["commit"]);
        runtime.view.signed_in = false;
        runtime.render();
        assert_eq!(changes(&mut runtime), ["link 1 None", "commit"]);
    }

    struct Form {
        name: String,
        /// Refuses edits that would make the name longer than this.
        max: usize,
    }

    impl Render for Form {
        fn render(&mut self) -> Element<Self> {
            text_input(self.name.clone()).on_text_changed(|this: &mut Self, text, _| {
                if text.len() <= this.max {
                    this.name = text.to_owned();
                }
            })
        }
    }

    #[test]
    fn a_text_input_follows_the_view_and_refused_edits_are_put_back() {
        let mut runtime = Runtime::new(
            Form {
                name: "ab".into(),
                max: 3,
            },
            Recorder::default(),
        );
        runtime.render();
        changes(&mut runtime);

        // Accepted: the browser already shows it, so nothing is sent back.
        runtime.dispatch(1, Event::TextChanged("abc".into()));
        assert_eq!(runtime.view.name, "abc");
        assert_eq!(changes(&mut runtime), ["commit"]);

        // Refused: the browser is told to show the view's value again.
        runtime.dispatch(1, Event::TextChanged("abcd".into()));
        assert_eq!(runtime.view.name, "abc");
        assert_eq!(changes(&mut runtime), ["text 1 \"abc\"", "commit"]);
    }
}
