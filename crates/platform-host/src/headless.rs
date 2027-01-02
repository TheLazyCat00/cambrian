//! Runs an app with no window: `browser-app run app.wasm --events FILE`.
//!
//! The app is started, told what a script of events says, and the page is
//! printed after each commit, as text. There is no browser and no network:
//! what the app asks for is answered from the script or not at all, and
//! what it stores is kept until the run ends. Its random numbers and its
//! clock are the same every time, so two runs of the same app and script
//! print the same thing, which is what makes this fit for a test that
//! compares what is printed, or that says what it expects to find.
//!
//! A script is lines of words. A word with spaces in it is quoted.
//!
//! ```text
//! # Lines that set the run up, wherever they are written:
//! answer /api/issues.json 200 issues.json   what a request is answered with
//! store theme dark                          what the store starts with
//!
//! # Lines that happen in order, each once the app has finished with the last:
//! click "Add one"            a node by what it says, or `#12` by its number
//! type "Your name" "Ada"
//! resize #3 640 480
//! press #3 10 20             the pointer goes down, then `move`, `release`
//! wheel #3 0 120             scrolls by so much
//! key #3 enter               a key, by the name `wit/ui.wit` has for it, and
//!                            what is held with it: `control+z`
//! expect "Count: 1"          the run fails unless the page says this
//! expect-not "Loading"
//! ```

use std::collections::HashMap;
use std::io::Write;
use std::process::ExitCode;
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

use crate::tree::Tree;
use crate::{
    AppHandle, AppHost, AppUpdate, Event, EventKind, KeyPress, NodeId, NodeKind, Point, ROOT,
    Request, Response, Role, Size, Starting,
};

/// The address an app is said to have come from when none is given.
const URL: &str = "http://app.test/app.wasm";
/// The longest script read, and the most lines of one.
const MAX_SCRIPT: usize = 4 << 20;
const MAX_LINES: usize = 100_000;

/// What a line of a script picks a node by.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    Number(NodeId),
    /// What the node, or something inside it, says or is labelled.
    Saying(String),
}

/// Something a script does, in its turn.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Send(Target, Event),
    Expect(String),
    ExpectNot(String),
}

/// What a request is answered with.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    /// Part of the address of the requests it answers.
    pub address: String,
    pub status: u16,
    /// The file the body is in, if there is a body.
    pub file: Option<String>,
    pub body: Vec<u8>,
}

/// A script, read.
#[derive(Debug, Default, PartialEq)]
pub struct Script {
    /// Each step and the line it was written on.
    pub steps: Vec<(usize, Step)>,
    pub answers: Vec<Answer>,
    pub store: Vec<(String, Vec<u8>)>,
}

/// One line as words: split at spaces, except inside quotes, where `\"`
/// is a quote and `\\` a backslash.
fn words(line: &str) -> Result<Vec<(String, bool)>, String> {
    let mut words = Vec::new();
    let mut letters = line.chars().peekable();
    while let Some(&first) = letters.peek() {
        if first.is_whitespace() {
            letters.next();
            continue;
        }
        if first == '#' && words.is_empty() {
            break;
        }
        let mut word = String::new();
        if first != '"' {
            while let Some(letter) = letters.next_if(|letter| !letter.is_whitespace()) {
                word.push(letter);
            }
            words.push((word, false));
            continue;
        }
        letters.next();
        loop {
            match letters.next() {
                None => return Err("a quote is opened and not closed".to_owned()),
                Some('"') => break,
                Some('\\') => match letters.next() {
                    Some(escaped @ ('"' | '\\')) => word.push(escaped),
                    Some('n') => word.push('\n'),
                    _ => return Err("after `\\` comes `\"`, `\\` or `n`".to_owned()),
                },
                Some(letter) => word.push(letter),
            }
        }
        words.push((word, true));
    }
    Ok(words)
}

fn target(word: &(String, bool)) -> Result<Target, String> {
    let (text, quoted) = word;
    match (quoted, text.strip_prefix('#')) {
        (true, _) => Ok(Target::Saying(text.clone())),
        (false, Some(number)) => number
            .parse()
            .map(Target::Number)
            .map_err(|_| format!("`{text}` is not a node's number")),
        (false, None) => Err(format!(
            "`{text}` picks no node: write a number as `#12`, or what the node says in quotes"
        )),
    }
}

fn number(word: &(String, bool)) -> Result<f32, String> {
    let parsed: Option<f32> = word.0.parse().ok();
    parsed
        .filter(|number| number.is_finite())
        .ok_or_else(|| format!("`{}` is not a number", word.0))
}

