//! Draws an app's UI tree with GPUI and sends the app its events.
//!
//! [`AppView`] holds the tree. Each commit from the app is applied to it and
//! the view is drawn again; hover, pressed and focus styles, text editing and
//! accessibility are handled here without calling the app.

mod access_pane;
mod console_pane;
mod debugger_pane;
mod devtools;
pub mod faults;
mod find;
use platform_core::tools::har;
mod history;
mod history_pane;
mod motion;
pub mod network;
mod network_pane;
mod performance_pane;
pub mod remote;
mod security_pane;
mod select;
mod storage_pane;
mod surface;
pub mod text_edit;
mod tool_parts;
mod tree_pane;

pub use devtools::DevTools;
pub use select::Edit;

use std::collections::{HashMap, VecDeque};

use futures::StreamExt as _;
use futures::channel::mpsc::UnboundedReceiver;
use gpui::{
    AnyElement, Bounds, Context, Div, FocusHandle, FontWeight, Hsla, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Rgba, ScrollEvent, ScrollHandle,
    SharedString, Stateful, Styled, StyledText, Window, canvas, div, prelude::*, px, relative,
};
use platform_host::{
    Align, AppUpdate, Color, Cursor, Direction, Event, Justify, KeyPress, Length, Node, NodeId,
    NodeKind, Point, ROOT, Role, Size, StyleProp, TextAlign, Tree,
};

/// The folder a file dialog starts in: where the user keeps what they save.
fn downloads_directory() -> std::path::PathBuf {
    dirs::download_dir()
        .or_else(|| Some(dirs::home_dir()?.join("Downloads")))
        .unwrap_or_else(std::env::temp_dir)
}

/// Nodes nested deeper than this are not drawn. GPUI lays out and paints by
/// recursion, so an app must not be able to choose how deep that goes.
const MAX_DRAWN_DEPTH: usize = 48;

/// Sends an event to the app.
pub type SendEvent = Box<dyn Fn(NodeId, Event)>;

/// Emitted when a link is pressed with the command key held: it is to open
/// beside the page, not in its place. The URL is as [`LinkFollowed`]'s.
pub struct LinkOpenedAside(pub String);

impl gpui::EventEmitter<LinkOpenedAside> for AppView {}

/// Emitted when the link the pointer is over changes; see
/// [`AppView::hovered_link`].
pub struct LinkHovered;

impl gpui::EventEmitter<LinkHovered> for AppView {}

/// Emitted when the user asks for the menu of what is under the pointer.
pub struct MenuAsked {
    /// Where, in the window.
    pub at: gpui::Point<Pixels>,
    /// The link there, as the app or document wrote it.
    pub link: Option<String>,
    /// The text selected in the page.
    pub selection: String,
    /// Whether it is a field text can be typed in.
    pub editable: bool,
}

impl gpui::EventEmitter<MenuAsked> for AppView {}

/// Emitted when a link is clicked, with the URL as the app or document wrote
/// it: possibly relative, and not yet checked in any way.
pub struct LinkFollowed(pub String);

impl gpui::EventEmitter<LinkFollowed> for AppView {}

/// A page that goes on arriving has lost touch with its server. It stays
/// as it is, and is worth asking for again.
pub struct ConnectionLost;

/// The developer tools ask for the app to be started again: to be
/// debugged, or as usual.
pub struct DebugWanted(pub bool);

impl gpui::EventEmitter<DebugWanted> for AppView {}

/// The developer tools ask for the web engine's own tools to be opened on
/// the web page the tab shows.
pub struct WebToolsWanted;

impl gpui::EventEmitter<WebToolsWanted> for devtools::DevTools {}

/// The developer tools ask for the app to be fetched and started again and
/// told everything in this session, so that it comes back to where it is.
pub struct ReplayWanted(pub platform_host::replay::Session);

impl gpui::EventEmitter<ReplayWanted> for AppView {}

/// What a session that has been asked for is wanted for.
pub(crate) enum SessionFor {
    /// To be written to this file.
    Saving(std::path::PathBuf),
    /// To start the app again with.
    StartingAgain,
}

/// A commit from before, shown in place of the page as it is now.
struct Past {
    number: u64,
    /// The page as it is now, which goes on changing out of sight.
    now: Tree,
}

impl gpui::EventEmitter<ConnectionLost> for AppView {}

/// The colour at the top of the page is another than it was.
pub struct PageColourChanged;

impl gpui::EventEmitter<PageColourChanged> for AppView {}

/// The colour a page has until it says otherwise.
const PAGE_WHITE: (u8, u8, u8) = (255, 255, 255);

/// The colour at the top of a page: the background of the outermost node
/// that has one. The browser tints its own bar with it.
fn top_colour(tree: &Tree) -> (u8, u8, u8) {
    let mut id = ROOT;
    // Pages set it on the root or on what fills the root; no deeper.
    for _ in 0..4 {
        let Some(node) = tree.node(id) else { break };
        let background = node.style.iter().rev().find_map(|prop| match prop {
            StyleProp::Background(colour) if colour.a == 255 => Some(*colour),
            _ => None,
        });
        if let Some(colour) = background {
            return (colour.r, colour.g, colour.b);
        }
        let Some(first) = node.children.first() else {
            break;
        };
        id = *first;
    }
    PAGE_WHITE
}

pub struct AppView {
    tree: Tree,
    send_event: SendEvent,
    /// Why the app stopped, once it has. Its tree is no longer shown.
    stopped: Option<String>,
    /// Whether the page's server has gone; see [`ConnectionLost`].
    lost: bool,
    /// Focus for each node the keyboard can reach, once it has been drawn:
    /// text inputs, links and what listens for clicks.
    input_focus: HashMap<NodeId, FocusHandle>,
    /// The caret and selection in each text input, and where it was drawn.
    input_edit: HashMap<NodeId, (text_edit::TextEdit, text_edit::Drawn)>,
    /// The text input a press began in, while its text is being selected.
    input_selecting: Option<NodeId>,
    /// Whether the press being handled went to a node that hears the
    /// pointer. A drag from there is the app's, and selects no text.
    press_heard: bool,
    /// The text selected in the page, and what is needed to select it.
    selection: select::Selection,
    /// The link the pointer is over.
    hovered_link: Option<String>,
    /// What the other mouse button was pressed on, noted by the innermost
    /// node on the way up to the page: a link, a text input.
    menu_link: Option<String>,
    menu_input_pressed: Option<NodeId>,
    /// The text input the page's menu was last asked for in.
    menu_input: Option<NodeId>,
    /// Where each surface was last laid out, in the window.
    surface_bounds: HashMap<NodeId, Bounds<Pixels>>,
    /// The size each listening surface was last told it has.
    surface_told: HashMap<NodeId, Size>,
    /// The surface a press began in and has not yet been released from.
    pressed_surface: Option<NodeId>,
    /// The node last told of the pointer, and of what.
    pointer_heard: Option<(NodeId, Pointer, gpui::Point<Pixels>)>,
    /// The nodes that ease from one look to another, and how far along.
    motion: motion::Motion,
    /// How much larger than written everything is drawn.
    zoom: f32,
    /// Where each scroll node is scrolled to.
    scroll: HashMap<NodeId, ScrollHandle>,
    /// The colour at the top of the page.
    page_colour: (u8, u8, u8),
    /// What is being searched for, and where it was found.
    find: Option<find::Find>,
    /// Whether the current match has yet to be scrolled into view.
    reveal_pending: bool,
    /// What the app and the browser have said to each other lately, for the
    /// developer tools.
    journal: VecDeque<devtools::Entry>,
    /// How many lines have ever been added to it.
    said: u64,
    /// The nodes a document gave to apps, and which app each went to.
    owners: HashMap<NodeId, String>,
    /// Whether this is an app that could be debugged, and if so whether
    /// it was started to be.
    debugging: Option<bool>,
    /// Tells the app, while it is paused, what to do.
    send_debug: Box<dyn Fn(platform_host::DebugCommand)>,
    /// Whether the console was told of the pause the app is in.
    pause_noted: bool,
    /// Where an app being debugged is to be held.
    breakpoints: Vec<platform_host::Breakpoint>,
    /// Where the app is held, if it is, and how many times it has been.
    pause: Option<platform_host::Pause>,
    pauses: u64,
    /// The part of a paused app's memory that was asked for last.
    memory: Option<platform_host::MemoryPart>,
    /// Every commit, for the developer tools to go back through.
    history: history::History,
    /// What the app was last called for, in a few words.
    cause: String,
    /// Which earlier commit is being shown, if one is.
    past: Option<Past>,
    /// Asks the app for everything it has been told.
    ask_session: Box<dyn Fn()>,
    /// Starts or stops profiling the app.
    send_profile: Box<dyn Fn(bool)>,
    /// What the tools work on the page's origin with.
    origin_tools: Option<std::rc::Rc<faults::OriginTools>>,
    /// What starting and running the app has cost.
    performance: performance_pane::Measures,
    /// What the session is wanted for, when it comes.
    session_for: Vec<SessionFor>,
    /// The session a stopped app left.
    session: Option<platform_host::replay::Session>,
    /// An earlier commit to show as soon as there is a later one.
    show_when_passed: Option<u64>,
    /// How many of the server's changes have come since the last commit.
    changes_heard: u32,
    /// What came of the last session asked for, for the tools to show.
    session_said: Option<String>,
    /// When the page was opened, which the journal's times count from.
    opened: std::time::Instant,
    /// How many commits the app has made.
    commits: u64,
    /// The node the developer tools have selected, which is outlined.
    inspected: Option<NodeId>,
    /// Where the selected node was last drawn, in the window.
    inspected_bounds: Option<Bounds<Pixels>>,
    /// Whether the next click selects a node instead of reaching the app.
    picking: bool,
    /// What the developer tools changed in the browser's copy of the page.
    edits: tree_pane::Edits,
    /// A node the tools show as it is in a state, and the state.
    forced: Option<(NodeId, tree_pane::State)>,
    /// A surface the tools draw only so many commands of.
    drawn_to: Option<(NodeId, usize)>,
    /// The room the tools give the page, if not what the window has.
    page_size: Option<(f32, f32)>,
    /// Whether the tools number what the tab key stops at, and the
    /// number of each as the page was last drawn.
    tab_order: bool,
    tab_numbers: HashMap<NodeId, usize>,
    /// Whether the app was held, and how many times it had been, when
    /// the debugging port was last told.
    remote_told: (bool, u64),
    /// Where the answers go to what a debugger outside the browser has
    /// asked and not yet been told, in the order asked.
    asked_outside: std::collections::VecDeque<std::sync::mpsc::Sender<platform_host::Answer>>,
    /// Who is told when the app is held, let go or stopped.
    watching_outside: Option<std::sync::mpsc::Sender<remote::Happened>>,
}

/// The least and most an app's page can be zoomed.
pub const ZOOM_RANGE: std::ops::RangeInclusive<f32> = 0.25..=5.0;

/// How a search of the page stands: which match is the current one, counting
/// from 1, and how many there are. Both are 0 when nothing matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FindStatus {
    pub current: usize,
    pub total: usize,
}

/// What the pointer did in a surface or a box.
#[derive(Clone, Copy, PartialEq)]
enum Pointer {
    Down,
    Moved,
    Up,
}

impl AppView {
    /// Shows the app whose commits arrive on `updates`.
    pub fn new(
        mut updates: UnboundedReceiver<AppUpdate>,
        send_event: SendEvent,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.spawn(async move |this, cx| {
            while let Some(update) = updates.next().await {
                if this
                    .update(cx, |this, cx| this.handle_update(update, cx))
                    .is_err()
                {
                    return;
                }
            }
        })
        .detach();
        Self {
            tree: Tree::new(),
            send_event,
            stopped: None,
            lost: false,
            input_focus: HashMap::new(),
            input_edit: HashMap::new(),
            input_selecting: None,
            press_heard: false,
            selection: select::Selection::default(),
            hovered_link: None,
            menu_link: None,
            menu_input_pressed: None,
            menu_input: None,
            surface_bounds: HashMap::new(),
            surface_told: HashMap::new(),
            pressed_surface: None,
            pointer_heard: None,
            motion: motion::Motion::default(),
            zoom: 1.0,
            scroll: HashMap::new(),
            page_colour: PAGE_WHITE,
            find: None,
            reveal_pending: false,
            journal: VecDeque::new(),
            said: 0,
            owners: HashMap::new(),
            debugging: None,
            send_debug: Box::new(|_| {}),
            pause_noted: false,
            breakpoints: Vec::new(),
            pause: None,
            pauses: 0,
            memory: None,
            history: history::History::new(),
            cause: "the start".to_owned(),
            past: None,
            ask_session: Box::new(|| {}),
            send_profile: Box::new(|_| {}),
            origin_tools: None,
            performance: Default::default(),
            session_for: Vec::new(),
            session: None,
            session_said: None,
            show_when_passed: None,
            changes_heard: 0,
            opened: std::time::Instant::now(),
            commits: 0,
            inspected: None,
            inspected_bounds: None,
            picking: false,
            edits: Default::default(),
            forced: None,
            drawn_to: None,
            page_size: None,
            tab_order: false,
            tab_numbers: HashMap::new(),
            remote_told: (false, 0),
            asked_outside: Default::default(),
            watching_outside: None,
        }
    }

    /// Sends the app an event, noting it for the developer tools.
    fn send(&mut self, id: NodeId, event: Event) {
        // The page as it was is only looked at: the app is where it is
        // now, and what is done to an old page would mean nothing to it.
        if self.past.is_some() {
            return;
        }
        self.note(devtools::Entry::event(id, &event));
        (self.send_event)(id, event);
    }

    /// Writes a remark of the browser's about this page into the developer
    /// tools' console.
    pub fn remark(&mut self, text: &str, cx: &mut Context<Self>) {
        self.note(devtools::Entry::notice(text));
        cx.notify();
    }

    /// Says that this is an app, whether it was started to be debugged,
    /// and how it is told what to do while it is paused.
    pub fn set_debugger(&mut self, debugged: bool, send: Box<dyn Fn(platform_host::DebugCommand)>) {
        self.debugging = Some(debugged);
        self.send_debug = send;
    }

    /// Gives the tools what they work on the page's origin with: its
    /// store, and what is made to go wrong for it.
    pub fn set_origin_tools(&mut self, tools: faults::OriginTools) {
        self.origin_tools = Some(std::rc::Rc::new(tools));
    }

    /// Says how the app is told to start or stop being profiled.
    pub fn set_profiler(&mut self, send: Box<dyn Fn(bool)>) {
        self.send_profile = send;
    }

    /// Says how the app is asked for everything it has been told.
    pub fn set_session_asker(&mut self, ask: Box<dyn Fn()>) {
        self.ask_session = ask;
    }

    /// Sends the app an event as if the page had: from the developer tools.
    pub(crate) fn send_from_tools(&mut self, id: NodeId, event: Event, cx: &mut Context<Self>) {
        if matches!(event, Event::TextChanged(_)) {
            // What is typed is the browser's to hold, as when it is typed.
            if let Event::TextChanged(text) = &event {
                self.tree.set_input_text(id, text.clone());
            }
        }
        self.send(id, event);
        cx.notify();
    }

