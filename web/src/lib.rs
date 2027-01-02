//! Cambrian's core, built as WebAssembly for other browsers.
//!
//! This is not a second implementation. `platform-core` is the crate the
//! browser itself reads documents and holds the tree with, compiled here as
//! it is, so that a page means the same thing in both places. What differs
//! is what is done with the result: the browser lays the tree out and draws
//! it, and here each batch of changes is handed to the script beside this
//! (`cambrian.js`) as JSON, which makes HTML elements of it.

mod shaped;

use std::cell::RefCell;
use std::time::Duration;

use platform_core::app::{CLOCK_STEP, Calls, Line, MAX_CALL, MAX_RANDOM_BYTES};
use platform_core::document::markup::style_text;
use platform_core::document::{Format, Reader, check_islands};
use platform_core::island::{
    MAX_KEPT_EVENTS, Part, Whole, ids_of, island_of, keep_event, stands_for,
};
use platform_core::storage::Storage;
use platform_core::tools::access::outline;
use platform_core::tools::as_batch;
use platform_core::tools::console::{
    Entry, MAX_ENTRIES, differences, kind_name, role_name, shorten,
};
use platform_core::tools::faults::{Action, Faults};
use platform_core::tools::har::har;
use platform_core::tools::history::History;
use platform_core::tools::network::{Asked, Exchange, Initiator, Progress, Record};
use platform_core::tools::speed::{SPEEDS, Speed};
use platform_core::{Event, EventKind, Mutation, NodeId, ROOT, Tree, Voice, kind_of};
use serde_json::{Value, json};

/// One page: its document as far as it has been read, the tree that has
/// been built of it, and what the tools keep about it.
struct Page {
    /// The document being read, if the page is one.
    reader: Option<Reader>,
    /// What the page's app has queued, asked for and said, if it has one.
    app: Option<Calls>,
    /// Whether the app's next commit builds the page anew, in place of
    /// the page its document wrote.
    taking_over: bool,
    /// The apps the document gave parts of its page to, by their place in
    /// what it named: those that have begun.
    islands: Vec<Option<Island>>,
    /// The page the document built, in the islands' keeping once the
    /// first of them begins.
    whole: Option<Whole>,
    /// Whose calls are being answered: the page's app, or an island.
    speaking: Option<usize>,
    /// What happened in an island's part of the page before it started,
    /// by its place among those named: the node, in its own numbers.
    kept: Vec<Vec<(NodeId, Event)>>,
    tree: Tree,
    history: History,
    console: Vec<Entry>,
    commits: u64,
    /// Whether the document itself has all arrived: what comes after is
    /// what its server sends to change it.
    arrived: bool,
}

/// An app that was given part of a document's page.
struct Island {
    /// Where it is, as the document wrote it.
    url: String,
    /// Its part of the page, by the browser's own rules for one.
    part: Part,
    calls: Calls,
}

