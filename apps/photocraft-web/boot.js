// Capishot's page loader around the WebAssembly start, shared by both web builds (the threads
// page at the site root and the single-threaded page in st/). Plain script, no modules, so it
// runs before anything else and works when the WebAssembly never does.
//
// - Progress: the module's download, then "preparing" (compiling and instantiating) and
//   "starting" (until the app removes #photocraft_loading). No time limits anywhere.
// - A broken load says why: the stage, the error and the bytes loaded, in a "Details" toggle.
// - The threads build cut by the network loads once more; failing again, or at any other stage, it
//   goes to the single-threaded build, which retries once past the caches (when nothing has yet),
//   then shows the reason with Reload.
// - Not enough memory for the module gets its own message ("close other tabs").
// - A failed load is reported with one small beacon (`load_failed`, no WebAssembly needed) on
//   Capishot's own hosts, unless the browser sends Do Not Track or Global Privacy Control.
//
// - A script error or an unhandled rejection at any time is reported as `crash` (kind `js`): the
//   script's file name and line (ours only), the error's name and, for a WebAssembly trap, a fixed
//   code. Never the message's text. Only once the app has said the statistics are on
//   (`capishotCrashTarget`, usage_stats.rs).
//
// Only failures of the load itself count: the module's files, the WebAssembly compile and
// instantiate, the worker pool and the app's start. An unrelated failing request (a blocked
// third-party fetch, a missing font) before the app has started is not a broken load.
(() => {
  const script = document.currentScript;
  const build = (script && script.dataset.build) || 'st';
  const RETRY = 'capishot.loadRetry';
  const FROM_THREADS = 'capishot.threadsFailure';
  // Set once a load ran out of memory: the next one loads the module's parts on demand.
  const LOW_MEMORY = 'capishot.boot.lowMemory';
  const t0 = performance.now();
  const lang = (navigator.language || 'en').slice(0, 2);
  const TEXT = {
    en: {
      loading: 'Loading Capishot…', download: 'Downloading Capishot', preparing: 'Preparing Capishot…', starting: 'Starting Capishot…',
      failed: "Capishot didn't load completely.", memory: "This device doesn't have enough free memory for Capishot. Close other tabs or apps and try again.",
      reload: 'Reload', details: 'Details', stage: 'Stage', error: 'Error', loaded: 'Downloaded', build: 'Build', threadsFirst: 'Threads build first',
      chunk: "Couldn't load a part of Capishot (network). Try again", retry: 'Try again', close: 'Close',
      newBuild: 'A new version of Capishot is out, with fixes. Save your work and reload.',
    },
    es: {
      loading: 'Cargando Capishot…', download: 'Descargando Capishot', preparing: 'Preparando Capishot…', starting: 'Iniciando Capishot…',
      failed: 'No se pudo cargar Capishot por completo.', memory: 'Tu dispositivo no tiene memoria suficiente para Capishot. Cierra otras pestañas o apps e inténtalo de nuevo.',
      reload: 'Recargar', details: 'Detalles', stage: 'Etapa', error: 'Error', loaded: 'Descargado', build: 'Versión', threadsFirst: 'Antes, la versión con hilos',
      chunk: 'No se pudo cargar una parte de Capishot (red). Reintenta', retry: 'Reintentar', close: 'Cerrar',
      newBuild: 'Hay una versión nueva de Capishot, con arreglos. Guarda tu trabajo y recarga.',
    },
    pt: {
      loading: 'Carregando o Capishot…', download: 'Baixando o Capishot', preparing: 'Preparando o Capishot…', starting: 'Iniciando o Capishot…',
      failed: 'Não foi possível carregar o Capishot por completo.', memory: 'Este dispositivo não tem memória livre suficiente para o Capishot. Feche outras abas ou apps e tente de novo.',
      reload: 'Recarregar', details: 'Detalhes', stage: 'Etapa', error: 'Erro', loaded: 'Baixado', build: 'Versão', threadsFirst: 'Antes, a versão com threads',
      chunk: 'Não foi possível carregar uma parte do Capishot (rede). Tente de novo', retry: 'Tentar de novo', close: 'Fechar',
      newBuild: 'Há uma versão nova do Capishot, com correções. Salve seu trabalho e recarregue.',
    },
  };
  const text = TEXT[lang] || TEXT.en;

  // Sizes deploy.sh writes into the page: the raw module, and what it costs to download with
  // Brotli and with gzip (bytes). Without them the progress shows the bytes received.
  // Read when the download starts: the meta comes after this script in <head>.
  const readSizes = () => {
    const m = document.querySelector('meta[name="capishot-wasm-bytes"]');
    const [raw, br, gz] = ((m && m.content) || '').split(/\s+/).map(Number);
    return raw > 0 ? { raw, br: br || 0, gz: gz || 0 } : null;
  };

  const state = { stage: 'html', bytes: 0, gzipStream: false, failed: false, started: false, wasmFetchError: null };
  const el = (id) => document.getElementById(id);
  const statusEl = () => el('photocraft_status');
  const setStatus = (s) => { const p = statusEl(); if (p && !state.failed) p.textContent = s; };
  const mb = (b) => (b / 1048576).toFixed(1);

  const stage = (s) => {
    if (state.failed || state.started) return;
    state.stage = s;
    if (s === 'compile' || s === 'instantiate') setStatus(text.preparing);
    else if (s === 'threads_pool' || s === 'start') setStatus(text.starting);
  };
  const progress = (bytes) => {
    if (state.failed) return;
    state.bytes = bytes;
    if (state.stage !== 'wasm_download') return;
    // The decoded bytes are the raw module (Brotli), or the gzip file the threads page inflates.
    const sizes = readSizes();
    if (sizes) {
      const whole = state.gzipStream ? sizes.gz : sizes.raw;
      const transfer = state.gzipStream ? sizes.gz : (sizes.br || sizes.gz || sizes.raw);
      const done = Math.min(1, bytes / whole) * transfer;
      setStatus(`${text.download} ${mb(done)}/${mb(transfer)} MB`);
    } else {
      setStatus(`${text.download} ${mb(bytes)} MB`);
    }
  };

  // The module's response with its bytes counted: the threads page passes its fetch through
  // here; the single-threaded page's loader (Trunk's) is reached through `fetch` below.
  const counted = (res, gzip) => {
    state.gzipStream = !!gzip;
    if (!res.body) return res;
    const reader = res.body.getReader();
    let n = 0;
    const body = new ReadableStream({
      async pull(c) {
        try {
          const { done, value } = await reader.read();
          if (done) { stage('compile'); c.close(); return; }
          n += value.byteLength;
          progress(n);
          c.enqueue(value);
        } catch (e) {
          state.wasmFetchError = e;
          c.error(e);
        }
      },
      cancel(reason) { return reader.cancel(reason); },
    });
    return new Response(body, { status: res.status, statusText: res.statusText, headers: res.headers });
  };
  const isModuleUrl = (u) => /_bg\.wasm(\.gz)?(\?|$)/.test(u);
  const ourAsset = (u) => {
    try {
      const url = new URL(u, location.href);
      return url.origin === location.origin && /(photocraft[^/]*\.(js|wasm|gz)|\/snippets\/|workerHelpers)/.test(url.pathname);
    } catch (e) { return false; }
  };
  const realFetch = self.fetch.bind(self);
  self.fetch = function (input, init) {
    const u = typeof input === 'string' ? input : (input && input.url) || String(input);
    if (build !== 'st' || !isModuleUrl(u) || state.started) return realFetch(input, init);
    stage('wasm_download');
    return realFetch(input, init).then((res) => {
      if (!res.ok) { const e = new Error(`HTTP ${res.status}`); e.http = res.status; throw e; }
      return counted(res, false);
    }, (e) => { state.wasmFetchError = e; throw e; });
  };

  // Error class for the report and the message.
  const classify = (e) => {
    const name = (e && e.name) || typeof e;
    const msg = String((e && e.message) || e || '');
    if (e && e.http) return 'http';
    if (/out of memory|could not allocate|allocation failed|Cannot allocate|Memory.*(grow|size)|array buffer allocation/i.test(msg)
      || (name === 'RangeError' && /memory|buffer|allocat/i.test(msg))) return 'oom';
    if (name === 'CompileError') return 'compile';
    if (name === 'LinkError') return 'link';
    if (name === 'RuntimeError') return 'runtime';
    if (name === 'SecurityError' || /SharedArrayBuffer|shared memory|crossOriginIsolated|cross-origin isolated|blocked/i.test(msg)) return 'blocked';
    if (name === 'NetworkError' || /Failed to fetch|NetworkError|network error|Load failed|ERR_|aborted|didn't load|import/i.test(msg) || e === state.wasmFetchError) return 'network';
    return 'unknown';
  };
  const browserInfo = () => {
    const ua = navigator.userAgent;
    const os = /Android/i.test(ua) ? 'android' : /iPhone|iPad|iPod/.test(ua) ? 'ios' : /CrOS/.test(ua) ? 'chromeos'
      : /Windows/.test(ua) ? 'windows' : /Mac OS X|Macintosh/.test(ua) ? 'macos' : /Linux/.test(ua) ? 'linux' : 'other';
    let browser = 'other', major = 0;
    const m = (re) => { const r = ua.match(re); return r ? Number(r[1]) : 0; };
    if (navigator.brave) { browser = 'brave'; major = m(/Chrome\/(\d+)/); }
    else if (/SamsungBrowser\//.test(ua)) { browser = 'samsung'; major = m(/SamsungBrowser\/(\d+)/); }
    else if (/Edg\//.test(ua)) { browser = 'edge'; major = m(/Edg\/(\d+)/); }
    else if (/OPR\//.test(ua)) { browser = 'opera'; major = m(/OPR\/(\d+)/); }
    else if (/Firefox\//.test(ua)) { browser = 'firefox'; major = m(/Firefox\/(\d+)/); }
    else if (/Chrome\//.test(ua)) { browser = 'chrome'; major = m(/Chrome\/(\d+)/); }
    else if (/Safari\//.test(ua)) { browser = 'safari'; major = m(/Version\/(\d+)/); }
    const dm = navigator.deviceMemory;
    const mem = typeof dm !== 'number' ? 'unknown' : dm < 1 ? '<1' : dm < 2 ? '1' : dm < 4 ? '2' : dm < 8 ? '4' : '8+';
    const c = navigator.connection;
    const net = c && ['slow-2g', '2g', '3g', '4g'].includes(c.effectiveType) ? c.effectiveType : 'unknown';
    return { browser, browser_major: Math.min(major, 9999), os, mem, net };
  };
  const hex = (n) => Array.from(crypto.getRandomValues(new Uint8Array(n)), (b) => b.toString(16).padStart(2, '0')).join('');

  // `load_failed`: once per failure shown and once when the threads build falls back.
  const beacon = (r) => {
    try {
      if (!/(^|\.)capichan\.com$/.test(location.hostname)) return;
      if (navigator.doNotTrack === '1' || navigator.globalPrivacyControl === true) return;
      let iid = '';
      try { iid = localStorage.getItem('capishot.telemetry.iid') || ''; } catch (e) {}
      if (!/^[0-9a-f]{16,64}$/.test(iid)) iid = hex(16);
      const ev = Object.assign({ e: 'load_failed' }, r, browserInfo());
      const body = JSON.stringify({ v: 6, iid, sid: hex(16), seq: 1, events: [ev] });
      const url = '/capishot/api/t';
      if (!(navigator.sendBeacon && navigator.sendBeacon(url, body))) {
        realFetch(url, { method: 'POST', body, keepalive: true }).catch(() => {});
      }
    } catch (e) {}
  };
  const report = (e, outcome, fromThreads) => {
    const err = classify(e);
    const name = (e && e.name && /^[A-Za-z]{1,32}$/.test(e.name)) ? e.name : 'Error';
    const r = {
      outcome, stage: state.stage, err, name, build, coi: self.crossOriginIsolated === true,
      kb: Math.min(1000000, Math.round(state.bytes / 1024)), ms: Math.min(3600000, Math.round(performance.now() - t0)),
      retried: (() => { try { return sessionStorage.getItem(RETRY) === '1'; } catch (x) { return false; } })(),
    };
    if (e && e.http) r.http = Math.min(999, e.http);
    if (fromThreads) { r.mt_stage = fromThreads.stage; r.mt_err = fromThreads.err; }
    return r;
  };

  const reload = (bust) => {
    if (!bust) { location.reload(); return; }
    const u = new URL(location.href);
    u.searchParams.set('r', Date.now().toString(36));
    location.replace(u.href);
  };
  // Whether the load has had its one automatic retry; it has from now on.
  const retriedBefore = () => {
    try {
      const before = sessionStorage.getItem(RETRY) === '1';
      sessionStorage.setItem(RETRY, '1');
      return before;
    } catch (x) { return true; }
  };

  const showFailure = (e, r, fromThreads) => {
    const box = el('photocraft_loading');
    if (!box) return;
    box.innerHTML = '';
    box.style.pointerEvents = 'auto';
    box.classList.add('error');
    const p = document.createElement('p');
    p.id = 'photocraft_load_failed';
    p.textContent = r.err === 'oom' ? text.memory : text.failed;
    const b = document.createElement('button');
    b.id = 'photocraft_reload';
    b.textContent = text.reload;
    b.style.cssText = 'font:15px system-ui,sans-serif;padding:10px 22px;border-radius:20px;border:0;background:#3b82f6;color:#fff;margin-top:8px';
    b.onclick = () => { try { sessionStorage.removeItem(RETRY); sessionStorage.removeItem(FROM_THREADS); } catch (x) {} reload(true); };
    const d = document.createElement('details');
    d.id = 'photocraft_load_details';
    d.style.cssText = 'margin-top:14px;max-width:420px;color:#9a9a9a;font:12px system-ui,sans-serif;text-align:left';
    const s = document.createElement('summary');
    s.textContent = text.details;
    s.style.cssText = 'cursor:pointer;text-align:center';
    const pre = document.createElement('pre');
    pre.style.cssText = 'white-space:pre-wrap;word-break:break-word;margin:8px 0 0;font:12px ui-monospace,monospace';
    const msg = String((e && e.message) || e || '').slice(0, 500);
    const lines = [
      `${text.stage}: ${r.stage}`,
      `${text.error}: ${r.name}${msg ? `: ${msg}` : ''} (${r.err})`,
      `${text.loaded}: ${mb(state.bytes)} MB, ${(r.ms / 1000).toFixed(1)} s`,
      `${text.build}: ${build}${r.coi ? ', isolated' : ''}`,
    ];
    if (fromThreads) lines.push(`${text.threadsFirst}: ${fromThreads.stage}, ${fromThreads.name}: ${fromThreads.message || ''} (${fromThreads.err})`);
    pre.textContent = lines.join('\n');
    d.append(s, pre);
    box.append(p, b, d);
  };

  // The load failed at the current stage.
  const fail = (e) => {
    if (state.failed || state.started || !el('photocraft_loading')) return;
    console.error(`Capishot: the load failed (${state.stage}):`, e);
    state.failed = true;
    let fromThreads = null;
    try { fromThreads = JSON.parse(sessionStorage.getItem(FROM_THREADS) || 'null'); } catch (x) {}
    const r = report(e, 'failed', fromThreads);
    const fallback = build === 'threads' && self.capishotFallback;
    if (fallback) {
      // The network cut it: again, with what did arrive in the cache. The other build is as big a
      // download, and slower to work in.
      if (r.err === 'network' && !retriedBefore()) { r.outcome = 'retried'; beacon(r); reload(false); return; }
      // The threads build failed: the single-threaded build, before any message.
      r.outcome = 'fell_back';
      beacon(r);
      try {
        sessionStorage.setItem(FROM_THREADS, JSON.stringify({ stage: r.stage, err: r.err, name: r.name, message: String((e && e.message) || e || '').slice(0, 300) }));
      } catch (x) {}
      const u = new URL(fallback, location.href);
      u.search = location.search;
      u.searchParams.set('r', Date.now().toString(36));
      location.replace(u.href + location.hash);
      return;
    }
    // Out of memory: one automatic retry that loads only the parts of the module a command needs
    // (packaging/web-split's loader reads the flag), so less code is compiled at once.
    if (r.err === 'oom') {
      let tried = true;
      try { tried = sessionStorage.getItem(LOW_MEMORY) === '1'; sessionStorage.setItem(LOW_MEMORY, '1'); } catch (x) {}
      if (!tried) { r.outcome = 'retried_low_memory'; beacon(r); reload(false); return; }
    }
    // One automatic retry past the caches (not for memory: the same device fails the same way).
    if (r.err !== 'oom' && !retriedBefore()) { reload(true); return; }
    beacon(r);
    showFailure(e, r, fromThreads);
  };

  // An error from the WebAssembly side of the load (compile, link, run, memory).
  const wasmish = (e) => {
    if (!e) return false;
    const name = e.name || '';
    const msg = String(e.message || e);
    return /CompileError|LinkError|RuntimeError/.test(name) || /WebAssembly|wasm/i.test(msg) || classify(e) === 'oom';
  };

  // Resource errors of the module's own files (capture: they don't bubble).
  addEventListener('error', (ev) => {
    if (state.started) return;
    const t = ev.target;
    if (t && t !== window && (t.src || t.href)) {
      const u = t.src || t.href;
      if (ourAsset(u)) {
        if (isModuleUrl(u)) stage('wasm_download');
        fail(new Error(`${u} didn't load`));
      }
      return;
    }
    // A module script's failed top-level await (Trunk's loader: the instantiation) is an `error`.
    const err = ev.error;
    if (wasmish(err) || (ev.filename && ourAsset(ev.filename) && err)) fail(err || new Error(ev.message));
  }, true);
  // The loader's own promise failing (Trunk's module script, the WebAssembly instantiation).
  addEventListener('unhandledrejection', (ev) => {
    if (state.started) return;
    const e = ev.reason;
    if (wasmish(e) || (state.wasmFetchError && (e === state.wasmFetchError || state.stage === 'wasm_download'))) fail(e);
  });

  // Trunk's loader (the single-threaded page) instantiated the module: the app is starting.
  addEventListener('TrunkApplicationStarted', () => stage('start'));
  // An inline module script (Trunk's loader) whose imports failed fires `error` on itself.
  document.addEventListener('error', (ev) => {
    const t = ev.target;
    if (!state.started && t && t.tagName === 'SCRIPT' && t.type === 'module' && !t.src) fail(new Error("the page's module script didn't load"));
  }, true);

  // The app started: it removed #photocraft_loading.
  const watch = setInterval(() => {
    if (el('photocraft_loading')) return;
    clearInterval(watch);
    state.started = true;
    try { sessionStorage.removeItem(RETRY); sessionStorage.removeItem(FROM_THREADS); } catch (x) {}
  }, 250);

  if (statusEl()) setStatus(text.loading);
  else document.addEventListener('DOMContentLoaded', () => { if (state.stage === 'html') setStatus(text.loading); });
  // A part of the module loaded after the start (packaging/web-split) didn't arrive. `sync`: the
  // page needed it at once and couldn't wait (the call that needed it is lost and the app may no
  // longer respond): a toast whose button reloads (crash recovery brings the documents back).
  // Otherwise the app dropped the command itself and says so: only the beacon.
  let chunkReported = false;
  const chunkFailed = (e, sync) => {
    if (!chunkReported) {
      chunkReported = true;
      const r = report(e, sync ? 'failed' : 'aborted');
      r.stage = 'chunk';
      beacon(r);
    }
    if (sync) toast('photocraft_chunk_failed', text.chunk, text.retry);
  };
  // A toast at the bottom of the page whose button reloads (crash recovery brings the documents
  // back). One of each `id`; `closable`: with a button that only closes it.
  const toast = (id, message, button, closable) => {
    if (el(id)) return;
    const box = document.createElement('div');
    box.id = id;
    box.setAttribute('role', 'alert');
    box.style.cssText = 'position:fixed;left:50%;bottom:24px;transform:translateX(-50%);z-index:2147483647;max-width:calc(100vw - 32px);'
      + 'display:flex;gap:12px;align-items:center;padding:12px 16px;border-radius:12px;background:#2a2a2a;color:#eee;'
      + 'font:14px system-ui,sans-serif;box-shadow:0 4px 18px rgba(0,0,0,.4)';
    const p = document.createElement('span');
    p.textContent = message;
    const b = document.createElement('button');
    b.textContent = button;
    b.style.cssText = 'font:14px system-ui,sans-serif;padding:8px 16px;border-radius:16px;border:0;background:#3b82f6;color:#fff;flex:none';
    b.onclick = () => location.reload();
    box.append(p, b);
    if (closable) {
      const x = document.createElement('button');
      x.textContent = '×';
      x.setAttribute('aria-label', text.close);
      x.style.cssText = 'font:18px system-ui,sans-serif;padding:4px 8px;border:0;background:none;color:#aaa;flex:none;cursor:pointer';
      x.onclick = () => box.remove();
      box.append(x);
    }
    (document.body || document.documentElement).append(box);
  };
  // A tab left open keeps the build it loaded, without the fixes published since (a page loading
  // again is handled by the page itself). Every 15 minutes, and when the tab comes back to the
  // front, the page as it is now says which build is current: when it's another, a toast offers
  // to reload, once per newer build. Never in the way: nothing waits for this, and with no network nothing happens.
  const watchBuild = (version) => {
    let last = 0;
    let offered = '';
    const check = () => {
      if (el('photocraft_new_build') || Date.now() - last < 60000) return;
      last = Date.now();
      fetch(location.pathname + location.search, { cache: 'no-store' }).then((r) => (r.ok ? r.text() : '')).then((html) => {
        const current = (html.match(/const version = '([^']+)'/) || [])[1];
        // Once per newer build: closed, it comes back only for the next one.
        if (current && current !== version && current !== offered) {
          offered = current;
          toast('photocraft_new_build', text.newBuild, text.reload, true);
        }
      }).catch(() => {});
    };
    setInterval(check, 15 * 60 * 1000);
    document.addEventListener('visibilitychange', () => { if (document.visibilityState === 'visible') check(); });
  };

  // `crash` (kind `js`): at most a few per page, none before the app says statistics are on (held
  // until then). What can leave is fixed text, the error's name and a file name of this origin.
  const TRAPS = [
    [/unreachable/i, 'unreachable'],
    [/table index|table access/i, 'table_oob'],
    [/out of bounds/i, 'memory_oob'],
    [/out of memory|could not allocate|allocation failed/i, 'out_of_memory'],
    [/call stack|too much recursion/i, 'stack_overflow'],
    [/divide by zero|division by zero|remainder by zero/i, 'divide_by_zero'],
    [/integer overflow|float unrepresentable|float-to-int/i, 'int_overflow'],
    [/null function|signature mismatch|indirect call/i, 'bad_call'],
    [/unaligned/i, 'unaligned'],
  ];
  const crashes = { iid: '', sid: '', on: false, off: false, held: [], sent: 0 };
  const sendCrash = (ev) => {
    if (crashes.off) return;
    if (!crashes.on) {
      if (crashes.held.length < 3) crashes.held.push(ev);
      return;
    }
    // An automated browser (our tests against the live site) reports nothing, as in the app.
    if (crashes.sent >= 5 || navigator.webdriver) return;
    crashes.sent++;
    try {
      const body = JSON.stringify({ v: 8, client: 'web', iid: crashes.iid, sid: crashes.sid, seq: 1, events: [ev] });
      const url = '/capishot/api/t';
      if (!(navigator.sendBeacon && navigator.sendBeacon(url, body))) {
        realFetch(url, { method: 'POST', body, keepalive: true }).catch(() => {});
      }
    } catch (e) {}
  };
  // The app's statistics: on with this install's and session's ids, off with none.
  self.capishotCrashTarget = (iid, sid) => {
    crashes.on = typeof iid === 'string' && typeof sid === 'string';
    crashes.off = !crashes.on;
    crashes.iid = crashes.on ? iid : '';
    crashes.sid = crashes.on ? sid : '';
    const held = crashes.held;
    crashes.held = [];
    if (crashes.on) held.forEach(sendCrash);
  };
  // `boot.js:12`, the file name only and only for a script of this origin. A foreign one (a browser
  // extension's) is just `external`.
  const scriptLocation = (file, line) => {
    try {
      const u = new URL(file, location.href);
      const name = u.pathname.split('/').pop();
      if (u.origin !== location.origin || !/^[A-Za-z0-9_][A-Za-z0-9._-]{0,59}\.(?:m?js|wasm)$/.test(name)) return 'external';
      return Number.isInteger(line) && line >= 0 && line <= 9999999 ? `${name}:${line}` : name;
    } catch (e) { return 'external'; }
  };
  const jsCrash = (err, file, line) => {
    const name = err && typeof err.name === 'string' && /^[A-Za-z]{1,32}$/.test(err.name) ? err.name : 'none';
    const ev = { e: 'crash', kind: 'js', name };
    if (file) ev.loc = scriptLocation(file, line);
    if (name === 'RuntimeError' || name === 'RangeError') {
      const text = String((err && err.message) || '');
      const trap = TRAPS.find(([re]) => re.test(text));
      if (trap) ev.msg = trap[1];
    }
    if (!state.started) ev.stage = 'boot';
    sendCrash(ev);
  };
  addEventListener('error', (ev) => {
    if (!(typeof ErrorEvent === 'function' && ev instanceof ErrorEvent) || (!ev.error && !ev.filename)) return; // a resource's load
    jsCrash(ev.error, ev.filename, ev.lineno);
  }, true);
  addEventListener('unhandledrejection', (ev) => {
    const err = ev.reason;
    // Where it came from is the stack's first frame: only its address is read.
    const at = err && typeof err.stack === 'string' && /((?:https?|blob):[^\s)]+?):(\d+):\d+/.exec(err.stack);
    jsCrash(err, at ? at[1] : '', at ? Number(at[2]) : -1);
  });

  self.capishotBoot = { stage, progress, counted, fail, build, state, chunkFailed, watchBuild };
  // The pre-boot.js name, still called by older pages' scripts.
  self.capishotLoadFailed = (why) => fail(why instanceof Error ? why : new Error(String(why)));
})();
