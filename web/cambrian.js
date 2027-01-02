// Shows a Cambrian document in a browser that is not Cambrian.
//
// The document is read by Cambrian's own reader, built as WebAssembly
// (cambrian.wasm, from web/src/lib.rs). It answers with the changes that
// build the page, the same ones the browser's own renderer is given, and
// this script makes HTML elements of them: a node is an element, its style
// is CSS, and a surface is a canvas. A live page's presses and typing are
// posted to its server as the browser posts them.
//
// The module also holds the tree itself and the page's history and console,
// as the browser does, which is what the tools (cambrian-tools.js, fetched
// only when they are opened) ask it about.
//
// An app is run too, from the very file Cambrian loads, by this browser's
// own engine in a worker (cambrian-app.js, fetched only when one is met).
//
// What differs from Cambrian is in docs/other-browsers.md. In short: layout
// is the web browser's, so it can differ in detail, and an app is held in
// by the web browser's sandbox and not by Cambrian's.

const here = new URL('.', import.meta.url);
let core; // The compiled module, fetched once.

/// Shows the document at `address` in `container`. The tools open with
/// alt-T, or at once if the address says `?tools`.
export async function show(address, container) {
  core ??= WebAssembly.compileStreaming(fetch(new URL('cambrian.wasm', here)));
  // `?tools` is said to this page, not to the server.
  const url = new URL(address, location.href);
  url.searchParams.delete('tools');
  const page = new Page(await core, url, container);
  const wanted = new URL(location.href).searchParams;
  if (wanted.has('tools')) page.tools(wanted.get('tools'));
  addEventListener('keydown', (event) => {
    if (event.altKey && event.code === 'KeyT') page.tools();
  });
  addEventListener('keydown', (event) => page.keyed(event));
  page.run();
  return page;
}

const KINDS = { Click: 0, TextChanged: 1 };
/// What wit/ui.wit calls the keys that type nothing.
const KEYS = {
  Enter: 'enter', Escape: 'escape', ' ': 'space', Backspace: 'backspace', Delete: 'delete',
  ArrowLeft: 'left', ArrowRight: 'right', ArrowUp: 'up', ArrowDown: 'down',
  Home: 'home', End: 'end', PageUp: 'pageup', PageDown: 'pagedown',
};

/// A tree drawn as HTML elements: the page as it is, or as it was.
class Drawn {
  /// `resized(id, size)` is called with the size of each node that listens
  /// for its size, when it is first laid out and when it changes.
  constructor(resized) {
    this.sizes = resized && new ResizeObserver((entries) => {
      for (const { target, contentRect } of entries) {
        resized(this.idOf(target), { width: contentRect.width, height: contentRect.height });
      }
    });
    this.nodes = new Map();
    this.listens = new Map();
    this.styles = new Map();
    this.root = document.createElement('div');
    this.root.className = 'cambrian-root cambrian-down';
    this.sheet = document.createElement('div');
    this.sheet.hidden = true;
    this.nodes.set(0, this.root);
  }

  apply(change) {
    const [[what, it]] = Object.entries(change);
    const node = this.nodes.get(it.id ?? it.child);
    switch (what) {
      case 'CreateNode':
        return this.create(it.id, it.kind);
      case 'SetText':
        if (!node) return;
        if (node.tagName === 'INPUT') {
          if (node.value !== it.text) node.value = it.text;
        } else node.textContent = it.text;
        return;
      case 'SetStyle':
        this.look(it.id).base = it.style;
        return this.restyle(it.id);
      case 'SetStateStyle':
        this.look(it.id)[it.state] = it.style;
        return this.restyle(it.id);
      case 'SetSemantics':
        return node && semantics(node, it.semantics);
      case 'SetDrawing':
        return node && draw(node, it.commands);
      case 'SetLink':
        if (!node) return;
        if (it.url == null) delete node.dataset.link;
        else node.dataset.link = it.url;
        return;
      case 'AppendChild':
        return node && this.nodes.get(it.parent)?.append(node);
      case 'InsertBefore':
        return node && this.nodes.get(it.parent)?.insertBefore(node, this.nodes.get(it.before) ?? null);
      case 'Remove':
        return this.remove(it.id);
      case 'Listen':
        if (it.kind === 'Resized' && node) this.sizes?.observe(node);
        if (it.kind === 'Pointer') node?.classList.add('cambrian-pointer');
        return this.listening(it.id).add(it.kind);
      case 'Unlisten':
        if (it.kind === 'Resized' && node) this.sizes?.unobserve(node);
        if (it.kind === 'Pointer') node?.classList.remove('cambrian-pointer');
        return this.listening(it.id).delete(it.kind);
    }
  }

