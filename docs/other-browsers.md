# In other browsers

A page made for Cambrian can be opened in Chrome, Firefox or Safari too. A server answers a browser that is not Cambrian with a small web page, and that page shows the document or runs the app: Cambrian's own core, built as WebAssembly, with a script that makes HTML of what it says.

The example server does this, so `https://examples.cambrian.floretos.com/index.page` opens in any browser, and so do the apps it links to.

![One core, two browsers](images/other-browsers.svg)

## How it works, step by step

1. The web browser goes to the address. The server sees that it is not Cambrian and sends a small web page, the same for every address ([What is sent to whom](#what-is-sent-to-whom)).
2. That page loads `cambrian.css` and `cambrian.js`. The script fetches `cambrian.wasm`, Cambrian's core, and compiles it as it arrives.
3. The script asks for the address it was opened at. This time the server sends the document or app itself.
4. A document is handed to the core piece by piece as it comes. The core reads it, applies each batch of changes to its tree, and answers with the changes the tree took. The script makes HTML elements of them ([Documents and live pages](#documents-and-live-pages)).
5. An app is taken apart into what a web browser can load and run in a worker. What it commits is posted to the page, checked by the core's tree, and drawn the same way ([Apps](#apps)).
6. A press or typing goes the other way. The script asks the core whether anything listens for it, and then tells the app's worker or posts to a live page's server.

![What another browser fetches to show a Cambrian page, and in what order](images/other-browsers-loading.svg)

The sizes are of a build made with `web/build.sh`, and of each file compressed as the example server sends it. A document with no app costs about 170 kB over the network before its own bytes.

## Nothing is written twice

The page in another browser is not a second implementation of Cambrian. `crates/platform-core` is the crate the browser itself stands on, and `web/` compiles that same crate to WebAssembly (`cambrian.wasm`). What is in it:

| In `platform-core` | Used by Cambrian for | Used in another browser for |
| --- | --- | --- |
| The document reader | Reading `.page` and `.pagec` | The same |
| The tree and its checks | Every change an app or document makes | The same: a change is drawn only if the tree took it |
| `app.rs`: how many changes may be queued, how many requests may wait, how output becomes lines, how long a call may take | Answering an app's calls under Wasmtime | Answering them under the web browser's engine |
| `storage.rs` | An app's store | The same, kept in the web browser's database |
| `island.rs`: what an app given part of a document's page may change, and how its node numbers become the page's | Islands, each app on a thread of its own | Islands, each app in a worker of its own |
| `tools/`: console lines, a page's history, the record of requests and the file it is saved as, the faults and how they are typed, how fast a slower network lets an answer through, what assistive technology is told and what is wrong with it, find in page | The developer tools' panes, and the find bar | The tools' panes (find is the web browser's own) |
| `address.rs`: what origin an address has, where a link leads, where an app may send a request | Before every request made for an app | The same: the script asks the core, and has no rule of its own |

What is written for the web only is what has to be: the script that makes HTML elements (`cambrian.js`), the panel that draws the tools (`cambrian-tools.js`), and the worker an app runs in.

An app is not built twice either. See [Apps](#apps).

## What is sent to whom

The address is the same for everyone. The server looks at who is asking:

| Who asks | What tells the server | What it sends |
| --- | --- | --- |
| Cambrian, for an address typed or a link in a document | Its request is not a browser going to a page (no `Sec-Fetch-Dest: document`) | The document or app itself |
| Cambrian's web engine, following a link in a web page | `Cambrian/0.1` in its `User-Agent` | The document or app itself, which Cambrian then takes over |
| Another browser going to the address | `Sec-Fetch-Dest: document` and no `Cambrian` in its `User-Agent` | A small web page |
| That web page's script | Not a browser going to a page | The document or app itself |

![What the server sends to Cambrian and to another browser, and the headers it tells them apart by](images/other-browsers-who-asks.svg)

The web page is the same for every address. Its script asks for the address it was opened at, gets the real thing, and shows it.

The example server gives the web page only for an address ending in `.page`, `.pagec` or `.wasm`. Everything else (the scripts, a live page's `events` address) is answered as it is for Cambrian.

## The script and the core

![The pieces of a Cambrian page in another browser: the page, a worker for each app, the server and the web browser's storage](images/other-browsers-pieces.svg)

`cambrian.wasm` is given nothing to call: no network, no elements, no clock. It cannot do anything but answer, so every request, every element and every message to a worker is the script's to make, and every decision is the core's. The script tells it the time with each call.

The two speak in a plain way, with no generated bindings:

- **In.** The script asks for room with `cambrian_alloc(length)`, writes the bytes there (a piece of a document, an app's changes as JSON, an address), and passes where and how many. The core takes them as its own and frees them.
- **Out.** Every call leaves an answer. `cambrian_answer()` says where it is and `cambrian_answer_length()` how long. It is JSON, but for what the store hands over, which is bytes as they are.

A page is one instance of the module. A page asked for again (a live page whose server went) gets a fresh one.

| What the calls are for | The calls | Who calls them |
| --- | --- | --- |
| A document arriving | `cambrian_begin`, `cambrian_feed`, `cambrian_end` | `cambrian.js` |
| A live page's events | `cambrian_told`, `cambrian_posted` | `cambrian.js` |
| An app's calls | `cambrian_app_begin`, `cambrian_app_commit`, `cambrian_app_heard`, and one each for what it printed, logged, asked for and returned from; `cambrian_limit` | `cambrian-app.js` |
| Apps in parts of a page | `cambrian_app_for`, `cambrian_island_begin`, `cambrian_island_started`, `cambrian_island_heard` | `cambrian-app.js` |
| The record of requests | `cambrian_net_begin`, `cambrian_net_answered`, `cambrian_net_received`, `cambrian_net_finished`, `cambrian_net_failed`, `cambrian_har` | `cambrian.js` |
| Faults, speed and where a request may go | `cambrian_fault_set`, `cambrian_fault_remove`, `cambrian_speed_set`, `cambrian_net_plan`, `cambrian_net_wait`, `cambrian_resolve` | `cambrian.js`, `cambrian-app.js` |
| What the tools ask | `cambrian_ask`, with a number for the tree, a node, the console, the history, the requests, the faults or accessibility | `cambrian-tools.js`, through `cambrian.js` |
| An app's store | `cambrian_store_begin`, `cambrian_store_get`, `cambrian_store_set`, `cambrian_store_remove`, `cambrian_store_kept`, `cambrian_store_full` | `cambrian-worker.js`, on an instance of its own |

## Documents and live pages

1. `cambrian.wasm` reads the document as it arrives and applies each batch of changes to its tree, which checks them as Cambrian's does.
2. It hands the script the changes the tree took, the ones Cambrian's own renderer is given, as JSON.
3. `cambrian.js` makes HTML of them. A node is an element, a node's style is a CSS rule of its own, styles for hovered, pressed and focused are `:hover`, `:active` and `:focus` rules, an animation is a `@keyframes` rule, and a surface is a canvas its commands are drawn on.

Nothing waits for the document to end. Each piece the server sends is fed to the core as it comes, and whatever batches that piece completes are drawn at once.

A live page stays connected and is changed as its server sends changes. A press or typing on a node the server listens to is posted to the document's `events` address in the same words Cambrian posts, so the server cannot tell the two apart. If the connection goes, the page is asked for again.

## Apps

An app's address runs the app, and a document that hands its page to an app is shown first and then taken over by it, as in Cambrian. The file is the one Cambrian loads. Nobody converts it at build time and no second file is served.

1. **Taken apart on arrival.** An app is a WebAssembly component. A web browser's engine loads the modules a component is made of, but not a component. `cambrian-apps.wasm` is the standard tool for that step (`js-component-bindgen`, which `jco` is built on), itself compiled to WebAssembly so it runs in the page. It is 4 MB (about 0.8 MB compressed) and is fetched only by a page that meets an app it has not taken apart before. It is fetched beside the app and compiled as it arrives, not after the app has come: the page starts on it as soon as it knows an app is on its way from an address it has not had one from.
   ![An app is taken apart once in another browser and kept under its hash](images/other-browsers-kept.svg)

2. **Kept by hash.** What comes of that step is kept in the web browser's cache under the app's SHA-256, so it is done once per app. The counter example took 285 ms the first time and 31 ms after. This is the same idea as Cambrian keeping compiled code ([Starting fast](starting-fast.md)).
3. **Run in a worker.** `cambrian-worker.js` runs the app in a worker of its own, and gives it what Cambrian gives it and nothing more: the page's interface, its store, requests, the console, random numbers, how long it has been running (to the millisecond, as in Cambrian), and somewhere to print. Anything else an app asks for (files, sockets, the time of day, exiting) stops it, with the message Cambrian stops it with.
4. **Answered by the core.** What the app commits, prints and asks for is posted to the page, where `cambrian.wasm` answers by the browser's rules. The tree checks every change, so an app that breaks a rule is stopped with the same words. Requests go only to where the app came from, as in Cambrian.
5. **Stopped if it does not return.** A call into the app that takes longer than Cambrian allows (five seconds) ends the worker, and the page says "The app stopped responding."

![The path of one click on an app's button in another browser, from the element to the app and back as changed elements](images/other-browsers-click.svg)

The app queues its changes in the worker and they cross to the page together, when it commits. A call is the app being started, told of an event or given the answer to a request, and the worker makes one at a time, in the order they came.

A request an app makes takes the same road. The worker posts it to the page. The core counts it against how many may wait and says where it may go. The page makes it with the web browser's `fetch`, tells the core of it for the Network pane, and posts the answer to the worker, which calls the app with it.

The store is the one thing answered in the worker. An app reads its store and expects the answer at once, and a worker cannot wait for the page. So the worker has an instance of `cambrian.wasm` of its own that holds the store. It begins with what was kept last time, and after every change it posts the store to the page, which writes it to the web browser's database (IndexedDB).

A document with apps in parts of it ([islands](documents.md#islands-apps-in-parts-of-a-page)) is shown whole first. Each app is then fetched and run in a worker of its own, and the core holds each to its part and changes its node numbers to the page's. What the document put in a part stays until that app has started, and is replaced in one step. A press there before then is kept, and the app is told of it once it has taken its part, if it listens there.

An app hands over values in the web's shape (`"text-input"`, `{ tag, val }`, `fontSize`), and Cambrian's types are the Rust ones (`TextInput`, `font_size`). `web/src/shaped.rs` reads one as the other by asking each type what its cases and fields are called, so no type is described a second time.

## The developer tools

Press alt-T, or add `?tools` to the address (`?tools=console` opens at a pane). `cambrian-tools.js` is fetched only then.

| Pane | What it shows |
| --- | --- |
| Tree | Every node, with an outline over the one pointed at. Choosing a node shows its style as a document writes it, its role, what it listens for, and which commits changed it. |
| Console | Each commit summed up, what an app printed or logged, each event it was told of, each change a live page's server sent and each event posted to it, and why an app was stopped. |
| Network | The page's own fetch, its app's download, what the app asked for and what a live page posted: status, type, size, time, headers, bodies, and the request as a `curl` command. The page's own request is shown until another is chosen. A live page's is marked *still arriving*, and its body grows as the server sends changes: scroll to its end and it is followed. |
| History | Every commit. Choosing one shows the page as it stood after it, while the page itself goes on underneath. |
| Faults | Rules that make requests fail, be answered with a status, or leave late (`api/ 503`, `* delay 2000`), typed as in Cambrian, and a store that takes nothing more. They apply to what the page's apps ask for and what a live page posts. |
| Accessibility | What assistive technology is told of, in the page's order, with where the tab key stops and what is wrong that can be checked without judgement: no name, no role, text too close in colour to what is behind it, pointer only. |

The Network pane also holds the page to a slower network (*Fast 4G*, *Slow 4G*, *3G*, the speeds Cambrian has) and saves the requests as a HAR file. The speed and the faults are kept for the tab, so a page can be loaded again under them; they are the tab's and end with it.

The panel asks the core and draws the answers. The lines, the summaries and the history are made by the code Cambrian's own tools use.

Cambrian's other panes are about things a web page cannot do or that the web browser's own tools do: stepping through an app and profiling it need Wasmtime (Chrome's own debugger can step through WebAssembly), and the Storage and Security panes are not here yet. Of the faults, *Compile afresh* and *The same every time* are about how Cambrian starts an app and are only there.

## Using it on your own server

```sh
web/build.sh some/folder
```

That writes `cambrian.wasm`, `cambrian.js`, `cambrian.css`, the tools (`cambrian-tools.js`, `cambrian-tools.css`) and what runs apps (`cambrian-app.js`, `cambrian-worker.js`, `cambrian-apps.wasm`). Serve the folder, with `application/wasm` for the `.wasm` files and compressed: the script writes each file with Brotli beside it (`cambrian.wasm.br`), a fifth to a third of the size for WebAssembly, and `examples/live-go/compress.go` shows how a server chooses between the two, and answer other browsers' visits to your documents and apps with a page like the one in `examples/live-go/main.go` (`forOtherBrowsers`): a stylesheet link, an empty element, and

```html
<script type="module">
import { show } from "/_cambrian/cambrian.js";
show(location.href, document.getElementById("page"));
</script>
```

Send `Vary: Sec-Fetch-Dest, User-Agent` with both answers, so that nothing in between hands one browser the other's.

## What is not the same

- **A slower network is imitated after the fact.** Cambrian holds back what it reads from the server. A web page cannot, so the web browser downloads at full speed and the page hands the answer on no faster than the speed chosen. What is seen and timed is the same; what the server sees is not.
- **The size of a compressed answer is the one its server gives.** The web browser unpacks an answer before the page sees it, so the tools take its compressed size from `Content-Length`. If the server sends no length, the tools show the unpacked size, a HAR file has `-1` for `bodySize`, and a slower network holds the answer back by its unpacked size.
- **The sandbox is the web browser's.** In Cambrian an app runs in a process of its own that the system holds in, and Wasmtime counts its work and caps its memory. Here it runs in a worker: it is given only what it is handed and cannot reach the page, but there is no process of its own and no cap on memory beyond the web browser's. A call that runs too long is stopped by ending the worker, not by counting.
- **An app that takes a document over starts afresh.** Cambrian replays what the app was given when the document was made, so it builds the very page that was shown. Here the app simply starts, so what it builds may differ where it depends on the time or on chance.
- **Layout is the web browser's.** Cambrian lays a page out with its own engine and a web browser with its flexbox. The two agree on the examples, but text is measured by each browser's own fonts, so lines can break in other places.
- **The rest is the web browser's.** Find, zoom, selection and the tab key are whatever that browser does with HTML, except that a drag from a node that hears the pointer selects no text.
- Text in a surface is drawn in the system's font at the size given, and may not be as wide as in Cambrian.
- The page area is the whole window; there is no bar, so a document's colour does not tint anything.
- Keeping what an app was taken apart into needs a page served securely (`https`, or `localhost`). Elsewhere it is done on every visit.

Checked in Chrome. Firefox and Safari have not been tried.
