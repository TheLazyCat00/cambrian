# The app platform

An app is a WebAssembly component. It does not draw, lay out, or handle text editing. It tells the browser what its page is made of, and the browser does the rest.

## The contract: `wit/ui.wit`

Everything an app can do is in one file. It has three parts.

![Everything an app can call, and everything the browser calls in it](images/contract.svg)

The rules of the interface:

- **Write-only.** Nothing reads layout, style or the tree back. An app cannot ask how big something is, with one exception: a surface or a box that listens for it is told its size by an event.
- **Batched.** Changes take effect together at `commit`, never one by one.
- **Typed styles.** A style is a list of typed values on a node. There are no selectors and no cascade.
- **States are data.** How a node looks while hovered or pressed is declared once; the browser applies it without calling the app.
- **Nodes are numbers the app picks.** Creating a node needs no answer, so the whole interface is one-way and can be recorded and replayed.

An app has no files, no sockets, no environment and no time of day. That is not a rule enforced on it. Those things are simply not among its imports.

## The tree

Five kinds of node:

| Kind | What it is |
| --- | --- |
| `box` | A container, laid out with flexbox |
| `text` | A run of text |
| `scroll` | A box whose content scrolls |
| `text-input` | A one-line text field. The browser does the editing |
| `surface` | An area the app draws in, with a list of shapes and text |

On each node an app can set: text, a style, styles for hover / active / focus, what it is for assistive technology (role and label), a link, and which events it wants to hear.

![A tree of nodes, and what the browser draws from it](images/tree-to-screen.svg)

A style can also say how the node changes over time: `transition` eases its colours, opacity, corners, border, offset and pixel size whenever they are set again or the pointer comes or goes; `appear` fades it in when it first shows; and `animation` has it pass through a run of frames by itself, once, a number of times or for ever. The app does nothing over time for any of them; it sets the style and the browser draws the frames between. In the Rust SDK they are `.transition(ms)`, `.appear(ms)` and `.animate(animation(1100).forever().alternate().frame(100.0, |at| at.opacity(0.25)))`, with `.offset_x()` and `.offset_y()` to draw a node away from where it is laid out and `.rotate(degrees)` to turn a surface's shapes, or a box with nothing in it, about the middle (a spinner is a surface that draws an arc, with an animation whose last frame is `rotate(360.0)`). [Documents](documents.md#easing-a-change) has the rules and a picture.

## From a click to the screen

This is one full turn of the loop. It crosses two process boundaries.

```mermaid
sequenceDiagram
    participant U as User
    participant R as Shell: AppView
    participant P as App process: host
    participant W as The app (wasm)

    U->>R: clicks a node
    Note over R: Is it a link? Then follow it, done.
    Note over R: Does the node listen for click?
    R->>P: ToApp::Event (node, click)
    P->>W: on-event(node, click)
    W->>P: set-text(7, "Count: 1")
    W->>P: commit()
    P-->>R: FromApp::Update (Commit [changes])
    Note over R: check every change, apply to the shell's tree.<br/>A bad change stops the app.
    R->>U: lays out and draws the next frame
```

Layout, drawing, hover styles, scrolling, text editing, focus, find and zoom all happen in the last step, inside the shell, with no call to the app. An app that is busy or stopped still scrolls and still has working links.

## Who holds what

```mermaid
flowchart TB
    subgraph guest [Inside the wasm]
        view[The app's own state]
        mounted[SDK: what it last described]
    end

    subgraph proc [browser-app process]
        rt[runtime.rs: Wasmtime instance, changes since the last commit]
        htree["tree.rs: a copy of the tree<br/>(documents and islands only)"]
    end

    subgraph sh [Shell]
        stree[tree.rs: the shell's copy of the tree]
        av[AppView: scroll positions, focus, typed text, hover]
    end

    view --> mounted
    mounted -->|only the differences| rt
    rt --> htree
    htree -->|batches of changes| stree
    stree --> av
```

The page can exist in up to three places, and each has a reason:

1. **In the app**, the Rust SDK remembers what it described last so it can send only what changed. (An app that calls the interface directly, like the Go example, keeps no copy.)
2. **In the app process**, changes are gathered until `commit` and sent on as one batch. For a plain app no tree is kept here. For a document the process does keep one, to compare with what the document's app builds, and to give the apps in parts of a page their own node numbers (see [Documents](documents.md)).
3. **In the shell** is the tree that counts. Every change is checked as it is applied, and a bad one (a node that does not exist, a number used twice, a node made its own ancestor) stops the app. The check is here and not in the app process because that process runs untrusted code and could have been taken over.

Things only the browser knows (where a scroll area is scrolled to, what is typed in an input, what is hovered) stay in the shell and are never sent to the app, except as the events it asked for.

## Starting an app

