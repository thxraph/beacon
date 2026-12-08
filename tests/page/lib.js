'use strict';
// The page checks' driver: a scratch Beacon home with synthetic repos, and headless Edge over the
// DevTools protocol (Node 22 has WebSocket and fetch built in; no package). See docs/development.md.
const { spawn, execFileSync } = require('child_process');
const fs = require('fs');
const os = require('os');
const path = require('path');
const gen = require('./gen.js');

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const EDGE = process.env.BEACON_EDGE || (process.platform === 'win32'
  ? 'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe' : 'microsoft-edge');
// The repos a check can ask for: name -> how to make it.
const REPOS = {
  big: (out) => gen.modules(out, 40, 3000),
  small: (out) => gen.modules(out, 6, 50),
  huge: (out) => gen.modules(out, 60, 20000),
  shapes: (out) => gen.shapes(out),
  odd: (out) => gen.odd(out),
  mixed: (out) => gen.mixed(out),
};

// Command line: <beacon binary> [--assets <dir>] [--sw] [--home <dir>] [names...]. `--assets`
// serves the page's files from that folder instead of the binary (no rebuild while iterating);
// `--sw` uses software GL instead of the GPU; `--home` keeps the scratch home in that folder and
// reuses it next time (for the speed scripts and their 20,000-file repo).
function args(argv) {
  const a = { beacon: null, assets: null, sw: false, home: null, rest: [] };
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === '--assets') a.assets = path.resolve(argv[++i]);
    else if (argv[i] === '--sw') a.sw = true;
    else if (argv[i] === '--home') a.home = path.resolve(argv[++i]);
    else if (!a.beacon) a.beacon = path.resolve(argv[i]);
    else a.rest.push(argv[i]);
  }
  if (!a.beacon || !fs.existsSync(a.beacon)) {
    console.error('usage: node ' + path.basename(process.argv[1]) + ' <path to the beacon binary> [--assets assets/ui] [--sw] [--home <dir>]');
    process.exit(2);
  }
  return a;
}

// What `prepare` made, each with its clean-up: stop the home's daemon, remove the folder. A daemon
// started outside the caller's job outlives this script, so every way out runs them: the normal
// end, `process.exit`, an uncaught exception or rejection, Ctrl-C and the other signals.
const cleanups = new Set();
// Removes `dir` now, for a clean-up that may run at the exit, where nothing can be awaited: a
// stopped daemon or a killed browser lets go of its files a moment later, so it tries again in
// place every 250 ms, up to 10 s (fs.rmSync's own retries gave up first, 2026-11-24).
function removeNow(dir) {
  for (let i = 0; ; i++) {
    try { fs.rmSync(dir, { recursive: true, force: true }); return; } catch (e) {
      if (i === 40) { console.error('cannot remove ' + dir + ': ' + e.message); return; }
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 250);
    }
  }
}
process.on('exit', () => { for (const c of [...cleanups]) c(); });
for (const sig of ['SIGINT', 'SIGTERM', 'SIGHUP'].concat(process.platform === 'win32' ? ['SIGBREAK'] : [])) {
  process.on(sig, () => { console.error('stopped by ' + sig); process.exit(130); });
}
process.on('uncaughtException', (e) => { console.error(e); process.exit(1); });
process.on('unhandledRejection', (e) => { console.error(e); process.exit(1); });

