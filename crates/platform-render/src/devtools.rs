//! Developer tools for a tab: the tree of the app or document it shows,
//! node by node, a console of what the app said and what it and the browser
//! did to each other (`console_pane`), and the requests made for it
//! (`network_pane`).
//!
//! Everything shown here is what the browser already holds. The app is not
//! asked anything and cannot tell that it is being looked at.

use std::collections::HashSet;

use design::{Button, Glyph, Icon, Notice, Theme, Tone, radius, size, space, text};
use futures::StreamExt as _;
use gpui::{Context, Entity, Subscription, Task, Window, div, prelude::*, px};
use platform_host::{Node, NodeId, NodeKind, ROOT, Tree};

use crate::AppView;
use crate::console_pane::ConsoleView;
use crate::network::NetworkLog;
use crate::network_pane::NetworkView;
use crate::tool_parts::{mono, theme_of};

pub(crate) use platform_core::tools::console::{
    Entry, Kind, MAX_ENTRIES, differences, kind_name, role_name, shorten,
};

/// The most rows of the tree shown at once.
const MAX_ROWS: usize = 1000;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Pane {
    Tree,
    Console,
    Network,
    Debugger,
    History,
    Performance,
    Storage,
    Faults,
    Accessibility,
    Security,
}

/// One row of the tree pane.
struct Row {
    id: NodeId,
    depth: usize,
    label: String,
    has_children: bool,
    collapsed: bool,
    selected: bool,
    /// Whether what is being looked for found it.
    found: bool,
}

/// The developer tools for one tab at a time.
/// How much of the end of the tools' first row is left empty for whoever
/// shows the tools to draw its own buttons in.
pub const HEADER_ROOM: f32 = 132.0;

pub struct DevTools {
    /// The app or document the tab shows, if it is not a web page.
    pub(crate) app: Option<Entity<AppView>>,
    /// The requests made for the tab.
    pub(crate) network: NetworkLog,
    pub(crate) pane: Pane,
    /// Nodes whose children are folded away in the tree pane.
    collapsed: HashSet<NodeId>,
    /// What the network pane is showing of the requests.
    pub(crate) requests: NetworkView,
    /// How the console is being looked at.
    pub(crate) console: ConsoleView,
    /// How a paused app is being looked at.
    pub(crate) debugger: crate::debugger_pane::DebuggerView,
    /// What is being typed to send to a node.
    pub(crate) history: crate::history_pane::HistoryView,
    pub(crate) performance: crate::performance_pane::PerformanceView,
    pub(crate) storage: crate::storage_pane::StorageView,
    pub(crate) tree_view: crate::tree_pane::TreeView,
    pub(crate) access: crate::access_pane::AccessView,
    /// The colours the tools are drawn in. Worked out again from the
    /// system's light or dark each time the tools are drawn, and kept only
    /// so that every pane's parts need not be handed it one by one.
    pub(crate) theme: Theme,
    _watch: Option<Subscription>,
    _network_watch: Task<()>,
}

impl DevTools {
    pub fn new(app: Option<Entity<AppView>>, network: NetworkLog, cx: &mut Context<Self>) -> Self {
        Self {
            // A web page has no tree here; its requests are what there is.
            pane: match app {
                Some(_) => Pane::Tree,
                None => Pane::Network,
            },
            _watch: Self::watch_app(app.as_ref(), cx),
            _network_watch: Self::watch_network(&network, cx),
            app,
            network,
            collapsed: HashSet::new(),
            requests: NetworkView::new(cx),
            console: ConsoleView::new(cx),
            debugger: crate::debugger_pane::DebuggerView::new(cx),
            history: crate::history_pane::HistoryView::new(cx),
            performance: Default::default(),
            storage: crate::storage_pane::StorageView::new(cx),
            tree_view: crate::tree_pane::TreeView::new(cx),
            access: Default::default(),
            theme: Theme::of_system(true),
        }
    }

    /// Shown again whenever the page changes.
    fn watch_app(app: Option<&Entity<AppView>>, cx: &mut Context<Self>) -> Option<Subscription> {
        app.map(|app| cx.observe(app, |_, _, cx| cx.notify()))
    }

