//! The developer tools' network pane: the requests made for a tab, as a
//! table that can be filtered and sorted, and one request in full.

use std::cmp::Ordering;
use std::time::Duration;

use design::{Button, Fit, Icon, IconButton, MenuRow, Theme, Weight, space};
use gpui::{
    AnyElement, ClipboardItem, Context, Div, FocusHandle, KeyDownEvent, SharedString, Window, div,
    prelude::*, px, relative,
};

use crate::devtools::DevTools;
use crate::network::{Exchange, ExchangeId, Initiator, Progress, SPEEDS};
use crate::tool_parts::{compact, divider, faint, field, heading, mono, toolbar};

/// The most requests listed at once.
const MAX_ROWS: usize = 500;
/// The most lines of a body shown.
const MAX_LINES: usize = 2000;
/// The most bytes of a body that is not text shown.
const MAX_HEX: usize = 1024;

/// Which requests are listed, by who made them or how they went.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Kind {
    All,
    /// The browser's own, to find and download what the tab shows.
    Navigation,
    App,
    Page,
    Errors,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Column {
    Name,
    Method,
    Status,
    Type,
    Initiator,
    Size,
    Time,
}

/// Which part of the selected request is shown.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Part {
    Headers,
    Request,
    Response,
    Timing,
}

/// What the pane is showing of the log.
pub(crate) struct NetworkView {
    pub(crate) selected: Option<ExchangeId>,
    kind: Kind,
    /// Words the listed requests have to match; see [`matches`].
    filter: String,
    /// The column sorted by and whether upwards; `None` is the order made.
    sort: Option<(Column, bool)>,
    part: Part,
    filter_focus: FocusHandle,
    /// What came of saving the requests, to show in place of the count.
    saved: Option<String>,
    /// Whether the list of networks to hold the tab to is open.
    choosing_speed: bool,
}

impl NetworkView {
    pub(crate) fn new(cx: &mut Context<DevTools>) -> Self {
        Self {
            selected: None,
            kind: Kind::All,
            filter: String::new(),
            sort: None,
            part: Part::Headers,
            filter_focus: cx.focus_handle(),
            saved: None,
            choosing_speed: false,
        }
    }
}

fn status_text(exchange: &Exchange) -> String {
    match (&exchange.progress, &exchange.answer) {
        (Progress::Failed(_), _) => "(failed)".into(),
        (Progress::Refused(_), _) => "(refused)".into(),
        (Progress::Unobserved, _) => "—".into(),
        (_, Some(answer)) => answer.status.to_string(),
        (_, None) => "(waiting)".into(),
    }
}

fn type_text(exchange: &Exchange) -> &str {
    exchange
        .media_type()
        .or(exchange.purpose.as_deref())
        .unwrap_or("")
}

/// Whether a request is one of `kind` and matches every word of `filter`.
///
/// A word is text the address contains, or `method:`, `status:`, `type:` or
/// `from:` followed by what that has to be (`status:4` is any 4xx). A word
/// that starts with `-` leaves out what it matches.
pub(crate) fn matches(exchange: &Exchange, kind: Kind, filter: &str) -> bool {
    let of_kind = match kind {
        Kind::All => true,
        Kind::Navigation => {
            matches!(exchange.initiator, Initiator::Probe | Initiator::Navigation)
        }
        Kind::App => exchange.initiator == Initiator::App,
        Kind::Page => exchange.initiator == Initiator::Page,
        Kind::Errors => exchange.is_error(),
    };
    let url = exchange.url.to_lowercase();
    of_kind
        && filter.split_whitespace().all(|word| {
            let (wanted, word) = match word.strip_prefix('-') {
                Some(rest) if !rest.is_empty() => (false, rest),
                _ => (true, word),
            };
            let word = word.to_lowercase();
            let found = if let Some(method) = word.strip_prefix("method:") {
                exchange.method.eq_ignore_ascii_case(method)
            } else if let Some(status) = word.strip_prefix("status:") {
                status_text(exchange)
                    .trim_start_matches('(')
                    .starts_with(status)
            } else if let Some(kind) = word.strip_prefix("type:") {
                type_text(exchange).to_lowercase().contains(kind)
            } else if let Some(from) = word.strip_prefix("from:") {
                exchange.initiator.name() == from
            } else {
                url.contains(&word)
            };
            found == wanted
        })
}

