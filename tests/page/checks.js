'use strict';
// The checks the runner runs, in order. Each: {name, repos, opts (for launch), run(p, x, h)},
// `p` the page, `x` its helpers, `h` the prepared home. Every assertion is an `ok` that can fail.
const fs = require('fs');
const path = require('path');
const { ok, sleep } = require('./lib.js');

// The nodes with a label that have a finite place on the canvas, and the camera distance.
const placed = `(() => { const s = beaconGraph3d.inspect(), lab = s.nodes.filter((n) => n.label);
  return { placed: lab.filter((n) => n.x !== null && isFinite(n.x) && isFinite(n.y)).length, of: lab.length, d: s.distance }; })()`;
const allPlaced = (s) => s.of > 0 && s.placed === s.of && Number.isFinite(s.d);
const EOL = String.fromCharCode(10);

module.exports = [
  {
    // W1: with reduced motion, choosing a node keeps the camera's distance and the scene drawn.
    name: 'reduced-motion choice',
    opts: { reduced: true },
    async run(p, x, h) {
      await x.open('#graph?repo=' + h.repo('big') + '&level=modules');
      await p.waitFor('!!(window.beaconGraph3d && beaconGraph3d.inspect())');
      await sleep(1500);
      ok(allPlaced(await p.eval(placed)), 'modules level opens with every module placed');
      await p.eval(`document.querySelector('.gside ul.glist button.link').click()`);
      await sleep(400);
      let s = await p.eval(placed);
      ok(allPlaced(s), 'a module chosen in the list: ' + s.placed + ' of ' + s.of + ' placed, distance ' + s.d);
      await x.focusCanvas();
      await p.key(']');
      await sleep(400);
      s = await p.eval(placed);
      ok(allPlaced(s), '] on the modules level: ' + s.placed + ' of ' + s.of + ' placed, distance ' + s.d);
      await x.to('#graph?repo=' + h.repo('big'));
      await sleep(800);
      // On the map a choice flies close, so some nodes are behind the camera: the distance must stay.
      const d0 = (await p.eval(placed)).d;
      await x.focusCanvas();
      await p.key(']');
      await sleep(400);
      s = await p.eval(placed);
      ok(s.placed > 0 && s.d === d0, '] on the map keeps the distance: ' + d0 + ' -> ' + s.d + ', ' + s.placed + ' placed');
      await x.click('.gside button.link', 'core');
      await sleep(400);
      s = await p.eval(placed);
      ok(s.placed > 0 && Number.isFinite(s.d), 'a module chosen in the map list: distance ' + s.d + ', ' + s.placed + ' placed');
    },
  },
  {
    // W2: leaving a level frees it: no document listener of a left view is kept.
    name: 'leaks',
    async run(p, x, h) {
      const R = h.repo('big'), file = '&level=file&target=' + encodeURIComponent('src/modules/core/index.ts');
      const heap = async () => { await p.send('HeapProfiler.collectGarbage'); await sleep(200); await p.send('HeapProfiler.collectGarbage'); return (await p.send('Runtime.getHeapUsage')).usedSize / 1e6; };
      await x.open('#graph?repo=' + R + file);
      await x.settle();
      const l0 = await p.eval(`__listeners('visibilitychange')`);
      let h1 = 0;
      for (let i = 1; i <= 8; i++) {
        await x.to('#graph?repo=' + R + '&v=' + i);
        await x.to('#graph?repo=' + R + '&level=module&target=core&v=' + i);
        await x.to('#graph?repo=' + R + file + '&v=' + i);
        if (i === 2) h1 = await heap();
      }
      const l1 = await p.eval(`__listeners('visibilitychange')`), h2 = await heap();
      ok(l1 === l0, 'visibilitychange listeners after 8 visits of the map and a module level: ' + l0 + ' -> ' + l1);
      ok(h2 - h1 < 6, 'heap from visit 2 to visit 8: ' + h1.toFixed(1) + ' -> ' + h2.toFixed(1) + ' MB');
    },
  },
  {
    // W3: a graph.changed answer that arrives after the view was left changes nothing.
    name: 'late changed answer',
    async run(p, x, h) {
      const R = h.repo('big');
      await x.open('#graph?repo=' + R);
      await x.settle();
      await p.eval(`window.__hold['graph.changed'] = []`);
      await x.click('.goverlay button', 'Changed');
      await sleep(200);
      await p.eval(`location.hash = '#repos'`);
      await sleep(800);
      let before = await x.hash();
      await p.eval(`__release('graph.changed')`);
      await sleep(800);
      let after = await x.hash();
      ok(before === after, 'to Repos: the address stays ' + before + (before === after ? '' : ', not ' + after));
      await x.to('#graph?repo=' + R);
      await x.settle();
      await p.eval(`window.__hold['graph.changed'] = []`);
      await x.click('.goverlay button', 'Changed');
      await sleep(200);
      await x.to('#graph?repo=' + R + '&level=file&target=' + encodeURIComponent('src/modules/core/index.ts'));
      await x.settle();
      before = await x.hash();
      await p.eval(`__release('graph.changed')`);
      await sleep(800);
      after = await x.hash();
      ok(before === after, 'to a file level: the address stays …' + before.slice(-50) + (before === after ? '' : ', not …' + after.slice(-50)));
    },
  },
  {
    // W4: the module level opens with its lines, and an overlay update keeps the Lines choice.
    name: 'module lines',
    async run(p, x, h) {
      const R = h.repo('big');
      await x.open('#graph?repo=' + R + '&level=modules');
      await x.settle();
      ok(await x.pressed('.gbar button', 'Lines') === 'true', 'modules level: Lines pressed');
      await x.to('#graph?repo=' + R + '&level=module&target=core');
      await x.settle();
      ok(await x.pressed('.gbar button', 'Lines') === 'true', 'module level on opening: Lines pressed');
      ok(await x.inspect('s.edgesShown') > 0, 'module level on opening: lines drawn (' + await x.inspect('s.edgesShown') + ')');
      await x.focusCanvas();
      await p.key(']');
      await sleep(500);
      ok(await x.pressed('.gbar button', 'Lines') === 'true', 'after ] (an overlay update): Lines still pressed');
      await x.click('.gbar button', 'Lines');
      await p.key(']');
      await sleep(500);
      ok(await x.pressed('.gbar button', 'Lines') === 'false', 'Lines turned off stays off after ]');
      await x.click('.gbar button', 'Lines');
      await x.to('#graph?repo=' + R);
      await x.settle();
      await x.click('.gbar button', 'Lines');
      await x.click('.gside button.link', 'core');
      await sleep(300);
      ok(await x.pressed('.gbar button', 'Lines') === 'true', 'map: Lines pressed stays pressed after a choice');
    },
  },
  {
    // W5: the overlays come back after a 2D/3D switch on the module level, and the impact's start
    // file is in the address.
    name: 'module overlays after a switch',
    async run(p, x, h) {
      const R = h.repo('big');
      const f = path.join(h.dir('big'), 'src/modules/core/hooks/hooks1.ts'), orig = fs.readFileSync(f);
      fs.appendFileSync(f, '\nexport const touched = 1;\n');
      try {
        await x.open('#graph?repo=' + R + '&level=module&target=core&changed=1');
        await p.waitFor(`[...document.querySelectorAll('.gside h2')].some((h) => /^Changed \\(\\d+\\)/.test(h.textContent))`);
        await x.settle();
        const r1 = await x.inspect('s.ring');
        await x.click('.gbar button', '2D');
        await sleep(300);
        await x.click('.gbar button', '3D');
        await x.settle();
        const r2 = await x.inspect('s.ring');
        ok(r1 > 0 && r1 === r2, 'Changed: rings before and after 2D then 3D: ' + r1 + ', ' + r2);
      } finally { fs.writeFileSync(f, orig); }
      await x.to('#graph?repo=' + R + '&level=module&target=core');
      await x.settle();
      await x.focusCanvas();
      await p.key(']');
      await sleep(400);
      await x.click('.goverlay button', 'Impact');
      await sleep(300);
      const lit1 = await x.inspect('s.lit'), chosen1 = await x.inspect('s.chosen');
      await x.click('.gbar button', '2D');
      await sleep(300);
      await x.click('.gbar button', '3D');
      await x.settle();
      const lit2 = await x.inspect('s.lit'), chosen2 = await x.inspect('s.chosen');
      ok(lit1 > 0 && lit1 === lit2 && chosen1 === chosen2, 'Impact from a picked file after 2D then 3D: lit ' + lit1 + ' -> ' + lit2 + ', chosen ' + chosen1 + ' -> ' + chosen2);
      const hash = await x.hash();
      ok(/[?&]impact=users/.test(hash) && /[?&]file=/.test(hash), 'the address holds the impact and its start file: …' + hash.slice(-80));
      // The address alone gives the same view.
      const panel = () => p.eval(`(() => { const h = [...document.querySelectorAll('.gside h2')].find((x) => x.textContent.startsWith('Impact')); return h ? h.textContent + ': ' + h.closest('section').querySelector('.panel-body p').textContent : 'no Impact panel'; })()`);
      const before = await panel();
      await p.eval('location.reload()');
      await sleep(500);
      await x.settle();
      const after = await panel();
      ok(before === after && /hooks1/.test(after) && (await x.inspect('s.lit')) === lit1, 'reloaded: ' + after.slice(0, 90) + ', lit ' + await x.inspect('s.lit'));
    },
  },
  {
    // The calls of a route that was left are aborted: fast switches leave nothing queued.
    name: 'route switches',
    async run(p, x, h) {
      const R = h.repo('big');
      await x.open('#graph?repo=' + R);
      await x.settle();
      await p.eval(`(async () => { for (let i = 0; i < 40; i++) { location.hash = '#repos'; await new Promise((r) => setTimeout(r, 10)); location.hash = '#graph?repo=${R}&i=' + i; await new Promise((r) => setTimeout(r, 10)); } location.hash = '#repos'; })()`);
      await sleep(300);
      const left = await p.eval(`__inflight['graph.map'] || 0`);
      ok(left === 0, 'graph.map calls still in flight 300 ms after 40 switches ending on Repos: ' + left);
      const t = Date.now();
      await x.to('#graph?repo=' + R + '&again=1');
      ok(Date.now() - t < 8000, 'the map shows ' + (Date.now() - t) + ' ms after going back');
    },
  },
  {
    // W7: the change lists are cut at 200, and a choice does not rebuild the Changed panel.
    name: 'changed panel',
    async run(p, x, h) {
      const R = h.repo('big'), root = h.dir('big');
      const files = require('child_process').execFileSync('git', ['ls-files', 'src/modules'], { cwd: root }).toString().trim().split(EOL).slice(0, 250);
      try {
        for (const f of files) fs.appendFileSync(path.join(root, f), EOL + '// touched' + EOL);
        await x.open('#graph?repo=' + R);
        await x.settle();
        await x.click('.goverlay button', 'Changed');
        await p.waitFor(`[...document.querySelectorAll('.gside h2')].some((h) => /^Changed [(][0-9]/.test(h.textContent))`);
        const st = await p.eval(`(() => { const h = [...document.querySelectorAll('.gside h2')].find((x) => x.textContent.startsWith('Changed')), sec = h.closest('section'); window.__changedHead = h;
          return { rows: sec.querySelector('h3.gsub + ul').children.length, more: [...sec.querySelectorAll('p')].map((q) => q.textContent).find((t) => /more files not listed/.test(t)) || '' }; })()`);
        ok(st.rows === 200 && /^50 more files not listed [(]the page lists the first 200[)][.]$/.test(st.more), 'modified (250): ' + st.rows + ' rows, "' + st.more + '"');
        await x.click('.gside ul.glist button.link', 'auth');
        await sleep(300);
        ok(await p.eval('__changedHead.isConnected'), 'a choice keeps the Changed panel as it was');
        await x.click('.gside ul.glist button.link', 'core');
        await x.click('.goverlay button', 'Impact');
        await sleep(300);
        const more = await p.eval(`(() => { const sec = [...document.querySelectorAll('.gside h2')].find((x) => x.textContent.startsWith('Impact')).closest('section'); return [...sec.querySelectorAll('p')].map((q) => q.textContent).find((t) => /not listed/.test(t)) || ''; })()`);
        ok(/the page lists the first 200/.test(more), 'the cut of the impact list names the page: "' + more + '"');
      } finally {
        require('child_process').execFileSync('git', ['checkout', '--', '.'], { cwd: root });
      }
    },
  },
  {
    // W8: Pause stops the pulses as well as the turn, so the loop sleeps; frames that keep coming
    // slowly make the scene still and say so.
    name: 'still',
    async run(p, x, h) {
      const fps = () => p.eval(`(async () => { const f0 = __count.frames; await new Promise((r) => setTimeout(r, 1500)); return Math.round((__count.frames - f0) / 1.5); })()`);
      await x.open('#graph?repo=' + h.repo('big') + '&level=modules');
      await x.settle();
      ok(await fps() > 10, 'modules level with lines: the pulses run');
      await x.click('.gbar button', 'Pause');
      await sleep(300);
      const f = await fps();
      ok(f === 0, 'Pause pressed: ' + f + ' frames a second');
      await x.click('.gbar button', 'Turn');
    },
  },
  {
    name: 'still when slow',
    // Every frame comes 150 ms after it was asked for, as on a software renderer.
    opts: { init: `(() => { const raf = window.requestAnimationFrame.bind(window); window.requestAnimationFrame = (f) => raf((t0) => setTimeout(() => raf(f), 150)); })();` },
    async run(p, x, h) {
      await x.open('#graph?repo=' + h.repo('big') + '&level=modules');
      await p.waitFor(`((document.querySelector('.g3d-note') || {}).textContent || '').includes('2D')`, 15000);
      ok(true, 'the note says so: ' + await p.eval(`document.querySelector('.g3d-note').textContent`));
      ok(await x.pressed('.gbar button', 'Turn') === 'true', 'the turn is stopped');
      await sleep(500);
      const f0 = await p.eval('__count.frames');
      await sleep(1500);
      ok(await p.eval('__count.frames') === f0, 'no frame while nothing changes');
      await x.click('.gbar button', 'Turn');
      ok(await p.eval(`document.querySelector('.g3d-note').textContent`) === '', 'Turn starts it again and clears the note');
    },
  },
{
    // W11: behind the 3D view the 2D drawing is not built; it is drawn when first shown.
    name: 'lazy 2D',
    async run(p, x, h) {
      const R = h.repo('big');
      for (const rest of ['&level=module&target=core', '&level=file&target=' + encodeURIComponent('src/modules/core/model/model21.ts'), '&level=symbol&target=core_model21']) {
        await x.open('#graph?repo=' + R + rest);
        await x.settle();
        const hidden = await p.eval(`document.querySelectorAll('.gsvg .node').length`);
        await x.click('.gbar button', '2D');
        await p.waitFor(`document.querySelectorAll('.gsvg .node').length > 0`, 5000).catch(() => {});
        const shown = await p.eval(`document.querySelectorAll('.gsvg .node').length`);
        ok(hidden === 0 && shown > 0, rest.split('&')[1] + ': drawn 2D nodes behind 3D ' + hidden + ', after 2D ' + shown);
        await x.click('.gbar button', '3D');
      }
    },
  },
{
    // W12: after a context loss the tab follows the context, whenever the level's answer comes.
    name: 'context loss',
    async run(p, x, h) {
      const R = h.repo('big');
      const st = () => p.eval(`(() => { const b3 = [...document.querySelectorAll('.gbar button')].find((b) => b.textContent === '3D'), s = beaconGraph3d.inspect();
        return { is3d: !!document.querySelector('.gdraw.is3d'), b3: b3 ? !b3.disabled : null, map: !!(s && s.stats), crumbs: document.querySelector('.gcrumbs').textContent }; })()`);
      const lose = () => p.eval(`(window.ext = window.ext || document.querySelector('canvas.g3d').getContext('webgl2').getExtension('WEBGL_lose_context'), ext.loseContext())`);
      await x.open('#graph?repo=' + R + '&level=modules');
      await x.settle();
      await lose();
      await sleep(100);
      await p.eval(`location.hash = '#graph?repo=${R}&level=module&target=auth'`);
      await sleep(1200);
      const lost = await st();
      await p.eval('ext.restoreContext()');
      await sleep(1500);
      const back = await st();
      ok(!lost.is3d && back.is3d && back.b3, 'a level drawn while the context was lost comes back in 3D when it is restored: ' + JSON.stringify(lost) + ' -> ' + JSON.stringify(back));
      await x.to('#graph?repo=' + R);
      await x.settle();
      await p.eval(`window.__hold['graph.modules'] = []`);
      await lose();
      await sleep(2600);
      await p.eval('ext.restoreContext()');
      await sleep(300);
      await p.eval(`__release('graph.modules')`);
      await sleep(2500);
      const s = await st();
      ok(s.is3d && s.map && s.crumbs === 'map', 'the map lost for 2.6 s and restored before its stand-in answer: ' + JSON.stringify(s));
    },
  },
{
    // W13: a file found on the map with ArrowDown and Enter keeps the focus in the search box.
    // W14: Escape clears the choice for good: a 2D/3D switch does not bring it back.
    // W15: on the map drawn in 2D a choice keeps the map's address, so 3D returns to the map.
    name: 'focus and choices',
    async run(p, x, h) {
      const R = h.repo('big');
      await x.open('#graph?repo=' + R);
      await x.settle();
      await p.eval(`(() => { const i = document.getElementById('graph-find'); i.focus(); i.value = 'src/modules/auth/'; i.dispatchEvent(new Event('input')); })()`);
      await p.waitFor(`!document.getElementById('graph-results').hidden && !document.getElementById('graph-results').classList.contains('stale') && document.querySelectorAll('#graph-results button').length > 0`);
      await p.key('ArrowDown');
      await sleep(100);
      await p.key('Enter');
      await sleep(800);
      const f = await p.eval(`document.activeElement.tagName + '#' + document.activeElement.id`);
      ok(f === 'INPUT#graph-find' && await x.inspect('s.chosen') >= 0, 'a file found on the map: chosen ' + await x.inspect('s.chosen') + ', focus on ' + f);
      await x.to('#graph?repo=' + R + '&level=modules');
      await x.settle();
      await x.focusCanvas();
      await p.key(']');
      await sleep(600);
      await p.key('Escape');
      await sleep(200);
      await x.click('.gbar button', '2D');
      await sleep(300);
      await x.click('.gbar button', '3D');
      await x.settle();
      ok(await x.inspect('s.chosen') === -1 && !/target=/.test(await x.hash()), 'after ], Escape, 2D and 3D nothing is chosen: ' + await x.inspect('s.chosen'));
      await x.to('#graph?repo=' + R);
      await x.settle();
      await x.click('.gbar button', '2D');
      await sleep(1500);
      await x.click('.gside ul.glist button.link', 'auth');
      await sleep(300);
      const h1 = await x.hash();
      await x.click('.gbar button', '3D');
      await sleep(1000);
      await x.settle();
      ok(!/level=/.test(h1) && /target=auth/.test(h1) && !!(await x.inspect('s.stats')) && await p.eval(`document.querySelector('.gcrumbs').textContent`) === 'map',
        'a module chosen on the map in 2D: ...' + h1.slice(-30) + ', then 3D shows the map');
    },
  },
  {
    // W16: a key the canvas does not handle does not stop the slow turn.
    name: 'turn after an unhandled key',
    async run(p, x, h) {
      await x.open('#graph?repo=' + h.repo('big') + '&level=modules');
      await x.settle();
      await x.click('.gbar button', 'Lines');
      await x.click('.gbar button', 'Fit');
      await sleep(1500);
      await x.focusCanvas();
      await p.key('x');
      await sleep(5500);
      const f0 = await p.eval('__count.frames');
      await sleep(1000);
      const n = await p.eval('__count.frames') - f0;
      ok(n > 20, 'the turn runs 7 s after Fit and the key x: ' + n + ' frames in a second');
      await x.click('.gbar button', 'Lines');
    },
  },
  {
    // W17: three fingers do nothing.
    name: 'three fingers',
    opts: { width: 900, height: 900 },
    async run(p, x, h) {
      await p.send('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 5 });
      await x.open('#graph?repo=' + h.repo('big') + '&level=modules');
      await x.settle();
      await x.click('.gbar button', 'Pause');
      const touch = (type, pts) => p.send('Input.dispatchTouchEvent', { type, touchPoints: pts.map(([px, py], i) => ({ x: px, y: py, id: i })) });
      const b = await p.eval(`(() => { const r = document.querySelector('canvas.g3d').getBoundingClientRect(); return { x: r.left + r.width / 2, y: r.top + r.height / 2 }; })()`);
      const y0 = await x.inspect('s.yaw');
      await touch('touchStart', [[b.x - 40, b.y], [b.x + 40, b.y], [b.x, b.y + 60]]);
      for (let i = 1; i <= 8; i++) { await touch('touchMove', [[b.x - 40 - i * 8, b.y], [b.x + 40 + i * 8, b.y], [b.x, b.y + 60 + i * 5]]); await sleep(16); }
      await touch('touchEnd', []);
      await sleep(600);
      const y1 = await x.inspect('s.yaw');
      ok(Math.abs(y1 - y0) < 0.5, 'three fingers moved 64 px: yaw ' + y0.toFixed(2) + ' -> ' + y1.toFixed(2));
      await x.click('.gbar button', 'Turn');
    },
  },
  {
    // W18: the view fits again when its box changes before the camera was moved, and follows the
    // device pixel ratio while the loop sleeps.
    name: 'box and pixel ratio',
    // Headless Edge fires no media query change when the emulated pixel ratio changes, so the
    // check sends the change event to the query the page listens to.
    opts: { init: `(() => { const real = window.matchMedia.bind(window); window.matchMedia = (q) => { const m = real(q); if (q.startsWith('(resolution')) window.__ratio = m; return m; }; })();` },
    async run(p, x, h) {
      const R = h.repo('big');
      const inside = () => p.eval(`(() => { const s = beaconGraph3d.inspect(), b = document.querySelector('canvas.g3d').getBoundingClientRect(); const vis = s.nodes.filter((n) => n.x !== null);
        return { inside: vis.filter((n) => n.x >= b.left && n.x <= b.right && n.y >= b.top && n.y <= b.bottom).length, of: vis.length, backing: document.querySelector('canvas.g3d').width }; })()`);
      await x.open('#graph?repo=' + R + '&level=modules');
      await x.settle();
      await p.eval(`location.hash = '#graph?repo=${R}&level=modules&q=1'`);
      await p.waitFor(`(() => { const s = beaconGraph3d.inspect(); return s && s.flying; })()`);
      await p.send('Emulation.setDeviceMetricsOverride', { width: 760, height: 1000, deviceScaleFactor: 1, mobile: false });
      await sleep(2500);
      const a = await inside();
      ok(a.inside === a.of, 'narrowed to 760 px during the opening flight: ' + a.inside + ' of ' + a.of + ' modules inside the canvas');
      await p.send('Emulation.setDeviceMetricsOverride', { width: 1600, height: 1000, deviceScaleFactor: 1, mobile: false });
      await p.send('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-reduced-motion', value: 'reduce' }] });
      await x.to('#graph?repo=' + R + '&level=modules&q=2');
      await sleep(1500);
      const b1 = (await inside()).backing;
      await p.send('Emulation.setDeviceMetricsOverride', { width: 1600, height: 1000, deviceScaleFactor: 2, mobile: false });
      await p.eval(`__ratio.dispatchEvent(new Event('change'))`);
      await sleep(1500);
      const b2 = (await inside()).backing;
      ok(b2 === 2 * b1, 'reduced motion (loop asleep), pixel ratio 1 -> 2: backing store ' + b1 + ' -> ' + b2);
    },
  },
  {
    // W19: the overlays' results are announced, Escape is announced, Shift with an arrow key
    // pans, and the canvas is not an image.
    name: 'announcements and keys',
    async run(p, x, h) {
      const R = h.repo('big');
      await x.open('#graph?repo=' + R);
      await x.settle();
      ok(await p.eval(`document.querySelector('canvas.g3d').getAttribute('role')`) !== 'img', 'the canvas role: ' + await p.eval(`document.querySelector('canvas.g3d').getAttribute('role')`));
      await x.click('.gside ul.glist button.link', 'core');
      await sleep(300);
      await x.click('.goverlay button', 'Impact');
      await sleep(300);
      const st = await p.eval(`[...document.querySelectorAll('#app [role=status]')].map((n) => n.textContent).join(' | ')`);
      ok(/Impact: [0-9,]+ files depend on module core/.test(st), 'after Impact a status line says: ' + st);
      await x.click('.goverlay button', 'Impact');
      await x.focusCanvas();
      await p.key('Escape');
      await sleep(200);
      ok(await p.eval(`document.querySelector('.g3d-live').textContent`) === 'Nothing chosen', 'after Escape the live region says: ' + await p.eval(`document.querySelector('.g3d-live').textContent`));
      await x.click('.gbar button', 'Pause');
      const n0 = await p.eval(`beaconGraph3d.inspect().groups[0].x`), yaw0 = await x.inspect('s.yaw');
      await p.key('ArrowLeft', 8);
      await sleep(300);
      const n1 = await p.eval(`beaconGraph3d.inspect().groups[0].x`);
      ok(n1 - n0 > 30 && n1 - n0 < 130 && await x.inspect('s.yaw') === yaw0, 'Shift with ArrowLeft pans the scene right (80 px at the depth of the camera target): ' + n0.toFixed(0) + ' -> ' + n1.toFixed(0));
      await x.click('.gbar button', 'Turn');
    },
  },
  {
    // W20: the impact sentences; W21: the map's legend and long names.
    name: 'sentences and names',
    async run(p, x, h) {
      const R = h.repo('small');
      const map = (mods, files, edges) => `({ worktree: 'w', modules: ${JSON.stringify(mods)}.map((m) => Object.assign({ kind: null, files: 1, symbols: 3 }, m)), edges: ${JSON.stringify(edges || [])}, unassigned: 0,
        files: ${JSON.stringify(files)}.map((f) => Object.assign({ module: null, kind: 'code', symbols: 2, in: 0, out: 0 }, f)), links: [], more: 0 })`;
      const impactText = () => p.eval(`(() => { const hh = [...document.querySelectorAll('.gside h2')].find((q) => q.textContent.startsWith('Impact')); return hh ? hh.closest('section').textContent : ''; })()`);
      await x.open('#overview');
      await sleep(500);
      await p.eval(`window.__stub['graph.map'] = () => ${map([{ name: 'm0', files: 0 }, { name: 'm1' }], [{ path: 'm1/a.ts', module: 1 }, { path: 'loose.ts' }])}`);
      await x.to('#graph?repo=' + R + '&target=m0&impact=users');
      await sleep(500);
      let t = await impactText();
      ok(/module m0 has no file here/.test(t), 'a module with no file on the map: ' + t);
      await x.to('#graph?repo=' + R + '&target=' + encodeURIComponent('no module') + '&impact=users');
      await sleep(500);
      t = await impactText();
      ok(/the files in no module/.test(t) && !/module no module/.test(t), 'the files in no module: ' + t);
      const long = 'x'.repeat(300);
      const kinds = ['a1', 'a2', 'a3', 'a4', 'a5', 'a6', 'k' + long];
      await p.eval(`window.__stub['graph.map'] = () => ${map(kinds.map((k, i) => ({ name: i ? 'm' + i : long, kind: k })), kinds.map((k, i) => ({ path: 'm' + i + '/a.ts', module: i })))}`);
      await x.to('#graph?repo=' + R + '&q=evil');
      await sleep(800);
      const st = await p.eval(`(() => ({ keys: [...document.querySelectorAll('.gdraw .legend > span:not([hidden])')].filter((s) => s.querySelector('.swatch')).map((s) => s.textContent).filter((t) => !/file|hop|chosen/.test(t)),
        wide: document.documentElement.scrollWidth > document.documentElement.clientWidth, label: Math.max(...beaconGraph3d.inspect().groups.map((g) => (g.label || '').length)) }))()`);
      ok(st.keys.length === 6 && st.keys[5] === 'other kinds, no kind', 'seven kinds give six legend entries: ' + st.keys.map((k) => k.slice(0, 12)).join(', '));
      ok(!st.wide, 'a 300-character kind does not widen the page');
      ok(st.label <= 26, 'a 300-character module name is clipped on its shell: ' + st.label + ' characters');
    },
  },
{
    // W22f: the map's chosen module panel is the module graph's, with the declared words.
    name: 'map module panel',
    async run(p, x, h) {
      const R = h.repo('big');
      const panelText = () => p.eval(`[...document.querySelectorAll('.gside h2')].find((q) => q.textContent === 'core').closest('section').textContent`);
      await x.open('#graph?repo=' + R + '&level=modules&target=core');
      await x.settle();
      const onModules = await panelText();
      await x.to('#graph?repo=' + R + '&target=core');
      await x.settle();
      const onMap = await panelText();
      ok(/, declared/.test(onMap) && onMap.replace(/ [^ ]+ [0-9,]+ files? on the map/, '') === onModules, 'the map panel of core is the module graph one: ' + onMap.slice(0, 120) + (onMap.replace(/ [^ ]+ [0-9,]+ files? on the map/, '') === onModules ? '' : ' / ' + onModules.slice(0, 120)));
    },
  },
  {
    // A group's shell is drawn where its centre and radius project, as picking and the names take
    // it: on the row through its centre the outline is at x - r and x + r. (The shader once drew
    // the shell nearer the camera, so larger and pushed away from the middle of the view.)
    name: 'shell outline',
    async run(p, x, h) {
      await x.open('#overview');
      await sleep(500);
      await p.eval(`window.__stub['graph.map'] = () => ({ worktree: 'w', modules: [{ name: 'm0', kind: null, files: 1, symbols: 3 }], edges: [], unassigned: 0,
        files: [{ path: 'm0/a.ts', module: 0, kind: 'code', symbols: 2, in: 0, out: 0 }], links: [], more: 0 })`);
      await x.to('#graph?repo=' + h.repo('small'));
      await x.settle();
      await x.click('.gbar button', 'Pause');
      // Away from the middle of the view, where a shell drawn at another depth is also displaced.
      await x.focusCanvas();
      for (let i = 0; i < 2; i++) await p.key('ArrowLeft', 8);
      await sleep(300);
      const s = (await x.inspect('s.groups'))[0], f = (await x.inspect('s.nodes'))[0];
      // The layout once put a module's only file at 0.64 of the radius from the middle.
      ok(Math.hypot(f.x - s.x, f.y - s.y) <= 2, 'the only file of a module is in the middle of its shell: ' + Math.hypot(f.x - s.x, f.y - s.y).toFixed(0) + ' px away, radius ' + s.r.toFixed(0));
      const png = (await p.send('Page.captureScreenshot', { format: 'png' })).data;
      // The first and last pixel of the row lit above the page beside the shell; the median of
      // five rows, so a star on one of them does not count.
      const [left, right] = await p.eval(`(async () => {
        const bmp = await createImageBitmap(new Blob([Uint8Array.from(atob('${png}'), (c) => c.charCodeAt(0))], { type: 'image/png' }));
        const g = new OffscreenCanvas(bmp.width, bmp.height).getContext('2d');
        g.drawImage(bmp, 0, 0);
        const x0 = ${Math.round(s.x - 1.2 * s.r)}, w = ${Math.round(2.4 * s.r)}, ends = [[], []];
        for (let dy = -4; dy <= 4; dy += 2) {
          const d = g.getImageData(x0, ${Math.round(s.y)} + dy, w, 1).data, lum = (i) => d[i * 4] + d[i * 4 + 1] + d[i * 4 + 2];
          const lit = [...Array(w).keys()].filter((i) => lum(i) > lum(0) + 45);
          ends[0].push(x0 + lit[0]); ends[1].push(x0 + lit[lit.length - 1]);
        }
        return ends.map((e) => e.sort((a, b) => a - b)[2]);
      })()`);
      ok(Math.abs(left - (s.x - s.r)) <= 3 && Math.abs(right - (s.x + s.r)) <= 3,
        'a shell is drawn around its centre: outline at ' + left + ' and ' + right + ' px, centre ' + s.x.toFixed(0) + ', radius ' + s.r.toFixed(0));
    },
  },
];