    /// Shows the page as it was after commit `number` as soon as the app
    /// has committed again after it: `--at-commit` on the command line.
    pub fn show_commit_once_passed(&mut self, number: u64) {
        self.show_when_passed = Some(number);
    }

    /// Which earlier commit is shown in place of the page, if one is.
    pub(crate) fn shown_commit(&self) -> Option<u64> {
        self.past.as_ref().map(|past| past.number)
    }

    /// Shows the page as it was after commit `number`, or with `None` as
    /// it is now. A commit no longer kept changes nothing.
    pub fn show_commit(&mut self, number: Option<u64>, cx: &mut Context<Self>) {
        let then = match number {
            // The newest commit is the page as it is now.
            Some(number) if number < self.commits || self.stopped.is_some() => {
                match self.history.tree_at(number) {
                    Some(tree) => Some((number, tree)),
                    None => return,
                }
            }
            _ => None,
        };
        let now = match self.past.take() {
            Some(past) => past.now,
            None => std::mem::replace(&mut self.tree, Tree::new()),
        };
        match then {
            Some((number, tree)) => {
                self.tree = tree;
                self.past = Some(Past { number, now });
            }
            None => self.tree = now,
        }
        self.tree_changed();
        cx.notify();
    }

    /// Has the app fetched and started again and told what it has been
    /// told, so that it comes back to where it is ([`ReplayWanted`]).
    /// Nothing happens for a document, which runs nothing.
    pub fn start_again(&mut self, cx: &mut Context<Self>) {
        if self.debugging.is_some() {
            self.want_session(SessionFor::StartingAgain, cx);
        }
    }

    /// Asks for everything the app has been told, for `purpose`.
    pub(crate) fn want_session(&mut self, purpose: SessionFor, cx: &mut Context<Self>) {
        self.session_for.push(purpose);
        match (&self.stopped, self.session.clone()) {
            // A stopped app said as it went.
            (Some(_), session) => self.session_came(session, cx),
            (None, _) => (self.ask_session)(),
        }
    }

    /// Does with a session what it was asked for.
    fn session_came(
        &mut self,
        session: Option<platform_host::replay::Session>,
        cx: &mut Context<Self>,
    ) {
        for purpose in std::mem::take(&mut self.session_for) {
            let said = match (&session, purpose) {
                (None, _) => {
                    "The app has been told more than is kept, so there is no session of it."
                        .to_owned()
                }
                (Some(session), SessionFor::Saving(path)) => {
                    match std::fs::write(&path, session.to_file()) {
                        Ok(()) => format!("Session saved to {}", path.display()),
                        Err(error) => format!("The session was not saved: {error}"),
                    }
                }
                (Some(session), SessionFor::StartingAgain) => {
                    cx.emit(ReplayWanted(session.clone()));
                    "Starting the app again.".to_owned()
                }
            };
            self.note(devtools::Entry::notice(&said));
            self.session_said = Some(said);
        }
        cx.notify();
    }

    /// The page as it is now, whichever is shown.
    fn now(&mut self) -> &mut Tree {
        match &mut self.past {
            Some(past) => &mut past.now,
            None => &mut self.tree,
        }
    }

    /// Empties the developer tools' console.
    pub(crate) fn clear_journal(&mut self, cx: &mut Context<Self>) {
        self.journal.clear();
        cx.notify();
    }

    fn note(&mut self, mut entry: devtools::Entry) {
        self.said += 1;
        entry.at = self.opened.elapsed();
        match self.journal.back_mut() {
            // A run of the same thing (pointer moves, say) is one line.
            Some(last) if last.text == entry.text && last.kind == entry.kind => last.times += 1,
            _ => {
                if self.journal.len() >= devtools::MAX_ENTRIES {
                    self.journal.pop_front();
                }
                self.journal.push_back(entry);
            }
        }
    }

    /// Selects a node for the developer tools, or none.
    pub(crate) fn inspect(&mut self, id: Option<NodeId>, cx: &mut Context<Self>) {
        // A state shown and a drawing stepped through are the selected
        // node's, and go with it.
        if self.inspected != id {
            self.forced = None;
            self.drawn_to = None;
        }
        self.inspected = id;
        self.inspected_bounds = None;
        self.picking = false;
        cx.notify();
    }

    /// Numbers what the tab key stops at, in the order it reaches them.
    pub(crate) fn set_tab_order(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.tab_order = shown;
        cx.notify();
    }

    /// Makes the next click on the page select the node under it.
    pub(crate) fn set_picking(&mut self, picking: bool, cx: &mut Context<Self>) {
        self.picking = picking;
        cx.notify();
    }

    /// Ends what the developer tools were doing to the page.
    pub fn end_inspection(&mut self, cx: &mut Context<Self>) {
        self.page_size = None;
        self.tab_order = false;
        self.inspect(None, cx);
    }

