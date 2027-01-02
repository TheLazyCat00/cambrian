# Starting an app fast

An app arrives as WebAssembly, which no processor can run as it is. This page is about everything the browser does between the address and the first frame to make that wait short, how it compares with what a web browser's JIT does, and what an author can do to help.

The mechanics are in `crates/platform-host/src/code.rs`. The steps between processes are drawn in [The app platform](app-platform.md#starting-an-app).

## What starting costs

Four things happen before anything shows, in this order:

| Step | What it is | What it costs |
| --- | --- | --- |
| Download | The app's bytes arrive from its server. | The network's speed and the app's size as it is sent: [compressed](#sending-an-app-compressed), a third of it or less. |
| Make ready | The WebAssembly is turned into machine code. | Most of the wait on a first visit. Almost nothing on a later one. |
| Start-up | The browser calls the app's `init`, and the app builds its page. | Whatever the app's own code takes. |
| First commit | The browser lays out and draws what the app built. | Small. |

The second step is the one this page is about. It is where the browser has choices.

## Sending an app compressed

The browser tells every server that it reads Brotli and gzip (`Accept-Encoding: br, gzip`), and unpacks an answer whose `Content-Encoding` names either. A server should send apps with Brotli. The table shows two apps, each compressed as small as the format makes it. The time is for the download at 50 Mbit/s and the unpacking after it, worked out from the size and the measured time to unpack (x86-64 Linux, a release build).

| | Notes app, 5.2 MB | Time | Tracker's list, 183 kB | Time |
| --- | --- | --- | --- | --- |
| Not compressed | 5,151 kB | 824 ms | 183 kB | 29 ms |
| gzip | 1,425 kB | 245 ms | 70 kB | 12 ms |
| Brotli | 969 kB | 175 ms | 59 kB | 10 ms |

Unpacking the large app takes about 20 ms with either format, and the browser unpacks an answer while it arrives. At 1 Gbit/s the two formats take the same time.

Brotli needs 12 seconds to make the large app that small, so compress an app when you build it, not when a browser asks for it. `examples/pack` does that for a folder of files: it writes `app.wasm.br` beside `app.wasm`, and both example servers send that file to a browser that reads Brotli.

## Two compilers and a cupboard

The runtime inside the app process is [Wasmtime](https://wasmtime.dev). It has two compilers, and Cambrian uses both.

| | Winch | Cranelift |
| --- | --- | --- |
| What it does | Goes through the app once and writes machine code as it goes. | Works out how to make the code fast, then writes it. |
| How long it takes | About a third as long. | About 2.5 KiB of app a millisecond in a development build: 70 ms for the tracker's list. |
| The code it makes | Runs two to four times slower. | Full speed. |

And compiled code is kept. When Cranelift finishes, its machine code is saved, and the next time the very same app is started the saved code is read back in place of compiling at all.

That gives three ways for an app to get running:

![The three ways an app is made ready to run](images/starting-paths.svg)

- **Seen before.** The kept code is read in, in about 5 ms, and the app runs at full speed from the start. This is every visit after the first.
- **First visit, small app** (under 256 KiB). Cranelift compiles it, in about a tenth of a second or less. That is not long enough to be worth running slower for, so Winch is not used.
- **First visit, large app** (256 KiB or more). Winch compiles it so that the page shows soon, and the app starts on that code. Cranelift compiles the same app on another thread meanwhile. When it is done the running app is moved to its code, which is also kept for next time.

Both compilers use every core the machine has.

## Moving a running app to better code

An app runs only while the browser calls it: to start it, to tell it of an event or to give it an answer. Between two calls nothing of it is running, and all its state is in its memory and its global variables. So the browser can give that state to another copy of the app and go on with the copy:

1. Before a large app is compiled, a small module is added to it that can read and write its memory and globals. Only the browser can call it. Both compilers compile the app with that module in it.
2. When Cranelift is done, its thread starts a copy of the app on the new code and gets as much memory ready for it as the app has by then.
3. Between two calls, the browser copies the memory and the globals into the copy. The requests the app is waiting for, its clock and everything else the browser knows of it stay as they are.
4. The next call goes to the copy, and the old one is dropped.

The app is held up for step 3 alone. That took 0.6 ms for an app with a small state and 19 ms for one with 64 MiB ([how it was measured](experiments/moving-to-better-code/README.md)). While the state is copied the app's memory is there twice. Adding the module takes up to 6 ms for each MiB of app, before the quick compiler starts.

Some apps stay on Winch's code until their next start, because they have state that is somewhere else:

- an app that changes its tables of functions or drops its data segments while it runs;
- one with two memories, with a memory that starts out empty, with more than 64 global variables that change, or that uses one module twice or inside another component;
- one that holds something open other than standard output and standard error, or that has closed one of those and not the other.

Nothing that `examples/build.sh` builds is among them. The Performance pane says when an app was moved, or why it was not. An app that is being profiled is moved when the profile ends. An app that is being debugged never runs on Winch's code.

## How compiled code is kept

The app process is sandboxed and cannot write a file, so it cannot keep anything itself.

1. When Cranelift finishes, the app process hands the machine code to the shell.
2. The shell files it under the app's origin in `app-storage/compiled`, named by a SHA-256 hash of the app's bytes.
3. Before the same bytes are next started, the shell hands the code back, and the process reads it in.

What follows from that:

- **Any change to the app is a new app.** One byte different is a different hash, and a fresh compile. Nothing has to be told that an app was updated.
- **A short visit still leaves code behind.** A process whose apps have all closed is given up to ten seconds to finish compiling.
- **One origin's code is never given to another.** Machine code cannot be checked the way WebAssembly can, so what keeps this safe is that compiled code only ever goes back to a process of the origin whose process made it. [Security](security.md) has the gap that remains.
- **A new browser build compiles afresh.** Code made by another build of the compiler is refused.
- Up to 64 apps' code is kept for an origin: at most 1 GiB for one app and 4 GiB for the origin.

## How this compares with a JIT

A just-in-time compiler is one that compiles a program on the machine that runs it, as it is needed, and not ahead of time on the author's machine. By that meaning, everything above is one: nothing is interpreted, and nothing is compiled before it arrives.

What web browsers add for WebAssembly is **tiering while the program runs**. They start on quickly made code, as Cambrian does for a large app, and then replace it with better code function by function while the program is still going.

| | A web browser (V8, say) | Cambrian |
| --- | --- | --- |
| Quick compiler | Liftoff | Winch |
| Optimising compiler | TurboFan | Cranelift |
| Starts on quick code | Yes | Yes, for a large app on its first visit |
| Moves to better code while running | Yes, a function at a time | Yes, the whole app at once, between two calls |
| Keeps compiled code between visits | Yes, in its cache | Yes, by origin |
| Compiles while downloading | Yes | **No.** See below. |

Wasmtime cannot swap the code of an app that is running, which is why the whole app is moved to another copy. What a web browser can do and this cannot is change code in the middle of a long call: here that call finishes on the code it began on.

For WebAssembly, tiering is about starting sooner and not about running faster. A JavaScript JIT gets its speed from watching a program run, guessing the types of things, and compiling again for those guesses. WebAssembly is already typed, and was already optimised by the compiler that made it, so one thorough compile gets close to all the speed there is.

## What an author can do

The browser's part is above. These are the author's, in rough order of how much they help.

| Do this | Because |
| --- | --- |
| **Keep the app small.** Build for size (`opt-level = "s"`, `lto = true`, `strip = true`, as the examples do). | Compiling takes time in proportion to size, and so does downloading. Under 256 KiB an app never runs on slow code at all. |
| **Split a large app into several.** `examples/tracker` is five apps that share a crate. | A visit downloads and compiles only the parts it shows. Each part is kept on its own. |
| **Put a document in front.** Write the page as a document that names the app, or make one from the app with `browser-doc render`. | The page is readable as soon as its first bytes arrive, before the app has even been asked for. See [Documents](documents.md#a-page-its-app-takes-over), and [Hydration](hydration.md) for how the app then takes the page without rebuilding it. |
| **Give apps only the parts that need them.** Islands: `app=` on a box. | The rest of the page needs no code at all. |
| **Start on first use.** `app counter.wasm start=first-use`. | The app is downloaded and compiled, but runs nothing until something is pressed. A visit that only reads runs no code. |
| **Wait to render when the page depends on a request.** `cx.wait_to_render()` in the SDK. | The browser keeps showing the page before until there is something to show, not an empty one. |

## How large an app may be

There is no limit. An app of any size is downloaded, however long that takes, and started.

An app over 64 MiB gets a warning in the developer tools' Console, because it pays for its size:

- All of it is held in memory while it is compiled, in the browser and in the app's process.
- Nothing of it runs until all of it has arrived and been compiled.
- Its compiled code is kept for the next visit only up to 1 GiB.

What stops a very large app is the machine's memory, not a rule.

## What is not done

- **Nothing is compiled while an app downloads.** The compile starts when the last byte has arrived. See [below](#compiling-during-the-download-not-built).
- **Nothing runs before the whole app has arrived.** This is not only Cambrian's limit: a WebAssembly program needs all of itself before it can be started, because any part may call any other. A web browser can compile during the download, but it too waits for the end before running anything.
- **Starting from a snapshot** of an app that has already run its start-up was tried and is not built in. [Documents](documents.md#starting-from-a-snapshot-tried-not-built-in) says what was found.

So the way to make something very large start fast is not to send it as one piece. Send a document first so there is a page at once, and split the program into apps that arrive as they are needed.

## Compiling during the download (not built)

A web browser compiles a WebAssembly program while it is still arriving, so that much of the compiling is done by the time the download is. Cambrian does not. This is what was found when it was looked into, on 2026-12-31 with Wasmtime 52.

**The format allows it.** In a WebAssembly file the types, imports and function signatures come first and the function bodies last. Each body can be checked and compiled alone once what comes before it is known, so a compiler can work on the bodies as they arrive.

**Wasmtime does not offer it.** Its compile step takes the whole app as one block of bytes (`build_component_artifacts` in its `compile.rs`), reads all of it, and only then hands the function bodies to the compilers. Its own documentation for `Module::new` and `Component::new` says streaming compilation is not supported. Underneath, the compilers do take one function at a time.

**What building it would take.** A changed copy of Wasmtime's compile step, which would read the app as it arrives and hand each function body over as soon as it is whole. That step is not part of Wasmtime's public interface, so the copy would have to be redone at each Wasmtime upgrade. An app is also a component, which wraps one or more modules, and the wrapper's own parts would need the same treatment.

**What it would gain.** On a first visit to an app, compiling would overlap the download and not follow it. It changes nothing on later visits, which skip compiling, and nothing for a small app, which compiles in a fraction of a second. The app would still not run before all of it had arrived. So it helps one case: a large app, seen for the first time, on a slow network.

It was left for now. Splitting a large program into apps that arrive as they are needed gets the same first visit most of the way there with nothing new to maintain.

## Seeing it for a real app

The developer tools' Performance pane (`ctrl-shift-i`, or `cmd-alt-i` on macOS) says, under *Starting*, how long the app took to download, how large it is, how its code was made ready (compiled by the thorough compiler, by the quick one, or kept from an earlier visit and only read in) and how long that took, when an app started on the quick compiler's code was moved to better code, how long its own start-up ran, and when its first commit came.

*Compile afresh* in the Faults pane ignores kept code, so that every start behaves like a first visit.
