'use strict';
// Synthetic TypeScript repos for the page checks. Nothing here comes from a real repo.
//   modules(out, M, F): M modules (manifest adapter) of about F files in all, imports inside and
//     across modules, a few undeclared and declared-but-unused needs, three modules with no edge.
//   shapes(out): a module `agents` of 600 files whose barrel about 400 files import, 20 modules
//     importing it and 12 it imports, files in no module, and src/lib/db.ts with 41 symbols
//     imported by about 1,700 files.
//   odd(out): 32 files in no module, in folders whose names hold a space and `#` (`src/a b/#x/`),
//     for the board's addresses.
//   mixed(out): 27 files in no module under `src/` and `lib/`, and a module `m` under
//     `src/modules/m/`, for the board's search marks.
// Each is a fresh git repo with one commit. Deterministic: the same arguments give the same repo.
const fs = require('fs');
const path = require('path');
const { execFileSync } = require('child_process');

const rel = (from, to) => { const r = path.posix.relative(path.posix.dirname(from), to).replace(/\.ts$/, ''); return r.startsWith('.') ? r : './' + r; };
function writer(out) {
  fs.rmSync(out, { recursive: true, force: true });
  return (p, s) => { const f = path.join(out, p); fs.mkdirSync(path.dirname(f), { recursive: true }); fs.writeFileSync(f, s); };
}
function commit(out) {
  const g = (...a) => execFileSync('git', a, { cwd: out, stdio: 'pipe' });
  g('init', '-q', '-b', 'main'); g('config', 'core.autocrlf', 'false'); g('config', 'user.email', 't@example.invalid'); g('config', 'user.name', 't');
  g('add', '-A'); g('commit', '-q', '-m', 'synthetic');
}
const random = (s) => { let seed = s; return () => { seed = (seed * 1103515245 + 12345) & 0x7fffffff; return seed / 0x7fffffff; }; };