    /// Shown again whenever a request is made or gets further.
    fn watch_network(network: &NetworkLog, cx: &mut Context<Self>) -> Task<()> {
        let mut changes = network.watch();
        cx.spawn(async move |this, cx| {
            while changes.next().await.is_some() {
                // Many changes at once are one thing to show.
                while changes.try_recv().is_ok() {}
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        })
    }

    /// Turns the tools to what a tab shows now: another app, another tab,
    /// or the same again. They stay on the pane they were on.
    pub fn look_at(
        &mut self,
        app: Option<Entity<AppView>>,
        network: NetworkLog,
        cx: &mut Context<Self>,
    ) {
        if app != self.app {
            self.close(cx);
            self._watch = Self::watch_app(app.as_ref(), cx);
            self.app = app;
            self.collapsed.clear();
            self.tree_view.revealed = None;
            cx.notify();
        }
        if network != self.network {
            self._network_watch = Self::watch_network(&network, cx);
            self.network = network;
            self.requests.selected = None;
            cx.notify();
        }
    }

    /// Turns to the pane called `name`: `tree`, `console` (or `log`, as it
    /// used to be called), `stream` or `network`. Any other name changes
    /// nothing.
    pub fn show_pane(&mut self, name: &str, cx: &mut Context<Self>) {
        self.pane = match name {
            "tree" => Pane::Tree,
            "console" | "log" => Pane::Console,
            "debugger" => Pane::Debugger,
            "history" => Pane::History,
            "performance" => Pane::Performance,
            "storage" => Pane::Storage,
            "faults" => Pane::Faults,
            "accessibility" => Pane::Accessibility,
            "security" => Pane::Security,
            // The console, on what passes between a page and its server.
            "stream" => {
                self.console.show = crate::console_pane::Show::Stream;
                Pane::Console
            }
            "network" => Pane::Network,
            _ => return,
        };
        cx.notify();
    }

    /// Ends what the tools were doing to the page they look at.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        if let Some(app) = &self.app {
            app.update(cx, |app, cx| app.end_inspection(cx));
        }
    }

    /// The app these tools are looking at.
    pub fn app(&self) -> Option<&Entity<AppView>> {
        self.app.as_ref()
    }

    /// The row of names along the top that choose the pane.
    fn tabs(&self, cx: &mut Context<Self>) -> gpui::Div {
        let theme = self.theme;
        let tab = |label: &'static str, pane: Pane| {
            let shown = self.pane == pane;
            div()
                .id(label)
                .relative()
                .flex()
                .flex_none()
                .items_center()
                .h(size::CONTROL)
                .px(space::PANEL)
                .cursor_pointer()
                .text_color(if shown { theme.text } else { theme.dim })
                // The pane being looked at is underlined in the accent.
                .when(shown, |tab| {
                    tab.child(
                        div()
                            .absolute()
                            .left(space::BASE)
                            .right(space::BASE)
                            .bottom_0()
                            .h(px(2.0))
                            .rounded(radius::MARK)
                            .bg(theme.accent),
                    )
                })
                .when(!shown, |tab| {
                    tab.hover(|tab| tab.bg(theme.hover).text_color(theme.text))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.pane = pane;
                    cx.notify();
                }))
                .child(label)
        };
        div()
            .flex()
            .flex_none()
            // Where the tools are narrow the names take a second row.
            .flex_wrap()
            .items_center()
            // Room at the end for the browser's buttons that say where the
            // tools sit, which it draws over this row.
            .pr(px(HEADER_ROOM))
            .bg(theme.sheet)
            .border_b(design::EDGE)
            .border_color(theme.line)
            .child(tab("Tree", Pane::Tree))
            .child(tab("Console", Pane::Console))
            .child(tab("Network", Pane::Network))
            .child(tab("Debugger", Pane::Debugger))
            .child(tab("History", Pane::History))
            .child(tab("Performance", Pane::Performance))
            .child(tab("Storage", Pane::Storage))
            .child(tab("Faults", Pane::Faults))
            .child(tab("Accessibility", Pane::Accessibility))
            .child(tab("Security", Pane::Security))
    }

    /// The tools' frame around a pane's header and body.
    fn frame(
        theme: Theme,
        header: gpui::Div,
        stopped: Option<String>,
        body: gpui::AnyElement,
    ) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.bar)
            .text_color(theme.text)
            .text_size(text::SMALL)
            // Figures here are mostly in columns, or change in place.
            .font_features(text::numerals())
            .child(header)
            .children(stopped.map(|reason| Notice::new(reason, theme).tone(Tone::Danger)))
            .child(body)
    }

    fn rows(&self, app: &AppView, found: &HashSet<NodeId>) -> (Vec<Row>, bool) {
        let (tree, selected) = (&app.tree, app.inspected);
        let mut rows = Vec::new();
        let mut stack = vec![(ROOT, 0)];
        while let Some((id, depth)) = stack.pop() {
            if rows.len() >= MAX_ROWS {
                return (rows, true);
            }
            let Some(node) = tree.node(id) else {
                continue;
            };
            let collapsed = self.collapsed.contains(&id);
            rows.push(Row {
                id,
                depth,
                label: row_label(id, node, app.owners.get(&id), app.edits.is_changed(id)),
                has_children: !node.children.is_empty(),
                collapsed,
                selected: selected == Some(id),
                found: found.contains(&id),
            });
            if !collapsed {
                stack.extend(node.children.iter().rev().map(|&child| (child, depth + 1)));
            }
        }
        (rows, false)
    }
}

