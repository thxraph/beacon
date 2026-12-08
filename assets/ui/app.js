'use strict';
// Beacon's page. Every value from the server goes into the page as text; no markup is built
// from strings. One function per view, one helper for API calls. See docs/ui.md and decision
// 0052 (the views: Activity, Repos, Graph, Savings, Settings).
(function () {
  const KEY = 'beacon-token';
  const app = document.getElementById('app');

  // The 403 page loads this script too: if this tab holds a token, try it once.
  if (!app) {
    let saved = null;
    try {
      saved = sessionStorage.getItem(KEY);
      sessionStorage.removeItem(KEY);
    } catch (e) { /* storage blocked: nothing to retry */ }
    if (saved) location.replace('/?t=' + encodeURIComponent(saved) + location.hash);
    return;
  }

  let token = new URLSearchParams(location.search).get('t');
  try {
    if (token) sessionStorage.setItem(KEY, token);
    else token = sessionStorage.getItem(KEY);
  } catch (e) { /* the token then lives only in this variable */ }
  history.replaceState(null, '', '/' + location.hash);

  const dialog = document.getElementById('dialog');

  // A call belongs to the route that made it: route() aborts the calls of the route it leaves,
  // so they free the browser's connections, and an aborted call never settles, so nothing that
  // waits on it runs. `kept`: the call belongs to the page instead (the Repos tab's count).
  let calls = new AbortController();
  // `stats.overview` calls in the order they were sent: an answer older than one already taken
  // (the page's first cheap call, held up behind a sync) does not set the Repos tab's count back.
  let overviewSent = 0, overviewTaken = 0;
  async function api(method, params, kept) {
    const signal = kept ? new AbortController().signal : calls.signal;
    const turn = method === 'stats.overview' ? ++overviewSent : 0;
    let res;
    try {
      res = await fetch('/api/' + method, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json', 'X-Beacon-Token': token || '' },
        body: JSON.stringify(params || {}),
        signal: signal,
      });
    } catch (e) {
      if (signal.aborted) return new Promise(() => {});
      throw new Error('the daemon does not answer; run beacon ui again');
    }
    let body = null;
    try { body = await res.json(); } catch (e) { /* not JSON */ }
    if (signal.aborted) return new Promise(() => {});
    if (!body) throw new Error('the daemon answered ' + res.status);
    if (!body.ok) throw new Error(body.error || 'the daemon answered ' + res.status);
    if (turn > overviewTaken) { overviewTaken = turn; seenOverview(body.result); }
    return body.result;
  }

  // el('div', {class: 'x', onclick: fn}, child, 'text', ...): attributes, listeners, children.
  function el(tag, attrs, ...children) {
    const node = document.createElement(tag);
    for (const [k, v] of Object.entries(attrs || {})) {
      if (v === null || v === undefined || v === false) continue;
      if (k.startsWith('on')) node.addEventListener(k.slice(2), v);
      else if (k === 'text') node.textContent = v;
      else node.setAttribute(k, v === true ? '' : String(v));
    }
    for (const c of children.flat()) {
      if (c === null || c === undefined || c === false) continue;
      node.append(c instanceof Node ? c : document.createTextNode(String(c)));
    }
    return node;
  }

  const NUMBER = new Intl.NumberFormat('en-US');
  const num = (n) => (typeof n === 'number' ? NUMBER.format(n) : '-');
  const when = (t) => (t ? new Date(t * 1000).toLocaleString() : 'never');
  // A large count in a few characters: 37.3M, 412k, 9.8k, 950.
  function short(n) {
    if (typeof n !== 'number') return '-';
    if (n >= 1e6) return (n / 1e6).toFixed(n >= 1e8 ? 0 : 1) + 'M';
    if (n >= 1e4) return Math.round(n / 1e3) + 'k';
    if (n >= 1e3) return (n / 1e3).toFixed(1) + 'k';
    return String(n);
  }
  const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
  // `YYYY-MM-DD` as `24 Nov`.
  const dayName = (date) => { const p = date.split('-'); return Number(p[2]) + ' ' + MONTHS[Number(p[1]) - 1]; };
  // Unix seconds as `24 Nov 09:24` in the browser's time.
  function stamp(t) {
    if (!t) return 'never';
    const d = new Date(t * 1000);
    return d.getDate() + ' ' + MONTHS[d.getMonth()] + ' ' + String(d.getHours()).padStart(2, '0') + ':' + String(d.getMinutes()).padStart(2, '0');
  }
  function uptime(s) {
    const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60);
    return h ? h + 'h ' + m + 'm' : m ? m + 'm' : s + 's';
  }
  const badge = (text, kind) => el('span', { class: 'badge ' + (kind || text), text: text });
  const errorBox = () => el('p', { class: 'error', role: 'alert' });
  function panel(title, extra, ...body) {
    return el('section', { class: 'panel' },
      el('div', { class: 'panel-head' }, el('h2', { text: title }), extra), ...body);
  }
  // A panel of the new views: its title with a line under it, its width in the 12-column grid
  // (`span`), something at its right (`extra`), then its body.
  function card(o, ...body) {
    return el('section', { class: 'panel' + (o.span ? ' span-' + o.span : '') },
      el('div', { class: 'panel-head' },
        el('div', {}, el('h2', { text: o.title }), o.sub ? el('p', { class: 'sub', text: o.sub }) : null),
        o.extra ? el('div', { class: 'end' }, o.extra) : null),
      ...body);
  }
  // The view's header under the top bar (decision 0054): the crumbs line, `Beacon` then
  // `crumbs` (text or nodes; the title when null), the title, and the view's controls at its
  // right (`tools`: the period picker, the repo select, buttons). route() sets it to the tab's
  // title and no controls; a view sets it again when it draws.
  const crumbsLine = document.getElementById('crumbs');
  const titleLine = document.getElementById('view-title');
  const headTools = document.getElementById('head-tools');
  function viewHead(title, crumbs, ...tools) {
    crumbsLine.replaceChildren(...['Beacon'].concat(crumbs || [title]).flatMap((c, i) => (i ? [' · ', c] : [c])));
    titleLine.textContent = title;
    headTools.replaceChildren(...tools.flat().filter(Boolean));
  }
  // Every route() starts a new generation. A view takes `current()` when it starts and checks
  // it after every answer, so a late answer never draws into, or changes the address of, a
  // tab that was left.
  let generation = 0;
  const current = () => { const g = generation; return () => g === generation; };
  // Runs an action, showing its error in `box` and leaving the page usable. While the action
  // waits, the box says so after 300 ms and again after 3 s, as a status rather than an alert.
  // Several actions can share a box: the one started last owns it, so an earlier one's timers
  // and success leave it alone; an error, from any of them, is shown as an alert and takes the
  // box from all of them, so no other action's wait or success erases it.
  async function attempt(box, action) {
    const turn = box.turn = (box.turn || 0) + 1;
    const show = (kind, role, text) => {
      box.className = kind;
      box.setAttribute('role', role);
      box.textContent = text;
    };
    box.textContent = '';
    const wait = (text) => () => { if (box.turn === turn) show('loading', 'status', text); };
    const timers = [setTimeout(wait('Loading…'), 300),
      setTimeout(wait('Still waiting for the daemon. It may be indexing a repo.'), 3000)];
    try {
      await action();
      timers.forEach(clearTimeout);
      if (box.turn === turn) show('error', 'alert', '');
    } catch (e) {
      timers.forEach(clearTimeout);
      box.turn += 1;
      show('error', 'alert', e.message);
    }
  }
  // Changes the repo's exclusions, then reloads the view.
  const editExclude = (box, r, params) => attempt(box, async () => {
    await api('repo.exclude', Object.assign({ repo: r.repo }, params));
    route();
  });

  // Opened from another computer on the LAN, the page is read-only (decision 0043): the daemon
  // refuses every method that changes something, and the views draw no control for one.
  let readOnly = false;
  // The daemon's last `daemon` answer, for Settings.
  let daemonInfo = null;

  // ---- the top bar ----
  // From another computer, the line under the bar says the page is read-only; on this machine,
  // when it has an address on the LAN, the bar has Copy LAN link, which copies that address with
  // its token (Settings shows it too).
  function access(daemon) {
    const line = document.getElementById('access');
    const copy = document.getElementById('lan-copy');
    line.hidden = !daemon.read_only;
    line.textContent = daemon.read_only ? 'Read-only: open the page on ' + (daemon.machine || 'the machine Beacon runs on') + ' to change things.' : '';
    const lan = daemon.read_only ? null : daemon.lan;
    if (copy.dataset.lan === (lan || '')) return;
    copy.dataset.lan = lan || '';
    const button = lan ? copyButton(lan, 'Copy LAN link', 'ghost') : null;
    if (button) button.title = 'Copy the read-only address for other computers on the network: ' + lan.replace(/\?.*$/, '') + ' and its token';
    copy.replaceChildren(...(button ? [button] : []));
  }
  // A newer release of Beacon (decision 0057): a line under the bar naming it, with its page and
  // how to upgrade, each opened in a new tab; for a LAN peer too, since it changes nothing. The
  // release's address comes from the network, so it is a link only when it is one of the
  // project's own pages on GitHub.
  const PROJECT = 'https://github.com/thxraph/beacon/';
  const UPGRADING = PROJECT + 'blob/main/docs/upgrading.md';
  function projectPage(url) {
    let u;
    try { u = new URL(url); } catch (e) { return null; }
    return u.href.startsWith(PROJECT) && !u.username && !u.password && !u.search && !u.hash ? u.href : null;
  }
  function updateLine(daemon) {
    const line = document.getElementById('update');
    const u = daemon.update;
    if (!u || typeof u.version !== 'string') { line.hidden = true; line.replaceChildren(); return; }
    const link = (href, text) => el('a', { href: href, target: '_blank', rel: 'noopener noreferrer', text: text });
    const page = typeof u.url === 'string' ? projectPage(u.url) : null;
    line.replaceChildren(el('b', { text: 'Beacon ' + u.version + ' is available' }), ' (this is ' + daemon.version + ').',
      ...(page ? [' ', link(page, 'What\'s new')] : []), ' ', link(UPGRADING, 'How to upgrade'));
    line.title = u.published ? 'Published ' + u.published : '';
    line.hidden = false;
  }
  // A button that copies `text` (an address with its token) to the clipboard.
  function copyButton(text, label, kind) {
    const copy = el('button', { type: 'button', class: kind, text: label });
    copy.addEventListener('click', async () => {
      try { await navigator.clipboard.writeText(text); copy.textContent = 'Copied'; } catch (e) { copy.textContent = 'Cannot copy'; }
    });
    return copy;
  }
  // The bar's build and the daemon's state (a Live pill), with the pid, uptime and home in
  // its tooltip (Settings shows them too).
  async function header() {
    const state = document.getElementById('daemon-state');
    try {
      const daemon = await api('daemon');
      daemonInfo = daemon;
      const version = document.getElementById('version');
      version.textContent = daemon.version + (daemon.build ? ' · ' + daemon.build.slice(0, 7) : '');
      version.title = 'Beacon ' + daemon.version + (daemon.build ? ', build ' + daemon.build : '') + ', serving this page at ' + location.host;
      state.className = 'live up';
      state.textContent = 'Daemon';
      state.title = 'The daemon is running: pid ' + daemon.pid + ', up ' + uptime(daemon.uptime_seconds) + ', home ' + daemon.home;
      access(daemon);
      updateLine(daemon);
    } catch (e) {
      state.className = 'live down';
      state.textContent = 'No daemon';
      state.title = 'The daemon does not answer: ' + e.message;
    }
  }
  const repoList = () => api('repo.list');
  // Every answer of `stats.overview` gives the Repos tab its count of Needs attention items
  // (none shown when there are none) and the Repos view its figure.
  let lastAttention = null;
  function seenOverview(o) {
    if (!o || !Array.isArray(o.attention)) return;
    lastAttention = o.attention;
    const n = o.attention.length;
    const count = document.getElementById('attention-count');
    count.textContent = n ? num(n) : '';
    count.title = n ? num(n) + (n === 1 ? ' item needs' : ' items need') + ' attention' : '';
    const tile = document.getElementById('kpi-attention');
    if (tile) tile.replaceWith(attentionKpi(o.attention));
  }

  // Find (the bar's button, Ctrl K): the Graph tab's search box, opening the tab first. The box
  // comes with the tab's first answer, so it is waited for, until another move or 15 s.
  function find() {
    const focus = () => {
      const box = document.getElementById('graph-find');
      if (!box || box.disabled || !box.getClientRects().length) return false;
      box.focus();
      box.select();
      return true;
    };
    const there = app.dataset.view === 'graph';
    if (there && focus()) return;
    if (!there) location.hash = '#graph';
    const asked = generation + (there ? 0 : 1), end = Date.now() + 15000;
    const wait = () => { if (generation <= asked && Date.now() < end && !focus()) setTimeout(wait, 100); };
    setTimeout(wait, 100);
  }
  document.getElementById('find').addEventListener('click', find);
  // Not while a dialog is open: the tab would change under it (fourth work order of the audit).
  document.addEventListener('keydown', (e) => {
    if (dialog.open) return;
    if ((e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === 'k') { e.preventDefault(); find(); }
  });

  // The period picker in the view's header, for the views that use it: `options` are [days,
  // label]; choosing one calls `choose(days)`.
  let refocus = null;
  const picker = (options, value, choose) => el('div', { id: 'period', class: 'range', role: 'group', 'aria-label': 'Period' },
    options.map(([d, label]) => el('button', { type: 'button', id: 'period-' + d, 'aria-pressed': String(value === d), text: label,
      onclick: () => { if (value !== d) { refocus = 'period-' + d; choose(d); } } })));
  // After a view drew its controls again for a choice, the focus goes back to that control.
  function restoreFocus() {
    if (!refocus) return;
    const node = document.getElementById(refocus);
    refocus = null;
    if (node) node.focus();
  }

  // ---- the chart tooltip ----
  const tip = document.getElementById('tip');
  function hideTip() { tip.classList.remove('show'); }
  // Shows `lines` (text or nodes, the first one bold) beside the pointer over `node`.
  function tipOn(node, lines) {
    node.addEventListener('mousemove', (e) => {
      tip.replaceChildren(...lines.map((l, i) => el('div', { class: i ? null : 'tip-head' }, l)));
      tip.classList.add('show');
      const w = tip.offsetWidth, h = tip.offsetHeight;
      tip.style.left = Math.max(8, Math.min(innerWidth - w - 8, e.clientX + 14)) + 'px';
      tip.style.top = Math.max(8, e.clientY - h - 12) + 'px';
    });
    node.addEventListener('mouseleave', hideTip);
  }
  // A colour key: `cls` is one of the chart marks (m-sent, m-saved, m-accent, m-warn).
  const key = (cls, extra) => el('span', { class: 'key ' + cls + (extra ? ' ' + extra : ''), 'aria-hidden': 'true' });
  const keyed = (cls, text, extra) => el('span', {}, key(cls, extra), text);

  // ---- dialogs ----
  function openDialog(title, ...body) {
    dialog.replaceChildren(panel(title, el('div', { class: 'end' },
      el('button', { type: 'button', text: 'Close', onclick: () => dialog.close() })),
    el('div', { class: 'panel-body' }, ...body)));
    if (!dialog.open) dialog.showModal();
  }

  // Asks first; `action` runs on the Remove button and closes the dialog when it succeeds.
  function ask(title, lines, extra, label, action) {
    const box = errorBox();
    const go = el('button', { type: 'button', class: 'danger', text: label });
    go.addEventListener('click', () => attempt(box, async () => {
      go.disabled = true;
      try { await action(); dialog.close(); route(); } finally { go.disabled = false; }
    }));
    openDialog(title, ...lines.map((l) => el('p', { text: l })), extra, box,
      el('div', { class: 'row' }, go,
        el('button', { type: 'button', text: 'Cancel', onclick: () => dialog.close() })));
  }

  function addFolder() {
    const box = errorBox();
    const input = el('input', { type: 'text', id: 'add-path', autocomplete: 'off', spellcheck: 'false' });
    const list = el('ul', { class: 'plain browser', 'aria-label': 'Folders' });
    const up = el('button', { type: 'button', text: 'Up' });
    const result = el('div', { class: 'field' });
    let parent = null;

    async function browse(path) {
      await attempt(box, async () => {
        const r = await api('fs.list', path ? { path: path } : {});
        parent = r.parent;
        up.disabled = !r.path;
        if (r.path) input.value = r.path;
        list.replaceChildren(...r.folders.map((f) => el('li', {},
          el('button', { type: 'button', onclick: () => browse(f.path) },
            el('span', { text: f.name }), f.git ? badge('git repo', 'git') : null))));
        if (!r.folders.length) list.append(el('li', { class: 'muted small', text: 'no folders here' }));
        if (r.git) await check();
        else result.replaceChildren();
      });
    }
    up.addEventListener('click', () => browse(parent));

    async function check() {
      const path = input.value.trim();
      if (!path) return;
      result.replaceChildren();
      const r = await api('repo.add', { path: path, dry_run: true });
      const track = el('button', { type: 'button', class: 'primary', text: 'Track' });
      const status = el('p', { class: 'notice', role: 'status' });
      track.addEventListener('click', () => attempt(box, async () => {
        track.disabled = true;
        status.textContent = 'Indexing ' + r.worktree + '. A large repo takes half a minute.';
        try {
          await api('repo.add', { path: path });
          dialog.close();
          location.hash = '#repos';
          route();
        } finally {
          track.disabled = false;
          status.textContent = '';
        }
      }));
      result.append(
        el('p', {}, 'Repo ', el('strong', { text: r.name }), ' ', el('span', { class: 'path', text: r.repo }),
          ' is ', badge(r.was)),
        r.profile.exists
          ? el('p', { class: 'secondary' }, 'Profile ', el('span', { class: 'path', text: r.profile.file }), ' applies and is left unchanged.')
          : el('div', { class: 'field' },
            el('p', { class: 'secondary' }, 'No profile applies. Tracking writes this proposal to ',
              el('span', { class: 'path', text: r.profile.file }), ':'),
            el('pre', { class: 'text', text: r.profile.text })),
        el('div', { class: 'row' }, track), status);
    }

    const go = el('button', { type: 'button', text: 'Check folder' });
    go.addEventListener('click', () => attempt(box, check));
    input.addEventListener('keydown', (e) => {
      if (e.key === 'Enter') { e.preventDefault(); attempt(box, check); }
    });
    openDialog('Add folder',
      el('div', { class: 'field' }, el('label', { for: 'add-path', text: 'Folder inside a git repository' }),
        el('div', { class: 'row' }, input, go)),
      el('div', { class: 'row' }, up, el('span', { class: 'muted small', text: 'Click a folder to go in.' })),
      list, box, result);
    browse(null);
  }

  function removeRepo(r) {
    const check = el('input', { type: 'checkbox', id: 'remove-profile' });
    const extra = r.profile
      ? el('div', { class: 'row' }, check, el('label', { for: 'remove-profile' }, 'Also delete the profile ',
        el('span', { class: 'path', text: r.profile }), ' (only a profile in the Beacon home whose [repo] path is this repo is deleted)'))
      : null;
    ask('Remove ' + r.name, [
      'Deletes: the entry in the repo list, and the index data of its ' + r.worktrees +
        ' synced worktrees (their views, and the contents no other worktree uses).',
      'Keeps: its notes, ledger rows and task packs, its profile unless you tick the box below, and any .beacon.toml inside the repo.',
      'If unlisted repos are tracked (Settings), it is tracked again the next time a session in it calls Beacon.',
    ], extra, 'Remove', () => api('repo.remove', { repo: r.repo, profile: check.checked }));
  }

  // The folder the Folders panel shows, kept across refreshes of the same repo.
  let folder = { repo: null, path: '' };

  // ---- shared pieces of the figures ----
  // Repo paths compared as the daemon compares them: `/` or `\`, a trailing `/` and case do not matter.
  const norm = (p) => (p || '').replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase();
  // One colour per tool in the Graph tab's legends (graph.js); the statistics draw with the chart marks.
  const PALETTE = ['#5b9cf0', '#2fbe8f', '#f0a93a', '#3f78c4', '#1f9572', '#c2862a'];
  const GREY = '#858e93';
  const NS = 'http://www.w3.org/2000/svg';
  function sv(tag, attrs, ...children) {
    const node = document.createElementNS(NS, tag);
    for (const [k, v] of Object.entries(attrs || {})) if (v !== null && v !== undefined) node.setAttribute(k, String(v));
    for (const c of children.flat()) {
      if (c === null || c === undefined) continue;
      node.append(c instanceof Node ? c : document.createTextNode(String(c)));
    }
    return node;
  }
  const svTitle = (text) => sv('title', {}, text);
  const swatch = (color) => sv('svg', { class: 'swatch', viewBox: '0 0 10 10', 'aria-hidden': 'true' },
    sv('rect', { width: 10, height: 10, fill: color }));
  const legendKey = (color, text) => el('span', {}, swatch(color), el('span', { text: text }));
  function bytes(n) {
    if (typeof n !== 'number') return '-';
    if (n >= 1048576) return (n / 1048576).toFixed(1) + ' MB';
    if (n >= 1024) return (n / 1024).toFixed(1) + ' KB';
    return n + ' B';
  }
  const share = (part, whole) => (whole ? (part * 100 / whole).toFixed(1) + '%' : '-');
  const cmd = (text) => el('span', { class: 'cmd', text: '$ ' + text });
  const sentence = (text) => el('p', { class: 'panel-foot', text: text });
  function tile(label, value, sub) {
    return el('div', { class: 'tile' }, el('span', { class: 'label', text: label }),
      el('span', { class: 'value', text: value }), sub ? el('span', { class: 'sub', text: sub }) : null);
  }
  // A view's row of figures (dashboard tiles) and one figure of it: its label, a chip
  // with a judgement when the figure has one (OK, WATCH, ACT NOW), the value with an optional
  // unit, and a line under it.
  const kpis = (...tiles) => el('section', { class: 'kpis', 'aria-label': 'Figures' }, tiles);
  const OK = ['ok', 'OK'], WATCH = ['warn', 'Watch'], ACT = ['bad', 'Act now'];
  function kpi(o) {
    return el('div', { class: 'kpi', id: o.id },
      el('div', { class: 'top' }, el('span', { class: 'label', text: o.label }), o.chip ? el('span', { class: 'chip ' + o.chip[0], text: o.chip[1] }) : null),
      el('div', { class: 'v', title: o.title }, o.value, o.unit ? el('small', { text: o.unit }) : null),
      el('div', { class: 'sub', title: o.sub, text: o.sub }));
  }
  // A share as a thin bar and its figure (a progress bar): `value` of `max`, in the mark `cls`.
  function prog(value, max, cls, text) {
    const fill = el('b', { class: cls });
    fill.style.width = (max > 0 ? Math.max(value > 0 ? 1 : 0, Math.min(100, value * 100 / max)) : 0) + '%';
    return el('span', { class: 'prog' }, el('i', { 'aria-hidden': 'true' }, fill), text);
  }
  // A table: `head` is [label, numeric?]; `rows` are arrays of cells (strings or nodes).
  function grid(head, rows) {
    return el('div', { class: 'scroll' }, el('table', {},
      el('thead', {}, el('tr', {}, head.map(([h, n]) => el('th', { scope: 'col', class: n ? 'num' : null, text: h })))),
      el('tbody', {}, rows.map((r) => el('tr', {}, r.map((c, i) => i === 0
        ? el('th', { scope: 'row' }, c)
        : el('td', { class: head[i][1] ? 'num' : null }, c)))))));
  }
  // One horizontal bar per row inside a table: label, bar, value, share.
  function barTable(head, items, total) {
    const max = Math.max(1, ...items.map((i) => i.value));
    return el('div', { class: 'scroll' }, el('table', {},
      el('thead', {}, el('tr', {}, head.map(([h, n]) => el('th', { scope: 'col', class: n ? 'num' : null, text: h })))),
      el('tbody', {}, items.map((it) => el('tr', {},
        el('th', { scope: 'row' }, it.label),
        el('td', { class: 'bar' }, sv('svg', { viewBox: '0 0 100 10', preserveAspectRatio: 'none', role: 'img', 'aria-label': it.label + ': ' + it.text },
          sv('rect', { width: 100, height: 10, class: 'm-track' }),
          sv('rect', { width: Math.max(it.value ? 0.5 : 0, it.value * 100 / max), height: 10, class: it.cls || 'm-sent' }, svTitle(it.label + ': ' + it.text)))),
        el('td', { class: 'num', text: it.text }),
        el('td', { class: 'num', text: share(it.value, total) }))))));
  }
  function niceMax(v) {
    const p = Math.pow(10, Math.floor(Math.log10(Math.max(v, 1))));
    for (const m of [1, 2, 2.5, 5, 10]) if (m * p >= v) return m * p;
    return 10 * p;
  }
  // A chart with a "Show as table" switch: the chart and the table with the same numbers, one at
  // a time. Gives the panel's `extra` (the switch) and its body.
  function chartAndTable(chart, table) {
    table.hidden = true;
    const toggle = el('button', { type: 'button', class: 'linkish', 'aria-expanded': 'false', text: 'Show as table' });
    toggle.addEventListener('click', () => {
      const open = table.hidden;
      table.hidden = !open;
      chart.hidden = open;
      toggle.textContent = open ? 'Show as chart' : 'Show as table';
      toggle.setAttribute('aria-expanded', String(open));
    });
    return { extra: toggle, body: [chart, table] };
  }
  // Bars per day, the `series` ([{key, cls, label}]) stacked from the base with a 2 px gap of
  // the surface between them; `extra(d)` adds lines to a day's tooltip. The last day is today.
  // `W` is the drawing's width (`chartWidth`), so its text keeps about one size.
  function dayBars(days, series, aria, extra, W) {
    const H = W > 700 ? 260 : 220, L = 46, R = 6, T = 14, B = 26, ph = H - T - B;
    const total = (d) => series.reduce((a, s) => a + d[s.key], 0);
    const max = niceMax(Math.max(1, ...days.map(total)));
    const step = (W - L - R) / days.length, bw = Math.max(1, Math.min(46, step * 0.56));
    const s = sv('svg', { class: 'chart', viewBox: '0 0 ' + W + ' ' + H, role: 'img', 'aria-label': aria + '; Show as table gives the numbers' });
    // Every series counts whole things: no tick between whole numbers (audit 15 U5).
    for (const f of [0, 0.5, 1].filter((g) => Number.isInteger(max * g))) {
      const y = T + ph - f * ph;
      s.append(sv('line', { class: 'grid-line', x1: L, x2: W - R, y1: y, y2: y }),
        sv('text', { x: L - 8, y: y + 4, 'text-anchor': 'end' }, f ? short(max * f) : '0'));
    }
    const every = Math.ceil(days.length / Math.max(5, Math.round(W / 70)));
    days.forEach((d, i) => {
      const x0 = L + i * step, x = x0 + (step - bw) / 2;
      const g = sv('g', { class: 'col' }, sv('rect', { class: 'hit', x: x0, y: T, width: step, height: ph }));
      const parts = series.filter((se) => d[se.key] > 0);
      let y = T + ph;
      parts.forEach((se, k) => {
        if (k) y -= 2;
        const h = Math.max(1, d[se.key] * ph / max);
        g.append(sv('rect', { class: 'bar ' + se.cls, x: x, y: y - h, width: bw, height: h }));
        y -= h;
      });
      const today = i === days.length - 1;
      if (i % every === 0 || (today && (days.length - 1) % every >= every / 2)) {
        g.append(sv('text', { x: x + bw / 2, y: H - 8, 'text-anchor': 'middle' }, dayName(d.date)));
      }
      tipOn(g, [dayName(d.date) + (today ? ' (so far)' : ''),
        ...series.map((se) => [key(se.cls), se.label + ' ' + num(d[se.key])]), ...(extra ? extra(d) : [])]);
      s.append(g);
    });
    return el('div', { class: 'chart-box' }, s);
  }
  // The tools' answer times on a log scale: the median (amber), 90th (blue) and 99th percentile
  // (a ring) per tool.
  function latencyChart(tools, W) {
    const rows = tools.slice().sort((a, b) => a.median_ms - b.median_ms || (a.tool < b.tool ? -1 : 1));
    const rowH = 30, L = 64, R = 24, T = 28, H = T + rows.length * rowH + 6;
    const top = Math.max(10, ...rows.map((r) => r.p99_ms));
    const hi = Math.pow(10, Math.ceil(Math.log10(top)));
    // From the decade under the fastest median, so the scale is not half empty.
    const lo = Math.min(hi / 10, Math.pow(10, Math.floor(Math.log10(Math.max(1, Math.min(...rows.map((r) => r.median_ms)))))));
    const X = (v) => L + (W - L - R) * Math.log10(Math.max(lo, v) / lo) / Math.log10(hi / lo);
    const s = sv('svg', { class: 'chart', viewBox: '0 0 ' + W + ' ' + H, role: 'img', 'aria-label': 'Answer time by tool; Show as table gives the numbers' });
    for (let v = lo; v <= hi; v *= 10) {
      for (const t of [v, 3 * v]) {
        if (t > hi) continue;
        s.append(sv('line', { class: 'grid-line', x1: X(t), x2: X(t), y1: T - 8, y2: H - 4 }),
          sv('text', { x: X(t), y: T - 14, 'text-anchor': 'middle' }, t >= 1000 ? t / 1000 + ' s' : t + ' ms'));
      }
    }
    rows.forEach((r, i) => {
      const y = T + i * rowH + rowH / 2;
      const g = sv('g', { class: 'col' }, sv('rect', { class: 'hit', x: 0, y: y - rowH / 2, width: W, height: rowH }),
        sv('text', { class: 'tool-name', x: 0, y: y + 4 }, r.tool),
        sv('line', { class: 'whisker', x1: X(r.median_ms), x2: X(r.p99_ms), y1: y, y2: y }),
        sv('circle', { class: 'm-ring', cx: X(r.p99_ms), cy: y, r: 4.5 }),
        sv('circle', { class: 'm-sent', cx: X(r.p90_ms), cy: y, r: 5, stroke: 'var(--page)', 'stroke-width': 2 }),
        sv('circle', { class: 'm-accent', cx: X(r.median_ms), cy: y, r: 6, stroke: 'var(--page)', 'stroke-width': 2 }));
      tipOn(g, [r.tool + ' · ' + num(r.calls) + ' calls', 'median ' + num(r.median_ms) + ' ms', '90th ' + num(r.p90_ms) + ' ms', '99th ' + num(r.p99_ms) + ' ms']);
      s.append(g);
    });
    return el('div', {},
      el('div', { class: 'keys' }, keyed('m-accent', 'Median', 'dot-key'), keyed('m-sent', '90th', 'dot-key'), keyed('', '99th', 'ring')),
      el('div', { class: 'chart-box' }, s));
  }
  // The width of a chart in a panel `span` columns of 12 wide (all 12 in a narrow window), as the
  // page is laid out when it is drawn: the views run edge to edge, so a fixed width would scale
  // the text with the window.
  const chartWidth = (span) => Math.max(320, Math.round(app.clientWidth * (innerWidth <= 1000 ? 12 : span) / 12) - 30);
  // What the period covers, in words.
  const periodWords = (days) => (days === 0 ? 'all recorded days' : days === 1 ? 'today' : 'the last ' + days + ' days');

  // ---- Activity ----
  const ACT_PERIODS = [[1, 'Today'], [7, '7 days'], [30, '30 days'], [0, 'All']];
  const act = { days: 7, repo: '' };
  async function viewActivity() {
    const mine = current();
    const box = errorBox();
    const rerender = (id) => { refocus = id; route(); };
    const repoSelect = el('select', { id: 'activity-repo', class: 'btn', 'aria-label': 'Repo' }, el('option', { value: '', text: 'All repos' }));
    repoSelect.addEventListener('change', () => { act.repo = repoSelect.value; rerender('activity-repo'); });
    const scope = el('span', { text: 'All repos' });
    viewHead('Activity', ['Activity', scope], repoSelect, picker(ACT_PERIODS, act.days, (d) => { act.days = d; route(); }));
    const body = el('div', { class: 'grid' });
    app.replaceChildren(box, body);
    restoreFocus();
    await attempt(box, async () => {
      const [list, a] = await Promise.all([repoList(), api('stats.activity', { days: act.days, repo: act.repo || null })]);
      if (!mine()) return;
      for (const r of list.repos) repoSelect.append(el('option', { value: r.repo, text: r.name, selected: r.repo === act.repo }));
      if (a.repo) scope.textContent = a.repo.name;
      const period = periodWords(act.days);
      const where = a.repo ? ' in ' + a.repo.name : ', all repos';
      const zone = 'Days end at midnight ' + (a.zone === 'local' ? 'local time' : 'UTC') + '.';
      const days = a.per_day.map((d) => {
        const tools = Object.values(d.tools);
        return { date: d.date, calls: tools.reduce((x, t) => x + t.calls, 0), tokens: tools.reduce((x, t) => x + t.tokens, 0), sessions: d.sessions, failed: d.failed };
      });
      app.insertBefore(activityFigures(a), body);
      const dayTable = (cols) => el('div', { class: 'table-scroll' }, grid([['Day'], ...cols.map((c) => [c[0], 1])],
        days.slice().reverse().map((d) => [d.date, ...cols.map((c) => num(d[c[1]]))])));
      if (!a.totals.calls) {
        body.append(card({ title: 'Calls per day', span: 12 }, sentence('No agent called a Beacon tool ' + (act.days === 1 ? 'today' : 'in ' + period) + (a.repo ? ' in ' + a.repo.name : '') + '.')));
      } else {
        const calls = chartAndTable(dayBars(days, [{ key: 'calls', cls: 'm-sent', label: 'calls' }], 'Calls per day',
          (d) => [num(d.tokens) + ' tokens served', num(d.sessions) + ' sessions', num(d.failed) + ' failed'], chartWidth(7)),
        dayTable([['Calls', 'calls'], ['Tokens served', 'tokens'], ['Sessions', 'sessions'], ['Failed', 'failed']]));
        const tools = a.tools.filter((t) => t.calls);
        const latency = chartAndTable(latencyChart(tools, chartWidth(5)), grid([['Tool'], ['Calls', 1], ['Median ms', 1], ['90th ms', 1], ['99th ms', 1]],
          tools.map((t) => [t.tool, num(t.calls), num(t.median_ms), num(t.p90_ms), num(t.p99_ms)])));
        body.append(
          card({ title: 'Calls per day', sub: 'Every tool call of an agent' + where + '; its table adds sessions and failed calls.', span: 7, extra: calls.extra }, ...calls.body),
          card({ title: 'Answer time by tool', sub: 'Milliseconds in the handler, log scale.', span: 5, extra: latency.extra }, ...latency.body));
      }
      body.append(
        card({ title: 'Per tool', span: 12, extra: cmd('beacon stats activity --days ' + act.days) },
          a.tools.length ? grid([['Tool'], ['Calls', 1], ['Tokens served', 1], ['Median ms', 1], ['90th ms', 1], ['99th ms', 1], ['Failed', 1]],
            a.tools.slice().sort((x, y) => y.calls - x.calls).map((t) => [t.tool, num(t.calls), num(t.tokens), num(t.median_ms), num(t.p90_ms), num(t.p99_ms), num(t.failed)])) : null,
          sentence(num(a.totals.calls) + ' calls and ' + num(a.totals.tokens) + ' tokens served to agents in ' + period + '. ' + zone),
          a.cli.calls ? sentence('Command line: ' + num(a.cli.calls) + ' calls, ' + num(a.cli.tokens) + ' tokens served (beacon commands from a shell or a program), not counted above.') : null),
        card({ title: 'Recent sessions', span: 12, sub: num(a.sessions.count) + ' sessions called a Beacon tool in ' + period + ' (command-line calls, session "cli", are no session).' },
          a.sessions.recent.length ? grid([['Session'], ['Repo'], ['Calls', 1], ['Tokens sent', 1], ['First call', 1], ['Last call', 1]],
            a.sessions.recent.map((r) => [el('code', { title: r.session, text: r.session.slice(0, 8) }), r.name || '-', num(r.calls), num(r.tokens), stamp(r.first), stamp(r.last)]))
            : sentence('No session in ' + period + '.')),
        hooksPanel(a.hooks, period));
    });
  }
  // Activity's figures, from `stats.activity`. The slowest tool's 99th percentile is OK under
  // 250 ms (where the daemon starts tracing a request as slow), WATCH under a second, ACT NOW
  // from there; failed calls are OK at none, WATCH under 5 % of the calls, ACT NOW from there.
  function activityFigures(a) {
    const t = a.totals;
    const slow = a.tools.filter((x) => x.calls).sort((x, y) => y.p99_ms - x.p99_ms)[0];
    const failed = t.calls ? t.failed / t.calls : 0;
    return kpis(
      kpi({ label: 'Calls', value: num(t.calls), sub: num(Math.round(t.calls / Math.max(1, a.per_day.length))) + ' a day · agents only' }),
      kpi({ label: 'Sessions', value: num(a.sessions.count), sub: 'that called a Beacon tool' }),
      kpi({ label: 'Tokens served', value: short(t.tokens), title: num(t.tokens) + ' tokens', sub: 'in the answers agents got' }),
      kpi({ label: 'Slowest 99th percentile', value: slow ? num(slow.p99_ms) : '-', unit: slow ? 'ms' : null,
        sub: slow ? slow.tool + ' · median ' + num(slow.median_ms) + ' ms' : 'no call', chip: slow ? (slow.p99_ms < 250 ? OK : slow.p99_ms < 1000 ? WATCH : ACT) : null }),
      kpi({ label: 'Failed calls', value: num(t.failed), sub: t.calls ? share(t.failed, t.calls) + ' of the calls' : 'no call',
        chip: t.calls ? (!t.failed ? OK : failed < 0.05 ? WATCH : ACT) : null }));
  }
  function hooksPanel(h, period) {
    const title = 'What still goes around Beacon';
    if (!h.recorded) return card({ title: title, span: 12 }, sentence(h.reason));
    const o = h.opened;
    const opened = [
      { label: 'Beacon read', value: o.beacon_read, cls: 'm-saved' },
      { label: 'Built-in Read', value: o.built_in_read, cls: 'm-sent' },
      { label: 'Shell commands (cat, sed, head, ...)', value: o.shell_read, cls: 'm-grey' },
    ].map((x) => Object.assign(x, { text: num(x.value) + ' bytes' }));
    const total = opened.reduce((a, x) => a + x.value, 0);
    const known = (b) => (b === null ? '-' : num(b));
    // The headline, the bytes, the table and the files count the repos of h.scope; the other
    // sessions are named apart.
    // With a repo filter, h.scope is that repo's kind, so a paused repo still shows its figures.
    const kinds = {
      listed: ['repos listed and active', h.sessions, h.used_beacon],
      tracked: ['unlisted repos Beacon serves', h.tracked_sessions, h.tracked_used_beacon],
      not_served: ['repos Beacon does not serve (paused, or unlisted while unlisted repos are ignored)', h.unserved_sessions, h.unserved_used_beacon],
    };
    const [where, seen, used] = kinds[h.scope] || kinds.listed;
    const others = Object.keys(kinds).filter((k) => k !== h.scope && kinds[k][1])
      .map((k) => ' They saw ' + num(kinds[k][1]) + ' more only in ' + kinds[k][0] + '; ' + num(kinds[k][2]) + ' of them called a Beacon tool.');
    const h3 = (text) => el('div', { class: 'panel-body' }, el('h3', { text: text }));
    return card({ title: title, span: 12 },
      sentence('The hooks saw ' + num(seen) + ' sessions in ' + where + (h.scope === 'tracked' && !h.sessions ? ' (none in repos listed and active)' : '') +
        ' in ' + period + '; ' + num(used) + ' (' + share(used, seen) + ') of them called a Beacon tool (a subagent counts with its session).' +
        others.join('') + ' The figures below count the ' + where + '.'),
      h3('Bytes of files opened'),
      barTable([['Through'], [''], ['Bytes', 1], ['Share', 1]], opened, total),
      h3('Tool calls the hooks recorded'),
      grid([['Action'], ['Built-in tools', 1], ['Bytes', 1], ['Through the shell', 1], ['Bytes', 1]],
        h.actions.map((x) => [x.action, num(x.built_in.rows), known(x.built_in.bytes), num(x.shell.rows), known(x.shell.bytes)])),
      h3('Files read most often outside Beacon'),
      h.most_read.length ? grid([['File'], ['Repo'], ['Reads', 1], ['Largest read, bytes', 1]],
        h.most_read.map((m) => [el('span', { class: 'mono small', text: m.path }), m.name, num(m.reads), known(m.largest_bytes)])) : null,
      sentence('Through the built-in Read and shell reads. The hook log does not record whether a read took the whole file, so the size is the largest a read returned.'));
  }

  // ---- Repos ----
  async function viewRepos() {
    const mine = current();
    const box = errorBox();
    const add = el('button', { type: 'button', class: 'primary btn', text: 'Add folder', onclick: addFolder });
    const meta = el('span', { class: 'meta' });
    viewHead('Repos', null, meta, readOnly ? null : add);
    const figures = el('div', { hidden: true });
    const repos = el('div', { hidden: true });
    const attention = el('div', { hidden: true });
    const indexBox = errorBox();
    const more = el('div', { class: 'grid' });
    app.replaceChildren(box, figures, attention, repos, indexBox, more);
    // The index and the languages load apart (audit 15 U4): an error there leaves the repos and
    // their Pause and Remove, which fix such states, and shows in the index's own place.
    indexPart(indexBox, more, attention, mine);
    await attempt(box, async () => {
      // The never-loaded figures are a part of the table; their failure leaves the table whole.
      const [list, s] = await Promise.all([repoList(), api('stats.savings', { days: 0 }).catch(() => null)]);
      if (!mine()) return;
      const kept = new Map(s ? s.repos.filter((x) => x.repo).map((x) => [norm(x.repo), x.never_loaded]) : []);
      const count = (state) => list.repos.filter((r) => r.state === state).length;
      const sum = (k) => list.repos.reduce((a, r) => a + (r[k] || 0), 0);
      const states = num(count('active')) + ' active · ' + num(count('paused')) + ' paused · ' + num(count('unlisted')) + ' unlisted';
      meta.textContent = states;
      figures.replaceWith(kpis(
        kpi({ label: 'Repos', value: num(list.repos.length), sub: states }),
        kpi({ label: 'Files indexed', value: num(sum('files')), sub: 'in the main worktrees\' views' }),
        kpi({ label: 'Symbols', value: num(sum('symbols')), sub: num(sum('worktrees')) + ' worktrees synced' }),
        kpi({ label: 'Index file', value: daemonInfo ? bytes(daemonInfo.index_bytes) : '-', sub: 'index.db, for every repo' }),
        attentionKpi(lastAttention)));
      const max = Math.max(0, ...kept.values());
      repos.replaceChildren(card({ title: 'Repos', sub: 'Unlisted repos are ' + (list.unlisted === 'track' ? 'tracked the first time a session in them calls Beacon.' : 'ignored.') },
        list.repos.length
          ? el('div', { class: 'scroll' }, el('table', { class: 'repos-table' },
            el('thead', {}, el('tr', {}, [['Repo'], ['State'], ['Files', 1], ['Symbols', 1], ['Worktrees', 1], ['Last call'], ['Never loaded']].concat(readOnly ? [] : [['', 0, 'acts']])
              .map(([h, n, c]) => el('th', { scope: 'col', class: n ? 'num' : c || null, text: h })))),
            el('tbody', {}, list.repos.map((r) => repoRow(r, kept.get(norm(r.repo)), max, box)))))
          : sentence('No repos yet. Add a folder, or call Beacon from a session in a repo.')));
      repos.hidden = false;
    });
  }
  // Needs attention as a figure of the Repos view, from the last `stats.overview` answer
  // (`items`; null until one came): OK at none, WATCH otherwise.
  function attentionKpi(items) {
    return kpi({ id: 'kpi-attention', label: 'Needs attention', value: items ? num(items.length) : '-',
      chip: items ? (items.length ? WATCH : OK) : null,
      sub: !items ? 'from the index' : items.length ? items[0].name + ': ' + items[0].text : 'nothing to fix' });
  }
  // What the Overview showed, from `stats.overview`: Needs attention above the repo table, the index
  // and the languages under them.
  async function indexPart(box, more, attention, mine) {
    await attempt(box, async () => {
      const o = await api('stats.overview');
      if (!mine()) return;
      const panels = indexPanels(o);
      if (o.attention.length) {
        attention.replaceChildren(attentionCard(o.attention, box, mine));
        attention.hidden = false;
        restoreFocus();
      } else if (refocus === 'att-title') {
        // The last line went: the focus goes to the view's heading, not to the page's body.
        refocus = null;
        const h = document.getElementById('view-title');
        h.tabIndex = -1;
        h.focus();
      }
      more.append(...panels);
    });
  }
  // Needs attention (`stats.overview`'s `attention`): each line with the button that fixes it and
  // the command that does the same under it, and Fix all in the head (decision 0052). A fix runs
  // its `fix` steps; a removal asks first; Open profile opens the repo. Read-only: no button.
  const ATT = {
    pending: { label: 'Index now', busy: 'Indexing…', glyph: 'i', tone: 'info' },
    worktree_gone: { label: 'Forget it', busy: 'Forgetting…', glyph: '!', tone: 'warn' },
    left_out: { label: 'Keep it out', busy: 'Saving…', glyph: '!', tone: 'warn',
      hint: 'In the repo you can gitignore it, delete it, or track part of it. Beacon does not change the repo.' },
    folder_gone: { label: 'Remove from Beacon', busy: 'Removing…', glyph: '!', tone: 'bad' },
    profile: { label: 'Open profile', glyph: '!', tone: 'bad' },
  };
  // What tells one line from another across two answers.
  const attKey = (a) => [a.kind, norm(a.repo), norm(a.root), a.folder || ''].join('|');
  function attentionCard(items, box, mine) {
    const fixable = (a) => !!(a.fix && a.fix.length);
    const lines = new Map();
    const list = el('ul', { class: 'att-list' });
    const count = el('span', { class: 'att-count' });
    const sum = el('span', { class: 'att-sum' });
    const all = readOnly ? null : el('button', { type: 'button', class: 'primary', id: 'att-fix-all', onclick: () => fixAll() });
    // Where the focus goes when the control that held it goes away (audit F3).
    const title = el('h2', { id: 'att-title', tabindex: '-1', text: 'Needs attention' });
    let busy = false;
    const left = () => items.filter((a) => lines.has(a));
    // The button of the first line with one after `a`, else of the first line with one.
    function nextButton(a) {
      const l = left().filter((b) => lines.get(b).button), i = items.indexOf(a);
      const b = l.find((x) => items.indexOf(x) > i) || l[0];
      return b ? lines.get(b).button : null;
    }
    function update() {
      const l = left(), f = l.filter(fixable).length;
      count.textContent = num(l.length);
      sum.textContent = !readOnly && l.length > f ? num(l.length - f) + ' needs you' : '';
      if (all) {
        all.textContent = 'Fix all (' + f + ')';
        all.hidden = !f;
        all.disabled = busy;
      }
      for (const s of lines.values()) if (s.button) s.button.disabled = busy;
      if (!l.length) list.replaceChildren(el('li', { class: 'att-clear', text: 'Nothing needs attention.' }));
    }
    function lower(text) { return /^The /.test(text) ? 't' + text.slice(1) : text; }
    async function run(a) {
      const s = lines.get(a), t = ATT[a.kind];
      const had = s.li.contains(document.activeElement);
      s.error.textContent = '';
      s.act.replaceChildren(el('span', { class: 'att-state', role: 'status', text: t.busy }));
      if (had) title.focus();
      try {
        for (const step of a.fix) await api(step.method, step.params);
      } catch (e) {
        // A fix's prune also drops every other worktree whose folder is gone, so a line can go
        // with another's fix: it counts as fixed when a new answer no longer holds it.
        const o = await api('stats.overview').catch(() => null);
        if (!o || o.attention.some((b) => attKey(b) === attKey(a))) {
          s.act.replaceChildren(s.button);
          s.error.textContent = e.message;
          if (had) s.button.focus();
          return false;
        }
      }
      s.li.classList.add('att-done');
      s.icon.textContent = '✓';
      s.act.replaceChildren(el('span', { class: 'att-state att-ok', role: 'status', text: 'Fixed' }));
      await new Promise((r) => setTimeout(r, 900));
      const moved = had && document.activeElement === title;
      s.li.remove();
      lines.delete(a);
      update();
      if (moved) (nextButton(a) || title).focus();
      return true;
    }
    // Runs the fixes one at a time. When every one succeeded the view loads again; when one
    // failed the card stays as it is, with each failed line's error under it (audit F3).
    async function runAll(todo) {
      busy = true;
      update();
      title.focus();
      const failed = [];
      for (const a of todo) if (lines.has(a) && !(await run(a))) failed.push(a);
      busy = false;
      update();
      if (failed.length) lines.get(failed[0]).button.focus();
      else if (mine()) { refocus = 'att-title'; route(); }
    }
    async function fixOne(a) {
      if (a.kind === 'profile') { location.hash = '#repo/' + encodeURIComponent(a.repo); return; }
      if (a.kind === 'folder_gone') {
        // Asks first, as the repo card's Remove does.
        await attempt(box, async () => {
          const r = (await repoList()).repos.find((x) => norm(x.repo) === norm(a.repo));
          removeRepo(r || { name: a.name, repo: a.repo, worktrees: 0, profile: null });
        });
        return;
      }
      busy = true;
      update();
      const done = await run(a);
      busy = false;
      update();
      if (done && mine()) { refocus = 'att-title'; route(); }
    }
    function fixAll() {
      const todo = left().filter(fixable), manual = left().filter((a) => !fixable(a));
      const what = (a) => (a.kind === 'folder_gone'
        ? 'Remove ' + a.name + ' from Beacon: deletes its index data, keeps its profile.'
        : ATT[a.kind].label + ': ' + a.name + ', ' + lower(a.text));
      const yours = (a) => (a.kind === 'profile'
        ? 'the profile of ' + a.name + ' does not parse; Open profile shows it.'
        : a.name + ': ' + lower(a.text));
      const go = el('button', { type: 'button', class: 'primary', text: 'Fix ' + todo.length });
      go.addEventListener('click', () => { dialog.close(); runAll(todo); });
      openDialog('Fix all',
        el('p', { text: 'This does, one after the other:' }),
        el('ul', { class: 'att-plan' }, todo.map((a) => el('li', { text: what(a) }))),
        manual.length ? el('p', { class: 'secondary', text: 'Left for you: ' + manual.map(yours).join(' ') }) : null,
        el('div', { class: 'row' }, go, el('button', { type: 'button', text: 'Cancel', onclick: () => dialog.close() })));
      go.focus();
    }
    for (const a of items) {
      const t = ATT[a.kind] || { glyph: '!', tone: 'warn' };
      const s = {
        icon: el('span', { class: 'att-icon', 'aria-hidden': 'true', text: t.glyph }),
        act: el('div', { class: 'att-act' }),
        error: el('p', { class: 'att-error', role: 'alert' }),
        button: null,
      };
      if (!readOnly && t.label && (fixable(a) || a.kind === 'profile')) {
        s.button = el('button', { type: 'button', class: a.kind === 'folder_gone' ? 'danger' : null, text: t.label,
          'aria-label': t.label + ': ' + a.name, onclick: () => fixOne(a) });
        s.act.append(s.button);
      }
      s.li = el('li', { class: 'att-' + t.tone }, s.icon,
        el('div', { class: 'att-text' },
          el('strong', { text: a.name }), ' ', el('span', { class: 'att-msg', text: a.text }),
          t.hint ? el('span', { class: 'att-hint', text: t.hint }) : null,
          fixable(a) ? el('code', { class: 'att-cmd', text: a.fix.map((x) => x.command).join('; ') }) : null,
          s.error),
        s.act);
      lines.set(a, s);
      list.append(s.li);
    }
    update();
    return el('section', { class: 'panel att-card', 'aria-labelledby': 'att-title' },
      el('div', { class: 'panel-head att-head' },
        el('div', { class: 'att-title' }, title, count),
        readOnly ? null : el('div', { class: 'end' }, sum, all)),
      list,
      readOnly ? null : el('p', { class: 'att-foot', text: 'Fixes run on this machine’s daemon. A line comes back if its problem does.' }));
  }
  // One repo's row: its name and common dir, state, figures (the tokens never loaded from
  // `stats.savings`, all days, against the most of any repo), and on this machine Pause or
  // Resume, Sync, Profile and Remove.
  function repoRow(r, never, max, box) {
    const open = () => { location.hash = '#repo/' + encodeURIComponent(r.repo); };
    let buttons = null;
    if (!readOnly) {
      const pause = el('button', { type: 'button', class: 'btn', text: r.state === 'paused' ? 'Resume' : 'Pause' });
      pause.addEventListener('click', () => attempt(box, async () => {
        await api(r.state === 'paused' ? 'repo.resume' : 'repo.pause', { repo: r.repo });
        route();
      }));
      // The main worktree's root: the folder holding `.git`.
      const root = /\/\.git$/.test(r.repo) ? r.repo.slice(0, -5) : null;
      let sync = null;
      if (root && r.exists && r.state !== 'paused') {
        sync = el('button', { type: 'button', class: 'btn', text: 'Sync' });
        sync.addEventListener('click', () => attempt(box, async () => {
          sync.disabled = true;
          sync.textContent = 'Syncing';
          try { await api('repo.sync', { root: root }); route(); } finally { sync.disabled = false; sync.textContent = 'Sync'; }
        }));
      }
      buttons = el('td', { class: 'acts' }, el('div', { class: 'actions' }, pause, sync,
        el('button', { type: 'button', class: 'btn', text: 'Profile', onclick: open }),
        el('button', { type: 'button', class: 'btn', text: 'Remove', onclick: () => removeRepo(r) })));
    }
    return el('tr', { class: 'repo-row' },
      el('th', { scope: 'row' }, el('button', { type: 'button', class: 'link', text: r.name, onclick: open }), el('div', { class: 'path', text: r.repo })),
      el('td', {}, el('div', { class: 'row' }, el('span', { class: 'rstate ' + r.state, text: r.state }),
        r.exists ? null : badge('folder missing', 'missing'), r.profile_error ? badge('profile error', 'missing') : null)),
      el('td', { class: 'num', text: num(r.files) }),
      el('td', { class: 'num', text: num(r.symbols) }),
      el('td', { class: 'num', text: num(r.worktrees) }),
      el('td', { class: 'secondary', text: r.last_call ? stamp(r.last_call) : 'never' }),
      el('td', { class: 'never', title: never ? num(never) + ' tokens' : null }, never ? prog(never, max, 'm-saved', short(never)) : '-'),
      buttons);
  }
  // What the Overview showed: the index's totals and size by part, and the languages.
  const PART_COLORS = ['#3f86de', '#23a370', '#f0a93a', '#8fb8ef', '#7fd0b0', '#6b7479', '#343b41'];
  function indexPanels(o) {
    const t = o.totals;
    const parts = o.index.parts;
    const total = parts.reduce((a, p) => a + p.bytes, 0);
    const bar = sv('svg', { class: 'hbar', viewBox: '0 0 1000 18', preserveAspectRatio: 'none', role: 'img',
      'aria-label': 'Index file by part; the table below has the numbers' });
    let x = 0;
    parts.forEach((p, i) => {
      if (!p.bytes) return;
      const w = p.bytes * 1000 / total;
      bar.append(sv('rect', { x: x, width: Math.max(w, 2), height: 18, fill: PART_COLORS[i],
        stroke: '#0b0d0f', 'stroke-width': 1, 'vector-effect': 'non-scaling-stroke' },
      svTitle(p.name + ': ' + num(p.bytes) + ' bytes (' + share(p.bytes, total) + ')')));
      x += w;
    });
    return [
      card({ title: 'The index', span: 7, sub: 'What every synced worktree holds, and the index file by part.', extra: cmd('beacon stats overview') },
        el('div', { class: 'panel-body' },
          el('section', { class: 'tiles', 'aria-label': 'Totals' },
            tile('Worktrees synced', num(t.worktrees)),
            tile('Files in views', num(t.files), 'over all synced worktrees'),
            tile('Distinct contents', num(t.contents), num(t.indexed) + ' indexed, ' + num(t.skipped) + ' skipped, ' + (t.excluded ? num(t.excluded) + ' never indexed by the profile, ' : '') + num(t.pending) + ' to index'),
            tile('Symbols', num(t.symbols), num(t.doc_sections) + ' doc sections'),
            tile('Index size', bytes(o.index.bytes), 'tables, indexes and free pages')),
          total ? bar : el('p', { class: 'secondary', text: 'The index file is empty.' })),
        total ? grid([['Part'], ['Bytes', 1], ['Size', 1], ['Share', 1]],
          parts.map((p, i) => [[swatch(PART_COLORS[i]), p.name], num(p.bytes), bytes(p.bytes), share(p.bytes, total)])) : null,
        el('p', { class: 'panel-foot path', text: o.index.file })),
      card({ title: 'Languages', span: 5, sub: 'What Beacon reads in each language, and its indexed contents.' },
        grid([['Language'], ['Extensions'], ['Beacon reads'], ['Contents', 1]],
          o.languages.map((l) => [l.name, el('span', { class: 'mono', text: l.extensions.join(' ') }), l.reads, num(l.contents)])),
        o.text_only.length ? sentence('Text only (lines found by locate, no symbols): ' +
          o.text_only.map((y) => y.ext + ' ' + num(y.contents)).concat(o.text_only_more ? ['… ' + num(o.text_only_more) + ' more'] : []).join(' · ')) : null),
    ];
  }

  async function viewRepo(dir) {
    const mine = current();
    const box = errorBox();
    const back = () => el('a', { href: '#repos', text: 'Repos' });
    viewHead('Repo', [back()]);
    app.replaceChildren(box);
    await attempt(box, async () => {
      // Read-only: no repo.exclude (it also edits), so no profile text and no patterns.
      const [list, ex] = await Promise.all([repoList(), readOnly ? null : api('repo.exclude', { repo: dir })]);
      if (!mine()) return;
      const r = list.repos.find((x) => x.repo === dir);
      if (!r) throw new Error('Beacon does not know ' + dir + ' any more.');
      const worktrees = await worktreesPanel(r, ex), folders = await foldersPanel(r, ex);
      if (!mine()) return;
      viewHead(r.name, [back(), r.name]);
      app.append(
        card({ title: 'Profile and figures' },
          el('div', { class: 'panel-body' },
            el('p', { class: 'path', text: r.repo }),
            el('dl', { class: 'facts' },
              el('div', {}, el('dt', { class: 'label', text: 'State' }), el('dd', {}, badge(r.state))),
              el('div', {}, el('dt', { class: 'label', text: 'Worktrees' }), el('dd', { text: num(r.worktrees) })),
              el('div', {}, el('dt', { class: 'label', text: 'Files' }), el('dd', { text: num(r.files) })),
              el('div', {}, el('dt', { class: 'label', text: 'Symbols' }), el('dd', { text: num(r.symbols) })),
              el('div', {}, el('dt', { class: 'label', text: 'Last call' }), el('dd', { class: 'small', text: when(r.last_call) }))),
            el('p', { class: 'secondary' }, 'Profile: ', el('span', { class: 'path', text: (ex ? ex.profile : r.profile) || 'none' })),
            ex && ex.text ? el('pre', { class: 'text', text: ex.text }) : null)),
        worktrees, folders, ex ? patternsPanel(r, ex) : null);
    });
  }

  async function worktreesPanel(r, ex) {
    const box = errorBox();
    const w = await api('repo.worktrees', { repo: r.repo });
    const rows = w.worktrees.map((t) => {
      const sync = el('button', { type: 'button', text: 'Sync now' });
      sync.addEventListener('click', () => attempt(box, async () => {
        sync.disabled = true;
        sync.textContent = 'Syncing';
        try { await api('repo.sync', { root: t.root }); route(); } finally { sync.disabled = false; sync.textContent = 'Sync now'; }
      }));
      const forget = el('button', { type: 'button', text: 'Forget', onclick: () => ask('Forget ' + t.root, [
        'Deletes this worktree\'s index data: its view, and the contents no other worktree uses.',
        'Keeps everything else. It is synced again the next time a session in it calls Beacon.',
      ], null, 'Forget', () => api('repo.forget', { root: t.root })) });
      return el('tr', {},
        el('th', { scope: 'row' }, el('span', { class: 'path', text: t.root }),
          t.exists ? null : el('div', {}, badge('folder missing', 'missing')),
          t.left_out.map((f) => el('div', { class: 'small secondary', text: 'left out ' + f + '/: ' + (ex ? 'more than ' + ex.left_out_limit : 'too many') + ' untracked files' }))),
        el('td', { class: 'num', text: num(t.tracked) }),
        el('td', { class: 'num', text: num(t.uncommitted) }),
        el('td', { class: 'secondary', text: when(t.last_call) }),
        el('td', {}, readOnly ? null : el('div', { class: 'actions' }, t.exists ? sync : null, forget)));
    });
    return panel('Worktrees', null, box,
      el('div', { class: 'scroll' }, el('table', {},
        el('thead', {}, el('tr', {}, ['Worktree', 'Tracked', 'Uncommitted', 'Last call', ''].map((h, i) =>
          el('th', { scope: 'col', class: i === 1 || i === 2 ? 'num' : null, text: h })))),
        el('tbody', {}, rows))),
      el('p', { class: 'panel-foot', text: (w.unsynced ? w.unsynced + ' more git worktrees are not synced yet. ' : '') +
        'A worktree is synced the first time a session in it calls Beacon.' }));
  }

  async function foldersPanel(r, ex) {
    if (folder.repo !== r.repo) folder = { repo: r.repo, path: '' };
    const box = errorBox();
    const holder = el('div', {});
    const section = panel('Folders', el('span', { class: 'muted small', text: 'in the main worktree' }), box, holder);
    async function show(p) {
      await attempt(box, async () => {
        const f = await api('repo.folders', { repo: r.repo, path: p });
        folder.path = p;
        const parts = p ? p.split('/') : [];
        const crumbs = el('div', { class: 'crumbs' },
          el('button', { type: 'button', class: 'link', text: '(root)', onclick: () => show('') }),
          parts.map((part, i) => ['/', el('button', { type: 'button', class: 'link', text: part,
            onclick: () => show(parts.slice(0, i + 1).join('/')) })]));
        const edit = (params) => editExclude(box, r, params);
        const rows = f.folders.map((d) => {
          const pattern = d.pattern;
          const listed = !!ex && (ex.search.includes(pattern) || ex.never_index.includes(pattern));
          const buttons = readOnly || d.state === 'left-out' ? [] : [
            d.state !== 'search-excluded' && d.state !== 'never-indexed'
              ? el('button', { type: 'button', text: 'Leave out of search', onclick: () => edit({ search: [pattern] }) }) : null,
            d.state !== 'never-indexed'
              ? el('button', { type: 'button', text: 'Never index', onclick: () => edit({ never: [pattern] }) }) : null,
            listed ? el('button', { type: 'button', text: 'Include again', onclick: () => edit({ remove: [pattern] }) }) : null,
          ];
          return el('tr', {},
            el('th', { scope: 'row' }, d.files || d.state !== 'left-out'
              ? el('button', { type: 'button', class: 'link', text: d.name + '/', onclick: () => show(d.path) })
              : el('span', { class: 'mono', text: d.name + '/' }),
            d.reason ? el('div', { class: 'small secondary', text: d.reason }) : null,
            ex && !listed && (d.state === 'search-excluded' || d.state === 'never-indexed')
              ? el('div', { class: 'small muted', text: 'left out by another pattern (see Patterns)' }) : null),
            el('td', { class: 'num', text: num(d.files) }),
            el('td', {}, badge(d.state)),
            el('td', {}, el('div', { class: 'actions' }, buttons)));
        });
        holder.replaceChildren(crumbs, el('div', { class: 'scroll' }, el('table', {},
          el('thead', {}, el('tr', {}, ['Folder', 'Files', 'State', ''].map((h, i) =>
            el('th', { scope: 'col', class: i === 1 ? 'num' : null, text: h })))),
          el('tbody', {}, rows.length ? rows : el('tr', {}, el('td', { colspan: 4, class: 'muted', text: 'no folders here' }))))));
      });
    }
    await show(folder.path);
    return section;
  }

  function patternsPanel(r, ex) {
    const box = errorBox();
    const edit = (params) => editExclude(box, r, params);
    const list = (title, items) => el('div', { class: 'field' }, el('h3', { text: title }),
      el('ul', { class: 'plain patterns' }, items.length ? items.map((p) => el('li', {}, el('span', { text: p }),
        el('button', { type: 'button', text: 'Remove', 'aria-label': 'Remove ' + p, onclick: () => edit({ remove: [p] }) })))
        : el('li', { class: 'muted', text: 'none' })));
    const input = el('input', { type: 'text', id: 'pattern-new', placeholder: 'vendor/**', spellcheck: 'false' });
    const which = el('select', { id: 'pattern-list', 'aria-label': 'List' },
      el('option', { value: 'search', text: 'leave out of search' }), el('option', { value: 'never', text: 'never index' }));
    const add = el('button', { type: 'button', text: 'Add pattern' });
    const submit = () => {
      const p = input.value.trim();
      if (p) edit({ [which.value]: [p] });
    };
    add.addEventListener('click', submit);
    input.addEventListener('keydown', (e) => { if (e.key === 'Enter') { e.preventDefault(); submit(); } });
    return panel('Patterns', el('span', { class: 'muted small', text: 'globs over repo-relative paths' }),
      el('div', { class: 'panel-body' },
        ex.note ? el('p', { class: 'notice', text: ex.note }) : null,
        el('div', { class: 'columns' }, list('Left out of search', ex.search), list('Never indexed', ex.never_index)),
        el('div', { class: 'field' }, el('label', { for: 'pattern-new', text: 'Add a pattern' }),
          el('div', { class: 'row' }, input, which, add)),
        box));
  }

  // ---- Savings ----
  const SAV_PERIODS = [[1, 'Today'], [7, '7 days'], [0, 'Since the first call']];
  const sav = { days: 0 };
  async function viewSavings() {
    const mine = current();
    const box = errorBox();
    viewHead('Savings', null, picker(SAV_PERIODS, sav.days, (d) => { sav.days = d; route(); }));
    const hero = el('div', { class: 'hero', hidden: true });
    const body = el('div', { class: 'grid' });
    const usage = el('div', { class: 'stack' });
    const bench = el('div', { class: 'stack' });
    app.replaceChildren(box, hero, body, usage, bench);
    restoreFocus();
    // The three parts load apart, so a report that cannot be read leaves the figures above it.
    tokenUse(usage, mine);
    benchmark(bench, mine);
    await attempt(box, async () => {
      const [s, list] = await Promise.all([api('stats.savings', { days: sav.days }), repoList()]);
      if (!mine()) return;
      drawSavings(s, list, hero, body);
    });
  }
  function drawSavings(s, list, hero, body) {
    const t = s.totals;
    const period = s.days === 1 ? 'today' : s.days === 0 ? 'since the first call' : 'in the last ' + s.days + ' days';
    const first = s.per_day[0], last = s.per_day[s.per_day.length - 1];
    const range = s.per_day.length === 1 ? dayName(last.date) : dayName(first.date) + ' to ' + dayName(last.date);
    const figure = (label, value, sub, title) => el('div', {}, el('span', { class: 'label', text: label }),
      el('div', { class: 'v', title: title, text: value }), el('div', { class: 'sub', text: sub }));
    hero.replaceChildren(
      el('div', {}, el('span', { class: 'label', text: 'Tokens never loaded · ' + range }),
        el('div', { class: 'big', id: 'savings-never', title: num(t.never_loaded) + ' tokens' }, short(t.never_loaded), el('small', { text: 'tokens' })),
        t.whole ? beam(t) : el('p', { class: 'note', text: 'No read call ' + period + ' recorded the size of its files, so there is nothing to compare yet.' })),
      figure('Less than whole files', t.whole ? Math.round(t.never_loaded * 100 / t.whole) + ' %' : '-', 'what agents did not have to read'),
      figure('Sessions', num(t.sessions), 'in ' + num(t.repos) + (t.repos === 1 ? ' repo' : ' repos')),
      figure('Tokens Beacon sent', short(t.tokens), 'all tools', num(t.tokens) + ' tokens'));
    hero.hidden = false;

    const days = chartAndTable(
      dayBars(s.per_day, [{ key: 'sent', cls: 'm-sent', label: 'sent' }, { key: 'never_loaded', cls: 'm-saved', label: 'never loaded' }],
        'Tokens per day, sent and never loaded', (d) => ['whole files ' + num(d.whole)], chartWidth(7)),
      el('div', { class: 'table-scroll' }, grid([['Day'], ['Sent', 1], ['Never loaded', 1], ['Whole files', 1], ['Never loaded, share', 1]],
        s.per_day.slice().reverse().map((d) => [d.date, num(d.sent), num(d.never_loaded), num(d.whole), share(d.never_loaded, d.whole)]))));
    const max = Math.max(1, ...s.repos.map((r) => r.never_loaded));
    const repoRows = s.repos.map((r) => [
      el('div', {}, el('div', { class: 'repo-name', text: r.name || 'outside any repo' }), r.repo ? el('div', { class: 'path', text: r.repo }) : null),
      num(r.sessions), short(r.tokens), prog(r.never_loaded, max, 'm-saved', short(r.never_loaded))]);
    const calls = s.tools.reduce((a, x) => a + x.calls, 0);
    const toolRows = s.tools.map((x) => [el('span', { class: 'mono', text: x.tool }), num(x.calls), short(x.tokens),
      prog(x.calls, calls, 'm-sent', share(x.calls, calls))]);
    body.replaceChildren(
      card({ title: 'Tokens per day', span: 7, sub: 'Bar height is what the whole files would have cost.', extra: days.extra },
        el('div', { class: 'keys' }, keyed('m-sent', 'Sent'), keyed('m-saved', 'Never loaded')), ...days.body),
      card({ title: 'By repo', span: 5, sub: 'Never loaded, against all Beacon sent there.' },
        s.repos.length ? grid([['Repo'], ['Sessions', 1], ['Sent', 1], ['Never loaded']], repoRows)
          : sentence('No session called Beacon ' + period + '.')),
      card({ title: 'Calls by tool', span: 7, sub: 'How agents use Beacon, and what each tool sent.' },
        toolRows.length ? grid([['Tool'], ['Calls', 1], ['Tokens sent', 1], ['Share of calls']], toolRows) : sentence('No call ' + period + '.')),
      gatePanel(s.gate, list, period),
      card({ title: 'How this is counted', span: 12, extra: cmd('beacon stats savings --days ' + s.days) },
        el('div', { class: 'panel-body' },
          el('p', { class: 'note', text: '"Never loaded" is the size of the whole files each read named, less what Beacon sent, at 4 bytes a token. ' +
            'It is an upper bound: an agent without Beacon might have read a range too. It counts read only; the turns locate saves over ' +
            'searching and the reads the read gate held back are not in the figure. Calls from the command line are left out.' }),
          el('p', { class: 'note', text: 'Source: the ledger in state.db, one row per tool call' + (s.first ? ', the first on ' + stamp(s.first) : '') +
            '. Days end at midnight ' + (s.zone === 'local' ? 'local time' : 'UTC') + '.' }))));
  }
  // The bar of the whole files `read` named: what it sent (blue), then what never loaded (green).
  function beam(t) {
    const lit = el('i', { class: 'lit' }), rest = el('i', { class: 'kept' });
    lit.style.flex = '0 0 ' + Math.min(100, t.sent * 100 / t.whole) + '%';
    rest.style.flex = '1 1 0';
    return el('div', {},
      el('div', { class: 'beam', role: 'img', 'aria-label': 'Whole files named by read calls: ' + num(t.whole) + ' tokens. Beacon sent ' +
        num(t.sent) + '; ' + num(t.never_loaded) + ' were never loaded.' }, lit, rest),
      el('div', { class: 'beam-labels' },
        el('span', {}, key('m-sent'), 'sent ', el('b', { text: short(t.sent) })),
        el('span', {}, key('m-saved'), 'never loaded ', el('b', { text: short(t.never_loaded) })),
        el('span', { class: 'meta', text: 'of ' + short(t.whole) + ' in the whole files' })));
  }
  // The read gate's counts: whole reads held back and what came next (decision 0048).
  function gatePanel(g, list, period) {
    const on = list.read_gate === 'on';
    const state = 'The read gate is ' + (on ? 'on' : 'off') + (g.first ? '; it first held a read back on ' + stamp(g.first) : '') +
      (readOnly ? '.' : '; switch it in Settings.');
    const o = { title: 'The read gate', span: 5, sub: 'Whole reads of large files it held back, and what agents did next.' };
    if (!g.whole && !g.repeat && !g.then_ranged && !g.then_whole) {
      return card(o, sentence('The read gate held back no read ' + period + '. ' + state));
    }
    const node = (n, text, cls) => el('div', { class: 'node' }, el('div', { class: 'n' + (cls ? ' ' + cls : ''), text: num(n) }), el('div', { class: 't', text: text }));
    return card(o,
      el('div', { class: 'flow' },
        node(g.whole, 'whole reads held back, with the file\'s outline'),
        el('div', { class: 'arrow', 'aria-hidden': 'true', text: 'then' }),
        el('div', { class: 'split' },
          node(g.then_ranged, 'read just the lines they needed', 'kept'),
          node(g.then_whole, 'asked again and got the whole file'))),
      el('div', { class: 'panel-body' }, el('p', { class: 'note', text: 'Plus ' + num(g.repeat) + ' repeat reads of lines an agent already had, held back once. ' + state })));
  }

  // ---- Savings: token use (the baseline and misses reports) ----
  const CATEGORY = { Read: 'Reading files', Search: 'Searching', Test: 'Test runs', Mcp: 'MCP tools', Subagent: 'Subagent reports', Other: 'Other commands' };
  async function tokenUse(holder, mine) {
    const box = errorBox();
    holder.replaceChildren(el('h2', { class: 'section', text: 'Token use in the session logs' }),
      el('p', { class: 'section-lede', text: 'Where tool output went in the sessions beacon baseline measured, and what went around Beacon by the rules of beacon misses.' }), box);
    await attempt(box, async () => {
      // The misses part never hides the baseline: its failure becomes a sentence in its panel.
      const [b, m] = await Promise.all([api('stats.baseline'),
        api('stats.misses').catch((e) => ({ error: e.message }))]);
      if (!mine()) return;
      if (!b.report) {
        holder.append(panel('Token use', el('div', { class: 'end' }, cmd('beacon baseline')), sentence(b.markdown
          ? 'The newest baseline, ' + b.markdown.file + ' (' + b.markdown.date + '), has no figures file beside it. Run beacon baseline again to see it here.'
          : 'No baseline yet. Run beacon baseline --logs <Claude Code project folder> to measure where tokens go.')),
        ...missesPanels(m));
        return;
      }
      const r = b.report, t = r.totals;
      const range = r.since.slice(0, 10) + ' to ' + r.now.slice(0, 10);
      const cats = r.categories.slice().sort((x, y) => y.bytes - x.bytes).map((c) => ({
        label: CATEGORY[c.name] || c.name, value: c.bytes, text: num(c.tokens) + ' est. tokens' }));
      holder.append(
        panel('Where tool output goes', el('div', { class: 'end' }, cmd('beacon baseline')),
          sentence('Report of ' + b.date + ', covering ' + range + ': ' + num(r.runs.main) + ' sessions and ' + num(r.runs.subagent) +
            ' subagent runs, ' + num(t.turns) + ' turns. Tokens are output bytes / 4.'),
          cats.length ? barTable([['Category'], [''], ['Tool output', 1], ['Share', 1]], cats, t.tool_output_bytes)
            : sentence('The report counted no tool output.')),
        el('section', { class: 'tiles', 'aria-label': 'Input tokens' },
          tile('Input tokens', num(t.input_total), num(t.input_uncached) + ' uncached, ' + num(t.input_cache_write) + ' written to cache'),
          tile('Re-read from cache', share(t.input_cache_read, t.input_total), num(t.input_cache_read) + ' tokens'),
          tile('Tokens per turn', t.turns ? num(Math.floor(t.input_total / t.turns)) : '-', 'input tokens / turns'),
          tile('Output tokens', num(t.output))),
        panel('Runs by agent type', el('span', { class: 'muted small', text: 'subagent runs; medians per run' }),
          r.agent_types.length ? grid([['Agent type'], ['Runs', 1], ['Median turns', 1], ['Median input tokens', 1]],
            r.agent_types.map((a) => [a.agent_type, num(a.runs), num(a.median_turns), num(a.median_input_total)]))
            : sentence('The report has no subagent runs.'),
          el('p', { class: 'panel-foot path', text: b.file })),
        ...missesPanels(m));
    });
  }

  // ---- what went around Beacon: the newest misses report ----
  function missesPanels(m) {
    const title = 'What went around Beacon';
    const unusable = (why) => [panel(title, el('div', { class: 'end' }, cmd('beacon misses')), sentence((m.file ? 'The newest misses report, ' + m.file + ', ' : 'The misses report ') +
      'cannot be read: ' + why + '. Run beacon misses again.'))];
    if (m.error) return unusable(m.error);
    if (!m.report) {
      return [panel(title, el('div', { class: 'end' }, cmd('beacon misses')), sentence('No misses report yet. Run beacon misses to count, from the session logs, ' +
        'the searches, whole reads and locate answers that went around Beacon in tracked repos.'))];
    }
    try { return drawMisses(m, title); } catch (e) { return unusable(e.message); }
  }
  function drawMisses(m, title) {
    const r = m.report, t = r.total;
    const range = r.since.slice(0, 10) + ' to ' + r.now.slice(0, 10);
    // One row per repo, then the total when there are several.
    const rows = (cells) => r.repos.map((x) => [x.name, ...cells(x)])
      .concat(r.repos.length > 1 ? [['Total', ...cells(t)]] : []);
    const bytesGrid = (k, what) => grid([['Repo'], [what, 1], ['Bytes returned', 1], ['Est. tokens', 1]],
      rows((x) => [num(x[k].count), num(x[k].bytes), num(Math.floor(x[k].bytes / 4))]));
    const callsOf = (x) => Object.entries(x.beacon_calls).map(([k, v]) => k + ' ' + num(v)).join(', ') || '-';
    const h3 = (text) => el('div', { class: 'panel-body' }, el('h3', { text: text }));
    const top = (text) => el('span', { class: 'muted small', text: text });
    // The rules' numbers come with the report; a report from before they did leaves the phrase out.
    const rule = (v, text) => (typeof v === 'number' ? text(v) : '');
    const large = rule(r.large_read_bytes, (v) => ' over ' + v / 1024 + ' KB');
    return [
      panel(title, el('div', { class: 'end' }, cmd('beacon misses')),
        sentence('Report of ' + m.date + ', covering ' + range + ', from ' + num(r.files_parsed) + ' session log files.'),
        el('div', { class: 'panel-body' }, el('ul', { class: 'plain' }, r.summary.map((s) => el('li', { text: s })))),
        h3('Searches for a name Beacon knows' + rule(r.max_definitions, (v) => ' (defined in at most ' + v + ' places)')), bytesGrid('searches', 'Searches'),
        t.common_names && t.common_names.count
          ? sentence(num(t.common_names.count) + ' searches for common names' +
            rule(r.max_definitions, (v) => ' (defined in more than ' + v + ' places)') + ' returned ' +
            bytes(t.common_names.bytes) + '; not counted.')
          : null,
        h3('Whole reads of indexed code and test files' + large), bytesGrid('whole_reads', 'Reads'),
        h3('Repeat whole reads in one session'), bytesGrid('repeat_reads', 'Reads'),
        h3('locate answers not followed' + rule(r.follow_window, (v) => ' within the next ' + v + ' file-touching calls after their message')),
        typeof r.follow_window === 'number'
          ? sentence('The calls are counted from after the assistant message the locate was in (a call made in the same message ' +
            'could not see the answer); for the locate calls one message makes at once (a batch), as many as the batch has ' +
            'calls when that is more than ' + r.follow_window + '.')
          : null,
        t.locate.calls
          ? grid([['Repo'], ['locate calls', 1], ['With pointers', 1], ['Not followed', 1], ['Share', 1]],
            rows((x) => [num(x.locate.calls), num(x.locate.with_pointers), num(x.locate.not_followed),
              share(x.locate.not_followed, x.locate.with_pointers)]))
          : sentence('No locate call in the period.'),
        h3('Use'),
        grid([['Repo'], ['Sessions', 1], ['With a Beacon call', 1], ['Subagent runs', 1], ['With a Beacon call', 1], ['Beacon calls by tool']],
          rows((x) => [num(x.runs.main), num(x.runs.main_with_beacon), num(x.runs.subagent), num(x.runs.subagent_with_beacon), callsOf(x)])),
        r.note_actions.length
          ? sentence('Notes and read gates the hooks gave, by action: ' + r.note_actions.map((a) => a.action + ' ' + num(a.count)).join(', ') + '.')
          : null),
      panel('Names searched for', top('top 20 by bytes returned'),
        r.top_names.length
          ? grid([['Name'], ['Repo'], ['Definitions', 1], ['Searches', 1], ['Bytes returned', 1], ['Beacon locate answer, bytes', 1]],
            r.top_names.map((x) => [el('span', { class: 'mono small', text: x.name }), x.repo, num(x.definitions), num(x.searches),
              num(x.bytes), num(x.locate_bytes)]))
          : sentence('No search for a name Beacon knows.')),
      panel('Files read whole', top('top 20 by bytes returned'),
        r.top_files.length
          ? grid([['File'], ['Repo'], ['Reads', 1], ['Bytes returned', 1]],
            r.top_files.map((x) => [el('span', { class: 'mono small', text: x.path }), x.repo, num(x.reads), num(x.bytes)]))
          : sentence('No whole read of an indexed code or test file' + large + '.')),
      panel('Misses reports', top('newest first'),
        grid([['Date'], ['File']], m.reports.map((x) => [x.date, el('span', { class: 'path', text: x.file })])),
        sentence('A search for a name can be the right tool (to find every use of it), and "not followed" is a rule of thumb.')),
    ];
  }

  // ---- Savings: the benchmark ----
  async function benchmark(holder, mine) {
    const box = errorBox();
    holder.replaceChildren(el('h2', { class: 'section', text: 'Benchmark' }),
      el('p', { class: 'section-lede', text: 'The newest results of each beacon bench suite: the same tasks with Beacon off and on.' }), box);
    await attempt(box, async () => {
      const v = await api('stats.bench');
      if (!mine()) return;
      if (!v.suites.length) {
        holder.append(panel('Benchmark results', el('div', { class: 'end' }, cmd('beacon bench')), sentence('No benchmark results yet.')));
        return;
      }
      for (const s of v.suites) {
        const cost = (c) => (typeof c === 'number' ? '$' + c.toFixed(2) : '-');
        holder.append(panel('Suite ' + s.suite, el('span', { class: 'muted small', text: 'results ' + s.results }),
          s.both.length ? el('div', {},
            el('div', { class: 'panel-body' }, el('h3', { text: 'Beacon off against on, medians per task' })),
            grid([['Task'], ['Turns off', 1], ['Turns on', 1], ['Input tokens off', 1], ['Input tokens on', 1], ['Passed off', 1], ['Passed on', 1]],
              s.both.map((b) => [b.task, num(b.off.median_turns), num(b.on.median_turns), num(b.off.median_input_tokens),
                num(b.on.median_input_tokens), b.off.passed + ' of ' + b.off.runs, b.on.passed + ' of ' + b.on.runs])))
            : sentence('No task has runs with Beacon both off and on in these results.'),
          el('div', { class: 'panel-body' }, el('h3', { text: 'Runs' })),
          grid([['Task'], ['Beacon'], ['Check'], ['Turns', 1], ['Input tokens', 1], ['Cost', 1]],
            s.runs.map((r) => [r.task, r.arm, r.passed ? 'passed' : 'failed (' + r.status + ')', num(r.turns), num(r.input_tokens), cost(r.cost_usd)])),
          el('p', { class: 'panel-foot path', text: s.folder })));
      }
    });
  }

  // ---- Settings ----
  // The repos whose profile sets the read gate for themselves ([hooks] read_gate), as a line.
  function gateOverrides(repos) {
    const set = repos.filter((r) => typeof r.read_gate === 'boolean');
    return set.length ? el('p', { class: 'overrides', text: 'Set by their profile ([hooks] read_gate): ' +
      set.map((r) => r.name + ' ' + (r.read_gate ? 'on' : 'off')).join(', ') + '.' }) : null;
  }
  // One setting: its title and text at the left, its control at the right; settings come in
  // groups, each a section with its title.
  const setting = (title, texts, control) => el('section', { class: 'setting' },
    el('div', {}, el('h2', { text: title }), texts), control);
  const group = (title, ...rows) => el('section', { class: 'panel' }, el('div', { class: 'panel-head' }, el('h2', { text: title })), rows);
  const GATE_TEXT = 'Holds back an agent\'s first whole read of a large indexed file and gives it the file\'s outline instead, ' +
    'and a repeat read of lines it already has. The same read tried again always goes through. A repo\'s profile can set its own.';
  // What the old status bar and the rail's foot showed: the build and the page's address, the
  // daemon's pid, uptime and home.
  function pageAndState() {
    const d = daemonInfo;
    return [
      setting('Address and build', [el('p', { text: d ? 'Beacon ' + d.version + (d.build ? ', build ' + d.build : '') + ', serving it at ' + location.host + '.' : 'Served at ' + location.host + '.' })], null),
      group('Where Beacon keeps its state', setting('Home', d ? [el('p', {}, el('span', { class: 'path', text: d.home })),
        el('p', { class: 'facts', text: 'index file ' + bytes(d.index_bytes) + ' · daemon pid ' + d.pid + ' · up ' + uptime(d.uptime_seconds) })] : [], null)),
    ];
  }
  async function viewSettings() {
    const mine = current();
    const box = errorBox();
    viewHead('Settings', null);
    app.replaceChildren(box);
    await attempt(box, async () => {
      if (readOnly) {
        // repo.unlisted and repo.read_gate also set what they give, so the read-only page reads
        // both from repo.list.
        const l = await repoList();
        if (!mine()) return;
        const [page, state] = pageAndState();
        app.append(
          group('Agents',
            setting('Read gate', [el('p', { class: 'state-text', text: l.read_gate === 'on'
              ? 'The read gate is on: an agent\'s first whole read of a large indexed file, and a repeat read, are held back once.'
              : 'The read gate is off: no read is held back.' }), el('p', { text: GATE_TEXT }), gateOverrides(l.repos)], null),
            setting('Repos that aren\'t listed', [el('p', { class: 'state-text', text: l.unlisted === 'track'
              ? 'Beacon tracks a repo that is not in the list the first time a session in it calls Beacon.'
              : 'Beacon ignores a repo that is not in the list.' })], null)),
          group('The page', page,
            setting('This page on the local network', [el('p', { text: 'You opened it from another computer, so it is read-only. ' +
              'Open it on ' + ((daemonInfo && daemonInfo.machine) || 'the machine Beacon runs on') + ' to change things.' })], null)),
          state);
        return;
      }
      const [u, g] = await Promise.all([api('repo.unlisted'), api('repo.read_gate')]);
      if (!mine()) return;
      const sw = el('button', { type: 'button', class: 'switch', role: 'switch', id: 'read-gate', 'aria-checked': String(g.read_gate === 'on'),
        'aria-label': 'Read gate' });
      sw.addEventListener('click', () => attempt(box, async () => {
        refocus = 'read-gate';
        await api('repo.read_gate', { value: g.read_gate === 'on' ? 'off' : 'on' });
        route();
      }));
      const choose = (value, label) => el('button', { type: 'button', id: 'unlisted-' + value, 'aria-pressed': String(u.policy === value), text: label,
        onclick: () => { if (u.policy !== value) attempt(box, async () => { refocus = 'unlisted-' + value; await api('repo.unlisted', { policy: value }); route(); }); } });
      const port = location.port;
      const lan = daemonInfo && daemonInfo.lan;
      const [page, state] = pageAndState();
      // Open in editor on the Graph tab (decision 0080): one of the fixed link schemes, shown by
      // name, kept in this browser's localStorage; this machine only.
      const schemes = window.beaconBoard.EDITORS;
      let chosenEditor = 'vscode';
      try { const e = localStorage.getItem('beacon.editor'); if (schemes.includes(e)) chosenEditor = e; } catch (e) { /* the default */ }
      const editorPick = el('select', { id: 'editor', 'aria-label': 'Editor for Open in editor' },
        schemes.map((v) => el('option', { value: v, text: v === 'none' ? 'none' : v + '://', selected: v === chosenEditor })));
      editorPick.addEventListener('change', () => { try { localStorage.setItem('beacon.editor', editorPick.value); } catch (e) { /* kept for this page only */ } });
      app.append(
        group('Agents',
          setting('Read gate', [el('p', { class: 'state-text', text: g.read_gate === 'on' ? 'On for every repo whose profile does not set its own.' : 'Off for every repo whose profile does not set its own: a whole read of a large file gets its outline as a note beside it.' }),
            el('p', { text: GATE_TEXT }), gateOverrides(g.overrides)], sw),
          setting('Repos that aren\'t listed', [el('p', { text: 'What Beacon does the first time a session works in a repo that is not in the list. Track: it syncs and answers there and adds the repo to the index. Ignore: sessions there get no tools and a one-line answer.' }),
            el('p', { class: 'facts' }, 'The list file: ', el('span', { class: 'path', text: u.file }))],
          el('div', { class: 'seg2', role: 'group', 'aria-label': 'Unlisted repos' }, choose('track', 'Track'), choose('ignore', 'Ignore')))),
        group('The page', page,
          setting('This page on the local network', [
            el('p', { text: lan
              ? 'Other computers on the network can open it read-only with the same link: ' + lan.replace(/\?.*$/, '') + ' and its token.'
              : 'This machine has no address on a private network, so the page is served on this machine only.' }),
            lan ? el('p', { text: 'On Windows, the firewall drops them until a rule allows port ' + port + ' on the network profile in use; docs/ui.md has the command. Anyone who can see the link can open the read-only page.' }) : null],
          lan ? copyButton(lan, 'Copy LAN link', 'btn') : null),
          setting('Open in editor', [el('p', { text: 'The editor that the Open in editor links of the Graph tab open a file or a symbol in. Kept in this browser.' })], editorPick)),
        state);
      restoreFocus();
    });
  }

  // ---- graph: assets/ui/graph.js, given the helpers it shares ----
  const viewGraph = window.beaconGraph({ app, api, el, sv, svTitle, legendKey, num, errorBox, panel, attempt, sentence, current, PALETTE, GREY, readOnly: () => readOnly });

  // ---- routing ----
  const TABS = ['activity', 'repos', 'graph', 'savings', 'settings'];
  const TITLES = { activity: 'Activity', repos: 'Repos', graph: 'Graph', savings: 'Savings', settings: 'Settings' };
  // The tabs of earlier pages, for old bookmarks: what they showed is in these views now.
  const MOVED = { overview: 'repos', tokens: 'savings', benchmark: 'savings' };
  function route() {
    generation++;
    calls.abort();
    calls = new AbortController();
    hideTip();
    let hash = location.hash || '#activity';
    // A repo's address; a malformed one (`#repo/%`) shows the default tab.
    let dir = null;
    if (hash.startsWith('#repo/')) {
      try { dir = decodeURIComponent(hash.slice(6)); } catch (e) { hash = '#activity'; }
    }
    // The graph's address: `#graph?repo=...&level=...&target=...`.
    let graph = null;
    if (hash === '#graph' || hash.startsWith('#graph?')) {
      graph = new URLSearchParams(hash.slice(7));
      hash = '#graph';
    }
    const name = MOVED[hash.slice(1)] || hash.slice(1);
    const tab = dir !== null ? 'repos' : TABS.includes(name) ? name : 'activity';
    for (const a of document.querySelectorAll('.tab')) {
      if (a.dataset.tab === tab) a.setAttribute('aria-current', 'page');
      else a.removeAttribute('aria-current');
    }
    app.dataset.view = tab;
    viewHead(TITLES[tab], null);
    header();
    if (!token) {
      app.replaceChildren(el('p', { class: 'error', text: 'This page needs the address beacon ui prints. Run beacon ui to open it.' }));
      return;
    }
    if (dir !== null) viewRepo(dir);
    else if (tab === 'settings') viewSettings();
    else if (tab === 'repos') viewRepos();
    else if (tab === 'graph') viewGraph(graph);
    else if (tab === 'savings') viewSavings();
    else viewActivity();
  }
  // The views need to know whether the page is read-only before they draw their controls.
  const ready = token ? api('daemon').then((d) => { readOnly = !!d.read_only; daemonInfo = d; }, () => {}) : Promise.resolve();
  ready.then(() => {
    window.addEventListener('hashchange', route);
    route();
    // The Repos tab's count on whichever view the page opens, from the cheap form of
    // stats.overview (no index pages, totals or languages); the Repos view asks for the whole.
    if (token && !(app.dataset.view === 'repos' && !location.hash.startsWith('#repo/'))) api('stats.overview', { attention_only: true }, true).catch(() => {});
  });
})();