// A scratch home under the system temp folder (or `a.home`) with the repos `names`, each tracked
// and indexed, and the page's address. `stop()` stops the daemon and removes what it made; it
// also runs by itself however the process ends.
function prepare(a, names) {
  const keep = !!a.home;
  const root = keep ? a.home : fs.mkdtempSync(path.join(os.tmpdir(), 'beacon-page-'));
  const home = path.join(root, 'home');
  // No check for a newer release, whatever build is tested (decision 0057).
  const env = Object.assign({}, process.env, { BEACON_HOME: home, BEACON_UPDATE_URL: 'off' });
  const beacon = (...argv) => execFileSync(a.beacon, argv, { env, cwd: root, stdio: ['ignore', 'pipe', 'pipe'], maxBuffer: 1 << 28 }).toString();
  const stop = () => {
    if (!cleanups.delete(stop)) return;
    try { beacon('daemon', '--stop'); } catch (e) { /* not running */ }
    if (!keep) removeNow(root);
  };
  cleanups.add(stop);
  fs.mkdirSync(path.join(home, 'profiles'), { recursive: true });
  const repoDir = (name) => path.join(root, 'repos', name);
  for (const name of names) {
    if (fs.existsSync(path.join(repoDir(name), '.git'))) continue;
    const t = Date.now();
    const files = REPOS[name](repoDir(name));
    fs.writeFileSync(path.join(home, 'profiles', name + '.toml'), '[modules]\nadapter = "manifest"\nroots = ["src/modules/*"]\n');
    beacon('repo', 'add', repoDir(name));
    console.log('# repo ' + name + ': ' + files + ' files, made and indexed in ' + ((Date.now() - t) / 1000).toFixed(1) + ' s');
  }
  const out = beacon('ui', '--no-open');
  const m = /http:\/\/127\.0\.0\.1:\d+\/\?t=[0-9a-f]+/.exec(out);
  if (!m) throw new Error('no address in: ' + out);
  return {
    root, home, url: m[0], beacon, exe: a.beacon,
    // The repo's address in the page: its common git dir with `/`.
    repo: (name) => encodeURIComponent(repoDir(name).split(path.sep).join('/') + '/.git'),
    dir: repoDir,
    stop,
  };
}