thread_local! {
    /// The page being shown. One instance of this module shows one.
    static PAGE: RefCell<Option<Page>> = const { RefCell::new(None) };
    /// What the last call answered, for the script to read.
    static ANSWER: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    /// What an app has stored. Kept where the app runs, which is not
    /// where its page is.
    static STORAGE: RefCell<Storage> = RefCell::new(Storage::default());
    /// The requests made for the page. Apart from the page, since the
    /// first of them is the one that fetches it.
    static NETWORK: RefCell<Record> = RefCell::new(Record::new());
    /// What the tools make go wrong, and the slower network they hold the
    /// page's requests to. Apart from the page, as the requests are.
    static FAULTS: RefCell<Faults> = RefCell::new(Faults::default());
    static SPEED: RefCell<Option<Speed>> = const { RefCell::new(None) };
    /// Whether the store takes nothing more, as if it were full.
    static STORE_FULL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Room for the script to write `length` bytes into.
#[unsafe(no_mangle)]
pub extern "C" fn cambrian_alloc(length: usize) -> *mut u8 {
    let mut room = Vec::<u8>::with_capacity(length.max(1));
    let pointer = room.as_mut_ptr();
    std::mem::forget(room);
    pointer
}

/// Where the last answer is, and how long it is. It is JSON.
#[unsafe(no_mangle)]
pub extern "C" fn cambrian_answer() -> *const u8 {
    ANSWER.with(|answer| answer.borrow().as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn cambrian_answer_length() -> usize {
    ANSWER.with(|answer| answer.borrow().len())
}

/// Begins a page: 0 for markup, 1 for a stream of changes.
#[unsafe(no_mangle)]
pub extern "C" fn cambrian_begin(format: u32) {
    let format = match format {
        0 => Format::Text,
        _ => Format::Stream,
    };
    PAGE.with(|slot| *slot.borrow_mut() = Some(Page::new(Some(Reader::new(format)))));
}

/// Reads the next piece of the document, which the script wrote at
/// `pointer`, `now` milliseconds into the page's life. The answer is what
/// the page is now told.
///
/// # Safety
/// `pointer` must be what `cambrian_alloc(length)` gave, written in full.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cambrian_feed(pointer: *mut u8, length: usize, now: f64) {
    let bytes = unsafe { Vec::from_raw_parts(pointer, length, length.max(1)) };
    answer_with(now, |reader| reader.feed(&bytes));
}

/// The document has ended.
#[unsafe(no_mangle)]
pub extern "C" fn cambrian_end(now: f64) {
    answer_with(now, Reader::end);
}

/// What a node is called in what is posted to the document's server, if
/// the server is told of such events on it. `kind` is 0 for a click and 1
/// for typing. The answer is that name as JSON, or `null`.
#[unsafe(no_mangle)]
pub extern "C" fn cambrian_told(node: u32, kind: u32) {
    let kind = match kind {
        0 => EventKind::Click,
        _ => EventKind::TextChanged,
    };
    let told = with_page(|page| {
        let listens = page.tree.listens(node, kind);
        let reader = page.reader.as_ref()?;
        reader.told(node, kind).filter(|_| listens)
    });
    // `told` is already written as it goes into what is posted.
    set_answer(told.flatten().unwrap_or_else(|| "null".into()).into_bytes());
}

/// The script posted an event to the page's server: the words of it, which
/// it wrote at `pointer`, go in the console.
///
/// # Safety
/// As for [`cambrian_feed`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cambrian_posted(pointer: *mut u8, length: usize, now: f64) {
    let bytes = unsafe { Vec::from_raw_parts(pointer, length, length.max(1)) };
    let words = String::from_utf8_lossy(&bytes).into_owned();
    with_page(|page| page.say(Entry::said(Voice::Posted, &shorten(&words)), now));
}

/// What the tools ask. The answer is JSON.
///
/// - 0: the tree, every node in the page's order
/// - 1: one node, `about`, with its style as a document writes it
/// - 2: the console's lines
/// - 3: the page's history, oldest first
/// - 4: the changes that build the page as it stood after commit `about`
/// - 5: the requests made for the page, oldest first
/// - 6: one request, `about`, with its headers and what was kept of its body
/// - 7: what the tools make go wrong, and the speeds there are
/// - 8: the page as assistive technology is given it, and what is wrong
#[unsafe(no_mangle)]
pub extern "C" fn cambrian_ask(what: u32, about: u32) {
    if what == 5 || what == 6 {
        let answer = NETWORK.with(|network| {
            let network = network.borrow();
            match what {
                5 => json!(
                    network
                        .exchanges()
                        .map(|exchange| listed(exchange, false))
                        .collect::<Vec<_>>()
                ),
                _ => network
                    .exchanges()
                    .find(|exchange| exchange.id == u64::from(about))
                    .map_or(Value::Null, |exchange| listed(exchange, true)),
            }
        });
        return set_answer(serde_json::to_vec(&answer).unwrap_or_default());
    }
    if what == 7 {
        return set_answer(serde_json::to_vec(&faults_listed()).unwrap_or_default());
    }
    let answer = with_page(|page| match what {
        8 => {
            let (items, more) = outline(&page.tree);
            let items: Vec<Value> = items
                .iter()
                .map(|item| {
                    json!({
                        "id": item.id,
                        "depth": item.depth,
                        "role": item.role,
                        "name": item.name,
                        "stop": item.stop,
                        "problems": item.problems.iter().map(|problem| problem.said()).collect::<Vec<_>>(),
                    })
                })
                .collect();
            json!({ "items": items, "more": more })
        }
        0 => page.tree_listed(),
        1 => page.node_told(about),
        2 => page.console_listed(),
        3 => page.history_listed(),
        _ => page
            .history
            .tree_at(u64::from(about))
            .map_or(Value::Null, |tree| json!(as_batch(&tree))),
    });
    set_answer(serde_json::to_vec(&answer.unwrap_or(Value::Null)).unwrap_or_default());
}

fn set_answer(bytes: Vec<u8>) {
    ANSWER.with(|answer| *answer.borrow_mut() = bytes);
}

fn with_page<T>(ask: impl FnOnce(&mut Page) -> T) -> Option<T> {
    PAGE.with(|page| page.borrow_mut().as_mut().map(ask))
}

fn since(now: f64) -> Duration {
    Duration::from_secs_f64((now / 1000.0).max(0.0))
}

/// Runs one step of reading and answers with its changes, and with what
/// the document has said about itself so far.
fn answer_with(now: f64, step: impl FnOnce(&mut Reader) -> Result<Vec<Vec<Mutation>>, String>) {
    let answer = with_page(|page| {
        let Some(reader) = page.reader.as_mut() else {
            return json!({ "error": "no document was begun" });
        };
        let read = step(reader).and_then(|batches| page.commit(batches, now));
        let reader = page.reader.as_ref();
        match (read, reader) {
            (Ok(batches), Some(reader)) => json!({
                "batches": batches,
                "events": reader.events(),
                "live": reader.live(),
                "app": reader.app().map(|app| app.url.clone()),
                "islands": reader
                    .islands()
                    .iter()
                    .map(|island| (island.node, island.url.clone()))
                    .collect::<Vec<_>>(),
                "fields": reader.fields(),
            }),
            (Err(error), _) => {
                let said = format!("This document cannot be shown: {error}");
                page.say(Entry::stopped(&said), now);
                json!({ "error": error })
            }
            (Ok(_), None) => Value::Null,
        }
    });
    let answer = answer.unwrap_or_else(|| json!({ "error": "no document was begun" }));
    set_answer(serde_json::to_vec(&answer).unwrap_or_default());
}

// What follows is for a page's app, which a web browser's own engine runs
// in a worker (cambrian-app.js). Its calls arrive here to be answered by
// the rules the browser answers them by (`platform_core::app`).

/// What was written at `pointer`, which is the script's no longer.
///
/// # Safety
/// `pointer` must be what `cambrian_alloc(length)` gave, written in full.
unsafe fn taken(pointer: *mut u8, length: usize) -> Vec<u8> {
    unsafe { Vec::from_raw_parts(pointer, length, length.max(1)) }
}

/// A limit the script keeps to: 0 is how long a call into an app may take,
/// in milliseconds; 1 the most random bytes given in one call; 2 how finely
/// an app is told the time, in nanoseconds.
#[unsafe(no_mangle)]
pub extern "C" fn cambrian_limit(which: u32) -> u32 {
    match which {
        0 => MAX_CALL.as_millis() as u32,
        1 => MAX_RANDOM_BYTES as u32,
        _ => CLOCK_STEP.as_nanos() as u32,
    }
}

/// The page is an app's from here on. If a document was shown first, the
/// app's first commit builds the page anew in its place.
#[unsafe(no_mangle)]
pub extern "C" fn cambrian_app_begin() {
    PAGE.with(|slot| {
        let mut slot = slot.borrow_mut();
        let page = slot.get_or_insert_with(|| Page::new(None));
        page.app = Some(Calls::new());
        page.taking_over = page.commits > 0;
    });
}

/// Says whose calls come next: 0 for the page's app, and one more than its
/// place among those the document named for an app given part of a page.
#[unsafe(no_mangle)]
pub extern "C" fn cambrian_app_for(which: u32) {
    with_page(|page| page.speaking = (which as usize).checked_sub(1));
}

/// Begins the app the document gave part of its page to, which is the one
/// whose calls come next. The document must have ended. The answer is
/// `null`, or why the app is not to be started.
#[unsafe(no_mangle)]
pub extern "C" fn cambrian_island_begin(now: f64) {
    let refused = with_page(|page| {
        let index = page.speaking?;
        let why = page.island_begin(index).err()?;
        page.say(Entry::notice(&why), now);
        Some(why)
    });
    set_answer(serde_json::to_vec(&refused.flatten()).unwrap_or_default());
}

/// The start-up of the app given part of a page has finished: what the
/// document put in its part goes and what the app built comes, in one
/// step. The answer is as for [`cambrian_app_commit`].
#[unsafe(no_mangle)]
pub extern "C" fn cambrian_island_started(now: f64) {
    let answer = with_page(|page| {
        let mut answer = island_answer(page, None, now);
        answer["kept"] = json!(page.kept_for_island());
        answer
    });
    set_answer(serde_json::to_vec(&answer.unwrap_or(Value::Null)).unwrap_or_default());
}

fn island_answer(page: &mut Page, written: Option<&[u8]>, now: f64) -> Value {
    match page.island_commit(written, now) {
        Ok(batch) if batch.is_empty() => json!({ "batches": [], "anew": false }),
        Ok(batch) => json!({ "batches": [batch], "anew": false }),
        Err(why) => {
            let said = page.island_stop(&why);
            if let Some(said) = &said {
                page.say(Entry::stopped(said), now);
            }
            json!({ "stopped": said.unwrap_or(why) })
        }
    }
}

/// Something happened to a node of a page with apps in parts of it: the
/// event is written at `pointer`, as JSON. The answer is which app is to
/// be told and its own number for the node, `[which, node]` with `which`
/// as [`cambrian_app_for`] takes it, or `null` if none is.
///
/// # Safety
/// As for [`cambrian_feed`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cambrian_island_heard(
    node: u32,
    pointer: *mut u8,
    length: usize,
    now: f64,
) {
    let bytes = unsafe { taken(pointer, length) };
    let told = with_page(|page| {
        let written: Value = serde_json::from_slice(&bytes).ok()?;
        let event: Event = shaped::read(&written).ok()?;
        if let Some((index, own)) = page.stood_for(node, &event) {
            // A node the document put where an app will be: the app is
            // told when it has taken its part of the page.
            if page.kept.len() <= index {
                page.kept.resize_with(index + 1, Vec::new);
            }
            keep_event(&mut page.kept[index], own, event, MAX_KEPT_EVENTS);
            return None;
        }
        let index = island_of(node)?;
        let island = page.islands.get(index)?.as_ref()?;
        let own = island.part.island_id(node)?;
        if island.part.stopped() {
            return None;
        }
        if let Event::TextChanged(text) = &event {
            page.tree.set_input_text(node, text.clone());
        }
        if !page.tree.listens(node, kind_of(&event)) {
            return None;
        }
        page.say(Entry::event(node, &event), now);
        Some((index + 1, own))
    });
    set_answer(serde_json::to_vec(&told.flatten()).unwrap_or_default());
}

