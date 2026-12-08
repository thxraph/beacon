'use strict';
// Speed of the board (decision 0080): node tests/page/speed/board.js <beacon> [--home <dir>] [--sw] [repo]
// The daemon is started afresh; then, timed from the page as the browser sees them: the repo's
// board first (the daemon's first refresh and the import and symbol graphs built in that call);
// on a daemon started afresh again, `graph.modules` (the graphs built), the repo's board and a
// module's (the graphs kept, the level not), the repo's board ten more times (kept), and from the
// answer to the board drawn. Prints figures; asserts nothing. The repo defaults to `big` (3,000
// files); `huge` is the 20,000-file one.
const L = require('../lib.js');

(async () => {
  const a = L.args(process.argv.slice(2));
  const name = a.rest[0] || 'big';
  const h = L.prepare(a, [name]);
  // A daemon with nothing kept: stopped, then started again by `beacon ui`, same address.
  h.beacon('daemon', '--stop');
  h.beacon('ui', '--no-open');
  const p = await L.launch(a, { width: 1600, height: 1000 });
  try {
    const R = h.repo(name);
    await p.go(h.url + '#settings');
    await L.sleep(800);
    const call = (params) => p.eval(`(async () => { const t = performance.now();
      const r = await fetch('/api/graph.board', { method: 'POST', headers: { 'Content-Type': 'application/json', 'X-Beacon-Token': sessionStorage.getItem('beacon-token') },
        body: JSON.stringify(Object.assign({ repo: decodeURIComponent(${JSON.stringify(R)}) }, ${JSON.stringify(params)})) });
      const b = await r.json(); if (!b.ok) throw new Error(b.error); return { ms: Math.round(performance.now() - t), cards: b.result.inside.length }; })()`);
    const first = await call({});
    console.log('repo board, first call of a fresh daemon (its refresh and both graphs built in it):', JSON.stringify(first));
    // Again on a fresh daemon, the graphs built first by graph.modules: the board's own work.
    h.beacon('daemon', '--stop');
    h.beacon('ui', '--no-open');
    const modules = await p.eval(`(async () => { const t = performance.now(); const r = await fetch('/api/graph.modules', { method: 'POST', headers: { 'Content-Type': 'application/json', 'X-Beacon-Token': sessionStorage.getItem('beacon-token') },
      body: JSON.stringify({ repo: decodeURIComponent(${JSON.stringify(R)}) }) }); const b = await r.json(); return { ms: Math.round(performance.now() - t), first: b.result.modules.length ? b.result.modules[0].name : null }; })()`);
    console.log('graph.modules, first call of a fresh daemon (graphs built):', modules.ms, 'ms');
    console.log('repo board, first call, graphs kept (the level worked out):', JSON.stringify(await call({})));
    if (modules.first) console.log('module ' + modules.first + ' board, first call, graphs kept:', JSON.stringify(await call({ module: modules.first })));
    const warm = [];
    for (let i = 0; i < 10; i++) warm.push((await call({})).ms);
    warm.sort((x, y) => x - y);
    console.log('repo board, kept, 10 calls: median', warm[5], 'ms, max', warm[9], 'ms:', warm.join(', '));
    // From the answer to the drawn board.
    await p.eval(`window.__t = {}; (() => { const rf = window.fetch; window.fetch = async (u, o) => { const r = await rf(u, o);
      if (String(u).endsWith('graph.board')) { const j = r.json.bind(r); r.json = async () => { const b = await j(); __t.parsed = performance.now(); return b; }; } return r; }; })()`);
    for (let i = 0; i < 3; i++) {
      await p.eval(`__t.parsed = 0; location.hash = '#graph?repo=${R}&level=board&i=${i}'`);
      await p.waitFor(`!!__t.parsed && !!document.querySelector('.gsvg.board .bhead')`, 120000);
      console.log('answer to drawn board, ms:', await p.eval(`(() => new Promise((r) => requestAnimationFrame(() => r(Math.round(performance.now() - __t.parsed)))))()`));
      await p.eval(`location.hash = '#settings'`);
      await L.sleep(300);
    }
  } finally {
    await p.close();
    h.stop();
  }
})();
