//! Documents: a page described as data, with no code behind it.
//!
//! A document is the tree an app would build, written down. Nothing in it
//! runs. There are two ways to write one down, and both are read as they
//! arrive, so that the top of a page is shown while the rest is on its way:
//!
//! - [`Format::Text`], served as [`TEXT_MEDIA_TYPE`]: markup that people
//!   write (see [`markup`]).
//! - [`Format::Stream`], served as [`STREAM_MEDIA_TYPE`]: the changes that
//!   build the tree, in binary, batch by batch (see [`stream`]). It is what
//!   the markup compiles to, and what an app's commits would look like
//!   recorded.
//!
//! Whichever it is, a document is read in the app process, where a flaw in
//! the reading could reach nothing.
//!
//! A document can name an app ([`AppLine`]): a component, at the document's
//! own origin, that takes the page over once it has arrived. Until then the
//! page is the document, shown as it comes. Only such a document may have
//! nodes that listen for events, since only it has anyone to tell.
//!
//! Or a document can hand parts of its page to apps ([`Island`]): a box
//! that names a component, which builds what goes inside that box and
//! nothing else. The rest of the page stays the document's.

pub mod markup;
pub mod stream;

use serde::{Deserialize, Serialize};

use crate::NodeKind;
use crate::tree::{Mutation, NodeId, ROOT, Tree};

/// The media type of a document written as markup.
pub const TEXT_MEDIA_TYPE: &str = "text/vnd.browser.document";
/// The media type of a document written as a stream of changes.
pub const STREAM_MEDIA_TYPE: &str = "application/vnd.browser.document-stream";
/// The most of a document that can be waiting to be read, in bytes: its
/// longest string, or one frame of a stream. A document as a whole may be
/// any length; the page it makes is bounded as an app's is.
pub const MAX_SIZE: usize = 4 << 20;

/// How a document is written down.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Format {
    Text,
    Stream,
}

/// When a document's app is started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Start {
    /// As soon as it has arrived.
    #[default]
    Load,
    /// When the first event comes for a node that listens: a visit that
    /// only reads runs nothing.
    FirstUse,
}

/// The app a document names to take the page over.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppLine {
    /// Where the component is, relative to the document.
    pub url: String,
    pub start: Start,
}

/// The longest address an app line may give.
const MAX_APP_URL: usize = 2048;

impl AppLine {
    fn check(&self) -> Result<(), String> {
        match self.url.len() {
            0 => Err("its `app` line names no app".into()),
            1..=MAX_APP_URL => Ok(()),
            _ => Err("its `app` line is too long".into()),
        }
    }
}

/// A part of a document's page that is handed to an app: the app builds
/// what goes inside the node, and can touch nothing else.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Island {
    /// The node the app is given, which must be one that has children.
    pub node: NodeId,
    /// Where the component is, relative to the document.
    pub url: String,
}

/// The most islands in a document.
pub const MAX_ISLANDS: usize = 16;

/// Why a document may not have both.
const EVENTS_AND_APPS: &str =
    "it says where its events go and names an app; a document has one or the other";
const APP_LINE_AND_ISLANDS: &str =
    "it has an `app` line and an app for part of its page; a document has one or the other";

impl Island {
    fn check(&self) -> Result<(), String> {
        match self.url.len() {
            0 => Err("an app for part of its page is not named".into()),
            1..=MAX_APP_URL => Ok(()),
            _ => Err("the address of an app for part of its page is too long".into()),
        }
    }
}

/// Checks a whole document's islands against the tree it built: each is
/// given a node that is there and can have children, and none is inside
/// another.
pub fn check_islands(tree: &Tree, islands: &[Island]) -> Result<(), String> {
    for island in islands {
        let node = island.node;
        if node == ROOT {
            return Err("it gives the whole page to an app for part of it".into());
        }
        match tree.node(node).map(|node| node.kind) {
            Some(NodeKind::Box | NodeKind::Scroll) => {}
            Some(_) => {
                return Err(format!(
                    "it gives node {node} to an app, and that node cannot have children"
                ));
            }
            None => return Err(format!("it gives node {node} to an app, and there is none")),
        }
        // A tree has no loops, so this ends; the count is a second reason.
        let mut outer = tree.parent(node);
        for _ in 0..tree.len() {
            let Some(id) = outer else { break };
            if islands.iter().any(|other| other.node == id) {
                return Err(format!(
                    "it gives node {node} to an app inside node {id}, which is another app's"
                ));
            }
            outer = tree.parent(id);
        }
    }
    Ok(())
}

