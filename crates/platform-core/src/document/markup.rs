//! A document as markup: what people write.
//!
//! ```text
//! document 1
//! // A comment runs to the end of its line.
//! column gap=12 padding=24 max-width=640 {
//!     "A heading" role=heading text-size=28 text-weight=700
//!     "A paragraph is just a string. It can run over
//!      several lines; the line breaks are read as spaces."
//!     "A link" link=/elsewhere text-color=#2f6fb5 hover:text-color=#3b82d0
//!     row gap=8 {
//!         "Side" "by" "side"
//!     }
//! }
//! ```
//!
//! After the first line, a document is a list of nodes. A node is a kind
//! (`box`, `row`, `column`, `scroll` or `text`), then what is said about it
//! as `name=value`, then its children between braces. A string is a `text`
//! node, and can be followed by `name=value` like any other.
//!
//! The names are `role`, `label`, `link` and the styles of `wit/ui.wit`. A
//! style that begins `hover:` or `active:` applies while the node is pointed
//! at or pressed. Lengths are a number of pixels, a percentage such as `50%`,
//! or `auto`; colours are `#rgb`, `#rrggbb` or `#rrggbbaa`; padding and
//! margin are one number, `vertical,horizontal` or `top,right,bottom,left`.
//! A value with spaces in it is quoted: `label="Open the page"`. In a
//! string, `\"` is a quotation mark, `\\` a backslash and `\n` a line break.
//! A name this does not know is an error, so that a misspelling is not
//! silently ignored.
//!
//! The nodes are placed, one under another, in a page that scrolls when it
//! is too long. Each is shown as soon as it has been read.
//!
//! Before its nodes a document may name an app that takes the page over
//! once it has arrived (`super::AppLine`):
//!
//! ```text
//! document 1
//! app counter.wasm                  // or: app counter.wasm start=first-use
//! row gap=8 {
//!     "0"
//!     "Add one" role=button listens=click
//! }
//! ```
//!
//! `listens=` says which events a node is for, so that they are kept for
//! the app until it starts: `click`, `text-changed`, `resized` and
//! `pointer`, with commas between several. It needs the `app` line, since
//! without one there is nobody to tell.
//!
//! Or a node can be given to an app, which makes what goes inside it and
//! can touch nothing else on the page (`super::Island`):
//!
//! ```text
//! document 1
//! "Two counters" role=heading
//! row gap=24 {
//!     box app=counter.wasm { "A counter is on its way." }
//!     box app=counter.wasm { "And another." }
//! }
//! ```
//!
//! `app=` goes on a node that has children (`box`, `row`, `column` or
//! `scroll`). What the document puts inside is shown until the app has
//! arrived and started, and is then replaced by what the app builds. There
//! are at most sixteen such nodes, none inside another, and none in a
//! document with an `app` line. Inside one, nodes may have `listens=`.
//! Their events are kept for the app: the node numbered `n` after the one
//! with `app=` stands for the app's own node `n`.

//!
//! # Pages that go on arriving
//!
//! A server need never end a document. What it sends later can add to the
//! page, and can change what is there, by the names nodes were given:
//!
//! ```text
//! document 1
//! events /counter/events?session=7f3a
//! column gap=12 {
//!     "0" name=count text-size=40
//!     "Add one" name=add role=button listens=click
//!     column name=log {}
//! }
//! set count "1"                         // later, as it happens
//! append log { "Added at 10:42" }
//! replace log { "Cleared" }
//! remove add
//! ```
//!
//! `name=` names a node: letters, digits, `-`, `_` and `.`, and no two
//! nodes on the page at once with the same one. Four words, where a node
//! could begin at the top of the page, change a named node:
//!
//! - `set NAME` and what could be said of the node when it was made: a
//!   string for its text, styles, `role`, `label`, `link`. Styles said are
//!   added to the node's own; those not said stay. It is one line, and
//!   takes effect at the line's end.
//! - `append NAME { … }` adds nodes at the end of those inside it.
//! - `replace NAME { … }` puts nodes in place of all those inside it.
//! - `remove NAME` takes the node away, with everything inside it.
//!
//! Each takes effect whole, when it has all arrived. Any byte the server
//! sends between them, a line break say, shows it is still there.
//!
//! `events` gives an address at the document's own origin, written from
//! the root. With it, nodes may have `listens=click` or
//! `listens=text-changed` and must then have names: the browser posts each
//! such event there, one at a time and in order, as
//!
//! ```text
//! {"node":"add","event":"click","fields":{"message":"what was typed"}}
//! {"node":"message","event":"text-changed","text":"what was ty"}
//! ```
//!
//! `fields` holds the text of every named `input` on the page. An `input`
//! is a line of text to type in; a string after it is what it starts with.
//! Nothing runs in the page: the server hears of the event and answers,
//! if it likes, with changes down the document. A document with `events`
//! cannot have an `app` line or give nodes to apps.

use std::collections::HashMap;

use super::{AppLine, Island, Start};
use crate::tree::{Mutation, NodeId, ROOT};
use crate::{
    Align, Animation, Color, Cursor, Direction, Edges, EventKind, InteractionState, Justify,
    Keyframe, Length, NodeKind, Role, Semantics, StyleProp, TextAlign,
};

/// The most nodes in a document.
const MAX_NODES: usize = 50_000;
/// How deep nodes can be inside one another.
const MAX_DEPTH: usize = 64;
/// The only version of the format there is.
const VERSION: &str = "1";

enum Token {
    /// A run of characters with no space in it: a kind, or `name=value`.
    Word(String),
    Text(String),
    Open,
    Close,
}

enum State {
    /// Before `document`.
    Start,
    /// Before the version.
    Version,
    /// After `app`, before where it is.
    App,
    /// After `events`, before where they go.
    Events,
    Body,
}

/// A node that has been named and may still have more said about it.
struct Header {
    kind: NodeKind,
    name: &'static str,
    /// `None` for a `text` node whose string has not come yet.
    text: Option<String>,
    /// Whether anything has followed the kind yet.
    bare: bool,
    style: Vec<StyleProp>,
    hover: Vec<StyleProp>,
    active: Vec<StyleProp>,
    role: Option<Role>,
    label: Option<String>,
    link: Option<String>,
    listens: Vec<EventKind>,
    /// The app the node is given to, if it is an island.
    app: Option<String>,
    /// What the node is called, for changes and events.
    called: Option<String>,
    /// The node this changes, for `set`. Otherwise it is a new one.
    existing: Option<NodeId>,
}

/// What the reader remembers of a node on the page.
struct Known {
    kind: NodeKind,
    name: Option<String>,
    children: Vec<NodeId>,
    /// The node's own styles, kept for named nodes, so that `set` can add
    /// to them.
    style: Vec<StyleProp>,
}

/// A change to a named node that is being read.
enum Change {
    /// The word has been read and the name comes next.
    Named(&'static str),
    /// `append` or `replace`: the `{` comes next.
    Opening(NodeId),
    /// Between the braces of `append` or `replace`.
    Inside,
    /// `set`: until the end of the line.
    Setting,
}

/// The most bytes that can wait to be read: one string, at its longest.
const MAX_WAITING: usize = super::MAX_SIZE;
/// How long a node's name can be.
const MAX_NAME: usize = 64;
/// The longest line that is kept to be quoted when something is wrong on
/// it, and the most of one that is quoted.
const MAX_QUOTED: usize = 200;
/// The most changes that are summed up for the developer tools between one
/// asking and the next.
const MAX_CHANGES_NOTED: usize = 256;

pub struct Reader {
    /// Bytes that have arrived and are not yet whole tokens.
    buffer: Vec<u8>,
    /// Where in the buffer the line being read begins, while that is still
    /// in the buffer.
    line_start: Option<usize>,
    /// Where in the buffer the token read last begins.
    token_at: usize,
    /// How much of the buffer has been read.
    at: usize,
    line: usize,
    state: State,
    /// The name of a `name=` whose quoted value comes next.
    awaiting_value: Option<String>,
    current: Option<Header>,
    /// The nodes that are open, outermost first. The first is the page.
    open: Vec<NodeId>,
    next: NodeId,
    batch: Vec<Mutation>,
    app: Option<AppLine>,
    /// Whether the app line can still be added to: nothing has followed it.
    app_open: bool,
    islands: Vec<Island>,
    /// How many nodes were open when the island that is open now was
    /// entered, itself included.
    island_open: Option<usize>,
    /// Where events are posted, if the document says.
    events: Option<String>,
    nodes: HashMap<NodeId, Known>,
    names: HashMap<String, NodeId>,
    /// The events the server is told of, by node.
    told: HashMap<NodeId, Vec<EventKind>>,
    change: Option<Change>,
    /// Batches that are whole, while a change that is not is being read.
    ready: Vec<Vec<Mutation>>,
    /// Whether a line has ended since the last token.
    line_ended: bool,
    /// What was wrong with the node just finished, if anything.
    fault: Option<String>,
    /// Whether the document has changed a node it made earlier.
    changes: bool,
    /// The change being read, as the document wrote its first two words,
    /// and how much was waiting to be shown when it began.
    changing: Option<(String, usize)>,
    /// The changes read whole since they were last asked for, each summed
    /// up in a line, for the developer tools.
    changed: Vec<String>,
}

impl Reader {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self {
            buffer: Vec::new(),
            line_start: Some(0),
            token_at: 0,
            at: 0,
            line: 1,
            state: State::Start,
            awaiting_value: None,
            current: None,
            open: Vec::new(),
            next: ROOT,
            batch: Vec::new(),
            app: None,
            app_open: false,
            islands: Vec::new(),
            island_open: None,
            events: None,
            nodes: HashMap::new(),
            names: HashMap::new(),
            told: HashMap::new(),
            change: None,
            ready: Vec::new(),
            line_ended: false,
            fault: None,
            changes: false,
            changing: None,
            changed: Vec::new(),
        }
    }

