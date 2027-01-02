# Reference: everything a page can say

One page to look things up in: every kind of node, every style and its values, the roles, the events, and the limits. The names are the ones used in a document's markup. An app sets the same things through `wit/ui.wit`, which is the contract itself and the last word on all of it; the Rust SDK's methods are in `crates/guest-sdk-rust/src/element.rs` and the Go markup helpers in `examples/live-go/markup/attr.go`.

How these fit together is in [Documents](documents.md) and [The app platform](app-platform.md). To write your first page, start with [Your first three pages](getting-started.md).

## Kinds of node

| In markup | In `ui.wit` | What it is |
| --- | --- | --- |
| `box` | `box` | A container. Its children are laid out with flexbox. |
| `row` | `box` | A box whose children go side by side. |
| `column` | `box` | A box whose children go one under another. |
| `scroll` | `scroll` | A box whose content scrolls when it does not fit. |
| `"some words"` or `text "some words"` | `text` | A run of text. |
| `input` or `input "what it holds"` | `text-input` | A one-line text field. The browser does the editing. |
| (apps only) | `surface` | An area an app draws in with shapes and text. A document cannot have one. |

## What can be said about a node

After the kind come `name=value` pairs. A value with spaces is quoted: `label="Open the page"`.

| Name | Value | What it does |
| --- | --- | --- |
| `role` | One of the roles below | Says what the node is, for assistive technology. |
| `label` | Text | Says what the node is called, when its own text does not. |
| `link` | An address | Makes the node a link. The browser follows it; no code is called. `http` and `https` only. |
| `name` | A word | Lets a live page's server change the node later, and names an `input` in what is posted. |
| `listens` | Events, with commas | Which events the node is for (below). Needs an app or an `events` line to hear them. |
| `app` | An address of a `.wasm` | Hands the box to an app: an island. Only on a node that has children. |
| any style | See below | |

A style can be given for a state by putting the state in front:

| Prefix | Holds while |
| --- | --- |
| `hover:` | The pointer is over the node. |
| `active:` | The node is being pressed. |
| `focus:` | The keyboard is in the node. |

## Values

| Kind of value | Written as |
| --- | --- |
| Number | `12`, `0.5`. Sizes are in pixels before zoom. |
| Length | A number of pixels, a percentage such as `50%`, or `auto`. |
| Colour | `#rgb`, `#rrggbb` or `#rrggbbaa`. `#00000000` is clear. |
| Edges | One number for all four, `vertical,horizontal`, or `top,right,bottom,left`. |
| Milliseconds | A whole number. |

## Styles

### Laying out children

| Style | Values | What it does |
| --- | --- | --- |
| `direction` | `row`, `column` | Which way the children go. `row` and `column` nodes set it for you. |
| `wrap` | `true`, `false` | Whether children that do not fit go on to another line. |
| `justify` | `start`, `center`, `end`, `space-between`, `space-around` | Where the children sit along the direction. |
| `align-items` | `start`, `center`, `end`, `stretch` | Where the children sit across the direction. |
| `gap` | Number | The space between one child and the next. |

### The node's own size and place

| Style | Values | What it does |
| --- | --- | --- |
| `width`, `height` | Length | The node's size. |
| `min-width`, `min-height` | Length | The least it may be. |
| `max-width`, `max-height` | Length | The most it may be. |
| `grow` | Number | Its share of room left over in its parent. |
| `shrink` | Number | How readily it gives up room when there is too little. `0` keeps its size. |
| `padding` | Edges | Room inside its edges. |
| `margin` | Edges | Room outside its edges. A negative side draws what is around the node closer, so that nodes can overlap. |
| `offset-x`, `offset-y` | Number | Draws it that far right of, and below, where it is laid out. Nothing else moves. |

### How it looks

| Style | Values | What it does |
| --- | --- | --- |
| `background` | Colour | What fills it. |
| `border-width` | Number | The thickness of its edge. |
| `border-color` | Colour | The colour of its edge. |
| `corner-radius` | Number | How round its corners are. |
| `opacity` | `0` to `1` | How solid it and everything in it is drawn. |
| `clip` | `true`, `false` | Cuts what is inside off at its edges. |
| `rotate` | Degrees | Turns it clockwise about its middle. Shapes only: a box with nothing in it, or what a surface draws other than text. |
| `cursor` | `default`, `pointer`, `text` | The pointer shown over it. |

### Text

These apply to the text inside a node, however deep.

| Style | Values | What it does |
| --- | --- | --- |
| `text-color` | Colour | |
| `text-size` | Number | |
| `text-weight` | `100` to `900` | `400` is regular, `700` bold. |
| `text-align` | `start`, `center`, `end` | |