impl Format {
    /// The format a media type names, if it is a document's.
    pub fn of_media_type(media_type: &str) -> Option<Self> {
        if media_type.eq_ignore_ascii_case(TEXT_MEDIA_TYPE) {
            Some(Self::Text)
        } else if media_type.eq_ignore_ascii_case(STREAM_MEDIA_TYPE) {
            Some(Self::Stream)
        } else {
            None
        }
    }
}

/// Reads a document piece by piece, giving the changes that build its tree
/// as soon as they are known. Each batch is one commit.
pub struct Reader {
    format: Inner,
}

enum Inner {
    Text(Box<markup::Reader>),
    Stream(stream::Reader),
}

impl Reader {
    pub fn new(format: Format) -> Self {
        Self {
            format: match format {
                Format::Text => Inner::Text(Box::new(markup::Reader::new())),
                Format::Stream => Inner::Stream(stream::Reader::new()),
            },
        }
    }

    /// Takes the next piece of the document, wherever it happens to be cut.
    /// After an error the reader must not be used again.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<Vec<Mutation>>, String> {
        // A document may go on for as long as its server likes. What is
        // bounded is the page it makes (the tree's limits) and how much of
        // it can be waiting to be read: one string, one frame.
        match &mut self.format {
            Inner::Text(reader) => reader.feed(bytes, false),
            Inner::Stream(reader) => reader.feed(bytes),
        }
    }

    /// The app the document names, once that much of it has been read. It
    /// comes before any node, so it is known by the time anything is shown.
    pub fn app(&self) -> Option<&AppLine> {
        match &self.format {
            Inner::Text(reader) => reader.app(),
            Inner::Stream(reader) => reader.app(),
        }
    }

    /// What the document's app was told when the page was rendered ahead
    /// of time, if the document carries that and it has been read. It is
    /// given once.
    pub fn take_recording(&mut self) -> Option<crate::replay::Recording> {
        match &mut self.format {
            Inner::Text(_) => None,
            Inner::Stream(reader) => reader.take_recording(),
        }
    }

    /// Whether the document is one that goes on arriving, so that losing
    /// touch with its server is a reason to ask for it again.
    pub fn live(&self) -> bool {
        match &self.format {
            Inner::Text(reader) => reader.live(),
            Inner::Stream(reader) => reader.events().is_some(),
        }
    }

    /// Where the document's events are posted, once that much of it has
    /// been read: an address at its own origin, written from the root.
    pub fn events(&self) -> Option<&str> {
        match &self.format {
            Inner::Text(reader) => reader.events(),
            Inner::Stream(reader) => reader.events(),
        }
    }

    /// What the server knows `node` by, as it is written in what is posted,
    /// if it is told of events of `kind` there. A stream's nodes have only
    /// numbers, and whether one listens is the tree's to say.
    pub fn told(&self, node: crate::NodeId, kind: crate::EventKind) -> Option<String> {
        match &self.format {
            Inner::Text(reader) => reader.told(node, kind).map(quoted),
            Inner::Stream(_) => Some(node.to_string()),
        }
    }

    /// The named text inputs on the page: what they are called and which
    /// nodes they are.
    pub fn fields(&self) -> Vec<(String, crate::NodeId)> {
        match &self.format {
            Inner::Text(reader) => {
                let mut fields: Vec<_> = reader
                    .fields()
                    .map(|(name, id)| (name.to_owned(), id))
                    .collect();
                fields.sort();
                fields
            }
            Inner::Stream(_) => Vec::new(),
        }
    }

    /// The changes the document has made to nodes it made earlier since
    /// this was last asked, each summed up in a line for the developer
    /// tools. A stream's changes are not told apart from its first page.
    pub fn take_changes(&mut self) -> Vec<String> {
        match &mut self.format {
            Inner::Text(reader) => reader.take_changes(),
            Inner::Stream(_) => Vec::new(),
        }
    }

    /// The islands the document has named so far, in the order they came.
    pub fn islands(&self) -> &[Island] {
        match &self.format {
            Inner::Text(reader) => reader.islands(),
            Inner::Stream(reader) => reader.islands(),
        }
    }

    /// Says that the document has ended, and gives what was left to give.
    pub fn finish(mut self) -> Result<Vec<Vec<Mutation>>, String> {
        self.end()
    }

    /// As [`Reader::finish`], leaving the reader to be asked what the
    /// document named: its last node is only known to be whole at its end.
    /// Nothing more may be fed to it.
    pub fn end(&mut self) -> Result<Vec<Vec<Mutation>>, String> {
        match &mut self.format {
            Inner::Text(reader) => reader.feed(&[], true),
            Inner::Stream(reader) => reader.finish().map(|()| Vec::new()),
        }
    }
}