    /// Whether the document is one that goes on arriving: it has events to
    /// post, or has changed what it made.
    pub fn live(&self) -> bool {
        self.events.is_some() || self.changes
    }

    /// Where the document's events are posted, once it has said.
    pub fn events(&self) -> Option<&str> {
        self.events.as_deref()
    }

    /// The name the server knows `node` by, if it is told of `kind` there.
    pub fn told(&self, node: NodeId, kind: EventKind) -> Option<&str> {
        let told = self.told.get(&node)?.contains(&kind);
        self.nodes.get(&node)?.name.as_deref().filter(|_| told)
    }

    /// The named text inputs on the page.
    pub fn fields(&self) -> impl Iterator<Item = (&str, NodeId)> {
        self.names
            .iter()
            .filter(|(_, id)| {
                self.nodes
                    .get(id)
                    .is_some_and(|node| node.kind == NodeKind::TextInput)
            })
            .map(|(name, id)| (name.as_str(), *id))
    }

    /// The app the document names, once its line has been read whole.
    pub fn app(&self) -> Option<&AppLine> {
        self.app.as_ref().filter(|_| !self.app_open)
    }

    /// The islands whose nodes have been read so far.
    pub fn islands(&self) -> &[Island] {
        &self.islands
    }

    /// Reads as far as `bytes` allow. With `ended`, nothing more is coming.
    pub fn feed(&mut self, bytes: &[u8], ended: bool) -> Result<Vec<Vec<Mutation>>, String> {
        self.buffer.extend_from_slice(bytes);
        self.read(ended)
            .and_then(|()| self.fault.take().map_or(Ok(()), Err))
            .map_err(|error| format!("line {}: {error}{}", self.line, self.quote()))?;
        // The line being read is kept if it is short, to be quoted should
        // something be wrong with it.
        let keep = match self.line_start {
            Some(start) if self.at - start <= MAX_QUOTED => start,
            _ => self.at,
        };
        self.buffer.drain(..keep);
        self.at -= keep;
        self.line_start = self
            .line_start
            .filter(|start| *start >= keep)
            .map(|start| start - keep);
        self.token_at = self.token_at.saturating_sub(keep);
        if self.buffer.len() > MAX_WAITING + MAX_QUOTED {
            return Err("it is too large".into());
        }
        // A change is shown whole or not at all.
        if self.change.is_none() {
            self.release();
        }
        Ok(std::mem::take(&mut self.ready))
    }

    /// The line the token read last is on, with a mark under the token:
    /// two more lines for a message about what is wrong with it. Nothing
    /// if the line is no longer at hand.
    fn quote(&self) -> String {
        let Some(start) = self.line_start.filter(|start| *start <= self.token_at) else {
            return String::new();
        };
        let rest = &self.buffer[start..];
        let end = rest
            .iter()
            .position(|&byte| byte == b'\n')
            .unwrap_or(rest.len());
        let line = String::from_utf8_lossy(&rest[..end]);
        let before = String::from_utf8_lossy(&self.buffer[start..self.token_at]);
        let column = before.chars().count();
        // A fault found at the end of everything has no word to mark.
        if column >= MAX_QUOTED || column >= line.chars().count() {
            return String::new();
        }
        // Tabs are drawn as one space each, so that the mark lines up.
        let shown: String = line
            .chars()
            .take(MAX_QUOTED)
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let number = self.line.to_string();
        format!(
            "\n{number} | {shown}\n{} | {}^",
            " ".repeat(number.len()),
            " ".repeat(column)
        )
    }

