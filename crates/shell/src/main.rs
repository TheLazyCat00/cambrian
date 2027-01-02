//! The browser shell: window, tab strip, toolbar and the page view.

// A program for the console opens one on Windows when it is started from the
// Start menu. A build for development keeps it, for the logs.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(not(windows))]
mod app_icon;
mod app_process;
mod broker;
mod debug_port;
mod engine;
mod fetch;
mod history;
mod icons;
mod lldb_port;
mod new_tab;
#[cfg(target_os = "macos")]
mod page_layer;
mod page_ui;
mod prefs;
mod session;
mod sheet;
mod tab;
mod unpack;
mod visited;

use std::cell::RefCell;
use std::io;
use std::rc::Rc;
use std::sync::Arc;

use design::{Button, Field, Fit, Icon, IconButton, MenuRow, Notice, Trust, TrustMark, Weight};
use engine_ipc::{Permission, ToEngine};
use futures::StreamExt as _;
use futures::channel::mpsc::UnboundedReceiver;
use gpui::AnimationExt as _;
use gpui::{
    AnyElement, App, Bounds, Context, FocusHandle, KeyBinding, KeyDownEvent, KeyUpEvent, Keystroke,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, Pixels, Point,
    ScrollEvent, Window, WindowBounds, WindowOptions, actions, canvas, div, img, prelude::*, px,
    rgb, size,
};
use gpui_platform::application;

use crate::app_process::Source;
use crate::engine::{Engine, EngineEvent};
use crate::fetch::Content;
use crate::tab::{Tab, TabId, TabRequest};
use platform_host::ipc::Program;
use platform_render::network::NetworkLog;
use platform_render::text_edit::{self, TextEdit};
use platform_render::{
    AppView, ConnectionLost, DebugWanted, DevTools, FindStatus, LinkFollowed, LinkHovered,
    LinkOpenedAside, MenuAsked, PageColourChanged, ReplayWanted,
};

const HOME_URL: &str = "https://www.wikipedia.org/";
const NEW_TAB_URL: &str = "about:blank";
/// A page can ask for new tabs; this bounds how many it can pile up.
const MAX_TABS: usize = 100;

actions!(
    browser,
    [
        FocusAddressBar,
        FocusNext,
        FocusPrevious,
        Reload,
        GoBack,
        GoForward,
        NewTab,
        CloseTab,
        NextTab,
        PreviousTab,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        Find,
        FindNext,
        FindPrevious,
        StopLoading,
        ReopenTab,
        NewWindow,
        ShowHistory,
        ShowBookmarks,
        ShowSettings,
        ToggleBookmark,
        SelectTab1,
        SelectTab2,
        SelectTab3,
        SelectTab4,
        SelectTab5,
        SelectTab6,
        SelectTab7,
        SelectTab8,
        LastTab,
        ToggleDevTools,
        Quit
    ]
);

/// Starts an engine process for a tab and returns it with its event stream.
type EngineSpawner = Box<dyn Fn() -> io::Result<(Engine, UnboundedReceiver<EngineEvent>)>>;

/// Finds out whether a URL is a page or an app. Runs off the main thread.
type Fetcher = Arc<dyn Fn(&str, &NetworkLog) -> Content + Send + Sync>;

/// Starts an app from its component's bytes, or shows a document from its
/// bytes as they arrive, given the URL they came from.
type AppStarter =
    Box<dyn Fn(Source, String, Program, NetworkLog, &mut Context<AppView>) -> AppView>;

#[derive(Clone, Copy, PartialEq)]
enum Travel {
    Back,
    Forward,
    Reload,
}

/// The longest wait before asking again for a page whose server went.
const RECONNECT_AT_MOST: std::time::Duration = std::time::Duration::from_secs(30);

/// Runs each app in the app process for its origin.
fn start_apps_in_processes(
    break_everywhere: Vec<String>,
    profile: Option<Option<std::time::Duration>>,
    faults: Vec<String>,
) -> AppStarter {
    let processes = Rc::new(RefCell::new(app_process::AppProcesses::new(
        broker::default_storage_directory(),
    )));
    processes.borrow_mut().break_everywhere = break_everywhere;
    processes.borrow_mut().profile_from_start = profile;
    processes.borrow_mut().fault_everywhere = faults;
    Box::new(move |source, url, program, network, cx| {
        match processes.borrow_mut().start(source, &url, program, network) {
            Ok((app, updates)) => {
                let app = Rc::new(app);
                let events = app.clone();
                let mut view = AppView::new(
                    updates,
                    Box::new(move |node, event| events.send_event(node, event)),
                    cx,
                );
                view.set_origin_tools(app.origin_tools());
                // Only an app has anything to debug: a document runs nothing.
                match program {
                    Program::Document(_) => {}
                    Program::App | Program::AppDebugged => {
                        let asked = app.clone();
                        view.set_session_asker(Box::new(move || asked.ask_session()));
                        let profiled = app.clone();
                        view.set_profiler(Box::new(move |on| profiled.profile(on)));
                        let processes = processes.clone();
                        view.set_debugger(
                            program == Program::AppDebugged,
                            Box::new(move |command| {
                                processes.borrow_mut().note_debug(&url, &command);
                                app.send_debug(command);
                            }),
                        );
                    }
                }
                view
            }
            Err(error) => {
                let (sender, updates) = futures::channel::mpsc::unbounded();
                let reason = format!("Could not start the app's process: {error}");
                let _ = sender.unbounded_send(platform_host::AppUpdate::Stopped(reason));
                AppView::new(updates, Box::new(|_, _| {}), cx)
            }
        }
    })
}

/// How long a page stays on screen after the tab has gone on to another
/// page of its site that has not drawn yet.
const HOLD_AT_MOST: std::time::Duration = std::time::Duration::from_millis(500);

/// The sizes zooming steps through, as multiples of the usual size.
const ZOOM_STEPS: [f32; 12] = [
    0.5, 0.67, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0,
];

/// The next size up or down from `zoom`.
fn zoom_step(zoom: f32, larger: bool) -> f32 {
    let next = if larger {
        ZOOM_STEPS.iter().find(|&&step| step > zoom + 0.001)
    } else {
        ZOOM_STEPS.iter().rev().find(|&&step| step < zoom - 0.001)
    };
    next.copied().unwrap_or(zoom)
}

/// The find bar: what is being searched for in the active tab.
#[derive(Default)]
struct FindBar {
    query: String,
    status: FindStatus,
}

/// The address bar's text while the user is editing it.
struct AddressDraft {
    edit: TextEdit,
    /// Where the text was drawn, to turn a press in it into a place in it.
    drawn: text_edit::Drawn,
    /// Whether a press in the text is being dragged to select.
    selecting: bool,
    /// Whether the text has been changed since the bar was focused. Until
    /// then it is the page's own address and nothing is suggested for it.
    typed: bool,
    /// Which of the places suggested the arrow keys have chosen.
    chosen: Option<usize>,
}

/// How many places the address bar suggests at once.
const MAX_SUGGESTIONS: usize = 6;

struct Browser {
    /// Never empty while the window is open.
    tabs: Vec<Tab>,
    active: usize,
    next_tab_id: TabId,
    spawn_engine: EngineSpawner,
    fetch: Fetcher,
    start_app: AppStarter,
    /// Where the page is shown, in window coordinates.
    page_bounds: Bounds<Pixels>,
    /// `Some` while the address bar is being edited.
    address_draft: Option<AddressDraft>,
    /// Where the user has been. The browser's windows share it.
    visited: Rc<RefCell<visited::Visited>>,
    /// The pictures of the sites that have been visited, shared likewise.
    icons: Rc<RefCell<icons::Icons>>,
    address_focus: FocusHandle,
    page_focus: FocusHandle,
    /// The find bar, while it is open.
    find: Option<FindBar>,
    find_focus: FocusHandle,
    /// Whether the developer tools are showing.
    devtools_open: bool,
    /// Whether the menu under the menu button is showing.
    menu_open: bool,
    /// When the menu was last closed by a press outside it, so that the
    /// same press landing on its button does not open it again.
    menu_closed: Option<std::time::Instant>,
    /// Whether the system is set to dark, and whether this window is the
    /// one being used: both change how the bar is drawn.
    dark: bool,
    in_use: bool,
    /// Whether the pointer is over the address, which then shows the
    /// whole address and its buttons.
    address_hovered: bool,
    /// Whether the window has been made see-through for a glass bar.
    glass: bool,
    /// The menu for a tab, opened by a secondary press on it: which tab,
    /// and where the press was.
    tab_menu: Option<(TabId, Point<Pixels>)>,
    /// The bar on its way from one page's colour to another's: from, to,
    /// and when it set off.
    fade: Option<(design::theme::Rgb, design::theme::Rgb, std::time::Instant)>,
    /// The page colour the bar last settled on.
    bar_page: Option<design::theme::Rgb>,
    /// Whether what is known about the page's site is showing, under the
    /// mark at the start of the address, and when it was last closed.
    site_info_open: bool,
    site_info_closed: Option<std::time::Instant>,
    /// Where the developer tools sit.
    dock: Dock,
    /// How tall the tools are above or below the page, and how wide beside it.
    tools_height: Pixels,
    tools_width: Pixels,
    /// The tools' own window, while they are in one.
    tools_window: Option<gpui::WindowHandle<ToolsWindow>>,
    /// The tools for the app the active tab shows, while they are open.
    devtools: Option<gpui::Entity<DevTools>>,
    /// The menu of what the user pressed on in the page, while it shows.
    page_menu: Option<tab::PageMenu>,
    /// Files saved in this run, the newest last, and whether the bar that
    /// lists them is showing.
    downloads: Vec<tab::Download>,
    downloads_shown: bool,
    /// What the user has chosen and kept. The browser's windows share it.
    prefs: Rc<RefCell<prefs::Prefs>>,
    /// The history, the bookmarks or the settings, while one is showing
    /// in place of the page, with the field at its top.
    sheet: Option<sheet::Sheet>,
    sheet_edit: TextEdit,
    sheet_drawn: text_edit::Drawn,
    sheet_focus: FocusHandle,
    /// Where the tabs closed lately were, the latest last.
    closed_tabs: Vec<String>,
    /// Where the open tabs are written down, to be opened again next time,
    /// and what was last written there.
    session_file: Option<std::path::PathBuf>,
    session_saved: String,
    /// When each tab last lost touch with its page's server, and how many
    /// times running, to space out asking again.
    lost: std::collections::HashMap<TabId, (std::time::Instant, u32)>,
    /// The sessions tabs' apps are about to be started again from.
    replays: std::collections::HashMap<TabId, platform_host::replay::Session>,
    /// An earlier commit the first app or document is to be shown at.
    at_commit: Option<u64>,
    /// The tabs whose apps are started to be debugged.
    debugged: std::collections::HashSet<TabId>,
    /// Whether every app is, as `--debug` asks.
    debug_apps: bool,
    /// The debugging port, if it was asked for.
    debug_port: Option<debug_port::DebugPort>,
    /// Whether a port is open for LLDB, or LLDB is connected to it.
    lldb_busy: Arc<std::sync::atomic::AtomicBool>,
    /// Whether Chromium's tools are to be opened on the first web page
    /// that finishes loading, as `--web-tools` asks.
    web_tools_wanted: bool,
}

impl Browser {
    fn new(
        spawn_engine: EngineSpawner,
        fetch: Fetcher,
        start_app: AppStarter,
        start_url: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe_window_activation(window, |_, _, cx| cx.notify())
            .detach();
        cx.observe_window_appearance(window, |_, _, cx| cx.notify())
            .detach();
        let mut browser = Self {
            tabs: Vec::new(),
            active: 0,
            next_tab_id: 0,
            spawn_engine,
            fetch,
            start_app,
            page_bounds: Bounds::default(),
            address_draft: None,
            visited: Rc::default(),
            icons: Rc::default(),
            address_focus: cx.focus_handle(),
            page_focus: cx.focus_handle(),
            find: None,
            find_focus: cx.focus_handle(),
            devtools_open: false,
            menu_open: false,
            menu_closed: None,
            dark: true,
            in_use: true,
            address_hovered: false,
            glass: false,
            tab_menu: None,
            fade: None,
            bar_page: None,
            site_info_open: false,
            site_info_closed: None,
            page_menu: None,
            downloads: Vec::new(),
            downloads_shown: false,
            prefs: Rc::default(),
            sheet: None,
            sheet_edit: TextEdit::new(""),
            sheet_drawn: text_edit::Drawn::default(),
            sheet_focus: cx.focus_handle(),
            closed_tabs: Vec::new(),
            session_file: None,
            session_saved: String::new(),
            lost: Default::default(),
            replays: Default::default(),
            at_commit: None,
            debugged: Default::default(),
            debug_apps: false,
            debug_port: None,
            web_tools_wanted: false,
            lldb_busy: Default::default(),
            dock: Dock::Bottom,
            tools_height: px(300.0),
            tools_width: px(460.0),
            tools_window: None,
            devtools: None,
        };
        browser.open_tab(start_url, window, cx);
        window.focus(&browser.page_focus, cx);
        browser
    }

    fn active_tab(&self) -> &Tab {
        &self.tabs[self.active]
    }