fn row_label(id: NodeId, node: &Node, owner: Option<&String>, changed: bool) -> String {
    let mut label = format!("{} #{id}", kind_name(node.kind));
    if changed {
        label.push_str(" ✎");
    }
    if id == ROOT {
        label.push_str(" (root)");
    }
    if !node.text.is_empty() {
        label.push_str(&format!(" {:?}", shorten(&node.text)));
    }
    if let Some(role) = node
        .semantics
        .as_ref()
        .and_then(|semantics| role_name(semantics.role))
    {
        label.push_str(&format!(" [{role}]"));
    }
    if let Some(app) = owner {
        label.push_str(&format!(" ⟵ made by {app}"));
    }
    if node.link.is_some() {
        label.push_str(" → link");
    }
    label
}

/// What is known about a node, as names and values.
fn details(id: NodeId, node: &Node, tree: &Tree, app: &AppView) -> Vec<(String, String)> {
    let mut lines = vec![("node".to_owned(), format!("{} #{id}", kind_name(node.kind)))];
    let mut add = |name: &str, value: String| lines.push((name.to_owned(), value));
    if let Some(parent) = tree.parent(id) {
        add("inside", format!("#{parent}"));
    }
    // The nearest node above it, or itself, that was given to an app.
    let mut above = Some(id);
    while let Some(at) = above {
        if let Some(owner) = app.owners.get(&at) {
            add("made by", format!("{owner} (given #{at})"));
            break;
        }
        above = tree.parent(at);
    }
    if !node.children.is_empty() {
        add("children", node.children.len().to_string());
    }
    // How its box is made up, and the size it was drawn at.
    let drawn = app.inspected_bounds.map(|bounds| {
        let unzoomed = |pixels: gpui::Pixels| f32::from(pixels) / app.zoom;
        (unzoomed(bounds.size.width), unzoomed(bounds.size.height))
    });
    for (name, value) in crate::tree_pane::box_of(&node.style).lines(drawn) {
        add(&name, value);
    }
    if !node.text.is_empty() {
        add("text", format!("{:?}", shorten(&node.text)));
    }
    if let Some(link) = &node.link {
        add("link", link.clone());
    }
    if let Some(semantics) = &node.semantics {
        if let Some(role) = role_name(semantics.role) {
            add("role", role);
        }
        if let Some(label) = &semantics.label {
            add("label", format!("{:?}", shorten(label)));
        }
    }
    let listens: Vec<&str> = [
        (node.listens_click, "click"),
        (node.listens_text_changed, "text-changed"),
        (node.listens_resized, "resized"),
        (node.listens_pointer, "pointer"),
        (node.listens_wheel, "wheel"),
        (node.listens_keys, "keys"),
    ]
    .iter()
    .filter_map(|&(listens, name)| listens.then_some(name))
    .collect();
    if !listens.is_empty() {
        add("listens for", listens.join(", "));
    }
    if node.kind == NodeKind::Surface {
        add("drawing", format!("{} commands", node.drawing.len()));
    }
    lines
}