    /// The changes the document made to its page since this was last asked,
    /// each in a line: `set count "41"`, `append log: 2 nodes`.
    pub fn take_changes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.changed)
    }

    /// Writes down the change that has just been read whole.
    fn changed(&mut self) {
        let Some((words, from)) = self.changing.take() else {
            return;
        };
        if self.changed.len() >= MAX_CHANGES_NOTED {
            return;
        }
        let made = self.batch.get(from..).unwrap_or_default();
        let count = |wanted: fn(&Mutation) -> bool| made.iter().filter(|m| wanted(m)).count();
        let nodes = count(|change| matches!(change, Mutation::CreateNode { .. }));
        let mut line = words;
        if line.starts_with("set ") {
            let text = made.iter().find_map(|change| match change {
                Mutation::SetText { text, .. } => Some(text),
                _ => None,
            });
            if let Some(text) = text {
                let short: String = text.chars().take(MAX_QUOTED).collect();
                let more = if short.len() < text.len() { "…" } else { "" };
                line.push_str(&format!(" {short:?}{more}"));
            }
            let styles = count(|change| {
                matches!(
                    change,
                    Mutation::SetStyle { .. } | Mutation::SetStateStyle { .. }
                )
            });
            if styles > 0 {
                line.push_str(" and its style");
            }
        } else if !line.starts_with("remove ") {
            line.push_str(&match nodes {
                1 => ": 1 node".to_owned(),
                nodes => format!(": {nodes} nodes"),
            });
        }
        self.changed.push(line);
    }

    /// Lets what has been read so far be shown.
    fn release(&mut self) {
        if !self.batch.is_empty() {
            self.ready.push(std::mem::take(&mut self.batch));
        }
    }

    /// Ends a `set`, whose line has ended.
    fn end_set(&mut self) {
        if matches!(self.change, Some(Change::Setting)) && self.awaiting_value.is_none() {
            self.finish_current();
            self.change = None;
            self.changed();
            self.release();
        }
    }

    /// Forgets a node that is leaving the page, and all inside it.
    fn forget(&mut self, id: NodeId) {
        let mut going = vec![id];
        while let Some(id) = going.pop() {
            if let Some(node) = self.nodes.remove(&id) {
                going.extend(node.children);
                if let Some(name) = node.name {
                    self.names.remove(&name);
                }
            }
            self.told.remove(&id);
        }
    }

    /// Begins the change `word` makes to the node called `name`.
    fn change(&mut self, word: &'static str, name: &str) -> Result<(), String> {
        let Some(&id) = self.names.get(name) else {
            return Err(format!("`{word} {name}`: no node is called `{name}`"));
        };
        let kind = self.nodes.get(&id).map_or(NodeKind::Box, |node| node.kind);
        let holds = matches!(kind, NodeKind::Box | NodeKind::Scroll);
        self.changing = Some((format!("{word} {name}"), self.batch.len()));
        match word {
            "remove" => {
                for node in self.nodes.values_mut() {
                    node.children.retain(|&child| child != id);
                }
                self.forget(id);
                self.batch.push(Mutation::Remove { id });
                self.change = None;
                self.changed();
                self.release();
            }
            "set" => {
                self.begin(kind, "set", None)?;
                self.current_mut().existing = Some(id);
                self.change = Some(Change::Setting);
                self.line_ended = false;
            }
            _ if !holds => {
                return Err(format!(
                    "`{word} {name}`: `{name}` is not a node that has others inside it"
                ));
            }
            _ => {
                if word == "replace" {
                    let inside = self
                        .nodes
                        .get_mut(&id)
                        .map(|node| std::mem::take(&mut node.children))
                        .unwrap_or_default();
                    for child in inside {
                        self.forget(child);
                        self.batch.push(Mutation::Remove { id: child });
                    }
                }
                self.change = Some(Change::Opening(id));
            }
        }
        Ok(())
    }

    fn read(&mut self, ended: bool) -> Result<(), String> {
        while let Some(token) = self.token(ended)? {
            if std::mem::take(&mut self.line_ended) {
                self.end_set();
            }
            self.take(token)?;
            if let Some(fault) = self.fault.take() {
                return Err(fault);
            }
        }
        if self.line_ended || ended {
            self.end_set();
        }
        if !ended {
            return Ok(());
        }
        if self.change.is_some() {
            return Err("it ends in the middle of a change".into());
        }
        if let Some(name) = &self.awaiting_value {
            return Err(format!("`{name}=` has no value"));
        }
        match self.state {
            State::Body => {}
            State::App => return Err("`app` does not say where the app is".into()),
            State::Events => return Err("`events` does not say where they go".into()),
            State::Start | State::Version => return Err(not_a_document()),
        }
        self.app_open = false;
        self.finish_current();
        match self.open.len() {
            1 => Ok(()),
            _ => Err("a `{` is never closed".into()),
        }
    }

    /// The next whole token, or `None` if more bytes are needed to tell.
    fn token(&mut self, ended: bool) -> Result<Option<Token>, String> {
        // Space and comments first.
        loop {
            let rest = &self.buffer[self.at..];
            match rest {
                [b'\n', ..] => {
                    self.line += 1;
                    self.at += 1;
                    self.line_start = Some(self.at);
                    self.line_ended = true;
                }
                [byte, ..] if byte.is_ascii_whitespace() => self.at += 1,
                [b'/', b'/', ..] => match rest.iter().position(|&byte| byte == b'\n') {
                    Some(end) => self.at += end,
                    None if ended => self.at = self.buffer.len(),
                    None => return Ok(None),
                },
                // Possibly the start of a comment.
                [b'/'] if !ended => return Ok(None),
                _ => break,
            }
        }
        self.token_at = self.at;
        let rest = &self.buffer[self.at..];
        let Some(&first) = rest.first() else {
            return Ok(None);
        };
        match first {
            b'{' | b'}' => {
                self.at += 1;
                Ok(Some(if first == b'{' {
                    Token::Open
                } else {
                    Token::Close
                }))
            }
            b'"' => {
                let mut end = 1;
                loop {
                    match rest.get(end) {
                        Some(b'"') => break,
                        Some(b'\\') => end += 2,
                        Some(_) => end += 1,
                        None if ended => return Err("a string is never closed".into()),
                        None => return Ok(None),
                    }
                }
                let (text, lines) = unquote(&rest[1..end])?;
                // A string that runs over lines ends on a later one.
                if let Some(last) = rest[..end].iter().rposition(|&byte| byte == b'\n') {
                    self.line_start = Some(self.at + last + 1);
                }
                self.at += end + 1;
                self.line += lines;
                Ok(Some(Token::Text(text)))
            }
            _ => {
                let is_end = |byte: &u8| byte.is_ascii_whitespace() || b"{}\"".contains(byte);
                let end = match rest.iter().position(is_end) {
                    // `name="…"`: the name ends at the quotation mark.
                    Some(end) => end,
                    None if ended => rest.len(),
                    None => return Ok(None),
                };
                let word = std::str::from_utf8(&rest[..end]).map_err(|_| not_text())?;
                let word = word.to_owned();
                self.at += end;
                Ok(Some(Token::Word(word)))
            }
        }
    }

    fn take(&mut self, token: Token) -> Result<(), String> {
        if let Some(name) = self.awaiting_value.take() {
            return match token {
                Token::Text(value) => self.say(&name, &value),
                _ => Err(format!("`{name}=` has no value")),
            };
        }
        // What follows `app counter.wasm` on its line, if anything.
        if std::mem::take(&mut self.app_open)
            && let (Token::Word(word), Some(app)) = (&token, &mut self.app)
            && let Some(start) = word.strip_prefix("start=")
        {
            app.start = match start {
                "load" => Start::Load,
                "first-use" => Start::FirstUse,
                _ => return Err(format!("`{word}` is not `start=load` or `start=first-use`")),
            };
            return Ok(());
        }
        match self.change.take() {
            Some(Change::Named(word)) => {
                return match token {
                    Token::Word(name) => self.change(word, &name),
                    _ => Err(format!("`{word}` is followed by the name of a node")),
                };
            }
            Some(Change::Opening(id)) => {
                return match token {
                    Token::Open => {
                        self.open.push(id);
                        self.change = Some(Change::Inside);
                        Ok(())
                    }
                    _ => Err("what is added comes between `{` and `}`".into()),
                };
            }
            change => self.change = change,
        }
        match (&self.state, token) {
            (State::Events, Token::Word(url) | Token::Text(url)) => {
                let from_root = url.starts_with('/') && !url.starts_with("//");
                if !from_root || url.len() > 2048 || url.chars().any(char::is_whitespace) {
                    return Err(
                        "`events` is followed by an address at the document's own origin, \
                         written from the root: `/events`"
                            .into(),
                    );
                }
                self.events = Some(url);
                self.state = State::Body;
            }
            (State::Events, _) => return Err("`events` does not say where they go".into()),
            (State::Body, Token::Word(word)) if word == "events" => {
                let begun = self.current.is_some() || self.next > ROOT + 1;
                if self.events.is_some() {
                    return Err("a document says once where its events go".into());
                }
                if self.app.is_some() {
                    return Err("a document with an `app` line cannot also have `events`".into());
                }
                if begun {
                    return Err("`events` comes before the document's nodes".into());
                }
                self.state = State::Events;
            }
            (State::Body, Token::Word(word))
                if self.open.len() == 1
                    && self.change.is_none()
                    && matches!(word.as_str(), "set" | "append" | "replace" | "remove") =>
            {
                self.finish_current();
                // What came before is whole, and need not wait for this.
                self.release();
                self.changes = true;
                self.change = Some(Change::Named(match word.as_str() {
                    "set" => "set",
                    "append" => "append",
                    "replace" => "replace",
                    _ => "remove",
                }));
            }
            (State::App, Token::Word(url) | Token::Text(url)) => {
                let app = AppLine {
                    url,
                    start: Start::default(),
                };
                app.check()?;
                self.app = Some(app);
                self.app_open = true;
                self.state = State::Body;
            }
            (State::App, _) => return Err("`app` does not say where the app is".into()),
            (State::Body, Token::Word(word)) if word == "app" => {
                // The page itself is the one node there is before any other.
                let begun = self.current.is_some() || self.next > ROOT + 1;
                if self.app.is_some() {
                    return Err("a document names one app".into());
                }
                if self.events.is_some() {
                    return Err("a document with `events` cannot also have an `app` line".into());
                }
                if begun {
                    return Err("`app` comes before the document's nodes".into());
                }
                self.state = State::App;
            }
            (State::Start, Token::Word(word)) if word == "document" => {
                self.state = State::Version;
            }
            (State::Start, _) => return Err(not_a_document()),
            (State::Version, Token::Word(word)) if word == VERSION => {
                self.state = State::Body;
                // The page: fills the window and scrolls.
                let page = self.create(NodeKind::Scroll);
                self.batch.push(Mutation::SetStyle {
                    id: page,
                    style: vec![
                        StyleProp::Direction(Direction::Column),
                        StyleProp::Width(Length::Fraction(1.0)),
                        StyleProp::Height(Length::Fraction(1.0)),
                    ],
                });
                self.batch.push(Mutation::AppendChild {
                    parent: ROOT,
                    child: page,
                });
                self.open.push(page);
                self.nodes.insert(
                    page,
                    Known {
                        kind: NodeKind::Scroll,
                        name: None,
                        children: Vec::new(),
                        style: Vec::new(),
                    },
                );
            }
            (State::Version, Token::Word(word)) => {
                return Err(format!(
                    "it is version {word}, which this browser cannot read"
                ));
            }
            (State::Version, _) => return Err(not_a_document()),
            (State::Body, Token::Word(word)) => match word.split_once('=') {
                Some((name, "")) => self.awaiting_value = Some(name.to_owned()),
                Some((name, value)) => self.say(name, value)?,
                None => {
                    let (kind, name, direction) = match word.as_str() {
                        "box" => (NodeKind::Box, "box", None),
                        "row" => (NodeKind::Box, "row", Some(Direction::Row)),
                        "column" => (NodeKind::Box, "column", Some(Direction::Column)),
                        "scroll" => (NodeKind::Scroll, "scroll", Some(Direction::Column)),
                        "text" => (NodeKind::Text, "text", None),
                        "input" => (NodeKind::TextInput, "input", None),
                        other => return Err(format!("`{other}` is not a kind of node")),
                    };
                    self.begin(kind, name, None)?;
                    let style = direction.map(StyleProp::Direction);
                    self.current_mut().style.extend(style);
                }
            },
            (State::Body, Token::Text(text)) => match &mut self.current {
                // `text "…"`: the string is the node's own. For an `input`
                // it is what the field holds.
                Some(header)
                    if (header.bare || header.existing.is_some())
                        && header.text.is_none()
                        && matches!(header.kind, NodeKind::Text | NodeKind::TextInput) =>
                {
                    header.text = Some(text);
                    header.bare = false;
                }
                Some(header) if header.existing.is_some() => {
                    return Err("`set` gives a string only to a `text` or an `input`".into());
                }
                _ => self.begin(NodeKind::Text, "text", Some(text))?,
            },
            (State::Body, Token::Open) => {
                let name = match &self.current {
                    Some(header) if header.existing.is_some() => {
                        return Err("`set` changes the node itself: `append` adds inside it".into());
                    }
                    Some(header)
                        if !matches!(header.kind, NodeKind::Text | NodeKind::TextInput) =>
                    {
                        header.name
                    }
                    Some(header) => {
                        return Err(format!("a `{}` node cannot have children", header.name));
                    }
                    None => return Err("a `{` must follow a node".into()),
                };
                if self.open.len() >= MAX_DEPTH {
                    return Err(format!(
                        "nodes are more than {MAX_DEPTH} deep at this `{name}`"
                    ));
                }
                let id = self.finish_current();
                self.open.extend(id);
                if self.islands.last().map(|island| island.node) == id {
                    self.island_open = Some(self.open.len());
                }
            }
            (State::Body, Token::Close) => {
                self.finish_current();
                if self.open.len() == 1 {
                    return Err("a `}` closes nothing".into());
                }
                self.open.pop();
                if self.island_open > Some(self.open.len()) {
                    self.island_open = None;
                }
                if self.open.len() == 1 && matches!(self.change, Some(Change::Inside)) {
                    self.change = None;
                    self.changed();
                    self.release();
                }
            }
        }
        Ok(())
    }

    fn create(&mut self, kind: NodeKind) -> NodeId {
        self.next += 1;
        self.batch.push(Mutation::CreateNode {
            id: self.next,
            kind,
        });
        self.next
    }

    /// Starts a node, ending the one before it.
    fn begin(
        &mut self,
        kind: NodeKind,
        name: &'static str,
        text: Option<String>,
    ) -> Result<(), String> {
        self.finish_current();
        if self.nodes.len() >= MAX_NODES || self.next == NodeId::MAX {
            return Err(format!("it has more than {MAX_NODES} nodes"));
        }
        self.current = Some(Header {
            kind,
            name,
            bare: text.is_none(),
            text,
            style: Vec::new(),
            hover: Vec::new(),
            active: Vec::new(),
            role: None,
            label: None,
            link: None,
            listens: Vec::new(),
            app: None,
            called: None,
            existing: None,
        });
        Ok(())
    }

    fn current_mut(&mut self) -> &mut Header {
        self.current.as_mut().expect("a node was just begun")
    }

    /// Takes one `name=value` about the current node.
    fn say(&mut self, name: &str, value: &str) -> Result<(), String> {
        let Some(header) = &mut self.current else {
            return Err(format!("`{name}={value}` comes before any node"));
        };
        header.bare = false;
        let not_a_style = || format!("`{name}={value}` is not a style");
        if header.existing.is_some() && matches!(name, "name" | "listens" | "app") {
            return Err(format!("`set` cannot change a node's `{name}=`"));
        }
        match name {
            "name" => {
                let fits = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
                if value.is_empty() || value.len() > MAX_NAME || !value.chars().all(fits) {
                    return Err(format!(
                        "`name={value}` is not a name: letters, digits, `-`, `_` and `.`, \
                         at most {MAX_NAME}"
                    ));
                }
                if self.names.contains_key(value) {
                    return Err(format!("two nodes are called `{value}`"));
                }
                header.called = Some(value.to_owned());
            }
            "role" => header.role = Some(role(value)?),
            "label" => header.label = Some(value.to_owned()),
            "link" => header.link = Some(value.to_owned()),
            "listens" => {
                if self.app.is_none() && self.island_open.is_none() && self.events.is_none() {
                    return Err(
                        "`listens=` needs an `app` line or `events`, or to be inside a node \
                         with `app=`: there is nobody else to tell"
                            .into(),
                    );
                }
                let posted = self.events.is_some();
                for kind in value.split(',') {
                    if posted && !matches!(kind, "click" | "text-changed") {
                        return Err(format!(
                            "`listens={kind}`: a document's server is told of `click` and \
                             `text-changed` only"
                        ));
                    }
                    let kind = match kind {
                        "click" => EventKind::Click,
                        "text-changed" => EventKind::TextChanged,
                        "resized" => EventKind::Resized,
                        "pointer" => EventKind::Pointer,
                        "wheel" => EventKind::Wheel,
                        "keys" => EventKind::Keys,
                        _ => return Err(format!("`{kind}` is not an event to listen for")),
                    };
                    if !header.listens.contains(&kind) {
                        header.listens.push(kind);
                    }
                }
            }
            "app" => {
                if header.kind == NodeKind::Text {
                    return Err(
                        "`app=` goes on a `box`, `row`, `column` or `scroll`: the app makes \
                         what is inside the node, and a `text` node has no inside"
                            .into(),
                    );
                }
                if self.app.is_some() {
                    return Err(
                        "a document with an `app` line cannot also give part of its page to \
                         an app"
                            .into(),
                    );
                }
                if self.events.is_some() {
                    return Err(
                        "a document with `events` cannot also give part of its page to an app"
                            .into(),
                    );
                }
                if self.island_open.is_some() {
                    return Err("a node with `app=` cannot be inside another".into());
                }
                if header.app.is_some() {
                    return Err("a node is given to one app".into());
                }
                if self.islands.len() >= super::MAX_ISLANDS {
                    return Err(super::stream::too_many_islands());
                }
                let island = Island {
                    node: ROOT,
                    url: value.to_owned(),
                };
                island.check()?;
                header.app = Some(island.url);
            }
            _ => {
                let (style, name) = match name.split_once(':') {
                    Some(("hover", name)) => (&mut header.hover, name),
                    Some(("active", name)) => (&mut header.active, name),
                    Some(_) => return Err(not_a_style()),
                    None => (&mut header.style, name),
                };
                style.push(style_prop(name, value).ok_or_else(not_a_style)?);
            }
        }
        Ok(())
    }

    /// Writes the current node, if there is one, into its parent: everything
    /// about it has been said. Its children, if any, follow.
    fn finish_current(&mut self) -> Option<NodeId> {
        let mut header = self.current.take()?;
        let id = match header.existing {
            Some(id) => id,
            None => self.create(header.kind),
        };
        match (header.kind, header.text.take()) {
            (_, Some(text)) => self.batch.push(Mutation::SetText { id, text }),
            (NodeKind::Text, None) if header.existing.is_none() => {
                let text = String::new();
                self.batch.push(Mutation::SetText { id, text });
            }
            _ => {}
        }
        if let (Some(_), Some(known)) = (header.existing, self.nodes.get_mut(&id)) {
            // What is said is added to what the node has.
            if !header.style.is_empty() {
                let same = std::mem::discriminant::<StyleProp>;
                known
                    .style
                    .retain(|had| !header.style.iter().any(|new| same(new) == same(had)));
                known.style.append(&mut header.style);
                header.style = known.style.clone();
            }
        }
        if !header.style.is_empty() {
            let style = header.style.clone();
            self.batch.push(Mutation::SetStyle { id, style });
        }
        for (state, style) in [
            (InteractionState::Hover, header.hover),
            (InteractionState::Active, header.active),
        ] {
            if !style.is_empty() {
                self.batch
                    .push(Mutation::SetStateStyle { id, state, style });
            }
        }
        if header.role.is_some() || header.label.is_some() {
            let semantics = Semantics {
                role: header.role.unwrap_or(Role::None),
                label: header.label,
            };
            self.batch.push(Mutation::SetSemantics { id, semantics });
        }
        if header.link.is_some() {
            let url = header.link;
            self.batch.push(Mutation::SetLink { id, url });
        }
        if header.existing.is_some() {
            return Some(id);
        }
        let posted = self.events.is_some() && self.island_open.is_none();
        if posted && !header.listens.is_empty() {
            if header.called.is_none() {
                self.fault = Some(
                    "a node with `listens=` needs a `name=`, for the server to know it by".into(),
                );
            }
            self.told.insert(id, header.listens.clone());
        }
        // The browser holds what is typed. It is asked for here so that it
        // can be sent along with a press.
        let field = posted && header.kind == NodeKind::TextInput && header.called.is_some();
        if field && !header.listens.contains(&EventKind::TextChanged) {
            header.listens.push(EventKind::TextChanged);
        }
        for kind in header.listens {
            self.batch.push(Mutation::Listen { id, kind });
        }
        if let Some(url) = header.app {
            self.islands.push(Island { node: id, url });
        }
        let parent = *self.open.last().expect("the page is always open");
        self.batch.push(Mutation::AppendChild { parent, child: id });
        if let Some(name) = &header.called {
            self.names.insert(name.clone(), id);
        }
        if let Some(parent) = self.nodes.get_mut(&parent) {
            parent.children.push(id);
        }
        self.nodes.insert(
            id,
            Known {
                kind: header.kind,
                style: match header.called {
                    Some(_) => header.style,
                    None => Vec::new(),
                },
                name: header.called,
                children: Vec::new(),
            },
        );
        Some(id)
    }
}