/// The app committed the changes written at `pointer`, a JSON list, each as
/// its call gave it. The answer is `{ batches, anew }`, or `{ stopped }`
/// with why the app is to be stopped.
///
/// # Safety
/// As for [`cambrian_feed`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cambrian_app_commit(pointer: *mut u8, length: usize, now: f64) {
    let bytes = unsafe { taken(pointer, length) };
    let answer = with_page(|page| {
        if page.speaking.is_some() {
            return island_answer(page, Some(&bytes), now);
        }
        app_answer(page, &bytes, now)
    });
    set_answer(serde_json::to_vec(&answer.unwrap_or(Value::Null)).unwrap_or_default());
}

fn app_answer(page: &mut Page, bytes: &[u8], now: f64) -> Value {
    match page.app_commit(bytes, now) {
        Ok((batch, anew)) => json!({ "batches": [batch], "anew": anew }),
        Err(why) => {
            let said = format!("The app was stopped: {why}.");
            page.say(Entry::stopped(&said), now);
            json!({ "stopped": said })
        }
    }
}

/// The app wrote to standard output (0) or standard error (1).
///
/// # Safety
/// As for [`cambrian_feed`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cambrian_app_wrote(
    stream: u32,
    pointer: *mut u8,
    length: usize,
    now: f64,
) {
    let bytes = unsafe { taken(pointer, length) };
    with_page(|page| {
        let lines = page.calls().wrote(since(now), stream as usize, &bytes);
        page.said(lines, now);
    });
}

/// The app logged a message: `level` is 0 for debug, then info, warn, error.
///
/// # Safety
/// As for [`cambrian_feed`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cambrian_app_logged(
    level: u32,
    pointer: *mut u8,
    length: usize,
    now: f64,
) {
    let bytes = unsafe { taken(pointer, length) };
    let voice = [Voice::Debug, Voice::Info, Voice::Warn, Voice::Error][level.min(3) as usize];
    with_page(|page| {
        // A message of several lines is several lines.
        for line in String::from_utf8_lossy(&bytes).lines() {
            let lines = page.calls().say(since(now), voice, line);
            page.said(lines, now);
        }
    });
}

/// A call into the app has returned: what it printed without ending the
/// line is a line.
#[unsafe(no_mangle)]
pub extern "C" fn cambrian_app_returned(now: f64) {
    with_page(|page| {
        let lines = page.calls().finish_lines(since(now));
        page.said(lines, now);
    });
}

/// The app makes a request. The answer is `null`, or why it is stopped.
#[unsafe(no_mangle)]
pub extern "C" fn cambrian_app_asked(now: f64) {
    let refused = with_page(|page| {
        let why = page.calls().asked().err()?;
        let said = format!("The app stopped: {why}");
        page.say(Entry::stopped(&said), now);
        Some(said)
    });
    set_answer(serde_json::to_vec(&refused.flatten()).unwrap_or_default());
}

/// A request of the app's has been answered.
#[unsafe(no_mangle)]
pub extern "C" fn cambrian_app_answered() {
    with_page(|page| page.calls().answered());
}

/// Something happened to a node: the event is written at `pointer`, as
/// JSON. The answer is whether the app is to be told, which it is if the
/// node listens for such events.
///
/// # Safety
/// As for [`cambrian_feed`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cambrian_app_heard(node: u32, pointer: *mut u8, length: usize, now: f64) {
    let bytes = unsafe { taken(pointer, length) };
    let listens = with_page(|page| {
        let written: Value = serde_json::from_slice(&bytes).ok()?;
        let event: Event = shaped::read(&written).ok()?;
        if let Event::TextChanged(text) = &event {
            page.tree.set_input_text(node, text.clone());
        }
        let listens = page.tree.listens(node, kind_of(&event));
        if listens {
            page.say(Entry::event(node, &event), now);
        }
        Some(listens)
    });
    set_answer(serde_json::to_vec(&listens.flatten().unwrap_or(false)).unwrap_or_default());
}

