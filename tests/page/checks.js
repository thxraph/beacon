'use strict';
// The checks the runner runs, in order. Each: {name, repos, opts (for launch), run(p, x, h)},
// `p` the page, `x` its helpers, `h` the prepared home. Every assertion is an `ok` that can fail.
const fs = require('fs');
const path = require('path');
const { ok, sleep } = require('./lib.js');

// The nodes with a label that have a finite place on the canvas, and the camera distance.
const placed = `(() => { const s = beaconGraph3d.inspect(), lab = s.nodes.filter((n) => n.label);
  return { placed: lab.filter((n) => n.x !== null && isFinite(n.x) && isFinite(n.y)).length, of: lab.length, d: s.distance }; })()`;
const allPlaced = (s) => s.of > 0 && s.placed === s.of && Number.isFinite(s.d);
const EOL = String.fromCharCode(10);

// The full window: whether the drawing box (and its svg, in 2D) is the viewport, the 3D backing
// store against the canvas's box, whether the header shows, and the Full and Lists buttons.
const fullState = `(() => { const r = (s) => { const n = document.querySelector(s); if (!n) return null; const b = n.getBoundingClientRect(); return [b.left, b.top, b.width, b.height].map(Math.round).join(','); };
  const c = document.querySelector('.gcanvas.is3d canvas.g3d'), k = Math.min(2, devicePixelRatio), hd = document.elementFromPoint(innerWidth - 30, 12);
  const b = (t) => { const n = [...document.querySelectorAll('.gbar button')].find((q) => q.textContent === t); return n ? (n.getClientRects().length ? n.getAttribute('aria-pressed') : 'hidden') : null; };
  return { vp: '0,0,' + innerWidth + ',' + innerHeight, box: r('.gcanvas'), svg: r('.gcanvas:not(.is3d) .gsvg'), backing: c ? c.width + 'x' + c.height : null,
    want: c ? Math.round(c.clientWidth * k) + 'x' + Math.round(c.clientHeight * k) : null, header: !!hd && !!hd.closest('header'), full: b('Full'), lists: b('Lists') }; })()`;
// Whether `elementFromPoint` at the centre of the first `sel` with that text (any text when
// null) is that element or inside it: nothing lies over it.
const hits = (sel, text) => `(() => { const n = [...document.querySelectorAll(${JSON.stringify(sel)})].find((q) => ${JSON.stringify(text)} === null || q.textContent === ${JSON.stringify(text)});
  if (!n) return 'no ' + ${JSON.stringify(sel)}; const b = n.getBoundingClientRect(), e = document.elementFromPoint(b.left + b.width / 2, b.top + b.height / 2);
  return n.contains(e) ? true : 'covered by ' + (e ? e.tagName + '.' + e.className : 'nothing'); })()`;
// Where the closed polygon `pts` ([x, y] points) crosses the row y: the leftmost and rightmost.
const across = (pts, y) => {
  const xs = [];
  pts.forEach((a, i) => { const b = pts[(i + 1) % pts.length]; if ((a[1] > y) !== (b[1] > y)) xs.push(a[0] + (y - a[1]) / (b[1] - a[1]) * (b[0] - a[0])); });
  return [Math.min(...xs), Math.max(...xs)];
};
// Whether the point (x, y) is inside the closed polygon `pts`.
const within = (pts, x, y) => {
  let inside = false;
  pts.forEach((a, i) => { const b = pts[(i + 1) % pts.length]; if ((a[1] > y) !== (b[1] > y) && x < a[0] + (y - a[1]) / (b[1] - a[1]) * (b[0] - a[0])) inside = !inside; });
  return inside;
};
// The lowest bottom of what the full window lays over the top of the drawing.
const overBottom = `Math.max(0, ...[...document.querySelectorAll('.gtop, .gtop + p, .goverlay, .gcanvas:not(.is3d) .g3d-note')].map((n) => n.getBoundingClientRect()).filter((r) => r.height).map((r) => r.bottom))`;
// A press and release of the left button at the middle of the bar button with that text.
const press = async (p, text) => {
  const [cx, cy] = await p.eval(`(() => { const r = [...document.querySelectorAll('.gbar button')].find((q) => q.textContent === ${JSON.stringify(text)}).getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; })()`);
  await p.mouse('mousePressed', cx, cy, { button: 'left', clickCount: 1 });
  await p.mouse('mouseReleased', cx, cy, { button: 'left', clickCount: 1 });
};
// Counts the frames on which the header showed, from now until __watchStop().
const watchHeader = `(() => { let on = true; window.__shown = 0; window.__sampled = 0; window.__watchStop = () => { on = false; return { shown: __shown, sampled: __sampled }; };
  const tick = () => { if (!on) return; const e = document.elementFromPoint(innerWidth - 30, 12); if (e && e.closest('header')) __shown++; __sampled++; requestAnimationFrame(tick); };
  requestAnimationFrame(tick); })()`;
// Waits until the lists have slid in (their animation runs late when the page draws slowly).
const slid = `Promise.all([...document.querySelectorAll('aside.gside')].flatMap((n) => n.getAnimations()).map((a) => a.finished)).then(() => true)`;


// The board (decision 0080). `ready`: a board is drawn (its headings are there) for the hash now.
const boardReady = `!!document.querySelector('.gsvg.board .bhead') && !document.querySelector('.gtop + .loading:not(:empty)')`;
// Goes to `hash` and waits for a new board.
async function toBoard(p, hash) {
  await p.eval(`document.querySelectorAll('.gsvg.board').forEach((s) => s.classList.add('old'))`);
  await p.eval('location.hash = ' + JSON.stringify(hash));
  await p.waitFor(`!!document.querySelector('.gsvg.board:not(.old) .bhead')`, 60000);
  await sleep(200);
}
// The cards as {id, label, kind, x, y} (place on the screen), in the answer's order.
const boardCards = `[...document.querySelectorAll('.gsvg.board .bcard')].map((g) => { const r = g.getBoundingClientRect();
  return { id: g.dataset.id, label: g.querySelector('.btitle').textContent, kind: [...g.classList].find((c) => c.startsWith('k-')).slice(2),
    x: Math.round(r.left + r.width / 2), y: Math.round(r.top + r.height / 2), dim: g.classList.contains('dim'), hit: g.classList.contains('hit'),
    match: g.querySelector('.bmatch').textContent, tag: g.querySelector('.btag-g') ? g.querySelector('.btag-g').textContent : null, t: g.getAttribute('transform') }; })`;
// Whether a shown port of the board (decision 0080, Lines) lies under a choice's count label, on the screen.
const portUnderLabel = `(() => { const box = (n) => n.getBoundingClientRect(), labels = [...document.querySelectorAll('.gsvg.board .bcounts rect')].map(box);
  return [...document.querySelectorAll('.gsvg.board .bport')].filter((n) => n.getClientRects().length > 0).map(box)
    .some((q) => labels.some((l) => q.left < l.right && l.left < q.right && q.top < l.bottom && l.top < q.bottom)); })()`;
// The geometry of the board's lines drawn (decision 0080, Lines; audit 49): `inside`, lines with a point
// inside a card (sampled every 2 units, a card's edges, where the ports are, excepted); `slanted`,
// straight pieces neither horizontal nor vertical; `shared`, two lines' horizontal pieces at one
// height overlapping by more than 1 unit; `label`, horizontal pieces across the strip's label; `nan`,
// paths holding NaN or Infinity; `ends`, paths whose last straight piece, under the arrowhead, is not
// horizontal or is shorter than the arrowhead's 5 units (audit 50 WO-1).
const boardGeometry = `(() => { const boxes = [...document.querySelectorAll('.gsvg.board .bcard')].map((g) => { const t = /translate\\(([-\\d.]+),([-\\d.]+)\\)/.exec(g.getAttribute('transform'));
    return [+t[1], +t[2], +t[1] + +g.querySelector('.shape').getAttribute('width'), +t[2] + +g.querySelector('.shape').getAttribute('height'), g.dataset.id]; });
  const paths = [...document.querySelectorAll('.gsvg.board .blink .bline')].filter((q) => getComputedStyle(q.parentNode).display !== 'none'), out = { lines: paths.length, samples: 0, inside: [], slanted: [], shared: [], label: [], nan: 0, ends: [] }, flats = [];
  const strip = [...document.querySelectorAll('.gsvg.board text.dim')].find((t) => t.textContent.startsWith('no line to another card'));
  const sb = strip ? strip.getBBox() : null;
  paths.forEach((q, i) => {
    const d = q.getAttribute('d'), name = q.parentNode.dataset.from + '>' + q.parentNode.dataset.to;
    if (/NaN|Infinity/.test(d)) out.nan++;
    let cur = null, last = null;
    for (const m of d.matchAll(/([MLQ])([^MLQ]*)/g)) {
      const v = m[2].trim().split(/[ ,]+/).map(Number);
      if (m[1] === 'L') {
        const [x, y] = v;
        last = [x - cur[0], y - cur[1]];
        if (Math.abs(x - cur[0]) > 0.05 && Math.abs(y - cur[1]) > 0.05) out.slanted.push(name + ' ' + cur.join(',') + ' to ' + x + ',' + y);
        else if (Math.abs(x - cur[0]) > 0.05) {
          const f = [i, y, Math.min(x, cur[0]), Math.max(x, cur[0]), name];
          flats.push(f);
          if (sb && y >= sb.y && y <= sb.y + sb.height && f[2] < sb.x + sb.width && f[3] > sb.x) out.label.push(name);
        }
      }
      cur = m[1] === 'Q' ? v.slice(2) : v;
    }
    if (!last || Math.abs(last[1]) > 0.05 || Math.abs(last[0]) < 5 - 0.15) out.ends.push(name + (last ? ' ' + last.map((n) => n.toFixed(1)).join(',') : ''));
    const len = q.getTotalLength();
    for (let k = 0; k <= len; k += 2) {
      const pt = q.getPointAtLength(k);
      out.samples++;
      const b = boxes.find((r) => pt.x > r[0] + 0.5 && pt.x < r[2] - 0.5 && pt.y > r[1] + 0.5 && pt.y < r[3] - 0.5);
      if (b) { out.inside.push(name + ' in ' + b[4]); break; }
    }
  });
  for (let a = 0; a < flats.length; a++) {
    for (let b = a + 1; b < flats.length; b++) {
      const p = flats[a], q = flats[b];
      if (p[0] !== q[0] && Math.abs(p[1] - q[1]) < 0.25 && Math.min(p[3], q[3]) - Math.max(p[2], q[2]) > 1) out.shared.push(p[4] + ' and ' + q[4] + ' at ' + p[1]);
    }
  }
  return out; })()`;
// A module level of `n` code cards c0…, `u` Used by and `s` Uses module pills, and `links` as
// `from>to` words (each counted once), as `graph.board` answers it.
function fixedBoard(n, u, s, links) {
  const pill = (id) => ({ id: id, kind: 'module', label: 'm' + id, count: 1, open: { module: 'm' + id }, defines: null, tests_only: false });
  return { worktree: 'C:/w', level: 'module', title: 'core', doc: null, defines: n + ' files', module: 'core', folder: null, direct: false, file: null, with_modules: true,
    inside: Array.from({ length: n }, (_, i) => ({ id: 'c' + i, kind: 'code', label: 'f' + i + '.ts', sub: 'src/core', doc: null, defines: 'defines X', files: null, symbols: 1,
      lines: 10, change: null, changed: null, open: { file: 'src/core/f' + i + '.ts' }, path: 'src/core/f' + i + '.ts', line: 1, front: [], tests: null, tests_only: false, notes: null })),
    used_by: Array.from({ length: u }, (_, i) => pill('u' + i)), uses: Array.from({ length: s }, (_, i) => pill('s' + i)),
    inside_more: 0, used_by_more: 0, uses_more: 0, folded: [], changed: { added: 0, modified: 0, deleted: 0 },
    links: links.split(' ').filter(Boolean).map((w) => ({ from: w.split('>')[0], to: w.split('>')[1], count: 1 })) };
}
// A random module level from `seed` (mulberry32): 1 to 30 cards, 0 to 8 pills a side, about two
// links a card (to cards, some back, and to Uses pills), a few from each Used by pill.
function randomBoard(seed) {
  let t = seed >>> 0;
  const rnd = () => { t = (t + 0x6D2B79F5) >>> 0; let r = Math.imul(t ^ (t >>> 15), 1 | t); r ^= r + Math.imul(r ^ (r >>> 7), 61 | r); return ((r ^ (r >>> 14)) >>> 0) / 4294967296; };
  const n = 1 + Math.floor(rnd() * 30), u = Math.floor(rnd() * 9), s = Math.floor(rnd() * 9), links = new Set();
  for (let i = 0; i < n; i++) {
    for (let k = Math.floor(rnd() * 4); k > 0; k--) {
      const to = s && rnd() < 0.3 ? 's' + Math.floor(rnd() * s) : 'c' + Math.floor(rnd() * n);
      if (to !== 'c' + i) links.add('c' + i + '>' + to);
    }
  }
  for (let i = 0; i < u; i++) for (let k = 1 + Math.floor(rnd() * 4); k > 0; k--) links.add('u' + i + '>c' + Math.floor(rnd() * n));
  return fixedBoard(n, u, s, [...links].join(' '));
}
// Whether the board's geometry (above) is clean.
const cleanLines = (g) => g.lines > 0 && !g.inside.length && !g.slanted.length && !g.shared.length && !g.label.length && !g.nan && !g.ends.length;
const short = (g) => JSON.stringify({ lines: g.lines, samples: g.samples, inside: g.inside.slice(0, 3), slanted: g.slanted.slice(0, 3), shared: g.shared.slice(0, 3), label: g.label.slice(0, 3), nan: g.nan, ends: g.ends.slice(0, 3) });
// A press of the left button `n` times (a double click with 2) at the middle of the card labelled `label`.
async function clickCard(p, label, n) {
  const c = (await p.eval(boardCards)).find((q) => q.label === label);
  if (!c) throw new Error('no card ' + label);
  for (let k = 1; k <= (n || 1); k++) {
    await p.mouse('mousePressed', c.x, c.y, { button: 'left', clickCount: k });
    await p.mouse('mouseReleased', c.x, c.y, { button: 'left', clickCount: k });
  }
}