impl Render for DevTools {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.settle(cx);
        let theme = theme_of(window);
        self.theme = theme;
        if self.pane == Pane::Network {
            let body = self.render_network(window, cx);
            return Self::frame(theme, self.tabs(cx), None, body);
        }
        let Some(app) = self.app.clone() else {
            // Chromium has tools of its own for a web page, which the
            // browser can ask it to open.
            let open = Button::new("web-tools", "Open Chromium's tools", theme).on_click(
                cx.listener(|_, _, _, cx| {
                    cx.emit(crate::WebToolsWanted);
                    cx.notify();
                }),
            );
            let body = div()
                .flex()
                .flex_col()
                .flex_1()
                .items_center()
                .justify_center()
                .gap(space::PANEL)
                .text_size(text::BODY)
                .text_color(theme.dim)
                .child(div().min_w_0().max_w(px(560.0)).px(space::WIDE).child(
                    "A web page is Chromium's to take apart: its elements, console and scripts are in Chromium's own tools, which open in a window of their own. Network, here, lists its requests.",
                ))
                .child(open);
            return Self::frame(theme, self.tabs(cx), None, body.into_any_element());
        };
        // Everything is read out of the app first, then drawn.
        let app = app.read(cx);
        let picking = app.picking;
        let selected = app.inspected;
        let found = crate::tree_pane::search(&app.tree, &self.tree_view.search);
        // A node newly selected is unfolded to and scrolled to.
        let reveal = selected.filter(|_| self.tree_view.revealed != selected);
        self.tree_view.revealed = selected;
        let mut above = reveal.and_then(|id| app.tree.parent(id));
        while let Some(id) = above {
            self.collapsed.remove(&id);
            above = app.tree.parent(id);
        }
        let (rows, cut_short) = self.rows(app, &crate::tree_pane::as_set(&found));
        if let Some(at) = reveal.and_then(|id| rows.iter().position(|row| row.id == id)) {
            self.tree_view.list.scroll_to_item(at);
        }
        let detail = selected
            .and_then(|id| Some((id, app.tree.node(id)?)))
            .map(|(id, node)| details(id, node, &app.tree, app));
        // What can be done to the chosen node, and what has been.
        let chosen = selected.and_then(|id| app.chosen(id));
        let traced = selected
            .map(|id| app.history.changes_to(id))
            .unwrap_or_default();
        let in_the_past = app.shown_commit().is_some();
        let plural = |count: u64, one: &str| match count {
            1 => format!("1 {one}"),
            count => format!("{count} {one}s"),
        };
        let summary = format!(
            "{}, {}",
            plural(app.tree.len() as u64, "node"),
            plural(app.commits, "commit")
        );
        let stopped = app.stopped.clone();

        let header = self
            .tabs(cx)
            .child(
                self.button(
                    "pick",
                    if picking {
                        "Click a node in the page…"
                    } else {
                        "Pick a node"
                    },
                    picking,
                    cx,
                    move |this, cx| {
                        this.pane = Pane::Tree;
                        if let Some(app) = &this.app {
                            app.update(cx, |app, cx| app.set_picking(!picking, cx));
                        }
                    },
                )
                .mx(space::BASE),
            )
            .child(div().flex_1())
            .child(
                div()
                    .px(space::PANEL)
                    .text_color(theme.dim)
                    .whitespace_nowrap()
                    .child(summary),
            );