  /// The number of the node drawn as `element`.
  idOf(element) {
    return element === this.root ? 0 : Number(element.dataset.n);
  }

  create(id, kind) {
    const tag = { TextInput: 'input', Surface: 'canvas' }[kind] ?? 'div';
    const node = document.createElement(tag);
    node.dataset.n = id;
    node.className = `cambrian-${kind.toLowerCase()}`;
    if (kind === 'Scroll') node.classList.add('cambrian-down');
    if (kind === 'Surface') new ResizeObserver(() => draw(node, node.commands ?? [])).observe(node);
    this.nodes.set(id, node);
  }

  remove(id) {
    const node = this.nodes.get(id);
    if (!node) return;
    // What was inside it goes with it.
    for (const inside of [node, ...node.querySelectorAll('[data-n]')]) {
      const gone = Number(inside.dataset.n);
      this.nodes.delete(gone);
      this.listens.delete(gone);
      this.styles.get(gone)?.rules?.remove();
      this.styles.delete(gone);
    }
    node.remove();
  }

  look(id) {
    if (!this.styles.has(id)) this.styles.set(id, { base: [] });
    return this.styles.get(id);
  }

  listening(id) {
    if (!this.listens.has(id)) this.listens.set(id, new Set());
    return this.listens.get(id);
  }

  /// Writes a node's style as CSS rules of its own.
  restyle(id) {
    const look = this.look(id);
    const node = this.nodes.get(id);
    const at = `.cambrian-root [data-n="${id}"]`;
    const extra = [];
    let text = `${at}{${css(look.base, id, extra)}}`;
    for (const [state, pseudo] of [['Hover', ':hover'], ['Focus', ':focus'], ['Active', ':active']]) {
      if (look[state]?.length) text += `${at}${pseudo}{${css(look[state], id, [])}}`;
    }
    look.rules ??= this.sheet.appendChild(document.createElement('style'));
    look.rules.textContent = text + extra.join('');
    // Children of a scroller that lays out downwards keep their height.
    if (node?.classList.contains('cambrian-scroll')) {
      const across = look.base.some((prop) => prop.Direction === 'Row');
      node.classList.toggle('cambrian-down', !across);
    }
  }
}

class Page {
  constructor(module, url, container) {
    this.module = module;
    this.url = url;
    // The page has the room above; the tools, when open, the room below.
    this.view = document.createElement('div');
    this.view.className = 'cambrian-view';
    container.replaceChildren(this.view);
    this.container = container;
    this.watchers = new Set();
  }

  /// Fetches the document and shows it as it arrives. A live page is asked
  /// for again when its server goes.
  async run() {
    for (;;) {
      const live = await this.once().catch((error) => {
        this.notice(`This page could not be shown: ${error.message ?? error}`);
        return this.live;
      });
      if (!live) return;
      await new Promise((done) => setTimeout(done, 1000));
    }
  }

  async once() {
    const wasm = (await WebAssembly.instantiate(this.module, {})).exports;
    // What the tools were set to make go wrong outlasts the page.
    const held = set();
    const say = (name, words) => wasm[name](...written(wasm, new TextEncoder().encode(words)));
    for (const fault of held.faults) say('cambrian_fault_set', fault);
    say('cambrian_speed_set', held.speed);
    this.began = Date.now();
    const began = performance.now();
    const now = () => performance.now() - began;
    let drawn = null;
    const begin = () => {
      // The page before stays until there is something to put in its place.
      this.wasm = wasm;
      this.now = now;
      this.app?.end();
      this.app = null;
      this.posts = Promise.resolve();
      drawn = this.fresh();
    };

    const response = await this.request(this.url, { headers: { accept: DOCUMENT_TYPES } }, 0, wasm, now);
    if (!response.ok) throw new Error(`the server answered ${response.status}`);
    const type = (response.headers.get('content-type') ?? '').split(';')[0].trim();
    if (type === 'application/wasm') {
      begin();
      await this.start(response, this.url);
      return false;
    }
    wasm.cambrian_begin(type === 'application/vnd.browser.document-stream' ? 1 : 0);

    const body = response.body.getReader();
    for (;;) {
      const { value, done } = await body.read();
      if (done) break;
      wasm.cambrian_feed(...written(wasm, value), now());
      const answer = answered(wasm);
      if (!drawn && (answer.error || answer.batches.length)) begin();
      if (drawn && !this.take(answer)) return false;
    }
    wasm.cambrian_end(now());
    if (!drawn) begin();
    const last = answered(wasm);
    if (this.take(last) && last.app) {
      // The document is what shows until its app has built the page.
      const from = new URL(last.app, this.url);
      const app = await this.request(from, {}, 0);
      if (!app.ok) throw new Error(`the page's app could not be fetched: the server answered ${app.status}`);
      await this.start(app, from);
    }
    if (last.islands?.length && !last.app && !this.app) {
      // Parts of the page are apps' own. The document is whole, so each
      // is fetched and given its part when it has started.
      const { parts } = await import(new URL('cambrian-app.js', here));
      this.app = parts(this, last.islands);
    }
    return this.live;
  }

