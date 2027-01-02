# Developer tools

What each pane of the browser's own tools does, the command-line options that go with them, and the ways to reach an app from outside the window.

A page opened in another browser has a smaller set of the same tools (Tree, Console, Network, History), fed by the same code: see [In other browsers](other-browsers.md#the-developer-tools).

## The panes

`ctrl-shift-i` (`cmd-alt-i` on macOS), or `--devtools` on the command line, opens a panel under the page (`--devtools=network` opens it on the requests, `--devtools=console` on what the app says, `--devtools=debugger` on the debugger, `--devtools=history` on the commits, `--devtools=performance` on what the app costs, `--devtools=storage` on the origin's store, `--devtools=faults` on what is made to go wrong, `--devtools=accessibility` on the page as it is said, `--devtools=security` on what holds the page in). Tree, Console, Debugger, History, Performance, Storage, Faults, Accessibility and Security are for the app or document the tab shows; Network works for web pages too:

- **Tree**: every node, with its kind, text, role and link, and for a node a document gave to an app, which app makes what is inside it. Selecting one outlines it in the page, with its margin shaded outside the outline and its padding inside, scrolls the list to it, and lists what the browser knows about it: its margin, border and padding, its size as laid out and the room left inside, its style (and those for hovered, pressed and focused) written as a document writes it, its label, what events it listens for, and how many commands a surface's drawing has. *Pick a node* makes the next click in the page select the node under the pointer instead of reaching the app. Under a selected node's details are the commits that changed it, newest first, each with what the app had just been told (`commit 12, after a click on node 7`: `text`), which is the answer to "why did this change"; choosing one shows the page as it was then. A node that listens for clicks has *Click it*, and one that listens for typing a field whose text is sent on enter: the app hears them as if the page had been used.

  The row above the list finds nodes: what is typed is looked for in each node's text, label, link, kind and role, whatever the case (`#12` finds node 12). Those found are marked in the list, enter selects the next and shift-enter the one before.

  A selected node can be changed where it is. Typing a style property and its value under *change it here* (`background #ffcc00`, `padding 8,16`), or `text New words` for a text node, and enter, changes the browser's copy of the page; clicking a line of the node's style puts it in the field to be changed. The app is told nothing, and goes on from what it last set itself: when a later commit sets that node's text or style again, what the app set is what shows, and both the pane and the Console say that the change is gone. Until then the node is marked ✎ in the list, and *Put back* gives it what the app gave it. While a node is changed, only its outline is drawn over it, so that how it looks can be seen.

  A node with a style for being hovered, pressed or focused has *Show it hovered* (and so on) beside that style, which draws it so without the pointer or the keyboard being there, until the button is clicked again or another node is selected.

  *Page area* gives the page the room of a phone (390 × 844), a tablet (820 × 1180) or a laptop (1280 × 800) in place of what the window has; a page larger than the room scrolls in it. The app sees what it would in a window of that size (a surface is told its new size), and nothing that says why.

  A surface's drawing is listed command by command (`rectangle at 10, 20, 100 × 40, filled #2f6fb5`). *One fewer* and *One more* draw the surface only as far as a command, clicking a command draws as far as it, and *All* draws everything again: what a drawing is built up from, and which command covers which.

  On the command line `--inspect=TEXT` selects the first node TEXT finds once the page has one, `--show-as=hovered` (or `pressed`, `focused`) shows it so, `--change="background #ffcc00"` changes it, `--draw-to=N` draws only the first N commands of it, and `--page-size=phone` (or `tablet`, `laptop`, `640x480`) sets the page area. All of them need `--devtools`.
- **Console**: what the app said, among what it and the browser did to each other, oldest first, each line with the time into the page's life. What the app said is every line it printed to standard output or standard error (`println!` in Rust, `fmt.Println` in Go, and a panic's message), and every message it logged through the `console` interface at one of four levels (`browser_ui::console::warn("…")` with the Rust SDK). What happened is each commit, summed up by kind of change, each event the browser sent, and the browser's own remarks. When an app crashes, the stack it was on is listed innermost first, with each function's name and, if the app was built with debug information, its file and line; frames in the app's own code stand out from those in its language's library. Runs of the same line fold into one with a count. *All*, *App* and *Problems* choose which lines are listed, the filter takes words a line must contain, and *Copy* and *Save…* take what is listed as text. The newest 2000 lines are kept. An app that says more than 400 lines in a second has the rest of that second dropped and counted, and a line longer than 4096 bytes is cut. `examples/console-rs` is an app that prints, logs and crashes when asked to (`console-rs.wasm?panic` crashes as it starts).

  For a document the Console also says what is wrong with it and where. A fault in markup is quoted with a mark under the word it is about:

  ```text
  4 |     "There" role=banner text-size=20
    |             ^
  ✕ stopped: This document cannot be shown: line 4: `banner` is not a role.
  ```

  `browser-doc check page.page` says the same on the command line, and its exit status says whether the document can be shown, for use in a build. For a live page (*Stream* lists only these, and `--devtools=stream` opens on them) each change the server sent is a line in the document's own words (`⇣ set count "41"`, `⇣ append log: 2 nodes`), next to the commit it made; each event posted is a line (`⇡ {"node":"add","event":"click",…}`) followed by the server's answer; and when the connection is lost the Console says so, and when and for which time the page is being asked for again. When a page's app takes it over and builds something different, the nodes that differ are listed, which is what the prerendered page got wrong.

- **Network**: every request made for the tab. The browser makes the requests of apps and documents itself, so those are shown in full: the probe that finds out what an address serves, the download of the app or document (its size counting up as a document streams in), and each request an app makes, including the ones the browser refused and why. A web page's requests happen inside Chromium, which reports that they were made (method, address, headers, purpose) but not what came back. Columns sort when clicked; the buttons list requests by who made them or only those that failed; the filter takes words the address must contain, `method:`, `status:` (`status:4` is any 4xx), `type:` and `from:`, and a leading `-` to leave matches out. *Size* is what crossed the network, which is less than the body if the server sent it compressed; the timing of a request shows both. Selecting a request shows its headers, the body sent and received (JSON laid out, bytes as hex, the first 64 KiB kept), and its timing, with buttons to copy its address or a `curl` command that makes it again. The log starts afresh with each page unless *Preserve log* is on, and keeps the newest 1000 requests.

  The button that reads *Full speed* names the network the tab is held to and opens the list to choose from: *Full speed*, *Fast 4G* (about 1 MB a second, each request sent 40 ms late), *Slow 4G* (200 kB a second, 150 ms) and *3G* (50 kB a second, 400 ms). These are round numbers for a good, a middling and a poor mobile connection, not measurements of any. It holds back what the browser fetches for a page itself: the document or app, the apps a document names, and what an app asks for. A compressed answer is held back by its compressed size. An answer already arriving keeps the speed it began at. What a web page fetches inside Chromium is not slowed. `--throttle=slow-4g` (or `fast-4g`, `3g`) on the command line starts every tab that way.

- **Debugger**: an app held where it is, to be looked into and stepped through. An app can be held only if it was started to be debugged, which the pane's button does for the tab (and `--debug` on the command line for every app): it is fetched again and compiled so that each WebAssembly value can be found and its code can be stopped anywhere, which makes it slower, and that code is never kept for later visits. Such an app is held:

  - at a **breakpoint**. *Hold it at* takes a function, by its name or the end of it (`share` finds `console_rs::share`), or a line of a file by the end of its path (`lib.rs:46`, or `console-rs/src/lib.rs:46` where two files are called `lib.rs`), and lists each with what it turned out to be: the whole name, the next line that has code if that one has none, or that nothing was found. A function is held as it is entered, with its arguments in its first variables. Breakpoints stay for the origin until taken off (×) or the browser is closed, and are in place before the app starts, so its start can be held; `--break=share` on the command line sets one for every app. Lines need the app to be built with debug information (`debug = "line-tables-only"` is enough for Rust);
  - when **paused**: *Pause* holds a running app at the next thing it does, in the middle of whatever it is busy with, or at the start of what it is next called for if it is idle;
  - when it **goes wrong**: it crashes, is refused something by the browser, or stops responding. It is held there instead of being stopped.

  Held, the pane shows:

  - the calls it is in, innermost first, by name and by file and line as in a crash's stack. After a fault it opens on the innermost one in the app's own code;
  - for the chosen call, its variables and the values it was working with. These are WebAssembly's, not the language's: numbered, not named, and numbers only (`local 2  i32 1048384 (0xfff40)`), and an optimised function keeps in them whatever it likes;
  - the module's globals, the first of which is, for Rust, C and Go, the top of the app's own stack in memory;
  - its memory, 256 bytes at a time as hex and text, starting at the top of that stack, with a field for an address (`0x1f40` or `8000`) and buttons to go back and on.

  From a breakpoint or a pause, *Go on* lets it run, *Step over* takes it to the next line of the function it is in (running whatever that line calls), *Step into* to the next line wherever that is, including inside a function the line calls, and *Step out* until the function it is in has returned. Lines are the app's own, so in optimised code a step can land a few lines on, or in a function that was folded into this one; an app with no debug information is stepped an instruction at a time. From a fault there is only *Let it go*, which lets it stop as it would have. Closing or leaving the page lets go of it too. The other apps of the origin run on meanwhile, and the time an app spends held is not counted against the time it is allowed for a call. `console-rs.wasm?panic` with `--debug --break=share --devtools=debugger` shows one held at a breakpoint as it starts.

- **History**: every commit the app or document has made, newest first, with the time, what the app had just been told (the start, a click on a node, the answer to a request; for a live page, what its server sent) and the changes summed up. Choosing one, or stepping with *Earlier* and *Later*, draws the page as it was after it in place of the page as it is now, under a label that says so. The app is not taken back and hears nothing of what is done to the old page; it runs on, and *Now* returns to a page with everything it has done since. The pages of an app that has stopped can still be gone back through, up to the one it stopped on. The newest 2000 commits are kept, fewer if they are large.

  An app is also written down from the other side: everything it has been told since it started, in order, with the random numbers, clock readings and stored values it was given on the way. That is its *session*, and it is all an app knows of the world, so an app told the same again comes to the same place:

  - *Start it again* fetches the app afresh, starts it, and tells it its session, so that it is where it was. If its code has changed in between, this is the new code in the old state. Requests are answered from the session and not made again; those still unanswered are made once it has caught up. `--watch=FILE` on the command line does this for every app showing whenever the file changes, so with the app's own `.wasm` named, a rebuild shows up in the open page without the page being used again from the start.
  - *Save session…* writes the session to a file, and `browser-app replay app.wasm app.session` starts the app and tells it that session with no browser, no window and no network, printing each thing it is told, what it says and commits, and the page it ends with. Its exit status says whether the app got to the end, so a saved session is also a test. The app is confined there as it is in the browser.

  A session file holds everything the app was told, the answers to its requests and what it found stored among it, so it is worth a look before it is sent to anyone. An app that crashes leaves its session as it goes, so what led up to the crash can be saved afterwards. A session holds up to 4 MiB of what the app was told; an app told more has none, and the pane says so. Documents and the apps inside them have a history but no session.

- **Performance**: what an app costs. It needs nothing switched on, and is kept from the moment the app starts:

  - *Starting*: how long the app took to download, how large it is and how its code was made ready (compiled by the thorough compiler, by the quick one, to be debugged, or kept from an earlier visit and only read in) and how long that took, when an app that started on the quick compiler's code was moved to the thorough one's and how long that held it up (or why it stays where it is), how long its own start-up code ran, how long it took over being told to start, and when its first commit came;
  - *Memory*: how much the app has of the 256 MiB it may have. A WebAssembly app's memory only grows, so this is also the most it has had;
  - *Commits*: how many, how many a second lately, how many changes in all and in the largest, and how many commits changed nothing, which is an app redrawing when it had no need to;
  - *Calls*: each time the app was told something (the start, a click, the answer to a request), newest first, with how long it took and what part that is of the 5 seconds and of the work one call may take before the app is stopped. A call that uses half of either is yellow here and is warned of in the Console, since the next one may be the one that is stopped.

  *Profile* samples the app about every millisecond while its code runs, until *Stop*; it can go on while the page is used. What comes of it is a chart of the app's functions, each under the one that called it and as wide as the time found in it, so that the widest bar with nothing under it is where the time goes. Clicking a function gives its figures (the time in it and what it called, the time in itself, and who called it), *Zoom to it* makes it the whole width, and under the chart are the functions most time was found in themselves, whoever called them. *Save profile…* writes the samples as a file that the [Firefox Profiler](https://profiler.firefox.com) opens. `--profile` on the command line profiles every app from its start until it is stopped in the tools, and `--profile=2` for that many seconds, which is how to see what starting costs. `console-rs.wasm?busy` with `--profile=2 --devtools=performance` shows one, and its *Work hard* button is something to profile by hand.

  A sample is taken where the app's code looks at the clock, which is as it enters a function and each time round a loop, so a long stretch with neither is counted to the function it is in when it next does; and only while its own code runs, so time the app spends waiting for an answer is not in it. Function names need the app to keep its name section, which a release build does unless it is stripped. An app being debugged is not profiled, and its code is slower anyway. Other apps of the origin are looked in on more often while one is profiled, which costs them a little; none of them can tell.

- **Storage**: what the page's origin has in its store, which every app of the origin shares: each key with what its value looks like (text, JSON or bytes), its size and the start of it, and how much of the 5 MiB an origin may keep is used. Typing `key = value` and enter sets a value; clicking a key puts it in the field to be changed; × removes it, and *Remove all* the lot. A change is made to what the browser keeps and to the copy the origin's process reads, so the next thing an app reads is what was set, but an app is not told that the store changed under it, any more than it is when another app of the origin writes. Values are set as text. The pane also says how much compiled code is kept for the origin from earlier visits, and *Remove it* has its apps compiled again next time. The store is read when the pane is opened and again after each commit; *Read again* reads it now.

- **Faults**: things made to go wrong on purpose, for the page's origin in every tab, until they are taken off or the browser closes. A yellow line in the pane says when any are on.

  - *Requests*: a rule is part of an address (or `*` for every request) and what is done to the requests it matches: `fail` (the app is told the request failed, and nothing is sent), a status such as `503` (the app is answered with that status and nothing else, and nothing is sent), or `delay 2000` (it is sent that many milliseconds late, up to a minute). The first rule that matches applies. They cover the requests an origin's apps make and the events its live pages post, and each shows in Network: a failed one as refused, an answered one with an `x-answered-by: the developer tools` header.
  - *Full*: whatever an app writes to the store is refused as it is when the origin has kept all it may. What is set in the Storage pane is still kept.
  - *Compile afresh*: compiled code kept from earlier visits is not used, so that each start is a first visit.
  - *The same every time*: apps are started with random numbers that come from a fixed start, and a clock that reads a millisecond later each time it is looked at, however long that took. Two runs told the same things then do the same things, which is what makes a difference between them findable. Both this and *Compile afresh* apply from the next time an app is started.
  - For a live page, *Drop the connection* has the browser give up on it as if the network had gone (the page then asks for its server again, as it does for a real loss), and *Stall it for 10 s* leaves what the server sends unread for that long.

  `--fault` on the command line sets any of these for every origin from the start: `--fault="api/ 503"`, `--fault="* delay 500"`, `--fault=storage-full`, `--fault=skip-code`, `--fault=repeatable`.
- **Accessibility**: the page as assistive technology is given it. Each thing the browser says is listed in the page's order with what it is (its role, or `text`, `text input`, `link`, `surface`) and what it is called (its label, or the text inside it), set in from what it is inside, and with where the tab key reaches it. Clicking a row selects the node, in the page and in the Tree pane. Under a row is what is wrong with it, of what can be checked without judgement:
  - something that can be pressed, a field or an image with nothing to call it: no label, and for what can be pressed no text inside either;
  - something that listens for clicks and has no role, so that it is not said to be a button;
  - text too close in colour to what is behind it: less than 4.5 to 1, or 3 to 1 for text of 24 pixels or more (or bold of 18.66 or more). The colours are worked out from the styles of the node and what it is inside, with each background's and the text's transparency; what a surface draws behind or as text is not looked at;
  - a surface or a box that hears the pointer and nothing a keyboard does.

  *Only what is wrong* leaves the rest out. *Show the tab order on the page* numbers every node the tab key stops at, in the order it reaches them, over the page (`--tab-order` on the command line).
- **Security**: what holds the page in, in five parts. *Origin* is the one the browser recorded for the page. *Where it runs* names the process and how many of the origin's pages share it, and says whether the operating system is confining it: the browser asks the system about that process each time the pane is drawn, and says so in red if the system does not say that it is. (A process that the system cannot confine refuses to run an app, so that should not be seen.) *What it is allowed* is the rules an app, or a document, is under. *What it was refused* lists each request the browser would not make, newest first, with the rule that refused it (another origin, a header only a browser may set, more requests at once than an origin may have, a fault set in Faults), and why the app was stopped if it was. *How near it is to what it may have* sets what the browser has counted against each limit, nearest first, with a bar that turns amber at half and red at nine tenths: memory, the time and the work of the costliest of the last calls, the page's nodes, the origin's store, and requests waiting at once.

## Outside the window

Four things reach outside the window:

- **An app with no window.** `browser-app run app.wasm --events script.txt` starts an app, tells it what a script says, and prints the page as text after each commit, with no browser, no window and no network. It is for a build or a test: the exit status says whether the run got to its end, and the app's clock and random numbers are the same every run, so what is printed can be compared with what was printed before. A script is lines of words:

  ```text
  # Set up, wherever written:
  answer /api/issues.json 200 issues.json    # what a request whose address has this in it is answered with
  store theme dark                           # what the app's store starts with

  # In order, each once the app has finished with the last:
  click "Add one"                 # a node by what it says or is labelled, or by number: click #9
  type "Your name" "Ada"
  resize #3 640 480
  press #3 10 20                  # the pointer goes down; then `move` and `release`
  wheel #3 0 120                  # scrolls by so many pixels, right and down
  key #3 enter                    # a key, by the name `wit/ui.wit` has for it; `control+z` holds another
  expect "Count: 1"               # the run fails unless the page says this
  expect-not "Loading"
  ```

  A node picked by its words is the first that says them, or is around something that says them, and listens for what is sent; an event for a node that does not listen for it ends the run, since the browser would never send it. A request the script has no answer for fails, as with no network. `--last` prints only the page the run ends with, and `--url=ADDRESS` says where the app is to believe it came from. The app is confined as it is in the browser.
- **Requests as a HAR file.** *Save as HAR…* in the Network pane writes every request listed to a file in the HTTP Archive format, which Chromium's and Firefox's tools and most proxies open. `bodySize` is what crossed the network, and `content.size` the body unpacked. A body is in it only as far as the browser kept it (its start), and says so; a request that failed or that the browser refused has status 0 and says why.
- **Chromium's own tools, for a web page.** A web page is Chromium's to take apart. *Inspect with Chromium's tools* in the page's menu opens them on what was pressed, in a window of their own, and so does *Open Chromium's tools* in the browser's tools when the tab shows a web page (`--web-tools` on the command line opens them on the first web page loaded).
- **A debugging port.** `--debug-port=9229` (or `--debug-port=0` for any port that is free) lets another program give the Debugger pane's commands. It is shut unless asked for, listens on this computer only (127.0.0.1), and prints its address and a token on standard error as the browser starts; the first line a program sends has to be `token` and that token, or it is told no and the connection is closed. After that each line is a command for the app in the tab in front, answered with one line of JSON: `status`, `stack`, `pause`, `continue`, `step over` (or `into`, `out`), `break PLACE`, `unbreak PLACE`, `breakpoints`, `memory ADDRESS` then `memory` to read what was fetched, `console LINES`, `tree`, `help`. When the app is held or let go the browser sends a line unasked (`{"event":"paused",…}` with the stack, `{"event":"resumed"}`). As in the pane, the app has to have been started to be debugged (`--debug`).

  ```sh
  browser http://localhost:8765/console-rs.wasm --debug --break=render --debug-port=9229
  nc 127.0.0.1 9229      # then type: token <the token printed>, stack, step, continue
  ```

## Variables by name, in LLDB

The Debugger pane shows a held app's variables as WebAssembly has them: numbered, and as numbers. To see them as the language has them (`number = 3`, a struct's fields, a string), hand the held app to LLDB, which reads the debug information the app was built with. LLDB does all of that itself; the browser only tells it where the app is and gives it the app's code and memory.

