# Examples

Every kind of page the platform has, small enough to read. Build them all, serve them, and open the index:

```sh
examples/build.sh                       # builds everything into examples/dist
examples/serve.py                       # serves examples/dist on localhost:8000
./target/debug/browser localhost:8000/index.page
```

They are also served, already built, at `examples.cambrian.floretos.com`, so the browser is all you need to try them:

```sh
./target/debug/browser https://examples.cambrian.floretos.com/index.page
```

That server is the Go one (`examples/live-go`) in a container, built by `examples/Dockerfile` and the *Examples image* workflow whenever the examples change. Its live pages are shared by everyone who opens them and start afresh when it restarts. Another browser is given a web page that shows the documents and live pages and runs the apps, from the same files ([In other browsers](../docs/other-browsers.md)). Add `?tools` to an address there for the developer tools. The server sends its files compressed with Brotli to whatever can read that.

The Go counter is built only if [TinyGo](https://tinygo.org) and `wasm-tools` are installed. Adding `?slow` to an address makes the server send the file a little at a time, to show a page appearing as it arrives.

New here? [Your first three pages](../docs/getting-started.md) walks through `docs/`, `hello-rs` and `live-go/hello` in that order.

## Documents: pages with no code

Written in `examples/docs/` and copied to `dist` by the build.

| Page | Shows |
| --- | --- |
| `index.page` | Links to everything else. |
| `about.page` | Plain text, headings and links. |
| `animations.page` | Every kind of motion: transitions, fading in, runs of frames, clipping, turning. |
| `counter.page` | A page that is readable at once and is then taken over by an app. |
| `islands.page` | A document with two of its boxes given to apps. |

## Apps: pages that are programs

Each is a Cargo workspace of its own, built for `wasm32-wasip2`.

| Folder | Shows |
| --- | --- |
| `hello-rs` | The smallest app: some state, a button, a hover style. Start here. |
| `counter-rs` | A counter with the Rust SDK, with requests and storage. |
| `counter-go` | The same counter in Go, against the raw interface with no SDK. |
| `sketch-rs` | A drawing pad: an app drawing in a surface and following the pointer. The wheel sets the pen's width, Z or Backspace takes back a stroke and Escape clears the pad. |
| `spinner-rs` | Spinners: still drawings in surfaces, turned by the browser from one animation style. |
| `console-rs` | Prints, logs and crashes on request, to try the developer tools on. |
| `tracker` | A made-up issue tracker in several apps that share a crate: a document with two islands, and an app each for the list, an issue and the settings. |

## Live pages: the server holds the state

| Where | Shows |
| --- | --- |
| `live.py` (served by `serve.py` at `/live/room.page`) | A live page from Python's standard library: a shared counter, who is here, messages. Best in two tabs. |
| `live-go` | The same page in Go, a small library for writing such pages, and a larger one: an issue tracker at `/live/tracker.page` whose every window the server keeps right. See [its README](live-go/README.md). |
| `live-go/hello` | The smallest live page: one shared number. |

```sh
cd examples/live-go && go run . 8000    # serves examples/dist too, in place of serve.py
```

The Python and Go servers do the same job and cannot share a port.

## Adding one

- **A document:** put a `.page` file in `examples/docs/`, check it with `browser-doc check`, and link it from `index.page`.
- **An app:** copy `hello-rs`, add its name to the list at the top of `build.sh`, and link `NAME.wasm` from `index.page`.
- **A live page:** write a component in `live-go` and register it in `main.go`.
