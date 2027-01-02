// The page's side of running an app: starts the worker the app runs in
// (cambrian-worker.js) and answers what it posts. Fetched only by a page
// that meets an app.
//
// Every answer is Cambrian's own. What the app commits goes through the
// core's tree; what it prints, how many requests it may have waiting and
// how long a call may take are the core's rules (crates/platform-core).
// This file carries messages between the two and does what only a page
// can: make the requests, keep the store, and stop the worker.

const here = new URL('.', import.meta.url);

/// Writes words where the core can read them: where, and how many.
function written(wasm, words) {
  const bytes = new TextEncoder().encode(words);
  const at = wasm.cambrian_alloc(bytes.length);
  new Uint8Array(wasm.memory.buffer, at, bytes.length).set(bytes);
  return [at, bytes.length];
}

// What apps were taken apart into is kept here, by what they are (the
// hash of their bytes), with a note of each address one came from.
const SHELF = 'cambrian-apps-1';
const kept_at = (name) => new URL(`kept/${name}`, here);
const met_at = (url) => new URL(`met/${encodeURIComponent(url)}`, here);

/// The tool that takes an app apart (cambrian-apps.wasm), compiled as it
/// arrives, once for the page however many apps it runs.
let tool = null;
function compiled() {
  tool ??= WebAssembly.compileStreaming(fetch(new URL('cambrian-apps.wasm', here)));
  tool.catch(() => (tool = null));
  return tool;
}

/// Called as soon as an app is known to be on its way from `url`. If no
/// app from there has been kept, the tool is sure to be wanted, so it is
/// fetched now, beside the app, not after it.
export async function ahead(url) {
  try {
    if (await (await caches.open(SHELF)).match(met_at(url))) return;
  } catch {
    // Nowhere to keep anything here, so nothing was kept.
  }
  compiled().catch(() => {});
}

/// What was kept of the app in `bytes`, if it has been taken apart here
/// before, and where it is or would be kept.
async function kept_of(bytes) {
  try {
    const hash = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));
    const place = kept_at([...hash].map((byte) => byte.toString(16).padStart(2, '0')).join('')).href;
    const found = await (await caches.open(SHELF)).match(place);
    return { place, taken: found ? new Uint8Array(await found.arrayBuffer()) : null };
  } catch {
    // A page that is not served securely has nowhere to keep it.
    return { place: null, taken: null };
  }
}

/// Runs the app in `bytes`, which came from `url`, as `page`'s app.
export async function run(page, bytes, url) {
  const running = new Running(page, url, 0);
  await running.start(bytes);
  return running;
}

/// Runs the apps a document gave parts of its page to: `named` is each
/// one's node and address, in the document's order. Every one is an app
/// like any other, in a worker of its own, told it was loaded from the
/// page's address. The core holds each to its part of the page.
export function parts(page, named) {
  const fetched = new Map(); // An app named twice is fetched once.
  const bytes_of = (address) => {
    if (!fetched.has(address)) {
      const from = new URL(address, page.url);
      ahead(from.href);
      fetched.set(address, page.request(from, {}, 0).then(async (answer) => {
        if (!answer.ok) throw new Error(`the server answered ${answer.status}`);
        return new Uint8Array(await answer.arrayBuffer());
      }));
    }
    return fetched.get(address);
  };
  const running = named.map(([, address], index) => {
    const one = new Running(page, page.url, index + 1);
    one.named = `The app \`${address}\` for part of the page`;
    bytes_of(address).then(
      (bytes) => one.over || one.start(bytes),
      (error) => {
        one.end();
        page.core('cambrian_noted', `The app \`${address}\` for part of the page could not be loaded: ${error.message ?? error}`);
        page.changed();
      },
    );
    return one;
  });
  return {
    /// Something happened to a node: the app that made it is told, by its
    /// own number for the node, if the node listens for it.
    heard(id, event) {
      const told = page.core('cambrian_island_heard', JSON.stringify(event), id);
      if (!told) return false;
      const [which, own] = told;
      return running[which - 1].tell(own, event);
    },
    full(full) {
      for (const one of running) one.full(full);
    },
    end() {
      for (const one of running) one.end();
    },
  };
}

class Running {
  /// `which` is 0 for the page's own app, or else one more than the app's
  /// place among those its document gave parts of the page to.
  constructor(page, url, which) {
    this.page = page;
    this.url = url;
    this.which = which;
    this.waiting = 0; // Calls made into the app that have not returned.
    this.worker = new Worker(new URL('cambrian-worker.js', here), { type: 'module' });
    this.worker.addEventListener('message', ({ data }) => this.posted(data));
    this.worker.addEventListener('error', (event) => this.stop(`The app stopped: ${event.message ?? 'it could not be started'}`));
  }

  /// Asks the core something as this app: the core answers the page's own
  /// app and each app in part of it by the same calls.
  core(name, data, ...first) {
    this.page.wasm.cambrian_app_for(this.which);
    return this.page.core(name, data, ...first);
  }