// Headless Edge on about:blank with a fresh profile folder, removed by close().
async function launch(a, o) {
  o = Object.assign({ width: 1600, height: 1000 }, o || {});
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'beacon-edge-'));
  const flags = ['--headless=new', '--disable-extensions', '--user-data-dir=' + dir, '--remote-debugging-port=0', '--no-first-run',
    '--no-default-browser-check', '--disable-background-networking', '--disable-component-update', '--disable-sync',
    '--window-size=' + o.width + ',' + o.height];
  // `scrollbars`: keep the page's scrollbar, for a check of its gutter.
  if (!o.scrollbars) flags.push('--hide-scrollbars');
  if (a.sw || o.sw) flags.push('--use-angle=swiftshader', '--enable-unsafe-swiftshader');
  else if (process.platform === 'win32') flags.push('--use-angle=d3d11', '--enable-gpu', '--ignore-gpu-blocklist');
  flags.push('about:blank');
  // Edge's own temporary files (`Importer_0_4 (N)` folders with copies of the user's IE recovery
  // store, `cv_debug.log`) go inside its profile folder, so removing that removes them.
  const tmp = path.join(dir, 'tmp');
  fs.mkdirSync(tmp);
  const proc = spawn(EDGE, flags, { stdio: 'ignore', env: Object.assign({}, process.env, { TMP: tmp, TEMP: tmp, TMPDIR: tmp }) });
  // However the process ends (a signal, an uncaught rejection), the browser and its folder go
  // with it: its process tree is killed and the folder removed. close() does it the gentle way.
  const drop = () => {
    if (!cleanups.delete(drop)) return;
    try {
      if (process.platform === 'win32') execFileSync('taskkill', ['/PID', String(proc.pid), '/T', '/F'], { stdio: 'ignore' });
      else proc.kill('SIGKILL');
    } catch (e) { /* gone */ }
    removeNow(dir);
  };
  cleanups.add(drop);
  // Every DevTools call still waiting fails when the browser or its socket goes away, so a
  // check that awaits one fails instead of leaving Node with nothing to do (it would exit 0
  // before the summary). `gone` says why, once it went.
  let gone = null;
  const waiting = new Map();
  const fail = (why) => {
    if (!gone) gone = why;
    for (const [i, w] of waiting) { waiting.delete(i); clearTimeout(w.timer); w.rej(new Error(w.method + ': ' + gone)); }
  };
  const exited = new Promise((r) => proc.on('exit', (code) => { fail('the browser exited (' + code + ')'); r(); }));
  let port = null;
  for (let i = 0; i < 150 && !port; i++) {
    await sleep(100);
    try { port = fs.readFileSync(path.join(dir, 'DevToolsActivePort'), 'utf8').split('\n')[0]; } catch (e) { /* not yet */ }
  }
  if (!port) throw new Error('Edge did not start: ' + EDGE);
  const list = await (await fetch('http://127.0.0.1:' + port + '/json/list')).json();
  const ws = new WebSocket(list.find((t) => t.type === 'page').webSocketDebuggerUrl);
  await new Promise((res) => ws.addEventListener('open', res));
  ws.addEventListener('close', () => fail('the DevTools socket closed'));
  ws.addEventListener('error', () => fail('the DevTools socket failed'));
  let id = 0;
  const handlers = [], logs = [];
  ws.addEventListener('message', (ev) => {
    const msg = JSON.parse(ev.data);
    if (msg.id && waiting.has(msg.id)) {
      const { res, rej, timer } = waiting.get(msg.id);
      waiting.delete(msg.id);
      clearTimeout(timer);
      if (msg.error) rej(new Error(JSON.stringify(msg.error))); else res(msg.result);
      return;
    }
    for (const h of handlers) h(msg);
  });
  // A call with no answer in 2 minutes (longer than any check waits for one thing) fails.
  const send = (method, params) => new Promise((res, rej) => {
    if (gone) { rej(new Error(method + ': ' + gone)); return; }
    const i = ++id;
    const timer = setTimeout(() => { if (waiting.delete(i)) rej(new Error(method + ': no answer in 120 s')); }, 120000);
    waiting.set(i, { res, rej, timer, method });
    ws.send(JSON.stringify({ id: i, method, params: params || {} }));
  });
  handlers.push((msg) => {
    if (msg.method === 'Runtime.exceptionThrown') logs.push('exception: ' + (msg.params.exceptionDetails.exception ? msg.params.exceptionDetails.exception.description : msg.params.exceptionDetails.text));
    if (msg.method === 'Runtime.consoleAPICalled' && (msg.params.type === 'error' || msg.params.type === 'warning')) logs.push(msg.params.type + ': ' + msg.params.args.map((x) => x.value !== undefined ? x.value : x.description).join(' '));
  });
  await send('Runtime.enable');
  await send('Page.enable');
  await send('Emulation.setDeviceMetricsOverride', { width: o.width, height: o.height, deviceScaleFactor: o.dpr || 1, mobile: false });
  if (o.reduced) await send('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-reduced-motion', value: 'reduce' }] });
  for (const s of [INSTRUMENT].concat(o.init || [])) await send('Page.addScriptToEvaluateOnNewDocument', { source: s });
  if (a.assets) {
    // The scripts, the stylesheet and the fonts. The page itself still comes from the binary:
    // served from here, its calls to the daemon on the LAN address failed in Edge (2026-11-24).
    const TYPES = { '.css': 'text/css; charset=utf-8', '.js': 'text/javascript; charset=utf-8', '.woff2': 'font/woff2' };
    await send('Fetch.enable', { patterns: ['graph3d.js', 'board.js', 'graph.js', 'app.css', 'app.js', 'fonts/*'].map((f) => ({ urlPattern: '*/' + f })) });
    handlers.push(async (msg) => {
      if (msg.method !== 'Fetch.requestPaused') return;
      const file = path.join(a.assets, new URL(msg.params.request.url).pathname.slice(1));
      await send('Fetch.fulfillRequest', { requestId: msg.params.requestId, responseCode: 200, body: fs.readFileSync(file).toString('base64'),
        responseHeaders: [{ name: 'Content-Type', value: TYPES[path.extname(file)] },
          { name: 'Content-Security-Policy', value: "default-src 'self'; frame-ancestors 'none'" }, { name: 'Cache-Control', value: 'no-store' }] })
        .catch((e) => { if (!gone) throw e; });
    });
  }
  const p = {
    send, logs, dir,
    async go(url) { await send('Page.navigate', { url }); await sleep(300); },
    async eval(expr) {
      const r = await send('Runtime.evaluate', { expression: expr, awaitPromise: true, returnByValue: true });
      if (r.exceptionDetails) throw new Error('eval: ' + (r.exceptionDetails.exception ? r.exceptionDetails.exception.description : r.exceptionDetails.text) + ' in ' + expr.slice(0, 120));
      return r.result.value;
    },
    async waitFor(expr, ms) {
      const end = Date.now() + (ms || 30000);
      while (Date.now() < end) { if (await p.eval(expr)) return true; await sleep(100); }
      throw new Error('timeout waiting for ' + expr.slice(0, 160));
    },
    async shot(file) { const r = await send('Page.captureScreenshot', { format: 'png' }); fs.writeFileSync(file, Buffer.from(r.data, 'base64')); return file; },
    async mouse(type, x, y, extra) { await send('Input.dispatchMouseEvent', Object.assign({ type, x, y, button: 'none', clickCount: 0 }, extra || {})); },
    async key(key, mods) {
      const k = { key, code: CODE[key] || (key.length === 1 ? 'Key' + key.toUpperCase() : key), windowsVirtualKeyCode: VK[key] || (key.length === 1 ? key.toUpperCase().charCodeAt(0) : 0), modifiers: mods || 0 };
      const text = key === 'Enter' ? '\r' : key.length === 1 ? key : undefined;
      await send('Input.dispatchKeyEvent', Object.assign({ type: text ? 'keyDown' : 'rawKeyDown' }, k, text ? { text } : {}));
      await send('Input.dispatchKeyEvent', Object.assign({ type: 'keyUp' }, k));
    },
    async close() {
      try { await send('Browser.close'); } catch (e) { /* gone */ }
      ws.close();
      // Edge's helper processes can hold the profile folder for a while after the browser exits.
      await Promise.race([exited, sleep(5000)]);
      try { proc.kill(); } catch (e) { /* gone */ }
      for (let i = 0; i < 40 && fs.existsSync(dir); i++) {
        try { fs.rmSync(dir, { recursive: true, force: true }); } catch (e) { /* in use */ }
        if (fs.existsSync(dir)) await sleep(500);
      }
      // Left to the exit's clean-up only when the folder could not be removed.
      if (!fs.existsSync(dir)) cleanups.delete(drop);
    },
  };
  return p;
}
const VK = { Enter: 13, Escape: 27, ArrowLeft: 37, ArrowUp: 38, ArrowRight: 39, ArrowDown: 40, Tab: 9, Shift: 16, ' ': 32, ']': 221, '[': 219, '0': 48, '+': 187, '-': 189 };
const CODE = { ' ': 'Space', ']': 'BracketRight', '[': 'BracketLeft', '0': 'Digit0', '+': 'Equal', '-': 'Minus', Shift: 'ShiftLeft' };
const SHIFT = 8;