/// The app has stopped, and why is written at `pointer`.
///
/// # Safety
/// As for [`cambrian_feed`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cambrian_app_stopped(pointer: *mut u8, length: usize, now: f64) {
    let bytes = unsafe { taken(pointer, length) };
    with_page(|page| {
        let lines = page.calls().finish_lines(since(now));
        page.said(lines, now);
        let why = String::from_utf8_lossy(&bytes).into_owned();
        let said = match page.speaking {
            // Of an app given part of a page, which app is said too.
            Some(_) => page.island_stop(why.trim_start_matches("The app stopped: ")),
            None => Some(why),
        };
        if let Some(said) = said {
            page.say(Entry::stopped(&said), now);
        }
    });
}

/// Something to note in the console, written at `pointer`.
///
/// # Safety
/// As for [`cambrian_feed`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cambrian_noted(pointer: *mut u8, length: usize, now: f64) {
    let bytes = unsafe { taken(pointer, length) };
    with_page(|page| page.say(Entry::notice(&String::from_utf8_lossy(&bytes)), now));
}

// The requests made for the page. The script makes them, being what can,
// and says here what happened; the record is the browser's own
// (`platform_core::tools::network`).

/// A request is being made: `who` wants it (0 the page being fetched, 1 an
/// app, 2 a page posting to its server). What is asked is written at
/// `asked` as JSON (`method`, `url`, `headers`, and `refused` with why if
/// it will not be made), and its body at `body`. Gives the number to
/// speak of it by.
///
/// # Safety
/// Each pointer as for [`cambrian_feed`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cambrian_net_begin(
    who: u32,
    asked: *mut u8,
    asked_length: usize,
    body: *mut u8,
    body_length: usize,
    now: f64,
) -> u32 {
    let written = unsafe { taken(asked, asked_length) };
    let body = unsafe { taken(body, body_length) };
    let written: Value = serde_json::from_slice(&written).unwrap_or(Value::Null);
    let text = |name: &str| written[name].as_str().unwrap_or_default();
    let asked = Asked {
        initiator: match who {
            0 => Initiator::Navigation,
            1 => Initiator::App,
            _ => Initiator::Page,
        },
        method: text("method"),
        url: text("url"),
        headers: serde_json::from_value(written["headers"].clone()).unwrap_or_default(),
        body: &body,
    };
    NETWORK.with(|network| {
        let mut network = network.borrow_mut();
        match written["refused"].as_str() {
            Some(why) => {
                network.refused(since(now), asked, why.to_owned());
                0
            }
            None => network.begin(since(now), asked) as u32,
        }
    })
}

/// The head of an answer came: its status, and its headers as JSON.
///
/// # Safety
/// As for [`cambrian_feed`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cambrian_net_answered(
    id: u32,
    status: u32,
    pointer: *mut u8,
    length: usize,
    now: f64,
) {
    let headers = unsafe { taken(pointer, length) };
    let headers = serde_json::from_slice(&headers).unwrap_or_default();
    NETWORK.with(|network| {
        network
            .borrow_mut()
            .answered(since(now), u64::from(id), status as u16, headers);
    });
}

/// More of an answer's body came.
///
/// # Safety
/// As for [`cambrian_feed`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cambrian_net_received(id: u32, pointer: *mut u8, length: usize) {
    let bytes = unsafe { taken(pointer, length) };
    NETWORK.with(|network| network.borrow_mut().received(u64::from(id), &bytes));
}

/// An answer's body has taken `bytes` of the network so far.
#[unsafe(no_mangle)]
pub extern "C" fn cambrian_net_crossed(id: u32, bytes: f64) {
    NETWORK.with(|network| {
        network
            .borrow_mut()
            .crossed(u64::from(id), bytes.max(0.0) as u64)
    });
}

/// An answer is complete.
#[unsafe(no_mangle)]
pub extern "C" fn cambrian_net_finished(id: u32, now: f64) {
    NETWORK.with(|network| network.borrow_mut().finished(since(now), u64::from(id)));
}

/// A request could not be made, or its answer broke off, and why.
///
/// # Safety
/// As for [`cambrian_feed`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cambrian_net_failed(id: u32, pointer: *mut u8, length: usize, now: f64) {
    let why = unsafe { taken(pointer, length) };
    let why = String::from_utf8_lossy(&why).into_owned();
    NETWORK.with(|network| network.borrow_mut().failed(since(now), u64::from(id), why));
}

/// A request for the tools: as a line of the list, or in `full`.
fn listed(exchange: &Exchange, full: bool) -> Value {
    let (progress, why) = match &exchange.progress {
        Progress::Waiting => ("waiting", None),
        Progress::Receiving => ("receiving", None),
        Progress::Finished => ("finished", None),
        Progress::Failed(why) => ("failed", Some(why)),
        Progress::Refused(why) => ("refused", Some(why)),
        Progress::Unobserved => ("unobserved", None),
    };
    let answer = exchange.answer.as_ref();
    let mut told = json!({
        "id": exchange.id,
        "who": exchange.initiator.name(),
        "method": exchange.method,
        "name": exchange.name(),
        "url": exchange.url,
        "status": answer.map(|answer| answer.status),
        "type": exchange.media_type(),
        "progress": progress,
        "why": why,
        "error": exchange.is_error(),
        "started": exchange.started.as_secs_f64(),
        "took": exchange.took.map(|took| took.as_secs_f64()),
        "received": exchange.received,
        "crossed": exchange.crossed,
    });
    if full {
        // A body is shown if it is text, as far as it was kept.
        let shown = |bytes: &[u8], size: u64| match std::str::from_utf8(bytes) {
            Ok(text) if bytes.len() as u64 == size => json!(text),
            Ok(text) => json!(format!("{text}\n… ({size} bytes in all)")),
            Err(_) => json!(format!("{size} bytes that are not text")),
        };
        told["asked"] = json!(exchange.request_headers);
        told["sent"] = shown(&exchange.request_body, exchange.request_size);
        told["answered"] = json!(answer.map(|answer| &answer.headers));
        told["after"] = json!(answer.map(|answer| answer.after.as_secs_f64()));
        told["body"] = shown(&exchange.body, exchange.received);
        told["curl"] = json!(exchange.as_curl());
    }
    told
}

// An app's store. These are called where the app runs, since it reads its
// store and expects the answer at once.