    /// Draws everything `zoom` times the size the app wrote. The app is not
    /// told: its surfaces keep their own coordinates and report a size that
    /// shrinks as the zoom grows, as a narrower window would.
    pub fn set_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        if zoom.is_finite() {
            self.zoom = zoom.clamp(*ZOOM_RANGE.start(), *ZOOM_RANGE.end());
            cx.notify();
        }
    }

    /// Searches the page's text for `query`, ignoring case, and makes the
    /// first match the current one. An empty query ends the search.
    pub fn find(&mut self, query: &str, cx: &mut Context<Self>) -> FindStatus {
        self.find = find::Find::new(query, &self.tree);
        self.reveal_pending = true;
        cx.notify();
        self.find_status()
    }

    /// Moves to the next or previous match, going round at the ends.
    pub fn find_step(&mut self, forward: bool, cx: &mut Context<Self>) -> FindStatus {
        if let Some(find) = &mut self.find {
            find.step(forward);
            self.reveal_pending = true;
            cx.notify();
        }
        self.find_status()
    }

    pub fn find_status(&self) -> FindStatus {
        self.find
            .as_ref()
            .map(find::Find::status)
            .unwrap_or_default()
    }

    /// Scrolls the current match into view, given where its node was drawn.
    fn reveal(&mut self, id: NodeId, bounds: Bounds<Pixels>, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.reveal_pending) {
            return;
        }
        // The nearest scroll node the match is inside.
        let mut ancestor = self.tree.parent(id);
        let handle = loop {
            let Some(id) = ancestor else {
                return;
            };
            if let Some(handle) = self.scroll.get(&id) {
                break handle;
            }
            ancestor = self.tree.parent(id);
        };
        let view = handle.bounds();
        if bounds.top() >= view.top() && bounds.bottom() <= view.bottom() {
            return;
        }
        // A third of the way down, so some of what precedes it shows too.
        let mut offset = handle.offset();
        offset.y = (offset.y - (bounds.top() - view.top()) + view.size.height / 3.0).min(px(0.0));
        handle.set_offset(offset);
        cx.notify();
    }

    /// Whether there is anything to look at yet: the app has drawn its
    /// page at least once, or has stopped and says why.
    pub fn has_drawn(&self) -> bool {
        self.commits > 0 || self.stopped.is_some()
    }

    /// Why the app stopped, if it has.
    pub fn stopped(&self) -> Option<&str> {
        self.stopped.as_deref()
    }

    /// Whether the page has lost touch with the server it was arriving from.
    pub fn is_lost(&self) -> bool {
        self.lost
    }

    /// The colour at the top of the page, as red, green and blue.
    pub fn page_colour(&self) -> (u8, u8, u8) {
        self.page_colour
    }

    fn handle_update(&mut self, update: AppUpdate, cx: &mut Context<Self>) {
        if self.stopped.is_some() {
            return;
        }
        match update {
            AppUpdate::Commit(batch) => {
                self.commits += 1;
                self.note(devtools::Entry::commit(self.commits, &batch));
                let at = self.opened.elapsed();
                self.performance.committed(at, batch.len());
                self.history
                    .push(self.commits, at, &self.cause, &batch, false);
                // What the app sets again in a node changed in the tools
                // is what shows from here on.
                for said in self.edits.committed(self.commits, &batch) {
                    self.note(devtools::Entry::notice(&said));
                }
                // A number given to a new node is not eased from the look
                // of the node that had it before.
                for change in &batch {
                    if let platform_host::Mutation::CreateNode { id, .. } = change {
                        self.motion.forget(*id);
                    }
                }
                if let Err(error) = self.now().apply(batch) {
                    self.stop(format!("The app was stopped: {error}."));
                }
                let now = match &self.past {
                    Some(past) => &past.now,
                    None => &self.tree,
                };
                self.edits.forget_gone(now);
                // An earlier page being looked at stays as it is.
                if self.past.is_none() {
                    self.tree_changed();
                }
                self.changes_heard = 0;
                if self
                    .show_when_passed
                    .is_some_and(|number| number < self.commits)
                {
                    let number = self.show_when_passed.take();
                    self.show_commit(number, cx);
                }
            }
            AppUpdate::Takeover(batch) => {
                self.commits += 1;
                self.note(devtools::Entry::takeover(&batch));
                let at = self.opened.elapsed();
                self.history
                    .push(self.commits, at, "the page's app taking over", &batch, true);
                // The page is built anew in one go. What the browser holds
                // about a node (where it is scrolled to, what was typed in
                // it) stays with the node of the same number.
                let before = std::mem::replace(self.now(), Tree::new());
                if self.edits.clear() {
                    self.note(devtools::Entry::notice(
                        "What was changed in the Tree pane is gone with the page it was changed in.",
                    ));
                }
                // A number given to a new node is not eased from the look
                // of the node that had it before.
                for change in &batch {
                    if let platform_host::Mutation::CreateNode { id, .. } = change {
                        self.motion.forget(*id);
                    }
                }
                if let Err(error) = self.now().apply(batch) {
                    self.stop(format!("The app was stopped: {error}."));
                }
                // What the app built differently from the page it took
                // over is what the page got wrong.
                for difference in devtools::differences(&before, self.now()) {
                    self.note(devtools::Entry::notice(&difference));
                }
                for (id, node) in before.nodes() {
                    if node.kind == NodeKind::TextInput {
                        self.now().set_input_text(id, node.text.clone());
                    }
                }
                if self.past.is_none() {
                    self.tree_changed();
                }
            }
            AppUpdate::Heard(cause) => self.cause = cause,
            AppUpdate::Session(session) => {
                let session = session.map(|session| *session);
                self.session = session.clone();
                self.session_came(session, cx);
            }
            AppUpdate::Notice(text) => self.note(devtools::Entry::notice(&text)),
            AppUpdate::Said(voice, text) => {
                // A live page's commits come of what its server sent.
                if voice == platform_host::Voice::Change {
                    self.cause = match self.changes_heard {
                        0 => format!("the server sending `{text}`"),
                        1 => format!("{} and more", self.cause),
                        _ => std::mem::take(&mut self.cause),
                    };
                    self.changes_heard += 1;
                }
                self.note(devtools::Entry::said(voice, &text));
            }
            AppUpdate::Paused(pause) => {
                // A step is not worth two lines of the console each time.
                self.pause_noted = !pause.reason.starts_with("Stepped");
                if self.pause_noted {
                    self.note(devtools::Entry::notice(&format!(
                        "The app is held where it is, in the Debugger. {}",
                        pause.reason
                    )));
                }
                self.memory = pause.memory.clone();
                self.tell_outside(remote::Happened::Held { fault: pause.fault });
                self.pause = Some(*pause);
                self.pauses += 1;
            }
            AppUpdate::Answered(answer) => {
                if let Some(asker) = self.asked_outside.pop_front() {
                    let _ = asker.send(answer);
                }
            }
            AppUpdate::Memory(part) => self.memory = Some(part),
            AppUpdate::Breakpoints(list) => self.breakpoints = list,
            AppUpdate::Started(startup) => self.performance.startup = Some(startup),
            AppUpdate::Better(better) => self.performance.better = Some(better),
            AppUpdate::Called(cost) => {
                if let Some(warning) = self.performance.called(cost) {
                    self.note(devtools::Entry::notice(&warning));
                }
            }
            AppUpdate::Profiling(on) => self.performance.profiling = on,
            AppUpdate::Profile(profile) => {
                self.note(devtools::Entry::notice(&format!(
                    "The app was profiled for {}, and found running {} times. Where the time went is in Performance.",
                    performance_pane::span(profile.lasted),
                    profile.samples
                )));
                self.performance.profile = Some(std::sync::Arc::new(*profile));
            }
            AppUpdate::Resumed => {
                self.tell_outside(remote::Happened::LetGo);
                self.pause = None;
                self.memory = None;
                if self.pause_noted {
                    self.note(devtools::Entry::notice("The app was let go."));
                }
            }
            AppUpdate::Owner { node, app } => {
                self.note(devtools::Entry::notice(&format!(
                    "node {node} and what is inside it are now made by `{app}`"
                )));
                self.owners.insert(node, app);
            }
            AppUpdate::Stopped(reason) => self.stop(reason),
            AppUpdate::Lost => {
                self.lost = true;
                self.note(devtools::Entry::notice(
                    "The page lost touch with its server. It is being asked for again.",
                ));
                cx.emit(ConnectionLost);
            }
        }
        let colour = top_colour(&self.tree);
        if colour != self.page_colour {
            self.page_colour = colour;
            cx.emit(PageColourChanged);
        }
        cx.notify();
    }

    /// Lets go of what was held about nodes that are no longer there.
    fn tree_changed(&mut self) {
        if self
            .inspected
            .is_some_and(|id| self.tree.node(id).is_none())
        {
            self.inspected = None;
            self.inspected_bounds = None;
            self.forced = None;
            self.drawn_to = None;
        }
        self.motion.keep(|id| self.tree.node(id).is_some());
        self.input_focus
            .retain(|id, _| self.tree.node(*id).is_some());
        self.input_edit
            .retain(|id, _| self.tree.node(*id).is_some());
        // What was selected may no longer be there, or no longer say the same.
        self.selection.clear();
        self.scroll.retain(|id, _| self.tree.node(*id).is_some());
        // The text may have changed under the search.
        if let Some(find) = &mut self.find {
            find.search_again(&self.tree);
        }
        let has_place = |tree: &Tree, id: NodeId| {
            tree.node(id).is_some_and(|node| {
                matches!(
                    node.kind,
                    NodeKind::Surface | NodeKind::Box | NodeKind::Scroll
                )
            })
        };
        self.surface_bounds
            .retain(|id, _| has_place(&self.tree, *id));
        // A node that stops listening and starts again is told its
        // size again, as is a new node that reuses a number.
        self.surface_told.retain(|id, _| {
            has_place(&self.tree, *id)
                && self.tree.node(*id).is_some_and(|node| node.listens_resized)
        });
    }

    fn stop(&mut self, reason: String) {
        self.note(devtools::Entry::stopped(&reason));
        // Nothing asked of it from outside will be answered now.
        for asker in self.asked_outside.drain(..) {
            let _ = asker.send(platform_host::Answer::No);
        }
        self.tell_outside(remote::Happened::Stopped);
        self.inspected = None;
        self.inspected_bounds = None;
        self.picking = false;
        self.forced = None;
        self.drawn_to = None;
        self.edits.clear();
        self.stopped = Some(reason);
        // Nothing more goes to the app, and what it drew is discarded. The
        // pages it made before can still be gone back to.
        self.send_event = Box::new(|_, _| {});
        self.past = None;
        self.tree = Tree::new();
        self.input_focus.clear();
        self.surface_bounds.clear();
        self.surface_told.clear();
        self.pressed_surface = None;
        self.scroll.clear();
        self.find = None;
    }

    /// Records where a surface or a box was laid out and tells the app its size if
    /// the app asked and does not know it.
    fn laid_out(&mut self, id: NodeId, bounds: Bounds<Pixels>) {
        let Some(node) = self.tree.node(id) else {
            return;
        };
        self.surface_bounds.insert(id, bounds);
        if !node.listens_resized {
            return;
        }
        let size = Size {
            width: f32::from(bounds.size.width) / self.zoom,
            height: f32::from(bounds.size.height) / self.zoom,
        };
        if self.surface_told.get(&id) != Some(&size) {
            self.surface_told.insert(id, size);
            self.send(id, Event::Resized(size));
        }
    }

    /// Tells the app what the pointer did in a surface or a box, in the
    /// node's own coordinates. Of nodes inside each other the innermost is
    /// told, which hears of it first.
    fn pointer(&mut self, id: NodeId, what: Pointer, at: gpui::Point<Pixels>) {
        if let Some((heard, by, place)) = self.pointer_heard
            && heard != id
            && (by, place) == (what, at)
            && self.is_inside(heard, id)
        {
            return;
        }
        // While the button is down, the pointer is the node's it was pressed in.
        let pressed = self.pressed_surface.filter(|pressed| {
            let node = self.tree.node(*pressed);
            node.is_some_and(|node| node.listens_pointer)
        });
        match what {
            Pointer::Down => self.pressed_surface = Some(id),
            Pointer::Up if self.pressed_surface == Some(id) => self.pressed_surface = None,
            Pointer::Up => return,
            Pointer::Moved if pressed.is_some_and(|pressed| pressed != id) => return,
            Pointer::Moved => {}
        }
        self.pointer_heard = Some((id, what, at));
        let (Some(node), Some(bounds)) = (self.tree.node(id), self.surface_bounds.get(&id)) else {
            return;
        };
        if !node.listens_pointer {
            return;
        }
        if matches!(what, Pointer::Down) {
            self.press_heard = true;
        }
        let at = at - bounds.origin;
        let at = Point {
            x: f32::from(at.x) / self.zoom,
            y: f32::from(at.y) / self.zoom,
        };
        self.send(
            id,
            match what {
                Pointer::Down => Event::PointerDown(at),
                Pointer::Moved => Event::PointerMoved(at),
                Pointer::Up => Event::PointerUp(at),
            },
        );
    }

    /// Whether `inner` is somewhere inside `outer`.
    fn is_inside(&self, inner: NodeId, outer: NodeId) -> bool {
        std::iter::successors(self.tree.parent(inner), |id| self.tree.parent(*id))
            .any(|id| id == outer)
    }

    /// Tells the app of a key, if something in the page listens for keys
    /// where the keyboard is: the innermost node around it, or the page's
    /// first when the keyboard is nowhere in the page. Returns whether it
    /// was told.
    fn key_heard(&mut self, keystroke: &gpui::Keystroke, window: &Window) -> bool {
        let focused = self
            .input_focus
            .iter()
            .find(|(_, focus)| focus.is_focused(window))
            .map(|(id, _)| *id);
        let listens = |id: &NodeId| self.tree.node(*id).is_some_and(|node| node.listens_keys);
        let hears = match focused {
            Some(id) => {
                std::iter::successors(Some(id), |id| self.tree.parent(*id)).find(|id| listens(id))
            }
            None => {
                let mut waiting = vec![ROOT];
                let mut first = None;
                while let Some(id) = waiting.pop() {
                    if listens(&id) {
                        first = Some(id);
                        break;
                    }
                    let inside = self.tree.node(id).map(|node| node.children.as_slice());
                    waiting.extend(inside.unwrap_or_default().iter().rev());
                }
                first
            }
        };
        let Some(id) = hears else {
            return false;
        };
        let held = &keystroke.modifiers;
        let types = !held.control && !held.platform;
        self.send(
            id,
            Event::KeyDown(KeyPress {
                key: keystroke.key.clone(),
                text: keystroke.key_char.clone().filter(|_| types),
                shift: held.shift,
                control: held.control,
                alt: held.alt,
                command: held.platform,
            }),
        );
        // A shortcut of the browser's is still the browser's.
        types
    }

    /// The caret and selection of a text input, holding the input's text.
    fn input_edit(&mut self, id: NodeId) -> Option<&mut (text_edit::TextEdit, text_edit::Drawn)> {
        let text = &self.tree.node(id)?.text;
        let held = self
            .input_edit
            .entry(id)
            .or_insert_with(|| (text_edit::TextEdit::new(text.as_str()), Default::default()));
        // The app may have changed the text itself.
        if held.0.text() != text {
            held.0.set_text(text);
        }
        Some(held)
    }

    /// The text of an input is what its editing made of it: the tree is
    /// told, and the app if it listens.
    fn input_edited(&mut self, id: NodeId, cx: &mut Context<Self>) {
        let Some((edit, _)) = self.input_edit.get_mut(&id) else {
            return;
        };
        // A single-line field: line breaks in pasted text become spaces.
        if edit
            .text()
            .contains(|character: char| character.is_control())
        {
            let caret = edit.caret();
            let plain: String = edit
                .text()
                .chars()
                .map(|character| match character.is_control() {
                    true => ' ',
                    false => character,
                })
                .collect();
            edit.set_text(&plain);
            edit.move_to(caret, false);
        }
        let text = edit.text().to_owned();
        let listens = self
            .tree
            .node(id)
            .is_some_and(|node| node.listens_text_changed);
        if self.tree.set_input_text(id, text.clone()) {
            if listens {
                self.send(id, Event::TextChanged(text));
            }
        } else if let Some((edit, _)) = self.input_edit.get_mut(&id) {
            // More than a field may hold: it stays as it was.
            let kept = self.tree.node(id).map(|node| node.text.clone());
            edit.set_text(&kept.unwrap_or_default());
        }
        cx.notify();
    }

    fn on_input_key(&mut self, id: NodeId, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some((edit, _)) = self.input_edit(id) else {
            return;
        };
        match edit.key(&event.keystroke, cx) {
            // Not an edit; let shortcuts and navigation keys through.
            text_edit::Outcome::Ignored => return,
            text_edit::Outcome::Moved => cx.notify(),
            text_edit::Outcome::Edited => self.input_edited(id, cx),
        }
        cx.stop_propagation();
    }

    /// Does what a click on a node does: tells the app if it listens, and
    /// follows the node's link. `aside` asks for the link to open beside
    /// the page.
    fn activate(&mut self, id: NodeId, aside: bool, cx: &mut Context<Self>) {
        let Some(node) = self.tree.node(id) else {
            return;
        };
        let (listens, link) = (node.listens_click, node.link.clone());
        if listens {
            self.send(id, Event::Click);
        }
        match link {
            Some(url) if aside => cx.emit(LinkOpenedAside(url)),
            Some(url) => cx.emit(LinkFollowed(url)),
            None => {}
        }
    }

    /// The link the pointer is over, as the app or document wrote it.
    pub fn hovered_link(&self) -> Option<&str> {
        self.hovered_link.as_deref()
    }

    /// The text selected in the page.
    pub fn selected_text(&self) -> String {
        self.selection.text(&self.tree)
    }

    /// Does what the Edit menu does, to the text input the page's menu was
    /// asked for in if there was one, and otherwise to the page's text.
    pub fn edit(&mut self, action: Edit, cx: &mut Context<Self>) {
        let input = self.menu_input.filter(|id| self.tree.node(*id).is_some());
        let Some(id) = input else {
            match action {
                Edit::Copy => self.copy_selection(cx),
                Edit::SelectAll => self.selection.select_all(),
                Edit::Cut | Edit::Paste => {}
            }
            cx.notify();
            return;
        };
        let Some((edit, _)) = self.input_edit(id) else {
            return;
        };
        let copy = |edit: &text_edit::TextEdit, cx: &mut Context<Self>| {
            if edit.has_selection() {
                let text = edit.selected_text().to_owned();
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
            }
        };
        match action {
            Edit::Copy => copy(edit, cx),
            Edit::SelectAll => edit.select_all(),
            Edit::Cut => {
                copy(edit, cx);
                if edit.has_selection() {
                    edit.insert("");
                    self.input_edited(id, cx);
                }
            }
            Edit::Paste => {
                let pasted = cx.read_from_clipboard().and_then(|item| item.text());
                if let Some(pasted) = pasted {
                    edit.insert(&pasted);
                    self.input_edited(id, cx);
                }
            }
        }
        cx.notify();
    }

    fn copy_selection(&mut self, cx: &mut Context<Self>) {
        let text = self.selected_text();
        if !text.is_empty() {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        }
    }

    /// A key pressed while the page, and nothing in it that takes keys
    /// itself, has the keyboard.
    pub fn page_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.key_around(event, true, window, cx);
    }

    /// A key that reached what is around this view. `on_page` is whether the
    /// keyboard is on the page and on nothing in it: otherwise the app has heard of
    /// the key already, or the key is for the developer tools.
    pub fn key_around(
        &mut self,
        event: &KeyDownEvent,
        on_page: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keystroke = &event.keystroke;
        let command = keystroke.modifiers.secondary(cx);
        match keystroke.key.as_str() {
            // From one thing that takes the keyboard to the next.
            "tab" if !command && !keystroke.modifiers.control => {
                self.tab(!keystroke.modifiers.shift, window, cx);
            }
            "c" if command && !self.selection.is_empty() => self.copy_selection(cx),
            "a" if command => self.selection.select_all(),
            "escape" if !self.selection.is_empty() => {
                self.selection.clear();
                cx.notify();
                return;
            }
            _ if on_page && self.key_heard(keystroke, window) => {}
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Moves the keyboard to the next thing in the page that takes it, or
    /// the one before: a text field, or anything that can be pressed. From
    /// outside them it goes to the page's first, or last; off either end it
    /// goes on to the rest of the window.
    fn tab(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let stops: Vec<&FocusHandle> = access_pane::tab_stops(&self.tree)
            .iter()
            .filter_map(|id| self.input_focus.get(id))
            .collect();
        let at = stops.iter().position(|stop| stop.is_focused(window));
        let to = match (at, forward) {
            (None, true) => stops.first(),
            (None, false) => stops.last(),
            (Some(at), true) => stops.get(at + 1),
            (Some(at), false) => at.checked_sub(1).and_then(|to| stops.get(to)),
        };
        match (to, forward) {
            (Some(stop), _) => window.focus(stop, cx),
            (None, true) => window.focus_next(cx),
            (None, false) => window.focus_prev(cx),
        }
    }

    fn render_node(
        &mut self,
        id: NodeId,
        depth: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if depth > MAX_DRAWN_DEPTH {
            return None;
        }
        let zoom = self.zoom;
        let node = self.tree.node(id)?;
        // Whether this node is stacked in something that scrolls: the page
        // itself, or a scrolling node that lays its children out downwards.
        let in_scroller = self
            .tree
            .parent(id)
            .and_then(|parent| Some((parent, self.tree.node(parent)?)))
            .is_some_and(|(parent, above)| {
                (parent == ROOT || above.kind == NodeKind::Scroll)
                    && !above.style.contains(&StyleProp::Direction(Direction::Row))
            });
        let kind = node.kind;
        let children = node.children.clone();

        // Text is laid out as a block, so that it is given its parent's
        // width and wraps to it; everything else is a flex container.
        let mut element = div()
            .id(("node", id as usize))
            .when(kind != NodeKind::Text, |element| element.flex());
        let link = node.link.clone();
        if link.is_some() {
            // Before the node's own style, which may choose another cursor.
            element = element.cursor_pointer();
            if node.semantics.is_none() {
                element = element.role(gpui::Role::Link);
            }
        }
        if id == ROOT {
            // The root fills the page; a single child set to fill it does too.
            element = element.size_full().flex_col();
        } else if in_scroller {
            // What is in a scroller keeps its own height, which is what
            // there is to scroll. Squeezed to fit, as a box told to be at
            // least as tall as the window would be, it would spill out of
            // itself where no scrolling can reach.
            element = element.flex_shrink_0();
        }
        element = styled(element, &node.style, zoom);
        // How far what the node draws is turned, and, for a box that is
        // turned, what it is to be drawn as.
        let mut turn = 0.0;
        let mut turned_box = None;
        // A node that cuts its contents off and has round corners cuts
        // them round, as far as that can be done.
        let round_cut = round_cut(&self.tree, id);
        if motion::Motion::concerns(node) {
            // A node that eases is drawn where it has got to. What it is
            // to look like under the pointer is where it heads for, so
            // only the rest of that style is left to switch at once.
            let still = cx.reduce_motion();
            let (look, moving) = self.motion.look(id, node, still, std::time::Instant::now());
            if moving {
                window.request_animation_frame();
            }
            let rest: Vec<StyleProp> = node
                .hover_style
                .iter()
                .filter(|prop| !motion::eased(prop))
                .cloned()
                .collect();
            turn = look.rotate.unwrap_or(0.0);
            element = eased(element, look, zoom);
            if turn % 360.0 != 0.0 && kind == NodeKind::Box && node.children.is_empty() {
                // Its ground and border are drawn turned, in its place.
                element = element
                    .bg(gpui::transparent_black())
                    .border_color(gpui::transparent_black());
                turned_box = Some(look);
            }
            element = element
                .hover(|style| styled(style, &rest, zoom))
                .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                    this.motion.pointed(id, *over);
                    cx.notify();
                }));
        } else {
            element = element.hover(|style| styled(style, &node.hover_style, zoom));
        }
        element = element.active(|style| styled(style, &node.active_style, zoom));
        // The tools show it as it is in a state the pointer or keyboard
        // would otherwise have to put it in.
        let forced = self
            .forced
            .and_then(|(forced, state)| (forced == id).then_some(state));
        if let Some(state) = forced {
            element = styled(element, state.style(node), zoom);
            if state == tree_pane::State::Focused && kind != NodeKind::TextInput {
                element = element.shadow(vec![focus_ring()]);
            }
        }
        let box_edges = (self.inspected == Some(id)).then(|| tree_pane::box_of(&node.style));
        element = described(element, node);
        if node.listens_click || link.is_some() || self.picking {
            let is_link = link.is_some();
            element =
                element.on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                    // The developer tools are picking a node: the innermost one
                    // under the pointer is selected and the page hears nothing.
                    if this.picking {
                        this.inspect(Some(id), cx);
                        cx.stop_propagation();
                        return;
                    }
                    // A press that ended a drag across text selected the text.
                    if this.selection.just_dragged() {
                        return;
                    }
                    this.activate(id, event.modifiers().secondary(cx), cx);
                    if is_link {
                        // The innermost link is the one followed.
                        cx.stop_propagation();
                    }
                }));
        }
        // What can be pressed can be reached and pressed from the keyboard,
        // and shows that it is where the keyboard is.
        if (node.listens_click || link.is_some()) && kind != NodeKind::TextInput {
            let focus = self
                .input_focus
                .entry(id)
                .or_insert_with(|| cx.focus_handle().tab_stop(true))
                .clone();
            element = element
                .track_focus(&focus)
                .focus_visible(|style| style.shadow(vec![focus_ring()]))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                    let keystroke = &event.keystroke;
                    if matches!(keystroke.key.as_str(), "enter" | "space") {
                        this.activate(id, keystroke.modifiers.secondary(cx), cx);
                        cx.stop_propagation();
                    }
                }));
        }
        if let Some(url) = link.clone() {
            let (over, pressed) = (url.clone(), url);
            element = element
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if *hovered {
                        this.hovered_link = Some(over.clone());
                    } else if this.hovered_link.as_deref() == Some(over.as_str()) {
                        this.hovered_link = None;
                    }
                    cx.emit(LinkHovered);
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, _: &MouseDownEvent, _, _| {
                        // The innermost link is noted first, and kept.
                        this.menu_link.get_or_insert_with(|| pressed.clone());
                    }),
                );
        }

        let takes_input = matches!(kind, NodeKind::Box | NodeKind::Scroll | NodeKind::Surface);
        if node.listens_pointer && takes_input {
            element = element
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, _, _| {
                        this.pointer(id, Pointer::Down, event.position);
                    }),
                )
                .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, _| {
                    if event.pressed_button != Some(MouseButton::Left) {
                        // A release outside the window is not heard of.
                        this.pressed_surface = None;
                    }
                    this.pointer(id, Pointer::Moved, event.position);
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseUpEvent, _, _| {
                        this.pointer(id, Pointer::Up, event.position);
                    }),
                )
                // A drag that ends outside the node still ends.
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseUpEvent, _, _| {
                        this.pointer(id, Pointer::Up, event.position);
                    }),
                );
        }
        if node.listens_wheel && takes_input {
            element = element.on_scroll(cx.listener(move |this, event: &ScrollEvent, _, cx| {
                // A line of a wheel is as far as web browsers take it.
                let by = event.delta.pixel_delta(px(16.0));
                this.send(
                    id,
                    Event::Wheel(Point {
                        x: -f32::from(by.x) / this.zoom,
                        y: -f32::from(by.y) / this.zoom,
                    }),
                );
                // The innermost node that listens is the one told. What scrolls
                // there has scrolled by now.
                cx.stop_propagation();
            }));
        }
        // Where the node is, for its size and for what the pointer does in it.
        // A surface says so itself, as it draws.
        if matches!(kind, NodeKind::Box | NodeKind::Scroll)
            && (node.listens_resized || node.listens_pointer)
        {
            let view = cx.weak_entity();
            // What is in a scrolling node moves, and the node does not.
            let scrolls =
                (kind == NodeKind::Scroll).then(|| self.scroll.entry(id).or_default().clone());
            element = element.child(
                canvas(
                    move |bounds, _, cx| {
                        let bounds = scrolls.map_or(bounds, |handle| handle.bounds());
                        let _ = view.update(cx, |this, _| this.laid_out(id, bounds));
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            );
        }

        let element = match kind {
            // The page itself scrolls when what is on it is taller than the
            // window, whether or not whoever wrote it thought of that.
            NodeKind::Box if id == ROOT => {
                let handle = self.scroll.entry(id).or_default().clone();
                element.overflow_y_scroll().track_scroll(&handle)
            }
            NodeKind::Box => match turned_box {
                Some(look) => element.child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, (), window, cx| {
                            let frame = surface::Frame::new(bounds, zoom, turn);
                            let shape = turned_shape(look, bounds, zoom);
                            surface::paint(&[shape], frame, false, window, cx);
                        },
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                ),
                None => element,
            },
            NodeKind::Scroll => {
                let handle = self.scroll.entry(id).or_default().clone();
                element.overflow_y_scroll().track_scroll(&handle)
            }
            NodeKind::Text => {
                let text = SharedString::from(node.text.clone());
                let found = self.find.as_ref().map(|find| find.highlights(id));
                // Text can be selected: where it is laid out is kept, to
                // tell what a press or a drag is over.
                let selected = self.selection.drawn(id, &text);
                let styled_text = StyledText::new(text.clone());
                self.selection.laid(id, styled_text.layout().clone());
                match (selected, found) {
                    // What is selected shows as selected, whatever else it is.
                    (Some(range), _) => {
                        let mark = gpui::HighlightStyle {
                            background_color: Some(select::COLOUR.into()),
                            ..Default::default()
                        };
                        element.child(styled_text.with_highlights([(range, mark)]))
                    }
                    (None, Some((highlights, has_current))) if !highlights.is_empty() => {
                        let view = cx.weak_entity();
                        element
                            .child(styled_text.with_highlights(highlights))
                            // Reports where the current match's text is, so
                            // that it can be scrolled into view.
                            .when(has_current && self.reveal_pending, |element| {
                                element.child(
                                    canvas(
                                        move |bounds, _, cx| {
                                            let _ = view.update(cx, |this, cx| {
                                                this.reveal(id, bounds, cx);
                                            });
                                        },
                                        |_, (), _, _| {},
                                    )
                                    .absolute()
                                    .top_0()
                                    .left_0()
                                    .size_full(),
                                )
                            })
                    }
                    _ => element.child(styled_text),
                }
            }
            NodeKind::Surface => {
                let drawing = node.drawing.clone();
                // The tools may be stepping through what it draws.
                let drawn = match self.drawn_to {
                    Some((surface, count)) if surface == id => count.min(drawing.len()),
                    _ => drawing.len(),
                };
                let view = cx.weak_entity();
                element.overflow_hidden().child(
                    canvas(
                        move |bounds, _, cx| {
                            let _ = view.update(cx, |this, _| this.laid_out(id, bounds));
                        },
                        move |bounds, (), window, cx| {
                            let frame = surface::Frame::new(bounds, zoom, turn);
                            surface::paint(&drawing[..drawn], frame, true, window, cx);
                        },
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                )
            }
            NodeKind::TextInput => {
                let text = SharedString::from(node.text.clone());
                let focus_style = node.focus_style.clone();
                let focus = self
                    .input_focus
                    .entry(id)
                    .or_insert_with(|| cx.focus_handle().tab_stop(true))
                    .clone();
                let focused = focus.is_focused(window);
                let line_height = window.line_height() * zoom;
                let field = self.input_edit(id).map(|(edit, drawn)| {
                    text_edit::field_in_page(edit, focused, select::COLOUR.into(), drawn)
                });
                element
                    .track_focus(&focus)
                    .focus(|style| styled(style, &focus_style, zoom))
                    .role(gpui::Role::TextInput)
                    .aria_value(text)
                    .cursor_text()
                    .items_center()
                    .overflow_hidden()
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                        this.on_input_key(id, event, cx);
                    }))
                    // A press puts the caret where it lands; two take the
                    // word and three the lot; a drag selects.
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            if let Some(focus) = this.input_focus.get(&id) {
                                window.focus(focus, cx);
                            }
                            if let Some((edit, drawn)) = this.input_edit(id) {
                                let index = drawn.index_at(event.position.x);
                                match event.click_count {
                                    1 => edit.move_to(index, event.modifiers.shift),
                                    2 => edit.select_word_at(index),
                                    _ => edit.select_all(),
                                }
                            }
                            this.input_selecting = (event.click_count == 1).then_some(id);
                            cx.notify();
                        }),
                    )
                    .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                        let dragging = this.input_selecting == Some(id)
                            && event.pressed_button == Some(MouseButton::Left);
                        if dragging && let Some((edit, drawn)) = this.input_edit(id) {
                            edit.move_to(drawn.index_at(event.position.x), true);
                            cx.notify();
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, _: &MouseDownEvent, _, _| {
                            this.menu_input_pressed = Some(id);
                        }),
                    )
                    // An empty field keeps the height of a line of text.
                    .child(div().flex_1().min_w_0().h(line_height).children(field))
            }
        };

        let children: Vec<AnyElement> = children
            .into_iter()
            .filter_map(|child| self.render_node(child, depth + 1, window, cx))
            .collect();
        let element = element.children(children);
        let element = match round_cut {
            Some((radius, behind)) => element.child(
                canvas(
                    |_, _, _| {},
                    move |bounds, (), window, cx| {
                        let frame = surface::Frame::new(bounds, zoom, 0.0);
                        let corners = corner_pieces(bounds, zoom, radius, behind);
                        surface::paint(&corners, frame, false, window, cx);
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            ),
            None => element,
        };
        // Where the tab key stops here, if the tools are showing that. The
        // mark is the tools' and not the page's, so it is in their colours.
        let element = match self.tab_numbers.get(&id) {
            Some(number) => element.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .px(design::space::TIGHT)
                    .rounded(design::radius::CONTROL)
                    .bg(tool_parts::theme_of(window).accent)
                    .text_color(tool_parts::theme_of(window).on_accent)
                    .text_size(design::text::SMALL)
                    .font_weight(FontWeight::BOLD)
                    .line_height(px(16.0))
                    .child(number.to_string()),
            ),
            None => element,
        };
        let Some(box_edges) = box_edges else {
            return Some(element.into_any_element());
        };
        // The selected node: its box drawn over it, and its place noted.
        // While the tools show it in a state, or have changed it, only
        // its outline is drawn, so that how it looks can be seen.
        let bands = forced.is_none() && !self.edits.is_changed(id);
        let view = cx.weak_entity();
        let outline = canvas(
            move |bounds, _, cx| {
                // Said once the page has been drawn: whoever watches the
                // page is not told of what changes while it is.
                cx.defer(move |cx| {
                    let _ = view.update(cx, |this, cx| {
                        if this.inspected == Some(id) && this.inspected_bounds != Some(bounds) {
                            this.inspected_bounds = Some(bounds);
                            cx.notify();
                        }
                    });
                });
            },
            move |bounds, (), window, _| {
                tree_pane::paint_box(bounds, box_edges, bands, zoom, window);
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        Some(element.child(outline).into_any_element())
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // An app's page starts as black text on white, whatever the browser's own theme.
        self.selection.begin_frame();
        self.tab_numbers.clear();
        if self.tab_order {
            let stops = access_pane::tab_stops(&self.tree).into_iter().enumerate();
            self.tab_numbers
                .extend(stops.map(|(index, id)| (id, index + 1)));
        }
        let sized = self.page_size;
        let page = div()
            .map(|page| match sized {
                Some((width, height)) => page.w(px(width)).h(px(height)).flex_none().mx_auto(),
                None => page.size_full(),
            })
            .bg(gpui::white())
            .text_color(gpui::black())
            .text_size(window.rem_size() * self.zoom)
            .on_key_down(cx.listener(Self::page_key))
            // A press on text begins a selection there, and a drag from it
            // selects as far as the pointer; elsewhere it lets go of one.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    let heard = std::mem::take(&mut this.press_heard);
                    if heard {
                        this.selection.clear();
                        cx.notify();
                    } else if !this.picking {
                        this.selection
                            .pressed(event.position, event.click_count, &this.tree);
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if event.pressed_button == Some(MouseButton::Left)
                    && this.selection.dragged(event.position)
                {
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, _| {
                    this.selection.released();
                    this.input_selecting = None;
                }),
            )
            // The other button asks for the menu of what it was pressed on,
            // which the nodes under the pointer have by now said.
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.menu_input = this.menu_input_pressed.take();
                    let selection = match this.menu_input {
                        Some(id) => this
                            .input_edit(id)
                            .map(|(edit, _)| edit.selected_text().to_owned())
                            .unwrap_or_default(),
                        None => this.selected_text(),
                    };
                    cx.emit(MenuAsked {
                        at: event.position,
                        link: this.menu_link.take(),
                        selection,
                        editable: this.menu_input.is_some(),
                    });
                }),
            );
        // What the tools lay over or around the page is in their colours,
        // not the page's.
        let tools = tool_parts::theme_of(window);
        // An earlier page is shown even of an app that has since stopped.
        let page = match self.stopped.as_ref().filter(|_| self.past.is_none()) {
            Some(reason) => page
                .flex()
                .items_center()
                .justify_center()
                .p(design::space::FAR)
                .child(SharedString::from(reason.clone())),
            None => {
                let past = self.shown_commit();
                page.relative()
                    .children(self.render_node(ROOT, 0, window, cx))
                    .children(past.map(|number| {
                        // Over the page, so that it is not taken for now.
                        div()
                            .absolute()
                            .top(design::space::BASE)
                            .right(design::space::BASE)
                            .px(design::space::PANEL)
                            .py(design::space::TIGHT)
                            .rounded(design::radius::CONTROL)
                            .bg(tools.sheet)
                            .border(design::EDGE)
                            .border_color(tools.edge)
                            .shadow(tools.shadow())
                            .text_color(tools.text)
                            .text_size(window.rem_size() * 0.8)
                            .child(format!(
                                "The page as it was after commit {number}. Nothing done here is passed on."
                            ))
                    }))
            }
        };
        match sized {
            None => page.into_any_element(),
            // A page given a size of its own sits in what room there is,
            // which scrolls if the page is the larger.
            Some(_) => div()
                .id("page-area")
                .size_full()
                .flex()
                .flex_col()
                .overflow_scroll()
                .bg(tools.bar)
                .child(page)
                .into_any_element(),
        }
    }
}