fn not_a_document() -> String {
    format!("it does not begin with `document {VERSION}`")
}

fn not_text() -> String {
    "it is not text (UTF-8)".into()
}

/// The text between a string's quotation marks, and how many lines it ran
/// over.
fn unquote(bytes: &[u8]) -> Result<(String, usize), String> {
    let raw = std::str::from_utf8(bytes).map_err(|_| not_text())?;
    let lines = raw.matches('\n').count();
    let mut text = String::with_capacity(raw.len());
    let mut characters = raw.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '\\' => match characters.next() {
                Some('"') => text.push('"'),
                Some('\\') => text.push('\\'),
                Some('n') => text.push('\n'),
                Some(other) => return Err(format!("`\\{other}` means nothing in a string")),
                None => return Err("a string is never closed".into()),
            },
            // A line break as written, with the indentation around it, is
            // one space: paragraphs can be wrapped in the source.
            '\n' | '\r' => {
                while text.ends_with([' ', '\t']) {
                    text.pop();
                }
                while characters
                    .next_if(|next| next.is_ascii_whitespace())
                    .is_some()
                {}
                text.push(' ');
            }
            other => text.push(other),
        }
    }
    Ok((text, lines))
}

fn role(name: &str) -> Result<Role, String> {
    Ok(match name {
        "none" => Role::None,
        "button" => Role::Button,
        "heading" => Role::Heading,
        "label" => Role::Label,
        "link" => Role::Link,
        "list" => Role::List,
        "list-item" => Role::ListItem,
        "group" => Role::Group,
        "image" => Role::Image,
        other => return Err(format!("`{other}` is not a role")),
    })
}

