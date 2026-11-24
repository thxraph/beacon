'use strict';
// The page checks: node tests/page/run.js <path to the beacon binary> [--assets assets/ui] [--sw] [names...]
// Builds nothing. Makes a scratch Beacon home and synthetic repos under the system temp folder,
// runs each check in a fresh headless Edge, removes both, and exits non-zero when any assertion
// failed. Names given run only the checks whose name starts with one of them. See docs/development.md.
const L = require('./lib.js');
const CHECKS = require('./checks.js');

// Until the summary is printed the run counts as failed: a run that ends any other way (Node
// with nothing left to wait for, say) exits 1 and says so.
let finished = false;
process.exitCode = 1;
process.on('exit', () => { if (!finished) console.error('stopped before the summary'); });

(async () => {
  const a = L.args(process.argv.slice(2));
  const chosen = CHECKS.filter((c) => !a.rest.length || a.rest.some((n) => c.name.startsWith(n)));
  const t0 = Date.now();
  const h = L.prepare(a, [...new Set(chosen.flatMap((c) => c.repos || ['big']))]);
  try {
    for (const c of chosen) {
      console.log('## ' + c.name);
      let p = null;
      try {
        p = await L.launch(a, c.opts);
        await c.run(p, L.helpers(p, h), h);
        const errors = p.logs.filter((l) => !l.includes('status of 404'));
        L.ok(!errors.length, c.name + ': no exception or console error' + (errors.length ? ': ' + errors.join(' | ') : ''));
      } catch (e) {
        L.ok(false, c.name + ': ' + e.message);
      } finally {
        if (p) await p.close();
      }
    }
  } finally {
    h.stop();
  }
  const t = L.tally();
  console.log(t.passed + ' passed, ' + t.failed + ' failed, ' + Math.round((Date.now() - t0) / 1000) + ' s');
  finished = true;
  process.exit(t.failed ? 1 : 0);
})();