/// Begins with what was kept last time, written at `pointer`, or with
/// nothing if that cannot be read.
///
/// # Safety
/// As for [`cambrian_feed`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cambrian_store_begin(pointer: *mut u8, length: usize) {
    let bytes = unsafe { taken(pointer, length) };
    let kept = Storage::decode(&bytes).unwrap_or_default();
    STORAGE.with(|storage| *storage.borrow_mut() = kept);
}

/// Reads the key written at `pointer`: 1 if there is a value, which is
/// then the answer as it is, and 0 if there is none.
///
/// # Safety
/// As for [`cambrian_feed`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cambrian_store_get(pointer: *mut u8, length: usize) -> u32 {
    let key = unsafe { taken(pointer, length) };
    let key = String::from_utf8_lossy(&key);
    let found = STORAGE.with(|storage| storage.borrow().get(&key).map(<[u8]>::to_vec));
    let is_there = found.is_some();
    set_answer(found.unwrap_or_default());
    u32::from(is_there)
}

/// Sets a key to a value: 1 if it was kept, and 0 if not, with why as the
/// answer, in words.
///
/// # Safety
/// Each pointer as for [`cambrian_feed`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cambrian_store_set(
    key: *mut u8,
    key_length: usize,
    value: *mut u8,
    value_length: usize,
) -> u32 {
    let key = unsafe { taken(key, key_length) };
    let value = unsafe { taken(value, value_length) };
    let key = String::from_utf8_lossy(&key).into_owned();
    let set = match STORE_FULL.get() {
        true => Err(platform_core::storage::full()),
        false => STORAGE.with(|storage| storage.borrow_mut().set(key, value)),
    };
    match set {
        Ok(()) => 1,
        Err(why) => {
            set_answer(why.into_bytes());
            0
        }
    }
}

/// Removes a key.
///
/// # Safety
/// As for [`cambrian_feed`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cambrian_store_remove(pointer: *mut u8, length: usize) {
    let key = unsafe { taken(pointer, length) };
    STORAGE.with(|storage| storage.borrow_mut().remove(&String::from_utf8_lossy(&key)));
}

/// The store as it is to be kept, as the answer.
#[unsafe(no_mangle)]
pub extern "C" fn cambrian_store_kept() {
    set_answer(STORAGE.with(|storage| storage.borrow().encode()));
}

/// An event as a worker is given it, which is how the app's own calls
/// write one.
fn as_written(event: &Event) -> Value {
    match event {
        Event::Click => json!({ "tag": "click" }),
        Event::TextChanged(text) => json!({ "tag": "text-changed", "val": text }),
        Event::Resized(size) => {
            json!({ "tag": "resized", "val": { "width": size.width, "height": size.height } })
        }
        Event::PointerDown(at) => json!({ "tag": "pointer-down", "val": { "x": at.x, "y": at.y } }),
        Event::PointerMoved(at) => {
            json!({ "tag": "pointer-moved", "val": { "x": at.x, "y": at.y } })
        }
        Event::PointerUp(at) => json!({ "tag": "pointer-up", "val": { "x": at.x, "y": at.y } }),
        Event::Wheel(by) => json!({ "tag": "wheel", "val": { "x": by.x, "y": by.y } }),
        Event::KeyDown(press) => json!({ "tag": "key-down", "val": {
            "key": press.key,
            "text": press.text,
            "shift": press.shift,
            "control": press.control,
            "alt": press.alt,
            "command": press.command,
        } }),
    }
}

// What the tools make go wrong, and the slower network they hold the page
// to. The rules are the browser's own (`platform_core::tools::faults` and
// `speed`); the script asks here what to do with each request and does it.

fn faults_listed() -> Value {
    let speed = SPEED.with(|speed| speed.borrow().map(|speed| speed.name));
    FAULTS.with(|faults| {
        let faults = faults.borrow();
        json!({
            "rules": faults.rules.iter().map(|rule| rule.typed()).collect::<Vec<_>>(),
            "full": faults.storage_full,
            "speed": speed,
            "speeds": SPEEDS.iter().map(|speed| json!({ "name": speed.name, "label": speed.label })).collect::<Vec<_>>(),
        })
    })
}

/// Sets a fault as it is typed, written at `pointer`: a rule for requests,
/// or `storage-full`. The answer is `null`, or what is wrong with it.
///
/// # Safety
/// As for [`cambrian_feed`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cambrian_fault_set(pointer: *mut u8, length: usize) {
    let typed = unsafe { taken(pointer, length) };
    let typed = String::from_utf8_lossy(&typed).into_owned();
    let refused = match typed.trim() {
        // These are about how Cambrian starts an app, which here is the
        // web browser's affair.
        "skip-code" | "repeatable" => Some("That one is only in Cambrian itself.".to_owned()),
        typed => FAULTS.with(|faults| faults.borrow_mut().set(typed).err()),
    };
    STORE_FULL.set(FAULTS.with(|faults| faults.borrow().storage_full));
    set_answer(serde_json::to_vec(&refused).unwrap_or_default());
}

/// Takes a fault off: the rule at `which`, counting from 1, or with 0 the
/// store being full.
#[unsafe(no_mangle)]
pub extern "C" fn cambrian_fault_remove(which: u32) {
    FAULTS.with(|faults| {
        let mut faults = faults.borrow_mut();
        match (which as usize).checked_sub(1) {
            Some(index) if index < faults.rules.len() => {
                faults.rules.remove(index);
            }
            Some(_) => {}
            None => faults.storage_full = false,
        }
        STORE_FULL.set(faults.storage_full);
    });
}

/// Holds the page's requests to the network named at `pointer`, or with
/// nothing written lets them go. The answer is `null`, or what is wrong.
///
/// # Safety
/// As for [`cambrian_feed`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cambrian_speed_set(pointer: *mut u8, length: usize) {
    let named = unsafe { taken(pointer, length) };
    let named = String::from_utf8_lossy(&named).into_owned();
    let refused = match named.trim() {
        "" => {
            SPEED.with(|speed| *speed.borrow_mut() = None);
            None
        }
        named => match Speed::named(named) {
            Ok(found) => {
                SPEED.with(|speed| *speed.borrow_mut() = Some(found));
                None
            }
            Err(why) => Some(why),
        },
    };
    set_answer(serde_json::to_vec(&refused).unwrap_or_default());
}

