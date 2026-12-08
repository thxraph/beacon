'use strict';
// The Graph tab's board (decision 0080): one level of `graph.board` as cards in three columns,
// Used by · Inside · Uses, drawn as inline SVG in the 2D drawing's canvas, beside the same
// content as lists. graph.js calls beaconBoard once with its helpers and draws a level with
// `show`. The layout is hand-written and deterministic: the same answer gives the same drawing.
// Every value goes into the page as text. See docs/ui.md#board.

// An editor's link to a line of a file (decision 0080): `<scheme>://file/<path>:<line>`, the
// worktree joined with the repo-relative path, `/` only, each segment percent-encoded (a
// Windows drive's `D:` kept), no doubled `/` after a Linux root; `idea://open?file=…&line=…`.
// Only the fixed schemes, so a link is never a web or `file:` link; null for `none` or another.
const BOARD_EDITORS = ['vscode', 'cursor', 'zed', 'idea', 'none'];
function boardEditorLink(editor, worktree, path, line) {
  if (!BOARD_EDITORS.includes(editor) || editor === 'none') return null;
  const full = String(worktree).replace(/\\/g, '/').replace(/\/+$/, '') + '/' + String(path).replace(/\\/g, '/').replace(/^\/+/, '');
  const n = Math.max(1, Math.floor(Number(line)) || 1);
  if (editor === 'idea') return 'idea://open?file=' + encodeURIComponent(full) + '&line=' + n;
  const encoded = full.split('/').map((s, i) => (i === 0 && /^[A-Za-z]:$/.test(s) ? s : encodeURIComponent(s))).join('/');
  return editor + '://file' + (encoded.startsWith('/') ? '' : '/') + encoded + ':' + n;
}