/// What shows that a node is where the keyboard is: a ring around it that
/// takes no room, so nothing moves when it comes and goes.
fn focus_ring() -> gpui::BoxShadow {
    gpui::BoxShadow {
        color: Hsla::from(Rgba {
            r: 0.23,
            g: 0.51,
            b: 0.96,
            a: 0.9,
        }),
        offset: gpui::point(px(0.0), px(0.0)),
        blur_radius: px(0.0),
        spread_radius: px(2.0),
        inset: false,
    }
}

/// Says what a node is to assistive technology.
fn described(element: Stateful<Div>, node: &Node) -> Stateful<Div> {
    let Some(semantics) = &node.semantics else {
        return element;
    };
    let role = match semantics.role {
        Role::None => None,
        Role::Button => Some(gpui::Role::Button),
        Role::Heading => Some(gpui::Role::Heading),
        Role::Label => Some(gpui::Role::Label),
        Role::Link => Some(gpui::Role::Link),
        Role::List => Some(gpui::Role::List),
        Role::ListItem => Some(gpui::Role::ListItem),
        Role::Group => Some(gpui::Role::Group),
        Role::Image => Some(gpui::Role::Image),
    };
    element
        .when_some(role, |element, role| element.role(role))
        .when_some(semantics.label.clone(), |element, label| {
            element.aria_label(label)
        })
}

fn color(color: Color) -> Hsla {
    Rgba {
        r: f32::from(color.r) / 255.0,
        g: f32::from(color.g) / 255.0,
        b: f32::from(color.b) / 255.0,
        a: f32::from(color.a) / 255.0,
    }
    .into()
}

/// A length that is never negative or not a number, whatever the app sent.
fn pixels(value: f32) -> gpui::Pixels {
    px(if value.is_finite() {
        value.clamp(0.0, 1_000_000.0)
    } else {
        0.0
    })
}