// Injected before the page's scripts: lets a check hold or replace an API answer, and counts the
// document's listeners, timers and frames independently of the page.
const INSTRUMENT = `(() => {
  const real = window.fetch.bind(window);
  window.__hold = {}; window.__stub = {}; window.__calls = []; window.__inflight = {};
  window.fetch = async (url, opts) => {
    const at = String(url).indexOf('/api/');
    if (at < 0) return real(url, opts);
    const method = String(url).slice(at + 5);
    window.__calls.push(method);
    if (window.__hold[method]) await new Promise((r) => { window.__hold[method].push(r); });
    if (window.__stub[method]) {
      const body = window.__stub[method](JSON.parse(opts.body));
      return new Response(JSON.stringify({ ok: true, result: body }), { status: 200, headers: { 'Content-Type': 'application/json' } });
    }
    window.__inflight[method] = (window.__inflight[method] || 0) + 1;
    try { return await real(url, opts); } finally { window.__inflight[method]--; }
  };
  window.__release = (method) => { const h = window.__hold[method] || []; window.__hold[method] = null; h.forEach((r) => r()); };
  const C = window.__count = { frames: 0, script: 0 };
  const raf = window.requestAnimationFrame.bind(window);
  window.requestAnimationFrame = (f) => raf((t) => { const a = performance.now(); f(t); C.script += performance.now() - a; C.frames++; });
  const add = document.addEventListener.bind(document), rem = document.removeEventListener.bind(document), dl = new Map();
  document.addEventListener = (t, f, o) => { if (o && o.signal) o.signal.addEventListener('abort', () => { const s = dl.get(t); if (s) s.delete(f); }); if (!dl.has(t)) dl.set(t, new Set()); dl.get(t).add(f); return add(t, f, o); };
  document.removeEventListener = (t, f, o) => { const s = dl.get(t); if (s) s.delete(f); return rem(t, f, o); };
  window.__listeners = (t) => (dl.get(t) ? dl.get(t).size : 0);
})();`;