/// Reads one style property as markup writes it: its name and its value.
pub fn style_prop(name: &str, value: &str) -> Option<StyleProp> {
    Some(match name {
        "direction" => StyleProp::Direction(match value {
            "row" => Direction::Row,
            "column" => Direction::Column,
            _ => return None,
        }),
        "wrap" => StyleProp::Wrap(match value {
            "true" => true,
            "false" => false,
            _ => return None,
        }),
        "justify" => StyleProp::Justify(match value {
            "start" => Justify::Start,
            "center" => Justify::Center,
            "end" => Justify::End,
            "space-between" => Justify::SpaceBetween,
            "space-around" => Justify::SpaceAround,
            _ => return None,
        }),
        "align-items" => StyleProp::AlignItems(match value {
            "start" => Align::Start,
            "center" => Align::Center,
            "end" => Align::End,
            "stretch" => Align::Stretch,
            _ => return None,
        }),
        "gap" => StyleProp::Gap(number(value)?),
        "grow" => StyleProp::Grow(number(value)?),
        "shrink" => StyleProp::Shrink(number(value)?),
        "width" => StyleProp::Width(length(value)?),
        "height" => StyleProp::Height(length(value)?),
        "min-width" => StyleProp::MinWidth(length(value)?),
        "min-height" => StyleProp::MinHeight(length(value)?),
        "max-width" => StyleProp::MaxWidth(length(value)?),
        "max-height" => StyleProp::MaxHeight(length(value)?),
        "padding" => StyleProp::Padding(edges(value)?),
        "margin" => StyleProp::Margin(edges(value)?),
        "background" => StyleProp::Background(color(value)?),
        "border-width" => StyleProp::BorderWidth(number(value)?),
        "border-color" => StyleProp::BorderColor(color(value)?),
        "corner-radius" => StyleProp::CornerRadius(number(value)?),
        "opacity" => StyleProp::Opacity(number(value)?),
        "cursor" => StyleProp::Cursor(match value {
            "default" => Cursor::Default,
            "pointer" => Cursor::Pointer,
            "text" => Cursor::Text,
            _ => return None,
        }),
        "text-color" => StyleProp::TextColor(color(value)?),
        "text-size" => StyleProp::TextSize(number(value)?),
        "text-weight" => StyleProp::TextWeight(value.parse().ok()?),
        "transition" => StyleProp::Transition(value.parse().ok()?),
        "appear" => StyleProp::Appear(value.parse().ok()?),
        "offset-x" => StyleProp::OffsetX(number(value)?),
        "offset-y" => StyleProp::OffsetY(number(value)?),
        "clip" => StyleProp::Clip(match value {
            "true" => true,
            "false" => false,
            _ => return None,
        }),
        "rotate" => StyleProp::Rotate(number(value)?),
        "animation" => StyleProp::Animation(animation(value)?),
        "text-align" => StyleProp::TextAlign(match value {
            "start" => TextAlign::Start,
            "center" => TextAlign::Center,
            "end" => TextAlign::End,
            _ => return None,
        }),
        _ => return None,
    })
}

/// A style property as markup writes it: its name and its value. What
/// [`style_prop`] reads back as the same property, for values it can read.
pub fn style_text(prop: &StyleProp) -> (&'static str, String) {
    let length = |length: &Length| match length {
        Length::Px(pixels) => pixels.to_string(),
        Length::Fraction(fraction) => format!("{}%", fraction * 100.0),
        Length::Auto => "auto".to_owned(),
    };
    let color = |color: &Color| match color.a {
        255 => format!("#{:02x}{:02x}{:02x}", color.r, color.g, color.b),
        alpha => format!("#{:02x}{:02x}{:02x}{alpha:02x}", color.r, color.g, color.b),
    };
    let edges = |edges: &Edges| {
        let Edges {
            top,
            right,
            bottom,
            left,
        } = *edges;
        if top == bottom && left == right {
            match top == left {
                true => top.to_string(),
                false => format!("{top},{right}"),
            }
        } else {
            format!("{top},{right},{bottom},{left}")
        }
    };
    let word = |word: &'static str| word.to_owned();
    match prop {
        StyleProp::Direction(direction) => (
            "direction",
            word(match direction {
                Direction::Row => "row",
                Direction::Column => "column",
            }),
        ),
        StyleProp::Wrap(wrap) => ("wrap", wrap.to_string()),
        StyleProp::Justify(justify) => (
            "justify",
            word(match justify {
                Justify::Start => "start",
                Justify::Center => "center",
                Justify::End => "end",
                Justify::SpaceBetween => "space-between",
                Justify::SpaceAround => "space-around",
            }),
        ),
        StyleProp::AlignItems(align) => (
            "align-items",
            word(match align {
                Align::Start => "start",
                Align::Center => "center",
                Align::End => "end",
                Align::Stretch => "stretch",
            }),
        ),
        StyleProp::Gap(gap) => ("gap", gap.to_string()),
        StyleProp::Grow(grow) => ("grow", grow.to_string()),
        StyleProp::Shrink(shrink) => ("shrink", shrink.to_string()),
        StyleProp::Width(width) => ("width", length(width)),
        StyleProp::Height(height) => ("height", length(height)),
        StyleProp::MinWidth(width) => ("min-width", length(width)),
        StyleProp::MinHeight(height) => ("min-height", length(height)),
        StyleProp::MaxWidth(width) => ("max-width", length(width)),
        StyleProp::MaxHeight(height) => ("max-height", length(height)),
        StyleProp::Padding(padding) => ("padding", edges(padding)),
        StyleProp::Margin(margin) => ("margin", edges(margin)),
        StyleProp::Background(background) => ("background", color(background)),
        StyleProp::BorderWidth(width) => ("border-width", width.to_string()),
        StyleProp::BorderColor(border) => ("border-color", color(border)),
        StyleProp::CornerRadius(radius) => ("corner-radius", radius.to_string()),
        StyleProp::Opacity(opacity) => ("opacity", opacity.to_string()),
        StyleProp::Transition(lasts) => ("transition", lasts.to_string()),
        StyleProp::Appear(lasts) => ("appear", lasts.to_string()),
        StyleProp::OffsetX(by) => ("offset-x", by.to_string()),
        StyleProp::OffsetY(by) => ("offset-y", by.to_string()),
        StyleProp::Clip(clip) => ("clip", clip.to_string()),
        StyleProp::Rotate(degrees) => ("rotate", degrees.to_string()),
        StyleProp::Animation(animation) => ("animation", animation_text(animation)),
        StyleProp::Cursor(cursor) => (
            "cursor",
            word(match cursor {
                Cursor::Default => "default",
                Cursor::Pointer => "pointer",
                Cursor::Text => "text",
            }),
        ),
        StyleProp::TextColor(text) => ("text-color", color(text)),
        StyleProp::TextSize(size) => ("text-size", size.to_string()),
        StyleProp::TextWeight(weight) => ("text-weight", weight.to_string()),
        StyleProp::TextAlign(align) => (
            "text-align",
            word(match align {
                TextAlign::Start => "start",
                TextAlign::Center => "center",
                TextAlign::End => "end",
            }),
        ),
    }
}

/// Reads an animation as markup writes one: how long a run takes, in
/// milliseconds, then `forever` or `x3` for how many runs (one, if neither)
/// and `alternate` if every second run goes backwards; then a frame after
/// each `;`, which is how far through a run it is and what the node looks
/// like there.
///
/// ```text
/// animation="1200 forever alternate; 0% opacity=1; 100% opacity=0.3 offset-y=-4"
/// ```
fn animation(value: &str) -> Option<Animation> {
    let mut parts = value.split(';').map(str::trim);
    let mut head = parts.next()?.split_whitespace();
    let mut animation = Animation {
        duration: head.next()?.parse().ok()?,
        repeat: 1,
        alternate: false,
        frames: Vec::new(),
    };
    for word in head {
        match word {
            "forever" => animation.repeat = 0,
            "alternate" => animation.alternate = true,
            times => {
                animation.repeat = times.strip_prefix('x')?.parse().ok()?;
                // Nought is how `forever` is kept, not something to write.
                if animation.repeat == 0 {
                    return None;
                }
            }
        }
    }
    for part in parts {
        let mut words = part.split_whitespace();
        let at = number(words.next()?.strip_suffix('%')?)? / 100.0;
        if !(0.0..=1.0).contains(&at) {
            return None;
        }
        let mut frame = Keyframe {
            at,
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
        };
        for said in words {
            let (name, value) = said.split_once('=')?;
            match name {
                "background" => frame.background = Some(color(value)?),
                "border-color" => frame.border_color = Some(color(value)?),
                "text-color" => frame.text_color = Some(color(value)?),
                "opacity" => frame.opacity = Some(number(value)?),
                "corner-radius" => frame.corner_radius = Some(number(value)?),
                "border-width" => frame.border_width = Some(number(value)?),
                "offset-x" => frame.offset_x = Some(number(value)?),
                "offset-y" => frame.offset_y = Some(number(value)?),
                "width" => frame.width = Some(number(value)?),
                "height" => frame.height = Some(number(value)?),
                "rotate" => frame.rotate = Some(number(value)?),
                _ => return None,
            }
        }
        animation.frames.push(frame);
    }
    (!animation.frames.is_empty()).then_some(animation)
}