    fn active_tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }

    fn tab_index(&self, id: TabId) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id == id)
    }

    /// Sends a command to the active tab's engine.
    fn send(&mut self, command: ToEngine) {
        self.active_tab_mut().send(command);
    }

    /// Opens a tab after the active one, with its own engine process, and
    /// makes it the active tab.
    fn open_tab(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() >= MAX_TABS {
            return;
        }
        let id = self.next_tab_id;
        self.next_tab_id += 1;

        let (engine, events) = match (self.spawn_engine)() {
            Ok((engine, events)) => (Ok(engine), Some(events)),
            Err(error) => (Err(error), None),
        };
        if let Some(mut events) = events {
            cx.spawn_in(window, async move |this, cx| {
                while let Some(event) = events.next().await {
                    let updated = this.update_in(cx, |this, window, cx| {
                        this.handle_engine_event(id, event, window, cx)
                    });
                    if updated.is_err() {
                        return;
                    }
                }
                // The stream ends when the engine process goes away.
                let _ = this.update(cx, |this, cx| {
                    if let Some(index) = this.tab_index(id) {
                        this.tabs[index].engine_exited();
                        cx.notify();
                    }
                });
            })
            .detach();
        }

        let index = if self.tabs.is_empty() {
            0
        } else {
            self.active + 1
        };
        self.tabs.insert(index, Tab::new(id, engine));
        self.activate_tab(index, window, cx);
        self.navigate(index, url, false, window, cx);
    }

    /// A link in an app or document was pressed with the command key held:
    /// it opens in a tab behind.
    fn open_link_aside(
        &mut self,
        view: &gpui::Entity<AppView>,
        link: &LinkOpenedAside,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tabs.iter().position(|tab| tab.app() == Some(view)) else {
            return;
        };
        if let Some(url) = broker::resolve_link(self.tabs[index].display_url(), &link.0) {
            self.open_tab_behind(url, window, cx);
        }
    }

    /// The user asked for the menu of something in an app or document.
    fn show_app_menu(
        &mut self,
        view: &gpui::Entity<AppView>,
        asked: &MenuAsked,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab = self.active_tab();
        if tab.app() != Some(view) {
            return;
        }
        let link = asked
            .link
            .as_deref()
            .and_then(|link| broker::resolve_link(tab.display_url(), link));
        let at = asked.at - self.page_bounds.origin;
        self.page_menu = Some(tab::PageMenu {
            x: f32::from(at.x),
            y: f32::from(at.y),
            link,
            image: None,
            selection: asked.selection.clone(),
            editable: asked.editable,
        });
        cx.notify();
    }

    /// Makes the active tab's content larger or smaller, or its usual size.
    fn zoom(&mut self, larger: Option<bool>, cx: &mut Context<Self>) {
        let tab = self.active_tab_mut();
        let zoom = larger.map_or(1.0, |larger| zoom_step(tab.zoom, larger));
        tab.zoom = zoom;
        // The engine keeps its page at this size whether or not an app is
        // covering it just now.
        tab.send(ToEngine::SetZoom { factor: zoom });
        if let Some(app) = tab.app().cloned() {
            app.update(cx, |app, cx| app.set_zoom(zoom, cx));
        }
        // The site is shown at this size from now on, in any tab.
        let site = site_of(self.active_tab().display_url()).to_owned();
        self.prefs.borrow_mut().set_zoom(&site, zoom);
        cx.notify();
    }

    fn toggle_devtools(&mut self, cx: &mut Context<Self>) {
        self.devtools_open = !self.devtools_open;
        if !self.devtools_open {
            self.close_tools_window(cx);
        } else if self.dock == Dock::Window {
            self.sync_devtools(cx);
            self.open_tools_window(cx);
        }
        cx.notify();
    }

    /// Moves the developer tools to another side of the page, or into a
    /// window of their own.
    fn set_dock(&mut self, dock: Dock, cx: &mut Context<Self>) {
        if dock == self.dock {
            return;
        }
        self.dock = dock;
        if dock == Dock::Window {
            self.sync_devtools(cx);
            self.open_tools_window(cx);
        } else {
            self.close_tools_window(cx);
        }
        cx.notify();
    }

    /// The tools' own window has closed, which closes the tools.
    fn tools_window_closed(&mut self, cx: &mut Context<Self>) {
        self.tools_window = None;
        self.devtools_open = false;
        cx.notify();
    }

    /// Opens the window the tools sit in when they are not beside the page.
    fn open_tools_window(&mut self, cx: &mut Context<Self>) {
        let (Some(tools), None) = (self.devtools.clone(), &self.tools_window) else {
            return;
        };
        let browser = cx.weak_entity();
        let bounds = Bounds::centered(None, size(px(900.0), px(560.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some("Developer tools".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let opened = cx.open_window(options, |window, cx| {
            // Closing the window closes the tools.
            let closing = browser.clone();
            window.on_window_should_close(cx, move |_, cx| {
                let _ = closing.update(cx, |this, cx| this.tools_window_closed(cx));
                true
            });
            cx.new(|_| ToolsWindow { tools, browser })
        });
        cx.spawn(async move |this, cx| {
            let opened = opened.await;
            let _ = this.update(cx, |this, cx| {
                match opened {
                    // The tools may have been moved back or closed while
                    // the window was on its way.
                    Ok(handle) if this.dock == Dock::Window && this.devtools_open => {
                        this.tools_window = Some(handle);
                    }
                    Ok(handle) => {
                        let _ = handle.update(cx, |_, window, _| window.remove_window());
                    }
                    // No window to be had: the tools stay with the page.
                    Err(_) => this.dock = Dock::Bottom,
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn close_tools_window(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.tools_window.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    /// Opens the debugging port (`--debug-port`), and says on standard
    /// error where it is and the token a program has to say to use it.
    fn open_debug_port(&mut self, port: u16, cx: &mut Context<Self>) {
        let opened = debug_port::new_token().and_then(|token| debug_port::open(port, token));
        let (port, mut lines) = match opened {
            Ok(opened) => opened,
            Err(error) => return eprintln!("browser: the debugging port was not opened: {error}"),
        };
        eprintln!(
            "browser: debugging port {}, token {}",
            port.address, port.token
        );
        self.debug_port = Some(port);
        cx.spawn(async move |this, cx| {
            while let Some(asked) = lines.next().await {
                let answer = this
                    .update(cx, |this, cx| this.answer_debug_port(&asked.line, cx))
                    .unwrap_or_else(|_| {
                        platform_render::remote::refusal("The browser is closing.")
                    });
                let _ = asked.answer.send(answer);
            }
        })
        .detach();
    }

    /// Answers a line from the debugging port: it is for the app in the
    /// tab in front.
    fn answer_debug_port(&mut self, line: &str, cx: &mut Context<Self>) -> String {
        if line.trim() == "lldb" {
            return match self.open_lldb_port(cx) {
                Ok(port) => format!(
                    "{{\"ok\":true,\"port\":{port},\"lldb\":\"process connect --plugin wasm connect://127.0.0.1:{port}\",\"said\":\"Give LLDB that command within two minutes. The port takes one connection and is then shut.\"}}"
                ),
                Err(why) => platform_render::remote::refusal(&why),
            };
        }
        match self.active_tab().app().cloned() {
            Some(view) => view.update(cx, |view, cx| view.remote(line, cx)),
            None => platform_render::remote::refusal(
                "The tab in front shows no app or document: it is a web page, or empty.",
            ),
        }
    }

    /// Opens a port for LLDB to look into the app in the tab in front,
    /// which has to be held: LLDB attaches to something that is stopped.
    fn open_lldb_port(&mut self, cx: &mut Context<Self>) -> Result<u16, String> {
        use std::sync::atomic::Ordering;
        let Some(view) = self.active_tab().app().cloned() else {
            return Err("The tab in front shows no app: it is a web page, or empty.".into());
        };
        let held = match view.read(cx).held_for_outside()? {
            Some(fault) => Some(fault),
            None => {
                return Err(
                    "The app is not held anywhere, and LLDB attaches to something that is. Hold it first: `pause`, or a breakpoint.".into(),
                );
            }
        };
        if self.lldb_busy.swap(true, Ordering::SeqCst) {
            return Err("LLDB is connected already, or a port is open waiting for it.".into());
        }
        let (to_view, mut from_lldb) = futures::channel::mpsc::unbounded();
        let (happens, happened) = std::sync::mpsc::channel();
        view.update(cx, |view, _| view.watch_from_outside(happens));
        let app = view.downgrade();
        cx.spawn(async move |_, cx| {
            while let Some(wanted) = from_lldb.next().await {
                let passed = app.update(cx, |view, cx| match wanted {
                    FromLldb::Ask(question, answer) => view.ask_from_outside(question, answer),
                    FromLldb::Tell(command) => view.tell_from_outside(command, cx),
                });
                if passed.is_err() {
                    break;
                }
            }
        })
        .detach();
        let busy = self.lldb_busy.clone();
        let bridge = LldbBridge { to_view, happened };
        lldb_port::open(bridge, held, move || busy.store(false, Ordering::SeqCst)).map_err(
            |error| {
                self.lldb_busy.store(false, Ordering::SeqCst);
                format!("No port could be opened for LLDB: {error}")
            },
        )
    }

    /// Tells the debugging port, if it is open, that the app in the tab
    /// in front has been held or let go since it was last told.
    fn tell_debug_port(&mut self, view: gpui::Entity<AppView>, cx: &mut Context<Self>) {
        if self.debug_port.is_none() || self.active_tab().app() != Some(&view) {
            return;
        }
        let event = view.update(cx, |view, _| view.remote_event());
        if let (Some(event), Some(port)) = (event, &self.debug_port) {
            port.tell(&event);
        }
    }

    /// Points the developer tools at the app the active tab shows now, and
    /// takes them off the one they were on.
    fn sync_devtools(&mut self, cx: &mut Context<Self>) {
        if !self.devtools_open {
            if let Some(tools) = self.devtools.take() {
                tools.update(cx, |tools, cx| tools.close(cx));
            }
            return;
        }
        let tab = self.active_tab();
        let (app, network) = (tab.app().cloned(), tab.network.clone());
        match &self.devtools {
            // The same tools follow the tab from page to page, so that
            // what they were showing stays in view.
            Some(tools) => tools.update(cx, |tools, cx| tools.look_at(app, network, cx)),
            None => {
                let tools = cx.new(|cx| DevTools::new(app, network, cx));
                cx.subscribe(&tools, |this, _, _: &platform_render::WebToolsWanted, _| {
                    this.send(ToEngine::ShowDevTools { at: None });
                })
                .detach();
                self.devtools = Some(tools);
            }
        }
    }

    /// The developer tools beside the page: the tools, an edge to drag to
    /// resize them, and the buttons that move them.
    fn render_devtools(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.devtools_open || self.dock == Dock::Window {
            return None;
        }
        let dock = self.dock;
        // The tools are in the system's light or dark, whatever the page.
        let tools_look = Palette::of_system(self.dark);
        let panel = div().relative().flex_none().bg(tools_look.bar);
        let panel = match dock {
            Dock::Bottom | Dock::Top => panel.w_full().h(self.tools_height),
            _ => panel.h_full().w(self.tools_width),
        };
        // The edge between the tools and the page, a little wider than it
        // looks so that it is easy to take hold of.
        let grip = div()
            .id("tools-grip")
            .absolute()
            .occlude()
            .on_drag(ResizeTools, |_, _, _, cx| cx.new(|_| gpui::Empty));
        let grip = match dock {
            Dock::Bottom => grip
                .top(px(-4.0))
                .left_0()
                .w_full()
                .h(px(8.0))
                .cursor_row_resize(),
            Dock::Top => grip
                .bottom(px(-4.0))
                .left_0()
                .w_full()
                .h(px(8.0))
                .cursor_row_resize(),
            Dock::Right => grip
                .left(px(-4.0))
                .top_0()
                .h_full()
                .w(px(8.0))
                .cursor_col_resize(),
            _ => grip
                .right(px(-4.0))
                .top_0()
                .h_full()
                .w(px(8.0))
                .cursor_col_resize(),
        };
        let line = div().absolute().bg(tools_look.line);
        let line = match dock {
            Dock::Bottom => line.top_0().left_0().w_full().h(px(1.0)),
            Dock::Top => line.bottom_0().left_0().w_full().h(px(1.0)),
            Dock::Right => line.left_0().top_0().h_full().w(px(1.0)),
            _ => line.right_0().top_0().h_full().w(px(1.0)),
        };
        let browser = cx.weak_entity();
        Some(
            panel
                .children(self.devtools.clone())
                .child(dock_buttons(dock, tools_look, browser))
                .child(line)
                .child(grip),
        )
    }

    /// The edge of the tools is being dragged: they take the room between
    /// the pointer and their side of `within`, which holds them and the page.
    fn resize_tools(
        &mut self,
        pointer: Point<Pixels>,
        within: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(size) = tools_size(self.dock, pointer, within) else {
            return;
        };
        match self.dock {
            Dock::Bottom | Dock::Top => self.tools_height = size,
            _ => self.tools_width = size,
        }
        cx.notify();
    }

    /// Opens the find bar, or returns to it.
    fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find.get_or_insert_default();
        window.focus(&self.find_focus, cx);
        cx.notify();
    }

    /// Searches the active tab for the find bar's query, or moves between
    /// the matches when `step` says which way.
    fn find(&mut self, step: Option<bool>, cx: &mut Context<Self>) {
        let app = self.active_tab().app().cloned();
        let Some(bar) = &mut self.find else {
            return;
        };
        match app {
            Some(app) => {
                bar.status = app.update(cx, |app, cx| match step {
                    Some(forward) => app.find_step(forward, cx),
                    None => app.find(&bar.query, cx),
                });
            }
            // A web page is searched by its engine, which says what it found.
            None => {
                let command = match bar.query.is_empty() {
                    true => ToEngine::StopFind,
                    false => ToEngine::Find {
                        query: bar.query.clone(),
                        forward: step.unwrap_or(true),
                        next: step.is_some(),
                    },
                };
                let tab = self.active_tab_mut();
                tab.found = (0, 0);
                tab.send(command);
            }
        }
        cx.notify();
    }

    /// Closes the find bar and clears its marks from the page.
    fn end_find(&mut self, cx: &mut Context<Self>) {
        if self.find.take().is_some() {
            match self.active_tab().app().cloned() {
                Some(app) => {
                    app.update(cx, |app, cx| app.find("", cx));
                }
                None => self.send(ToEngine::StopFind),
            }
            cx.notify();
        }
    }

    fn on_find_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let command = keystroke.modifiers.secondary(cx);
        let Some(bar) = &mut self.find else {
            return;
        };
        match keystroke.key.as_str() {
            "enter" => self.find(Some(!keystroke.modifiers.shift), cx),
            "escape" => {
                self.end_find(cx);
                window.focus(&self.page_focus, cx);
            }
            "backspace" => {
                if command {
                    bar.query.clear();
                } else {
                    bar.query.pop();
                }
                self.find(None, cx);
            }
            _ => match &keystroke.key_char {
                Some(text) if !command && !keystroke.modifiers.control => {
                    let typed = text.chars().filter(|character| !character.is_control());
                    bar.query
                        .extend(typed.take(256usize.saturating_sub(bar.query.chars().count())));
                    self.find(None, cx);
                }
                // A shortcut: not the find bar's to handle.
                _ => return,
            },
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn render_find_bar(&self, window: &Window, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let bar = self.find.as_ref()?;
        let tab = self.active_tab();
        let (current, total) = match tab.app() {
            Some(_) => (bar.status.current, bar.status.total),
            None => (tab.found.1 as usize, tab.found.0 as usize),
        };
        let status = if bar.query.is_empty() {
            String::new()
        } else if total == 0 {
            "No matches".to_owned()
        } else {
            format!("{current} of {total}")
        };
        let focused = self.find_focus.is_focused(window);
        let look = self.palette(cx);
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(design::space::PANEL)
                .px(design::space::PANEL)
                .py(design::space::TIGHT)
                .bg(look.bar)
                .border_b_1()
                .border_color(look.line)
                .text_size(design::text::BODY)
                .text_color(look.text)
                .child(design::Glyph::new(Icon::Search, look.dim))
                .child(
                    div()
                        .id("find")
                        .track_focus(&self.find_focus)
                        .on_key_down(cx.listener(Self::on_find_key))
                        .on_click(cx.listener(|this, _, window, cx| {
                            window.focus(&this.find_focus, cx);
                        }))
                        .w(px(256.0))
                        .h(design::size::STEP)
                        .px(design::space::BASE)
                        .flex()
                        .items_center()
                        .rounded(design::radius::CONTROL)
                        .bg(look.pill)
                        .border_1()
                        .border_color(if focused { look.accent } else { look.edge })
                        .overflow_hidden()
                        .child(gpui::SharedString::from(bar.query.clone()))
                        .when(focused, |field| {
                            field.child(div().w(px(1.0)).h(design::size::ICON).bg(look.text))
                        }),
                )
                .child(
                    div()
                        .text_color(look.dim)
                        .font_features(design::text::numerals())
                        .child(status),
                ),
        )
    }

    /// A link was clicked in an app or document: takes its tab there, if the
    /// link leads somewhere a tab may go.
    fn follow_link(
        &mut self,
        view: &gpui::Entity<AppView>,
        link: &LinkFollowed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tabs.iter().position(|tab| tab.app() == Some(view)) else {
            return;
        };
        if let Some(url) = broker::resolve_link(self.tabs[index].display_url(), &link.0) {
            self.navigate(index, url, false, window, cx);
        }
    }

    /// A page that goes on arriving lost touch with its server: asks for it
    /// again, in its place.
    fn connection_lost(
        &mut self,
        view: &gpui::Entity<AppView>,
        _: &ConnectionLost,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self.tabs.iter().position(|tab| tab.app() == Some(view)) {
            self.reconnect_later(self.tabs[index].id, view.clone(), window, cx);
        }
    }

    /// The developer tools asked for a tab's app to be fetched and started
    /// again, and told what it was told, so that it comes back to where
    /// it is: with new code, if its code has changed.
    fn replay_wanted(
        &mut self,
        view: &gpui::Entity<AppView>,
        wanted: &ReplayWanted,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tabs.iter().position(|tab| tab.app() == Some(view)) else {
            return;
        };
        let id = self.tabs[index].id;
        self.replays.insert(id, wanted.0.clone());
        let url = self.tabs[index].display_url().to_owned();
        self.navigate(index, url, false, window, cx);
    }

    /// Starts again, from where it is, each app that is showing: what
    /// `--watch` does when the file it watches changes.
    fn start_apps_again(&mut self, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            if let Some(app) = tab.app() {
                app.update(cx, |app, cx| app.start_again(cx));
            }
        }
    }

    /// The developer tools asked for a tab's app to be started again to be
    /// debugged, or to be started again as usual.
    fn debug_wanted(
        &mut self,
        view: &gpui::Entity<AppView>,
        wanted: &DebugWanted,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tabs.iter().position(|tab| tab.app() == Some(view)) else {
            return;
        };
        let id = self.tabs[index].id;
        match wanted.0 {
            true => self.debugged.insert(id),
            false => self.debugged.remove(&id),
        };
        let url = self.tabs[index].display_url().to_owned();
        self.navigate(index, url, false, window, cx);
    }

    /// Asks again, after a wait that grows while it keeps failing, for the
    /// page `view` shows, unless the tab has gone on to something else by
    /// then. Until an answer comes the page stays as it was.
    fn reconnect_later(
        &mut self,
        id: TabId,
        view: gpui::Entity<AppView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = std::time::Instant::now();
        let again = std::time::Duration::from_secs(60);
        let tries = match self.lost.get(&id) {
            Some((when, tries)) if now.duration_since(*when) < again => tries + 1,
            _ => 0,
        };
        self.lost.insert(id, (now, tries));
        let wait = std::time::Duration::from_secs(1 << tries.min(5)).min(RECONNECT_AT_MOST);
        let remark = match (wait.as_secs(), tries) {
            (1, 0) => "Asking for the page again in 1 second.".to_owned(),
            (seconds, tries) => format!(
                "Asking for the page again in {seconds} seconds (try {}).",
                tries + 1
            ),
        };
        view.update(cx, |view, cx| view.remark(&remark, cx));
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(index) = this.tab_index(id) else {
                    this.lost.remove(&id);
                    return;
                };
                let tab = &this.tabs[index];
                if tab.app() != Some(&view) || tab.is_navigating() {
                    return;
                }
                let url = tab.display_url().to_owned();
                this.navigate_as(index, url, false, Some(view), window, cx);
            });
        })
        .detach();
    }

    /// Takes a tab to `url`: finds out off the main thread whether it is a
    /// page or an app, then hands it to the engine for that.
    ///
    /// `engine_is_there` is for when the tab's engine followed a link to
    /// `url` and reports that it is an app. If the server agrees, the app is
    /// shown; if not, the engine's page is left as it is.
    fn navigate(
        &mut self,
        index: usize,
        url: String,
        engine_is_there: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate_as(index, url, engine_is_there, None, window, cx);
    }

    /// As [`Self::navigate`]. With `lost`, the tab is asking again for the
    /// page that view shows, whose server went: if there is still no
    /// answer the page is left as it is and asked for again later.
    fn navigate_as(
        &mut self,
        index: usize,
        url: String,
        engine_is_there: bool,
        lost: Option<gpui::Entity<AppView>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index == self.active && lost.is_none() {
            self.end_find(cx);
            // Going somewhere puts the page back in the page's place.
            self.sheet = None;
        }
        let tab = &mut self.tabs[index];
        let (id, navigation) = (tab.id, tab.begin_navigation(url.clone()));
        let fetch = self.fetch.clone();
        let network = tab.network.clone();
        let lookup = cx.background_spawn({
            let (url, network) = (url.clone(), network.clone());
            async move { fetch(&url, &network) }
        });
        cx.spawn_in(window, async move |this, cx| {
            let content = lookup.await;
            let _ = this.update_in(cx, |this, window, cx| {
                // The tab may have closed or gone elsewhere in the meantime.
                let Some(index) = this.tab_index(id) else {
                    return;
                };
                if !this.tabs[index].is_current_navigation(navigation) {
                    return;
                }
                let (source, program) = match (content, lost) {
                    (Content::Page, Some(view)) => {
                        this.tabs[index].cancel_navigation();
                        this.reconnect_later(id, view, window, cx);
                        (None, Program::App)
                    }
                    (content, _) => (Some(content), Program::App),
                };
                let (source, program) = match source {
                    None => (None, program),
                    Some(content) => match content {
                        Content::Page if engine_is_there => {
                            this.tabs[index].cancel_navigation();
                            (None, Program::App)
                        }
                        Content::Page => {
                            this.tabs[index].load_page(url.clone());
                            (None, Program::App)
                        }
                        Content::App(bytes) => {
                            let debug = this.debug_apps || this.debugged.contains(&id);
                            let program = match debug {
                                true => Program::AppDebugged,
                                false => Program::App,
                            };
                            // Started again from where it was, if that
                            // is what the tab is being loaded for.
                            let source = match this.replays.remove(&id) {
                                Some(session) => Source::Again(bytes, Box::new(session)),
                                None => Source::Whole(bytes),
                            };
                            (Some(source), program)
                        }
                        Content::Document(format, body) => {
                            (Some(Source::Arriving(body)), Program::Document(format))
                        }
                    },
                };
                if let Some(source) = source {
                    let view = cx.new(|cx| {
                        (this.start_app)(source, url.clone(), program, network.clone(), cx)
                    });
                    cx.subscribe_in(&view, window, Self::follow_link).detach();
                    cx.subscribe_in(&view, window, Self::open_link_aside)
                        .detach();
                    cx.subscribe_in(&view, window, Self::show_app_menu).detach();
                    cx.subscribe_in(&view, window, Self::connection_lost)
                        .detach();
                    cx.subscribe_in(&view, window, Self::debug_wanted).detach();
                    cx.subscribe_in(&view, window, Self::replay_wanted).detach();
                    if this.debug_port.is_some() {
                        cx.observe(&view, Self::tell_debug_port).detach();
                    }
                    if let Some(number) = this.at_commit.take() {
                        view.update(cx, |view, _| view.show_commit_once_passed(number));
                    }
                    // Where the link under the pointer goes is shown.
                    cx.subscribe(&view, |_, _, _: &LinkHovered, cx| cx.notify())
                        .detach();
                    // The bar takes its colour from the page.
                    cx.subscribe(&view, |_, _, _: &PageColourChanged, cx| cx.notify())
                        .detach();
                    let zoom = this.tabs[index].zoom;
                    view.update(cx, |view, cx| view.set_zoom(zoom, cx));
                    this.tabs[index].show_app(url, view.clone(), engine_is_there, cx);
                    if this.tabs[index].is_holding() {
                        this.hold_until_drawn(this.tabs[index].id, view, cx);
                    }
                    this.note_visit(index, cx);
                }
                window.set_window_title(this.active_tab().label());
                cx.notify();
            });
        })
        .detach();
        window.set_window_title(self.active_tab().label());
        cx.notify();
    }

    /// Gives up on what the active tab is loading.
    fn stop_loading(&mut self, cx: &mut Context<Self>) {
        self.active_tab_mut().stop();
        cx.notify();
    }

    /// Goes back or forward in the active tab, or reloads it.
    fn travel(&mut self, direction: Travel, window: &mut Window, cx: &mut Context<Self>) {
        let tab = self.active_tab_mut();
        // An app or document is fetched again; a page is the engine's to show.
        let app = match direction {
            Travel::Back => tab.travel(false),
            Travel::Forward => tab.travel(true),
            Travel::Reload => tab.reload(),
        };
        if direction != Travel::Reload {
            self.end_find(cx);
        }
        if let Some(url) = app {
            self.navigate(self.active, url, false, window, cx);
        }
        window.set_window_title(self.active_tab().label());
        cx.notify();
    }

    fn activate_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        self.end_find(cx);
        self.active = index;
        self.address_draft = None;
        self.sheet = None;
        let (bounds, scale) = (self.page_bounds, window.scale_factor());
        for (position, tab) in self.tabs.iter_mut().enumerate() {
            tab.set_visible(position == index);
        }
        // The window may have been resized while this tab was in the background.
        self.active_tab_mut().sync_size(bounds, scale);
        window.set_window_title(self.active_tab().label());
        window.focus(&self.page_focus, cx);
        self.save_session();
        cx.notify();
    }

    /// Closes a tab and its engine. Closing the last tab closes the window.
    fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        if self.tabs.len() == 1 {
            self.tabs[0].release_images(window, cx);
            window.remove_window();
            return;
        }
        let mut tab = self.tabs.remove(index);
        self.note_closed(tab.display_url());
        tab.release_images(window, cx);
        drop(tab);
        // Keep the same tab active if it survives, else its right-hand neighbour.
        let active = match index.cmp(&self.active) {
            std::cmp::Ordering::Less => self.active - 1,
            _ => self.active.min(self.tabs.len() - 1),
        };
        self.activate_tab(active, window, cx);
    }

    fn step_tab(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.tabs.len();
        let index = if forward {
            self.active + 1
        } else {
            self.active + count - 1
        } % count;
        self.activate_tab(index, window, cx);
    }

    /// Writes down where a tab has got to, once for each place, and what
    /// the page there is called.
    fn note_visit(&mut self, index: usize, cx: &mut Context<Self>) {
        let tab = &mut self.tabs[index];
        if tab.is_loading() || tab.error.is_some() {
            return;
        }
        let url = tab.display_url().to_owned();
        if tab.recorded.as_deref() != Some(&url) {
            tab.recorded = Some(url.clone());
            self.visited.borrow_mut().record(&url);
        }
        // A tab that has come to another site takes the size kept for it.
        let site = site_of(&url);
        if tab.zoom_site != site {
            tab.zoom_site = site.to_owned();
            let zoom = self.prefs.borrow().zoom(site);
            if (tab.zoom - zoom).abs() > 0.001 {
                tab.zoom = zoom;
                tab.send(ToEngine::SetZoom { factor: zoom });
                if let Some(app) = tab.app().cloned() {
                    app.update(cx, |app, cx| app.set_zoom(zoom, cx));
                }
            }
        }
        if let Some(title) = self.tabs[index].page_title() {
            self.visited.borrow_mut().name(&url, title);
        }
    }

    /// The places to suggest for what has been typed in the address bar.
    fn suggestions(&self) -> Vec<visited::Visit> {
        match &self.address_draft {
            Some(draft) if draft.typed => self
                .visited
                .borrow()
                .suggest(draft.edit.text(), MAX_SUGGESTIONS),
            _ => Vec::new(),
        }
    }

    fn handle_engine_event(
        &mut self,
        id: TabId,
        event: EngineEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Events for a tab that has been closed are dropped.
        let Some(index) = self.tab_index(id) else {
            return;
        };
        let is_active = index == self.active;
        match event {
            EngineEvent::Message(message, payload) => {
                let loaded = engine_ipc::FromEngine::LoadStatus {
                    status: engine_ipc::LoadStatus::Complete,
                };
                if self.web_tools_wanted && message == loaded && self.tabs[index].app().is_none() {
                    self.web_tools_wanted = false;
                    self.tabs[index].send(ToEngine::ShowDevTools { at: None });
                }
                // A site's picture is kept for the lists of places.
                if let engine_ipc::FromEngine::Favicon { width, height } = &message
                    && !payload.is_empty()
                {
                    let site = site_of(self.tabs[index].display_url()).to_owned();
                    self.icons
                        .borrow_mut()
                        .keep(&site, *width, *height, &payload);
                }
                let bounds = self.page_bounds;
                let request = self.tabs[index]
                    .handle_message(message, payload, bounds, is_active, window, cx);
                match request {
                    Some(TabRequest::OpenTab(url)) => self.open_tab(url, window, cx),
                    Some(TabRequest::OpenApp(url)) => self.navigate(index, url, true, window, cx),
                    Some(TabRequest::Menu(menu)) if is_active => {
                        self.page_menu = Some(menu);
                    }
                    Some(TabRequest::Menu(_)) => {}
                    Some(TabRequest::Download(download)) => self.note_download(download),
                    Some(TabRequest::ChooseFiles { id, multiple }) => {
                        self.choose_files(self.tabs[index].id, id, multiple, window, cx);
                    }
                    Some(TabRequest::Fullscreen(on)) if is_active => {
                        if window.is_fullscreen() != on {
                            window.toggle_fullscreen();
                        }
                    }
                    Some(TabRequest::Fullscreen(_)) => {}
                    None => {}
                }
                self.note_visit(index, cx);
                self.save_session();
                if is_active {
                    window.set_window_title(self.active_tab().label());
                }
                cx.notify();
            }
            #[cfg(target_os = "macos")]
            EngineEvent::Surface(surface) => {
                if self.tabs[index].show_surface(surface, window, cx) {
                    cx.notify();
                }
            }
        }
    }

    /// Records where the page is laid out and tells the active tab's engine
    /// when its size in device pixels changes.
    fn set_page_bounds(&mut self, bounds: Bounds<Pixels>, window: &mut Window) {
        self.page_bounds = bounds;
        let scale = window.scale_factor();
        self.active_tab_mut().sync_size(bounds, scale);
    }

    /// Converts a window position to device pixels relative to the page.
    fn page_point(&self, position: Point<Pixels>, window: &Window) -> (f32, f32) {
        let scale = window.scale_factor();
        let local = position - self.page_bounds.origin;
        (f32::from(local.x) * scale, f32::from(local.y) * scale)
    }

    /// Whether the address bar is showing the user's draft rather than the page's URL.
    fn editing_address(&self, window: &Window) -> bool {
        self.address_draft.is_some() && self.address_focus.is_focused(window)
    }

    fn focus_address_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let url = self.active_tab().display_url();
        let text = if url == NEW_TAB_URL {
            String::new()
        } else {
            url.to_owned()
        };
        // All of it selected, so that typing replaces it.
        let mut edit = TextEdit::new(text);
        edit.select_all();
        self.address_draft = Some(AddressDraft {
            edit,
            drawn: text_edit::Drawn::default(),
            selecting: false,
            typed: false,
            chosen: None,
        });
        window.focus(&self.address_focus, cx);
        cx.notify();
    }

    fn stop_editing_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.address_draft = None;
        window.focus(&self.page_focus, cx);
        cx.notify();
    }

    fn on_address_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keystroke = &event.keystroke;
        let suggestions = self.suggestions();
        let Some(draft) = &mut self.address_draft else {
            return;
        };
        match keystroke.key.as_str() {
            // The arrows go through what is suggested, and off either end
            // back to what was typed.
            "down" | "up" if !suggestions.is_empty() => {
                let last = suggestions.len() - 1;
                draft.chosen = match (keystroke.key.as_str(), draft.chosen) {
                    ("down", None) => Some(0),
                    ("down", Some(at)) if at < last => Some(at + 1),
                    ("up", None) => Some(last),
                    ("up", Some(at)) if at > 0 => Some(at - 1),
                    _ => None,
                };
            }
            "enter" => {
                let chosen = draft.chosen.and_then(|at| suggestions.get(at));
                let url = match chosen {
                    Some(visit) => visit.url.clone(),
                    None => address_or_search(draft.edit.text(), self.prefs.borrow().search_url()),
                };
                if !url.is_empty() {
                    self.navigate(self.active, url, false, window, cx);
                }
                self.stop_editing_address(window, cx);
            }
            "escape" => self.stop_editing_address(window, cx),
            _ => {
                // Anything that is not for a text field, such as a
                // shortcut, is not the address bar's to handle.
                match draft.edit.key(keystroke, cx) {
                    text_edit::Outcome::Ignored => return,
                    text_edit::Outcome::Moved => {}
                    text_edit::Outcome::Edited => {
                        draft.typed = true;
                        draft.chosen = None;
                    }
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn on_page_key(&mut self, keystroke: &Keystroke, down: bool, cx: &mut Context<Self>) {
        // Command shortcuts belong to the shell, not the page.
        if keystroke.modifiers.platform {
            return;
        }
        // Escape stops a page that is loading, and reaches the page as well.
        if down && keystroke.key == "escape" && self.active_tab().is_loading() {
            self.stop_loading(cx);
        }
        if down && keystroke.key == "escape" {
            self.page_menu = None;
            if self.active_tab().fullscreen {
                self.send(ToEngine::ExitFullscreen);
            }
            cx.notify();
        }
        let Some(key) = engine_key(keystroke) else {
            return;
        };
        let modifiers = engine_ipc::Modifiers {
            shift: keystroke.modifiers.shift,
            control: keystroke.modifiers.control,
            alt: keystroke.modifiers.alt,
            meta: keystroke.modifiers.platform,
        };
        self.send(ToEngine::Key {
            key,
            down,
            modifiers,
        });
        cx.stop_propagation();
    }

    fn on_page_mouse_button(
        &mut self,
        position: Point<Pixels>,
        button: MouseButton,
        down: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if down {
            self.address_draft = None;
            self.page_menu = None;
            window.focus(&self.page_focus, cx);
            cx.notify();
        }
        // A link pressed with the command key held (control, but on a Mac), or
        // with the middle button, opens in a tab behind this one, and the
        // page hears nothing of the press.
        let aside = button == MouseButton::Middle
            || (button == MouseButton::Left && window.modifiers().secondary(cx));
        if aside && let Some(link) = self.hovered_link(cx) {
            if down {
                self.open_tab_behind(link, window, cx);
            }
            return;
        }
        let button = match button {
            MouseButton::Left => engine_ipc::MouseButton::Primary,
            MouseButton::Middle => engine_ipc::MouseButton::Auxiliary,
            MouseButton::Right => engine_ipc::MouseButton::Secondary,
            MouseButton::Navigate(_) => return,
        };
        let (x, y) = self.page_point(position, window);
        self.send(ToEngine::MouseButton { x, y, button, down });
    }

    fn answer_permission_request(&mut self, allow: bool, cx: &mut Context<Self>) {
        self.active_tab_mut().answer_permission_request(allow);
        cx.notify();
    }

    fn open_new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_tab(NEW_TAB_URL.into(), window, cx);
        self.focus_address_bar(window, cx);
    }

    /// Keeps the page a tab showed on screen until `view`, which replaces
    /// it, has drawn, or until it has taken too long to.
    fn hold_until_drawn(
        &mut self,
        tab: tab::TabId,
        view: gpui::Entity<AppView>,
        cx: &mut Context<Self>,
    ) {
        let release =
            move |this: &mut Self, view: &gpui::Entity<AppView>, cx: &mut Context<Self>| {
                let held = this
                    .tabs
                    .iter_mut()
                    .find(|held| held.id == tab && held.app() == Some(view) && held.is_holding());
                if let Some(held) = held {
                    held.release_held();
                    cx.notify();
                }
            };
        cx.observe(&view, move |this, view, cx| {
            if view.read(cx).has_drawn() {
                release(this, &view, cx);
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(HOLD_AT_MOST).await;
            let _ = this.update(cx, |this, cx| release(this, &view, cx));
        })
        .detach();
    }

    /// The colours of the bar: a shade of the colour at the top of the page
    /// the active tab shows, so that the bar reads as part of the page.
    /// The colour of the page the bar sits over. An app's page says what
    /// colour it is and an engine's is looked at; with neither, it is the
    /// system's light or dark.
    fn page_under_bar(&self, cx: &Context<Self>) -> design::theme::Rgb {
        let tab = self.active_tab();
        let page = match tab.app_on_screen(cx) {
            Some(app) => Some(app.read(cx).page_colour()),
            // A new tab is the browser's own page, in the system's colour:
            // the blank page under it is not looked at.
            None if self.on_new_tab() => None,
            None => tab.page_colour(),
        };
        page.unwrap_or(match self.dark {
            true => design::theme::NIGHT,
            false => design::theme::DAY,
        })
    }

    /// Sets the bar off towards the page's colour when that has changed,
    /// and keeps frames coming while it is on its way.
    fn follow_page_colour(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let wanted = self.page_under_bar(cx);
        let heading_for = self.fade.map_or(self.bar_page, |(_, to, _)| Some(to));
        if heading_for != Some(wanted) {
            // The first colour is simply taken, and so is every one when
            // the system asks for less motion.
            let from = self.bar_colour_now();
            self.fade = match from {
                Some(from) if !cx.reduce_motion() => {
                    Some((from, wanted, std::time::Instant::now()))
                }
                _ => None,
            };
            self.bar_page = Some(wanted);
        }
        match self.fade {
            Some((_, _, since)) if since.elapsed() < design::motion::COLOUR => {
                window.request_animation_frame();
            }
            _ => self.fade = None,
        }
    }

    /// The page colour the bar is drawn for at this moment.
    fn bar_colour_now(&self) -> Option<design::theme::Rgb> {
        match self.fade {
            Some((from, to, since)) => {
                let along = since.elapsed().as_secs_f32() / design::motion::COLOUR.as_secs_f32();
                Some(design::theme::mix(
                    from,
                    to,
                    design::motion::ease(along.clamp(0.0, 1.0)),
                ))
            }
            None => self.bar_page,
        }
    }

    fn palette(&self, cx: &Context<Self>) -> Palette {
        let page = self.bar_colour_now().unwrap_or(self.page_under_bar(cx));
        // The system's light or dark, tinted by the page: as the gallery's
        // bar shows it.
        let look = Palette::tinted(Some(page), self.dark);
        match self.in_use {
            true => look,
            false => look.resting(),
        }
    }

    /// The one row above the page: the window's buttons, back, forward and
    /// home, the tabs, and the menu. The active tab is the address.
    fn render_bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = self.palette(cx);
        let tabs = self
            .tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| {
                if index == self.active {
                    return self.render_address(look, window, cx).into_any_element();
                }
                let mark = match (tab.favicon(), tab.is_loading()) {
                    _ if tab.error.is_some() => design::TabMark::Fault,
                    (_, true) => design::TabMark::Loading,
                    (Some(icon), false) => design::TabMark::Picture(
                        img(icon.clone())
                            .flex_none()
                            .size(design::size::ICON)
                            .into_any_element(),
                    ),
                    // A tab not yet loaded shows what its site showed before.
                    (None, false) => match self.site_icon(tab.display_url()) {
                        Some(icon) => design::TabMark::Picture(
                            img(icon)
                                .flex_none()
                                .size(design::size::ICON)
                                .into_any_element(),
                        ),
                        None => design::TabMark::Blank,
                    },
                };
                design::Tab::new(("tab", tab.id as usize), tab.label().to_owned(), look)
                    .mark(mark)
                    .pinned(tab.pinned)
                    .even()
                    .sound(tab.sound())
                    .close(
                        IconButton::new(("close-tab", tab.id as usize), Icon::Close, look)
                            .fit(Fit::Tab)
                            .label("Close tab")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                // Closing must not also activate the tab underneath.
                                cx.stop_propagation();
                                this.close_tab(index, window, cx);
                            })),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.activate_tab(index, window, cx);
                    }))
                    .element()
                    .block_mouse_except_scroll()
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener({
                            let id = tab.id;
                            move |this, event: &MouseDownEvent, _, cx| {
                                this.tab_menu = Some((id, event.position));
                                cx.notify();
                            }
                        }),
                    )
                    // Dragged along the strip, it goes where it is dropped.
                    .on_drag(
                        session::DraggedTab {
                            id: tab.id,
                            label: tab.label().to_owned(),
                            look,
                        },
                        |dragged, _, _, cx| cx.new(|_| dragged.clone()),
                    )
                    .drag_over::<session::DraggedTab>(move |style, _, _, _| style.bg(look.hover))
                    .on_drop(
                        cx.listener(move |this, dragged: &session::DraggedTab, window, cx| {
                            this.move_tab(dragged.id, index, window, cx);
                        }),
                    )
                    .into_any_element()
            })
            .collect::<Vec<_>>();

        let tab = self.active_tab();
        let button = |id: &'static str, icon: Icon, enabled: bool| {
            let (label, keys) = match id {
                "back" => ("Back", design::keys("⌘[", "Alt+Left")),
                "forward" => ("Forward", design::keys("⌘]", "Alt+Right")),
                "home" => ("Home", ""),
                "new-tab" => ("New tab", design::keys("⌘T", "Ctrl+T")),
                _ => ("Menu", ""),
            };
            IconButton::new(id, icon, look)
                .named(id)
                .label(label)
                .when(!keys.is_empty(), |button| button.keys(keys))
                .enabled(enabled)
        };
        let travel = |direction: Travel| {
            cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, window, cx| {
                this.travel(direction, window, cx);
            })
        };

        div()
            // Tab and Shift-Tab move along the bar while the keyboard is in it.
            .key_context("Bar")
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(design::space::TIGHT)
            .h(design::size::BAR)
            // Glass is the page's tint laid thinly over what is behind the
            // window. The text was chosen to read on the tint at full
            // strength, and so the tint stays most of what is seen.
            .bg(match self.glass {
                true => gpui::Rgba {
                    a: GLASS,
                    ..look.bar
                },
                false => look.bar,
            })
            .border_b_1()
            .border_color(look.line)
            // Where the bar is empty it moves the window, as a title bar does.
            .map(|bar| design::frame::moves_window(bar, window))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(design::space::TIGHT)
                    .pl(design::frame::start(window))
                    .block_mouse_except_scroll()
                    .pr(design::space::TIGHT)
                    .child(
                        button("back", Icon::Back, tab.can_go_back())
                            .on_click(travel(Travel::Back)),
                    )
                    .child(
                        button("forward", Icon::Forward, tab.can_go_forward())
                            .on_click(travel(Travel::Forward)),
                    )
                    .child(button("home", Icon::Home, true).on_click(cx.listener(
                        |this, _, window, cx| {
                            let home = this.prefs.borrow().home().to_owned();
                            this.close_sheet(window, cx);
                            this.navigate(this.active, home, false, window, cx);
                        },
                    ))),
            )
            // The tabs share the row evenly, in the order they were opened,
            // so that a tab is where it was left. Each gives way down to
            // its picture before the strip has to scroll, and the one being
            // looked at keeps the room an address needs.
            .child(
                design::tab_row()
                    .id("strip")
                    .overflow_x_scroll()
                    .children(tabs)
                    .child(div().flex_none().block_mouse_except_scroll().child(
                        button("new-tab", Icon::Plus, true).on_click(
                            cx.listener(|this, _, window, cx| this.open_new_tab(window, cx)),
                        ),
                    )),
            )
            .children(self.render_loading_line(look, cx))
            .children(self.render_tab_menu(look, cx))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .gap(design::space::TIGHT)
                    .pr(design::space::BASE)
                    .child(
                        div()
                            .relative()
                            .block_mouse_except_scroll()
                            .flex_none()
                            .child(
                                button("menu", Icon::Menu, true)
                                    .selected(self.menu_open)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        // The press that closed the menu was this one.
                                        let just_closed = this
                                            .menu_closed
                                            .take()
                                            .is_some_and(|at| at.elapsed().as_millis() < 400);
                                        this.menu_open = !this.menu_open && !just_closed;
                                        cx.notify();
                                    })),
                            )
                            .children(self.render_menu(look, cx)),
                    )
                    .children(design::frame::window_buttons(window, look, |window, _| {
                        window.remove_window();
                    })),
            )
    }

    /// Silences a tab, or lets it be heard again.
    fn mute_tab(&mut self, id: TabId, muted: bool, cx: &mut Context<Self>) {
        if let Some(index) = self.tab_index(id) {
            self.tabs[index].set_muted(muted);
            cx.notify();
        }
    }

    /// Pins a tab, or lets it go. Pinned tabs sit together at the start of
    /// the strip; the tab on screen stays on screen.
    fn pin_tab(&mut self, id: TabId, pinned: bool, cx: &mut Context<Self>) {
        let Some(from) = self.tab_index(id) else {
            return;
        };
        let showing = self.active_tab().id;
        let mut tab = self.tabs.remove(from);
        tab.pinned = pinned;
        // After the tabs already pinned: last of them, or first of the rest.
        let to = self.tabs.iter().take_while(|tab| tab.pinned).count();
        self.tabs.insert(to, tab);
        self.active = self.tab_index(showing).unwrap_or(0);
        self.save_session();
        cx.notify();
    }

    /// Closes every tab but one, and but the pinned ones.
    fn close_other_tabs(&mut self, id: TabId, window: &mut Window, cx: &mut Context<Self>) {
        let others: Vec<TabId> = self
            .tabs
            .iter()
            .filter(|tab| tab.id != id && !tab.pinned)
            .map(|tab| tab.id)
            .collect();
        for other in others {
            if let Some(index) = self.tab_index(other) {
                self.close_tab(index, window, cx);
            }
        }
    }

    /// What can be done with a tab, where it was pressed.
    fn render_tab_menu(
        &self,
        look: Palette,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let (id, at) = self.tab_menu?;
        let tab = &self.tabs[self.tab_index(id)?];
        let pinned = tab.pinned;
        let muted = tab.is_muted();
        let alone = self.tabs.len() == 1;
        let then = |act: fn(&mut Self, TabId, &mut Window, &mut Context<Self>)| {
            cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, window, cx| {
                this.tab_menu = None;
                act(this, id, window, cx);
                cx.notify();
            })
        };
        let panel = design::panel(look)
            .id("tab-menu")
            .debug_selector(|| "tab-menu".into())
            .occlude()
            .w(px(200.0))
            .py(design::space::TIGHT)
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.tab_menu = None;
                cx.notify();
            }))
            .child(
                MenuRow::new(
                    "tab-pin",
                    if pinned { "Unpin tab" } else { "Pin tab" },
                    look,
                )
                .on_click(match pinned {
                    true => then(|this, id, _, cx| this.pin_tab(id, false, cx)),
                    false => then(|this, id, _, cx| this.pin_tab(id, true, cx)),
                }),
            )
            .child(
                MenuRow::new(
                    "tab-mute",
                    if muted { "Unmute tab" } else { "Mute tab" },
                    look,
                )
                .on_click(match muted {
                    true => then(|this, id, _, cx| this.mute_tab(id, false, cx)),
                    false => then(|this, id, _, cx| this.mute_tab(id, true, cx)),
                }),
            )
            .child(design::rule(look).my(design::space::TIGHT))
            .child(
                MenuRow::new("tab-close", "Close tab", look)
                    .keys(design::keys("⌘W", "Ctrl+W"))
                    .enabled(!alone)
                    .on_click(then(|this, id, window, cx| {
                        if let Some(index) = this.tab_index(id) {
                            this.close_tab(index, window, cx);
                        }
                    })),
            )
            .child(
                MenuRow::new("tab-close-others", "Close other tabs", look)
                    .enabled(!alone)
                    .on_click(then(|this, id, window, cx| {
                        this.close_other_tabs(id, window, cx);
                    })),
            );
        Some(
            gpui::deferred(
                gpui::anchored()
                    .position(at)
                    .anchor(gpui::Anchor::TopLeft)
                    .snap_to_window_with_margin(px(8.0))
                    .child(design::motion::arriving("tab-menu-in", panel)),
            )
            .with_priority(1),
        )
    }

    /// A line along the bottom of the bar while the page is on its way: a
    /// stretch of the accent sweeping across, or a still line when the
    /// system asks for less motion.
    fn render_loading_line(&self, look: Palette, cx: &App) -> Option<impl IntoElement + use<>> {
        if !self.active_tab().is_loading() {
            return None;
        }
        let track = div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(px(-1.0))
            .h(px(2.0))
            .overflow_hidden();
        let still = cx.reduce_motion();
        let stretch = div()
            .absolute()
            .top_0()
            .bottom_0()
            .w(gpui::relative(if still { 1.0 } else { 0.3 }))
            .bg(look.accent);
        Some(match still {
            true => track.child(stretch).into_any_element(),
            false => track
                .child(stretch.with_animation(
                    "loading-line",
                    gpui::Animation::new(design::motion::SWEEP).repeat(),
                    |stretch, along| stretch.left(gpui::relative(-0.3 + 1.3 * along)),
                ))
                .into_any_element(),
        })
    }

    /// The active tab, which is also where its address is shown and typed:
    /// whether the page is to be trusted, the site, and the rest of the
    /// address more quietly.
    fn render_address(
        &self,
        look: Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tab = self.active_tab();
        let editing = self.editing_address(window);
        let address = match &self.address_draft {
            Some(draft) if editing => draft.edit.text().to_owned(),
            _ if tab.display_url() == NEW_TAB_URL => String::new(),
            _ => tab.display_url().to_owned(),
        };
        let trust = trust_of(tab.display_url());
        let (site, rest) = site_and_rest(&address);
        let mark = TrustMark::new(trust, look);
        // Pressing the mark says what it means. Nothing is shown for a tab
        // with no page, or while the address is being typed.
        let has_page = tab.display_url() != NEW_TAB_URL && !tab.display_url().is_empty();
        let mark = div()
            .id("site-info")
            .debug_selector(|| "site-info".into())
            .flex()
            .flex_none()
            .items_center()
            .h(design::size::CONTROL_SMALL)
            .px(design::space::TIGHT)
            .mx(px(-4.0))
            .rounded(design::radius::MARK)
            .when(has_page && !editing, |mark| {
                mark.hover(|style| style.bg(look.hover))
                    .when(self.site_info_open, |mark| mark.bg(look.hover))
                    .on_click(cx.listener(|this, _, _, cx| {
                        // Not a press on the address, which would edit it.
                        cx.stop_propagation();
                        // The press that closed it was this one.
                        let just_closed = this
                            .site_info_closed
                            .take()
                            .is_some_and(|at| at.elapsed().as_millis() < 400);
                        this.site_info_open = !this.site_info_open && !just_closed;
                        cx.notify();
                    }))
            })
            .when(has_page || trust != Trust::Local, |shown| shown.child(mark));
        let info = match has_page && !editing {
            true => self.render_site_info(look, cx),
            false => None,
        };

        // The field's buttons wait for the pointer, keeping their places so
        // that nothing moves when they show. One that is saying something
        // (a kept page's star, the stop button) stays.
        let hovered = self.address_hovered;
        let waits = move |shown: bool, button: IconButton| {
            div()
                .flex_none()
                .when(!(hovered || shown), |button| button.opacity(0.0))
                .child(button)
        };
        // The gallery's address field, as its "Fields" story shows it.
        let field = Field::new("address", look)
            .round()
            .focused(editing)
            .element()
            .block_mouse_except_scroll()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    // While the address is being typed the press is the text's.
                    if !this.editing_address(window) {
                        this.tab_menu = Some((this.active_tab().id, event.position));
                        cx.notify();
                    }
                }),
            )
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                this.address_hovered = *over;
                cx.notify();
            }))
            .track_focus(&self.address_focus)
            .on_key_down(cx.listener(Self::on_address_key))
            .on_click(cx.listener(|this, _, window, cx| {
                if !this.editing_address(window) {
                    this.focus_address_bar(window, cx);
                }
            }))
            .child(mark)
            .children(
                self.address_draft
                    .as_ref()
                    .filter(|_| editing)
                    .map(|draft| {
                        let colours = text_edit::Colours {
                            text: look.text.into(),
                            selection: look.selection.into(),
                            caret: look.text.into(),
                        };
                        div()
                            .id("address-text")
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .cursor_text()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                                    let Some(draft) = &mut this.address_draft else {
                                        return;
                                    };
                                    let index = draft.drawn.index_at(event.position.x);
                                    match event.click_count {
                                        1 => draft.edit.move_to(index, event.modifiers.shift),
                                        2 => draft.edit.select_word_at(index),
                                        _ => draft.edit.select_all(),
                                    }
                                    draft.selecting = event.click_count == 1;
                                    cx.notify();
                                }),
                            )
                            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                                let Some(draft) = &mut this.address_draft else {
                                    return;
                                };
                                if draft.selecting
                                    && event.pressed_button == Some(MouseButton::Left)
                                {
                                    draft
                                        .edit
                                        .move_to(draft.drawn.index_at(event.position.x), true);
                                    cx.notify();
                                }
                            }))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _: &MouseUpEvent, _, _| {
                                    if let Some(draft) = &mut this.address_draft {
                                        draft.selecting = false;
                                    }
                                }),
                            )
                            .child(text_edit::field(&draft.edit, true, colours, &draft.drawn))
                    }),
            )
            .when(!editing && tab.display_url() == NEW_TAB_URL, |bar| {
                bar.child(div().text_color(look.dim).child("New tab"))
            })
            // At rest it is the tab: the site's picture and the page's
            // title, with the site after it, which is never hidden. Under
            // the pointer it is the address.
            .when(!editing, |bar| {
                let title = tab.label().to_owned();
                let titled = !self.address_hovered && has_page && title != site;
                bar.children(tab.favicon().map(|icon| {
                    img(icon.clone())
                        .flex_none()
                        .size(design::size::ICON)
                        .into_any_element()
                }))
                // Both are the gallery's, from its "Fields" story.
                .child(match titled {
                    true => design::page_name(title, site, look),
                    false => design::address_text(site, rest, look),
                })
            })
            .when(!editing, |bar| bar.child(div().flex_1()))
            // The zoom, when it is not the usual size.
            .when((tab.zoom - 1.0).abs() > 0.001, |bar| {
                let percent = (tab.zoom * 100.0).round();
                bar.child(
                    div()
                        .flex_none()
                        .text_size(design::text::SMALL)
                        .text_color(look.dim)
                        .child(format!("{percent}%")),
                )
            })
            // The star marks the page to come back to, and shows that it is.
            // A page that is heard says so here, and is silenced from here.
            .when_some(tab.sound().filter(|_| !editing), |field, sound| {
                let (icon, label, mute) = match sound {
                    design::Sound::Playing => (Icon::Sound, "Mute tab", true),
                    design::Sound::Muted => (Icon::SoundOff, "Unmute tab", false),
                };
                let id = tab.id;
                field.child(
                    IconButton::new("tab-sound", icon, look)
                        .named("tab-sound")
                        .label(label)
                        .fit(Fit::Field)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.mute_tab(id, mute, cx);
                        })),
                )
            })
            .when(tab.display_url() != NEW_TAB_URL && !editing, |field| {
                let marked = self.prefs.borrow().is_bookmarked(tab.display_url());
                field.child(waits(
                    marked,
                    IconButton::new(
                        "bookmark",
                        if marked { Icon::StarFilled } else { Icon::Star },
                        look,
                    )
                    .named("bookmark")
                    .label(if marked {
                        "Forget this page"
                    } else {
                        "Keep this page"
                    })
                    .keys(design::keys("⌘D", "Ctrl+D"))
                    .fit(Fit::Field)
                    .when(marked, |star| star.colour(look.accent))
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_bookmark(cx);
                    })),
                ))
            })
            .child(waits(
                tab.is_loading(),
                IconButton::new(
                    "reload",
                    if tab.is_loading() {
                        Icon::Close
                    } else {
                        Icon::Reload
                    },
                    look,
                )
                .named("reload")
                .label(if tab.is_loading() {
                    "Stop loading"
                } else {
                    "Reload this page"
                })
                .keys(if tab.is_loading() {
                    design::keys("⌘.", "Ctrl+.")
                } else {
                    design::keys("⌘R", "Ctrl+R")
                })
                .fit(Fit::Field)
                .on_click(cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    // While the page loads, the button stops it.
                    match this.active_tab().is_loading() {
                        true => this.stop_loading(cx),
                        false => this.travel(Travel::Reload, window, cx),
                    }
                })),
            ))
            // The tab the address belongs to closes from here. The last
            // tab has no such button: closing it would close the window.
            .when(self.tabs.len() > 1, |bar| {
                bar.child(waits(
                    false,
                    IconButton::new("close-current-tab", Icon::Close, look)
                        .named("close-current-tab")
                        .label("Close tab")
                        .keys(design::keys("⌘W", "Ctrl+W"))
                        .fit(Fit::Field)
                        .on_click(cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.close_tab(this.active, window, cx);
                        })),
                ))
            });

        // The field, and what drops down from it.
        // Its place in the row of tabs is the gallery's.
        design::address_place()
            .relative()
            .child(field)
            .children(info)
            .children(self.render_suggestions(look, cx))
    }

    /// The places suggested for what has been typed, under the address.
    fn render_suggestions(
        &self,
        look: Palette,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let suggestions = self.suggestions();
        if suggestions.is_empty() {
            return None;
        }
        let chosen = self.address_draft.as_ref().and_then(|draft| draft.chosen);
        let rows = suggestions.into_iter().enumerate().map(|(at, visit)| {
            let address = visited::bare(&visit.url).trim_end_matches('/').to_owned();
            let (first, second) = match visit.title.is_empty() {
                true => (address, String::new()),
                false => (visit.title.clone(), address),
            };
            let picture = self.site_picture(&visit.url, look);
            let url = visit.url;
            div()
                .id(("suggestion", at))
                .debug_selector(move || format!("suggestion-{at}"))
                .flex()
                .items_center()
                .gap(design::space::BASE)
                .mx(design::space::TIGHT)
                .px(design::space::BASE)
                .h(design::size::CONTROL)
                .rounded(design::radius::CONTROL)
                .text_size(design::text::BODY)
                .when(chosen == Some(at), |row| row.bg(look.hover))
                .hover(|style| style.bg(look.hover))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.navigate(this.active, url.clone(), false, window, cx);
                    this.stop_editing_address(window, cx);
                }))
                .child(div().flex_none().child(picture))
                .child(
                    div()
                        .flex_none()
                        .max_w(gpui::relative(0.6))
                        .truncate()
                        .text_color(look.text)
                        .child(first),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(look.dim)
                        .child(second),
                )
        });
        let panel = div()
            .id("suggestions")
            .occlude()
            .flex()
            .flex_col()
            .w_full()
            .py(design::space::TIGHT)
            .rounded(design::radius::CONTROL)
            .border_1()
            .border_color(look.edge)
            .bg(look.sheet)
            .shadow(look.shadow())
            .children(rows);
        Some(
            div()
                .absolute()
                .top(px(36.0))
                .left_0()
                .right_0()
                .child(gpui::deferred(panel).with_priority(1)),
        )
    }

    /// What is known about the site the page came from, dropping down from
    /// the mark at the start of the address.
    fn render_site_info(
        &self,
        look: Palette,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if !self.site_info_open {
            return None;
        }
        let tab = self.active_tab();
        let url = tab.display_url();
        let trust = trust_of(url);
        let (headline, colour, meaning) = match trust {
            Trust::Secure => (
                "Connection is secure",
                look.good,
                "What you send to this site and what it sends you is encrypted, and the \
                 site's certificate was checked: it is the site its address says it is.",
            ),
            Trust::NotSecure => (
                "Connection is not secure",
                look.warning,
                "This page came in the clear. Anyone between you and the site could have \
                 read it or changed it, and can read what you type into it. Do not enter \
                 passwords or card numbers here.",
            ),
            Trust::Local => (
                "This page is on this computer",
                look.text,
                "It did not come over the internet, so there is no connection to secure.",
            ),
        };
        let shown_by = match tab.app() {
            Some(_) => "The app platform: an app or document, in a sandboxed process.",
            None => "Chromium: a web page, in a sandboxed renderer.",
        };
        let fact = |name: &'static str, value: String| {
            div()
                .flex()
                .flex_col()
                .gap(design::space::TIGHT)
                .child(
                    div()
                        .text_size(design::text::SMALL)
                        .text_color(look.dim)
                        .child(name),
                )
                .child(
                    div()
                        .text_size(design::text::BODY)
                        .text_color(look.text)
                        .child(value),
                )
        };
        let panel = div()
            .id("site-info-panel")
            .debug_selector(|| "site-info-panel".into())
            .occlude()
            .flex()
            .flex_col()
            .gap(design::space::PANEL)
            .w(px(320.0))
            .p(design::space::PANEL)
            .rounded(design::radius::CONTROL)
            .border_1()
            .border_color(look.edge)
            .bg(look.sheet)
            .shadow(look.shadow())
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.site_info_open = false;
                this.site_info_closed = Some(std::time::Instant::now());
                cx.notify();
            }))
            .child(
                div()
                    .text_size(design::text::BODY)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(colour)
                    .child(headline),
            )
            .child(
                div()
                    .text_size(design::text::SMALL)
                    .text_color(look.dim)
                    .child(meaning),
            )
            .child(div().h(px(1.0)).bg(look.line))
            .child(fact("Site", site_of(url).to_owned()))
            .child(fact("Shown by", shown_by.to_owned()));
        Some(
            // Under the mark, its left edge on the field's.
            div().absolute().top(px(36.0)).left_0().child(
                gpui::deferred(
                    gpui::anchored()
                        .anchor(gpui::Anchor::TopLeft)
                        .snap_to_window_with_margin(px(8.0))
                        .child(design::motion::arriving("site-info-in", panel)),
                )
                .with_priority(1),
            ),
        )
    }

    /// What the menu button offers, dropping down from it over the page.
    fn render_menu(&self, look: Palette, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.menu_open {
            return None;
        }
        let item = |id: &'static str, label: &'static str, keys: &'static str| {
            MenuRow::new(id, label, look).keys(keys)
        };
        let rule = || design::rule(look).my(design::space::TIGHT);
        let close_then = |act: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, window, cx| {
                this.menu_open = false;
                act(this, window, cx);
                cx.notify();
            })
        };
        let zoom = (self.active_tab().zoom * 100.0).round();
        let panel =
            div()
                .id("menu-panel")
                .occlude()
                .flex()
                .flex_col()
                .w(px(248.0))
                .py(design::space::TIGHT)
                .rounded(design::radius::CONTROL)
                .border_1()
                .border_color(look.edge)
                .bg(look.sheet)
                .shadow(look.shadow())
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    this.menu_open = false;
                    this.menu_closed = Some(std::time::Instant::now());
                    cx.notify();
                }))
                .child(
                    item("menu-new-tab", "New tab", design::keys("⌘T", "Ctrl+T"))
                        .on_click(close_then(|this, window, cx| this.open_new_tab(window, cx))),
                )
                .child(rule())
                .child(
                    item("menu-find", "Find in page", design::keys("⌘F", "Ctrl+F"))
                        .on_click(close_then(|this, window, cx| this.open_find(window, cx))),
                )
                .child(
                    // Zooming leaves the menu open, to go on pressing.
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .mx(design::space::TIGHT)
                        .px(design::space::PANEL)
                        .h(design::size::CONTROL)
                        .text_size(design::text::BODY)
                        .text_color(look.text)
                        .child("Zoom")
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(design::space::TIGHT)
                                .child(self.menu_step("menu-zoom-out", Icon::Minus, look).on_click(
                                    cx.listener(|this, _, _, cx| this.zoom(Some(false), cx)),
                                ))
                                .child(
                                    div()
                                        .id("menu-zoom-reset")
                                        .w(px(48.0))
                                        .h(design::size::STEP)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(design::radius::CONTROL)
                                        .text_size(design::text::SMALL)
                                        .hover(|style| style.bg(look.hover))
                                        .on_click(cx.listener(|this, _, _, cx| this.zoom(None, cx)))
                                        .child(format!("{zoom}%")),
                                )
                                .child(self.menu_step("menu-zoom-in", Icon::Plus, look).on_click(
                                    cx.listener(|this, _, _, cx| this.zoom(Some(true), cx)),
                                )),
                        ),
                )
                .child(rule())
                .child(
                    item("menu-history", "History", design::keys("⌘Y", "Ctrl+H")).on_click(
                        close_then(|this, window, cx| {
                            this.show_sheet(sheet::Sheet::History, window, cx)
                        }),
                    ),
                )
                .child(
                    item(
                        "menu-bookmarks",
                        "Bookmarks",
                        design::keys("⌥⌘B", "Ctrl+Shift+O"),
                    )
                    .on_click(close_then(|this, window, cx| {
                        this.show_sheet(sheet::Sheet::Bookmarks, window, cx)
                    })),
                )
                .child(
                    item("menu-settings", "Settings", design::keys("⌘,", "Ctrl+,")).on_click(
                        close_then(|this, window, cx| {
                            this.show_sheet(sheet::Sheet::Settings, window, cx)
                        }),
                    ),
                )
                .child(
                    item(
                        "menu-glass",
                        if self.glass {
                            "Solid bar"
                        } else {
                            "See-through bar"
                        },
                        "",
                    )
                    .on_click(close_then(|this, _, cx| {
                        let glass = !this.prefs.borrow().glass();
                        this.prefs.borrow_mut().set_glass(glass);
                        cx.notify();
                    })),
                )
                .child(rule())
                .child(
                    item(
                        "menu-tools",
                        "Developer tools",
                        design::keys("⌥⌘I", "Ctrl+Shift+I"),
                    )
                    .on_click(close_then(|this, _, cx| this.toggle_devtools(cx))),
                );
        Some(
            // Under the button, its right edge on the button's.
            div().absolute().top(px(36.0)).right_0().child(
                gpui::deferred(
                    gpui::anchored()
                        .anchor(gpui::Anchor::TopRight)
                        .snap_to_window_with_margin(px(8.0))
                        .child(design::motion::arriving("menu-in", panel)),
                )
                .with_priority(1),
            ),
        )
    }

    /// One of the two small buttons that step the zoom in the menu.
    fn menu_step(&self, id: &'static str, icon: Icon, look: Palette) -> IconButton {
        IconButton::new(id, icon, look)
            .fit(Fit::Step)
            .label(if icon == Icon::Plus {
                "Zoom in"
            } else {
                "Zoom out"
            })
            .keys(if icon == Icon::Plus {
                design::keys("⌘+", "Ctrl++")
            } else {
                design::keys("⌘−", "Ctrl+−")
            })
    }

    /// A bar asking the user to answer the active tab's oldest permission request.
    fn render_permission_prompt(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let tab = self.active_tab();
        // Requests come from the engine's page, which an app covers.
        if tab.app().is_some() {
            return None;
        }
        let (_, permission) = tab.permission_requests.front()?;
        let wants = match permission {
            Permission::Location => "know your location",
            Permission::Notifications => "show notifications",
            Permission::Camera => "use your camera",
            Permission::Microphone => "use your microphone",
            Permission::Other => "use a feature that needs your permission",
        };
        let look = self.palette(cx);
        let answer =
            |id: &'static str, label: &'static str, allow: bool, cx: &mut Context<Self>| {
                Button::new(id, label, look)
                    .named(id)
                    .weight(if allow { Weight::Main } else { Weight::Plain })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.answer_permission_request(allow, cx);
                    }))
            };
        Some(
            Notice::new(format!("{} wants to {wants}.", tab.site()), look)
                .answer(answer("permission-block", "Block", false, cx))
                .answer(answer("permission-allow", "Allow", true, cx)),
        )
    }

    fn render_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let tab = self.active_tab();
        let weak = cx.weak_entity();
        if let Some(app) = tab.app_on_screen(cx) {
            // The app view handles its own input; focus stays in this
            // subtree so the shell's shortcuts keep working.
            let bounds_of = weak.clone();
            return div()
                .id(("app", tab.id as usize))
                .track_focus(&self.page_focus)
                .relative()
                .flex_1()
                .min_h_0()
                .min_w_0()
                // Keys pressed with the page focused, and nothing in it,
                // are the page's all the same: tab, copy, select all.
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        this.page_menu = None;
                        cx.notify();
                    }
                    let on_page = this.page_focus.is_focused(window);
                    if let Some(app) = this.active_tab().app().cloned() {
                        app.update(cx, |app, cx| app.key_around(event, on_page, window, cx));
                    }
                }))
                .child(
                    canvas(
                        move |bounds, window, cx| {
                            let _ = bounds_of
                                .update(cx, |this, _| this.set_page_bounds(bounds, window));
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size_full(),
                )
                .child(app.clone())
                .children(self.render_link_preview(cx))
                .children(self.render_page_menu(cx))
                .into_any_element();
        }

        // Mouse input is taken by an overlay painted above the page content.
        // A native view receives the mouse itself unless something above it
        // blocks it, and the overlay does, so input takes the same route
        // whether frames arrive as surfaces or as pixels.
        let input = div()
            .id("page-input")
            .absolute()
            .size_full()
            .occlude()
            .cursor(page_ui::cursor_style(tab.cursor))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, _| {
                let (x, y) = this.page_point(event.position, window);
                this.send(ToEngine::MouseMove { x, y });
            }))
            .on_hover(cx.listener(|this, hovered: &bool, _, _| {
                if !hovered {
                    this.send(ToEngine::MouseLeft);
                }
            }))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, window, _| {
                let scale = window.scale_factor();
                let delta = event.delta.pixel_delta(window.line_height());
                let (x, y) = this.page_point(event.position, window);
                this.send(ToEngine::Wheel {
                    x,
                    y,
                    dx: f64::from(f32::from(delta.x) * scale),
                    dy: f64::from(f32::from(delta.y) * scale),
                });
            }));
        let input = [MouseButton::Left, MouseButton::Middle, MouseButton::Right]
            .into_iter()
            .fold(input, |input, button| {
                input
                    .on_mouse_down(
                        button,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            this.on_page_mouse_button(event.position, button, true, window, cx)
                        }),
                    )
                    .on_mouse_up(
                        button,
                        cx.listener(move |this, event: &MouseUpEvent, window, cx| {
                            this.on_page_mouse_button(event.position, button, false, window, cx)
                        }),
                    )
            });

        #[cfg(target_os = "macos")]
        let surface_view = match &tab.surface_view {
            tab::SurfaceView::Showing { view, .. } => Some(view.clone()),
            _ => None,
        };
        #[cfg(not(target_os = "macos"))]
        let surface_view: Option<gpui::Empty> = None;

        div()
            // Keyed by tab, so one tab's element state never carries over to another.
            .id(("page", tab.id as usize))
            .track_focus(&self.page_focus)
            .relative()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .bg(rgb(0xffffff))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                this.on_page_key(&event.keystroke, true, cx)
            }))
            .on_key_up(cx.listener(|this, event: &KeyUpEvent, _, cx| {
                this.on_page_key(&event.keystroke, false, cx)
            }))
            // Reports the page's laid-out bounds, which decide the size the engine renders at.
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let _ = weak.update(cx, |this, _| this.set_page_bounds(bounds, window));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .when_some(tab.frame.clone(), |page, frame| {
                page.child(
                    img(frame)
                        .absolute()
                        .size_full()
                        .object_fit(ObjectFit::Fill),
                )
            })
            .when_some(surface_view, |page, view| {
                page.child(div().absolute().size_full().child(view))
            })
            .child(input)
            .children(self.render_link_preview(cx))
            .children(self.render_page_menu(cx))
            .children(self.render_new_tab(cx))
            .children(self.render_trouble(cx))
            .into_any_element()
    }
}