        let body = match self.pane {
            Pane::Tree => {
                let tree =
                    div()
                        .id("tree")
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .overflow_y_scroll()
                        .track_scroll(&self.tree_view.list)
                        .py(design::space::TIGHT)
                        .children(rows.into_iter().map(|row| {
                            let id = row.id;
                            let arrow = match (row.has_children, row.collapsed) {
                                (false, _) => None,
                                (true, true) => Some(Icon::ChevronRight),
                                (true, false) => Some(Icon::ChevronDown),
                            };
                            div()
                                .id(("row", id as usize))
                                .flex()
                                .items_center()
                                .gap(space::TIGHT)
                                .pl(px(8.0 + row.depth as f32 * 14.0))
                                .cursor_pointer()
                                .when(row.selected, |line| line.bg(theme.selection))
                                .when(!row.selected, |line| {
                                    line.hover(|line| line.bg(theme.hover))
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(app) = &this.app {
                                        app.update(cx, |app, cx| app.inspect(Some(id), cx));
                                    }
                                }))
                                .child(
                                    div()
                                        .id(("fold", id as usize))
                                        .size(size::ICON_SMALL)
                                        .flex_none()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if !this.collapsed.remove(&id) {
                                                this.collapsed.insert(id);
                                            }
                                            cx.stop_propagation();
                                            cx.notify();
                                        }))
                                        .children(
                                            arrow.map(|arrow| Glyph::new(arrow, theme.dim).small()),
                                        ),
                                )
                                .child(
                                    mono(div())
                                        .whitespace_nowrap()
                                        .when(row.found, |label| label.text_color(theme.warning))
                                        .child(row.label),
                                )
                        }))
                        .when(cut_short, |tree| {
                            tree.child(div().px(space::PANEL).text_color(theme.dim).child(
                                "More nodes than are listed; fold some away to see the rest.",
                            ))
                        });
                let lines = detail.unwrap_or_else(|| {
                    vec![(String::new(), "Select a node to see what it is.".to_owned())]
                });
                let detail = div()
                    .id("detail")
                    // Half of narrow tools, and no more than this of wide.
                    .w(gpui::relative(0.5))
                    .max_w(px(360.0))
                    .flex_none()
                    .h_full()
                    .overflow_y_scroll()
                    .border_l(design::EDGE)
                    .border_color(theme.line)
                    .p(space::BASE)
                    .children(lines.into_iter().map(|(name, value)| {
                        // A value is read letter by letter; the words that
                        // stand in for one are not.
                        let prose = name.is_empty();
                        div()
                            .flex()
                            .gap(design::space::BASE)
                            .child(
                                div()
                                    .w(px(96.0))
                                    .flex_none()
                                    .text_color(theme.dim)
                                    .child(name),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .map(|value| match prose {
                                        true => value.text_color(theme.dim),
                                        false => mono(value),
                                    })
                                    .child(value),
                            )
                    }))
                    .children(chosen.map(|chosen| {
                        div()
                            .child(self.node_editing(&chosen, window, cx))
                            .child(self.node_tools(
                                chosen.id,
                                &chosen.node,
                                traced,
                                in_the_past,
                                window,
                                cx,
                            ))
                    }));
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(self.tree_bar(&found, selected, window, cx))
                    .child(div().flex().flex_1().min_h_0().child(tree).child(detail))
            }
            // Drawn above, before the app was read.
            Pane::Network => div(),
            Pane::Console => self.render_console(window, cx),
            Pane::Debugger => self.render_debugger(window, cx),
            Pane::History => self.render_history(cx),
            Pane::Performance => self.render_performance(cx),
            Pane::Storage => self.render_storage(window, cx),
            Pane::Faults => self.render_faults(window, cx),
            Pane::Accessibility => self.render_access(cx),
            Pane::Security => self.render_security(cx),
        };

        Self::frame(theme, header, stopped, body.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use platform_core::tools::console::MAX_DIFFERENCES;
    use platform_host::{Event, EventKind, Mutation, Point};

    use super::*;

    #[test]
    fn a_commit_is_summed_up_by_kind_of_change() {
        let batch = vec![
            Mutation::CreateNode {
                id: 1,
                kind: NodeKind::Text,
            },
            Mutation::SetText {
                id: 1,
                text: "a".into(),
            },
            Mutation::CreateNode {
                id: 2,
                kind: NodeKind::Box,
            },
            Mutation::Listen {
                id: 2,
                kind: EventKind::Click,
            },
        ];
        assert_eq!(
            Entry::commit(1, &batch).text,
            "← commit: 2 create, 1 text, 1 listen"
        );
        assert_eq!(Entry::commit(2, &[]).text, "← commit: nothing changed");
    }

    #[test]
    fn a_takeover_lists_what_the_app_built_differently() {
        let text = |id, text: &str| {
            vec![
                Mutation::CreateNode {
                    id,
                    kind: NodeKind::Text,
                },
                Mutation::SetText {
                    id,
                    text: text.into(),
                },
                Mutation::AppendChild {
                    parent: ROOT,
                    child: id,
                },
            ]
        };
        let page = |texts: &[(NodeId, &str)]| {
            let mut tree = Tree::new();
            for (id, said) in texts {
                tree.apply(text(*id, said)).unwrap();
            }
            tree
        };
        let before = page(&[(1, "Count"), (2, "0"), (3, "old")]);
        // The same page again is no difference at all.
        assert_eq!(
            differences(&before, &page(&[(1, "Count"), (2, "0"), (3, "old")])),
            [""; 0]
        );
        let after = page(&[(1, "Count"), (2, "41"), (4, "new")]);
        assert_eq!(
            differences(&before, &after),
            [
                "  node 0: what is inside it differs",
                "  node 2: text was \"0\", is \"41\"",
                "  node 3: the app did not build it",
                "  node 4: the page did not have this text",
            ]
        );
        // A page that differs everywhere is not listed for ever.
        let many: Vec<(NodeId, &str)> = (1..100).map(|id| (id, "x")).collect();
        let listed = differences(&Tree::new(), &page(&many));
        assert_eq!(listed.len(), MAX_DIFFERENCES + 1);
        assert_eq!(listed.last().unwrap(), "… and more");
    }

    #[test]
    fn events_are_described_and_long_text_is_cut() {
        assert_eq!(Entry::event(3, &Event::Click).text, "→ node 3: click");
        let moved = Event::PointerMoved(Point { x: 1.0, y: 2.0 });
        // Every move reads the same, so a drag folds into one line.
        assert_eq!(Entry::event(3, &moved).text, "→ node 3: pointer-moved");
        let typed = Entry::event(4, &Event::TextChanged("é".repeat(200))).text;
        assert!(typed.ends_with("…\""), "{typed}");
        assert!(typed.chars().count() < 120, "{typed}");
    }
}