impl Script {
    /// Reads a script. `read` is given the name of each file an `answer`
    /// line names, and gives its bytes.
    pub fn read(
        text: &str,
        mut read: impl FnMut(&str) -> Result<Vec<u8>, String>,
    ) -> Result<Self, String> {
        if text.len() > MAX_SCRIPT || text.lines().count() > MAX_LINES {
            return Err("the script is too long".to_owned());
        }
        let mut script = Script::default();
        for (index, line) in text.lines().enumerate() {
            let at = index + 1;
            let step = words(line)
                .and_then(|words| script.line(&words, &mut read))
                .map_err(|why| format!("line {at}: {why}"))?;
            script.steps.extend(step.map(|step| (at, step)));
        }
        Ok(script)
    }

    fn line(
        &mut self,
        words: &[(String, bool)],
        read: &mut impl FnMut(&str) -> Result<Vec<u8>, String>,
    ) -> Result<Option<Step>, String> {
        let Some(((verb, _), rest)) = words.split_first() else {
            return Ok(None);
        };
        let point = |x, y| {
            Ok::<_, String>(Point {
                x: number(x)?,
                y: number(y)?,
            })
        };
        let step = match (verb.as_str(), rest) {
            ("click", [node]) => Step::Send(target(node)?, Event::Click),
            ("type", [node, (text, _)]) => {
                Step::Send(target(node)?, Event::TextChanged(text.clone()))
            }
            ("resize", [node, width, height]) => {
                let size = Size {
                    width: number(width)?,
                    height: number(height)?,
                };
                Step::Send(target(node)?, Event::Resized(size))
            }
            ("press", [node, x, y]) => Step::Send(target(node)?, Event::PointerDown(point(x, y)?)),
            ("move", [node, x, y]) => Step::Send(target(node)?, Event::PointerMoved(point(x, y)?)),
            ("release", [node, x, y]) => Step::Send(target(node)?, Event::PointerUp(point(x, y)?)),
            ("wheel", [node, x, y]) => Step::Send(target(node)?, Event::Wheel(point(x, y)?)),
            ("key", [node, (key, _)]) => Step::Send(target(node)?, Event::KeyDown(key_press(key))),
            ("expect", [(text, _)]) => Step::Expect(text.clone()),
            ("expect-not", [(text, _)]) => Step::ExpectNot(text.clone()),
            ("answer", [(address, _), (status, _), file @ ..]) if file.len() <= 1 => {
                let status: u16 = status
                    .parse()
                    .ok()
                    .filter(|status| (100..600).contains(status))
                    .ok_or_else(|| format!("`{status}` is not a status"))?;
                let file = file.first().map(|(name, _)| name.clone());
                let body = match &file {
                    Some(name) => read(name)?,
                    None => Vec::new(),
                };
                self.answers.push(Answer {
                    address: address.clone(),
                    status,
                    file,
                    body,
                });
                return Ok(None);
            }
            ("store", [(key, _), (value, _)]) => {
                self.store.push((key.clone(), value.clone().into_bytes()));
                return Ok(None);
            }
            _ => {
                return Err(format!(
                    "`{verb}` with {} more words is not something a script does. A line is one of: click NODE; type NODE \"text\"; resize NODE W H; press, move, release or wheel NODE X Y; key NODE KEY; expect \"text\"; expect-not \"text\"; answer ADDRESS STATUS [FILE]; store KEY VALUE",
                    rest.len()
                ));
            }
        };
        Ok(Some(step))
    }
}

/// A page as text: a line to a node, set in under what it is inside.
pub fn page_text(tree: &Tree) -> String {
    let mut text = String::new();
    let mut stack = vec![(ROOT, 0)];
    while let Some((id, depth)) = stack.pop() {
        let Some(node) = tree.node(id) else { continue };
        let kind = match node.kind {
            NodeKind::Box => "box",
            NodeKind::Text => "text",
            NodeKind::Scroll => "scroll",
            NodeKind::TextInput => "text-input",
            NodeKind::Surface => "surface",
        };
        let mut line = format!("{:indent$}{kind} #{id}", "", indent = 2 + depth * 2);
        if !node.text.is_empty() {
            line.push_str(&format!(" {:?}", node.text));
        }
        if let Some(semantics) = &node.semantics {
            let role = match semantics.role {
                Role::None => None,
                Role::Button => Some("button"),
                Role::Heading => Some("heading"),
                Role::Label => Some("label"),
                Role::Link => Some("link"),
                Role::List => Some("list"),
                Role::ListItem => Some("list-item"),
                Role::Group => Some("group"),
                Role::Image => Some("image"),
            };
            if let Some(role) = role {
                line.push_str(&format!(" [{role}]"));
            }
            if let Some(label) = &semantics.label {
                line.push_str(&format!(" labelled {label:?}"));
            }
        }
        if let Some(link) = &node.link {
            line.push_str(&format!(" -> {link}"));
        }
        if node.kind == NodeKind::Surface && !node.drawing.is_empty() {
            line.push_str(&format!(" drawing {} commands", node.drawing.len()));
        }
        text.push_str(&line);
        text.push('\n');
        stack.extend(node.children.iter().rev().map(|child| (*child, depth + 1)));
    }
    text
}