fn compare(a: &Exchange, b: &Exchange, column: Column) -> Ordering {
    let status = |exchange: &Exchange| exchange.answer.as_ref().map(|answer| answer.status);
    match column {
        Column::Name => a.name().cmp(b.name()),
        Column::Method => a.method.cmp(&b.method),
        Column::Status => status(a).cmp(&status(b)),
        Column::Type => type_text(a).cmp(type_text(b)),
        Column::Initiator => a.initiator.name().cmp(b.initiator.name()),
        Column::Size => a.transferred().cmp(&b.transferred()),
        Column::Time => a.took.cmp(&b.took),
    }
}

/// The requests to list: those that match, in the order asked for.
pub(crate) fn listed(
    mut exchanges: Vec<Exchange>,
    kind: Kind,
    filter: &str,
    sort: Option<(Column, bool)>,
) -> Vec<Exchange> {
    exchanges.retain(|exchange| matches(exchange, kind, filter));
    if let Some((column, upwards)) = sort {
        // Stable, so that equal ones stay in the order they were made.
        exchanges.sort_by(|a, b| match upwards {
            true => compare(a, b, column),
            false => compare(b, a, column),
        });
    }
    exchanges
}

pub(crate) fn size_text(bytes: u64) -> String {
    match bytes {
        0..1000 => format!("{bytes} B"),
        1000..1_000_000 => format!("{:.1} kB", bytes as f64 / 1e3),
        _ => format!("{:.1} MB", bytes as f64 / 1e6),
    }
}

pub(crate) fn time_text(time: Duration) -> String {
    match time.as_secs_f64() {
        seconds if seconds < 1.0 => format!("{:.0} ms", seconds * 1e3),
        seconds => format!("{seconds:.2} s"),
    }
}

/// Lays JSON out one value to a line. Text that is not JSON comes out
/// rearranged but whole: nothing is added but space, and nothing dropped.
pub(crate) fn indent_json(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    let (mut depth, mut in_string, mut escaped) = (0usize, false, false);
    let mut characters = text.chars().peekable();
    let line = |out: &mut String, depth: usize| {
        out.push('\n');
        out.extend(std::iter::repeat_n("  ", depth));
    };
    while let Some(character) = characters.next() {
        if in_string {
            out.push(character);
            in_string = escaped || character != '"';
            escaped = !escaped && character == '\\';
            continue;
        }
        match character {
            '"' => {
                in_string = true;
                out.push(character);
            }
            '{' | '[' => {
                out.push(character);
                while characters.next_if(|next| next.is_whitespace()).is_some() {}
                // An empty one stays on its line.
                match characters.next_if(|&next| next == '}' || next == ']') {
                    Some(close) => out.push(close),
                    None => {
                        depth += 1;
                        line(&mut out, depth);
                    }
                }
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                line(&mut out, depth);
                out.push(character);
            }
            ',' => {
                out.push(character);
                line(&mut out, depth);
            }
            ':' => out.push_str(": "),
            character if character.is_whitespace() => {}
            character => out.push(character),
        }
    }
    out
}

/// A body as lines to show: its text, or its bytes written out if it is
/// not text. `whole` is whether these are all of the body's bytes.
pub(crate) fn body_lines(bytes: &[u8], media_type: Option<&str>, whole: bool) -> Vec<String> {
    // Cut off, a body may end partway through a character.
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => Some(text),
        Err(error) if !whole && bytes.len() - error.valid_up_to() < 4 => {
            std::str::from_utf8(&bytes[..error.valid_up_to()]).ok()
        }
        Err(_) => None,
    };
    match text.filter(|text| !text.contains('\0')) {
        Some(text) => {
            let is_json = media_type.is_some_and(|media_type| media_type.contains("json"));
            let text = match is_json && whole {
                true => indent_json(text),
                false => text.to_owned(),
            };
            text.lines().take(MAX_LINES).map(str::to_owned).collect()
        }
        None => bytes[..bytes.len().min(MAX_HEX)]
            .chunks(16)
            .enumerate()
            .map(|(row, chunk)| {
                let hex: Vec<String> = chunk.iter().map(|byte| format!("{byte:02x}")).collect();
                let seen: String = chunk
                    .iter()
                    .map(|&byte| match byte {
                        0x20..0x7f => byte as char,
                        _ => '.',
                    })
                    .collect();
                format!("{:06x}  {:<47}  {seen}", row * 16, hex.join(" "))
            })
            .collect(),
    }
}