  async start(bytes) {
    const { page } = this;
    if (this.which) {
      const refused = this.core('cambrian_island_begin');
      if (refused) return this.stop(refused, true);
    } else this.core('cambrian_app_begin');
    this.maxCall = page.wasm.cambrian_limit(0);
    const [kept, { place, taken }] = await Promise.all([stored().catch(() => null), kept_of(bytes)]);
    // Only an app not taken apart before needs the tool, which by now is
    // on its way if the app's address was new too.
    const tool = taken ? null : await compiled();
    const met = met_at(this.url.href).href;
    const full = page.faults().full;
    this.worker.postMessage({
      start: { full, core: page.module, tool, taken, shelf: SHELF, place, met, bytes, url: this.url.href, kept },
    });
  }

  posted({ ready, commit, wrote, logged, fetch, kept, returned, stopped }) {
    const { page } = this;
    if (this.over) return;
    if (ready) {
      const how = ready.fresh ? 'taken apart for this browser' : 'as it was kept from last time';
      page.core('cambrian_noted', `${this.named ?? 'The app'} was ${how} in ${Math.round(ready.took)} ms and is starting.`);
      this.starting = this.which > 0;
      this.called();
    } else if (commit) {
      const answer = this.core('cambrian_app_commit', commit);
      if (answer.stopped) return this.stop(answer.stopped, true);
      page.draw(answer);
    } else if (wrote) this.core('cambrian_app_wrote', wrote[1], wrote[0]);
    else if (logged) this.core('cambrian_app_logged', logged[1], logged[0]);
    else if (fetch) this.fetch(...fetch);
    else if (kept) keep(kept).catch(() => {});
    else if (returned) {
      this.waiting -= 1;
      clearTimeout(this.timer);
      if (this.waiting > 0) this.watch();
      page.wasm.cambrian_app_for(this.which);
      page.wasm.cambrian_app_returned(page.now());
      if (this.starting) {
        // Start-up is over: what the app built takes the place of what
        // the document put in its part of the page, in one step.
        this.starting = false;
        const answer = this.core('cambrian_island_started');
        if (answer.stopped) return this.stop(answer.stopped, true);
        page.draw(answer);
        // What happened where the document stood in for it, it hears now.
        for (const [node, event] of answer.kept ?? []) this.tell(node, event);
      }
    } else if (stopped) return this.stop(stopped);
    page.changed();
  }

  /// A call has been made into the app. One that does not return in the
  /// time Cambrian allows stops the app.
  called() {
    this.waiting += 1;
    if (this.waiting === 1) this.watch();
  }

  watch() {
    this.timer = setTimeout(() => this.stop('The app stopped responding.'), this.maxCall);
  }

  /// Something happened to a node. The app is told if the node listens
  /// for it, which the core's tree knows. True if it was.
  heard(id, event) {
    if (this.over) return false;
    if (!this.core('cambrian_app_heard', JSON.stringify(event), id)) return false;
    return this.tell(id, event);
  }

  /// Tells the app of an event on its node `id`.
  tell(id, event) {
    if (this.over) return false;
    this.worker.postMessage({ event: [id, event] });
    this.called();
    return true;
  }

  /// Has the app's store take nothing more, as if it were full, or not.
  full(full) {
    if (!this.over) this.worker.postMessage({ full: [full] });
  }

  /// Ends the app without a word, its page being over.
  end() {
    this.over = true;
    clearTimeout(this.timer);
    this.worker.terminate();
  }

  /// Makes a request for the app, which may only ask where it came from.
  async fetch(id, request) {
    const { page } = this;
    const refused = this.core('cambrian_app_asked');
    if (refused) return this.stop(refused, true);
    let result;
    try {
      // Where it may go is the core's to say, by the rule Cambrian has.
      const { url, refused } = page.core('cambrian_resolve', request.url, ...written(page.wasm, this.url.origin));
      const to = url ?? request.url;
      const refusal = refused;
      const response = await page.request(to, {
        method: request.method.toUpperCase(),
        headers: request.headers,
        body: request.body ?? undefined,
      }, 1, page.wasm, page.now, refusal);
      const body = new Uint8Array(await response.arrayBuffer());
      // How the body was sent does not describe the one the app is handed.
      const headers = [...response.headers].filter(([name]) => !['content-encoding', 'content-length'].includes(name));
      result = { tag: 'ok', val: { status: response.status, headers, body } };
    } catch (error) {
      result = { tag: 'err', val: error.message ?? String(error) };
    }
    if (this.over) return;
    page.wasm.cambrian_app_for(this.which);
    page.wasm.cambrian_app_answered();
    this.worker.postMessage({ response: [id, result] });
    this.called();
  }

  stop(why, noted = false) {
    if (this.over) return;
    this.over = true;
    clearTimeout(this.timer);
    this.worker.terminate();
    if (!noted) this.core('cambrian_app_stopped', why);
    this.page.notice(why);
    this.page.changed();
  }
}

// What an app stores is kept in the web browser's own database for this
// origin, as the bytes Cambrian's store writes.

function database() {
  return new Promise((found, failed) => {
    const opening = indexedDB.open('cambrian', 1);
    opening.onupgradeneeded = () => opening.result.createObjectStore('kept');
    opening.onsuccess = () => found(opening.result);
    opening.onerror = () => failed(opening.error);
  });
}

async function stored() {
  const kept = (await database()).transaction('kept').objectStore('kept').get('store');
  return new Promise((found, failed) => {
    kept.onsuccess = () => found(kept.result ?? null);
    kept.onerror = () => failed(kept.error);
  });
}

async function keep(bytes) {
  (await database()).transaction('kept', 'readwrite').objectStore('kept').put(bytes, 'store');
}