/// `text` as a string of JSON.
pub fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Reads a whole document at once.
pub fn read(format: Format, bytes: &[u8]) -> Result<Vec<Vec<Mutation>>, String> {
    read_whole(format, bytes).map(|(_, batches)| batches)
}

/// A document that has been read to its end.
#[derive(Debug, Clone, PartialEq)]
pub struct Whole {
    pub app: Option<AppLine>,
    pub islands: Vec<Island>,
    pub batches: Vec<Vec<Mutation>>,
}

/// Reads a whole document at once, with everything it says: its changes,
/// and the app or the islands it names. The islands are checked against
/// the tree the changes build.
pub fn read_document(format: Format, bytes: &[u8]) -> Result<Whole, String> {
    let mut reader = Reader::new(format);
    let mut batches = reader.feed(bytes)?;
    batches.extend(reader.end()?);
    let app = reader.app().cloned();
    let islands = reader.islands().to_vec();
    if !islands.is_empty() {
        let mut tree = Tree::new();
        for batch in &batches {
            tree.apply(batch.clone())
                .map_err(|error| error.to_string())?;
        }
        check_islands(&tree, &islands)?;
    }
    Ok(Whole {
        app,
        islands,
        batches,
    })
}

/// Reads a whole document at once: the app it names, if any, and its changes.
pub fn read_whole(
    format: Format,
    bytes: &[u8],
) -> Result<(Option<AppLine>, Vec<Vec<Mutation>>), String> {
    let mut reader = Reader::new(format);
    let mut batches = reader.feed(bytes)?;
    let app = reader.app().cloned();
    batches.extend(reader.finish()?);
    Ok((app, batches))
}

/// How much markup goes into each batch of a compiled document, in bytes.
/// Each batch is shown as it arrives, so this is how finely a page appears.
const COMPILED_PIECE: usize = 2048;

/// Compiles a document written as markup into a stream of changes.
pub fn compile(markup: &[u8]) -> Result<Vec<u8>, String> {
    compile_in_pieces(markup, COMPILED_PIECE)
}

fn compile_in_pieces(markup: &[u8], size: usize) -> Result<Vec<u8>, String> {
    let mut reader = Reader::new(Format::Text);
    let mut batches = Vec::new();
    for piece in markup.chunks(size) {
        batches.extend(reader.feed(piece)?);
    }
    batches.extend(reader.end()?);
    let app = reader.app().cloned();
    let islands = reader.islands().to_vec();
    Ok(stream::encode_document(app.as_ref(), &islands, &batches))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NodeKind, ROOT, Tree};

    const PAGE: &str = r##"document 1