function modules(out, M, F) {
  const rnd = random(12345), pick = (a) => a[Math.floor(rnd() * a.length)];
  const NAMES = ['core', 'shared', 'auth', 'billing', 'cart', 'catalog', 'checkout', 'search', 'orders', 'payments',
    'shipping', 'inventory', 'pricing', 'promotions', 'reviews', 'accounts', 'notifications', 'mailer', 'analytics', 'reports',
    'admin', 'dashboard', 'media', 'uploads', 'i18n', 'theme', 'router', 'forms', 'tables', 'charts',
    'gateway', 'scheduler', 'audit', 'flags', 'sessions', 'webhooks', 'exports', 'imports-tool', 'legacy-a', 'legacy-b'];
  while (NAMES.length < M) NAMES.push('area' + NAMES.length);
  const KINDS = ['domain', 'infra', 'ui', 'shared', 'api'];
  const mods = NAMES.slice(0, M).map((name, i) => ({
    name, i, kind: name === 'core' || name === 'shared' ? 'shared' : i % 7 === 6 ? null : KINDS[i % 5], files: [], requires: new Set(),
  }));
  const lone = new Set(['legacy-a', 'legacy-b', 'imports-tool']);
  // A few big modules, many middle-sized ones, a few small ones.
  const weights = mods.map((m, i) => (lone.has(m.name) ? 0.3 : i < 4 ? 3 : i % 5 === 0 ? 2 : 1 + rnd()));
  const total = weights.reduce((a, b) => a + b, 0);
  const SUBS = ['model', 'service', 'store', 'view', 'api', 'util', 'hooks', 'adapters'];
  for (const m of mods) {
    const n = Math.max(6, Math.round(F * weights[m.i] / total));
    for (let k = 0; k < n; k++) {
      const test = k % 4 === 3, sub = pick(SUBS), base = sub + k;
      m.files.push({ path: test ? `src/modules/${m.name}/__tests__/${base}.test.ts` : `src/modules/${m.name}/${sub}/${base}.ts`,
        test, fn: m.name.replace(/[^a-z]/g, '') + '_' + base, imports: [] });
    }
  }
  // Inside a module files import a few earlier files (two hubs get many); across modules, through
  // the barrel or a direct path, to modules with a lower index (and a few back).
  for (const m of mods) {
    const code = m.files.filter((f) => !f.test), hubs = code.slice(0, 2);
    code.forEach((f, k) => {
      if (k < 2) return;
      if (rnd() < 0.7) f.imports.push(hubs[k % 2]);
      const c = 1 + Math.floor(rnd() * 3);
      for (let j = 0; j < c; j++) { const t = code[Math.floor(rnd() * k)]; if (t !== f && !f.imports.includes(t)) f.imports.push(t); }
    });
    m.files.filter((f) => f.test).forEach((f) => f.imports.push(pick(code)));
    if (lone.has(m.name)) continue;
    const targets = [];
    for (const o of mods) {
      if (o === m || lone.has(o.name)) continue;
      const p = o.name === 'core' || o.name === 'shared' ? 0.9 : o.i < m.i ? 0.12 : 0.02;
      if (rnd() < p) targets.push(o);
    }
    for (const o of targets) {
      if (rnd() < 0.8) m.requires.add(o.name);
      const ocode = o.files.filter((f) => !f.test), count = o.name === 'core' ? 6 : 1 + Math.floor(rnd() * 3);
      for (let j = 0; j < count; j++) pick(code).imports.push(rnd() < 0.5 ? { barrel: o } : pick(ocode));
    }
    // A declared need with no import.
    if (m.i % 9 === 4) m.requires.add(pick(mods.filter((o) => o !== m && !lone.has(o.name))).name);
  }
  const la = mods.find((m) => m.name === 'legacy-a');
  if (la) la.files[0].imports.push(mods[1].files[0]);
  const write = writer(out);
  let made = 0;
  for (const m of mods) {
    const surface = m.files.filter((f) => !f.test).slice(0, 8);
    write(`src/modules/${m.name}/index.ts`, `/** The ${m.name} module. */\n` + surface.map((f) => `export { ${f.fn} } from '${rel(`src/modules/${m.name}/index.ts`, f.path)}';\n`).join(''));
    write(`src/modules/${m.name}/manifest.ts`, `export default { ${m.kind ? `kind: '${m.kind}', ` : ''}requires: [${[...m.requires].map((r) => `'${r}'`).join(', ')}] };\n`);
    for (const f of m.files) {
      let src = '';
      const used = [];
      for (const t of f.imports) {
        if (t.barrel) {
          const s = t.barrel.files.filter((x) => !x.test)[0];
          src += `import { ${s.fn} } from '${rel(f.path, `src/modules/${t.barrel.name}/index.ts`)}';\n`;
          used.push(s.fn);
        } else {
          src += `import { ${t.fn} } from '${rel(f.path, t.path)}';\n`;
          used.push(t.fn);
        }
      }
      const uniq = [...new Set(used)];
      src = [...new Set(src.split('\n'))].join('\n');
      if (f.test) src += `\nexport function test_${f.fn}(): number {\n  return ${uniq.map((u) => u + '(1)').join(' + ') || '0'};\n}\n`;
      else {
        src += `\n/** Computes ${f.fn}. */\nexport function ${f.fn}(x: number): number {\n  return x${uniq.map((u) => ' + ' + u + '(x)').join('')};\n}\n`;
        src += `\nexport class ${f.fn}_Store {\n  get(x: number): number { return ${f.fn}(x); }\n  put(x: number): void { ${uniq[0] ? uniq[0] + '(x);' : ''} }\n}\n`;
        src += `\nfunction helper_${f.fn}(): string {\n  return '${f.fn}';\n}\nexport const name_${f.fn} = helper_${f.fn}();\n`;
      }
      write(f.path, src);
      made++;
    }
  }
  write('README.md', '# Synthetic repo\n\nGenerated for the page checks.\n');
  commit(out);
  return made;
}