/// A name and a figure for it, both in the tools' own words.
fn fact(name: impl Into<SharedString>, value: impl Into<SharedString>, theme: Theme) -> Div {
    div()
        .flex()
        .gap(space::BASE)
        .child(
            div()
                .w(px(168.0))
                .flex_none()
                .text_color(theme.dim)
                .child(name.into()),
        )
        .child(div().min_w_0().child(value.into()))
}

/// One cell of the table: a fixed width, cut off if what it holds is longer.
fn cell(text: impl Into<SharedString>, width: f32) -> Div {
    div()
        .w(px(width))
        .flex_none()
        .overflow_hidden()
        .whitespace_nowrap()
        .child(text.into())
}

/// A name and its value, as the detail pane lists them. The value is read
/// letter by letter; so is the name when it is a header's own name
/// (`code`) and not the browser's word for something.
fn pair(
    name: impl Into<SharedString>,
    value: impl Into<SharedString>,
    code: bool,
    theme: Theme,
) -> Div {
    div()
        .flex()
        .gap(space::BASE)
        .child(
            div()
                .w(px(168.0))
                .flex_none()
                .text_color(theme.dim)
                .when(code, mono)
                .child(name.into()),
        )
        .child(mono(div()).min_w_0().child(value.into()))
}

impl DevTools {
    fn on_filter_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if crate::console_pane::type_into(&mut self.requests.filter, event, window, cx) {
            cx.stop_propagation();
            cx.notify();
        }
    }

    /// A word in the toolbar that does something when clicked, lit when on.
    pub(crate) fn button(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        lit: bool,
        cx: &mut Context<Self>,
        act: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<Div> {
        self.weighted_button(id, label, Weight::Quiet, lit, cx, act)
    }

    /// A button in a toolbar that is the thing to press.
    pub(crate) fn main_button(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        cx: &mut Context<Self>,
        act: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<Div> {
        self.weighted_button(id, label, Weight::Main, false, cx, act)
    }

    /// A button beside something in a pane, with an edge: any other thing
    /// that can be done to it. Lit when on, as a word in a toolbar is.
    pub(crate) fn plain_button(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        lit: bool,
        cx: &mut Context<Self>,
        act: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<Div> {
        self.weighted_button(id, label, Weight::Plain, lit, cx, act)
    }

    /// The design system's button, as small as the tools' rows are.
    fn weighted_button(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        weight: Weight,
        lit: bool,
        cx: &mut Context<Self>,
        act: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<Div> {
        let button = Button::new(id, label, self.theme)
            .weight(weight)
            .selected(lit)
            .on_click(cx.listener(move |this, _, _, cx| {
                act(this, cx);
                cx.notify();
            }))
            .element();
        // A word that is switched on and off keeps its width.
        compact(button).font_weight(gpui::FontWeight::NORMAL)
    }

    fn toolbar(&self, summary: String, window: &Window, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let view = &self.requests;
        let preserves = self.network.preserves();
        let kind = |id, label: &'static str, kind: Kind, cx: &mut Context<Self>| {
            self.button(id, label, view.kind == kind, cx, move |this, _| {
                this.requests.kind = kind;
            })
        };
        let filter = field(
            "filter",
            &view.filter,
            "Filter: text, status:404 …",
            &view.filter_focus,
            window,
            theme,
        )
        .on_key_down(cx.listener(Self::on_filter_key))
        .on_click(cx.listener(|this, _, window, cx| {
            window.focus(&this.requests.filter_focus, cx);
        }))
        .w(px(220.0))
        .flex_none();
        let speed = self.speed_choice(cx);
        toolbar(theme)
            .child(self.button("clear", "Clear", false, cx, |this, _| {
                this.requests.saved = None;
                this.network.clear();
                this.requests.selected = None;
            }))
            .child(
                self.button("preserve", "Preserve log", preserves, cx, |this, _| {
                    this.network.set_preserve(!this.network.preserves());
                }),
            )
            .child(
                self.button("save-har", "Save as HAR…", false, cx, |this, cx| {
                    this.save_har(cx);
                }),
            )
            .child(speed)
            .child(divider(theme))
            .child(kind("kind-all", "All", Kind::All, cx))
            .child(kind("kind-navigation", "Navigation", Kind::Navigation, cx))
            .child(kind("kind-app", "App", Kind::App, cx))
            .child(kind("kind-page", "Page", Kind::Page, cx))
            .child(kind("kind-errors", "Errors", Kind::Errors, cx))
            .child(filter)
            .child(div().flex_1())
            .child(faint(view.saved.clone().unwrap_or(summary), theme).whitespace_nowrap())
    }

    /// The network the tab is held to: a button that names it and opens
    /// the list of them all.
    fn speed_choice(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let held = self.network.speed();
        let open = self.requests.choosing_speed;
        let label = held.map_or("Full speed", |speed| speed.label);
        let button = Button::new("speed", label, theme)
            .weight(Weight::Quiet)
            .selected(held.is_some())
            .chooses()
            .on_click(cx.listener(|this, _, _, cx| {
                this.requests.choosing_speed = !this.requests.choosing_speed;
                cx.notify();
            }))
            .element();
        let button = compact(button).font_weight(gpui::FontWeight::NORMAL);
        let mut list = design::panel(theme)
            .id("speed-list")
            .debug_selector(|| "speed-list".into())
            .occlude()
            .w(px(168.0))
            .py(space::TIGHT)
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.requests.choosing_speed = false;
                cx.notify();
            }));
        let choices = std::iter::once(("speed-full", "Full speed", None)).chain(
            SPEEDS
                .iter()
                .map(|speed| (speed.name, speed.label, Some(*speed))),
        );
        for (id, label, speed) in choices {
            let row = MenuRow::new(id, label, theme)
                .chosen(held == speed)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.network.set_speed(speed);
                    this.requests.choosing_speed = false;
                    cx.notify();
                }));
            list = list.child(row);
            // The network as it is stands apart from the slower ones.
            if speed.is_none() {
                list = list.child(design::rule(theme).my(space::TIGHT));
            }
        }
        div()
            .relative()
            .flex_none()
            .child(button)
            .when(open, |holder| {
                holder.child(
                    div().absolute().top_full().left_0().mt(space::TIGHT).child(
                        gpui::deferred(
                            gpui::anchored()
                                .snap_to_window_with_margin(px(8.0))
                                .child(list),
                        )
                        .with_priority(1),
                    ),
                )
            })
    }

    /// Asks where to save every request as a HAR file, and writes it.
    fn save_har(&mut self, cx: &mut Context<Self>) {
        let file = self.network.as_har();
        let directory = crate::downloads_directory();
        let chosen = cx.prompt_for_new_path(&directory, Some("requests.har"));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = chosen.await else {
                return;
            };
            let written = cx
                .background_spawn({
                    let path = path.clone();
                    async move { std::fs::write(path, file) }
                })
                .await;
            let said = match written {
                Ok(()) => format!("Saved to {}", path.display()),
                Err(error) => format!("Not saved: {error}"),
            };
            let _ = this.update(cx, |this, cx| {
                this.requests.saved = Some(said);
                cx.notify();
            });
        })
        .detach();
    }

    /// The table's heading: each column's name sorts by it when clicked.
    fn columns(&self, narrow: bool, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let sort = self.requests.sort;
        let column = |id, label: &'static str, column: Column, width: Option<f32>| {
            let arrow = match sort {
                Some((sorted, true)) if sorted == column => " ▲",
                Some((sorted, false)) if sorted == column => " ▼",
                _ => "",
            };
            div()
                .id(id)
                .map(|cell| match width {
                    Some(width) => cell.w(px(width)).flex_none(),
                    None => cell.flex_1().min_w(px(120.0)),
                })
                .overflow_hidden()
                .whitespace_nowrap()
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    // Upwards, then downwards, then as they were made.
                    this.requests.sort = match this.requests.sort {
                        Some((sorted, true)) if sorted == column => Some((column, false)),
                        Some((sorted, false)) if sorted == column => None,
                        _ => Some((column, true)),
                    };
                    cx.notify();
                }))
                .child(format!("{label}{arrow}"))
        };
        div()
            .flex()
            .flex_none()
            .gap(space::BASE)
            .px(space::BASE)
            .py(space::TIGHT)
            .text_color(theme.dim)
            .border_b(design::EDGE)
            .border_color(theme.line)
            .child(column("by-name", "Name", Column::Name, None))
            .when(!narrow, |row| {
                row.child(column("by-method", "Method", Column::Method, Some(52.0)))
            })
            .child(column("by-status", "Status", Column::Status, Some(64.0)))
            .when(!narrow, |row| {
                row.child(column("by-type", "Type", Column::Type, Some(230.0)))
                    .child(column(
                        "by-initiator",
                        "Initiator",
                        Column::Initiator,
                        Some(76.0),
                    ))
                    .child(column("by-size", "Size", Column::Size, Some(64.0)))
            })
            .child(column("by-time", "Time", Column::Time, Some(64.0)))
            .when(!narrow, |row| row.child(cell("Waterfall", 160.0)))
    }

    fn row(
        &self,
        exchange: &Exchange,
        span: Duration,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let id = exchange.id;
        let selected = self.requests.selected == Some(id);
        let time = match (exchange.took, &exchange.progress) {
            (Some(took), _) => time_text(took),
            (None, Progress::Unobserved) => String::new(),
            (None, _) => "…".into(),
        };
        let size = match exchange.progress {
            Progress::Unobserved | Progress::Refused(_) => String::new(),
            _ => size_text(exchange.transferred()),
        };
        // Where in the log's time this request lies: the wait for its
        // answer, then the answer's body arriving.
        let span = span.as_secs_f32().max(0.001);
        let lasted = exchange
            .took
            .unwrap_or(self.network.elapsed().saturating_sub(exchange.started));
        let waited = exchange
            .answer
            .as_ref()
            .map_or(lasted, |answer| answer.after.min(lasted));
        let part = |time: Duration| relative((time.as_secs_f32() / span).min(1.0));
        let waterfall = div()
            .w(px(160.0))
            .flex_none()
            .flex()
            .items_center()
            .overflow_hidden()
            .child(div().w(part(exchange.started)).flex_none())
            .when(exchange.progress != Progress::Unobserved, |bar| {
                bar.child(
                    div()
                        .w(part(waited))
                        .min_w(px(1.0))
                        .h(px(8.0))
                        .flex_none()
                        .bg(theme.off),
                )
                .child(
                    div()
                        .w(part(lasted.saturating_sub(waited)))
                        .min_w(px(1.0))
                        .h(px(8.0))
                        .flex_none()
                        .bg(theme.accent),
                )
            })
            .when(exchange.progress == Progress::Unobserved, |bar| {
                bar.child(div().w(px(2.0)).h(px(8.0)).flex_none().bg(theme.off))
            });
        div()
            .id(("request", id as usize))
            .flex()
            .gap(space::BASE)
            .px(space::BASE)
            .cursor_pointer()
            .when(exchange.is_error(), |row| row.text_color(theme.danger))
            .when(selected, |row| row.bg(theme.selection))
            .when(!selected, |row| row.hover(|row| row.bg(theme.hover)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.requests.selected = Some(id);
                cx.notify();
            }))
            .child(
                // An address is read letter by letter.
                mono(div())
                    .flex_1()
                    .min_w(px(120.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(exchange.name().to_owned()),
            )
            .when(!narrow, |row| {
                row.child(cell(exchange.method.clone(), 52.0))
            })
            .child(cell(status_text(exchange), 64.0))
            .when(!narrow, |row| {
                row.child(cell(type_text(exchange).to_owned(), 230.0))
                    .child(cell(exchange.initiator.name(), 76.0))
                    .child(cell(size, 64.0))
            })
            .child(cell(time, 64.0))
            .when(!narrow, |row| row.child(waterfall))
            .into_any_element()
    }

    /// One request in full, beside the table.
    fn detail(&self, exchange: &Exchange, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let shown = self.requests.part;
        let part = |id, label: &'static str, part: Part, cx: &mut Context<Self>| {
            self.button(id, label, shown == part, cx, move |this, _| {
                this.requests.part = part;
            })
        };
        let copy = |id, label: &'static str, text: String, cx: &mut Context<Self>| {
            self.button(id, label, false, cx, move |_, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
            })
        };
        let bar = toolbar(theme)
            .child(
                IconButton::new("close-detail", Icon::Close, theme)
                    .fit(Fit::Field)
                    .label("Close")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.requests.selected = None;
                        cx.notify();
                    })),
            )
            .child(part("part-headers", "Headers", Part::Headers, cx))
            .when(exchange.request_size > 0, |bar| {
                bar.child(part("part-request", "Request", Part::Request, cx))
            })
            .child(part("part-response", "Response", Part::Response, cx))
            .child(part("part-timing", "Timing", Part::Timing, cx))
            .child(div().flex_1())
            .child(copy("copy-url", "Copy URL", exchange.url.clone(), cx))
            .child(copy("copy-curl", "Copy as cURL", exchange.as_curl(), cx));

        let lines = |bytes: &[u8], total: u64, media_type: Option<&str>| {
            let whole = bytes.len() as u64 == total;
            let lines = body_lines(bytes, media_type, whole);
            let cut = lines.len() >= MAX_LINES || !whole;
            div()
                .child(mono(div()).children(lines.into_iter().map(|line| {
                    // An empty line still takes up a line.
                    div().whitespace_nowrap().child(if line.is_empty() {
                        " ".to_owned()
                    } else {
                        line
                    })
                })))
                .when(cut, |body| {
                    body.child(faint(
                        format!("Only the start is shown: {} in all.", size_text(total)),
                        theme,
                    ))
                })
        };
        let body = match shown {
            Part::Headers => {
                let mut list = div()
                    .child(heading("General", theme))
                    .child(pair("address", exchange.url.clone(), false, theme))
                    .child(pair("method", exchange.method.clone(), false, theme))
                    .child(pair("status", status_text(exchange), false, theme))
                    .child(pair("made by", exchange.initiator.name(), false, theme));
                if let Some(purpose) = &exchange.purpose {
                    list = list.child(pair("for", purpose.clone(), false, theme));
                }
                match &exchange.progress {
                    Progress::Failed(why) => {
                        list = list.child(pair("failed", why.clone(), false, theme))
                    }
                    Progress::Refused(why) => {
                        list = list.child(pair("refused", why.clone(), false, theme))
                    }
                    _ => {}
                }
                list = list.child(heading("Response headers", theme));
                list = match (&exchange.answer, &exchange.progress) {
                    (Some(answer), _) => list.children(
                        answer
                            .headers
                            .iter()
                            .map(|(name, value)| pair(name.clone(), value.clone(), true, theme)),
                    ),
                    (None, Progress::Unobserved) => list.child(faint(
                        "The engine makes a page's requests itself and does not say what came back.", theme)),
                    (None, _) => list.child(faint("No answer.", theme)),
                };
                list = list.child(heading("Request headers", theme)).children(
                    exchange
                        .request_headers
                        .iter()
                        .map(|(name, value)| pair(name.clone(), value.clone(), true, theme)),
                );
                let own = matches!(exchange.initiator, Initiator::Probe | Initiator::Navigation);
                list.when(own, |list| {
                    list.child(faint("Sent with the browser's own headers only.", theme))
                })
                .when(exchange.initiator == Initiator::App, |list| {
                    list.child(faint(
                        "These are the app's headers that the browser passed on, besides its own.",
                        theme,
                    ))
                })
            }
            Part::Request => lines(&exchange.request_body, exchange.request_size, None),
            Part::Response => match (&exchange.progress, exchange.received) {
                (Progress::Unobserved, _) => {
                    div().child(faint("The engine does not say what came back.", theme))
                }
                (_, 0) => div().child(faint("Nothing was received.", theme)),
                _ => lines(&exchange.body, exchange.received, exchange.media_type()),
            },
            Part::Timing => {
                let waited = exchange.answer.as_ref().map(|answer| answer.after);
                let mut list = div()
                    .child(fact(
                        "sent",
                        format!("{} after the first request", time_text(exchange.started)),
                        theme,
                    ))
                    .child(fact(
                        "waiting for the answer",
                        waited.map_or("—".into(), time_text),
                        theme,
                    ));
                if let (Some(waited), Some(took)) = (waited, exchange.took) {
                    list = list.child(fact(
                        "receiving the body",
                        time_text(took.saturating_sub(waited)),
                        theme,
                    ));
                }
                list.child(fact(
                    "in all",
                    exchange.took.map_or("—".into(), time_text),
                    theme,
                ))
                .child(fact("sent", size_text(exchange.request_size), theme))
                .child(fact("received", size_text(exchange.transferred()), theme))
                .when(exchange.transferred() != exchange.received, |list| {
                    list.child(fact("unpacked", size_text(exchange.received), theme))
                })
                .child(fact(
                    "state",
                    match &exchange.progress {
                        Progress::Waiting => "waiting for the answer",
                        Progress::Receiving => "receiving",
                        Progress::Finished => "finished",
                        Progress::Failed(_) => "failed",
                        Progress::Refused(_) => "refused by the browser",
                        Progress::Unobserved => "made by the engine; not followed",
                    },
                    theme,
                ))
            }
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .border_l(design::EDGE)
            .border_color(theme.line)
            .child(bar)
            .child(
                div()
                    .id("request-detail")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(design::space::BASE)
                    .pb(design::space::BASE)
                    .child(body),
            )
    }

    pub(crate) fn render_network(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let all = self.network.exchanges();
        let total = all.len();
        let view = &self.requests;
        let rows = listed(all, view.kind, &view.filter, view.sort);
        // A request that is no longer there cannot stay selected.
        let selected = view
            .selected
            .and_then(|id| rows.iter().find(|exchange| exchange.id == id))
            .cloned();
        let narrow = selected.is_some();

        // The time the listed requests span, for the waterfall. A request
        // the engine made is a moment: how long it took is not known.
        let now = self.network.elapsed();
        let ends = |exchange: &Exchange| match (&exchange.progress, exchange.took) {
            (Progress::Unobserved, _) => exchange.started,
            (_, Some(took)) => exchange.started + took,
            (_, None) => now.max(exchange.started),
        };
        let span = rows.iter().map(ends).max().unwrap_or_default();
        let received: u64 = rows.iter().map(Exchange::transferred).sum();
        let errors = rows.iter().filter(|exchange| exchange.is_error()).count();
        let mut summary = match rows.len() == total {
            true => format!("{total} requests"),
            false => format!("{} of {total} requests", rows.len()),
        };
        if total == 1 && rows.len() == 1 {
            summary = "1 request".into();
        }
        summary.push_str(&format!(" · {} received", size_text(received)));
        if !rows.is_empty() {
            summary.push_str(&format!(" · over {}", time_text(span)));
        }
        if errors > 0 {
            summary.push_str(&format!(" · {errors} failed"));
        }

        let cut = rows.len().saturating_sub(MAX_ROWS);
        let empty = match (total, rows.len()) {
            (0, _) => Some("No requests yet. They are listed as the tab makes them."),
            (_, 0) => Some("No request matches."),
            _ => None,
        };
        let table = div()
            .flex()
            .flex_col()
            .h_full()
            .min_w_0()
            .map(|table| match narrow {
                true => table.w(px(328.0)).flex_none(),
                false => table.flex_1(),
            })
            .child(self.columns(narrow, cx))
            .child(
                div()
                    .id("requests")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(empty.map(|text| faint(text, theme).p(design::space::BASE)))
                    // The newest are the ones kept when there are too many.
                    .children(
                        rows.iter()
                            .skip(cut)
                            .map(|exchange| self.row(exchange, span, narrow, cx)),
                    )
                    .when(cut > 0, |list| {
                        list.child(
                            faint(
                                format!("{cut} older requests are not listed; filter to see them."),
                                theme,
                            )
                            .px(design::space::BASE),
                        )
                    }),
            );
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(self.toolbar(summary, window, cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(table)
                    .children(selected.map(|exchange| self.detail(&exchange, cx))),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::{Asked, NetworkLog};

    /// A log with one request of every sort.
    fn log() -> Vec<Exchange> {
        let log = NetworkLog::default();
        let ask = |initiator, method: &'static str, url: &'static str| Asked {
            initiator,
            method,
            url,
            headers: Vec::new(),
            body: &[],
        };
        let json = vec![("content-type".to_owned(), "application/json".to_owned())];
        let probe = log.begin(ask(Initiator::Probe, "HEAD", "https://a.example/app.wasm"));
        log.answered(probe, 200, Vec::new());
        log.finished(probe);
        let data = log.begin(ask(Initiator::App, "GET", "https://a.example/api/items"));
        log.answered(data, 200, json.clone());
        log.received(data, &[0; 3000], 3000);
        log.finished(data);
        let missing = log.begin(ask(Initiator::App, "POST", "https://a.example/api/gone"));
        log.answered(missing, 404, json);
        log.received(missing, &[0; 20], 20);
        log.finished(missing);
        log.refused(
            ask(Initiator::App, "GET", "https://b.example/"),
            "another origin".into(),
        );
        log.observed(
            ask(Initiator::Page, "GET", "https://c.example/logo.png"),
            "image".into(),
        );
        log.exchanges()
    }

    fn names(kind: Kind, filter: &str, sort: Option<(Column, bool)>) -> Vec<String> {
        listed(log(), kind, filter, sort)
            .iter()
            .map(|exchange| exchange.name().to_owned())
            .collect()
    }

    #[test]
    fn requests_are_listed_by_who_made_them_and_how_they_went() {
        let all = ["app.wasm", "items", "gone", "b.example/", "logo.png"];
        assert_eq!(names(Kind::All, "", None), all);
        assert_eq!(names(Kind::Navigation, "", None), ["app.wasm"]);
        assert_eq!(names(Kind::App, "", None), ["items", "gone", "b.example/"]);
        assert_eq!(names(Kind::Page, "", None), ["logo.png"]);
        assert_eq!(names(Kind::Errors, "", None), ["gone", "b.example/"]);
    }

    #[test]
    fn the_filter_takes_words_and_what_they_must_or_must_not_match() {
        let filtered = |filter| names(Kind::All, filter, None);
        assert_eq!(filtered("API"), ["items", "gone"]);
        assert_eq!(filtered("api -gone"), ["items"]);
        assert_eq!(filtered("method:post"), ["gone"]);
        assert_eq!(filtered("status:4"), ["gone"]);
        assert_eq!(filtered("status:refused"), ["b.example/"]);
        assert_eq!(filtered("-status:200"), ["gone", "b.example/", "logo.png"]);
        assert_eq!(filtered("type:json"), ["items", "gone"]);
        assert_eq!(filtered("type:image"), ["logo.png"]);
        assert_eq!(filtered("from:page"), ["logo.png"]);
        assert_eq!(filtered("nothing-like-this"), [] as [&str; 0]);
        // A lone dash is text like any other.
        assert_eq!(filtered("-"), [] as [&str; 0]);
    }

    #[test]
    fn requests_sort_by_a_column_either_way() {
        assert_eq!(
            names(Kind::App, "", Some((Column::Size, false))),
            ["items", "gone", "b.example/"]
        );
        assert_eq!(
            names(Kind::App, "", Some((Column::Size, true))),
            ["b.example/", "gone", "items"]
        );
        assert_eq!(
            names(Kind::All, "", Some((Column::Name, true))),
            ["app.wasm", "b.example/", "gone", "items", "logo.png"]
        );
    }

    #[test]
    fn sizes_and_times_are_written_to_be_read() {
        assert_eq!(size_text(0), "0 B");
        assert_eq!(size_text(999), "999 B");
        assert_eq!(size_text(1500), "1.5 kB");
        assert_eq!(size_text(2_500_000), "2.5 MB");
        assert_eq!(time_text(Duration::from_millis(42)), "42 ms");
        assert_eq!(time_text(Duration::from_millis(1250)), "1.25 s");
    }

    #[test]
    fn a_body_is_shown_as_text_laid_out_json_or_bytes() {
        assert_eq!(body_lines(b"one\ntwo", None, true), ["one", "two"]);
        assert_eq!(
            body_lines(
                br#"{"a":[1,{"b":"x,y: {z}"}],"c":{},"d":"q\"r"}"#,
                Some("application/json"),
                true
            ),
            [
                "{",
                "  \"a\": [",
                "    1,",
                "    {",
                "      \"b\": \"x,y: {z}\"",
                "    }",
                "  ],",
                "  \"c\": {},",
                "  \"d\": \"q\\\"r\"",
                "}"
            ]
        );
        // JSON that was cut off is left as it came.
        assert_eq!(
            body_lines(br#"{"a":1"#, Some("application/json"), false),
            [r#"{"a":1"#]
        );
        // Text cut off partway through a character loses only that character.
        assert_eq!(body_lines(&"né".as_bytes()[..2], None, false), ["n"]);
        let bytes = body_lines(b"\0asm\x01\0\0\0", Some("application/wasm"), true);
        assert_eq!(
            bytes,
            [format!(
                "000000  {:<47}  .asm....",
                "00 61 73 6d 01 00 00 00"
            )]
        );
    }
}
