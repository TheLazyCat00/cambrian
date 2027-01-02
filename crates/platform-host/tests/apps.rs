//! Runs real app components: the Rust counter example and a hostile test app.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use platform_host::{AppHandle, AppUpdate, Event, NodeId, ROOT, Role, Tree};

/// Builds the app crate in `directory` (relative to the repository) for
/// WebAssembly and returns the component's bytes.
fn build(directory: &str, artifact: &str) -> Vec<u8> {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(directory);
    let status = Command::new(env!("CARGO"))
        .args(["build", "--release", "--target", "wasm32-wasip2"])
        .current_dir(&directory)
        .status()
        .expect("cargo should run");
    assert!(status.success(), "building {} failed", directory.display());
    let path: PathBuf = directory
        .join("target/wasm32-wasip2/release")
        .join(artifact);
    std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// A running app and the tree its commits have built.
struct Running {
    app: AppHandle,
    updates: Receiver<AppUpdate>,
    tree: Tree,
}

impl Running {
    fn start(bytes: Vec<u8>, url: &str) -> Self {
        let (sender, updates) = channel();
        let app = platform_host::start(bytes, url.into(), move |update| {
            let _ = sender.send(update);
        });
        Self {
            app,
            updates,
            tree: Tree::new(),
        }
    }

    /// Whether the app is done for now: nothing comes of it for a while
    /// but what its last call cost.
    fn says_nothing_more(&self) -> bool {
        loop {
            match self.updates.recv_timeout(Duration::from_millis(200)) {
                Ok(AppUpdate::Called(_)) => {}
                Ok(_) => return false,
                Err(_) => return true,
            }
        }
    }

    fn next_update(&mut self) -> AppUpdate {
        loop {
            let update = self
                .updates
                .recv_timeout(Duration::from_secs(60))
                .expect("the app should say something");
            // What it is called for, and its session when it stops, are
            // for the tests about those.
            if !matches!(
                update,
                AppUpdate::Heard(_)
                    | AppUpdate::Session(_)
                    | AppUpdate::Started(_)
                    | AppUpdate::Called(_)
                    | AppUpdate::Better(_)
            ) {
                return update;
            }
        }
    }

    /// Waits for the next commit and applies it.
    fn commit(&mut self) {
        match self.next_update() {
            AppUpdate::Commit(batch) => self.tree.apply(batch).expect("a valid batch"),
            AppUpdate::Stopped(reason) => panic!("the app stopped: {reason}"),
            other => panic!("expected a commit, got {other:?}"),
        }
    }

    /// Waits for the app to stop and returns why.
    fn stopped(&mut self) -> String {
        loop {
            if let AppUpdate::Stopped(reason) = self.next_update() {
                return reason;
            }
        }
    }

    /// Every node under the root, depth first.
    fn nodes(&self) -> Vec<NodeId> {
        let mut found = Vec::new();
        let mut stack = vec![ROOT];
        while let Some(id) = stack.pop() {
            found.push(id);
            stack.extend(self.tree.node(id).unwrap().children.iter().rev());
        }
        found
    }

    fn texts(&self) -> Vec<&str> {
        let texts = self
            .nodes()
            .into_iter()
            .map(|id| self.tree.node(id).unwrap().text.as_str());
        texts.filter(|text| !text.is_empty()).collect()
    }

    fn node_labelled(&self, label: &str) -> NodeId {
        let has_label = |id: &NodeId| {
            let semantics = self.tree.node(*id).unwrap().semantics.as_ref();
            semantics.is_some_and(|semantics| semantics.label.as_deref() == Some(label))
        };
        self.nodes()
            .into_iter()
            .find(has_label)
            .unwrap_or_else(|| panic!("no node labelled {label}"))
    }
}

#[test]
fn the_rust_counter_counts() {
    let bytes = build("examples/counter-rs", "counter_rs.wasm");
    let mut counter = Running::start(bytes, "http://localhost/counter-rs.wasm");
    counter.commit();
    assert_eq!(
        counter.texts(),
        ["A counter in Rust", "0", "−", "Reset", "+"]
    );

    // The buttons say what they are and ask for clicks.
    let add = counter.node_labelled("Add one");
    let button = counter.tree.node(add).unwrap();
    assert_eq!(button.semantics.as_ref().unwrap().role, Role::Button);
    assert!(button.listens_click);
    assert!(!button.hover_style.is_empty());

    counter.app.send_event(add, Event::Click);
    counter.commit();
    counter.app.send_event(add, Event::Click);
    counter.commit();
    assert_eq!(counter.texts()[1], "2");

    counter
        .app
        .send_event(counter.node_labelled("Subtract one"), Event::Click);
    counter.commit();
    assert_eq!(counter.texts()[1], "1");
    let nodes_before = counter.tree.len();

    // Typing a name changes the heading; the tree keeps its shape.
    let name = counter.node_labelled("Your name");
    counter
        .app
        .send_event(name, Event::TextChanged("Ada".into()));
    counter.commit();
    assert_eq!(counter.texts()[0], "Ada's counter in Rust");
    assert_eq!(counter.tree.len(), nodes_before);
}

#[test]
fn the_sketch_pad_draws_what_the_pointer_does() {
    use platform_host::{DrawCommand, KeyPress, Point, Size};

    let bytes = build("examples/sketch-rs", "sketch_rs.wasm");
    let mut sketch = Running::start(bytes, "http://localhost/sketch-rs.wasm");
    sketch.commit();
    let pad = sketch.node_labelled("Drawing pad with 0 strokes");
    let surface = sketch.tree.node(pad).unwrap();
    assert_eq!(surface.kind, platform_host::NodeKind::Surface);
    assert_eq!(surface.semantics.as_ref().unwrap().role, Role::Image);
    assert!(surface.listens_resized && surface.listens_pointer);
    assert!(surface.listens_wheel);
    // It does not know its size yet, so it has drawn nothing.
    assert!(surface.drawing.is_empty());

    let size = Size {
        width: 240.0,
        height: 120.0,
    };
    sketch.app.send_event(pad, Event::Resized(size));
    sketch.commit();
    let strokes = |sketch: &Running| {
        let drawing = &sketch.tree.node(pad).unwrap().drawing;
        let stroked = |command: &&DrawCommand| matches!(command, DrawCommand::StrokePath(_));
        drawing.iter().filter(stroked).count()
    };
    let drawing = sketch.tree.node(pad).unwrap().drawing.clone();
    // The paper is drawn to fit, with a hint on it.
    let DrawCommand::Rectangle(paper) = &drawing[0] else {
        panic!("{:?}", drawing[0]);
    };
    assert_eq!(paper.size, size);
    assert!(matches!(drawing.last(), Some(DrawCommand::Text(_))));
    assert_eq!(strokes(&sketch), 0);

    let at = |x, y| Point { x, y };
    // Moving without pressing draws nothing and sends nothing.
    sketch
        .app
        .send_event(pad, Event::PointerMoved(at(5.0, 5.0)));
    for event in [
        Event::PointerDown(at(10.0, 10.0)),
        Event::PointerMoved(at(40.0, 30.0)),
        Event::PointerMoved(at(80.0, 20.0)),
    ] {
        sketch.app.send_event(pad, event);
        sketch.commit();
    }
    sketch.app.send_event(pad, Event::PointerUp(at(80.0, 20.0)));
    sketch
        .app
        .send_event(pad, Event::PointerMoved(at(90.0, 90.0)));
    assert_eq!(strokes(&sketch), 1);
    let drawing = sketch.tree.node(pad).unwrap().drawing.clone();
    let Some(DrawCommand::StrokePath(stroke)) = drawing.last() else {
        panic!("{:?}", drawing.last());
    };
    assert_eq!(stroke.segments.len(), 3);
    assert_eq!(sketch.texts(), ["Pen 4 px", "1 stroke", "Clear"]);

    let clear = sketch
        .nodes()
        .into_iter()
        .find(|id| {
            let node = sketch.tree.node(*id).unwrap();
            node.listens_click
                && node.children.len() == 1
                && node.semantics.is_some()
                && node.semantics.as_ref().unwrap().label.is_none()
        })
        .expect("the Clear button");
    sketch.app.send_event(clear, Event::Click);
    sketch.commit();
    assert_eq!(strokes(&sketch), 0);
    assert_eq!(sketch.texts(), ["Pen 4 px", "0 strokes", "Clear"]);

    // Scrolling up makes the pen wider, and the next stroke is that wide.
    sketch.app.send_event(pad, Event::Wheel(at(0.0, -60.0)));
    sketch.commit();
    assert_eq!(sketch.texts()[0], "Pen 7 px");
    for event in [
        Event::PointerDown(at(10.0, 10.0)),
        Event::PointerMoved(at(40.0, 30.0)),
    ] {
        sketch.app.send_event(pad, event);
        sketch.commit();
    }
    let drawing = sketch.tree.node(pad).unwrap().drawing.clone();
    let Some(DrawCommand::StrokePath(stroke)) = drawing.last() else {
        panic!("{:?}", drawing.last());
    };
    assert_eq!(stroke.width, 7.0);

    // A key the pad does not know changes nothing; Z takes the stroke back.
    let key = |name: &str| {
        Event::KeyDown(KeyPress {
            key: name.to_owned(),
            text: Some(name.to_owned()),
            shift: false,
            control: false,
            alt: false,
            command: false,
        })
    };
    let around = sketch
        .nodes()
        .into_iter()
        .find(|id| sketch.tree.node(*id).unwrap().listens_keys)
        .expect("a node that hears keys");
    sketch.app.send_event(around, key("x"));
    // Nothing is sent for it, so the next change is that of the wheel.
    sketch.app.send_event(pad, Event::Wheel(at(0.0, 20.0)));
    sketch.commit();
    assert_eq!(strokes(&sketch), 1);
    sketch.app.send_event(around, key("z"));
    sketch.commit();
    assert_eq!(strokes(&sketch), 0);
    assert_eq!(sketch.texts(), ["Pen 6 px", "0 strokes", "Clear"]);
}

fn hostile_bytes() -> Vec<u8> {
    build("crates/platform-host/tests/guests/hostile", "hostile.wasm")
}

fn hostile(behaviour: &str) -> Running {
    let mut app = Running::start(
        hostile_bytes(),
        &format!("http://localhost/hostile.wasm?{behaviour}"),
    );
    app.commit();
    assert_eq!(app.texts(), ["started"]);
    app
}

#[test]
fn an_app_that_never_returns_is_stopped() {
    assert_eq!(hostile("spin").stopped(), "The app stopped responding.");
}

#[test]
fn an_app_finds_no_files_and_no_environment() {
    for behaviour in [
        "read-file",
        "list-directory",
        "write-file",
        "read-environment",
    ] {
        let mut app = hostile(behaviour);
        app.commit();
        assert_eq!(app.texts(), ["nothing"], "{behaviour}");
    }
    assert!(!Path::new("/tmp/from-an-app").exists());
}

#[test]
fn an_app_that_reaches_for_the_network_or_the_clock_is_stopped() {
    for (behaviour, interface) in [("connect", "wasi:sockets/"), ("read-clock", "wasi:clocks/")] {
        let reason = hostile(behaviour).stopped();
        assert!(
            reason.starts_with("The app stopped:"),
            "{behaviour}: {reason}"
        );
        assert!(reason.contains(interface), "{behaviour}: {reason}");
        assert!(
            reason.contains("which apps are not given"),
            "{behaviour}: {reason}"
        );
    }
}

#[test]
fn an_app_cannot_take_unlimited_memory() {
    let reason = hostile("use-all-memory").stopped();
    assert!(reason.starts_with("The app stopped:"), "{reason}");
}

/// Large apps start on code from the quick compiler, which has to keep
/// to the same limits. The apps here are small, so they are sent that way
/// by hand. Other tests running meanwhile may go that way too; they hold
/// on either compiler's code.
#[test]
fn the_limits_hold_on_quickly_compiled_code() {
    platform_host::code::start_quickly_from(0);
    assert_eq!(hostile("spin").stopped(), "The app stopped responding.");
    let reason = hostile("use-all-memory").stopped();
    assert!(reason.starts_with("The app stopped:"), "{reason}");
    let mut app = hostile("");
    app.app.send_event(1, Event::Click);
    let reason = app.stopped();
    assert!(reason.starts_with("The app stopped:"), "{reason}");
    platform_host::code::start_quickly_from(platform_host::code::QUICK_FROM);
}

#[test]
fn a_well_behaved_app_keeps_running_and_a_crash_in_a_handler_stops_it() {
    let mut app = hostile("");
    // Nothing more until it is clicked, when its handler panics.
    assert!(app.says_nothing_more());
    app.app.send_event(1, Event::Click);
    let reason = app.stopped();
    assert!(reason.starts_with("The app stopped:"), "{reason}");
}

#[test]
fn changes_are_not_seen_until_committed() {
    let app = hostile("uncommitted");
    assert!(app.says_nothing_more());
    assert_eq!(app.texts(), ["started"]);
}

#[test]
fn a_change_to_a_node_that_does_not_exist_is_refused() {
    let mut app = hostile("unknown-node");
    let AppUpdate::Commit(batch) = app.next_update() else {
        panic!("expected the bad commit");
    };
    assert_eq!(
        app.tree.apply(batch),
        Err(platform_host::TreeError::UnknownNode(42))
    );
}

#[test]
fn drawing_in_a_node_that_is_not_a_surface_is_refused() {
    let mut app = hostile("draw-on-text");
    let AppUpdate::Commit(batch) = app.next_update() else {
        panic!("expected the bad commit");
    };
    assert_eq!(
        app.tree.apply(batch),
        Err(platform_host::TreeError::CannotBeDrawnIn(1))
    );
}

#[test]
fn bytes_that_are_not_a_component_are_refused() {
    let mut app = Running::start(b"<!doctype html>".to_vec(), "http://localhost/page");
    assert!(app.stopped().starts_with("This is not a valid app:"));
}

/// The same counter written in Go against the raw interface.
/// Run with `cargo test -p platform-host -- --ignored`.
#[test]
#[ignore = "needs TinyGo and wasm-tools"]
fn the_go_counter_counts() {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/counter-go");
    let component = directory.join("build/counter-go.wasm");
    let status = Command::new(directory.join("build.sh"))
        .arg(&component)
        .status();
    assert!(
        status.expect("build.sh should run").success(),
        "building the Go counter failed"
    );

    let bytes = std::fs::read(&component).unwrap();
    let mut counter = Running::start(bytes, "http://localhost/counter-go.wasm");
    counter.commit();
    assert_eq!(counter.texts(), ["A counter in Go", "0", "−", "Reset", "+"]);

    let add = counter.node_labelled("Add one");
    assert_eq!(
        counter
            .tree
            .node(add)
            .unwrap()
            .semantics
            .as_ref()
            .unwrap()
            .role,
        Role::Button
    );
    for _ in 0..3 {
        counter.app.send_event(add, Event::Click);
        counter.commit();
    }
    assert_eq!(counter.texts()[1], "3");
    counter.node_labelled("Count: 3");

    counter
        .app
        .send_event(counter.node_labelled("Reset to zero"), Event::Click);
    counter.commit();
    assert_eq!(counter.texts()[1], "0");
}

#[test]
fn an_app_given_nothing_has_no_storage() {
    let mut app = hostile("store=x");
    app.commit();
    assert_eq!(app.texts(), [r#"Err("this app has no storage")"#]);
}

/// A host that records what the app asks for and keeps a store in memory.
struct Recording {
    updates: std::sync::mpsc::Sender<AppUpdate>,
    requests: std::sync::mpsc::Sender<(u32, platform_host::Request)>,
    storage: std::sync::Mutex<platform_host::storage::Storage>,
}

impl platform_host::AppHost for Recording {
    fn update(&self, update: AppUpdate) {
        let _ = self.updates.send(update);
    }

    fn fetch(&self, id: u32, request: platform_host::Request) {
        let _ = self.requests.send((id, request));
    }

    fn storage_get(&self, key: &str) -> Option<Vec<u8>> {
        self.storage.lock().unwrap().get(key).map(<[u8]>::to_vec)
    }

    fn storage_set(&self, key: String, value: Vec<u8>) -> Result<(), String> {
        self.storage.lock().unwrap().set(key, value)
    }

    fn storage_remove(&self, key: &str) {
        self.storage.lock().unwrap().remove(key);
    }
}

#[test]
fn requests_go_to_the_host_and_answers_come_back() {
    let (updates, received) = channel();
    let (requests, asked) = channel();
    let host = Recording {
        updates,
        requests,
        storage: Default::default(),
    };
    let url = "http://localhost/hostile.wasm?fetch=/api/items";
    let app = platform_host::start(hostile_bytes(), url.into(), host);
    let mut running = Running {
        app,
        updates: received,
        tree: Tree::new(),
    };
    running.commit();

    // The app is handed nothing that could make the request itself: all it
    // can do is ask.
    let (id, request) = asked.recv_timeout(Duration::from_secs(60)).unwrap();
    assert_eq!((id, request.url.as_str()), (7, "/api/items"));
    assert_eq!(request.method, platform_host::Method::Get);

    let response = platform_host::Response {
        status: 200,
        headers: Vec::new(),
        body: b"hello".to_vec(),
    };
    running.app.send_response(id, Ok(response));
    running.commit();
    assert_eq!(running.texts(), ["7: 200 hello"]);

    running.app.send_response(id, Err("no".into()));
    running.commit();
    assert_eq!(running.texts(), ["7: refused: no"]);
}

#[test]
fn an_app_that_floods_the_host_with_requests_is_stopped() {
    let mut app = hostile("fetch-flood");
    assert!(app.stopped().contains("too many requests at once"));
}

#[test]
fn storage_goes_through_the_host() {
    let start = |query: &str, storage: platform_host::storage::Storage| {
        let (updates, received) = channel();
        let (requests, _) = channel();
        let host = Recording {
            updates,
            requests,
            storage: storage.into(),
        };
        let url = format!("http://localhost/hostile.wasm?{query}");
        let app = platform_host::start(hostile_bytes(), url, host);
        let mut running = Running {
            app,
            updates: received,
            tree: Tree::new(),
        };
        running.commit();
        running.commit();
        running.texts()[0].to_owned()
    };
    let mut kept = platform_host::storage::Storage::default();
    kept.set("kept".into(), b"before".to_vec()).unwrap();
    assert_eq!(start("stored", kept.clone()), r#"Some("before")"#);
    assert_eq!(start("forget", kept), "None");
    assert_eq!(start("store=after", Default::default()), "Ok(())");
}

#[test]
fn an_app_rendered_ahead_of_time_builds_the_same_page_from_what_it_was_told() {
    use platform_host::document::{AppLine, Format, Reader, Start, stream};

    let url = "http://localhost/hostile.wasm?fetch=/api/items";
    let mut asked = Vec::new();
    let rendered = platform_host::render(&hostile_bytes(), url, |request| {
        asked.push(request.url.clone());
        Ok(platform_host::Response {
            status: 200,
            headers: Vec::new(),
            body: b"hello".to_vec(),
        })
    })
    .unwrap();
    assert_eq!(asked, ["/api/items"]);
    assert_eq!(rendered.recording.answers.len(), 1);
    let mut page = Tree::new();
    for batch in rendered.batches.clone() {
        page.apply(batch).unwrap();
    }
    assert_eq!(page.node(1).unwrap().text, "7: 200 hello");

    // The recording travels in the page's document.
    let app = AppLine {
        url: "hostile.wasm".into(),
        start: Start::Load,
    };
    let document =
        stream::encode_rendered(Some(&app), Some(&rendered.recording), &rendered.batches);
    let mut reader = Reader::new(Format::Stream);
    reader.feed(&document).unwrap();
    let recording = reader.take_recording().expect("the recording");
    assert_eq!(recording, rendered.recording);
    // A document with no app has nobody to replay one to.
    let orphan = stream::encode_rendered(None, Some(&rendered.recording), &[]);
    assert_eq!(
        Reader::new(Format::Stream).feed(&orphan).unwrap_err(),
        "it has a recording but names no app"
    );

    // Started from the recording, the app asks the host for nothing and
    // ends up with the page that was rendered.
    let (updates, received) = channel();
    let (requests, made) = channel();
    let host = Recording {
        updates,
        requests,
        storage: Default::default(),
    };
    let _app = platform_host::start_replaying(hostile_bytes(), url.into(), host, Some(recording));
    let mut built = Tree::new();
    loop {
        match received.recv_timeout(Duration::from_secs(60)).unwrap() {
            AppUpdate::Heard(_)
            | AppUpdate::Started(_)
            | AppUpdate::Called(_)
            | AppUpdate::Better(_) => {}
            AppUpdate::Commit(batch) => built.apply(batch).unwrap(),
            AppUpdate::Notice(text) => {
                assert_eq!(
                    text,
                    "The page's app started with 1 of its requests answered from the page."
                );
                break;
            }
            other => panic!("expected the app to start, got {other:?}"),
        }
    }
    assert!(built == page);
    assert!(made.try_recv().is_err());
}

#[test]
fn an_app_being_debugged_is_held_where_it_crashed_and_can_be_looked_into() {
    use platform_host::DebugCommand;

    let bytes = build("examples/console-rs", "console_rs.wasm");
    let (sender, updates) = channel();
    let url = "http://localhost/console-rs.wasm?panic".to_owned();
    let app = platform_host::start_debugging(bytes, url, move |update| {
        let _ = sender.send(update);
    });
    let next = || {
        updates
            .recv_timeout(Duration::from_secs(120))
            .expect("the app should say something")
    };
    // It says what it says, and then it is held, not stopped.
    let pause = loop {
        match next() {
            AppUpdate::Said(..)
            | AppUpdate::Heard(_)
            | AppUpdate::Session(_)
            | AppUpdate::Started(_)
            | AppUpdate::Called(_)
            | AppUpdate::Better(_) => {}
            AppUpdate::Paused(pause) => break pause,
            other => panic!("expected the app to be paused, got {other:?}"),
        }
    };
    assert!(pause.reason.starts_with("It crashed"), "{}", pause.reason);
    // The calls it was in, innermost first, by name and by line, each with
    // its variables as WebAssembly has them.
    let functions: Vec<&str> = pause
        .frames
        .iter()
        .map(|frame| frame.function.as_str())
        .collect();
    let share = pause
        .frames
        .iter()
        .find(|frame| frame.function == "console_rs::share")
        .unwrap_or_else(|| panic!("the app's function is not among {functions:#?}"));
    assert!(
        share
            .place
            .as_deref()
            .is_some_and(|place| place.contains("src/lib.rs:"))
    );
    // Its two parameters and whatever else the compiler gave it. An
    // optimised function uses its variables for whatever it likes, so
    // what they hold is not checked.
    assert!(share.locals.len() >= 2, "{:?}", share.locals);
    assert!(share.locals.iter().all(|local| local.starts_with("i32 ")));
    assert_eq!(functions.last(), Some(&"init"));
    // Its globals, and the memory at the top of its own stack.
    assert!(!pause.globals.is_empty());
    assert!(pause.memory_size >= 65536);
    let stack = pause.memory.as_ref().expect("the top of its stack");
    assert_eq!(stack.bytes.len(), 256);

    // Any other part of its memory can be asked for while it is held.
    app.send_debug(DebugCommand::Memory { address: 1024 });
    match next() {
        AppUpdate::Memory(part) => {
            assert_eq!(part.address, 1024);
            assert_eq!(part.bytes.len(), 256);
        }
        other => panic!("expected memory, got {other:?}"),
    }
    app.send_debug(DebugCommand::Memory { address: u64::MAX });
    match next() {
        AppUpdate::Memory(part) => assert!(part.bytes.is_empty()),
        other => panic!("expected no memory, got {other:?}"),
    }
    // Nothing more comes until it is let go; then it stops as it would have.
    assert!(updates.recv_timeout(Duration::from_millis(300)).is_err());
    app.send_debug(DebugCommand::Continue);
    assert_eq!(next(), AppUpdate::Resumed);
    loop {
        match next() {
            AppUpdate::Said(..)
            | AppUpdate::Heard(_)
            | AppUpdate::Session(_)
            | AppUpdate::Started(_)
            | AppUpdate::Called(_)
            | AppUpdate::Better(_) => {}
            AppUpdate::Stopped(reason) => break assert!(reason.starts_with("The app stopped")),
            other => panic!("expected the app to stop, got {other:?}"),
        }
    }
}

#[test]
fn an_app_being_debugged_that_never_returns_is_held_where_it_was() {
    use platform_host::DebugCommand;

    let bytes = build("examples/console-rs", "console_rs.wasm");
    let (sender, updates) = channel();
    let url = "http://localhost/console-rs.wasm".to_owned();
    let app = platform_host::start_debugging(bytes, url, move |update| {
        let _ = sender.send(update);
    });
    let next = || {
        updates
            .recv_timeout(Duration::from_secs(120))
            .expect("the app should say something")
    };
    let mut tree = Tree::new();
    loop {
        match next() {
            AppUpdate::Said(..)
            | AppUpdate::Heard(_)
            | AppUpdate::Session(_)
            | AppUpdate::Started(_)
            | AppUpdate::Called(_)
            | AppUpdate::Better(_) => {}
            AppUpdate::Commit(batch) => break tree.apply(batch).expect("a valid batch"),
            other => panic!("expected a commit, got {other:?}"),
        }
    }
    // The button that never returns is a listening node around its words.
    let mut stack = vec![ROOT];
    let mut button = None;
    while let Some(id) = stack.pop() {
        let node = tree.node(id).unwrap();
        for child in &node.children {
            if tree.node(*child).unwrap().text == "Never return" {
                button = Some(id);
            }
            stack.push(*child);
        }
    }
    app.send_event(button.expect("the button"), Event::Click);
    let pause = loop {
        match next() {
            AppUpdate::Said(..)
            | AppUpdate::Heard(_)
            | AppUpdate::Session(_)
            | AppUpdate::Started(_)
            | AppUpdate::Called(_)
            | AppUpdate::Better(_) => {}
            AppUpdate::Paused(pause) => break pause,
            other => panic!("expected the app to be paused, got {other:?}"),
        }
    };
    assert!(
        pause.reason.starts_with("It stopped responding"),
        "{}",
        pause.reason
    );
    assert!(!pause.frames.is_empty());
    assert_eq!(pause.frames.last().unwrap().function, "on-event");
    app.send_debug(DebugCommand::Continue);
    assert_eq!(next(), AppUpdate::Resumed);
    loop {
        match next() {
            AppUpdate::Said(..)
            | AppUpdate::Heard(_)
            | AppUpdate::Session(_)
            | AppUpdate::Started(_)
            | AppUpdate::Called(_)
            | AppUpdate::Better(_) => {}
            AppUpdate::Stopped(reason) => break assert!(reason.contains("stopped responding")),
            other => panic!("expected the app to stop, got {other:?}"),
        }
    }
}

#[test]
fn an_app_told_again_what_it_was_told_comes_to_where_it_was() {
    let bytes = build("examples/counter-rs", "counter_rs.wasm");
    let mut counter = Running::start(bytes.clone(), "http://localhost/counter-rs.wasm");
    counter.commit();
    let add = counter.node_labelled("Add one");
    for _ in 0..3 {
        counter.app.send_event(add, Event::Click);
        counter.commit();
    }
    assert_eq!(counter.texts()[1], "3");

    // Asked, it says everything it was told: its start and three clicks.
    counter.app.ask_session();
    let session = loop {
        match counter.updates.recv_timeout(Duration::from_secs(60)) {
            Ok(AppUpdate::Session(session)) => break *session.expect("a session"),
            Ok(_) => {}
            Err(_) => panic!("the app should say its session"),
        }
    };
    assert_eq!(session.url, "http://localhost/counter-rs.wasm");
    let heard: Vec<String> = session
        .steps
        .iter()
        .map(|step| step.heard.summary())
        .collect();
    let click = format!("a click on node {add}");
    assert_eq!(heard, ["the start", &click, &click, &click]);
    // It survives being saved, and what is not a session is refused.
    let saved = session.to_file();
    assert_eq!(
        platform_host::replay::Session::from_file(&saved),
        Ok(session.clone())
    );
    assert!(platform_host::replay::Session::from_file(&saved[3..]).is_err());

    // A fresh copy of the app, told the same, builds the same page.
    let (sender, updates) = channel();
    let url = "http://localhost/counter-rs.wasm".to_owned();
    let host = move |update| {
        let _ = sender.send(update);
    };
    let app = platform_host::start_from_session(bytes, url, host, session, false);
    let mut again = Running {
        app,
        updates,
        tree: Tree::new(),
    };
    let mut heard = Vec::new();
    loop {
        match again.updates.recv_timeout(Duration::from_secs(60)).unwrap() {
            AppUpdate::Heard(what) => heard.push(what),
            AppUpdate::Started(_) | AppUpdate::Called(_) | AppUpdate::Better(_) => {}
            AppUpdate::Commit(batch) => again.tree.apply(batch).unwrap(),
            AppUpdate::Notice(notice) => {
                break assert_eq!(
                    notice,
                    "The app was started again and told the 4 things it had been told."
                );
            }
            other => panic!("expected the replay, got {other:?}"),
        }
    }
    assert_eq!(heard.len(), 4);
    assert_eq!(again.texts(), counter.texts());
    // And carries on from there.
    again.app.send_event(add, Event::Click);
    again.commit();
    assert_eq!(again.texts()[1], "4");
}

/// An app being debugged, and what it says.
struct Debugged {
    app: AppHandle,
    updates: Receiver<AppUpdate>,
}

impl Debugged {
    fn start(url: &str, breakpoints: &[&str]) -> Self {
        let bytes = build("examples/console-rs", "console_rs.wasm");
        let (sender, updates) = channel();
        let host = move |update| {
            let _ = sender.send(update);
        };
        let breakpoints = breakpoints
            .iter()
            .map(|asked| (*asked).to_owned())
            .collect();
        let app = platform_host::start_debugging_with(bytes, url.into(), host, None, breakpoints);
        Self { app, updates }
    }

    /// The next update that is not something the app said or was called
    /// for.
    fn next(&self) -> AppUpdate {
        loop {
            let update = self
                .updates
                .recv_timeout(Duration::from_secs(120))
                .expect("the app should say something");
            let passed = matches!(
                update,
                AppUpdate::Said(..)
                    | AppUpdate::Heard(_)
                    | AppUpdate::Session(_)
                    | AppUpdate::Started(_)
                    | AppUpdate::Called(_)
                    | AppUpdate::Better(_)
            );
            if !passed {
                return update;
            }
        }
    }

    fn paused(&self) -> platform_host::Pause {
        match self.next() {
            AppUpdate::Paused(pause) => *pause,
            other => panic!("expected the app to be held, got {other:?}"),
        }
    }

    /// Tells the held app to go on, and waits until it has.
    fn go(&self, command: platform_host::DebugCommand) {
        self.app.send_debug(command);
        assert_eq!(self.next(), AppUpdate::Resumed);
    }
}

/// The line a call is on, from its place.
fn line_of(frame: &platform_host::Frame) -> u32 {
    let place = frame.place.as_deref().expect("a place");
    place.rsplit_once(':').unwrap().1.parse().unwrap()
}

#[test]
fn an_app_is_held_at_a_breakpoint_and_stepped_from_there() {
    use platform_host::{Breakpoint, DebugCommand, StepKind};

    let app = Debugged::start(
        "http://localhost/console-rs.wasm?panic",
        &["share", "nowhere"],
    );
    // The breakpoints are in place before the app starts, and it says
    // what each turned out to be.
    let Breakpoint { asked, places, at } = match app.next() {
        AppUpdate::Breakpoints(list) => list[0].clone(),
        other => panic!("expected the breakpoints, got {other:?}"),
    };
    assert_eq!(
        (asked.as_str(), places, at.as_str()),
        ("share", 1, "console_rs::share")
    );
    match app.next() {
        AppUpdate::Breakpoints(list) => {
            assert_eq!(list.len(), 2);
            assert_eq!(list[1].places, 0);
            assert_eq!(list[1].at, "no function of that name was found");
        }
        other => panic!("expected the breakpoints, got {other:?}"),
    }

    // It is held as it comes into the function, with what it was given.
    let pause = app.paused();
    assert_eq!(pause.reason, "At the breakpoint on share.");
    assert!(!pause.fault);
    assert_eq!(pause.frames[0].function, "console_rs::share");
    assert_eq!(pause.frames[0].locals[..2], ["i32 7 (0x7)", "i32 0 (0x0)"]);
    let depth = pause.frames.len();
    let first = line_of(&pause.frames[0]);

    // A step over stays in the function and comes to another line.
    app.go(DebugCommand::Step(StepKind::Over));
    let pause = app.paused();
    assert_eq!(pause.reason, "Stepped.");
    assert_eq!(pause.frames.len(), depth);
    assert_eq!(pause.frames[0].function, "console_rs::share");
    let second = line_of(&pause.frames[0]);
    assert_ne!(second, first);

    // A step into goes into what that line calls: here, the panic.
    let mut pause = pause;
    for _ in 0..40 {
        app.go(DebugCommand::Step(StepKind::Into));
        pause = app.paused();
        if pause.frames.len() > depth {
            break;
        }
    }
    assert!(pause.frames.len() > depth, "never went into a call");
    assert_ne!(pause.frames[0].function, "console_rs::share");
    assert!(
        pause
            .frames
            .iter()
            .any(|frame| frame.function == "console_rs::share")
    );

    // Let go, it runs into its panic, and is held there as before.
    app.go(DebugCommand::Continue);
    let pause = app.paused();
    assert!(pause.fault);
    assert!(pause.reason.starts_with("It crashed"), "{}", pause.reason);
    // There is no stepping on from a fault.
    app.app.send_debug(DebugCommand::Step(StepKind::Over));
    assert!(
        app.updates
            .recv_timeout(Duration::from_millis(300))
            .is_err()
    );
    app.go(DebugCommand::Continue);
    assert!(matches!(app.next(), AppUpdate::Stopped(_)));
}

/// The node in `tree` that listens around the words `label`.
fn button_around(tree: &Tree, label: &str) -> NodeId {
    let mut stack = vec![ROOT];
    while let Some(id) = stack.pop() {
        let node = tree.node(id).unwrap();
        if node
            .children
            .iter()
            .any(|child| tree.node(*child).unwrap().text == label)
        {
            return id;
        }
        stack.extend(&node.children);
    }
    panic!("no button says {label}");
}

#[test]
fn a_line_can_be_broken_on_stepped_over_and_out_of_and_a_running_app_paused() {
    use platform_host::{DebugCommand, StepKind};

    // The line of the example that logs a warning, wherever it is today.
    let source = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/console-rs/src/lib.rs"),
    )
    .unwrap();
    let line = 1 + source
        .lines()
        .position(|line| line.contains("console::warn("))
        .unwrap() as u32;
    let asked = format!("console-rs/src/lib.rs:{line}");

    let app = Debugged::start("http://localhost/console-rs.wasm", &[&asked]);
    // Optimised code may have none left from that very line; then the
    // breakpoint says which line it is on instead.
    let line = match app.next() {
        AppUpdate::Breakpoints(list) => {
            assert_eq!(list[0].asked, asked);
            assert!(list[0].places >= 1, "{list:?}");
            match list[0].at.strip_prefix("line ") {
                Some(rest) => {
                    let (found, rest) = rest.split_once(',').unwrap();
                    assert_eq!(rest, " the next with code");
                    found.parse().unwrap()
                }
                None => line,
            }
        }
        other => panic!("expected the breakpoints, got {other:?}"),
    };
    let mut tree = Tree::new();
    match app.next() {
        AppUpdate::Commit(batch) => tree.apply(batch).unwrap(),
        other => panic!("expected the page, got {other:?}"),
    }

    // Pressing Log comes to the line, and is held there.
    app.app
        .send_event(button_around(&tree, "Log"), Event::Click);
    let pause = app.paused();
    assert_eq!(pause.reason, format!("At the breakpoint on {asked}."));
    assert_eq!(line_of(&pause.frames[0]), line);
    let depth = pause.frames.len();
    let function = pause.frames[0].function.clone();

    // Over it: another line of the same function, whatever the line
    // called on the way, or back in its caller if that was its last.
    app.go(DebugCommand::Step(StepKind::Over));
    let pause = app.paused();
    assert_eq!(pause.reason, "Stepped.");
    match pause.frames.len() == depth {
        true => {
            assert_eq!(pause.frames[0].function, function);
            assert_ne!(line_of(&pause.frames[0]), line);
        }
        false => assert_eq!(pause.frames.len(), depth - 1),
    }
    app.go(DebugCommand::Continue);
    match app.next() {
        AppUpdate::Commit(batch) => tree.apply(batch).unwrap(),
        other => panic!("expected the page to change, got {other:?}"),
    }

    // Pressed again, it is held again; out of the function is in
    // whatever called it.
    app.app
        .send_event(button_around(&tree, "Log"), Event::Click);
    let pause = app.paused();
    assert_eq!(pause.frames.len(), depth);
    app.go(DebugCommand::Step(StepKind::Out));
    let pause = app.paused();
    assert_eq!(pause.reason, "Stepped out.");
    assert_eq!(pause.frames.len(), depth - 1);
    assert!(pause.frames.iter().all(|frame| frame.function != function));

    // Taken off, the breakpoint no longer holds it: the press is dealt
    // with to the end.
    app.app.send_debug(DebugCommand::Unbreak(asked));
    assert_eq!(app.next(), AppUpdate::Breakpoints(Vec::new()));
    app.go(DebugCommand::Continue);
    match app.next() {
        AppUpdate::Commit(batch) => tree.apply(batch).unwrap(),
        other => panic!("expected the page to change, got {other:?}"),
    }
    app.app
        .send_event(button_around(&tree, "Log"), Event::Click);
    assert!(matches!(app.next(), AppUpdate::Commit(_)));

    // An app that is busy can be paused where it is, and let go again.
    app.app
        .send_event(button_around(&tree, "Never return"), Event::Click);
    std::thread::sleep(Duration::from_millis(400));
    app.app.send_debug(DebugCommand::Pause);
    let pause = app.paused();
    assert_eq!(pause.reason, "Paused.");
    assert!(!pause.fault);
    assert_eq!(pause.frames.last().unwrap().function, "on-event");
    app.go(DebugCommand::Continue);
    // It still never returns, and is held for that in the end.
    let pause = app.paused();
    assert!(pause.fault);
    assert!(pause.reason.starts_with("It stopped responding"));
    app.go(DebugCommand::Continue);
    match app.next() {
        AppUpdate::Stopped(reason) => assert!(reason.contains("stopped responding"), "{reason}"),
        other => panic!("expected the app to stop, got {other:?}"),
    }
}

#[test]
fn an_app_says_what_starting_and_each_call_cost_and_where_its_time_went() {
    use platform_host::{Starting, code::Compiled};

    let bytes = build("examples/console-rs", "console_rs.wasm");
    let size = bytes.len() as u64;
    let (sender, updates) = channel();
    let host = move |update| {
        let _ = sender.send(update);
    };
    let starting = Starting {
        profile: true,
        ..Starting::default()
    };
    let url = "http://localhost/console-rs.wasm".to_owned();
    let app = platform_host::start_as(bytes, url, host, starting);
    let next = || loop {
        let update = updates
            .recv_timeout(Duration::from_secs(120))
            .expect("the app should say something");
        let passed = matches!(
            update,
            AppUpdate::Said(..)
                | AppUpdate::Heard(_)
                | AppUpdate::Session(_)
                | AppUpdate::Better(_)
        );
        if !passed {
            return update;
        }
    };

    // What getting it ready took, before anything else.
    match next() {
        AppUpdate::Started(startup) => {
            assert_eq!(startup.size, size);
            assert_ne!(startup.compiled, Compiled::ForDebugging);
            assert!(startup.compile > 0);
        }
        other => panic!("expected what starting took, got {other:?}"),
    }
    assert_eq!(next(), AppUpdate::Profiling(true));
    let mut tree = Tree::new();
    match next() {
        AppUpdate::Commit(batch) => tree.apply(batch).unwrap(),
        other => panic!("expected the page, got {other:?}"),
    }
    // Then what its start cost: some of its fuel, and memory it now has.
    match next() {
        AppUpdate::Called(cost) => {
            assert_eq!(cost.what, "the start");
            assert!(cost.fuel > 0 && cost.fuel < platform_host::FUEL_PER_CALL / 2);
            assert!(cost.memory >= 65536 && cost.memory <= platform_host::MAX_MEMORY as u64);
        }
        other => panic!("expected what the start cost, got {other:?}"),
    }

    // A call that never ends is stopped after the time a call may take, or
    // on a fast machine the work it may do, whichever is first; and not
    // before, though the clock ticks a hundred times faster while it is
    // profiled.
    let began = std::time::Instant::now();
    app.send_event(button_around(&tree, "Never return"), Event::Click);
    let cost = match next() {
        AppUpdate::Called(cost) => cost,
        other => panic!("expected what the call cost, got {other:?}"),
    };
    let worked_all_it_may = cost.fuel >= platform_host::FUEL_PER_CALL / 100 * 99;
    assert!(
        began.elapsed() >= Duration::from_secs(4) || worked_all_it_may,
        "{:?}, {cost:?}",
        began.elapsed()
    );
    assert!(cost.what.starts_with("a click"), "{}", cost.what);
    assert!(
        cost.micros >= 4_000_000 || worked_all_it_may,
        "{}",
        cost.micros
    );

    // It stops, and what the profiler found comes before that is said.
    assert_eq!(next(), AppUpdate::Profiling(false));
    let profile = match next() {
        AppUpdate::Profile(profile) => *profile,
        other => panic!("expected the profile, got {other:?}"),
    };
    // The clock of an app that is not profiled ticks ten times a second. How
    // near a profiled one comes to a thousand is up to the system, as a busy
    // machine wakes the clock late, but it is more than twenty.
    assert!(
        u64::from(profile.samples) > cost.micros / 50_000,
        "{} samples in {} microseconds",
        profile.samples,
        cost.micros
    );
    assert!(!profile.cut);
    // The time is in what the browser called, and nearly all of it there. It
    // is what the samples stand for, which is less than the call took where
    // the clock woke late: one sample stands for a fiftieth of a second at
    // most.
    let root = &profile.frames[0];
    assert_eq!(root.parent, None);
    let found: u64 = profile
        .frames
        .iter()
        .filter(|frame| frame.parent.is_none())
        .map(|frame| frame.total)
        .sum();
    let file: serde_json::Value = serde_json::from_slice(&profile.file).unwrap();
    let sampled: u64 = file["threads"][0]["samples"]["threadCPUDelta"]
        .as_array()
        .unwrap()
        .iter()
        .map(|stretch| stretch.as_u64().unwrap())
        .sum();
    assert!(
        (sampled / 10 * 9..=sampled).contains(&found),
        "{found} of {sampled}"
    );
    assert!(
        found > 0 && found <= cost.micros / 10 * 12,
        "{found} of {}",
        cost.micros
    );
    let own: u64 = profile.frames.iter().map(|frame| frame.own).sum();
    assert_eq!(own, found);
    for frame in &profile.frames {
        if let Some(parent) = frame.parent {
            assert!(profile.frames[parent as usize].total >= frame.total);
        }
    }
    // And the same samples as a file the Firefox Profiler opens.
    let file = String::from_utf8(profile.file).unwrap();
    assert!(file.starts_with('{') && file.contains("\"threads\""));
    assert!(matches!(next(), AppUpdate::Stopped(_)));
}

/// Runs an app with no window against a script, and gives what was
/// printed and how the run ended.
fn run_with_no_window(bytes: Vec<u8>, url: &str, script: &str) -> (String, Result<(), String>) {
    use platform_host::headless::{Options, Script, run};
    let script = Script::read(script, |name| Ok(format!("from {name}").into_bytes())).unwrap();
    let options = Options {
        url: url.to_owned(),
        ..Options::default()
    };
    let mut printed = Vec::new();
    let ended = run(bytes, &script, &options, &mut printed);
    (String::from_utf8(printed).unwrap(), ended)
}

#[test]
fn an_app_is_run_with_no_window_against_a_script() {
    let bytes = build("examples/counter-rs", "counter_rs.wasm");
    let url = "http://localhost/counter-rs.wasm";
    let script = "expect \"Count: 0\"\n\
                  click \"Add one\"\n\
                  click \"+\"\n\
                  expect \"Count: 2\"\n\
                  type \"Your name\" \"Ada\"\n\
                  expect \"Ada's counter\"\n\
                  expect-not \"Count: 0\"\n";
    let (printed, ended) = run_with_no_window(bytes.clone(), url, script);
    assert_eq!(ended, Ok(()), "{printed}");
    // The page is printed after each commit, and at the end.
    assert_eq!(printed.matches("\ncommit ").count() + 1, 4, "{printed}");
    assert!(
        printed.starts_with("commit 1, after the start: "),
        "{printed}"
    );
    assert!(
        printed.contains("commit 2, after a click on node"),
        "{printed}"
    );
    let ending = printed
        .split("It ends with this page, of 12 nodes:\n")
        .nth(1);
    let ending = ending.unwrap_or_else(|| panic!("{printed}"));
    assert!(
        ending.contains("text-input #11 \"Ada\" labelled \"Your name\""),
        "{ending}"
    );
    assert!(ending.contains("labelled \"Count: 2\""), "{ending}");
    // The same again prints the same, to the letter.
    assert_eq!(run_with_no_window(bytes.clone(), url, script).0, printed);

    // A page that is not as expected ends the run, with the line.
    let (_, ended) = run_with_no_window(
        bytes.clone(),
        url,
        "click \"Add one\"\nexpect \"Count: 5\"\n",
    );
    assert_eq!(
        ended,
        Err("line 2: the page does not say \"Count: 5\"".to_owned())
    );
    // And so does sending what nothing listens for.
    let (_, ended) = run_with_no_window(bytes, url, "click \"A counter\"\n");
    assert_eq!(
        ended,
        Err("line 1: nothing that says \"A counter\" listens for clicks".to_owned())
    );
}

#[test]
fn a_run_with_no_window_answers_requests_from_its_script_or_not_at_all() {
    let url = "http://localhost/hostile.wasm?fetch=/api/things";
    let (printed, ended) = run_with_no_window(
        hostile_bytes(),
        url,
        "answer /api/ 200 things.json\nexpect \"7: 200 from things.json\"\n",
    );
    assert_eq!(ended, Ok(()), "{printed}");
    assert!(
        printed.contains("  asks for /api/things: answered 200, 16 bytes"),
        "{printed}"
    );

    let (printed, ended) = run_with_no_window(hostile_bytes(), url, "expect \"7: refused: \"\n");
    assert_eq!(ended, Ok(()), "{printed}");
    assert!(
        printed.contains("not answered: the script has no answer for it"),
        "{printed}"
    );

    // An app that crashes ends the run, after what it said as it went.
    let (printed, ended) = run_with_no_window(
        hostile_bytes(),
        "http://localhost/hostile.wasm",
        "click #1\n",
    );
    assert!(ended.is_err(), "{printed}");
    assert!(printed.contains("clicked"), "{printed} {ended:?}");
    // What the store starts with is what the app finds in it.
    let (printed, ended) = run_with_no_window(
        hostile_bytes(),
        "http://localhost/hostile.wasm?stored",
        "store kept \"from the script\"\nexpect \"from the script\"\n",
    );
    assert_eq!(ended, Ok(()), "{printed}");
}

#[test]
fn a_held_app_answers_a_debugger_outside_the_browser() {
    use platform_host::{Answer, DebugCommand, Question, StepKind};

    let app = Debugged::start("http://localhost/console-rs.wasm?panic", &["share"]);
    let ask = |question| {
        app.app.send_debug(DebugCommand::Ask(question));
        match app.next() {
            AppUpdate::Answered(answer) => answer,
            other => panic!("expected an answer, got {other:?}"),
        }
    };
    let bytes = |answer| match answer {
        Answer::Bytes(bytes) => bytes,
        other => panic!("expected bytes, got {other:?}"),
    };
    assert!(matches!(app.next(), AppUpdate::Breakpoints(_)));
    let pause = app.paused();
    assert_eq!(pause.frames[0].function, "console_rs::share");

    // Where it is: a place in a module for each call, innermost first.
    let Answer::Stack(stack) = ask(Question::Stack) else {
        panic!("expected the stack");
    };
    assert_eq!(stack.len(), pause.frames.len());
    let (module, pc) = stack[0];
    // What it was given, as the bytes of the values: share(7, 0).
    let local = |index| bytes(ask(Question::Local { frame: 0, index }));
    assert_eq!((local(0), local(1)), (vec![7, 0, 0, 0], vec![0, 0, 0, 0]));
    assert_eq!(
        ask(Question::Local {
            frame: 0,
            index: 999
        }),
        Answer::No
    );
    assert_eq!(
        ask(Question::Local {
            frame: 999,
            index: 0
        }),
        Answer::No
    );
    // The first global is where its own stack is, which is in its memory.
    let top = bytes(ask(Question::Global { frame: 0, index: 0 }));
    let top = u32::from_le_bytes(top.try_into().unwrap());
    let memory = |address, length| bytes(ask(Question::Memory { address, length }));
    assert_eq!(memory(top, 16).len(), 16);
    assert_eq!(memory(u32::MAX, 16), [0u8; 0]);
    // No answer is longer than an answer may be.
    assert_eq!(memory(0, u32::MAX).len(), 1 << 16);

    // Its code is what its author built, debug information and all, and
    // where it is held is inside it.
    let Answer::Modules(sizes) = ask(Question::Modules) else {
        panic!("expected the modules");
    };
    assert!(pc < sizes[module as usize]);
    let code = |offset, length| {
        bytes(ask(Question::Code {
            module,
            offset,
            length,
        }))
    };
    assert_eq!(code(0, 8), b"\0asm\x01\0\0\0");
    assert_eq!(code(sizes[module as usize], 8), [0u8; 0]);
    assert_eq!(
        ask(Question::Code {
            module: 99,
            offset: 0,
            length: 8
        }),
        Answer::No
    );

    // A break asked for where there is no code is not one, and harms
    // nothing.
    for (module, pc) in [(module, u32::MAX), (module, 3), (99, 0)] {
        app.app.send_debug(DebugCommand::BreakAt {
            module,
            pc,
            on: true,
        });
    }
    assert_eq!(ask(Question::Stack), Answer::Stack(stack.clone()));

    // One instruction on is somewhere else in the same function.
    app.go(DebugCommand::Step(StepKind::Instruction));
    let pause = app.paused();
    assert_eq!(pause.reason, "Stepped.");
    assert_eq!(pause.frames[0].function, "console_rs::share");
    let Answer::Stack(after) = ask(Question::Stack) else {
        panic!("expected the stack");
    };
    assert_eq!(after[0].0, module);
    assert_ne!(after[0].1, pc);
    assert_eq!(after[1..], stack[1..]);

    // A break at a place found from outside holds it there: here, where
    // the call that is waiting on this one takes up again.
    let (module, pc) = stack[1];
    let at = |on| DebugCommand::BreakAt { module, pc, on };
    app.app.send_debug(at(true));
    app.go(DebugCommand::Continue);
    // (`share(7, 0)` panics before it returns, which is where it is held.)
    let pause = app.paused();
    assert!(pause.fault, "{}", pause.reason);
    app.app.send_debug(at(false));

    // An app that is not held has nothing to say, and says so.
    let idle = Debugged::start("http://localhost/console-rs.wasm", &[]);
    assert!(matches!(idle.next(), AppUpdate::Commit(_)));
    idle.app.send_debug(DebugCommand::Ask(Question::Stack));
    assert_eq!(idle.next(), AppUpdate::Answered(Answer::No));
}