/// The corner radius of a node that cuts its contents off round, and the
/// colour to cut with. The toolkit can only cut along straight edges, so
/// a round cut is the square one with each corner painted over in the
/// colour behind the node. That colour is known only where the nearest
/// ground behind it is a plain opaque one; elsewhere the cut stays square.
fn round_cut(tree: &Tree, id: NodeId) -> Option<(f32, platform_host::Color)> {
    let node = tree.node(id)?;
    let last = |style: &[StyleProp], which: fn(&StyleProp) -> Option<f32>| {
        style.iter().rev().find_map(which)
    };
    let cuts = node.style.iter().rev().find_map(|prop| match prop {
        StyleProp::Clip(cuts) => Some(*cuts),
        _ => None,
    })?;
    let radius = last(&node.style, |prop| match prop {
        StyleProp::CornerRadius(radius) => Some(*radius),
        _ => None,
    })?;
    if !cuts || !radius.is_finite() || radius <= 0.0 {
        return None;
    }
    let mut above = tree.parent(id);
    while let Some(ancestor) = above {
        let node = tree.node(ancestor)?;
        let ground = node.style.iter().rev().find_map(|prop| match prop {
            StyleProp::Background(ground) => Some(*ground),
            _ => None,
        });
        match ground {
            Some(ground) if ground.a == 255 => {
                // One that changes by itself or under the pointer is not
                // known from its style alone.
                let changes = motion::Motion::concerns(node) || !node.hover_style.is_empty();
                return (!changes).then_some((radius, ground));
            }
            Some(ground) if ground.a > 0 => return None,
            _ => above = tree.parent(ancestor),
        }
    }
    None
}

/// What lies between a rectangle's corners and its round ones, as four
/// shapes of one colour.
fn corner_pieces(
    bounds: gpui::Bounds<Pixels>,
    zoom: f32,
    radius: f32,
    colour: platform_host::Color,
) -> Vec<platform_host::DrawCommand> {
    use platform_host::{DrawCommand, FilledPath, PathSegment, Point};
    let zoom = zoom.max(f32::EPSILON);
    let (width, height) = (
        f32::from(bounds.size.width) / zoom,
        f32::from(bounds.size.height) / zoom,
    );
    let radius = radius.min(width.min(height) / 2.0);
    let reach = radius * (1.0 - 0.552_284_8);
    // A little beyond the edge, so that none of what is cut shows as a
    // line along it.
    let out = 0.5;
    [
        (0.0, 0.0, 1.0, 1.0),
        (width, 0.0, -1.0, 1.0),
        (width, height, -1.0, -1.0),
        (0.0, height, 1.0, -1.0),
    ]
    .into_iter()
    .map(|(x, y, right, down)| {
        let at = |along: f32, across: f32| Point {
            x: x + along * right,
            y: y + across * down,
        };
        DrawCommand::FillPath(FilledPath {
            segments: vec![
                PathSegment::MoveTo(at(-out, -out)),
                PathSegment::LineTo(at(radius, -out)),
                PathSegment::LineTo(at(radius, 0.0)),
                PathSegment::CubicTo((at(reach, 0.0), at(0.0, reach), at(0.0, radius))),
                PathSegment::LineTo(at(-out, radius)),
                PathSegment::Close,
            ],
            color: colour,
        })
    })
    .collect()
}

/// A box with that look and those bounds, as something to draw.
fn turned_shape(
    look: motion::Look,
    bounds: gpui::Bounds<Pixels>,
    zoom: f32,
) -> platform_host::DrawCommand {
    let colour = |[r, g, b, a]: [f32; 4]| {
        let byte = |channel: f32| (channel.clamp(0.0, 1.0) * 255.0).round() as u8;
        platform_host::Color {
            r: byte(r),
            g: byte(g),
            b: byte(b),
            a: byte(a),
        }
    };
    let zoom = zoom.max(f32::EPSILON);
    platform_host::DrawCommand::Rectangle(platform_host::Rectangle {
        origin: platform_host::Point { x: 0.0, y: 0.0 },
        size: platform_host::Size {
            width: f32::from(bounds.size.width) / zoom,
            height: f32::from(bounds.size.height) / zoom,
        },
        corner_radius: look.corner_radius.unwrap_or(0.0),
        fill: look.background.map(colour),
        border: look
            .border_width
            .zip(look.border_color)
            .map(|(width, border)| (width, colour(border))),
    })
}

/// A distance that may be either way, and is never not a number.
fn signed(value: f32) -> gpui::Pixels {
    px(if value.is_finite() {
        value.clamp(-1_000_000.0, 1_000_000.0)
    } else {
        0.0
    })
}