fn animation_text(animation: &Animation) -> String {
    let colour = |colour: &Color| match colour.a {
        255 => format!("#{:02x}{:02x}{:02x}", colour.r, colour.g, colour.b),
        alpha => format!(
            "#{:02x}{:02x}{:02x}{alpha:02x}",
            colour.r, colour.g, colour.b
        ),
    };
    let mut text = animation.duration.to_string();
    match animation.repeat {
        0 => text.push_str(" forever"),
        1 => {}
        times => text.push_str(&format!(" x{times}")),
    }
    if animation.alternate {
        text.push_str(" alternate");
    }
    for frame in &animation.frames {
        text.push_str(&format!("; {}%", frame.at * 100.0));
        let mut say = |name: &str, value: Option<String>| {
            if let Some(value) = value {
                text.push_str(&format!(" {name}={value}"));
            }
        };
        say("background", frame.background.as_ref().map(colour));
        say("border-color", frame.border_color.as_ref().map(colour));
        say("text-color", frame.text_color.as_ref().map(colour));
        say("opacity", frame.opacity.map(|value| value.to_string()));
        say(
            "corner-radius",
            frame.corner_radius.map(|value| value.to_string()),
        );
        say(
            "border-width",
            frame.border_width.map(|value| value.to_string()),
        );
        say("offset-x", frame.offset_x.map(|value| value.to_string()));
        say("offset-y", frame.offset_y.map(|value| value.to_string()));
        say("width", frame.width.map(|value| value.to_string()));
        say("height", frame.height.map(|value| value.to_string()));
        say("rotate", frame.rotate.map(|value| value.to_string()));
    }
    text
}

fn number(value: &str) -> Option<f32> {
    // Digits only: not `inf`, `nan` or `1e9`.
    let plain = |byte: u8| byte.is_ascii_digit() || byte == b'.' || byte == b'-';
    if value.is_empty() || !value.bytes().all(plain) {
        return None;
    }
    value.parse().ok().filter(|number: &f32| number.is_finite())
}

fn length(value: &str) -> Option<Length> {
    if value == "auto" {
        return Some(Length::Auto);
    }
    match value.strip_suffix('%') {
        Some(percent) => Some(Length::Fraction(number(percent)? / 100.0)),
        None => Some(Length::Px(number(value)?)),
    }
}

fn edges(value: &str) -> Option<Edges> {
    let sides = |top, right, bottom, left| Edges {
        top,
        right,
        bottom,
        left,
    };
    let numbers: Vec<f32> = value.split(',').map(number).collect::<Option<_>>()?;
    match numbers[..] {
        [all] => Some(sides(all, all, all, all)),
        [vertical, horizontal] => Some(sides(vertical, horizontal, vertical, horizontal)),
        [top, right, bottom, left] => Some(sides(top, right, bottom, left)),
        _ => None,
    }
}