window.beaconBoard = function (h) {
  const { el, sv, svTitle, num, plural, clip, range, mean, canvas, listSection, side, pinCard, columns, drawing, wide, panel, sentence,
    barButtons, readOnly, editor, api } = h;

  // Fixed sizes: a card, a pill, the gaps between layers, cards, pills and the three bands.
  const CW = 260, CH = 96, GX = 64, GY = 18, PW = 200, PH = 30, PG = 8, BAND = 96, HEAD = 34;
  // The tags' row: under the badge row (63 to 78), above the card's bottom edge (audit 48 WO-5).
  const TAG_Y = CH - 18;
  // Shown or hidden for every level, in memory: the change tags, and every line between cards.
  let tags = true, allLines = false;
  // An Edited tag sits left of the change tag, or in its place while Changed hides the tags.
  const editAt = (e) => e.setAttribute('transform', 'translate(' + (tags ? e.dataset.x : e.dataset.x0) + ',' + TAG_Y + ')');
  // The level drawn now: its search hook and Enter in the search box (graph.js asks it).
  let current = null;
  // Recent work (decision 0081), this machine only: whether its panel is open, and the session
  // chosen in it ({repo, id}), whose rows narrow the heat and whose edits light the cards
  // (graph.js asks graph.board with it).
  let recentOpen = false, chosenSession = null;
  const sessionOf = (repo) => (!readOnly() && chosenSession && chosenSession.repo === repo ? chosenSession.id : null);

  const tail = (s, n) => (s.length > n ? '…' + s.slice(s.length - n + 1) : s);
  const KIND_WORD = { module: 'Module', folder: 'Folder', code: 'File', test: 'Test file', symbol: 'Symbol', more: 'More', package: 'Package' };
  const CHANGE_WORD = { added: 'New', modified: 'Changed' };
  // The text copied for the agent (9.4): a target `read` or `locate` takes, or plain words.
  function copyText(card) {
    if (card.kind === 'code' || card.kind === 'test') return card.path;
    if (card.kind === 'symbol') return card.path + '#' + card.label;
    if (card.kind === 'folder') return card.path ? card.path : null;
    if (card.kind === 'module') return card.open && card.open.module !== undefined ? 'module ' + card.label : null;
    if (card.kind === 'package') return 'package ' + card.label;
    return null;
  }
  // The test badge (9.5): a code file's tests impact names, or a group's files with a test.
  function testBadge(c) {
    const t = c.tests;
    if (!t) return null;
    if (t.of !== undefined) return { cls: 'bt-group', parts: ['tests ' + num(t.count) + '/' + num(t.of)], title: num(t.count) + ' of its ' + plural(t.of, 'code file') + ' have a test impact names' };
    if (!t.count) return { cls: 'bt-none', parts: ['no tests'], title: 'impact names no test for it' };
    return { cls: 'bt-some', parts: ['✓ ' + plural(t.count, 'test')], title: plural(t.count, 'test') + ' impact names for it' };
  }
  // The notes badge (9.6): decisions and dead ends (red); their first lines on this machine only.
  function notesBadge(c) {
    const n = c.notes;
    if (!n || (!n.decisions && !n.dead_ends)) return null;
    const words = [n.decisions ? plural(n.decisions, 'decision') : null, n.dead_ends ? plural(n.dead_ends, 'dead end') : null].filter(Boolean).join(' · ');
    const lines = (n.doc || []).map((d) => (d.kind === 'dead-end' ? 'dead end: ' : 'decision: ') + d.text);
    const parts = ['◆ '];
    if (n.decisions) parts.push(num(n.decisions));
    if (n.decisions && n.dead_ends) parts.push(' · ');
    if (n.dead_ends) parts.push(sv('tspan', { class: 'bdead' }, num(n.dead_ends)));
    return { cls: 'bnotes', parts: parts, text: parts.map((p) => (typeof p === 'string' ? p : p.textContent)).join(''), title: [words].concat(lines).join('\n'), words: words, lines: lines };
  }
  const badgeText = (b) => b.text || b.parts.join('');
  const isFile = (c) => c.kind === 'code' || c.kind === 'test';
  // What sessions did (decision 0081), this machine only: the heat's words, agents miss this,
  // and a chosen session's edits.
  // Beacon's own read logs no file and a read the read gate denied never ran (audit 48), so the
  // heat counts the built-in tools' reads and edits.
  const heatWords = (t) => plural(t.reads, 'read') + ', ' + plural(t.edits, 'edit') + (sessionOf(currentRepo) ? ' by the chosen session' : '') +
    ' in 14 days (built-in reads and edits; Beacon\'s read is not counted)';
  function missWords(c) {
    const m = c.missed, rank = m.best_rank === null ? 'no answer named ' + (m.files === 1 ? 'it' : 'them') : 'best rank ' + num(m.best_rank);
    return (isFile(c) ? 'Agents miss this: touched next ' : plural(m.files, 'file') + ' agents miss: touched next ') + plural(m.count, 'time') +
      ' after a locate answer that did not rank ' + (m.files === 1 ? 'it' : 'them') + ' first; ' + rank;
  }
  function missBadge(c) {
    if (!c.missed || readOnly()) return null;
    return { cls: 'bmiss', parts: [isFile(c) ? '⚑ agents miss this' : '⚑ ' + plural(c.missed.files, 'file') + ' missed'], short: '⚑ missed', title: missWords(c) };
  }
  const editWords = (c) => (isFile(c) ? 'Edited by the chosen session' : plural(c.edited, 'file') + ' edited by the chosen session');
  let currentRepo = null;
  // A kind's icon, 14 px, drawn at (x, y).
  const ICONS = {
    module: 'M2 4.5 L7 2 L12 4.5 V9.5 L7 12 L2 9.5 Z M2 4.5 L7 7 L12 4.5 M7 7 V12',
    folder: 'M1.5 3 H5.5 L7 4.5 H12.5 V11.5 H1.5 Z',
    code: 'M3 1.5 H8.5 L11 4 V12.5 H3 Z M5 7 H9 M5 9.5 H9',
    test: 'M5 1.5 H9 M6 1.5 V5.5 L2.5 12 H11.5 L8 5.5 V1.5',
    symbol: 'M5 2 Q3 2 3 4 V6 Q3 7 2 7 Q3 7 3 8 V10 Q3 12 5 12 M9 2 Q11 2 11 4 V6 Q11 7 12 7 Q11 7 11 8 V10 Q11 12 9 12',
    more: 'M3 7 H3.5 M7 7 H7.5 M11 7 H11.5',
    package: 'M1.5 2 H12.5 V4.5 H1.5 Z M2.5 4.5 V12 H11.5 V4.5 M5.5 7 H8.5',
  };
  const icon = (kind, x, y) => sv('path', { class: 'bicon bi-' + kind, d: ICONS[kind] || ICONS.code, transform: 'translate(' + x + ',' + y + ')' });
  // A line's width by its count: three widths.
  const width = (n) => (n >= 10 ? 3.4 : n >= 3 ? 2.2 : 1.2);
  // The footer's figures of a card.
  const figures = (c) => [c.files !== null ? plural(c.files, 'file') : null, c.symbols !== null && c.kind !== 'symbol' ? plural(c.symbols, 'symbol') : null,
    c.kind === 'symbol' && c.symbols ? plural(c.symbols, 'member') : null, plural(c.lines, 'line')].filter(Boolean).join(' · ');
  const tagText = (c) => (c.change ? CHANGE_WORD[c.change] || c.change : c.changed ? num(c.changed) + ' changed' : null);

  // ---- the layout: pure, from the answer alone ----
  // Inside: the cards with a line between two of them layered by longest path, importer left
  // (cycles broken by depth-first back edges, visiting in the answer's order, which is by path);
  // in each layer ordered by the mean place of their neighbours, two sweeps down and up; the
  // others in a grid strip under the layers. Pills stacked in their column in the order of the
  // cards they join. Returns each card's and pill's top-left corner and the bounds.
  function layout(v) {
    const cards = v.inside, n = cards.length, at = new Map(cards.map((c, i) => [c.id, i]));
    const pairs = v.links.filter((l) => at.has(l.from) && at.has(l.to) && l.from !== l.to).map((l) => [at.get(l.from), at.get(l.to)]);
    const out = range(n).map(() => []);
    for (const [a, b] of pairs) out[a].push(b);
    for (const list of out) list.sort((x, y) => x - y);
    const linked = range(n).filter((i) => out[i].length || pairs.some(([, b]) => b === i));
    const state = new Uint8Array(n), back = new Set();
    const dfs = (u) => {
      state[u] = 1;
      for (const w of out[u]) { if (state[w] === 1) back.add(u + ' ' + w); else if (!state[w]) dfs(w); }
      state[u] = 2;
    };
    for (const i of linked) if (!state[i]) dfs(i);
    const fwd = pairs.filter(([a, b]) => !back.has(a + ' ' + b));
    // Longest path: in a topological order (Kahn's, smallest index first).
    const indeg = new Array(n).fill(0), succ = range(n).map(() => []), pred = range(n).map(() => []);
    for (const [a, b] of fwd) { succ[a].push(b); pred[b].push(a); indeg[b]++; }
    const layer = new Array(n).fill(0), ready = linked.filter((i) => !indeg[i]);
    while (ready.length) {
      ready.sort((x, y) => x - y);
      const u = ready.shift();
      for (const w of succ[u]) { layer[w] = Math.max(layer[w], layer[u] + 1); if (!--indeg[w]) ready.push(w); }
    }
    let L = linked.length ? Math.max(...linked.map((i) => layer[i])) + 1 : 0;
    // A chain deeper than the cards' room has its consecutive layers folded into columns of
    // about equal size, so the board keeps about the canvas's shape; the order left to right
    // stays the importers' first.
    const C = Math.max(2, Math.round(Math.sqrt(linked.length * 0.45)));
    if (L > C) {
      const counts = range(L).map((l) => linked.filter((i) => layer[i] === l).length), col = [];
      let before = 0;
      for (let l = 0; l < L; l++) { col[l] = Math.min(C - 1, Math.floor((before + counts[l] / 2) * C / linked.length)); before += counts[l]; }
      const used = [...new Set(col)];
      for (const i of linked) layer[i] = used.indexOf(col[layer[i]]);
      L = used.length;
    }
    const layers = range(L).map(() => []);
    for (const i of linked) layers[layer[i]].push(i);
    const rank = new Array(n).fill(0);
    const ranks = (ls) => ls.forEach((v2, k) => { rank[v2] = k; });
    layers.forEach(ranks);
    const near = range(n).map(() => []);
    for (const [a, b] of fwd) { near[a].push(b); near[b].push(a); }
    for (let pass = 0; pass < 4; pass++) {
      const down = pass % 2 === 0;
      for (const l of down ? range(L) : range(L).reverse()) {
        const ls = layers[l];
        const bc = new Map(ls.map((v2) => {
          const side = near[v2].filter((u) => (down ? layer[u] < l : layer[u] > l));
          return [v2, side.length ? mean(side.map((u) => rank[u])) : rank[v2]];
        }));
        ls.sort((a, b) => bc.get(a) - bc.get(b) || rank[a] - rank[b] || a - b);
        ranks(ls);
      }
    }
    const pos = new Array(n);
    const tallest = Math.max(0, ...layers.map((ls) => ls.length));
    const x0 = PW + BAND;
    layers.forEach((ls, l) => {
      const top = (tallest - ls.length) * (CH + GY) / 2;
      ls.forEach((i, k) => { pos[i] = { x: x0 + l * (CW + GX), y: HEAD + top + k * (CH + GY) }; });
    });
    const lone = range(n).filter((i) => !linked.includes(i));
    const cols = Math.max(1, L, Math.min(6, Math.ceil(Math.sqrt(lone.length))));
    const stripY = HEAD + (L ? tallest * (CH + GY) + 26 : 0);
    lone.forEach((i, k) => { pos[i] = { x: x0 + (k % cols) * (CW + GX), y: stripY + Math.floor(k / cols) * (CH + GY) }; });
    const innerW = Math.max(L, lone.length ? Math.min(cols, lone.length) : 0) * (CW + GX) - GX;
    const xr = x0 + Math.max(CW, innerW) + BAND;
    // The pills: each by the mean height of the cards it joins, without overlapping.
    const cy = (i) => pos[i].y + CH / 2;
    const pills = (list, side) => {
      const bary = list.map((p) => {
        const ys = v.links.filter((l) => (side === 0 ? l.from === p.id : l.to === p.id)).map((l) => at.get(side === 0 ? l.to : l.from)).filter((i) => i !== undefined).map(cy);
        return ys.length ? mean(ys) : Infinity;
      });
      const order = range(list.length).sort((a, b) => bary[a] - bary[b] || a - b);
      const out2 = new Array(list.length);
      let bottom = HEAD - PG;
      for (const k of order) {
        const want = isFinite(bary[k]) ? bary[k] - PH / 2 : bottom + PG;
        const y = Math.max(want, bottom + PG);
        out2[k] = { x: side === 0 ? 0 : xr, y: y };
        bottom = y + PH;
      }
      return { pos: out2, bottom: bottom, order: order };
    };
    const left = pills(v.used_by, 0), right = pills(v.uses, 1);
    const bottom = Math.max(HEAD + CH, ...pos.map((p) => p.y + CH), left.bottom + (v.used_by_more ? 30 : 0), right.bottom + (v.uses_more ? 30 : 0));
    // The order Enter in the search box goes through: layer by layer, then the strip.
    const order = layers.flat().concat(lone);
    return { cards: pos, used_by: left, uses: right, x0: x0, xr: xr, innerW: Math.max(CW, innerW), strip: lone.length && L ? stripY - 12 : null, lone: lone.length, bottom: bottom, order: order };
  }

  // ---- the lines: ports, lanes, channels and kinds (decision 0080, Lines) ----
  // A port's radius; the room between ports, between lanes in a gap (LANE, at least LANE_MIN)
  // and between lanes in a channel; the width past which a gap's lanes close up to LANE_MIN
  // before it grows again; the most the lanes under the board take, so they shrink the fitted
  // board little; a bend's radius; the room an arrowhead takes; a gap's margin on each side of
  // its lanes; a channel's between two cards. ALIGN: how far a line's channel moves to the height
  // it had in the column before, so a small jog takes no lane. TIGHT: how close the lanes of a gap
  // go, within the EDGE margins, when a hovered or chosen card adds lines to it.
  const PR = 3.4, PORT = 7, LANE = 8, LANE_MIN = 6, TIGHT = 3, CHAN = 6, ALIGN = 6, GAP_MAX = 160, UNDER_H = 48, BEND = 8, ARROW = 5, EDGE = 12, CEDGE = 3;
  // Past TIGHT, a gap's margin: it leaves the arrowhead its room, since a line's tip stops PR + 0.6
  // short of a card and its last straight piece is at least ARROW long (audit 50 WO-1).
  const TIGHT_EDGE = PR + 0.6 + ARROW;
  const f1 = (n) => n.toFixed(1);
  // A path through `pts`, square-cornered with rounded bends: a bend takes at most half of each
  // stretch beside it (all of the first, the last but its arrowhead). The points are rounded to
  // 0.1, as they are printed, and a repeat dropped; a change under 0.5 is no change of direction
  // (audit 49 WO-1, WO-6a).
  const dir = (d) => (Math.abs(d) < 0.5 ? 0 : Math.sign(d));
  const tenth = (n) => Math.round(n * 10) / 10;
  function rounded(pts) {
    const p = pts.map((q) => ({ x: tenth(q.x), y: tenth(q.y) })).filter((q, i, all) => !i || q.x !== all[i - 1].x || q.y !== all[i - 1].y);
    let d = 'M' + f1(p[0].x) + ',' + f1(p[0].y);
    for (let i = 1; i < p.length - 1; i++) {
      const a = p[i - 1], q = p[i], b = p[i + 1];
      const lin = Math.abs(q.x - a.x) + Math.abs(q.y - a.y), lout = Math.abs(b.x - q.x) + Math.abs(b.y - q.y);
      const r = Math.max(0, Math.min(BEND, i === 1 ? lin : lin / 2, i === p.length - 2 ? lout - ARROW : lout / 2));
      d += ' L' + f1(q.x - dir(q.x - a.x) * r) + ',' + f1(q.y - dir(q.y - a.y) * r) + ' Q' + f1(q.x) + ',' + f1(q.y) + ' ' +
        f1(q.x + dir(b.x - q.x) * r) + ',' + f1(q.y + dir(b.y - q.y) * r);
    }
    const z = p[p.length - 1];
    return d + ' L' + f1(z.x) + ',' + f1(z.y);
  }
  // Each line of the answer that is drawn, from the answer and the layout alone (the same answer
  // gives the same lines): its ends, its kind, its two ports and its path. It also widens the
  // gaps between the columns to fit the lanes of the lines shown by default, moving the cards and
  // pills of `lay` right; `lane` places the lanes of any set of lines inside those widths.
  //  - A line leaves the right side of its importer and arrives on the left side of what it
  //    imports (on the right side, between two cards of one column). No line runs under a card.
  //  - Ports: the lines on one side of a card or pill end at their own points, PORT apart around
  //    the side's middle (closer when they do not fit within its margin), top to bottom by where
  //    the other end is: lines to a card of the same column above, the nearest first; then by
  //    the other end's middle; then the lines going round under the board, by the other end's
  //    middle; then lines to a card of the same column below, the farthest first. Lines to the
  //    same column nest that way, and the rest leave in the order they head.
  //  - Channels: a line that crosses a column of cards (a pill to a far card, a card to one two
  //    columns away) crosses it in a free channel: between two of its cards, above the first or
  //    below the last, the one nearest the height of the line's far port. Between two cards a
  //    channel's lines are CHAN apart, centred (closer when they do not fit), the one whose ends
  //    are highest on top; above or below the column each line runs at its far port's height
  //    when that is free, else as near as it can, CHAN from the next.
  //  - Lanes: each change of height runs on its own track in a gap: the gap right of the
  //    importer, the gaps between the columns a line crosses, the one left of what it imports
  //    (a pill's band beside its pill); one going round under the board uses the gap right of its
  //    importer and the one left of what it imports. Tracks are LANE apart, centred; a gap grows
  //    to fit those of the lines shown by default (between a pill and a card; every line with
  //    `all`) with an EDGE margin each side, up to GAP_MAX, past which they close up to LANE_MIN
  //    and the gap grows again as they need. A hovered or chosen card's other lines get tracks in
  //    the gaps as they are, closer together when they must (`lane`). Left to right: lines to a
  //    card of the same column, the shortest first; lines going up, the one
  //    entering highest first; lines going down, the one entering lowest first (so lines that do
  //    not have to cross do not). Lines going round under the board each run LANE lower (closer
  //    past UNDER_H), the narrowest nearest.
  //  - Kinds: to an outside package; from a test file, or a card or pill of tests only; a use of
  //    the symbol graph (the file level); else an import.
  // A gap's lanes, in the order sorted, reordered so that a lane entering the gap at the height
  // another leaves it lies left of it: its stretch in ends before the other's stretch out begins,
  // so the two never share a stretch (audit 49 WO-2). Otherwise the sorted order holds; where the
  // rule goes round in a circle (two lines swapping two heights, which must cross), a lane on the
  // circle goes first: from the first lane not placed in the sorted order, the walk to each one's
  // first predecessor not placed comes back to a lane, and that one is placed, so a rule off the
  // circle is never broken (audit 49 WO-6c). A line between two cards of one column leaves
  // leftward, back to its column, so it is never the one left of which another must lie.
  function before(segs) {
    const n = segs.length, after = range(n).map(() => []), pred = range(n).map(() => []), deg = new Array(n).fill(0);
    const level = (y) => (y === 1e9 ? null : y);
    for (let i = 0; i < n; i++) {
      for (let j = 0; j < n; j++) {
        const a = level(segs[i].yin), b = level(segs[j].yout);
        if (i !== j && segs[j].role && a !== null && b !== null && Math.abs(a - b) < 0.5) { after[i].push(j); pred[j].push(i); deg[j]++; }
      }
    }
    const done = new Array(n).fill(false), order = [];
    while (order.length < n) {
      let k = deg.findIndex((d, i) => !done[i] && d === 0);
      if (k < 0) {
        const seen = new Set();
        for (k = done.indexOf(false); !seen.has(k); k = pred[k].find((i) => !done[i])) seen.add(k);
      }
      done[k] = true;
      order.push(segs[k]);
      for (const j of after[k]) deg[j]--;
    }
    segs.splice(0, n, ...order);
  }
  function wires(v, lay, all) {
    const at = new Map(v.inside.map((c, i) => [c.id, i]));
    const UNDER = 1e9, colOf = lay.cards.map((p) => Math.round((p.x - lay.x0) / (CW + GX)));
    const ncols = Math.max(1, ...colOf.map((c) => c + 1));
    // A box's column: -1 for a Used by pill, `ncols` for a Uses pill.
    const cardBox = (i) => ({ key: 'c' + i, col: colOf[i], y: lay.cards[i].y, w: CW, h: CH, item: v.inside[i], end: i, x: () => lay.cards[i].x });
    const pillBox = (side, id) => {
      const k = v[side].findIndex((p) => p.id === id);
      return k < 0 ? null : { key: side + ':' + id, col: side === 'used_by' ? -1 : ncols, y: lay[side].pos[k].y, w: PW, h: PH, item: v[side][k], end: side + ':' + id,
        x: () => lay[side].pos[k].x };
    };
    const lines = [];
    for (const l of v.links) {
      const fc = at.get(l.from), tc = at.get(l.to);
      const s = fc !== undefined ? cardBox(fc) : pillBox('used_by', l.from), t = tc !== undefined ? cardBox(tc) : pillBox('uses', l.to);
      if (!s || !t || (fc === undefined && tc === undefined)) continue;
      const inner = fc !== undefined && tc !== undefined;
      const shape = t.col > s.col ? 'fwd' : t.col === s.col ? 'same' : 'back';
      const kind = t.item.kind === 'package' ? 'package' : s.item.kind === 'test' || s.item.tests_only ? 'test' : v.level === 'file' ? 'use' : 'import';
      const line = { l: l, n: lines.length, s: s, t: t, inner: inner, shape: shape, kind: kind, ends: [s.end, t.end], count: l.count, segs: [] };
      line.p = [{ line: line, box: s, right: true, other: t }, { line: line, box: t, right: shape === 'same', other: s }];
      lines.push(line);
    }
    // The ports' heights, side by side.
    const mid = (b) => b.y + b.h / 2;
    const group = (e) => (e.line.shape === 'same' ? (mid(e.other) < mid(e.box) ? 0 : 3) : e.line.shape === 'back' ? 2 : 1);
    const sides = new Map();
    for (const line of lines) {
      for (const e of line.p) {
        const k = e.box.key + (e.right ? '>' : '<');
        if (!sides.has(k)) sides.set(k, []);
        sides.get(k).push(e);
      }
    }
    for (const list of sides.values()) {
      list.sort((a, b) => group(a) - group(b) || (group(a) % 3 ? mid(a.other) - mid(b.other) : mid(b.other) - mid(a.other)) ||
        a.other.col - b.other.col || a.line.n - b.line.n);
      const n = list.length, box = list[0].box, m = Math.min(10, box.h / 6);
      const sp = n > 1 ? Math.min(PORT, (box.h - 2 * m) / (n - 1)) : 0, r = n > 1 ? Math.max(1.5, Math.min(PR, sp / 2)) : PR;
      list.forEach((e, k) => { e.y = mid(box) + (k - (n - 1) / 2) * sp; e.r = r; });
    }
    // The channels of each column, top to bottom: above its first card, between two, below its last.
    const chans = range(ncols).map((c) => {
      const ys = lay.cards.map((p, i) => (colOf[i] === c ? p.y : null)).filter((y) => y !== null).sort((a, b) => a - b);
      // Column 0's channel above the strip ends above the strip's label (audit 49 WO-4).
      const bottom = (y) => (c === 0 && lay.strip !== null && y === lay.strip + 12 ? lay.strip - 11 : y);
      return [{ kind: 'above', edge: ys[0], lines: [] }].concat(range(Math.max(0, ys.length - 1)).map((k) => ({ kind: 'between', top: ys[k] + CH, bottom: bottom(ys[k + 1]), lines: [] })),
        [{ kind: 'below', edge: ys[ys.length - 1] + CH, lines: [] }]);
    });
    const away = (ch, y) => (ch.kind === 'above' ? Math.max(0, y - ch.edge + GY / 2) : ch.kind === 'below' ? Math.max(0, ch.edge + GY / 2 - y) :
      y < ch.top ? ch.top - y : y > ch.bottom ? y - ch.bottom : 0);
    for (const line of lines) {
      if (line.shape !== 'fwd') continue;
      const want = line.p[1].y;
      line.cross = range(line.t.col - line.s.col - 1).map((k) => {
        const list = chans[line.s.col + 1 + k];
        const ch = list.reduce((best, q) => (away(q, want) < away(best, want) ? q : best));
        const pass = { line: line, ch: ch, want: want, key: line.p[0].y + line.p[1].y, y: want };
        ch.lines.push(pass);
        return pass;
      });
    }
    for (const ch of chans.flat()) {
      const ps = ch.lines;
      if (!ps.length) continue;
      if (ch.kind === 'between') {
        ps.sort((a, b) => a.key - b.key || a.line.n - b.line.n);
        const n = ps.length, sp = n > 1 ? Math.min(CHAN, (ch.bottom - ch.top - 2 * CEDGE) / (n - 1)) : 0;
        ps.forEach((q, k) => { q.y = (ch.top + ch.bottom) / 2 + (k - (n - 1) / 2) * sp; });
      } else if (ch.kind === 'below') {
        ps.sort((a, b) => a.want - b.want || a.line.n - b.line.n);
        ps.forEach((q, k) => { q.y = Math.max(q.want, ch.edge + GY / 2, k ? ps[k - 1].y + CHAN : -Infinity); });
      } else {
        ps.sort((a, b) => b.want - a.want || a.line.n - b.line.n);
        ps.forEach((q, k) => { q.y = Math.min(q.want, ch.edge - GY / 2, k ? ps[k - 1].y - CHAN : Infinity); });
      }
    }
    // A line's channel within ALIGN of its height in the column before (or of its port) takes that
    // height when the channel has room there (inside its bounds, CHAN / 2 from its other lines);
    // under 0.5 away it does when no other line of the channel is within 1 of that height. The
    // last, under 0.5 from the far port, moves to the port's height with those aligned to it, on
    // the same condition for each (audit 49 WO-6b). A line changes height only on a lane.
    const fits = (q, y) => (q.ch.kind === 'between' ? y >= q.ch.top + CEDGE && y <= q.ch.bottom - CEDGE : q.ch.kind === 'below' ? y >= q.ch.edge + GY / 2 :
      y <= q.ch.edge - GY / 2) && q.ch.lines.every((o) => o === q || Math.abs(o.y - y) >= CHAN / 2);
    const clear = (q, y) => q.ch.lines.every((o) => o === q || Math.abs(o.y - y) >= 1);
    for (const line of lines) {
      if (line.shape !== 'fwd' || !line.cross.length) continue;
      let prev = line.p[0].y;
      for (const q of line.cross) {
        const d = Math.abs(q.y - prev);
        if ((d < 0.5 && clear(q, prev)) || (d <= ALIGN && fits(q, prev))) q.y = prev;
        prev = q.y;
      }
      const end = line.p[1].y, from = prev;
      const moved = line.cross.filter((q) => q.y === from);
      if (from !== end && Math.abs(from - end) < 0.5 && moved.every((q) => clear(q, end))) for (const q of moved) q.y = end;
    }
    let lowest = -Infinity, highest = Infinity;
    for (const ch of chans.flat()) {
      for (const q of ch.lines) {
        if (ch.kind === 'below') lowest = Math.max(lowest, q.y);
        if (ch.kind === 'above') highest = Math.min(highest, q.y);
      }
    }
    // The lanes, gap by gap (gap g is right of column g, -1 the Used by band): `role` 0 the same
    // column, 1 going up, 2 going down.
    const gaps = range(ncols + 1).map(() => []);
    const track = (line, g, role, yin, yout) => {
      const seg = { n: line.n, line: line, role: role, yin: yin, yout: yout, g: g };
      gaps[g + 1].push(seg);
      line.segs.push(seg);
    };
    for (const line of lines) {
      const [a, b] = line.p;
      if (line.shape === 'same') track(line, line.s.col, 0, a.y, b.y);
      else if (line.shape === 'back') {
        track(line, line.s.col, 2, a.y, UNDER);
        track(line, line.t.col - 1, 1, UNDER, b.y);
      } else {
        const ys = [a.y].concat(line.cross.map((q) => q.y), [b.y]);
        for (let k = 0; k + 1 < ys.length; k++) {
          if (ys[k] !== ys[k + 1]) track(line, line.s.col + k, ys[k + 1] < ys[k] ? 1 : 2, ys[k], ys[k + 1]);
        }
      }
    }
    // Each gap as wide as the lanes of the lines shown by default need (the user's choice,
    // 2026-12-08: the lines between a pill and a card; every line with `all`, the bar's Lines), a
    // band at least BAND, a gap between columns GX; then the columns and the Uses pills placed
    // after them. A hovered or chosen card's other lines get lanes inside these widths (`lane`).
    const shownFirst = (line) => all || !line.inner;
    const room = (n, sp) => Math.max(0, n - 1) * sp + 2 * EDGE;
    const widths = gaps.map((segs, i) => {
      const n = segs.filter((s) => shownFirst(s.line)).length;
      return Math.max(i === 0 || i === ncols ? BAND : GX, room(n, LANE) <= GAP_MAX ? room(n, LANE) : Math.max(GAP_MAX, room(n, LANE_MIN)));
    });
    const left = [];
    let x = PW;
    const colX = [];
    for (let g = -1; g < ncols; g++) {
      left[g + 1] = x;
      x += widths[g + 1];
      if (g + 1 < ncols) { colX[g + 1] = x; x += CW; }
    }
    lay.cards.forEach((p, i) => { p.x = colX[colOf[i]]; });
    lay.x0 = colX[0];
    lay.innerW = colX[ncols - 1] + CW - colX[0];
    lay.xr = x;
    lay.uses.pos.forEach((p) => { p.x = x; });
    gaps.forEach((segs, i) => {
      segs.sort((a, b) => a.role - b.role || (a.role === 0 ? Math.abs(a.yout - a.yin) - Math.abs(b.yout - b.yin) :
        a.role === 1 ? a.yin - b.yin || a.yout - b.yout : b.yin - a.yin || b.yout - a.yout) || a.n - b.n);
      before(segs);
    });
    // Under the board, below every card and channel: the narrowest nearest; of two as wide, the
    // one whose ends are lower.
    const backs = lines.filter((line) => line.shape === 'back');
    const span = (line) => line.segs[0].g - line.segs[1].g;
    backs.sort((a, b) => span(a) - span(b) || (b.p[0].y + b.p[1].y) - (a.p[0].y + a.p[1].y) || a.n - b.n);
    const deep = backs.length > 1 ? Math.min(LANE, UNDER_H / (backs.length - 1)) : 0, base = Math.max(lay.bottom, lowest) + 14;
    backs.forEach((line, k) => { line.under = base + k * deep; });
    for (const line of lines) for (const e of line.p) e.x = e.box.x() + (e.right ? e.box.w : 0);
    // The lanes of the lines in `shown` (their indexes), in each gap's order within its width, and
    // their paths, from the importer's port to the arrowhead's tip at the other port's edge. A gap
    // holding more than its width was made for closes its lanes up, to TIGHT apart and then, past
    // that, closer still within a TIGHT_EDGE margin. The order of a gap's lanes is the same for any
    // set, so its rules hold whichever lines are drawn.
    function lane(shown) {
      gaps.forEach((segs, i) => {
        const on = segs.filter((s) => shown.has(s.n)), n = on.length, w = widths[i];
        let sp = n > 1 ? Math.min(LANE, (w - 2 * EDGE) / (n - 1)) : 0;
        if (sp && sp < TIGHT) sp = Math.min(TIGHT, (w - 2 * TIGHT_EDGE) / (n - 1));
        on.forEach((s, k) => { s.x = left[i] + w / 2 + (k - (n - 1) / 2) * sp; });
      });
      for (const line of lines) {
        if (!shown.has(line.n)) continue;
        const [a, b] = line.p, tip = { x: b.x + (b.right ? 1 : -1) * (b.r + 0.6), y: b.y };
        const pts = [{ x: a.x, y: a.y }];
        for (const s of line.segs) {
          pts.push({ x: s.x, y: s.yin === UNDER ? line.under : s.yin }, { x: s.x, y: s.yout === UNDER ? line.under : s.yout });
        }
        pts.push(tip);
        line.d = rounded(pts);
      }
    }
    const first = new Set(lines.filter(shownFirst).map((line) => line.n));
    lane(first);
    return { lines: lines, first: first, lane: lane, under: base + Math.max(0, backs.length - 1) * deep, top: Math.min(0, highest - 8) };
  }

  // ---- one level ----
  // `ctx`: {repo, body, goBoard(open, how), goSymbol(target), up(), find()}; `v` the answer.
  function show(ctx, v) {
    const cards = v.inside;
    const pillsOf = { used_by: v.used_by, uses: v.uses };
    const what = { repo: 'Repo', module: 'Module', folder: 'Folder', file: 'File' }[v.level] || 'Level';
    current = null;
    currentRepo = ctx.repo;
    const local = !readOnly();
    if (!cards.length && !v.used_by.length && !v.uses.length) {
      ctx.body.replaceChildren(wide(panel(v.title, null, sentence(v.level === 'file' ? 'This file has no symbols Beacon indexes.' :
        v.level === 'repo' ? 'This repo has no code or test files Beacon indexes yet.' : 'Nothing here: no code or test files.'))));
      return;
    }
    // The lines widen the gaps their lanes need, so they are worked out before anything is drawn.
    let lay = layout(v), wired = wires(v, lay, allLines);
    const c = canvas('Board of ' + v.title + ': ' + plural(cards.length, 'card') + ', what imports into them on the left and what they import on the right; the lists beside it have the same content');
    c.node.classList.remove('is3d');
    c.svg.classList.add('board');
    // The arrowheads in each kind's colour (app.css), beside the canvas's own.
    c.svg.querySelector('defs').append(...['import', 'test', 'package', 'use'].map((k) => sv('marker', { id: 'b-arrow-' + k, viewBox: '0 0 10 10', refX: 9, refY: 5,
      markerWidth: 8, markerHeight: 8, markerUnits: 'userSpaceOnUse', orient: 'auto' }, sv('path', { d: 'M0,1 L10,5 L0,9 z', class: 'mk bmk lk-' + k }))));
    const detail = el('div', {}), copyBox = el('div', { class: 'bcopybox' });
    const changedSum = () => {
      const ch = v.changed, n = ch.added + ch.modified + ch.deleted;
      return n ? el('p', { class: 'bchanged', text: 'Changed against HEAD: ' + [ch.modified ? num(ch.modified) + ' modified' : null, ch.added ? num(ch.added) + ' added' : null,
        ch.deleted ? num(ch.deleted) + ' deleted' : null].filter(Boolean).join(', ') }) : null;
    };
    const levelCard = () => pinCard(what, v.title, v.doc ? el('p', { class: 'bdoc', text: v.doc }) : null, el('p', { class: 'secondary', text: v.defines }), changedSum(),
      editorRow(v.level === 'file' ? v.file : null, 1));
    // An editor's link for a file or symbol (2.7): this machine only, by the Settings choice.
    function editorRow(path, line) {
      if (!path || readOnly()) return null;
      const href = boardEditorLink(editor(), v.worktree, path, line);
      return href ? el('div', { class: 'row' }, el('a', { class: 'btn beditor', href: href, text: 'Open in editor', title: href })) : null;
    }
    // Copy for the agent (9.4): the clipboard in a secure context (127.0.0.1), else a selected field.
    function copy(text, box) {
      const field = () => {
        const f = el('input', { type: 'text', class: 'bcopyfield', value: text, readonly: true, 'aria-label': 'Text to copy for the agent', spellcheck: 'false' });
        box.replaceChildren(el('p', { class: 'small muted', text: 'Copy this by hand:' }), f);
        f.focus();
        f.select();
      };
      if (window.isSecureContext && navigator.clipboard) {
        navigator.clipboard.writeText(text).then(() => box.replaceChildren(el('p', { class: 'small muted', text: 'Copied: ' + text })), field);
      } else field();
    }
    const copyButton = (text) => (text ? el('button', { type: 'button', class: 'bcopy-btn', text: '⧉ Copy for the agent', title: 'Copy ' + text,
      onclick: () => copy(text, copyBox) }) : null);
    // The chosen card's details at the top of the column.
    function details(i) {
      const card = cards[i];
      copyBox.replaceChildren();
      if (card.kind === 'more') {
        detail.replaceChildren(pinCard('More', card.label, el('p', { class: 'secondary', text: card.defines })),
          listSection(c, { title: 'Folded', none: 'Nothing.', items: v.folded.map((f) => ({ text: f.label, meta: KIND_WORD[f.kind] || f.kind,
            go: f.open ? () => ctx.goBoard(f.open) : null })) }));
        return;
      }
      const goIn = card.open ? () => ctx.goBoard(card.open) : card.kind === 'symbol' ? () => ctx.goSymbol(card.target) : null;
      const front = card.front && card.front.length ? el('p', { class: 'bfront-line' }, el('span', { class: 'label', text: 'Front door' }), ' ',
        card.front.map((f) => f.name + ' (' + num(f.uses) + ')').join(', ')) : null;
      // The tests impact names and its run: line (9.5); the notes, their lines on this machine (9.6).
      const t = card.tests;
      const tests = !t ? null : t.of !== undefined ? el('p', { class: 'facts', text: 'Tests: ' + num(t.count) + ' of its ' + plural(t.of, 'code file') + ' have a test' }) :
        el('div', { class: 'btests' }, el('p', { class: 'facts', text: t.count ? 'Tests impact names (' + num(t.count) + '):' : 'impact names no test for it' }),
          t.files && t.files.length ? el('ul', { class: 'blist' }, t.files.map((f) => el('li', { class: 'mono', text: f }))) : null,
          t.files && t.count > t.files.length ? el('p', { class: 'small muted', text: '… ' + num(t.count - t.files.length) + ' more' }) : null,
          t.run ? el('pre', { class: 'brun', text: t.run }) : null);
      const nb = notesBadge(card);
      const notes = nb ? el('div', { class: 'bnotes-list' }, el('p', { class: 'facts', text: 'Notes: ' + nb.words }),
        nb.lines.length ? el('ul', { class: 'blist' }, nb.lines.map((l) => el('li', { text: l }))) : null) : null;
      // What sessions did (decision 0081), on this machine.
      const did = local ? [card.heat ? el('p', { class: 'facts bheat-line', text: 'Heat: ' + heatWords(card.heat) }) : null,
        card.missed ? el('p', { class: 'facts bmiss-line', text: missWords(card) + '.' }) : null,
        card.edited ? el('p', { class: 'facts bedit-line', text: editWords(card) + '.' }) : null] : [];
      detail.replaceChildren(pinCard(KIND_WORD[card.kind] || card.kind, card.label,
        card.path || card.sub ? el('p', { class: 'path', text: card.kind === 'symbol' ? card.path + ':' + card.line : card.path || card.sub }) : null,
        card.doc ? el('p', { class: 'bdoc', text: card.doc }) : null,
        el('p', { class: 'secondary', text: card.defines }),
        el('p', { class: 'facts', text: figures(card) + (tagText(card) ? ' · ' + tagText(card) : '') }),
        front, tests, notes, did,
        el('div', { class: 'row' }, goIn ? el('button', { type: 'button', class: 'primary', text: card.kind === 'symbol' ? 'Open symbol' : 'Go in', onclick: goIn }) : null,
          copyButton(copyText(card))),
        editorRow(card.kind === 'code' || card.kind === 'test' || card.kind === 'symbol' ? card.path : null, card.line || 1),
        copyBox));
    }
    // An outside package's details (section 4): it opens no level.
    function pillDetails(p) {
      if (chosen >= 0) { chosen = -1; lit(); }
      copyBox.replaceChildren();
      detail.replaceChildren(pinCard('Package', p.label, el('p', { class: 'secondary', text: p.defines || plural(p.count, 'import') }),
        el('p', { class: 'small muted', text: 'An outside package the repo\'s manifest declares.' }),
        el('div', { class: 'row' }, copyButton(copyText(p))), copyBox));
    }

    // The lines' colours (decision 0080, Lines): what each kind means at this level.
    const use = v.level === 'file';
    const lineKey = (kind, text) => el('span', {}, sv('svg', { class: 'gkey', viewBox: '0 0 28 10', 'aria-hidden': 'true' },
      sv('path', { d: 'M1,5 H27', class: 'bkey lk-' + kind })), el('span', { text: text }));
    const legend = [el('span', { class: 'gmeta', text: use ? 'Lines, user to used, by count:' : 'Lines, importer to imported, by count:' }),
      lineKey(use ? 'use' : 'import', use ? 'a use' : 'an import'), lineKey('test', 'from tests'), use ? null : lineKey('package', 'to a package'),
      lineKey('on', 'the chosen card\'s'),
      el('span', { class: 'btag-key' }, el('span', { class: 'btag', text: 'Changed' }), ' against HEAD'),
      local ? el('span', { class: 'gmeta', text: 'Left bar: built-in reads and edits in 14 days' }) : null,
      local && sessionOf(ctx.repo) ? el('span', { class: 'btag-key' }, el('span', { class: 'btag bedit', text: 'Edited' }), ' by the chosen session') : null];
    const help = 'Cards in the middle are what this level holds; pills on the left import into them, pills on the right are imported by them. ' +
      (use ? 'A line joins two cards when a symbol of one uses the other, from the user\'s right side to the left side of what it uses; ' :
        'A line joins two cards an import joins, from the importer\'s right side to the left side of what it imports; ') +
      'between cards only those of the card under the pointer or chosen are drawn, unless Lines is on. Each line ends at its own dot on a card\'s side and runs on its own track ' +
      'between the columns; a line from a card further right goes round under the board. ' + (use ? 'Purple: a use' : 'Grey: an import') +
      '; amber: from a test file or a group of tests only; teal: to an outside package; blue: the lines of the card under the pointer or chosen, drawn over the others. ' +
      'The thicker the line, the more ' + (use ? 'uses' : 'imports') + ' it carries (1 or 2, 3 to 9, 10 or more). ' +
      'A click chooses a card, a double click or Enter goes in, Backspace goes up; Escape or a click on the empty board clears the choice. ' +
      'Drag to pan, the wheel zooms; zoomed out below 60%, the cards show their titles larger and leave out their descriptions and figures. ' +
      'The arrow keys move between cards, 0 fits, F fills the window, / searches. ' +
      '✓ counts the tests impact names for a file (tests M/N: a folder\'s files with a test); ◆ counts the decisions and dead ends (red) noted about it.' +
      (local ? ' The bar on a card\'s left edge rises with the built-in reads and edits sessions made under it in 14 days (1, 3, 10, 30, more; Beacon\'s read is not counted); ⚑ marks files agents ' +
        'touched next after a locate answer that did not rank them first, at least twice in the newest misses report. Recent work lists the sessions of the ' +
        'last 7 days that edited files here; choosing one tags its files Edited and narrows the bars to its reads and edits.' : '');
    const drawn = drawing(c, legend, help);
    // Recent work (decision 0081): the sessions of the last 7 days that edited files here.
    const recentBox = el('section', { class: 'panel brecent', 'aria-label': 'Recent work' });
    function pickSession(id) {
      chosenSession = sessionOf(ctx.repo) === id ? null : { repo: ctx.repo, id: id };
      ctx.redraw();
    }
    function recentPanel() {
      recentBox.hidden = !recentOpen;
      if (!recentOpen) { recentBox.replaceChildren(); return; }
      const head = el('div', { class: 'panel-head' }, el('h2', { text: 'Recent work' }), el('span', { class: 'gcount', text: 'last 7 days' }));
      const body = (...parts) => el('div', { class: 'panel-body' }, ...parts);
      recentBox.replaceChildren(head, body(el('p', { class: 'small muted', text: 'Loading…' })));
      const when = (t) => new Date(t * 1000).toLocaleString([], { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' });
      const files = (list) => el('ul', { class: 'blist' }, list.map((f) => el('li', { class: 'mono', text: f })));
      api('stats.recent', { repo: ctx.repo }).then((r) => {
        if (!recentBox.isConnected) return;
        const chosen = sessionOf(ctx.repo);
        recentBox.replaceChildren(head, body(!r.sessions.length ? el('p', { class: 'small muted', text: 'No session edited files in this repo in the last 7 days.' })
          : el('p', { class: 'small muted', text: 'Choose a session to tag the files it edited; choose it again to clear.' }),
        r.sessions.map((x) => el('div', { class: 'bsession' },
          el('button', { type: 'button', class: 'bsession-btn', 'aria-pressed': String(x.session === chosen), title: 'Session ' + x.session, onclick: () => pickSession(x.session) },
            el('span', { class: 'bswhen', text: when(x.last) }), el('span', { class: 'muted', text: ' · ' + plural(x.files.length, 'file') +
              (x.agents.length ? ' · ' + plural(x.agents.length, 'subagent') : '') }),
            x.worktree ? el('span', { class: 'bswt path', text: 'in ' + x.worktree }) : null,
            x.note ? el('span', { class: 'bsnote', text: x.note }) : null),
          el('details', { class: 'bsfiles' }, el('summary', { text: 'Files' }), files(x.files),
            x.agents.map((a) => el('details', { class: 'bsagent' }, el('summary', { text: 'Subagent ' + a.agent + ' · ' + plural(a.files.length, 'file') }), files(a.files))))))));
      }, (e) => { if (recentBox.isConnected) recentBox.replaceChildren(head, body(el('p', { class: 'small muted', text: 'Recent work could not be read: ' + e.message }))); });
    }
    columns(ctx.body, drawn, side([detail], local ? recentBox : null,
      listSection(c, { title: 'Inside', sorts: [['As drawn', null], h.BY_NAME], none: 'Nothing.',
        items: lay.order.concat(range(cards.length).filter((i) => !lay.order.includes(i))).map((i) => ({ key: 'b:' + cards[i].id, text: cards[i].label,
          meta: (KIND_WORD[cards[i].kind] || cards[i].kind) + ' · ' + figures(cards[i]) + (tagText(cards[i]) ? ' · ' + tagText(cards[i]) : ''), go: () => choose(i) })) }),
      listSection(c, { title: 'Used by', none: 'Nothing here imports into it.', total: v.used_by.length + v.used_by_more, what: 'importers',
        items: v.used_by.map((p) => ({ key: 'b:' + p.id, text: p.label, meta: plural(p.count, 'import') + ' into it', go: p.open ? () => ctx.goBoard(p.open) : null })) }),
      listSection(c, { title: 'Uses', none: 'It imports nothing here.', total: v.uses.length + v.uses_more, what: 'imports',
        items: v.uses.map((p) => ({ key: 'b:' + p.id, text: p.label, meta: p.kind === 'package' ? 'package · ' + (p.defines || plural(p.count, 'import')) : plural(p.count, 'import') + ' from it',
          go: p.open ? () => ctx.goBoard(p.open) : p.kind === 'package' ? () => pillDetails(p) : null })) })));
    const bLines = el('button', { type: 'button', text: 'Lines', title: 'Draw every line between cards, not only those of the card under the pointer or chosen' });
    const bTags = el('button', { type: 'button', text: 'Changed', title: 'Show what changed against HEAD on the cards' });
    const apply = () => {
      bLines.setAttribute('aria-pressed', String(allLines));
      bTags.setAttribute('aria-pressed', String(tags));
      c.svg.classList.toggle('lines-all', allLines);
      c.svg.classList.toggle('no-tags', !tags);
      c.svg.querySelectorAll('.bedit-g').forEach(editAt);
    };
    // Lines lays the level out again: the gaps fit every line, or only those shown first.
    bLines.addEventListener('click', () => {
      allLines = !allLines;
      apply();
      lay = layout(v);
      wired = wires(v, lay, allLines);
      laned = null;
      place();
      lit();
    });
    bTags.addEventListener('click', () => { tags = !tags; apply(); });
    const bRecent = local ? el('button', { type: 'button', text: 'Recent work', 'aria-pressed': String(recentOpen), title: 'The sessions of the last 7 days that edited files here' }) : null;
    if (bRecent) {
      bRecent.addEventListener('click', () => {
        recentOpen = !recentOpen;
        bRecent.setAttribute('aria-pressed', String(recentOpen));
        // Closing the panel lets go of the session chosen in it.
        if (!recentOpen && sessionOf(ctx.repo)) { chosenSession = null; ctx.redraw(); return; }
        recentPanel();
      });
    }
    barButtons(c, drawn, [bTags, bLines, bRecent].filter(Boolean));
    apply();
    if (local) recentPanel();

    // ---- drawing ----
    let cardEls = [], pillEls = { used_by: [], uses: [] }, lineEls = [], layers = null, shown = new Set(), laned = null, labelsLayer = null, chosen = -1, hovered = -1, hits = null;
    // Each line: its ends (card indexes, or pill ids) and its element.
    function draw() {
      const parts = [], lines = [], cardsG = [];
      cardEls = []; pillEls = { used_by: [], uses: [] }; lineEls = [];
      // The three headings.
      parts.push(sv('text', { class: 'bhead', x: 0, y: 14 }, 'USED BY'), sv('text', { class: 'bhead', x: lay.x0, y: 14, 'data-at': 'x0' }, clip('INSIDE ' + v.title.toUpperCase(), 60)),
        sv('text', { class: 'bhead', x: lay.xr, y: 14, 'data-at': 'xr' }, 'USES'));
      if (!v.used_by.length) parts.push(sv('text', { class: 'dim', x: 0, y: HEAD + 14 }, v.level === 'repo' ? '—' : 'nothing imports into it'));
      if (!v.uses.length) parts.push(sv('text', { class: 'dim', x: lay.xr, y: HEAD + 14, 'data-at': 'xr' }, v.level === 'repo' ? '—' : 'it imports nothing here'));
      if (!cards.length) parts.push(sv('text', { class: 'dim', x: lay.x0, y: HEAD + 14, 'data-at': 'x0' }, v.level === 'file' ? 'no symbols Beacon indexes' : 'no code or test files'));
      if (lay.strip !== null) parts.push(sv('text', { class: 'dim', x: lay.x0, y: lay.strip, 'data-at': 'x0' }, 'no line to another card (' + lay.lone + ')'));
      // The lines under the cards, their ports above them (decision 0080, Lines).
      const ports = [];
      for (const line of wired.lines) {
        const words = line.s.item.label + (use ? ' uses ' : ' imports ') + line.t.item.label + ': ' + plural(line.count, use ? 'use' : 'import');
        const cls = ' lk-' + line.kind + (line.inner ? ' binner' : '');
        // A line not shown first gets its path when a card it touches is hovered or chosen (`lit`).
        const path = sv('path', { class: 'edge bline', d: line.d || '', 'stroke-width': width(line.count).toFixed(1) });
        const hit = sv('path', { class: 'bhitline', d: line.d || '' }, svTitle(words));
        const g = sv('g', { class: 'blink' + cls, 'data-from': line.l.from, 'data-to': line.l.to }, path, hit);
        const dots = sv('g', { class: 'bports' + cls, 'data-from': line.l.from, 'data-to': line.l.to },
          line.p.map((e) => sv('circle', { class: 'bport', cx: f1(e.x), cy: f1(e.y), r: f1(e.r) })));
        lineEls.push({ g: g, dots: dots, path: path, hit: hit, ends: line.ends, count: line.count, p: line.p });
        lines.push(g);
        ports.push(dots);
      }
      // The cards.
      cards.forEach((card, i) => {
        const p = lay.cards[i];
        const g = sv('g', { class: 'node bcard k-' + card.kind, transform: 'translate(' + p.x + ',' + p.y + ')', 'data-id': card.id },
          svTitle(card.label + (card.path ? '\n' + card.path : '') + '\n' + (card.doc || card.defines) + '\n' + figures(card) +
            (local && card.heat ? '\n' + heatWords(card.heat) : '') + (local && card.missed ? '\n' + missWords(card) : '')),
          sv('rect', { class: 'shape', width: CW, height: CH }),
          sv('rect', { class: 'bring', x: -3, y: -3, width: CW + 6, height: CH + 6 }),
          icon(card.kind, 10, 10),
          sv('text', { class: 'btitle', x: 30, y: 21 }, tail(card.label, 27)),
          // Below 60% scale (semantic zoom) only this larger title shows, with the badges and tags.
          sv('text', { class: 'btitlez', x: 30, y: 48 }, tail(card.label, 15)),
          card.sub ? sv('text', { class: 'bsub', x: 30, y: 36 }, tail(card.sub, 30)) : null,
          sv('text', { class: 'bdesc' + (card.doc ? ' isdoc' : ''), x: 10, y: 55 }, clip(card.doc || card.defines, 37)),
          sv('text', { class: 'bfoot', x: 10, y: CH - 9 }, clip(figures(card), 30)),
          sv('text', { class: 'bmatch', x: 10, y: CH - 9 }, ''));
        // The test and notes badges, right of the front door; a click chooses the card, whose
        // details list the tests and the notes.
        let right = CW - 10;
        for (const b of [notesBadge(card), testBadge(card), missBadge(card)].filter(Boolean)) {
          if (b.short && right - (badgeText(b).length * 6.2 + 10) < 10) b.parts = [b.short];
          const w = badgeText(b).length * 6.2 + 10;
          right -= w;
          const bg = sv('g', { class: 'bbadge ' + b.cls, transform: 'translate(' + right.toFixed(1) + ',63)' }, svTitle(b.title),
            sv('rect', { width: w.toFixed(1), height: 15 }), sv('text', { x: 5, y: 11 }, b.parts));
          bg.addEventListener('click', (e) => { e.stopPropagation(); choose(i); });
          bg.addEventListener('dblclick', (e) => e.stopPropagation());
          g.append(bg);
          right -= 5;
        }
        // The front door: up to three chips.
        let cx = 10;
        for (const f of card.front || []) {
          const t = clip(f.name, 16) + ' ' + num(f.uses), w = t.length * 6.2 + 10;
          if (cx + w > right) break;
          g.append(sv('g', { class: 'bchip', transform: 'translate(' + cx + ',63)' }, svTitle(f.name + ': ' + plural(f.uses, 'use') + ' from outside'),
            sv('rect', { width: w.toFixed(1), height: 15 }), sv('text', { x: 5, y: 11 }, t)));
          cx += w + 5;
        }
        const tag = tagText(card);
        let tagX = CW - 10;
        if (tag) {
          const w = tag.length * 6 + 10;
          tagX -= w + 5;
          g.append(sv('g', { class: 'btag-g', transform: 'translate(' + (CW - 10 - w).toFixed(1) + ',' + TAG_Y + ')' }, sv('rect', { width: w.toFixed(1), height: 15 }),
            sv('text', { x: 5, y: 11 }, tag)));
        }
        // A chosen session's edits (decision 0081): a purple tag beside the change tag, in its
        // place when Changed hides the change tags (`editAt`).
        if (local && card.edited) {
          const t = isFile(card) ? 'Edited' : num(card.edited) + ' edited', w = t.length * 6 + 10;
          const e = sv('g', { class: 'bedit-g', 'data-x': (tagX - w).toFixed(1), 'data-x0': (CW - 10 - w).toFixed(1) }, svTitle(editWords(card)),
            sv('rect', { width: w.toFixed(1), height: 15 }), sv('text', { x: 5, y: 11 }, t));
          editAt(e);
          g.append(e);
        }
        // The heat (decision 0081): five steps on the left edge, lit from the bottom up to the
        // card's step, in that step's colour.
        if (local && card.heat && card.heat.step) {
          const sh = (CH - 16) / 5;
          g.append(sv('g', { class: 'bheat h' + card.heat.step }, svTitle(heatWords(card.heat)),
            range(5).map((k) => sv('rect', { class: k < card.heat.step ? 'on' : null, x: 1.5, y: (CH - 8 - (k + 1) * sh + 1).toFixed(1), width: 4, height: (sh - 2).toFixed(1) }))));
        }
        const text = copyText(card);
        if (text) {
          const b = sv('g', { class: 'bcopy', transform: 'translate(' + (CW - 26) + ',6)', 'aria-hidden': 'true' }, svTitle('Copy for the agent: ' + text),
            sv('rect', { width: 20, height: 20 }), sv('text', { x: 10, y: 14, 'text-anchor': 'middle' }, '⧉'));
          b.addEventListener('click', (e) => { e.stopPropagation(); choose(i); copy(text, copyBox); });
          b.addEventListener('dblclick', (e) => e.stopPropagation());
          g.append(b);
        }
        const goIn = card.open ? () => ctx.goBoard(card.open) : card.kind === 'symbol' ? () => ctx.goSymbol(card.target) : () => choose(i);
        c.interactive(g, (KIND_WORD[card.kind] || card.kind) + ' ' + card.label + ', ' + (card.doc || card.defines) + ', ' + figures(card) + (tag ? ', ' + tag : ''),
          () => choose(i), goIn, 'b:' + card.id);
        g.addEventListener('mouseenter', () => { hovered = i; lit(); });
        g.addEventListener('mouseleave', () => { if (hovered === i) { hovered = -1; lit(); } });
        cardEls.push(g);
        cardsG.push(g);
      });
      // The pills.
      const pillGs = [];
      for (const side of ['used_by', 'uses']) {
        pillsOf[side].forEach((p, k) => {
          const at = lay[side].pos[k];
          const g = sv('g', { class: 'node bpill k-' + p.kind, transform: 'translate(' + at.x + ',' + at.y.toFixed(1) + ')', 'data-id': p.id },
            svTitle(p.label + ': ' + (p.defines || plural(p.count, 'import') + (side === 'used_by' ? ' into it' : ' from it'))),
            sv('rect', { class: 'shape', width: PW, height: PH }), icon(p.kind, 8, 8),
            sv('text', { class: 'bplabel', x: 28, y: 19 }, tail(p.label, 19)), sv('text', { class: 'bplabelz', x: 28, y: 22 }, tail(p.label, 11)),
            sv('text', { class: 'bpcount', x: PW - 10, y: 19, 'text-anchor': 'end' }, num(p.count)));
          // A package opens no level: its pill shows its details, with the text to copy.
          const go = p.open ? () => ctx.goBoard(p.open) : p.kind === 'package' ? () => pillDetails(p) : () => {};
          c.interactive(g, (side === 'used_by' ? 'imports into it: ' : 'imported by it: ') + p.label + ', ' + (p.defines || plural(p.count, 'import')), go, go, 'b:' + p.id);
          pillEls[side].push(g);
          pillGs.push(g);
        });
        const more = side === 'used_by' ? v.used_by_more : v.uses_more;
        if (more) parts.push(sv('text', { class: 'dim', x: side === 'used_by' ? 0 : lay.xr, y: lay[side].bottom + 20, 'data-at': side === 'used_by' ? null : 'xr' }, '+' + num(more) + ' more'));
      }
      labelsLayer = sv('g', { class: 'bcounts', 'aria-hidden': 'true' });
      // The lines and the ports each in two groups: in the answer's order, and the lit ones over them.
      layers = { lines: sv('g', {}, lines), linesOn: sv('g', {}), ports: sv('g', {}, ports), portsOn: sv('g', {}) };
      shown = new Set();
      c.layer.append(sv('g', {}, parts), sv('g', {}, layers.lines, layers.linesOn), sv('g', {}, cardsG, pillGs),
        sv('g', { 'aria-hidden': 'true' }, layers.ports, layers.portsOn), labelsLayer);
      laned = null;
      place();
      lit();
      if (hits) mark(hits);
    }

    // Places what the gaps' widths move (decision 0080, Lines): the cards, the Uses pills, the
    // texts at the inside and Uses columns, the ports; then the bounds and the fit.
    function place() {
      cardEls.forEach((g, i) => g.setAttribute('transform', 'translate(' + lay.cards[i].x + ',' + lay.cards[i].y + ')'));
      pillEls.uses.forEach((g, k) => g.setAttribute('transform', 'translate(' + lay.uses.pos[k].x + ',' + lay.uses.pos[k].y.toFixed(1) + ')'));
      c.svg.querySelectorAll('[data-at]').forEach((t) => t.setAttribute('x', lay[t.dataset.at]));
      lineEls.forEach((line, k) => {
        line.p = wired.lines[k].p;
        line.dots.querySelectorAll('.bport').forEach((q, j) => q.setAttribute('cx', f1(line.p[j].x)));
      });
      c.setBounds(-16, wired.top - 8, lay.xr + PW + 16, wired.under + 20);
      c.fit(false, 0.95, 1);
    }

    // What is lit: the lines of the hovered or chosen card (all with Lines); with a choice, the
    // cards and pills without a line to it dimmed, its pills bordered, its lines' counts shown.
    function lit() {
      const focus = chosen >= 0 ? chosen : hovered;
      const touches = (line, i) => line.ends.includes(i);
      // The lit lines over the others, their ports over the other ports, the rest in the answer's
      // order; only the lines whose state changes move (audit 49 WO-5).
      const now = new Set();
      if (focus >= 0) lineEls.forEach((line, k) => { if (touches(line, focus)) now.add(k); });
      // The lines drawn: those shown first and the hovered or chosen card's, whose lanes go in the
      // gaps as they are, so no card moves (the user's choice, 2026-12-08).
      const want = new Set(wired.first);
      now.forEach((k) => want.add(k));
      const key = [...want].sort((a, b) => a - b).join(',');
      if (key !== laned && lineEls.length) {
        laned = key;
        wired.lane(want);
        for (const k of want) {
          const d = wired.lines[k].d;
          if (lineEls[k].path.getAttribute('d') !== d) { lineEls[k].path.setAttribute('d', d); lineEls[k].hit.setAttribute('d', d); }
        }
      }
      if (layers) {
        for (const k of [...shown].filter((q) => !now.has(q)).sort((a, b) => b - a)) {
          let j = k + 1;
          while (j < lineEls.length && now.has(j)) j++;
          const next = lineEls[j];
          lineEls[k].g.classList.remove('on');
          lineEls[k].dots.classList.remove('on');
          layers.lines.insertBefore(lineEls[k].g, next ? next.g : null);
          layers.ports.insertBefore(lineEls[k].dots, next ? next.dots : null);
        }
        for (const k of [...now].filter((q) => !shown.has(q)).sort((a, b) => a - b)) {
          lineEls[k].g.classList.add('on');
          lineEls[k].dots.classList.add('on');
          layers.linesOn.append(lineEls[k].g);
          layers.portsOn.append(lineEls[k].dots);
        }
        shown = now;
      }
      c.svg.classList.toggle('bsel', chosen >= 0);
      if (labelsLayer) labelsLayer.replaceChildren();
      const linked = new Set(), placed = [];
      if (chosen >= 0) {
        linked.add(chosen);
        for (const line of lineEls) {
          if (!touches(line, chosen)) continue;
          for (const e of line.ends) linked.add(e);
          // The count sits at the line's other end, beside the port it reaches there, clear of
          // that side's ports and of the arrowhead. Each line ends at its own card or pill; two
          // lines to one card of the same column (one each way) end on one side, so a label that
          // would overlap one placed before moves outward, away from the side's ports.
          const t = num(line.count), w = t.length * 6.5 + 8, far = line.ends[0] === chosen, e = line.p[far ? 1 : 0];
          let x = !e.right ? e.x - e.r - 11 - w : e.x + e.r + (far ? 11 : 4);
          const y = e.y;
          for (let b; (b = placed.find((q) => x < q.x + q.w + 2 && q.x < x + w + 2 && y - 8 < q.y + 8 && q.y - 8 < y + 8));) {
            x = e.right ? b.x + b.w + 3 : b.x - w - 3;
          }
          placed.push({ x: x, y: y, w: w });
          labelsLayer.append(sv('g', { transform: 'translate(' + x.toFixed(1) + ',' + (y - 8).toFixed(1) + ')' },
            sv('rect', { width: w.toFixed(1), height: 16 }), sv('text', { x: (w / 2).toFixed(1), y: 12, 'text-anchor': 'middle' }, t)));
        }
      }
      cardEls.forEach((g, i) => { g.classList.toggle('dim', chosen >= 0 && !linked.has(i)); g.classList.toggle('chosen', i === chosen); });
      for (const side of ['used_by', 'uses']) {
        pillEls[side].forEach((g, k) => {
          const on = linked.has(side + ':' + pillsOf[side][k].id);
          g.classList.toggle('dim', chosen >= 0 && !on);
          g.classList.toggle('linked', chosen >= 0 && on);
        });
      }
    }
    function choose(i) {
      chosen = i;
      lit();
      details(i);
    }
    function clear() {
      if (chosen < 0) return;
      chosen = -1;
      lit();
      copyBox.replaceChildren();
      detail.replaceChildren(levelCard());
    }
    // Search lights the board (9.3): the answer's file paths matched to the cards.
    function mark(r) {
      hits = r;
      const paths = r ? r.files.map((f) => ({ path: f.path, module: f.module })).concat(r.symbols.map((s) => ({ path: s.path, module: s.module }))) : [];
      cards.forEach((card, i) => {
        const g = cardEls[i];
        if (!g) return;
        let n = 0;
        if (card.kind === 'code' || card.kind === 'test') n = paths.some((p) => p.path === card.path) ? 1 : 0;
        else if (card.kind === 'symbol') n = r ? r.symbols.filter((s) => s.path === card.path && s.start >= card.start && s.start <= card.end).length : 0;
        else if (card.kind === 'module' && card.open && card.open.module !== undefined) n = paths.filter((p) => p.module === card.label).length;
        else if (card.kind === 'folder') {
          const prefix = card.path === null ? null : card.path, direct = card.open && card.open.direct;
          const mod = card.open ? card.open.module : undefined;
          // A folder of the files in no module holds no module's file, whatever its path.
          n = paths.filter((p) => (prefix === null ? p.module === null : p.path.startsWith(prefix) && (mod === undefined ? !v.with_modules || p.module === null : p.module === mod) &&
            !(direct && p.path.slice(prefix.length).includes('/')))).length;
        }
        const ring = n > 0 && (card.kind === 'code' || card.kind === 'test' || card.kind === 'symbol');
        g.classList.toggle('hit', ring);
        const m = g.querySelector('.bmatch');
        m.textContent = n > 0 && !ring ? num(n) + (n === 1 ? ' match' : ' matches') + ' inside' : '';
        g.classList.toggle('matches', n > 0 && !ring);
      });
    }
    current = {
      results(r) { mark(r); },
      // Enter in the search box: into the first card with a hit, in layout order.
      enter() {
        if (!hits) return false;
        const i = lay.order.concat(range(cards.length)).find((k) => cardEls[k] && (cardEls[k].classList.contains('hit') || cardEls[k].classList.contains('matches')));
        if (i === undefined) return false;
        const card = cards[i];
        if (card.open) ctx.goBoard(card.open, 'search');
        else if (card.kind === 'symbol') ctx.goSymbol(card.target);
        else return false;
        return true;
      },
      owner: c.node,
    };
    c.svg.addEventListener('click', (e) => { if (!e.target.closest('.bcard, .bpill')) clear(); });
    c.svg.addEventListener('keydown', (e) => {
      if (e.altKey || e.ctrlKey || e.metaKey) return;
      if (e.key === 'Escape') { if (chosen >= 0) { e.preventDefault(); clear(); } }
      else if (e.key === 'Backspace') { e.preventDefault(); ctx.up(); }
      else if (e.key === '0') { e.preventDefault(); c.fit(false, 0.95, 1); }
    });
    ctx.body.addEventListener('keydown', (e) => {
      if (e.key !== '/' || e.altKey || e.ctrlKey || e.metaKey || e.target.closest('input, select, textarea')) return;
      e.preventDefault();
      ctx.find();
    });
    detail.replaceChildren(levelCard());
    c.paint(draw, true);
    c.followSize();
    // Semantic zoom (2.5): below 60% scale, descriptions and footers hide and titles grow.
    c.scaled((k) => c.svg.classList.toggle('bfar', k < 0.6));
  }

  return { show: show, current: () => (current && current.owner.isConnected ? current : null), layout: layout, session: sessionOf };
};
window.beaconBoard.editorLink = boardEditorLink;
window.beaconBoard.EDITORS = BOARD_EDITORS;