### Change over time

| Style | Values | What it does |
| --- | --- | --- |
| `transition` | Milliseconds, at most 10,000 | Eases the node to a new look when its style changes or the pointer comes or goes. |
| `appear` | Milliseconds | Fades the node in when it first shows. |
| `animation` | `"DURATION [forever \| xN] [alternate]; AT% name=value …; …"` | Passes through a run of frames by itself. Duration 50 to 60,000 ms, at most 32 frames. |

What a transition eases and a frame can set: `background`, `border-color`, `text-color`, `opacity`, `corner-radius`, `border-width`, `offset-x`, `offset-y`, `rotate`, and `width` and `height` in pixels. [Easing a change](documents.md#easing-a-change) has the rules and pictures.

## Roles

`none`, `button`, `heading`, `label`, `link`, `list`, `list-item`, `group`, `image`.

A node that can be pressed should say it is a `button`, and anything whose meaning is not in its text should have a `label`. The developer tools' Accessibility pane lists what is missing.

## Events

| Event | Told when | Carries |
| --- | --- | --- |
| `click` | The node is pressed, by pointer or keyboard | Nothing |
| `text-changed` | The text in an `input` changes | The text it holds now |
| `resized` | The size of a box or a surface is first known, and when it changes | The size |
| `pointer` | The pointer goes down, moves or comes up over a box or a surface, or over what is in it. From a press to its release, only the node that was pressed hears it | Where, from the node's top left corner |
| `wheel` | The wheel or touchpad scrolls over a box or a surface. What scrolls there scrolls as well, and what is around it does not | How far, in pixels, down and right being positive |
| `keys` | A key is pressed while the keyboard is in the node, or nowhere in the page. One node hears it: the innermost that listens around where the keyboard is, or the page's first that listens. A text field keeps the keys it edits with | The key's name, what it types, and which of shift, control, alt and command are held |

An app hears only the events it asked for. A live page's server hears `click` and `text-changed` only.

Any node that listens for `click`, is a link, or is an `input` is a stop for the tab key, in the order the page has them. See [Around the page](around-the-page.md#the-keyboard-in-a-page).

## Lines before the nodes

| Line | What it does |
| --- | --- |
| `document 1` | Always first. |
| `app counter.wasm` | Names an app that takes the page over once it has arrived. `start=first-use` waits until the page is first used. |
| `events /address` | Makes the page live: the browser posts events to this address at the page's own origin. |

A `//` begins a comment that runs to the end of its line.

## Changes to a live page

Sent by the server down the open document, to nodes it gave a `name`.

| Change | What it does |
| --- | --- |
| `set NAME …` | Changes the node itself: a string for its text, styles, `role`, `label`, `link`. Styles are added to those it has; none can be taken away, only set to something else. |
| `append NAME { … }` | Adds nodes at the end of those inside it. |
| `replace NAME { … }` | Puts nodes in place of all those inside it. |
| `remove NAME` | Takes the node away, with everything inside it. |

What the browser posts for a press:

```json
{"node": "add", "event": "click", "fields": {"note": "what a named input holds"}}
```

## Media types

The browser decides what a page is by the media type its server sends, not by the file's name.

| Type | What it is | Usual ending |
| --- | --- | --- |
| `text/vnd.browser.document` | A document written as markup | `.page` |
| `application/vnd.browser.document-stream` | A document compiled to a stream of changes | `.pagec` |
| `application/wasm` | An app | `.wasm` |
| Anything else | A web page, shown by Chromium | |

## Limits

| Limit | Value |
| --- | --- |
| Nodes in an app's page | 100,000 |
| Nodes in a live page | 50,000 |
| Nesting that is drawn | 48 deep |
| Islands in a document | 16, none inside another |
| An app's size | None. Over 64 MiB, a warning in the Console |
| An app's memory | 256 MiB |
| One call into an app | A few seconds |
| An origin's store | 5 MiB |
| A request's body | 16 MiB (an answer's both as sent and unpacked), 30 seconds, 32 at once per origin |
| A live page's server staying silent | One minute, then the page is asked for again |

[Current limits](limits.md) lists what is not there yet.

## Tools

| Command | What it does |
| --- | --- |
| `browser-doc check page.page` | Reads a document as the browser would. Prints its node count, or what is wrong and where. |
| `browser-doc compile page.page page.pagec` | Makes the binary stream from markup. |
| `browser-doc show page.pagec` | Prints a stream as text. |
| `browser-doc render app.wasm URL page.pagec` | Runs an app's start-up and writes the page it builds as a document, so the page is readable before the app arrives. |