/// What is to be done with a request before it is made, for the address
/// written at `pointer`. `who` is as for [`cambrian_net_begin`]. The answer
/// is `{ fail, status, wait }`: whether it is made to fail, a status to
/// answer it with unsent, and how many milliseconds late it is sent.
///
/// # Safety
/// As for [`cambrian_feed`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cambrian_net_plan(who: u32, pointer: *mut u8, length: usize) {
    let address = unsafe { taken(pointer, length) };
    let address = String::from_utf8_lossy(&address).into_owned();
    // The faults are for what an app asks for and what a page posts, as in
    // the browser; the speed is for everything.
    let fault = match who {
        0 => None,
        _ => FAULTS.with(|faults| faults.borrow().for_request(&address)),
    };
    let latency = SPEED.with(|speed| speed.borrow().map_or(0, |speed| speed.latency.as_millis()));
    let delay = match fault {
        Some(Action::Delay(time)) => u128::from(time),
        _ => 0,
    };
    let answer = json!({
        "fail": matches!(fault, Some(Action::Fail)),
        "status": match fault {
            Some(Action::Status(status)) => Some(status),
            _ => None,
        },
        "wait": (delay + latency) as u64,
    });
    set_answer(serde_json::to_vec(&answer).unwrap_or_default());
}

/// How many more milliseconds to wait before handing on an answer of
/// which `passed` bytes have been read, `elapsed` milliseconds after it
/// began to arrive.
#[unsafe(no_mangle)]
pub extern "C" fn cambrian_net_wait(passed: f64, elapsed: f64) -> f64 {
    let speed = SPEED.with(|speed| *speed.borrow());
    speed.map_or(0.0, |speed| {
        speed
            .wait(passed.max(0.0) as u64, since(elapsed))
            .as_secs_f64()
            * 1000.0
    })
}

/// Where an app loaded from the origin written at `origin` may send the
/// request it asks for, written at `asked`. The answer is `{ url }`, or
/// `{ refused }` with why it is not made.
///
/// # Safety
/// Each pointer as for [`cambrian_feed`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cambrian_resolve(
    origin: *mut u8,
    origin_length: usize,
    asked: *mut u8,
    asked_length: usize,
) {
    let origin = unsafe { taken(origin, origin_length) };
    let asked = unsafe { taken(asked, asked_length) };
    let origin = String::from_utf8_lossy(&origin);
    let asked = String::from_utf8_lossy(&asked);
    let answer = match platform_core::address::resolve(&origin, &asked) {
        Ok(address) => json!({ "url": address.to_string() }),
        Err(why) => json!({ "refused": why }),
    };
    set_answer(serde_json::to_vec(&answer).unwrap_or_default());
}

/// The requests made for the page as a HAR file, which other tools read.
/// `began` is when the page began, in milliseconds since 1970.
#[unsafe(no_mangle)]
pub extern "C" fn cambrian_har(began: f64) {
    let began = std::time::UNIX_EPOCH + since(began);
    let file = NETWORK.with(|network| {
        let exchanges: Vec<Exchange> = network.borrow().exchanges().cloned().collect();
        har(&exchanges, began)
    });
    set_answer(file.into_bytes());
}

/// Has the store take nothing more, as if it were full, or take it again.
/// The store is kept where the app runs, which is told by this.
#[unsafe(no_mangle)]
pub extern "C" fn cambrian_store_full(full: u32) {
    STORE_FULL.set(full != 0);
}

impl Page {
    fn new(reader: Option<Reader>) -> Self {
        Self {
            reader,
            app: None,
            taking_over: false,
            islands: Vec::new(),
            whole: None,
            speaking: None,
            kept: Vec::new(),
            tree: Tree::new(),
            history: History::new(),
            console: Vec::new(),
            commits: 0,
            arrived: false,
        }
    }

    /// What the app whose calls are being answered has queued and said.
    fn calls(&mut self) -> &mut Calls {
        let island = self.speaking.and_then(|index| self.islands.get_mut(index));
        match island {
            Some(Some(island)) => &mut island.calls,
            _ => self.app.get_or_insert_with(Calls::new),
        }
    }

    /// Which island an event on a node of the document's is for, if it is
    /// for one that has not taken its part of the page.
    fn stood_for(&self, node: NodeId, event: &Event) -> Option<(usize, NodeId)> {
        let named = self.reader.as_ref()?.islands();
        let tree = self.whole.as_ref().map_or(&self.tree, |whole| &whole.tree);
        let (index, own) = stands_for(tree, named, node, kind_of(event))?;
        let stopped = self.islands.get(index).and_then(Option::as_ref);
        (!stopped.is_some_and(|island| island.part.stopped())).then_some((index, own))
    }

    /// The events kept for the island whose start-up has just finished,
    /// those it listens for now: its node and the event as its worker is
    /// given it.
    fn kept_for_island(&mut self) -> Vec<(NodeId, Value)> {
        let Some(index) = self.speaking else {
            return Vec::new();
        };
        let kept = self.kept.get_mut(index).map(std::mem::take);
        let Some(Some(island)) = self.islands.get_mut(index) else {
            return Vec::new();
        };
        let given = kept
            .unwrap_or_default()
            .into_iter()
            .filter(|(node, event)| island.part.accepts_kept(*node, event))
            .map(|(node, event)| (node, as_written(&event)))
            .collect();
        island.part.kept_events_done();
        given
    }

    fn island(&mut self) -> Option<&mut Island> {
        self.islands.get_mut(self.speaking?)?.as_mut()
    }

    /// Begins the island numbered `index` among those the document named.
    /// An error is why it was not begun.
    fn island_begin(&mut self, index: usize) -> Result<(), String> {
        let reader = self.reader.as_ref().ok_or("the page is not a document")?;
        let named = reader.islands().to_vec();
        let island = named.get(index).ok_or("the document names no such app")?;
        let url = island.url.clone();
        let begun = (|| {
            if self.whole.is_none() {
                check_islands(&self.tree, &named)?;
                // The islands keep the document's page apart from the one
                // shown, which has their own nodes in it too.
                let mut tree = Tree::new();
                tree.apply(as_batch(&self.tree))
                    .map_err(|error| error.to_string())?;
                self.whole = Some(Whole::new(tree));
            }
            let whole = self.whole.as_ref().ok_or("the page is not whole")?;
            Part::new(&whole.tree, island.node, ids_of(index))
        })();
        let part = begun.map_err(|why: String| {
            format!("The app `{url}` for part of the page was not started: {why}")
        })?;
        if self.islands.len() <= index {
            self.islands.resize_with(index + 1, || None);
        }
        let calls = Calls::new();
        self.islands[index] = Some(Island { url, part, calls });
        Ok(())
    }