  /// A new page to draw on, in place of the one showing.
  fresh() {
    const drawn = new Drawn((id, size) => this.app?.heard(id, { tag: 'resized', val: size }));
    this.drawn = drawn;
    this.past = null;
    this.view.replaceChildren(...this.view.querySelectorAll(':scope > .cambrian-notice'), drawn.sheet, drawn.root);
    drawn.root.addEventListener('click', (event) => this.clicked(event));
    drawn.root.addEventListener('input', (event) => this.typed(event));
    for (const [name, tag] of [['pointerdown', 'pointer-down'], ['pointermove', 'pointer-moved'], ['pointerup', 'pointer-up'], ['pointercancel', 'pointer-up']]) {
      drawn.root.addEventListener(name, (event) => this.pointed(event, tag));
    }
    drawn.root.addEventListener('wheel', (event) => this.scrolled(event), { passive: false });
    return drawn;
  }

  /// Runs the app that `answer` is bringing as this page's. While the app
  /// arrives, what runs it is fetched beside it and not after it: the
  /// page's side of running one, and, for an app not met before, the tool
  /// that takes it apart.
  async start(answer, from) {
    const side = import(new URL('cambrian-app.js', here));
    side.then(({ ahead }) => ahead(from)).catch(() => {});
    const [bytes, { run }] = await Promise.all([answer.arrayBuffer(), side]);
    this.app = await run(this, new Uint8Array(bytes), from);
  }

  /// Draws what an app committed, as the core answered it.
  draw(answer) {
    // An app that takes a document's page over builds it anew.
    if (answer.anew) this.fresh();
    for (const batch of answer.batches) for (const change of batch) this.drawn.apply(change);
  }

  /// Calls the core with `data` written for it (text or bytes) after the
  /// numbers in `first`, and gives its answer.
  core(name, data, ...first) {
    if (data == null) this.wasm[name](this.now());
    else {
      const bytes = typeof data === 'string' ? new TextEncoder().encode(data) : data;
      this.wasm[name](...first, ...written(this.wasm, bytes), this.now());
    }
    return answered(this.wasm);
  }

