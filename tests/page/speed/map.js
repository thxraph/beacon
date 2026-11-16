'use strict';
// Speed of the map: node tests/page/speed/map.js <beacon> [--home <dir>] [--sw] [repo]
// The page's time from the answer to the first frame, the click handlers of a choice (with and
// without Impact), a direction flip, ten ] steps, and frames idle and with the pointer moving.
// Prints figures; asserts nothing. The repo defaults to `huge` (20,000 files).
const L = require('../lib.js');

(async () => {
  const a = L.args(process.argv.slice(2));
  const name = a.rest[0] || 'huge';
  const h = L.prepare(a, [name]);
  const p = await L.launch(a, { width: 1600, height: 1000 });
  try {
    const x = L.helpers(p, h), R = h.repo(name);
    const show = (what, r) => { console.log('== ' + what + ': wall ' + r.wall_ms + ' ms, script ' + r.script_ms + ' ms'); for (const l of r.top) console.log('     ' + l); };
    const frames = (ms, move) => p.eval(`(async () => { const c = document.querySelector('canvas.g3d'), b = c.getBoundingClientRect(); const f0 = __count.frames, s0 = __count.script, t0 = performance.now(); let k = 0, on = true;
      if (${!!move}) (function tick() { if (!on) return; k++; c.dispatchEvent(new PointerEvent('pointermove', { clientX: b.left + 100 + (k * 13) % (b.width - 200), clientY: b.top + 80 + (k * 7) % (b.height - 160), bubbles: true, pointerType: 'mouse' })); setTimeout(tick, 8); })();
      await new Promise((r) => setTimeout(r, ${ms})); on = false; const n = __count.frames - f0; return { frames_per_s: Math.round(n / (performance.now() - t0) * 1000), script_ms_per_frame: n ? +((__count.script - s0) / n).toFixed(2) : null }; })()`);
    const timed = (expr) => p.eval(`(() => { const t = performance.now(); ${expr}; return +(performance.now() - t).toFixed(1); })()`);
    const choose = (m) => timed(`[...document.querySelectorAll('.gside button.link')].find((b) => b.textContent === ${JSON.stringify(m)}).click()`);
    await x.open('#overview');
    await L.sleep(800);
    console.log(a.sw ? 'software GL' : 'GPU', await p.eval(`(() => { const gl = document.createElement('canvas').getContext('webgl2'); const e = gl.getExtension('WEBGL_debug_renderer_info'); return gl.getParameter(e.UNMASKED_RENDERER_WEBGL); })()`));
    // From the parsed answer to the first frame, three times.
    await p.eval(`window.__t = {}; (() => { const v = beaconGraph3d.view; beaconGraph3d.view = function (o) { __t.viewStart = performance.now(); const r = v.call(this, o); __t.viewEnd = performance.now(); const f0 = __count.frames; (function w() { if (__count.frames > f0) __t.firstFrame = performance.now(); else setTimeout(w, 0); })(); return r; };
      const rf = window.fetch; window.fetch = async (u, o) => { const r = await rf(u, o); if (String(u).endsWith('graph.map')) { const j = r.json.bind(r); r.json = async () => { const b = await j(); __t.parsed = performance.now(); return b; }; } return r; }; })()`);
    for (let i = 0; i < 3; i++) {
      await p.eval(`__t.firstFrame = 0; location.hash = '#graph?repo=${R}&i=${i}'`);
      await p.waitFor('!!__t.firstFrame', 180000);
      console.log('answer to first frame', JSON.stringify(await p.eval(`({ answer_to_view_ms: Math.round(__t.viewStart - __t.parsed), view_ms: Math.round(__t.viewEnd - __t.viewStart), view_to_first_frame_ms: Math.round(__t.firstFrame - __t.viewEnd), page_ms: Math.round(__t.firstFrame - __t.parsed), stats: beaconGraph3d.inspect().stats })`)));
      await x.settle(180000);
      if (i < 2) { await p.eval(`location.hash = '#repos'`); await L.sleep(500); }
    }
    console.log('idle', JSON.stringify(await frames(3000, false)));
    console.log('pointer moving', JSON.stringify(await frames(3000, true)));
    const mods = await p.eval(`[...document.querySelectorAll('.gside ul.glist button.link')].slice(0, 6).map((b) => b.textContent)`);
    const t1 = [];
    for (const m of mods) { t1.push(await choose(m)); await L.sleep(400); }
    console.log('choose a module in the list, handler ms:', t1.join(', '));
    await x.click('.goverlay button', 'Impact');
    await L.sleep(400);
    const t2 = [];
    for (const m of mods) { t2.push(await choose(m)); await L.sleep(400); }
    console.log('with Impact on, handler ms:', t2.join(', '), '| walk ms', JSON.stringify(await x.inspect('s.stats.walk_ms')));
    show('10 choices with Impact on', await L.profile(p, async () => { for (let i = 0; i < 10; i++) await choose(mods[i % 2]); }));
    console.log('flip direction, handler ms:', await timed(`document.querySelectorAll('.goverlay button')[1].click()`));
    await x.focusCanvas();
    const k0 = Date.now();
    for (let i = 0; i < 10; i++) await p.key(']');
    console.log('10 ] steps, wall ms:', Date.now() - k0);
    console.log('impact shown, idle', JSON.stringify(await frames(3000, false)));
  } finally {
    await p.close();
    h.stop();
  }
})();