    /// Takes what an island committed, or, with nothing `written`, that
    /// its start-up has finished. Gives the changes to draw, in the page's
    /// numbers: none while the island is starting.
    fn island_commit(&mut self, written: Option<&[u8]>, now: f64) -> Result<Vec<Mutation>, String> {
        let mut batch = Vec::new();
        if let Some(written) = written {
            let written: Vec<Value> =
                serde_json::from_slice(written).map_err(|error| error.to_string())?;
            for change in &written {
                let change: Mutation = shaped::read(change).map_err(|error| error.to_string())?;
                self.calls().push(change)?;
            }
            batch = self.calls().commit();
        }
        let whole = self.whole.as_mut();
        let island = self
            .speaking
            .and_then(|index| self.islands.get_mut(index)?.as_mut());
        let (Some(whole), Some(island)) = (whole, island) else {
            return Ok(Vec::new());
        };
        let shown = match written {
            Some(_) => island.part.commit(batch, whole)?,
            None => island.part.started(whole)?,
        };
        let Some(shown) = shown else {
            return Ok(Vec::new());
        };
        let cause = format!("the app `{}` for part of the page", island.url);
        self.commits += 1;
        self.say(Entry::commit(self.commits, &shown), now);
        self.history
            .push(self.commits, since(now), &cause, &shown, false);
        self.tree
            .apply(shown.clone())
            .map_err(|error| error.to_string())?;
        Ok(shown)
    }

    /// Ends the island whose calls are being answered, and gives what is
    /// said of it: nothing if it had stopped already.
    fn island_stop(&mut self, reason: &str) -> Option<String> {
        let island = self.island()?;
        let took_over = island.part.stop()?;
        let url = &island.url;
        Some(match took_over {
            true => format!("The app `{url}` for part of the page stopped: {reason}"),
            false => format!(
                "The app `{url}` for part of the page stopped before it took over: {reason}"
            ),
        })
    }

    /// Puts lines the app said in the console.
    fn said(&mut self, lines: Vec<Line>, now: f64) {
        for (voice, text) in lines {
            self.say(Entry::said(voice, &text), now);
        }
    }

    /// Takes what an app committed: each change is read, queued and checked
    /// as the browser does, and applied to the tree. Gives the changes to
    /// draw, and whether they build the page anew.
    fn app_commit(&mut self, written: &[u8], now: f64) -> Result<(Vec<Mutation>, bool), String> {
        let written: Vec<Value> =
            serde_json::from_slice(written).map_err(|error| error.to_string())?;
        for change in &written {
            let change: Mutation = shaped::read(change).map_err(|error| error.to_string())?;
            self.calls().push(change)?;
        }
        let batch = self.calls().commit();
        self.commits += 1;
        let anew = std::mem::take(&mut self.taking_over);
        if anew {
            // The page is built anew in one go, as in the browser.
            self.say(Entry::takeover(&batch), now);
            let cause = "the page's app taking over";
            self.history
                .push(self.commits, since(now), cause, &batch, true);
            let before = std::mem::replace(&mut self.tree, Tree::new());
            self.tree
                .apply(batch.clone())
                .map_err(|error| error.to_string())?;
            for difference in differences(&before, &self.tree) {
                self.say(Entry::notice(&difference), now);
            }
        } else {
            self.say(Entry::commit(self.commits, &batch), now);
            let cause = "a call into the app";
            self.history
                .push(self.commits, since(now), cause, &batch, false);
            self.tree
                .apply(batch.clone())
                .map_err(|error| error.to_string())?;
        }
        Ok((batch, anew))
    }

    /// Applies what the document said to the tree, which checks it as the
    /// browser's does, and keeps it for the tools. Only what the tree took
    /// is passed on to be drawn.
    fn commit(
        &mut self,
        batches: Vec<Vec<Mutation>>,
        now: f64,
    ) -> Result<Vec<Vec<Mutation>>, String> {
        let changes = self.reader.as_mut().map(Reader::take_changes);
        for line in changes.unwrap_or_default() {
            self.say(Entry::said(Voice::Change, &line), now);
        }
        for batch in &batches {
            self.tree
                .apply(batch.clone())
                .map_err(|error| error.to_string())?;
            self.commits += 1;
            let cause = match self.arrived {
                false => "the document arriving",
                true => "what its server sent",
            };
            self.history
                .push(self.commits, since(now), cause, batch, false);
            self.say(Entry::commit(self.commits, batch), now);
        }
        // A page that goes on arriving has sent its first page once it
        // says where its events go.
        if self
            .reader
            .as_ref()
            .is_some_and(|reader| reader.events().is_some())
            && self.commits > 0
        {
            self.arrived = true;
        }
        Ok(batches)
    }

    /// Adds a line to the console, folding it into the one before if it
    /// says the same.
    fn say(&mut self, mut entry: Entry, now: f64) {
        entry.at = since(now);
        match self.console.last_mut() {
            Some(last) if last.kind == entry.kind && last.text == entry.text => last.times += 1,
            _ => {
                if self.console.len() >= MAX_ENTRIES {
                    self.console.remove(0);
                }
                self.console.push(entry);
            }
        }
    }

    fn tree_listed(&self) -> Value {
        let mut rows = Vec::new();
        let mut waiting: Vec<(NodeId, usize)> = vec![(ROOT, 0)];
        while let Some((id, depth)) = waiting.pop() {
            let Some(node) = self.tree.node(id) else {
                continue;
            };
            if id != ROOT {
                let semantics = node.semantics.as_ref();
                rows.push(json!({
                    "id": id,
                    "depth": depth - 1,
                    "kind": kind_name(node.kind),
                    "text": shorten(&node.text),
                    "role": semantics.and_then(|semantics| role_name(semantics.role)),
                    "label": semantics.and_then(|semantics| semantics.label.clone()),
                    "link": node.link,
                }));
            }
            for child in node.children.iter().rev() {
                waiting.push((*child, depth + 1));
            }
        }
        json!(rows)
    }

