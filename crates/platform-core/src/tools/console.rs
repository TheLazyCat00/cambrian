//! The lines of the developer tools' console, and how a commit or the
//! difference between two pages is put into words.

use crate::{Event, Mutation, NodeId, NodeKind, Tree, Voice};

/// The most lines of the console kept; older ones are dropped.
pub const MAX_ENTRIES: usize = 2000;
/// The most characters of a node's text shown.
const MAX_TEXT: usize = 80;

/// What a line of the console is about.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// The app changed its page.
    Commit,
    /// The browser told the app of something.
    Event,
    /// The browser's own remark about the page.
    Notice,
    /// The app printed to standard output, or to standard error.
    Out,
    Err,
    /// The app logged at this level.
    Debug,
    Info,
    Warn,
    Error,
    /// One frame of the stack the app was on when it stopped.
    Frame,
    /// A document that goes on arriving changed its page.
    Change,
    /// An event went to such a document's server, or its answer came.
    Posted,
    /// Why the app stopped.
    Stopped,
}

impl Kind {
    /// Whether the app said this for itself.
    pub fn is_said(self) -> bool {
        !matches!(
            self,
            Kind::Commit | Kind::Event | Kind::Notice | Kind::Stopped | Kind::Change | Kind::Posted
        )
    }

    /// Whether this passed between a document that goes on arriving and
    /// its server, either way.
    pub fn is_stream(self) -> bool {
        matches!(self, Kind::Change | Kind::Posted)
    }

    /// Whether this is something going wrong, or a warning of it.
    pub fn is_problem(self) -> bool {
        matches!(
            self,
            Kind::Err | Kind::Warn | Kind::Error | Kind::Frame | Kind::Stopped
        )
    }

    /// The kind in a word, for a line saved as text.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Commit => "commit",
            Kind::Event => "event",
            Kind::Notice => "note",
            Kind::Out => "out",
            Kind::Err => "err",
            Kind::Debug => "debug",
            Kind::Info => "info",
            Kind::Warn => "warn",
            Kind::Error => "error",
            Kind::Frame => "stack",
            Kind::Change => "change",
            Kind::Posted => "post",
            Kind::Stopped => "stop",
        }
    }
}

/// One line of the console.
pub struct Entry {
    pub kind: Kind,
    pub text: String,
    /// How many times in a row this happened.
    pub times: u32,
    /// How long the page had been open when it first did.
    pub at: std::time::Duration,
}

impl Entry {
    fn new(kind: Kind, text: String) -> Self {
        Self {
            kind,
            text,
            times: 1,
            at: std::time::Duration::ZERO,
        }
    }

    /// Something the app said, as it said it.
    pub fn said(voice: Voice, text: &str) -> Self {
        let kind = match voice {
            Voice::Out => Kind::Out,
            Voice::Err => Kind::Err,
            Voice::Debug => Kind::Debug,
            Voice::Info => Kind::Info,
            Voice::Warn => Kind::Warn,
            Voice::Error => Kind::Error,
            Voice::Frame => Kind::Frame,
            Voice::Change => return Self::new(Kind::Change, format!("⇣ {text}")),
            Voice::Posted => return Self::new(Kind::Posted, format!("⇡ {text}")),
        };
        Self::new(kind, text.to_owned())
    }

    pub fn commit(number: u64, batch: &[Mutation]) -> Self {
        let detail = kinds_of(batch);
        // The number is left out of the text so that a run of identical
        // commits folds into one line.
        let _ = number;
        Self::new(Kind::Commit, format!("← commit: {detail}"))
    }

    pub fn event(node: NodeId, event: &Event) -> Self {
        let what = match event {
            Event::Click => "click".to_owned(),
            Event::TextChanged(text) => format!("text-changed {:?}", shorten(text)),
            Event::Resized(size) => format!("resized {} × {}", size.width, size.height),
            Event::PointerDown(at) => format!("pointer-down at {}, {}", at.x, at.y),
            Event::PointerUp(at) => format!("pointer-up at {}, {}", at.x, at.y),
            // Where it moved to is left out, so that a drag is one line.
            Event::PointerMoved(_) => "pointer-moved".to_owned(),
            Event::Wheel(_) => "wheel".to_owned(),
            // Which key is left out: it may be part of something secret.
            Event::KeyDown(_) => "key-down".to_owned(),
        };
        Self::new(Kind::Event, format!("→ node {node}: {what}"))
    }

    pub fn takeover(batch: &[Mutation]) -> Self {
        let created = batch
            .iter()
            .filter(|change| matches!(change, Mutation::CreateNode { .. }))
            .count();
        Self::new(
            Kind::Notice,
            format!("⇄ the page's app took over and built the page anew: {created} nodes"),
        )
    }

