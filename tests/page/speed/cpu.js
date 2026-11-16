'use strict';
// CPU used by the browser while the 3D view is left alone (Windows): node tests/page/speed/cpu.js <beacon> [--home <dir>] [--sw] [repo] [address rest]
// Ten seconds each: untouched, with Pause pressed, and with the Graph tab left. CPU is the sum
// over this run's Edge processes (matched by their profile folder). Prints figures.
const { execFileSync } = require('child_process');
const L = require('../lib.js');

(async () => {
  const a = L.args(process.argv.slice(2));
  const name = a.rest[0] || 'huge', rest = a.rest[1] || '';
  const h = L.prepare(a, [name]);
  const p = await L.launch(a, { width: 1600, height: 1000 });
  const cpu = () => +execFileSync('powershell', ['-NoProfile', '-Command',
    `$s = 0; Get-CimInstance Win32_Process -Filter "Name='msedge.exe'" | Where-Object { $_.CommandLine -like '*${p.dir}*' } | ForEach-Object { $s += ($_.KernelModeTime + $_.UserModeTime) / 1e7 }; [string]::Format([System.Globalization.CultureInfo]::InvariantCulture, '{0:F2}', $s)`]).toString().trim();
  try {
    const x = L.helpers(p, h);
    await x.open('#graph?repo=' + h.repo(name) + rest);
    await x.settle(300000);
    await L.sleep(2000);
    const measure = async (label) => {
      const c0 = cpu(), f0 = await p.eval('__count.frames'), t0 = Date.now();
      await L.sleep(10000);
      const dt = (Date.now() - t0) / 1000, c1 = cpu(), f1 = await p.eval('__count.frames');
      console.log(label + ': ' + ((c1 - c0) / dt * 100).toFixed(0) + '% of one core, ' + ((f1 - f0) / dt).toFixed(1) + ' frames a second' +
        ' | note: ' + JSON.stringify(await p.eval(`(document.querySelector('.g3d-note') || {}).textContent || ''`)));
    };
    await measure((a.sw ? 'software GL' : 'GPU') + ', ' + name + ' ' + (rest || 'map') + ', untouched');
    if (await x.pressed('.gbar button', 'Pause') === 'false') {
      await x.click('.gbar button', 'Pause');
      await L.sleep(500);
      await measure('  Pause pressed');
    } else console.log('  (already paused: the view went still by itself)');
    await p.eval(`location.hash = '#repos'`);
    await L.sleep(1500);
    await measure('  Graph tab left');
  } finally {
    await p.close();
    h.stop();
  }
})();
