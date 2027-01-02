//! Works with documents outside the browser.
//!
//!     browser-doc compile page.page page.pagec    markup to a stream of changes
//!     browser-doc show page.pagec                 what a document says, change by change
//!     browser-doc check page.page                 whether a document can be shown
//!     browser-doc render app.wasm <url> page.pagec  the page an app builds, as a document
//!
//! `render` starts the app as if it had been loaded from `<url>`, the
//! address the page will be served at, and writes down what it built: a
//! document that shows at once and names the app to take it over. The
//! app's requests are made for real, at the origin of `<url>`, and their
//! answers go into the document with the random numbers and clock readings
//! the app was given, so that it builds the same page again in the browser.
//! The app is named in the document by its file name, as a neighbour of the
//! page; `--app=<address>` names it otherwise, and `--start=first-use` has
//! the browser wait for the page to be used before it starts the app.
//!
//! `show` and `check` read either kind of document; a name ending `.pagec`
//! is taken to be a stream of changes and anything else markup. `check`
//! reads a document as the browser would and builds its page: it says how
//! large the page is, or what is wrong and on which line, and its exit
//! status says which, for use in a build.

use std::process::ExitCode;

use platform_host::document::{self, AppLine, Format, Start};
use platform_render::network::NetworkLog;

#[allow(dead_code)]
#[path = "../broker.rs"]
mod broker;
#[path = "../unpack.rs"]
mod unpack;

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let outcome = match arguments[..] {
        ["compile", from, to] => compile(from, to),
        ["show", path] => show(path),
        ["check", path] => check(path),
        ["render", app, url, to, ref options @ ..] => render(app, url, to, options),
        _ => Err(
            "usage: browser-doc compile <markup> <stream> | browser-doc show <document> \
                  | browser-doc check <document> \
                  | browser-doc render <app> <url> <stream> [--app=<address>] [--start=first-use]"
                .into(),
        ),
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("browser-doc: {error}");
            ExitCode::FAILURE
        }
    }
}

fn read(path: &str) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|error| format!("{path}: {error}"))
}

fn compile(from: &str, to: &str) -> Result<(), String> {
    let compiled = document::compile(&read(from)?).map_err(|error| format!("{from}: {error}"))?;
    std::fs::write(to, compiled).map_err(|error| format!("{to}: {error}"))
}

fn render(app: &str, url: &str, to: &str, options: &[&str]) -> Result<(), String> {
    let name = app.rsplit('/').next().unwrap_or(app);
    let mut line = AppLine {
        url: name.to_owned(),
        start: Start::Load,
    };
    for option in options {
        match option.split_once('=') {
            Some(("--app", address)) => line.url = address.to_owned(),
            Some(("--start", "load")) => line.start = Start::Load,
            Some(("--start", "first-use")) => line.start = Start::FirstUse,
            _ => return Err(format!("{option}: not an option of render")),
        }
    }
    let origin = broker::origin(url);
    let log = NetworkLog::default();
    let rendered = platform_host::render(&read(app)?, url, |request| {
        eprintln!("browser-doc: the app asked for {}", request.url);
        broker::fetch(&origin, request, &log)
    })
    .map_err(|error| format!("{app}: {error}"))?;
    let document = document::stream::encode_rendered(
        Some(&line),
        Some(&rendered.recording),
        &rendered.batches,
    );
    // Read back as the browser will read it: what it would refuse is
    // refused here.
    document::read(Format::Stream, &document).map_err(|error| format!("{app}: {error}"))?;
    std::fs::write(to, document).map_err(|error| format!("{to}: {error}"))
}

fn check(path: &str) -> Result<(), String> {
    let format = match path.ends_with(".pagec") {
        true => Format::Stream,
        false => Format::Text,
    };
    let whole = document::read_document(format, &read(path)?)
        .map_err(|error| format!("{path}: {error}"))?;
    // Reading finds what is wrong with how it is written; building its
    // page finds the rest (a node put inside itself, say).
    let mut tree = platform_host::Tree::new();
    for batch in whole.batches {
        tree.apply(batch)
            .map_err(|error| format!("{path}: {error}"))?;
    }
    document::check_islands(&tree, &whole.islands).map_err(|error| format!("{path}: {error}"))?;
    let mut parts = vec![format!("{} nodes", tree.len())];
    if let Some(app) = whole.app {
        parts.push(format!("taken over by {}", app.url));
    }
    match whole.islands.len() {
        0 => {}
        1 => parts.push("1 node given to an app".into()),
        count => parts.push(format!("{count} nodes given to apps")),
    }
    println!("{path}: a document, {}", parts.join(", "));
    Ok(())
}

fn show(path: &str) -> Result<(), String> {
    let format = match path.ends_with(".pagec") {
        true => Format::Stream,
        false => Format::Text,
    };
    let bytes = read(path)?;
    let mut reader = document::Reader::new(format);
    let read = (|| {
        let mut batches = reader.feed(&bytes)?;
        let recording = reader.take_recording();
        batches.extend(reader.end()?);
        // Known for certain only once the document is whole.
        let app = reader.app().cloned();
        Ok((app, recording, reader.islands().to_vec(), batches))
    })();
    let (app, recording, islands, batches) =
        read.map_err(|error: String| format!("{path}: {error}"))?;
    if let Some(app) = app {
        println!("app {} ({:?})", app.url, app.start);
    }
    for island in islands {
        println!("node {} app {}", island.node, island.url);
    }
    if let Some(recording) = recording {
        println!(
            "recording: {} random bytes, {} clock readings, {} answered requests",
            recording.random.len(),
            recording.clock.len(),
            recording.answers.len()
        );
        for (request, answer) in &recording.answers {
            let answer = match answer {
                Ok(response) => format!("{}, {} bytes", response.status, response.body.len()),
                Err(error) => format!("failed: {error}"),
            };
            println!("  {} -> {answer}", request.url);
        }
    }
    for (number, batch) in batches.iter().enumerate() {
        println!("batch {}", number + 1);
        for change in batch {
            println!("  {change:?}");
        }
    }
    Ok(())
}