    fn node_told(&self, id: NodeId) -> Value {
        let Some(node) = self.tree.node(id) else {
            return Value::Null;
        };
        let written = |style: &[platform_core::StyleProp]| -> Vec<String> {
            style
                .iter()
                .map(|prop| {
                    let (name, value) = style_text(prop);
                    format!("{name}={value}")
                })
                .collect()
        };
        let listens: Vec<&str> = [
            (node.listens_click, "click"),
            (node.listens_text_changed, "text-changed"),
            (node.listens_resized, "resized"),
            (node.listens_pointer, "pointer"),
            (node.listens_wheel, "wheel"),
            (node.listens_keys, "keys"),
        ]
        .into_iter()
        .filter_map(|(listens, name)| listens.then_some(name))
        .collect();
        let semantics = node.semantics.as_ref();
        let changes: Vec<Value> = self
            .history
            .changes_to(id)
            .into_iter()
            .map(|change| json!({ "number": change.number, "cause": change.cause, "what": change.what }))
            .collect();
        json!({
            "id": id,
            "kind": kind_name(node.kind),
            "text": node.text,
            "role": semantics.and_then(|semantics| role_name(semantics.role)),
            "label": semantics.and_then(|semantics| semantics.label.clone()),
            "link": node.link,
            "style": written(&node.style),
            "hover": written(&node.hover_style),
            "active": written(&node.active_style),
            "focus": written(&node.focus_style),
            "listens": listens,
            "drawing": node.drawing.len(),
            "children": node.children.len(),
            "changes": changes,
        })
    }

    fn console_listed(&self) -> Value {
        let lines: Vec<Value> = self
            .console
            .iter()
            .map(|entry| {
                json!({
                    "at": entry.at.as_secs_f64(),
                    "kind": entry.kind.name(),
                    "problem": entry.kind.is_problem(),
                    "text": entry.text,
                    "times": entry.times,
                })
            })
            .collect();
        json!(lines)
    }

    fn history_listed(&self) -> Value {
        let moments: Vec<Value> = self
            .history
            .moments()
            .map(|moment| {
                json!({
                    "number": moment.number,
                    "at": moment.at.as_secs_f64(),
                    "cause": moment.cause,
                    "summary": moment.summary,
                })
            })
            .collect();
        json!(moments)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOCUMENT: &str = "document 1\ncolumn {\n    \"Above\"\n    column app=counter.wasm height=100 {\n        \"On its way.\"\n    }\n    \"Below\"\n}\n";

    fn changes(written: &str) -> Vec<u8> {
        written.as_bytes().to_vec()
    }

    #[test]
    fn an_app_given_part_of_a_page_is_held_to_it() {
        let mut page = Page::new(Some(Reader::new(Format::Text)));
        let reader = page.reader.as_mut().unwrap();
        let mut batches = reader.feed(DOCUMENT.as_bytes()).unwrap();
        batches.extend(reader.end().unwrap());
        page.commit(batches, 0.0).unwrap();
        let mount = page.reader.as_ref().unwrap().islands()[0].node;
        let before = page.tree.len();

        page.speaking = Some(0);
        page.island_begin(0).unwrap();
        // What it builds while starting is not shown.
        let built = r#"[{"tag":"create-node","val":{"id":1,"kind":"text"}},
            {"tag":"set-text","val":{"id":1,"text":"Count: 0"}},
            {"tag":"append-child","val":{"parent":0,"child":1}}]"#;
        assert!(
            page.island_commit(Some(&changes(built)), 1.0)
                .unwrap()
                .is_empty()
        );
        assert_eq!(page.tree.len(), before);

        // When it has started, what the document put there goes and what
        // it built comes, in one batch, under the node it was given.
        let shown = page.island_commit(None, 2.0).unwrap();
        assert!(matches!(shown[0], Mutation::Remove { .. }));
        let made = ids_of(0).start;
        assert_eq!(page.tree.parent(made), Some(mount));
        assert_eq!(page.tree.len(), before);
        assert_eq!(
            page.islands[0].as_ref().unwrap().part.island_id(made),
            Some(1)
        );

        // Its own root is the page's node, which is not its to change.
        let reach = r#"[{"tag":"set-text","val":{"id":0,"text":"mine"}}]"#;
        let why = page.island_commit(Some(&changes(reach)), 3.0).unwrap_err();
        assert!(why.contains("part of the page"), "{why}");
        let said = page.island_stop(&why).unwrap();
        assert!(said.starts_with("The app `counter.wasm` for part of the page stopped: "));
        // Stopped, it is not heard again, and what it built stays.
        assert!(
            page.island_commit(Some(&changes(built)), 4.0)
                .unwrap()
                .is_empty()
        );
        assert_eq!(page.tree.parent(made), Some(mount));
    }

    #[test]
    fn what_happens_where_an_app_will_be_is_kept_for_it() {
        let document = "document 1\ncolumn {\n    column app=counter.wasm height=100 {\n        \"Add one\" name=add listens=click\n    }\n    \"Elsewhere\"\n}\n";
        let mut page = Page::new(Some(Reader::new(Format::Text)));
        let reader = page.reader.as_mut().unwrap();
        let mut batches = reader.feed(document.as_bytes()).unwrap();
        batches.extend(reader.end().unwrap());
        page.commit(batches, 0.0).unwrap();
        let mount = page.reader.as_ref().unwrap().islands()[0].node;
        let stand_in = page.tree.node(mount).unwrap().children[0];
        let elsewhere = *page
            .tree
            .node(page.tree.parent(mount).unwrap())
            .unwrap()
            .children
            .last()
            .unwrap();

        // A press on what the document drew in the app's box is for the
        // app; one anywhere else on the page is not.
        let (index, own) = page.stood_for(stand_in, &Event::Click).unwrap();
        assert_eq!((index, own), (0, stand_in - mount));
        assert_eq!(page.stood_for(elsewhere, &Event::Click), None);
        page.kept.resize_with(1, Vec::new);
        keep_event(&mut page.kept[0], own, Event::Click, MAX_KEPT_EVENTS);

        // The app builds a node with that number that listens, and is
        // given the press when it has taken its part of the page.
        page.speaking = Some(0);
        page.island_begin(0).unwrap();
        let built = format!(
            r#"[{{"tag":"create-node","val":{{"id":{own},"kind":"text"}}}},
            {{"tag":"append-child","val":{{"parent":0,"child":{own}}}}},
            {{"tag":"listen","val":{{"id":{own},"kind":"click"}}}}]"#
        );
        page.island_commit(Some(&changes(&built)), 1.0).unwrap();
        assert!(!page.island_commit(None, 2.0).unwrap().is_empty());
        assert_eq!(
            page.kept_for_island(),
            vec![(own, json!({ "tag": "click" }))]
        );
        // Once given, it is not given again.
        assert!(page.kept_for_island().is_empty());
    }
}