/// Whether a node says `text`: in its own text, or in its label.
fn says(tree: &Tree, id: NodeId, text: &str) -> bool {
    tree.node(id).is_some_and(|node| {
        let label = node
            .semantics
            .as_ref()
            .and_then(|said| said.label.as_deref());
        node.text.contains(text) || label.is_some_and(|label| label.contains(text))
    })
}

/// Every node, in the page's order.
fn in_order(tree: &Tree) -> Vec<NodeId> {
    let mut nodes = Vec::new();
    let mut stack = vec![ROOT];
    while let Some(id) = stack.pop() {
        let Some(node) = tree.node(id) else { continue };
        nodes.push(id);
        stack.extend(node.children.iter().rev());
    }
    nodes
}

/// The press of the key called `key`, after the keys held with it, as in
/// `control+shift+z`. It types what the browser says it does: a space, or the
/// name if that is one character, and nothing with control or command.
fn key_press(key: &str) -> KeyPress {
    let mut press = KeyPress {
        key: key.to_owned(),
        text: None,
        shift: false,
        control: false,
        alt: false,
        command: false,
    };
    while let Some((held, rest)) = press.key.split_once('+') {
        match held {
            "shift" => press.shift = true,
            "control" => press.control = true,
            "alt" => press.alt = true,
            "command" => press.command = true,
            _ => break,
        }
        press.key = rest.to_owned();
    }
    if !press.control && !press.command {
        press.text = match press.key.as_str() {
            "space" => Some(" ".to_owned()),
            key if key.chars().count() == 1 => Some(key.to_owned()),
            _ => None,
        };
    }
    press
}

/// The node a step is for: the one numbered, or the first that says the
/// words, or is around something that says them, and listens for `kind`.
/// As in the browser, an event goes only to a node that asked for it.
pub fn find(tree: &Tree, target: &Target, kind: EventKind) -> Result<NodeId, String> {
    let name = match kind {
        EventKind::Click => "clicks",
        EventKind::TextChanged => "typing",
        EventKind::Resized => "its size",
        EventKind::Pointer => "the pointer",
        EventKind::Wheel => "the wheel",
        EventKind::Keys => "keys",
    };
    match target {
        Target::Number(id) => match tree.node(*id) {
            None => Err(format!("there is no node {id}")),
            Some(_) if tree.listens(*id, kind) => Ok(*id),
            Some(_) => Err(format!("node {id} does not listen for {name}")),
        },
        Target::Saying(text) => {
            let saying: Vec<NodeId> = in_order(tree)
                .into_iter()
                .filter(|id| says(tree, *id, text))
                .collect();
            if saying.is_empty() {
                return Err(format!("nothing in the page says {text:?}"));
            }
            for id in saying {
                let mut at = Some(id);
                while let Some(id) = at {
                    if tree.listens(id, kind) {
                        return Ok(id);
                    }
                    at = tree.parent(id);
                }
            }
            Err(format!("nothing that says {text:?} listens for {name}"))
        }
    }
}

/// What the app's thread tells the run.
enum Told {
    Update(AppUpdate),
    Asked(u32, Request),
}

/// The app's side of the run: passes on what it does, and keeps what it
/// stores for as long as the run lasts.
struct Host {
    told: Mutex<Sender<Told>>,
    store: Mutex<HashMap<String, Vec<u8>>>,
}

impl Host {
    fn tell(&self, told: Told) {
        let _ = self
            .told
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .send(told);
    }

