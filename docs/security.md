# Security

The short version: code from the internet runs only in sandboxed processes, those processes are given almost nothing, and the shell checks everything they send.

## Trust boundaries

![Which processes are trusted, and what passes between them](images/trust.svg)

| Process | Reads from the internet | Can touch |
| --- | --- | --- |
| Shell | Response headers and bodies it fetches for apps (passed on, not interpreted, except the media type and the compression: it unpacks Brotli and gzip, with decoders written in Rust, and refuses more than 16 MiB unpacked for an app's request) | Everything |
| `browser-chromium` | Network responses | Network, the Chromium profile, the GPU. Not sandboxed, as in any Chromium-based browser |
| Chromium renderer | HTML, CSS, JS | Almost nothing: Chromium's sandbox |
| `browser-app` | Wasm components, documents | Only the socket to the shell |

## The app process sandbox

`browser-app` confines itself as it starts, before it reads a byte from any site.

```mermaid
sequenceDiagram
    participant S as Shell
    participant P as browser-app

    S->>P: start, with one socket
    Note over P: close every other inherited file descriptor
    Note over P: enter the operating system's sandbox
    Note over P: from here: no files, no connections, no new programs
    S->>P: Start (bytes from the internet)
    Note over P: only now is untrusted input read
```

After that it can compute and talk to the shell. Everything else it needs, it asks for:

| Need | How |
| --- | --- |
| A network request | Asks the shell, which checks the origin |
| To store a value | Asks the shell, which checks the size limit |
| To keep compiled code | Hands it to the shell, which files it under the origin |

Each operating system confines the process in its own way:

| System | How |
| --- | --- |
| Linux | The process gives up, for good, every system call but those for memory, threads and the connection it has (seccomp), and every right to the file system (Landlock). A kernel without Landlock leaves the second part out; the system calls that open files are refused all the same. |
| macOS | The process enters a sandbox profile that denies everything except what running code takes: reading the system's libraries, random numbers and facts about the processor, and making code of its own. |
| Windows | The browser starts the process in an app container that is granted nothing, so the user's files and the network do not admit it, and in a job that lets it start no other process and ends it with the browser. Each process has an identity of its own. Windows gives that identity a folder to write to, which the browser deletes before the process runs. Of the browser's environment variables the process gets only `LOCALAPPDATA`, `RUST_BACKTRACE` and `SystemRoot`. It can wait for connections, and Windows lets none through to it. |

A process that cannot be confined does not run: it says why on standard error and ends, and the tab says that the app stopped.

## Layers around an app

An attacker's code has to get through each of these in turn.

![The four layers around an app's code](images/layers.svg)

Layers 1 and 2 are what an honest app meets. Layers 3 and 4 are for the case where an app has broken out of WebAssembly, by a bug in the compiler or runtime: it then owns a process that still cannot open a file or a connection, talking to a shell that still does not believe it.

## Origins

The unit of isolation is the origin: scheme, host and port.

- **One app process per origin.** Apps of different origins never share a process. Apps of the same origin do, so they are separated from each other only by WebAssembly.
- **Requests go only to the app's own origin**, and the origin is the one the shell recorded when it loaded the app. The app process is never asked.
- **No cookies.** App requests carry none of the user's cookies and `Set-Cookie` is dropped, so an app cannot act as the signed-in user of its own site, and cannot be used to ride a session.
- **Redirects are handed back**, not followed, so a request cannot be steered to another origin.
- **A document's app and islands must be on the document's origin.**
- **Kept compiled code is filed by origin** and only handed to that origin's process. Machine code cannot be verified, so this is what stops one site from planting code for another.

## Things an app cannot do, by construction

Because the interface is write-only and the browser does the work:

- It cannot read the pixels of its page, or anything else on screen.
- It cannot see where the pointer is outside its own surfaces and boxes, except while a press that began in one of them lasts.
- It cannot intercept a link, change where one goes after the click, or see that one was followed.
- It cannot tell that the developer tools are open.
- It cannot learn the time of day, the user's files, environment, or language settings.
- It cannot measure layout, so it cannot fingerprint fonts by measuring text.

## Known gaps

These are stated in [Current limits](limits.md) and repeated here because they matter for trust:

- `browser-chromium` itself is not sandboxed.
- A process that an app broke out of could leave bad compiled code for its *own* origin's later processes.
- A recording in a prerendered document tells the server the random numbers the app starts with. An app should derive secrets after start-up, not during it.
- Permission prompts for web pages are not remembered between requests.