// A small page.
column gap=12 padding=8,16 {
    "Title" role=heading text-size=28
    "A paragraph that is
     written over two lines."
    row link=/next hover:opacity=0.5 { "Next" }
}
"##;

    fn tree_of(batches: Vec<Vec<Mutation>>) -> Tree {
        let mut tree = Tree::new();
        for batch in batches {
            tree.apply(batch).unwrap();
        }
        tree
    }

    /// Every node of a tree with what it holds, in document order.
    fn outline(tree: &Tree) -> Vec<String> {
        fn walk(tree: &Tree, id: crate::NodeId, depth: usize, lines: &mut Vec<String>) {
            let node = tree.node(id).unwrap();
            lines.push(format!(
                "{depth} {:?} {:?} {:?} {:?} {:?} {:?}",
                node.kind, node.text, node.style, node.hover_style, node.semantics, node.link
            ));
            for &child in &node.children {
                walk(tree, child, depth + 1, lines);
            }
        }
        let mut lines = Vec::new();
        walk(tree, ROOT, 0, &mut lines);
        lines
    }

    #[test]
    fn both_formats_build_the_same_tree_however_they_are_cut_up() {
        let whole = read(Format::Text, PAGE.as_bytes()).unwrap();
        let expected = outline(&tree_of(whole.clone()));
        assert_eq!(expected.len(), 7, "{expected:#?}");

        // The markup compiled to a stream of changes says the same thing.
        let compiled = compile_in_pieces(PAGE.as_bytes(), 40).unwrap();
        let from_stream = read(Format::Stream, &compiled).unwrap();
        assert!(from_stream.len() > 3, "{} batches", from_stream.len());
        assert_eq!(outline(&tree_of(from_stream)), expected);
        assert_eq!(
            compile(b"document 1 box {").unwrap_err(),
            "line 1: a `{` is never closed"
        );

        // Cut anywhere, including inside a word, a string or a length.
        for (format, bytes) in [
            (Format::Text, PAGE.as_bytes()),
            (Format::Stream, &compiled[..]),
        ] {
            for size in [1, 2, 3, 7, 64] {
                let mut reader = Reader::new(format);
                let mut tree = Tree::new();
                let mut commits = 0;
                for piece in bytes.chunks(size) {
                    for batch in reader.feed(piece).unwrap() {
                        // What has arrived so far is always a tree that
                        // can be shown.
                        tree.apply(batch).unwrap();
                        commits += 1;
                    }
                }
                for batch in reader.finish().unwrap() {
                    tree.apply(batch).unwrap();
                    commits += 1;
                }
                assert_eq!(outline(&tree), expected, "{format:?} in pieces of {size}");
                if size == 1 {
                    assert!(commits > 1, "{format:?} came all at once");
                }
            }
        }
    }

    #[test]
    fn the_top_of_a_page_is_there_before_the_rest_arrives() {
        let mut reader = Reader::new(Format::Text);
        // A node is known to be finished when the next thing begins.
        let cut = PAGE.find("row").unwrap();
        let mut tree = tree_of(reader.feed(&PAGE.as_bytes()[..cut]).unwrap());
        let texts = |tree: &Tree| -> Vec<String> {
            let lines = outline(tree);
            lines
                .into_iter()
                .filter(|line| line.contains("Text"))
                .collect()
        };
        assert_eq!(texts(&tree).len(), 1);
        assert!(texts(&tree)[0].contains("Title"));
        // The page it sits in scrolls.
        let page = tree.node(ROOT).unwrap().children[0];
        assert_eq!(tree.node(page).unwrap().kind, NodeKind::Scroll);

        for batch in reader.feed(&PAGE.as_bytes()[cut..]).unwrap() {
            tree.apply(batch).unwrap();
        }
        assert_eq!(texts(&tree).len(), 3);
    }

    #[test]
    fn documents_are_bounded() {
        let mut reader = Reader::new(Format::Text);
        reader.feed(b"document 1 \"").unwrap();
        let piece = vec![b'x'; 1 << 20];
        let outcome = (0..5).try_for_each(|_| reader.feed(&piece).map(|_| ()));
        assert_eq!(outcome.unwrap_err(), "it is too large");

        assert_eq!(
            Format::of_media_type("Text/Vnd.Browser.Document"),
            Some(Format::Text)
        );
        assert_eq!(
            Format::of_media_type("application/vnd.browser.document-stream"),
            Some(Format::Stream)
        );
        assert_eq!(Format::of_media_type("application/json"), None);
    }

    #[test]
    fn the_app_a_document_names_survives_being_compiled() {
        let page = "document 1\napp counter.wasm start=first-use\n\"Add\" listens=click,pointer,wheel,keys\n";
        let named = AppLine {
            url: "counter.wasm".into(),
            start: Start::FirstUse,
        };
        let (app, batches) = read_whole(Format::Text, page.as_bytes()).unwrap();
        assert_eq!(app, Some(named.clone()));
        let compiled = compile(page.as_bytes()).unwrap();
        let (app, from_stream) = read_whole(Format::Stream, &compiled).unwrap();
        assert_eq!(app, Some(named));
        let (a, b) = (tree_of(batches), tree_of(from_stream));
        let listens = |tree: &Tree| {
            let node = tree.node(2).unwrap();
            (
                node.listens_click,
                node.listens_pointer,
                node.listens_resized,
                node.listens_wheel,
                node.listens_keys,
            )
        };
        assert_eq!(listens(&a), (true, true, false, true, true));
        assert_eq!(listens(&a), listens(&b));

        // The app is known before the page's first node is given.
        let mut reader = Reader::new(Format::Text);
        let cut = page.find("\"Add").unwrap() + 5;
        reader.feed(&page.as_bytes()[..cut]).unwrap();
        assert!(reader.app().is_some());
    }

    const ISLANDS: &str = r#"document 1