  /// Makes a request, and tells the core of it for the tools' record.
  /// `who` is who wanted it: 0 the page being fetched, 1 an app, 2 a page
  /// posting to its server. `refused`, if given, is why it is not made.
  async request(to, options = {}, who = 0, wasm = this.wasm, now = this.now, refused) {
    const headers = [...new Headers(options.headers)];
    const asked = JSON.stringify({ method: options.method ?? 'GET', url: String(to), headers, refused });
    const sent = typeof options.body === 'string' ? new TextEncoder().encode(options.body) : (options.body ?? new Uint8Array(0));
    const text = (words) => written(wasm, new TextEncoder().encode(words));
    // What the tools make of it first: the core says, by Cambrian's rules.
    wasm.cambrian_net_plan(who, ...text(String(to)));
    const plan = answered(wasm);
    const tools = 'the developer tools';
    if (plan.fail && !refused) {
      refused = `made to fail by ${tools}`;
      const again = JSON.stringify({ method: options.method ?? 'GET', url: String(to), headers, refused });
      wasm.cambrian_net_begin(who, ...text(again), ...written(wasm, sent), now());
      this.changed();
      throw new Error(refused);
    }
    // Held up here, before it is sent or shown as sent.
    if (plan.wait && !refused) await new Promise((done) => setTimeout(done, plan.wait));
    const id = wasm.cambrian_net_begin(who, ...text(asked), ...written(wasm, sent), now());
    this.changed();
    if (refused) throw new Error(refused);
    if (plan.status) {
      // Answered here with that status and nothing else, and not sent.
      const by = [['x-answered-by', tools]];
      wasm.cambrian_net_answered(id, plan.status, ...text(JSON.stringify(by)), now());
      wasm.cambrian_net_finished(id, now());
      this.changed();
      // A status that may have no body is given none.
      return new Response(null, { status: plan.status, headers: by });
    }
    const failed = (error) => {
      wasm.cambrian_net_failed(id, ...text(error.message ?? String(error)), now());
      this.changed();
    };
    let response;
    try {
      response = await fetch(to, options);
    } catch (error) {
      failed(error);
      throw error;
    }
    wasm.cambrian_net_answered(id, response.status, ...text(JSON.stringify([...response.headers])), now());
    this.changed();
    const finished = () => {
      wasm.cambrian_net_finished(id, now());
      this.changed();
    };
    if (!response.body) {
      finished();
      return response;
    }
    // The body passes through on its way to whoever asked, no faster
    // than the network the tools hold the page to.
    const arriving = now();
    let passed = 0;
    // The browser unpacks a compressed body before it is seen here, so how
    // much of the network it took is known only from the length the server
    // gave, and only once it has all come. Until then what is unpacked is
    // counted, up to that length, to hold it to a slower network. Without a
    // length it is not known at all, and the tools are not told.
    const compressed = response.headers.has('content-encoding');
    const length = compressed ? Number(response.headers.get('content-length')) : 0;
    const crossed = () => (length ? Math.min(passed, length) : passed);
    const hold = async (bytes) => {
      const wait = wasm.cambrian_net_wait(bytes, now() - arriving);
      if (wait > 0) await new Promise((done) => setTimeout(done, wait));
    };
    const passing = new TransformStream({
      transform: async (piece, onward) => {
        passed += piece.length;
        await hold(crossed());
        wasm.cambrian_net_received(id, ...written(wasm, piece));
        if (!compressed) wasm.cambrian_net_crossed(id, passed);
        onward.enqueue(piece);
      },
      flush: async () => {
        if (length) {
          // Compressed can be larger, if there is little of it.
          await hold(length);
          wasm.cambrian_net_crossed(id, length);
        }
        finished();
      },
    });
    response.body.pipeTo(passing.writable).catch(failed);
    return new Response(passing.readable, { status: response.status, statusText: response.statusText, headers: response.headers });
  }

  /// Applies what the core answered. False if the document is at fault.
  take(answer) {
    if (answer.error) {
      this.notice(`This document cannot be shown: ${answer.error}`);
      this.changed();
      return false;
    }
    this.events = answer.events;
    this.live = answer.live;
    this.fields = answer.fields;
    for (const batch of answer.batches) for (const change of batch) this.drawn.apply(change);
    if (answer.batches.length) this.changed();
    return true;
  }

  notice(text) {
    const notice = document.createElement('div');
    notice.className = 'cambrian-notice';
    notice.textContent = text;
    this.view.prepend(notice);
  }

  /// A press: a link is followed, and a live page's server is told.
  clicked(event) {
    const { root, listens } = this.drawn;
    for (let node = event.target; node && node !== root; node = node.parentElement) {
      const id = Number(node.dataset?.n);
      if (this.app) {
        if (this.app.heard(id, { tag: 'click' })) return;
      } else if (listens.get(id)?.has('Click') && this.post(id, KINDS.Click, () => ({ fields: this.typedIn() }), 'click')) return;
      if (node.dataset?.link != null) {
        const to = new URL(node.dataset.link, this.url);
        if (to.protocol === 'http:' || to.protocol === 'https:') location.href = to.href;
        return;
      }
    }
  }

  typed(event) {
    const id = Number(event.target.dataset?.n);
    if (this.app) this.app.heard(id, { tag: 'text-changed', val: event.target.value });
    else if (this.drawn.listens.get(id)?.has('TextChanged')) {
      this.post(id, KINDS.TextChanged, () => ({ text: event.target.value }), 'text-changed');
    }
  }