```sh
browser http://localhost:8765/console-rs.wasm --debug --break=console_rs::is_prime --debug-port=9229
# Over the debugging port (after `token …`): bring the app to the breakpoint, then ask for LLDB's port.
#   click "Work hard"      → {"clicked":16,"ok":true}
#   lldb                   → {"ok":true,"port":51650,"lldb":"process connect --plugin wasm connect://127.0.0.1:51650",…}
lldb
(lldb) process connect --plugin wasm connect://127.0.0.1:51650
(lldb) bt
(lldb) frame variable
(unsigned int) number = 3
(unsigned int) divisor = 2
(lldb) breakpoint set --file lib.rs --line 78
(lldb) continue
(lldb) next
(lldb) finish
(lldb) detach
```

- The app has to be held when `lldb` is asked for (a breakpoint, or `pause`), since LLDB attaches to something stopped. The port it gives is on this computer only, takes one connection, and is shut again if nothing connects within two minutes. It is opened only from the debugging port, so only by a program that has the token.
- The app has to carry its debug information: for Rust, `debug = true` in the profile it is built with (`examples/console-rs` is built so), not `line-tables-only`, which gives LLDB lines and no variables. Optimised code keeps fewer of its variables anywhere a debugger can find them; LLDB says `<variable not available>` for those, and a build with `opt-level = 0` or `1` keeps more.
- Source lines, the stack with inlined calls, breakpoints by function and by `file:line`, `continue`, `next`, `step`, `finish`, `thread step-inst`, `frame variable`, `memory read` and `detach` were tried with the LLDB that comes with Xcode (lldb-2103). Two things there do not work: a breakpoint with a condition (`--condition`) makes that LLDB crash when it is reached, because it tries to compile the condition and cannot for WebAssembly, and a watchpoint is refused. That LLDB has no Rust plugin, so Rust values are shown the way C's would be (an enum as its parts, a `&str` as a pointer and a length).
- While LLDB is connected the Debugger pane goes on showing where the app is, and its own buttons still work; LLDB is not told what they did, so use one or the other to move the app. When LLDB detaches or goes away its breakpoints are taken out and the app goes on. An app held where it crashed can be looked at in LLDB and not stepped.
- `click NODE` on the debugging port (`click #16`, `click "Work hard"`) sends a click as the Tree pane does, to bring an app to a breakpoint without the mouse.

## What an app can tell

The tools read what the browser already holds. The app cannot tell it is being looked at, except that one being debugged runs slower: it is asked nothing, its session is written down by the browser as it is told things, whether the tools are open or not, and events sent from the Tree pane arrive as any event does. What Faults does to it is nothing it could not meet anyway (a request that fails, a full store, a quiet server), and it is not told the tools did it.