function shapes(out) {
  const rnd = random(99), pick = (a) => a[Math.floor(rnd() * a.length)];
  const files = new Map(); // path -> {imports: [{path, names}], exports: [names]}
  const add = (p, exportsList) => { files.set(p, { imports: [], exports: exportsList }); return p; };
  const imp = (from, to, names) => { const f = files.get(from); if (!f.imports.some((x) => x.path === to)) f.imports.push({ path: to, names }); };
  const exp = (p) => files.get(p).exports;
  const DB = Array.from({ length: 41 }, (_, i) => ['withTransaction', 'withRollbackTransaction', 'afterCommit', 'inTransaction', 'query', 'queryOne',
    'mutate', 'dbEdge', 'poolEdge', 'runOn', 'runOnPool', 'wrapConn', 'createPgPool', 'poolCeiling'][i] || 'dbHelper' + i);
  add('src/lib/db.ts', DB);
  const lib = [];
  for (let i = 0; i < 300; i++) lib.push(add(`src/lib/util/u${i}.ts`, ['libU' + i]));
  lib.forEach((p, i) => { if (i > 5 && rnd() < 0.5) imp(p, lib[Math.floor(rnd() * i)], [exp(lib[0])[0]]); });
  const mod = (name, n) => {
    const code = [], tests = [];
    for (let i = 0; i < n; i++) {
      const test = i % 4 === 3;
      const p = add(test ? `src/modules/${name}/__tests__/t${i}.test.ts` : `src/modules/${name}/${pick(['tools', 'turn', 'seats', 'model', 'view'])}/f${i}.ts`, [name.replace(/\W/g, '') + 'F' + i]);
      (test ? tests : code).push(p);
    }
    return { name, code, tests };
  };
  const agents = mod('agents', 600);
  const users = Array.from({ length: 20 }, (_, i) => mod('user' + String.fromCharCode(97 + i), 45));
  const needs = Array.from({ length: 12 }, (_, i) => mod('need' + String.fromCharCode(97 + i), 30));
  const barrel = add('src/modules/agents/index.ts', []);
  agents.code.slice(0, 120).forEach((p) => imp(barrel, p, exp(p)));
  const hubs = agents.code.slice(0, 6);
  agents.code.forEach((p, k) => {
    if (k >= 6 && rnd() < 0.8) imp(p, hubs[k % 6], exp(hubs[k % 6]));
    const c = 1 + Math.floor(rnd() * 3);
    for (let j = 0; j < c && k > 0; j++) { const t = agents.code[Math.floor(rnd() * k)]; if (t !== p) imp(p, t, exp(t)); }
    if (rnd() < 0.6) { const t = pick(pick(needs).code); imp(p, t, exp(t)); }
    for (let j = 0; j < 4; j++) { const t = pick(lib); imp(p, t, exp(t)); }
  });
  agents.tests.forEach((p) => { const t = pick(agents.code); imp(p, t, exp(t)); });
  for (let g = 0; g < 3; g++) {
    const grp = [];
    for (let i = 0; i < 3; i++) grp.push(add(`src/modules/agents/apart${g}/a${i}.ts`, ['apart' + g + 'A' + i]));
    grp.forEach((p, i) => { if (i) imp(p, grp[i - 1], exp(grp[i - 1])); for (let j = 0; j < 14; j++) { const t = lib[(g * 40 + i * 14 + j) % lib.length]; imp(p, t, exp(t)); } });
  }
  users.forEach((m) => m.code.slice(0, 20).forEach((p) => imp(p, barrel, [exp(agents.code[Math.floor(rnd() * 120)])[0]])));
  users.concat(needs).forEach((m) => {
    m.code.forEach((p, k) => { if (k > 0) { const t = m.code[Math.floor(rnd() * k)]; imp(p, t, exp(t)); } });
    m.tests.forEach((p) => imp(p, pick(m.code), exp(m.code[0])));
  });
  const coders = [...files.keys()].filter((p) => p !== 'src/lib/db.ts' && !p.endsWith('index.ts'));
  coders.slice(0, 1700).forEach((p) => {
    const names = [];
    for (let j = 0; j < 1 + Math.floor(rnd() * 3); j++) names.push(DB[Math.floor(Math.pow(rnd(), 2.5) * DB.length)]);
    imp(p, 'src/lib/db.ts', [...new Set(names)]);
  });
  const write = writer(out);
  for (const [p, f] of files) {
    if (p.endsWith('/index.ts')) { write(p, f.imports.map((i) => `export { ${i.names.join(', ')} } from '${rel(p, i.path)}';\n`).join('')); continue; }
    let src = '';
    const used = [];
    for (const i of f.imports) { src += `import { ${i.names.join(', ')} } from '${rel(p, i.path)}';\n`; used.push(...i.names); }
    const body = used.length ? used.map((u) => u + '(x)').join(' + ') : 'x';
    if (p === 'src/lib/db.ts') src += f.exports.map((e, k) => `export function ${e}(x: number): number {\n  return x + ${k};\n}\n`).join('\n');
    else src += f.exports.map((e) => `\nexport function ${e}(x: number): number {\n  return ${body};\n}\n`).join('');
    write(p, src);
  }
  for (const m of [agents, ...users, ...needs]) write(`src/modules/${m.name}/manifest.ts`, `export default { kind: '${m === agents ? 'component' : m.name.startsWith('user') ? 'feature' : 'core'}', requires: [] };\n`);
  commit(out);
  return files.size;
}

function odd(out) {
  const write = writer(out);
  const files = [];
  for (let i = 0; i < 20; i++) files.push(`src/a b/#x/hash${i}.ts`);
  for (let i = 0; i < 10; i++) files.push(`src/a b/y/why${i}.ts`);
  files.push('src/main.ts', 'src/util.ts');
  files.forEach((p, i) => {
    const from = i ? `import { f${i - 1} } from '${rel(p, files[i - 1])}';
` : '';
    write(p, from + `
/** Step ${i}. */
export function f${i}(): number {
  return ${i ? 'f' + (i - 1) + '() + ' : ''}1;
}
`);
  });
  commit(out);
  return files.length;
}

function mixed(out) {
  const write = writer(out);
  for (let i = 0; i < 15; i++) write(`src/srcfile${i}.ts`, `export const s${i} = ${i};\n`);
  for (let i = 0; i < 12; i++) write(`lib/libfile${i}.ts`, `export const l${i} = ${i};\n`);
  write('src/modules/m/manifest.ts', `export default { kind: 'domain', requires: [] };\n`);
  write('src/modules/m/special.ts', `export function specialThing(): number {\n  return 1;\n}\n`);
  commit(out);
  return 29;
}

module.exports = { modules, shapes, odd, mixed };