  /// The pointer, over a node whose app listens for it: where it is,
  /// counted from the node's own corner.
  pointed(event, tag) {
    const main = tag === 'pointer-moved' || event.type === 'pointercancel' || event.button === 0;
    if (!this.app || !main) return;
    const { root, listens } = this.drawn;
    // From a press to its release, the pointer is the node's that was pressed.
    const held = this.down?.pointer === event.pointerId && tag !== 'pointer-down' && (event.buttons & 1 || tag === 'pointer-up');
    const from = held && root.contains(this.down.node) ? this.down.node : event.target;
    if (this.down?.pointer === event.pointerId && (!held || tag === 'pointer-up')) this.down = null;
    for (let node = from; node && node !== root.parentElement; node = node.parentElement) {
      const id = this.drawn.idOf(node);
      if (!listens.get(id)?.has('Pointer')) continue;
      // A drag goes on outside a surface. In a box the capture waits for the
      // pointer to move, since a click goes to what has captured the pointer
      // and would miss what was clicked inside the box.
      if (node.tagName === 'CANVAS' ? tag === 'pointer-down' : tag === 'pointer-moved' && event.buttons & 1 && this.dragged(node, event)) {
        node.setPointerCapture(event.pointerId);
      }
      if (tag === 'pointer-down') this.down = { x: event.clientX, y: event.clientY, pointer: event.pointerId, node };
      const box = node.getBoundingClientRect();
      this.app.heard(id, { tag, val: { x: event.clientX - box.left, y: event.clientY - box.top } });
      return;
    }
  }

  /// Whether the pointer has gone further from where it was pressed than a
  /// click does.
  dragged(node, event) {
    const { x, y } = this.down ?? { x: event.clientX, y: event.clientY };
    return Math.hypot(event.clientX - x, event.clientY - y) > 4 && !node.hasPointerCapture(event.pointerId);
  }

  /// The wheel, over a node whose app listens for it. What scrolls there
  /// scrolls as well, and what is around the node does not.
  scrolled(event) {
    const { root, listens } = this.drawn;
    let scrolls = false;
    for (let node = event.target; this.app && node && node !== root.parentElement; node = node.parentElement) {
      const id = this.drawn.idOf(node);
      const room = event.deltaY < 0 ? node.scrollTop : node.scrollHeight - node.clientHeight - node.scrollTop;
      scrolls ||= room >= 1 && ['auto', 'scroll'].includes(getComputedStyle(node).overflowY);
      if (!listens.get(id)?.has('Wheel')) continue;
      const line = [1, 16, node.clientHeight][event.deltaMode];
      this.app.heard(id, { tag: 'wheel', val: { x: event.deltaX * line, y: event.deltaY * line } });
      if (!scrolls) event.preventDefault();
      return;
    }
  }

  /// A key, where the keyboard is or, when it is nowhere, in the page's first
  /// node that listens. A text field's own keys are left to it.
  keyed(event) {
    const { root, listens } = this.drawn ?? {};
    const key = KEYS[event.key] ?? (event.key.length === 1 ? event.key.toLowerCase() : null);
    if (!root || !key || event.isComposing || this.past) return;
    const at = document.activeElement;
    const inside = at !== root && root.contains(at);
    // Enter and space press a button, which HTML does for its own alone.
    if (at.getAttribute('role') === 'button' && inside && ['enter', 'space'].includes(key)) {
      event.preventDefault();
      if (!event.repeat) at.click();
      return;
    }
    if (!this.app) return;
    // What is typed outside the page, as in the developer tools, is not the app's.
    if (!inside && (at.isContentEditable || ['INPUT', 'TEXTAREA', 'SELECT'].includes(at.tagName))) return;
    if (inside && at.tagName === 'INPUT' && !['enter', 'escape'].includes(key)) return;
    if (inside && at.tagName !== 'INPUT' && ['enter', 'space'].includes(key)) return;
    let node = inside ? at : [root, ...root.querySelectorAll('[data-n]')].find((node) => listens.get(this.drawn.idOf(node))?.has('Keys'));
    for (; node && node !== root.parentElement; node = node.parentElement) {
      const id = this.drawn.idOf(node);
      if (!listens.get(id)?.has('Keys')) continue;
      const types = event.key.length === 1 && !event.ctrlKey && !event.metaKey;
      this.app.heard(id, { tag: 'key-down', val: {
        key, text: types ? event.key : undefined, shift: event.shiftKey, control: event.ctrlKey, alt: event.altKey, command: event.metaKey,
      } });
      // A shortcut of the web browser's is still the web browser's.
      if (!event.ctrlKey && !event.metaKey && !event.altKey) event.preventDefault();
      return;
    }
  }