// Page helpers every check uses, bound to one page and one prepared home.
function helpers(p, h) {
  return {
    open: (rest) => p.go(h.url + rest),
    hash: () => p.eval('decodeURIComponent(location.hash)'),
    // Sets the address and waits until a new 3D scene is up.
    async to(hash) {
      const before = await p.eval('(beaconGraph3d.inspect() || { scene: 0 }).scene');
      await p.eval('location.hash = ' + JSON.stringify(hash));
      await p.waitFor('(() => { const s = beaconGraph3d.inspect(); return s && s.scene > ' + before + '; })()', 120000);
    },
    // Waits until the 3D view has finished its opening flight and fade.
    async settle(ms) { await p.waitFor('(() => { const s = window.beaconGraph3d && beaconGraph3d.inspect(); return s && !s.flying && s.fade >= 1; })()', ms || 120000); await sleep(300); },
    click: (sel, text) => p.eval(`(() => { const b = [...document.querySelectorAll(${JSON.stringify(sel)})].find((b) => b.textContent === ${JSON.stringify(text)}); if (!b) throw new Error('no ' + ${JSON.stringify(sel + ' ' + text)}); b.click(); })()`),
    pressed: (sel, text) => p.eval(`(() => { const b = [...document.querySelectorAll(${JSON.stringify(sel)})].find((b) => b.textContent === ${JSON.stringify(text)}); return b ? b.getAttribute('aria-pressed') : null; })()`),
    inspect: (expr) => p.eval('(() => { const s = beaconGraph3d.inspect(); return ' + expr + '; })()'),
    focusCanvas: () => p.eval(`document.querySelector('canvas.g3d').focus()`),
  };
}

// A CPU profile of what `fn` does: wall time, sampled script time and the `n` functions with the
// most self time. For the speed scripts.
async function profile(p, fn, n) {
  await p.send('Profiler.enable');
  await p.send('Profiler.setSamplingInterval', { interval: 200 });
  await p.send('Profiler.start');
  const t0 = Date.now();
  await fn();
  const { profile: prof } = await p.send('Profiler.stop');
  const self = new Map(), byId = new Map(prof.nodes.map((x) => [x.id, x]));
  prof.samples.forEach((id, i) => { const f = byId.get(id).callFrame; const key = (f.functionName || '(anonymous)') + ' ' + f.url.split('/').pop() + ':' + (f.lineNumber + 1); self.set(key, (self.get(key) || 0) + prof.timeDeltas[i] / 1000); });
  const rows = [...self.entries()].filter((r) => !/^\((idle|program)\)/.test(r[0])).sort((x, y) => y[1] - x[1]);
  return { wall_ms: Date.now() - t0, script_ms: Math.round(rows.reduce((t, r) => t + r[1], 0)), top: rows.slice(0, n || 10).map((r) => r[0] + ' ' + r[1].toFixed(1) + ' ms') };
}

// Results: each `ok` prints one line; the process exits non-zero when any failed.
let failed = 0, passed = 0;
function ok(cond, what) {
  console.log((cond ? 'ok   ' : 'FAIL ') + what);
  if (cond) passed++; else failed++;
  return cond;
}
const tally = () => ({ passed, failed });

module.exports = { args, prepare, launch, helpers, profile, ok, tally, sleep, SHIFT };
