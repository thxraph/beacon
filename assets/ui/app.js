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
    if (saved) location.replace('/?t=' + encodeURIComponent(saved));
    return;
  }

  let token = new URLSearchParams(location.search).get('t');
  try {
    if (token) sessionStorage.setItem(KEY, token);
    else token = sessionStorage.getItem(KEY);
  } catch (e) { /* the token then lives only in this variable */ }
  history.replaceState(null, '', '/' + location.hash);

  const dialog = document.getElementById('dialog');

  async function api(method, params) {
    let res;
    try {
      res = await fetch('/api/' + method, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json', 'X-Beacon-Token': token || '' },
        body: JSON.stringify(params || {}),
      });
    } catch (e) {
      throw new Error('the daemon does not answer; run beacon ui again');
    }
    let body = null;
    try { body = await res.json(); } catch (e) { /* not JSON */ }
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

  const num = (n) => (typeof n === 'number' ? n.toLocaleString('en-US') : '-');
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
  // Runs an action, showing its error in `box` and leaving the page usable.
  async function attempt(box, action) {
    box.textContent = '';
    try { await action(); } catch (e) { box.textContent = e.message; }
  }

  // ---- header ----
  let daemon = null;
  async function header() {
    try {
      daemon = await api('daemon');
      document.getElementById('version').textContent = 'v' + daemon.version;
      document.getElementById('daemon-dot').className = 'dot up';
      document.getElementById('daemon-state').textContent = 'Daemon running';
      document.getElementById('daemon-info').textContent =
        'pid ' + daemon.pid + ' · up ' + uptime(daemon.uptime_seconds) + ' · ' + daemon.home;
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
        el('span', { class: 'path', text: r.profile }), ' (only a profile in the Beacon home is deleted)'))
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
    const box = errorBox();
    const body = el('div', { class: 'scroll' });
    const add = el('button', { type: 'button', class: 'primary', text: 'Add folder', onclick: addFolder });
    app.replaceChildren(panel('Repos', el('div', { class: 'end' }, add), box, body));
    await attempt(box, async () => {
      const list = await api('repo.list');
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
            el('td', {}, el('div', { class: 'actions' }, pause,
              el('button', { type: 'button', text: 'Remove', onclick: () => removeRepo(r) }))));
        }))));
      body.append(el('p', { class: 'panel-foot', text: 'Unlisted repos are ' +
        (list.unlisted === 'track' ? 'tracked the first time a session in them calls Beacon.' : 'ignored.') }));
    });
  }

  async function viewRepo(dir) {
    const box = errorBox();
    app.replaceChildren(el('p', {}, el('a', { href: '#repos', text: 'Repos' })), box);
    await attempt(box, async () => {
      const [list, ex] = await Promise.all([api('repo.list'), api('repo.exclude', { repo: dir })]);
      const r = list.repos.find((x) => x.repo === dir);
      if (!r) throw new Error('Beacon does not know ' + dir + ' any more.');
      app.append(
        panel(r.name, el('span', { class: 'path', text: r.repo }),
          el('div', { class: 'panel-body' },
            el('dl', { class: 'facts' },
              el('div', {}, el('dt', { class: 'label', text: 'State' }), el('dd', {}, badge(r.state))),
              el('div', {}, el('dt', { class: 'label', text: 'Worktrees' }), el('dd', { text: num(r.worktrees) })),
              el('div', {}, el('dt', { class: 'label', text: 'Files' }), el('dd', { text: num(r.files) })),
              el('div', {}, el('dt', { class: 'label', text: 'Symbols' }), el('dd', { text: num(r.symbols) })),
              el('div', {}, el('dt', { class: 'label', text: 'Last call' }), el('dd', { class: 'small', text: when(r.last_call) }))),
            el('p', { class: 'secondary' }, 'Profile: ', el('span', { class: 'path', text: ex.profile || 'none' })),
            ex.text ? el('pre', { class: 'text', text: ex.text }) : null)),
        await worktreesPanel(r), await foldersPanel(r, ex), patternsPanel(r, ex));
    });
  }

  async function worktreesPanel(r) {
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
          t.left_out.map((f) => el('div', { class: 'small secondary', text: 'left out ' + f + '/: more than 500 untracked files' }))),
        el('td', { class: 'num', text: num(t.tracked) }),
        el('td', { class: 'num', text: num(t.uncommitted) }),
        el('td', { class: 'secondary', text: when(t.last_call) }),
        el('td', {}, el('div', { class: 'actions' }, t.exists ? sync : null, forget)));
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
        const edit = (params) => attempt(box, async () => { await api('repo.exclude', Object.assign({ repo: r.repo }, params)); route(); });
        const rows = f.folders.map((d) => {
          const pattern = d.path + '/**';
          const listed = ex.search.includes(pattern) || ex.never_index.includes(pattern);
          const buttons = d.state === 'left-out' ? [] : [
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
            !listed && (d.state === 'search-excluded' || d.state === 'never-indexed')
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
    const edit = (params) => attempt(box, async () => { await api('repo.exclude', Object.assign({ repo: r.repo }, params)); route(); });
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

  async function viewSettings() {
    const box = errorBox();
    app.replaceChildren(box);
    await attempt(box, async () => {
      const u = await api('repo.unlisted');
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
    });
  }

  // ---- routing ----
  function route() {
    const hash = location.hash || '#repos';
    const tab = hash.startsWith('#settings') ? 'settings' : 'repos';
    for (const a of document.querySelectorAll('.tab')) {
      if (a.dataset.tab === tab) a.setAttribute('aria-current', 'page');
      else a.removeAttribute('aria-current');
    }
    header();
    if (!token) {
      app.replaceChildren(el('p', { class: 'error', text: 'This page needs the address beacon ui prints. Run beacon ui to open it.' }));
      return;
    }
    if (hash.startsWith('#repo/')) viewRepo(decodeURIComponent(hash.slice(6)));
    else if (tab === 'settings') viewSettings();
    else viewRepos();
  }
  window.addEventListener('hashchange', route);
  route();
})();