  typedIn() {
    const fields = {};
    for (const [name, id] of this.fields) fields[name] = this.drawn.nodes.get(id)?.value ?? '';
    return fields;
  }

  /// Posts an event as the browser does, one at a time and in order.
  post(id, kind, rest, name) {
    if (!this.events) return false;
    this.wasm.cambrian_told(id, kind);
    const who = answered(this.wasm);
    if (who === null) return false;
    const body = JSON.stringify({ node: who, event: name, ...rest() });
    const to = new URL(this.events, this.url);
    this.wasm.cambrian_posted(...written(this.wasm, new TextEncoder().encode(body)), this.now());
    this.changed();
    this.posts = this.posts
      .then(() => this.request(to, { method: 'POST', headers: { 'content-type': 'application/json' }, body }, 2))
      .then((response) => response.arrayBuffer())
      .catch(() => {});
    return true;
  }

  // What follows is for the tools.

  /// Asks the core about the page: see `cambrian_ask` in web/src/lib.rs.
  ask(what, about = 0) {
    if (!this.wasm) return null;
    this.wasm.cambrian_ask(what, about);
    return answered(this.wasm);
  }

  /// What the tools make go wrong and the network they hold the page to,
  /// as the core has them.
  faults() {
    return this.ask(7);
  }

  /// Sets a fault as it is typed. Gives what is wrong with it, if anything.
  setFault(typed) {
    const refused = this.core('cambrian_fault_set', typed);
    if (!refused) this.keepSet();
    return refused;
  }

  /// Takes off the rule at `which`, counting from 1, or with 0 the store
  /// being full.
  removeFault(which) {
    this.wasm.cambrian_fault_remove(which);
    this.keepSet();
  }

  /// Holds the page's requests to a slower network, or with '' lets go.
  setSpeed(name) {
    this.wasm.cambrian_speed_set(...written(this.wasm, new TextEncoder().encode(name)));
    this.keepSet();
  }

  /// Writes down what the tools are set to, for the next page in this
  /// tab, and tells a running app whose store is to be full.
  keepSet() {
    const { rules, full, speed } = this.faults();
    const faults = full ? [...rules, 'storage-full'] : rules;
    try {
      sessionStorage.setItem(SET, JSON.stringify({ faults, speed: speed ?? '' }));
    } catch {
      // Nowhere to write it: it lasts as long as this page.
    }
    this.app?.full?.(full);
    this.changed();
  }

  /// The page's requests as a HAR file, which other tools read.
  har() {
    this.wasm.cambrian_har(this.began);
    const { memory, cambrian_answer: at, cambrian_answer_length: length } = this.wasm;
    return new TextDecoder().decode(new Uint8Array(memory.buffer, at(), length()));
  }

  /// Calls `watcher` whenever the page or what is known of it changes.
  watch(watcher) {
    this.watchers.add(watcher);
  }

  changed() {
    for (const watcher of this.watchers) watcher();
  }

  /// Shows the page as it stood after commit `number` in place of the page
  /// as it is, or the page as it is again if no number is given. The page
  /// itself goes on underneath, as in the browser.
  showAt(number) {
    this.past?.root.remove();
    this.past?.sheet.remove();
    this.past = null;
    const batch = number == null ? null : this.ask(4, number);
    this.drawn.root.hidden = Boolean(batch);
    if (!batch) return;
    this.past = new Drawn();
    for (const change of batch) this.past.apply(change);
    this.view.append(this.past.sheet, this.past.root);
  }

  /// The element a node is drawn as, in whichever page is showing.
  element(id) {
    return (this.past ?? this.drawn)?.nodes.get(id);
  }

  /// Opens the tools, or closes them if they are open.
  async tools(pane) {
    this.panel ??= (await import(new URL('cambrian-tools.js', here))).open(this, this.container);
    this.panel.toggle(pane);
  }
}