/// What LLDB's side wants of an app's view, which lives on the main thread.
enum FromLldb {
    Ask(
        platform_host::Question,
        std::sync::mpsc::Sender<platform_host::Answer>,
    ),
    Tell(platform_host::DebugCommand),
}

/// The app as LLDB's side reaches it: through its view.
struct LldbBridge {
    to_view: futures::channel::mpsc::UnboundedSender<FromLldb>,
    happened: std::sync::mpsc::Receiver<platform_render::remote::Happened>,
}

impl lldb_port::Target for LldbBridge {
    fn ask(&mut self, question: platform_host::Question) -> platform_host::Answer {
        let (answer, answered) = std::sync::mpsc::channel();
        let asked = self.to_view.unbounded_send(FromLldb::Ask(question, answer));
        // An app that does not answer in this long is not going to.
        let waited = answered.recv_timeout(std::time::Duration::from_secs(5));
        match (asked, waited) {
            (Ok(()), Ok(answer)) => answer,
            _ => platform_host::Answer::No,
        }
    }

    fn tell(&mut self, command: platform_host::DebugCommand) {
        let _ = self.to_view.unbounded_send(FromLldb::Tell(command));
    }

    fn happened(&mut self, wait: std::time::Duration) -> Option<platform_render::remote::Happened> {
        match self.happened.recv_timeout(wait) {
            Ok(happened) => Some(happened),
            // The view has gone, and the app with it.
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                Some(platform_render::remote::Happened::Stopped)
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
        }
    }
}