module.exports = [
  {
    // W1: with reduced motion, choosing a node keeps the camera's distance and the scene drawn.
    name: 'reduced-motion choice',
    opts: { reduced: true },
    async run(p, x, h) {
      await x.open('#graph?repo=' + h.repo('big') + '&level=modules');
      await p.waitFor('!!(window.beaconGraph3d && beaconGraph3d.inspect())');
      await sleep(1500);
      ok(allPlaced(await p.eval(placed)), 'modules level opens with every module placed');
      await p.eval(`document.querySelector('.gside ul.glist button.link').click()`);
      await sleep(400);
      let s = await p.eval(placed);
      ok(allPlaced(s), 'a module chosen in the list: ' + s.placed + ' of ' + s.of + ' placed, distance ' + s.d);
      await x.focusCanvas();
      await p.key(']');
      await sleep(400);
      s = await p.eval(placed);
      ok(allPlaced(s), '] on the modules level: ' + s.placed + ' of ' + s.of + ' placed, distance ' + s.d);
      await x.to('#graph?repo=' + h.repo('big'));
      await sleep(800);
      // On the map a choice flies close, so some nodes are behind the camera: the distance must stay.
      const d0 = (await p.eval(placed)).d;
      await x.focusCanvas();
      await p.key(']');
      await sleep(400);
      s = await p.eval(placed);
      ok(s.placed > 0 && s.d === d0, '] on the map keeps the distance: ' + d0 + ' -> ' + s.d + ', ' + s.placed + ' placed');
      await x.click('.gside button.link', 'core');
      await sleep(400);
      s = await p.eval(placed);
      ok(s.placed > 0 && Number.isFinite(s.d), 'a module chosen in the map list: distance ' + s.d + ', ' + s.placed + ' placed');
    },
  },
  {
    // W2: leaving a level frees it: no document listener of a left view is kept.
    name: 'leaks',
    async run(p, x, h) {
      const R = h.repo('big'), file = '&level=file&target=' + encodeURIComponent('src/modules/core/index.ts');
      const heap = async () => { await p.send('HeapProfiler.collectGarbage'); await sleep(200); await p.send('HeapProfiler.collectGarbage'); return (await p.send('Runtime.getHeapUsage')).usedSize / 1e6; };
      await x.open('#graph?repo=' + R + file);
      await x.settle();
      const l0 = await p.eval(`__listeners('visibilitychange')`);
      let h1 = 0;
      for (let i = 1; i <= 8; i++) {
        await x.to('#graph?repo=' + R + '&v=' + i);
        await x.to('#graph?repo=' + R + '&level=module&target=core&v=' + i);
        await x.to('#graph?repo=' + R + file + '&v=' + i);
        if (i === 2) h1 = await heap();
      }
      const l1 = await p.eval(`__listeners('visibilitychange')`), h2 = await heap();
      ok(l1 === l0, 'visibilitychange listeners after 8 visits of the map and a module level: ' + l0 + ' -> ' + l1);
      ok(h2 - h1 < 6, 'heap from visit 2 to visit 8: ' + h1.toFixed(1) + ' -> ' + h2.toFixed(1) + ' MB');
    },
  },
  {
    // W3: a graph.changed answer that arrives after the view was left changes nothing.
    name: 'late changed answer',
    async run(p, x, h) {
      const R = h.repo('big');
      await x.open('#graph?repo=' + R);
      await x.settle();
      await p.eval(`window.__hold['graph.changed'] = []`);
      await x.click('.goverlay button', 'Changed');
      await sleep(200);
      await p.eval(`location.hash = '#repos'`);
      await sleep(800);
      let before = await x.hash();
      await p.eval(`__release('graph.changed')`);
      await sleep(800);
      let after = await x.hash();
      ok(before === after, 'to Repos: the address stays ' + before + (before === after ? '' : ', not ' + after));
      await x.to('#graph?repo=' + R);
      await x.settle();
      await p.eval(`window.__hold['graph.changed'] = []`);
      await x.click('.goverlay button', 'Changed');
      await sleep(200);
      await x.to('#graph?repo=' + R + '&level=file&target=' + encodeURIComponent('src/modules/core/index.ts'));
      await x.settle();
      before = await x.hash();
      await p.eval(`__release('graph.changed')`);
      await sleep(800);
      after = await x.hash();
      ok(before === after, 'to a file level: the address stays …' + before.slice(-50) + (before === after ? '' : ', not …' + after.slice(-50)));
    },
  },
  {
    // W4: the module level opens with its lines, and an overlay update keeps the Lines choice.
    name: 'module lines',
    async run(p, x, h) {
      const R = h.repo('big');
      await x.open('#graph?repo=' + R + '&level=modules');
      await x.settle();
      ok(await x.pressed('.gbar button', 'Lines') === 'true', 'modules level: Lines pressed');
      await x.to('#graph?repo=' + R + '&level=module&target=core');
      await x.settle();
      ok(await x.pressed('.gbar button', 'Lines') === 'true', 'module level on opening: Lines pressed');
      ok(await x.inspect('s.edgesShown') > 0, 'module level on opening: lines drawn (' + await x.inspect('s.edgesShown') + ')');
      await x.focusCanvas();
      await p.key(']');
      await sleep(500);
      ok(await x.pressed('.gbar button', 'Lines') === 'true', 'after ] (an overlay update): Lines still pressed');
      await x.click('.gbar button', 'Lines');
      await p.key(']');
      await sleep(500);
      ok(await x.pressed('.gbar button', 'Lines') === 'false', 'Lines turned off stays off after ]');
      await x.click('.gbar button', 'Lines');
      await x.to('#graph?repo=' + R);
      await x.settle();
      await x.click('.gbar button', 'Lines');
      await x.click('.gside button.link', 'core');
      await sleep(300);
      ok(await x.pressed('.gbar button', 'Lines') === 'true', 'map: Lines pressed stays pressed after a choice');
    },
  },
  {
    // W5: the overlays come back after a 2D/3D switch on the module level, and the impact's start
    // file is in the address.
    name: 'module overlays after a switch',
    async run(p, x, h) {
      const R = h.repo('big');
      const f = path.join(h.dir('big'), 'src/modules/core/hooks/hooks1.ts'), orig = fs.readFileSync(f);
      fs.appendFileSync(f, '\nexport const touched = 1;\n');
      try {
        await x.open('#graph?repo=' + R + '&level=module&target=core&changed=1');
        await p.waitFor(`[...document.querySelectorAll('.gside h2')].some((h) => /^Changed \\(\\d+\\)/.test(h.textContent))`);
        await x.settle();
        const r1 = await x.inspect('s.ring');
        await x.click('.gbar button', '2D');
        await sleep(300);
        await x.click('.gbar button', '3D');
        await x.settle();
        const r2 = await x.inspect('s.ring');
        ok(r1 > 0 && r1 === r2, 'Changed: rings before and after 2D then 3D: ' + r1 + ', ' + r2);
      } finally { fs.writeFileSync(f, orig); }
      await x.to('#graph?repo=' + R + '&level=module&target=core');
      await x.settle();
      await x.focusCanvas();
      await p.key(']');
      await sleep(400);
      await x.click('.goverlay button', 'Impact');
      await sleep(300);
      const lit1 = await x.inspect('s.lit'), chosen1 = await x.inspect('s.chosen');
      await x.click('.gbar button', '2D');
      await sleep(300);
      await x.click('.gbar button', '3D');
      await x.settle();
      const lit2 = await x.inspect('s.lit'), chosen2 = await x.inspect('s.chosen');
      ok(lit1 > 0 && lit1 === lit2 && chosen1 === chosen2, 'Impact from a picked file after 2D then 3D: lit ' + lit1 + ' -> ' + lit2 + ', chosen ' + chosen1 + ' -> ' + chosen2);
      const hash = await x.hash();
      ok(/[?&]impact=users/.test(hash) && /[?&]file=/.test(hash), 'the address holds the impact and its start file: …' + hash.slice(-80));
      // The address alone gives the same view.
      const panel = () => p.eval(`(() => { const h = [...document.querySelectorAll('.gside h2')].find((x) => x.textContent.startsWith('Impact')); return h ? h.textContent + ': ' + h.closest('section').querySelector('.panel-body p').textContent : 'no Impact panel'; })()`);
      const before = await panel();
      await p.eval('location.reload()');
      await sleep(500);
      await x.settle();
      const after = await panel();
      ok(before === after && /hooks1/.test(after) && (await x.inspect('s.lit')) === lit1, 'reloaded: ' + after.slice(0, 90) + ', lit ' + await x.inspect('s.lit'));
    },
  },
  {
    // The calls of a route that was left are aborted: fast switches leave nothing queued.
    name: 'route switches',
    async run(p, x, h) {
      const R = h.repo('big');
      await x.open('#graph?repo=' + R);
      await x.settle();
      await p.eval(`(async () => { for (let i = 0; i < 40; i++) { location.hash = '#repos'; await new Promise((r) => setTimeout(r, 10)); location.hash = '#graph?repo=${R}&i=' + i; await new Promise((r) => setTimeout(r, 10)); } location.hash = '#repos'; })()`);
      await sleep(300);
      const left = await p.eval(`__inflight['graph.map'] || 0`);
      ok(left === 0, 'graph.map calls still in flight 300 ms after 40 switches ending on Repos: ' + left);
      const t = Date.now();
      await x.to('#graph?repo=' + R + '&again=1');
      ok(Date.now() - t < 8000, 'the map shows ' + (Date.now() - t) + ' ms after going back');
    },
  },
  {
    // W7: the change lists are cut at 200, and a choice does not rebuild the Changed panel.
    name: 'changed panel',
    async run(p, x, h) {
      const R = h.repo('big'), root = h.dir('big');
      const files = require('child_process').execFileSync('git', ['ls-files', 'src/modules'], { cwd: root }).toString().trim().split(EOL).slice(0, 250);
      try {
        for (const f of files) fs.appendFileSync(path.join(root, f), EOL + '// touched' + EOL);
        await x.open('#graph?repo=' + R);
        await x.settle();
        await x.click('.goverlay button', 'Changed');
        await p.waitFor(`[...document.querySelectorAll('.gside h2')].some((h) => /^Changed [(][0-9]/.test(h.textContent))`);
        const st = await p.eval(`(() => { const h = [...document.querySelectorAll('.gside h2')].find((x) => x.textContent.startsWith('Changed')), sec = h.closest('section'); window.__changedHead = h;
          return { rows: sec.querySelector('h3.gsub + ul').children.length, more: [...sec.querySelectorAll('p')].map((q) => q.textContent).find((t) => /more files not listed/.test(t)) || '' }; })()`);
        ok(st.rows === 200 && /^50 more files not listed [(]the page lists the first 200[)][.]$/.test(st.more), 'modified (250): ' + st.rows + ' rows, "' + st.more + '"');
        await x.click('.gside ul.glist button.link', 'auth');
        await sleep(300);
        ok(await p.eval('__changedHead.isConnected'), 'a choice keeps the Changed panel as it was');
        await x.click('.gside ul.glist button.link', 'core');
        await x.click('.goverlay button', 'Impact');
        await sleep(300);
        const more = await p.eval(`(() => { const sec = [...document.querySelectorAll('.gside h2')].find((x) => x.textContent.startsWith('Impact')).closest('section'); return [...sec.querySelectorAll('p')].map((q) => q.textContent).find((t) => /not listed/.test(t)) || ''; })()`);
        ok(/the page lists the first 200/.test(more), 'the cut of the impact list names the page: "' + more + '"');
      } finally {
        require('child_process').execFileSync('git', ['checkout', '--', '.'], { cwd: root });
      }
    },
  },
  {
    // W8: Pause stops the pulses as well as the turn, so the loop sleeps; frames that keep coming
    // slowly make the scene still and say so.
    name: 'still',
    async run(p, x, h) {
      const fps = () => p.eval(`(async () => { const f0 = __count.frames; await new Promise((r) => setTimeout(r, 1500)); return Math.round((__count.frames - f0) / 1.5); })()`);
      await x.open('#graph?repo=' + h.repo('big') + '&level=modules');
      await x.settle();
      ok(await fps() > 10, 'modules level with lines: the pulses run');
      await x.click('.gbar button', 'Pause');
      await sleep(300);
      const f = await fps();
      ok(f === 0, 'Pause pressed: ' + f + ' frames a second');
      await x.click('.gbar button', 'Turn');
    },
  },
  {
    name: 'still when slow',
    // Every frame comes 150 ms after it was asked for, as on a software renderer.
    opts: { init: `(() => { const raf = window.requestAnimationFrame.bind(window); window.requestAnimationFrame = (f) => raf((t0) => setTimeout(() => raf(f), 150)); })();` },
    async run(p, x, h) {
      await x.open('#graph?repo=' + h.repo('big') + '&level=modules');
      await p.waitFor(`((document.querySelector('.g3d-note') || {}).textContent || '').includes('2D')`, 15000);
      ok(true, 'the note says so: ' + await p.eval(`document.querySelector('.g3d-note').textContent`));
      ok(await x.pressed('.gbar button', 'Turn') === 'true', 'the turn is stopped');
      await sleep(500);
      const f0 = await p.eval('__count.frames');
      await sleep(1500);
      ok(await p.eval('__count.frames') === f0, 'no frame while nothing changes');
      await x.click('.gbar button', 'Turn');
      ok(await p.eval(`document.querySelector('.g3d-note').textContent`) === '', 'Turn starts it again and clears the note');
    },
  },
{
    // W11: behind the 3D view the 2D drawing is not built; it is drawn when first shown.
    name: 'lazy 2D',
    async run(p, x, h) {
      const R = h.repo('big');
      for (const rest of ['&level=module&target=core', '&level=file&target=' + encodeURIComponent('src/modules/core/model/model21.ts'), '&level=symbol&target=core_model21']) {
        await x.open('#graph?repo=' + R + rest);
        await x.settle();
        const hidden = await p.eval(`document.querySelectorAll('.gsvg .node').length`);
        await x.click('.gbar button', '2D');
        await p.waitFor(`document.querySelectorAll('.gsvg .node').length > 0`, 5000).catch(() => {});
        const shown = await p.eval(`document.querySelectorAll('.gsvg .node').length`);
        ok(hidden === 0 && shown > 0, rest.split('&')[1] + ': drawn 2D nodes behind 3D ' + hidden + ', after 2D ' + shown);
        await x.click('.gbar button', '3D');
      }
    },
  },
{
    // W12: after a context loss the tab follows the context, whenever the level's answer comes.
    name: 'context loss',
    async run(p, x, h) {
      const R = h.repo('big');
      const st = () => p.eval(`(() => { const b3 = [...document.querySelectorAll('.gbar button')].find((b) => b.textContent === '3D'), s = beaconGraph3d.inspect();
        return { is3d: !!document.querySelector('.gdraw.is3d'), b3: b3 ? !b3.disabled : null, map: !!(s && s.stats), crumbs: document.querySelector('.gcrumbs').textContent }; })()`);
      const lose = () => p.eval(`(window.ext = window.ext || document.querySelector('canvas.g3d').getContext('webgl2').getExtension('WEBGL_lose_context'), ext.loseContext())`);
      await x.open('#graph?repo=' + R + '&level=modules');
      await x.settle();
      await lose();
      await sleep(100);
      await p.eval(`location.hash = '#graph?repo=${R}&level=module&target=auth'`);
      await sleep(1200);
      const lost = await st();
      await p.eval('ext.restoreContext()');
      await sleep(1500);
      const back = await st();
      ok(!lost.is3d && back.is3d && back.b3, 'a level drawn while the context was lost comes back in 3D when it is restored: ' + JSON.stringify(lost) + ' -> ' + JSON.stringify(back));
      await x.to('#graph?repo=' + R);
      await x.settle();
      await p.eval(`window.__hold['graph.modules'] = []`);
      await lose();
      await sleep(2600);
      await p.eval('ext.restoreContext()');
      await sleep(300);
      await p.eval(`__release('graph.modules')`);
      await sleep(2500);
      const s = await st();
      ok(s.is3d && s.map && s.crumbs === 'map', 'the map lost for 2.6 s and restored before its stand-in answer: ' + JSON.stringify(s));
    },
  },
{
    // W13: a file found on the map with ArrowDown and Enter keeps the focus in the search box.
    // W14: Escape clears the choice for good: a 2D/3D switch does not bring it back.
    // W15: on the map drawn in 2D a choice keeps the map's address, so 3D returns to the map.
    name: 'focus and choices',
    async run(p, x, h) {
      const R = h.repo('big');
      await x.open('#graph?repo=' + R);
      await x.settle();
      await p.eval(`(() => { const i = document.getElementById('graph-find'); i.focus(); i.value = 'src/modules/auth/'; i.dispatchEvent(new Event('input')); })()`);
      await p.waitFor(`!document.getElementById('graph-results').hidden && !document.getElementById('graph-results').classList.contains('stale') && document.querySelectorAll('#graph-results button').length > 0`);
      await p.key('ArrowDown');
      await sleep(100);
      await p.key('Enter');
      await sleep(800);
      const f = await p.eval(`document.activeElement.tagName + '#' + document.activeElement.id`);
      ok(f === 'INPUT#graph-find' && await x.inspect('s.chosen') >= 0, 'a file found on the map: chosen ' + await x.inspect('s.chosen') + ', focus on ' + f);
      await x.to('#graph?repo=' + R + '&level=modules');
      await x.settle();
      await x.focusCanvas();
      await p.key(']');
      await sleep(600);
      await p.key('Escape');
      await sleep(200);
      await x.click('.gbar button', '2D');
      await sleep(300);
      await x.click('.gbar button', '3D');
      await x.settle();
      ok(await x.inspect('s.chosen') === -1 && !/target=/.test(await x.hash()), 'after ], Escape, 2D and 3D nothing is chosen: ' + await x.inspect('s.chosen'));
      await x.to('#graph?repo=' + R);
      await x.settle();
      await x.click('.gbar button', '2D');
      await sleep(1500);
      await x.click('.gside ul.glist button.link', 'auth');
      await sleep(300);
      const h1 = await x.hash();
      await x.click('.gbar button', '3D');
      await sleep(1000);
      await x.settle();
      ok(!/level=/.test(h1) && /target=auth/.test(h1) && !!(await x.inspect('s.stats')) && await p.eval(`document.querySelector('.gcrumbs').textContent`) === 'map',
        'a module chosen on the map in 2D: ...' + h1.slice(-30) + ', then 3D shows the map');
    },
  },
  {
    // W16: a key the canvas does not handle does not stop the slow turn.
    name: 'turn after an unhandled key',
    async run(p, x, h) {
      await x.open('#graph?repo=' + h.repo('big') + '&level=modules');
      await x.settle();
      await x.click('.gbar button', 'Lines');
      await x.click('.gbar button', 'Fit');
      await sleep(1500);
      await x.focusCanvas();
      await p.key('x');
      await sleep(5500);
      const f0 = await p.eval('__count.frames');
      await sleep(1000);
      const n = await p.eval('__count.frames') - f0;
      ok(n > 20, 'the turn runs 7 s after Fit and the key x: ' + n + ' frames in a second');
      await x.click('.gbar button', 'Lines');
    },
  },
  {
    // W17: three fingers do nothing.
    name: 'three fingers',
    opts: { width: 900, height: 900 },
    async run(p, x, h) {
      await p.send('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 5 });
      await x.open('#graph?repo=' + h.repo('big') + '&level=modules');
      await x.settle();
      await x.click('.gbar button', 'Pause');
      const touch = (type, pts) => p.send('Input.dispatchTouchEvent', { type, touchPoints: pts.map(([px, py], i) => ({ x: px, y: py, id: i })) });
      const b = await p.eval(`(() => { const r = document.querySelector('canvas.g3d').getBoundingClientRect(); return { x: r.left + r.width / 2, y: r.top + r.height / 2 }; })()`);
      const y0 = await x.inspect('s.yaw');
      await touch('touchStart', [[b.x - 40, b.y], [b.x + 40, b.y], [b.x, b.y + 60]]);
      for (let i = 1; i <= 8; i++) { await touch('touchMove', [[b.x - 40 - i * 8, b.y], [b.x + 40 + i * 8, b.y], [b.x, b.y + 60 + i * 5]]); await sleep(16); }
      await touch('touchEnd', []);
      await sleep(600);
      const y1 = await x.inspect('s.yaw');
      ok(Math.abs(y1 - y0) < 0.5, 'three fingers moved 64 px: yaw ' + y0.toFixed(2) + ' -> ' + y1.toFixed(2));
      await x.click('.gbar button', 'Turn');
    },
  },
  {
    // W18: the view fits again when its box changes before the camera was moved, and follows the
    // device pixel ratio while the loop sleeps.
    name: 'box and pixel ratio',
    // Headless Edge fires no media query change when the emulated pixel ratio changes, so the
    // check sends the change event to the query the page listens to.
    opts: { init: `(() => { const real = window.matchMedia.bind(window); window.matchMedia = (q) => { const m = real(q); if (q.startsWith('(resolution')) window.__ratio = m; return m; }; })();` },
    async run(p, x, h) {
      const R = h.repo('big');
      const inside = () => p.eval(`(() => { const s = beaconGraph3d.inspect(), b = document.querySelector('canvas.g3d').getBoundingClientRect(); const vis = s.nodes.filter((n) => n.x !== null);
        return { inside: vis.filter((n) => n.x >= b.left && n.x <= b.right && n.y >= b.top && n.y <= b.bottom).length, of: vis.length, backing: document.querySelector('canvas.g3d').width }; })()`);
      await x.open('#graph?repo=' + R + '&level=modules');
      await x.settle();
      await p.eval(`location.hash = '#graph?repo=${R}&level=modules&q=1'`);
      await p.waitFor(`(() => { const s = beaconGraph3d.inspect(); return s && s.flying; })()`);
      await p.send('Emulation.setDeviceMetricsOverride', { width: 760, height: 1000, deviceScaleFactor: 1, mobile: false });
      await sleep(2500);
      const a = await inside();
      ok(a.inside === a.of, 'narrowed to 760 px during the opening flight: ' + a.inside + ' of ' + a.of + ' modules inside the canvas');
      await p.send('Emulation.setDeviceMetricsOverride', { width: 1600, height: 1000, deviceScaleFactor: 1, mobile: false });
      await p.send('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-reduced-motion', value: 'reduce' }] });
      await x.to('#graph?repo=' + R + '&level=modules&q=2');
      await sleep(1500);
      const b1 = (await inside()).backing;
      await p.send('Emulation.setDeviceMetricsOverride', { width: 1600, height: 1000, deviceScaleFactor: 2, mobile: false });
      await p.eval(`__ratio.dispatchEvent(new Event('change'))`);
      await sleep(1500);
      const b2 = (await inside()).backing;
      ok(b2 === 2 * b1, 'reduced motion (loop asleep), pixel ratio 1 -> 2: backing store ' + b1 + ' -> ' + b2);
    },
  },
  {
    // W19: the overlays' results are announced, Escape is announced, Shift with an arrow key
    // pans, and the canvas is not an image.
    name: 'announcements and keys',
    async run(p, x, h) {
      const R = h.repo('big');
      await x.open('#graph?repo=' + R);
      await x.settle();
      ok(await p.eval(`document.querySelector('canvas.g3d').getAttribute('role')`) !== 'img', 'the canvas role: ' + await p.eval(`document.querySelector('canvas.g3d').getAttribute('role')`));
      await x.click('.gside ul.glist button.link', 'core');
      await sleep(300);
      await x.click('.goverlay button', 'Impact');
      await sleep(300);
      const st = await p.eval(`[...document.querySelectorAll('#app [role=status]')].map((n) => n.textContent).join(' | ')`);
      ok(/Impact: [0-9,]+ files depend on module core/.test(st), 'after Impact a status line says: ' + st);
      await x.click('.goverlay button', 'Impact');
      await x.focusCanvas();
      await p.key('Escape');
      await sleep(200);
      ok(await p.eval(`document.querySelector('.g3d-live').textContent`) === 'Nothing chosen', 'after Escape the live region says: ' + await p.eval(`document.querySelector('.g3d-live').textContent`));
      // Stops the turn; on software GL the view may have gone still by itself (`Turn` shown).
      const paused = await x.pressed('.gbar button', 'Pause') !== null;
      if (paused) await x.click('.gbar button', 'Pause');
      const n0 = await p.eval(`beaconGraph3d.inspect().groups[0].x`), yaw0 = await x.inspect('s.yaw');
      await p.key('ArrowLeft', 8);
      await sleep(300);
      const n1 = await p.eval(`beaconGraph3d.inspect().groups[0].x`);
      ok(n1 - n0 > 30 && n1 - n0 < 130 && await x.inspect('s.yaw') === yaw0, 'Shift with ArrowLeft pans the scene right (80 px at the depth of the camera target): ' + n0.toFixed(0) + ' -> ' + n1.toFixed(0));
      if (paused) await x.click('.gbar button', 'Turn');
    },
  },
  {
    // W20: the impact sentences; W21: the map's legend and long names.
    name: 'sentences and names',
    async run(p, x, h) {
      const R = h.repo('small');
      const map = (mods, files, edges) => `({ worktree: 'w', modules: ${JSON.stringify(mods)}.map((m) => Object.assign({ kind: null, files: 1, symbols: 3 }, m)), edges: ${JSON.stringify(edges || [])}, unassigned: 0,
        files: ${JSON.stringify(files)}.map((f) => Object.assign({ module: null, kind: 'code', symbols: 2, in: 0, out: 0 }, f)), links: [], more: 0 })`;
      const impactText = () => p.eval(`(() => { const hh = [...document.querySelectorAll('.gside h2')].find((q) => q.textContent.startsWith('Impact')); return hh ? hh.closest('section').textContent : ''; })()`);
      await x.open('#overview');
      await sleep(500);
      await p.eval(`window.__stub['graph.map'] = () => ${map([{ name: 'm0', files: 0 }, { name: 'm1' }], [{ path: 'm1/a.ts', module: 1 }, { path: 'loose.ts' }])}`);
      await x.to('#graph?repo=' + R + '&target=m0&impact=users');
      await sleep(500);
      let t = await impactText();
      ok(/module m0 has no file here/.test(t), 'a module with no file on the map: ' + t);
      await x.to('#graph?repo=' + R + '&target=' + encodeURIComponent('no module') + '&impact=users');
      await sleep(500);
      t = await impactText();
      ok(/the files in no module/.test(t) && !/module no module/.test(t), 'the files in no module: ' + t);
      const long = 'x'.repeat(300);
      const kinds = ['a1', 'a2', 'a3', 'a4', 'a5', 'a6', 'k' + long];
      await p.eval(`window.__stub['graph.map'] = () => ${map(kinds.map((k, i) => ({ name: i ? 'm' + i : long, kind: k })), kinds.map((k, i) => ({ path: 'm' + i + '/a.ts', module: i })))}`);
      await x.to('#graph?repo=' + R + '&q=evil');
      await sleep(800);
      const st = await p.eval(`(() => ({ keys: [...document.querySelectorAll('.gdraw .legend > span:not([hidden])')].filter((s) => s.querySelector('.swatch')).map((s) => s.textContent).filter((t) => !/file|hop|chosen/.test(t)),
        wide: document.documentElement.scrollWidth > document.documentElement.clientWidth, label: Math.max(...beaconGraph3d.inspect().groups.map((g) => (g.label || '').length)) }))()`);
      ok(st.keys.length === 6 && st.keys[5] === 'other kinds, no kind', 'seven kinds give six legend entries: ' + st.keys.map((k) => k.slice(0, 12)).join(', '));
      ok(!st.wide, 'a 300-character kind does not widen the page');
      ok(st.label <= 26, 'a 300-character module name is clipped on its shell: ' + st.label + ' characters');
    },
  },
{
    // W22f: the map's chosen module panel is the module graph's, with the declared words: its
    // card at the top of the column and its Depends on and Used by lists.
    name: 'map module panel',
    async run(p, x, h) {
      const R = h.repo('big');
      const panelText = () => p.eval(`[...document.querySelectorAll('.gside section')].filter((q) => /^(core|Depends on|Used by)/.test(q.querySelector('h2').textContent)).map((q) => q.textContent).join(' / ')`);
      await x.open('#graph?repo=' + R + '&level=modules&target=core');
      await x.settle();
      const onModules = await panelText();
      await x.to('#graph?repo=' + R + '&target=core');
      await x.settle();
      const onMap = await panelText();
      ok(/, declared/.test(onMap) && onMap.replace(/ [^ ]+ [0-9,]+ files? on the map/, '') === onModules, 'the map panel of core is the module graph one: ' + onMap.slice(0, 120) + (onMap.replace(/ [^ ]+ [0-9,]+ files? on the map/, '') === onModules ? '' : ' / ' + onModules.slice(0, 120)));
    },
  },
  {
    // A group's shell is drawn where inspect() says its outline is, the outline picking takes: on
    // the row through its centre, at the outline's crossings. (The shader once drew the shell
    // nearer the camera, so larger and pushed away from the middle of the view.)
    name: 'shell outline',
    async run(p, x, h) {
      await x.open('#overview');
      await sleep(500);
      await p.eval(`window.__stub['graph.map'] = () => ({ worktree: 'w', modules: [{ name: 'm0', kind: null, files: 1, symbols: 3 }], edges: [], unassigned: 0,
        files: [{ path: 'm0/a.ts', module: 0, kind: 'code', symbols: 2, in: 0, out: 0 }], links: [], more: 0 })`);
      await x.to('#graph?repo=' + h.repo('small'));
      await x.settle();
      await x.click('.gbar button', 'Pause');
      // Away from the middle of the view, where a shell drawn at another depth is also displaced.
      await x.focusCanvas();
      for (let i = 0; i < 2; i++) await p.key('ArrowLeft', 8);
      await sleep(300);
      const s = (await x.inspect('s.groups'))[0], f = (await x.inspect('s.nodes'))[0];
      // The layout once put a module's only file at 0.64 of the radius from the middle.
      ok(Math.hypot(f.x - s.x, f.y - s.y) <= 2, 'the only file of a module is in the middle of its shell: ' + Math.hypot(f.x - s.x, f.y - s.y).toFixed(0) + ' px away, radius ' + s.r.toFixed(0));
      const png = (await p.send('Page.captureScreenshot', { format: 'png' })).data;
      // The first and last pixel of the row lit above the page beside the shell, inside the
      // canvas's focus ring (the scan reaches the canvas's edge since the lists' column is wider);
      // the median of five rows, so a star on one of them does not count.
      const [left, right] = await p.eval(`(async () => {
        const bmp = await createImageBitmap(new Blob([Uint8Array.from(atob('${png}'), (c) => c.charCodeAt(0))], { type: 'image/png' }));
        const g = new OffscreenCanvas(bmp.width, bmp.height).getContext('2d');
        g.drawImage(bmp, 0, 0);
        const box = document.querySelector('canvas.g3d').getBoundingClientRect();
        const x0 = Math.max(Math.ceil(box.left) + 4, ${Math.round(s.x - 1.2 * s.r)}), w = Math.min(Math.floor(box.right) - 4, ${Math.round(s.x + 1.2 * s.r)}) - x0, ends = [[], []];
        for (let dy = -4; dy <= 4; dy += 2) {
          const d = g.getImageData(x0, ${Math.round(s.y)} + dy, w, 1).data, lum = (i) => d[i * 4] + d[i * 4 + 1] + d[i * 4 + 2];
          const lit = [...Array(w).keys()].filter((i) => lum(i) > lum(0) + 45);
          ends[0].push(x0 + lit[0]); ends[1].push(x0 + lit[lit.length - 1]);
        }
        return ends.map((e) => e.sort((a, b) => a - b)[2]);
      })()`);
      const [eL, eR] = across(s.outline, s.y);
      ok(Math.abs(left - eL) <= 3 && Math.abs(right - eR) <= 3,
        'a shell is drawn where inspect() puts its outline: drawn at ' + left + ' and ' + right + ' px, outline at ' + eL.toFixed(0) + ' and ' + eR.toFixed(0) + ', centre ' + s.x.toFixed(0));
    },
  },
  {
    // The drawing fills the window and stays so while moving between levels; the lists come over
    // it on demand; leaving the tab gives the page back.
    name: 'full window',
    async run(p, x, h) {
      const R = h.repo('big');
      const st = () => p.eval(fullState);
      const scroll = () => p.eval(`(() => { scrollTo(0, 400); const y = scrollY; scrollTo(0, 0); return y; })()`);
      const page = () => p.eval(`(() => { const c = getComputedStyle(document.documentElement); return c.overflowY + ' ' + c.scrollbarGutter; })()`);
      await x.open('#graph?repo=' + R);
      await x.settle();
      let s = await st();
      const scrolled = await scroll(), page0 = await page();
      ok(s.full === 'false' && s.lists === 'hidden' && s.header && s.box !== s.vp && scrolled === 0, 'normal layout: ' + JSON.stringify(s) + ', the page (as tall as the window) scrolls ' + scrolled + ' px');
      await x.click('.gbar button', 'Full');
      await sleep(500);
      s = await st();
      ok(s.full === 'true' && s.box === s.vp && s.backing === s.want && !s.header, 'Full: box ' + s.box + ' for viewport ' + s.vp + ', backing ' + s.backing + ' for ' + s.want + ', header shown ' + s.header);
      ok(await p.eval(`!!([...document.querySelectorAll('.gbar button')].find((q) => q.textContent === 'Full') || {}).title`), 'the Full button has a title');
      for (const [sel, text] of [['.gbar button', 'Full'], ['.gcrumbs a', null], ['#graph-find', null], ['.goverlay button', 'Impact'], ['.gbar button', 'Fit']]) {
        const hit = await p.eval(hits(sel, text));
        ok(hit === true, 'in the full window nothing lies over ' + sel + (text ? ' ' + text : '') + (hit === true ? '' : ': ' + hit));
      }
      ok(await scroll() === 0 && await page() !== page0, 'in the full window the page does not scroll: ' + await page());
      // G2 of the fourth audit: the covered header is out of the tab order.
      await p.eval(`document.getElementById('graph-repo').focus()`);
      await p.key('Tab', 8);
      const back = await p.eval(`(() => { const a = document.activeElement; return (a && a.closest('header') ? 'header ' : '') + (a ? a.tagName + '.' + a.className : 'nothing'); })()`);
      ok(await p.eval(`document.querySelector('body > header').inert`) && !/^header/.test(back), 'Shift+Tab from the repo picker does not reach the covered header: focus on ' + back);
      // G3 of the fourth audit: with the lists closed the overlays' status line is still rendered,
      // so it is announced.
      await x.focusCanvas();
      await p.key(']');
      await sleep(500);
      await x.click('.goverlay button', 'Impact');
      await sleep(300);
      const said = await p.eval(`(() => { const s = document.querySelector('.gstatus'); return { text: s.textContent, shown: s.checkVisibility(), lists: !!s.closest('.gside') }; })()`);
      ok(/^Impact: /.test(said.text) && said.shown && !said.lists, 'the overlays\' status line is rendered with the lists closed: ' + JSON.stringify(said));
      await x.click('.goverlay button', 'Impact');
      // A move by the address, with its answer held so the loading line shows meanwhile.
      await p.eval(watchHeader);
      await p.eval(`window.__hold['graph.modules'] = []`);
      await p.eval(`location.hash = '#graph?repo=${R}&level=modules'`);
      await sleep(700);
      const loading = await p.eval(hits('#app .loading', null));
      await p.eval(`__release('graph.modules')`);
      await x.settle();
      let w = await p.eval('__watchStop()');
      s = await st();
      ok(loading === true, 'while the answer is on its way the loading line shows in the full window' + (loading === true ? '' : ': ' + loading));
      ok(s.full === 'true' && s.box === s.vp && w.shown === 0 && w.sampled > 10, 'moved by the address: Full ' + s.full + ', box ' + s.box + ', header shown on ' + w.shown + ' of ' + w.sampled + ' frames');
      // A move from the drawing (] and Enter) keeps the focus there.
      await x.focusCanvas();
      await p.key(']');
      await sleep(600);
      const before = await x.inspect('s.scene');
      await p.eval(watchHeader);
      await p.key('Enter');
      await p.waitFor(`beaconGraph3d.inspect() && beaconGraph3d.inspect().scene > ${before}`);
      await x.settle();
      w = await p.eval('__watchStop()');
      s = await st();
      const focus = await p.eval(`document.activeElement.tagName + '.' + document.activeElement.className`);
      ok(s.full === 'true' && s.box === s.vp && s.backing === s.want && w.shown === 0 && /level=module&/.test(await x.hash()) && /^CANVAS/.test(focus),
        'Enter in the drawing opens the module: Full ' + s.full + ', box ' + s.box + ', header shown on ' + w.shown + ' of ' + w.sampled + ' frames, focus on ' + focus);
      // The lists over the right edge; the drawing keeps its size.
      await x.click('.gbar button', 'Lists');
      await sleep(300);
      await p.eval(slid);
      s = await st();
      const side = await p.eval(`(() => { const b = document.querySelector('aside.gside').getBoundingClientRect(); return [b.left, b.top, b.right, b.bottom].map(Math.round).join(','); })()`);
      ok(s.lists === 'true' && side === (1600 - 360) + ',0,1600,1000' && s.box === s.vp, 'Lists: the lists, as wide as the column, at ' + side + ', box ' + s.box);
      for (const [sel, text] of [['.gbar button', 'Full'], ['.gbar button', 'Lists'], ['#graph-find', null], ['.gside h2', null]]) {
        const hit = await p.eval(hits(sel, text));
        ok(hit === true, 'with the lists open nothing lies over ' + sel + (text ? ' ' + text : '') + (hit === true ? '' : ': ' + hit));
      }
      await x.to('#graph?repo=' + R + '&level=file&target=' + encodeURIComponent('src/modules/core/index.ts'));
      await x.settle();
      s = await st();
      ok(s.full === 'true' && s.lists === 'true' && s.box === s.vp, 'the lists stay open across a move: ' + JSON.stringify(s));
      await x.click('.gbar button', 'Lists');
      // F in the drawing toggles, held down only once (G6 of the fourth audit: a press and three
      // repeats); F in the search box is typed.
      await x.focusCanvas();
      const F = { key: 'f', code: 'KeyF', windowsVirtualKeyCode: 70 };
      for (let i = 0; i < 4; i++) await p.send('Input.dispatchKeyEvent', Object.assign({ type: 'keyDown', text: 'f', autoRepeat: i > 0 }, F));
      await p.send('Input.dispatchKeyEvent', Object.assign({ type: 'keyUp' }, F));
      await sleep(400);
      const off = await st();
      await p.key('f');
      await sleep(400);
      s = await st();
      ok(off.full === 'false' && off.header && s.full === 'true' && s.box === s.vp && s.backing === s.want, 'F held in the drawing, then F: Full ' + off.full + ' then ' + s.full + ', backing ' + s.backing);
      await p.eval(`document.getElementById('graph-find').focus()`);
      await p.key('f');
      await sleep(400);
      s = await st();
      ok(s.full === 'true' && await p.eval(`document.getElementById('graph-find').value`) === 'f', 'F typed in the search box stays in it: Full ' + s.full);
      await p.eval(`(() => { const i = document.getElementById('graph-find'); i.value = ''; i.dispatchEvent(new Event('input')); i.blur(); })()`);
      // G9 of the fourth audit: F on a control inside the drawing box (Fit, in the bar) reaches the
      // key handler, so only its test of the target keeps the window.
      await p.eval(`[...document.querySelectorAll('.gbar button')].find((q) => q.textContent === 'Fit').focus()`);
      await p.key('f');
      await sleep(400);
      s = await st();
      ok(s.full === 'true', 'F on the Fit button leaves the full window on: Full ' + s.full);
      // Escape clears a choice and stays in the full window.
      await x.focusCanvas();
      await p.key(']');
      await sleep(500);
      const chosen = await x.inspect('s.chosen');
      await p.key('Escape');
      await sleep(300);
      s = await st();
      ok(chosen >= 0 && await x.inspect('s.chosen') === -1 && s.full === 'true' && s.box === s.vp, 'Escape with a node chosen: chosen ' + chosen + ' -> ' + await x.inspect('s.chosen') + ', Full ' + s.full);
      // In 2D the svg fills the window.
      await x.click('.gbar button', '2D');
      await p.waitFor(`document.querySelectorAll('.gsvg .node').length > 0`, 5000).catch(() => {});
      await sleep(300);
      s = await st();
      ok(s.full === 'true' && s.svg === s.vp, '2D in the full window: svg ' + s.svg + ' for ' + s.vp);
      await x.click('.gbar button', '3D');
      await x.settle();
      // Leaving the tab gives the page back; coming back shows the normal layout.
      await p.eval(`location.hash = '#overview'`);
      await sleep(800);
      const left = await page();
      ok(await p.eval(`!!document.elementFromPoint(innerWidth - 30, 12).closest('header') && !document.querySelector('body > header').inert`) && left === page0, 'to Overview: the header shows and is not inert, the page scrolls as before (' + left + ')');
      await x.to('#graph?repo=' + R);
      await x.settle();
      s = await st();
      const again = await scroll();
      ok(s.full === 'false' && s.header && s.box !== s.vp && s.lists === 'hidden' && again === scrolled, 'back to the Graph tab: ' + JSON.stringify(s) + ', the page scrolls ' + again + ' px');
    },
  },
  {
    // Under 1,000 px the full window works the same; a move to a level with nothing to draw ends
    // it. With the scrollbar kept, the page's gutter must not be left as a strip beside the box.
    // With reduced motion the loop sleeps, and the scene must still follow the box.
    name: 'full window narrow',
    opts: { width: 900, height: 700, scrollbars: true, reduced: true },
    async run(p, x, h) {
      const R = h.repo('big');
      const st = () => p.eval(fullState);
      const gutter = () => p.eval('innerWidth - document.documentElement.clientWidth');
      await x.open('#graph?repo=' + R + '&level=modules');
      await x.settle();
      await sleep(500);
      const g0 = await gutter(), asleep = !await x.inspect('s.running');
      await x.click('.gbar button', 'Full');
      await sleep(500);
      let s = await st();
      ok(asleep && s.full === 'true' && s.box === s.vp && s.backing === s.want && !s.header && await gutter() === 0,
        'Full at 900 px, the loop asleep (' + asleep + '): box ' + s.box + ' for ' + s.vp + ', backing ' + s.backing + ' for ' + s.want + ', gutter ' + g0 + ' -> ' + await gutter() + ' px');
      await x.click('.gbar button', 'Full');
      await sleep(500);
      s = await st();
      ok(g0 > 0 && await gutter() === g0 && s.full === 'false' && s.header, 'Full again: the header and the gutter (' + await gutter() + ' px) are back');
      await x.click('.gbar button', 'Full');
      await sleep(300);
      await x.click('.gbar button', 'Lists');
      await sleep(300);
      await p.eval(slid);
      const side = await p.eval(`(() => { const b = document.querySelector('aside.gside').getBoundingClientRect(); return [b.left, b.top, b.right, b.bottom].map(Math.round).join(','); })()`);
      const hit = await p.eval(hits('.gbar button', 'Full'));
      ok(side === '540,0,900,700' && hit === true, 'Lists at 900 px: the lists at ' + side + ', Full ' + (hit === true ? 'free' : hit));
      await p.eval(`window.__stub['graph.module'] = () => ({ worktree: 'w', module: { name: 'core', kind: null, files: 3, symbols: 9 }, files: [], links: [], outside: [], more: 0 })`);
      await p.eval(`location.hash = '#graph?repo=${R}&level=module&target=core'`);
      await sleep(1000);
      s = await st();
      const shown = await p.eval(hits('.gwide p', null));
      ok(s.full === null && s.header && shown === true && await p.eval(`document.documentElement.className`) === '', 'a level with nothing to draw ends the full window: ' + JSON.stringify(s) + ', its sentence ' + (shown === true ? 'shown' : shown));
    },
  },
  {
    // G7 of the fourth audit: in the full window the fit keeps the drawing clear of the top row
    // and what sits under it, in 3D (at 1000 by 560 px) and in 2D (at 640 by 700 px, where the
    // module graph once had its top node under it).
    name: 'full window fit',
    opts: { width: 1000, height: 560 },
    async run(p, x, h) {
      await x.open('#graph?repo=' + h.repo('big') + '&level=modules');
      await x.settle();
      await x.click('.gbar button', 'Full');
      await sleep(600);
      await x.settle();
      const top3 = await p.eval(`Math.min(...beaconGraph3d.inspect().nodes.filter((n) => n.x !== null && n.r > 0).map((n) => n.y - n.r))`), over3 = await p.eval(overBottom);
      ok(over3 > 40 && top3 >= over3 - 2, '3D: the highest node reaches ' + top3.toFixed(0) + ' px, the top row and what is under it ' + over3.toFixed(0) + ' px');
      await x.click('.gbar button', '2D');
      await p.waitFor(`document.querySelectorAll('.gsvg .node').length > 0`, 5000);
      const was = await p.eval(`document.querySelector('.gsvg > g').getAttribute('transform')`);
      await p.send('Emulation.setDeviceMetricsOverride', { width: 640, height: 700, deviceScaleFactor: 1, mobile: false });
      await p.waitFor(`document.querySelector('.gsvg > g').getAttribute('transform') !== ${JSON.stringify(was)}`, 5000);
      await sleep(300);
      const top2 = await p.eval(`Math.min(...[...document.querySelectorAll('.gsvg .node .shape')].map((n) => n.getBoundingClientRect().top))`), over2 = await p.eval(overBottom);
      ok(over2 > 40 && top2 >= over2 - 2, '2D: the highest node reaches ' + top2.toFixed(0) + ' px, the top row and what is under it ' + over2.toFixed(0) + ' px');
      await x.click('.gbar button', 'Fit');
      await sleep(300);
      const fit2 = await p.eval(`Math.min(...[...document.querySelectorAll('.gsvg .node .shape')].map((n) => n.getBoundingClientRect().top))`);
      ok(Math.abs(fit2 - top2) < 1, '2D: Fit gives the same view: ' + fit2.toFixed(0) + ' px');
      await x.click('.gbar button', '3D');
    },
  },
  {
    // G1, G4, G5 and G10 of the fourth audit: the full window with the lists open at 640, 600, 400
    // and 320 px (a phone, a high zoom). The bar stays on screen with nothing over it, the lists
    // are readable, the breadcrumb never breaks inside a part, and the 3D note (as a slow browser
    // gets it) keeps its width clear of the bar. At 320 px a real click on Lists closes them and
    // one on Full gives the page back.
    name: 'full window small',
    opts: { width: 640, height: 700 },
    async run(p, x, h) {
      const R = h.repo('big');
      await x.open('#graph?repo=' + R + '&level=file&target=' + encodeURIComponent('src/modules/core/index.ts'));
      await x.settle();
      await x.click('.gbar button', 'Full');
      await sleep(300);
      await x.click('.gbar button', 'Lists');
      await p.eval(slid);
      await p.eval(`document.querySelector('.g3d-note').textContent = '3D draws slowly in this browser, so the scene stays still until you move it (Turn starts it again). The 2D button shows the flat drawing.'`);
      const look = `(() => { const W = innerWidth, H = innerHeight, box = (n) => n.getBoundingClientRect();
        const free = (n) => { const b = box(n), e = document.elementFromPoint(b.left + b.width / 2, b.top + b.height / 2); return n.contains(e); };
        const seen = (b) => b.left >= 0 && b.top >= 0 && b.right <= W && b.bottom <= H;
        const meet = (a, b) => a.top < b.bottom && b.top < a.bottom && a.left < b.right && b.left < a.right;
        const bar = [...document.querySelectorAll('.gbar button')].filter((q) => q.getClientRects().length);
        const side = document.querySelector('.gside'), h2 = side.querySelector('h2'), top = document.querySelector('.gtop');
        const note = document.querySelector('.g3d-note'), nb = box(note);
        return { bar: bar.length, badBar: bar.filter((q) => !seen(box(q)) || !free(q)).map((q) => q.textContent), lists: seen(box(side)) && free(h2),
          find: free(document.getElementById('graph-find')), picker: free(document.getElementById('graph-repo')),
          crumbs: [...document.querySelectorAll('.gcrumbs a')].filter((a) => a.getClientRects().length > 1 || !free(a)).map((a) => a.textContent), over: top.scrollWidth - top.clientWidth,
          note: [nb.left, nb.top, nb.width, nb.height].map(Math.round).join(','), noteOk: seen(nb) && free(note) && note.scrollHeight <= note.clientHeight + 1 && nb.width >= Math.min(300, W - 16) && !bar.some((q) => meet(box(q), nb)) }; })()`;
      for (const W of [640, 600, 400, 320]) {
        await p.send('Emulation.setDeviceMetricsOverride', { width: W, height: 700, deviceScaleFactor: 1, mobile: false });
        await sleep(500);
        const s = await p.eval(look);
        ok(s.bar >= 7 && !s.badBar.length, W + ' px, lists open: every bar button on screen and free' + (s.badBar.length ? ', not: ' + s.badBar.join(' ') : ''));
        ok(s.lists && s.find && s.picker && !s.crumbs.length && s.over <= 0, W + ' px, lists open: the lists, the picker, the search box and the breadcrumb readable: ' + JSON.stringify(s));
        ok(s.noteOk, W + ' px, lists open: the 3D note is clear of the bar and wide enough: ' + s.note);
      }
      // The search results hang over the lists.
      await p.eval(`(() => { const i = document.getElementById('graph-find'); i.focus(); i.value = 'core'; i.dispatchEvent(new Event('input')); })()`);
      await p.waitFor(`(() => { const r = document.getElementById('graph-results'); return !r.hidden && !r.classList.contains('stale') && !!r.querySelector('button'); })()`, 10000);
      const result = await p.eval(hits('#graph-results button', null));
      ok(result === true, '320 px, lists open: nothing lies over the search results' + (result === true ? '' : ': ' + result));
      await p.eval(`(() => { const i = document.getElementById('graph-find'); i.value = ''; i.dispatchEvent(new Event('input')); i.blur(); })()`);
      await press(p, 'Lists');
      await sleep(300);
      let st = await p.eval(fullState);
      ok(st.lists === 'false' && await p.eval(`!document.querySelector('.gside').getClientRects().length`), '320 px: a click on Lists closes the lists: ' + st.lists);
      await press(p, 'Lists');
      await sleep(300);
      await press(p, 'Full');
      await sleep(500);
      st = await p.eval(fullState);
      ok(st.full === 'false' && await p.eval(`!document.documentElement.classList.contains('gfull')`), '320 px, lists open: a click on Full gives the page back: ' + st.full);
    },
  },
  {
    // The Graph revision (decision 0052, 2026-11-24): on a wide window the tab is the window's
    // height and the page does not scroll, the lists scroll on their own under the chosen thing,
    // which stays put; a long list filters, folds and sorts; a row and its node light each other;
    // the handle sets the column's width and the page remembers it; `?` shows how to read the
    // drawing; Full and Lists still work. Under 1,000 px the page scrolls instead.
    name: 'lists column',
    opts: { scrollbars: true },
    async run(p, x, h) {
      const R = h.repo('big');
      const layout = `(() => { const s = document.querySelector('.gscroll'), pin = document.querySelector('.gpin'), d = document.documentElement;
        scrollTo(0, 400); const y = scrollY; scrollTo(0, 0);
        return { page: d.scrollHeight - innerHeight, scrolled: y, overflow: getComputedStyle(s).overflowY, sh: s.scrollHeight, ch: s.clientHeight,
          pin: Math.round(pin.getBoundingClientRect().top), side: Math.round(document.querySelector('aside.gside').getBoundingClientRect().width),
          sideBottom: Math.round(document.querySelector('aside.gside').getBoundingClientRect().bottom), canvas: Math.round(document.querySelector('.gcanvas').getBoundingClientRect().height) }; })()`;
      await x.open('#graph?repo=' + R + '&level=module&target=core');
      await x.settle();
      let s = await p.eval(layout);
      ok(s.page === 0 && s.scrolled === 0 && s.sideBottom <= 1000, 'wide window: the page is as tall as the window and does not scroll: ' + JSON.stringify(s));
      ok(s.overflow === 'auto' && s.sh > s.ch + 100, 'the module\'s lists scroll on their own: ' + s.sh + ' px in ' + s.ch + ' px, overflow ' + s.overflow);
      await p.eval(`document.querySelector('.gscroll').scrollTop = 800`);
      await sleep(200);
      const after = await p.eval(layout);
      const head = await p.eval(`(() => { const s = document.querySelector('.gscroll').getBoundingClientRect(), b = document.querySelector('.glsec .ghead-bar').getBoundingClientRect(); return Math.round(b.top - s.top); })()`);
      ok(after.pin === s.pin && await p.eval(`document.querySelector('.gscroll').scrollTop`) > 0 && head === 0, 'scrolled 800 px: the chosen module stays at ' + after.pin + ' px, the Files header stays at the top (' + head + ' px)');
      // The filter narrows the list and marks the match.
      const files = `(() => { const sec = [...document.querySelectorAll('.glsec')].find((q) => /^Files/.test(q.querySelector('h2').textContent));
        return { rows: sec.querySelectorAll('li[data-key]').length, marks: sec.querySelectorAll('li mark').length, count: sec.querySelector('.gcount').textContent,
          shut: sec.classList.contains('shut'), list: !!sec.querySelector('ul.glist').getClientRects().length, expanded: sec.querySelector('button.gfold').getAttribute('aria-expanded') }; })()`;
      const before = await p.eval(files);
      await p.eval(`(() => { const i = document.querySelector('input.gfilter'); i.value = 'hooks1'; i.dispatchEvent(new Event('input')); })()`);
      let f = await p.eval(files);
      ok(before.rows === 135 && f.rows > 0 && f.rows < 20 && f.marks === f.rows && /^\d+ of 135$/.test(f.count), 'the filter: ' + before.rows + ' rows, then ' + f.rows + ' with ' + f.marks + ' marks, count ' + f.count);
      await p.eval(`(() => { const i = document.querySelector('input.gfilter'); i.value = ''; i.dispatchEvent(new Event('input')); })()`);
      // The order: most imported first, then A to Z.
      const order = `[...[...document.querySelectorAll('.glsec')].find((q) => /^Files/.test(q.querySelector('h2').textContent)).querySelectorAll('li[data-key]')].map((li) => li.querySelector('button').textContent)`;
      const byImports = await p.eval(order);
      await p.eval(`(() => { const s = document.querySelector('select.gsort'); s.value = '1'; s.dispatchEvent(new Event('change')); })()`);
      const byName = await p.eval(order);
      ok(byImports[0] === 'src/modules/core/index.ts' && byName.length === 135 && byName.every((t, i) => !i || byName[i - 1].localeCompare(t) <= 0) && byName.join() !== byImports.join(),
        'the order: most imported first (' + byImports[0] + '), then A to Z (' + byName[0] + ', ' + byName[1] + ' …)');
      // Folding.
      await x.click('button.gfold', 'Files' + ' ' + '135');
      f = await p.eval(files);
      await x.click('button.gfold', 'Files' + ' ' + '135');
      const g = await p.eval(files);
      ok(f.shut && !f.list && f.expanded === 'false' && !g.shut && g.list && g.expanded === 'true', 'a click on the header folds the list and unfolds it: ' + JSON.stringify([f.list, g.list]));
      // A row and its node light each other (2D).
      await x.click('.gbar button', '2D');
      await p.waitFor(`document.querySelectorAll('.gsvg .node').length > 0`, 10000);
      const lit = await p.eval(`(() => { const li = document.querySelector('.glsec li[data-key^="f:"]'), key = li.dataset.key;
        li.dispatchEvent(new Event('mouseenter')); const node = [...document.querySelectorAll('.gsvg [data-key]')].find((n) => n.dataset.key === key);
        const on = node.classList.contains('lit'); li.dispatchEvent(new Event('mouseleave')); const off = !node.classList.contains('lit');
        node.dispatchEvent(new Event('mouseenter')); const row = li.classList.contains('lit'); node.dispatchEvent(new Event('mouseleave'));
        return { key: key, on: on, off: off, row: row }; })()`);
      ok(lit.on && lit.off && lit.row, 'a row lights its node and the node its row: ' + JSON.stringify(lit));
      await x.click('.gbar button', '3D');
      await x.settle();
      // In 3D a row lights its node with the view's light().
      const lit3 = await p.eval(`(() => { const li = document.querySelector('.glsec li[data-key^="f:"]'); li.dispatchEvent(new Event('mouseenter'));
        const on = beaconGraph3d.inspect().lit; li.dispatchEvent(new Event('mouseleave')); return [on, beaconGraph3d.inspect().lit]; })()`);
      ok(lit3[0] === 1 && lit3[1] === 0, 'in 3D a row lights its node: lit ' + lit3.join(' then '));
      // The handle: arrow keys and a drag change the width; a new page keeps it.
      const width = () => p.eval(`Math.round(document.querySelector('aside.gside').getBoundingClientRect().width)`);
      const w0 = await width();
      await p.eval(`document.querySelector('.ghandle').focus()`);
      await p.key('ArrowLeft');
      await p.key('ArrowLeft');
      const w1 = await width();
      const [hx, hy] = await p.eval(`(() => { const r = document.querySelector('.ghandle').getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; })()`);
      await p.mouse('mousePressed', hx, hy, { button: 'left', clickCount: 1 });
      await p.mouse('mouseMoved', hx - 60, hy, { button: 'left', buttons: 1 });
      await p.mouse('mouseMoved', hx - 100, hy, { button: 'left', buttons: 1 });
      await p.mouse('mouseReleased', hx - 100, hy, { button: 'left', clickCount: 1 });
      await sleep(300);
      const w2 = await width();
      await p.mouse('mousePressed', hx - 100, hy, { button: 'left', clickCount: 1 });
      await p.mouse('mouseMoved', hx - 900, hy, { button: 'left', buttons: 1 });
      await p.mouse('mouseReleased', hx - 900, hy, { button: 'left', clickCount: 1 });
      const w3 = await width();
      await x.open('#graph?repo=' + R + '&level=modules');
      await x.settle();
      const w4 = await width();
      ok(w0 === 360 && w1 === 400 && w2 === 500 && w3 === 560 && w4 === 560, 'the column: ' + w0 + ', two ArrowLeft ' + w1 + ', dragged 100 px ' + w2 + ', dragged far ' + w3 + ' (560 at most), after a reload ' + w4);
      // Home and End: the narrowest and the widest lists (the separator's value is their width).
      await p.eval(`document.querySelector('.ghandle').focus()`);
      await p.key('Home');
      const home = await p.eval(`document.querySelector('.ghandle').getAttribute('aria-valuenow') + ' ' + Math.round(document.querySelector('aside.gside').getBoundingClientRect().width)`);
      await p.key('End');
      const end = await p.eval(`document.querySelector('.ghandle').getAttribute('aria-valuenow') + ' ' + Math.round(document.querySelector('aside.gside').getBoundingClientRect().width)`);
      ok(home === '280 280' && end === '560 560', 'Home gives the narrowest lists (' + home + '), End the widest (' + end + ')');
      // What is above #app changes height: the tab follows, both ways (found without the shell's classes).
      const app = `(() => { const a = document.getElementById('app').getBoundingClientRect(); return { gap: Math.round((innerHeight - a.bottom) * 10) / 10, page: document.documentElement.scrollHeight - innerHeight }; })()`;
      await p.eval(`(() => { const a = document.getElementById('app').getBoundingClientRect();
        window.__above = [...document.querySelectorAll('body > header *')].filter((n) => { const r = n.getBoundingClientRect(); return r.height > 0 && r.bottom <= a.top + 1 && r.right > a.left && r.left < a.right && getComputedStyle(n).display !== 'contents'; })
          .sort((m, n) => n.getBoundingClientRect().bottom - m.getBoundingClientRect().bottom)[0];
        __above.style.paddingBottom = '46px'; })()`);
      await sleep(300);
      const grown = await p.eval(app);
      await p.eval(`__above.style.paddingBottom = ''`);
      await sleep(300);
      const shrunk = await p.eval(app);
      ok(Math.abs(grown.gap) < 1 && grown.page === 0 && Math.abs(shrunk.gap) < 1 && shrunk.page === 0, 'what is above the tab grows by 46 px, then shrinks: the tab ends at the bottom of the window ' + JSON.stringify([grown, shrunk]));
      // A move inside the full window, then leaving it: the page never scrolls, frame by frame.
      await x.click('.gbar button', 'Full');
      await sleep(300);
      await x.to('#graph?repo=' + R + '&level=modules&target=core');
      await x.settle();
      const frames = await p.eval(`new Promise((done) => { const out = []; [...document.querySelectorAll('.gbar button')].find((b) => b.textContent === 'Full').click();
        const tick = () => { out.push(document.documentElement.scrollHeight - innerHeight); if (out.length < 6) requestAnimationFrame(tick); else done(out); }; tick(); })`);
      ok(frames.every((d) => d === 0), 'a move in the full window, then leaving it: the page is as tall as the window on every frame: ' + frames.join(' '));
      // ? shows how to read the drawing; Escape hides it.
      await x.click('.gbar button', '?');
      const help = await p.eval(`(() => { const n = document.querySelector('.ghelp'); return { shown: n.checkVisibility(), text: [...n.querySelectorAll('p')].filter((q) => q.checkVisibility()).map((q) => q.textContent).join(' '),
        expanded: document.querySelector('button.ghelp-btn').getAttribute('aria-expanded') }; })()`);
      await p.eval(`document.querySelector('button.ghelp-btn').focus()`);
      await p.key('Escape');
      const gone = await p.eval(`!document.querySelector('.ghelp').checkVisibility() && document.querySelector('button.ghelp-btn').getAttribute('aria-expanded') === 'false'`);
      ok(help.shown && help.expanded === 'true' && /Arrows run from the module/.test(help.text) && gone, '? shows the 3D note and Escape hides it: ' + help.text.slice(0, 80));
      ok(await p.eval(`!document.querySelector('.gdraw > .panel-foot') && !document.querySelector('.gcanvas ~ .panel-foot')`), 'no note under the drawing');
      // Full and Lists: the same column over the right edge, its lists scrolling on their own.
      await x.click('.gbar button', 'Full');
      await sleep(300);
      await x.click('.gbar button', 'Lists');
      await sleep(400);
      await p.eval(slid);
      s = await p.eval(`(() => { const b = document.querySelector('aside.gside').getBoundingClientRect(), sc = document.querySelector('.gscroll');
        return { side: [b.left, b.top, b.right, b.bottom].map(Math.round).join(','), sh: sc.scrollHeight, ch: sc.clientHeight }; })()`);
      ok(s.side === '1040,0,1600,1000' && s.sh > s.ch, 'Full, then Lists: the column at ' + s.side + ', its lists ' + s.sh + ' px in ' + s.ch + ' px');
      await x.click('.gbar button', 'Full');
      // Under 1,000 px: one column, the drawing at a fixed height, the page scrolls.
      await p.send('Emulation.setDeviceMetricsOverride', { width: 900, height: 1000, deviceScaleFactor: 1, mobile: false });
      await sleep(600);
      s = await p.eval(layout);
      ok(s.page > 0 && s.scrolled > 0 && s.overflow === 'visible' && s.canvas === 520, 'at 900 px the page scrolls, the drawing is 520 px high: ' + JSON.stringify(s));
      // The widest lists (560 px, chosen above) on a window with less room: shown narrower, the choice kept.
      await p.send('Emulation.setDeviceMetricsOverride', { width: 1000, height: 800, deviceScaleFactor: 1, mobile: false });
      await sleep(600);
      const room = await p.eval(`(() => { const b = document.querySelector('.gbody').clientWidth, c = document.querySelector('.gcanvas').getBoundingClientRect().width;
        return { body: b, canvas: Math.round(c), want: Math.min(460, b - 10 - 280) - 2, now: document.querySelector('.ghandle').getAttribute('aria-valuenow'), kept: localStorage.getItem('beacon-graph-lists') }; })()`);
      ok(room.canvas >= room.want && room.kept === '560' && Number(room.now) < 560, 'at 1000 px with the lists at 560: the drawing ' + room.canvas + ' px wide (at least ' + room.want + '), the lists ' + room.now + ', the choice kept: ' + room.kept);
      await p.send('Emulation.setDeviceMetricsOverride', { width: 820, height: 700, deviceScaleFactor: 1, mobile: false });
      await sleep(400);
      await x.click('.gbar button', 'Full');
      await sleep(300);
      await x.click('.gbar button', 'Lists');
      await sleep(300);
      await p.eval(slid);
      for (const [sel, text] of [['.gcrumbs a', null], ['#graph-find', null], ['#graph-repo', null]]) {
        const hit = await p.eval(hits(sel, text));
        ok(hit === true, 'at 820 px, Full and Lists with 560 chosen: nothing lies over ' + sel + (hit === true ? '' : ': ' + hit));
      }
      const all = await p.eval(`[...document.querySelectorAll('.gcrumbs a')].map((a) => { const r = a.getBoundingClientRect(), e = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2); return a.contains(e); }).every(Boolean)`);
      ok(all, 'at 820 px with the lists open every part of the breadcrumb is free');
      await x.click('.gbar button', 'Full');
      // The filter marks the match itself, also after a character whose lower case is longer.
      await p.send('Emulation.setDeviceMetricsOverride', { width: 1600, height: 1000, deviceScaleFactor: 1, mobile: false });
      await p.eval(`window.__stub['graph.module'] = () => ({ worktree: 'w', module: { name: 'm', kind: null, files: 13, symbols: 13 },
        files: Array.from({ length: 13 }, (_, i) => ({ path: i ? 'm/f' + i + '.ts' : 'm/\\u0130x/foo.ts', kind: 'code', symbols: 1, in: 1, out: 1 })),
        edges: Array.from({ length: 12 }, (_, i) => [i, i + 1]), outside: [], more: 0 })`);
      await x.to('#graph?repo=' + R + '&level=module&target=m');
      await x.settle();
      await p.eval(`(() => { const i = document.querySelector('input.gfilter'); i.value = 'foo'; i.dispatchEvent(new Event('input')); })()`);
      const mark = await p.eval(`[...document.querySelectorAll('.glsec li mark')].map((m) => m.textContent).join(',')`);
      ok(mark === 'foo', 'the filter foo on a path with a dotted capital I before it marks: ' + mark);
    },
  },
  {
    // Second look M1: a list's sticky head stays in view. Under 1,000 px the window scrolls the
    // lists and the head sticks under the top bar; on a wide window it sticks to the column's top.
    name: 'sticky list heads',
    async run(p, x, h) {
      const R = h.repo('big');
      await p.send('Emulation.setDeviceMetricsOverride', { width: 900, height: 700, deviceScaleFactor: 1, mobile: false });
      await x.open('#graph?repo=' + R + '&level=module&target=core');
      await x.settle();
      const longest = `[...document.querySelectorAll('.glsec')].sort((a, b) => b.getBoundingClientRect().height - a.getBoundingClientRect().height)[0]`;
      const narrow = await p.eval(`(() => { const sec = ${longest}; scrollBy(0, sec.getBoundingClientRect().top + 200);
        const head = sec.querySelector('.ghead-bar'), hd = head.getBoundingClientRect(), bar = document.querySelector('.topbar').getBoundingClientRect();
        const e = document.elementFromPoint(hd.left + hd.width / 2, hd.top + hd.height / 2);
        return { section: Math.round(sec.getBoundingClientRect().top), head: Math.round(hd.top), bar: Math.round(bar.bottom), free: head.contains(e) }; })()`);
      ok(narrow.section <= -190 && narrow.head >= narrow.bar && narrow.free, '900 px, the window scrolled into a list: its head under the top bar, in view: ' + JSON.stringify(narrow));
      await p.send('Emulation.setDeviceMetricsOverride', { width: 1300, height: 800, deviceScaleFactor: 1, mobile: false });
      await p.eval('scrollTo(0, 0)');
      await sleep(500);
      const wide = await p.eval(`(() => { const sc = document.querySelector('.gscroll'); sc.scrollTop = 200; const top = sc.getBoundingClientRect().top;
        const sec = [...sc.querySelectorAll('.glsec')].find((q) => { const b = q.getBoundingClientRect(); return b.top <= top && b.bottom > top + 80; });
        return { top: Math.round(top), head: sec ? Math.round(sec.querySelector('.ghead-bar').getBoundingClientRect().top) : null, scrolled: sc.scrollTop }; })()`);
      ok(wide.scrolled === 200 && wide.head === wide.top, '1,300 px, the column scrolled: the head at the column\'s top: ' + JSON.stringify(wide));
    },
  },
  {
    // G8 of the fourth audit: close up, a shell's outline is the sphere's true outline in
    // perspective, so the files inside it stay inside it on the screen. (It was drawn with the
    // radius at its centre's depth, which a file near the rim crosses once the camera is nearer
    // than about twice the radius.) The `shell outline` check holds the drawing to the outline.
    name: 'shell close up',
    async run(p, x, h) {
      await x.open('#overview');
      await sleep(500);
      await p.eval(`window.__stub['graph.map'] = () => ({ worktree: 'w', modules: [{ name: 'm0', kind: null, files: 80, symbols: 80 }], edges: [], unassigned: 0,
        files: Array.from({ length: 80 }, (_, i) => ({ path: 'm0/f' + i + '.ts', module: 0, kind: 'code', symbols: 1, in: 0, out: 0 })), links: [], more: 0 })`);
      await x.to('#graph?repo=' + h.repo('small'));
      await x.settle();
      await x.click('.gbar button', 'Pause');
      await x.focusCanvas();
      const at = () => p.eval(`(() => { const s = beaconGraph3d.inspect(); return { d: s.distance, g: s.groups[0], h: document.querySelector('canvas.g3d').clientHeight,
        files: s.nodes.filter((n) => n.x !== null).map((n) => [n.x, n.y]) }; })()`);
      let s = await at();
      // The sphere's radius from the angle its outline spans at the opening view (field of view 40 degrees).
      const R = s.d * Math.sin(Math.atan(s.g.r / (s.h / 2) * Math.tan(20 * Math.PI / 180)));
      const steps = [];
      for (let i = 0; i < 12; i++) {
        await p.key('+');
        await sleep(250);
        s = await at();
        if (!s.g.outline || s.d < R * 1.15) break;
        steps.push((s.d / R).toFixed(2) + ':' + s.files.filter(([fx, fy]) => !within(s.g.outline, fx, fy)).length);
      }
      ok(s.files.length === 80 && steps.length > 2 && Number(steps[steps.length - 1].split(':')[0]) < 1.5 && steps.every((t) => t.endsWith(':0')),
        'zooming in to the shell, every file stays inside its outline (distance in radii : files outside): ' + steps.join(' '));
    },
  },
  {
    // G11 of the fourth audit: on the symbol level a file shell holding two symbols has them
    // around its middle (they sat 0.31 of its radius to a side). A real answer, its users replaced
    // by two symbols of one file.
    name: 'symbol shell',
    async run(p, x, h) {
      const R = h.repo('big'), tok = /[?&]t=([0-9a-f]+)/.exec(h.url)[1];
      await x.open('#overview');
      await sleep(500);
      const target = await p.eval(`(async () => {
        const call = (m, b) => fetch('/api/' + m, { method: 'POST', headers: { 'Content-Type': 'application/json', 'X-Beacon-Token': '${tok}' }, body: JSON.stringify(b) }).then((r) => r.json()).then((j) => j.result);
        const repo = ${JSON.stringify(decodeURIComponent(R))}, found = await call('graph.find', { repo: repo, query: 'core', limit: 10 });
        for (const f of found.symbols) {
          const v = await call('graph.symbol', { repo: repo, target: f.target }), u = v.used_by[0] || v.uses[0];
          if (!v.symbol || !u) continue;
          v.used_by = [u, Object.assign({}, u, { name: u.name + '_2', target: u.target + '_2' })];
          v.used_by_total = 2; v.uses = []; v.uses_total = 0;
          window.__stub['graph.symbol'] = () => v;
          return f.target;
        }
        return null; })()`);
      ok(!!target, 'a symbol with a user to stub from: ' + target);
      await x.to('#graph?repo=' + R + '&level=symbol&target=' + encodeURIComponent(target));
      await x.settle();
      const s = await p.eval(`(() => { const s = beaconGraph3d.inspect(); return { g: s.groups, n: s.nodes.slice(1, 3) }; })()`);
      const g = s.g[0], mx = (s.n[0].x + s.n[1].x) / 2, my = (s.n[0].y + s.n[1].y) / 2, off = Math.hypot(mx - g.x, my - g.y);
      ok(s.g.length === 1 && off <= 0.04 * g.r && s.n.every((n) => within(g.outline, n.x, n.y)),
        'two symbols of one file sit around the middle of its shell: ' + off.toFixed(1) + ' px from it, outline ' + g.r.toFixed(0) + ' px');
    },
  },
  {
    // The Repos view's Languages panel (the Overview's until decision 0052): the parsed languages
    // from the index, and the text-only line (from a stubbed answer, since the synthetic repos
    // hold only TypeScript and Markdown). An old #overview address shows the Repos view.
    name: 'repos languages',
    repos: ['small'],
    async run(p, x, h) {
      const langs = () => p.eval(`(() => { const t = [...document.querySelectorAll('.panel h2')].find((q) => q.textContent === 'Languages'); if (!t) return null; const s = t.closest('section'), f = s.querySelector('.panel-foot');
        return { rows: [...s.querySelectorAll('tbody tr')].map((r) => [...r.children].map((c) => c.textContent)), mono: !!s.querySelector('tbody td .mono'), foot: f ? f.textContent : null }; })()`);
      await x.open('#repos');
      await p.waitFor(`[...document.querySelectorAll('.panel h2')].some((q) => q.textContent === 'Languages')`);
      let s = await langs();
      ok(s.rows.map((r) => r[0]).join(',') === 'TypeScript,TSX,JavaScript,Rust,Python,PHP,Shell,SQL,Markdown', 'the nine languages in order: ' + s.rows.map((r) => r[0]).join(','));
      const ts = s.rows[0];
      ok(ts[1] === 'ts mts cts' && ts[2] === 'symbols, imports, uses' && Number(ts[3].replace(/,/g, '')) > 0 && s.mono, 'the TypeScript row, extensions in mono: ' + ts.join(' | '));
      const md = s.rows.find((r) => r[0] === 'Markdown');
      ok(md && md[3] === '1' && s.foot === null, 'Markdown holds the README and no text-only line shows: ' + (md || []).join(' | ') + ', ' + s.foot);
      const tok = /[?&]t=([0-9a-f]+)/.exec(h.url)[1];
      await p.eval(`fetch('/api/stats.overview', { method: 'POST', headers: { 'Content-Type': 'application/json', 'X-Beacon-Token': '${tok}' }, body: '{}' })
        .then((r) => r.json()).then((j) => { const o = j.result; o.text_only = [{ ext: 'py', contents: 1690 }, { ext: 'go', contents: 3 }]; o.text_only_more = 2; window.__stub['stats.overview'] = () => o; })`);
      await p.eval(`location.hash = '#activity'`);
      await p.waitFor(`!document.querySelector('.panel h2') || ![...document.querySelectorAll('.panel h2')].some((q) => q.textContent === 'Languages')`);
      await p.eval(`location.hash = '#overview'`);
      await p.waitFor(`[...document.querySelectorAll('.panel h2')].some((q) => q.textContent === 'Languages')`);
      s = await langs();
      ok(s.foot === 'Text only (lines found by locate, no symbols): py 1,690 · go 3 · … 2 more', 'the text-only line: ' + s.foot);
      ok(await p.eval(`document.querySelector('.tab[aria-current=page]').dataset.tab`) === 'repos', 'an old #overview address shows the Repos view');
    },
  },
  {
    // Decisions 0052 and 0054: the Repos view opens on its figures, then one row per repo with its
    // state and figures from repo.list, the tokens never loaded from stats.savings, and on this
    // machine Pause, Sync, Profile and Remove; the index's totals from stats.overview under them.
    // The Repos tab counts the Needs attention items, and shows no count when there are none.
    name: 'repos table',
    repos: ['small'],
    async run(p, x, h) {
      await mcp(h, h.dir('small'), 'cards-pagecheck', await reads(h.dir('small'), 2));
      await x.open('#repos');
      await p.waitFor(`!!document.querySelector('.repo-row') && [...document.querySelectorAll('.panel h2')].some((q) => q.textContent === 'The index') && document.querySelector('#kpi-attention .v').textContent !== '-'`);
      const tok = /[?&]t=([0-9a-f]+)/.exec(h.url)[1];
      const call = (m, params) => p.eval(`fetch('/api/${m}', { method: 'POST', headers: { 'Content-Type': 'application/json', 'X-Beacon-Token': '${tok}' }, body: ${JSON.stringify(JSON.stringify(params))} }).then((r) => r.json()).then((j) => j.result)`);
      const [list, sav, ov] = await Promise.all([call('repo.list', {}), call('stats.savings', { days: 0 }), call('stats.overview', {})]);
      const row = await p.eval(`(() => { const r = [...document.querySelectorAll('.repo-row')].find((q) => q.querySelector('th button.link').textContent === 'small'); const c = [...r.children].map((q) => q.textContent);
        return { name: r.querySelector('th button.link').textContent, files: c[2], symbols: c[3], worktrees: c[4], never: r.querySelector('td.never').title, shown: r.querySelector('td.never').textContent,
          buttons: [...r.querySelectorAll('.actions button')].map((b) => b.textContent), state: r.querySelector('.rstate').textContent }; })()`);
      const r = list.repos.find((y) => y.name === 'small'), never = sav.repos.find((y) => y.repo && y.repo.toLowerCase() === r.repo.toLowerCase());
      ok(row.name === r.name && row.state === r.state && row.files === r.files.toLocaleString('en-US') && row.symbols === r.symbols.toLocaleString('en-US') && row.worktrees === String(r.worktrees),
        'the row of ' + r.name + ': ' + JSON.stringify(row));
      ok(!!never && never.never_loaded > 0 && row.never === never.never_loaded.toLocaleString('en-US') + ' tokens' && row.shown !== '-',
        'tokens never loaded in the row: ' + row.shown + ' (' + row.never + ') for ' + (never ? never.never_loaded : 'no row'));
      ok(row.buttons.join(',') === 'Pause,Sync,Profile,Remove', 'the row\'s buttons on this machine: ' + row.buttons.join(','));
      const figs = () => p.eval(`Object.fromEntries([...document.querySelectorAll('.kpis .kpi')].map((k) => [k.querySelector('.label').textContent, [k.querySelector('.v').textContent, (k.querySelector('.chip') || {}).textContent || '']]))`);
      let f = await figs();
      const sum = (k) => list.repos.reduce((a, y) => a + y[k], 0).toLocaleString('en-US');
      ok(f['Repos'][0] === String(list.repos.length) && f['Files indexed'][0] === sum('files') && f['Symbols'][0] === sum('symbols') && f['Needs attention'][0] === String(ov.attention.length),
        'the figures: ' + JSON.stringify(f));
      const count = () => p.eval(`document.getElementById('attention-count').textContent`);
      ok(await count() === (ov.attention.length ? String(ov.attention.length) : '') && (f['Needs attention'][1] === (ov.attention.length ? 'Watch' : 'OK')),
        'the Repos tab counts ' + ov.attention.length + ' items to fix: "' + await count() + '", chip ' + f['Needs attention'][1]);
      // Two items more: the tab and the figure count them, with WATCH.
      await p.eval(`(() => { const o = ${JSON.stringify(ov)}; o.attention = o.attention.concat([{ repo: 'x', name: 'x', text: 'one' }, { repo: 'y', name: 'y', text: 'two' }]); window.__stub['stats.overview'] = () => o; })()`);
      await p.eval(`location.hash = '#activity'`);
      await p.waitFor(`location.hash === '#activity' && !document.querySelector('.repo-row')`);
      await p.eval(`location.hash = '#repos'`);
      const n = String(ov.attention.length + 2);
      await p.waitFor(`document.querySelector('#kpi-attention .v') && document.querySelector('#kpi-attention .v').textContent === '${n}'`);
      f = await figs();
      ok(await count() === n && f['Needs attention'][1] === 'Watch' && !!(await p.eval(`document.getElementById('attention-count').title`)), 'with ' + n + ' items the tab shows ' + await count() + ' and the figure ' + JSON.stringify(f['Needs attention']));
      await p.eval(`delete window.__stub['stats.overview']`);
      await p.eval(`[...[...document.querySelectorAll('.repo-row')].find((q) => q.querySelector('th button.link').textContent === 'small').querySelectorAll('button')].find((b) => b.textContent === 'Profile').click()`);
      await p.waitFor(`[...document.querySelectorAll('.panel h2')].some((q) => q.textContent === 'Folders')`);
      ok(/^#repo\//.test(await x.hash()) && await p.eval(`!!document.querySelector('pre.text')`) && await p.eval(`document.getElementById('view-title').textContent`) === 'small',
        'Profile opens the repo with its profile: ' + (await x.hash()).slice(0, 40) + ', titled ' + await p.eval(`document.getElementById('view-title').textContent`));
      // Audit 15 U4: an answer of stats.overview the page cannot draw leaves the repos and their
      // buttons, and its error shows in the index's place.
      await p.eval(`window.__stub['stats.overview'] = () => ({})`);
      await p.eval(`location.hash = '#repos'`);
      await p.waitFor(`!!document.querySelector('.repo-row') && [...document.querySelectorAll('p.error')].some((e) => e.textContent)`);
      const broken = await p.eval(`({ rows: document.querySelectorAll('.repo-row').length, buttons: [...document.querySelectorAll('.repo-row .actions button')].map((b) => b.textContent).slice(0, 4).join(','),
        error: [...document.querySelectorAll('p.error')].map((e) => e.textContent).find(Boolean), index: [...document.querySelectorAll('.panel h2')].some((q) => q.textContent === 'The index') })`);
      ok(broken.rows === list.repos.length && broken.buttons === 'Pause,Sync,Profile,Remove' && !broken.index,
        'stats.overview failing: ' + broken.rows + ' rows with ' + broken.buttons + ', the error: ' + broken.error);
      // Second look L1: at 820 px every action stays in view and clickable, with a long never-loaded
      // figure and a repo whose folder is missing (a made-up row); at 1,300 px nothing scrolls.
      await p.eval(`(() => { const s = ${JSON.stringify(sav)}; for (const r of s.repos) r.never_loaded = 37300000; window.__stub['stats.savings'] = () => s;
        const l = ${JSON.stringify(list)}; const g = Object.assign({}, l.repos[0], { name: 'gone-folder', repo: l.repos[0].repo.replace(/[^/]+[/][.]git$/, 'gone-folder/.git'), exists: false });
        l.repos = l.repos.concat([g]); window.__stub['repo.list'] = () => l; })()`);
      const acts = (W) => p.eval(`(() => { const out = { rows: document.querySelectorAll('.repo-row').length, bad: [] };
        for (const b of document.querySelectorAll('.repo-row .actions button')) {
          scrollTo(0, scrollY + b.getBoundingClientRect().top - innerHeight / 2);
          const r = b.getBoundingClientRect(), e = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
          if (r.right > innerWidth || !b.contains(e)) out.bad.push(b.closest('tr').querySelector('th button.link').textContent + ' ' + b.textContent);
        }
        const sc = document.querySelector('.repos-table').parentElement; out.scrolls = sc.scrollWidth > sc.clientWidth; out.pinned = getComputedStyle(document.querySelector('.repo-row td.acts')).position;
        return out; })()`);
      for (const [W, pinned] of [[820, 'sticky'], [1300, 'static']]) {
        await p.send('Emulation.setDeviceMetricsOverride', { width: W, height: 900, deviceScaleFactor: 1, mobile: false });
        await p.eval(`location.hash = '#activity'`);
        await p.waitFor(`!document.querySelector('.repo-row')`);
        await p.eval(`location.hash = '#repos'`);
        await p.waitFor(`document.querySelectorAll('.repo-row').length === ${list.repos.length + 1}`);
        const r = await acts(W);
        ok(!r.bad.length && r.pinned === pinned && (W > 1000 ? !r.scrolls : true), W + ' px: every action of ' + r.rows + ' rows in view and clickable' + (r.bad.length ? ', not: ' + r.bad.join(', ') : '') + ' (actions ' + r.pinned + ', table scrolls sideways: ' + r.scrolls + ')');
      }
    },
  },
  {
    // Decision 0052: the Savings view's figures are stats.savings's for the period the picker
    // in the view's header chose; the picker keeps the focus; Token use and Benchmark follow.
    name: 'savings',
    repos: ['small'],
    async run(p, x, h) {
      await mcp(h, h.dir('small'), 'savings-pagecheck', await reads(h.dir('small'), 3));
      await x.open('#savings');
      await p.waitFor(`!!document.getElementById('savings-never')`);
      const tok = /[?&]t=([0-9a-f]+)/.exec(h.url)[1];
      const savings = (days) => p.eval(`fetch('/api/stats.savings', { method: 'POST', headers: { 'Content-Type': 'application/json', 'X-Beacon-Token': '${tok}' }, body: JSON.stringify({ days: ${days} }) }).then((r) => r.json()).then((j) => j.result)`);
      const fmt = (n) => n.toLocaleString('en-US');
      const shown = () => p.eval(`(() => { const t = [...document.querySelectorAll('.panel h2')].find((q) => q.textContent === 'Tokens per day').closest('section'); const by = [...document.querySelectorAll('.panel h2')].find((q) => q.textContent === 'By repo').closest('section');
        return { never: document.getElementById('savings-never').title, beam: (document.querySelector('.beam') || {}).ariaLabel || '', days: [...t.querySelectorAll('tbody tr')].map((r) => [...r.children].map((c) => c.textContent)),
          repo: [...by.querySelectorAll('tbody tr')].map((r) => r.querySelector('.repo-name').textContent), gate: !![...document.querySelectorAll('.panel h2')].find((q) => q.textContent === 'The read gate'),
          pressed: [...document.querySelectorAll('#period button')].filter((b) => b.getAttribute('aria-pressed') === 'true').map((b) => b.textContent) }; })()`);
      let s = await savings(0), v = await shown();
      ok(s.totals.never_loaded > 0 && v.never === fmt(s.totals.never_loaded) + ' tokens', 'the hero: ' + v.never + ' for ' + fmt(s.totals.never_loaded));
      ok(v.beam === 'Whole files named by read calls: ' + fmt(s.totals.whole) + ' tokens. Beacon sent ' + fmt(s.totals.sent) + '; ' + fmt(s.totals.never_loaded) + ' were never loaded.', 'the beam: ' + v.beam);
      const today = s.per_day[s.per_day.length - 1];
      ok(v.days.length === s.per_day.length && v.days[0][0] === today.date && v.days[0][1] === fmt(today.sent) && v.days[0][2] === fmt(today.never_loaded) && v.days[0][3] === fmt(today.whole),
        'the daily table: ' + JSON.stringify(v.days[0]) + ' for ' + JSON.stringify(today));
      ok(v.repo.join(',') === s.repos.map((r) => r.name || 'outside any repo').join(',') && v.gate, 'by repo: ' + v.repo.join(','));
      ok(v.pressed.join() === 'Since the first call', 'the period picker starts on: ' + v.pressed.join());
      await p.eval(`document.getElementById('period-1').focus()`);
      await p.key('Enter');
      await p.waitFor(`document.getElementById('period-1') && document.getElementById('period-1').getAttribute('aria-pressed') === 'true' && !!document.getElementById('savings-never')`);
      await sleep(300);
      s = await savings(1);
      v = await shown();
      ok(v.days.length === 1 && v.never === fmt(s.totals.never_loaded) + ' tokens' && v.pressed.join() === 'Today', 'Today: ' + v.days.length + ' day, ' + v.never);
      ok(await p.eval(`document.activeElement.id`) === 'period-1', 'the focus stays on the picker: ' + await p.eval(`document.activeElement.id`));
      ok(await p.eval(`[...document.querySelectorAll('h2.section')].map((q) => q.textContent).join('|')`) === 'Token use in the session logs|Benchmark', 'Token use and Benchmark under the figures');
      await p.waitFor(`[...document.querySelectorAll('.panel h2')].some((q) => q.textContent === 'Benchmark results') && [...document.querySelectorAll('.panel h2')].some((q) => q.textContent === 'What went around Beacon')`);
      ok(true, 'the baseline, misses and benchmark panels say what to run');
      await x.click('.panel button.linkish', 'Show as table');
      ok(await p.eval(`(() => { const t = [...document.querySelectorAll('.panel h2')].find((q) => q.textContent === 'Tokens per day').closest('section'); return t.querySelector('.chart-box').hidden && !t.querySelector('.table-scroll').hidden; })()`), 'Show as table swaps the chart for its table');
      ok(await p.eval(`!!document.getElementById('period').closest('header .phead')`), 'the picker sits in the view\'s header');
      await p.eval(`location.hash = '#graph'`);
      await sleep(500);
      ok(await p.eval(`!document.getElementById('period') && document.getElementById('view-title').textContent === 'Graph'`), 'the Graph tab has no period picker');
    },
  },
  {
    // Decisions 0052 and 0054: Activity opens by default on its figures and charts from
    // stats.activity; the top bar's tabs in the order Activity, Repos, Graph, Savings, Settings,
    // reached with Tab, each with a visible focus ring, and each opening its view; under 1,000 px
    // the bar stays one row and the figures go two to a row. The fonts are the page's own.
    name: 'activity and the top bar',
    repos: ['small'],
    async run(p, x, h) {
      await mcp(h, h.dir('small'), 'act-pagecheck', await reads(h.dir('small'), 2));
      // A command-line call (session `cli`): left out of the figures, in one note under Per tool.
      const env = Object.assign({}, process.env, { BEACON_HOME: h.home, BEACON_UPDATE_URL: 'off' });
      delete env.CLAUDE_PROJECT_DIR;
      require('child_process').execFileSync(h.exe, ['locate', 'cart'], { cwd: h.dir('small'), env, stdio: 'ignore' });
      await x.open('');
      await p.waitFor(`[...document.querySelectorAll('.panel h2')].some((q) => q.textContent === 'Recent sessions')`);
      const heads = await p.eval(`[...document.querySelectorAll('.panel h2')].map((q) => q.textContent).join('|')`);
      ok(heads === 'Calls per day|Answer time by tool|Per tool|Recent sessions|What still goes around Beacon', 'Activity by default: ' + heads);
      ok(await p.eval(`document.querySelector('.tab[aria-current=page]').dataset.tab`) === 'activity' && await p.eval(`document.getElementById('view-title').textContent`) === 'Activity', 'the bar marks Activity');
      const tok = /[?&]t=([0-9a-f]+)/.exec(h.url)[1];
      const a = await p.eval(`fetch('/api/stats.activity', { method: 'POST', headers: { 'Content-Type': 'application/json', 'X-Beacon-Token': '${tok}' }, body: JSON.stringify({ days: 7 }) }).then((r) => r.json()).then((j) => j.result)`);
      const f = await p.eval(`[...document.querySelectorAll('.kpis .kpi')].map((k) => k.querySelector('.label').textContent + '=' + k.querySelector('.v').textContent + (k.querySelector('.chip') ? ' ' + k.querySelector('.chip').textContent : ''))`);
      ok(f.length === 5 && f[0] === 'Calls=' + a.totals.calls.toLocaleString('en-US') && f[1] === 'Sessions=' + a.sessions.count.toLocaleString('en-US') && /^Failed calls=[0-9,]+ (OK|Watch|Act now)$/.test(f[4]) && /^Slowest 99th percentile=[0-9,]+ms (OK|Watch|Act now)$/.test(f[3]),
        'the figures: ' + f.join(' | '));
      const note = await p.eval(`[...[...document.querySelectorAll('.panel h2')].find((q) => q.textContent === 'Per tool').closest('section').querySelectorAll('.panel-foot')].map((q) => q.textContent).find((t) => t.startsWith('Command line:')) || null`);
      ok(a.cli.calls > 0 && note === 'Command line: ' + a.cli.calls.toLocaleString('en-US') + ' calls, ' + a.cli.tokens.toLocaleString('en-US') + ' tokens served (beacon commands from a shell or a program), not counted above.',
        'the command line apart, under Per tool: ' + note);
      const row = await p.eval(`[...[...document.querySelectorAll('.panel h2')].find((q) => q.textContent === 'Recent sessions').closest('section').querySelectorAll('tbody tr')].map((r) => [...r.children].map((c) => c.textContent)).find((r) => r[0] === 'act-page')`);
      const title = await p.eval(`[...document.querySelectorAll('td code, th code')].map((c) => c.title).find((t) => t === 'act-pagecheck') || null`);
      ok(!!row && row[1] === 'small' && title === 'act-pagecheck', 'its own recent session with its repo: ' + JSON.stringify(row) + ', ' + title);
      ok(await p.eval(`document.querySelectorAll('.chart .col').length`) > 0, 'the charts have bars');
      // Audit 15 U5: the axes of counts have whole numbers only.
      const ticks = await p.eval(`[...document.querySelectorAll('.chart text[text-anchor=end]')].map((t) => t.textContent)`);
      ok(ticks.length > 0 && !ticks.some((t) => /^[0-9]+[.][0-9]+$/.test(t)), 'whole ticks: ' + [...new Set(ticks)].join(' '));
      // The fonts: IBM Plex Sans and Mono, 400, 500 and 600, served with the page.
      const fonts = await p.eval(`(async () => { const out = []; for (const fam of ['IBM Plex Sans', 'IBM Plex Mono']) for (const w of [400, 500, 600]) { const l = await document.fonts.load(w + ' 13px "' + fam + '"'); out.push(fam + ' ' + w + ':' + l.filter((x) => x.status === 'loaded').length); } return out; })()`);
      const body = await p.eval(`getComputedStyle(document.body).fontFamily + ' | ' + getComputedStyle(document.querySelector('.tab')).fontFamily`);
      ok(fonts.every((x) => /:1$/.test(x)) && /^"IBM Plex Sans"/.test(body) && /\| "IBM Plex Mono"/.test(body), 'the fonts load: ' + fonts.join(', ') + '; ' + body.slice(0, 60));
      ok(await p.eval(`getComputedStyle(document.querySelector('.cmd')).color`) === 'rgb(133, 142, 147)', 'command lines in --muted, readable on the page');
      await p.eval(`document.activeElement && document.activeElement.blur(); window.scrollTo(0, 0)`);
      const order = [];
      for (let i = 0; i < 5; i++) {
        await p.key('Tab');
        order.push(await p.eval(`(() => { const a = document.activeElement; return a.textContent.replace(/[0-9]+$/, '').trim() + (getComputedStyle(a).outlineStyle === 'none' ? ' (no ring)' : ''); })()`));
      }
      ok(order.join(',') === 'Activity,Repos,Graph,Savings,Settings', 'Tab goes through the bar\'s tabs in order with a focus ring: ' + order.join(','));
      await p.key('Enter');
      await p.waitFor(`location.hash === '#settings' && !!document.querySelector('.setting')`);
      ok(true, 'Enter on Settings opens it');
      // Each tab opens its view, marked in the bar and named in the view's header.
      const seen = [];
      for (const [tab, title] of [['repos', 'Repos'], ['savings', 'Savings'], ['graph', 'Graph'], ['activity', 'Activity'], ['settings', 'Settings']]) {
        await p.eval(`document.querySelector('.tab[data-tab=${tab}]').click()`);
        await p.waitFor(`location.hash.split('?')[0] === '#${tab}' && document.getElementById('view-title').textContent === '${title}' && document.querySelector('.tab[aria-current=page]').dataset.tab === '${tab}'`, 15000).catch(() => {});
        seen.push(await p.eval(`location.hash.split('?')[0] + ':' + document.getElementById('view-title').textContent + ':' + document.querySelector('.tab[aria-current=page]').dataset.tab`));
      }
      ok(seen.join(',') === '#repos:Repos:repos,#savings:Savings:savings,#graph:Graph:graph,#activity:Activity:activity,#settings:Settings:settings', 'the tabs open their views: ' + seen.join(','));
      // Settings holds what the status bar and the rail's foot showed.
      await p.waitFor(`[...document.querySelectorAll('.setting h2')].some((q) => q.textContent === 'Where Beacon keeps its state' || q.textContent === 'Home')`);
      const info = await p.eval(`[...document.querySelectorAll('.setting')].map((q) => q.textContent).join(' | ')`);
      ok(/Beacon [0-9.]+, build [0-9a-f]+, serving it at 127\.0\.0\.1:[0-9]+\./.test(info) && /daemon pid [0-9]+ · up /.test(info) && info.includes(h.home), 'Settings: the build, the address, pid, uptime and home: ' + info.slice(0, 80));
      // From 1,001 px up the bar stays one row: the tabs clear of Find, Find 28 px high, Copy LAN
      // link (when the machine has a LAN address) on one line, nothing wider than the window.
      for (const W of [1001, 1050, 1150, 1201, 1250]) {
        await p.send('Emulation.setDeviceMetricsOverride', { width: W, height: 900, deviceScaleFactor: 1, mobile: false });
        await sleep(300);
        const b = await p.eval(`(() => { const tabs = [...document.querySelectorAll('.tab')], f = document.getElementById('find').getBoundingClientRect(), c = document.querySelector('#lan-copy button'), r = document.createRange();
          if (c) r.selectNodeContents(c);
          return { tab: Math.round(tabs[tabs.length - 1].getBoundingClientRect().right), find: Math.round(f.left), findH: Math.round(f.height), wide: document.documentElement.scrollWidth > innerWidth,
            copyLines: c ? r.getClientRects().length : null, bar: Math.round(document.querySelector('.topbar').getBoundingClientRect().height) }; })()`);
        ok(b.tab <= b.find && b.findH === 28 && !b.wide && (b.copyLines === null || b.copyLines === 1) && b.bar === 48, W + ' px: the bar on one row, its tabs clear of Find: ' + JSON.stringify(b));
      }
      await p.send('Emulation.setDeviceMetricsOverride', { width: 800, height: 900, deviceScaleFactor: 1, mobile: false });
      await p.eval(`location.hash = '#activity'`);
      await p.waitFor(`document.querySelectorAll('.kpis .kpi').length === 5`);
      await sleep(400);
      const st = await p.eval(`(() => { const b = document.querySelector('.topbar').getBoundingClientRect(), m = document.getElementById('app').getBoundingClientRect(), k = [...document.querySelectorAll('.kpis .kpi')].map((q) => Math.round(q.getBoundingClientRect().top)), s = document.getElementById('find').getBoundingClientRect();
        return { bar: Math.round(b.height), above: b.bottom <= m.top, wide: document.documentElement.scrollWidth > innerWidth, find: Math.round(s.width), rows: [...new Set(k)].length, version: getComputedStyle(document.getElementById('version')).display }; })()`);
      ok(st.bar === 48 && st.above && !st.wide && st.find === 28 && st.rows === 3 && st.version === 'none', 'at 800 px one 48 px bar above the page, Find as an icon, the figures two to a row: ' + JSON.stringify(st));
      // Ctrl K does nothing while a dialog is open; closed, it opens the Graph tab with its search
      // box focused.
      await p.eval(`location.hash = '#repos'`);
      await p.waitFor(`[...document.querySelectorAll('#head-tools button')].some((b) => b.textContent === 'Add folder')`);
      await x.click('#head-tools button', 'Add folder');
      await p.waitFor(`document.getElementById('dialog').open`);
      await p.key('k', 2);
      await sleep(500);
      ok(await p.eval(`location.hash === '#repos' && document.getElementById('dialog').open`), 'Ctrl K with the Add folder dialog open changes nothing: ' + await x.hash());
      await p.eval(`document.getElementById('dialog').close()`);
      await p.key('k', 2);
      await p.waitFor(`document.activeElement && document.activeElement.id === 'graph-find'`, 60000).catch(() => {});
      ok(await p.eval(`(document.activeElement || {}).id`) === 'graph-find' && /^#graph/.test(await x.hash()), 'Ctrl K: ' + await x.hash() + ', focus on ' + await p.eval(`(document.activeElement || {}).id`));
      // Audit 15 U5, now the Repos tab's count: opened on the Graph tab, the tab counts too.
      await p.send('Page.addScriptToEvaluateOnNewDocument', { source: `window.__stub['stats.overview'] = () => ({ attention: [{ repo: 'r', name: 'r', text: 'to fix' }] })` });
      await x.open('#graph');
      await p.waitFor(`document.getElementById('attention-count').textContent !== ''`, 15000).catch(() => {});
      ok(await p.eval(`document.getElementById('attention-count').textContent`) === '1', 'opened on #graph, the Repos tab counts the items to fix: ' + await p.eval(`document.getElementById('attention-count').textContent`));
    },
  },
  {
    // Decision 0057: with a newer release in the home's stored check (`update.json`; the build
    // under test never checks, the runner sets BEACON_UPDATE_URL=off), a line under the bar names
    // it and links its page and how to upgrade, each in a new tab with no opener or referrer; the
    // bar stays one 48 px row above it. An address that is not one of the project's pages is no
    // link; a release that is not newer shows nothing. A LAN peer sees the line too.
    name: 'update notice',
    async run(p, x, h) {
      const file = path.join(h.home, 'update.json');
      const release = 'https://github.com/thxraph/beacon/releases/tag/v99.0.0';
      const upgrading = 'https://github.com/thxraph/beacon/blob/main/docs/upgrading.md';
      const store = (latest, url) => fs.writeFileSync(file, JSON.stringify({ latest: latest, url: url, published: '2026-11-30T09:00:00Z', checked: 1 }));
      const line = `(() => { const n = document.getElementById('update'), b = document.querySelector('.topbar').getBoundingClientRect(), r = n.getBoundingClientRect();
        return { hidden: n.hidden, text: n.textContent, title: n.title, links: [...n.querySelectorAll('a')].map((a) => [a.textContent, a.href, a.target, a.rel].join(' ')),
          bar: Math.round(b.height), under: r.top >= b.bottom - 1, fits: r.right <= innerWidth && n.scrollWidth <= n.clientWidth, wide: document.documentElement.scrollWidth > innerWidth }; })()`;
      const route = async (hash, ready) => { await p.eval('location.hash = ' + JSON.stringify(hash)); await p.waitFor(ready, 15000).catch(() => {}); };
      try {
        store('99.0.0', release);
        await x.open('#activity');
        await p.waitFor(`!document.getElementById('update').hidden`, 15000).catch(() => {});
        let u = await p.eval(line);
        ok(!u.hidden && /^Beacon 99\.0\.0 is available \(this is [0-9]+\.[0-9]+\.[0-9]+\)\. What's new How to upgrade$/.test(u.text) && u.title === 'Published 2026-11-30T09:00:00Z',
          'the line names the release and the running version: ' + JSON.stringify(u.text));
        ok(u.links.join(' | ') === `What's new ${release} _blank noopener noreferrer | How to upgrade ${upgrading} _blank noopener noreferrer`,
          'its links open the release and how to upgrade in a new tab: ' + u.links.join(' | '));
        ok(u.bar === 48 && u.under && u.fits && !u.wide, 'the bar stays one 48 px row above the line: ' + JSON.stringify({ bar: u.bar, under: u.under, fits: u.fits, wide: u.wide }));
        for (const W of [1250, 800, 360]) {
          await p.send('Emulation.setDeviceMetricsOverride', { width: W, height: 900, deviceScaleFactor: 1, mobile: false });
          await sleep(300);
          u = await p.eval(line);
          // Under 720 px the views themselves may be wider than the window; the line wraps in it.
          ok(u.bar === 48 && u.under && u.fits && (W < 720 || !u.wide), W + ' px: the line under the bar and within the window: ' + JSON.stringify({ bar: u.bar, under: u.under, fits: u.fits, wide: u.wide }));
        }
        await p.send('Emulation.clearDeviceMetricsOverride', {});
        store('99.0.0', 'https://example.com/thxraph/beacon/releases/tag/v99.0.0');
        await route('#repos', `document.querySelectorAll('#update a').length === 1`);
        u = await p.eval(line);
        ok(!u.hidden && u.links.join(' | ') === `How to upgrade ${upgrading} _blank noopener noreferrer`, 'an address that is not the project\'s is no link: ' + u.links.join(' | '));
        const ip = await lanAddress();
        if (ip) {
          store('99.0.0', release);
          await p.go(h.url.replace('127.0.0.1', ip) + '#activity');
          await p.waitFor(`!document.getElementById('access').hidden && !document.getElementById('update').hidden`, 15000).catch(() => {});
          u = await p.eval(line);
          ok(!u.hidden && u.links.length === 2, 'a LAN peer sees the line and its links: ' + JSON.stringify(u.text));
          await x.open('#activity');
        } else console.log('# no LAN address on this machine: the line for a LAN peer is not checked');
        store('0.0.1', release);
        await route('#savings', `document.getElementById('update').hidden`);
        ok(await p.eval(`document.getElementById('update').hidden`), 'a release that is not newer shows nothing');
        fs.rmSync(file);
        await route('#activity', `document.getElementById('update').hidden`);
        ok(await p.eval(`document.getElementById('update').hidden`), 'no stored check shows nothing');
      } finally { fs.rmSync(file, { force: true }); }
    },
  },
  {
    // Decision 0048, "The switch": Settings shows the read gate's switch beside the unlisted
    // policy (decision 0052: the mockup's layout); switching it off writes it to the repo list and
    // keeps the focus on it, and a repo whose profile sets its own is named under it.
    name: 'settings read gate',
    repos: ['small'],
    async run(p, x, h) {
      const prof = path.join(h.home, 'profiles', 'small.toml'), orig = fs.readFileSync(prof);
      const checked = `(() => { const n = document.getElementById('read-gate'); return n ? n.getAttribute('aria-checked') : null; })()`;
      const said = () => h.beacon('repo', 'read-gate');
      try {
        fs.appendFileSync(prof, '\n[hooks]\nread_gate = true\n');
        await x.open('#settings');
        await p.waitFor(`!!document.getElementById('read-gate')`);
        ok(await p.eval(checked) === 'true', 'the read gate starts on: ' + await p.eval(checked));
        const foot = await p.eval(`[...document.querySelectorAll('.setting')].find((q) => q.querySelector('h2').textContent === 'Read gate').querySelector('p.overrides').textContent`);
        ok(foot === 'Set by their profile ([hooks] read_gate): small on.', 'the repo that sets its own: ' + foot);
        await p.eval(`document.getElementById('read-gate').focus()`);
        await p.key(' ');
        await p.waitFor(`(() => { const n = document.getElementById('read-gate'); return !!n && n.getAttribute('aria-checked') === 'false'; })()`);
        ok(/^read gate: off {2}\(/.test(said()) && await p.eval(`document.activeElement.id`) === 'read-gate', 'Off written to the list, the focus kept: ' + said());
        await p.eval(`document.getElementById('read-gate').click()`);
        await p.waitFor(`(() => { const n = document.getElementById('read-gate'); return !!n && n.getAttribute('aria-checked') === 'true'; })()`);
        ok(/^read gate: on {2}\(/.test(said()), 'On again: ' + said());
        const pressed = await p.eval(`[...document.querySelectorAll('.seg2 button')].map((b) => b.textContent + ':' + b.getAttribute('aria-pressed')).join(',')`);
        ok(pressed === 'Track:true,Ignore:false', 'the unlisted policy as Track and Ignore: ' + pressed);
      } finally { fs.writeFileSync(prof, orig); }
    },
  },
  {
    // Decision 0043: opened from another computer (here: through this machine's LAN address, which
    // the daemon sees as a peer on the LAN) the page is read-only: it says so once, draws no
    // control that changes something or browses folders, and the Activity and Graph tabs (the
    // map, the levels, the Impact and Changed overlays, 2D) draw without an error or a refused
    // call. Without a LAN address the daemon's read-only flag is forced in the page instead.
    name: 'read-only from the LAN',
    async run(p, x, h) {
      const ip = await lanAddress();
      if (!ip) {
        console.log('# no LAN address on this machine: the read-only flag is forced in the page');
        await p.send('Page.addScriptToEvaluateOnNewDocument', { source: `window.__stub.daemon = () => ({ version: '-', pid: 0, uptime_seconds: 0, home: '-', read_only: true, machine: 'this machine' })` });
      }
      const base = ip ? h.url.replace('127.0.0.1', ip) : h.url;
      const R = h.repo('big');
      const WRITE = ['Add folder', 'Check folder', 'Track', 'Ignore', 'Pause', 'Resume', 'Remove', 'Sync', 'Sync now', 'Forget', 'Leave out of search', 'Never index', 'Include again', 'Add pattern', 'Copy LAN link'];
      const writes = () => p.eval(`[...document.querySelectorAll('button, input[type=radio]')].map((b) => b.getAttribute('role') === 'switch' ? 'switch' : b.textContent || b.type).filter((t) => ${JSON.stringify(WRITE.concat(['radio', 'switch']))}.includes(t))`);
      const heading = (t) => `[...document.querySelectorAll('.panel h2, .setting h2')].some((q) => q.textContent === ${JSON.stringify(t)})`;
      const errors = () => p.eval(`[...document.querySelectorAll('p.error')].map((e) => e.textContent).filter(Boolean)`);
      const to = async (hash, ready) => { await p.eval('location.hash = ' + JSON.stringify(hash)); await p.waitFor(ready, 60000); };

      await mcp(h, h.dir('big'), 'lan-pagecheck', await reads(h.dir('big'), 2));
      await p.go(base + '#repos');
      await p.waitFor(`!!document.querySelector('.repo-row') && ${heading('Languages')}`);
      const said = await p.eval(`document.getElementById('access').hidden ? '(hidden)' : document.getElementById('access').textContent`);
      ok(/^Read-only: open the page on .+ to change things\.$/.test(said) && !(await p.eval(`!!document.querySelector('#lan-copy button')`)), 'the line under the bar says it once, and the bar has no Copy LAN link: ' + said);
      let w = await writes();
      ok(!w.length && !(await p.eval(`[...document.querySelectorAll('.repo-row button')].some((b) => b.textContent === 'Profile')`)), 'Repos: no control that changes something' + (w.length ? ': ' + w.join(', ') : ''));
      await x.click('.repos-table button.link', 'big');
      await p.waitFor(`${heading('Folders')} && !!document.querySelector('.crumbs')`);
      w = await writes();
      ok(!w.length && !(await p.eval(heading('Patterns'))), 'a repo: no Sync now, Forget, folder buttons or Patterns' + (w.length ? ': ' + w.join(', ') : ''));
      await to('#settings', heading('Repos that aren\'t listed') + ' && ' + heading('Read gate'));
      w = await writes();
      ok(!w.length, 'Settings: the policy and the read gate as sentences, no switch or choice' + (w.length ? ': ' + w.join(', ') : ''));

      // Activity: every period and the repo filter.
      await to('#activity', heading('Per tool'));
      for (const label of ['Today', '30 days', 'All', '7 days']) {
        await x.click('#period button', label);
        await p.waitFor(`(() => { const b = [...document.querySelectorAll('#period button')].find((q) => q.textContent === ${JSON.stringify(label)}); return b && b.getAttribute('aria-pressed') === 'true'; })() && ${heading('Per tool')}`);
      }
      await p.eval(`(() => { const s = document.getElementById('activity-repo'); s.value = s.options[1].value; s.dispatchEvent(new Event('change')); })()`);
      await p.waitFor(`document.getElementById('activity-repo').value !== '' && ${heading('Per tool')}`);
      let e = await errors();
      ok(!e.length, 'Activity draws for each period and a repo' + (e.length ? ': ' + e.join(' | ') : ''));

      // Savings: the figures, the read gate and the reports, for each period, with nothing to change.
      await to('#savings', `!!document.getElementById('savings-never') && ${heading('The read gate')} && ${heading('Benchmark results')}`);
      for (const label of ['Today', '7 days', 'Since the first call']) {
        await x.click('#period button', label);
        await p.waitFor(`(() => { const b = [...document.querySelectorAll('#period button')].find((q) => q.textContent === ${JSON.stringify(label)}); return b && b.getAttribute('aria-pressed') === 'true'; })() && !!document.getElementById('savings-never')`);
      }
      e = await errors();
      w = await writes();
      ok(!e.length && !w.length && await p.eval(`document.getElementById('savings-never').title !== '0 tokens'`), 'Savings draws its figures for each period, no control' + (e.length || w.length ? ': ' + e.concat(w).join(' | ') : ''));

      // Graph: the map with Changed (a changed file) and Impact, each level, and 2D.
      const f = path.join(h.dir('big'), 'src/modules/core/hooks/hooks1.ts'), orig = fs.readFileSync(f);
      fs.appendFileSync(f, '\nexport const touched = 1;\n');
      try {
        await p.eval(`location.hash = '#graph?repo=${R}'`);
        await x.settle();
        await x.click('.goverlay button', 'Changed');
        await p.waitFor(`[...document.querySelectorAll('.gside h2')].some((h) => /^Changed \\(\\d+\\)/.test(h.textContent))`);
        await x.click('.gside button.link', 'core');
        await sleep(300);
        await x.click('.goverlay button', 'Impact');
        await sleep(300);
        ok((await x.inspect('s.lit')) > 0, 'the map: Changed and Impact drawn, lit ' + await x.inspect('s.lit'));
      } finally { fs.writeFileSync(f, orig); }
      for (const rest of ['&level=modules', '&level=module&target=core', '&level=file&target=' + encodeURIComponent('src/modules/core/index.ts'), '&level=symbol&target=core_model21']) {
        await x.to('#graph?repo=' + R + rest);
        await x.settle();
      }
      // N1 (sixth audit): the symbol's card holds no source text from the LAN: its kind and
      // name in place of the signature, and the pointer line without it.
      if (ip) {
        const sym = await p.eval(`(() => { const c = document.querySelector('.gpointer code'), s = document.querySelector('.gsig'); return { pointer: c && c.textContent, sig: s && s.textContent }; })()`);
        ok(/^\S+:\d+-\d+  core_model21  \[[0-9a-f]{7}\]$/.test(sym.pointer || '') && /^\w+ core_model21$/.test(sym.sig || ''),
          'the symbol from the LAN: kind, name and place only: ' + JSON.stringify(sym));
      }
      await x.click('.gbar button', '2D');
      await p.waitFor(`!!document.querySelector('.gcanvas:not(.is3d) .gsvg')`);
      await x.click('.gbar button', '3D');
      await x.settle();
      e = await errors();
      ok(!e.length, 'Graph: the map, every level and 2D drawn' + (e.length ? ': ' + e.join(' | ') : ''));

      // This machine keeps every control, and the bar offers Copy LAN link, its title naming
      // the LAN address without its token; no read-only line.
      await p.go(h.url + '#repos');
      await p.waitFor(`!!document.querySelector('.repo-row')`);
      const access = await p.eval(`(() => { const b = document.querySelector('#lan-copy button'); return (document.getElementById('access').hidden ? '' : 'read-only line; ') + (b ? b.textContent + ': ' + b.title : 'no button'); })()`);
      ok((await writes()).includes('Add folder') && (ip ? access.startsWith('Copy LAN link: Copy the read-only address for other computers on the network: http://' + ip + ':') && !/t=/.test(access) : access === 'no button'),
        'this machine: Add folder, and the LAN address without its token: ' + access);
    },
  },
  {
    // Decision 0052 (2026-11-24): each line of Needs attention has the button that fixes it and
    // the command under it; Fix all lists what it does (naming the removal) and what it leaves,
    // runs the fixes one at a time and clears their lines, writing nothing into a repo; a single
    // Remove from Beacon asks first; Open profile opens the repo; read-only, no button. The
    // trouble is made in the scratch home and its scratch repos, and removed at the end.
    name: 'needs attention',
    repos: ['small'],
    async run(p, x, h) {
      const run = (cwd, cmd, ...args) => require('child_process').execFileSync(cmd, args, { cwd, stdio: ['ignore', 'pipe', 'pipe'] }).toString();
      const git = (cwd, ...args) => run(cwd, 'git', '-c', 'user.name=t', '-c', 'user.email=t@example.com', ...args);
      const made = (name) => {
        const dir = path.join(h.root, 'att', name);
        fs.mkdirSync(dir, { recursive: true });
        fs.writeFileSync(path.join(dir, 'a.txt'), 'a\n');
        git(dir, 'init', '-q');
        git(dir, 'add', '.');
        git(dir, 'commit', '-q', '-m', 'one');
        return dir;
      };
      const wt = path.join(h.root, 'att', 'small-linked');
      git(h.dir('small'), 'worktree', 'add', '-q', wt);
      h.beacon('repo', 'sync', wt);
      const keep = made('keepout');
      for (let i = 0; i <= 500; i++) { fs.mkdirSync(path.join(keep, 'big'), { recursive: true }); fs.writeFileSync(path.join(keep, 'big', 'f' + i + '.txt'), 'x\n'); }
      h.beacon('repo', 'add', keep);
      const gone = made('gone');
      h.beacon('repo', 'add', gone);
      fs.rmSync(gone, { recursive: true, force: true });
      const broken = made('broken');
      h.beacon('repo', 'add', broken);
      fs.rmSync(path.join(h.home, 'profiles', 'broken.toml'));
      fs.writeFileSync(path.join(broken, '.beacon.toml'), '[nonsense]\n');
      // Last: every `repo add` prunes the worktrees whose folder is gone.
      fs.rmSync(wt, { recursive: true, force: true });
      const keepStatus = git(keep, 'status', '--porcelain');

      const tok = /[?&]t=([0-9a-f]+)/.exec(h.url)[1];
      const overview = () => p.eval(`fetch('/api/stats.overview', { method: 'POST', headers: { 'Content-Type': 'application/json', 'X-Beacon-Token': '${tok}' }, body: '{}' }).then((r) => r.json()).then((j) => j.result)`);
      const lines = () => p.eval(`[...document.querySelectorAll('.att-list > li:not(.att-clear)')].map((li) => ({ name: li.querySelector('strong').textContent,
        button: [...li.querySelectorAll('.att-act button')].map((b) => b.textContent).join(','), cmd: (li.querySelector('.att-cmd') || {}).textContent || '',
        hint: (li.querySelector('.att-hint') || {}).textContent || '' }))`);
      const byName = (ls) => Object.fromEntries(ls.map((l) => [l.name, l]));
      await x.open('#repos');
      await p.waitFor(`document.querySelectorAll('.att-list > li').length >= 4`);
      const o = await overview();
      let l = byName(await lines());
      ok(l.gone && l.gone.button === 'Remove from Beacon' && l.small && l.small.button === 'Forget it' && l.keepout && l.keepout.button === 'Keep it out' &&
        l.broken && l.broken.button === 'Open profile', 'a button per line: ' + JSON.stringify(Object.values(l).map((y) => y.name + ' ' + y.button)));
      const cmds = Object.fromEntries(o.attention.map((a) => [a.name, (a.fix || []).map((s) => s.command).join('; ')]));
      ok(['gone', 'small', 'keepout', 'broken'].every((n) => l[n].cmd === cmds[n]) && l.gone.cmd === 'beacon repo remove gone' &&
        /^beacon repo exclude keepout --never 'big\/\*\*'; beacon repo sync \S+keepout$/.test(l.keepout.cmd) && l.broken.cmd === '',
        'the command under each line: ' + JSON.stringify(cmds));
      ok(l.keepout.hint === 'In the repo you can gitignore it, delete it, or track part of it. Beacon does not change the repo.', 'the left-out folder\'s hint: ' + l.keepout.hint);
      const head = await p.eval(`({ all: document.getElementById('att-fix-all').textContent, sum: document.querySelector('.att-sum').textContent, count: document.querySelector('.att-count').textContent })`);
      ok(head.all === 'Fix all (3)' && head.sum === '1 needs you' && head.count === '4', 'the head: ' + JSON.stringify(head));

      // A single removal asks first, with the repo card's Remove dialog.
      await p.eval(`[...document.querySelectorAll('.att-act button')].find((b) => b.textContent === 'Remove from Beacon').click()`);
      await p.waitFor(`document.getElementById('dialog').open`);
      const asked = await p.eval(`document.querySelector('#dialog h2').textContent`);
      await x.click('#dialog button', 'Cancel');
      ok(asked === 'Remove gone' && (await lines()).length === 4, 'Remove from Beacon asks first: ' + asked);

      // Fix all: what it does, the removal named, the profile left; then each line's progress.
      await p.eval(`window.__att = []; new MutationObserver(() => { for (const s of document.querySelectorAll('.att-state')) if (__att[__att.length - 1] !== s.textContent) __att.push(s.textContent); })
        .observe(document.getElementById('app'), { subtree: true, childList: true, characterData: true })`);
      await p.eval(`document.getElementById('att-fix-all').click()`);
      await p.waitFor(`document.getElementById('dialog').open`);
      const plan = await p.eval(`({ items: [...document.querySelectorAll('#dialog .att-plan li')].map((li) => li.textContent), text: document.getElementById('dialog').textContent,
        go: [...document.querySelectorAll('#dialog button')].map((b) => b.textContent) })`);
      ok(plan.items.length === 3 && plan.items.includes('Remove gone from Beacon: deletes its index data, keeps its profile.') &&
        plan.items.some((t) => t.startsWith('Forget it: small, the worktree ')) && plan.items.some((t) => t.startsWith('Keep it out: keepout, ')) &&
        plan.text.includes('Left for you: the profile of broken does not parse; Open profile shows it.') && plan.go.includes('Fix 3'),
      'Fix all lists what it does: ' + JSON.stringify(plan.items));
      // Keep it out's sync fails (stubbed): its error stays under its line after the run, the
      // card is not loaded again, and the focus is on its button.
      await p.eval(`window.__stub['repo.sync'] = () => { throw new Error('stubbed'); }`);
      await x.click('#dialog button', 'Fix 3');
      const settled = `(() => { const ls = [...document.querySelectorAll('.att-list > li strong')].map((q) => q.textContent).join(); return ls === %s && !document.querySelector('.att-state'); })()`;
      await p.waitFor(settled.replace('%s', JSON.stringify('broken,keepout')), 60000);
      await sleep(1500);
      const failed = await p.eval(`(() => { const li = [...document.querySelectorAll('.att-list > li')].find((q) => q.querySelector('strong').textContent === 'keepout');
        const a = document.activeElement; return { error: li.querySelector('.att-error').textContent, focus: a === document.body ? 'body' : a.textContent, lines: document.querySelectorAll('.att-list > li').length }; })()`);
      ok(failed.error === 'the daemon does not answer; run beacon ui again' && failed.focus === 'Keep it out' && failed.lines === 2,
        'a failed fix keeps its error after Fix all, the focus on its button: ' + JSON.stringify(failed));
      // A single fix: Keep it out again; the view loads again and the focus stays in the card.
      await p.eval(`delete window.__stub['repo.sync']`);
      await p.eval(`(() => { const b = [...document.querySelectorAll('.att-act button')].find((q) => q.textContent === 'Keep it out'); b.focus(); b.click(); })()`);
      await p.waitFor(settled.replace('%s', JSON.stringify('broken')), 60000);
      const focus = await p.eval(`(() => { const a = document.activeElement; return a === document.body ? 'body' : a.id || a.textContent; })()`);
      ok(focus === 'att-title', 'after a single fix the focus is on the heading of the card: ' + focus);
      const seen = await p.eval('window.__att || []');
      ok(['Forgetting…', 'Saving…', 'Removing…', 'Fixed'].every((s) => seen.includes(s)), 'each line showed its progress: ' + seen.join(', '));
      const after = await overview();
      const allHidden = await p.eval(`document.getElementById('att-fix-all').hidden`);
      ok(after.attention.map((a) => a.kind).join() === 'profile' && allHidden && (await lines())[0].button === 'Open profile',
        'only the profile is left, and no Fix all: ' + after.attention.map((a) => a.kind).join());
      const profileText = fs.readFileSync(path.join(h.home, 'profiles', 'keepout.toml'), 'utf8');
      ok(profileText.includes('"big/**"') && git(keep, 'status', '--porcelain') === keepStatus && !fs.existsSync(path.join(keep, '.beacon.toml')) &&
        fs.readdirSync(path.join(keep, 'big')).length === 501, 'Keep it out edited the home profile, not the repo: ' + keepStatus.trim());

      // A line of contents still to index (made up: indexing leaves none here), read-only, and
      // Open profile.
      await p.eval(`window.__stub['stats.overview'] = () => { const o = ${JSON.stringify(after)}; o.attention.push({ kind: 'pending', repo: o.attention[0].repo, name: 'broken', text: '3 contents of broken are still to index; the next call in it indexes them.',
        fix: [{ method: 'repo.sync', params: { root: 'C:/x' }, command: 'beacon repo sync C:/x' }] }); return o; }`);
      await p.eval(`location.hash = '#activity'`);
      await p.waitFor(`!document.querySelector('.att-card')`);
      await p.eval(`location.hash = '#repos'`);
      await p.waitFor(`document.querySelectorAll('.att-list > li').length === 2`);
      l = await lines();
      ok(l[1].button === 'Index now' && l[1].cmd === 'beacon repo sync C:/x' && await p.eval(`document.getElementById('att-fix-all').textContent`) === 'Fix all (1)',
        'contents still to index: ' + JSON.stringify(l[1]));
      await p.eval(`delete window.__stub['stats.overview']`);
      await x.click('.att-act button', 'Open profile');
      await p.waitFor(`/^#repo\\//.test(location.hash)`);
      ok(/broken/.test(await x.hash()), 'Open profile opens the repo: ' + await x.hash());
      await p.send('Page.addScriptToEvaluateOnNewDocument', { source: `window.__stub.daemon = () => ({ version: '-', pid: 0, uptime_seconds: 0, home: '-', read_only: true, machine: 'this machine' })` });
      await p.go(h.url + '#repos');
      await p.waitFor(`!!document.querySelector('.att-list strong')`);
      const ro = await p.eval(`({ buttons: document.querySelectorAll('.att-card button').length, text: document.querySelector('.att-msg').textContent, foot: !!document.querySelector('.att-foot') })`);
      ok(!ro.buttons && !ro.foot && /^The profile of broken does not parse/.test(ro.text), 'read-only: the sentence, no button: ' + JSON.stringify(ro));

      // Leave the home as the other checks expect it.
      fs.rmSync(path.join(broken, '.beacon.toml'));
      h.beacon('repo', 'remove', 'broken');
      h.beacon('repo', 'remove', 'keepout', '--profile');
      git(h.dir('small'), 'worktree', 'prune');
      fs.rmSync(path.join(h.root, 'att'), { recursive: true, force: true });
    },
  },
  {
    // Decision 0080: each level of the board draws (the repo's modules, a module, a folder, a
    // file), the same answer gives the same drawing, and the Board · 3D map · Graph switch.
    name: 'board levels',
    async run(p, x, h) {
      const R = h.repo('big');
      await x.open('#graph?repo=' + R + '&level=board');
      await p.waitFor(boardReady, 60000);
      let cards = await p.eval(boardCards);
      ok(cards.length === 40 && cards.every((c) => c.kind === 'module'), 'the repo: 40 module cards: ' + cards.length);
      const views = await p.eval(`[...document.querySelectorAll('.gviews button')].map((b) => b.textContent + ':' + b.getAttribute('aria-pressed')).join(',')`);
      ok(views === 'Board:true,3D map:false,Graph:false', 'the switch: ' + views);
      const first = cards.map((c) => c.t).join(';');
      await toBoard(p, '#graph?repo=' + R + '&level=board&module=core');
      cards = await p.eval(boardCards);
      const pills = await p.eval(`[...document.querySelectorAll('.gsvg.board .bpill')].length`);
      ok(cards.length >= 5 && cards.some((c) => c.kind === 'folder') && pills > 0, 'a module: ' + cards.length + ' cards, ' + pills + ' pills');
      await toBoard(p, '#graph?repo=' + R + '&level=board&module=core&folder=src%2Fmodules%2Fcore%2Fmodel');
      cards = await p.eval(boardCards);
      ok(cards.length >= 2 && cards.every((c) => c.kind === 'code'), 'a folder: ' + cards.length + ' file cards');
      const file = 'src/modules/core/model/' + cards[0].label;
      await toBoard(p, '#graph?repo=' + R + '&level=board&file=' + encodeURIComponent(file));
      cards = await p.eval(boardCards);
      ok(cards.length >= 2 && cards.every((c) => c.kind === 'symbol'), 'a file: ' + cards.length + ' symbol cards');
      const crumbs = await p.eval(`document.querySelector('.gcrumbs').textContent`);
      ok(crumbs === 'board›core›' + file.split('/').pop(), 'the trail: ' + crumbs);
      // The same answer, the same drawing.
      await toBoard(p, '#graph?repo=' + R + '&level=board&again=1');
      const again = (await p.eval(boardCards)).map((c) => c.t).join(';');
      ok(first === again, 'the repo drawn twice: the same places');
      await x.click('.gviews button', '3D map');
      await x.settle();
      ok(!/level=/.test(await x.hash()), 'the switch to the 3D map: ' + (await x.hash()).slice(-40));
      await x.click('.gviews button', 'Board');
      await p.waitFor(boardReady, 60000);
      ok(/level=board$/.test(await x.hash()), 'and back to the board: …' + (await x.hash()).slice(-30));
    },
  },
  {
    // Decision 0080, 2.6: going in by a double click and Enter, up by Backspace and the trail,
    // back and forward, and an address with a space and `#` in a folder's name round-trips.
    name: 'board moves',
    repos: ['odd'],
    async run(p, x, h) {
      const R = h.repo('odd');
      await x.open('#graph?repo=' + R + '&level=board');
      await p.waitFor(boardReady, 60000);
      let labels = (await p.eval(boardCards)).map((c) => c.label);
      ok(labels.join(',') === 'a b/,(files in src)', 'the repo of folders: ' + labels.join(','));
      const fresh = async (act, re) => {
        await p.eval(`document.querySelectorAll('.gsvg.board').forEach((s) => s.classList.add('old'))`);
        await act();
        await p.waitFor(`${re}.test(location.hash) && !!document.querySelector('.gsvg.board:not(.old) .bhead')`, 60000);
        await sleep(200);
      };
      await fresh(() => clickCard(p, 'a b/', 2), '/folder=src%2Fa%20b$/');
      labels = (await p.eval(boardCards)).map((c) => c.label);
      ok(labels.join(',') === '#x/,y/', 'a double click goes into a b/: ' + labels.join(','));
      // Enter on a focused card goes in.
      await p.eval(`[...document.querySelectorAll('.gsvg.board .bcard')].find((g) => g.querySelector('.btitle').textContent === '#x/').focus()`);
      await fresh(() => p.key('Enter'), '/folder=src%2Fa%20b%2F%23x$/');
      const hash = await p.eval('location.hash');
      labels = (await p.eval(boardCards)).map((c) => c.label);
      ok(labels.length === 20 && labels.includes('hash0.ts'), 'Enter goes into #x/: ' + labels.length + ' files; ' + hash.slice(-40));
      // The address alone gives the same level.
      await p.go(h.url + hash);
      await p.waitFor(boardReady, 60000);
      const title = await p.eval(`document.querySelector('.gpin h2').textContent`);
      ok(title === 'src/a b/#x/' && (await p.eval(boardCards)).length === 20, 'the address round-trips: ' + title);
      // Backspace goes up, then the trail, then back and forward.
      await p.eval(`document.querySelector('.gsvg.board .bcard').focus()`);
      await fresh(() => p.key('Backspace'), '/folder=src%2Fa%20b$/');
      ok((await p.eval(boardCards)).map((c) => c.label).join(',') === '#x/,y/', 'Backspace goes up to a b/');
      await fresh(() => p.eval(`[...document.querySelectorAll('.gcrumbs a')].find((a) => a.textContent === 'board').click()`), '/level=board$/');
      ok((await p.eval(boardCards)).length === 2, 'the trail goes up to the repo');
      await fresh(() => p.eval('history.back()'), '/folder=src%2Fa%20b$/');
      ok((await p.eval(boardCards)).map((c) => c.label).join(',') === '#x/,y/', 'back returns to a b/');
      await fresh(() => p.eval('history.forward()'), '/level=board$/');
      ok((await p.eval(boardCards)).length === 2, 'forward returns to the repo');
    },
  },
  {
    // 2.4 and 9.2: between cards only the hovered or chosen card's lines show, or all with
    // Lines; a choice dims the cards with no line to it, labels its lines with their counts and
    // borders its pills; Escape and a click on the empty board clear it. 0 fits, F the window.
    name: 'board lines and focus',
    async run(p, x, h) {
      const R = h.repo('big');
      await x.open('#graph?repo=' + R + '&level=board&module=core');
      await p.waitFor(boardReady, 60000);
      const shown = `[...document.querySelectorAll('.gsvg.board .blink.binner')].filter((g) => getComputedStyle(g).display !== 'none').length`;
      const all = await p.eval(`document.querySelectorAll('.gsvg.board .blink.binner').length`);
      ok(all > 0 && await p.eval(shown) === 0, 'no line between cards at first, of ' + all);
      const cards = await p.eval(boardCards);
      // A card with a line to another card: hovered, its lines show, and only those.
      const from = await p.eval(`document.querySelector('.gsvg.board .blink.binner').dataset.from`);
      const c0 = cards.find((c) => c.id === from);
      await p.mouse('mouseMoved', c0.x, c0.y);
      await sleep(150);
      const hovered = await p.eval(shown);
      const its = await p.eval(`[...document.querySelectorAll('.gsvg.board .blink.binner')].filter((g) => g.dataset.from === ${JSON.stringify(from)} || g.dataset.to === ${JSON.stringify(from)}).length`);
      await x.click('.gbar button', 'Lines');
      const withLines = await p.eval(shown);
      await x.click('.gbar button', 'Lines');
      ok(hovered > 0 && hovered === its && withLines === all, 'hovered: ' + hovered + ' lines of its ' + its + '; with Lines: ' + withLines + ' of ' + all);
      await p.mouse('mouseMoved', 5, 5);
      await clickCard(p, c0.label, 1);
      await sleep(200);
      const s = await p.eval(`(() => { const cards = ${boardCards}; return { dim: cards.filter((c) => c.dim).length, cards: cards.length,
        counts: document.querySelectorAll('.gsvg.board .bcounts g').length, on: document.querySelectorAll('.gsvg.board .blink.on').length,
        pills: document.querySelectorAll('.gsvg.board .bpill.linked').length, opacity: (() => { const d = document.querySelector('.gsvg.board .bcard.dim'); return d ? getComputedStyle(d).opacity : null; })(),
        pin: document.querySelector('.gpin h2').textContent }; })()`);
      ok(s.counts === s.on && s.on > 0 && s.pin === c0.label && (s.dim === 0 || s.opacity === '0.3'), 'a choice: ' + JSON.stringify(s));
      await p.key('Escape');
      await sleep(150);
      ok(await p.eval(`document.querySelectorAll('.gsvg.board .node.dim, .gsvg.board .bcounts g').length`) === 0, 'Escape clears it');
      await clickCard(p, c0.label, 1);
      await sleep(150);
      const box = await p.eval(`(() => { const r = document.querySelector('.gsvg.board').getBoundingClientRect(); return [r.left + 8, r.bottom - 8]; })()`);
      await p.mouse('mousePressed', box[0], box[1], { button: 'left', clickCount: 1 });
      await p.mouse('mouseReleased', box[0], box[1], { button: 'left', clickCount: 1 });
      await sleep(150);
      ok(await p.eval(`document.querySelectorAll('.gsvg.board .node.dim').length`) === 0, 'a click on the empty board clears it');
      // 0 fits again after a zoom, as the Fit button does at the same size; F fills the window
      // and leaves it.
      const t = `document.querySelector('.gsvg.board > g').getAttribute('transform')`;
      await x.click('.gtools button', '+');
      const t1 = await p.eval(t);
      await p.eval(`document.querySelector('.gsvg.board .bcard').focus()`);
      await p.key('0');
      const t2 = await p.eval(t);
      await x.click('.gtools button', 'Fit');
      const t3 = await p.eval(t);
      ok(t1 !== t2 && t2 === t3, '0 fits: ' + t1 + ' -> ' + t2 + ' (Fit: ' + t3 + ')');
      await p.key('F');
      await sleep(200);
      const on = await p.eval(`document.documentElement.classList.contains('gfull')`);
      await p.key('F');
      await sleep(200);
      ok(on && !(await p.eval(`document.documentElement.classList.contains('gfull')`)), 'F fills the window and leaves it');
      // The window changes size: untouched, the board is fitted again (audit 46 P3).
      await p.send('Emulation.setDeviceMetricsOverride', { width: 1300, height: 800, deviceScaleFactor: 1, mobile: false });
      await sleep(600);
      const after = await p.eval(t);
      await x.click('.gtools button', 'Fit');
      const fitted = await p.eval(t);
      ok(after === fitted && after !== t3, 'a smaller window refits the board: ' + after + ' (Fit: ' + fitted + ')');
      await p.send('Emulation.setDeviceMetricsOverride', { width: 1600, height: 1000, deviceScaleFactor: 1, mobile: false });
    },
  },
  {
    // 9.3: the search box lights the cards: a file card holding a hit gets a ring, a folder card
    // counts the hits under it, and Enter goes into the first card with a hit.
    name: 'board search',
    repos: ['big', 'mixed'],
    async run(p, x, h) {
      const R0 = h.repo('mixed');
      // A folder of the files in no module counts no hit in a module under its path (audit 46).
      await x.open('#graph?repo=' + R0 + '&level=board&folder=');
      await p.waitFor(boardReady, 60000);
      const find = (q) => p.eval(`(() => { const i = document.getElementById('graph-find'); i.focus(); i.value = ${JSON.stringify(q)}; i.dispatchEvent(new Event('input')); })()`);
      await find('specialThing');
      await p.waitFor(`!document.querySelector('#graph-results').hidden && !document.querySelector('#graph-results').classList.contains('stale')`, 30000);
      const src = () => p.eval(`(${boardCards}).find((c) => c.label === 'src/')`);
      ok((await src()) && (await src()).match === '', 'a hit in a module under src/ marks no (no module) card: ' + JSON.stringify(await src()));
      await find('srcfile3');
      await p.waitFor(`[...document.querySelectorAll('.gsvg.board .bmatch')].some((m) => m.textContent)`, 30000);
      ok(/^\d+ match(es)? inside$/.test((await src()).match), 'a hit in a file of src/ marks it: ' + (await src()).match);
      await find('');
      const R = h.repo('big');
      await x.open('#graph?repo=' + R + '&level=board&module=core');
      await p.waitFor(boardReady, 60000);
      await p.eval(`(() => { const i = document.getElementById('graph-find'); i.focus(); i.value = 'core_model1'; i.dispatchEvent(new Event('input')); })()`);
      await p.waitFor(`[...document.querySelectorAll('.gsvg.board .bmatch')].some((m) => m.textContent)`, 30000);
      const cards = await p.eval(boardCards);
      const model = cards.find((c) => c.label === 'model/');
      ok(model && /^\d+ match(es)? inside$/.test(model.match), 'the model/ folder counts its hits: ' + (model && model.match));
      await p.eval(`document.querySelectorAll('.gsvg.board').forEach((s) => s.classList.add('old'))`);
      await p.eval(`document.getElementById('graph-find').focus()`);
      await p.key('Enter');
      await p.waitFor(`/folder=/.test(location.hash) && !!document.querySelector('.gsvg.board:not(.old) .bhead')`, 60000);
      const went = await p.eval('decodeURIComponent(location.hash)');
      ok(cards.filter((c) => c.match).some((c) => went.endsWith('folder=src/modules/core/' + c.label.replace(/\/$/, ''))), 'Enter goes into a card with hits: …' + went.slice(-40));
      await p.eval(`(() => { const i = document.getElementById('graph-find'); i.value = 'core_model1'; i.dispatchEvent(new Event('input')); })()`);
      await p.waitFor(`document.querySelectorAll('.gsvg.board .bcard.hit').length > 0`, 30000);
      const hit = (await p.eval(boardCards)).filter((c) => c.hit).map((c) => c.label);
      ok(hit.length > 0 && hit.every((l) => /^model1/.test(l)), 'file cards with a hit get a ring: ' + hit.join(','));
    },
  },
  {
    // 9.4 and 2.7: copy for the agent gives each kind's text; Open in editor follows the
    // setting and encodes the path; neither link nor clipboard on a page without both.
    name: 'board copy and editor',
    async run(p, x, h) {
      const R = h.repo('big');
      await p.send('Page.addScriptToEvaluateOnNewDocument', { source: `window.__copied = []; Object.defineProperty(navigator, 'clipboard', { value: { writeText: (t) => { window.__copied.push(t); return Promise.resolve(); } } });` });
      const copied = async (label) => {
        await p.eval(`window.__copied = []; [...document.querySelectorAll('.gsvg.board .bcard')].find((g) => g.querySelector('.btitle').textContent === ${JSON.stringify(label)}).querySelector('.bcopy').dispatchEvent(new MouseEvent('click', { bubbles: true }))`);
        await sleep(100);
        return p.eval('window.__copied[0]');
      };
      await x.open('#graph?repo=' + R + '&level=board');
      await p.waitFor(boardReady, 60000);
      ok(await copied('core') === 'module core', 'a module: module core');
      await toBoard(p, '#graph?repo=' + R + '&level=board&module=core');
      ok(await copied('model/') === 'src/modules/core/model/', 'a folder: its path and /');
      await toBoard(p, '#graph?repo=' + R + '&level=board&module=core&folder=src%2Fmodules%2Fcore%2Fmodel');
      const file = (await p.eval(boardCards))[0].label;
      ok(await copied(file) === 'src/modules/core/model/' + file, 'a file: its path');
      // The details of a file card: the editor's link by the setting.
      await clickCard(p, file, 1);
      await sleep(150);
      const link = () => p.eval(`(() => { const a = document.querySelector('.gpin a.beditor'); return a ? a.getAttribute('href') : null; })()`);
      const href = await link();
      ok(/^vscode:\/\/file\/.+\/src\/modules\/core\/model\/[^/]+\.ts:1$/.test(href || ''), 'Open in editor: ' + href);
      await toBoard(p, '#graph?repo=' + R + '&level=board&file=' + encodeURIComponent('src/modules/core/model/' + file));
      const sym = (await p.eval(boardCards)).find((c) => c.kind === 'symbol');
      ok(await copied(sym.label) === 'src/modules/core/model/' + file + '#' + sym.label, 'a symbol: path#Name');
      await p.eval(`localStorage.setItem('beacon.editor', 'zed')`);
      await clickCard(p, sym.label, 1);
      await sleep(150);
      ok(/^zed:\/\/file\/.+\.ts:\d+$/.test(await link() || ''), 'zed, at the symbol\'s line: ' + await link());
      await p.eval(`localStorage.setItem('beacon.editor', 'none')`);
      await clickCard(p, sym.label, 1);
      await sleep(150);
      ok(await link() === null, 'none: no link');
      await p.eval(`localStorage.removeItem('beacon.editor')`);
      // The Graph tab's own file level has the link too.
      await p.eval(`location.hash = '#graph?repo=${R}&level=file&target=' + encodeURIComponent('src/modules/core/model/${file}')`);
      await p.waitFor(`!!document.querySelector('.gpin a.beditor')`, 60000);
      ok(true, 'the file level: Open in editor');
      const enc = await p.eval(`[beaconBoard.editorLink('vscode', 'D:/a b', '#x.ts', 1), beaconBoard.editorLink('cursor', '/home/u/r/', 'src/a.ts', 7),
        beaconBoard.editorLink('idea', 'D:\\\\w', 'a b.ts', 2), beaconBoard.editorLink('https', '/x', 'a.ts', 1), beaconBoard.editorLink('none', '/x', 'a.ts', 1)]`);
      ok(JSON.stringify(enc) === JSON.stringify(['vscode://file/D:/a%20b/%23x.ts:1', 'cursor://file/home/u/r/src/a.ts:7', 'idea://open?file=D%3A%2Fw%2Fa%20b.ts&line=2', null, null]),
        'the encodings: ' + JSON.stringify(enc));
      // Settings: the choice, kept.
      await p.eval(`location.hash = '#settings'`);
      await p.waitFor(`!!document.getElementById('editor')`, 30000);
      await p.eval(`(() => { const s = document.getElementById('editor'); s.value = 'cursor'; s.dispatchEvent(new Event('change')); })()`);
      ok(await p.eval(`localStorage.getItem('beacon.editor')`) === 'cursor', 'Settings keeps the editor');
      await p.eval(`localStorage.removeItem('beacon.editor')`);
    },
  },
  {
    // 9.4 and 2.7 read-only: no editor link, and the text to copy in a selected field when the
    // page is no secure context (plain http from the LAN).
    name: 'board read-only',
    async run(p, x, h) {
      await p.send('Page.addScriptToEvaluateOnNewDocument', { source: `window.__stub.daemon = () => ({ version: '-', pid: 0, uptime_seconds: 0, home: '-', read_only: true, machine: 'this machine' });
        Object.defineProperty(window, 'isSecureContext', { value: false });` });
      const R = h.repo('big');
      await x.open('#graph?repo=' + R + '&level=board&module=core&folder=src%2Fmodules%2Fcore%2Fmodel');
      await p.waitFor(boardReady, 60000);
      const file = (await p.eval(boardCards))[0].label;
      await clickCard(p, file, 1);
      await sleep(150);
      ok(await p.eval(`!document.querySelector('a.beditor')`), 'read-only: no Open in editor');
      await p.eval(`[...document.querySelectorAll('.gpin button')].find((b) => b.textContent.startsWith('⧉')).click()`);
      await sleep(150);
      const f = await p.eval(`(() => { const i = document.querySelector('input.bcopyfield'); return i ? { value: i.value, selected: i.selectionStart === 0 && i.selectionEnd === i.value.length, focused: document.activeElement === i } : null; })()`);
      ok(f && f.value === 'src/modules/core/model/' + file && f.selected && f.focused, 'no secure context: a selected field: ' + JSON.stringify(f));
    },
  },
  {
    // 2.3: the change tags come with the answer; Changed hides and shows them.
    name: 'board changed tags',
    async run(p, x, h) {
      const R = h.repo('big');
      const f = path.join(h.dir('big'), 'src/modules/core/hooks/hooks1.ts'), orig = fs.readFileSync(f);
      fs.appendFileSync(f, '\nexport const touched = 1;\n');
      try {
        // The board refreshes as the tools do (not within their 2 s window): synced now.
        h.beacon('repo', 'sync', h.dir('big'));
        await x.open('#graph?repo=' + R + '&level=board');
        await p.waitFor(boardReady, 60000);
        const core = (await p.eval(boardCards)).find((c) => c.label === 'core');
        ok(core.tag === '1 changed', 'the module card: ' + core.tag);
        await toBoard(p, '#graph?repo=' + R + '&level=board&module=core&folder=src%2Fmodules%2Fcore%2Fhooks');
        const card = (await p.eval(boardCards)).find((c) => c.label === 'hooks1.ts');
        ok(card && card.tag === 'Changed', 'the file card: ' + (card && card.tag));
        await x.click('.gbar button', 'Changed');
        ok(await p.eval(`getComputedStyle(document.querySelector('.gsvg.board .btag-g')).display`) === 'none', 'Changed off hides the tags');
        await x.click('.gbar button', 'Changed');
        ok(await p.eval(`getComputedStyle(document.querySelector('.gsvg.board .btag-g')).display`) !== 'none', 'and on shows them');
      } finally { fs.writeFileSync(f, orig); h.beacon('repo', 'sync', h.dir('big')); }
    },
  },
  {
    // 2.5 (wave 1b): the repo of 40 modules fitted is below 60% scale: titles grow and the
    // descriptions and footers hide; zoomed in past 60% they come back.
    name: 'board semantic zoom',
    async run(p, x, h) {
      const R = h.repo('big');
      await x.open('#graph?repo=' + R + '&level=board');
      await p.waitFor(boardReady, 60000);
      const st = () => p.eval(`(() => { const s = document.querySelector('.gsvg.board'), g = s.querySelector(':scope > g'), k = +/scale\\(([\\d.]+)\\)/.exec(g.getAttribute('transform'))[1];
        const shown = (sel) => getComputedStyle(s.querySelector(sel)).display !== 'none'; const z = s.querySelector('.bcard .btitlez');
        return { k: k, far: s.classList.contains('bfar'), big: shown('.bcard .btitlez'), desc: shown('.bcard .bdesc'), foot: shown('.bcard .bfoot'), title: shown('.bcard .btitle'),
          size: parseFloat(getComputedStyle(z).fontSize) * k }; })()`);
      let s = await st();
      ok(s.k < 0.6 && s.far && s.big && !s.desc && !s.foot && !s.title, 'fitted, 40 modules: titles only: ' + JSON.stringify(s));
      ok(s.size >= 10, 'the grown title is at least 10 px on the screen: ' + s.size.toFixed(1));
      for (let n = 0; n < 6 && (await st()).k < 0.6; n++) await x.click('.gtools button', '+');
      s = await st();
      ok(s.k >= 0.6 && !s.far && !s.big && s.desc && s.foot && s.title, 'zoomed in: the whole cards: ' + JSON.stringify(s));
    },
  },
  {
    // 9.5, 9.6 and section 4 (wave 1b), from a fixed answer: the test and notes badges, their
    // details, a package pill and its copy text; the line counts of a choice do not overlap.
    name: 'board badges',
    async run(p, x, h) {
      const R = h.repo('big');
      await p.send('Page.addScriptToEvaluateOnNewDocument', { source: `window.__copied = []; Object.defineProperty(navigator, 'clipboard', { value: { writeText: (t) => { window.__copied.push(t); return Promise.resolve(); } } });` });
      await x.open('#graph?repo=' + R + '&level=board');
      await p.waitFor(boardReady, 60000);
      const card = (id, label, more) => Object.assign({ id: id, kind: 'code', label: label, sub: 'src/core', doc: null, defines: 'defines X', files: null, symbols: 1, lines: 10,
        change: null, changed: null, open: { file: 'src/core/' + label }, path: 'src/core/' + label, line: 1, front: [], tests: null, notes: null }, more);
      const answer = { worktree: 'C:/w', level: 'module', title: 'core', doc: null, defines: '3 files', module: 'core', folder: null, direct: false, file: null, with_modules: true,
        inside: [
          card('c0', 'a.ts', { tests: { count: 2, files: ['src/core/a.test.ts', 'src/core/b.test.ts'], run: 'run: npx vitest run src/core/a.test.ts src/core/b.test.ts' },
            notes: { decisions: 2, dead_ends: 1, doc: [{ kind: 'decision', text: 'Keep it small.' }, { kind: 'dead-end', text: 'Caching failed.' }] } }),
          card('c1', 'b.ts', { tests: { count: 0, files: [], run: null } }),
          card('c2', 'sub/', { kind: 'folder', sub: 'src/core/sub/', path: 'src/core/sub/', files: 3, open: { module: 'core', folder: 'src/core/sub' }, tests: { count: 1, of: 3 },
            notes: { decisions: 0, dead_ends: 1, doc: null } }),
          card('c3', 'a.test.ts', { kind: 'test' }),
        ],
        used_by: [{ id: 'u0', kind: 'module', label: 'shop', count: 1, open: { module: 'shop' }, defines: null }],
        uses: [{ id: 's0', kind: 'package', label: 'utilkit', count: 2, open: null, defines: 'imported by 2 files' }, { id: 's1', kind: 'module', label: 'util', count: 1, open: { module: 'util' }, defines: null }],
        inside_more: 0, used_by_more: 0, uses_more: 0, folded: [], changed: { added: 0, modified: 0, deleted: 0 },
        links: [{ from: 'u0', to: 'c0', count: 1 }, { from: 'c0', to: 's0', count: 1 }, { from: 'c0', to: 's1', count: 3 }, { from: 'c1', to: 's0', count: 1 }, { from: 'c0', to: 'c1', count: 2 }] };
      await p.eval(`window.__stub['graph.board'] = () => (${JSON.stringify(answer)})`);
      await toBoard(p, '#graph?repo=' + R + '&level=board&module=core');
      const badges = await p.eval(`Object.fromEntries([...document.querySelectorAll('.gsvg.board .bcard')].map((g) => [g.querySelector('.btitle').textContent,
        [...g.querySelectorAll('.bbadge')].map((b) => [...b.classList].filter((c) => c !== 'bbadge').join('') + ':' + b.querySelector('text').textContent + (b.querySelector('.bdead') ? ':red' : ''))]))`);
      ok(JSON.stringify(badges) === JSON.stringify({ 'a.ts': ['bnotes:◆ 2 · 1:red', 'bt-some:✓ 2 tests'], 'b.ts': ['bt-none:no tests'], 'sub/': ['bnotes:◆ 1:red', 'bt-group:tests 1/3'], 'a.test.ts': [] }),
        'the badges: ' + JSON.stringify(badges));
      const title = await p.eval(`[...document.querySelectorAll('.gsvg.board .bbadge.bnotes title')].map((t) => t.textContent)`);
      ok(title[0] === '2 decisions · 1 dead end\ndecision: Keep it small.\ndead end: Caching failed.' && title[1] === '1 dead end', 'the notes\' lines on hover, counts alone without them: ' + JSON.stringify(title));
      // A click on the test badge chooses the card: its details list the tests and the run: line.
      await p.eval(`[...document.querySelectorAll('.gsvg.board .bcard')][0].querySelector('.bt-some').dispatchEvent(new MouseEvent('click', { bubbles: true }))`);
      await sleep(150);
      const d = await p.eval(`({ pin: document.querySelector('.gpin h2').textContent, tests: [...document.querySelectorAll('.gpin .btests li')].map((l) => l.textContent),
        run: (document.querySelector('.gpin pre.brun') || {}).textContent, notes: [...document.querySelectorAll('.gpin .bnotes-list li')].map((l) => l.textContent) })`);
      ok(d.pin === 'a.ts' && d.tests.length === 2 && d.run === answer.inside[0].tests.run && d.notes.length === 2, 'the badge\'s details: ' + JSON.stringify(d));
      // The chosen card's line counts: one per line, none overlapping.
      const boxes = await p.eval(`[...document.querySelectorAll('.gsvg.board .bcounts g')].map((g) => { const r = g.getBoundingClientRect(); return [r.left, r.top, r.right, r.bottom]; })`);
      const overlap = boxes.some((a, i) => boxes.some((b, j) => j > i && a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]));
      ok(boxes.length === 4 && !overlap, 'the line counts of a choice: ' + boxes.length + ', overlapping: ' + overlap);
      // A package pill: its details and the text to copy.
      await p.eval(`[...document.querySelectorAll('.gsvg.board .bpill')].find((g) => g.dataset.id === 's0').dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 }))`);
      await sleep(150);
      const pk = await p.eval(`({ pin: document.querySelector('.gpin h2').textContent, kind: document.querySelector('.gpin').textContent.includes('imported by 2 files'),
        icon: !!document.querySelector('.gsvg.board .bpill.k-package .bi-package') })`);
      await p.eval(`[...document.querySelectorAll('.gpin button')].find((b) => b.textContent.startsWith('⧉')).click()`);
      await sleep(150);
      const copied = await p.eval('window.__copied[0]');
      ok(pk.pin === 'utilkit' && pk.kind && pk.icon && copied === 'package utilkit', 'a package: ' + JSON.stringify(pk) + ', copied ' + copied);
      await p.eval(`delete window.__stub['graph.board']`);
    },
  },
  {
    // Decision 0080, Lines, from a fixed answer: each line's colour by its kind (a test file's, a
    // tests-only folder's or pill's line amber, a package's teal, a plain import grey, a use
    // purple at the file level); two lines leaving one side of a card leave from their own ports
    // on that side; the chosen card's lines and ports take the accent and are drawn over the
    // others; no port is under a count label.
    name: 'board line kinds',
    async run(p, x, h) {
      const R = h.repo('big');
      const card = (id, label, more) => Object.assign({ id: id, kind: 'code', label: label, sub: 'src/core', doc: null, defines: 'defines X', files: null, symbols: 1, lines: 10,
        change: null, changed: null, open: { file: 'src/core/' + label }, path: 'src/core/' + label, line: 1, front: [], tests: null, tests_only: false, notes: null }, more);
      const pill = (id, kind, label, more) => Object.assign({ id: id, kind: kind, label: label, count: 1, open: kind === 'package' ? null : { module: label }, defines: null, tests_only: false }, more);
      const answer = { worktree: 'C:/w', level: 'module', title: 'core', doc: null, defines: '4 files', module: 'core', folder: null, direct: false, file: null, with_modules: true,
        inside: [card('c0', 'a.ts'), card('c1', 'b.ts'), card('c2', 'a.test.ts', { kind: 'test', tests_only: true }),
          card('c3', '__tests__/', { kind: 'folder', path: 'src/core/__tests__/', files: 3, open: { module: 'core', folder: 'src/core/__tests__' }, tests_only: true })],
        used_by: [pill('u0', 'module', 'shop'), pill('u1', 'folder', 'e2e/', { tests_only: true })],
        uses: [pill('s0', 'package', 'utilkit'), pill('s1', 'module', 'util')],
        inside_more: 0, used_by_more: 0, uses_more: 0, folded: [], changed: { added: 0, modified: 0, deleted: 0 },
        links: [{ from: 'c2', to: 'c0', count: 1 }, { from: 'c3', to: 'c1', count: 4 }, { from: 'c0', to: 'c1', count: 2 }, { from: 'c0', to: 's0', count: 1 },
          { from: 'c1', to: 's1', count: 12 }, { from: 'u0', to: 'c0', count: 1 }, { from: 'u1', to: 'c1', count: 1 }] };
      await x.open('#graph?repo=' + R + '&level=board');
      await p.waitFor(boardReady, 60000);
      await p.eval(`window.__stub['graph.board'] = () => (${JSON.stringify(answer)})`);
      await toBoard(p, '#graph?repo=' + R + '&level=board&module=core');
      await x.click('.gbar button', 'Lines');
      const lines = () => p.eval(`Object.fromEntries([...document.querySelectorAll('.gsvg.board .blink')].map((g) => [g.dataset.from + '>' + g.dataset.to,
        { kind: [...g.classList].find((c) => c.startsWith('lk-')), stroke: getComputedStyle(g.querySelector('.bline')).stroke, on: g.classList.contains('on') }]))`);
      let l = await lines();
      const kinds = Object.fromEntries(Object.entries(l).map(([k, q]) => [k, q.kind]));
      ok(JSON.stringify(kinds) === JSON.stringify({ 'c2>c0': 'lk-test', 'c3>c1': 'lk-test', 'c0>c1': 'lk-import', 'c0>s0': 'lk-package', 'c1>s1': 'lk-import', 'u0>c0': 'lk-import', 'u1>c1': 'lk-test' }),
        'each line\'s kind: ' + JSON.stringify(kinds));
      const strokes = [l['c0>c1'].stroke, l['c2>c0'].stroke, l['c0>s0'].stroke];
      ok(new Set(strokes).size === 3 && l['c3>c1'].stroke === l['c2>c0'].stroke && l['c1>s1'].stroke === l['c0>c1'].stroke, 'three colours: ' + strokes.join(' · '));
      // a.ts leaves to b.ts and to utilkit from its right side: two ports, both on that side.
      const side = await p.eval(`(() => { const g = document.querySelector('.gsvg.board .bcard[data-id="c0"]'), t = /translate\\(([-\\d.]+),([-\\d.]+)\\)/.exec(g.getAttribute('transform'));
        const r = g.querySelector('.shape'), port = (from, to) => { const c = document.querySelector('.gsvg.board .bports[data-from="' + from + '"][data-to="' + to + '"] .bport'); return [+c.getAttribute('cx'), +c.getAttribute('cy')]; };
        return { x: +t[1] + +r.getAttribute('width'), top: +t[2], bottom: +t[2] + +r.getAttribute('height'), ports: [port('c0', 'c1'), port('c0', 's0')] }; })()`);
      ok(side.ports[0][1] !== side.ports[1][1] && side.ports.every(([px, py]) => px === side.x && py > side.top && py < side.bottom), 'two ports on a.ts\'s right side: ' + JSON.stringify(side));
      // Chosen: its lines and their ports in the accent, over the others.
      await x.click('.gbar button', 'Lines');
      await clickCard(p, 'a.ts', 1);
      await sleep(200);
      l = await lines();
      const accent = await p.eval(`getComputedStyle(document.querySelector('.legend .bkey.lk-on')).stroke`);
      const mine = Object.entries(l).filter(([k]) => k.split('>').includes('c0'));
      const top = await p.eval(`(() => { const last = (sel, n) => [...document.querySelectorAll(sel)].slice(-n);
        const n = document.querySelectorAll('.gsvg.board .blink.on').length;
        return { n: n, lines: last('.gsvg.board .blink', n).every((g) => g.classList.contains('on')), ports: last('.gsvg.board .bports', n).every((g) => g.classList.contains('on')),
          portStroke: [...new Set([...document.querySelectorAll('.gsvg.board .bports.on .bport')].map((c) => getComputedStyle(c).stroke))] }; })()`);
      ok(mine.length === 4 && mine.every(([, q]) => q.on && q.stroke === accent) && Object.entries(l).every(([k, q]) => mine.some(([m]) => m === k) || (!q.on && q.stroke !== accent)),
        'the chosen card\'s lines in the accent ' + accent + ': ' + JSON.stringify(l));
      ok(top.n === 4 && top.lines && top.ports && top.portStroke.length === 1 && top.portStroke[0] === accent, 'drawn over the others, with their ports: ' + JSON.stringify(top));
      ok(!(await p.eval(portUnderLabel)), 'no port under a count label');
      // The file level: a use is purple, its own colour, and the legend says so.
      const file = Object.assign({}, answer, { level: 'file', title: 'src/core/a.ts', module: 'core', file: 'src/core/a.ts', used_by: [], uses: [],
        inside: [card('c0', 'A', { kind: 'symbol' }), card('c1', 'B', { kind: 'symbol' })], links: [{ from: 'c0', to: 'c1', count: 1 }] });
      await p.eval(`window.__stub['graph.board'] = () => (${JSON.stringify(file)})`);
      await toBoard(p, '#graph?repo=' + R + '&level=board&file=src%2Fcore%2Fa.ts');
      l = await lines();
      const legend = await p.eval(`document.querySelector('.legend').textContent`);
      ok(l['c0>c1'].kind === 'lk-use' && !strokes.includes(l['c0>c1'].stroke) && /a use/.test(legend), 'a use: ' + JSON.stringify(l['c0>c1']) + '; ' + legend);
      await p.eval(`delete window.__stub['graph.board']`);
    },
  },
  {
    // Decision 0080, Lines, on `big` with every line drawn: no line passes through a card (the
    // repo, a module, a file); on the module, each line's vertical stretches have an x no other
    // line's have (a lane of its own in each gap it crosses), the lanes of its most crowded gap
    // are at least 6 px apart, the ports of a card's side are apart and on it, and the counts of
    // the card with the most lines, chosen, sit over no port.
    name: 'board ports and lanes',
    async run(p, x, h) {
      const R = h.repo('big');
      for (const [level, rest] of [['the repo', ''], ['a file', '&file=' + encodeURIComponent('src/modules/core/model/model21.ts')], ['the core module', '&module=core']]) {
        await x.open('#graph?repo=' + R + '&level=board' + rest);
        await p.waitFor(boardReady, 60000);
        if (await p.eval(`[...document.querySelectorAll('.gbar button')].find((b) => b.textContent === 'Lines').getAttribute('aria-pressed') === 'false'`)) {
          await x.click('.gbar button', 'Lines');
        }
        const g = await p.eval(boardGeometry);
        ok(cleanLines(g), level + ': no line inside a card, slanted or sharing a stretch: ' + short(g));
      }
      const crowd = await p.eval(`(() => {
        const cols = [...new Set([...document.querySelectorAll('.gsvg.board .bcard')].map((g) => +/translate\\(([-\\d.]+),/.exec(g.getAttribute('transform'))[1]))].sort((a, b) => a - b);
        const gap = (v) => cols.filter((c) => c < v).length, by = {};
        document.querySelectorAll('.gsvg.board .blink .bline').forEach((q) => new Set([...q.getAttribute('d').matchAll(/Q([-\\d.]+),/g)].map((m) => +m[1])).forEach((v) => (by[gap(v)] = by[gap(v)] || new Set()).add(v)));
        const [g, xs] = Object.entries(by).map(([k, v]) => [k, [...v].sort((a, b) => a - b)]).sort((a, b) => b[1].length - a[1].length)[0];
        return { gap: +g, lanes: xs.length, closest: Math.min(...xs.slice(1).map((v, i) => v - xs[i])) };
      })()`);
      ok(crowd.lanes >= 10 && crowd.closest >= 6 - 0.15, 'the most crowded gap\'s lanes at least 6 px apart: ' + JSON.stringify(crowd));
      const s = await p.eval(`(() => {
        // Each line's corners' x (its vertical stretches): a bend's control point is its corner.
        const lanes = [...document.querySelectorAll('.gsvg.board .blink .bline')].map((q) => [...new Set([...q.getAttribute('d').matchAll(/Q([-\\d.]+),/g)].map((m) => m[1]))]);
        const seen = new Map();
        lanes.forEach((xs, i) => xs.forEach((v) => seen.set(v, (seen.get(v) || new Set()).add(i))));
        const n = {};
        document.querySelectorAll('.gsvg.board .blink').forEach((g) => { for (const e of [g.dataset.from, g.dataset.to]) if (e.startsWith('c')) n[e] = (n[e] || 0) + 1; });
        return { lines: lanes.length, lanes: lanes.flat().length, shared: [...seen.values()].filter((v) => v.size > 1).length,
          most: Object.entries(n).sort((a, b) => b[1] - a[1] || (a[0] < b[0] ? -1 : 1))[0][0] };
      })()`);
      ok(s.lines > 20 && s.lanes > 20 && s.shared === 0, 'every vertical stretch on a lane of its own: ' + JSON.stringify(s));
      // Every port within its card's or pill's side, and no two lines' ports at one point.
      const ports = await p.eval(`(() => { const out = { outside: 0, same: 0, n: 0 }, at = new Set();
        document.querySelectorAll('.gsvg.board .bports').forEach((g) => g.querySelectorAll('.bport').forEach((c, i) => {
          const id = i ? g.dataset.to : g.dataset.from, node = document.querySelector('.gsvg.board .node[data-id="' + id + '"]'), t = /translate\\(([-\\d.]+),([-\\d.]+)\\)/.exec(node.getAttribute('transform'));
          const r = node.querySelector('.shape'), y = +c.getAttribute('cy'), x0 = +t[1], w = +r.getAttribute('width'), k = c.getAttribute('cx') + ',' + c.getAttribute('cy');
          out.n++;
          if (y <= +t[2] || y >= +t[2] + +r.getAttribute('height') || (Math.abs(+c.getAttribute('cx') - x0) > 0.1 && Math.abs(+c.getAttribute('cx') - x0 - w) > 0.1)) out.outside++;
          if (at.has(k)) out.same++;
          at.add(k);
        }));
        return out; })()`);
      ok(ports.n > 40 && !ports.outside && !ports.same, 'each port on its side, none shared: ' + JSON.stringify(ports));
      await x.click('.gbar button', 'Lines');
      await p.eval(`document.querySelector('.gsvg.board .bcard[data-id="${s.most}"]').dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 }))`);
      await sleep(200);
      // Ports hide below 60% (the module fits at about 56%): zoom in until they show (audit 49 WO-3).
      for (let k = 0; k < 6 && await p.eval(`document.querySelector('.gsvg.board').classList.contains('bfar')`); k++) await x.click('.gtools button', '+');
      await sleep(150);
      const shownPorts = await p.eval(`[...document.querySelectorAll('.gsvg.board .bport')].filter((n) => n.getClientRects().length > 0).length`);
      const labels = await p.eval(`document.querySelectorAll('.gsvg.board .bcounts g').length`);
      ok(shownPorts > 3 && labels > 3 && !(await p.eval(portUnderLabel)), 'the counts of ' + s.most + ' (' + labels + ') sit over none of the ' + shownPorts + ' ports shown');
    },
  },
  {
    // Decision 0080, Lines (audit 49): the lines of chosen seeded random levels and of the audit's
    // reproducers (a height change under half a pixel; a line leaving a gap at the height another
    // enters it; lines moved onto one height in a crowded channel; a circle's lane placed off the
    // circle) pass through no card, are straight or bend square, share no horizontal stretch,
    // cross no strip label, hold no NaN, and come out the same when the level is drawn again.
    name: 'board random levels',
    async run(p, x, h) {
      const R = h.repo('big');
      await x.open('#graph?repo=' + R + '&level=board');
      await p.waitFor(boardReady, 60000);
      const levels = [['the audit\'s WO-1 level', fixedBoard(10, 3, 8, 'c6>c9 c0>c2 c0>c3 c4>c5 c0>c5 c0>c7 u0>c2 u0>c1 u0>c3 u1>c5 u1>c2 u2>c7 u2>c6 u2>c9 u2>c0 c7>s0 c1>s0 c0>s1 c9>s2 c9>s3 c2>s4 c0>s4 c1>s5 c2>s5 c8>s5 c4>s5 c8>s6 c0>s6 c1>s7')],
        ['the audit\'s WO-2 level', fixedBoard(3, 2, 2, 'c2>s1 c2>s0 u1>c2 c0>s1 c0>c1 u0>c1')],
        ['the second look\'s WO-6b level', fixedBoard(37, 0, 2, 'c1>s1 c1>c5 c2>c19 c2>s0 c3>c29 c3>c25 c3>c4 c4>c7 c4>c9 c4>s0 c4>c3 c5>c10 c6>s0 c6>s1 c7>s1 c7>s0 c8>c28 c8>c4 c8>s0 ' +
          'c9>s1 c9>c16 c10>c28 c10>c23 c10>c29 c12>s0 c12>c11 c13>s1 c15>c22 c15>c7 c15>s1 c16>c6 c16>s0 c16>c7 c16>c14 c16>c27 c19>c10 c23>s0 c23>c18 c24>c21 c24>c20 c24>s1 ' +
          'c24>c6 c25>c15 c25>c23 c26>c23 c26>c6 c26>c19 c26>c32 c26>c30 c27>c19 c27>s0 c27>c10 c27>s1 c27>c36 c28>s0 c28>c6 c28>c34 c31>s0 c31>c15 c31>s1 c31>c24 c32>c24 ' +
          'c32>s1 c33>c4 c34>s0 c35>c4 c36>c6 c36>s1 c36>c14 c36>c21')],
        ['the second look\'s WO-6b and c level', fixedBoard(57, 0, 3, 'c1>s2 c1>c16 c1>c31 c1>s1 c2>s0 c3>c50 c3>s2 c3>c45 c5>c50 c6>c36 c6>c26 c6>c9 c7>s1 c7>c4 c7>c8 ' +
          'c9>c49 c9>c13 c9>c1 c9>s2 c10>c21 c11>c26 c11>c41 c11>c21 c11>s0 c12>c23 c12>c31 c14>s0 c16>c8 c16>s1 c17>c53 c17>c6 c17>c40 c17>s2 c19>c5 c19>c53 c19>c35 ' +
          'c20>c39 c20>c12 c20>c47 c20>c1 c20>c29 c21>c28 c21>s0 c21>c24 c21>c34 c22>s2 c23>c24 c23>c52 c24>c27 c24>c30 c25>c32 c25>s1 c25>c54 c25>c9 c25>c46 c26>c13 ' +
          'c26>c4 c26>s1 c27>s0 c27>c56 c27>s2 c27>c1 c27>c46 c30>c13 c30>c9 c30>c15 c30>c17 c30>c44 c31>c11 c31>s2 c32>c41 c32>c39 c32>s1 c33>c41 c33>c42 c33>c19 c34>s1 ' +
          'c34>c12 c34>s0 c34>c8 c34>c30 c34>c55 c35>c4 c35>s0 c35>c8 c35>c11 c37>c31 c38>s2 c38>c18 c38>s1 c39>s0 c39>c45 c40>c47 c40>c4 c40>c42 c40>c30 c42>s1 c42>c54 ' +
          'c42>c33 c42>c25 c42>c41 c42>c29 c43>s1 c43>c54 c43>c49 c43>c9 c44>c35 c44>c24 c46>c41 c46>c24 c46>s0 c48>c49 c48>s1 c48>s2 c48>s0 c48>c31 c49>c6 c49>s0 c50>c36 ' +
          'c50>c11 c50>s1 c50>c47 c50>c45 c51>s1 c52>c39 c53>c50 c53>c37 c53>s0 c53>c10 c55>c42 c55>s0 c55>c56 c56>c25 c56>c17')]]
        // Chosen seeds (the audit's 22, 26 and 136 drew sub-pixel slants): a wide range would also
        // meet lines swapping two heights in one gap, which must share a stretch.
        .concat([1, 2, 3, 4, 5, 6, 8, 9, 22, 26, 136].map((seed) => ['seed ' + seed, randomBoard(seed)]));
      let n = 0;
      for (const [name, answer] of levels) {
        await p.eval(`window.__stub['graph.board'] = () => (${JSON.stringify(answer)})`);
        const paths = async () => {
          await toBoard(p, '#graph?repo=' + R + '&level=board&module=core&again=' + (n++));
          if (await p.eval(`[...document.querySelectorAll('.gbar button')].find((b) => b.textContent === 'Lines').getAttribute('aria-pressed') === 'false'`)) await x.click('.gbar button', 'Lines');
          return p.eval(`[...document.querySelectorAll('.gsvg.board .bline')].map((q) => q.parentNode.dataset.from + '>' + q.parentNode.dataset.to + ' ' + q.getAttribute('d')).sort().join(';')`);
        };
        const first = await paths(), g = await p.eval(boardGeometry), again = await paths();
        ok(cleanLines(g) && first === again, name + ' (' + answer.inside.length + ' cards, ' + answer.links.length + ' links): ' + short(g) + (first === again ? '' : ', drawn differently the second time'));
      }
      await p.eval(`delete window.__stub['graph.board']`);
    },
  },
  {
    // Decision 0080, Lines (the user's choice, 2026-12-08: the gaps fit the lines shown by
    // default): the core module of `big` opens with whole cards (60% or more); hovering and
    // choosing its card with the most lines moves no card or pill, and the lines then drawn, laned
    // in the gaps as they are, pass through no card, stay square and share no stretch; Lines lays
    // the level out for every line, and off again gives the first places back.
    name: 'board gaps for the lines shown',
    async run(p, x, h) {
      const R = h.repo('big');
      await x.open('#graph?repo=' + R + '&level=board&module=core');
      await p.waitFor(boardReady, 60000);
      const places = `[...document.querySelectorAll('.gsvg.board .node')].map((g) => g.dataset.id + ' ' + g.getAttribute('transform')).join(';')`;
      const k = await p.eval(`+/scale\\(([\\d.]+)\\)/.exec(document.querySelector('.gsvg.board > g').getAttribute('transform'))[1]`);
      ok(k >= 0.6 && !(await p.eval(`document.querySelector('.gsvg.board').classList.contains('bfar')`)), 'the core module opens with whole cards: scale ' + k);
      const first = await p.eval(places), lines0 = (await p.eval(boardGeometry)).lines;
      const most = await p.eval(`(() => { const n = {}; document.querySelectorAll('.gsvg.board .blink').forEach((g) => { for (const e of [g.dataset.from, g.dataset.to]) if (e.startsWith('c')) n[e] = (n[e] || 0) + 1; });
        return Object.entries(n).sort((a, b) => b[1] - a[1] || (a[0] < b[0] ? -1 : 1))[0][0]; })()`);
      const card = (await p.eval(boardCards)).find((c) => c.id === most);
      await p.mouse('mouseMoved', card.x, card.y);
      await sleep(150);
      const hovered = await p.eval(places), gh = await p.eval(boardGeometry);
      await clickCard(p, card.label, 1);
      await p.mouse('mouseMoved', 5, 5);
      await sleep(150);
      const chosen = await p.eval(places), gc = await p.eval(boardGeometry);
      ok(hovered === first && chosen === first, 'hovering and choosing ' + card.label + ' move no card or pill');
      ok(cleanLines(gh) && cleanLines(gc) && gc.lines > lines0, 'its lines, ' + lines0 + ' drawn first: hovered ' + short(gh) + '; chosen ' + short(gc));
      await p.key('Escape');
      await x.click('.gbar button', 'Lines');
      await sleep(150);
      const all = await p.eval(places);
      await x.click('.gbar button', 'Lines');
      await sleep(150);
      ok(all !== first && await p.eval(places) === first, 'Lines lays the level out for every line, and off again gives the first places back');
      // A hub (audit 50 WO-1): one file importing 20 of the next column; hovered and chosen, its
      // 20 lanes close up past 3 px in a 64 px gap, each line still ending on its arrowhead's room.
      const hub = fixedBoard(21, 0, 0, Array.from({ length: 20 }, (_, k) => 'c0>c' + (k + 1)).join(' '));
      await p.eval(`window.__stub['graph.board'] = () => (${JSON.stringify(hub)})`);
      await toBoard(p, '#graph?repo=' + R + '&level=board&module=core&hub=1');
      const c0 = (await p.eval(boardCards)).find((c) => c.id === 'c0');
      await p.mouse('mouseMoved', c0.x, c0.y);
      await sleep(150);
      const hh = await p.eval(boardGeometry);
      await clickCard(p, c0.label, 1);
      await p.mouse('mouseMoved', 5, 5);
      await sleep(150);
      const hc = await p.eval(boardGeometry);
      ok(cleanLines(hh) && cleanLines(hc) && hc.lines === 20, 'a hub of 20 lines, hovered ' + short(hh) + '; chosen ' + short(hc));
      await p.eval(`delete window.__stub['graph.board']`);
    },
  },
  {
    // Decision 0081, from the hooks' rows of two sessions (made here, ids new each run, so a kept
    // home's older rows change nothing asserted) and a misses report: the heat bar, Recent work
    // with its sessions, a subagent folded under its session and a handoff joined, a chosen
    // session's Edited tags up to the module, agents miss this, and an older report without
    // `missed_files` showing nothing.
    name: 'board recent work',
    async run(p, x, h) {
      const R = h.repo('big'), dir = h.dir('big'), run = String(Date.now());
      const [s1, s2] = ['pc-recent-a-' + run, 'pc-recent-b-' + run];
      const files = require('child_process').execFileSync('git', ['ls-files', 'src/modules/core/model', 'src/modules/shared'], { cwd: dir }).toString().trim().split(EOL)
        .filter((f) => !/__tests__|\.test\./.test(f));
      const [f0, f1] = files.filter((f) => f.startsWith('src/modules/core/model/')), u0 = files.find((f) => f.startsWith('src/modules/shared/'));
      const env = Object.assign({}, process.env, { BEACON_HOME: h.home, BEACON_UPDATE_URL: 'off' });
      const hook = (session, tool, file, agent) => require('child_process').execFileSync(h.exe, ['hook', 'post-tool'], { env, input: JSON.stringify({
        session_id: session, tool_name: tool, cwd: dir, agent_id: agent, tool_response: tool === 'Read' ? { file: { content: 'x' } } : {},
        tool_input: tool === 'Edit' ? { file_path: path.join(dir, file), old_string: 'a', new_string: 'b' } : { file_path: path.join(dir, file) } }) });
      hook(s1, 'Edit', f0);
      for (let i = 0; i < 3; i++) hook(s1, 'Read', f0);
      hook(s1, 'Edit', f1, 'pc-agent');
      await mcp(h, dir, s1, [['note', { kind: 'handoff', text: 'Next: the model files, then the hooks. ' + run }]]);
      await sleep(1100);
      hook(s2, 'Edit', u0);
      await x.open('#graph?repo=' + R + '&level=board');
      await p.waitFor(boardReady, 60000);
      const heat = (label) => p.eval(`(() => { const g = [...document.querySelectorAll('.gsvg.board .bcard')].find((q) => q.querySelector('.btitle').textContent === ${JSON.stringify(label)});
        const b = g && g.querySelector('.bheat'); return b ? { step: +[...b.classList].find((c) => /^h\\d$/.test(c)).slice(1), on: b.querySelectorAll('rect.on').length, title: b.querySelector('title').textContent } : null; })()`);
      let core = await heat('core');
      ok(core && core.step >= 3 && core.on === core.step && /^\d+ reads, \d+ edits in 14 days \(built-in reads and edits; Beacon's read is not counted\)$/.test(core.title), 'the heat bar of core: ' + JSON.stringify(core));
      // Recent work: the newest session first, the subagent folded, the handoff joined.
      await x.click('.gbar button', 'Recent work');
      await p.waitFor(`document.querySelectorAll('.brecent .bsession').length >= 2`, 30000);
      const sessions = await p.eval(`[...document.querySelectorAll('.brecent .bsession')].map((d) => ({ id: d.querySelector('button').title.slice(8), text: d.querySelector('button').textContent,
        note: (d.querySelector('.bsnote') || {}).textContent || null, agents: [...d.querySelectorAll('.bsagent summary')].map((q) => q.textContent),
        files: [...d.querySelectorAll(':scope > details > ul li')].map((l) => l.textContent) }))`);
      const a = sessions.find((q) => q.id === s1), b = sessions.find((q) => q.id === s2);
      ok(a && b && sessions.indexOf(b) < sessions.indexOf(a), 'the newest session first: ' + sessions.map((q) => q.id).join(','));
      ok(a && /· 2 files · 1 subagent$/.test(a.text.replace(a.note || '', '')) && a.note === 'Next: the model files, then the hooks. ' + run && a.agents[0] === 'Subagent pc-agent · 1 file' &&
        a.files.join(',') === [f0, f1].sort().join(','), 'a session: when, its files, its subagent and handoff: ' + JSON.stringify(a));
      // Choosing it: its files' cards and their module tagged Edited, the heat narrowed to it.
      await p.eval(`document.querySelectorAll('.gsvg.board').forEach((s) => s.classList.add('old'))`);
      await p.eval(`[...document.querySelectorAll('.brecent .bsession button')].find((q) => q.title === 'Session ${s1}').click()`);
      await p.waitFor(`!!document.querySelector('.gsvg.board:not(.old) .bhead') && document.querySelectorAll('.brecent .bsession').length >= 2`, 60000);
      await sleep(200);
      const edited = await p.eval(`Object.fromEntries([...document.querySelectorAll('.gsvg.board .bcard')].filter((g) => g.querySelector('.bedit-g')).map((g) => [g.querySelector('.btitle').textContent, g.querySelector('.bedit-g text').textContent]))`);
      core = await heat('core');
      ok(JSON.stringify(edited) === JSON.stringify({ core: '2 edited' }) && core && core.title === '3 reads, 2 edits by the chosen session in 14 days (built-in reads and edits; Beacon\'s read is not counted)' && !(await heat('shared')),
        'a chosen session: Edited on core only, the heat its own: ' + JSON.stringify(edited) + ' ' + JSON.stringify(core));
      ok(await p.eval(`[...document.querySelectorAll('.brecent .bsession button')].find((q) => q.title === 'Session ${s1}').getAttribute('aria-pressed')`) === 'true', 'the session shows chosen');
      await toBoard(p, '#graph?repo=' + R + '&level=board&module=core&folder=src%2Fmodules%2Fcore%2Fmodel');
      const tags = await p.eval(`[...document.querySelectorAll('.gsvg.board .bcard')].filter((g) => g.querySelector('.bedit-g')).map((g) => g.querySelector('.btitle').textContent + ':' + g.querySelector('.bedit-g text').textContent).sort()`);
      ok(tags.join(',') === [f0, f1].map((f) => f.split('/').pop() + ':Edited').sort().join(','), 'the session holds in a folder: its files Edited: ' + tags.join(','));
      // Closing the panel lets the session go.
      await p.eval(`document.querySelectorAll('.gsvg.board').forEach((s) => s.classList.add('old'))`);
      await x.click('.gbar button', 'Recent work');
      await p.waitFor(`!!document.querySelector('.gsvg.board:not(.old) .bhead')`, 60000);
      await sleep(200);
      ok(await p.eval(`document.querySelectorAll('.gsvg.board .bedit-g').length`) === 0 && await p.eval(`document.querySelector('.brecent').hidden`), 'closed: no Edited tag, no panel');

      // Agents miss this, from the newest misses report.
      const reports = path.join(h.home, 'reports');
      fs.mkdirSync(reports, { recursive: true });
      const report = (missed) => JSON.stringify({ since: '2026-12-01T00:00:00Z', now: '2026-12-08T00:00:00Z', summary: [], top_names: [], top_files: [], note_actions: [], total: {},
        repos: [Object.assign({ name: 'big', repo: dir.split(path.sep).join('/') + '/.git' }, missed ? { missed_files: missed } : {})] });
      const newer = path.join(reports, 'misses-2026-12-01.json'), older = path.join(reports, 'misses-2026-12-02.json');
      try {
        fs.writeFileSync(newer, report([{ path: f0, count: 3, best_rank: 2 }, { path: f1, count: 1, best_rank: null }]));
        await toBoard(p, '#graph?repo=' + R + '&level=board&module=core&folder=src%2Fmodules%2Fcore%2Fmodel&miss=1');
        const marks = () => p.eval(`Object.fromEntries([...document.querySelectorAll('.gsvg.board .bcard')].filter((g) => g.querySelector('.bmiss')).map((g) => [g.querySelector('.btitle').textContent,
          g.querySelector('.bmiss text').textContent + ' | ' + g.querySelector('.bmiss title').textContent]))`);
        const m = await marks(), name = f0.split('/').pop();
        ok(Object.keys(m).join(',') === name && m[name] === '⚑ agents miss this | Agents miss this: touched next 3 times after a locate answer that did not rank it first; best rank 2',
          'a file missed twice or more is marked, with its count and best rank: ' + JSON.stringify(m));
        await toBoard(p, '#graph?repo=' + R + '&level=board&module=core');
        const folder = Object.entries(await marks());
        ok(folder.length === 1 && folder[0][0] === 'model/' && folder[0][1].startsWith('⚑ 1 file missed | '), 'its folder: ' + JSON.stringify(folder));
        // A newer report written before `missed_files`: no mark, and nothing fails.
        fs.writeFileSync(older, report(null));
        await toBoard(p, '#graph?repo=' + R + '&level=board&module=core&again=1');
        ok(Object.keys(await marks()).length === 0, 'an older kind of report marks nothing');
      } finally { fs.rmSync(newer, { force: true }); fs.rmSync(older, { force: true }); }
    },
  },
  {
    // Audit 48 WO-5, from a fixed answer: the tags sit under the badge row, and the Edited tag
    // takes the change tag's place while Changed hides the tags.
    name: 'board tags under badges',
    async run(p, x, h) {
      const R = h.repo('big');
      const card = { id: 'c0', kind: 'code', label: 'a.ts', sub: 'src/core', doc: null, defines: 'defines X', files: null, symbols: 1, lines: 10,
        change: 'modified', changed: null, open: { file: 'src/core/a.ts' }, path: 'src/core/a.ts', line: 1, front: [], tests: { count: 1, files: ['src/core/a.test.ts'], run: null },
        notes: null, heat: { reads: 2, edits: 1, step: 2 }, missed: { files: 1, count: 2, best_rank: null }, edited: 1 };
      const answer = { worktree: 'C:/w', level: 'module', title: 'core', doc: null, defines: '1 file', module: 'core', folder: null, direct: false, file: null, with_modules: true,
        inside: [card], used_by: [], uses: [], inside_more: 0, used_by_more: 0, uses_more: 0, folded: [], changed: { added: 0, modified: 1, deleted: 0 }, links: [] };
      await x.open('#graph?repo=' + R + '&level=board');
      await p.waitFor(boardReady, 60000);
      await p.eval(`window.__stub['graph.board'] = () => (${JSON.stringify(answer)})`);
      await toBoard(p, '#graph?repo=' + R + '&level=board&module=core');
      const boxes = () => p.eval(`(() => { const r = (sel) => { const n = document.querySelector('.gsvg.board .bcard ' + sel + ' rect'); if (!n || !n.getClientRects().length) return null; const b = n.getBoundingClientRect(); return [b.left, b.top, b.right, b.bottom]; };
        return { badges: [...document.querySelectorAll('.gsvg.board .bcard .bbadge rect')].map((n) => n.getBoundingClientRect().bottom), tag: r('.btag-g'), edit: r('.bedit-g') }; })()`);
      let b = await boxes();
      const top = Math.min(b.tag[1], b.edit[1]);
      ok(b.badges.length === 2 && b.badges.every((y) => y <= top + 0.5), 'every badge ends above the tags: ' + JSON.stringify(b));
      ok(b.edit[2] < b.tag[0], 'Edited left of the change tag: ' + JSON.stringify(b));
      const tagRight = b.tag[2];
      await x.click('.gbar button', 'Changed');
      b = await boxes();
      ok(b.tag === null && Math.abs(b.edit[2] - tagRight) < 0.5, 'Changed off: Edited where the change tag was: ' + JSON.stringify(b));
      await x.click('.gbar button', 'Changed');
      b = await boxes();
      ok(b.tag && b.edit[2] < b.tag[0], 'Changed on: back beside it');
      await p.eval(`delete window.__stub['graph.board']`);
    },
  },
  {
    // Decision 0081 read-only: from a fixed answer with heat, missed files and edits, a LAN page
    // draws none of them, has no Recent work button and never asks for it.
    name: 'board read-only activity',
    async run(p, x, h) {
      await p.send('Page.addScriptToEvaluateOnNewDocument', { source: `window.__stub.daemon = () => ({ version: '-', pid: 0, uptime_seconds: 0, home: '-', read_only: true, machine: 'this machine' })` });
      const R = h.repo('big');
      const card = (id, label, more) => Object.assign({ id: id, kind: 'code', label: label, sub: 'src/core', doc: null, defines: 'defines X', files: null, symbols: 1, lines: 10,
        change: null, changed: null, open: { file: 'src/core/' + label }, path: 'src/core/' + label, line: 1, front: [], tests: null, notes: null,
        heat: { reads: 12, edits: 3, step: 4 }, missed: { files: 1, count: 3, best_rank: 2 }, edited: 1 }, more);
      const answer = { worktree: 'C:/w', level: 'module', title: 'core', doc: null, defines: '2 files', module: 'core', folder: null, direct: false, file: null, with_modules: true,
        inside: [card('c0', 'a.ts'), card('c1', 'sub/', { kind: 'folder', path: 'src/core/sub/', files: 3, open: { module: 'core', folder: 'src/core/sub' } })],
        used_by: [], uses: [], inside_more: 0, used_by_more: 0, uses_more: 0, folded: [], changed: { added: 0, modified: 0, deleted: 0 }, links: [] };
      await x.open('#graph?repo=' + R + '&level=board');
      await p.waitFor(boardReady, 60000);
      await p.eval(`window.__stub['graph.board'] = () => (${JSON.stringify(answer)})`);
      await toBoard(p, '#graph?repo=' + R + '&level=board&module=core');
      const s = await p.eval(`({ heat: document.querySelectorAll('.gsvg.board .bheat').length, miss: document.querySelectorAll('.gsvg.board .bmiss').length,
        edited: document.querySelectorAll('.gsvg.board .bedit-g').length, button: [...document.querySelectorAll('.gbar button')].some((b) => b.textContent === 'Recent work'),
        panel: !!document.querySelector('.brecent'), asked: window.__calls.includes('stats.recent') })`);
      ok(!s.heat && !s.miss && !s.edited && !s.button && !s.panel && !s.asked, 'read-only: no heat, no miss mark, no Edited, no Recent work: ' + JSON.stringify(s));
      await clickCard(p, 'a.ts', 1);
      await sleep(150);
      ok(await p.eval(`!document.querySelector('.gpin .bheat-line, .gpin .bmiss-line, .gpin .bedit-line')`), 'and none in the details');
      await p.eval(`delete window.__stub['graph.board']`);
    },
  },
];

// The tool calls of a Claude Code session: `beacon serve --mcp` in the repo `dir` with the session
// id `session`, one `tools/call` per [tool, arguments]; resolves once every answer came and the
// process ended. The command line's own calls are session `cli`, which Savings leaves out.
function mcp(h, dir, session, calls) {
  return new Promise((res, rej) => {
    const env = Object.assign({}, process.env, { BEACON_HOME: h.home, BEACON_UPDATE_URL: 'off', CLAUDE_CODE_SESSION_ID: session });
    delete env.CLAUDE_PROJECT_DIR;
    const child = require('child_process').spawn(h.exe, ['serve', '--mcp'], { cwd: dir, env, stdio: ['pipe', 'pipe', 'ignore'] });
    const send = (o) => child.stdin.write(JSON.stringify(Object.assign({ jsonrpc: '2.0' }, o)) + EOL);
    let buf = '', answers = 0;
    child.stdout.on('data', (d) => {
      buf += d;
      for (let i = buf.indexOf(EOL); i >= 0; i = buf.indexOf(EOL)) {
        const line = buf.slice(0, i);
        buf = buf.slice(i + 1);
        if (!line.trim()) continue;
        answers++;
        if (answers === 1) {
          send({ method: 'notifications/initialized' });
          calls.forEach(([name, args], k) => send({ id: k + 2, method: 'tools/call', params: { name, arguments: args } }));
        }
        if (answers === calls.length + 1) child.stdin.end();
      }
    });
    child.on('error', rej);
    child.on('exit', (code) => (answers === calls.length + 1 ? res() : rej(new Error('serve --mcp ended (' + code + ') after ' + answers + ' answers'))));
    send({ id: 1, method: 'initialize', params: { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'page-checks', version: '0' } } });
  });
}

// `read` calls of the first lines of the first `n` code files of a synthetic repo.
async function reads(dir, n) {
  const files = require('child_process').execFileSync('git', ['ls-files', 'src/modules'], { cwd: dir }).toString().trim().split(EOL)
    .filter((f) => !/__tests__/.test(f)).slice(0, n);
  return files.map((f) => ['read', { target: f + ':1-2' }]);
}

// The machine's LAN address as the daemon finds it (the source of its route out), or null.
function lanAddress() {
  return new Promise((res) => {
    const s = require('dgram').createSocket('udp4');
    s.on('error', () => { s.close(); res(null); });
    s.connect(9, '192.0.2.1', (err) => {
      const a = err ? null : s.address().address;
      s.close();
      res(a && !/^(127\.|169\.254\.|0\.)/.test(a) ? a : null);
    });
  });
}
