'use strict';
// Beacon's page. Every value from the server goes into the page as text; no markup is built
// from strings. One function per view, one helper for API calls. See docs/ui.md.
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
  // waits on it runs.
  let calls = new AbortController();
  async function api(method, params) {
    const signal = calls.signal;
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

  // ---- header ----
  // The line under the header: read-only from another computer, or on this machine the page's
  // address on the LAN with a button that copies it, token included.
  function access(daemon) {
    const line = document.getElementById('access');
    if (daemon.read_only) {
      line.replaceChildren('Read-only: open the page on ' + (daemon.machine || 'the machine Beacon runs on') + ' to change things.');
    } else if (daemon.lan) {
      if (line.dataset.lan === daemon.lan) return;
      line.dataset.lan = daemon.lan;
      const copy = el('button', { type: 'button', class: 'link', text: 'Copy link' });
      copy.addEventListener('click', async () => {
        try { await navigator.clipboard.writeText(daemon.lan); copy.textContent = 'Copied'; } catch (e) { copy.textContent = 'Cannot copy'; }
      });
      line.replaceChildren('On the LAN, read-only: ', el('span', { class: 'mono', text: daemon.lan.replace(/\?.*$/, '') }), ' ', copy);
    } else {
      line.replaceChildren();
    }
    line.hidden = !line.childNodes.length;
  }
  async function header() {
    try {
      const daemon = await api('daemon');
      document.getElementById('version').textContent = 'v' + daemon.version;
      document.getElementById('daemon-dot').className = 'dot up';
      document.getElementById('daemon-state').textContent = 'Daemon running';
      document.getElementById('daemon-info').textContent =
        'pid ' + daemon.pid + ' · up ' + uptime(daemon.uptime_seconds) + ' · ' + daemon.home;
      access(daemon);
    } catch (e) {
      document.getElementById('daemon-dot').className = 'dot down';
      document.getElementById('daemon-state').textContent = 'Daemon not reachable';
      document.getElementById('daemon-info').textContent = e.message;
    }
  }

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

  // ---- views ----
  async function viewRepos() {
    const mine = current();
    const box = errorBox();
    const body = el('div', { class: 'scroll' });
    const add = el('button', { type: 'button', class: 'primary', text: 'Add folder', onclick: addFolder });
    app.replaceChildren(panel('Repos', readOnly ? null : el('div', { class: 'end' }, add), box, body));
    await attempt(box, async () => {
      const list = await api('repo.list');
      if (!mine()) return;
      if (!list.repos.length) {
        body.append(el('p', { class: 'panel-foot', text: 'No repos yet. Add a folder, or call Beacon from a session in a repo.' }));
        return;
      }
      const head = ['Repo', 'State', 'Worktrees', 'Files', 'Symbols', 'Last call', ''];
      body.append(el('table', {},
        el('thead', {}, el('tr', {}, head.map((h, i) =>
          el('th', { scope: 'col', class: i >= 2 && i <= 4 ? 'num' : null, text: h })))),
        el('tbody', {}, list.repos.map((r) => {
          const pause = el('button', { type: 'button', text: r.state === 'paused' ? 'Resume' : 'Pause' });
          pause.addEventListener('click', () => attempt(box, async () => {
            await api(r.state === 'paused' ? 'repo.resume' : 'repo.pause', { repo: r.repo });
            route();
          }));
          return el('tr', {},
            el('th', { scope: 'row' },
              el('button', { type: 'button', class: 'link', text: r.name, onclick: () => { location.hash = '#repo/' + encodeURIComponent(r.repo); } }),
              el('div', { class: 'path', text: r.repo })),
            el('td', {}, el('div', { class: 'row' }, badge(r.state),
              r.exists ? null : badge('folder missing', 'missing'),
              r.profile_error ? badge('profile error', 'missing') : null)),
            el('td', { class: 'num', text: num(r.worktrees) }),
            el('td', { class: 'num', text: num(r.files) }),
            el('td', { class: 'num', text: num(r.symbols) }),
            el('td', { class: 'secondary', text: when(r.last_call) }),
            el('td', {}, readOnly ? null : el('div', { class: 'actions' }, pause,
              el('button', { type: 'button', text: 'Remove', onclick: () => removeRepo(r) }))));
        }))));
      body.append(el('p', { class: 'panel-foot', text: 'Unlisted repos are ' +
        (list.unlisted === 'track' ? 'tracked the first time a session in them calls Beacon.' : 'ignored.') }));
    });
  }

  async function viewRepo(dir) {
    const mine = current();
    const box = errorBox();
    app.replaceChildren(el('p', {}, el('a', { href: '#repos', text: 'Repos' })), box);
    await attempt(box, async () => {
      // Read-only: no repo.exclude (it also edits), so no profile text and no patterns.
      const [list, ex] = await Promise.all([api('repo.list'), readOnly ? null : api('repo.exclude', { repo: dir })]);
      if (!mine()) return;
      const r = list.repos.find((x) => x.repo === dir);
      if (!r) throw new Error('Beacon does not know ' + dir + ' any more.');
      const worktrees = await worktreesPanel(r, ex), folders = await foldersPanel(r, ex);
      if (!mine()) return;
      app.append(
        panel(r.name, el('span', { class: 'path', text: r.repo }),
          el('div', { class: 'panel-body' },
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

  // The repos whose profile sets the read gate for themselves ([hooks] read_gate), as a line.
  function gateOverrides(repos) {
    const set = repos.filter((r) => typeof r.read_gate === 'boolean');
    return set.length ? el('p', { class: 'secondary', text: 'Set by their profile ([hooks] read_gate): ' +
      set.map((r) => r.name + ' ' + (r.read_gate ? 'on' : 'off')).join(', ') + '.' }) : null;
  }

  async function viewSettings() {
    const mine = current();
    const box = errorBox();
    app.replaceChildren(box);
    await attempt(box, async () => {
      if (readOnly) {
        // repo.unlisted and repo.read_gate also set what they give, so the read-only page reads
        // both from repo.list.
        const list = await api('repo.list');
        if (!mine()) return;
        app.append(panel('Unlisted repos', null, el('div', { class: 'panel-body' },
          el('p', { text: list.unlisted === 'track'
            ? 'Beacon tracks a repo that is not in the list the first time a session in it calls Beacon.'
            : 'Beacon ignores a repo that is not in the list.' }))));
        app.append(panel('Read gate', null, el('div', { class: 'panel-body' },
          el('p', { text: list.read_gate === 'on'
            ? 'The read gate is on: an agent\'s first whole read of a large indexed file, and a repeat read, are held back once.'
            : 'The read gate is off: no read is held back.' }),
          gateOverrides(list.repos))));
        return;
      }
      const [u, g] = await Promise.all([api('repo.unlisted'), api('repo.read_gate')]);
      if (!mine()) return;
      const choice = (value, title, text) => el('div', { class: 'choice' },
        el('input', { type: 'radio', name: 'unlisted', id: 'unlisted-' + value, value: value, checked: u.policy === value,
          onchange: () => attempt(box, async () => { await api('repo.unlisted', { policy: value }); route(); }) }),
        el('label', { for: 'unlisted-' + value, text: title }),
        el('span', { class: 'secondary', text: text }));
      app.append(panel('Unlisted repos', null, el('div', { class: 'panel-body' },
        el('fieldset', {}, el('legend', { class: 'secondary', text: 'What Beacon does with a repo that is not in the list:' }),
          choice('track', 'Track', 'Beacon syncs and answers for any repo a session calls it from, and adds it to the index on first use.'),
          choice('ignore', 'Ignore', 'Beacon answers only for listed repos; sessions elsewhere get no tools and a one-line answer.')),
        el('p', { class: 'secondary' }, 'The list file: ', el('span', { class: 'path', text: u.file })))));
      const gate = (value, title, text) => el('div', { class: 'choice' },
        el('input', { type: 'radio', name: 'read-gate', id: 'read-gate-' + value, value: value, checked: g.read_gate === value,
          onchange: () => attempt(box, async () => { await api('repo.read_gate', { value: value }); route(); }) }),
        el('label', { for: 'read-gate-' + value, text: title }),
        el('span', { class: 'secondary', text: text }));
      app.append(panel('Read gate', null, el('div', { class: 'panel-body' },
        el('fieldset', {}, el('legend', { class: 'secondary', text: 'For every repo whose profile does not set its own:' }),
          gate('on', 'On', 'An agent\'s first whole read of a large indexed file is held back with its outline, and a repeat read of lines it already has; each goes ahead when tried again.'),
          gate('off', 'Off', 'No read is held back; a whole read of a large file gets its outline as a note beside it.')),
        gateOverrides(g.overrides))));
    });
  }

  // ---- statistics: shared pieces ----
  // One colour per tool, the same in every chart and legend; unknown tools are grey.
  const TOOLS = ['locate', 'read', 'pack', 'impact', 'schema', 'note'];
  const PALETTE = ['#5b9cf0', '#2fbe8f', '#f0a93a', '#3f78c4', '#1f9572', '#c2862a'];
  const GREY = '#858e93';
  const toolColor = (t) => (TOOLS.includes(t) ? PALETTE[TOOLS.indexOf(t)] : GREY);
  const byToolOrder = (a, b) => {
    const i = (t) => (TOOLS.includes(t) ? TOOLS.indexOf(t) : TOOLS.length);
    return i(a) - i(b) || (a < b ? -1 : a > b ? 1 : 0);
  };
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
  function bytes(n) {
    if (typeof n !== 'number') return '-';
    if (n >= 1048576) return (n / 1048576).toFixed(1) + ' MB';
    if (n >= 1024) return (n / 1024).toFixed(1) + ' KB';
    return n + ' B';
  }
  const share = (part, whole) => (whole ? (part * 100 / whole).toFixed(1) + '%' : '-');
  const cmd = (text) => el('span', { class: 'end cmd', text: '$ ' + text });
  const sentence = (text) => el('p', { class: 'panel-foot', text: text });
  function tile(label, value, sub) {
    return el('div', { class: 'tile' }, el('span', { class: 'label', text: label }),
      el('span', { class: 'value', text: value }), sub ? el('span', { class: 'sub', text: sub }) : null);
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
          sv('rect', { width: 100, height: 10, fill: '#1f2428' }),
          sv('rect', { width: Math.max(it.value ? 0.5 : 0, it.value * 100 / max), height: 10, fill: it.color || PALETTE[0] }, svTitle(it.label + ': ' + it.text)))),
        el('td', { class: 'num', text: it.text }),
        el('td', { class: 'num', text: share(it.value, total) }))))));
  }

  // ---- overview ----
  const PART_COLORS = ['#5b9cf0', '#2fbe8f', '#8fd4b8', '#f0a93a', '#3f78c4', '#6b747a', '#3a4146'];
  async function viewOverview() {
    const mine = current();
    const box = errorBox();
    app.replaceChildren(box);
    await attempt(box, async () => {
      const o = await api('stats.overview');
      if (!mine()) return;
      const d = o.daemon, t = o.totals, s = t.repos_by_state;
      const parts = o.index.parts;
      const total = parts.reduce((a, p) => a + p.bytes, 0);
      const bar = sv('svg', { class: 'hbar', viewBox: '0 0 1000 18', preserveAspectRatio: 'none', role: 'img',
        'aria-label': 'Index file by part; the table below has the numbers' });
      let x = 0;
      parts.forEach((p, i) => {
        if (!p.bytes) return;
        const w = p.bytes * 1000 / total;
        bar.append(sv('rect', { x: x, width: Math.max(w, 2), height: 18, fill: PART_COLORS[i],
          stroke: '#13171a', 'stroke-width': 1, 'vector-effect': 'non-scaling-stroke' },
        svTitle(p.name + ': ' + num(p.bytes) + ' bytes (' + share(p.bytes, total) + ')')));
        x += w;
      });
      app.append(
        panel('Daemon', cmd('beacon stats overview'), el('p', { class: 'panel-foot mono small',
          text: 'v' + d.version + ' · pid ' + d.pid + ' · up ' + uptime(d.uptime_seconds) + ' · ' + d.home })),
        el('section', { class: 'tiles', 'aria-label': 'Totals' },
          tile('Repos', num(t.repos), num(s.active) + ' active, ' + num(s.paused) + ' paused, ' + num(s.unlisted) + ' unlisted'),
          tile('Worktrees synced', num(t.worktrees)),
          tile('Files in views', num(t.files), 'over all synced worktrees'),
          tile('Distinct contents', num(t.contents), num(t.indexed) + ' indexed, ' + num(t.skipped) + ' skipped, ' + (t.excluded ? num(t.excluded) + ' never indexed by the profile, ' : '') + num(t.pending) + ' to index'),
          tile('Symbols', num(t.symbols), num(t.doc_sections) + ' doc sections'),
          tile('Index size', bytes(o.index.bytes), 'tables, indexes and free pages')),
        panel('Languages', null,
          grid([['Language'], ['Extensions'], ['Beacon reads'], ['Contents', 1]],
            o.languages.map((l) => [l.name, el('span', { class: 'mono', text: l.extensions.join(' ') }), l.reads, num(l.contents)])),
          o.text_only.length ? sentence('Text only (lines found by locate, no symbols): ' +
            o.text_only.map((x) => x.ext + ' ' + num(x.contents)).concat(o.text_only_more ? ['… ' + num(o.text_only_more) + ' more'] : []).join(' · ')) : null),
        panel('Index file', el('span', { class: 'path', text: o.index.file }),
          el('div', { class: 'panel-body' }, total ? bar : el('p', { class: 'secondary', text: 'The index file is empty.' })),
          total ? grid([['Part'], ['Bytes', 1], ['Size', 1], ['Share', 1]],
            parts.map((p, i) => [[swatch(PART_COLORS[i]), p.name], num(p.bytes), bytes(p.bytes), share(p.bytes, total)])) : null),
        panel('Needs attention', null, o.attention.length
          ? el('div', { class: 'panel-body' }, el('ul', { class: 'plain attention' },
            o.attention.map((a) => el('li', {}, el('strong', { text: a.name }), ' ', el('span', { text: a.text })))))
          : sentence('Nothing needs attention.')));
    });
  }

  // ---- activity ----
  const act = { days: 7, repo: '', metric: 'calls' };
  let refocus = null;
  function niceMax(v) {
    const p = Math.pow(10, Math.floor(Math.log10(Math.max(v, 1))));
    for (const m of [1, 2, 2.5, 5, 10]) if (m * p >= v) return m * p;
    return 10 * p;
  }
  function dayChart(perDay, tools, metric) {
    const W = 1000, H = 260, L = 56, R = 8, T = 10, B = 28;
    const value = (d, t) => (d.tools[t] ? d.tools[t][metric] : 0);
    const totals = perDay.map((d) => tools.reduce((a, t) => a + value(d, t), 0));
    const max = niceMax(Math.max(...totals));
    const ph = H - T - B, step = (W - L - R) / perDay.length, bw = Math.max(1, step * 0.7);
    const unit = metric === 'calls' ? 'calls' : 'tokens served';
    const s = sv('svg', { class: 'chart', viewBox: '0 0 ' + W + ' ' + H, role: 'img',
      'aria-label': unit + ' per day by tool; the table below has the numbers' });
    for (const f of [0, 0.5, 1]) {
      const y = T + ph - f * ph;
      s.append(sv('line', { x1: L, x2: W - R, y1: y, y2: y, class: f === 0 ? 'axis' : null }),
        sv('text', { x: L - 6, y: y + 3, 'text-anchor': 'end' }, num(max * f)));
    }
    const every = Math.ceil(perDay.length / 12);
    perDay.forEach((d, i) => {
      const x = L + i * step + (step - bw) / 2;
      let y = T + ph;
      for (const t of tools) {
        const v = value(d, t);
        if (!v) continue;
        const h = v * ph / max;
        y -= h;
        s.append(sv('rect', { x: x, y: y, width: bw, height: Math.max(h, 0.5), fill: toolColor(t), stroke: '#13171a', 'stroke-width': 1 },
          svTitle(d.date + ' · ' + t + ': ' + num(v) + ' ' + unit)));
      }
      if (i % every === 0) s.append(sv('text', { x: x + bw / 2, y: H - 10, 'text-anchor': 'middle' }, d.date.slice(5)));
    });
    return s;
  }
  const legendKey = (color, text) => el('span', {}, swatch(color), el('span', { text: text }));
  function legend(tools) {
    return el('div', { class: 'legend', 'aria-hidden': 'true' }, tools.map((t) => legendKey(toolColor(t), t)));
  }
  async function viewActivity() {
    const mine = current();
    const box = errorBox();
    const periods = [[1, 'Today'], [7, '7 days'], [30, '30 days'], [0, 'All']];
    const rerender = (id) => { refocus = id; route(); };
    const periodSwitch = el('div', { class: 'seg', role: 'group', 'aria-label': 'Period' },
      periods.map(([d, label]) => el('button', { type: 'button', id: 'period-' + d, 'aria-pressed': String(act.days === d), text: label,
        onclick: () => { act.days = d; rerender('period-' + d); } })));
    const repoSelect = el('select', { id: 'activity-repo', 'aria-label': 'Repo' }, el('option', { value: '', text: 'All repos' }));
    repoSelect.addEventListener('change', () => { act.repo = repoSelect.value; rerender('activity-repo'); });
    app.replaceChildren(el('div', { class: 'controls' }, periodSwitch, repoSelect), box);
    await attempt(box, async () => {
      const [list, a] = await Promise.all([api('repo.list'), api('stats.activity', { days: act.days, repo: act.repo || null })]);
      if (!mine()) return;
      for (const r of list.repos) repoSelect.append(el('option', { value: r.repo, text: r.name, selected: r.repo === act.repo }));
      const period = act.days === 0 ? 'all recorded days' : act.days === 1 ? 'today' : 'the last ' + act.days + ' days';
      const zone = 'Days end at midnight ' + (a.zone === 'local' ? 'local time' : 'UTC') + '.';
      const tools = a.tools.map((t) => t.tool).sort(byToolOrder);
      const metricSwitch = el('div', { class: 'end' }, el('div', { class: 'seg', role: 'group', 'aria-label': 'Measure' },
        [['calls', 'Calls'], ['tokens', 'Tokens served']].map(([m, label]) => el('button', { type: 'button', id: 'metric-' + m,
          'aria-pressed': String(act.metric === m), text: label, onclick: () => { act.metric = m; rerender('metric-' + m); } }))));
      const chartPanel = a.totals.calls
        ? panel((act.metric === 'calls' ? 'Calls' : 'Tokens served') + ' per day', metricSwitch,
          el('div', { class: 'panel-body' }, legend(tools), dayChart(a.per_day, tools, act.metric)),
          el('div', { class: 'table-scroll' }, grid([['Date'], ...tools.map((t) => [t, 1]), ['Total', 1]],
            a.per_day.slice().reverse().map((d) => {
              const vals = tools.map((t) => (d.tools[t] ? d.tools[t][act.metric] : 0));
              return [d.date, ...vals.map(num), num(vals.reduce((x, y) => x + y, 0))];
            }))))
        : panel('Calls per day', null, sentence('No Beacon tool was called in ' + period + '.'));
      const toolPanel = panel('Per tool', cmd('beacon stats activity --days ' + act.days),
        a.tools.length ? grid([['Tool'], ['Calls', 1], ['Tokens served', 1], ['Median ms', 1], ['95th pct ms', 1], ['Failed', 1]],
          a.tools.slice().sort((x, y) => byToolOrder(x.tool, y.tool)).map((t) => [[swatch(toolColor(t.tool)), t.tool],
            num(t.calls), num(t.tokens), num(t.median_ms), num(t.p95_ms), num(t.failed)])) : null,
        sentence(num(a.totals.calls) + ' calls and ' + num(a.totals.tokens) + ' tokens served in ' + period + '. ' + zone));
      const w = a.read_whole;
      const readPanel = panel('read against whole files', null, sentence(w
        ? 'read served ' + num(w.tokens) + ' tokens; reading the same files whole would be ' + num(w.whole_tokens) +
          ' tokens (' + w.share + ' of that). This is a comparison, not a measured saving: an agent might not have read the whole files otherwise.'
        : 'No read call in ' + period + ' recorded the size of its files.'));
      const sessionPanel = panel('Sessions', null,
        sentence(num(a.sessions.count) + ' sessions called a Beacon tool in ' + period + ' (command-line calls, session "cli", not counted).'),
        a.sessions.recent.length ? grid([['Session'], ['First call'], ['Last call'], ['Calls', 1], ['Tokens', 1]],
          a.sessions.recent.map((r) => [el('span', { class: 'mono small', text: r.session }), when(r.first), when(r.last), num(r.calls), num(r.tokens)])) : null);
      app.append(chartPanel, toolPanel, readPanel, sessionPanel, hooksPanel(a.hooks, period));
    });
    if (refocus && mine()) {
      const node = document.getElementById(refocus);
      if (node) node.focus();
      refocus = null;
    }
  }
  function hooksPanel(h, period) {
    if (!h.recorded) return panel('What still goes around Beacon', null, sentence(h.reason));
    const o = h.opened;
    const opened = [
      { label: 'Beacon read', value: o.beacon_read, color: PALETTE[1] },
      { label: 'Built-in Read', value: o.built_in_read, color: GREY },
      { label: 'Shell commands (cat, sed, head, ...)', value: o.shell_read, color: '#5c6469' },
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
    return panel('What still goes around Beacon', null,
      sentence('The hooks saw ' + num(seen) + ' sessions in ' + where + (h.scope === 'tracked' && !h.sessions ? ' (none in repos listed and active)' : '') +
        ' in ' + period + '; ' + num(used) + ' (' + share(used, seen) + ') of them called a Beacon tool (a subagent counts with its session).' +
        others.join('') + ' The figures below count the ' + where + '.'),
      el('div', { class: 'panel-body' }, el('h3', { text: 'Bytes of files opened' })),
      barTable([['Through'], [''], ['Bytes', 1], ['Share', 1]], opened, total),
      el('div', { class: 'panel-body' }, el('h3', { text: 'Tool calls the hooks recorded' })),
      grid([['Action'], ['Built-in tools', 1], ['Bytes', 1], ['Through the shell', 1], ['Bytes', 1]],
        h.actions.map((x) => [x.action, num(x.built_in.rows), known(x.built_in.bytes), num(x.shell.rows), known(x.shell.bytes)])),
      el('div', { class: 'panel-body' }, el('h3', { text: 'Files read most often outside Beacon' })),
      h.most_read.length ? grid([['File'], ['Repo'], ['Reads', 1], ['Largest read, bytes', 1]],
        h.most_read.map((m) => [el('span', { class: 'mono small', text: m.path }), m.name, num(m.reads), known(m.largest_bytes)])) : null,
      sentence('Through the built-in Read and shell reads. The hook log does not record whether a read took the whole file, so the size is the largest a read returned.'));
  }

  // ---- token use ----
  const CATEGORY = { Read: 'Reading files', Search: 'Searching', Test: 'Test runs', Mcp: 'MCP tools', Subagent: 'Subagent reports', Other: 'Other commands' };
  async function viewTokens() {
    const mine = current();
    const box = errorBox();
    app.replaceChildren(box);
    await attempt(box, async () => {
      // The misses part never hides the baseline: its failure becomes a sentence in its panel.
      const [b, m] = await Promise.all([api('stats.baseline'),
        api('stats.misses').catch((e) => ({ error: e.message }))]);
      if (!mine()) return;
      if (!b.report) {
        app.append(panel('Token use', cmd('beacon baseline'), sentence(b.markdown
          ? 'The newest baseline, ' + b.markdown.file + ' (' + b.markdown.date + '), has no figures file beside it. Run beacon baseline again to see it here.'
          : 'No baseline yet. Run beacon baseline --logs <Claude Code project folder> to measure where tokens go.')),
        ...missesPanels(m));
        return;
      }
      const r = b.report, t = r.totals;
      const range = r.since.slice(0, 10) + ' to ' + r.now.slice(0, 10);
      const cats = r.categories.slice().sort((x, y) => y.bytes - x.bytes).map((c) => ({
        label: CATEGORY[c.name] || c.name, value: c.bytes, text: num(c.tokens) + ' est. tokens' }));
      app.append(
        panel('Where tool output goes', cmd('beacon baseline'),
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
    const unusable = (why) => [panel(title, cmd('beacon misses'), sentence((m.file ? 'The newest misses report, ' + m.file + ', ' : 'The misses report ') +
      'cannot be read: ' + why + '. Run beacon misses again.'))];
    if (m.error) return unusable(m.error);
    if (!m.report) {
      return [panel(title, cmd('beacon misses'), sentence('No misses report yet. Run beacon misses to count, from the session logs, ' +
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
    const bytesGrid = (key, what) => grid([['Repo'], [what, 1], ['Bytes returned', 1], ['Est. tokens', 1]],
      rows((x) => [num(x[key].count), num(x[key].bytes), num(Math.floor(x[key].bytes / 4))]));
    const calls = (x) => Object.entries(x.beacon_calls).map(([k, v]) => k + ' ' + num(v)).join(', ') || '-';
    const h3 = (text) => el('div', { class: 'panel-body' }, el('h3', { text: text }));
    const top = (text) => el('span', { class: 'muted small', text: text });
    // The rules' numbers come with the report; a report from before they did leaves the phrase out.
    const rule = (v, text) => (typeof v === 'number' ? text(v) : '');
    const large = rule(r.large_read_bytes, (v) => ' over ' + v / 1024 + ' KB');
    return [
      panel(title, cmd('beacon misses'),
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
          rows((x) => [num(x.runs.main), num(x.runs.main_with_beacon), num(x.runs.subagent), num(x.runs.subagent_with_beacon), calls(x)])),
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

  // ---- benchmark ----
  async function viewBenchmark() {
    const mine = current();
    const box = errorBox();
    app.replaceChildren(box);
    await attempt(box, async () => {
      const v = await api('stats.bench');
      if (!mine()) return;
      if (!v.suites.length) {
        app.append(panel('Benchmark', cmd('beacon bench'), sentence('No benchmark results yet.')));
        return;
      }
      for (const s of v.suites) {
        const cost = (c) => (typeof c === 'number' ? '$' + c.toFixed(2) : '-');
        app.append(panel('Suite ' + s.suite, el('span', { class: 'muted small', text: 'results ' + s.results }),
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

  // ---- graph: assets/ui/graph.js, given the helpers it shares ----
  const viewGraph = window.beaconGraph({ app, api, el, sv, svTitle, legendKey, num, errorBox, panel, attempt, sentence, current, PALETTE, GREY });

  // ---- routing ----
  const TABS = ['overview', 'repos', 'graph', 'activity', 'tokens', 'benchmark', 'settings'];
  function route() {
    generation++;
    calls.abort();
    calls = new AbortController();
    let hash = location.hash || '#overview';
    // A repo's address; a malformed one (`#repo/%`) shows the default tab.
    let dir = null;
    if (hash.startsWith('#repo/')) {
      try { dir = decodeURIComponent(hash.slice(6)); } catch (e) { hash = '#overview'; }
    }
    // The graph's address: `#graph?repo=...&level=...&target=...`.
    let graph = null;
    if (hash === '#graph' || hash.startsWith('#graph?')) {
      graph = new URLSearchParams(hash.slice(7));
      hash = '#graph';
    }
    const name = hash.slice(1);
    const tab = dir !== null ? 'repos' : TABS.includes(name) ? name : 'overview';
    for (const a of document.querySelectorAll('.tab')) {
      if (a.dataset.tab === tab) a.setAttribute('aria-current', 'page');
      else a.removeAttribute('aria-current');
    }
    header();
    if (!token) {
      app.replaceChildren(el('p', { class: 'error', text: 'This page needs the address beacon ui prints. Run beacon ui to open it.' }));
      return;
    }
    if (dir !== null) viewRepo(dir);
    else if (tab === 'settings') viewSettings();
    else if (tab === 'repos') viewRepos();
    else if (tab === 'graph') viewGraph(graph);
    else if (tab === 'activity') viewActivity();
    else if (tab === 'tokens') viewTokens();
    else if (tab === 'benchmark') viewBenchmark();
    else viewOverview();
  }
  // The views need to know whether the page is read-only before they draw their controls.
  const ready = token ? api('daemon').then((d) => { readOnly = !!d.read_only; }, () => {}) : Promise.resolve();
  ready.then(() => {
    window.addEventListener('hashchange', route);
    route();
  });
})();
