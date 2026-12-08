'use strict';
// The Graph tab: the module, file and symbol graphs of the daemon's graph.* methods, drawn as
// inline SVG beside the same content as lists. app.js calls beaconGraph once with its helpers
// and gets the view. Every value goes into the page as text. See docs/ui.md.
window.beaconGraph = function (h) {
  const { app, api, el, sv, svTitle, legendKey, num, errorBox, panel, attempt, sentence, current, PALETTE, GREY } = h;
  const readOnly = h.readOnly || (() => false);
  const KEY = 'beacon-graph-repo';
  const LEVELS = ['map', 'modules', 'module', 'file', 'symbol', 'board'];
  let remembered = null;
  try { remembered = sessionStorage.getItem(KEY); } catch (e) { /* kept in the variable only */ }

  // ---- the address: #graph?repo=<repo>&level=<level>&target=<target> ----
  // `#graph?repo=<repo>&level=<level>&target=<target>`, `level` left out for the map (which the
  // 2D drawing shows as the module graph); `extra` adds the map's overlays (`impact`, `changed`).
  function address(repo, level, target, extra) {
    const p = new URLSearchParams();
    p.set('repo', repo);
    if (level && level !== 'map') p.set('level', level);
    if (target) p.set('target', target);
    for (const [k, v] of Object.entries(extra || {})) if (v) p.set(k, v);
    return '#graph?' + p.toString();
  }
  // The board's address (decision 0080): `#graph?repo=<repo>&level=board`, then `module` (and
  // in it `folder`, with `direct=1` for the files right in it) or `file`, each value through
  // encodeURIComponent. `open` is a card's or pill's `open` from graph.board; an empty `folder`
  // is the files in no module from the root.
  function boardAddress(repo, open) {
    const part = (k, v) => '&' + k + '=' + encodeURIComponent(v);
    let a = '#graph?repo=' + encodeURIComponent(repo) + '&level=board';
    const o = open || {};
    if (o.module) a += part('module', o.module);
    if (typeof o.folder === 'string') a += part('folder', o.folder);
    if (o.direct) a += '&direct=1';
    if (o.file) a += part('file', o.file);
    return a;
  }
  // The board's level the address names, as graph.board's parameters.
  const boardOpen = (params) => ({ module: params.get('module') || undefined, folder: params.has('folder') ? params.get('folder') : undefined,
    direct: params.get('direct') === '1' || undefined, file: params.get('file') || undefined });
  // The editor that Open in editor uses (Settings; decision 0080), kept in localStorage.
  function editorChoice() {
    let e = null;
    try { e = localStorage.getItem('beacon.editor'); } catch (x) { /* the default */ }
    return window.beaconBoard && window.beaconBoard.EDITORS.includes(e) ? e : 'vscode';
  }
  // Open in editor for a file or a symbol's line: on this machine only.
  function editorRow(worktree, path, line) {
    if (readOnly() || !worktree || !window.beaconBoard) return null;
    const href = window.beaconBoard.editorLink(editorChoice(), worktree, path, line);
    return href ? el('div', { class: 'row' }, el('a', { class: 'btn beditor', href: href, text: 'Open in editor', title: href })) : null;
  }

  // ---- small helpers ----
  const range = (n) => Array.from({ length: n }, (_, i) => i);
  const mean = (xs) => xs.reduce((a, x) => a + x, 0) / xs.length;
  const clip = (s, n) => (s.length > n ? s.slice(0, n - 1) + '…' : s);
  const textW = (s) => s.length * 11 * 0.62;
  const base = (p) => p.slice(p.lastIndexOf('/') + 1);
  const dir = (p) => (p.includes('/') ? p.slice(0, p.lastIndexOf('/')) : '');
  const plural = (n, w) => num(n) + ' ' + w + (n === 1 ? '' : 's');
  const symName = (s) => (s.name === null ? '(the file itself)' : s.parent ? s.parent + '.' + s.name : s.name);
  const lines = (s) => (s.start === s.end ? 'line ' + s.start : 'lines ' + s.start + '-' + s.end);
  const meta = (text) => el('span', { class: 'gmeta', text: text });
  // A module's figures from the graph answers; `files` counts code and test files only.
  const figures = (m) => (m.kind ? 'kind ' + m.kind : 'no kind') + ' · ' + plural(m.files, 'code file') + ' · ' + plural(m.symbols, 'symbol');
  // Kinds are free text from the profile; the accent is kept for undeclared edges.
  const KIND_COLORS = [PALETTE[0], PALETTE[1], PALETTE[3], '#8fd4b8', PALETTE[4]];
  const FILE_COLORS = { code: PALETTE[0], test: PALETTE[1] };

  // A move started in the drawing (2D or 3D) keeps the focus there (see `after`).
  let from = null;
  const fromDrawing = (f) => () => { from = 'drawing'; try { f(); } finally { from = null; } };

  // ---- a pannable, zoomable drawing ----
  function canvas(label) {
    // Arrowheads are coloured in app.css, beside the edges they end.
    const marker = (id, cls) => sv('marker', { id: id, viewBox: '0 0 10 10', refX: 9, refY: 5, markerWidth: 8, markerHeight: 8,
      markerUnits: 'userSpaceOnUse', orient: 'auto' }, sv('path', { d: 'M0,1 L10,5 L0,9 z', class: 'mk ' + cls }));
    const layer = sv('g', {});
    const svg = sv('svg', { class: 'gsvg', role: 'group', 'aria-label': label, tabindex: -1 },
      sv('defs', {}, marker('g-arrow', ''), marker('g-arrow-accent', 'mk-accent'), marker('g-arrow-muted', 'mk-muted'),
        marker('g-arrow-on', 'mk-on')), layer);
    let k = 1, tx = 0, ty = 0, bounds = { x: 0, y: 0, w: 1, h: 1 }, onScale = null;
    const apply = () => {
      layer.setAttribute('transform', 'translate(' + tx.toFixed(1) + ',' + ty.toFixed(1) + ') scale(' + k.toFixed(4) + ')');
      if (onScale) onScale(k);
    };
    const size = () => [svg.clientWidth || 800, svg.clientHeight || 500];
    function zoomAt(f, cx, cy) {
      touched = true;
      const nk = Math.min(4, Math.max(0.05, k * f));
      tx = cx - (cx - tx) * nk / k;
      ty = cy - (cy - ty) * nk / k;
      k = nk;
      apply();
    }
    // `top`: fit the width only (at most 1:1) and show the top, for the tall three-column levels;
    // else the whole drawing, centred, its larger side `fill` of the canvas.
    // The Fit button repeats the opening fit of the level. Both keep clear of what the full
    // window lays over the top of the drawing (`overTop`).
    // `touched`: the user panned or zoomed since the last fit, so a change of the canvas's size
    // (`followSize`) leaves the view alone.
    let fill = 0.9, topMode = false, most = 1.5, touched = false;
    function fit(top, share, largest) {
      const [W, H0] = size(), off = Math.min(overTop(svg), H0 / 2), H = H0 - off;
      if (share) fill = share;
      if (largest) most = largest;
      topMode = top;
      touched = false;
      if (top) {
        k = Math.min(1, (W - 32) / bounds.w);
        tx = (W - bounds.w * k) / 2 - bounds.x * k;
        ty = off + 16 - bounds.y * k;
      } else {
        k = Math.min(most, fill * W / bounds.w, fill * H / bounds.h);
        tx = (W - bounds.w * k) / 2 - bounds.x * k;
        ty = off + (H - bounds.h * k) / 2 - bounds.y * k;
      }
      apply();
    }
    svg.addEventListener('wheel', (e) => {
      e.preventDefault();
      const r = svg.getBoundingClientRect();
      zoomAt(Math.exp(-e.deltaY * 0.0015), e.clientX - r.left, e.clientY - r.top);
    }, { passive: false });
    let drag = null, moved = false;
    svg.addEventListener('pointerdown', (e) => {
      if (e.button !== 0) return;
      drag = { x: e.clientX, y: e.clientY, tx: tx, ty: ty, id: e.pointerId };
      moved = false;
    });
    svg.addEventListener('pointermove', (e) => {
      if (!drag) return;
      // A press released outside the canvas sends no pointerup here.
      if (!(e.buttons & 1)) { end(); return; }
      const dx = e.clientX - drag.x, dy = e.clientY - drag.y;
      if (!moved) {
        if (Math.hypot(dx, dy) < 4) return;
        moved = true;
        touched = true;
        svg.setPointerCapture(drag.id);
        svg.classList.add('panning');
      }
      tx = drag.tx + dx;
      ty = drag.ty + dy;
      apply();
    });
    const end = () => { drag = null; svg.classList.remove('panning'); };
    svg.addEventListener('pointerup', end);
    svg.addEventListener('pointercancel', end);
    // A click that ends a drag chooses nothing.
    svg.addEventListener('click', (e) => { if (moved) { e.stopPropagation(); moved = false; } }, true);
    const center = (f) => { const [W, H] = size(); zoomAt(f, W / 2, H / 2); };
    const tools = el('div', { class: 'gtools seg', role: 'group', 'aria-label': 'Zoom' },
      el('button', { type: 'button', text: '−', 'aria-label': 'Zoom out', title: 'Zoom out', onclick: () => center(0.8) }),
      el('button', { type: 'button', text: '+', 'aria-label': 'Zoom in', title: 'Zoom in', onclick: () => center(1.25) }),
      el('button', { type: 'button', text: 'Fit', title: 'Back to the opening view', onclick: () => fit(topMode) }));
    // A list row and the drawn nodes that stand for the same thing share a `key`: pointing at
    // (or focusing) either lights the other. 2D nodes carry it as data-key; the 3D view lights
    // its nodes through `on3d`, which `mount` sets.
    const lit = (key, on) => {
      const body = svg.closest('.gbody');
      if (body) for (const li of body.querySelectorAll('li[data-key]')) if (li.dataset.key === key) li.classList.toggle('lit', on);
    };
    // The drawing is one tab stop: the current node has tabindex 0, the others -1. Arrow keys
    // move to the nearest node in that direction, Shift with an arrow key pans. A node that
    // takes the focus from the keyboard is brought inside the canvas.
    let items = [], cur = 0;
    const centre = (n) => { const r = n.getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; };
    const STEP = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] };
    svg.addEventListener('keydown', (e) => {
      const d = STEP[e.key], i = items.indexOf(e.target);
      if (!d || i < 0 || e.altKey || e.ctrlKey || e.metaKey) return;
      e.preventDefault();
      if (e.shiftKey) { touched = true; tx -= d[0] * 80; ty -= d[1] * 80; apply(); return; }
      const [x, y] = centre(items[i]);
      let best = null, score = Infinity;
      for (const n of items) {
        const [nx, ny] = centre(n);
        const along = (nx - x) * d[0] + (ny - y) * d[1], across = Math.abs((nx - x) * d[1] + (ny - y) * d[0]);
        if (along > 1 && along + 2 * across < score) { score = along + 2 * across; best = n; }
      }
      if (best) best.focus();
    });
    svg.addEventListener('focusin', (e) => {
      const i = items.indexOf(e.target);
      if (i < 0) return;
      if (items[cur]) items[cur].setAttribute('tabindex', '-1');
      e.target.setAttribute('tabindex', '0');
      cur = i;
      if (!e.target.matches(':focus-visible')) return;
      const s = svg.getBoundingClientRect(), r = e.target.getBoundingClientRect(), M = 24;
      const dx = r.left < s.left + M ? s.left + M - r.left : r.right > s.right - M ? Math.max(s.left + M - r.left, s.right - M - r.right) : 0;
      const dy = r.top < s.top + M ? s.top + M - r.top : r.bottom > s.bottom - M ? Math.max(s.top + M - r.top, s.bottom - M - r.bottom) : 0;
      if (dx || dy) { touched = true; tx += dx; ty += dy; apply(); }
    });
    // A drawn node: one stop of the drawing, Enter opens, a click or Space chooses; a double
    // click opens where choosing and opening differ. The second click of a double click is
    // ignored, as it may land on a node the first click's move has just drawn.
    function interactive(g, label, choose, open, key) {
      g.setAttribute('tabindex', items.length === cur ? '0' : '-1');
      g.setAttribute('role', 'button');
      g.setAttribute('aria-label', label);
      items.push(g);
      if (key) {
        g.dataset.key = key;
        g.addEventListener('mouseenter', () => lit(key, true));
        g.addEventListener('mouseleave', () => lit(key, false));
        g.addEventListener('focus', () => lit(key, true));
        g.addEventListener('blur', () => lit(key, false));
      }
      g.addEventListener('click', (e) => { if (e.detail <= 1) fromDrawing(choose)(); });
      if (open !== choose) g.addEventListener('dblclick', fromDrawing(open));
      g.addEventListener('keydown', (e) => {
        if (e.key === 'Enter') { e.preventDefault(); fromDrawing(open)(); }
        else if (e.key === ' ') { e.preventDefault(); fromDrawing(choose)(); }
      });
    }
    let current = null;
    const hub = {
      on3d: null,
      // A row pointed at or focused: its 2D nodes are lit as when the pointer is on them (the
      // events the highlighter listens to), and its 3D nodes through the view.
      light(key, on) {
        if (on) current = key;
        else if (current === key) current = null;
        for (const g of svg.querySelectorAll('[data-key]')) {
          if (g.dataset.key !== key) continue;
          g.classList.toggle('lit', on);
          g.dispatchEvent(new Event(on ? 'mouseenter' : 'mouseleave'));
        }
        if (hub.on3d) hub.on3d(key, on);
      },
      // A row that goes away (a choice, the filter) sends no mouseleave: its light ends here.
      clear() { if (current !== null) hub.light(current, false); },
    };
    return {
      interactive: interactive,
      hub: hub,
      node: el('div', { class: 'gcanvas' + (want3d() ? ' is3d' : '') }, svg, tools),
      svg: svg,
      layer: layer,
      setBounds(x0, y0, x1, y1) { bounds = { x: x0, y: y0, w: Math.max(1, x1 - x0), h: Math.max(1, y1 - y0) }; },
      fit: fit,
      refit: () => fit(topMode),
      // Calls `f` with the scale now and after each pan, zoom or fit (the board's semantic zoom).
      scaled(f) { onScale = f; f(k); },
      // Fits again, as the opening fit did, whenever the canvas changes size, until the user pans
      // or zooms (decision 0080, audit 46 P3): for drawings that are not laid out again then.
      followSize() {
        let last = null, frame = 0;
        const watch = new ResizeObserver(() => {
          if (frame) return;
          frame = requestAnimationFrame(() => {
            frame = 0;
            if (!svg.isConnected) { watch.disconnect(); return; }
            const now = size();
            if (!svg.clientWidth || (last && Math.abs(now[0] - last[0]) < 1 && Math.abs(now[1] - last[1]) < 1)) return;
            last = now;
            if (!touched) fit(topMode);
          });
        });
        watch.observe(svg);
      },
      size: size,
      // Draws with `draw` now, and again whenever the canvas changes size, for drawings laid
      // out in the canvas's own shape; with `once`, only the first time, for drawings that do
      // not depend on it.
      paint(draw, once) {
        // Observer calls are gathered into one relayout per frame. Behind the 3D view the
        // drawing waits until it is shown. While the lists' handle is dragged the relayout waits
        // for its release (`held`): a module graph of 1,000 modules took up to 0.8 s each time.
        let done = svg.clientWidth ? size() : null, frame = 0;
        if (done) { draw(); if (once) return; }
        const watch = new ResizeObserver(() => {
          if (frame) return;
          frame = requestAnimationFrame(function relayout() {
            frame = 0;
            if (held) { held.add(relayout); return; }
            if (!svg.isConnected) { watch.disconnect(); return; }
            const now = size();
            if (!svg.clientWidth || (done && Math.abs(now[0] - done[0]) < 3 && Math.abs(now[1] - done[1]) < 3)) return;
            done = now;
            const focused = items.includes(document.activeElement);
            items = [];
            layer.replaceChildren();
            draw();
            if (once) watch.disconnect();
            if (focused && items[cur]) items[cur].focus({ preventScroll: true });
          });
        });
        watch.observe(svg);
      },
    };
  }

  // Hovering or focusing node i lights it, its edges and its neighbours and dims the rest; the
  // chosen node stays lit when nothing is hovered. `labels[i]`, drawn above every node, follows
  // its node's state.
  function highlighter(svg, nodes, edges, adj, labels) {
    let chosen = -1;
    const mark = (i, cls) => { nodes[i].classList.add(cls); labels[i].classList.add(cls); };
    function show(i, cur) {
      for (const n of svg.querySelectorAll('.on, .cur')) n.classList.remove('on', 'cur');
      if (i < 0) { svg.classList.remove('hl'); return; }
      svg.classList.add('hl');
      mark(i, 'on');
      if (cur) mark(i, 'cur');
      for (const j of adj[i].nodes) mark(j, 'on');
      for (const e of adj[i].edges) edges[e].classList.add('on');
    }
    nodes.forEach((g, i) => {
      g.addEventListener('mouseenter', () => show(i, true));
      g.addEventListener('mouseleave', () => show(chosen, false));
      g.addEventListener('focus', () => { if (g.matches(':focus-visible')) show(i, true); });
      g.addEventListener('blur', () => show(chosen, false));
    });
    return (i) => {
      if (chosen >= 0) { nodes[chosen].classList.remove('chosen'); labels[chosen].classList.remove('chosen'); }
      chosen = i;
      if (i >= 0) mark(i, 'chosen');
      show(i, false);
    };
  }
  function adjacency(n, pairs) {
    const adj = range(n).map(() => ({ nodes: [], edges: [] }));
    pairs.forEach(([a, b], k) => {
      adj[a].edges.push(k); adj[b].edges.push(k);
      adj[a].nodes.push(b); adj[b].nodes.push(a);
    });
    return adj;
  }

  // ---- layouts ----
  // Layers from left to right: edges a -> b (a needs b) point right. Cycles are broken by a
  // greedy order (sinks last, sources first, else the node with most more out than in edges);
  // a node's layer is its longest path from a source, and a source with edges sits just left
  // of its nearest target. Then 12 sweeps order each layer by the mean rank of its neighbours,
  // and 6 passes pull each node towards its neighbours' height without overlapping. A graph
  // deeper than `cols` layers has consecutive layers folded into `cols` columns of about equal
  // size, so a long chain of modules does not make a long thin strip; edges inside a column
  // are drawn as arcs. `size(i)` is {w, h}, the room node i needs. Returns {x, y} per node.
  // The greedy order that breaks cycles, for n nodes and edges a -> b: sinks last, sources
  // first, else the node with most more out than in edges. The 2D layers and the 3D heights use it.
  function greedyOrder(n, edges) {
    const out = range(n).map(() => []), inn = range(n).map(() => []);
    for (const e of edges) { out[e.a].push(e.b); inn[e.b].push(e.a); }
    const left = new Set(range(n));
    const live = (list) => list.filter((j) => left.has(j)).length;
    const s1 = [], s2 = [];
    while (left.size) {
      let changed = true;
      while (changed) {
        changed = false;
        for (const i of [...left]) if (left.has(i) && !live(out[i])) { left.delete(i); s2.unshift(i); changed = true; }
        for (const i of [...left]) if (left.has(i) && !live(inn[i])) { left.delete(i); s1.push(i); changed = true; }
      }
      if (!left.size) break;
      let best = -1, value = -Infinity;
      for (const i of left) {
        const d = live(out[i]) - live(inn[i]);
        if (d > value) { value = d; best = i; }
      }
      left.delete(best);
      s1.push(best);
    }
    return s1.concat(s2);
  }
  function layered(n, edges, size, gap, cols) {
    const order = greedyOrder(n, edges);
    const at = [];
    order.forEach((v, i) => { at[v] = i; });
    const succ = range(n).map(() => []), pred = range(n).map(() => []);
    for (const e of edges) {
      const [a, b] = at[e.a] < at[e.b] ? [e.a, e.b] : [e.b, e.a];
      succ[a].push(b); pred[b].push(a);
    }
    const layer = new Array(n).fill(0);
    for (const v of order) for (const u of pred[v]) layer[v] = Math.max(layer[v], layer[u] + 1);
    for (const v of order.slice().reverse()) {
      if (!pred[v].length && succ[v].length) layer[v] = Math.min(...succ[v].map((s) => layer[s])) - 1;
    }
    const depth = Math.max(0, ...layer) + 1;
    if (depth > cols) {
      const counts = range(depth).map((l) => layer.filter((x) => x === l).length);
      const col = [];
      let before = 0;
      for (let l = 0; l < depth; l++) {
        col[l] = Math.min(cols - 1, Math.floor((before + counts[l] / 2) * cols / n));
        before += counts[l];
      }
      const used = [...new Set(col)];
      for (let v = 0; v < n; v++) layer[v] = used.indexOf(col[layer[v]]);
    }
    const L = Math.max(0, ...layer) + 1;
    const layers = range(L).map(() => []);
    for (const v of order) layers[layer[v]].push(v);
    const nb = range(n).map(() => []);
    for (const e of edges) { nb[e.a].push(e.b); nb[e.b].push(e.a); }
    const rank = [];
    const ranks = (ls) => ls.forEach((v, i) => { rank[v] = (i + 0.5) / ls.length; });
    layers.forEach(ranks);
    for (let pass = 0; pass < 12; pass++) {
      const down = pass % 2 === 0;
      for (const li of down ? range(L) : range(L).reverse()) {
        const ls = layers[li];
        const bc = new Map(ls.map((v) => {
          const side = nb[v].filter((u) => (pass >= 8 ? layer[u] !== li : down ? layer[u] < li : layer[u] > li));
          return [v, side.length ? mean(side.map((u) => rank[u])) : rank[v]];
        }));
        ls.sort((a, b) => bc.get(a) - bc.get(b) || rank[a] - rank[b]);
        ranks(ls);
      }
    }
    const x = [], y = [];
    let cx = 0;
    for (const ls of layers) {
      const w = Math.max(...ls.map((v) => size(v).w));
      for (const v of ls) x[v] = cx + w / 2;
      cx += w + gap;
      let t = 0;
      for (const v of ls) { const hh = size(v).h; y[v] = t + hh / 2; t += hh; }
      for (const v of ls) y[v] -= t / 2;
    }
    for (let it = 0; it < 6; it++) {
      for (const ls of layers) {
        const want = ls.map((v) => (nb[v].length ? mean(nb[v].map((u) => y[u])) : y[v]));
        let prev = -Infinity;
        ls.forEach((v, i) => {
          const hh = size(v).h;
          y[v] = Math.max(want[i], prev + hh / 2);
          prev = y[v] + hh / 2;
        });
        const shift = mean(ls.map((v, i) => y[v] - want[i]));
        for (const v of ls) y[v] -= shift;
      }
    }
    return range(n).map((i) => ({ x: x[i], y: y[i] }));
  }

  // A force layout for one connected group, with a fixed start (a sunflower spiral in list
  // order, most connected in the middle) and a fixed number of steps: repulsion between all
  // nodes, springs along edges, a pull to the middle, then overlaps pushed apart. The same data
  // gives the same picture.
  function force(n, edges, r) {
    const p = range(n).map((i) => {
      const a = i * 2.39996, d = 22 * Math.sqrt(i);
      return { x: d * Math.cos(a), y: d * Math.sin(a) };
    });
    const K = 34, STEPS = 300;
    for (let step = 0; step < STEPS; step++) {
      const t = 24 * (1 - step / STEPS) + 0.5;
      const dx = new Float64Array(n), dy = new Float64Array(n);
      for (let i = 0; i < n; i++) {
        for (let j = i + 1; j < n; j++) {
          const ex = p[i].x - p[j].x, ey = p[i].y - p[j].y;
          const d2 = Math.max(1, ex * ex + ey * ey);
          const f = K * K / d2;
          dx[i] += ex * f; dy[i] += ey * f;
          dx[j] -= ex * f; dy[j] -= ey * f;
        }
      }
      for (const e of edges) {
        const ex = p[e.b].x - p[e.a].x, ey = p[e.b].y - p[e.a].y;
        const d = Math.max(1, Math.hypot(ex, ey));
        const f = d / K;
        dx[e.a] += ex * f; dy[e.a] += ey * f;
        dx[e.b] -= ex * f; dy[e.b] -= ey * f;
      }
      for (let i = 0; i < n; i++) {
        dx[i] -= p[i].x * 0.06; dy[i] -= p[i].y * 0.06;
        const m = Math.hypot(dx[i], dy[i]);
        if (m > 0) { const s = Math.min(m, t) / m; p[i].x += dx[i] * s; p[i].y += dy[i] * s; }
      }
    }
    separate(p, r, range(n));
    return p;
  }
  // Pushes the circles `ids` (centres p, radii r) apart until no two overlap.
  function separate(p, r, ids) {
    for (let it = 0; it < 30; it++) {
      let moved = false;
      for (let a = 0; a < ids.length; a++) {
        for (let b = a + 1; b < ids.length; b++) {
          const i = ids[a], j = ids[b];
          const ex = p[j].x - p[i].x, ey = p[j].y - p[i].y;
          const d = Math.hypot(ex, ey) || 0.01, need = r[i] + r[j] + 6;
          if (d < need) {
            const s = (need - d) / 2 / d;
            p[i].x -= ex * s; p[i].y -= ey * s; p[j].x += ex * s; p[j].y += ey * s;
            moved = true;
          }
        }
      }
      if (!moved) return;
    }
  }

  // The files of a module in groups that import each other (connected components), each laid
  // out by forces; files with no import among the drawn ones are `lone`. This does not depend
  // on the canvas's size, so it runs once per answer.
  // The groups of n nodes joined by `pairs` ({a, b}; connected components), largest first, the
  // nodes in none (`lone`), and each node's degree. The 2D and 3D module levels use it.
  function components(n, pairs) {
    const up = range(n);
    const find = (i) => { while (up[i] !== i) { up[i] = up[up[i]]; i = up[i]; } return i; };
    const deg = new Array(n).fill(0);
    for (const { a, b } of pairs) { deg[a]++; deg[b]++; up[find(a)] = find(b); }
    const byRoot = new Map();
    for (let i = 0; i < n; i++) if (deg[i]) { const k = find(i); if (!byRoot.has(k)) byRoot.set(k, []); byRoot.get(k).push(i); }
    return { groups: [...byRoot.values()].sort((a, b) => b.length - a.length || a[0] - b[0]), lone: range(n).filter((i) => !deg[i]), deg: deg };
  }
  // The modules with an edge (`linked`) and those with none (`lone`), for both module layouts.
  function linkedModules(n, edges) {
    const on = new Set();
    for (const x of edges) { on.add(x.a); on.add(x.b); }
    return { linked: range(n).filter((i) => on.has(i)), lone: range(n).filter((i) => !on.has(i)) };
  }
  function fileGroups(n, pairs, r) {
    const { groups, lone, deg } = components(n, pairs);
    const boxes = groups.map((g) => {
      const at = new Map(g.map((v, i) => [v, i]));
      const local = pairs.filter((e) => at.has(e.a)).map((e) => ({ a: at.get(e.a), b: at.get(e.b) }));
      const p = force(g.length, local, g.map((v) => r[v]));
      const x0 = Math.min(...g.map((v, i) => p[i].x - r[v])), y0 = Math.min(...g.map((v, i) => p[i].y - r[v]));
      return { g: g, p: p, x0: x0, y0: y0, w: Math.max(...g.map((v, i) => p[i].x + r[v])) - x0, h: Math.max(...g.map((v, i) => p[i].y + r[v])) - y0 };
    });
    return { boxes: boxes, lone: lone, deg: deg };
  }
  // Those groups placed in a box of w by h pixels: the lone files in a grid strip under the
  // rest, the groups packed in rows, largest first, at the row width that lets them fill the
  // box best, and the whole scaled (at most 3 times) to fill it; radii and text keep their
  // size. Returns each file's centre and the strip's label position.
  function fileLayout(fg, r, w, h) {
    const { boxes, lone } = fg;
    const pos = r.map(() => ({ x: 0, y: 0 }));
    const CELL = 22, cols = Math.max(1, Math.floor(w / CELL)), rows = Math.ceil(lone.length / cols);
    const strip = lone.length ? 22 + rows * CELL : 0;
    const aw = w, ah = Math.max(40, h - strip - (lone.length && boxes.length ? 18 : 0));
    // Rows of groups no wider than `limit`; returns each group's offset and the size.
    const GAP = 30;
    function pack(limit) {
      const at = [];
      let x = 0, y = 0, rowH = 0, pw = 0;
      for (const b of boxes) {
        if (x > 0 && x + b.w > limit) { y += rowH + GAP; x = 0; rowH = 0; }
        at.push({ x: x, y: y });
        x += b.w + GAP;
        rowH = Math.max(rowH, b.h);
        pw = Math.max(pw, x - GAP);
      }
      return { at: at, w: pw, h: y + rowH };
    }
    let best = null, scale = 1;
    if (boxes.length) {
      const lo = Math.max(...boxes.map((b) => b.w)), hi = boxes.reduce((a, b) => a + b.w + GAP, 0);
      for (let k = 0; k <= 24; k++) {
        const p = pack(lo + (hi - lo) * k / 24);
        const sc = Math.min(aw / p.w, ah / p.h);
        if (!best || sc > scale + 1e-9) { best = p; scale = sc; }
      }
      scale = Math.min(3, scale);
    }
    const used = best ? best.h * scale : 0;
    const top = (h - used - (lone.length ? strip + (boxes.length ? 18 : 0) : 0)) / 2;
    if (best) {
      const left = (w - best.w * scale) / 2;
      boxes.forEach((b, k) => {
        b.g.forEach((v, i) => {
          pos[v] = { x: left + (best.at[k].x + b.p[i].x - b.x0) * scale, y: top + (best.at[k].y + b.p[i].y - b.y0) * scale };
        });
        if (scale < 1) separate(pos, r, b.g);
      });
    }
    let label = null;
    if (lone.length) {
      const sy = top + used + (boxes.length ? 18 : 0);
      const sx = (w - Math.min(lone.length, cols) * CELL) / 2;
      label = { x: sx, y: sy + 12 };
      lone.forEach((v, i) => { pos[v] = { x: sx + (i % cols) * CELL + CELL / 2, y: sy + 22 + Math.floor(i / cols) * CELL + CELL / 2 }; });
    }
    return { pos: pos, strip: label, lone: lone, deg: fg.deg };
  }

  // Places a label beside each circle `ids` in turn: right, left, above, below, or slightly
  // up or down on either side, the first spot that covers no circle and no earlier label (else
  // the one covering least). Returns {x, y, anchor} per id.
  function placeLabels(ids, pos, r, text) {
    const placed = [], out = new Map();
    const covers = (b) => {
      let c = 0;
      for (const q of placed) if (b[0] < q[2] && q[0] < b[2] && b[1] < q[3] && q[1] < b[3]) c += 2;
      pos.forEach((p, j) => {
        const cx = Math.max(b[0], Math.min(p.x, b[2])), cy = Math.max(b[1], Math.min(p.y, b[3]));
        if (Math.hypot(p.x - cx, p.y - cy) < r[j]) c += 1;
      });
      return c;
    };
    for (const i of ids) {
      const p = pos[i], w = textW(text(i)), d = r[i] + 4;
      const spots = [[p.x + d, p.y + 4, 'start'], [p.x - d, p.y + 4, 'end'], [p.x, p.y - d - 2, 'middle'], [p.x, p.y + d + 10, 'middle'],
        [p.x + d, p.y - 10, 'start'], [p.x + d, p.y + 16, 'start'], [p.x - d, p.y - 10, 'end'], [p.x - d, p.y + 16, 'end']];
      let pick = null, least = Infinity;
      for (const [x, y, anchor] of spots) {
        const x0 = anchor === 'start' ? x : anchor === 'end' ? x - w : x - w / 2;
        const b = [x0 - 2, y - 11, x0 + w + 2, y + 3];
        const c = covers(b);
        if (c < least) { least = c; pick = { x: x, y: y, anchor: anchor, b: b }; }
        if (!c) break;
      }
      placed.push(pick.b);
      out.set(i, pick);
    }
    return out;
  }

  // A curve from a node at (x1, y1) with radius r1 to one at (x2, y2): out of the side that
  // faces the target; within one column, an arc out to the right. `side` (1 or -1, for the two
  // edges of a mutual dependency) bends the pair apart: one above and one below, or within a
  // column one arc out to each side.
  function curve(x1, y1, r1, x2, y2, r2, side) {
    if (Math.abs(x2 - x1) < 1) {
      const s = side < 0 ? -1 : 1, bend = s * Math.min(56, 24 + Math.abs(y2 - y1) * 0.15);
      return 'M' + (x1 + s * r1) + ',' + y1 + ' C' + (x1 + bend) + ',' + y1 + ' ' + (x2 + bend) + ',' + y2 + ' ' + (x2 + s * (r2 + 1)) + ',' + y2;
    }
    const s = x2 > x1 ? 1 : -1, o = 14 * (side || 0);
    const sx = x1 + s * r1, ex = x2 - s * (r2 + 1);
    const d = Math.max(30, Math.abs(ex - sx) / 2);
    return 'M' + sx + ',' + (y1 + o * 0.3) + ' C' + (sx + s * d) + ',' + (y1 + o) + ' ' + (ex - s * d) + ',' + (y2 + o) + ' ' + ex + ',' + (y2 + o * 0.3);
  }
  // A link between two points, leaving and arriving horizontally.
  const link = (x1, y1, x2, y2) => {
    const d = Math.max(20, (x2 - x1) / 2);
    return 'M' + x1 + ',' + y1 + ' C' + (x1 + d) + ',' + y1 + ' ' + (x2 - d) + ',' + y2 + ' ' + x2 + ',' + y2;
  };

  // Consecutive neighbours of one file in one group: [{path, module, nodes}], in list order.
  function byFile(list) {
    const groups = [];
    for (const n of list) {
      if (!groups.length || groups[groups.length - 1].path !== n.path) groups.push({ path: n.path, module: n.module, nodes: [] });
      groups[groups.length - 1].nodes.push(n);
    }
    return groups;
  }
  // A file's title text on the module level and the map: path, its module (`where`) when given,
  // kind, symbols, imports in and out.
  const fileTitle = (f, where) => f.path + '\n' + (where ? where + ', ' : '') + f.kind + ', ' + plural(f.symbols, 'symbol') +
    '\nimported by ' + plural(f.in, 'file') + ', imports ' + plural(f.out, 'file');
  // The other modules around a module: those importing it more than it imports them on the left,
  // the rest on the right; and the sentence for one of them.
  const outsideSides = (outside) => [outside.filter((o) => o.in >= o.out), outside.filter((o) => o.in < o.out)];
  const outsideWords = (o, name) => (o.module || 'files in no module') + ': ' + num(o.in) + ' imports from it into ' + name + ', ' + num(o.out) + ' from ' + name + ' into it';

  // ---- the right-hand lists ----
  // A panel across both columns, for a level with nothing to draw.
  const wide = (node) => { node.classList.add('gwide'); return node; };
  // The column beside the drawing: what is chosen at the top (`pin`), which stays put, and the
  // lists under it, which scroll on their own inside the window's height (on a wide window).
  const side = (pin, ...lists) => el('aside', { class: 'gside', 'aria-label': 'Lists' },
    el('div', { class: 'gpin' }, pin), el('div', { class: 'gscroll' }, ...lists));
  // The chosen thing at the top of the column: what it is, its name, then `body`.
  const pinCard = (what, title, ...body) => el('section', { class: 'panel gcard' },
    el('div', { class: 'panel-head' }, el('p', { class: 'gwhat', text: what }), el('h2', { text: title })),
    el('div', { class: 'panel-body' }, ...body));
  // A sentence in a card.
  const note = (text) => el('p', { class: 'muted', text: text });
  const glist = (items) => el('ul', { class: 'plain glist' }, items.map((it) => el('li', {}, it)));
  // The second click of a double click is ignored: it lands on the list the first one drew.
  const open = (text, onclick) => el('button', { type: 'button', class: 'link', text: text, onclick: (e) => { if (e.detail <= 1) onclick(); } });
  function more(shown, total, what) {
    return total > shown ? sentence(num(total - shown) + ' more ' + what + ' not listed (the daemon lists ' + num(shown) + ').') : null;
  }
  // The same for a list the page cuts itself.
  function pageMore(shown, total, what) {
    return total > shown ? sentence(num(total - shown) + ' more ' + what + ' not listed (the page lists the first ' + num(shown) + ').') : null;
  }
  // The orders a long list offers, first the one it opens with; an item has `text`, and
  // `weight` (imports into it), `symbols` or `used` where the list has those figures.
  const BY_NAME = ['A to Z', (a, b) => a.text.localeCompare(b.text)];
  const BY_IMPORTED = ['Most imported', (a, b) => b.weight - a.weight || a.text.localeCompare(b.text)];
  const BY_SYMBOLS = ['Most symbols', (a, b) => b.symbols - a.symbols || a.text.localeCompare(b.text)];
  const LONG = 12;
  // A list in the column. Its header stays at the top while its rows scroll under it, with the
  // count, and folds the list when clicked; a list of more than 12 rows gets a filter box (the
  // match marked in each row) and, when it has more than one, a choice of order. A row and the
  // drawn nodes with the same `key` light each other (`c.hub`); a bar under a row shows its
  // `weight` against the list's largest. `o`: {title, items, total, none, what, sorts, grouped};
  // an item: {key, text, meta, go, weight, group, groupMeta}. `grouped`: rows under a line per
  // `group` (a path), as the symbol level lists them; a filter matches the group too.
  function listSection(c, o) {
    const items = o.items, total = o.total === undefined ? items.length : o.total;
    const sec = el('section', { class: 'panel glsec' });
    const count = el('span', { class: 'gcount' });
    const fold = el('button', { type: 'button', class: 'gfold', 'aria-expanded': 'true' },
      el('span', { class: 'gchev', 'aria-hidden': 'true' }), el('span', { text: o.title }), ' ', count);
    fold.addEventListener('click', () => { const shut = sec.classList.toggle('shut'); fold.setAttribute('aria-expanded', String(!shut)); });
    const long = items.length > LONG;
    const sorts = long && o.sorts && o.sorts.length > 1 ? o.sorts : null;
    // `q` the filter's text, `re` it as a case-insensitive pattern: the match is found in the
    // text itself, so the mark keeps its place where lower-casing changes a text's length.
    let q = '', re = null, order = sorts ? sorts[0][1] : null;
    const pick = sorts ? el('select', { class: 'gsort', 'aria-label': 'Order of ' + o.title }, sorts.map(([t], i) => el('option', { value: i, text: t }))) : null;
    if (pick) pick.addEventListener('change', () => { order = sorts[pick.value][1]; fill(); });
    const filter = long ? el('input', { type: 'search', class: 'gfilter', placeholder: 'Filter ' + num(items.length) + ' ' + o.title.toLowerCase(),
      'aria-label': 'Filter ' + o.title, autocomplete: 'off', spellcheck: 'false' }) : null;
    if (filter) {
      const ask = (text) => { q = text.trim(); re = q ? new RegExp(q.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'), 'iu') : null; fill(); };
      filter.addEventListener('input', () => ask(filter.value));
      filter.addEventListener('keydown', (e) => { if (e.key === 'Escape' && filter.value) { e.stopPropagation(); filter.value = ''; ask(''); } });
    }
    const ul = el('ul', { class: 'plain glist' });
    const top = Math.max(1, ...items.map((it) => it.weight || 0));
    const hasWeight = items.some((it) => it.weight !== undefined);
    // The text with the filter's match marked.
    const marked = (text) => {
      const m = re ? re.exec(text) : null;
      return m ? [text.slice(0, m.index), el('mark', { text: m[0] }), text.slice(m.index + m[0].length)] : [text];
    };
    function row(it) {
      // A choice from the list keeps its row where it was, whatever the lists above it become.
      const go = (e) => {
        if (e.detail > 1) return;
        const y = li.getBoundingClientRect().top;
        c.hub.clear();
        it.go();
        const box = li.isConnected ? li.closest('.gscroll') : null;
        if (box) box.scrollTop += li.getBoundingClientRect().top - y;
      };
      const bar = hasWeight ? el('span', { class: 'gweight', 'aria-hidden': 'true' }) : null;
      if (bar) bar.style.width = (it.weight ? Math.max(2, 100 * it.weight / top) : 0).toFixed(1) + '%';
      const li = el('li', { 'data-key': it.key || null },
        it.go ? el('button', { type: 'button', class: 'link', onclick: go }, marked(it.text)) : el('span', { class: 'mono' }, marked(it.text)),
        it.meta ? meta(it.meta) : null, bar);
      if (it.key) {
        li.addEventListener('mouseenter', () => c.hub.light(it.key, true));
        li.addEventListener('mouseleave', () => c.hub.light(it.key, false));
        li.addEventListener('focusin', () => c.hub.light(it.key, true));
        li.addEventListener('focusout', () => c.hub.light(it.key, false));
      }
      return li;
    }
    function fill() {
      c.hub.clear();
      let shown = re ? items.filter((it) => re.test(it.text) || (o.grouped && re.test(it.group))) : items;
      if (order) shown = shown.slice().sort(order);
      count.textContent = q ? num(shown.length) + ' of ' + num(items.length) : num(total);
      const rows = [];
      let group = null;
      for (const it of shown) {
        if (o.grouped && it.group !== group) {
          group = it.group;
          rows.push(el('li', { class: 'ghead' }, el('span', { class: 'path' }, marked(it.group)), it.groupMeta ? meta(it.groupMeta) : null));
        }
        rows.push(row(it));
      }
      if (!shown.length) rows.push(el('li', { class: 'gnone muted', text: 'Nothing matches ' + q + '.' }));
      ul.replaceChildren(...rows);
    }
    fill();
    sec.append(...[el('div', { class: 'ghead-bar' }, el('h2', {}, fold), pick, filter ? el('div', { class: 'gfilter-row' }, filter) : null),
      items.length ? ul : sentence(o.none), more(items.length, total, o.what)].filter((n) => n));
    return sec;
  }

  // The width of the lists: dragged on the handle between the drawing and the lists, or with the
  // arrow keys on it, from 280 to 560 px; kept in localStorage. The width shown is the one chosen
  // (`sideW`) as far as the room allows: beside the drawing, the drawing keeps 460 px; over the
  // full window, the top row keeps 460 px left of the lists (G1 of the fourth audit); never under
  // 280 px. The choice itself is kept as it is, and the handle moves from the width shown.
  const SIDE = 'beacon-graph-lists', SIDE_MIN = 280, SIDE_MAX = 560, ROOM = 460;
  let sideW = 360, shownW = 360;
  try { const w = Number(localStorage.getItem(SIDE)); if (w >= SIDE_MIN && w <= SIDE_MAX) sideW = w; } catch (e) { /* the default */ }
  // The 2D relayouts asked for during a drag of the handle, run at its release.
  let held = null;
  function setSide(w, keep) {
    sideW = Math.round(Math.min(SIDE_MAX, Math.max(SIDE_MIN, w)));
    const body = app.querySelector('.gbody');
    const room = full ? innerWidth : (body && body.clientWidth ? body.clientWidth - 10 : innerWidth);
    shownW = Math.max(SIDE_MIN, Math.min(sideW, room - ROOM));
    app.style.setProperty('--gside-w', shownW + 'px');
    for (const g of app.querySelectorAll('.ghandle')) g.setAttribute('aria-valuenow', String(shownW));
    if (keep) try { localStorage.setItem(SIDE, String(sideW)); } catch (e) { /* kept for this page only */ }
  }
  function handle() {
    const g = el('div', { class: 'ghandle', role: 'separator', tabindex: 0, 'aria-orientation': 'vertical', 'aria-label': 'Width of the lists',
      'aria-valuemin': SIDE_MIN, 'aria-valuemax': SIDE_MAX, 'aria-valuenow': shownW, title: 'Drag, or use the arrow keys, to change the width of the lists' });
    let drag = null;
    g.addEventListener('pointerdown', (e) => {
      if (e.button !== 0) return;
      e.preventDefault();
      drag = { x: e.clientX, w: shownW };
      held = new Set();
      g.setPointerCapture(e.pointerId);
      g.classList.add('drag');
    });
    g.addEventListener('pointermove', (e) => { if (drag) setSide(drag.w - (e.clientX - drag.x)); });
    const end = () => {
      if (!drag) return;
      drag = null;
      g.classList.remove('drag');
      setSide(sideW, true);
      const waiting = held;
      held = null;
      for (const f of waiting) f();
    };
    g.addEventListener('pointerup', end);
    g.addEventListener('lostpointercapture', end);
    // The value is the lists' width: Home the narrowest, End the widest (the window splitter pattern).
    g.addEventListener('keydown', (e) => {
      const w = { ArrowLeft: shownW + 20, ArrowRight: shownW - 20, Home: SIDE_MIN, End: SIDE_MAX }[e.key];
      if (w === undefined) return;
      e.preventDefault();
      setSide(w, true);
    });
    return g;
  }
  // The drawing, the handle and the column.
  const columns = (body, drawn, aside) => body.replaceChildren(drawn, handle(), aside);

  // On a wide window the tab takes the window's height and the page does not scroll: #app is as
  // tall as the window below its top (app.css, `--gapp-top`). Measured again, at most once a
  // frame, when the window changes size or anything above #app does: each element child of
  // <body> but #app, and the children of one laid out with `display: contents` (the header), so
  // no shell class is named. Not measured in the full window, where #app is fixed at the top;
  // measured at once when it ends. The width shown for the lists follows the window too.
  function measureTop() {
    if (full || app.dataset.view !== 'graph') return;
    app.style.setProperty('--gapp-top', Math.ceil(app.getBoundingClientRect().top + scrollY) + 'px');
  }
  let measure = 0;
  function fitHeight() {
    if (measure) return;
    measure = requestAnimationFrame(() => {
      measure = 0;
      measureTop();
      if (app.dataset.view === 'graph') setSide(sideW);
    });
  }
  window.addEventListener('resize', fitHeight);
  // Set up at the tab's first view, once the page's styles apply (`display: contents` is read).
  let above = null;
  function watchAbove() {
    if (above) return;
    above = new ResizeObserver(fitHeight);
    for (const n of document.body.children) {
      if (n === app) continue;
      // Their border boxes: a padding or border that grows moves #app too.
      if (getComputedStyle(n).display === 'contents') for (const k of n.children) above.observe(k, { box: 'border-box' });
      else above.observe(n, { box: 'border-box' });
    }
  }

  // ---- the view ----
  // The top row (repo picker, search box, breadcrumb) stays while the tab does; only the
  // breadcrumb and the body are drawn again. `after` says where the focus goes once a move
  // inside the tab is drawn: 'picker', 'search', 'drawing', else the lists' first heading.
  let top = null, after = null, mapFind = null;
  function move(hash, how) {
    if (location.hash === hash) return;
    after = how;
    location.hash = hash;
  }
  const ASK = {
    map: (repo) => api('graph.map', { repo: repo }),
    modules: (repo) => api('graph.modules', { repo: repo }),
    module: (repo, t) => api('graph.module', { repo: repo, module: t }),
    file: (repo, t) => api('graph.file', { repo: repo, path: t }),
    symbol: (repo, t) => api('graph.symbol', { repo: repo, target: t }),
    // With the session chosen in Recent work, if any (decision 0081).
    board: (repo, t, params) => api('graph.board', Object.assign({ repo: repo }, boardOpen(params), board && board.session(repo) ? { session: board.session(repo) } : {})),
  };
  // Draws the tab again for the same address.
  const redraw = () => window.dispatchEvent(new HashChangeEvent('hashchange'));
  const settled = (p) => p.then((v) => ({ v: v }), (e) => ({ e: e }));
  // Repo paths compared as the daemon compares them: `/` or `\`, a trailing `/` and case do not matter.
  const norm = (p) => p.replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase();

  // The full window: the drawing covers the browser window and the lists come over its right
  // edge on demand (app.css, `html.gfull`, `html.glists`). The classes stay on <html> while
  // `view()` rebuilds the body, so a move never paints the normal layout in between. In memory
  // only: a reload, or leaving the tab, ends it. The header it covers is inert meanwhile, so Tab
  // does not reach its hidden links (G2 of the fourth audit).
  let full = false, lists = false;
  function setFull(on) {
    full = on;
    lists = false;
    document.documentElement.classList.toggle('gfull', on);
    document.documentElement.classList.remove('glists');
    document.querySelector('body > header').inert = on;
    // The room for the lists changes with the layout; #app's top is measured before the next paint.
    setSide(sideW);
    measureTop();
  }
  // In the full window the top row, the loading line and the overlay buttons (or the 2D note)
  // lie over the top of the drawing: how far down from the top of `node` they reach, which the
  // 2D and 3D fits keep clear (G7 of the fourth audit). 0 in the normal layout.
  function overTop(node) {
    if (!full) return 0;
    const top = node.getBoundingClientRect().top;
    let y = 0;
    for (const n of app.querySelectorAll('.gtop, .gtop + p, .goverlay, .gcanvas:not(.is3d) .g3d-note')) {
      const r = n.getBoundingClientRect();
      if (r.height) y = Math.max(y, r.bottom - top);
    }
    return y;
  }
  window.addEventListener('hashchange', () => { const hash = location.hash; if (full && hash !== '#graph' && !hash.startsWith('#graph?')) setFull(false); });

  async function view(params) {
    const mine = current();
    const kept = top !== null && top.node.parentNode === app;
    const focus = kept ? after || 'lists' : null;
    after = null;
    if (!kept) {
      const picker = el('select', { id: 'graph-repo', 'aria-label': 'Repo' });
      picker.addEventListener('change', () => move(address(picker.value), 'picker'));
      top = { picker: picker, finder: el('div', { class: 'gsearch' }), crumbs: el('nav', { class: 'gcrumbs', 'aria-label': 'Where you are' }), repo: null };
      // Board · 3D map · Graph (decision 0080): the board, the map, the module graph.
      const view = (text, title, to) => el('button', { type: 'button', text: text, title: title, onclick: () => { if (top.repo) move(to(top.repo), 'lists'); } });
      top.views = [view('Board', 'The card map: modules, folders, files and symbols as cards', (r) => boardAddress(r)),
        view('3D map', 'Every module a shell of its files, in 3D', (r) => address(r)), view('Graph', 'The module graph, then a module\'s files, a file, a symbol', (r) => address(r, 'modules'))];
      top.node = el('div', { class: 'gtop' }, top.picker, top.finder, el('div', { class: 'seg gviews', role: 'group', 'aria-label': 'View' }, top.views), top.crumbs);
    }
    const { picker, finder, crumbs } = top;
    const box = errorBox();
    const body = el('div', { class: 'gbody' });
    crumbs.replaceChildren();
    if (kept) { while (top.node.nextSibling) top.node.nextSibling.remove(); app.append(box, body); }
    else app.replaceChildren(top.node, box, body);
    setSide(sideW);
    watchAbove();
    fitHeight();
    // The map needs 3D: with the 2D drawing it shows the module graph and says so.
    let level = params.get('level') || 'map';
    const target = params.get('target') || '';
    if (!LEVELS.includes(level) || (level !== 'modules' && level !== 'map' && level !== 'board' && !target)) level = 'map';
    const wasMap = level === 'map', flat = wasMap && !want3d();
    if (flat) level = 'modules';
    mapFind = null;
    const pressed = level === 'board' ? 0 : wasMap ? 1 : 2;
    top.views.forEach((b, i) => b.setAttribute('aria-pressed', String(i === pressed)));
    await attempt(box, async () => {
      // The level's answer is asked together with the repo list when the address names the repo.
      const given = params.get('repo');
      const [list, early] = await Promise.all([api('repo.list'), given ? settled(ASK[level](given, target, params)) : null]);
      if (!mine()) return;
      const active = list.repos.filter((r) => r.state === 'active');
      const known = given ? list.repos.find((r) => norm(r.repo) === norm(given)) : null;
      const repo = known ? known.repo : given || (active.some((r) => r.repo === remembered) ? remembered : active.length ? active[0].repo : null);
      if (!repo) {
        picker.disabled = true;
        picker.replaceChildren();
        finder.replaceChildren();
        top.repo = null;
        body.append(wide(panel('Graph', null, sentence('No active repo. Track one in Repos to see its graph.'))));
        return;
      }
      picker.disabled = false;
      if (repo !== given) history.replaceState(null, '', level === 'board' ? boardAddress(repo, boardOpen(params))
        : address(repo, flat ? 'map' : level, target, { impact: params.get('impact'), changed: params.get('changed') }));
      remembered = repo;
      try { sessionStorage.setItem(KEY, repo); } catch (e) { /* storage blocked */ }
      const shown = active.slice();
      if (!active.some((r) => r.repo === repo)) shown.push(known || { repo: repo, name: repo });
      picker.replaceChildren(...shown.map((r) => el('option', { value: r.repo, text: r.name, selected: r.repo === repo })));
      if (top.repo !== repo) { finder.replaceChildren(...searchBox(repo)); top.repo = repo; }
      const answer = early || await settled(ASK[level](repo, target, params));
      if (!mine()) return;
      // Whether the map can be drawn is decided again now: the context may have come or gone.
      if (wasMap && flat === want3d()) { redraw(); return; }
      if (answer.e) throw answer.e;
      const ctx = {
        repo: repo,
        body: body,
        // `map › modules › …`; on the map only `map`.
        crumbs(parts, atMap) {
          const all = [{ text: 'map', level: 'map', target: null }].concat(atMap ? [] : [{ text: 'modules', level: 'modules', target: null }], parts);
          crumbs.replaceChildren(...all.flatMap((p, i) => [i ? el('span', { class: 'sep', 'aria-hidden': 'true', text: '›' }) : '',
            el('a', { href: address(repo, p.level, p.target), text: p.text, 'aria-current': i === all.length - 1 ? 'page' : null })]));
        },
        // A move from a drawn node keeps the focus in the drawing, any other in the lists.
        go(lvl, t) { move(address(repo, lvl, t), from || 'lists'); },
      };
      if (level === 'map') showMap(ctx, answer.v, params);
      else if (level === 'modules') showModules(ctx, answer.v, flat ? '' : target, flat);
      else if (level === 'module') showModule(ctx, answer.v, target, params);
      else if (level === 'file') showFile(ctx, answer.v);
      else if (level === 'board') showBoard(ctx, answer.v);
      else showSymbol(ctx, answer.v, target);
    });
    // A move with nothing to draw (an error, no repo, no modules) ends the full window, so it is
    // never left without its button and the message shows in the normal layout.
    if (full && mine() && !body.querySelector('.gbar')) setFull(false);
    if (!focus || !mine()) return;
    let node = focus === 'picker' ? picker : focus === 'search' ? finder.querySelector('input') : null;
    // In the full window with the lists hidden their heading cannot take the focus: the drawing does.
    if (focus === 'drawing' || (focus === 'lists' && full && !lists)) node = body.querySelector('.gcanvas.is3d canvas.g3d') || body.querySelector('.gsvg [tabindex="0"]');
    if (focus === 'mode') node = body.querySelector('.gbar .gmode button[aria-pressed="true"]');
    if (!node) {
      node = body.querySelector('.gside h2') || body.querySelector('h2');
      if (node) node.tabIndex = -1;
    }
    (node || picker).focus({ preventScroll: true });
  }

  // The search box: graph.find as the user types, after a short pause; choosing a result opens it.
  function searchBox(repo) {
    const input = el('input', { type: 'text', id: 'graph-find', placeholder: 'Find a symbol or file', autocomplete: 'off',
      spellcheck: 'false', 'aria-label': 'Find a symbol or file', 'aria-controls': 'graph-results' });
    const results = el('div', { id: 'graph-results', class: 'gresults', hidden: true });
    let timer = null, asked = 0;
    const hide = () => { results.hidden = true; };
    async function find() {
      const q = input.value.trim();
      const mine = ++asked;
      const bd = boardNow();
      if (!q) { results.replaceChildren(); hide(); if (bd) bd.results(null); return; }
      let r;
      try {
        r = await api('graph.find', { repo: repo, query: q, limit: 10 });
      } catch (e) {
        if (mine !== asked) return;
        results.classList.remove('stale');
        results.replaceChildren(el('p', { class: 'error', text: e.message }));
        results.hidden = false;
        return;
      }
      if (mine !== asked) return;
      results.classList.remove('stale');
      // On the board the hits light the cards that hold them (9.3).
      const onBoard = boardNow();
      if (onBoard) onBoard.results(r);
      // On the map a file is found in place: the camera flies to it.
      const choose = (lvl, t) => () => { hide(); if (mapFind && mapFind(lvl, t)) { input.focus(); return; } move(address(repo, lvl, t), 'search'); };
      const groups = [];
      const rest = (shown, total, what) => (total > shown ? el('p', { class: 'muted small', text: num(total - shown) + ' more ' + what + ' match' }) : null);
      if (r.symbols.length) {
        groups.push(el('p', { class: 'label', text: 'Symbols' }), el('ul', { class: 'plain' }, r.symbols.map((s) => el('li', {},
          el('button', { type: 'button', onclick: choose('symbol', s.target) },
            el('span', { class: 'mono', text: symName(s) }),
            meta(s.kind + (s.exported ? ', exported' : '') + ' · ' + s.path + ':' + s.start))))), rest(r.symbols.length, r.symbols_total, 'symbols'));
      }
      if (r.files.length) {
        groups.push(el('p', { class: 'label', text: 'Files' }), el('ul', { class: 'plain' }, r.files.map((f) => el('li', {},
          el('button', { type: 'button', onclick: choose('file', f.path) },
            el('span', { class: 'mono', text: f.path }),
            meta(f.module ? 'module ' + f.module : 'in no module'))))), rest(r.files.length, r.files_total, 'files'));
      }
      results.replaceChildren(...(groups.filter((g) => g).length ? groups : [el('p', { class: 'muted small', text: 'Nothing matches ' + q + '.' })]));
      results.hidden = false;
    }
    // Until the answer for the current text is in, the shown results are marked stale and the
    // keys do not act on them.
    input.addEventListener('input', () => { clearTimeout(timer); results.classList.add('stale'); timer = setTimeout(find, 200); });
    input.addEventListener('keydown', (e) => {
      if (e.key === 'Escape') hide();
      // On the board Enter goes into the first card with a hit, in layout order.
      const bd = boardNow();
      if (e.key === 'Enter' && bd && input.value.trim() && !results.classList.contains('stale') && bd.enter()) { e.preventDefault(); hide(); return; }
      const b = results.hidden || results.classList.contains('stale') ? null : results.querySelector('button');
      if (e.key === 'ArrowDown' && b) { e.preventDefault(); b.focus(); }
      if (e.key === 'Enter' && b) { e.preventDefault(); b.click(); }
    });
    results.addEventListener('keydown', (e) => {
      const all = [...results.querySelectorAll('button')];
      const i = all.indexOf(document.activeElement);
      if (e.key === 'Escape') { hide(); input.focus(); }
      else if (e.key === 'ArrowDown' && i >= 0 && i < all.length - 1) { e.preventDefault(); all[i + 1].focus(); }
      else if (e.key === 'ArrowUp' && i >= 0) { e.preventDefault(); (i ? all[i - 1] : input).focus(); }
    });
    const wrap = [input, results];
    input.addEventListener('focus', () => { if (results.childNodes.length) results.hidden = false; });
    for (const node of wrap) node.addEventListener('focusout', (e) => { if (!wrap.some((w) => w.contains(e.relatedTarget))) hide(); });
    return wrap;
  }

  // The drawing panel: one toolbar above the canvas, the legend on its left and the buttons
  // (`mount`) on its right; the note on how to read the drawing in the popover behind `?`.
  function drawing(c, legendItems, note) {
    c.node.append(el('div', { class: 'ghelp', id: 'graph-help', hidden: true },
      el('p', { class: 'gwhat', text: 'How to read this drawing' }), note ? el('p', { class: 'only2d', text: note }) : null));
    return el('section', { class: 'panel gdraw' },
      el('div', { class: 'gtoolbar' }, el('div', { class: 'legend', 'aria-label': 'Legend' }, legendItems)), c.node);
  }
  function lineKey(cls, text) {
    return el('span', {}, sv('svg', { class: 'gkey', viewBox: '0 0 28 10', 'aria-hidden': 'true' },
      sv('path', { d: 'M1,5 H27', class: 'edge ' + cls })), el('span', { text: text }));
  }

  // ---- 2D or 3D ----
  // The drawing panel shows the level in 3D (graph3d.js) when WebGL2 works and 3D is chosen,
  // the default; else the 2D drawing. The choice is kept in localStorage. `build()` makes
  // {scene, legend, note} from the level's answer, once, the first time 3D is shown; the
  // scene's nodes carry the same choose and open functions as the 2D drawing.
  const G3 = window.beaconGraph3d;
  const MODE = 'beacon-graph-mode';
  let use3d = true;
  try { use3d = localStorage.getItem(MODE) !== '2d'; } catch (e) { /* the default */ }
  const want3d = () => use3d && !!G3 && G3.supported();
  // A tab drawn in 2D because the 3D context was lost is drawn again when it comes back.
  let fellBack = null;
  if (G3) G3.restored(() => { if (fellBack && fellBack()) { fellBack = null; redraw(); } });
  const SLOW = '3D draws slowly in this browser, so the scene stays still until you move it (Turn starts it again). The 2D button shows the flat drawing.';
  // `?` shows the note on how to read the drawing; Escape on it or in it, or a press in the
  // drawing, hides it.
  function helpButton(box) {
    const help = box.querySelector('.ghelp');
    const bHelp = el('button', { type: 'button', class: 'ghelp-btn', text: '?', title: 'How to read this drawing', 'aria-label': 'How to read this drawing',
      'aria-expanded': 'false', 'aria-controls': help.id });
    const showHelp = (on) => { help.hidden = !on; bHelp.setAttribute('aria-expanded', String(on)); };
    bHelp.addEventListener('click', () => showHelp(help.hidden));
    for (const n of [bHelp, help]) n.addEventListener('keydown', (e) => { if (e.key === 'Escape' && !help.hidden) { e.stopPropagation(); showHelp(false); bHelp.focus(); } });
    box.addEventListener('pointerdown', (e) => { if (!help.contains(e.target)) showHelp(false); });
    return bHelp;
  }
  // The full window (see `setFull`): Full and the key F in the drawing toggle it; Lists, shown
  // only there, shows the lists over the right edge.
  function fullButtons(box) {
    const bLists = el('button', { type: 'button', class: 'gfull-only', text: 'Lists', title: 'Show the lists over the right edge of the window' });
    const bFull = el('button', { type: 'button', text: 'Full', title: 'Fill the browser window with the drawing (F)' });
    const pressed = () => { bFull.setAttribute('aria-pressed', String(full)); bLists.setAttribute('aria-pressed', String(lists)); };
    const toggle = () => { setFull(!full); pressed(); };
    bFull.addEventListener('click', toggle);
    bLists.addEventListener('click', () => { lists = !lists; document.documentElement.classList.toggle('glists', lists); pressed(); });
    // A held F toggles once (G6 of the fourth audit).
    box.addEventListener('keydown', (e) => {
      if ((e.key === 'f' || e.key === 'F') && !e.ctrlKey && !e.altKey && !e.metaKey && e.target.closest('canvas.g3d, .gsvg')) { e.preventDefault(); if (!e.repeat) toggle(); }
    });
    pressed();
    return [bLists, bFull];
  }
  // The board's bar (decision 0080): its own buttons, the zoom, Lists, Full and `?`; no 2D, 3D
  // or Impact.
  function barButtons(c, section, own) {
    const box = c.node, bHelp = helpButton(box), [bLists, bFull] = fullButtons(box);
    section.querySelector('.gtoolbar').append(el('div', { class: 'gbar' }, el('div', { class: 'seg', role: 'group', 'aria-label': 'Board' }, own),
      el('div', { class: 'gslot' }, box.querySelector('.gtools')), bLists, bFull, bHelp));
  }
  // `o.flip`: the switch draws the tab again instead (the map, which has no 2D drawing);
  // `o.note`: a sentence on the 2D drawing; `o.shown(view)`: called each time the drawing is
  // shown again, with the new 3D view or null, so the level can restyle it.
  function mount(c, build, o) {
    const box = c.node, section = box.closest('.gdraw'), legend = section.querySelector('.legend'), help = box.querySelector('.ghelp');
    for (const k of legend.children) k.classList.add('only2d');
    const tools2d = box.querySelector('.gtools');
    const bHelp = helpButton(box);
    const note = el('p', { class: 'g3d-note small', role: 'status' });
    const b2 = el('button', { type: 'button', text: '2D', title: 'The flat drawing' });
    const b3 = el('button', { type: 'button', text: '3D', title: 'The drawing in 3D' });
    const slot = el('div', { class: 'gslot' }, tools2d);
    const [bLists, bFull] = fullButtons(box);
    box.append(note);
    section.querySelector('.gtoolbar').append(el('div', { class: 'gbar' },
      el('div', { class: 'seg gmode', role: 'group', 'aria-label': 'Drawing' }, b2, b3), slot, bLists, bFull, bHelp));
    let view = null, built = null, chosen = -1, byKey = null, hovered = null, lastLit = null, ownLight = null;
    // A row pointed at lights its nodes in 3D with the view's light(); what the overlays lit
    // comes back when the pointer leaves the row.
    c.hub.on3d = (key, on) => {
      if (!view || !built) return;
      if (!byKey) {
        byKey = new Map();
        built.scene.nodes.forEach((d, i) => { if (d.key) { if (!byKey.has(d.key)) byKey.set(d.key, []); byKey.get(d.key).push(i); } });
      }
      const ids = byKey.get(key);
      if (on && ids) { hovered = key; ownLight(ids); } else if (!on && hovered === key) { hovered = null; ownLight(lastLit); }
    };
    function show(three, why) {
      if (view) { view.destroy(); view.node.remove(); view = null; }
      hovered = null;
      lastLit = null;
      if (three && !want3d()) { three = false; why = why || (use3d && G3 ? 'none' : null); }
      if (three) {
        if (!built) {
          built = build();
          legend.append(...built.legend.map((k) => { k.classList.add('only3d'); return k; }));
          help.append(el('p', { class: 'only3d', text: built.note }));
        }
        const nodes = built.scene.nodes.map((d) => {
          // A move started in the 3D view keeps the focus in the drawing, as one from a 2D node does.
          const run = (f) => (f ? fromDrawing(f) : null), choose = run(d.choose);
          return Object.assign({}, d, { choose: choose, open: d.open === d.choose ? choose : run(d.open) });
        });
        view = G3.view(Object.assign({}, built.scene, { nodes: nodes, onLost: () => (o && o.flip ? o.flip() : show(false, 'lost')),
          onSlow: (on) => { note.textContent = on ? SLOW : ''; }, inset: () => overTop(box) }));
        if (view) {
          ownLight = view.light;
          view.light = (list) => { lastLit = list; if (!hovered) ownLight(list); };
          box.prepend(view.node);
          slot.replaceChildren(view.tools);
          if (chosen >= 0) view.choose(chosen);
        } else { three = false; why = 'none'; }
      }
      if (!three) slot.replaceChildren(tools2d);
      box.classList.toggle('is3d', three);
      section.classList.toggle('is3d', three);
      b2.setAttribute('aria-pressed', String(!three));
      b3.setAttribute('aria-pressed', String(three));
      b3.disabled = !!why;
      fellBack = why ? current() : null;
      note.textContent = why ? '3D is not available in this browser.' : !three && o && o.note ? o.note : three && G3.slow() ? SLOW : '';
      if (!three) c.refit();
      if (o && o.shown) o.shown(view);
    }
    const pick = (three) => {
      use3d = three;
      try { localStorage.setItem(MODE, three ? '3d' : '2d'); } catch (e) { /* kept for this page only */ }
      if (o && o.flip) { after = 'mode'; o.flip(); } else show(three);
    };
    b2.addEventListener('click', () => pick(false));
    b3.addEventListener('click', () => pick(true));
    show(want3d(), use3d && G3 && !G3.supported() ? 'none' : null);
    return { choose(i, near) { chosen = i; if (view) view.choose(i, near); }, view: () => view, built: () => built };
  }
  // Points on a cap of a sphere of radius d around the direction (sign, 0, 0): a sunflower,
  // the first point in the middle.
  function cap(n, d, sign, most) {
    const spread = Math.min(most || 1.05, 0.22 + 0.13 * Math.sqrt(n));
    return range(n).map((j) => {
      const a = n === 1 ? 0 : spread * Math.sqrt((j + 0.5) / n), b = j * 2.399963;
      return [sign * d * Math.cos(a), d * Math.sin(a) * Math.cos(b), d * Math.sin(a) * Math.sin(b)];
    });
  }
  // Heights by dependency for n nodes and edges a -> b (a needs b): what is needed sits low,
  // what needs it above. Cycles are broken by the 2D layers' greedy order (sinks last, sources
  // first, else the node with most more out than in edges); an edge going back in that order is
  // left out, and a node's height is its longest chain of needs below it. Spread over `span`.
  function heights(n, edges, span) {
    const out = range(n).map(() => []);
    for (const e of edges) out[e.a].push(e.b);
    const order = greedyOrder(n, edges), at = [];
    order.forEach((v, k) => { at[v] = k; });
    const h = new Array(n).fill(0);
    for (const v of order.slice().reverse()) for (const j of out[v]) if (at[j] > at[v]) h[v] = Math.max(h[v], h[j] + 1);
    const top = Math.max(1, ...h);
    return h.map((x) => (x / top - 0.5) * span);
  }
  // What the module graph and the map share about modules and their edges: the kinds by name and
  // their colours (more than five kinds, or none: grey), whether the profile declares needs, an
  // edge's style ('undeclared' accent and dashed, 'unused' dotted grey, else ''), its 3D line kind,
  // and the words for a need in the lists.
  function moduleLook(ms, edges) {
    const kinds = [...new Set(ms.map((m) => m.kind).filter((k) => k))].sort();
    const needs = edges.some((e) => e.declared);
    const style = (e) => (!needs ? '' : !e.declared ? 'undeclared' : e.imports === 0 ? 'unused' : '');
    return {
      kinds: kinds, needs: needs, style: style,
      color: (k) => (k && kinds.indexOf(k) < KIND_COLORS.length ? KIND_COLORS[kinds.indexOf(k)] : GREY),
      line: (e) => ({ undeclared: 'dashed', unused: 'dotted' })[style(e)] || 'solid',
      words: (e) => (needs ? (!e.declared ? ', not declared in the profile' : e.imports === 0 ? ', declared but never imported' : ', declared') : ''),
    };
  }
  // The chosen module on the module graph and the map: its card at the top of the column (`sub`,
  // its figures, and Open module), and the lists of what it depends on and what depends on it,
  // each with imports, uses and the need's words; `pick(name)` chooses a module named there.
  const moduleCard = (ctx, m, sub) => pinCard('Module', m.name, el('p', { class: 'secondary', text: sub }),
    el('div', { class: 'row' }, el('button', { type: 'button', class: 'primary', text: 'Open module', onclick: () => ctx.go('module', m.name) })));
  function moduleLinks(c, deps, users, look, pick) {
    const list = (title, xs, name) => listSection(c, { title: title, none: 'Nothing.', sorts: [BY_IMPORTED, BY_NAME],
      items: xs.map((e) => ({ key: 'm:' + name(e), text: name(e), weight: e.imports, go: () => pick(name(e)),
        meta: plural(e.imports, 'import') + ', ' + plural(e.uses, 'use') + look.words(e) })) });
    return [list('Depends on', deps, (e) => e.to), list('Used by', users, (e) => e.from)];
  }
  // The modules as a list: imports into each from the other modules (`edges`, {from, to, imports}).
  function moduleItems(ms, edges, go) {
    const into = new Map();
    for (const e of edges) into.set(e.to, (into.get(e.to) || 0) + e.imports);
    return ms.map((m, i) => ({ key: 'm:' + m.name, text: m.name, meta: figures(m) + ' · ' + plural(into.get(m.name) || 0, 'import') + ' in',
      weight: into.get(m.name) || 0, symbols: m.symbols, go: () => go(i) }));
  }
  // The legend's kind entries, the same on every level: the first five kinds by name in their
  // colours, then one grey entry for the other kinds and the modules with no kind.
  function kindKeys(kinds, color, noKind) {
    const keys = kinds.slice(0, KIND_COLORS.length).map((k) => legendKey(color(k), k));
    if (kinds.length > KIND_COLORS.length || noKind) keys.push(legendKey(GREY, kinds.length > KIND_COLORS.length ? 'other kinds, no kind' : 'no kind'));
    return keys;
  }
  // A 3D legend entry for a line the 2D legend does not have.
  const textKey = (text) => el('span', { class: 'gmeta', text: text });

  // ---- level 1: the modules ----
  function showModules(ctx, v, chosenName, flat) {
    ctx.crumbs([]);
    const ms = v.modules;
    if (!ms.length) {
      ctx.body.replaceChildren(wide(panel('Modules', null, sentence((v.adapter ? 'The ' + v.adapter + ' adapter of the profile found no modules' : 'This repo has no profile with modules') + ', so there is no module graph. ' +
        'Search above still reaches its ' + plural(v.unassigned, 'code and test file') + ' and their symbols.'))));
      return;
    }
    const look = moduleLook(ms, v.edges), { kinds, color, needs, style } = look;
    const at = new Map(ms.map((m, i) => [m.name, i]));
    const edges = v.edges.map((e) => ({ a: at.get(e.from), b: at.get(e.to), e: e }));
    const radius = (m) => 4 + 2.6 * Math.log2(1 + m.files);
    const label = (m) => clip(m.name, 26);
    const size = (i) => ({ w: Math.max(2 * radius(ms[i]), textW(label(ms[i]))) + 8, h: 2 * radius(ms[i]) + 30 });
    const c = canvas('Module graph: ' + ms.length + ' modules, ' + v.edges.length + ' edges; the lists beside it have the same content');
    const detail = el('div', {}), links = el('div', {});
    const legend = kindKeys(kinds, color, ms.some((m) => !m.kind));
    legend.push(lineKey('', 'imports; width by count'));
    if (needs) legend.push(lineKey('undeclared', 'not declared in the profile'), lineKey('unused', 'declared, no import'));
    columns(ctx.body,
      drawing(c, legend, 'Arrows point from the module that imports to the module it needs. Circle size grows with the code file count. ' +
        'A click or Space chooses a module, a double click or Enter opens it; drag to pan, the wheel zooms.'),
      side(detail, links,
        listSection(c, { title: 'Modules', items: moduleItems(ms, v.edges, (i) => choose(i)), sorts: [BY_IMPORTED, BY_NAME, BY_SYMBOLS] }),
        v.unassigned ? sentence(plural(v.unassigned, 'code or test file') + ' in no module.') : null));
    const deps = (i) => edges.filter((x) => x.a === i);
    const users = (i) => edges.filter((x) => x.b === i);
    let light = () => {}, chosen = -1;
    const m3 = mount(c, () => modules3d(ms, edges, { look, deps, users, choose, unchoose, go: (name) => ctx.go('module', name) }),
      flat ? { flip: redraw, note: 'The map needs 3D.' } : null);
    // Modules with a drawn edge are laid out in layers, the others in a grid beside or under them.
    const { linked, lone } = linkedModules(ms.length, edges);
    const loneText = 'no import to or from another module (' + lone.length + ')';
    const both = new Set(edges.map((x) => x.a + ' ' + x.b));
    // As many columns as suit the canvas's shape, then the columns spread out, or the rows, so
    // the drawing has the canvas's shape (each at most 2.5 times).
    c.paint(() => {
      const [W, H] = c.size(), aspect = W / H;
      const sizes = range(ms.length).map(size);
      const extent = (ids) => [Math.min(...ids.map((i) => pos[i].x - sizes[i].w / 2)), Math.min(...ids.map((i) => pos[i].y - radius(ms[i]))),
        Math.max(...ids.map((i) => pos[i].x + sizes[i].w / 2)) + 40, Math.max(...ids.map((i) => pos[i].y + radius(ms[i]) + 18))];
      const pos = [];
      if (linked.length) {
        const k = new Map(linked.map((v, j) => [v, j]));
        const cols = Math.max(2, Math.round(Math.sqrt(linked.length * aspect * mean(linked.map((i) => sizes[i].h)) / (mean(linked.map((i) => sizes[i].w)) + 70))));
        layered(linked.length, edges.filter((x) => x.e.imports > 0).map((x) => ({ a: k.get(x.a), b: k.get(x.b) })), (j) => sizes[linked[j]], 70, cols)
          .forEach((p, j) => { pos[linked[j]] = p; });
        for (let pass = 0; pass < 2; pass++) {
          const [x0, y0, x1, y1] = extent(linked);
          const widen = (x1 - x0) / (y1 - y0) < aspect;
          const f = Math.min(2.5, widen ? aspect * (y1 - y0) / (x1 - x0) : (x1 - x0) / (aspect * (y1 - y0)));
          const mid = widen ? (x0 + x1) / 2 : (y0 + y1) / 2;
          for (const i of linked) { const p = pos[i]; if (widen) p.x = mid + (p.x - mid) * f; else p.y = mid + (p.y - mid) * f; }
        }
      }
      // The grid's columns, and whether it goes under the layers or beside them, are the ones
      // that give the whole drawing the shape closest to the canvas's.
      let grid = null;
      if (lone.length) {
        const cw = Math.max(...lone.map((i) => sizes[i].w)) + 16, ch = Math.max(...lone.map((i) => sizes[i].h)), HEAD = 22, GAP = 40;
        const [x0, y0, x1, y1] = linked.length ? extent(linked) : [0, 0, 0, 0];
        const gap = linked.length ? GAP : 0;
        for (let n = 1; n <= lone.length; n++) {
          const m = Math.ceil(lone.length / n);
          for (const o of [{ under: true, cols: n, w: Math.max(x1 - x0, n * cw), h: y1 - y0 + gap + HEAD + m * ch },
            { under: false, cols: m, w: x1 - x0 + gap + m * cw, h: Math.max(y1 - y0, HEAD + n * ch) }]) {
            o.err = Math.abs(Math.log(o.w / o.h / aspect));
            if (!grid || o.err < grid.err - 1e-9) grid = o;
          }
        }
        const rows = Math.ceil(lone.length / grid.cols);
        grid.x = grid.under ? (x0 + x1) / 2 - Math.min(lone.length, grid.cols) * cw / 2 : x1 + gap;
        grid.y = grid.under ? y1 + gap : (y0 + y1) / 2 - (HEAD + rows * ch) / 2;
        lone.forEach((i, j) => { pos[i] = { x: grid.x + (j % grid.cols) * cw + cw / 2, y: grid.y + HEAD + Math.floor(j / grid.cols) * ch + radius(ms[i]) + 4 }; });
      }
      const edgeEls = edges.map(({ a, b, e }) => {
        const w = e.imports > 0 ? Math.min(6, 1 + 0.8 * Math.log2(e.imports)) : 1;
        const words = e.from + ' → ' + e.to + ': ' + plural(e.imports, 'import') + ', ' + plural(e.uses, 'use') +
          (needs ? (e.declared ? (e.imports ? '; declared in the profile' : '; declared in the profile, no import') : '; not declared in the profile') : '');
        const side = both.has(b + ' ' + a) ? (a < b ? 1 : -1) : 0;
        return sv('path', { class: 'edge ' + style(e), d: curve(pos[a].x, pos[a].y, radius(ms[a]), pos[b].x, pos[b].y, radius(ms[b]), side),
          'stroke-width': w.toFixed(2) }, svTitle(words));
    });
    const nodeEls = ms.map((m, i) => {
      const r = radius(m);
      const g = sv('g', { class: 'node', transform: 'translate(' + pos[i].x.toFixed(1) + ',' + pos[i].y.toFixed(1) + ')' },
        svTitle(m.name + '\n' + figures(m) +
          '\ndepends on ' + plural(deps(i).length, 'module') + ', used by ' + plural(users(i).length, 'module')),
        sv('circle', { class: 'shape', r: r.toFixed(1), fill: color(m.kind) }));
      c.interactive(g, 'module ' + m.name + ', ' + figures(m),
        () => choose(i), () => ctx.go('module', m.name), 'm:' + m.name);
      return g;
    });
    const labelEls = ms.map((m, i) => sv('text', { class: 'glabel halo', x: pos[i].x.toFixed(1), y: (pos[i].y + radius(m) + 13).toFixed(1),
      'text-anchor': 'middle' }, label(m)));
    const gridLabel = grid ? sv('text', { class: 'dim', x: grid.x.toFixed(1), y: (grid.y + 12).toFixed(1) }, loneText) : null;
    c.layer.append(sv('g', {}, edgeEls), sv('g', {}, nodeEls), sv('g', { 'aria-hidden': 'true' }, labelEls, gridLabel));
    const [x0, y0, x1, y1] = extent(range(ms.length));
    c.setBounds(Math.min(x0, grid ? grid.x : x0), Math.min(y0, grid ? grid.y : y0), Math.max(x1, grid ? grid.x + textW(loneText) : x1), y1);
    light = highlighter(c.svg, nodeEls, edgeEls, adjacency(ms.length, edges.map((x) => [x.a, x.b])), labelEls);
    c.fit(false, 0.9);
    if (chosen >= 0) light(chosen);
    });

    function choose(i) {
      chosen = i;
      light(i);
      m3.choose(i);
      const m = ms[i];
      // With the 2D drawing standing in for the map, the address stays the map's.
      history.replaceState(null, '', address(ctx.repo, flat ? 'map' : 'modules', m.name));
      detail.replaceChildren(moduleCard(ctx, m, figures(m)));
      links.replaceChildren(...moduleLinks(c, deps(i).map((x) => x.e), users(i).map((x) => x.e), look, (name) => choose(at.get(name))));
    }
    const hint = 'Choose a module in the drawing or the list to see what it depends on and what depends on it.';
    // Escape in the 3D view clears the choice.
    function unchoose() {
      chosen = -1;
      light(-1);
      m3.choose(-1);
      history.replaceState(null, '', address(ctx.repo, flat ? 'map' : 'modules'));
      detail.replaceChildren(sentence(hint));
      links.replaceChildren();
    }
    if (at.has(chosenName)) choose(at.get(chosenName));
    else detail.append(sentence(hint));
  }

  // ---- level 2: one module's files ----
  function showModule(ctx, v, name, params) {
    ctx.crumbs([{ text: name, level: 'module', target: name }]);
    const files = v.files, n = files.length;
    const m = v.module;
    const head = figures(m) + ' · ' + num(n + v.more) + ' with imports';
    const overlays = el('div', {});
    if (!n) {
      ctx.body.replaceChildren(wide(panel(name, null, sentence(head), sentence('No file of this module imports another file or is imported by one.'))));
      return;
    }
    const LABELLED = 12;
    const c = canvas('Files of module ' + name + ' and the modules around it; the lists beside it have the same content');
    columns(ctx.body,
      drawing(c, [legendKey(FILE_COLORS.code, 'code file'), legendKey(FILE_COLORS.test, 'test file'), lineKey('', 'imports')],
        'Circle size grows with a file\'s imports in and out; names are shown for the ' + Math.min(LABELLED, n) +
        ' files with most imports among the drawn ones and for the one under the pointer. Groups of files that import each other are drawn apart. ' +
        'Boxes on the left import this module, boxes on the right are imported by it. A click or Enter opens a file or a module.'),
      side(pinCard('Module', m.name, el('p', { class: 'secondary', text: head }), v.more ? note(num(v.more) + ' more files with imports are not drawn or listed (the daemon lists the ' + num(n) + ' most connected).') : null),
        overlays,
        listSection(c, { title: 'Files', sorts: [BY_IMPORTED, BY_NAME, BY_SYMBOLS],
          items: files.map((f) => ({ key: 'f:' + f.path, text: f.path, weight: f.in, symbols: f.symbols, go: () => ctx.go('file', f.path),
            meta: f.kind + ' · ' + plural(f.symbols, 'symbol') + ' · imported by ' + num(f.in) + ' · imports ' + num(f.out) })) }),
        listSection(c, { title: 'Other modules', none: 'No file of ' + name + ' imports or is imported by a file outside it.',
          sorts: [['Most imports', (a, b) => b.links - a.links || a.text.localeCompare(b.text)], BY_NAME],
          items: v.outside.map((o) => ({ key: o.module ? 'm:' + o.module : null, text: o.module || '(files in no module)', links: o.in + o.out,
            go: o.module ? () => ctx.go('module', o.module) : null, meta: num(o.in) + ' imports into ' + name + ', ' + num(o.out) + ' out of it' })) })));
    // The overlays of the map, over this module's drawn files and their imports; the impact
    // radius starts from the file chosen with ] and [ in 3D (`file` in the address), else from
    // the changed files. A new 3D view gets the chosen file again (its onChoice applies the
    // overlays), else the overlays are applied.
    let kit = null, pick = null;
    const at = files.findIndex((f) => f.path === params.get('file'));
    if (at >= 0) pick = at;
    const reapply = (view) => { if (!kit) return; if (view && pick !== null) view.choose(pick); else kit.apply(); };
    const m3 = mount(c, () => module3d(v, name, ctx, (i) => { pick = i >= 0 && i < n ? i : null; if (kit) kit.apply(); }), { shown: reapply });
    const flatLinks = [];
    for (const [a, b] of v.edges) flatLinks.push(a, b);
    kit = overlayKit(ctx, {
      repo: ctx.repo, files: files.map((f) => ({ path: f.path, kind: f.kind, where: '' })), rows: linkRows(n, flatLinks),
      colors: files.map((f) => FILE_COLORS[f.kind] || GREY), linkEdge: 0, view: m3.view, canvas: c.node, box: overlays, keys: () => (m3.built() ? m3.built().keys : null), sizes: () => (m3.built() ? m3.built().sizes : []),
      impact: params.get('impact'), changed: params.get('changed') === '1',
      onChange: () => history.replaceState(null, '', address(ctx.repo, 'module', name, Object.assign({ file: pick !== null ? files[pick].path : null }, kit ? kit.state() : {}))),
      starts: (here) => (pick !== null ? [pick] : here), from: () => (pick !== null ? base(files[pick].path) : null),
      none: 'Choose a file in the drawing with ] and [, or turn on Changed, to see what it touches.',
      cut: 'only among the ' + num(n) + ' files of this module drawn here.',
    });
    reapply(m3.view());
    // The groups' force layouts do not depend on the canvas, so they are made once, when the 2D
    // drawing is first shown.
    const pairs = v.edges.map(([a, b]) => ({ a: a, b: b }));
    const radius = files.map((f) => Math.min(13, 3 + 1.6 * Math.log2(1 + f.in + f.out)));
    let groups = null;
    // Laid out in the canvas's own pixels, shown at 1:1: a column of module boxes at each edge
    // (as tall as the canvas allows, the rest as "N more"), the files between them.
    c.paint(() => {
      if (!groups) {
        groups = fileGroups(n, pairs, radius);
        for (const i of groups.lone) radius[i] = Math.min(radius[i], 8);
      }
      const [W, H] = c.size();
      const BW = 172, BH = 36, BG = 8, M = 12, TOOLS = 40;
      // On a canvas too narrow for the files between them, the module boxes are left out; the list has them.
      let sides = outsideSides(v.outside);
      const narrow = W - 2 * M - sides.filter((l) => l.length).length * (BW + 60) < 240;
      if (narrow) sides = [[], []];
      const rowsFit = Math.max(2, Math.floor((H - 2 * M - TOOLS + BG) / (BH + BG)));
      const fx0 = sides[0].length ? M + BW + 60 : M + 8, fx1 = sides[1].length ? W - M - BW - 60 : W - M - 8;
      const lay = fileLayout(groups, radius, fx1 - fx0, H - 2 * M - TOOLS);
      const pos = lay.pos.map((p) => ({ x: fx0 + p.x, y: M + p.y }));
      const edgeEls = pairs.map(({ a, b }) => {
        const ex = pos[b].x - pos[a].x, ey = pos[b].y - pos[a].y, d = Math.hypot(ex, ey) || 1;
        return sv('line', { class: 'edge thin', x1: (pos[a].x + ex / d * radius[a]).toFixed(1), y1: (pos[a].y + ey / d * radius[a]).toFixed(1),
          x2: (pos[b].x - ex / d * (radius[b] + 1)).toFixed(1), y2: (pos[b].y - ey / d * (radius[b] + 1)).toFixed(1) },
        svTitle(files[a].path + ' imports ' + files[b].path));
    });
    const nodeEls = files.map((f, i) => {
      const g = sv('g', { class: 'node', transform: 'translate(' + pos[i].x.toFixed(1) + ',' + pos[i].y.toFixed(1) + ')' },
        svTitle(fileTitle(f)),
        sv('circle', { class: 'shape', r: radius[i].toFixed(1), fill: FILE_COLORS[f.kind] || GREY }));
      const go = () => ctx.go('file', f.path);
      c.interactive(g, 'file ' + f.path + ', imported by ' + f.in + ', imports ' + f.out, go, go, 'f:' + f.path);
      return g;
    });
    // Names for the files with most imports among the drawn ones, placed clear of each other.
    const text = (i) => clip(base(files[i].path), 28);
    const named = range(n).filter((i) => lay.deg[i]).sort((a, b) => lay.deg[b] - lay.deg[a] || a - b).slice(0, LABELLED);
    const spots = placeLabels(named, pos, radius, text);
    const labelEls = files.map((f, i) => {
      const at = spots.get(i) || { x: pos[i].x + radius[i] + 4, y: pos[i].y + 4, anchor: 'start' };
      return sv('text', { class: 'glabel halo' + (spots.has(i) ? '' : ' lbl-x'), x: at.x.toFixed(1), y: at.y.toFixed(1), 'text-anchor': at.anchor }, text(i));
    });
    const strip = lay.strip ? sv('text', { class: 'dim', x: (fx0 + lay.strip.x).toFixed(1), y: (M + lay.strip.y).toFixed(1) },
      'no imports among these files (' + lay.lone.length + ')') : null;
    c.layer.append(sv('g', {}, edgeEls), sv('g', {}, nodeEls), sv('g', { 'aria-hidden': 'true' }, labelEls, strip));
    highlighter(c.svg, nodeEls, edgeEls, adjacency(n, pairs.map((p) => [p.a, p.b])), labelEls);
    // The module boxes, joined to the near edge of the files.
    const drawn = range(n).filter((i) => lay.deg[i]);
    const ids = drawn.length ? drawn : range(n);
    const ex0 = Math.min(...ids.map((i) => pos[i].x - radius[i])) - 8, ex1 = Math.max(...ids.map((i) => pos[i].x + radius[i])) + 8;
    const ey = mean(ids.map((i) => pos[i].y));
    const boxes = [];
    sides.forEach((list, s) => {
      const shown = list.length > rowsFit ? list.slice(0, rowsFit - 1) : list;
      const rest = list.length - shown.length;
      const count = shown.length + (rest ? 1 : 0);
      const top = M + (H - 2 * M - TOOLS - (count * (BH + BG) - BG)) / 2;
      const bx = s === 0 ? M : W - M - BW;
      shown.forEach((o, i) => {
        const by = top + i * (BH + BG), my = by + BH / 2, ty = ey + (my - ey) * 0.4;
        const words = outsideWords(o, name);
        boxes.push(s === 0
          ? sv('path', { class: 'edge', d: link(bx + BW, my, ex0, ty), 'stroke-width': Math.min(5, 1 + 0.7 * Math.log2(1 + o.in)).toFixed(2) }, svTitle(words))
          : sv('path', { class: 'edge', d: link(ex1, ty, bx, my), 'stroke-width': Math.min(5, 1 + 0.7 * Math.log2(1 + o.out)).toFixed(2) }, svTitle(words)));
        const g = sv('g', { class: 'node mbox' + (o.module ? '' : ' plain'), transform: 'translate(' + bx + ',' + by.toFixed(1) + ')' },
          svTitle(words), sv('rect', { class: 'shape', width: BW, height: BH }),
          sv('text', { x: 10, y: 15, class: 'name' }, clip(o.module || '(no module)', 21)),
          sv('text', { x: 10, y: 29, class: 'dim' }, 'in ' + num(o.in) + ' · out ' + num(o.out)));
        if (o.module) { const go = () => ctx.go('module', o.module); c.interactive(g, 'module ' + o.module + ', ' + words, go, go, 'm:' + o.module); }
        boxes.push(g);
      });
      if (rest) {
        const by = top + shown.length * (BH + BG);
        boxes.push(sv('g', { class: 'mbox plain', transform: 'translate(' + bx + ',' + by.toFixed(1) + ')' },
          sv('rect', { class: 'shape', width: BW, height: BH }),
          sv('text', { x: 10, y: 22, class: 'dim' }, num(rest) + ' more, in the list')));
      }
    });
    if (narrow && v.outside.length) boxes.push(sv('text', { class: 'dim', x: M, y: M + 10 }, 'the modules around it are in the list'));
    c.layer.prepend(sv('g', {}, boxes));
    // A group too large for the canvas is pushed apart past its top or bottom: the opening
    // view then zooms out far enough to take it in.
    c.setBounds(0, Math.min(0, ...pos.map((p, i) => p.y - radius[i] - M)), W, Math.max(H, ...pos.map((p, i) => p.y + radius[i] + M)));
    c.fit(false, 1);
    });
  }

  // ---- levels 3 and 4: a card in the middle, a column on each side ----
  // `f` is {sw, cw, ch, anchor}: the column and card widths, the card's height and the height
  // on it where links end. Each side is {list, total, empty, entries}: entries(list, x, join,
  // isLeft) draws the side's entries at x, calls join(y, words) for each one's link to the
  // card, and returns the height they take. Adds the parts to the drawing and sets its bounds.
  const COL_GAP = 56;
  function frame(c, parts, f, sides) {
    const xc = f.sw + COL_GAP, xr = xc + f.cw + COL_GAP;
    const heights = sides.map(({ list, total, empty, entries }, k) => {
      const isLeft = k === 0, x = isLeft ? 0 : xr;
      if (!list.length) parts.push(sv('text', { class: 'dim', x: isLeft ? f.sw : x, y: 22, 'text-anchor': isLeft ? 'end' : 'start' }, empty));
      const join = (y, words) => parts.push(sv('path', { class: 'edge', d: isLeft ? link(x + f.sw, y, xc - 1, f.anchor) : link(xc + f.cw, f.anchor, x - 1, y) }, svTitle(words)));
      const h = entries(list, x, join, isLeft);
      if (total > list.length) parts.push(sv('text', { class: 'dim', x: x + 4, y: h + 12 }, num(total - list.length) + ' more, not drawn'));
      return h + 20;
    });
    c.layer.append(...parts);
    c.setBounds(0, 0, xr + f.sw, Math.max(f.ch, ...heights));
  }

  // ---- level 3: one file ----
  function showFile(ctx, v) {
    ctx.crumbs((v.module ? [{ text: v.module, level: 'module', target: v.module }] : []).concat([{ text: base(v.path), level: 'file', target: v.path }]));
    const c = canvas('File ' + v.path + ' with its symbols, the files that import it and the files it imports; the lists beside it have the same content');
    const SW = 200, CW = 360, ROW = 22, HEAD = 58, BH = 36, BG = 10;
    const xc = SW + COL_GAP;
    // Drawn when the 2D drawing is first shown.
    const draw = () => {
      const parts = [];
      // The middle: the file and one row per symbol.
      const rows = v.symbols.length;
      const ch = HEAD + Math.max(1, rows) * ROW + 10;
      parts.push(sv('rect', { class: 'card', x: xc, y: 0, width: CW, height: ch }, svTitle(v.path)),
        sv('text', { class: 'title', x: xc + 12, y: 22 }, clip(base(v.path), 40)),
        sv('text', { class: 'dim', x: xc + 12, y: 40 }, clip((v.module ? 'module ' + v.module + ' · ' : '') + v.kind + ' · ' + plural(v.lines, 'line') +
          ' · ' + plural(v.symbols_total, 'symbol'), 52)));
      if (!rows) parts.push(sv('text', { class: 'dim', x: xc + 12, y: HEAD + 15 }, 'no symbols'));
      v.symbols.forEach((s, i) => {
        const y = HEAD + i * ROW;
        const words = symName(s) + ': ' + s.kind + ', ' + lines(s) + (s.exported ? ', exported' : '') + '; uses ' + num(s.uses) + ', used by ' + num(s.used_by);
        const g = sv('g', { class: 'node row', transform: 'translate(' + xc + ',' + y + ')' }, svTitle(words),
          sv('rect', { class: 'shape', x: 1, y: 0, width: CW - 2, height: ROW }),
          s.exported ? sv('rect', { class: 'exp', x: 1, y: 3, width: 3, height: ROW - 6 }) : null,
          sv('text', { x: 12, y: 15, class: s.exported ? 'strong' : null }, clip(symName(s), 22)),
          sv('text', { x: 166, y: 15, class: 'dim' }, clip(s.kind, 9)),
          sv('text', { x: 232, y: 15, class: 'dim' }, s.start + '-' + s.end),
          sv('text', { x: CW - 10, y: 15, class: 'dim', 'text-anchor': 'end' }, s.uses + ' / ' + s.used_by));
        const go = () => ctx.go('symbol', s.target);
        c.interactive(g, 'symbol ' + words, go, go, 's:' + s.target);
        parts.push(g);
      });
      // The two sides: importers on the left, imports on the right.
      const boxes = (list, x, join, isLeft) => {
        list.forEach((f, i) => {
          const y = i * (BH + BG);
          join(y + BH / 2, isLeft ? f.path + ' imports ' + v.path : v.path + ' imports ' + f.path);
          const g = sv('g', { class: 'node fbox', transform: 'translate(' + x + ',' + y + ')' }, svTitle(f.path + (f.module ? '\nmodule ' + f.module : '')),
            sv('rect', { class: 'shape', width: SW, height: BH }),
            sv('text', { x: 10, y: 15, class: 'strong' }, clip(base(f.path), 28)),
            sv('text', { x: 10, y: 29, class: 'dim' }, clip((f.module ? f.module + ' · ' : '') + dir(f.path), 30)));
          const go = () => ctx.go('file', f.path);
          c.interactive(g, 'file ' + f.path, go, go, 'f:' + f.path);
          parts.push(g);
        });
        return list.length * (BH + BG);
    };
    frame(c, parts, { sw: SW, cw: CW, ch: ch, anchor: HEAD / 2 }, [
      { list: v.importers, total: v.importers_total, empty: 'nothing imports it', entries: boxes },
      { list: v.imports, total: v.imports_total, empty: 'imports no indexed file', entries: boxes }]);
    c.fit(true);
    };
    const fileItems = (xs) => xs.map((f) => ({ key: 'f:' + f.path, text: f.path, go: () => ctx.go('file', f.path), meta: f.module ? 'module ' + f.module : 'in no module' }));
    columns(ctx.body,
      drawing(c, [legendKey(PALETTE[1], 'exported (bar)'), lineKey('', 'imports'),
        meta('n / m on a symbol: it uses n, m use it')],
        'Left: the files that import it. Right: the files it imports. A click or Enter opens a symbol, or recentres on a file.'),
      side(pinCard('File', base(v.path),
        el('p', { class: 'path', text: v.path }),
        el('p', { class: 'secondary', text: (v.module ? 'module ' + v.module : 'in no module') + ' · ' + v.kind + ' · ' + plural(v.lines, 'line') }),
        editorRow(v.worktree, v.path, 1)),
      listSection(c, { title: 'Symbols', total: v.symbols_total, none: 'No symbols.', what: 'symbols',
        sorts: [['In file order', null], BY_NAME, ['Most used', (a, b) => b.used - a.used || a.text.localeCompare(b.text)]],
        items: v.symbols.map((s) => ({ key: 's:' + s.target, text: symName(s), used: s.used_by, go: () => ctx.go('symbol', s.target),
          meta: s.kind + (s.exported ? ', exported' : '') + ' · ' + lines(s) + ' · uses ' + num(s.uses) + ' · used by ' + num(s.used_by) })) }),
      listSection(c, { title: 'Imported by', items: fileItems(v.importers), total: v.importers_total, none: 'No indexed file imports it.', what: 'files' }),
      listSection(c, { title: 'Imports', items: fileItems(v.imports), total: v.imports_total, none: 'It imports no indexed file.', what: 'files' })));
    mount(c, () => file3d(v, ctx));
    c.paint(draw, true);
    c.followSize();
  }

  // ---- level 4: one symbol ----
  function showSymbol(ctx, v, target) {
    const s = v.symbol;
    if (!s) {
      ctx.crumbs([{ text: target, level: 'symbol', target: target }]);
      ctx.body.replaceChildren(wide(v.matches.length
        ? panel('Several files define ' + target, null, sentence('Choose one' + (v.matches_total > v.matches.length ? ' (the daemon lists ' + num(v.matches.length) + ' of ' + num(v.matches_total) + '):' : ':')),
          el('div', { class: 'panel-body' }, glist(v.matches.map((m) => [open(m.path + ':' + m.start + '-' + m.end, () => ctx.go('symbol', m.target)),
            meta(symName(m) + ' · ' + m.kind + (m.exported ? ', exported' : '') + (m.module ? ' · module ' + m.module : ''))]))))
        : panel(target, null, sentence('No symbol or file matches ' + target + '.'))));
      return;
    }
    ctx.crumbs((s.module ? [{ text: s.module, level: 'module', target: s.module }] : [])
      .concat([{ text: base(s.path), level: 'file', target: s.path }], s.name === null ? [] : [{ text: symName(s), level: 'symbol', target: s.target }]));
    const c = canvas('Symbol ' + symName(s) + ' with what uses it and what it uses; the lists beside it have the same content');
    const SW = 210, CW = 370, GH = 24, ROW = 20, GG = 12;
    const xc = SW + COL_GAP;
    // Drawn when the 2D drawing is first shown.
    const draw = () => {
      const parts = [];
      // The middle card: name, place, signature and pointer, wrapped.
      // Lines of at most n characters, broken at spaces where there are any, at most 8.
      const wrap = (text, n) => {
        const out = [];
        let line = '';
        for (let word of text.split(' ')) {
          while (word.length > n) { if (line) { out.push(line); line = ''; } out.push(word.slice(0, n)); word = word.slice(n); }
          if (line && line.length + 1 + word.length > n) { out.push(line); line = word; } else line = line ? line + ' ' + word : word;
        }
        if (line) out.push(line);
        return out.length > 8 ? out.slice(0, 7).concat([clip(out.slice(7).join(' '), n)]) : out;
    };
    const card = [];
    let y = 26;
    card.push(sv('text', { class: 'title', x: xc + 14, y: y }, clip(symName(s), 42)));
    y += 18;
    card.push(sv('text', { class: 'dim', x: xc + 14, y: y }, clip(s.kind + (s.exported ? ', exported' : '') + (s.name === null ? '' : ' · ' + lines(s)) + (s.module ? ' · module ' + s.module : ''), 56)));
    y += 16;
    card.push(sv('text', { class: 'dim', x: xc + 14, y: y }, clip(s.path, 56)));
    if (s.signature) {
      y += 24;
      card.push(sv('text', { class: 'label', x: xc + 14, y: y }, 'SIGNATURE'));
      for (const l of wrap(s.signature, 50)) { y += 15; card.push(sv('text', { x: xc + 14, y: y }, l)); }
    }
    y += 24;
    card.push(sv('text', { class: 'label', x: xc + 14, y: y }, 'POINTER'));
    for (const l of wrap(s.pointer, 50)) { y += 15; card.push(sv('text', { x: xc + 14, y: y }, l)); }
    const ch = y + 16;
    parts.push(sv('rect', { class: 'card', x: xc, y: 0, width: CW, height: ch }), ...card);
    // The two sides: what uses it on the left, what it uses on the right, grouped by file.
    const neighbours = (list, x, join, isLeft) => {
      let gy = 0;
      for (const g of byFile(list)) {
        const hh = GH + g.nodes.length * ROW + 4;
        parts.push(sv('rect', { class: 'group', x: x, y: gy, width: SW, height: hh }, svTitle(g.path + (g.module ? '\nmodule ' + g.module : ''))),
          sv('text', { class: 'strong', x: x + 10, y: gy + 16 }, clip(base(g.path), 20)),
          sv('text', { class: 'dim', x: x + SW - 10, y: gy + 16, 'text-anchor': 'end' }, clip(g.module || '', 10)));
        g.nodes.forEach((n, i) => {
          const ry = gy + GH + i * ROW;
          const words = symName(n) + ' (' + n.kind + ') in ' + n.path + (n.name === null ? '' : ', ' + lines(n)) + (n.module ? ', module ' + n.module : '');
          join(ry + ROW / 2, isLeft ? symName(n) + ' uses ' + symName(s) : symName(s) + ' uses ' + symName(n));
          const node = sv('g', { class: 'node row', transform: 'translate(' + x + ',' + ry + ')' }, svTitle(words),
            sv('rect', { class: 'shape', x: 1, y: 0, width: SW - 2, height: ROW }),
            sv('text', { x: 18, y: 14 }, clip(symName(n), 21)),
            sv('text', { x: SW - 10, y: 14, class: 'dim', 'text-anchor': 'end' }, clip(n.kind, 10)));
          const go = () => ctx.go('symbol', n.target);
          c.interactive(node, words, go, go, 's:' + n.target);
          parts.push(node);
        });
        gy += hh + GG;
      }
      return Math.max(0, gy - GG);
    };
    frame(c, parts, { sw: SW, cw: CW, ch: ch, anchor: 22 }, [
      { list: v.used_by, total: v.used_by_total, empty: 'nothing uses it', entries: neighbours },
      { list: v.uses, total: v.uses_total, empty: 'uses nothing Beacon resolves', entries: neighbours }]);
    c.fit(true);
    };
    const box = errorBox();
    const copy = el('button', { type: 'button', text: 'Copy' });
    copy.addEventListener('click', () => attempt(box, async () => {
      await navigator.clipboard.writeText(s.pointer);
      copy.textContent = 'Copied';
      setTimeout(() => { copy.textContent = 'Copy'; }, 1500);
    }));
    // Grouped by file, in the answer's order.
    const grouped = (list) => byFile(list).flatMap((g) => g.nodes.map((n) => ({ key: 's:' + n.target, text: symName(n), group: g.path,
      groupMeta: g.module ? 'module ' + g.module : null, go: () => ctx.go('symbol', n.target), meta: n.kind + (n.name === null ? '' : ' · ' + lines(n)) })));
    columns(ctx.body,
      drawing(c, [lineKey('', 'uses (arrow towards what is used)')],
        'Left: what uses it, grouped by file. Right: what it uses. A click or Enter recentres on a neighbour.'),
      side(pinCard('Symbol', symName(s),
        el('p', { class: 'secondary', text: s.kind + (s.exported ? ', exported' : '') + (s.module ? ' · module ' + s.module : '') }),
        v.stale ? el('p', { class: 'notice', text: 'The pointer in the address was made from an older content of the file; this is what its lines hold now.' }) : null,
        s.signature ? el('pre', { class: 'text gsig', text: s.signature }) : null,
        el('div', { class: 'field' }, el('span', { class: 'label', text: 'Pointer' }),
          el('div', { class: 'row gpointer' }, el('code', { class: 'path', text: s.pointer }), copy)), editorRow(v.worktree, s.path, s.start || 1), box),
      listSection(c, { title: 'Used by', items: grouped(v.used_by), total: v.used_by_total, grouped: true, none: 'Nothing Beacon resolves uses it.', what: 'users' }),
      listSection(c, { title: 'Uses', items: grouped(v.uses), total: v.uses_total, grouped: true, none: 'It uses nothing Beacon resolves.', what: 'symbols or files' })));
    mount(c, () => symbol3d(v, ctx));
    c.paint(draw, true);
    c.followSize();
  }

  // ---- the board: board.js draws a level of graph.board ----
  let board = null;
  const boardView = () => board || (board = window.beaconBoard({ el, sv, svTitle, num, plural, clip, range, mean, canvas, listSection, side, pinCard, note,
    columns, drawing, wide, panel, sentence, barButtons, readOnly, editor: editorChoice, BY_NAME, api }));
  // The board drawn now, if any: what the search box tells it.
  const boardNow = () => (board ? board.current() : null);
  function showBoard(ctx, v) {
    // The trail: board, then the module (or the files in no module), the folders, the file.
    const open = (o) => ({ text: o.text, href: boardAddress(ctx.repo, o.open) });
    const trail = [open({ text: 'board', open: {} })];
    if (v.module) trail.push(open({ text: v.module, open: { module: v.module } }));
    else if (v.with_modules && v.level !== 'repo') trail.push(open({ text: '(no module)', open: { folder: '' } }));
    if (v.level === 'folder' && v.folder) {
      if (v.module) trail.push(open({ text: v.folder + '/', open: { module: v.module, folder: v.folder } }));
      else {
        const segs = v.folder.split('/');
        segs.forEach((seg, i) => trail.push(open({ text: seg + '/', open: { folder: segs.slice(0, i + 1).join('/') } })));
      }
    }
    if (v.level === 'folder' && v.direct) trail.push(open({ text: v.title, open: { module: v.module || undefined, folder: v.folder || '', direct: true } }));
    if (v.level === 'file') trail.push(open({ text: base(v.file), open: { file: v.file } }));
    // Two entries for the same place (the root folder) are one.
    const shown = trail.filter((t, i) => !i || t.href !== trail[i - 1].href);
    top.crumbs.replaceChildren(...shown.flatMap((p, i) => [i ? el('span', { class: 'sep', 'aria-hidden': 'true', text: '›' }) : '',
      el('a', { href: p.href, text: p.text, 'aria-current': i === shown.length - 1 ? 'page' : null })]));
    boardView().show(Object.assign({}, ctx, {
      goBoard(o, how) { move(boardAddress(ctx.repo, o), how || from || 'lists'); },
      goSymbol(t) { move(address(ctx.repo, 'symbol', t), from || 'lists'); },
      up() { if (shown.length > 1) move(shown[shown.length - 2].href, 'drawing'); },
      find() { const i = top.finder.querySelector('input'); if (i) i.focus(); },
      redraw: redraw,
    }), v);
  }

  // ---- the map: every module a shell of its files (3D only) ----
  // The import links in both directions as compressed rows: out holds, for file i, the files it
  // imports (start[i] to start[i + 1] in `to`), inn the files importing it; `link` numbers each.
  function linkRows(n, links) {
    const L = links.length / 2, os = new Int32Array(n + 1), is = new Int32Array(n + 1);
    for (let k = 0; k < L; k++) { os[links[2 * k] + 1]++; is[links[2 * k + 1] + 1]++; }
    for (let i = 0; i < n; i++) { os[i + 1] += os[i]; is[i + 1] += is[i]; }
    const ot = new Int32Array(L), ol = new Int32Array(L), it = new Int32Array(L), il = new Int32Array(L);
    const oc = os.slice(0, n), ic = is.slice(0, n);
    for (let k = 0; k < L; k++) {
      const a = links[2 * k], b = links[2 * k + 1];
      ot[oc[a]] = b; ol[oc[a]++] = k; it[ic[b]] = a; il[ic[b]++] = k;
    }
    return { out: { start: os, to: ot, link: ol }, inn: { start: is, to: it, link: il } };
  }
  // Breadth first from `starts` along `rows`, at most `most` hops: each file's distance (-1: not
  // reached), the link that first reached it, and the files in the order reached.
  function walk(rows, starts, n, most) {
    const dist = new Int32Array(n).fill(-1), via = new Int32Array(n).fill(-1), queue = new Int32Array(n);
    let h = 0, t = 0;
    for (const x of starts) if (dist[x] < 0) { dist[x] = 0; queue[t++] = x; }
    while (h < t) {
      const x = queue[h++];
      if (dist[x] === most) continue;
      for (let q = rows.start[x]; q < rows.start[x + 1]; q++) {
        const y = rows.to[q];
        if (dist[y] < 0) { dist[y] = dist[x] + 1; via[y] = rows.link[q]; queue[t++] = y; }
      }
    }
    return { dist: dist, via: via, order: queue.subarray(0, t) };
  }
  // The impact ramp: the chosen thing, then 1, 2, 3 and more hops.
  const RAMP = ['#fff1cf', '#f0a93a', '#c2862a', '#8a6a3c'];
  const hops = (d) => (d === 0 ? 'chosen' : d >= 3 ? '3 or more hops' : d + (d === 1 ? ' hop' : ' hops'));
  // The overlays' legend entries, hidden until their overlay is on: the ramp and the changed ring.
  function overlayKeys() {
    const ramp = RAMP.map((col, d) => { const kk = legendKey(col, hops(d)); kk.hidden = true; return kk; });
    const changed = textKey('accent ring: changed against HEAD');
    changed.hidden = true;
    return { ramp: ramp, changed: changed };
  }

  // The two overlays over a set of files and their import links, on the map and on the module
  // level: the impact radius (from `k.starts()`, by distance, along `links` in either direction)
  // and the files the working tree changed. `k`: {repo, files [{path, kind, where}], links,
  // rows, colors, linkEdge, view(), starts(changed), from(), cut (sentence or null), canvas,
  // box (the side panel), impact, changed, onChange()}. The buttons go on the canvas.
  function overlayKit(ctx, k) {
    // The view this kit belongs to: a late answer for a view that was left changes nothing.
    const mine = current();
    const F = k.files.length, byPath = new Map(k.files.map((f, i) => [f.path, i]));
    const btn = (text, title) => el('button', { type: 'button', text: text, title: title });
    const bImpact = btn('Impact', 'Light what depends on the chosen file or module, by distance');
    const bDir = btn('what depends on it', 'Flip the direction of the impact radius');
    const bChanged = btn('Changed', 'Light the files the working tree changed against HEAD');
    const bRefresh = btn('Refresh', 'Ask again what changed');
    k.canvas.append(el('div', { class: 'goverlay' }, el('div', { class: 'seg', role: 'group', 'aria-label': 'Impact' }, bImpact, bDir),
      el('div', { class: 'seg', role: 'group', 'aria-label': 'Changed files' }, bChanged, bRefresh)));
    let impact = k.impact === 'needs' || k.impact === 'users' ? k.impact : null, dir = impact || 'users';
    let changedOn = !!k.changed, changed = null, changedError = null, asked = 0, last = null;
    const CUT = 200;
    const fileEntry = (i, words) => [open(k.files[i].path, () => ctx.go('file', k.files[i].path)), meta(words)];
    function apply() {
      const view = k.view(), t0 = performance.now();
      bImpact.setAttribute('aria-pressed', String(!!impact));
      bDir.textContent = dir === 'users' ? 'what depends on it' : 'what it depends on';
      bDir.disabled = !impact;
      bChanged.setAttribute('aria-pressed', String(changedOn));
      bRefresh.disabled = !changedOn;
      const keys = k.keys();
      if (keys) { for (const key of keys.ramp) key.hidden = !impact; keys.changed.hidden = !changedOn; }
      const here = changedOn && changed ? changed.filter((x) => x.change !== 'deleted' && byPath.has(x.path)).map((x) => byPath.get(x.path)) : [];
      const starts = k.starts(here);
      const reach = impact && starts.length ? walk(dir === 'users' ? k.rows.inn : k.rows.out, starts, F) : null;
      if (k.stats) k.stats.walk_ms = Math.round((performance.now() - t0) * 100) / 100;
      const isChanged = new Uint8Array(F);
      for (const i of here) isChanged[i] = 1;
      // The files that import a changed file directly: one hop back from them.
      const importers = changedOn ? Array.from(walk(k.rows.inn, here, F, 1).order).slice(new Set(here).size) : [];
      if (view) {
        const sizes = k.sizes();
        view.restyle((i) => {
          if (i >= F) return null;
          const d = reach ? reach.dist[i] : -1;
          // A changed file is drawn larger, so its ring shows on a whole map.
          const size = sizes[i];
          return { color: d >= 0 ? RAMP[Math.min(d, 3)] : k.colors[i], bright: d >= 0 ? [1.5, 1.3, 1.1, 0.9][Math.min(d, 3)] : isChanged[i] ? 1.4 : 0.95, ring: isChanged[i],
            size: size === undefined ? undefined : isChanged[i] ? Math.max(size * 1.8, 7) : size };
        });
        view.light(reach ? Array.from(reach.order) : changedOn ? here.concat(importers) : null);
        const tree = [];
        if (reach) for (const i of reach.order) if (reach.via[i] >= 0) tree.push(k.linkEdge + reach.via[i]);
        view.mark(tree, RAMP[1]);
      }
      last = { reach: reach, starts: starts, here: here, importers: importers };
      panels();
      if (mine()) k.onChange();
    }
    // The Impact panel follows every choice; the Changed panel only what changed (the answer,
    // its error, or the button), so a choice does not rebuild a list of every changed file.
    // A status line (not shown) announces what the overlays found; it lives in the drawing box,
    // which the full window keeps rendered when the lists are closed (G3 of the fourth audit).
    const status = el('p', { class: 'gstatus', role: 'status' }), impactBox = el('div'), changedBox = el('div');
    k.canvas.append(status);
    k.box.replaceChildren(impactBox, changedBox);
    let changedFrom;
    function panels() {
      const { reach, starts } = last, say = [];
      if (impact) {
        let n = 0;
        if (reach) for (const i of reach.order) if (reach.dist[i] > 0) n++;
        say.push(!starts.length ? 'Impact: nothing to start from' : 'Impact: ' + plural(n, 'file') + (dir === 'users' ? ' depend on ' : ' needed by ') + (k.from() || plural(starts.length, 'changed file')));
      }
      if (changedOn) say.push(changedError ? 'What changed: ' + changedError : !changed ? 'Asking what changed…' : plural(changed.length, 'changed file'));
      if (status.textContent !== say.join('; ')) status.textContent = say.join('; ');
      impactBox.replaceChildren(...impactPanel());
      const from = changedOn ? changedError || changed || 'asking' : null;
      if (from !== changedFrom) { changedFrom = from; changedBox.replaceChildren(...changedPanel()); }
    }
    function impactPanel() {
      const { reach, starts } = last, out = [];
      if (impact) {
        if (!starts.length) out.push(panel('Impact', null, sentence(k.from() ? k.from() + ' has no file here, so the impact has nothing to start from.' : k.none)));
        else {
          const count = [0, 0, 0, 0];
          for (const i of reach.order) count[Math.min(reach.dist[i], 3)]++;
          const rest = Array.from(reach.order).filter((i) => reach.dist[i] > 0);
          const tests = rest.filter((i) => k.files[i].kind === 'test'), others = rest.filter((i) => k.files[i].kind !== 'test');
          const shown = tests.concat(others).slice(0, CUT);
          const from = k.from() || plural(starts.length, 'changed file');
          out.push(panel('Impact (' + num(rest.length) + ')', null, el('div', { class: 'panel-body' },
            el('p', { class: 'secondary', text: (dir === 'users' ? 'What depends on ' + from : 'What ' + from + ' depends on') + ': ' +
              [0, 1, 2, 3].map((d) => num(count[d]) + ' ' + hops(d)).join(' · ') + '; tests first' }),
            rest.length ? null : el('p', { class: 'muted', text: 'nothing' })),
          rest.length ? glist(shown.map((i) => fileEntry(i, hops(reach.dist[i]) + ' · ' + k.files[i].kind + (k.files[i].where ? ' · ' + k.files[i].where : '')))) : null,
          pageMore(shown.length, rest.length, 'files'),
          el('p', { class: 'panel-foot small', text: 'File level, through resolved imports only: dynamic forms Beacon does not resolve and external packages are not followed' +
            (k.cut ? '; ' + k.cut : '.') })));
        }
      }
      return out;
    }
    function changedPanel() {
      const { importers } = last, out = [];
      if (changedOn) {
        const body = [];
        if (changedError) body.push(el('p', { class: 'error', text: changedError }));
        else if (!changed) body.push(sentence('Asking what changed…'));
        else if (!changed.length) body.push(sentence('Nothing changed against HEAD.'));
        else {
          for (const kind of ['modified', 'added', 'deleted']) {
            const list = changed.filter((x) => x.change === kind);
            if (!list.length) continue;
            body.push(el('h3', { class: 'gsub', text: kind + ' (' + num(list.length) + ')' }), glist(list.slice(0, CUT).map((x) => {
              const code = x.kind === 'code' || x.kind === 'test', inScene = byPath.has(x.path);
              const why = x.change === 'deleted' ? x.kind + ', deleted' : !code ? x.kind + ', not drawn' : inScene ? x.kind : x.kind + ', not drawn here';
              return [code && x.change !== 'deleted' ? open(x.path, () => ctx.go('file', x.path)) : el('span', { class: 'mono', text: x.path }), meta(why)];
            })), pageMore(Math.min(CUT, list.length), list.length, 'files'));
          }
          const tests = importers.filter((i) => k.files[i].kind === 'test'), rest = importers.filter((i) => k.files[i].kind !== 'test');
          body.push(el('h3', { class: 'gsub', text: 'Tests that import a changed file (' + tests.length + ')' }),
            tests.length ? glist(tests.slice(0, CUT).map((i) => fileEntry(i, 'test' + (k.files[i].where ? ' · ' + k.files[i].where : '')))) : el('p', { class: 'muted', text: 'none' }),
            pageMore(Math.min(CUT, tests.length), tests.length, 'tests'),
            el('h3', { class: 'gsub', text: 'Other files that import one (' + rest.length + ')' }),
            rest.length ? glist(rest.slice(0, CUT).map((i) => fileEntry(i, k.files[i].kind + (k.files[i].where ? ' · ' + k.files[i].where : '')))) : el('p', { class: 'muted', text: 'none' }),
            pageMore(Math.min(CUT, rest.length), rest.length, 'files'));
        }
        out.push(panel('Changed' + (changed ? ' (' + num(changed.length) + ')' : ''), null, el('div', { class: 'panel-body' }, ...body)));
      }
      return out;
    }
    async function ask() {
      const n = ++asked;
      changed = null;
      changedError = null;
      apply();
      try {
        const r = await api('graph.changed', { repo: k.repo });
        if (n !== asked || !mine()) return;
        changed = r.files;
      } catch (e) {
        if (n !== asked || !mine()) return;
        changedError = e.message;
      }
      apply();
    }
    bImpact.addEventListener('click', () => { impact = impact ? null : dir; apply(); });
    bDir.addEventListener('click', () => { dir = dir === 'users' ? 'needs' : 'users'; if (impact) impact = dir; apply(); });
    bChanged.addEventListener('click', () => { changedOn = !changedOn; if (changedOn) ask(); else apply(); });
    bRefresh.addEventListener('click', () => ask());
    // What changed is asked again when the browser tab is shown again; never by polling. The
    // listener goes with the view: every move inside the page is a hashchange.
    const stop = new AbortController();
    document.addEventListener('visibilitychange', () => { if (!document.hidden && changedOn) ask(); }, { signal: stop.signal });
    window.addEventListener('hashchange', () => stop.abort(), { signal: stop.signal });
    if (changedOn) ask();
    return { apply: apply, state: () => ({ impact: impact, changed: changedOn ? '1' : null }) };
  }

  function showMap(ctx, v, params) {
    ctx.crumbs([], true);
    const ms = v.modules, files = v.files, F = files.length, L = v.links.length / 2;
    const look = moduleLook(ms, v.edges);
    const at = new Map(ms.map((m, i) => [m.name, i]));
    const byPath = new Map(files.map((f, i) => [f.path, i]));
    const rows = linkRows(F, v.links);
    const loose = files.some((f) => f.module === null);
    const groupOf = (i) => (files[i].module === null ? ms.length : files[i].module);
    const members = range(ms.length + (loose ? 1 : 0)).map(() => []);
    files.forEach((f, i) => members[groupOf(i)].push(i));
    const mname = (g) => (g < ms.length ? ms[g].name : 'no module');
    const c = canvas('Map of the repo in 3D: ' + plural(ms.length, 'module') + ' as shells holding ' + plural(F, 'file') + '; the lists beside it have the same content');
    const detail = el('div', {}), links = el('div', {}), box = el('div', {});
    const totals = pinCard('The whole view', 'Map', el('p', { class: 'secondary', text: plural(ms.length, 'module') + ' · ' + plural(F, 'code or test file') + ' · ' + plural(L, 'import link') }),
      v.more ? note(num(v.more) + ' more files are not on the map or in its counts (the daemon lists the ' + num(F) + ' most connected).') : null);
    const moduleList = ms.length ? listSection(c, { title: 'Modules', items: moduleItems(ms, v.edges, (i) => chooseModule(i, true)), sorts: [BY_IMPORTED, BY_NAME, BY_SYMBOLS] })
      : panel('Modules', null, sentence('This repo has no modules (no profile with a module adapter), so the map is one cloud of files.'));
    columns(ctx.body, drawing(c, [], null), side([totals, detail], links, box, moduleList));
    let chosen = null, kit = null;
    const built = mapScene(v, { look, members, groupOf, choose: (g) => chooseModule(g), chooseFile: (i) => chooseFile(i), go: ctx.go, unchoose: () => unchoose() });
    const m3 = mount(c, () => built, { flip: redraw });
    const syncAddress = () => history.replaceState(null, '', address(ctx.repo, 'map', chosen ? (chosen.kind === 'module' ? mname(chosen.i) : files[chosen.i].path) : '', kit ? kit.state() : {}));
    kit = overlayKit(ctx, {
      repo: ctx.repo, files: files.map((f) => ({ path: f.path, kind: f.kind, where: f.module === null ? 'no module' : 'module ' + ms[f.module].name })),
      rows: rows, colors: built.colors, linkEdge: built.linkEdge, view: m3.view, canvas: c.node, box: box, keys: () => built.keys, stats: built.scene.stats, sizes: () => built.sizes,
      impact: params.get('impact'), changed: params.get('changed') === '1', onChange: () => syncAddress(),
      starts: (here) => (chosen ? (chosen.kind === 'module' ? members[chosen.i] : [chosen.i]) : here),
      from: () => (chosen ? (chosen.kind === 'file' ? base(files[chosen.i].path) : chosen.i < ms.length ? 'module ' + mname(chosen.i) : 'the files in no module') : null),
      none: 'Choose a file or a module on the map, or turn on Changed, to see what it touches.',
      cut: v.more ? 'and only among the ' + num(F) + ' files on the map.' : null,
    });

    const fileWords = (f) => f.kind + ' · ' + plural(f.symbols, 'symbol') + ' · imported by ' + num(f.in) + ' · imports ' + num(f.out);
    function chooseModule(g, fly) {
      chosen = { kind: 'module', i: g };
      m3.choose(F + g, fly ? built.radius[g] * 3.2 : undefined);
      const m = g < ms.length ? ms[g] : null;
      detail.replaceChildren(m ? moduleCard(ctx, m, figures(m) + ' · ' + plural(members[g].length, 'file') + ' on the map')
        : pinCard('Module', mname(g), el('p', { class: 'secondary', text: plural(members[g].length, 'file') + ' in no module on the map' })));
      links.replaceChildren(...(m ? moduleLinks(c, v.edges.filter((e) => e.from === m.name), v.edges.filter((e) => e.to === m.name), look, (name) => chooseModule(at.get(name), true)) : []));
      kit.apply();
    }
    function chooseFile(i, fly) {
      chosen = { kind: 'file', i: i };
      const f = files[i];
      m3.choose(i, fly ? Math.max(250, built.radius[groupOf(i)] * 4.5) : undefined);
      detail.replaceChildren(pinCard('File', base(f.path),
        el('p', { class: 'path', text: f.path }),
        el('p', { class: 'secondary', text: (f.module === null ? 'in no module' : 'module ' + ms[f.module].name) + ' · ' + fileWords(f) }),
        el('div', { class: 'row' }, el('button', { type: 'button', class: 'primary', text: 'Open file', onclick: () => ctx.go('file', f.path) }))));
      links.replaceChildren();
      kit.apply();
    }
    function unchoose() {
      chosen = null;
      detail.replaceChildren(sentence('Choose a module or a file on the map or in the list to see its figures; Impact then lights what depends on it.'));
      links.replaceChildren();
      kit.apply();
    }
    // Search on the map flies to a file instead of leaving the map.
    mapFind = (lvl, t) => {
      if (lvl !== 'file' || !byPath.has(t) || !c.node.isConnected) return false;
      chooseFile(byPath.get(t), true);
      return true;
    };
    const target = params.get('target') || '';
    if (target && at.has(target)) chooseModule(at.get(target));
    else if (target === 'no module' && loose) chooseModule(ms.length);
    else if (target && byPath.has(target)) chooseFile(byPath.get(target));
    else unchoose();
  }

  // The map's scene: modules placed as on the module graph, each a shell whose radius grows with
  // the cube root of its files (so density is about equal), never intersecting; its files inside,
  // the most connected near the middle, nudged towards the files they import.
  function mapScene(v, o) {
    const t0 = performance.now();
    const ms = v.modules, files = v.files, F = files.length, G = o.members.length;
    const R = o.members.map((list) => 10 + 13 * Math.cbrt(Math.max(1, list.length)));
    const medges = v.edges.map((e) => ({ a: ms.findIndex((m) => m.name === e.from), b: ms.findIndex((m) => m.name === e.to), imports: e.imports, e: e }))
      .filter((e) => e.a >= 0 && e.b >= 0);
    const sorted = R.slice().sort((a, b) => a - b), k = Math.max(100, 2.1 * sorted[sorted.length >> 1] + 20);
    const { pos, lone, ringR, ground } = placeModules(G, medges, R, k, 18);
    const p = new Float32Array(F * 3), home = new Float32Array(F * 3);
    o.members.forEach((list, g) => {
      const n = list.length, c = pos[g];
      // The distance from the middle follows the order (most connected first); the direction
      // follows the same order scrambled by a step prime to n, so the two do not go together.
      const step = [7919, 7907, 7901].find((x) => n % x !== 0);
      list.forEach((i, q) => {
        const w = (q * step) % n, y = n === 1 ? 0 : 1 - 2 * (w + 0.5) / n, s = Math.sqrt(1 - y * y), a = w * 2.399963, d = R[g] * 0.86 * Math.pow((q + 0.5) / n, 0.42);
        home[i * 3] = c[0] + d * s * Math.cos(a); home[i * 3 + 1] = c[1] + d * y; home[i * 3 + 2] = c[2] + d * s * Math.sin(a);
      });
      // The files as a whole around the middle of the shell: one file, or a few, would sit to a side.
      for (let d = 0; d < 3; d++) {
        const off = mean(list.map((i) => home[i * 3 + d])) - c[d];
        list.forEach((i) => { home[i * 3 + d] -= off; });
      }
    });
    p.set(home);
    // A few relaxation steps over the links inside each module: each file moves part of the way
    // to the middle of the files it shares links with, then is kept inside its shell.
    const sum = new Float32Array(F * 3), cnt = new Int32Array(F), links = v.links;
    for (let step = 0; step < 3; step++) {
      sum.fill(0); cnt.fill(0);
      for (let q = 0; q < links.length; q += 2) {
        const a = links[q], b = links[q + 1];
        if (o.groupOf(a) !== o.groupOf(b)) continue;
        for (let d = 0; d < 3; d++) { sum[a * 3 + d] += p[b * 3 + d]; sum[b * 3 + d] += p[a * 3 + d]; }
        cnt[a]++; cnt[b]++;
      }
      for (let i = 0; i < F; i++) {
        if (!cnt[i]) continue;
        const g = o.groupOf(i), c = pos[g];
        for (let d = 0; d < 3; d++) p[i * 3 + d] = home[i * 3 + d] * 0.8 + sum[i * 3 + d] / cnt[i] * 0.2;
        const dx = p[i * 3] - c[0], dy = p[i * 3 + 1] - c[1], dz = p[i * 3 + 2] - c[2], len = Math.hypot(dx, dy, dz), lim = R[g] * 0.9;
        if (len > lim) { const f = lim / len; p[i * 3] = c[0] + dx * f; p[i * 3 + 1] = c[1] + dy * f; p[i * 3 + 2] = c[2] + dz * f; }
      }
    }
    const layoutMs = performance.now() - t0;
    const colors = files.map((f) => FILE_COLORS[f.kind] || GREY);
    const top = new Set();
    o.members.forEach((list) => list.slice(0, 5).forEach((i) => top.add(i)));
    const nodes = files.map((f, i) => {
      const g = o.groupOf(i);
      return { x: p[i * 3], y: p[i * 3 + 1], z: p[i * 3 + 2], r: Math.min(7, 2.4 + 0.95 * Math.log2(1 + f.in + f.out)), color: colors[i], bright: 0.95,
        label: clip(base(f.path), 32), rank: 1e6 - f.in - f.out, quiet: true, pin: top.has(i), near: top.has(i) ? R[g] * 2.4 + 80 : undefined,
        title: fileTitle(f, f.module === null ? 'in no module' : 'module ' + ms[f.module].name),
        aria: 'file ' + f.path + ', imported by ' + f.in + ', imports ' + f.out, choose: () => o.chooseFile(i), open: () => o.go('file', f.path), key: 'f:' + f.path };
    });
    const groups = o.members.map((list, g) => {
      const m = g < ms.length ? ms[g] : null, c = pos[g];
      nodes.push({ x: c[0], y: c[1], z: c[2], r: 0, rank: -1e6 - list.length,
        title: m ? m.name + '\n' + figures(m) + '\n' + plural(list.length, 'file') + ' on the map' : 'no module\n' + plural(list.length, 'file') + ' in no module on the map',
        aria: m ? 'module ' + m.name + ', ' + figures(m) : 'files in no module', dive: R[g] * 0.9, key: m ? 'm:' + m.name : undefined,
        choose: () => o.choose(g), open: m ? () => o.go('module', m.name) : () => o.choose(g) });
      return { x: c[0], y: c[1], z: c[2], r: R[g], color: m ? o.look.color(m.kind) : GREY, label: m ? clip(m.name, 26) : 'no module', hub: F + g, members: list };
    });
    const edges = medges.map((x) => ({ a: F + x.a, b: F + x.b, ra: R[x.a], rb: R[x.b] + 1, always: true, kind: o.look.line(x.e),
      w: x.imports > 0 ? Math.min(2.6, 1 + 0.35 * Math.log2(x.imports)) : 1 }));
    const linkEdge = edges.length;
    for (let q = 0; q < links.length; q += 2) edges.push({ a: links[q], b: links[q + 1], w: 1 });
    const loneMods = lone.filter((g) => g < ms.length);
    const marks = loneMods.length ? [{ x: 0, y: ground - Math.max(...loneMods.map((g) => R[g])) - 14, z: ringR, text: 'no import to or from another module (' + loneMods.length + ')' }] : [];
    const legend = ms.length ? kindKeys(o.look.kinds, o.look.color, ms.some((m) => !m.kind)) : [];
    legend.push(legendKey(FILE_COLORS.code, 'code file'), legendKey(FILE_COLORS.test, 'test file'),
      lineKey('', 'module imports; width by count, pulses run to the module needed'));
    if (o.look.needs) legend.push(lineKey('undeclared', 'not declared in the profile'), lineKey('unused', 'declared, no import'));
    legend.push(textKey('file links: those of the file under the pointer or chosen'));
    const keys = overlayKeys();
    return {
      scene: { label: 'Map of the repo in 3D: ' + plural(ms.length, 'module') + ' as shells holding ' + plural(F, 'file') + '; the lists beside it have the same content',
        nodes: nodes, edges: edges, groups: groups, marks: marks, labels: 0, edgeMode: 'focus', stepChooses: true, onClear: o.unchoose,
        edgeQuiet: 0.45, stats: { files: F, links: links.length / 2, layout_ms: Math.round(layoutMs * 10) / 10 } },
      legend: legend.concat(keys.ramp, [keys.changed]),
      note: 'Each module is a shell holding its files as points; size grows with a file\'s imports in and out. Modules others need sit low. ' +
        'A click on a shell or its name chooses the module, a double click or Enter opens it; a click on a point chooses the file, a double click or Enter opens it. ' +
        'Impact lights what depends on the chosen thing, Changed what the working tree changed. Drag to turn, right-drag or Shift-drag to pan, the wheel zooms; ] and [ step through, 0 fits, F fills the window.',
      keys: keys, colors: colors, radius: R, linkEdge: linkEdge, sizes: nodes.slice(0, F).map((d) => d.r),
    };
  }

  // ---- the levels in 3D: scenes for graph3d.js from the same answers ----
  // Sizes and colours mean what they mean in 2D; the titles are the 2D <title> texts.
  const STEEL = '#9aabbe', LINK = '#5d7088';

  // Level 1: a force layout over the module edges, each module pulled to its height by
  // dependency (what is needed low); the modules with no edge on a ring around it on the ground.
  // Modules placed as the module graph places them: those with an edge by forces, each pulled to
  // its height by dependency; those with none on a ring on the ground around them. `edges`
  // [{a, b, imports}], `r` the radius each needs, `k` the spring length. Returns {pos, lone,
  // ringR, ground}.
  // The forces are kept for the last module graph laid out. Above 300 linked modules (where the
  // layout takes a good part of a second) they are worked out once at the spring length 120 and
  // shared by the map and the module graph, each scaling them to its `k` (the layout scales with
  // it, all but a constant in the step); smaller graphs are laid out at each level's own `k`, so
  // their pictures stay exactly as they were. Each level then pushes its own spheres apart.
  let forced = { key: null, pos: null };
  const FORCE_K = 120;
  function placeModules(n, edges, r, k, gap) {
    const { linked, lone } = linkedModules(n, edges);
    const at = new Map(linked.map((v, j) => [v, j]));
    const pos = [];
    const local = edges.map((x) => ({ a: at.get(x.a), b: at.get(x.b), w: x.imports > 0 ? 1 : 0.4 }));
    const K = linked.length > 300 ? FORCE_K : k;
    const key = K + ':' + linked.length + ':' + local.map((e) => e.a + ',' + e.b + ',' + e.w).join(';');
    if (forced.key !== key) {
      const lift = heights(linked.length, local.filter((e) => e.w === 1), K * 0.7 * Math.sqrt(linked.length));
      forced = { key: key, pos: G3.force(linked.length, local, null, { k: K, pull: 0.022, hubs: 0.35, heights: lift, lift: 0.3 }) };
    }
    const f = k / K;
    forced.pos.forEach((p, j) => { pos[linked[j]] = [p[0] * f, p[1] * f, p[2] * f]; });
    G3.separate(linked.map((i) => pos[i]), linked.map((i) => r[i]), gap);
    // Around where most of the modules stand, not around the farthest one.
    const spread = linked.map((i) => Math.hypot(pos[i][0], pos[i][2]) + r[i]).sort((x, y) => x - y);
    const inner = spread.length ? spread[Math.floor(spread.length * 0.8)] : 0;
    const ringR = Math.max(inner * 1.2 + 40, lone.reduce((a, i) => a + 2 * r[i] + gap, 0) / (2 * Math.PI), lone.length ? Math.max(...lone.map((i) => r[i])) * 2 : 0);
    // On the ground: a module with no edge needs nothing and nothing needs it.
    const ground = linked.length ? Math.min(...linked.map((i) => pos[i][1])) : 0;
    G3.ring(lone.length, ringR, ground).forEach((p, j) => { pos[lone[j]] = p; });
    if (lone.length > 1) G3.separate(lone.map((i) => pos[i]), lone.map((i) => r[i]), gap);
    return { pos: pos, lone: lone, ringR: ringR, ground: ground };
  }

  function modules3d(ms, edges, o) {
    const r = ms.map((m) => 4.5 + 2.7 * Math.log2(1 + m.files));
    const { pos, lone, ringR, ground } = placeModules(ms.length, edges.map((x) => ({ a: x.a, b: x.b, imports: x.e.imports })), r, 120, 24);
    const deg = ms.map((m, i) => o.deps(i).length + o.users(i).length);
    const nodes = ms.map((m, i) => ({
      x: pos[i][0], y: pos[i][1], z: pos[i][2], r: r[i], color: o.look.color(m.kind), label: clip(m.name, 26), rank: -(deg[i] * 1000 + m.files),
      title: m.name + '\n' + figures(m) + '\ndepends on ' + plural(o.deps(i).length, 'module') + ', used by ' + plural(o.users(i).length, 'module'),
      aria: 'module ' + m.name + ', ' + figures(m), choose: () => o.choose(i), open: () => o.go(m.name), key: 'm:' + m.name,
    }));
    const lines = edges.map(({ a, b, e }) => ({ a: a, b: b, w: e.imports > 0 ? Math.min(6, 1 + 0.8 * Math.log2(e.imports)) : 1,
      kind: o.look.line(e) }));
    const loneText = 'no import to or from another module (' + lone.length + ')';
    const legend = kindKeys(o.look.kinds, o.look.color, ms.some((m) => !m.kind));
    legend.push(lineKey('', 'imports; width by count, pulses run to the module needed'));
    if (o.look.needs) legend.push(lineKey('undeclared', 'not declared in the profile'), lineKey('unused', 'declared, no import'));
    if (lone.length) legend.push(textKey('outer ring: ' + loneText));
    return {
      scene: {
        label: 'Module graph in 3D: ' + ms.length + ' modules, ' + edges.length + ' edges; the lists beside it have the same content',
        nodes: nodes, edges: lines, stepChooses: true, onClear: o.unchoose,
        marks: lone.length ? [{ x: 0, y: ground - Math.max(...lone.map((i) => r[i])) - 14, z: ringR, text: loneText }] : [],
      },
      legend: legend,
      note: 'Arrows run from the module that imports to the module it needs, and pulses travel the same way. Modules others need sit low, ' +
        'the modules that need them above; sphere size grows with the code file count. A click or Space chooses a module, a double click or Enter opens it. ' +
        'Drag to turn, right-drag or Shift-drag to pan, the wheel zooms; ] and [ step through the modules, 0 fits, F fills the window.',
    };
  }

  // Level 2: the module's files by forces, the files with no import among them on a shell, the
  // other modules as large dim spheres: those importing this one on the left, those it imports
  // on the right, joined to the near side of the files.
  function module3d(v, name, ctx, onChoice) {
    const files = v.files, n = files.length;
    const r = files.map((f) => Math.min(13, 3.5 + 1.7 * Math.log2(1 + f.in + f.out)));
    // Groups of files that import each other, largest first; files with no import among them.
    const { groups: comps, lone, deg } = components(n, v.edges.map(([a, b]) => ({ a: a, b: b })));
    for (const i of lone) r[i] = Math.min(r[i], 8);
    // A group by forces. Springs at a hub are weakened, so a barrel imported by most files does
    // not pull them all into a ball; then the spheres are pushed apart.
    const layout = (ids) => {
      const at = new Map(ids.map((x, k) => [x, k]));
      const local = v.edges.filter(([a]) => at.has(a)).map(([a, b]) => ({ a: at.get(a), b: at.get(b), w: Math.min(1, 2 / Math.sqrt(Math.max(deg[a], deg[b]))) }));
      return G3.force(ids.length, local, ids.map((x) => r[x]), { k: 38, pull: 0.06, gap: 8, hubs: 0.12 });
    };
    const pos = [];
    const main = comps.length ? comps[0] : [];
    layout(main).forEach((p, k) => { pos[main[k]] = p; });
    // The main group's radius where nearly all of its files are, not at the farthest one.
    const reachOf = (ids) => { const d = ids.map((x) => Math.hypot(pos[x][0], pos[x][1], pos[x][2]) + r[x]).sort((a, b) => a - b); return d.length ? d[Math.floor((d.length - 1) * 0.92)] : 0; };
    const core = reachOf(main);
    // The other groups and the files with no import among these, each laid out on its own,
    // on a shell just outside the main group, so nothing is flung far away.
    const items = comps.slice(1).map((ids) => {
      const p = layout(ids), cx = mean(p.map((q) => q[0])), cy = mean(p.map((q) => q[1])), cz = mean(p.map((q) => q[2]));
      const local = p.map((q) => [q[0] - cx, q[1] - cy, q[2] - cz]);
      return { ids: ids, local: local, r: Math.max(...local.map((q, k) => Math.hypot(q[0], q[1], q[2]) + r[ids[k]])) };
    }).concat(lone.map((x) => ({ ids: [x], local: [[0, 0, 0]], r: r[x] })));
    let outerR = core;
    if (items.length) {
      const big = Math.max(...items.map((it) => it.r));
      const area = items.reduce((a, it) => a + Math.pow(2 * it.r + 10, 2), 0);
      const shell = Math.max(core + big + 24, Math.sqrt(area / (4 * Math.PI)) * 1.1);
      const centres = G3.sphere(items.length, shell);
      G3.separate(centres, items.map((it) => it.r + 4), 6);
      items.forEach((it, k) => it.ids.forEach((x, q) => { pos[x] = [centres[k][0] + it.local[q][0], centres[k][1] + it.local[q][1], centres[k][2] + it.local[q][2]]; }));
      outerR = shell + big;
    }
    const shellR = outerR;
    const nodes = files.map((f, i) => {
      const go = () => ctx.go('file', f.path);
      return { x: pos[i][0], y: pos[i][1], z: pos[i][2], r: r[i], color: FILE_COLORS[f.kind] || GREY, label: clip(base(f.path), 28),
        rank: deg[i] ? -deg[i] : undefined,
        title: fileTitle(f),
        aria: 'file ' + f.path + ', imported by ' + f.in + ', imports ' + f.out, choose: go, open: go, key: 'f:' + f.path };
    });
    const lines = v.edges.map(([a, b]) => ({ a: a, b: b, w: 1 }));
    const sides = outsideSides(v.outside);
    // The other modules just outside the files, their size against the files', their lines thin
    // and quiet to the cluster's edge, one per module.
    const modR = (o) => Math.min(17, 10 + 1.1 * Math.log2(1 + o.in + o.out));
    const reach = outerR + 28 + Math.max(10, ...v.outside.map(modR));
    const marks = [];
    sides.forEach((list, s) => {
      if (!list.length) return;
      const sign = s === 0 ? -1 : 1;
      // A point at the files' near side where the side's lines meet.
      const hub = nodes.length;
      nodes.push({ x: sign * core * 0.9, y: 0, z: 0, r: 0 });
      const spots = cap(list.length, reach, sign, 1.1);
      G3.separate(spots, list.map((o) => modR(o) + 6), 4);
      spots.forEach((p, k) => {
        const o = list[k], j = nodes.length;
        const words = outsideWords(o, name);
        const go = o.module ? () => ctx.go('module', o.module) : null;
        nodes.push({ x: p[0], y: p[1], z: p[2], r: modR(o), color: STEEL, bright: 0.8,
          label: clip(o.module || '(no module)', 24), sub: 'in ' + num(o.in) + ' · out ' + num(o.out), rank: 1e6 - o.in - o.out, pin: true,
          title: words, aria: o.module ? 'module ' + o.module + ', ' + words : words, choose: go, open: go, key: o.module ? 'm:' + o.module : undefined });
        const w = (x) => Math.min(2.2, 1 + 0.25 * Math.log2(1 + x));
        lines.push(s === 0 ? { a: j, b: hub, w: w(o.in), kind: 'calm', color: LINK } : { a: hub, b: j, w: w(o.out), kind: 'calm', color: LINK });
      });
      const top = Math.max(...spots.map((q) => q[1])) + 30;
      marks.push({ x: sign * Math.max(...spots.map((q) => Math.abs(q[0]))), y: top, z: 0, text: s === 0 ? 'modules importing it' : 'modules it imports' });
    });
    if (lone.length) marks.push({ x: 0, y: -shellR - 12, z: 0, text: 'outer shell: groups apart and ' + plural(lone.length, 'file') + ' with no import among these' });
    const legend = [legendKey(FILE_COLORS.code, 'code file'), legendKey(FILE_COLORS.test, 'test file'), legendKey(STEEL, 'other module'),
      lineKey('', 'imports; pulses run to the file needed')];
    if (items.length) legend.push(textKey('outer shell: groups that do not import the rest, and files with no import among these'));
    const keys = overlayKeys();
    return {
      scene: { label: 'Files of module ' + name + ' in 3D and the modules around it; the lists beside it have the same content',
        nodes: nodes, edges: lines, marks: marks, labels: 12, angle: [0.18, 0.2], fit: range(nodes.length), onChoice: onChoice },
      legend: legend.concat(keys.ramp, [keys.changed]), keys: keys, sizes: nodes.slice(0, n).map((d) => d.r),
      note: 'Sphere size grows with a file\'s imports in and out; names are shown for the 12 files with most imports and for the one under the pointer. ' +
        'The large dim spheres are the other modules: on the left those importing this one, on the right those it imports. ' +
        'A click or Enter opens a file or a module. Drag to turn, right-drag or Shift-drag to pan, the wheel zooms; ] and [ step through, 0 fits, F fills the window.',
    };
  }

  // Level 3: the file in the middle, its symbols on rings around it, the files importing it in a
  // fan on the left and the files it imports on the right.
  function file3d(v, ctx) {
    const nodes = [{ x: 0, y: 0, z: 0, r: 15, color: PALETTE[2], label: clip(base(v.path), 40), sub: v.kind + ' · ' + plural(v.lines, 'line'), rank: -1e9,
      title: v.path + '\n' + (v.module ? 'module ' + v.module + ' · ' : '') + v.kind + ' · ' + plural(v.lines, 'line') + ' · ' + plural(v.symbols_total, 'symbol') }];
    // Sizes are capped and every symbol gets a slot of the largest size, so neighbours never meet.
    const MAXR = 8, SLOT = 2 * MAXR + 10;
    const sr = v.symbols.map((s) => Math.min(MAXR, 3 + 1.1 * Math.log2(1 + s.uses + s.used_by)));
    // Rings from the inside out in the plane facing the opening view, each holding as many
    // symbols as its length has slots, each turned half a slot from the last, orbits drawn.
    let k = 0, ringR = 15 + MAXR + 26, outer = 30, ring = 0;
    const loops = [];
    while (k < v.symbols.length) {
      const room = Math.max(6, Math.floor(2 * Math.PI * ringR / SLOT));
      const part = v.symbols.slice(k, k + room), z = ring % 2 ? 6 : -6, R = ringR, turn = ring * Math.PI / room;
      loops.push(range(96).map((q) => [R * Math.cos(q / 96 * 2 * Math.PI), R * Math.sin(q / 96 * 2 * Math.PI), z]));
      part.forEach((sym, q) => {
        const a = Math.PI / 2 + turn + 2 * Math.PI * q / part.length, i = k + q, go = () => ctx.go('symbol', sym.target);
        const words = symName(sym) + ': ' + sym.kind + ', ' + lines(sym) + (sym.exported ? ', exported' : '') + '; uses ' + num(sym.uses) + ', used by ' + num(sym.used_by);
        nodes.push({ x: R * Math.cos(a), y: R * Math.sin(a), z: z, r: sr[i], color: sym.exported ? PALETTE[1] : PALETTE[0], label: clip(symName(sym), 22),
          rank: -1000 - sym.uses - sym.used_by, title: words, aria: 'symbol ' + words, choose: go, open: go, key: 's:' + sym.target });
      });
      outer = ringR;
      k += part.length;
      ringR += SLOT + 6;
      ring++;
    }
    // The files importing it on the left, those it imports on the right: a fan for a few, a
    // compact cloud for many, with thin quiet lines.
    const lines3 = [], marks = [];
    [[v.importers, v.importers_total, -1], [v.imports, v.imports_total, 1]].forEach(([list, total, sign]) => {
      const many = list.length > 12, cloudR = 11.5 * Math.cbrt(list.length);
      const reach = many ? outer + 70 + cloudR : outer + 90;
      const dirs = G3.sphere(list.length, 1);
      const spots = many ? dirs.map((q, j) => { const d = cloudR * Math.cbrt((j + 0.5) / list.length); return [sign * reach + q[0] * d, q[1] * d, q[2] * d]; }) : cap(list.length, reach, sign);
      spots.forEach((p, j) => {
        const f = list[j], i = nodes.length, go = () => ctx.go('file', f.path);
        nodes.push({ x: p[0], y: p[1], z: p[2], r: many ? 5 : 7, color: STEEL, label: clip(base(f.path), 28), sub: f.module || undefined, rank: 0,
          title: f.path + (f.module ? '\nmodule ' + f.module : ''), aria: 'file ' + f.path, choose: go, open: go, key: 'f:' + f.path });
        lines3.push(sign < 0 ? { a: i, b: 0, w: many ? 1 : 1.5, kind: many ? 'calm' : 'solid' } : { a: 0, b: i, w: many ? 1 : 1.5, kind: many ? 'calm' : 'solid' });
      });
      const more = total > list.length ? ', ' + num(total - list.length) + ' more in the list' : '';
      const at = list.length ? sign * reach : sign * (outer + 40);
      marks.push({ x: at, y: -(many ? cloudR + 22 : list.length ? reach * 0.5 : 0), z: 0, text: (sign < 0 ? 'imported by (' : 'imports (') + num(total) + more + ')' });
    });
    return {
      scene: { label: 'File ' + v.path + ' in 3D with its symbols, the files that import it and the files it imports; the lists beside it have the same content',
        nodes: nodes, edges: lines3, marks: marks, loops: loops, labels: v.symbols.length > 16 ? 10 : 24, angle: [0.18, 0.2] },
      legend: [legendKey(PALETTE[2], 'the file'), legendKey(PALETTE[1], 'exported symbol'), legendKey(PALETTE[0], 'other symbol'), legendKey(STEEL, 'file'),
        lineKey('', 'imports'), textKey('symbol size: uses and users')],
      note: 'The file in the middle with its symbols on rings around it; on the left the files that import it, on the right the files it imports. ' +
        'A click or Enter opens a symbol, or recentres on a file. Drag to turn, right-drag or Shift-drag to pan, the wheel zooms; ] and [ step through, 0 fits, F fills the window.',
    };
  }

  // Level 4: the symbol in the middle, what uses it on the left and what it uses on the right,
  // several from one file inside a shell named after the file.
  function symbol3d(v, ctx) {
    const s = v.symbol;
    const nodes = [{ x: 0, y: 0, z: 0, r: 14, color: PALETTE[2], label: clip(symName(s), 40), sub: s.kind + (s.name === null ? '' : ' · ' + lines(s)), rank: -1e9,
      title: symName(s) + '\n' + s.kind + (s.exported ? ', exported' : '') + (s.name === null ? '' : ' · ' + lines(s)) + (s.module ? ' · module ' + s.module : '') + '\n' + s.path }];
    const lines4 = [], groups = [], marks = [];
    [[v.used_by, v.used_by_total, -1], [v.uses, v.uses_total, 1]].forEach(([list, total, sign]) => {
      const files = byFile(list);
      const reach = 120 + 16 * Math.sqrt(list.length);
      const size = files.map((grp) => (grp.nodes.length > 1 ? 9 + 7 * Math.sqrt(grp.nodes.length) : 0));
      const centres = cap(files.length, reach, sign);
      G3.separate(centres, size.map((x) => x + 18), 8);
      centres.forEach((p, g) => {
        const grp = files[g], many = grp.nodes.length > 1;
        const gr = size[g];
        const spots = many ? G3.sphere(grp.nodes.length, gr, p) : [p];
        // Their middle at the shell's: two symbols would sit to a side (G11 of the fourth audit).
        if (many) for (let d = 0; d < 3; d++) { const off = mean(spots.map((q) => q[d])) - p[d]; spots.forEach((q) => { q[d] -= off; }); }
        if (many) groups.push({ x: p[0], y: p[1], z: p[2], r: gr + 10, color: STEEL, label: clip(base(grp.path), 28) });
        grp.nodes.forEach((x, j) => {
          const i = nodes.length, go = () => ctx.go('symbol', x.target);
          const words = symName(x) + ' (' + x.kind + ') in ' + x.path + (x.name === null ? '' : ', ' + lines(x)) + (x.module ? ', module ' + x.module : '');
          nodes.push({ x: spots[j][0], y: spots[j][1], z: spots[j][2], r: 6, color: x.name === null ? GREY : PALETTE[0], label: clip(symName(x), 24),
            sub: many && j ? undefined : base(x.path), rank: -10, title: words, aria: words, choose: go, open: go, key: 's:' + x.target });
          lines4.push(sign < 0 ? { a: i, b: 0, w: 1.4 } : { a: 0, b: i, w: 1.4 });
        });
      });
      const more = total > list.length ? ', ' + num(total - list.length) + ' more in the list' : '';
      marks.push({ x: sign * reach, y: -reach * 0.55, z: 0, text: (sign < 0 ? 'used by (' : 'uses (') + num(total) + more + ')' });
    });
    return {
      scene: { label: 'Symbol ' + symName(s) + ' in 3D with what uses it and what it uses; the lists beside it have the same content',
        nodes: nodes, edges: lines4, groups: groups, marks: marks, labels: 30, angle: [0.18, 0.2] },
      legend: [legendKey(PALETTE[2], 'the symbol'), legendKey(PALETTE[0], 'symbol'), legendKey(GREY, 'a file\'s own code'), lineKey('', 'uses (pulses run to what is used)'),
        textKey('shell: several from one file')],
      note: 'Left: what uses it. Right: what it uses; several from one file sit inside a shell named after the file. ' +
        'A click or Enter recentres on a neighbour. Drag to turn, right-drag or Shift-drag to pan, the wheel zooms; ] and [ step through, 0 fits, F fills the window.',
    };
  }

  return view;
};