fn color(value: &str) -> Option<Color> {
    let hex = value.strip_prefix('#')?;
    if !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let digit = |index: usize| u8::from_str_radix(&hex[index..=index], 16).ok();
    let pair = |index: usize| u8::from_str_radix(&hex[index..index + 2], 16).ok();
    Some(match hex.len() {
        3 => Color {
            r: digit(0)? * 17,
            g: digit(1)? * 17,
            b: digit(2)? * 17,
            a: 255,
        },
        6 | 8 => Color {
            r: pair(0)?,
            g: pair(2)?,
            b: pair(4)?,
            a: if hex.len() == 8 { pair(6)? } else { 255 },
        },
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Tree;

    #[test]
    fn a_style_property_is_written_as_it_is_read() {
        for (name, value) in [
            ("direction", "row"),
            ("wrap", "true"),
            ("justify", "space-between"),
            ("align-items", "stretch"),
            ("gap", "8"),
            ("grow", "1"),
            ("width", "50%"),
            ("height", "auto"),
            ("max-width", "640"),
            ("padding", "12"),
            ("padding", "12,16"),
            ("margin", "1,2,3,4"),
            ("background", "#ffcc00"),
            ("border-color", "#00000080"),
            ("border-width", "1.5"),
            ("opacity", "0.5"),
            ("cursor", "pointer"),
            ("text-color", "#336699"),
            ("text-size", "14"),
            ("text-weight", "700"),
            ("text-align", "center"),
            ("transition", "160"),
            ("appear", "240"),
            ("offset-x", "-12"),
            ("offset-y", "4.5"),
            (
                "animation",
                "1200 forever alternate; 0% opacity=1; 50% background=#ff000080 offset-y=-4; 100% opacity=0.25",
            ),
            ("animation", "300 x3; 100% corner-radius=12"),
            ("rotate", "45"),
            ("clip", "true"),
            ("animation", "900 forever; 100% rotate=360"),
        ] {
            let prop = style_prop(name, value).unwrap();
            assert_eq!(style_text(&prop), (name, value.to_owned()));
        }
        // What cannot be read back is still written, and read as nothing.
        let (name, value) = style_text(&StyleProp::Gap(f32::NAN));
        assert_eq!(style_prop(name, &value), None);
    }

    fn read(document: &str) -> Result<Vec<Vec<Mutation>>, String> {
        Reader::new().feed(document.as_bytes(), true)
    }

    fn tree_of(document: &str) -> Tree {
        let mut tree = Tree::new();
        for batch in read(document).unwrap() {
            tree.apply(batch).unwrap();
        }
        tree
    }

    #[test]
    fn each_change_to_the_page_is_summed_up_in_a_line() {
        let mut reader = Reader::new();
        let page = "document 1\n\"0\" name=count\ncolumn name=log { \"first\" name=one }\n";
        reader.feed(page.as_bytes(), false).unwrap();
        // Building the page is not a change to it.
        assert_eq!(reader.take_changes(), [""; 0]);
        let changes = "set count \"41\"\nset count text-color=#f00\n\
                       append log { \"a\" row { \"b\" } }\nreplace log { \"only\" }\nremove count\n";
        // However it is cut as it arrives, each is told once it is whole.
        for cut in 1..changes.len() {
            let mut reader = Reader::new();
            reader.feed(page.as_bytes(), false).unwrap();
            reader.feed(&changes.as_bytes()[..cut], false).unwrap();
            let mut told = reader.take_changes();
            reader.feed(&changes.as_bytes()[cut..], false).unwrap();
            told.extend(reader.take_changes());
            assert_eq!(
                told,
                [
                    "set count \"41\"",
                    "set count and its style",
                    "append log: 3 nodes",
                    "replace log: 1 node",
                    "remove count",
                ],
                "cut at {cut}"
            );
        }
    }

    #[test]
    fn a_fault_quotes_its_line_and_marks_the_place() {
        let fault = |document: &str| read(document).unwrap_err();
        assert_eq!(
            fault("document 1\ncolumn {\n    \"Hello\" role=banner gap=3\n}"),
            "line 3: `banner` is not a role\n3 |     \"Hello\" role=banner gap=3\n  |             ^"
        );
        // A tab is drawn as a space, so the mark stays under the word.
        assert_eq!(
            fault("document 1\n\tbox {\n\t\tsprocket\n}"),
            "line 3: `sprocket` is not a kind of node\n3 |   sprocket\n  |   ^"
        );
        // The same wherever the document happens to be cut as it arrives.
        let whole = "document 1\ncolumn {\n  \"a\"\n  \"b\" role=banner\n}";
        for cut in 1..whole.len() {
            let mut reader = Reader::new();
            let first = reader.feed(&whole.as_bytes()[..cut], false);
            let error = first.and_then(|_| reader.feed(&whole.as_bytes()[cut..], true));
            assert_eq!(
                error.unwrap_err(),
                "line 4: `banner` is not a role\n4 |   \"b\" role=banner\n  |       ^",
                "cut at {cut}"
            );
        }
        // What has no line to show says only what it always said.
        assert_eq!(fault("document 1 box {"), "line 1: a `{` is never closed");
    }

    /// What is wrong with a document, without the line it quotes.
    fn error_of(document: &str) -> String {
        what(read(document).unwrap_err())
    }

    /// The first line of a fault: what is wrong, without the line quoted.
    fn what(fault: String) -> String {
        fault.lines().next().unwrap_or_default().to_owned()
    }

    /// The nodes of a document's tree: the page's children.
    fn body(tree: &Tree) -> Vec<NodeId> {
        let page = tree.node(ROOT).unwrap().children[0];
        assert_eq!(tree.node(page).unwrap().kind, NodeKind::Scroll);
        tree.node(page).unwrap().children.clone()
    }

    #[test]
    fn a_document_becomes_the_tree_it_describes() {
        let tree = tree_of(
            r##"document 1
            column gap=12 padding=8,16 max-width=50% // styles, in this order
                   background=#fff text-color=#11223380 {
                text "Title" role=heading label="The title"
                "A paragraph,
                 wrapped.\nAnd a \"second\" line."
                row link=/next?a=b hover:opacity=0.5 active:opacity=.25 { "Next" }
                text
            }
            "After""##,
        );
        let [column, after] = body(&tree)[..] else {
            panic!("{:?}", body(&tree));
        };
        assert_eq!(tree.node(after).unwrap().text, "After");
        let column = tree.node(column).unwrap();
        assert_eq!(column.kind, NodeKind::Box);
        assert_eq!(
            column.style,
            [
                StyleProp::Direction(Direction::Column),
                StyleProp::Gap(12.0),
                StyleProp::Padding(Edges {
                    top: 8.0,
                    right: 16.0,
                    bottom: 8.0,
                    left: 16.0
                }),
                StyleProp::MaxWidth(Length::Fraction(0.5)),
                StyleProp::Background(Color {
                    r: 255,
                    g: 255,
                    b: 255,
                    a: 255
                }),
                StyleProp::TextColor(Color {
                    r: 0x11,
                    g: 0x22,
                    b: 0x33,
                    a: 0x80
                }),
            ]
        );
        let [title, paragraph, next, empty] = column.children[..] else {
            panic!("{:?}", column.children);
        };
        let title = tree.node(title).unwrap();
        assert_eq!(title.text, "Title");
        let semantics = title.semantics.as_ref().unwrap();
        assert_eq!(semantics.role, Role::Heading);
        assert_eq!(semantics.label.as_deref(), Some("The title"));
        assert_eq!(
            tree.node(paragraph).unwrap().text,
            "A paragraph, wrapped.\nAnd a \"second\" line."
        );
        let next = tree.node(next).unwrap();
        assert_eq!(next.link.as_deref(), Some("/next?a=b"));
        assert_eq!(next.hover_style, [StyleProp::Opacity(0.5)]);
        assert_eq!(next.active_style, [StyleProp::Opacity(0.25)]);
        assert_eq!(next.style, [StyleProp::Direction(Direction::Row)]);
        assert_eq!(tree.node(next.children[0]).unwrap().text, "Next");
        // Nothing in a document listens: there is nobody to tell.
        assert!(!next.listens_click);
        assert_eq!(tree.node(empty).unwrap().text, "");

        // An empty document is an empty page.
        assert!(body(&tree_of("document 1")).is_empty());
    }

    #[test]
    fn says_what_is_wrong_with_a_document_and_where() {
        let in_body = |body: &str| error_of(&format!("document 1\n{body}"));
        let not_one = "line 1: it does not begin with `document 1`";

        assert_eq!(error_of(""), not_one);
        assert_eq!(error_of("<html>"), not_one);
        assert_eq!(error_of("{\"document\": 1}"), not_one);
        assert_eq!(error_of("document"), not_one);
        assert_eq!(
            error_of("document 2"),
            "line 1: it is version 2, which this browser cannot read"
        );
        assert_eq!(
            in_body("\n\niframe"),
            "line 4: `iframe` is not a kind of node"
        );
        assert_eq!(
            in_body("\"a\nb\"\nbox onclick=x"),
            "line 4: `onclick=x` is not a style"
        );
        assert_eq!(in_body("gap=3"), "line 2: `gap=3` comes before any node");
        assert_eq!(
            in_body("text \"x\" { }"),
            "line 2: a `text` node cannot have children"
        );
        assert_eq!(in_body("{ }"), "line 2: a `{` must follow a node");
        assert_eq!(in_body("box { } }"), "line 2: a `}` closes nothing");
        assert_eq!(in_body("box {\n"), "line 3: a `{` is never closed");
        assert_eq!(in_body("\"abc"), "line 2: a string is never closed");
        assert_eq!(in_body("\"abc\\"), "line 2: a string is never closed");
        assert_eq!(
            in_body("\"a\\tb\""),
            "line 2: `\\t` means nothing in a string"
        );
        assert_eq!(in_body("box role=banner"), "line 2: `banner` is not a role");
        assert_eq!(in_body("box label= box"), "line 2: `label=` has no value");
        assert_eq!(in_body("box label="), "line 2: `label=` has no value");
        assert_eq!(
            in_body("\"\u{0}\" \u{ff}"),
            "line 2: `\u{ff}` is not a kind of node"
        );
        assert_eq!(
            what(
                Reader::new()
                    .feed(b"document 1 \"\xff\"", true)
                    .unwrap_err()
            ),
            "line 1: it is not text (UTF-8)"
        );
        for bad in [
            "background=#ggg",
            "background=#ffff",
            "background=#ééé",
            "background=red",
            "width=wide",
            "width=inf",
            "gap=nan",
            "gap=1e9",
            "gap=",
            "padding=1,2,3",
            "padding=1,,2",
            "text-weight=70000",
            "direction=diagonal",
            "wrap=yes",
            "focus:opacity=1",
            "hover:role=button",
        ] {
            let error = in_body(&format!("box {bad}"));
            // `gap=` waits for a quoted value that never comes.
            let expected = bad != "gap=";
            assert_eq!(
                error.ends_with("is not a style"),
                expected,
                "{bad}: {error}"
            );
        }
    }

    /// The texts on the page, in the order they are shown.
    fn texts(tree: &Tree) -> Vec<String> {
        fn walk(tree: &Tree, id: NodeId, texts: &mut Vec<String>) {
            let node = tree.node(id).unwrap();
            if node.kind != NodeKind::Box && node.kind != NodeKind::Scroll {
                texts.push(node.text.clone());
            }
            for &child in &node.children {
                walk(tree, child, texts);
            }
        }
        let mut texts = Vec::new();
        walk(tree, ROOT, &mut texts);
        texts
    }

    /// Feeds a document piece by piece, as a server that never ends it
    /// would send it, and gives the page after each piece.
    fn arriving(pieces: &[&str]) -> Vec<Vec<String>> {
        let (mut reader, mut tree) = (Reader::new(), Tree::new());
        pieces
            .iter()
            .map(|piece| {
                for batch in reader.feed(piece.as_bytes(), false).unwrap() {
                    tree.apply(batch).unwrap();
                }
                texts(&tree)
            })
            .collect()
    }

    #[test]
    fn a_document_that_goes_on_arriving_changes_what_it_made() {
        let pages = arriving(&[
            "document 1\ncolumn {\n \"0\" name=count text-size=40\n column name=log {}\n}\n",
            "set count \"1\"\n",
            "append log { \"first\" }\nappend log { \"second\" name=second }\n",
            // Not shown until all of it is here.
            "replace log { \"only\"",
            " \"these\" }\n",
            "remove count\n",
            // A line break alone changes nothing, and is how a server says
            // it is still there.
            "\n",
        ]);
        assert_eq!(pages[0], ["0"]);
        assert_eq!(pages[1], ["1"]);
        assert_eq!(pages[2], ["1", "first", "second"]);
        assert_eq!(pages[3], pages[2]);
        assert_eq!(pages[4], ["1", "only", "these"]);
        assert_eq!(pages[5], ["only", "these"]);
        assert_eq!(pages[6], pages[5]);

        // What is said of a node is added to what it has: the size stays.
        let (mut reader, mut tree) = (Reader::new(), Tree::new());
        let page = "document 1 row name=bar gap=4 { \"x\" }\nset bar padding=8\n";
        for batch in reader.feed(page.as_bytes(), false).unwrap() {
            tree.apply(batch).unwrap();
        }
        let row = StyleProp::Direction(Direction::Row);
        let bar = tree.nodes().find(|(_, node)| node.style.contains(&row));
        let style = &bar.unwrap().1.style;
        assert!(style.contains(&StyleProp::Direction(Direction::Row)));
        assert!(style.contains(&StyleProp::Gap(4.0)));
        assert_eq!(style.len(), 3);
        assert!(reader.live());

        // A name is free again once its node has gone, with all inside it.
        let again = "document 1 box name=a { \"x\" name=b }\nreplace a { \"y\" name=b }\n\
                     remove a\n\"z\" name=a name=b";
        assert_eq!(texts(&tree_of(again)), ["z"]);

        let error =
            |rest: &str| error_of(&format!("document 1 \"x\" name=a box name=b {{}} {rest}"));
        assert_eq!(
            error("set c \"y\""),
            "line 1: `set c`: no node is called `c`"
        );
        assert_eq!(error("\"y\" name=a"), "line 1: two nodes are called `a`");
        assert_eq!(
            error("append a { }"),
            "line 1: `append a`: `a` is not a node that has others inside it"
        );
        assert_eq!(
            error("set b \"y\""),
            "line 1: `set` gives a string only to a `text` or an `input`"
        );
        assert_eq!(
            error("set a name=c"),
            "line 1: `set` cannot change a node's `name=`"
        );
        assert_eq!(
            error("replace b {"),
            "line 1: it ends in the middle of a change"
        );
        assert_eq!(
            error("\"y\" name=\"a b\""),
            "line 1: `name=a b` is not a name: letters, digits, `-`, `_` and `.`, at most 64"
        );
        // Only where a node could begin at the top of the page.
        assert_eq!(
            error("box { remove a }"),
            "line 1: `remove` is not a kind of node"
        );
    }

    #[test]
    fn a_document_says_where_its_events_go_and_which() {
        let mut reader = Reader::new();
        let page = "document 1\nevents /live/events?session=7\n\
                    input \"hello\" name=message\n\
                    input name=search listens=text-changed\n\
                    \"Send\" name=send listens=click\n\"plain\" name=plain\n";
        let mut tree = Tree::new();
        for batch in reader.feed(page.as_bytes(), true).unwrap() {
            tree.apply(batch).unwrap();
        }
        assert_eq!(reader.events(), Some("/live/events?session=7"));
        let id = |name: &str| reader.names[name];
        assert_eq!(reader.told(id("send"), EventKind::Click), Some("send"));
        assert_eq!(reader.told(id("plain"), EventKind::Click), None);
        assert_eq!(
            reader.told(id("search"), EventKind::TextChanged),
            Some("search")
        );
        // The browser is asked for what is typed in a field, to send with a
        // press; the server is not told of each letter unless it asked.
        assert!(tree.listens(id("message"), EventKind::TextChanged));
        assert_eq!(reader.told(id("message"), EventKind::TextChanged), None);
        assert_eq!(tree.node(id("message")).unwrap().text, "hello");
        let mut fields: Vec<_> = reader.fields().map(|(name, _)| name).collect();
        fields.sort();
        assert_eq!(fields, ["message", "search"]);

        let error = |rest: &str| error_of(&format!("document 1 {rest}"));
        assert_eq!(
            error("events /e \"x\" listens=click"),
            "line 1: a node with `listens=` needs a `name=`, for the server to know it by"
        );
        assert_eq!(
            error("events /e \"x\" name=x listens=pointer"),
            "line 1: `listens=pointer`: a document's server is told of `click` and \
             `text-changed` only"
        );
        let elsewhere = "line 1: `events` is followed by an address at the document's own \
                         origin, written from the root: `/events`";
        assert_eq!(error("events https://other.example/e"), elsewhere);
        // Two strokes begin a comment, so this says nothing at all.
        assert_eq!(
            error("events //other.example/e"),
            "line 1: `events` does not say where they go"
        );
        assert_eq!(
            error("\"x\" events /e"),
            "line 1: `events` comes before the document's nodes"
        );
        assert_eq!(
            error("app a.wasm events /e"),
            "line 1: a document with an `app` line cannot also have `events`"
        );
        assert_eq!(
            error("events /e box app=a.wasm"),
            "line 1: a document with `events` cannot also give part of its page to an app"
        );
    }

    #[test]
    fn documents_are_bounded() {
        let deep = format!("document 1 {}", "box { ".repeat(200));
        assert_eq!(
            error_of(&deep),
            "line 1: nodes are more than 64 deep at this `box`"
        );
        let wide = format!("document 1 {}", "\"\" ".repeat(MAX_NODES));
        assert_eq!(error_of(&wide), "line 1: it has more than 50000 nodes");

        // A page that goes on for ever is bounded by what is on it, not by
        // how much has ever been sent.
        let mut reader = Reader::new();
        reader
            .feed(b"document 1 column name=log {}\n", false)
            .unwrap();
        let line = format!("replace log {{ {} }}\n", "\"line\" ".repeat(1000));
        for _ in 0..200 {
            reader.feed(line.as_bytes(), false).unwrap();
        }
        assert_eq!(reader.nodes.len(), 1002);
        let mut reader = Reader::new();
        reader
            .feed(b"document 1 column name=log {}\n", false)
            .unwrap();
        let line = format!("append log {{ {} }}\n", "\"line\" ".repeat(1000));
        let outcome = (0..60).try_for_each(|_| reader.feed(line.as_bytes(), false).map(|_| ()));
        assert_eq!(
            outcome.unwrap_err(),
            "line 51: it has more than 50000 nodes"
        );
    }

    #[test]
    fn a_document_names_its_app_before_its_nodes() {
        let app_of = |document: &str| {
            let mut reader = Reader::new();
            reader
                .feed(document.as_bytes(), true)
                .map(|_| reader.app().cloned())
        };
        let named = |url: &str, start| {
            Ok(Some(AppLine {
                url: url.into(),
                start,
            }))
        };
        assert_eq!(app_of("document 1"), Ok(None));
        assert_eq!(
            app_of("document 1 app a.wasm"),
            named("a.wasm", Start::Load)
        );
        assert_eq!(
            app_of("document 1\napp \"apps/a b.wasm\" start=first-use\n\"Hi\""),
            named("apps/a b.wasm", Start::FirstUse)
        );
        assert_eq!(
            app_of("document 1 app a.wasm start=load box"),
            named("a.wasm", Start::Load)
        );
        // Until what follows it is seen, the line may not be whole.
        let mut reader = Reader::new();
        reader.feed(b"document 1 app a.wasm ", false).unwrap();
        assert_eq!(reader.app(), None);
        reader.feed(b"box ", false).unwrap();
        assert!(reader.app().is_some());

        let error = |document: &str| what(app_of(document).unwrap_err());
        assert_eq!(
            error("document 1 app"),
            "line 1: `app` does not say where the app is"
        );
        assert_eq!(
            error("document 1 app {"),
            "line 1: `app` does not say where the app is"
        );
        assert_eq!(
            error("document 1 app a.wasm app b.wasm"),
            "line 1: a document names one app"
        );
        assert_eq!(
            error("document 1\nbox\napp a.wasm"),
            "line 3: `app` comes before the document's nodes"
        );
        assert_eq!(
            error("document 1 app a.wasm start=later"),
            "line 1: `start=later` is not `start=load` or `start=first-use`"
        );
    }

    #[test]
    fn nodes_listen_only_when_there_is_an_app_to_tell() {
        let tree = tree_of("document 1 app a.wasm box listens=click,resized,click");
        let node = tree.node(2).unwrap();
        assert!(node.listens_click && node.listens_resized && !node.listens_pointer);
        assert_eq!(
            error_of("document 1 box listens=click"),
            "line 1: `listens=` needs an `app` line or `events`, or to be inside a node \
             with `app=`: there is nobody else to tell"
        );
        assert_eq!(
            error_of("document 1 app a.wasm box listens=hover"),
            "line 1: `hover` is not an event to listen for"
        );
    }

    fn islands_of(document: &str) -> Result<Vec<(NodeId, String)>, String> {
        let mut reader = Reader::new();
        reader.feed(document.as_bytes(), true)?;
        let islands = reader.islands().iter();
        Ok(islands
            .map(|island| (island.node, island.url.clone()))
            .collect())
    }

    #[test]
    fn nodes_can_be_given_to_apps() {
        let page = r#"document 1
            "Two counters"
            row {
                box app=a.wasm { "On its way" listens=click }
                scroll app="b c.wasm"
            }
            column app=a.wasm"#;
        // The page is node 1, and nodes are numbered as they are written.
        let named = |node, url: &str| (node, url.to_owned());
        assert_eq!(
            islands_of(page).unwrap(),
            [named(4, "a.wasm"), named(6, "b c.wasm"), named(7, "a.wasm")]
        );
        let tree = tree_of(page);
        assert_eq!(tree.node(4).unwrap().children, [5]);
        assert!(tree.listens(5, EventKind::Click));
        assert_eq!(tree.node(6).unwrap().kind, NodeKind::Scroll);

        // An island is known when its node is, not before.
        let mut reader = Reader::new();
        reader.feed(b"document 1 box app=a.wasm ", false).unwrap();
        assert!(reader.islands().is_empty());
        reader.feed(b"{ ", false).unwrap();
        assert_eq!(reader.islands().len(), 1);
    }

    #[test]
    fn says_what_is_wrong_with_an_app_for_part_of_a_page() {
        let error = |body: &str| what(islands_of(&format!("document 1 {body}")).unwrap_err());
        let no_inside = "line 1: `app=` goes on a `box`, `row`, `column` or `scroll`: the app \
                         makes what is inside the node, and a `text` node has no inside";
        assert_eq!(error("\"A string\" app=a.wasm"), no_inside);
        assert_eq!(error("text app=a.wasm"), no_inside);
        assert_eq!(
            error("app page.wasm box app=a.wasm"),
            "line 1: a document with an `app` line cannot also give part of its page to an app"
        );
        let nested = "line 1: a node with `app=` cannot be inside another";
        assert_eq!(error("box app=a.wasm { box app=b.wasm }"), nested);
        assert_eq!(
            error("box app=a.wasm { row { \"x\" column { scroll app=b.wasm } } }"),
            nested
        );
        // One after another is not one inside another.
        assert_eq!(
            islands_of("document 1 box app=a.wasm { box { } } box { box app=b.wasm }")
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            error("box app=a.wasm app=b.wasm"),
            "line 1: a node is given to one app"
        );
        assert_eq!(
            error("box app=\"\""),
            "line 1: an app for part of its page is not named"
        );
        assert_eq!(
            error(&format!("box app={}", "a".repeat(3000))),
            "line 1: the address of an app for part of its page is too long"
        );
        let many = |count: usize| format!("document 1 {}", "box app=a.wasm ".repeat(count));
        assert_eq!(islands_of(&many(16)).unwrap().len(), 16);
        assert_eq!(
            islands_of(&many(17)).unwrap_err(),
            "line 1: it has more than 16 apps for parts of its page"
        );

        // Only what is inside such a node has an app to tell.
        let nobody = "line 1: `listens=` needs an `app` line or `events`, or to be inside a \
                      node with `app=`: there is nobody else to tell";
        assert_eq!(error("box app=a.wasm { } \"x\" listens=click"), nobody);
        assert_eq!(error("box app=a.wasm listens=click"), nobody);
        assert_eq!(error("box listens=click app=a.wasm"), nobody);
    }
}
