'use strict';
// The Changed overlay with many changed files: node tests/page/speed/changed.js <beacon> [--home <dir>] [--sw] [repo] [count]
// Touches `count` files of the repo (default: every file under src), turns Changed on at the map
// and times the click handler of each later choice and ] step. Restores the repo with git
// checkout. Prints figures; asserts nothing.
const fs = require('fs');
const path = require('path');
const { execFileSync } = require('child_process');
const L = require('../lib.js');

(async () => {
  const a = L.args(process.argv.slice(2));
  const name = a.rest[0] || 'huge';
  const h = L.prepare(a, [name]);
  const root = h.dir(name);
  const files = execFileSync('git', ['ls-files', 'src'], { cwd: root, maxBuffer: 1 << 26 }).toString().trim().split('\n');
  const N = Math.min(files.length, +(a.rest[1] || files.length));
  const p = await L.launch(a, { width: 1600, height: 1000 });
  try {
    const x = L.helpers(p, h);
    const choose = (m) => p.eval(`(() => { const b = [...document.querySelectorAll('.gside ul.glist button.link')].find((b) => b.textContent === ${JSON.stringify(m)}); const t = performance.now(); b.click(); return +(performance.now() - t).toFixed(1); })()`);
    await x.open('#graph?repo=' + h.repo(name));
    await x.settle(180000);
    const mods = await p.eval(`[...document.querySelectorAll('.gside ul.glist button.link')].slice(0, 5).map((b) => b.textContent)`);
    const before = [];
    for (const m of mods) { before.push(await choose(m)); await L.sleep(300); }
    for (let i = 0; i < N; i++) fs.appendFileSync(path.join(root, files[i]), '\n// touched\n');
    const t0 = Date.now();
    await x.click('.goverlay button', 'Changed');
    await p.waitFor(`[...document.querySelectorAll('.gside h2')].some((h) => /^Changed [(][0-9]/.test(h.textContent))`, 600000);
    const answered = Date.now() - t0;
    await L.sleep(1000);
    const st = await p.eval(`(() => { const sec = [...document.querySelectorAll('.gside h2')].find((h) => h.textContent.startsWith('Changed')).closest('section'); return { title: sec.querySelector('h2').textContent, rows: sec.querySelectorAll('li').length, elements: document.querySelectorAll('#app *').length, ring: beaconGraph3d.inspect().ring }; })()`);
    console.log(N + ' files changed: panel after ' + answered + ' ms', JSON.stringify(st));
    const after = [];
    for (const m of mods) { after.push(await choose(m)); await L.sleep(300); }
    console.log('choice handler ms before Changed: ' + before.join(', ') + '; with Changed on: ' + after.join(', '));
    await x.focusCanvas();
    const k0 = Date.now();
    for (let i = 0; i < 5; i++) await p.key(']');
    console.log('each ] step, wall ms: ' + ((Date.now() - k0) / 5).toFixed(0));
  } finally {
    execFileSync('git', ['checkout', '--', '.'], { cwd: root });
    await p.close();
    h.stop();
  }
})();