"Two counters" role=heading
row gap=24 {
    box app=counter.wasm { "On its way" listens=click }
    scroll app="apps/other one.wasm" { }
}
column app=counter.wasm"#;

    #[test]
    fn the_islands_of_a_document_survive_being_compiled() {
        let named = |node, url: &str| Island {
            node,
            url: url.into(),
        };
        let expected = [
            named(4, "counter.wasm"),
            named(6, "apps/other one.wasm"),
            named(7, "counter.wasm"),
        ];
        let written = read_document(Format::Text, ISLANDS.as_bytes()).unwrap();
        assert_eq!(written.islands, expected);
        assert_eq!(written.app, None);

        for size in [1, 30, 4096] {
            let compiled = compile_in_pieces(ISLANDS.as_bytes(), size).unwrap();
            let read = read_document(Format::Stream, &compiled).unwrap();
            assert_eq!(read.islands, expected, "in pieces of {size}");
            assert_eq!(
                outline(&tree_of(read.batches)),
                outline(&tree_of(written.batches.clone()))
            );
            // Cut anywhere, the stream names the same islands.
            let mut reader = Reader::new(Format::Stream);
            for piece in compiled.chunks(3) {
                reader.feed(piece).unwrap();
            }
            reader.end().unwrap();
            assert_eq!(reader.islands(), expected);
        }

        // Read a piece at a time, the last island is known at the end.
        let mut reader = Reader::new(Format::Text);
        reader.feed(ISLANDS.as_bytes()).unwrap();
        assert_eq!(reader.islands().len(), 2);
        reader.end().unwrap();
        assert_eq!(reader.islands().len(), 3);

        // A document with neither says so.
        let plain = read_document(Format::Text, PAGE.as_bytes()).unwrap();
        assert!(plain.islands.is_empty() && plain.app.is_none());
        let (app, batches) = read_whole(Format::Text, PAGE.as_bytes()).unwrap();
        assert_eq!((app, &batches), (None, &plain.batches));
    }

    #[test]
    fn a_streams_islands_are_checked_against_its_tree() {
        use crate::tree::Mutation as M;
        let create = |id, kind| M::CreateNode { id, kind };
        let append = |parent, child| M::AppendChild { parent, child };
        // 1 { 2 { 3 { 4 } } "5" }
        let batches = [vec![
            create(1, NodeKind::Box),
            append(ROOT, 1),
            create(2, NodeKind::Box),
            append(1, 2),
            create(3, NodeKind::Scroll),
            append(2, 3),
            create(4, NodeKind::Box),
            append(3, 4),
            create(5, NodeKind::Text),
            append(1, 5),
        ]];
        let island = |node| Island {
            node,
            url: "a.wasm".into(),
        };
        let read = |nodes: &[NodeId]| {
            let islands: Vec<Island> = nodes.iter().map(|&node| island(node)).collect();
            let stream = stream::encode_document(None, &islands, &batches);
            read_document(Format::Stream, &stream).map(|whole| whole.islands.len())
        };
        assert_eq!(read(&[]), Ok(0));
        assert_eq!(read(&[2]), Ok(1));
        assert_eq!(read(&[3]), Ok(1));
        // In either order, one inside another is refused, however far in.
        let nested = |inner, outer| {
            format!("it gives node {inner} to an app inside node {outer}, which is another app's")
        };
        assert_eq!(read(&[2, 3]), Err(nested(3, 2)));
        assert_eq!(read(&[4, 1]), Err(nested(4, 1)));
        assert_eq!(
            read(&[5]).unwrap_err(),
            "it gives node 5 to an app, and that node cannot have children"
        );
        assert_eq!(
            read(&[9]).unwrap_err(),
            "it gives node 9 to an app, and there is none"
        );
        assert_eq!(
            read(&[ROOT]).unwrap_err(),
            "it gives the whole page to an app for part of it"
        );
    }
}
