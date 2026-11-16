'use strict';
// Screenshots of the four 2D levels on `big`, to compare a change pixel for pixel:
//   node tests/page/shots.js <beacon> <out dir> [--assets assets/ui] [--home <dir>] [--sw]
// Use --sw: the GPU's rasterizer can differ by a few pixels between two runs of the same page.
// Writes modules.png, module.png, file.png and symbol.png; with an earlier set in <out dir>/../before
// it says which differ. Asserts nothing.
const fs = require('fs');
const path = require('path');
const zlib = require('zlib');
const L = require('./lib.js');

// The pixels of a PNG (the inflated image data), so two files compare by what they show.
function pixels(file) {
  const b = fs.readFileSync(file), parts = [];
  for (let o = 8; o < b.length;) {
    const len = b.readUInt32BE(o), type = b.toString('ascii', o + 4, o + 8);
    if (type === 'IDAT') parts.push(b.subarray(o + 8, o + 8 + len));
    o += 12 + len;
  }
  return zlib.inflateSync(Buffer.concat(parts));
}

(async () => {
  const a = L.args(process.argv.slice(2));
  const out = path.resolve(a.rest[0] || 'shots');
  fs.mkdirSync(out, { recursive: true });
  const h = L.prepare(a, ['big']);
  const p = await L.launch(a, { width: 1400, height: 900 });
  try {
    const R = h.repo('big');
    await p.go(h.url + '#overview');
    await p.eval(`localStorage.setItem('beacon-graph-mode', '2d')`);
    const levels = { modules: '&level=modules', module: '&level=module&target=core', file: '&level=file&target=' + encodeURIComponent('src/modules/core/model/model21.ts'), symbol: '&level=symbol&target=core_model21' };
    for (const [name, rest] of Object.entries(levels)) {
      await p.go(h.url + '#graph?repo=' + R + rest);
      await p.waitFor(`document.querySelectorAll('.gsvg .node').length > 0`);
      await L.sleep(1500);
      await p.eval(`document.activeElement && document.activeElement.blur && document.activeElement.blur()`);
      await p.mouse('mouseMoved', 2, 2);
      await L.sleep(300);
      // The drawing alone: the header's uptime changes from one run to the next.
      const clip = await p.eval(`(() => { const r = document.querySelector('.gdraw').getBoundingClientRect(); return { x: r.left, y: r.top + scrollY, width: r.width, height: r.height, scale: 1 }; })()`);
      const file = path.join(out, name + '.png');
      fs.writeFileSync(file, Buffer.from((await p.send('Page.captureScreenshot', { format: 'png', clip })).data, 'base64'));
      const before = path.join(out, '..', 'before', name + '.png');
      if (fs.existsSync(before) && path.resolve(before) !== file) {
        const x = pixels(before), y = pixels(file);
        let n = 0;
        for (let i = 0; i < Math.min(x.length, y.length); i++) if (x[i] !== y[i]) n++;
        console.log(name + ': ' + (x.equals(y) ? 'same pixels' : 'DIFFERENT, ' + n + ' bytes of ' + y.length));
      }
      else console.log(name + ': ' + file);
    }
  } finally {
    await p.close();
    h.stop();
  }
})();