    fn store(&self) -> std::sync::MutexGuard<'_, HashMap<String, Vec<u8>>> {
        self.store
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl AppHost for Host {
    fn update(&self, update: AppUpdate) {
        self.tell(Told::Update(update));
    }
    fn fetch(&self, id: u32, request: Request) {
        self.tell(Told::Asked(id, request));
    }
    fn storage_get(&self, key: &str) -> Option<Vec<u8>> {
        self.store().get(key).cloned()
    }
    fn storage_set(&self, key: String, value: Vec<u8>) -> Result<(), String> {
        self.store().insert(key, value);
        Ok(())
    }
    fn storage_remove(&self, key: &str) {
        self.store().remove(key);
    }
}

/// How a run is made.
pub struct Options {
    /// The address the app is said to have come from.
    pub url: String,
    /// Whether only the page the run ends with is printed.
    pub last_only: bool,
    /// How long the app may take over any one thing before the run is
    /// given up.
    pub patience: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            url: URL.to_owned(),
            last_only: false,
            patience: Duration::from_secs(30),
        }
    }
}

struct Run<'a> {
    app: AppHandle,
    told: Receiver<Told>,
    tree: Tree,
    answers: &'a [Answer],
    options: &'a Options,
    out: &'a mut dyn Write,
    /// How many calls into the app have not yet been said to be over.
    calls: usize,
    commits: u64,
    /// What the app was last told, in a few words.
    cause: String,
}

impl Run<'_> {
    fn say(&mut self, text: &str) -> Result<(), String> {
        writeln!(self.out, "{text}").map_err(|error| format!("could not print: {error}"))
    }

    /// Waits until the app has finished with everything it was told,
    /// printing what it does and answering what it asks for.
    fn settle(&mut self) -> Result<(), String> {
        while self.calls > 0 {
            let told = match self.told.recv_timeout(self.options.patience) {
                Ok(told) => told,
                Err(RecvTimeoutError::Timeout) => {
                    return Err(format!(
                        "The app had not finished with {} after {} seconds.",
                        self.cause,
                        self.options.patience.as_secs()
                    ));
                }
                Err(RecvTimeoutError::Disconnected) => return Err("The app went away.".into()),
            };
            match told {
                Told::Update(AppUpdate::Heard(cause)) => self.cause = cause,
                Told::Update(AppUpdate::Commit(batch)) => {
                    self.commits += 1;
                    let line = format!(
                        "commit {}, after {}: {} changes",
                        self.commits,
                        self.cause,
                        batch.len()
                    );
                    self.say(&line)?;
                    self.tree
                        .apply(batch)
                        .map_err(|error| format!("The app was stopped: {error}."))?;
                    if !self.options.last_only {
                        let page = page_text(&self.tree);
                        self.say(page.trim_end_matches('\n'))?;
                    }
                }
                Told::Update(AppUpdate::Said(voice, text)) => {
                    let voice = format!("{voice:?}").to_lowercase();
                    self.say(&format!("  {voice}: {text}"))?;
                }
                // A call the app was stopped in is not the end of it: why
                // it was stopped comes next, and ends the run.
                Told::Update(AppUpdate::Called(cost)) if cost.stopped => {}
                Told::Update(AppUpdate::Called(_)) => self.calls -= 1,
                Told::Update(AppUpdate::Stopped(reason)) => return Err(reason),
                Told::Update(_) => {}
                Told::Asked(id, request) => {
                    let found = self
                        .answers
                        .iter()
                        .find(|answer| request.url.contains(&answer.address));
                    let (said, response) = match found {
                        Some(answer) => (
                            format!("answered {}, {} bytes", answer.status, answer.body.len()),
                            Ok(Response {
                                status: answer.status,
                                headers: Vec::new(),
                                body: answer.body.clone(),
                            }),
                        ),
                        None => (
                            "not answered: the script has no answer for it".to_owned(),
                            Err("there is no network in a run with no window".to_owned()),
                        ),
                    };
                    self.say(&format!("  asks for {}: {said}", request.url))?;
                    self.app.send_response(id, response);
                    self.calls += 1;
                }
            }
        }
        Ok(())
    }

    fn step(&mut self, step: &Step) -> Result<(), String> {
        let said = |tree: &Tree, text: &str| in_order(tree).iter().any(|id| says(tree, *id, text));
        match step {
            Step::Expect(text) if said(&self.tree, text) => Ok(()),
            Step::Expect(text) => Err(format!("the page does not say {text:?}")),
            Step::ExpectNot(text) if !said(&self.tree, text) => Ok(()),
            Step::ExpectNot(text) => Err(format!("the page says {text:?}")),
            Step::Send(target, event) => {
                let id = find(&self.tree, target, crate::kind_of(event))?;
                // What is typed is the browser's to hold, as when it is.
                if let Event::TextChanged(text) = event {
                    self.tree.set_input_text(id, text.clone());
                }
                self.app.send_event(id, event.clone());
                self.calls += 1;
                self.settle()
            }
        }
    }
}