/// What the tools were last set to in this tab.
const SET = 'cambrian-tools-set';
function set() {
  try {
    const { faults, speed } = JSON.parse(sessionStorage.getItem(SET) ?? '{}');
    return { faults: Array.isArray(faults) ? faults : [], speed: typeof speed === 'string' ? speed : '' };
  } catch {
    return { faults: [], speed: '' };
  }
}

/// Writes `bytes` where the core can read them: where, and how many.
function written(wasm, bytes) {
  const at = wasm.cambrian_alloc(bytes.length);
  new Uint8Array(wasm.memory.buffer, at, bytes.length).set(bytes);
  return [at, bytes.length];
}

/// What the core answered its last call with.
function answered(wasm) {
  const bytes = new Uint8Array(wasm.memory.buffer, wasm.cambrian_answer(), wasm.cambrian_answer_length());
  return bytes.length ? JSON.parse(new TextDecoder().decode(bytes)) : null;
}

const DOCUMENT_TYPES = 'text/vnd.browser.document, application/vnd.browser.document-stream, application/wasm';

const colour = (c) => `rgb(${c.r} ${c.g} ${c.b} / ${c.a / 255})`;
const px = (value) => `${value}px`;
const length = (l) => (l === 'Auto' ? 'auto' : 'Px' in l ? px(l.Px) : `${l.Fraction * 100}%`);
const edges = (e) => `${e.top}px ${e.right}px ${e.bottom}px ${e.left}px`;
const ALIGN = { Start: 'flex-start', Center: 'center', End: 'flex-end', Stretch: 'stretch' };
const JUSTIFY = { ...ALIGN, SpaceBetween: 'space-between', SpaceAround: 'space-around' };
const TEXT_ALIGN = { Start: 'left', Center: 'center', End: 'right' };
const SIZES = { Width: 'width', Height: 'height', MinWidth: 'min-width', MinHeight: 'min-height', MaxWidth: 'max-width', MaxHeight: 'max-height' };

/// A list of style properties as CSS declarations. Rules that stand beside
/// the node's own (its keyframes) are added to `extra`.
function css(style, id, extra) {
  const out = [];
  let offsetX = null;
  let offsetY = null;
  let rotate = null;
  const animations = [];
  for (const prop of style) {
    const [[name, value]] = Object.entries(prop);
    switch (name) {
      case 'Direction': out.push(`flex-direction:${value === 'Row' ? 'row' : 'column'}`); break;
      case 'Wrap': out.push(`flex-wrap:${value ? 'wrap' : 'nowrap'}`); break;
      case 'Justify': out.push(`justify-content:${JUSTIFY[value]}`); break;
      case 'AlignItems': out.push(`align-items:${ALIGN[value]}`); break;
      case 'Gap': out.push(`gap:${px(value)}`); break;
      case 'Grow': out.push(`flex-grow:${value}`); break;
      case 'Shrink': out.push(`flex-shrink:${value}`); break;
      case 'Padding': out.push(`padding:${edges(value)}`); break;
      case 'Margin': out.push(`margin:${edges(value)}`); break;
      case 'Background': out.push(`background-color:${colour(value)}`); break;
      case 'BorderWidth': out.push(`border-width:${px(value)}`); break;
      case 'BorderColor': out.push(`border-color:${colour(value)}`); break;
      case 'CornerRadius': out.push(`border-radius:${px(value)}`); break;
      case 'Opacity': out.push(`opacity:${value}`); break;
      case 'Cursor': out.push(`cursor:${value.toLowerCase()}`); break;
      case 'TextColor': out.push(`color:${colour(value)}`); break;
      case 'TextSize': out.push(`font-size:${px(value)}`); break;
      case 'TextWeight': out.push(`font-weight:${value}`); break;
      case 'TextAlign': out.push(`text-align:${TEXT_ALIGN[value]}`); break;
      case 'Clip': out.push(`overflow:${value ? 'hidden' : 'visible'}`); break;
      case 'Transition': out.push(`transition:all ${value}ms ease-out`); break;
      case 'Appear': animations.push(`cambrian-appear ${value}ms ease-out both`); break;
      case 'OffsetX': offsetX = value; break;
      case 'OffsetY': offsetY = value; break;
      case 'Rotate': rotate = value; break;
      case 'Animation': animations.push(animation(value, id, extra)); break;
      default:
        if (name in SIZES) out.push(`${SIZES[name]}:${length(value)}`);
    }
  }
  if (offsetX !== null || offsetY !== null) out.push(`left:${px(offsetX ?? 0)};top:${px(offsetY ?? 0)}`);
  if (rotate !== null) out.push(`rotate:${rotate}deg`);
  if (animations.length) out.push(`animation:${animations.join(',')}`);
  return out.join(';');
}