    pub fn notice(text: &str) -> Self {
        Self::new(Kind::Notice, format!("· {text}"))
    }

    pub fn stopped(reason: &str) -> Self {
        Self::new(Kind::Stopped, format!("✕ stopped: {reason}"))
    }
}

/// The most differences between two pages that are listed.
pub const MAX_DIFFERENCES: usize = 20;

/// How the page an app built differs from the one it took over, node by
/// node, in the order of the nodes' numbers. Nothing if they are the same.
pub fn differences(before: &Tree, after: &Tree) -> Vec<String> {
    let mut ids: Vec<NodeId> = before
        .nodes()
        .chain(after.nodes())
        .map(|(id, _)| id)
        .collect();
    ids.sort_unstable();
    ids.dedup();
    let mut found = Vec::new();
    for id in ids {
        let what = match (before.node(id), after.node(id)) {
            (Some(_), None) => "the app did not build it".to_owned(),
            (None, Some(node)) => format!("the page did not have this {}", kind_name(node.kind)),
            (Some(was), Some(is)) => {
                let mut parts = Vec::new();
                if was.kind != is.kind {
                    parts.push(format!(
                        "was a {}, is a {}",
                        kind_name(was.kind),
                        kind_name(is.kind)
                    ));
                }
                // What was typed into an input is the browser's, not a
                // difference between the two.
                if was.text != is.text && is.kind != NodeKind::TextInput {
                    parts.push(format!(
                        "text was {:?}, is {:?}",
                        shorten(&was.text),
                        shorten(&is.text)
                    ));
                }
                let styles = [
                    (&was.style, &is.style),
                    (&was.hover_style, &is.hover_style),
                    (&was.active_style, &is.active_style),
                    (&was.focus_style, &is.focus_style),
                ];
                if styles.iter().any(|(was, is)| was != is) {
                    parts.push("its style differs".to_owned());
                }
                if was.children != is.children {
                    parts.push("what is inside it differs".to_owned());
                }
                if was.semantics != is.semantics || was.link != is.link {
                    parts.push("its role, label or link differs".to_owned());
                }
                if parts.is_empty() {
                    continue;
                }
                parts.join("; ")
            }
            (None, None) => continue,
        };
        if found.len() == MAX_DIFFERENCES {
            found.push("… and more".to_owned());
            break;
        }
        found.push(format!("  node {id}: {what}"));
    }
    found
}

pub fn shorten(text: &str) -> String {
    match text.char_indices().nth(MAX_TEXT) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

pub fn kind_name(kind: NodeKind) -> &'static str {
    match kind {
        NodeKind::Box => "box",
        NodeKind::Text => "text",
        NodeKind::Scroll => "scroll",
        NodeKind::TextInput => "text-input",
        NodeKind::Surface => "surface",
    }
}

/// A role's name as the interface spells it, or `None` for no role.
pub fn role_name(role: crate::Role) -> Option<String> {
    use crate::Role;
    Some(
        match role {
            Role::None => return None,
            Role::Button => "button",
            Role::Heading => "heading",
            Role::Label => "label",
            Role::Link => "link",
            Role::List => "list",
            Role::ListItem => "list-item",
            Role::Group => "group",
            Role::Image => "image",
        }
        .to_owned(),
    )
}

/// What kind of change a mutation is, in a word or two.
pub fn kind_of_change(mutation: &Mutation) -> &'static str {
    match mutation {
        Mutation::CreateNode { .. } => "create",
        Mutation::SetText { .. } => "text",
        Mutation::SetStyle { .. } => "style",
        Mutation::SetStateStyle { .. } => "state style",
        Mutation::SetSemantics { .. } => "semantics",
        Mutation::SetDrawing { .. } => "drawing",
        Mutation::SetLink { .. } => "link",
        Mutation::AppendChild { .. } => "append",
        Mutation::InsertBefore { .. } => "insert",
        Mutation::Remove { .. } => "remove",
        Mutation::Listen { .. } => "listen",
        Mutation::Unlisten { .. } => "unlisten",
    }
}

/// A commit summed up: how many of each kind of change, in the order they
/// first appear.
pub fn kinds_of(batch: &[Mutation]) -> String {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for mutation in batch {
        let name = kind_of_change(mutation);
        match counts.iter_mut().find(|(known, _)| *known == name) {
            Some((_, count)) => *count += 1,
            None => counts.push((name, 1)),
        }
    }
    let kinds: Vec<String> = counts
        .iter()
        .map(|(name, count)| format!("{count} {name}"))
        .collect();
    match kinds.is_empty() {
        true => "nothing changed".to_owned(),
        false => kinds.join(", "),
    }
}