fn unit(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn length(length: Length, zoom: f32) -> gpui::Length {
    match length {
        Length::Px(value) => (pixels(value) * zoom).into(),
        Length::Fraction(fraction) => relative(unit(fraction)).into(),
        Length::Auto => gpui::Length::Auto,
    }
}

/// Draws an element with the look it has got to on its way from one style
/// to another, over whatever its style said of the same things.
fn eased<S: Styled>(mut target: S, look: motion::Look, zoom: f32) -> S {
    let colour = |[r, g, b, a]: [f32; 4]| Hsla::from(Rgba { r, g, b, a });
    if let Some(background) = look.background {
        target = target.bg(colour(background));
    }
    if let Some(border) = look.border_color {
        target = target.border_color(colour(border));
    }
    if let Some(text) = look.text_color {
        target = target.text_color(colour(text));
    }
    if let Some(opacity) = look.opacity {
        target = target.opacity(unit(opacity));
    }
    if let Some(radius) = look.corner_radius {
        target = target.rounded(pixels(radius) * zoom);
    }
    if let Some(by) = look.offset_x {
        target = target.left(signed(by) * zoom);
    }
    if let Some(by) = look.offset_y {
        target = target.top(signed(by) * zoom);
    }
    if let Some(width) = look.width {
        target = target.w(pixels(width) * zoom);
    }
    if let Some(height) = look.height {
        target = target.h(pixels(height) * zoom);
    }
    if let Some(width) = look.border_width {
        let width = pixels(width) * zoom;
        target = target
            .border_t(width)
            .border_r(width)
            .border_b(width)
            .border_l(width);
    }
    target
}

/// Applies an app's style properties to an element or to a state's style,
/// with every length in pixels multiplied by `zoom`.
fn styled<S: Styled>(mut target: S, props: &[StyleProp], zoom: f32) -> S {
    let scaled = |value: f32| pixels(value) * zoom;
    let length = |value: Length| length(value, zoom);
    for prop in props {
        target = match *prop {
            StyleProp::Direction(Direction::Row) => target.flex_row(),
            StyleProp::Direction(Direction::Column) => target.flex_col(),
            StyleProp::Wrap(true) => target.flex_wrap(),
            StyleProp::Wrap(false) => target.flex_nowrap(),
            StyleProp::Clip(true) => target.overflow_hidden(),
            StyleProp::Clip(false) => target,
            StyleProp::Justify(Justify::Start) => target.justify_start(),
            StyleProp::Justify(Justify::Center) => target.justify_center(),
            StyleProp::Justify(Justify::End) => target.justify_end(),
            StyleProp::Justify(Justify::SpaceBetween) => target.justify_between(),
            StyleProp::Justify(Justify::SpaceAround) => target.justify_around(),
            StyleProp::AlignItems(Align::Start) => target.items_start(),
            StyleProp::AlignItems(Align::Center) => target.items_center(),
            StyleProp::AlignItems(Align::End) => target.items_end(),
            StyleProp::AlignItems(Align::Stretch) => {
                target.style().align_items = Some(gpui::AlignItems::Stretch);
                target
            }
            StyleProp::Gap(gap) => target.gap(scaled(gap)),
            StyleProp::Grow(factor) => {
                target.style().flex_grow = Some(factor.clamp(0.0, 1000.0));
                target
            }
            StyleProp::Shrink(factor) => {
                target.style().flex_shrink = Some(factor.clamp(0.0, 1000.0));
                target
            }
            StyleProp::Width(width) => target.w(length(width)),
            StyleProp::Height(height) => target.h(length(height)),
            StyleProp::MinWidth(width) => target.min_w(length(width)),
            StyleProp::MinHeight(height) => target.min_h(length(height)),
            StyleProp::MaxWidth(width) => target.max_w(length(width)),
            StyleProp::MaxHeight(height) => target.max_h(length(height)),
            StyleProp::Padding(edges) => target
                .pt(scaled(edges.top))
                .pr(scaled(edges.right))
                .pb(scaled(edges.bottom))
                .pl(scaled(edges.left)),
            StyleProp::Margin(edges) => target
                .mt(signed(edges.top) * zoom)
                .mr(signed(edges.right) * zoom)
                .mb(signed(edges.bottom) * zoom)
                .ml(signed(edges.left) * zoom),
            StyleProp::Background(background) => target.bg(color(background)),
            StyleProp::BorderWidth(width) => {
                let width = scaled(width);
                target
                    .border_t(width)
                    .border_r(width)
                    .border_b(width)
                    .border_l(width)
            }
            StyleProp::BorderColor(border) => target.border_color(color(border)),
            StyleProp::CornerRadius(radius) => target.rounded(scaled(radius)),
            StyleProp::Opacity(opacity) => target.opacity(unit(opacity)),
            // How long a change takes is not itself a look: see `motion`.
            StyleProp::Transition(_)
            | StyleProp::Appear(_)
            | StyleProp::Animation(_)
            | StyleProp::Rotate(_) => target,
            // Drawn away from where it is laid out, which moves nothing else.
            StyleProp::OffsetX(by) => target.left(signed(by) * zoom),
            StyleProp::OffsetY(by) => target.top(signed(by) * zoom),
            StyleProp::Cursor(Cursor::Default) => target.cursor_default(),
            StyleProp::Cursor(Cursor::Pointer) => target.cursor_pointer(),
            StyleProp::Cursor(Cursor::Text) => target.cursor_text(),
            StyleProp::TextColor(text) => target.text_color(color(text)),
            StyleProp::TextSize(size) => target.text_size(scaled(size).max(px(1.0))),
            StyleProp::TextWeight(weight) => {
                target.font_weight(FontWeight(f32::from(weight.clamp(100, 900))))
            }
            StyleProp::TextAlign(TextAlign::Start) => target.text_left(),
            StyleProp::TextAlign(TextAlign::Center) => target.text_center(),
            StyleProp::TextAlign(TextAlign::End) => target.text_right(),
        };
    }
    target
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use futures::channel::mpsc::{UnboundedSender, unbounded};
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, point};
    use platform_host::{EventKind, Mutation};

    use super::*;

    /// A window showing an app whose commits and events the test controls.
    struct Harness<'a> {
        view: Entity<AppView>,
        cx: &'a mut VisualTestContext,
        updates: UnboundedSender<AppUpdate>,
        events: Rc<RefCell<Vec<(NodeId, Event)>>>,
    }

    impl<'a> Harness<'a> {
        fn new(cx: &'a mut TestAppContext) -> Self {
            let (updates, receiver) = unbounded();
            let events = Rc::new(RefCell::new(Vec::new()));
            let record = events.clone();
            let (view, cx) = cx.add_window_view(|_, cx| {
                let send: SendEvent = Box::new(move |node, event| {
                    record.borrow_mut().push((node, event));
                });
                AppView::new(receiver, send, cx)
            });
            Self {
                view,
                cx,
                updates,
                events,
            }
        }

        fn commit(&mut self, batch: Vec<Mutation>) {
            self.updates
                .unbounded_send(AppUpdate::Commit(batch))
                .unwrap();
            self.cx.run_until_parked();
        }

        /// Events sent to the app since the last call.
        fn events(&mut self) -> Vec<(NodeId, Event)> {
            self.cx.run_until_parked();
            std::mem::take(&mut self.events.borrow_mut())
        }

        fn click_middle(&mut self) {
            self.cx
                .simulate_click(point(px(200.0), px(200.0)), Modifiers::default());
        }

        fn stopped(&mut self) -> Option<String> {
            self.view
                .read_with(self.cx, |view, _| view.stopped().map(str::to_owned))
        }

        fn text_of(&mut self, id: NodeId) -> String {
            self.view
                .read_with(self.cx, |view, _| view.tree.node(id).unwrap().text.clone())
        }
    }

    /// One node of `kind` filling the page.
    fn filling(kind: NodeKind) -> Vec<Mutation> {
        let fill = vec![
            StyleProp::Width(Length::Fraction(1.0)),
            StyleProp::Height(Length::Fraction(1.0)),
        ];
        vec![
            Mutation::CreateNode { id: 1, kind },
            Mutation::SetStyle { id: 1, style: fill },
            Mutation::AppendChild {
                parent: ROOT,
                child: 1,
            },
        ]
    }

    /// A box filling the page that listens for `kinds`, with a box inside it
    /// that fills it too and listens for clicks.
    fn box_around_a_button(kinds: &[EventKind]) -> Vec<Mutation> {
        let mut batch = filling(NodeKind::Box);
        batch.extend([
            Mutation::CreateNode {
                id: 2,
                kind: NodeKind::Box,
            },
            Mutation::SetStyle {
                id: 2,
                style: vec![
                    StyleProp::Width(Length::Fraction(1.0)),
                    StyleProp::Height(Length::Fraction(1.0)),
                ],
            },
            Mutation::AppendChild {
                parent: 1,
                child: 2,
            },
            Mutation::Listen {
                id: 2,
                kind: EventKind::Click,
            },
        ]);
        batch.extend(kinds.iter().map(|&kind| Mutation::Listen { id: 1, kind }));
        batch
    }

    #[gpui::test]
    fn a_negative_margin_lets_nodes_overlap(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        // Three boxes in a column, each of which takes its height back. The
        // last one is where the first is, and on top.
        let mut batch = Vec::new();
        for id in 1..=3 {
            batch.extend([
                Mutation::CreateNode {
                    id,
                    kind: NodeKind::Box,
                },
                Mutation::SetStyle {
                    id,
                    style: vec![
                        StyleProp::Width(Length::Px(400.0)),
                        StyleProp::Height(Length::Px(300.0)),
                        StyleProp::Shrink(0.0),
                        StyleProp::Margin(platform_host::Edges {
                            top: 0.0,
                            right: 0.0,
                            bottom: -300.0,
                            left: 0.0,
                        }),
                    ],
                },
                Mutation::AppendChild {
                    parent: ROOT,
                    child: id,
                },
                Mutation::Listen {
                    id,
                    kind: EventKind::Click,
                },
            ]);
        }
        harness.commit(batch);
        harness.click_middle();
        // The pointer is over all three: nodes do not hide each other from it.
        let nodes: Vec<_> = harness.events().iter().map(|(node, _)| *node).collect();
        assert_eq!(nodes, [3, 2, 1]);
    }

    #[gpui::test]
    fn a_box_hears_the_pointer_over_what_is_in_it(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.commit(box_around_a_button(&[EventKind::Pointer]));
        harness.click_middle();
        let at = Point { x: 200.0, y: 200.0 };
        let events = harness.events();
        // The pointer may also be said to have moved there first.
        let told: Vec<_> = events
            .into_iter()
            .filter(|(_, event)| !matches!(event, Event::PointerMoved(_)))
            .collect();
        assert_eq!(told.len(), 3, "{told:?}");
        assert!(told.contains(&(1, Event::PointerDown(at))));
        assert!(told.contains(&(1, Event::PointerUp(at))));
        assert!(told.contains(&(2, Event::Click)));
    }

    #[gpui::test]
    fn a_box_hears_its_size_the_wheel_and_keys(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.commit(box_around_a_button(&[
            EventKind::Resized,
            EventKind::Wheel,
            EventKind::Keys,
        ]));
        let events = harness.events();
        assert!(matches!(events[..], [(1, Event::Resized(_))]), "{events:?}");
        harness.cx.simulate_event(gpui::ScrollEvent {
            position: point(px(200.0), px(200.0)),
            delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(-30.0))),
            ..Default::default()
        });
        assert_eq!(
            harness.events(),
            [(1, Event::Wheel(Point { x: 0.0, y: 30.0 }))]
        );
        // With the keyboard on the button, enter presses it and the other
        // keys go to the box around it.
        harness.view.update_in(harness.cx, |view, window, cx| {
            let focus = view.input_focus[&2].clone();
            window.focus(&focus, cx);
        });
        harness.cx.simulate_keystrokes("enter down");
        let events = harness.events();
        assert_eq!(events.len(), 2, "{events:?}");
        assert_eq!(events[0], (2, Event::Click));
        let (1, Event::KeyDown(press)) = &events[1] else {
            panic!("{events:?}");
        };
        assert_eq!(press.key, "down");

        // A shortcut goes on to what is around the page, which does not tell
        // the app again.
        harness.cx.simulate_keystrokes("ctrl-k");
        assert_eq!(harness.events().len(), 1);
        let os = harness.cx.update(|_, cx| cx.platform_info().os);
        let event = KeyDownEvent {
            keystroke: gpui::Keystroke::parse_with_os("ctrl-k", os).unwrap(),
            is_held: false,
            prefer_character_input: false,
        };
        harness.view.update_in(harness.cx, |view, window, cx| {
            view.key_around(&event, false, window, cx);
        });
        assert_eq!(harness.events(), []);
    }

    #[gpui::test]
    fn a_press_keeps_the_pointer_until_it_is_released(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        let mut batch = box_around_a_button(&[EventKind::Pointer]);
        batch.push(listen(2, EventKind::Pointer));
        batch.push(Mutation::SetStyle {
            id: 2,
            style: vec![
                StyleProp::Width(Length::Px(100.0)),
                StyleProp::Height(Length::Px(100.0)),
            ],
        });
        harness.commit(batch);
        // Pressed in the outer box, moved into the inner one and released there.
        let (outside, inside) = (point(px(300.0), px(300.0)), point(px(50.0), px(50.0)));
        let none = gpui::Modifiers::default();
        harness
            .cx
            .simulate_mouse_down(outside, MouseButton::Left, none);
        harness
            .cx
            .simulate_mouse_move(inside, MouseButton::Left, none);
        harness
            .cx
            .simulate_mouse_up(inside, MouseButton::Left, none);
        let at = Point { x: 50.0, y: 50.0 };
        let events = harness.events();
        assert!(events.contains(&(1, Event::PointerMoved(at))), "{events:?}");
        assert!(events.contains(&(1, Event::PointerUp(at))), "{events:?}");
        assert!(events.iter().all(|(id, _)| *id == 1), "{events:?}");
    }

    #[gpui::test]
    fn a_scrolling_box_hears_its_size_and_the_pointer(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        let mut batch = filling(NodeKind::Scroll);
        batch.extend([
            listen(1, EventKind::Resized),
            listen(1, EventKind::Pointer),
            Mutation::CreateNode {
                id: 2,
                kind: NodeKind::Box,
            },
            Mutation::SetStyle {
                id: 2,
                style: vec![
                    StyleProp::Height(Length::Px(5000.0)),
                    StyleProp::Shrink(0.0),
                ],
            },
            Mutation::AppendChild {
                parent: 1,
                child: 2,
            },
        ]);
        harness.commit(batch);
        let events = harness.events();
        assert!(matches!(events[..], [(1, Event::Resized(_))]), "{events:?}");
        // Scrolled, it has neither another size nor another corner.
        let at = point(px(200.0), px(200.0));
        harness.cx.simulate_event(gpui::ScrollEvent {
            position: at,
            delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(-60.0))),
            ..Default::default()
        });
        harness
            .cx
            .simulate_mouse_down(at, MouseButton::Left, gpui::Modifiers::default());
        let down = Event::PointerDown(Point { x: 200.0, y: 200.0 });
        let events = harness.events();
        assert!(events.contains(&(1, down)), "{events:?}");
        assert!(
            !events
                .iter()
                .any(|(_, event)| matches!(event, Event::Resized(_)))
        );
    }

    #[gpui::test]
    fn clicks_reach_the_app_only_for_nodes_that_listen(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.commit(filling(NodeKind::Box));
        harness.click_middle();
        assert_eq!(harness.events(), []);

        harness.commit(vec![Mutation::Listen {
            id: 1,
            kind: EventKind::Click,
        }]);
        harness.click_middle();
        assert_eq!(harness.events(), [(1, Event::Click)]);

        harness.commit(vec![Mutation::Unlisten {
            id: 1,
            kind: EventKind::Click,
        }]);
        harness.click_middle();
        assert_eq!(harness.events(), []);
    }

    #[gpui::test]
    fn a_click_reaches_a_listening_node_inside_one_that_does_not_listen(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        let mut batch = filling(NodeKind::Box);
        batch.extend([
            Mutation::CreateNode {
                id: 2,
                kind: NodeKind::Text,
            },
            Mutation::SetText {
                id: 2,
                text: "press".into(),
            },
            Mutation::SetStyle {
                id: 2,
                style: vec![
                    StyleProp::Width(Length::Fraction(1.0)),
                    StyleProp::Height(Length::Fraction(1.0)),
                ],
            },
            Mutation::AppendChild {
                parent: 1,
                child: 2,
            },
            Mutation::Listen {
                id: 2,
                kind: EventKind::Click,
            },
        ]);
        harness.commit(batch);
        harness.click_middle();
        assert_eq!(harness.events(), [(2, Event::Click)]);
    }

    #[gpui::test]
    fn the_browser_edits_text_inputs_and_tells_the_app(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        let mut batch = filling(NodeKind::TextInput);
        batch.push(Mutation::SetText {
            id: 1,
            text: "a".into(),
        });
        harness.commit(batch);

        // Typing does nothing until the field has focus.
        harness.cx.simulate_input("x");
        assert_eq!(harness.text_of(1), "a");

        harness.click_middle();
        harness.cx.simulate_input("b");
        // Edited here, but the app did not ask to hear about it.
        assert_eq!(harness.text_of(1), "ab");
        assert_eq!(harness.events(), []);

        harness.commit(vec![Mutation::Listen {
            id: 1,
            kind: EventKind::TextChanged,
        }]);
        harness.cx.simulate_input("c");
        harness.cx.simulate_keystrokes("backspace backspace");
        assert_eq!(
            harness.events(),
            [
                (1, Event::TextChanged("abc".into())),
                (1, Event::TextChanged("ab".into())),
                (1, Event::TextChanged("a".into())),
            ]
        );

        // The app has the last word on what the field shows.
        harness.commit(vec![Mutation::SetText {
            id: 1,
            text: "A".into(),
        }]);
        assert_eq!(harness.text_of(1), "A");
    }

    #[gpui::test]
    fn a_text_input_is_edited_where_its_caret_is(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        let mut batch = filling(NodeKind::TextInput);
        batch.push(Mutation::SetText {
            id: 1,
            text: "held".into(),
        });
        batch.push(listen(1, EventKind::TextChanged));
        harness.commit(batch);
        harness.click_middle();
        // The caret goes where it is sent, and typing lands there.
        harness.cx.simulate_keystrokes("secondary-left");
        harness.cx.simulate_input("up");
        assert_eq!(harness.text_of(1), "upheld");
        // What is selected is replaced, and can be copied and pasted.
        harness
            .cx
            .simulate_keystrokes("secondary-a secondary-c right");
        harness.cx.simulate_keystrokes("secondary-v");
        assert_eq!(harness.text_of(1), "upheldupheld");
        harness
            .cx
            .simulate_keystrokes(match cfg!(target_os = "macos") {
                true => "shift-alt-left",
                false => "shift-ctrl-left",
            });
        harness.cx.simulate_input("!");
        assert_eq!(harness.text_of(1), "!");
        let last = harness.events().pop();
        assert_eq!(last, Some((1, Event::TextChanged("!".into()))));

        // The menu's editing reaches the field it was asked for in.
        let middle = harness.cx.update(|window, _| {
            let size = window.viewport_size();
            gpui::point(size.width / 2.0, size.height / 2.0)
        });
        harness
            .cx
            .simulate_mouse_down(middle, MouseButton::Right, gpui::Modifiers::default());
        harness.view.update(harness.cx, |view, cx| {
            view.edit(Edit::SelectAll, cx);
            view.edit(Edit::Cut, cx);
        });
        assert_eq!(harness.text_of(1), "");
        harness
            .view
            .update(harness.cx, |view, cx| view.edit(Edit::Paste, cx));
        assert_eq!(harness.text_of(1), "!");
    }

    /// A key pressed with the page focused and nothing in it, as the
    /// browser passes it on.
    fn press(harness: &mut Harness, key: &'static str) {
        let os = harness.cx.update(|_, cx| cx.platform_info().os);
        let event = KeyDownEvent {
            keystroke: gpui::Keystroke::parse_with_os(key, os).unwrap(),
            is_held: false,
            prefer_character_input: false,
        };
        harness.view.update_in(harness.cx, |view, window, cx| {
            view.page_key(&event, window, cx);
        });
        harness.cx.run_until_parked();
    }

    /// Two lines of text, the second a link, and a box that listens.
    fn a_page_of_text() -> Vec<Mutation> {
        let text = |id, words: &str| {
            [
                Mutation::CreateNode {
                    id,
                    kind: NodeKind::Text,
                },
                Mutation::SetText {
                    id,
                    text: words.into(),
                },
                Mutation::AppendChild {
                    parent: ROOT,
                    child: id,
                },
            ]
        };
        let mut batch: Vec<Mutation> = text(1, "The first line").into();
        batch.extend(text(2, "and the second"));
        batch.push(Mutation::SetLink {
            id: 2,
            url: Some("/second".into()),
        });
        batch.extend([
            Mutation::CreateNode {
                id: 3,
                kind: NodeKind::Box,
            },
            Mutation::SetStyle {
                id: 3,
                style: vec![
                    StyleProp::Width(Length::Px(80.0)),
                    StyleProp::Height(Length::Px(30.0)),
                ],
            },
            Mutation::AppendChild {
                parent: ROOT,
                child: 3,
            },
            listen(3, EventKind::Click),
        ]);
        batch
    }

    #[gpui::test]
    fn a_drag_in_a_box_that_hears_the_pointer_selects_no_text(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.commit(a_page_of_text());
        harness.commit(vec![Mutation::Listen {
            id: ROOT,
            kind: EventKind::Pointer,
        }]);
        let line = harness.cx.update(|window, _| window.line_height());
        let at = |x: f32, row: f32| gpui::point(px(x), line * (row + 0.5));
        let (left, none) = (MouseButton::Left, gpui::Modifiers::default());
        harness.cx.simulate_mouse_down(at(30.0, 0.0), left, none);
        harness
            .cx
            .simulate_mouse_move(at(40.0, 1.0), Some(left), none);
        harness.cx.simulate_mouse_up(at(40.0, 1.0), left, none);
        let selected = harness
            .view
            .read_with(harness.cx, |view, _| view.selected_text());
        assert_eq!(selected, "");
    }

    #[gpui::test]
    fn the_text_of_a_page_is_selected_by_dragging_and_copied(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.commit(a_page_of_text());
        let line = harness.cx.update(|window, _| window.line_height());
        let at = |x: f32, row: f32| gpui::point(px(x), line * (row + 0.5));
        let none = gpui::Modifiers::default();

        // From inside the first line to inside the second.
        harness
            .cx
            .simulate_mouse_down(at(30.0, 0.0), MouseButton::Left, none);
        harness
            .cx
            .simulate_mouse_move(at(40.0, 1.0), Some(MouseButton::Left), none);
        harness
            .cx
            .simulate_mouse_up(at(40.0, 1.0), MouseButton::Left, none);
        let selected = harness
            .view
            .read_with(harness.cx, |view, _| view.selected_text());
        let (first, second) = selected.split_once('\n').expect("two lines");
        assert!(
            "The first line".ends_with(first) && first.len() < 14,
            "{first}"
        );
        assert!(
            "and the second".starts_with(second) && !second.is_empty(),
            "{second}"
        );

        // Copied with the page's own shortcut.
        press(&mut harness, "secondary-c");
        let copied = harness
            .cx
            .read_from_clipboard()
            .and_then(|item| item.text());
        assert_eq!(copied, Some(selected));

        // Two presses take a word; a press off the text lets go.
        harness.cx.simulate_click(at(4.0, 0.0), none);
        harness
            .cx
            .simulate_mouse_down(at(4.0, 0.0), MouseButton::Left, none);
        harness
            .cx
            .simulate_mouse_up(at(4.0, 0.0), MouseButton::Left, none);
        let word = |harness: &mut Harness| {
            harness
                .view
                .read_with(harness.cx, |view, _| view.selected_text())
        };
        let _ = word(&mut harness);
        press(&mut harness, "secondary-a");
        assert_eq!(word(&mut harness), "The first line\nand the second");
        harness
            .cx
            .simulate_mouse_down(at(300.0, 8.0), MouseButton::Left, none);
        harness
            .cx
            .simulate_mouse_up(at(300.0, 8.0), MouseButton::Left, none);
        assert_eq!(word(&mut harness), "");
    }

    #[gpui::test]
    fn the_keyboard_reaches_and_presses_what_the_pointer_can(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        let followed = Rc::new(RefCell::new(Vec::new()));
        let record = followed.clone();
        let view = harness.view.clone();
        let _subscription = harness.cx.update(|_, cx| {
            cx.subscribe(&view, move |_, link: &LinkFollowed, _| {
                record.borrow_mut().push(link.0.clone());
            })
        });
        harness.commit(a_page_of_text());
        // Tab goes to the link, and enter follows it.
        press(&mut harness, "tab");
        harness.cx.simulate_keystrokes("enter");
        assert_eq!(followed.take(), ["/second"]);
        // On to the box, which hears a click from the space bar.
        harness.cx.simulate_keystrokes("tab space");
        assert_eq!(harness.events(), [(3, Event::Click)]);
        // And back.
        harness.cx.simulate_keystrokes("shift-tab enter");
        assert_eq!(followed.take(), ["/second"]);
    }

    /// The tab key as a keyboard sends it: with a character of its own.
    fn tab_key(harness: &mut Harness, shift: bool) {
        let mut keystroke = gpui::Keystroke::parse("tab").unwrap();
        keystroke.modifiers.shift = shift;
        keystroke.key_char = (!shift).then(|| "\t".to_owned());
        harness.cx.update(|window, cx| {
            window.dispatch_keystroke(keystroke, cx);
        });
        harness.cx.run_until_parked();
    }

    #[gpui::test]
    fn tab_goes_from_a_text_field_to_what_comes_after_it(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        let mut batch = filling(NodeKind::TextInput);
        batch.extend([
            Mutation::CreateNode {
                id: 2,
                kind: NodeKind::Box,
            },
            Mutation::AppendChild {
                parent: ROOT,
                child: 2,
            },
            listen(2, EventKind::Click),
            Mutation::CreateNode {
                id: 3,
                kind: NodeKind::TextInput,
            },
            Mutation::AppendChild {
                parent: ROOT,
                child: 3,
            },
        ]);
        harness.commit(batch);
        harness.click_middle();
        harness.cx.simulate_input("a");
        // Tab is not typed into the field, and return is not either.
        tab_key(&mut harness, false);
        harness.cx.simulate_keystrokes("space");
        assert_eq!(harness.text_of(1), "a");
        assert_eq!(harness.events(), [(2, Event::Click)]);
        // On to the second field, and back past the box to the first.
        tab_key(&mut harness, false);
        harness.cx.simulate_input("b");
        assert_eq!(harness.text_of(3), "b");
        tab_key(&mut harness, true);
        tab_key(&mut harness, true);
        harness.cx.simulate_input("c");
        assert_eq!(harness.text_of(1), "ac");
    }

    #[gpui::test]
    fn the_other_button_asks_for_a_menu_and_a_link_says_it_is_under_the_pointer(
        cx: &mut TestAppContext,
    ) {
        let mut harness = Harness::new(cx);
        let asked = Rc::new(RefCell::new(Vec::new()));
        let record = asked.clone();
        let view = harness.view.clone();
        let _subscription = harness.cx.update(|_, cx| {
            cx.subscribe(&view, move |_, menu: &MenuAsked, _| {
                record.borrow_mut().push((menu.link.clone(), menu.editable));
            })
        });
        harness.commit(a_page_of_text());
        let line = harness.cx.update(|window, _| window.line_height());
        let at = |x: f32, row: f32| gpui::point(px(x), line * (row + 0.5));
        let none = gpui::Modifiers::default();

        harness
            .cx
            .simulate_mouse_down(at(10.0, 0.0), MouseButton::Right, none);
        harness
            .cx
            .simulate_mouse_down(at(10.0, 1.0), MouseButton::Right, none);
        assert_eq!(
            asked.take(),
            [(None, false), (Some("/second".to_owned()), false)]
        );

        // Over the link, the view says where it goes; off it, nothing.
        harness.cx.simulate_mouse_move(at(10.0, 1.0), None, none);
        let hovered = |harness: &mut Harness| {
            harness
                .view
                .read_with(harness.cx, |view, _| view.hovered_link().map(str::to_owned))
        };
        assert_eq!(hovered(&mut harness), Some("/second".to_owned()));
        harness.cx.simulate_mouse_move(at(300.0, 8.0), None, none);
        assert_eq!(hovered(&mut harness), None);
    }

    #[gpui::test]
    fn an_app_that_breaks_the_tree_rules_is_stopped(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        let mut batch = filling(NodeKind::Box);
        batch.push(Mutation::Listen {
            id: 1,
            kind: EventKind::Click,
        });
        harness.commit(batch);
        assert_eq!(harness.stopped(), None);

        harness.commit(vec![Mutation::Remove { id: 7 }]);
        assert_eq!(
            harness.stopped().as_deref(),
            Some("The app was stopped: node 7 does not exist.")
        );
        // What it drew is gone and it hears nothing more.
        harness.click_middle();
        assert_eq!(harness.events(), []);
        // Later commits are ignored.
        harness.commit(vec![Mutation::CreateNode {
            id: 9,
            kind: NodeKind::Box,
        }]);
        assert!(
            harness
                .view
                .read_with(harness.cx, |view, _| view.tree.node(9).is_none())
        );
    }

    #[gpui::test]
    fn a_stopped_app_shows_why(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.commit(filling(NodeKind::Box));
        harness
            .updates
            .unbounded_send(AppUpdate::Stopped("The app stopped responding.".into()))
            .unwrap();
        harness.cx.run_until_parked();
        assert_eq!(
            harness.stopped().as_deref(),
            Some("The app stopped responding.")
        );
    }

    fn listen(id: NodeId, kind: EventKind) -> Mutation {
        Mutation::Listen { id, kind }
    }

    #[gpui::test]
    fn a_surface_is_told_its_size_when_it_asks_and_when_it_changes(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.commit(filling(NodeKind::Surface));
        assert_eq!(harness.events(), []);

        harness.commit(vec![listen(1, EventKind::Resized)]);
        let events = harness.events();
        let [(1, Event::Resized(full))] = events[..] else {
            panic!("{events:?}");
        };
        assert!(full.width > 300.0 && full.height > 300.0, "{full:?}");

        // Drawing again does not repeat it.
        harness.commit(vec![Mutation::SetDrawing {
            id: 1,
            commands: Vec::new(),
        }]);
        assert_eq!(harness.events(), []);

        harness.commit(vec![Mutation::SetStyle {
            id: 1,
            style: vec![
                StyleProp::Width(Length::Px(120.0)),
                StyleProp::Height(Length::Px(80.0)),
            ],
        }]);
        let small = Size {
            width: 120.0,
            height: 80.0,
        };
        assert_eq!(harness.events(), [(1, Event::Resized(small))]);

        // Asking again is answered again.
        harness.commit(vec![Mutation::Unlisten {
            id: 1,
            kind: EventKind::Resized,
        }]);
        harness.commit(vec![listen(1, EventKind::Resized)]);
        assert_eq!(harness.events(), [(1, Event::Resized(small))]);
    }

    #[gpui::test]
    fn a_surface_hears_the_pointer_in_its_own_coordinates(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        // A surface 100 pixels in from the page's top left corner.
        harness.commit(vec![
            Mutation::CreateNode {
                id: 1,
                kind: NodeKind::Surface,
            },
            Mutation::SetStyle {
                id: 1,
                style: vec![
                    StyleProp::Width(Length::Px(200.0)),
                    StyleProp::Height(Length::Px(200.0)),
                    StyleProp::Margin(platform_host::Edges {
                        top: 100.0,
                        right: 0.0,
                        bottom: 0.0,
                        left: 100.0,
                    }),
                ],
            },
            Mutation::AppendChild {
                parent: ROOT,
                child: 1,
            },
        ]);
        let none = Modifiers::default();
        let at = |x: f32, y: f32| point(px(x), px(y));
        let left = MouseButton::Left;

        // Not listening: nothing is sent.
        harness.cx.simulate_mouse_down(at(150.0, 160.0), left, none);
        harness.cx.simulate_mouse_up(at(150.0, 160.0), left, none);
        assert_eq!(harness.events(), []);

        harness.commit(vec![listen(1, EventKind::Pointer)]);
        harness.cx.simulate_mouse_down(at(150.0, 160.0), left, none);
        harness.cx.simulate_mouse_move(at(170.0, 180.0), left, none);
        // Dragged off the surface and released there: the drag still ends.
        harness.cx.simulate_mouse_move(at(50.0, 50.0), left, none);
        harness.cx.simulate_mouse_up(at(50.0, 50.0), left, none);
        let to = |x, y| Point { x, y };
        assert_eq!(
            harness.events(),
            [
                (1, Event::PointerDown(to(50.0, 60.0))),
                (1, Event::PointerMoved(to(70.0, 80.0))),
                (1, Event::PointerUp(to(-50.0, -50.0))),
            ]
        );

        // A press that began elsewhere is not this surface's to end.
        harness.cx.simulate_mouse_down(at(20.0, 20.0), left, none);
        harness.cx.simulate_mouse_up(at(150.0, 160.0), left, none);
        harness.cx.simulate_mouse_up(at(20.0, 20.0), left, none);
        assert_eq!(harness.events(), []);
    }

    #[gpui::test]
    fn hostile_drawings_do_not_break_drawing(cx: &mut TestAppContext) {
        use platform_host::{
            DrawCommand, FilledPath, PathSegment, Rectangle, StrokedPath, TextLine,
        };
        let color = Color {
            r: 200,
            g: 0,
            b: 0,
            a: 255,
        };
        let wild = [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::MAX,
            f32::MIN,
            -1.0,
            0.0,
            40.0,
        ];
        let mut commands = Vec::new();
        for a in wild {
            for b in wild {
                let p = Point { x: a, y: b };
                let q = Point { x: b, y: a };
                let segments = vec![
                    PathSegment::LineTo(p),
                    PathSegment::Close,
                    PathSegment::MoveTo(q),
                    PathSegment::QuadTo((p, q)),
                    PathSegment::CubicTo((q, p, q)),
                    PathSegment::LineTo(p),
                    PathSegment::Close,
                    PathSegment::Close,
                ];
                commands.extend([
                    DrawCommand::Rectangle(Rectangle {
                        origin: p,
                        size: Size {
                            width: a,
                            height: b,
                        },
                        corner_radius: b,
                        fill: Some(color),
                        border: Some((a, color)),
                    }),
                    DrawCommand::FillPath(FilledPath {
                        segments: segments.clone(),
                        color,
                    }),
                    DrawCommand::StrokePath(StrokedPath {
                        segments,
                        width: a,
                        color,
                    }),
                    DrawCommand::Text(TextLine {
                        origin: p,
                        text: "line one\nline two\u{0}\t".repeat(600),
                        size: b,
                        weight: 0,
                        color,
                    }),
                ]);
            }
        }
        // Paths of nothing, and of nothing drawable.
        commands.push(DrawCommand::FillPath(FilledPath {
            segments: Vec::new(),
            color,
        }));
        commands.push(DrawCommand::StrokePath(StrokedPath {
            segments: vec![PathSegment::Close; 100],
            width: 2.0,
            color,
        }));
        let mut harness = Harness::new(cx);
        let mut batch = filling(NodeKind::Surface);
        batch.push(Mutation::SetDrawing { id: 1, commands });
        harness.commit(batch);
        assert_eq!(harness.stopped(), None);
        harness.click_middle();
    }

    #[gpui::test]
    fn a_click_on_a_link_is_announced_without_the_app_asking(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        let followed = Rc::new(RefCell::new(Vec::new()));
        let record = followed.clone();
        let view = harness.view.clone();
        let subscription = harness.cx.update(|_, cx| {
            cx.subscribe(&view, move |_, link: &LinkFollowed, _| {
                record.borrow_mut().push(link.0.clone());
            })
        });

        // A link inside a link: the inner one is followed.
        let mut batch = filling(NodeKind::Box);
        batch.extend(
            filling(NodeKind::Box)
                .into_iter()
                .map(|mutation| match mutation {
                    Mutation::CreateNode { kind, .. } => Mutation::CreateNode { id: 2, kind },
                    Mutation::SetStyle { style, .. } => Mutation::SetStyle { id: 2, style },
                    _ => Mutation::AppendChild {
                        parent: 1,
                        child: 2,
                    },
                }),
        );
        batch.extend([
            Mutation::SetLink {
                id: 1,
                url: Some("/outer".into()),
            },
            Mutation::SetLink {
                id: 2,
                url: Some("inner?x=1".into()),
            },
        ]);
        harness.commit(batch);
        harness.click_middle();
        assert_eq!(harness.events(), []);
        assert_eq!(followed.take(), ["inner?x=1"]);

        // A link the app also listens to: both happen.
        harness.commit(vec![listen(2, EventKind::Click)]);
        harness.click_middle();
        assert_eq!(harness.events(), [(2, Event::Click)]);
        assert_eq!(followed.take(), ["inner?x=1"]);

        // No longer a link.
        harness.commit(vec![
            Mutation::SetLink { id: 2, url: None },
            Mutation::SetLink { id: 1, url: None },
        ]);
        harness.click_middle();
        assert_eq!(followed.take(), [] as [&str; 0]);
        drop(subscription);
    }

    #[gpui::test]
    fn zoom_is_the_browsers_business_and_surfaces_keep_their_own_units(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        let mut batch = filling(NodeKind::Surface);
        batch.extend([listen(1, EventKind::Resized), listen(1, EventKind::Pointer)]);
        harness.commit(batch);
        let events = harness.events();
        let [(1, Event::Resized(full))] = events[..] else {
            panic!("{events:?}");
        };

        harness
            .view
            .update(harness.cx, |view, cx| view.set_zoom(2.0, cx));
        let half = Size {
            width: full.width / 2.0,
            height: full.height / 2.0,
        };
        assert_eq!(harness.events(), [(1, Event::Resized(half))]);

        let (at, left) = (point(px(200.0), px(100.0)), MouseButton::Left);
        harness
            .cx
            .simulate_mouse_down(at, left, Modifiers::default());
        harness.cx.simulate_mouse_up(at, left, Modifiers::default());
        let there = Point { x: 100.0, y: 50.0 };
        assert_eq!(
            harness.events(),
            [(1, Event::PointerDown(there)), (1, Event::PointerUp(there))]
        );

        // Out of range or not a number: clamped or ignored.
        harness.view.update(harness.cx, |view, cx| {
            view.set_zoom(f32::NAN, cx);
            assert_eq!(view.zoom, 2.0);
            view.set_zoom(1000.0, cx);
            assert_eq!(view.zoom, 5.0);
            view.set_zoom(0.0, cx);
            assert_eq!(view.zoom, 0.25);
        });
        harness.cx.run_until_parked();
    }

    #[gpui::test]
    fn a_page_taller_than_the_window_scrolls_though_nothing_in_it_says_so(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        // An app that fills the page with a plain column, as most do, and
        // puts more in it than fits.
        let mut batch = filling(NodeKind::Box);
        batch.push(Mutation::SetStyle {
            id: 1,
            style: vec![
                StyleProp::Direction(Direction::Column),
                StyleProp::Width(Length::Fraction(1.0)),
                StyleProp::MinHeight(Length::Fraction(1.0)),
            ],
        });
        batch.extend((2..302).flat_map(|id| {
            [
                Mutation::CreateNode {
                    id,
                    kind: NodeKind::Text,
                },
                Mutation::SetText {
                    id,
                    text: format!("Line {id} of the page"),
                },
                Mutation::AppendChild {
                    parent: 1,
                    child: id,
                },
            ]
        }));
        harness.commit(batch);
        let status = harness
            .view
            .update(harness.cx, |view, cx| view.find("line 301", cx));
        harness.cx.run_until_parked();
        assert_eq!(status.total, 1);
        let scrolled = harness
            .view
            .read_with(harness.cx, |view, _| view.scroll[&ROOT].offset().y);
        assert!(scrolled < px(-1000.0), "{scrolled:?}");
    }

    #[gpui::test]
    fn the_wheel_scrolls_a_page_that_asks_to_be_at_least_as_tall_as_the_window(
        cx: &mut TestAppContext,
    ) {
        let mut harness = Harness::new(cx);
        // As a document arrives: a scroller that fills the page, in it a
        // column at least as tall as the page, and in that the text.
        let mut batch = filling(NodeKind::Scroll);
        batch.extend([
            Mutation::SetStyle {
                id: 1,
                style: vec![
                    StyleProp::Direction(Direction::Column),
                    StyleProp::Width(Length::Fraction(1.0)),
                    StyleProp::Height(Length::Fraction(1.0)),
                ],
            },
            Mutation::CreateNode {
                id: 2,
                kind: NodeKind::Box,
            },
            Mutation::SetStyle {
                id: 2,
                style: vec![
                    StyleProp::Direction(Direction::Column),
                    StyleProp::MinHeight(Length::Fraction(1.0)),
                ],
            },
            Mutation::AppendChild {
                parent: 1,
                child: 2,
            },
        ]);
        batch.extend((3..303).flat_map(|id| {
            [
                Mutation::CreateNode {
                    id,
                    kind: NodeKind::Text,
                },
                Mutation::SetText {
                    id,
                    text: format!("Line {id} of the page"),
                },
                Mutation::AppendChild {
                    parent: 2,
                    child: id,
                },
            ]
        }));
        harness.commit(batch);
        harness.cx.simulate_event(gpui::ScrollEvent {
            position: point(px(200.0), px(100.0)),
            delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(-400.0))),
            ..Default::default()
        });
        harness.cx.run_until_parked();
        let scrolled = harness
            .view
            .read_with(harness.cx, |view, _| view.scroll[&1].offset().y);
        assert_eq!(scrolled, px(-400.0));
    }

    #[gpui::test]
    fn finding_text_counts_matches_and_scrolls_to_the_current_one(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        let mut batch = filling(NodeKind::Scroll);
        batch.push(Mutation::SetStyle {
            id: 1,
            style: vec![
                StyleProp::Direction(Direction::Column),
                StyleProp::Width(Length::Fraction(1.0)),
                StyleProp::Height(Length::Fraction(1.0)),
            ],
        });
        batch.extend((2..302).flat_map(|id| {
            [
                Mutation::CreateNode {
                    id,
                    kind: NodeKind::Text,
                },
                Mutation::SetText {
                    id,
                    text: format!("Line {id} of the page"),
                },
                Mutation::AppendChild {
                    parent: 1,
                    child: id,
                },
            ]
        }));
        harness.commit(batch);
        let scrolled = |harness: &mut Harness| {
            harness
                .view
                .read_with(harness.cx, |view, _| view.scroll[&1].offset().y)
        };
        assert_eq!(scrolled(&mut harness), px(0.0));

        let find = |harness: &mut Harness, query: &str| {
            let status = harness
                .view
                .update(harness.cx, |view, cx| view.find(query, cx));
            harness.cx.run_until_parked();
            status
        };
        // Near the top: found without moving the page.
        assert_eq!(
            find(&mut harness, "LINE 3 "),
            FindStatus {
                current: 1,
                total: 1
            }
        );
        assert_eq!(scrolled(&mut harness), px(0.0));

        // The first of these is in view too.
        assert_eq!(
            find(&mut harness, "line 29"),
            FindStatus {
                current: 1,
                total: 11
            }
        );
        assert_eq!(scrolled(&mut harness), px(0.0));
        // Stepping back from the first goes round to the last, which is far
        // down: the page scrolls to it.
        let status = harness
            .view
            .update(harness.cx, |view, cx| view.find_step(false, cx));
        harness.cx.run_until_parked();
        assert_eq!(
            status,
            FindStatus {
                current: 11,
                total: 11
            }
        );
        let last = scrolled(&mut harness);
        assert!(last < px(-1000.0), "{last:?}");

        // The page changes under the search: it is searched again.
        harness.commit(vec![Mutation::Remove { id: 299 }]);
        let status = harness
            .view
            .read_with(harness.cx, |view, _| view.find_status());
        assert_eq!(
            status,
            FindStatus {
                current: 10,
                total: 10
            }
        );

        assert_eq!(find(&mut harness, "no such text"), FindStatus::default());
        assert_eq!(find(&mut harness, ""), FindStatus::default());
    }

    #[gpui::test]
    fn the_developer_tools_pick_nodes_and_log_without_telling_the_app(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        let mut batch = filling(NodeKind::Box);
        batch.push(listen(1, EventKind::Click));
        harness.commit(batch);
        let app = harness.view.clone();
        // The tools draw alongside the page without disturbing it.
        let tools = harness.cx.update(|_, cx| {
            cx.new(|cx| DevTools::new(Some(app), crate::network::NetworkLog::default(), cx))
        });
        let journal = |harness: &mut Harness| -> Vec<(String, u32)> {
            harness.view.read_with(harness.cx, |view, _| {
                let entries = view.journal.iter();
                entries
                    .map(|entry| (entry.text.clone(), entry.times))
                    .collect()
            })
        };
        assert_eq!(
            journal(&mut harness),
            [(
                "← commit: 1 create, 1 style, 1 append, 1 listen".to_owned(),
                1
            )]
        );

        // Picking: the click selects the node and the app hears nothing.
        harness
            .view
            .update(harness.cx, |view, cx| view.set_picking(true, cx));
        harness.click_middle();
        assert_eq!(harness.events(), []);
        let (inspected, picking, bounds) = harness.view.read_with(harness.cx, |view, _| {
            (view.inspected, view.picking, view.inspected_bounds)
        });
        assert_eq!((inspected, picking), (Some(1), false));
        // Where it was drawn is known once it has been.
        assert!(bounds.is_some_and(|bounds| bounds.size.width > px(100.0)));

        // After that, clicks go to the app again, and are logged.
        harness.click_middle();
        harness.click_middle();
        assert_eq!(harness.events(), [(1, Event::Click), (1, Event::Click)]);
        assert_eq!(journal(&mut harness)[1], ("→ node 1: click".to_owned(), 2));

        // The selected node goes away: so does the selection.
        harness.commit(vec![Mutation::Remove { id: 1 }]);
        assert_eq!(
            harness.view.read_with(harness.cx, |view, _| view.inspected),
            None
        );

        // Why an app stopped is the last thing in the log.
        harness.commit(vec![Mutation::Remove { id: 9 }]);
        let last = journal(&mut harness).pop().unwrap().0;
        assert_eq!(
            last,
            "✕ stopped: The app was stopped: node 9 does not exist."
        );
        drop(tools);
    }

    #[gpui::test]
    fn the_tools_change_the_page_s_copy_until_the_app_sets_the_same_again(cx: &mut TestAppContext) {
        use tree_pane::{Change, State};
        let mut harness = Harness::new(cx);
        let mut batch = filling(NodeKind::Surface);
        batch.push(listen(1, EventKind::Resized));
        batch.extend([
            Mutation::CreateNode {
                id: 2,
                kind: NodeKind::Text,
            },
            Mutation::SetText {
                id: 2,
                text: "0".into(),
            },
            Mutation::AppendChild {
                parent: ROOT,
                child: 2,
            },
        ]);
        harness.commit(batch);
        let app = harness.view.clone();
        let tools = harness.cx.update(|_, cx| {
            cx.new(|cx| DevTools::new(Some(app), crate::network::NetworkLog::default(), cx))
        });
        let line: NodeId = 2;
        let text = |harness: &mut Harness| {
            harness.view.read_with(harness.cx, |view, _| {
                view.tree.node(line).unwrap().text.clone()
            })
        };
        let full = match harness.events()[..] {
            [(1, Event::Resized(full))] => full,
            ref other => panic!("{other:?}"),
        };

        // Text and style change in the browser's copy, and the app hears
        // nothing of either.
        harness.view.update(harness.cx, |view, cx| {
            view.inspect(Some(line), cx);
            view.change_from_tools(line, Change::Text("41".into()), cx)
                .unwrap();
            view.change_from_tools(line, Change::Style(StyleProp::Gap(4.0)), cx)
                .unwrap();
            view.force(Some((line, State::Hovered)), cx);
        });
        assert_eq!(text(&mut harness), "41");
        assert_eq!(harness.events(), []);

        // The app sets the text again: its text shows, and that is said.
        harness.commit(vec![Mutation::SetText {
            id: line,
            text: "1".into(),
        }]);
        assert_eq!(text(&mut harness), "1");
        harness.view.read_with(harness.cx, |view, _| {
            let said = view.journal.iter().any(|entry| {
                entry.text.contains("set it again") && entry.text.contains("gone: text")
            });
            assert!(said);
            // The style it did not set again is as it was put.
            assert_eq!(view.edits.changed(line).as_deref(), Some("gap"));
            assert!(view.edits.overruled(line).is_some());
        });

        // The page given a size of its own: the app sees a window of it.
        tools.update(harness.cx, |tools, cx| tools.set_page_size("200x150", cx));
        let small = match harness.events()[..] {
            [(1, Event::Resized(small))] => small,
            ref other => panic!("{other:?}"),
        };
        assert!(small.width <= 200.0 && small.height <= 150.0, "{small:?}");
        assert!(small.width < full.width);

        // Only some of what a surface draws is drawn, and no one is told.
        harness.view.update(harness.cx, |view, cx| {
            view.inspect(Some(1), cx);
            view.draw_to(Some((1, 0)), cx);
        });
        assert_eq!(harness.events(), []);
        // Selecting another node ends what was being shown of the first.
        harness.view.update(harness.cx, |view, cx| {
            view.inspect(Some(line), cx);
            assert_eq!((view.forced, view.drawn_to), (None, None));
        });

        // The tools closed: the page has the window's room again.
        tools.update(harness.cx, |tools, cx| tools.close(cx));
        assert_eq!(harness.events(), [(1, Event::Resized(full))]);
    }

    #[gpui::test]
    fn hostile_style_values_do_not_break_drawing(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        let mut batch = filling(NodeKind::Box);
        batch.push(Mutation::SetStyle {
            id: 1,
            style: vec![
                StyleProp::Width(Length::Px(f32::NAN)),
                StyleProp::Height(Length::Px(f32::INFINITY)),
                StyleProp::Gap(-5.0),
                StyleProp::Grow(f32::NAN),
                StyleProp::Opacity(f32::NEG_INFINITY),
                StyleProp::TextSize(0.0),
                StyleProp::TextWeight(0),
                StyleProp::CornerRadius(f32::MAX),
            ],
        });
        // Deeper than is drawn.
        batch.extend((2..400).flat_map(|id| {
            [
                Mutation::CreateNode {
                    id,
                    kind: NodeKind::Box,
                },
                Mutation::AppendChild {
                    parent: if id < 200 { id - 1 } else { 1 },
                    child: id,
                },
            ]
        }));
        harness.commit(batch);
        assert_eq!(harness.stopped(), None);
        harness.click_middle();
    }

    /// A page of one line of text that listens for clicks.
    fn a_line(text: &str) -> Vec<Mutation> {
        let mut batch = filling(NodeKind::Text);
        batch.push(Mutation::SetText {
            id: 1,
            text: text.into(),
        });
        batch.push(Mutation::Listen {
            id: 1,
            kind: EventKind::Click,
        });
        batch
    }

    fn rewrite(text: &str) -> Vec<Mutation> {
        vec![Mutation::SetText {
            id: 1,
            text: text.into(),
        }]
    }

    #[gpui::test]
    fn an_earlier_page_is_shown_without_the_app_hearing_of_it(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.commit(a_line("one"));
        let heard = AppUpdate::Heard("a click on node 1".into());
        harness.updates.unbounded_send(heard).unwrap();
        harness.commit(rewrite("two"));
        harness.commit(rewrite("three"));

        // Back to the first commit: the page is as it was.
        let view = harness.view.clone();
        view.update(harness.cx, |view, cx| view.show_commit(Some(1), cx));
        assert_eq!(harness.text_of(1), "one");
        // What is done to it goes nowhere.
        harness.click_middle();
        assert_eq!(harness.events(), []);
        // The app runs on meanwhile, out of sight.
        harness.commit(rewrite("four"));
        assert_eq!(harness.text_of(1), "one");
        view.update(harness.cx, |view, cx| view.show_commit(Some(2), cx));
        assert_eq!(harness.text_of(1), "two");
        // Back to now: everything it has done since is there, and it
        // hears again.
        view.update(harness.cx, |view, cx| view.show_commit(None, cx));
        assert_eq!(harness.text_of(1), "four");
        harness.click_middle();
        assert_eq!(harness.events(), [(1, Event::Click)]);
        // The newest commit is now, not the past.
        view.update(harness.cx, |view, cx| view.show_commit(Some(4), cx));
        assert_eq!(
            view.read_with(harness.cx, |view, _| view.shown_commit()),
            None
        );

        // Each commit is traced to what the app had just been told.
        let traced = view.read_with(harness.cx, |view, _| view.history.changes_to(1));
        let causes: Vec<(u64, &str)> = traced
            .iter()
            .map(|change| (change.number, change.cause.as_str()))
            .collect();
        assert_eq!(
            causes,
            [
                (4, "a click on node 1"),
                (3, "a click on node 1"),
                (2, "a click on node 1"),
                (1, "the start"),
            ]
        );
    }

    #[gpui::test]
    fn a_stopped_app_s_earlier_pages_can_still_be_looked_at(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.commit(a_line("one"));
        harness.commit(rewrite("two"));
        let stopped = AppUpdate::Stopped("It crashed.".into());
        harness.updates.unbounded_send(stopped).unwrap();
        harness.cx.run_until_parked();
        assert!(harness.stopped().is_some());
        let view = harness.view.clone();
        // Even the last one, which is no longer what is shown.
        view.update(harness.cx, |view, cx| view.show_commit(Some(2), cx));
        assert_eq!(harness.text_of(1), "two");
        view.update(harness.cx, |view, cx| view.show_commit(None, cx));
        assert!(view.read_with(harness.cx, |view, _| view.tree.node(1).is_none()));
    }

    #[gpui::test]
    fn starting_again_asks_the_app_for_its_session_and_passes_it_on(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        let asked = Rc::new(RefCell::new(0));
        let wanted = Rc::new(RefCell::new(Vec::new()));
        let view = harness.view.clone();
        let _subscription = harness.cx.update(|_, cx| {
            let record = wanted.clone();
            cx.subscribe(&view, move |_, replay: &ReplayWanted, _| {
                record.borrow_mut().push(replay.0.clone());
            })
        });
        harness.commit(a_line("one"));
        // A document runs nothing, so there is nothing to start again.
        view.update(harness.cx, |view, cx| view.start_again(cx));
        assert!(view.read_with(harness.cx, |view, _| view.session_for.is_empty()));

        view.update(harness.cx, |view, cx| {
            let count = asked.clone();
            view.set_session_asker(Box::new(move || *count.borrow_mut() += 1));
            view.set_debugger(false, Box::new(|_| {}));
            view.start_again(cx);
        });
        assert_eq!(*asked.borrow(), 1);
        assert!(wanted.borrow().is_empty());
        // When the app answers, the session goes to whoever starts apps.
        let session = platform_host::replay::Session {
            url: "http://localhost/app.wasm".into(),
            steps: Vec::new(),
        };
        let answer = AppUpdate::Session(Some(Box::new(session.clone())));
        harness.updates.unbounded_send(answer).unwrap();
        harness.cx.run_until_parked();
        assert_eq!(wanted.take(), [session]);

        // An app told more than is kept has no session to start from.
        view.update(harness.cx, |view, cx| view.start_again(cx));
        harness
            .updates
            .unbounded_send(AppUpdate::Session(None))
            .unwrap();
        harness.cx.run_until_parked();
        assert!(wanted.borrow().is_empty());
        let said = view.read_with(harness.cx, |view, _| view.session_said.clone());
        assert!(said.unwrap().contains("more than is kept"));
    }

    #[gpui::test]
    fn the_tools_can_send_a_node_what_the_page_would(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.commit(a_line("one"));
        let view = harness.view.clone();
        view.update(harness.cx, |view, cx| {
            view.send_from_tools(1, Event::Click, cx)
        });
        assert_eq!(harness.events(), [(1, Event::Click)]);
    }
}