/// An animation's frames as a @keyframes rule, and how it is run.
function animation(value, id, extra) {
  const frames = value.frames.map((frame) => {
    const to = [];
    const set = (key, text) => frame[key] != null && to.push(text(frame[key]));
    set('background', (v) => `background-color:${colour(v)}`);
    set('border_color', (v) => `border-color:${colour(v)}`);
    set('text_color', (v) => `color:${colour(v)}`);
    set('opacity', (v) => `opacity:${v}`);
    set('corner_radius', (v) => `border-radius:${px(v)}`);
    set('border_width', (v) => `border-width:${px(v)}`);
    set('offset_x', (v) => `left:${px(v)}`);
    set('offset_y', (v) => `top:${px(v)}`);
    set('width', (v) => `width:${px(v)}`);
    set('height', (v) => `height:${px(v)}`);
    set('rotate', (v) => `rotate:${v}deg`);
    return `${frame.at * 100}%{${to.join(';')}}`;
  });
  extra.push(`@keyframes cambrian-run-${id}{${frames.join('')}}`);
  const times = value.repeat === 0 ? 'infinite' : value.repeat;
  return `cambrian-run-${id} ${value.duration}ms linear ${times} ${value.alternate ? 'alternate' : 'normal'} both`;
}

const ROLES = { Button: 'button', Heading: 'heading', Label: null, Link: 'link', List: 'list', ListItem: 'listitem', Group: 'group', Image: 'img' };

function semantics(node, { role, label }) {
  const name = ROLES[role];
  if (name) node.setAttribute('role', name);
  else node.removeAttribute('role');
  if (role === 'Heading') node.setAttribute('aria-level', '2');
  if (role === 'Button') node.tabIndex = 0;
  if (label == null) node.removeAttribute('aria-label');
  else node.setAttribute('aria-label', label);
}

/// Draws a surface's commands on its canvas, in the surface's own units.
function draw(canvas, commands) {
  canvas.commands = commands;
  const scale = window.devicePixelRatio || 1;
  const { width, height } = canvas.getBoundingClientRect();
  canvas.width = Math.max(1, Math.round(width * scale));
  canvas.height = Math.max(1, Math.round(height * scale));
  const to = canvas.getContext('2d');
  to.scale(scale, scale);
  for (const command of commands) {
    const [[kind, it]] = Object.entries(command);
    if (kind === 'Rectangle') {
      to.beginPath();
      to.roundRect(it.origin.x, it.origin.y, it.size.width, it.size.height, it.corner_radius);
      if (it.fill) { to.fillStyle = colour(it.fill); to.fill(); }
      if (it.border) { to.lineWidth = it.border[0]; to.strokeStyle = colour(it.border[1]); to.stroke(); }
    } else if (kind === 'FillPath') {
      trace(to, it.segments);
      to.fillStyle = colour(it.color);
      to.fill();
    } else if (kind === 'StrokePath') {
      trace(to, it.segments);
      to.lineWidth = it.width;
      to.lineCap = to.lineJoin = 'round';
      to.strokeStyle = colour(it.color);
      to.stroke();
    } else if (kind === 'Text') {
      to.font = `${it.weight} ${it.size}px system-ui, sans-serif`;
      to.textBaseline = 'top';
      to.fillStyle = colour(it.color);
      to.fillText(it.text, it.origin.x, it.origin.y);
    }
  }
}

function trace(to, segments) {
  to.beginPath();
  for (const segment of segments) {
    if (segment === 'Close') { to.closePath(); continue; }
    const [[kind, p]] = Object.entries(segment);
    if (kind === 'MoveTo') to.moveTo(p.x, p.y);
    else if (kind === 'LineTo') to.lineTo(p.x, p.y);
    else if (kind === 'QuadTo') to.quadraticCurveTo(p[0].x, p[0].y, p[1].x, p[1].y);
    else if (kind === 'CubicTo') to.bezierCurveTo(p[0].x, p[0].y, p[1].x, p[1].y, p[2].x, p[2].y);
  }
}
