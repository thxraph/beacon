'use strict';
// The module layout with many modules: node tests/page/speed/layout.js <beacon> [--home <dir>] [--sw]
// Stubbed graph.map and graph.modules answers of 100 to 1,000 modules (five edges each, ten
// files each): the map's layout time and the modules level's time from the address to the scene,
// and where the first modules are on the screen (reduced motion, so the camera is still), to
// compare pictures. Prints figures; asserts nothing.
const L = require('../lib.js');

(async () => {
  const a = L.args(process.argv.slice(2));
  const h = L.prepare(a, ['small']);
  const p = await L.launch(a, { width: 1600, height: 1000, reduced: true });
  try {
    const x = L.helpers(p, h), R = h.repo('small');
    await x.open('#overview');
    await L.sleep(600);
    for (const M of [100, 300, 600, 1000]) {
      await p.eval(`window.__stub['graph.map'] = () => { const e = []; for (let i = 0; i < ${M}; i++) for (let j = 1; j <= 5; j++) { const t = (i * 7 + j * 31) % ${M}; if (t !== i) e.push({ from: 'mod' + i, to: 'mod' + t, imports: j, uses: j, declared: false }); }
        return { worktree: 'w', modules: Array.from({ length: ${M} }, (_, i) => ({ name: 'mod' + i, kind: null, files: 10, symbols: 3 })), edges: e, unassigned: 0,
          files: Array.from({ length: ${M} * 10 }, (_, i) => ({ path: 'mod' + (i % ${M}) + '/f' + i + '.ts', module: i % ${M}, kind: 'code', symbols: 2, in: 1, out: 1 })), links: [], more: 0 }; };
        window.__stub['graph.modules'] = () => { const m = window.__stub['graph.map'](); return { worktree: 'w', adapter: 'manifest', modules: m.modules, edges: m.edges, unassigned: 0 }; };`);
      await x.to('#graph?repo=' + R + '&m=' + M);
      const map = await x.inspect('s.stats.layout_ms');
      await L.sleep(500);
      const onMap = await p.eval(`JSON.stringify(beaconGraph3d.inspect().groups.slice(0, 3).map((n) => [Math.round(n.x), Math.round(n.y)]))`);
      const t = await p.eval(`(async () => { const before = beaconGraph3d.inspect().scene; const t0 = performance.now(); location.hash = '#graph?repo=${R}&level=modules&m=${M}'; while (!(beaconGraph3d.inspect() && beaconGraph3d.inspect().scene > before)) await new Promise((r) => setTimeout(r, 5)); return Math.round(performance.now() - t0); })()`);
      await L.sleep(500);
      const pos = await p.eval(`JSON.stringify(beaconGraph3d.inspect().nodes.slice(0, 3).map((n) => [Math.round(n.x), Math.round(n.y)]))`);
      console.log(M + ' modules: map layout ' + map + ' ms; modules level, address to scene ' + t + ' ms; first modules on screen: map ' + onMap + ', modules level ' + pos);
    }
  } finally {
    await p.close();
    h.stop();
  }
})();