```mermaid
sequenceDiagram
    participant S as Shell
    participant Srv as Server
    participant P as App process (origin's)
    participant W as wasm

    S->>Srv: GET app.wasm
    Srv-->>S: bytes
    Note over S: one process per site (origin), shared by all its apps: start it or reuse it
    S->>P: Storage (the origin's store)
    S->>P: Code (kept machine code, if this exact app was seen before)
    S->>P: Start (bytes, url)
    alt kept code matches
        Note over P: load it (about 5 ms)
    else first visit, small app (under 256 KiB)
        Note over P: compile well with Cranelift (under about 100 ms)
    else first visit, large app
        Note over P: compile quickly with Winch
        Note over P: in the background: compile well with Cranelift
    end
    P->>W: init(url)
    W->>P: create-node ..., commit
    P-->>S: Update (Commit)
    Note over S: first frame
    opt started on Winch's code
        Note over P: between two calls: move the app to Cranelift's code, once it is ready
    end
    P-->>S: Compiled (Cranelift's machine code, to keep), once it is ready
```

**Two compilers.** WebAssembly is bytecode and has to be compiled to machine code before it runs, which is most of what starting takes. Winch compiles in a fraction of the time and makes slower code; Cranelift takes several times longer and makes fast code. Winch's code runs two to four times slower, so it is only used where the wait would otherwise be long: an app of 256 KiB or more, seen for the first time, starts on Winch's code while Cranelift compiles the same app on another thread. When Cranelift is done, the running app is moved to its code between two calls ([how](starting-fast.md#moving-a-running-app-to-better-code)). A smaller app is compiled by Cranelift alone, which takes about a tenth of a second or less.

**Compiled code is kept.** Only Cranelift's code is kept, so every later visit both starts fast and runs fast. The app process cannot write files, so it hands that code to the shell, which keeps it under the origin's name in `app-storage/compiled/` keyed by a hash of the app's bytes. Next time the same bytes are started, the shell hands it back and compiling is skipped. Machine code cannot be checked the way WebAssembly can, so it is only ever handed to a process of the origin whose process made it.

[Starting an app fast](starting-fast.md) has the whole of this: a picture of the three paths, how it compares with a web browser's JIT, and what an author can do.

**Waiting for data.** An app that fetches what it shows can call `cx.wait_to_render()` in `start`. Its first commit is then held until it says it changed, so the browser keeps showing the previous page instead of an empty one.

## Requests and storage

The app process cannot open a connection or a file. It asks, and the shell does it.

```mermaid
sequenceDiagram
    participant W as wasm
    participant P as App process
    participant S as Shell: broker
    participant Srv as Server

    W->>P: fetch(id, request)
    P->>S: FromApp::Fetch
    Note over S: resolve the URL against the origin<br/>the SHELL recorded at load.<br/>Another origin? Refuse.
    S->>Srv: the request (no cookies)
    Srv-->>S: response
    Note over S: redirects are handed back, not followed.<br/>Set-Cookie is dropped.
    S->>P: ToApp::Response
    P->>W: on-response(id, response)
```

| Capability | Rule | Where it is enforced |
| --- | --- | --- |
| `fetch` | Only the origin the app was loaded from. 16 MiB bodies (an answer sent compressed is held to that both as sent and unpacked), 30 s, 32 at once per origin. The browser sets `Accept-Encoding` itself | `broker.rs`, in the shell |
| `storage` | Named values, 5 MiB per origin, shared by all that origin's apps | The app process keeps a copy for reads; writes go to the shell, which checks the limit again and saves |

The origin used for these checks is the one the shell wrote down when it loaded the app. The app process is never asked which origin it is.

## Limits that stop an app

| Limit | Value |
| --- | --- |
| Memory | 256 MiB |
| One call into the app | A few seconds (then it is stopped) |
| Nodes | 100,000 |
| Nesting drawn | 48 deep |

A stopped app's page is replaced by a short message saying why. The process and the origin's other apps carry on.

## The Rust SDK

`crates/guest-sdk-rust` (`browser-ui`) lets an app be written the way GPUI views are: describe the whole interface from the state, every time something changes.

```mermaid
flowchart LR
    state[View state] -->|"render()"| desc[A description: elements]
    desc --> diff[reconcile.rs: compare with the last description]
    diff -->|"create-node, set-text, ... only what differs"| host[Browser]
    host -->|event| handler["Handler: changes state, cx.notify()"]
    handler --> state
```

The SDK is compiled into the app. The browser does not know or care that it was used; the Go counter example makes the same calls by hand.

## Surfaces

For things the node kinds cannot express (a chart, a game board), a `surface` node takes a *drawing*: a list of rectangles, filled and stroked paths, and lines of text. The browser draws the list and clips it to the node. The app never gets pixels or a GPU handle, and it learns the surface's size and pointer movement only through `resized` and `pointer` events. A box can listen for both as well, and both kinds of node can listen for `wheel` and `keys`.