/// Runs an app against a script and prints what it does to `out`. Says
/// what went wrong if the app stopped, took too long, was sent something
/// it does not listen for, or the page was not as the script expects.
pub fn run(
    bytes: Vec<u8>,
    script: &Script,
    options: &Options,
    out: &mut dyn Write,
) -> Result<(), String> {
    let (sender, told) = channel();
    let host = Host {
        told: Mutex::new(sender),
        store: Mutex::new(script.store.iter().cloned().collect()),
    };
    let starting = Starting {
        repeatable: true,
        ..Starting::default()
    };
    let app = crate::start_as(bytes, options.url.clone(), host, starting);
    let mut run = Run {
        app,
        told,
        tree: Tree::new(),
        answers: &script.answers,
        options,
        out,
        // Its start is the first thing it is called for.
        calls: 1,
        commits: 0,
        cause: "the start".to_owned(),
    };
    run.settle()?;
    for (line, step) in &script.steps {
        run.step(step)
            .map_err(|why| format!("line {line}: {why}"))?;
    }
    let ending = format!(
        "It ends with this page, of {} nodes:\n{}",
        run.tree.len(),
        page_text(&run.tree)
    );
    run.say(ending.trim_end_matches('\n'))
}

/// `browser-app run APP [--events FILE] [--url=URL] [--last]`, in a
/// process of its own. Every file is read before anything of the app's is
/// looked at, and then the sandbox is entered. The exit status says
/// whether the run got to its end.
pub fn main(arguments: &[&str]) -> ExitCode {
    let mut options = Options::default();
    let (mut app, mut events) = (None, None);
    let mut words = arguments.iter();
    while let Some(word) = words.next() {
        match *word {
            "--events" => events = words.next().copied(),
            "--last" => options.last_only = true,
            word if word.starts_with("--events=") => events = word.strip_prefix("--events="),
            word if word.starts_with("--url=") => options.url = word[6..].to_owned(),
            word if !word.starts_with("--") && app.is_none() => app = Some(word),
            word => {
                eprintln!("browser-app: `{word}` is not understood");
                return ExitCode::FAILURE;
            }
        }
    }
    let Some(app) = app else {
        eprintln!("usage: browser-app run <app> [--events <file>] [--url=<address>] [--last]");
        return ExitCode::FAILURE;
    };
    let gathered = crate::files::then_confined(|read| {
        let bytes = read(app)?;
        let script = match events {
            None => Script::default(),
            Some(path) => {
                let text =
                    String::from_utf8(read(path)?).map_err(|_| format!("{path}: not text"))?;
                // A file an answer names is looked for beside the script.
                let beside = std::path::Path::new(path).parent();
                let read_answer = |name: &str| match beside {
                    Some(directory) => read(&directory.join(name).to_string_lossy()),
                    None => read(name),
                };
                Script::read(&text, read_answer).map_err(|why| format!("{path}: {why}"))?
            }
        };
        Ok((bytes, script))
    });
    let (bytes, script) = match gathered {
        Ok(gathered) => gathered,
        Err(code) => return code,
    };
    let mut out = std::io::stdout().lock();
    match run(bytes, &script, &options, &mut out) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            let _ = writeln!(out, "{why}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Result<Script, String> {
        Script::read(text, |name| Ok(format!("<{name}>").into_bytes()))
    }

    #[test]
    fn a_script_is_read_line_by_line() {
        let script = read(
            "# what a visitor does\n\
             answer /api/issues.json 200 issues.json\n\
             answer /api/gone 404\n\
             store theme \"dark blue\"\n\
             \n\
             click \"Add one\"\n\
             type #11 \"Ada \\\"the first\\\"\"\n\
             resize #3 640 480\n\
             press #3 10 20.5\n\
             expect \"Count: 1\"\n\
             expect-not \"Loading\"\n",
        )
        .unwrap();
        assert_eq!(
            script.steps,
            [
                (
                    6,
                    Step::Send(Target::Saying("Add one".into()), Event::Click)
                ),
                (
                    7,
                    Step::Send(
                        Target::Number(11),
                        Event::TextChanged("Ada \"the first\"".into())
                    )
                ),
                (
                    8,
                    Step::Send(
                        Target::Number(3),
                        Event::Resized(Size {
                            width: 640.0,
                            height: 480.0
                        })
                    )
                ),
                (
                    9,
                    Step::Send(
                        Target::Number(3),
                        Event::PointerDown(Point { x: 10.0, y: 20.5 })
                    )
                ),
                (10, Step::Expect("Count: 1".into())),
                (11, Step::ExpectNot("Loading".into())),
            ]
        );
        assert_eq!(script.answers.len(), 2);
        assert_eq!(script.answers[0].body, b"<issues.json>");
        assert_eq!(
            (script.answers[1].status, &script.answers[1].file),
            (404, &None)
        );
        assert_eq!(script.store, [("theme".to_owned(), b"dark blue".to_vec())]);
    }

    #[test]
    fn what_is_wrong_with_a_script_is_said_with_its_line() {
        for (text, why) in [
            ("click", "line 1: `click` with 0 more words"),
            ("\nclick Add", "line 2: `Add` picks no node"),
            ("click #x", "line 1: `#x` is not a node's number"),
            ("expect \"open", "line 1: a quote is opened and not closed"),
            ("resize #1 wide 10", "line 1: `wide` is not a number"),
            ("resize #1 inf 10", "line 1: `inf` is not a number"),
            ("answer /x 99", "line 1: `99` is not a status"),
            ("dance #1", "line 1: `dance` with 1 more words"),
        ] {
            let error = read(text).unwrap_err();
            assert!(error.starts_with(why), "{text}: {error}");
        }
        let unread = Script::read("answer /x 200 gone.json", |name| {
            Err(format!("{name}: gone"))
        });
        assert_eq!(unread.unwrap_err(), "line 1: gone.json: gone");
    }

    #[test]
    fn a_node_is_found_by_what_it_or_something_in_it_says() {
        use crate::Semantics;
        use crate::tree::Mutation;
        let mut tree = Tree::new();
        let node = |id, kind, parent| {
            vec![
                Mutation::CreateNode { id, kind },
                Mutation::AppendChild { parent, child: id },
            ]
        };
        tree.apply(node(1, NodeKind::Box, ROOT)).unwrap();
        tree.apply(node(2, NodeKind::Text, 1)).unwrap();
        tree.apply(node(3, NodeKind::TextInput, ROOT)).unwrap();
        tree.apply(vec![
            Mutation::SetText {
                id: 2,
                text: "+".into(),
            },
            Mutation::SetSemantics {
                id: 1,
                semantics: Semantics {
                    role: Role::Button,
                    label: Some("Add one".into()),
                },
            },
            Mutation::Listen {
                id: 1,
                kind: EventKind::Click,
            },
        ])
        .unwrap();
        let saying = |text: &str| Target::Saying(text.to_owned());
        // By its label, and by the text of what is inside it.
        assert_eq!(find(&tree, &saying("Add"), EventKind::Click), Ok(1));
        assert_eq!(find(&tree, &saying("+"), EventKind::Click), Ok(1));
        assert_eq!(find(&tree, &Target::Number(1), EventKind::Click), Ok(1));
        // Only what listens is sent anything.
        let refused = [
            (Target::Number(2), "node 2 does not listen for clicks"),
            (Target::Number(9), "there is no node 9"),
            (saying("Remove"), "nothing in the page says \"Remove\""),
        ];
        for (target, why) in refused {
            assert_eq!(find(&tree, &target, EventKind::Click), Err(why.to_owned()));
        }
        assert_eq!(
            find(&tree, &saying("Add"), EventKind::TextChanged),
            Err("nothing that says \"Add\" listens for typing".to_owned())
        );
        assert_eq!(
            page_text(&tree),
            "  box #0\n    box #1 [button] labelled \"Add one\"\n      text #2 \"+\"\n    text-input #3\n"
        );
    }
}

#[cfg(test)]
mod key_tests {
    use super::*;

    #[test]
    fn a_key_step_names_a_key_and_what_is_held_with_it() {
        let typed = |key| key_press(key).text;
        assert_eq!(typed("z").as_deref(), Some("z"));
        assert_eq!(typed("space").as_deref(), Some(" "));
        assert_eq!(typed("+").as_deref(), Some("+"));
        assert_eq!(typed("enter"), None);
        let press = key_press("control+shift+z");
        assert!(press.control && press.shift && !press.alt && !press.command);
        assert_eq!((press.key.as_str(), press.text), ("z", None));
    }
}