impl Render for Browser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_devtools(cx);
        self.dark = matches!(
            window.appearance(),
            gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
        );
        self.in_use = window.is_window_active();
        self.follow_page_colour(window, cx);
        // A glass bar needs a window that what is behind it shows through,
        // blurred; the window is solid otherwise.
        let glass = self.prefs.borrow().glass();
        if glass != self.glass {
            self.glass = glass;
            window.set_background_appearance(match glass {
                true => gpui::WindowBackgroundAppearance::Blurred,
                false => gpui::WindowBackgroundAppearance::Opaque,
            });
        }
        div()
            .flex()
            .flex_col()
            .size_full()
            .when(!glass, |root| root.bg(self.palette(cx).bar))
            .on_action(|_: &FocusNext, window, cx| window.focus_next(cx))
            .on_action(|_: &FocusPrevious, window, cx| window.focus_prev(cx))
            .on_action(cx.listener(|this, _: &FocusAddressBar, window, cx| {
                this.focus_address_bar(window, cx);
            }))
            .on_action(cx.listener(|this, _: &Reload, window, cx| {
                this.travel(Travel::Reload, window, cx);
            }))
            .on_action(cx.listener(|this, _: &StopLoading, _, cx| this.stop_loading(cx)))
            .on_action(cx.listener(|this, _: &GoBack, window, cx| {
                this.travel(Travel::Back, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GoForward, window, cx| {
                this.travel(Travel::Forward, window, cx);
            }))
            .on_action(cx.listener(|this, _: &NewTab, window, cx| this.open_new_tab(window, cx)))
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| this.zoom(Some(true), cx)))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| this.zoom(Some(false), cx)))
            .on_action(cx.listener(|this, _: &ZoomReset, _, cx| this.zoom(None, cx)))
            .on_action(cx.listener(|this, _: &Find, window, cx| this.open_find(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleDevTools, _, cx| this.toggle_devtools(cx)))
            .on_action(cx.listener(|this, _: &FindNext, _, cx| this.find(Some(true), cx)))
            .on_action(cx.listener(|this, _: &FindPrevious, _, cx| this.find(Some(false), cx)))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                this.close_tab(this.active, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ReopenTab, window, cx| this.reopen_tab(window, cx)))
            .on_action(cx.listener(|this, _: &ShowHistory, window, cx| {
                this.show_sheet(sheet::Sheet::History, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowBookmarks, window, cx| {
                this.show_sheet(sheet::Sheet::Bookmarks, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowSettings, window, cx| {
                this.show_sheet(sheet::Sheet::Settings, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleBookmark, _, cx| this.toggle_bookmark(cx)))
            .on_action(
                cx.listener(|this, _: &SelectTab1, window, cx| this.activate_tab(0, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SelectTab2, window, cx| this.activate_tab(1, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SelectTab3, window, cx| this.activate_tab(2, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SelectTab4, window, cx| this.activate_tab(3, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SelectTab5, window, cx| this.activate_tab(4, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SelectTab6, window, cx| this.activate_tab(5, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SelectTab7, window, cx| this.activate_tab(6, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SelectTab8, window, cx| this.activate_tab(7, window, cx)),
            )
            .on_action(cx.listener(|this, _: &LastTab, window, cx| {
                this.activate_tab(this.tabs.len() - 1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &NextTab, window, cx| this.step_tab(true, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousTab, window, cx| {
                this.step_tab(false, window, cx);
            }))
            // A page that fills the screen has it to itself.
            .when(!self.active_tab().fullscreen, |root| {
                root.child(self.render_bar(window, cx))
            })
            .children(self.render_find_bar(window, cx))
            .children(self.render_permission_prompt(cx))
            .child({
                // The page, and the developer tools on one side of it.
                let body = div().flex().flex_1().min_h_0().on_drag_move(cx.listener(
                    |this, event: &gpui::DragMoveEvent<ResizeTools>, _, cx| {
                        this.resize_tools(event.event.position, event.bounds, cx);
                    },
                ));
                // The history, bookmarks or settings stand in the page's place.
                let page = match self.render_sheet(window, cx) {
                    Some(sheet) => sheet.into_any_element(),
                    None => self.render_page(cx),
                };
                let tools = self.render_devtools(cx);
                match self.dock {
                    Dock::Top => body.flex_col().children(tools).child(page),
                    Dock::Left => body.flex_row().children(tools).child(page),
                    Dock::Right => body.flex_row().child(page).children(tools),
                    Dock::Bottom | Dock::Window => body.flex_col().child(page).children(tools),
                }
            })
            .children(self.render_downloads(cx))
            .children(design::frame::edges(window))
    }
}

/// Where the developer tools sit.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Dock {
    Bottom,
    Top,
    Left,
    Right,
    /// In a window of their own.
    Window,
}

impl Dock {
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "bottom" => Self::Bottom,
            "top" => Self::Top,
            "left" => Self::Left,
            "right" => Self::Right,
            "window" => Self::Window,
            _ => return None,
        })
    }
}

/// How big the tools are when their edge is dragged to `pointer`, inside
/// `within`, which holds them and the page. Both keep enough to be used.
fn tools_size(dock: Dock, pointer: Point<Pixels>, within: Bounds<Pixels>) -> Option<Pixels> {
    const LEAST: Pixels = px(120.0);
    let (size, room) = match dock {
        Dock::Bottom => (within.bottom() - pointer.y, within.size.height),
        Dock::Top => (pointer.y - within.top(), within.size.height),
        Dock::Right => (within.right() - pointer.x, within.size.width),
        Dock::Left => (pointer.x - within.left(), within.size.width),
        Dock::Window => return None,
    };
    Some(size.min(room - LEAST).max(LEAST))
}

/// What is dragged to resize the developer tools: the edge between them and
/// the page.
struct ResizeTools;

/// The window the developer tools sit in when they are not beside the page.
struct ToolsWindow {
    tools: gpui::Entity<DevTools>,
    browser: gpui::WeakEntity<Browser>,
}

impl Render for ToolsWindow {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let look = Palette::of_system(matches!(
            window.appearance(),
            gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
        ));
        let browser = self.browser.clone();
        // Where the system draws no title bar there is one here.
        let title_bar =
            design::frame::title_bar("Developer tools", window, look, move |window, cx| {
                let _ = browser.update(cx, |browser, cx| browser.tools_window_closed(cx));
                window.remove_window();
            });
        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(look.bar)
            .children(title_bar)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(self.tools.clone())
                    .child(dock_buttons(Dock::Window, look, self.browser.clone())),
            )
            .children(design::frame::edges(window))
    }
}

/// The buttons at the end of the tools' first row: one for each place the
/// tools can sit, and one to close them.
fn dock_buttons(
    current: Dock,
    look: Palette,
    browser: gpui::WeakEntity<Browser>,
) -> impl IntoElement {
    // Each is a small picture of a window with the tools' side filled in.
    let picture = |dock: Dock, lit: bool| {
        let ink = if lit { look.text } else { look.dim };
        let frame = div()
            .relative()
            .w(px(14.0))
            .h(px(11.0))
            .border_1()
            .border_color(ink)
            .rounded(design::radius::MARK);
        let fill = div().absolute().bg(ink);
        match dock {
            Dock::Bottom => frame.child(fill.bottom_0().left_0().w_full().h(px(3.0))),
            Dock::Top => frame.child(fill.top_0().left_0().w_full().h(px(3.0))),
            Dock::Left => frame.child(fill.left_0().top_0().h_full().w(px(4.0))),
            Dock::Right => frame.child(fill.right_0().top_0().h_full().w(px(4.0))),
            // A window in front of another.
            Dock::Window => div()
                .relative()
                .w(px(14.0))
                .h(px(11.0))
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .w(px(10.0))
                        .h(px(8.0))
                        .border_1()
                        .border_color(ink)
                        .rounded(design::radius::MARK),
                )
                .child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .w(px(10.0))
                        .h(px(8.0))
                        .border_1()
                        .border_color(ink)
                        .rounded(design::radius::MARK)
                        .bg(look.pill),
                ),
        }
    };
    let button = |id: &'static str| {
        div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .w(px(24.0))
            .h(px(20.0))
            .rounded(design::radius::MARK)
            .hover(move |style| style.bg(look.hover))
    };
    let places = [
        ("dock-left", Dock::Left),
        ("dock-bottom", Dock::Bottom),
        ("dock-top", Dock::Top),
        ("dock-right", Dock::Right),
        ("dock-window", Dock::Window),
    ]
    .map(|(id, dock)| {
        let browser = browser.clone();
        button(id)
            .when(dock == current, |button| button.bg(look.pill))
            .on_click(move |_, _, cx| {
                let _ = browser.update(cx, |this, cx| this.set_dock(dock, cx));
            })
            .child(picture(dock, dock == current))
    });
    div()
        .absolute()
        .top(px(4.0))
        .right(px(4.0))
        .flex()
        .items_center()
        .gap(px(1.0))
        .children(places)
        .child(
            button("tools-close")
                .on_click(move |_, _, cx| {
                    let _ = browser.update(cx, |this, cx| {
                        if this.devtools_open {
                            this.toggle_devtools(cx);
                        }
                    });
                })
                .child(design::Glyph::new(Icon::Close, look.dim).small()),
        )
}

/// How much of a glass bar is the page's tint; the rest is what is behind
/// the window.
const GLASS: f32 = 0.78;

/// The colours of the browser's own interface, over one page.
type Palette = design::Theme;

/// How a page at `url` came, as the address bar says it.
fn trust_of(url: &str) -> Trust {
    let Some((scheme, rest)) = url.split_once("://") else {
        return Trust::Local;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    // Without the port, and without the brackets of an IPv6 address.
    let name = match host.strip_prefix('[') {
        Some(bracketed) => bracketed.split(']').next().unwrap_or(bracketed),
        None => host.rsplit_once(':').map_or(host, |(name, _)| name),
    };
    let here = name == "localhost"
        || name.ends_with(".localhost")
        || name == "::1"
        || name.starts_with("127.");
    match scheme {
        "https" => Trust::Secure,
        "http" if !here => Trust::NotSecure,
        _ => Trust::Local,
    }
}

/// An address as the bar shows it: the site, and the rest of it.
fn site_and_rest(url: &str) -> (String, String) {
    let Some((_, rest)) = url.split_once("://") else {
        return (url.to_owned(), String::new());
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (site, rest) = rest.split_at(end);
    // A bare `/` says nothing.
    let rest = if rest == "/" { "" } else { rest };
    (site.to_owned(), rest.to_owned())
}

/// The site a URL names: its host, with a port if it gives one.
fn site_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split(['/', '?', '#']).next().unwrap_or(rest)
}

/// Where what is typed in the address bar is looked up when it is not an
/// address.
const SEARCH_URL: &str = "https://www.google.com/search?q=";

/// Whether what was typed, having no scheme, reads as the address of a
/// site and not as words to look up: one word, whose host is a name with a
/// dot in it, `localhost`, or a number address.
fn is_address(input: &str) -> bool {
    if input.contains(char::is_whitespace) {
        return false;
    }
    let host = input.split(['/', '?', '#']).next().unwrap_or(input);
    if host.starts_with('[') {
        return host.contains(']');
    }
    // A port is digits; anything else after a colon is not an address.
    let name = match host.rsplit_once(':') {
        Some((name, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => name,
        Some(_) => return false,
        None => host,
    };
    let well_formed = !name.is_empty()
        && name
            .split('.')
            .all(|part| !part.is_empty() && part.chars().all(|c| c.is_alphanumeric() || c == '-'));
    // A last part that is all digits is only right in a number address.
    let last = name.rsplit('.').next().unwrap_or(name);
    let number_address =
        name.split('.').count() == 4 && name.split('.').all(|part| part.parse::<u8>().is_ok());
    well_formed
        && (name == "localhost"
            || number_address
            || (name.contains('.') && !last.bytes().all(|b| b.is_ascii_digit())))
}

/// Turns what was typed in the address bar into a URL to load: the address
/// it gives, or a search for it. Empty input gives an empty string.
fn normalize_address(input: &str) -> String {
    address_or_search(input, SEARCH_URL)
}

/// The address of a search for `words` by the searcher at `search_url`.
fn search_for(words: &str, search_url: &str) -> String {
    let mut search = search_url.to_owned();
    for byte in words.trim().bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                search.push(byte as char);
            }
            b' ' => search.push('+'),
            _ => search.push_str(&format!("%{byte:02X}")),
        }
    }
    search
}

/// As [`normalize_address`], searching with the searcher at `search_url`.
fn address_or_search(input: &str, search_url: &str) -> String {
    let input = input.trim();
    if input.is_empty()
        || input.contains("://")
        || input.starts_with("about:")
        || input.starts_with("data:")
    {
        return input.to_owned();
    }
    if !is_address(input) {
        return search_for(input, search_url);
    }
    let here =
        input.starts_with("localhost") || input.starts_with("127.") || input.starts_with("[::1]");
    match here {
        true => format!("http://{input}"),
        false => format!("https://{input}"),
    }
}

/// Maps a GPUI keystroke to the protocol's key, or `None` for keys the page
/// does not receive yet.
fn engine_key(keystroke: &Keystroke) -> Option<engine_ipc::Key> {
    use engine_ipc::{Key, NamedKey};
    let named = match keystroke.key.as_str() {
        "enter" => NamedKey::Enter,
        "tab" => NamedKey::Tab,
        "backspace" => NamedKey::Backspace,
        "delete" => NamedKey::Delete,
        "escape" => NamedKey::Escape,
        "left" => NamedKey::ArrowLeft,
        "right" => NamedKey::ArrowRight,
        "up" => NamedKey::ArrowUp,
        "down" => NamedKey::ArrowDown,
        "home" => NamedKey::Home,
        "end" => NamedKey::End,
        "pageup" => NamedKey::PageUp,
        "pagedown" => NamedKey::PageDown,
        // With control held a key types nothing, and is known by its name.
        letter => {
            let typed = keystroke.key_char.clone();
            let named = || (letter.chars().count() == 1).then(|| letter.to_owned());
            return typed.or_else(named).map(Key::Character);
        }
    };
    Some(Key::Named(named))
}

fn bind_keys(cx: &mut App) {
    /// A key with the command key on a Mac, and with control elsewhere.
    macro_rules! command {
        ($key:literal) => {
            if cfg!(target_os = "macos") {
                concat!("cmd-", $key)
            } else {
                concat!("ctrl-", $key)
            }
        };
    }
    cx.bind_keys([
        KeyBinding::new(command!("l"), FocusAddressBar, None),
        KeyBinding::new("tab", FocusNext, Some("Bar")),
        KeyBinding::new("shift-tab", FocusPrevious, Some("Bar")),
        KeyBinding::new(command!("r"), Reload, None),
        KeyBinding::new(command!("."), StopLoading, None),
        KeyBinding::new(command!("t"), NewTab, None),
        KeyBinding::new(command!("w"), CloseTab, None),
        KeyBinding::new(command!("shift-t"), ReopenTab, None),
        KeyBinding::new(command!("n"), NewWindow, None),
        KeyBinding::new(command!(","), ShowSettings, None),
        KeyBinding::new(command!("d"), ToggleBookmark, None),
        KeyBinding::new(command!("1"), SelectTab1, None),
        KeyBinding::new(command!("2"), SelectTab2, None),
        KeyBinding::new(command!("3"), SelectTab3, None),
        KeyBinding::new(command!("4"), SelectTab4, None),
        KeyBinding::new(command!("5"), SelectTab5, None),
        KeyBinding::new(command!("6"), SelectTab6, None),
        KeyBinding::new(command!("7"), SelectTab7, None),
        KeyBinding::new(command!("8"), SelectTab8, None),
        KeyBinding::new(command!("9"), LastTab, None),
        KeyBinding::new("ctrl-tab", NextTab, None),
        KeyBinding::new("ctrl-shift-tab", PreviousTab, None),
        KeyBinding::new(command!("="), ZoomIn, None),
        KeyBinding::new(command!("+"), ZoomIn, None),
        KeyBinding::new(command!("-"), ZoomOut, None),
        KeyBinding::new(command!("0"), ZoomReset, None),
        KeyBinding::new(command!("f"), Find, None),
        KeyBinding::new(command!("g"), FindNext, None),
        KeyBinding::new(command!("shift-g"), FindPrevious, None),
        KeyBinding::new(command!("q"), Quit, None),
    ]);
    // Where the systems have habits of their own.
    if cfg!(target_os = "macos") {
        cx.bind_keys([
            KeyBinding::new("cmd-[", GoBack, None),
            KeyBinding::new("cmd-]", GoForward, None),
            KeyBinding::new("cmd-y", ShowHistory, None),
            KeyBinding::new("cmd-alt-b", ShowBookmarks, None),
            KeyBinding::new("cmd-shift-]", NextTab, None),
            KeyBinding::new("cmd-shift-[", PreviousTab, None),
            KeyBinding::new("cmd-alt-i", ToggleDevTools, None),
        ]);
    } else {
        cx.bind_keys([
            KeyBinding::new("alt-left", GoBack, None),
            KeyBinding::new("alt-right", GoForward, None),
            KeyBinding::new("ctrl-h", ShowHistory, None),
            KeyBinding::new("ctrl-shift-o", ShowBookmarks, None),
            KeyBinding::new("ctrl-pagedown", NextTab, None),
            KeyBinding::new("ctrl-pageup", PreviousTab, None),
            KeyBinding::new("ctrl-shift-i", ToggleDevTools, None),
            KeyBinding::new("f12", ToggleDevTools, None),
            KeyBinding::new("f5", Reload, None),
        ]);
    }
}

/// What the browser's windows share.
struct Shared {
    visited: Rc<RefCell<visited::Visited>>,
    icons: Rc<RefCell<icons::Icons>>,
    prefs: Rc<RefCell<prefs::Prefs>>,
    /// Where the first window's tabs are written down.
    session: Option<std::path::PathBuf>,
}

impl gpui::Global for Shared {}

/// Opens a browser window: the `first`, which does what the command line
/// says and opens last time's tabs, or another, which starts empty.
fn open_window(first: bool, cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(1100.0), px(750.0)), cx);
    // A window after the first sits a little down and across from it.
    let bounds = match first {
        true => bounds,
        false => Bounds::new(bounds.origin + gpui::point(px(32.0), px(32.0)), bounds.size),
    };
    cx.open_window(
        // The tab strip sits in the title bar's place.
        design::frame::without_title_bar(WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            app_id: Some("cambrian".into()),
            #[cfg(target_os = "linux")]
            icon: app_icon::for_windows(),
            ..Default::default()
        }),
        move |window, cx| {
            let fetch: Fetcher = Arc::new(fetch::fetch);
            // An address on the command line opens instead of the home
            // page, and `--devtools` starts with the developer tools open.
            // The first window; one opened later starts empty.
            let (flags, addresses): (Vec<String>, Vec<String>) = std::env::args()
                .skip(1)
                .filter(|_| first)
                .partition(|argument| argument.starts_with("--"));
            let (visited, icons, prefs, session) = {
                let shared = cx.global::<Shared>();
                (
                    shared.visited.clone(),
                    shared.icons.clone(),
                    shared.prefs.clone(),
                    shared.session.clone().filter(|_| first),
                )
            };
            // With no address given, the tabs open last time open again.
            let restored = match addresses.is_empty() {
                true => session.as_deref().and_then(session::load),
                false => None,
            };
            let start_url = match (addresses.first(), &restored) {
                (Some(address), _) => normalize_address(address),
                (None, Some((urls, _))) => urls[0].clone(),
                (None, None) if first => prefs.borrow().home().to_owned(),
                (None, None) => NEW_TAB_URL.to_owned(),
            };
            cx.new(|cx| {
                let spawn_engine = Box::new(Engine::spawn);
                // `--break=share` or `--break=lib.rs:46` holds every app
                // being debugged there, from its start on.
                let breaks = flags
                    .iter()
                    .filter_map(|flag| flag.strip_prefix("--break="))
                    .map(str::to_owned)
                    .collect();
                // `--profile` has every app profiled from its start until
                // it is stopped in the tools; `--profile=2` for that many
                // seconds, to see what starting takes.
                let profile = flags.iter().find_map(|flag| {
                    let rest = flag.strip_prefix("--profile")?;
                    match rest.strip_prefix('=') {
                        Some(seconds) => {
                            let seconds = seconds.parse::<f32>().ok()?;
                            let seconds = seconds.clamp(0.1, 600.0);
                            Some(Some(std::time::Duration::from_secs_f32(seconds)))
                        }
                        None => rest.is_empty().then_some(None),
                    }
                });
                // `--fault="api/ 503"`, `--fault=storage-full` and the
                // like make things go wrong for every origin from the start.
                let faults = flags
                    .iter()
                    .filter_map(|flag| flag.strip_prefix("--fault="))
                    .map(str::to_owned)
                    .collect();
                // `--throttle=slow-4g` holds what every tab's pages fetch to
                // a slower network from the start.
                for given in flags
                    .iter()
                    .filter_map(|flag| flag.strip_prefix("--throttle="))
                {
                    match platform_render::network::Speed::named(given) {
                        Ok(speed) => platform_render::network::start_at(Some(speed)),
                        Err(why) => eprintln!("--throttle={given}: {why}"),
                    }
                }
                let start_app = start_apps_in_processes(breaks, profile, faults);
                let mut browser =
                    Browser::new(spawn_engine, fetch, start_app, start_url, window, cx);
                browser.visited = visited;
                browser.icons = icons;
                browser.prefs = prefs;
                if let Some((urls, active)) = &restored {
                    browser.restore(urls, *active, window, cx);
                }
                // A run started on an address leaves last time's tabs as
                // they were, to open again another time.
                browser.session_file = session.filter(|_| addresses.is_empty());
                if !first {
                    browser.focus_address_bar(window, cx);
                }
                // `--web-tools` opens Chromium's own tools on the first
                // web page, once it is there to open them on.
                browser.web_tools_wanted = flags.iter().any(|flag| flag == "--web-tools");
                // `--debug-port=9229` opens the debugging port on this
                // computer (`--debug-port=0` on any port that is free).
                let port = flags
                    .iter()
                    .find_map(|flag| flag.strip_prefix("--debug-port=")?.parse().ok());
                if let Some(port) = port {
                    browser.open_debug_port(port, cx);
                }
                // `--devtools=network` opens them on the requests, and
                // `--devtools=console` on what the app says.
                let tools = flags.iter().find_map(|flag| {
                    let rest = flag.strip_prefix("--devtools")?;
                    rest.is_empty().then_some("").or(rest.strip_prefix('='))
                });
                browser.devtools_open = tools.is_some();
                // `--dock=right` (or `left`, `top`, `window`) says
                // where the tools start, and `--menu` opens the menu.
                let dock = flags
                    .iter()
                    .find_map(|flag| Dock::named(flag.strip_prefix("--dock=")?));
                if let Some(dock) = dock {
                    browser.set_dock(dock, cx);
                }
                // `--debug` starts every app to be debugged, as the tools'
                // Debugger pane does for one tab.
                browser.debug_apps = flags.iter().any(|flag| flag == "--debug");
                // `--at-commit=3` shows the first page as it was after its
                // third commit, once it has made a fourth.
                browser.at_commit = flags
                    .iter()
                    .find_map(|flag| flag.strip_prefix("--at-commit=")?.parse().ok());
                // `--watch=FILE` starts each app again from where it is
                // whenever the file changes: an app's own file, while it
                // is being worked on.
                let watched = flags.iter().find_map(|flag| flag.strip_prefix("--watch="));
                if let Some(path) = watched.map(std::path::PathBuf::from) {
                    let changed = |path: &std::path::Path| {
                        let file = std::fs::metadata(path).ok()?;
                        Some((file.modified().ok()?, file.len()))
                    };
                    cx.spawn(async move |this, cx| {
                        let mut seen = changed(&path);
                        loop {
                            let wait = std::time::Duration::from_millis(400);
                            cx.background_executor().timer(wait).await;
                            let now = changed(&path);
                            // A file that is gone is being written anew.
                            if now.is_none() || now == seen {
                                continue;
                            }
                            seen = now;
                            let told = this.update(cx, |this, cx| this.start_apps_again(cx));
                            if told.is_err() {
                                break;
                            }
                        }
                    })
                    .detach();
                }
                browser.menu_open = flags.iter().any(|flag| flag == "--menu");
                browser.site_info_open = flags.iter().any(|flag| flag == "--site-info");
                // `--sheet=history` (or `bookmarks`, `settings`) starts on
                // that screen.
                let sheet = flags.iter().find_map(|flag| {
                    Some(match flag.strip_prefix("--sheet=")? {
                        "history" => sheet::Sheet::History,
                        "bookmarks" => sheet::Sheet::Bookmarks,
                        "settings" => sheet::Sheet::Settings,
                        _ => return None,
                    })
                });
                if let Some(sheet) = sheet {
                    browser.show_sheet(sheet, window, cx);
                }
                // `--page-menu` starts with a page's menu open, as if a
                // link had been pressed on, and a file listed as saved.
                if flags.iter().any(|flag| flag == "--page-menu") {
                    browser.page_menu = Some(tab::PageMenu {
                        x: 160.0,
                        y: 120.0,
                        link: Some(HOME_URL.to_owned()),
                        image: None,
                        selection: String::new(),
                        editable: false,
                    });
                    browser.note_download(tab::Download {
                        id: 0,
                        path: "/tmp/example.pdf".into(),
                        received: 1_400_000,
                        total: Some(2_000_000),
                        state: engine_ipc::DownloadState::Arriving,
                    });
                }
                if flags.iter().any(|flag| flag == "--edit-address") {
                    browser.focus_address_bar(window, cx);
                }
                if let Some(pane) = tools.filter(|pane| !pane.is_empty()) {
                    browser.sync_devtools(cx);
                    if let Some(tools) = &browser.devtools {
                        tools.update(cx, |tools, cx| tools.show_pane(pane, cx));
                    }
                }
                // What the Tree pane is to start with: `--inspect=TEXT`
                // selects the first node that TEXT finds, `--show-as=`
                // shows it `hovered`, `pressed` or `focused`, `--draw-to=N`
                // draws the first N commands of it if it is a surface,
                // `--change="background #ffcc00"` changes it, and
                // `--page-size=390x844` (or `phone`, `tablet`, `laptop`)
                // gives the page that much room.
                let flag = |name: &str| flags.iter().find_map(|flag| flag.strip_prefix(name));
                if tools.is_some() {
                    browser.sync_devtools(cx);
                }
                if let Some(tools) = browser.devtools.clone().filter(|_| tools.is_some()) {
                    tools.update(cx, |tools, cx| {
                        if let Some(state) = flag("--show-as=") {
                            tools.show_node_as(state);
                        }
                        if let Some(count) = flag("--draw-to=").and_then(|count| count.parse().ok())
                        {
                            tools.draw_node_to(count);
                        }
                        if let Some(typed) = flag("--change=") {
                            tools.change_node(typed);
                        }
                        if let Some(query) = flag("--inspect=") {
                            tools.find_node(query, cx);
                        }
                        // `--tab-order` numbers what the tab key stops at.
                        if flags.iter().any(|flag| flag == "--tab-order") {
                            tools.show_tab_order(true, cx);
                        }
                        if let Some(size) = flag("--page-size=") {
                            tools.set_page_size(size, cx);
                        }
                    });
                }
                browser
            })
        },
    )
    .detach_and_log_err(cx);
    cx.activate(true);
}

fn main() {
    if std::env::args().any(|argument| argument == "--version") {
        // `packaging/package.sh` names the release it builds.
        let version = option_env!("CAMBRIAN_VERSION").filter(|version| !version.is_empty());
        println!("cambrian {}", version.unwrap_or("development build"));
        return;
    }
    application()
        .with_assets(design::Assets)
        .run(|cx: &mut App| {
            #[cfg(target_os = "macos")]
            app_icon::show();
            bind_keys(cx);
            cx.on_action(|_: &Quit, cx| cx.quit());
            // Closing the browser's window ends the app, though the developer
            // tools may still have a window of their own.
            cx.on_window_closed(|cx, _| {
                let browsers = cx
                    .windows()
                    .into_iter()
                    .filter(|window| window.downcast::<Browser>().is_some())
                    .count();
                if browsers == 0 {
                    cx.quit();
                }
            })
            .detach();

            // Where the user has been is kept beside the origins' stores, and
            // so is the list of tabs to open again.
            let directory = broker::default_storage_directory()
                .and_then(|storage| storage.parent().map(std::path::Path::to_owned));
            let visited = match &directory {
                Some(directory) => visited::Visited::load(directory.join("history")),
                None => visited::Visited::default(),
            };
            let prefs = match &directory {
                Some(directory) => prefs::Prefs::load(directory.join("settings")),
                None => prefs::Prefs::default(),
            };
            let icons = match &directory {
                Some(directory) => icons::Icons::at(directory.join("icons")),
                None => icons::Icons::default(),
            };
            cx.set_global(Shared {
                visited: Rc::new(RefCell::new(visited)),
                icons: Rc::new(RefCell::new(icons)),
                prefs: Rc::new(RefCell::new(prefs)),
                session: directory.map(|directory| directory.join("session")),
            });
            cx.on_action(|_: &NewWindow, cx| open_window(false, cx));
            open_window(true, cx);
            cx.activate(true);
        });
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::mpsc::Receiver;

    use engine_ipc::FromEngine;
    use futures::channel::mpsc::{UnboundedSender, unbounded};
    use gpui::{Entity, Modifiers, ScrollDelta, TestAppContext, VisualTestContext, point};

    use super::*;

    #[test]
    fn address_gets_a_scheme_when_it_has_none() {
        assert_eq!(normalize_address(" example.org "), "https://example.org");
        assert_eq!(
            normalize_address("localhost:8000/x"),
            "http://localhost:8000/x"
        );
        assert_eq!(
            normalize_address("http://example.org/"),
            "http://example.org/"
        );
        assert_eq!(normalize_address("about:blank"), "about:blank");
        assert_eq!(normalize_address("   "), "");
        assert_eq!(
            normalize_address("example.org:8080/a b"),
            SEARCH_URL.to_owned() + "example.org%3A8080%2Fa+b"
        );
        for address in [
            "example.org:8080/a?b=c",
            "192.168.1.20",
            "[::1]:8000",
            "sub.example.co.uk/x#y",
        ] {
            assert!(is_address(address), "{address}");
        }
        assert_eq!(
            normalize_address("127.0.0.1:8765/x"),
            "http://127.0.0.1:8765/x"
        );
    }

    #[gpui::test]
    fn the_address_is_edited_where_the_caret_is(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        let text = |harness: &mut Harness| {
            harness.browser.read_with(harness.cx, |browser, _| {
                let draft = browser.address_draft.as_ref().expect("editing");
                (
                    draft.edit.text().to_owned(),
                    draft.edit.selected_text().to_owned(),
                )
            })
        };
        // Focusing selects the address, so typing replaces it.
        harness.cx.simulate_keystrokes("secondary-l");
        assert_eq!(
            text(&mut harness),
            (HOME_URL.to_owned(), HOME_URL.to_owned())
        );
        harness.cx.simulate_input("exmple.org");
        harness.cx.simulate_keystrokes("home right right");
        harness.cx.simulate_input("a");
        assert_eq!(text(&mut harness).0, "example.org");
        // Words are selected and removed with the keys for it.
        harness
            .cx
            .simulate_keystrokes(if cfg!(target_os = "macos") {
                "end shift-alt-left"
            } else {
                "end shift-ctrl-left"
            });
        assert_eq!(text(&mut harness).1, "org");
        harness.cx.simulate_keystrokes("backspace");
        harness.cx.simulate_input("com");
        // Copied and pasted through the clipboard.
        harness
            .cx
            .simulate_keystrokes("secondary-a secondary-c end secondary-v");
        assert_eq!(text(&mut harness).0, "example.comexample.com");
        harness.cx.simulate_keystrokes("secondary-a backspace");
        harness.cx.simulate_input("example.com");
        harness.cx.simulate_keystrokes("enter");
        assert_eq!(harness.tabs(), (vec!["https://example.com".to_owned()], 0));
    }

    #[gpui::test]
    fn places_visited_are_suggested_for_what_is_typed(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        let go = |harness: &mut Harness, address: &str| {
            harness.cx.simulate_keystrokes("secondary-l");
            harness.cx.simulate_input(address);
            harness.cx.simulate_keystrokes("enter");
            harness.cx.run_until_parked();
        };
        let suggested = |harness: &mut Harness| {
            harness.browser.read_with(harness.cx, |browser, _| {
                let urls: Vec<String> = browser
                    .suggestions()
                    .into_iter()
                    .map(|visit| visit.url)
                    .collect();
                urls
            })
        };
        go(&mut harness, "example.org/one");
        harness.engine_says(
            0,
            FromEngine::TitleChanged {
                title: Some("The first page".into()),
            },
        );
        go(&mut harness, "example.org/two");
        harness.engine_says(0, FromEngine::Ready);

        // Nothing is suggested for the page's own address, before typing.
        harness.cx.simulate_keystrokes("secondary-l");
        assert_eq!(suggested(&mut harness), [""; 0]);
        // By its title as well as its address.
        harness.cx.simulate_input("first");
        assert_eq!(suggested(&mut harness), ["https://example.org/one"]);
        assert!(harness.cx.debug_bounds("suggestion-0").is_some());
        // Chosen with the arrow, enter goes there and not to what was typed.
        harness.cx.simulate_keystrokes("down enter");
        harness.cx.run_until_parked();
        assert_eq!(harness.tabs().0, ["https://example.org/one"]);
        assert!(harness.cx.debug_bounds("suggestion-0").is_none());

        // A press on one goes there too.
        harness.cx.simulate_keystrokes("secondary-l");
        harness.cx.simulate_input("exam");
        assert_eq!(suggested(&mut harness).len(), 2);
        let row = harness.cx.debug_bounds("suggestion-1").expect("a row");
        let there = suggested(&mut harness)[1].clone();
        harness
            .cx
            .simulate_click(row.center(), Modifiers::default());
        harness.cx.run_until_parked();
        assert_eq!(harness.tabs().0, [there]);
    }

    #[gpui::test]
    fn a_page_that_is_loading_can_be_stopped(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.sent(0);
        let started = FromEngine::LoadStatus {
            status: engine_ipc::LoadStatus::Started,
        };
        // The reload button is the stop button while the page loads.
        harness.engine_says(0, started.clone());
        let button = harness.cx.debug_bounds("reload").expect("the button");
        harness
            .cx
            .simulate_click(button.center(), Modifiers::default());
        assert_eq!(harness.sent(0), [ToEngine::Stop]);
        // Once stopped it reloads again.
        harness
            .cx
            .simulate_click(button.center(), Modifiers::default());
        assert_eq!(harness.sent(0), [ToEngine::Reload]);
        // The shortcut does it too, and only when there is something to stop.
        harness.engine_says(0, started);
        harness.cx.dispatch_action(StopLoading);
        harness.cx.dispatch_action(StopLoading);
        assert_eq!(harness.sent(0), [ToEngine::Stop]);
    }

    #[gpui::test]
    fn a_page_has_a_menu_for_what_was_pressed_on(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.sent(0);
        let on_a_link = FromEngine::ContextMenu {
            x: 40.0,
            y: 30.0,
            link: Some("https://example.org/next".into()),
            image: None,
            selection: String::new(),
            editable: false,
        };
        harness.engine_says(0, on_a_link.clone());
        // The link opens in a tab behind the one showing.
        let row = harness.cx.debug_bounds("page-menu-OpenLink").expect("row");
        harness
            .cx
            .simulate_click(row.center(), Modifiers::default());
        harness.cx.run_until_parked();
        let (tabs, active) = harness.tabs();
        assert_eq!(tabs[1], "https://example.org/next");
        assert_eq!(active, 0);
        assert!(harness.cx.debug_bounds("page-menu").is_none());

        // Its address can be copied instead.
        harness.engine_says(0, on_a_link);
        let row = harness.cx.debug_bounds("page-menu-CopyLink").expect("row");
        harness
            .cx
            .simulate_click(row.center(), Modifiers::default());
        let copied = harness
            .cx
            .read_from_clipboard()
            .and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some("https://example.org/next"));

        // In a field, the menu edits; what it does is the engine's to do.
        harness.sent(0);
        let in_a_field = FromEngine::ContextMenu {
            x: 40.0,
            y: 30.0,
            link: None,
            image: None,
            selection: String::new(),
            editable: true,
        };
        harness.engine_says(0, in_a_field);
        assert!(harness.cx.debug_bounds("page-menu-OpenLink").is_none());
        let paste = harness
            .cx
            .debug_bounds("page-menu-Edit(Paste)")
            .expect("row");
        harness
            .cx
            .simulate_click(paste.center(), Modifiers::default());
        let edit = ToEngine::Edit {
            action: engine_ipc::Edit::Paste,
        };
        assert!(harness.sent(0).contains(&edit));
    }

    #[gpui::test]
    fn chromiums_own_tools_are_asked_for_on_what_was_pressed(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.sent(0);
        let pressed = FromEngine::ContextMenu {
            x: 40.0,
            y: 30.0,
            link: None,
            image: None,
            selection: String::new(),
            editable: false,
        };
        harness.engine_says(0, pressed);
        let row = harness
            .cx
            .debug_bounds("page-menu-InspectElement")
            .expect("row");
        harness
            .cx
            .simulate_click(row.center(), Modifiers::default());
        let asked = ToEngine::ShowDevTools {
            at: Some((40.0, 30.0)),
        };
        assert_eq!(harness.sent(0), [asked]);

        // And from the browser's own tools, which have nothing of their
        // own to show of a web page but its requests.
        harness.cx.dispatch_action(ToggleDevTools);
        let tools = harness.browser.read_with(harness.cx, |browser, _| {
            browser.devtools.clone().expect("tools")
        });
        tools.update(harness.cx, |_, cx| cx.emit(platform_render::WebToolsWanted));
        harness.cx.run_until_parked();
        // (The page has less room with the tools open, and is told.)
        assert!(
            harness
                .sent(0)
                .contains(&ToEngine::ShowDevTools { at: None })
        );
    }

    #[gpui::test]
    fn the_debugging_port_is_shut_unless_asked_for_and_speaks_for_the_tab_in_front(
        cx: &mut TestAppContext,
    ) {
        let harness = Harness::new(cx);
        let answer = harness.browser.update(harness.cx, |browser, cx| {
            assert!(browser.debug_port.is_none());
            browser.answer_debug_port("status", cx)
        });
        // The tab in front shows a web page: there is nothing to debug.
        assert!(answer.contains("\"ok\":false"), "{answer}");
        assert!(answer.contains("web page"), "{answer}");
        // Nor anything for LLDB to look into, and no port is opened for it.
        let answer = harness.browser.update(harness.cx, |browser, cx| {
            browser.answer_debug_port("lldb", cx)
        });
        assert!(answer.contains("\"ok\":false"), "{answer}");
        let busy = harness.browser.read_with(harness.cx, |browser, _| {
            browser.lldb_busy.load(std::sync::atomic::Ordering::SeqCst)
        });
        assert!(!busy);
    }

    #[test]
    fn a_menu_offers_what_suits_what_was_pressed_on() {
        use page_ui::{MenuAct, menu_rows};
        let menu = |link: bool, selection: &str, editable| tab::PageMenu {
            x: 0.0,
            y: 0.0,
            link: link.then(|| "https://example.org/".to_owned()),
            image: None,
            selection: selection.to_owned(),
            editable,
        };
        let acts = |menu: &tab::PageMenu| -> Vec<MenuAct> {
            menu_rows(menu, (true, false))
                .into_iter()
                .flatten()
                .filter(|row| row.2)
                .map(|row| row.0)
                .collect()
        };
        // On nothing in particular: moving about. Forward has nowhere to go.
        assert_eq!(
            acts(&menu(false, "", false)),
            [
                MenuAct::Back,
                MenuAct::Reload,
                MenuAct::Inspect,
                MenuAct::InspectElement
            ]
        );
        assert_eq!(
            acts(&menu(false, "some words", false)),
            [
                MenuAct::Edit(engine_ipc::Edit::Copy),
                MenuAct::Search,
                MenuAct::Inspect,
                MenuAct::InspectElement
            ]
        );
        // With nothing selected in a field there is nothing to cut or copy.
        assert_eq!(
            acts(&menu(false, "", true)),
            [
                MenuAct::Edit(engine_ipc::Edit::Paste),
                MenuAct::Edit(engine_ipc::Edit::SelectAll),
                MenuAct::Inspect,
                MenuAct::InspectElement
            ]
        );
        assert_eq!(
            acts(&menu(true, "", false))[..2],
            [MenuAct::OpenLink, MenuAct::CopyLink]
        );
    }

    #[gpui::test]
    fn a_link_pressed_with_the_command_key_opens_behind(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.sent(0);
        harness.engine_says(
            0,
            FromEngine::Status {
                text: "https://example.org/aside".into(),
            },
        );
        // Where it goes is shown while the pointer is over it.
        assert!(harness.cx.debug_bounds("link-preview").is_some());
        let middle = harness.page_bounds().center();
        let modifiers = harness.cx.update(|_, cx| Modifiers::secondary_key(cx));
        harness.cx.simulate_click(middle, modifiers);
        harness.cx.run_until_parked();
        let (tabs, active) = harness.tabs();
        assert_eq!(tabs[1], "https://example.org/aside");
        assert_eq!(active, 0);
        // The page heard nothing of the press.
        let pressed = |command: &ToEngine| matches!(command, ToEngine::MouseButton { .. });
        assert!(!harness.sent(0).iter().any(pressed));
    }

    #[gpui::test]
    fn a_web_page_is_searched_by_its_engine(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.sent(0);
        harness.cx.simulate_keystrokes("secondary-f");
        harness.cx.simulate_input("ab");
        let find = |query: &str, next| ToEngine::Find {
            query: query.into(),
            forward: true,
            next,
        };
        // (The find bar takes room from the page, which is told its new size.)
        let mut sent = harness.sent(0);
        sent.retain(|command| !matches!(command, ToEngine::Resize { .. }));
        assert_eq!(sent, [find("a", false), find("ab", false)]);
        harness.engine_says(
            0,
            FromEngine::Found {
                matches: 7,
                current: 2,
            },
        );
        let found = harness
            .browser
            .read_with(harness.cx, |browser, _| browser.active_tab().found);
        assert_eq!(found, (7, 2));
        harness.cx.simulate_keystrokes("enter");
        assert_eq!(harness.sent(0), [find("ab", true)]);
        harness.cx.simulate_keystrokes("escape");
        assert!(harness.sent(0).contains(&ToEngine::StopFind));
    }

    #[gpui::test]
    fn files_being_saved_are_listed_under_the_page(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        let news = |received, state| FromEngine::Download {
            id: 4,
            path: "/Users/someone/Downloads/report.pdf".into(),
            received,
            total: Some(2_000_000),
            state,
        };
        assert!(harness.cx.debug_bounds("downloads").is_none());
        harness.engine_says(0, news(500_000, engine_ipc::DownloadState::Arriving));
        harness.engine_says(0, news(2_000_000, engine_ipc::DownloadState::Complete));
        assert!(harness.cx.debug_bounds("download-4").is_some());
        let (count, said) = harness.browser.read_with(harness.cx, |browser, _| {
            (
                browser.downloads.len(),
                page_ui::progress(&browser.downloads[0]),
            )
        });
        assert_eq!((count, said.as_str()), (1, "2.0 MB"));
        let close = harness.cx.debug_bounds("downloads-close").expect("button");
        harness
            .cx
            .simulate_click(close.center(), Modifiers::default());
        assert!(harness.cx.debug_bounds("downloads").is_none());
    }

    #[gpui::test]
    fn a_page_that_fills_the_screen_has_no_bar_over_it(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.sent(0);
        assert!(harness.cx.debug_bounds("reload").is_some());
        harness.engine_says(0, FromEngine::Fullscreen { on: true });
        assert!(harness.cx.debug_bounds("reload").is_none());
        // Escape asks the page to come out of it.
        harness.cx.simulate_keystrokes("escape");
        assert!(harness.sent(0).contains(&ToEngine::ExitFullscreen));
        harness.engine_says(0, FromEngine::Fullscreen { on: false });
        assert!(harness.cx.debug_bounds("reload").is_some());
    }

    #[gpui::test]
    fn tabs_are_chosen_by_number_moved_and_brought_back(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        let open = |harness: &mut Harness, address: &str| {
            harness.cx.simulate_keystrokes("secondary-t");
            harness.cx.simulate_input(address);
            harness.cx.simulate_keystrokes("enter");
            harness.cx.run_until_parked();
        };
        open(&mut harness, "example.org/b");
        open(&mut harness, "example.org/c");
        let urls = |harness: &mut Harness| -> (Vec<String>, usize) {
            let (tabs, active) = harness.tabs();
            let short = |url: &String| url.rsplit('/').next().unwrap_or_default().to_owned();
            (tabs.iter().map(short).collect(), active)
        };
        assert_eq!(urls(&mut harness).1, 2);
        harness.cx.simulate_keystrokes("secondary-1");
        assert_eq!(urls(&mut harness).1, 0);
        harness.cx.simulate_keystrokes("secondary-9");
        assert_eq!(urls(&mut harness).1, 2);
        // A number past the last tab does nothing.
        harness.cx.simulate_keystrokes("secondary-7");
        assert_eq!(urls(&mut harness).1, 2);

        // The last tab moved to the front is still the one showing.
        harness
            .browser
            .update_in(harness.cx, |browser, window, cx| {
                let last = browser.tabs[2].id;
                browser.move_tab(last, 0, window, cx);
            });
        let (order, active) = urls(&mut harness);
        assert_eq!((&order[0][..], &order[2][..], active), ("c", "b", 0));

        // Closed, it comes back with the shortcut, and only once.
        harness.cx.simulate_keystrokes("secondary-w");
        assert_eq!(urls(&mut harness).0.len(), 2);
        harness.cx.simulate_keystrokes("secondary-shift-t");
        harness.cx.run_until_parked();
        let (order, active) = urls(&mut harness);
        assert_eq!((order.len(), &order[active][..]), (3, "c"));
        harness.cx.simulate_keystrokes("secondary-shift-t");
        assert_eq!(urls(&mut harness).0.len(), 3);
    }

    #[gpui::test]
    fn the_open_tabs_are_written_down_and_opened_again(cx: &mut TestAppContext) {
        let file = std::env::temp_dir().join(format!("browser-session-{}", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let mut harness = Harness::new(cx);
        harness.browser.update(harness.cx, |browser, _| {
            browser.session_file = Some(file.clone())
        });
        harness.cx.simulate_keystrokes("secondary-t");
        harness.cx.simulate_input("example.org/second");
        harness.cx.simulate_keystrokes("enter");
        harness.cx.run_until_parked();
        harness.cx.simulate_keystrokes("secondary-1");
        let (open, _) = harness.tabs();
        let kept = session::load(&file).expect("a session");
        assert_eq!(kept, (open.clone(), 0));

        // Another start opens them again, on the one that was showing.
        let mut next = Harness::new(cx);
        next.browser.update_in(next.cx, |browser, window, cx| {
            browser.navigate(0, kept.0[0].clone(), false, window, cx);
            browser.restore(&kept.0, 1, window, cx);
        });
        next.cx.run_until_parked();
        assert_eq!(next.tabs(), (open, 1));
        let _ = std::fs::remove_file(&file);

        // What is not a session opens nothing.
        assert_eq!(session::read(""), None);
        assert_eq!(session::read("0\n"), None);
        assert_eq!(
            session::read("9\nhttps://a.example/\n"),
            Some((vec!["https://a.example/".into()], 0))
        );
    }

    #[gpui::test]
    fn a_page_that_cannot_be_loaded_says_why_and_can_be_tried_again(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.sent(0);
        assert!(harness.cx.debug_bounds("trouble").is_none());
        harness.engine_says(
            0,
            FromEngine::LoadFailed {
                url: "https://nowhere.example/".into(),
                reason: "ERR_NAME_NOT_RESOLVED".into(),
            },
        );
        assert!(harness.cx.debug_bounds("trouble").is_some());
        let again = harness.cx.debug_bounds("try-again").expect("a button");
        harness
            .cx
            .simulate_click(again.center(), Modifiers::default());
        harness.cx.run_until_parked();
        let asked = ToEngine::Navigate {
            url: "https://nowhere.example/".into(),
        };
        assert!(harness.sent(0).contains(&asked));
        assert!(harness.cx.debug_bounds("trouble").is_none());

        let (heading, detail) = session::explain("ERR_NAME_NOT_RESOLVED", "nowhere.example");
        assert_eq!(heading, "This site can’t be found");
        assert!(detail.contains("nowhere.example"));
        assert_eq!(
            session::explain("ERR_CERT_DATE_INVALID", "a").0,
            "This connection is not private"
        );
    }

    #[gpui::test]
    fn the_history_is_listed_searched_and_forgotten(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        for address in ["example.org/apples", "example.org/pears"] {
            harness.cx.simulate_keystrokes("secondary-l");
            harness.cx.simulate_input(address);
            harness.cx.simulate_keystrokes("enter");
            harness.cx.run_until_parked();
            harness.engine_says(0, FromEngine::Ready);
        }
        harness.cx.simulate_keystrokes(HISTORY_KEY);
        assert!(harness.cx.debug_bounds("sheet").is_some());
        // The home page and both of these.
        assert!(harness.cx.debug_bounds("sheet-row-2").is_some());
        // Typing narrows the list.
        harness.cx.simulate_input("pears");
        assert!(harness.cx.debug_bounds("sheet-row-0").is_some());
        assert!(harness.cx.debug_bounds("sheet-row-1").is_none());
        // A press on a row goes there, and the page is back.
        let row = harness.cx.debug_bounds("sheet-row-0").expect("a row");
        harness
            .cx
            .simulate_click(row.center(), Modifiers::default());
        harness.cx.run_until_parked();
        assert_eq!(harness.tabs().0, ["https://example.org/pears"]);
        assert!(harness.cx.debug_bounds("sheet").is_none());

        // One visit can be forgotten, or all of them.
        harness.cx.simulate_keystrokes(HISTORY_KEY);
        let forget = harness.cx.debug_bounds("sheet-drop-0").expect("forget");
        harness
            .cx
            .simulate_click(forget.center(), Modifiers::default());
        let left = |harness: &mut Harness| {
            harness.browser.read_with(harness.cx, |browser, _| {
                browser.visited.borrow().latest().len()
            })
        };
        assert_eq!(left(&mut harness), 2);
        let clear = harness.cx.debug_bounds("history-clear").expect("clear");
        harness
            .cx
            .simulate_click(clear.center(), Modifiers::default());
        assert_eq!(left(&mut harness), 0);
        harness.cx.simulate_keystrokes("escape");
        assert!(harness.cx.debug_bounds("sheet").is_none());
    }

    #[gpui::test]
    fn a_page_is_marked_with_the_star_and_found_among_the_bookmarks(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        let star = harness.cx.debug_bounds("bookmark").expect("the star");
        harness
            .cx
            .simulate_click(star.center(), Modifiers::default());
        let marked = |harness: &mut Harness| {
            harness.browser.read_with(harness.cx, |browser, _| {
                browser.prefs.borrow().bookmarks().to_vec()
            })
        };
        assert_eq!(marked(&mut harness)[0].url, HOME_URL);
        // The shortcut takes the mark away again, and puts it back.
        harness.cx.simulate_keystrokes("secondary-d");
        assert!(marked(&mut harness).is_empty());
        harness.cx.simulate_keystrokes("secondary-d");

        harness.cx.simulate_keystrokes("secondary-l");
        harness.cx.simulate_input("example.org/elsewhere");
        harness.cx.simulate_keystrokes("enter");
        harness.cx.run_until_parked();
        harness.cx.simulate_keystrokes(BOOKMARKS_KEY);
        let row = harness.cx.debug_bounds("sheet-row-0").expect("a bookmark");
        harness
            .cx
            .simulate_click(row.center(), Modifiers::default());
        harness.cx.run_until_parked();
        assert_eq!(harness.tabs().0, [HOME_URL]);
    }

    #[gpui::test]
    fn settings_choose_the_home_page_and_who_searches(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.cx.simulate_keystrokes("secondary-,");
        // The field holds the home page; what is typed replaces it.
        harness.cx.simulate_keystrokes("secondary-a");
        harness.cx.simulate_input("example.org/start");
        harness.cx.simulate_keystrokes("enter");
        let duck = harness.cx.debug_bounds("searcher-1").expect("a searcher");
        harness
            .cx
            .simulate_click(duck.center(), Modifiers::default());
        harness.cx.simulate_keystrokes("escape");

        let home = harness.cx.debug_bounds("home").expect("the home button");
        harness
            .cx
            .simulate_click(home.center(), Modifiers::default());
        harness.cx.run_until_parked();
        assert_eq!(harness.tabs().0, ["https://example.org/start"]);

        harness.cx.simulate_keystrokes("secondary-l");
        harness.cx.simulate_input("two words");
        harness.cx.simulate_keystrokes("enter");
        harness.cx.run_until_parked();
        assert_eq!(harness.tabs().0, ["https://duckduckgo.com/?q=two+words"]);
    }

    #[gpui::test]
    fn a_site_keeps_the_size_it_was_given(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        let go = |harness: &mut Harness, address: &str| {
            harness.cx.simulate_keystrokes("secondary-l");
            harness.cx.simulate_input(address);
            harness.cx.simulate_keystrokes("enter");
            harness.cx.run_until_parked();
            harness.engine_says(0, FromEngine::Ready);
        };
        let zoom = |harness: &mut Harness| {
            harness
                .browser
                .read_with(harness.cx, |browser, _| browser.active_tab().zoom)
        };
        go(&mut harness, "big.example/one");
        harness.cx.simulate_keystrokes("secondary-=");
        assert_eq!(zoom(&mut harness), 1.1);
        // Another site is its usual size; back on the first, its own.
        go(&mut harness, "other.example/");
        assert_eq!(zoom(&mut harness), 1.0);
        harness.sent(0);
        go(&mut harness, "big.example/two");
        assert_eq!(zoom(&mut harness), 1.1);
        assert!(harness.sent(0).contains(&ToEngine::SetZoom { factor: 1.1 }));
    }

    #[gpui::test]
    fn an_app_has_the_menu_and_the_links_a_web_page_has(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.cx.simulate_keystrokes("secondary-l");
        harness.cx.simulate_input("apps.example/dir/a.wasm");
        harness.cx.simulate_keystrokes("enter");
        harness.cx.run_until_parked();
        let view = harness.browser.read_with(harness.cx, |browser, _| {
            browser.active_tab().app().expect("an app").clone()
        });
        // The menu is asked for on a link, written as the app wrote it.
        let at = harness.page_bounds().origin + point(px(50.0), px(40.0));
        view.update(harness.cx, |_, cx| {
            cx.emit(MenuAsked {
                at,
                link: Some("b.wasm".into()),
                selection: String::new(),
                editable: false,
            });
        });
        harness.cx.run_until_parked();
        let menu = harness
            .browser
            .read_with(harness.cx, |browser, _| browser.page_menu.clone())
            .expect("a menu");
        assert_eq!((menu.x, menu.y), (50.0, 40.0));
        assert_eq!(
            menu.link.as_deref(),
            Some("https://apps.example/dir/b.wasm")
        );
        let row = harness.cx.debug_bounds("page-menu-OpenLink").expect("row");
        harness
            .cx
            .simulate_click(row.center(), Modifiers::default());
        harness.cx.run_until_parked();
        let (tabs, active) = harness.tabs();
        assert_eq!(tabs[1], "https://apps.example/dir/b.wasm");
        assert_eq!(active, 0);

        // A link pressed with the command key opens behind as well.
        view.update(harness.cx, |_, cx| {
            cx.emit(LinkOpenedAside("/c.wasm".into()))
        });
        harness.cx.run_until_parked();
        let (tabs, active) = harness.tabs();
        assert_eq!(tabs[1], "https://apps.example/c.wasm");
        assert_eq!((tabs.len(), active), (3, 0));
    }

    #[test]
    fn what_is_not_an_address_is_searched_for() {
        let search = |words: &str| normalize_address(words);
        assert_eq!(search("rust"), SEARCH_URL.to_owned() + "rust");
        assert_eq!(
            search("how do browsers work?"),
            SEARCH_URL.to_owned() + "how+do+browsers+work%3F"
        );
        assert_eq!(
            search("c++ & café"),
            SEARCH_URL.to_owned() + "c%2B%2B+%26+caf%C3%A9"
        );
        // A number, a version and a sum are not sites.
        for words in ["3.14", "1.2.3", "what:this", "a..b", "node.js vs deno"] {
            assert!(search(words).starts_with(SEARCH_URL), "{words}");
        }
    }

    #[gpui::test]
    fn pressing_the_mark_in_the_address_says_what_it_means(cx: &mut TestAppContext) {
        let harness = Harness::new(cx);
        harness.cx.run_until_parked();
        assert!(harness.cx.debug_bounds("site-info-panel").is_none());
        let mark = harness.cx.debug_bounds("site-info").expect("a mark");
        harness
            .cx
            .simulate_click(mark.center(), Modifiers::default());
        assert!(harness.cx.debug_bounds("site-info-panel").is_some());
        // It did not start the address being edited.
        harness.browser.read_with(harness.cx, |browser, _| {
            assert!(browser.address_draft.is_none())
        });
        // A press anywhere else puts it away.
        harness
            .cx
            .simulate_click(point(px(600.0), px(400.0)), Modifiers::default());
        assert!(harness.cx.debug_bounds("site-info-panel").is_none());
    }

    const HISTORY_KEY: &str = design::keys("cmd-y", "ctrl-h");
    const BOOKMARKS_KEY: &str = design::keys("cmd-alt-b", "ctrl-shift-o");

    /// The shell's ends of one fake engine.
    struct FakeEngine {
        commands: Receiver<ToEngine>,
        events: UnboundedSender<EngineEvent>,
    }

    /// How an app was started, and from which session if from one.
    type Started = (Program, Option<platform_host::replay::Session>);

    /// A browser window whose tabs get fake engines, in the order the tabs were opened.
    struct Harness<'a> {
        browser: Entity<Browser>,
        cx: &'a mut VisualTestContext,
        engines: Rc<RefCell<Vec<FakeEngine>>>,
        /// Where to say what each app started so far does, oldest first.
        apps: Rc<RefCell<Vec<futures::channel::mpsc::UnboundedSender<platform_host::AppUpdate>>>>,
        /// How each app was started, and from which session if from one.
        starts: Rc<RefCell<Vec<Started>>>,
    }

    impl<'a> Harness<'a> {
        /// Opens the window; its first tab's engine has said it is ready.
        fn new(cx: &'a mut TestAppContext) -> Self {
            cx.update(bind_keys);
            let engines = Rc::new(RefCell::new(Vec::new()));
            let spawner: EngineSpawner = Box::new({
                let engines = engines.clone();
                move || {
                    let (engine, commands) = Engine::fake();
                    let (events, receiver) = unbounded();
                    engines.borrow_mut().push(FakeEngine { commands, events });
                    Ok((engine, receiver))
                }
            });
            // Anything on this host is an app.
            let fetch: Fetcher = Arc::new(|url, _| match url.contains("apps.example") {
                true => Content::App(Vec::new()),
                false => Content::Page,
            });
            // Apps here are views with nothing running behind them: a real
            // app runs on its own thread, outside the test's control.
            let apps = Rc::new(RefCell::new(Vec::new()));
            let starts = Rc::new(RefCell::new(Vec::new()));
            let start_app: AppStarter = Box::new({
                let apps = apps.clone();
                let starts = starts.clone();
                move |source, _, program, _, cx| {
                    let (sender, updates) = futures::channel::mpsc::unbounded();
                    apps.borrow_mut().push(sender);
                    let session = match source {
                        Source::Again(_, session) => Some(*session),
                        _ => None,
                    };
                    starts.borrow_mut().push((program, session));
                    let mut view = AppView::new(updates, Box::new(|_, _| {}), cx);
                    view.set_debugger(program == Program::AppDebugged, Box::new(|_| {}));
                    view
                }
            });
            let (browser, cx) = cx.add_window_view(|window, cx| {
                Browser::new(spawner, fetch, start_app, HOME_URL.into(), window, cx)
            });
            let mut harness = Self {
                browser,
                cx,
                engines,
                apps,
                starts,
            };
            harness.engine_says(0, FromEngine::Ready);
            harness
        }

        fn engine_says(&mut self, engine: usize, message: FromEngine) {
            self.engines.borrow()[engine]
                .events
                .unbounded_send(EngineEvent::Message(message, Vec::new()))
                .unwrap();
            self.cx.run_until_parked();
        }

        /// Commands sent to an engine since the last call.
        fn sent(&mut self, engine: usize) -> Vec<ToEngine> {
            self.cx.run_until_parked();
            self.engines.borrow()[engine].commands.try_iter().collect()
        }

        fn page_bounds(&mut self) -> Bounds<Pixels> {
            self.browser
                .read_with(self.cx, |browser, _| browser.page_bounds)
        }

        /// The URLs of the open tabs in strip order, and which one is active.
        fn tabs(&mut self) -> (Vec<String>, usize) {
            self.browser.read_with(self.cx, |browser, _| {
                (
                    browser
                        .tabs
                        .iter()
                        .map(|tab| tab.display_url().to_owned())
                        .collect(),
                    browser.active,
                )
            })
        }
    }

    #[gpui::test]
    fn sizes_the_engine_to_the_page_area_and_loads_the_home_page(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        let sent = harness.sent(0);
        let page = harness.page_bounds();
        let scale = harness.cx.update(|window, _| window.scale_factor());

        assert!(page.size.width > px(0.0) && page.size.height > px(0.0));
        assert!(sent.contains(&ToEngine::Resize {
            width: (f32::from(page.size.width) * scale).round() as u32,
            height: (f32::from(page.size.height) * scale).round() as u32,
            scale,
        }));
        assert!(sent.contains(&ToEngine::SetVisible { visible: true }));
        assert!(sent.contains(&ToEngine::Navigate {
            url: HOME_URL.into()
        }));
    }

    #[gpui::test]
    fn forwards_page_input_in_device_pixels_relative_to_the_page(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.sent(0);
        let page = harness.page_bounds();
        let scale = harness.cx.update(|window, _| window.scale_factor());
        let position = page.origin + point(px(10.0), px(20.0));
        let (x, y) = (10.0 * scale, 20.0 * scale);

        harness.cx.simulate_event(ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.0), px(-30.0))),
            ..Default::default()
        });
        assert_eq!(
            harness.sent(0),
            [ToEngine::Wheel {
                x,
                y,
                dx: 0.0,
                dy: f64::from(-30.0 * scale)
            }]
        );

        harness.cx.simulate_click(position, Modifiers::default());
        let button = engine_ipc::MouseButton::Primary;
        assert_eq!(
            harness.sent(0),
            [
                ToEngine::MouseButton {
                    x,
                    y,
                    button,
                    down: true
                },
                ToEngine::MouseButton {
                    x,
                    y,
                    button,
                    down: false
                },
            ]
        );
    }

    #[gpui::test]
    fn toolbar_clicks_do_not_reach_the_page(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.sent(0);
        let page = harness.page_bounds();
        // The far right of the toolbar's row, past the address bar's text.
        let in_toolbar = point(
            page.origin.x + page.size.width - px(4.0),
            page.origin.y - px(4.0),
        );

        harness.cx.simulate_click(in_toolbar, Modifiers::default());
        assert_eq!(harness.sent(0), []);
    }

    #[gpui::test]
    fn typing_in_the_address_bar_navigates_and_page_keys_go_to_the_engine(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.sent(0);

        // With the page focused, keys go to the engine. (The test window only
        // simulates the key going down.)
        harness.cx.simulate_keystrokes("down");
        let key = engine_ipc::Key::Named(engine_ipc::NamedKey::ArrowDown);
        let modifiers = engine_ipc::Modifiers::default();
        assert_eq!(
            harness.sent(0),
            [ToEngine::Key {
                key,
                down: true,
                modifiers
            }]
        );

        // Focusing the address bar selects the URL, so typing replaces it.
        harness.cx.simulate_keystrokes("secondary-l");
        harness.cx.simulate_input("example.org");
        assert_eq!(harness.sent(0), []);
        harness.cx.simulate_keystrokes("enter");
        assert_eq!(
            harness.sent(0),
            [ToEngine::Navigate {
                url: "https://example.org".into()
            }]
        );

        // The tab follows the page from there.
        harness.engine_says(
            0,
            FromEngine::UrlChanged {
                url: "https://example.org/".into(),
            },
        );
        assert_eq!(harness.tabs(), (vec!["https://example.org/".to_owned()], 0));
    }

    #[gpui::test]
    fn escape_abandons_an_address_edit(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.sent(0);

        harness.cx.simulate_keystrokes("secondary-l");
        harness.cx.simulate_input("elsewhere.example");
        harness.cx.simulate_keystrokes("escape");
        // Focus is back on the page: a key goes to the engine, and nothing navigated.
        harness.cx.simulate_keystrokes("down");
        let sent = harness.sent(0);
        assert!(matches!(sent[..], [ToEngine::Key { .. }]), "{sent:?}");
        assert_eq!(harness.tabs(), (vec![HOME_URL.to_owned()], 0));
    }

    #[gpui::test]
    fn each_tab_has_its_own_engine_and_only_the_active_one_is_visible(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.sent(0);

        // A new tab opens next to the active one, becomes active and hides the first.
        harness.cx.dispatch_action(NewTab);
        assert_eq!(
            harness.tabs(),
            (vec![HOME_URL.to_owned(), NEW_TAB_URL.to_owned()], 1)
        );
        assert_eq!(harness.sent(0), [ToEngine::SetVisible { visible: false }]);
        harness.engine_says(1, FromEngine::Ready);
        let sent = harness.sent(1);
        assert!(
            sent.contains(&ToEngine::SetVisible { visible: true }),
            "{sent:?}"
        );
        assert!(
            sent.contains(&ToEngine::Navigate {
                url: NEW_TAB_URL.into()
            }),
            "{sent:?}"
        );

        // A new tab starts in the address bar, and what is typed loads in that tab only.
        harness.cx.simulate_input("example.org");
        harness.cx.simulate_keystrokes("enter");
        assert_eq!(
            harness.sent(1),
            [ToEngine::Navigate {
                url: "https://example.org".into()
            }]
        );
        assert_eq!(harness.sent(0), []);

        // Switching back swaps which engine is visible and which gets input.
        harness.cx.dispatch_action(PreviousTab);
        assert_eq!(harness.sent(0), [ToEngine::SetVisible { visible: true }]);
        assert_eq!(harness.sent(1), [ToEngine::SetVisible { visible: false }]);
        harness.cx.dispatch_action(Reload);
        assert_eq!(harness.sent(0), [ToEngine::Reload]);
        assert_eq!(harness.sent(1), []);

        // A background tab's page state does not leak into the active tab.
        harness.engine_says(
            1,
            FromEngine::UrlChanged {
                url: "https://example.org/".into(),
            },
        );
        assert_eq!(
            harness.tabs(),
            (
                vec![HOME_URL.to_owned(), "https://example.org/".to_owned()],
                0
            )
        );
    }

    #[gpui::test]
    fn closing_a_tab_shuts_its_engine_down_and_activates_a_neighbour(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.cx.dispatch_action(NewTab);
        harness.engine_says(1, FromEngine::Ready);
        harness.sent(0);
        harness.sent(1);

        harness.cx.dispatch_action(CloseTab);
        assert_eq!(harness.tabs(), (vec![HOME_URL.to_owned()], 0));
        assert_eq!(harness.sent(1), [ToEngine::Shutdown]);
        assert_eq!(harness.sent(0), [ToEngine::SetVisible { visible: true }]);

        // Late messages from the closed tab's engine are ignored.
        harness.engine_says(
            1,
            FromEngine::UrlChanged {
                url: "https://late.example/".into(),
            },
        );
        assert_eq!(harness.tabs(), (vec![HOME_URL.to_owned()], 0));
    }

    #[gpui::test]
    fn the_tab_being_looked_at_closes_from_its_address_field(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        // With one tab there is nothing to press: it would close the window.
        assert!(harness.cx.debug_bounds("close-current-tab").is_none());

        harness.cx.dispatch_action(NewTab);
        harness.cx.run_until_parked();
        assert_eq!(harness.tabs().1, 1);
        let button = harness
            .cx
            .debug_bounds("close-current-tab")
            .expect("the current tab should have a close button");
        harness
            .cx
            .simulate_click(button.center(), Modifiers::default());
        assert_eq!(harness.tabs(), (vec![HOME_URL.to_owned()], 0));
        assert!(harness.cx.debug_bounds("close-current-tab").is_none());
    }

    #[gpui::test]
    fn a_page_asking_for_a_new_view_gets_a_new_tab(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.sent(0);

        harness.engine_says(
            0,
            FromEngine::OpenTab {
                url: "https://popup.example/".into(),
            },
        );
        assert_eq!(
            harness.tabs(),
            (
                vec![HOME_URL.to_owned(), "https://popup.example/".to_owned()],
                1
            )
        );
        harness.engine_says(1, FromEngine::Ready);
        assert!(harness.sent(1).contains(&ToEngine::Navigate {
            url: "https://popup.example/".into()
        }));
    }

    #[gpui::test]
    fn permission_requests_wait_for_the_user_and_are_answered_in_order(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.sent(0);

        harness.engine_says(
            0,
            FromEngine::PermissionRequest {
                id: 7,
                feature: Permission::Camera,
            },
        );
        harness.engine_says(
            0,
            FromEngine::PermissionRequest {
                id: 8,
                feature: Permission::Location,
            },
        );
        // Nothing is answered until the user chooses. (The prompt takes room
        // from the page, so the engine does hear about its new size.)
        let sent = harness.sent(0);
        assert!(
            sent.iter()
                .all(|command| matches!(command, ToEngine::Resize { .. })),
            "{sent:?}"
        );

        harness.browser.update(harness.cx, |browser, cx| {
            browser.answer_permission_request(false, cx)
        });
        assert_eq!(
            harness.sent(0),
            [ToEngine::PermissionResponse {
                id: 7,
                allow: false
            }]
        );
        harness.browser.update(harness.cx, |browser, cx| {
            browser.answer_permission_request(true, cx)
        });
        let sent = harness.sent(0);
        assert_eq!(sent[0], ToEngine::PermissionResponse { id: 8, allow: true });
        // With the prompt gone the page gets its room back.
        assert!(matches!(sent[1..], [ToEngine::Resize { .. }]), "{sent:?}");
    }

    #[gpui::test]
    fn a_url_that_serves_an_app_opens_in_the_app_platform_not_the_web_engine(
        cx: &mut TestAppContext,
    ) {
        let mut harness = Harness::new(cx);
        harness.sent(0);
        let app_url = "https://apps.example/counter.wasm";
        let showing_app = |harness: &mut Harness| {
            harness.browser.read_with(harness.cx, |browser, _| {
                browser.active_tab().app().is_some()
            })
        };

        harness.cx.simulate_keystrokes("secondary-l");
        harness.cx.simulate_input("apps.example/counter.wasm");
        harness.cx.simulate_keystrokes("enter");
        // The web engine is not asked to load it, and its page is taken off screen.
        let sent = harness.sent(0);
        assert!(
            sent.contains(&ToEngine::SetVisible { visible: false }),
            "{sent:?}"
        );
        assert!(
            !sent
                .iter()
                .any(|command| matches!(command, ToEngine::Navigate { .. })),
            "{sent:?}"
        );
        assert!(showing_app(&mut harness));
        assert_eq!(harness.tabs(), (vec![app_url.to_owned()], 0));
        let label = harness.browser.read_with(harness.cx, |browser, _| {
            browser.active_tab().label().to_owned()
        });
        assert_eq!(label, "counter.wasm");

        // The shell's shortcuts still work over an app. Reloading fetches the app again.
        harness.cx.dispatch_action(Reload);
        assert!(showing_app(&mut harness));
        assert!(!harness.sent(0).contains(&ToEngine::Reload));

        // Back returns to the page that was showing before, without reloading it.
        harness.cx.dispatch_action(GoBack);
        assert!(!showing_app(&mut harness));
        assert_eq!(harness.sent(0), [ToEngine::SetVisible { visible: true }]);
        assert_eq!(harness.tabs(), (vec![HOME_URL.to_owned()], 0));

        // And from a page, a page URL goes to the web engine as before.
        harness.cx.simulate_keystrokes("secondary-l");
        harness.cx.simulate_input("example.org");
        harness.cx.simulate_keystrokes("enter");
        assert_eq!(
            harness.sent(0),
            [ToEngine::Navigate {
                url: "https://example.org".into()
            }]
        );
    }

    #[gpui::test]
    fn a_tab_that_starts_on_an_app_has_nothing_to_go_back_to(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.engine_says(
            0,
            FromEngine::OpenTab {
                url: "https://apps.example/a.wasm".into(),
            },
        );
        harness.engine_says(1, FromEngine::Ready);
        let sent = harness.sent(1);
        assert!(
            !sent
                .iter()
                .any(|command| matches!(command, ToEngine::Navigate { .. })),
            "{sent:?}"
        );
        let can_go_back = harness
            .browser
            .read_with(harness.cx, |browser, _| browser.active_tab().can_go_back());
        assert!(!can_go_back);
    }

    #[gpui::test]
    fn the_tools_have_an_app_started_again_from_where_it_is_or_to_be_debugged(
        cx: &mut TestAppContext,
    ) {
        let mut harness = Harness::new(cx);
        harness.engine_says(
            0,
            FromEngine::OpenTab {
                url: "https://apps.example/a.wasm".into(),
            },
        );
        harness.engine_says(1, FromEngine::Ready);
        let view = |harness: &mut Harness| {
            harness.browser.read_with(harness.cx, |browser, _| {
                browser.active_tab().app().expect("an app").clone()
            })
        };
        assert_eq!(harness.starts.take(), [(Program::App, None)]);

        // Asked to start again, the app says what it has been told, and
        // the tab loads it again and starts it from that.
        let session = platform_host::replay::Session {
            url: "https://apps.example/a.wasm".into(),
            steps: vec![platform_host::replay::Step::new(
                platform_host::replay::Heard::Start,
            )],
        };
        let first = view(&mut harness);
        first.update(harness.cx, |view, cx| view.start_again(cx));
        let answer = platform_host::AppUpdate::Session(Some(Box::new(session.clone())));
        harness.apps.borrow()[0].unbounded_send(answer).unwrap();
        harness.cx.run_until_parked();
        assert_eq!(harness.starts.take(), [(Program::App, Some(session))]);
        assert!(view(&mut harness) != first);

        // Asked to debug it, the tab starts it again to be debugged, and
        // keeps doing so until asked otherwise.
        let second = view(&mut harness);
        second.update(harness.cx, |_, cx| cx.emit(DebugWanted(true)));
        harness.cx.run_until_parked();
        assert_eq!(harness.starts.take(), [(Program::AppDebugged, None)]);
        let third = view(&mut harness);
        third.update(harness.cx, |_, cx| cx.emit(DebugWanted(false)));
        harness.cx.run_until_parked();
        assert_eq!(harness.starts.take(), [(Program::App, None)]);
    }

    #[gpui::test]
    fn a_link_in_an_app_takes_its_tab_there_if_it_leads_to_the_web(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.engine_says(
            0,
            FromEngine::OpenTab {
                url: "https://apps.example/docs/a.wasm".into(),
            },
        );
        harness.engine_says(1, FromEngine::Ready);
        harness.sent(1);
        let follow = |harness: &mut Harness, link: &str| {
            let view = harness.browser.read_with(harness.cx, |browser, _| {
                browser.active_tab().app().expect("an app").clone()
            });
            view.update(harness.cx, |_, cx| cx.emit(LinkFollowed(link.into())));
            harness.cx.run_until_parked();
            harness.browser.read_with(harness.cx, |browser, _| {
                browser.active_tab().display_url().to_owned()
            })
        };

        // Links that lead nowhere a tab may go leave it where it is.
        for nowhere in ["javascript:alert(1)", "file:///etc/passwd", "#top", ""] {
            assert_eq!(
                follow(&mut harness, nowhere),
                "https://apps.example/docs/a.wasm"
            );
        }
        // To another app, relative to this one.
        assert_eq!(
            follow(&mut harness, "b.wasm"),
            "https://apps.example/docs/b.wasm"
        );
        // And out to a page, which the tab's engine loads.
        assert_eq!(
            follow(&mut harness, "https://example.org/page"),
            "https://example.org/page"
        );
        let sent = harness.sent(1);
        assert!(
            sent.iter().any(|command| matches!(
                command,
                ToEngine::Navigate { url } if url == "https://example.org/page"
            )),
            "{sent:?}"
        );
    }

    #[test]
    fn dragging_the_tools_edge_sizes_them_from_their_own_side() {
        let within = Bounds::new(point(px(0.0), px(40.0)), size(px(1000.0), px(700.0)));
        let at = point(px(300.0), px(240.0));
        assert_eq!(tools_size(Dock::Bottom, at, within), Some(px(500.0)));
        assert_eq!(tools_size(Dock::Top, at, within), Some(px(200.0)));
        assert_eq!(tools_size(Dock::Left, at, within), Some(px(300.0)));
        assert_eq!(tools_size(Dock::Right, at, within), Some(px(700.0)));
        assert_eq!(tools_size(Dock::Window, at, within), None);
        // Neither the tools nor the page can be squeezed out.
        let corner = point(px(5.0), px(45.0));
        assert_eq!(tools_size(Dock::Left, corner, within), Some(px(120.0)));
        assert_eq!(tools_size(Dock::Bottom, corner, within), Some(px(580.0)));
    }

    #[gpui::test]
    fn a_pinned_tab_goes_to_the_start_and_outlives_closing_the_others(cx: &mut TestAppContext) {
        let harness = Harness::new(cx);
        harness.cx.dispatch_action(NewTab);
        harness.cx.dispatch_action(NewTab);
        let ids = harness.browser.read_with(harness.cx, |browser, _| {
            browser.tabs.iter().map(|tab| tab.id).collect::<Vec<_>>()
        });
        // The last tab is showing. Pinning it puts it first, still showing.
        harness.browser.update(harness.cx, |browser, cx| {
            browser.pin_tab(ids[2], true, cx);
        });
        let (order, active) = harness.browser.read_with(harness.cx, |browser, _| {
            (
                browser.tabs.iter().map(|tab| tab.id).collect::<Vec<_>>(),
                browser.active,
            )
        });
        assert_eq!(order, [ids[2], ids[0], ids[1]]);
        assert_eq!(active, 0);

        // Closing the others of an unpinned tab leaves it and the pinned one.
        harness
            .browser
            .update_in(harness.cx, |browser, window, cx| {
                browser.close_other_tabs(ids[0], window, cx);
            });
        let order = harness.browser.read_with(harness.cx, |browser, _| {
            browser.tabs.iter().map(|tab| tab.id).collect::<Vec<_>>()
        });
        assert_eq!(order, [ids[2], ids[0]]);
    }

    #[gpui::test]
    fn the_colour_a_page_names_is_taken_until_it_goes_elsewhere(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        let named = |harness: &Harness| {
            harness
                .browser
                .read_with(harness.cx, |browser, _| browser.active_tab().page_colour())
        };
        harness.engine_says(
            0,
            FromEngine::PageColour {
                colour: Some((232, 85, 45)),
            },
        );
        assert_eq!(named(&harness), Some((232, 85, 45)));

        // Another page has not named that colour.
        harness.engine_says(
            0,
            FromEngine::UrlChanged {
                url: "https://elsewhere.example/".into(),
            },
        );
        assert_eq!(named(&harness), None);
    }

    #[gpui::test]
    fn a_new_tab_shows_the_browsers_own_page_until_it_goes_somewhere(cx: &mut TestAppContext) {
        let harness = Harness::new(cx);
        harness.cx.run_until_parked();
        let first = harness.browser.read_with(harness.cx, |browser, _| {
            browser.active_tab().display_url().to_owned()
        });
        assert!(harness.cx.debug_bounds("new-tab-page").is_none(), "{first}");
        harness.cx.dispatch_action(NewTab);
        harness.cx.run_until_parked();
        assert!(harness.cx.debug_bounds("new-tab-page").is_some());
        assert!(harness.cx.debug_bounds("new-tab-search").is_some());

        // Asked for a page, it gives way at once, before the page comes.
        harness
            .browser
            .update_in(harness.cx, |browser, window, cx| {
                browser.navigate(
                    browser.active,
                    "https://example.org/".into(),
                    false,
                    window,
                    cx,
                );
            });
        harness.cx.run_until_parked();
        let shown = harness.browser.read_with(harness.cx, |browser, _| {
            let tab = browser.active_tab();
            (
                tab.display_url().to_owned(),
                tab.error.clone(),
                browser.active,
            )
        });
        assert_eq!(shown.0, "https://example.org/", "{shown:?}");
        assert!(harness.cx.debug_bounds("new-tab-page").is_none());
    }

    #[gpui::test]
    fn a_tab_says_that_it_is_heard_and_can_be_silenced(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.engine_says(0, FromEngine::Ready);
        harness.sent(0);
        let said = |harness: &Harness| {
            harness
                .browser
                .read_with(harness.cx, |browser, _| browser.active_tab().sound())
        };
        assert_eq!(said(&harness), None);
        assert!(harness.cx.debug_bounds("tab-sound").is_none());

        harness.engine_says(0, FromEngine::Sound { playing: true });
        harness.cx.run_until_parked();
        assert_eq!(said(&harness), Some(design::Sound::Playing));
        assert!(harness.cx.debug_bounds("tab-sound").is_some());

        // Silenced, the engine is told, and the tab goes on saying so
        // after the page has stopped.
        harness.browser.update(harness.cx, |browser, cx| {
            let id = browser.active_tab().id;
            browser.mute_tab(id, true, cx);
        });
        assert_eq!(harness.sent(0), [ToEngine::SetMuted { muted: true }]);
        assert_eq!(said(&harness), Some(design::Sound::Muted));
        harness.engine_says(0, FromEngine::Sound { playing: false });
        assert_eq!(said(&harness), Some(design::Sound::Muted));

        harness.browser.update(harness.cx, |browser, cx| {
            let id = browser.active_tab().id;
            browser.mute_tab(id, false, cx);
        });
        assert_eq!(harness.sent(0), [ToEngine::SetMuted { muted: false }]);
        assert_eq!(said(&harness), None);
    }

    #[test]
    fn the_bar_says_how_a_page_came() {
        assert_eq!(trust_of("https://example.org/a"), Trust::Secure);
        assert_eq!(trust_of("http://example.org/a"), Trust::NotSecure);
        assert_eq!(trust_of("http://localhost:8000/a"), Trust::Local);
        assert_eq!(trust_of("http://127.0.0.1/"), Trust::Local);
        assert_eq!(trust_of("http://[::1]:8000/"), Trust::Local);
        assert_eq!(trust_of("http://localhost.example.org/"), Trust::NotSecure);
        assert_eq!(trust_of("about:blank"), Trust::Local);
    }

    #[test]
    fn the_bar_shows_the_site_apart_from_the_rest_of_the_address() {
        let parts = |url| {
            let (site, rest) = site_and_rest(url);
            format!("{site}|{rest}")
        };
        assert_eq!(parts("https://example.org/"), "example.org|");
        assert_eq!(
            parts("http://localhost:8000/a.page?slow"),
            "localhost:8000|/a.page?slow"
        );
        assert_eq!(parts("about:blank"), "about:blank|");
    }

    #[test]
    fn zoom_steps_up_and_down_and_stops_at_the_ends() {
        assert_eq!(zoom_step(1.0, true), 1.1);
        assert_eq!(zoom_step(1.0, false), 0.9);
        assert_eq!(zoom_step(3.0, true), 3.0);
        assert_eq!(zoom_step(0.5, false), 0.5);
        // From a size that is not one of the steps, to the nearest beyond it.
        assert_eq!(zoom_step(1.2, true), 1.25);
        assert_eq!(zoom_step(1.2, false), 1.1);
    }

    #[gpui::test]
    fn zoom_belongs_to_the_tab_and_reaches_its_engine(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.sent(0);
        let zooms = |harness: &mut Harness, engine: usize| -> Vec<f32> {
            let sent = harness.sent(engine);
            let factors = sent.iter().filter_map(|command| match command {
                ToEngine::SetZoom { factor } => Some(*factor),
                _ => None,
            });
            factors.collect()
        };
        harness.cx.dispatch_action(ZoomIn);
        harness.cx.dispatch_action(ZoomIn);
        harness.cx.dispatch_action(ZoomOut);
        assert_eq!(zooms(&mut harness, 0), [1.1, 1.25, 1.1]);

        // A new tab starts at its usual size, and the first keeps its own.
        harness.cx.dispatch_action(NewTab);
        harness.cx.dispatch_action(ZoomOut);
        assert_eq!(zooms(&mut harness, 1), [0.9]);
        harness.cx.dispatch_action(PreviousTab);
        harness.cx.dispatch_action(ZoomReset);
        assert_eq!(zooms(&mut harness, 0), [1.0]);
        assert_eq!(zooms(&mut harness, 1), [] as [f32; 0]);
    }

    #[gpui::test]
    fn developer_tools_follow_the_app_the_active_tab_shows(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        let looking_at = |harness: &mut Harness| {
            harness.cx.run_until_parked();
            harness.browser.read_with(harness.cx, |browser, cx| {
                let tools = browser.devtools.as_ref()?;
                Some(tools.read(cx).app()?.entity_id())
            })
        };
        let active_app = |harness: &mut Harness| {
            harness.browser.read_with(harness.cx, |browser, _| {
                browser.active_tab().app().map(|app| app.entity_id())
            })
        };

        // Open on a web page: nothing to look at yet.
        harness.cx.dispatch_action(ToggleDevTools);
        assert_eq!(looking_at(&mut harness), None);

        // A tab with an app: the tools look at it.
        harness.engine_says(
            0,
            FromEngine::OpenTab {
                url: "https://apps.example/a.wasm".into(),
            },
        );
        harness.engine_says(1, FromEngine::Ready);
        let app = active_app(&mut harness);
        assert!(app.is_some());
        assert_eq!(looking_at(&mut harness), app);

        // Back on the page they let go of it, and closing them does too.
        harness.cx.dispatch_action(PreviousTab);
        assert_eq!(looking_at(&mut harness), None);
        harness.cx.dispatch_action(NextTab);
        assert_eq!(looking_at(&mut harness), app);
        harness.cx.dispatch_action(ToggleDevTools);
        assert_eq!(looking_at(&mut harness), None);
    }

    #[gpui::test]
    fn a_tabs_requests_are_logged_and_the_log_starts_afresh_with_each_page(
        cx: &mut TestAppContext,
    ) {
        let mut harness = Harness::new(cx);
        let request = |url: &str, purpose: &str, navigation| FromEngine::Request {
            method: "GET".into(),
            url: url.into(),
            headers: vec![("accept".into(), "*/*".into())],
            purpose: purpose.into(),
            navigation,
        };
        let logged = |harness: &mut Harness| {
            harness.cx.run_until_parked();
            harness.browser.read_with(harness.cx, |browser, _| {
                let exchanges = browser.active_tab().network.exchanges();
                exchanges
                    .iter()
                    .map(|exchange| exchange.name().to_owned())
                    .collect::<Vec<_>>()
            })
        };

        // The page the browser sent the engine to, and what is in it.
        harness.engine_says(0, request(HOME_URL, "document", true));
        harness.engine_says(
            0,
            request("https://www.wikipedia.org/logo.png", "image", false),
        );
        assert_eq!(logged(&mut harness), ["www.wikipedia.org/", "logo.png"]);

        // The page goes somewhere by itself: a new page, a new log.
        harness.engine_says(
            0,
            request("https://www.wikipedia.org/blog/", "document", true),
        );
        harness.engine_says(
            0,
            request("https://www.wikipedia.org/blog.css", "style", false),
        );
        assert_eq!(logged(&mut harness), ["blog/", "blog.css"]);

        // So does going somewhere from the address bar, unless the log is
        // being kept.
        harness.cx.simulate_keystrokes("secondary-l");
        harness.cx.simulate_input("example.org");
        harness.cx.simulate_keystrokes("enter");
        assert_eq!(logged(&mut harness), [] as [&str; 0]);
        harness.engine_says(0, request("https://example.org/", "document", true));
        harness.browser.read_with(harness.cx, |browser, _| {
            browser.active_tab().network.set_preserve(true);
        });
        harness.engine_says(0, request("https://example.org/next", "document", true));
        assert_eq!(logged(&mut harness), ["example.org/", "next"]);

        // The tools show the active tab's log, web page or not.
        harness.cx.dispatch_action(ToggleDevTools);
        harness.cx.run_until_parked();
        let open = harness
            .browser
            .read_with(harness.cx, |browser, _| browser.devtools.is_some());
        assert!(open);
    }

    #[gpui::test]
    fn the_find_bar_searches_the_app_and_closes_with_escape(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.engine_says(
            0,
            FromEngine::OpenTab {
                url: "https://apps.example/a.wasm".into(),
            },
        );
        harness.engine_says(1, FromEngine::Ready);
        harness.sent(1);
        let bar = |harness: &mut Harness| {
            harness.browser.read_with(harness.cx, |browser, _| {
                browser
                    .find
                    .as_ref()
                    .map(|bar| (bar.query.clone(), bar.status))
            })
        };
        assert_eq!(bar(&mut harness), None);

        harness.cx.dispatch_action(Find);
        harness.cx.simulate_input("ab");
        harness.cx.simulate_keystrokes("backspace enter");
        // The app here shows nothing, so there is nothing to find.
        assert_eq!(bar(&mut harness), Some(("a".into(), FindStatus::default())));
        // What is typed goes to the bar, not to the page behind it, which
        // hears only that the bar has taken some of its room.
        let mut sent = harness.sent(1);
        sent.retain(|command| !matches!(command, ToEngine::Resize { .. }));
        assert_eq!(sent, []);

        harness.cx.simulate_keystrokes("escape");
        assert_eq!(bar(&mut harness), None);

        // Going to another tab closes it too.
        harness.cx.dispatch_action(Find);
        harness.cx.dispatch_action(PreviousTab);
        assert_eq!(bar(&mut harness), None);
    }

    #[gpui::test]
    fn a_page_stays_on_screen_until_the_next_page_of_its_site_has_drawn(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        let go = |harness: &mut Harness, address: &str| {
            harness.cx.simulate_keystrokes("secondary-l");
            harness.cx.simulate_input(address);
            harness.cx.simulate_keystrokes("enter");
            harness.cx.run_until_parked();
        };
        // The tab's app, and the one on screen.
        let views = |harness: &mut Harness| {
            harness.cx.run_until_parked();
            harness.browser.read_with(harness.cx, |browser, cx| {
                let tab = browser.active_tab();
                (
                    tab.app().expect("an app").entity_id(),
                    tab.app_on_screen(cx).expect("an app").entity_id(),
                )
            })
        };
        let draws = |harness: &mut Harness, app: usize| {
            harness.apps.borrow()[app]
                .unbounded_send(platform_host::AppUpdate::Commit(Vec::new()))
                .unwrap();
            harness.cx.run_until_parked();
        };

        // The first app has no page of its site before it to hold.
        go(&mut harness, "apps.example/a.wasm");
        let (a, on_screen) = views(&mut harness);
        assert_eq!(a, on_screen);
        draws(&mut harness, 0);

        // The next is the tab's app at once, and the first stays on screen
        // until the next has something to show.
        go(&mut harness, "apps.example/b.wasm");
        let (b, on_screen) = views(&mut harness);
        assert_ne!(a, b);
        assert_eq!(on_screen, a);
        draws(&mut harness, 1);
        assert_eq!(views(&mut harness), (b, b));

        // One that never draws does not keep the old page for ever.
        go(&mut harness, "apps.example/c.wasm");
        let (c, on_screen) = views(&mut harness);
        assert_eq!(on_screen, b);
        harness.cx.executor().advance_clock(HOLD_AT_MOST * 2);
        assert_eq!(views(&mut harness), (c, c));

        // Another site's page is never shown under this one's address.
        draws(&mut harness, 2);
        go(&mut harness, "other.apps.example/d.wasm");
        let (d, on_screen) = views(&mut harness);
        assert_eq!(d, on_screen);
    }

    #[gpui::test]
    fn back_and_forward_cover_apps_the_engine_never_went_to(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.sent(0);
        let go = |harness: &mut Harness, address: &str| {
            harness.cx.simulate_keystrokes("secondary-l");
            harness.cx.simulate_input(address);
            harness.cx.simulate_keystrokes("enter");
            harness.cx.run_until_parked();
        };
        let state = |harness: &mut Harness| {
            harness.cx.run_until_parked();
            harness.browser.read_with(harness.cx, |browser, _| {
                let tab = browser.active_tab();
                (
                    tab.display_url().to_owned(),
                    tab.app().is_some(),
                    tab.can_go_back(),
                    tab.can_go_forward(),
                )
            })
        };
        let (a, b) = ("https://apps.example/a.wasm", "https://apps.example/b.wasm");

        // From the first page to one app, and by its link to another.
        go(&mut harness, "apps.example/a.wasm");
        let view = harness.browser.read_with(harness.cx, |browser, _| {
            browser.active_tab().app().expect("an app").clone()
        });
        view.update(harness.cx, |_, cx| cx.emit(LinkFollowed("b.wasm".into())));
        assert_eq!(state(&mut harness), (b.to_owned(), true, true, false));

        // Back is the first app, not the page under both.
        harness.cx.dispatch_action(GoBack);
        assert_eq!(state(&mut harness), (a.to_owned(), true, true, true));
        harness.cx.dispatch_action(GoBack);
        assert_eq!(
            state(&mut harness),
            (HOME_URL.to_owned(), false, false, true)
        );
        harness.cx.dispatch_action(GoForward);
        harness.cx.dispatch_action(GoForward);
        assert_eq!(state(&mut harness), (b.to_owned(), true, true, false));
        // The engine was never moved: it only left the screen and came back.
        let sent = harness.sent(0);
        assert!(
            sent.iter()
                .all(|command| matches!(command, ToEngine::SetVisible { .. })),
            "{sent:?}"
        );
    }

    #[gpui::test]
    fn a_link_in_a_page_that_leads_to_an_app_opens_the_app(cx: &mut TestAppContext) {
        let mut harness = Harness::new(cx);
        harness.sent(0);
        let showing_app = |harness: &mut Harness| {
            harness.browser.read_with(harness.cx, |browser, _| {
                browser.active_tab().app().is_some()
            })
        };

        // The engine followed a link and found an app there.
        let url = "https://apps.example/linked.wasm";
        let at = |position, length, url: &str| FromEngine::HistoryChanged {
            position,
            length,
            url: url.into(),
        };
        harness.engine_says(0, at(0, 1, HOME_URL));
        harness.engine_says(0, at(1, 2, url));
        harness.engine_says(0, FromEngine::UrlChanged { url: url.into() });
        harness.engine_says(0, FromEngine::AppDocument { url: url.into() });
        assert!(showing_app(&mut harness));
        // The engine is taken off screen where it is. It is not asked to
        // load the app's URL again, nor moved: a linking page that redirects
        // would only send it straight back.
        assert_eq!(harness.sent(0), [ToEngine::SetVisible { visible: false }]);

        // Reloading the app leaves the engine alone too.
        harness.cx.dispatch_action(Reload);
        assert!(showing_app(&mut harness));
        assert_eq!(harness.sent(0), []);

        // Back leaves the app and takes the engine back to the linking page.
        harness.cx.dispatch_action(GoBack);
        assert!(!showing_app(&mut harness));
        let sent = harness.sent(0);
        assert!(sent.contains(&ToEngine::Traverse { delta: -1 }), "{sent:?}");
        assert!(
            sent.contains(&ToEngine::SetVisible { visible: true }),
            "{sent:?}"
        );
        harness.engine_says(0, at(0, 2, HOME_URL));

        // Forward shows the app again and takes the engine to its entry for
        // it. The engine finding the app there a second time opens nothing new.
        harness.cx.dispatch_action(GoForward);
        assert!(showing_app(&mut harness));
        let app = harness
            .browser
            .read_with(harness.cx, |browser, _| browser.active_tab().app().cloned());
        let sent = harness.sent(0);
        assert!(sent.contains(&ToEngine::Traverse { delta: 1 }), "{sent:?}");
        harness.engine_says(0, at(1, 2, url));
        harness.engine_says(0, FromEngine::AppDocument { url: url.into() });
        harness.cx.run_until_parked();
        let still = harness
            .browser
            .read_with(harness.cx, |browser, _| browser.active_tab().app().cloned());
        assert_eq!(app, still);
        harness.cx.dispatch_action(GoBack);
        assert!(!showing_app(&mut harness));
        harness.engine_says(0, at(0, 2, HOME_URL));
        harness.sent(0);

        // A page that only claims to be an app changes nothing.
        harness.engine_says(
            0,
            FromEngine::AppDocument {
                url: "https://liar.example/".into(),
            },
        );
        assert!(!showing_app(&mut harness));
        assert_eq!(harness.sent(0), []);
    }
}
