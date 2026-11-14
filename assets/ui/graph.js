'use strict';
// The Graph tab: the module, file and symbol graphs of the daemon's graph.* methods, drawn as
// inline SVG beside the same content as lists. app.js calls beaconGraph once with its helpers
// and gets the view. Every value goes into the page as text. See docs/ui.md.
window.beaconGraph = function (h) {
  const { app, api, el, sv, svTitle, swatch, num, errorBox, panel, attempt, sentence, PALETTE, GREY } = h;
  const KEY = 'beacon-graph-repo';
  const LEVELS = ['modules', 'module', 'file', 'symbol'];
  let remembered = null;
  try { remembered = sessionStorage.getItem(KEY); } catch (e) { /* kept in the variable only */ }
  let renders = 0;

  // ---- the address: #graph?repo=<repo>&level=<level>&target=<target> ----
  function address(repo, level, target) {
    const p = new URLSearchParams();
    p.set('repo', repo);
    if (level && level !== 'modules') p.set('level', level);
    if (target) p.set('target', target);
    return '#graph?' + p.toString();
  }

  // ---- small helpers ----
  const range = (n) => Array.from({ length: n }, (_, i) => i);
  const mean = (xs) => xs.reduce((a, x) => a + x, 0) / xs.length;
  const clip = (s, n) => (s.length > n ? s.slice(0, n - 1) + '…' : s);
  const textW = (s, px) => s.length * (px || 11) * 0.62;
  const base = (p) => p.slice(p.lastIndexOf('/') + 1);
  const dir = (p) => (p.includes('/') ? p.slice(0, p.lastIndexOf('/')) : '');
  const plural = (n, w) => num(n) + ' ' + w + (n === 1 ? '' : 's');
  const symName = (s) => (s.name === null ? '(the file itself)' : s.parent ? s.parent + '.' + s.name : s.name);
  const symTarget = (s) => (s.name === null ? s.path : s.path + ':' + s.start + '-' + s.end);
  const lines = (s) => (s.start === s.end ? 'line ' + s.start : 'lines ' + s.start + '-' + s.end);
  const meta = (text) => el('span', { class: 'gmeta', text: text });
  const EDGE = '#5c6469';
  // Kinds are free text from the profile; the accent is kept for undeclared edges.
  const KIND_COLORS = [PALETTE[0], PALETTE[1], PALETTE[3], '#8fd4b8', PALETTE[4]];
  const FILE_COLORS = { code: PALETTE[0], test: PALETTE[1] };

  // ---- a pannable, zoomable drawing ----
  function canvas(label) {
    const marker = (id, color) => sv('marker', { id: id, viewBox: '0 0 10 10', refX: 9, refY: 5, markerWidth: 8, markerHeight: 8,
      markerUnits: 'userSpaceOnUse', orient: 'auto' }, sv('path', { d: 'M0,1 L10,5 L0,9 z', fill: color }));
    const layer = sv('g', {});
    const svg = sv('svg', { class: 'gsvg', role: 'group', 'aria-label': label },
      sv('defs', {}, marker('g-arrow', EDGE), marker('g-arrow-accent', '#f0a93a'), marker('g-arrow-muted', GREY),
        marker('g-arrow-on', PALETTE[0])), layer);
    let k = 1, tx = 0, ty = 0, bounds = { x: 0, y: 0, w: 1, h: 1 };
    const apply = () => layer.setAttribute('transform', 'translate(' + tx.toFixed(1) + ',' + ty.toFixed(1) + ') scale(' + k.toFixed(4) + ')');
    const size = () => [svg.clientWidth || 800, svg.clientHeight || 500];
    function zoomAt(f, cx, cy) {
      const nk = Math.min(4, Math.max(0.05, k * f));
      tx = cx - (cx - tx) * nk / k;
      ty = cy - (cy - ty) * nk / k;
      k = nk;
      apply();
    }
    // `top`: fit the width only (at most 1:1) and show the top, for the tall three-column levels.
    function fit(top) {
      const [W, H] = size(), pad = 24;
      if (top) {
        k = Math.min(1, (W - 32) / bounds.w);
        tx = (W - bounds.w * k) / 2 - bounds.x * k;
        ty = 16 - bounds.y * k;
      } else {
        k = Math.min(1.5, (W - 2 * pad) / bounds.w, (H - 2 * pad) / bounds.h);
        tx = (W - bounds.w * k) / 2 - bounds.x * k;
        ty = (H - bounds.h * k) / 2 - bounds.y * k;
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
      const dx = e.clientX - drag.x, dy = e.clientY - drag.y;
      if (!moved) {
        if (Math.hypot(dx, dy) < 4) return;
        moved = true;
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
      el('button', { type: 'button', text: '+', 'aria-label': 'Zoom in', title: 'Zoom in', onclick: () => center(1.25) }),
      el('button', { type: 'button', text: '−', 'aria-label': 'Zoom out', title: 'Zoom out', onclick: () => center(0.8) }),
      el('button', { type: 'button', text: 'Fit', title: 'Fit the drawing', onclick: () => fit(false) }));
    return {
      node: el('div', { class: 'gcanvas' }, svg, tools),
      svg: svg,
      layer: layer,
      setBounds(x0, y0, x1, y1) { bounds = { x: x0, y: y0, w: Math.max(1, x1 - x0), h: Math.max(1, y1 - y0) }; },
      fit: fit,
    };
  }

  // A drawn node: focusable, Enter opens, a click or Space chooses.
  function interactive(g, label, choose, open) {
    g.setAttribute('tabindex', '0');
    g.setAttribute('role', 'button');
    g.setAttribute('aria-label', label);
    g.addEventListener('click', choose);
    g.addEventListener('dblclick', open);
    g.addEventListener('keydown', (e) => {
      if (e.key === 'Enter') { e.preventDefault(); open(); }
      else if (e.key === ' ') { e.preventDefault(); choose(); }
    });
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
      g.addEventListener('focus', () => show(i, true));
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
  function layered(n, edges, size, gap, cols) {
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
    const order = s1.concat(s2);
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

  // A force layout with a fixed start (a sunflower spiral in list order, most connected in the
  // middle) and a fixed number of steps: repulsion between all nodes, springs along edges, a
  // pull to the middle, then overlaps pushed apart. The same data gives the same picture.
  function force(n, edges, r) {
    const p = range(n).map((i) => {
      const a = i * 2.39996, d = 22 * Math.sqrt(i);
      return { x: d * Math.cos(a), y: d * Math.sin(a) };
    });
    const K = Math.max(24, 46 * Math.sqrt(40 / Math.max(40, n))), STEPS = 300;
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
    for (let it = 0; it < 20; it++) {
      for (let i = 0; i < n; i++) {
        for (let j = i + 1; j < n; j++) {
          const ex = p[j].x - p[i].x, ey = p[j].y - p[i].y;
          const d = Math.hypot(ex, ey) || 0.01, need = r[i] + r[j] + 6;
          if (d < need) {
            const s = (need - d) / 2 / d;
            p[i].x -= ex * s; p[i].y -= ey * s; p[j].x += ex * s; p[j].y += ey * s;
          }
        }
      }
    }
    return p;
  }

  // A curve from a node at (x1, y1) with radius r1 to one at (x2, y2): out of the side that
  // faces the target; within one column, an arc out to the right.
  function curve(x1, y1, r1, x2, y2, r2) {
    if (Math.abs(x2 - x1) < 1) {
      const bend = Math.min(56, 24 + Math.abs(y2 - y1) * 0.15);
      return 'M' + (x1 + r1) + ',' + y1 + ' C' + (x1 + bend) + ',' + y1 + ' ' + (x2 + bend) + ',' + y2 + ' ' + (x2 + r2 + 1) + ',' + y2;
    }
    const s = x2 > x1 ? 1 : -1;
    const sx = x1 + s * r1, ex = x2 - s * (r2 + 1);
    const d = Math.max(30, Math.abs(ex - sx) / 2);
    return 'M' + sx + ',' + y1 + ' C' + (sx + s * d) + ',' + y1 + ' ' + (ex - s * d) + ',' + y2 + ' ' + ex + ',' + y2;
  }
  // A link between two points, leaving and arriving horizontally.
  const link = (x1, y1, x2, y2) => {
    const d = Math.max(20, (x2 - x1) / 2);
    return 'M' + x1 + ',' + y1 + ' C' + (x1 + d) + ',' + y1 + ' ' + (x2 - d) + ',' + y2 + ' ' + x2 + ',' + y2;
  };

  // ---- the right-hand lists ----
  // A panel across both columns, for a level with nothing to draw.
  const wide = (node) => { node.classList.add('gwide'); return node; };
  const side = (...children) => el('aside', { class: 'gside', 'aria-label': 'Lists' }, ...children);
  const section = (title, ...children) => el('section', { class: 'panel' },
    el('div', { class: 'panel-head' }, el('h2', { text: title })), ...children);
  const glist = (items) => el('ul', { class: 'plain glist' }, items.map((it) => el('li', {}, it)));
  const open = (text, onclick) => el('button', { type: 'button', class: 'link', text: text, onclick: onclick });
  function more(shown, total, what) {
    return total > shown ? sentence(num(total - shown) + ' more ' + what + ' not listed (the daemon lists ' + num(shown) + ').') : null;
  }

  // ---- the view ----
  async function view(params) {
    const my = ++renders;
    const box = errorBox();
    const picker = el('select', { id: 'graph-repo', 'aria-label': 'Repo' });
    const crumbs = el('nav', { class: 'gcrumbs', 'aria-label': 'Where you are' });
    const finder = el('div', { class: 'gsearch' });
    const body = el('div', { class: 'gbody' });
    app.replaceChildren(el('div', { class: 'gtop' }, picker, finder, crumbs), box, body);
    await attempt(box, async () => {
      const list = await api('repo.list');
      if (my !== renders) return;
      const active = list.repos.filter((r) => r.state === 'active');
      let repo = params.get('repo');
      if (!repo) repo = active.some((r) => r.repo === remembered) ? remembered : active.length ? active[0].repo : null;
      if (!repo) {
        picker.disabled = true;
        body.append(wide(panel('Graph', null, sentence('No active repo. Track one in Repos to see its graph.'))));
        return;
      }
      if (!params.get('repo')) history.replaceState(null, '', address(repo));
      remembered = repo;
      try { sessionStorage.setItem(KEY, repo); } catch (e) { /* storage blocked */ }
      const shown = active.slice();
      if (!active.some((r) => r.repo === repo)) shown.push(list.repos.find((x) => x.repo === repo) || { repo: repo, name: repo });
      for (const r of shown) picker.append(el('option', { value: r.repo, text: r.name, selected: r.repo === repo }));
      picker.addEventListener('change', () => { location.hash = address(picker.value); });
      const name = shown.find((r) => r.repo === repo).name;
      let level = params.get('level') || 'modules';
      const target = params.get('target') || '';
      if (!LEVELS.includes(level) || (level !== 'modules' && !target)) level = 'modules';
      finder.append(...searchBox(repo));
      const ctx = {
        repo: repo,
        body: body,
        crumbs(parts) {
          const all = [{ text: name, level: 'modules', target: null }].concat(parts);
          crumbs.replaceChildren(...all.flatMap((p, i) => [i ? el('span', { class: 'sep', 'aria-hidden': 'true', text: '›' }) : '',
            el('a', { href: address(repo, p.level, p.target), text: p.text, 'aria-current': i === all.length - 1 ? 'page' : null })]));
        },
        go(lvl, t) { location.hash = address(repo, lvl, t); },
        mine: () => my === renders,
      };
      if (level === 'modules') await showModules(ctx, target);
      else if (level === 'module') await showModule(ctx, target);
      else if (level === 'file') await showFile(ctx, target);
      else await showSymbol(ctx, target);
    });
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
      if (!q) { results.replaceChildren(); hide(); return; }
      let r;
      try {
        r = await api('graph.find', { repo: repo, query: q, limit: 10 });
      } catch (e) {
        if (mine !== asked) return;
        results.replaceChildren(el('p', { class: 'error', text: e.message }));
        results.hidden = false;
        return;
      }
      if (mine !== asked) return;
      const choose = (lvl, t) => () => { hide(); location.hash = address(repo, lvl, t); };
      const groups = [];
      if (r.symbols.length) {
        groups.push(el('p', { class: 'label', text: 'Symbols' }), el('ul', { class: 'plain' }, r.symbols.map((s) => el('li', {},
          el('button', { type: 'button', onclick: choose('symbol', symTarget(s)) },
            el('span', { class: 'mono', text: symName(s) }),
            el('span', { class: 'gmeta', text: s.kind + (s.exported ? ', exported' : '') + ' · ' + s.path + ':' + s.start }))))));
      }
      if (r.files.length) {
        groups.push(el('p', { class: 'label', text: 'Files' }), el('ul', { class: 'plain' }, r.files.map((f) => el('li', {},
          el('button', { type: 'button', onclick: choose('file', f.path) },
            el('span', { class: 'mono', text: f.path }),
            el('span', { class: 'gmeta', text: f.module ? 'module ' + f.module : 'in no module' }))))));
      }
      results.replaceChildren(...(groups.length ? groups : [el('p', { class: 'muted small', text: 'Nothing matches ' + q + '.' })]));
      results.hidden = false;
    }
    input.addEventListener('input', () => { clearTimeout(timer); timer = setTimeout(find, 200); });
    input.addEventListener('keydown', (e) => {
      if (e.key === 'Escape') hide();
      if (e.key === 'ArrowDown') { const b = results.querySelector('button'); if (b && !results.hidden) { e.preventDefault(); b.focus(); } }
      if (e.key === 'Enter') { const b = results.querySelector('button'); if (b && !results.hidden) { e.preventDefault(); b.click(); } }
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

  // The drawing panel: legend above, the canvas, and a note under it.
  function drawing(c, legendItems, note) {
    return el('section', { class: 'panel gdraw' },
      el('div', { class: 'panel-head' }, el('div', { class: 'legend', 'aria-label': 'Legend' }, legendItems)),
      c.node, note ? el('p', { class: 'panel-foot small', text: note }) : null);
  }
  const key = (color, text) => el('span', {}, swatch(color), el('span', { text: text }));
  function lineKey(cls, text) {
    return el('span', {}, sv('svg', { class: 'gkey', viewBox: '0 0 28 10', 'aria-hidden': 'true' },
      sv('path', { d: 'M1,5 H27', class: 'edge ' + cls })), el('span', { text: text }));
  }

  // ---- level 1: the modules ----
  async function showModules(ctx, chosenName) {
    const v = await api('graph.modules', { repo: ctx.repo });
    if (!ctx.mine()) return;
    ctx.crumbs([]);
    const ms = v.modules;
    if (!ms.length) {
      ctx.body.replaceChildren(wide(panel('Modules', null, sentence('This repo has no profile with modules, so there is no module graph. ' +
        'Search above still reaches its ' + plural(v.unassigned, 'code and test file') + ' and their symbols.'))));
      return;
    }
    const kinds = [...new Set(ms.map((m) => m.kind).filter((k) => k))].sort();
    const color = (k) => (k && kinds.indexOf(k) < KIND_COLORS.length ? KIND_COLORS[kinds.indexOf(k)] : GREY);
    const at = new Map(ms.map((m, i) => [m.name, i]));
    const needs = v.edges.some((e) => e.declared);
    const style = (e) => (!needs ? '' : !e.declared ? 'undeclared' : e.imports === 0 ? 'unused' : '');
    const edges = v.edges.map((e) => ({ a: at.get(e.from), b: at.get(e.to), e: e }));
    const radius = (m) => 4 + 2.6 * Math.log2(1 + m.files);
    const label = (m) => clip(m.name, 26);
    const size = (i) => ({ w: Math.max(2 * radius(ms[i]), textW(label(ms[i]))) + 8, h: 2 * radius(ms[i]) + 30 });
    // Columns for a drawing about 1.4 times as wide as it is high.
    const sizes = range(ms.length).map(size);
    const cols = Math.max(2, Math.round(Math.sqrt(ms.length * 1.4 * mean(sizes.map((z) => z.h)) / (mean(sizes.map((z) => z.w)) + 70))));
    const pos = layered(ms.length, edges.filter((x) => x.e.imports > 0), size, 70, cols);
    const c = canvas('Module graph: ' + ms.length + ' modules, ' + v.edges.length + ' edges; the lists beside it have the same content');
    const edgeEls = edges.map(({ a, b, e }) => {
      const w = e.imports > 0 ? Math.min(6, 1 + 0.8 * Math.log2(e.imports)) : 1;
      const words = e.from + ' → ' + e.to + ': ' + plural(e.imports, 'import') + ', ' + plural(e.uses, 'use') +
        (needs ? (e.declared ? (e.imports ? '; declared in the profile' : '; declared in the profile, no import') : '; not declared in the profile') : '');
      return sv('path', { class: 'edge ' + style(e), d: curve(pos[a].x, pos[a].y, radius(ms[a]), pos[b].x, pos[b].y, radius(ms[b])),
        'stroke-width': w.toFixed(2) }, svTitle(words));
    });
    const deps = (i) => edges.filter((x) => x.a === i);
    const users = (i) => edges.filter((x) => x.b === i);
    const nodeEls = ms.map((m, i) => {
      const r = radius(m);
      const g = sv('g', { class: 'node', transform: 'translate(' + pos[i].x.toFixed(1) + ',' + pos[i].y.toFixed(1) + ')' },
        svTitle(m.name + '\nkind: ' + (m.kind || 'none') + '\n' + plural(m.files, 'file') + ', ' + plural(m.symbols, 'symbol') +
          '\ndepends on ' + plural(deps(i).length, 'module') + ', used by ' + plural(users(i).length, 'module')),
        sv('circle', { class: 'shape', r: r.toFixed(1), fill: color(m.kind) }));
      interactive(g, 'module ' + m.name + ', ' + (m.kind || 'no kind') + ', ' + plural(m.files, 'file'),
        () => choose(i), () => ctx.go('module', m.name));
      return g;
    });
    const labelEls = ms.map((m, i) => sv('text', { class: 'glabel halo', x: pos[i].x.toFixed(1), y: (pos[i].y + radius(m) + 13).toFixed(1),
      'text-anchor': 'middle' }, label(m)));
    c.layer.append(sv('g', {}, edgeEls), sv('g', {}, nodeEls), sv('g', { 'aria-hidden': 'true' }, labelEls));
    const xs = pos.map((p, i) => [p.x - size(i).w / 2, p.x + size(i).w / 2]);
    const ys = pos.map((p, i) => [p.y - radius(ms[i]), p.y + radius(ms[i]) + 18]);
    c.setBounds(Math.min(...xs.map((x) => x[0])), Math.min(...ys.map((y) => y[0])),
      Math.max(...xs.map((x) => x[1])) + 40, Math.max(...ys.map((y) => y[1])));
    const light = highlighter(c.svg, nodeEls, edgeEls, adjacency(ms.length, edges.map((x) => [x.a, x.b])), labelEls);

    const detail = el('div', {});
    const needWords = (e) => (needs ? (!e.declared ? ', not declared in the profile' : e.imports === 0 ? ', declared but never imported' : ', declared') : '');
    const entry = (name, e) => [open(name, () => choose(at.get(name))),
      meta(plural(e.imports, 'import') + ', ' + plural(e.uses, 'use') + needWords(e))];
    function choose(i) {
      light(i);
      const m = ms[i];
      history.replaceState(null, '', address(ctx.repo, 'modules', m.name));
      const d = deps(i), u = users(i);
      detail.replaceChildren(section(m.name,
        el('div', { class: 'panel-body' },
          el('p', { class: 'secondary', text: 'kind ' + (m.kind || 'none') + ' · ' + plural(m.files, 'file') + ' · ' + plural(m.symbols, 'symbol') }),
          el('div', { class: 'row' }, el('button', { type: 'button', class: 'primary', text: 'Open module', onclick: () => ctx.go('module', m.name) })),
          el('h3', { text: 'Depends on (' + d.length + ')' }),
          d.length ? glist(d.map((x) => entry(x.e.to, x.e))) : el('p', { class: 'muted', text: 'nothing' }),
          el('h3', { text: 'Used by (' + u.length + ')' }),
          u.length ? glist(u.map((x) => entry(x.e.from, x.e))) : el('p', { class: 'muted', text: 'nothing' }))));
    }
    const legend = kinds.slice(0, KIND_COLORS.length).map((k) => key(color(k), k));
    if (kinds.length > KIND_COLORS.length || ms.some((m) => !m.kind)) legend.push(key(GREY, kinds.length > KIND_COLORS.length ? 'other kinds, no kind' : 'no kind'));
    legend.push(lineKey('', 'imports; width by count'));
    if (needs) legend.push(lineKey('undeclared', 'not declared in the profile'), lineKey('unused', 'declared, no import'));
    ctx.body.replaceChildren(
      drawing(c, legend, 'Arrows point from the module that imports to the module it needs. Circle size grows with the file count. ' +
        'A click or Space chooses a module, a double click or Enter opens it; drag to pan, the wheel zooms.'),
      side(detail,
        section('Modules (' + ms.length + ')', glist(ms.map((m, i) => [open(m.name, () => choose(i)),
          meta((m.kind || 'no kind') + ' · ' + plural(m.files, 'file') + ' · ' + plural(m.symbols, 'symbol'))])),
        v.unassigned ? sentence(plural(v.unassigned, 'code or test file') + ' in no module.') : null)));
    c.fit(false);
    if (at.has(chosenName)) choose(at.get(chosenName));
    else detail.append(sentence('Choose a module in the drawing or the list to see what it depends on and what depends on it.'));
  }

  // ---- level 2: one module's files ----
  async function showModule(ctx, name) {
    const v = await api('graph.module', { repo: ctx.repo, module: name });
    if (!ctx.mine()) return;
    ctx.crumbs([{ text: name, level: 'module', target: name }]);
    const files = v.files, n = files.length;
    const m = v.module;
    const head = sentence('kind ' + (m.kind || 'none') + ' · ' + plural(m.files, 'file') + ' · ' + plural(m.symbols, 'symbol') +
      ' · ' + num(n + v.more) + ' with imports');
    const outsideList = section('Other modules (' + v.outside.length + ')', v.outside.length
      ? glist(v.outside.map((o) => [o.module ? open(o.module, () => ctx.go('module', o.module)) : el('span', { class: 'mono', text: '(files in no module)' }),
        meta(num(o.in) + ' imports into ' + name + ', ' + num(o.out) + ' out of it')]))
      : sentence('No file of ' + name + ' imports or is imported by a file outside it.'));
    if (!n) {
      ctx.body.replaceChildren(wide(panel(name, null, head, sentence('No file of this module imports another file or is imported by one.'))));
      return;
    }
    const pairs = v.edges.map(([a, b]) => ({ a: a, b: b }));
    const radius = files.map((f) => 3 + 2 * Math.log2(1 + f.in + f.out));
    const pos = force(n, pairs, radius);
    const c = canvas('Files of module ' + name + ' and the modules around it; the lists beside it have the same content');
    const edgeEls = pairs.map(({ a, b }) => {
      const ex = pos[b].x - pos[a].x, ey = pos[b].y - pos[a].y, d = Math.hypot(ex, ey) || 1;
      return sv('line', { class: 'edge thin', x1: (pos[a].x + ex / d * radius[a]).toFixed(1), y1: (pos[a].y + ey / d * radius[a]).toFixed(1),
        x2: (pos[b].x - ex / d * (radius[b] + 1)).toFixed(1), y2: (pos[b].y - ey / d * (radius[b] + 1)).toFixed(1) },
      svTitle(files[a].path + ' imports ' + files[b].path));
    });
    const LABELLED = 12;
    const nodeEls = files.map((f, i) => {
      const g = sv('g', { class: 'node', transform: 'translate(' + pos[i].x.toFixed(1) + ',' + pos[i].y.toFixed(1) + ')' },
        svTitle(f.path + '\n' + f.kind + ', ' + plural(f.symbols, 'symbol') + '\nimported by ' + plural(f.in, 'file') + ', imports ' + plural(f.out, 'file')),
        sv('circle', { class: 'shape', r: radius[i].toFixed(1), fill: FILE_COLORS[f.kind] || GREY }));
      const go = () => ctx.go('file', f.path);
      interactive(g, 'file ' + f.path + ', imported by ' + f.in + ', imports ' + f.out, go, go);
      return g;
    });
    const labelEls = files.map((f, i) => sv('text', { class: 'glabel halo' + (i < LABELLED ? '' : ' lbl-x'),
      x: (pos[i].x + radius[i] + 4).toFixed(1), y: (pos[i].y + 4).toFixed(1) }, clip(base(f.path), 32)));
    c.layer.append(sv('g', {}, edgeEls), sv('g', {}, nodeEls), sv('g', { 'aria-hidden': 'true' }, labelEls));
    highlighter(c.svg, nodeEls, edgeEls, adjacency(n, pairs.map((p) => [p.a, p.b])), labelEls);
    // The cloud's extent, then one box per other module: importers of this module on the left,
    // modules it imports on the right, as in the module graph.
    const minX = Math.min(...pos.map((p, i) => p.x - radius[i])), maxX = Math.max(...pos.map((p, i) => p.x + radius[i] + (i < LABELLED ? textW(clip(base(files[i].path), 32)) + 6 : 0)));
    const minY = Math.min(...pos.map((p, i) => p.y - radius[i])), maxY = Math.max(...pos.map((p, i) => p.y + radius[i]));
    const cy = (minY + maxY) / 2;
    const BW = 180, BH = 38, GAP = 10, PER = Math.max(14, Math.floor((maxY - minY + 120) / (BH + GAP)));
    const sides = [v.outside.filter((o) => o.in >= o.out), v.outside.filter((o) => o.in < o.out)];
    let x0 = minX, x1 = maxX;
    const boxes = [];
    sides.forEach((list, s) => {
      list.forEach((o, i) => {
        const col = Math.floor(i / PER), row = i % PER, rows = Math.min(PER, list.length - col * PER);
        const bx = s === 0 ? minX - 120 - BW - col * (BW + 30) : maxX + 120 + col * (BW + 30);
        const by = cy - (rows * (BH + GAP) - GAP) / 2 + row * (BH + GAP);
        x0 = Math.min(x0, bx); x1 = Math.max(x1, bx + BW);
        const ey = cy + (by + BH / 2 - cy) * 0.35;
        const conn = s === 0
          ? sv('path', { class: 'edge', d: link(bx + BW, by + BH / 2, minX - 8, ey), 'stroke-width': Math.min(5, 1 + 0.7 * Math.log2(1 + o.in)).toFixed(2) })
          : sv('path', { class: 'edge', d: link(maxX + 8, ey, bx, by + BH / 2), 'stroke-width': Math.min(5, 1 + 0.7 * Math.log2(1 + o.out)).toFixed(2) });
        const words = (o.module || 'files in no module') + ': ' + num(o.in) + ' imports from it into ' + name + ', ' + num(o.out) + ' from ' + name + ' into it';
        conn.append(svTitle(words));
        const g = sv('g', { class: 'node mbox' + (o.module ? '' : ' plain'), transform: 'translate(' + bx.toFixed(1) + ',' + by.toFixed(1) + ')' },
          svTitle(words), sv('rect', { class: 'shape', width: BW, height: BH }),
          sv('text', { x: 10, y: 16, class: 'strong' }, clip(o.module || '(no module)', 24)),
          sv('text', { x: 10, y: 30, class: 'dim' }, 'in ' + num(o.in) + ' · out ' + num(o.out)));
        if (o.module) { const go = () => ctx.go('module', o.module); interactive(g, 'module ' + o.module + ', ' + words, go, go); }
        boxes.push(conn, g);
      });
    });
    c.layer.prepend(sv('g', {}, boxes));
    c.setBounds(x0, Math.min(minY, cy - Math.min(PER, Math.max(...sides.map((l) => l.length))) * (BH + GAP) / 2) - 10,
      x1, Math.max(maxY, cy + Math.min(PER, Math.max(...sides.map((l) => l.length))) * (BH + GAP) / 2) + 10);
    const legend = [key(FILE_COLORS.code, 'code file'), key(FILE_COLORS.test, 'test file'), lineKey('', 'imports')];
    ctx.body.replaceChildren(
      drawing(c, legend, 'Circle size grows with a file\'s imports in and out; names are shown for the ' + Math.min(LABELLED, n) +
        ' most connected and the one under the pointer. Boxes on the left import this module, boxes on the right are imported by it. ' +
        'A click or Enter opens a file or a module.'),
      side(section(m.name, head, v.more ? sentence(num(v.more) + ' more files with imports are not drawn or listed (the daemon lists the ' + num(n) + ' most connected).') : null),
        section('Files (' + num(n) + ')', glist(files.map((f) => [open(f.path, () => ctx.go('file', f.path)),
          meta(f.kind + ' · ' + plural(f.symbols, 'symbol') + ' · imported by ' + num(f.in) + ' · imports ' + num(f.out))]))),
        outsideList));
    c.fit(false);
  }

  // ---- level 3: one file ----
  async function showFile(ctx, path) {
    const v = await api('graph.file', { repo: ctx.repo, path: path });
    if (!ctx.mine()) return;
    ctx.crumbs((v.module ? [{ text: v.module, level: 'module', target: v.module }] : []).concat([{ text: base(v.path), level: 'file', target: v.path }]));
    const c = canvas('File ' + v.path + ' with its symbols, the files that import it and the files it imports; the lists beside it have the same content');
    const SW = 200, CW = 360, GAP = 56, ROW = 22, HEAD = 58, BH = 36, BG = 10;
    const xc = SW + GAP, xr = xc + CW + GAP;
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
      const go = () => ctx.go('symbol', v.path + ':' + s.start + '-' + s.end);
      interactive(g, 'symbol ' + words, go, go);
      parts.push(g);
    });
    // The two sides: importers on the left, imports on the right.
    const column = (list, total, x, isLeft, empty) => {
      if (!list.length) parts.push(sv('text', { class: 'dim', x: x + (isLeft ? SW : 0), y: 22, 'text-anchor': isLeft ? 'end' : 'start' }, empty));
      list.forEach((f, i) => {
        const y = i * (BH + BG);
        parts.push(sv('path', { class: 'edge', d: isLeft ? link(x + SW, y + BH / 2, xc - 1, HEAD / 2) : link(xc + CW, HEAD / 2, x - 1, y + BH / 2) },
          svTitle(isLeft ? f.path + ' imports ' + v.path : v.path + ' imports ' + f.path)));
        const g = sv('g', { class: 'node fbox', transform: 'translate(' + x + ',' + y + ')' }, svTitle(f.path + (f.module ? '\nmodule ' + f.module : '')),
          sv('rect', { class: 'shape', width: SW, height: BH }),
          sv('text', { x: 10, y: 15, class: 'strong' }, clip(base(f.path), 28)),
          sv('text', { x: 10, y: 29, class: 'dim' }, clip((f.module ? f.module + ' · ' : '') + dir(f.path), 30)));
        const go = () => ctx.go('file', f.path);
        interactive(g, 'file ' + f.path, go, go);
        parts.push(g);
      });
      if (total > list.length) parts.push(sv('text', { class: 'dim', x: x + 4, y: list.length * (BH + BG) + 12 }, num(total - list.length) + ' more, not drawn'));
      return list.length * (BH + BG) + 20;
    };
    const lh = column(v.importers, v.importers_total, 0, true, 'nothing imports it');
    const rh = column(v.imports, v.imports_total, xr, false, 'imports no indexed file');
    c.layer.append(...parts);
    c.setBounds(0, 0, xr + SW, Math.max(ch, lh, rh));
    const fileEntry = (f) => [open(f.path, () => ctx.go('file', f.path)), meta(f.module ? 'module ' + f.module : 'in no module')];
    ctx.body.replaceChildren(
      drawing(c, [key(PALETTE[1], 'exported (bar)'), lineKey('', 'imports'),
        el('span', { class: 'gmeta', text: 'n / m on a symbol: it uses n, m use it' })],
        'Left: the files that import it. Right: the files it imports. A click or Enter opens a symbol, or recentres on a file.'),
      side(section(base(v.path), el('div', { class: 'panel-body' },
        el('p', { class: 'path', text: v.path }),
        el('p', { class: 'secondary', text: (v.module ? 'module ' + v.module : 'in no module') + ' · ' + v.kind + ' · ' + plural(v.lines, 'line') }))),
      section('Symbols (' + num(v.symbols_total) + ')', rows ? glist(v.symbols.map((s) => [open(symName(s), () => ctx.go('symbol', v.path + ':' + s.start + '-' + s.end)),
        meta(s.kind + (s.exported ? ', exported' : '') + ' · ' + lines(s) + ' · uses ' + num(s.uses) + ' · used by ' + num(s.used_by))])) : sentence('No symbols.'),
      more(rows, v.symbols_total, 'symbols')),
      section('Imported by (' + num(v.importers_total) + ')', v.importers.length ? glist(v.importers.map(fileEntry)) : sentence('No indexed file imports it.'),
        more(v.importers.length, v.importers_total, 'files')),
      section('Imports (' + num(v.imports_total) + ')', v.imports.length ? glist(v.imports.map(fileEntry)) : sentence('It imports no indexed file.'),
        more(v.imports.length, v.imports_total, 'files'))));
    c.fit(true);
  }

  // ---- level 4: one symbol ----
  async function showSymbol(ctx, target) {
    const v = await api('graph.symbol', { repo: ctx.repo, target: target });
    if (!ctx.mine()) return;
    const s = v.symbol;
    if (!s) {
      ctx.crumbs([{ text: target, level: 'symbol', target: target }]);
      ctx.body.replaceChildren(wide(v.matches.length
        ? panel('Several files define ' + target, null, sentence('Choose one' + (v.matches.length >= 20 ? ' (the daemon lists the first 20):' : ':')),
          el('div', { class: 'panel-body' }, glist(v.matches.map((m) => [open(m.path + ':' + m.start + '-' + m.end, () => ctx.go('symbol', symTarget(m))),
            meta(symName(m) + ' · ' + m.kind + (m.exported ? ', exported' : '') + (m.module ? ' · module ' + m.module : ''))]))))
        : panel(target, null, sentence('No symbol or file matches ' + target + '.'))));
      return;
    }
    ctx.crumbs((s.module ? [{ text: s.module, level: 'module', target: s.module }] : [])
      .concat([{ text: base(s.path), level: 'file', target: s.path }], s.name === null ? [] : [{ text: symName(s), level: 'symbol', target: target }]));
    const c = canvas('Symbol ' + symName(s) + ' with what uses it and what it uses; the lists beside it have the same content');
    const SW = 210, CW = 370, GAP = 56, GH = 24, ROW = 20, GG = 12;
    const xc = SW + GAP, xr = xc + CW + GAP;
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
    const anchor = 22;
    const column = (list, total, x, isLeft, empty) => {
      if (!list.length) parts.push(sv('text', { class: 'dim', x: x + (isLeft ? SW : 0), y: 22, 'text-anchor': isLeft ? 'end' : 'start' }, empty));
      const groups = [];
      for (const n of list) {
        if (!groups.length || groups[groups.length - 1].path !== n.path) groups.push({ path: n.path, module: n.module, nodes: [] });
        groups[groups.length - 1].nodes.push(n);
      }
      let gy = 0;
      for (const g of groups) {
        const hh = GH + g.nodes.length * ROW + 4;
        parts.push(sv('rect', { class: 'group', x: x, y: gy, width: SW, height: hh }, svTitle(g.path + (g.module ? '\nmodule ' + g.module : ''))),
          sv('text', { class: 'strong', x: x + 10, y: gy + 16 }, clip(base(g.path), 20)),
          sv('text', { class: 'dim', x: x + SW - 10, y: gy + 16, 'text-anchor': 'end' }, clip(g.module || '', 10)));
        g.nodes.forEach((n, i) => {
          const ry = gy + GH + i * ROW;
          const words = symName(n) + ' (' + n.kind + ') in ' + n.path + (n.name === null ? '' : ', ' + lines(n)) + (n.module ? ', module ' + n.module : '');
          parts.push(sv('path', { class: 'edge', d: isLeft ? link(x + SW, ry + ROW / 2, xc - 1, anchor) : link(xc + CW, anchor, x - 1, ry + ROW / 2) },
            svTitle(isLeft ? symName(n) + ' uses ' + symName(s) : symName(s) + ' uses ' + symName(n))));
          const node = sv('g', { class: 'node row', transform: 'translate(' + x + ',' + ry + ')' }, svTitle(words),
            sv('rect', { class: 'shape', x: 1, y: 0, width: SW - 2, height: ROW }),
            sv('text', { x: 18, y: 14 }, clip(symName(n), 21)),
            sv('text', { x: SW - 10, y: 14, class: 'dim', 'text-anchor': 'end' }, clip(n.kind, 10)));
          const go = () => ctx.go('symbol', symTarget(n));
          interactive(node, words, go, go);
          parts.push(node);
        });
        gy += hh + GG;
      }
      if (total > list.length) parts.push(sv('text', { class: 'dim', x: x + 4, y: gy + 6 }, num(total - list.length) + ' more, not drawn'));
      return gy + 10;
    };
    const lh = column(v.used_by, v.used_by_total, 0, true, 'nothing uses it');
    const rh = column(v.uses, v.uses_total, xr, false, 'uses nothing Beacon resolves');
    c.layer.append(...parts);
    c.setBounds(0, 0, xr + SW, Math.max(ch, lh, rh));
    const box = errorBox();
    const copy = el('button', { type: 'button', text: 'Copy' });
    copy.addEventListener('click', () => attempt(box, async () => {
      await navigator.clipboard.writeText(s.pointer);
      copy.textContent = 'Copied';
      setTimeout(() => { copy.textContent = 'Copy'; }, 1500);
    }));
    const grouped = (list) => {
      const out = [];
      let last = null;
      for (const n of list) {
        if (n.path !== last) { out.push(el('li', { class: 'ghead' }, el('span', { class: 'path', text: n.path }), n.module ? meta('module ' + n.module) : null)); last = n.path; }
        out.push(el('li', {}, open(symName(n), () => ctx.go('symbol', symTarget(n))), meta(n.kind + (n.name === null ? '' : ' · ' + lines(n)))));
      }
      return el('ul', { class: 'plain glist' }, out);
    };
    ctx.body.replaceChildren(
      drawing(c, [lineKey('', 'uses (arrow towards what is used)')],
        'Left: what uses it, grouped by file. Right: what it uses. A click or Enter recentres on a neighbour.'),
      side(section(symName(s), el('div', { class: 'panel-body' },
        el('p', { class: 'secondary', text: s.kind + (s.exported ? ', exported' : '') + (s.module ? ' · module ' + s.module : '') }),
        s.signature ? el('pre', { class: 'text gsig', text: s.signature }) : null,
        el('div', { class: 'field' }, el('span', { class: 'label', text: 'Pointer' }),
          el('div', { class: 'row gpointer' }, el('code', { class: 'path', text: s.pointer }), copy)), box)),
      section('Used by (' + num(v.used_by_total) + ')', v.used_by.length ? grouped(v.used_by) : sentence('Nothing Beacon resolves uses it.'),
        more(v.used_by.length, v.used_by_total, 'users')),
      section('Uses (' + num(v.uses_total) + ')', v.uses.length ? grouped(v.uses) : sentence('It uses nothing Beacon resolves.'),
        more(v.uses.length, v.uses_total, 'symbols or files'))));
    c.fit(true);
  }

  return view;
};
