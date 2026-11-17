'use strict';
// The Graph tab's 3D drawing: a WebGL2 renderer that knows nothing of Beacon's levels. graph.js
// hands it a scene (nodes, edges, groups, marks, callbacks) and it draws, turns, picks and labels
// it. Shaders and buffers are written by hand; nothing is loaded from elsewhere. One canvas and
// one GL context serve every scene; a new scene frees the buffers of the one before. See
// docs/ui.md and decision 0035.
window.beaconGraph3d = (function () {
  const MOTION = window.matchMedia ? window.matchMedia('(prefers-reduced-motion: reduce)') : null;
  const reduced = () => !!(MOTION && MOTION.matches);
  // A browser that draws slowly gets a still scene, as with reduced motion: see `slowFrames`.
  const still = () => reduced() || SLOW;
  const FOV = 40 * Math.PI / 180, TAN = Math.tan(FOV / 2);
  const SEGMENTS = 14;
  const css = (name, fallback) => (getComputedStyle(document.documentElement).getPropertyValue(name).trim() || fallback);
  function rgb(hex) {
    const h = /^#?([0-9a-f]{6})$/i.exec(hex || '');
    const v = h ? parseInt(h[1], 16) : 0x858e93;
    return [(v >> 16 & 255) / 255, (v >> 8 & 255) / 255, (v & 255) / 255];
  }
  const ease = (t) => (t < 0.5 ? 4 * t * t * t : 1 - Math.pow(-2 * t + 2, 3) / 2);
  const clamp = (x, a, b) => Math.max(a, Math.min(b, x));

  // ---- matrices, column-major ----
  function perspective(aspect, near, far) {
    const f = 1 / TAN, m = new Float32Array(16);
    m[0] = f / aspect; m[5] = f; m[10] = (far + near) / (near - far); m[11] = -1; m[14] = 2 * far * near / (near - far);
    return m;
  }
  function lookAt(e, t) {
    let zx = e[0] - t[0], zy = e[1] - t[1], zz = e[2] - t[2];
    let l = Math.hypot(zx, zy, zz) || 1; zx /= l; zy /= l; zz /= l;
    let xx = zz, xy = 0, xz = -zx; // up (0, 1, 0) × z
    l = Math.hypot(xx, xy, xz) || 1; xx /= l; xy /= l; xz /= l;
    const yx = zy * xz - zz * xy, yy = zz * xx - zx * xz, yz = zx * xy - zy * xx;
    return new Float32Array([xx, yx, zx, 0, xy, yy, zy, 0, xz, yz, zz, 0,
      -(xx * e[0] + xy * e[1] + xz * e[2]), -(yx * e[0] + yy * e[1] + yz * e[2]), -(zx * e[0] + zy * e[1] + zz * e[2]), 1]);
  }
  function mul(a, b) {
    const m = new Float32Array(16);
    for (let c = 0; c < 4; c++) for (let r = 0; r < 4; r++) {
      m[c * 4 + r] = a[r] * b[c * 4] + a[4 + r] * b[c * 4 + 1] + a[8 + r] * b[c * 4 + 2] + a[12 + r] * b[c * 4 + 3];
    }
    return m;
  }

  // ---- shaders ----
  const HEAD = '#version 300 es\nprecision highp float;\n';
  const FOG = 'uniform vec2 uFog; uniform vec3 uBg; float fogAt(float z) { float f = clamp((z - uFog.x) / (uFog.y - uFog.x), 0.0, 1.0); return f * f * (3.0 - 2.0 * f); }\n';
  const SRC = {
    bgV: HEAD + 'layout(location=0) in vec2 aP; out vec2 vP; void main() { vP = aP; gl_Position = vec4(aP, 0.0, 1.0); }',
    bgF: HEAD + 'in vec2 vP; uniform vec3 uBg; uniform vec3 uGlow; uniform float uAspect; out vec4 o;' +
      'void main() { vec2 p = vP * vec2(uAspect, 1.0); float d = length(p * vec2(0.62, 0.8));' +
      ' o = vec4(mix(uGlow, uBg, smoothstep(0.0, 1.25, d)), 1.0); }',
    starV: HEAD + 'layout(location=0) in vec4 aS; layout(location=1) in vec3 aC; uniform mat4 uView, uProj; uniform float uDpr; out vec3 vC;' +
      'void main() { vec4 c = uProj * vec4(mat3(uView) * aS.xyz, 0.0); if (c.w <= 0.0) c = vec4(2.0, 2.0, 2.0, 1.0); else c.z = c.w * 0.99999; gl_Position = c;' +
      ' gl_PointSize = aS.w * uDpr; vC = aC; }',
    starF: HEAD + 'in vec3 vC; uniform float uFade; out vec4 o; void main() { vec2 q = gl_PointCoord * 2.0 - 1.0; float d = dot(q, q);' +
      ' if (d > 1.0) discard; float a = (1.0 - d) * (1.0 - d) * uFade; o = vec4(vC * a, a); }',
    // Nodes: a camera-facing quad per node; the fragment shader casts a ray at the sphere, so
    // the outline, the shading and the depth are those of a real sphere.
    nodeV: HEAD + 'layout(location=0) in vec2 aQ; layout(location=1) in vec3 aPos; layout(location=2) in vec4 aStyle;' +
      'layout(location=3) in vec2 aMark; layout(location=4) in float aState;' +
      'uniform mat4 uView, uProj; uniform float uHalo;' +
      'out vec2 vQ; out vec3 vC; out float vR; out vec3 vCol; out float vB; out float vS; out float vK; out float vRing;' +
      'void main() { float r = aStyle.w; vec4 c = uView * vec4(aPos, 1.0);' +
      ' float k = uHalo > 0.5 ? (aState > 1.5 ? 4.6 : aState > 0.5 ? 3.4 : 3.0) : (aMark.y > 0.5 ? 1.75 : 1.3);' +
      ' vQ = aQ; vC = c.xyz; vR = r; vCol = aStyle.rgb; vB = aMark.x; vS = aState; vK = k; vRing = aMark.y;' +
      ' if (r <= 0.0) { gl_Position = vec4(2.0, 2.0, 2.0, 1.0); return; }' +
      ' gl_Position = uProj * vec4(c.xy + aQ * r * k, c.z, 1.0); }',
    nodeF: HEAD + FOG + 'in vec2 vQ; in vec3 vC; in float vR; in vec3 vCol; in float vB; in float vS; in float vK; in float vRing;' +
      'uniform mat4 uProj; uniform float uMix, uFade; uniform vec3 uRing; out vec4 o;' +
      'void main() { vec3 p = vec3(vC.xy + vQ * vR * vK, vC.z); vec3 d = normalize(p); float b = dot(d, vC);' +
      ' float h = b * b - (dot(vC, vC) - vR * vR);' +
      // A marked node has a ring around its outline, at the depth of its middle.
      ' if (h < 0.0) { float q = length(vQ) * vK; if (vRing < 0.5 || q < 1.25 || q > 1.6) discard;' +
      '  vec4 cc = uProj * vec4(vC, 1.0); gl_FragDepth = cc.z / cc.w * 0.5 + 0.5;' +
      '  vec3 rc = mix(uRing, uBg, fogAt(-vC.z) * 0.6); o = vec4(mix(uBg, rc, uFade), 1.0); return; }' +
      ' vec3 hit = d * (b - sqrt(h)); vec3 n = (hit - vC) / vR; vec4 cl = uProj * vec4(hit, 1.0);' +
      ' gl_FragDepth = cl.z / cl.w * 0.5 + 0.5;' +
      ' vec3 L = normalize(vec3(-0.45, 0.65, 0.6)); vec3 V = -d; float nl = dot(n, L);' +
      ' float wrap = max((nl + 0.35) / 1.35, 0.0); float spec = pow(max(dot(reflect(-L, n), V), 0.0), 30.0);' +
      ' float rim = pow(1.0 - max(dot(n, V), 0.0), 2.6);' +
      ' vec3 col = vCol * (0.16 + 0.84 * wrap) * (0.5 + 0.5 * vB) + spec * 0.5 * vB + rim * mix(vCol, vec3(1.0), 0.3) * 0.5 * vB;' +
      ' if (vS > 1.5) col += rim * 0.9 + vec3(0.06);' +
      ' col = mix(col, uBg, fogAt(-hit.z) * 0.8); col = mix(col, uBg, vS < 0.5 ? uMix * 0.74 : 0.0);' +
      ' o = vec4(mix(uBg, col, uFade), 1.0); }',
    haloF: HEAD + FOG + 'in vec2 vQ; in vec3 vC; in float vR; in vec3 vCol; in float vB; in float vS; in float vK; in float vRing;' +
      'uniform float uMix, uFade; out vec4 o;' +
      'void main() { float d2 = dot(vQ, vQ); if (d2 > 1.0) discard;' +
      ' float base = vS > 1.5 ? 1.0 : vS > 0.5 ? 0.45 : 0.3; float away = max(sqrt(d2) * vK - 1.0, 0.0);' +
      ' float a = base * vB * exp(-away * (vS > 1.5 ? 1.3 : 2.2)) * (1.0 - d2) * (1.0 - fogAt(-vC.z) * 0.85) * uFade * (vS < 0.5 ? 1.0 - uMix * 0.85 : 1.0);' +
      ' vec3 c = vS > 1.5 ? mix(vCol, vec3(1.0), 0.35) : vCol; o = vec4(c * a, a); }',
    // Edges: a ribbon along a quadratic curve, widened in screen space, with an arrowhead that
    // ends at the target's surface. Pulses run from `a` to `b` from one time uniform.
    edgeV: HEAD + FOG + 'layout(location=0) in vec2 aSeg; layout(location=1) in vec3 aA; layout(location=2) in vec3 aB;' +
      'layout(location=3) in vec3 aBend; layout(location=4) in vec4 aInfo; layout(location=5) in vec3 aCol; layout(location=6) in float aState;' +
      'uniform mat4 uView, uVP; uniform vec2 uViewport; uniform float uN, uDpr, uTan;' +
      'out float vS; out vec3 vCol; out float vKind; out float vState; out float vFog; out float vPhase; out float vHead; out float vW;' +
      'vec3 bez(float t, vec3 c) { float u = 1.0 - t; return u * u * aA + 2.0 * u * t * c + t * t * aB; }' +
      'void main() { if (aState < 0.5) { gl_Position = vec4(2.0, 2.0, 2.0, 1.0); return; }' +
      ' vec3 c = 0.5 * (aA + aB) + aBend; float len = max(length(aB - aA) + 0.4 * length(aBend), 1e-3);' +
      ' float t0 = min(aInfo.x / len, 0.45), t1 = max(1.0 - aInfo.y / len, 0.55);' +
      ' vec4 tip = uView * vec4(bez(t1, c), 1.0); float wpp = 2.0 * uTan * max(-tip.z, 1e-3) / uViewport.y;' +
      ' float w = max(aInfo.z * uDpr, 1.0); float hw = max(7.0 * uDpr, w * 2.6), hl = max(9.0 * uDpr, w * 3.2);' +
      ' float ht = min(hl * wpp / len, 0.4 * (t1 - t0)); float k = aSeg.x, t; vHead = 0.0;' +
      ' if (k < uN - 0.5) { t = mix(t0, t1 - ht, k / (uN - 1.0)); }' +
      ' else if (k < uN + 0.5) { t = t1 - ht; w = hw; vHead = 1.0; } else { t = t1; w = 0.0; vHead = 1.0; }' +
      ' vec4 p = uVP * vec4(bez(t, c), 1.0); vec4 q1 = uVP * vec4(bez(min(t + 0.01, 1.0), c), 1.0); vec4 q0 = uVP * vec4(bez(max(t - 0.01, 0.0), c), 1.0);' +
      ' vec2 dir = (q1.xy / max(q1.w, 1e-4) - q0.xy / max(q0.w, 1e-4)) * uViewport; dir = length(dir) > 1e-6 ? normalize(dir) : vec2(1.0, 0.0);' +
      ' p.xy += vec2(-dir.y, dir.x) * aSeg.y * (w * 0.5) / uViewport * 2.0 * p.w; gl_Position = p;' +
      ' vS = t * len; vCol = aCol; vKind = aInfo.w; vState = aState; vW = aInfo.z;' +
      ' vFog = fogAt(-(uView * vec4(bez(t, c), 1.0)).z); vPhase = fract(float(gl_InstanceID) * 0.6180339); }',
    edgeF: HEAD + 'in float vS; in vec3 vCol; in float vKind; in float vState; in float vFog; in float vPhase; in float vHead; in float vW;' +
      'uniform float uMix, uFade, uTime, uUnit, uPulse, uQuiet; uniform vec3 uLit, uMark; out vec4 o;' +
      'void main() { bool lit = vState > 1.5, marked = vState > 2.5; vec3 col = marked ? uMark : lit && vKind < 0.5 ? uLit : vCol;' +
      ' float a = marked ? 0.55 : lit ? 0.95 : 0.42 + 0.08 * min(vW, 6.0);' +
      ' if (vHead < 0.5) { if (vKind > 0.5 && vKind < 1.5 && fract(vS / (uUnit * 2.4)) > 0.6) discard;' +
      '  if (vKind > 1.5 && vKind < 2.5 && abs(fract(vS / (uUnit * 1.5)) - 0.5) > 0.16) discard; }' +
      ' if (vKind > 2.5 && !lit) a *= 0.45;' +
      ' if (uPulse > 0.5 && vKind < 1.5 && vHead < 0.5) { float ph = fract((vS - uTime * uUnit * 7.0) / (uUnit * 18.0) + vPhase);' +
      '  float g = exp(-pow((ph - 0.5) * 18.0 / 1.4, 2.0)); col = mix(col, vec3(1.0), g * 0.55); a = min(1.0, a + g * (lit ? 0.4 : 0.55)); }' +
      ' if (!lit) a *= (1.0 - uMix * 0.8) * (1.0 - uQuiet); a *= (1.0 - vFog * 0.75) * uFade; o = vec4(col * a, a); }',
    // The chart under the scene: rings and spokes on a plane, faint, fading with distance.
    gridV: HEAD + 'layout(location=0) in vec4 aP; uniform mat4 uView, uProj; out float vA; out float vZ;' +
      'void main() { vec4 c = uView * vec4(aP.xyz, 1.0); vA = aP.w; vZ = -c.z; gl_Position = uProj * c; }',
    gridF: HEAD + FOG + 'in float vA; in float vZ; uniform float uFade; uniform vec3 uCol; out vec4 o;' +
      'void main() { float a = vA * (1.0 - fogAt(vZ) * 0.9) * uFade; o = vec4(uCol * a, a); }',
    // Groups: a translucent shell, brightest at its outline, drawn in front of what it holds:
    // a disc through its centre facing the eye, as wide as the cone from the eye that touches the
    // sphere, so its edge is the sphere's true outline in perspective (what picking takes, see
    // `shellRim`; G8 of the fourth audit), with only its depth value that of its near side. From
    // inside the sphere, where it has no outline, the disc reaches 76 degrees around the centre.
    shellV: HEAD + 'layout(location=0) in vec2 aQ; layout(location=1) in vec4 aPos; layout(location=2) in vec3 aCol; layout(location=3) in float aState;' +
      'uniform mat4 uView, uProj; out vec2 vQ; out vec3 vCol; out float vZ; out float vS;' +
      'void main() { vec4 c = uView * vec4(aPos.xyz, 1.0); vQ = aQ; vCol = aCol; vZ = -c.z; vS = aState;' +
      ' float D = max(length(c.xyz), 1e-6); vec3 n = c.xyz / D, u = vec3(n.z, 0.0, -n.x); u = length(u) < 1e-4 ? vec3(1.0, 0.0, 0.0) : normalize(u);' +
      ' float t = D * min(aPos.w / sqrt(max(D * D - aPos.w * aPos.w, 1e-6)), 4.0);' +
      ' vec4 p = uProj * vec4(c.xyz + (aQ.x * u + aQ.y * cross(n, u)) * t, 1.0); vec4 f = uProj * vec4(0.0, 0.0, min(c.z + aPos.w * 0.98, -1e-3), 1.0);' +
      ' p.z = f.z / f.w * p.w; gl_Position = p; }',
    shellF: HEAD + FOG + 'in vec2 vQ; in vec3 vCol; in float vZ; in float vS; uniform float uFade, uMix; out vec4 o;' +
      'void main() { float d2 = dot(vQ, vQ); if (d2 > 1.0) discard; float nz = sqrt(1.0 - d2);' +
      ' float lit = vS > 1.5 ? 2.2 : vS > 0.5 ? 1.5 : 1.0 - uMix * 0.6;' +
      ' float a = (0.045 + 0.5 * pow(1.0 - nz, 4.0)) * lit * (1.0 - fogAt(vZ) * 0.6) * uFade; o = vec4(vCol * a, a); }',
  };

  // ---- the shared renderer: one canvas, one context, the programs and static buffers ----
  let R = null;
  let objects = 0; // GL objects alive, for the leak check
  function make(gl, kind) {
    objects++;
    return kind === 'buffer' ? gl.createBuffer() : gl.createVertexArray();
  }
  // A buffer holding `arr`.
  function buffer(gl, arr, usage) {
    const b = make(gl, 'buffer');
    gl.bindBuffer(gl.ARRAY_BUFFER, b);
    gl.bufferData(gl.ARRAY_BUFFER, arr, usage);
    return b;
  }
  function free(gl, list) {
    for (const o of list) {
      if (!o) continue;
      objects--;
      if (o instanceof WebGLBuffer) gl.deleteBuffer(o); else gl.deleteVertexArray(o);
    }
  }
  function compile(gl, vs, fs) {
    const shader = (type, src) => {
      const s = gl.createShader(type);
      gl.shaderSource(s, src);
      gl.compileShader(s);
      if (!gl.getShaderParameter(s, gl.COMPILE_STATUS) && !gl.isContextLost()) throw new Error(gl.getShaderInfoLog(s));
      return s;
    };
    const p = gl.createProgram(), v = shader(gl.VERTEX_SHADER, vs), f = shader(gl.FRAGMENT_SHADER, fs);
    gl.attachShader(p, v); gl.attachShader(p, f); gl.linkProgram(p);
    if (!gl.getProgramParameter(p, gl.LINK_STATUS) && !gl.isContextLost()) throw new Error(gl.getProgramInfoLog(p));
    gl.deleteShader(v); gl.deleteShader(f);
    const u = {};
    const count = gl.getProgramParameter(p, gl.ACTIVE_UNIFORMS) || 0;
    for (let i = 0; i < count; i++) { const info = gl.getActiveUniform(p, i); u[info.name] = gl.getUniformLocation(p, info.name); }
    objects++;
    return { p: p, u: u };
  }
  // Fixed buffers: the full-screen triangle, the quad, the ribbon's strip and the star field.
  function setup(r) {
    const gl = r.gl;
    r.prog = {
      bg: compile(gl, SRC.bgV, SRC.bgF), star: compile(gl, SRC.starV, SRC.starF), node: compile(gl, SRC.nodeV, SRC.nodeF),
      halo: compile(gl, SRC.nodeV, SRC.haloF), edge: compile(gl, SRC.edgeV, SRC.edgeF), shell: compile(gl, SRC.shellV, SRC.shellF),
      grid: compile(gl, SRC.gridV, SRC.gridF),
    };
    const data = (arr) => buffer(gl, arr, gl.STATIC_DRAW);
    r.tri = data(new Float32Array([-1, -1, 3, -1, -1, 3]));
    r.quad = data(new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1]));
    const strip = [];
    for (let k = 0; k <= SEGMENTS + 1; k++) strip.push(k, -1, k, 1);
    r.strip = data(new Float32Array(strip));
    // Background stars on the unit sphere, from a fixed seed.
    let seed = 7;
    const next = () => { seed = (seed * 16807) % 2147483647; return seed / 2147483647; };
    const N = 1400, stars = new Float32Array(N * 7);
    for (let i = 0; i < N; i++) {
      const z = 2 * next() - 1, a = 2 * Math.PI * next(), s = Math.sqrt(1 - z * z), b = Math.pow(next(), 3);
      const warm = next() < 0.18, tone = 0.1 + 0.42 * b;
      stars.set([s * Math.cos(a), z, s * Math.sin(a), 1 + 1.8 * b,
        tone * (warm ? 1.0 : 0.75), tone * (warm ? 0.8 : 0.85), tone * (warm ? 0.55 : 1.0)], i * 7);
    }
    r.starCount = N;
    r.stars = data(stars);
    r.vbg = make(gl, 'vao'); gl.bindVertexArray(r.vbg);
    gl.bindBuffer(gl.ARRAY_BUFFER, r.tri); gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
    r.vstar = make(gl, 'vao'); gl.bindVertexArray(r.vstar);
    gl.bindBuffer(gl.ARRAY_BUFFER, r.stars);
    gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 4, gl.FLOAT, false, 28, 0);
    gl.enableVertexAttribArray(1); gl.vertexAttribPointer(1, 3, gl.FLOAT, false, 28, 16);
    gl.bindVertexArray(null);
  }
  function renderer() {
    if (R) return R.failed || R.lost ? null : R;
    const canvas = document.createElement('canvas');
    canvas.className = 'g3d';
    canvas.tabIndex = 0;
    let gl = null;
    try { gl = canvas.getContext('webgl2', { antialias: true, alpha: false, premultipliedAlpha: false, powerPreference: 'high-performance' }); } catch (e) { gl = null; }
    if (!gl) { R = { failed: true }; return null; }
    R = { canvas: canvas, gl: gl, owner: null, lost: false, failed: false };
    try { setup(R); } catch (e) { console.warn('The 3D view could not start: ' + e.message); R = { failed: true }; return null; }
    canvas.addEventListener('webglcontextlost', (e) => {
      e.preventDefault();
      R.lost = true;
      objects = 0;
      if (R.owner) R.owner.lost();
    });
    canvas.addEventListener('webglcontextrestored', () => {
      try { setup(R); } catch (e) { R.failed = true; return; }
      R.lost = false;
      R.failed = false;
      if (R.owner) R.owner.restored();
      else if (onRestored) onRestored();
    });
    return R;
  }

  // ---- layout helpers (deterministic) ----
  // n points spread evenly on a sphere of radius `rad` around `c` (a Fibonacci lattice).
  function sphere(n, rad, c) {
    const out = [], o = c || [0, 0, 0];
    for (let i = 0; i < n; i++) {
      const y = n === 1 ? 0 : 1 - 2 * (i + 0.5) / n, s = Math.sqrt(1 - y * y), a = i * 2.399963;
      out.push([o[0] + rad * s * Math.cos(a), o[1] + rad * y, o[2] + rad * s * Math.sin(a)]);
    }
    return out;
  }
  // A 3D force layout: a start on a Fibonacci sphere with the most connected nodes nearest the
  // middle, then `steps` rounds of repulsion between all nodes, springs along edges and a pull
  // to the middle, and overlaps pushed apart at the end. With `heights` (a number per node, or
  // null), each node is also pulled towards that height, so a direction can read top to bottom.
  // All pairs each round: 300 rounds up to 300 nodes, fewer above (90,000 / n, at least 60), so
  // a thousand nodes take about a third of the time. With `r` null the overlaps are left for the
  // caller. Returns [x, y, z] per node.
  function force(n, edges, r, opts) {
    const o = opts || {};
    const K = o.k || 34, STEPS = o.steps || (n > 300 ? Math.max(60, Math.round(90000 / n)) : 300), PULL = o.pull || 0.05;
    const deg = new Array(n).fill(0);
    for (const e of edges) { deg[e.a]++; deg[e.b]++; }
    const order = Array.from({ length: n }, (_, i) => i).sort((a, b) => deg[b] - deg[a] || a - b);
    // Well connected nodes push harder, so the hubs in the middle do not sit on each other.
    const mass = deg.map((d) => 1 + Math.sqrt(d) * (o.hubs || 0));
    const dirs = sphere(n, 1);
    const S = K * Math.cbrt(n) * 0.9;
    const x = new Float64Array(n), y = new Float64Array(n), z = new Float64Array(n);
    order.forEach((v, k) => {
      const d = S * Math.cbrt((k + 0.5) / n);
      x[v] = dirs[k][0] * d; y[v] = dirs[k][1] * d; z[v] = dirs[k][2] * d;
    });
    const dx = new Float64Array(n), dy = new Float64Array(n), dz = new Float64Array(n);
    for (let step = 0; step < STEPS; step++) {
      const t = K * 0.7 * (1 - step / STEPS) + 0.4;
      dx.fill(0); dy.fill(0); dz.fill(0);
      for (let i = 0; i < n; i++) {
        for (let j = i + 1; j < n; j++) {
          const ex = x[i] - x[j], ey = y[i] - y[j], ez = z[i] - z[j];
          const d2 = Math.max(1, ex * ex + ey * ey + ez * ez), f = K * K * mass[i] * mass[j] / d2;
          dx[i] += ex * f; dy[i] += ey * f; dz[i] += ez * f;
          dx[j] -= ex * f; dy[j] -= ey * f; dz[j] -= ez * f;
        }
      }
      for (const e of edges) {
        const ex = x[e.b] - x[e.a], ey = y[e.b] - y[e.a], ez = z[e.b] - z[e.a];
        const f = Math.max(1, Math.hypot(ex, ey, ez)) / K * (e.w || 1);
        dx[e.a] += ex * f; dy[e.a] += ey * f; dz[e.a] += ez * f;
        dx[e.b] -= ex * f; dy[e.b] -= ey * f; dz[e.b] -= ez * f;
      }
      for (let i = 0; i < n; i++) {
        dx[i] -= x[i] * PULL; dy[i] -= y[i] * PULL; dz[i] -= z[i] * PULL;
        const m = Math.hypot(dx[i], dy[i], dz[i]);
        if (m > 0) { const s = Math.min(m, t) / m; x[i] += dx[i] * s; y[i] += dy[i] * s; z[i] += dz[i] * s; }
        if (o.heights && o.heights[i] !== null) y[i] += (o.heights[i] - y[i]) * (o.lift || 0.3);
      }
    }
    const p = Array.from({ length: n }, (_, i) => [x[i], y[i], z[i]]);
    if (r) separate(p, r, o.gap === undefined ? 6 : o.gap);
    return p;
  }
  // Pushes spheres (centres p, radii r) apart until no two overlap.
  function separate(p, r, gap) {
    for (let it = 0; it < 40; it++) {
      let moved = false;
      for (let i = 0; i < p.length; i++) {
        for (let j = i + 1; j < p.length; j++) {
          const ex = p[j][0] - p[i][0], ey = p[j][1] - p[i][1], ez = p[j][2] - p[i][2];
          const d = Math.hypot(ex, ey, ez) || 0.01, need = r[i] + r[j] + gap;
          if (d < need) {
            const s = (need - d) / 2 / d;
            p[i][0] -= ex * s; p[i][1] -= ey * s; p[i][2] -= ez * s;
            p[j][0] += ex * s; p[j][1] += ey * s; p[j][2] += ez * s;
            moved = true;
          }
        }
      }
      if (!moved) return;
    }
  }
  // n points on a circle of radius `rad` in the plane y = `y`, starting at the front.
  function ring(n, rad, y) {
    return Array.from({ length: n }, (_, i) => {
      const a = Math.PI / 2 + 2 * Math.PI * i / Math.max(1, n);
      return [rad * Math.cos(a), y || 0, rad * Math.sin(a)];
    });
  }

  // ---- a view: one scene on the shared canvas ----
  // opts: {label, nodes, edges, groups, marks, loops, chart, labels, angle, fit, edgeMode,
  // stepChooses, edgeQuiet, stats, onChoice, onClear, onLost, onSlow, inset}. `onSlow(on)` hears when the
  // scene goes still because frames come too slowly, and when Turn undoes it. `inset()` gives the
  // CSS pixels at the top of the canvas that the page covers, which the fits keep clear. `onChoice(i)` hears every change of
  // the chosen node (-1: none). `fit` lists the nodes the opening view frames
  // (default all); `edgeQuiet` (0 to 1) draws unlit edges quieter; `stats` is handed back by
  // inspect(). `loops` are closed lines through [x, y, z] points (orbits); `chart: false`
  // leaves out the rings drawn under the scene.
  // `angle` [yaw, pitch] is where the opening flight ends, for scenes with a left and a right;
  // without it the flight keeps the angle of the scene before.
  // node: {x, y, z, r, color, bright, ring, label, sub, title, aria, rank, pin, near, quiet, dive,
  // choose, open}; `quiet` is not named for being lit; `pin` labels it whenever its label fits, outside the `labels` count; `near` only when
  // the camera is that close; `dive` flies that close before `open` runs; `ring` draws a ring.
  // edge: {a, b, w, kind: 'solid' | 'dashed' | 'dotted' | 'calm', color}
  // group: {x, y, z, r, color, label, hub, members}: `hub` is a node of size 0 at its middle that
  // stands for the group (its edges, its title, choose and open, hover); `members` are the nodes
  // lit with it.  mark: {x, y, z, text}
  function view(opts) {
    const r = renderer();
    if (!r) return null;
    if (r.owner) r.owner.destroy();
    const gl = r.gl, canvas = r.canvas, scene = ++SCENES;
    const C = {
      page: css('--page', '#0b0d0f'), text: css('--text', '#eef1f2'), secondary: css('--secondary', '#a3acb1'),
      muted: css('--muted', '#858e93'), card: css('--card', '#13171a'), border: css('--border', '#262c31'),
      link: css('--link', '#5b9cf0'), accent: css('--accent', '#f0a93a'), mono: css('--mono', 'monospace'),
    };
    const colors = new Map();
    const rgbOf = (c) => { let v = colors.get(c); if (!v) colors.set(c, v = rgb(c)); return v; };
    const nodes = opts.nodes, edges = opts.edges || [], groups = opts.groups || [], marks = opts.marks || [];
    const n = nodes.length, m = edges.length;
    const stop = new AbortController(), on = (t, ev, f, o) => t.addEventListener(ev, f, Object.assign({ signal: stop.signal }, o || {}));
    let raf = 0, visible = true, destroyed = false, started = false, lostTimer = 0, turnTimer = 0, pointer = null, pick = false;
    let flight = null, vel = { yaw: 0, pitch: 0 }, last = performance.now(), input = performance.now(), fade = 1, paused = PAUSED;
    let W = 1, H = 1, dpr = 1, V = null, P = null, VP = null;
    let markColor = C.accent;
    // A scene's own `edgeMode` (the map's 'focus') wins over the page's Lines choice.
    let hovered = -1, chosen = -1, edgeMode = opts.edgeMode || LINES || 'all', subset = null, lit = null, mix = 0, keyTip = false, tipAt = null;

    // DOM: the GL canvas, a text canvas over it, a live region for the keyboard.
    const text = document.createElement('canvas');
    text.className = 'g3d-text';
    text.setAttribute('aria-hidden', 'true');
    const live = document.createElement('p');
    live.className = 'g3d-live';
    live.setAttribute('aria-live', 'polite');
    const wrap = document.createElement('div');
    wrap.className = 'g3d-wrap';
    // A control that takes keys, not an image.
    canvas.setAttribute('role', 'application');
    canvas.setAttribute('aria-roledescription', '3D graph');
    canvas.setAttribute('aria-label', opts.label);
    wrap.append(canvas, text, live);
    const ctx = text.getContext('2d');

    // ---- scene data on the CPU, and its GL buffers ----
    // Per node: colour, size, brightness and a ring (0 or 1), all changeable after the build.
    const S = 6, pos = new Float32Array(n * 3), style = new Float32Array(n * S), state = new Float32Array(n);
    nodes.forEach((d, i) => {
      pos.set([d.x, d.y, d.z], i * 3);
      style.set(rgb(d.color).concat([d.r, d.bright === undefined ? 1 : d.bright, d.ring ? 1 : 0]), i * S);
    });
    // A group's hub is a node of size 0 at its middle: the group's edges end on it, and choosing
    // or hovering the group is choosing or hovering it.
    const hubOf = new Map();
    groups.forEach((g, k) => { if (g.hub !== undefined) hubOf.set(g.hub, k); });
    const gstate = new Float32Array(groups.length);
    const adj = Array.from({ length: n }, () => []);
    edges.forEach((e, k) => { adj[e.a].push(k); adj[e.b].push(k); });
    // The middle and the size of the scene, for the camera, the fog and the edges' bends.
    const box = [Infinity, Infinity, Infinity, -Infinity, -Infinity, -Infinity];
    const grow = (x, y, z, s) => { box[0] = Math.min(box[0], x - s); box[1] = Math.min(box[1], y - s); box[2] = Math.min(box[2], z - s);
      box[3] = Math.max(box[3], x + s); box[4] = Math.max(box[4], y + s); box[5] = Math.max(box[5], z + s); };
    nodes.forEach((d) => grow(d.x, d.y, d.z, d.r));
    groups.forEach((g) => grow(g.x, g.y, g.z, g.r));
    marks.forEach((k) => grow(k.x, k.y, k.z, 0));
    if (!n) grow(0, 0, 0, 10);
    const mid = [(box[0] + box[3]) / 2, (box[1] + box[4]) / 2, (box[2] + box[5]) / 2];
    let rad = 1;
    nodes.forEach((d) => { rad = Math.max(rad, Math.hypot(d.x - mid[0], d.y - mid[1], d.z - mid[2]) + d.r); });
    groups.forEach((g) => { rad = Math.max(rad, Math.hypot(g.x - mid[0], g.y - mid[1], g.z - mid[2]) + g.r); });
    marks.forEach((k) => { rad = Math.max(rad, Math.hypot(k.x - mid[0], k.y - mid[1], k.z - mid[2]) + 20); });
    const radii = nodes.map((d) => d.r).filter((x) => x > 0).sort((a, b) => a - b);
    const unit = radii.length ? radii[radii.length >> 1] : 6;
    // `calm`: a solid line with no pulses, drawn quieter, for links that give context only.
    const KIND = { solid: 0, dashed: 1, dotted: 2, calm: 3 };
    const edgeColor = { solid: rgb('#8ea5bf'), dashed: rgb(C.accent), dotted: rgb(C.muted), calm: rgb('#8ea5bf') };
    // Mutual pairs bend apart: whether an edge's reverse exists is found once, by numeric key.
    const mutual = new Uint8Array(m);
    const pairs = new Set();
    for (const e of edges) pairs.add(e.a * n + e.b);
    edges.forEach((e, k) => { if (pairs.has(e.b * n + e.a)) mutual[k] = 1; });
    pairs.clear();
    // Per edge 16 floats: its ends, its bend, the radii it stops at, width, kind and colour. A row
    // depends on the sizes of its two nodes, so a restyle that resizes nodes writes only theirs.
    const edgeRows = new Float32Array(m * 16);
    function edgeRow(k) {
      const e = edges[k], a = e.a * 3, b = e.b * 3, o = k * 16, out = edgeRows;
      const ax = pos[a], ay = pos[a + 1], az = pos[a + 2], bx = pos[b], by = pos[b + 1], bz = pos[b + 2];
      const ex = bx - ax, ey = by - ay, ez = bz - az, len = Math.hypot(ex, ey, ez) || 1;
      // Other edges bow a little away from the middle, like routes on a globe.
      let ox = (ax + bx) / 2 - mid[0], oy = (ay + by) / 2 - mid[1], oz = (az + bz) / 2 - mid[2];
      const along = (ox * ex + oy * ey + oz * ez) / len;
      ox -= ex / len * along; oy -= ey / len * along; oz -= ez / len * along;
      let ol = Math.hypot(ox, oy, oz);
      if (ol < 1e-3 || mutual[k]) {
        // Perpendicular to the edge and to the vertical, flipped for the pair's second edge.
        ox = -ez; oy = 0; oz = ex; ol = Math.hypot(ox, oz);
        if (ol < 1e-3) { ox = 1; oz = 0; ol = 1; }
        if (mutual[k] && e.a > e.b) { ox = -ox; oz = -oz; }
      }
      const bend = len * (mutual[k] ? 0.16 : 0.08) / ol;
      const col = e.color ? rgbOf(e.color) : edgeColor[e.kind || 'solid'];
      out[o] = ax; out[o + 1] = ay; out[o + 2] = az; out[o + 3] = bx; out[o + 4] = by; out[o + 5] = bz;
      out[o + 6] = ox * bend; out[o + 7] = oy * bend; out[o + 8] = oz * bend;
      out[o + 9] = e.ra === undefined ? style[e.a * S + 3] * 1.02 : e.ra;
      out[o + 10] = e.rb === undefined ? style[e.b * S + 3] * 1.02 + 1 : e.rb;
      out[o + 11] = e.w || 1; out[o + 12] = KIND[e.kind || 'solid'] || 0;
      out[o + 13] = col[0]; out[o + 14] = col[1]; out[o + 15] = col[2];
    }
    function edgeData() {
      for (let k = 0; k < m; k++) edgeRow(k);
      return edgeRows;
    }
    // The chart: four rings and twelve spokes on a plane under the scene; then the scene's loops.
    // Sized to where most of the scene stands, not to its farthest node.
    const spread = nodes.filter((d) => d.r > 0).map((d) => Math.hypot(d.x - mid[0], d.z - mid[2]) + d.r).sort((a, b) => a - b);
    const chartY = box[1] - rad * 0.06, chartR = Math.max(rad * 0.3, Math.min(rad, (spread[Math.floor(spread.length * 0.8)] || rad) * 0.95));
    function gridData() {
      const out = [], y = chartY, R = chartR;
      const at = (r, a) => [mid[0] + r * Math.cos(a), y, mid[2] + r * Math.sin(a)];
      for (let k = 1; k <= 4; k++) {
        const r = R * k / 4, alpha = k === 4 ? 0.16 : 0.09;
        for (let j = 0; j < 128; j++) out.push(...at(r, j / 128 * 2 * Math.PI), alpha, ...at(r, (j + 1) / 128 * 2 * Math.PI), alpha);
      }
      for (let j = 0; j < 12; j++) out.push(...at(R / 4, j / 12 * 2 * Math.PI), 0.07, ...at(R, j / 12 * 2 * Math.PI), 0.05);
      if (opts.chart === false) out.length = 0;
      for (const loop of opts.loops || []) {
        for (let j = 0; j < loop.length; j++) out.push(...loop[j], 0.2, ...loop[(j + 1) % loop.length], 0.2);
      }
      return new Float32Array(out);
    }
    const estate = new Float32Array(m);
    let B = null;
    function upload() {
      const buf = (arr, usage) => buffer(gl, arr, usage);
      const attr = (loc, b, size, stride, off, div) => {
        gl.bindBuffer(gl.ARRAY_BUFFER, b); gl.enableVertexAttribArray(loc);
        gl.vertexAttribPointer(loc, size, gl.FLOAT, false, stride, off); gl.vertexAttribDivisor(loc, div);
      };
      const grid = gridData();
      B = { pos: buf(pos, gl.STATIC_DRAW), style: buf(style, gl.DYNAMIC_DRAW), state: buf(state, gl.DYNAMIC_DRAW), grid: buf(grid, gl.STATIC_DRAW), gridCount: grid.length / 4 };
      B.vgrid = make(gl, 'vao'); gl.bindVertexArray(B.vgrid);
      attr(0, B.grid, 4, 0, 0, 0);
      B.vnode = make(gl, 'vao'); gl.bindVertexArray(B.vnode);
      attr(0, r.quad, 2, 0, 0, 0); attr(1, B.pos, 3, 0, 0, 1); attr(2, B.style, 4, S * 4, 0, 1); attr(3, B.style, 2, S * 4, 16, 1); attr(4, B.state, 1, 0, 0, 1);
      if (m) {
        B.edge = buf(edgeData(), gl.DYNAMIC_DRAW); B.estate = buf(estate, gl.DYNAMIC_DRAW);
        B.vedge = make(gl, 'vao'); gl.bindVertexArray(B.vedge);
        attr(0, r.strip, 2, 0, 0, 0); attr(1, B.edge, 3, 64, 0, 1); attr(2, B.edge, 3, 64, 12, 1); attr(3, B.edge, 3, 64, 24, 1);
        attr(4, B.edge, 4, 64, 36, 1); attr(5, B.edge, 3, 64, 52, 1); attr(6, B.estate, 1, 0, 0, 1);
      }
      if (groups.length) {
        const g = new Float32Array(groups.length * 7);
        groups.forEach((x, i) => g.set([x.x, x.y, x.z, x.r].concat(rgb(x.color || C.muted)), i * 7));
        B.group = buf(g, gl.STATIC_DRAW); B.gstate = buf(gstate, gl.DYNAMIC_DRAW);
        B.vgroup = make(gl, 'vao'); gl.bindVertexArray(B.vgroup);
        attr(0, r.quad, 2, 0, 0, 0); attr(1, B.group, 4, 28, 0, 1); attr(2, B.group, 3, 28, 16, 1); attr(3, B.gstate, 1, 0, 0, 1);
      }
      gl.bindVertexArray(null);
    }
    function release() {
      if (!B) return;
      if (!r.lost) free(gl, [B.grid, B.vgrid, B.pos, B.style, B.state, B.vnode, B.edge, B.estate, B.vedge, B.group, B.gstate, B.vgroup]);
      B = null;
    }
    upload();

    // ---- highlight: the hovered node, else the chosen one, its neighbours and its edges ----
    const always = edges.map((e) => !!e.always);
    function relight() {
      const f = hovered >= 0 ? hovered : chosen;
      state.fill(0);
      gstate.fill(0);
      for (let k = 0; k < m; k++) estate[k] = edgeMode === 'all' || always[k] ? 1 : 0;
      if (subset) for (const k of subset) estate[k] = Math.max(estate[k], subset.lit ? 3 : 1);
      if (lit) for (const i of lit) state[i] = 1;
      if (f >= 0) {
        for (const k of adj[f]) { estate[k] = 2; state[edges[k].a] = 1; state[edges[k].b] = 1; }
        state[f] = 2;
        if (chosen >= 0) state[chosen] = 2;
      }
      // A lit hub lights its group; the focused group lights its members too.
      for (const [hub, k] of hubOf) {
        if (state[hub] < 0.5) continue;
        gstate[k] = state[hub];
        if (state[hub] > 1.5) for (const i of groups[k].members || []) state[i] = Math.max(state[i], 1);
      }
      if (r.lost || !B) return;
      gl.bindBuffer(gl.ARRAY_BUFFER, B.state); gl.bufferSubData(gl.ARRAY_BUFFER, 0, state);
      if (m) { gl.bindBuffer(gl.ARRAY_BUFFER, B.estate); gl.bufferSubData(gl.ARRAY_BUFFER, 0, estate); }
      if (B.gstate) { gl.bindBuffer(gl.ARRAY_BUFFER, B.gstate); gl.bufferSubData(gl.ARRAY_BUFFER, 0, gstate); }
      wake();
    }
    relight();
    const focusOn = () => hovered >= 0 || chosen >= 0 || !!(lit && lit.length) || !!(subset && subset.lit);
    const edgesShown = () => { for (let k = 0; k < m; k++) if (estate[k] > 0.5) return true; return false; };

    // ---- camera ----
    // The distance at which the whole scene fits the canvas, seen from the angle (yaw, pitch).
    // What the opening view and Fit frame: `opts.fit` (node indices) or every node, the groups
    // and the marks; the chart under the scene may be cut by the canvas edge.
    const framed = (opts.fit || nodes.map((d, i) => i)).filter((i) => nodes[i].r > 0).map((i) => [nodes[i].x, nodes[i].y, nodes[i].z, nodes[i].r])
      .concat(opts.fit ? [] : groups.map((g) => [g.x, g.y, g.z, g.r]), opts.fit ? [] : marks.map((k) => [k.x, k.y, k.z, 0]));
    if (!framed.length) framed.push([mid[0], mid[1], mid[2], 10]);
    // The camera (target and distance) at which the framed points fill the canvas seen from
    // (yaw, pitch), less a margin for labels and what the page lays over the top (`inset`): the
    // projected extent is centred in what is left, not the box. In view units, the extent may
    // reach `up` above the middle of the canvas and `down` below it.
    function fitView(yaw, pitch) {
      const cy = Math.cos(yaw), sy = Math.sin(yaw), sp = Math.sin(pitch), cp = Math.cos(pitch);
      const top = opts.inset ? Math.min(opts.inset(), H / 2) : 0;
      const tx = TAN * W / H * Math.max(0.3, 1 - 2 * 70 / W), down = TAN * Math.max(0.3, 1 - 2 * 28 / H);
      const up = Math.max(0.3 * TAN, down - 2 * TAN * top / H), ym = (up - down) / 2;
      const pts = framed.map(([x, y, z, s]) => {
        const qx = x - mid[0], qy = y - mid[1], qz = z - mid[2];
        return [cy * qx - sy * qz, -sp * sy * qx + cp * qy - sp * cy * qz, cp * sy * qx + sp * qy + cp * cy * qz, s];
      });
      let a = 0, b = 0, d = 10;
      for (let it = 0; it < 4; it++) {
        d = 10;
        for (const [px, py, pz, s] of pts) d = Math.max(d, (Math.abs(px - a) + s) / tx + pz + s, (py - b + s) / up + pz + s, (b - py + s) / down + pz + s);
        let x0 = Infinity, x1 = -Infinity, y0 = Infinity, y1 = -Infinity;
        for (const [px, py, pz, s] of pts) {
          const k = 1 / Math.max(1e-3, d - pz);
          x0 = Math.min(x0, (px - a - s) * k); x1 = Math.max(x1, (px - a + s) * k);
          y0 = Math.min(y0, (py - b - s) * k); y1 = Math.max(y1, (py - b + s) * k);
        }
        a += (x0 + x1) / 2 * d; b += ((y0 + y1) / 2 - ym) * d;
      }
      const t = [mid[0] + cy * a - sp * sy * b, mid[1] + cp * b, mid[2] - sy * a - sp * cy * b];
      return { t: t, d: d * 1.02 };
    }
    const cam = { t: mid.slice(), d: 100, yaw: 0.5, pitch: 0.32 };
    function flyTo(to, ms) {
      // Without a flight the camera ends where the flight would: the target moves, the distance
      // and the angles change only when given.
      if (still() || !ms) {
        cam.t = (to.t || cam.t).slice();
        cam.d = to.d || cam.d;
        if (to.yaw !== undefined) cam.yaw = to.yaw;
        if (to.pitch !== undefined) cam.pitch = to.pitch;
        flight = null;
        wake();
        return;
      }
      const from = { t: cam.t.slice(), d: cam.d, yaw: cam.yaw, pitch: cam.pitch };
      let dy = (to.yaw === undefined ? cam.yaw : to.yaw) - cam.yaw;
      dy = Math.atan2(Math.sin(dy), Math.cos(dy));
      flight = { from: from, to: { t: to.t || cam.t.slice(), d: to.d || cam.d, yaw: cam.yaw + dy, pitch: to.pitch === undefined ? cam.pitch : to.pitch },
        start: performance.now(), ms: ms };
      wake();
    }
    const fit = (ms) => { fitted = true; flyTo(fitView(cam.yaw, cam.pitch), ms === undefined ? 450 : ms); };
    function eye() {
      const cp = Math.cos(cam.pitch);
      return [cam.t[0] + cam.d * cp * Math.sin(cam.yaw), cam.t[1] + cam.d * Math.sin(cam.pitch), cam.t[2] + cam.d * cp * Math.cos(cam.yaw)];
    }
    function matrices() {
      V = lookAt(eye(), cam.t);
      const near = Math.max(0.5, cam.d * 0.02), far = cam.d + rad * 3 + 10;
      P = perspective(W / H, near, far);
      VP = mul(P, V);
    }
    // A point's screen position in CSS pixels and its depth; null behind the camera.
    function project(x, y, z) {
      const cx = VP[0] * x + VP[4] * y + VP[8] * z + VP[12], cy = VP[1] * x + VP[5] * y + VP[9] * z + VP[13];
      const w = VP[3] * x + VP[7] * y + VP[11] * z + VP[15];
      if (w <= 0.01) return null;
      return [(cx / w * 0.5 + 0.5) * W, (0.5 - cy / w * 0.5) * H, w];
    }
    const pxPerUnit = (w) => H / 2 / TAN / w;
    const toView = (x, y, z) => [0, 1, 2].map((k) => V[k] * x + V[4 + k] * y + V[8 + k] * z + V[12 + k]);
    // The angular size (radius over distance) of a group whose shell, as drawn, holds the canvas
    // point (x, y), else Infinity: the ray through the point passes within its radius of its
    // centre, in front of the eye (the shell's outline is the sphere's true outline).
    function shellAt(g, x, y) {
      const c = toView(g.x, g.y, g.z), X = (2 * x / W - 1) * TAN * W / H, Y = (1 - 2 * y / H) * TAN;
      const along = c[0] * X + c[1] * Y - c[2], D2 = c[0] * c[0] + c[1] * c[1] + c[2] * c[2];
      return along > 0 && D2 - along * along / (X * X + Y * Y + 1) <= g.r * g.r ? g.r / Math.sqrt(D2) : Infinity;
    }
    // The shell's outline as the shader draws it (the rim of its disc), `k` points on the canvas;
    // null when part of it is behind the eye. For inspect().
    function shellRim(g, k) {
      const c = toView(g.x, g.y, g.z), D = Math.max(Math.hypot(c[0], c[1], c[2]), 1e-6), n = c.map((q) => q / D);
      const l = Math.hypot(n[2], n[0]), u = l < 1e-4 ? [1, 0, 0] : [n[2] / l, 0, -n[0] / l];
      const v = [n[1] * u[2] - n[2] * u[1], n[2] * u[0] - n[0] * u[2], n[0] * u[1] - n[1] * u[0]];
      const t = D * Math.min(g.r / Math.sqrt(Math.max(D * D - g.r * g.r, 1e-6)), 4), out = [];
      for (let j = 0; j < k; j++) {
        const a = j / k * 2 * Math.PI, q = [0, 1, 2].map((m) => c[m] + (Math.cos(a) * u[m] + Math.sin(a) * v[m]) * t);
        if (q[2] > -1e-3) return null;
        out.push([(P[0] * q[0] / -q[2] * 0.5 + 0.5) * W, (0.5 - P[5] * q[1] / -q[2] * 0.5) * H]);
      }
      return out;
    }
    const fogNear = () => cam.d - rad * 0.35, fogFar = () => cam.d + rad * 1.5;
    const fogAt = (z) => { const f = clamp((z - fogNear()) / (fogFar() - fogNear()), 0, 1); return f * f * (3 - 2 * f); };

    // The opening flight, once the canvas has its size: from the last scene's angle, close in,
    // out to the whole scene; the first scene of the page comes in from afar.
    function opening() {
      fitted = true;
      const want = opts.angle || (LAST ? [LAST.yaw, clamp(LAST.pitch, 0.12, 0.42)] : [0.5, 0.26]);
      const yaw = want[0], pitch = want[1], v = fitView(yaw, pitch);
      if (still()) { Object.assign(cam, { t: v.t, d: v.d, yaw: yaw, pitch: pitch }); return; }
      fade = 0;
      if (LAST) Object.assign(cam, { t: v.t.slice(), d: v.d * 0.3, yaw: LAST.yaw - 0.6, pitch: LAST.pitch });
      else Object.assign(cam, { t: v.t.slice(), d: v.d * 2.2, yaw: yaw + 0.8, pitch: 0.6 });
      flyTo({ t: v.t, d: v.d, yaw: yaw, pitch: pitch }, LAST ? 650 : 900);
    }

    // ---- the frame ----
    const turning = () => !paused && !still() && !flight && performance.now() - input > 5000;
    function wake() { if (!raf && !destroyed && !r.lost) raf = requestAnimationFrame(frame); }
    // The box's size as the ResizeObserver last gave it, so a frame after a change to the page
    // (the lists) does not force a layout; read from the box only before the first report.
    let box0 = null;
    // Returns whether the box changed size.
    function size() {
      const w = Math.max(1, box0 ? box0[0] : wrap.clientWidth), h = Math.max(1, box0 ? box0[1] : wrap.clientHeight);
      dpr = Math.min(2, window.devicePixelRatio || 1);
      if (w === W && h === H && canvas.width === Math.round(w * dpr)) return false;
      const boxed = w !== W || h !== H;
      W = w; H = h;
      canvas.width = text.width = Math.round(w * dpr);
      canvas.height = text.height = Math.round(h * dpr);
      return boxed;
    }
    // While the camera is where the last fit put it (or on its way there), a box that changes
    // size is fitted again; any input on the canvas or a choice that moves the camera ends that.
    let fitted = false;
    function refit() {
      const v = fitView(flight ? flight.to.yaw : cam.yaw, flight ? flight.to.pitch : cam.pitch);
      if (flight) { flight.to.t = v.t; flight.to.d = v.d; } else { cam.t = v.t; cam.d = v.d; }
    }
    // When the loop runs frame after frame and they keep coming more than 100 ms apart for two
    // seconds (a software renderer, a weak GPU), the scene goes still: no turn, no pulses, no
    // flights, drawn only when something changes; `onSlow(true)` tells the page. Turn undoes it.
    let chained = false, slowSince = 0;
    function slowFrames(now, gap) {
      if (!chained || SLOW) return;
      if (gap <= 100) { slowSince = 0; return; }
      if (!slowSince) { slowSince = now; return; }
      if (now - slowSince < 2000) return;
      SLOW = true;
      paused = PAUSED = true;
      showPause();
      flight = null;
      fade = 1;
      vel = { yaw: 0, pitch: 0 };
      if (opts.onSlow) opts.onSlow(true);
    }
    function frame(now) {
      raf = 0;
      if (destroyed) return;
      if (!canvas.isConnected) { destroy(); return; }
      slowFrames(now, now - last);
      const dt = Math.min(0.1, (now - last) / 1000);
      last = now;
      if (size() && started && fitted) refit();
      if (!started) { started = true; opening(); }
      let moving = false;
      if (flight) {
        const k = clamp((now - flight.start) / flight.ms, 0, 1), e = ease(k), a = flight.from, b = flight.to;
        cam.t = [0, 1, 2].map((i) => a.t[i] + (b.t[i] - a.t[i]) * e);
        cam.d = a.d * Math.pow(b.d / a.d, e);
        cam.yaw = a.yaw + (b.yaw - a.yaw) * e;
        cam.pitch = a.pitch + (b.pitch - a.pitch) * e;
        if (k >= 1) flight = null;
        moving = true;
      }
      if (fade < 1) { fade = still() ? 1 : Math.min(1, fade + dt / 0.45); moving = true; }
      if (Math.abs(vel.yaw) + Math.abs(vel.pitch) > 1e-4) {
        cam.yaw += vel.yaw * dt; cam.pitch = clamp(cam.pitch + vel.pitch * dt, -1.45, 1.45);
        const k = Math.exp(-dt * 4);
        vel.yaw *= k; vel.pitch *= k;
        moving = true;
      }
      if (turning()) { cam.yaw += dt * 0.07; moving = true; }
      const want = focusOn() ? 1 : 0;
      if (mix !== want) { mix = still() ? want : want > mix ? Math.min(want, mix + dt / 0.18) : Math.max(want, mix - dt / 0.18); moving = true; }
      matrices();
      if (pick && pointer) { pick = false; setHover(hit(pointer.x, pointer.y)); }
      // Pause stops the pulses as well as the turn.
      const pulses = !still() && !paused && m > 0 && edgesShown();
      draw(now / 1000, pulses);
      labels();
      chained = (moving || pulses) && visible && !document.hidden;
      if (chained) wake();
      else if (!paused && !still() && !turnTimer) {
        // The slow turn starts after five seconds without input.
        const left = 5000 - (performance.now() - input);
        if (left > 0) turnTimer = setTimeout(() => { turnTimer = 0; wake(); }, left + 20);
      }
      LAST = { yaw: cam.yaw, pitch: cam.pitch };
    }
    function draw(time, pulses) {
      gl.viewport(0, 0, canvas.width, canvas.height);
      gl.clearColor(0, 0, 0, 1);
      gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
      const bg = rgb(C.page), use = (p) => { gl.useProgram(p.p); return p.u; };
      const common = (u) => {
        if (u.uView) gl.uniformMatrix4fv(u.uView, false, V);
        if (u.uProj) gl.uniformMatrix4fv(u.uProj, false, P);
        if (u.uFog) gl.uniform2f(u.uFog, fogNear(), fogFar());
        if (u.uBg) gl.uniform3fv(u.uBg, bg);
        if (u.uFade) gl.uniform1f(u.uFade, fade);
        if (u.uMix) gl.uniform1f(u.uMix, mix);
      };
      gl.disable(gl.DEPTH_TEST);
      gl.disable(gl.BLEND);
      let u = use(r.prog.bg);
      gl.uniform3fv(u.uBg, bg);
      gl.uniform3f(u.uGlow, bg[0] + 0.035, bg[1] + 0.05, bg[2] + 0.07);
      gl.uniform1f(u.uAspect, W / H);
      gl.bindVertexArray(r.vbg);
      gl.drawArrays(gl.TRIANGLES, 0, 3);
      gl.enable(gl.BLEND);
      gl.blendFunc(gl.ONE, gl.ONE);
      u = use(r.prog.star); common(u);
      gl.uniform1f(u.uDpr, dpr);
      gl.bindVertexArray(r.vstar);
      gl.drawArrays(gl.POINTS, 0, r.starCount);
      if (n) {
        gl.enable(gl.DEPTH_TEST);
        gl.depthMask(true);
        gl.disable(gl.BLEND);
        u = use(r.prog.node); common(u);
        gl.uniform1f(u.uHalo, 0);
        gl.uniform3fv(u.uRing, rgb(C.accent));
        gl.bindVertexArray(B.vnode);
        gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, n);
      }
      gl.enable(gl.BLEND);
      gl.depthMask(false);
      if (B.gridCount) {
        gl.enable(gl.DEPTH_TEST);
        gl.blendFunc(gl.ONE, gl.ONE);
        u = use(r.prog.grid); common(u);
        gl.uniform3fv(u.uCol, rgb('#7d93ab'));
        gl.bindVertexArray(B.vgrid);
        gl.drawArrays(gl.LINES, 0, B.gridCount);
      }
      if (m) {
        gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
        u = use(r.prog.edge); common(u);
        gl.uniformMatrix4fv(u.uVP, false, VP);
        gl.uniform2f(u.uViewport, canvas.width, canvas.height);
        gl.uniform1f(u.uN, SEGMENTS);
        gl.uniform1f(u.uDpr, dpr);
        gl.uniform1f(u.uTan, TAN);
        gl.uniform1f(u.uTime, time % 1000);
        gl.uniform1f(u.uUnit, unit);
        gl.uniform1f(u.uPulse, pulses ? 1 : 0);
        gl.uniform1f(u.uQuiet, opts.edgeQuiet || 0);
        gl.uniform3fv(u.uLit, rgb(C.link));
        gl.uniform3fv(u.uMark, rgb(markColor));
        gl.bindVertexArray(B.vedge);
        gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, (SEGMENTS + 2) * 2, m);
      }
      gl.blendFunc(gl.ONE, gl.ONE);
      if (groups.length) {
        u = use(r.prog.shell); common(u);
        gl.bindVertexArray(B.vgroup);
        gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, groups.length);
      }
      if (n) {
        u = use(r.prog.halo); common(u);
        gl.uniform1f(u.uHalo, 1);
        gl.bindVertexArray(B.vnode);
        gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, n);
      }
      gl.depthMask(true);
      gl.bindVertexArray(null);
    }

    // ---- picking, on the CPU from the projected centres ----
    // A label first (the last drawn is on top), then the nearest node under the pointer, then
    // the innermost group around it (as its hub).
    let labelHits = [];
    function hit(x, y) {
      for (let k = labelHits.length - 1; k >= 0; k--) {
        const [b, i] = labelHits[k];
        if (x >= b[0] && x <= b[2] && y >= b[1] && y <= b[3]) return i;
      }
      let best = -1, depth = Infinity;
      for (let i = 0; i < n; i++) {
        const s = style[i * S + 3];
        if (s <= 0 || !nodes[i].title) continue;
        const p = project(pos[i * 3], pos[i * 3 + 1], pos[i * 3 + 2]);
        if (!p) continue;
        const pr = Math.max(5, s * pxPerUnit(p[2]) + 2);
        const dx = p[0] - x, dy = p[1] - y;
        if (dx * dx + dy * dy <= pr * pr && p[2] < depth) { depth = p[2]; best = i; }
      }
      if (best >= 0) return best;
      let size = Infinity;
      groups.forEach((g) => {
        if (g.hub === undefined || !nodes[g.hub].title) return;
        const s = shellAt(g, x, y);
        if (s < size) { size = s; best = g.hub; }
      });
      return best;
    }
    function setHover(i) {
      if (i === hovered) return;
      hovered = i;
      canvas.classList.toggle('over', i >= 0 && !!(nodes[i].choose || nodes[i].open));
      relight();
    }

    // ---- labels, the tooltip, the marks ----
    const rank = (i) => (nodes[i].rank === undefined ? 1e9 : nodes[i].rank);
    const byRank = Array.from({ length: n }, (_, i) => i).sort((a, b) => rank(a) - rank(b) || a - b);
    const order = byRank.filter((i) => nodes[i].label).sort((a, b) => (nodes[b].pin ? 1 : 0) - (nodes[a].pin ? 1 : 0));
    const limit = opts.labels === undefined ? Infinity : opts.labels;
    const groupOrder = groups.map((g, k) => k).sort((a, b) => groups[b].r - groups[a].r || a - b);
    function labels() {
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, W, H);
      ctx.globalAlpha = fade;
      const placed = [];
      labelHits = [];
      const clear = (b) => !placed.some((q) => b[0] < q[2] && q[0] < b[2] && b[1] < q[3] && q[1] < b[3]);
      const eye0 = eye();
      ctx.lineJoin = 'round';
      ctx.textBaseline = 'alphabetic';
      for (const k of marks) {
        const p = project(k.x, k.y, k.z);
        if (!p) continue;
        ctx.font = '10px ' + C.mono;
        const text = k.text.toUpperCase(), w = ctx.measureText(text).width, x = clamp(p[0], w / 2 + 6, W - w / 2 - 6);
        const b = [x - w / 2 - 3, p[1] - 11, x + w / 2 + 3, p[1] + 4];
        ctx.globalAlpha = fade * (1 - fogAt(p[2]) * 0.6) * (focusOn() ? 0.5 : 1);
        ctx.fillStyle = C.muted;
        ctx.textAlign = 'center';
        ctx.fillText(text, x, p[1]);
        placed.push(b);
      }
      // Group names above their shells, largest first, in the group's colour; a group with a hub
      // is named while the name fits (the focused one first and always), and its name chooses it.
      const focusFirst = groupOrder.slice().sort((a, b) => (gstate[b] > 1.5 ? 1 : 0) - (gstate[a] > 1.5 ? 1 : 0));
      for (const k of focusFirst) {
        const g = groups[k];
        if (!g.label) continue;
        const p = project(g.x, g.y + g.r, g.z);
        if (!p) continue;
        const st = gstate[k], big = g.hub !== undefined;
        ctx.font = (st > 1.5 ? '600 ' : '') + (big ? 12 : 10) + 'px ' + C.mono;
        const w = ctx.measureText(g.label).width, b = [p[0] - w / 2 - 3, p[1] - 17, p[0] + w / 2 + 3, p[1] - 1];
        if (big && st < 1.5 && !clear(b)) continue;
        ctx.globalAlpha = fade * (1 - fogAt(p[2]) * 0.5) * (focusOn() && st < 0.5 ? 0.35 : 1);
        ctx.strokeStyle = C.page;
        ctx.lineWidth = 3.5;
        ctx.strokeText(g.label, p[0], p[1] - 5);
        ctx.fillStyle = st > 1.5 ? C.text : big ? (g.color || C.secondary) : C.secondary;
        ctx.fillText(g.label, p[0], p[1] - 5);
        placed.push(b);
        if (big) labelHits.push([b, g.hub]);
      }
      ctx.textAlign = 'left';
      const isLit = (i) => state[i] > 0.5;
      const one = (i, always) => {
        const d = nodes[i], s = style[i * S + 3];
        if (s <= 0) return;
        // A label kept for when the camera is near (inside or by its group).
        if (d.near && !always && Math.hypot(eye0[0] - pos[i * 3], eye0[1] - pos[i * 3 + 1], eye0[2] - pos[i * 3 + 2]) > d.near) return;
        const p = project(pos[i * 3], pos[i * 3 + 1], pos[i * 3 + 2]);
        if (!p || p[0] < -50 || p[0] > W + 50 || p[1] < -20 || p[1] > H + 20) return;
        const fog = fogAt(p[2]);
        const size = clamp(12.5 * cam.d / p[2], 9, 14);
        if (!always && size < 9.5 && fog > 0.7) return;
        const strong = state[i] > 1.5;
        ctx.font = (strong ? '600 ' : '') + size.toFixed(1) + 'px ' + C.mono;
        const sub = d.sub && (strong || always || size >= 11) ? d.sub : null;
        let w = ctx.measureText(d.label).width;
        const pr = s * pxPerUnit(p[2]);
        if (sub) { const f = ctx.font; ctx.font = (size * 0.82).toFixed(1) + 'px ' + C.mono; w = Math.max(w, ctx.measureText(sub).width); ctx.font = f; }
        const h = sub ? size * 2.2 : size;
        const spots = [[p[0] + pr + 5, p[1] + size * 0.35], [p[0] - pr - 5 - w, p[1] + size * 0.35], [p[0] - w / 2, p[1] - pr - 5], [p[0] - w / 2, p[1] + pr + size + 3]];
        let at = null;
        for (const [x, y] of spots) {
          const b = [x - 2, y - size, x + w + 2, y - size + h + 3];
          if (b[0] >= 2 && b[2] <= W - 2 && b[1] >= 2 && b[3] <= H - 2 && clear(b)) { at = [x, y, b]; break; }
        }
        if (!at) { if (!always) return; at = [spots[0][0], spots[0][1], [0, 0, 0, 0]]; }
        placed.push(at[2]);
        if (d.choose || d.open) labelHits.push([at[2], i]);
        const dim = focusOn() && !isLit(i) ? 0.25 : 1;
        ctx.globalAlpha = fade * dim * (strong ? 1 : 1 - fog * 0.75);
        ctx.strokeStyle = C.page;
        ctx.lineWidth = 3.5;
        ctx.strokeText(d.label, at[0], at[1]);
        ctx.fillStyle = strong ? C.text : C.secondary;
        ctx.fillText(d.label, at[0], at[1]);
        if (sub) {
          ctx.font = (size * 0.82).toFixed(1) + 'px ' + C.mono;
          ctx.strokeText(sub, at[0], at[1] + size * 1.15);
          ctx.fillStyle = C.muted;
          ctx.fillText(sub, at[0], at[1] + size * 1.15);
        }
      };
      if (hovered >= 0) one(hovered, true);
      if (chosen >= 0 && chosen !== hovered) one(chosen, true);
      let count = 0;
      for (const i of order) {
        const pin = nodes[i].pin, shown = isLit(i) && !nodes[i].quiet;
        if (i === hovered || i === chosen || (count >= limit && !shown && !pin)) continue;
        const before = placed.length;
        one(i, false);
        if (placed.length > before && !shown && !pin) count++;
      }
      tip();
      ctx.globalAlpha = 1;
    }
    // The tooltip: the node's exact figures, by the pointer or beside the keyboard's node.
    function tip() {
      const i = hovered >= 0 ? hovered : keyTip ? chosen : -1;
      if (i < 0 || !nodes[i].title) return;
      const lines = String(nodes[i].title).split('\n');
      ctx.globalAlpha = 1;
      ctx.font = '11px ' + C.mono;
      const lh = 15, w = Math.max(...lines.map((l) => ctx.measureText(l).width)) + 20, h = lines.length * lh + 12;
      let x, y;
      if (hovered >= 0 && tipAt) { x = tipAt.x + 16; y = tipAt.y + 18; } else {
        const p = project(pos[i * 3], pos[i * 3 + 1], pos[i * 3 + 2]);
        if (!p) return;
        x = p[0] + 18; y = p[1] + 18;
      }
      if (x + w > W - 6) x = Math.max(6, x - w - 30);
      if (y + h > H - 48) y = Math.max(6, y - h - 30);
      ctx.fillStyle = C.card;
      ctx.strokeStyle = C.border;
      ctx.lineWidth = 1;
      ctx.fillRect(x, y, w, h);
      ctx.strokeRect(x + 0.5, y + 0.5, w - 1, h - 1);
      ctx.fillStyle = C.accent;
      ctx.fillRect(x, y, 2, h);
      lines.forEach((l, k) => {
        ctx.font = (k ? '' : '600 ') + '11px ' + C.mono;
        ctx.fillStyle = k ? C.secondary : C.text;
        ctx.fillText(l, x + 10, y + 6 + lh * (k + 1) - 4);
      });
    }

    // ---- input ----
    const touches = new Map();
    let drag = null, moved = false;
    const touched = () => { input = performance.now(); fitted = false; if (turnTimer) { clearTimeout(turnTimer); turnTimer = 0; } };
    const local = (e) => { const b = canvas.getBoundingClientRect(); return { x: e.clientX - b.left, y: e.clientY - b.top }; };
    function pan(dx, dy) {
      const s = 2 * cam.d * TAN / H, cy = Math.cos(cam.yaw), sy = Math.sin(cam.yaw), sp = Math.sin(cam.pitch), cp = Math.cos(cam.pitch);
      // The camera's right and up vectors.
      const rx = cy, rz = -sy, ux = -sp * sy, uy = cp, uz = -sp * cy;
      cam.t[0] -= (rx * dx - ux * dy) * s; cam.t[1] -= (-uy * dy) * s; cam.t[2] -= (rz * dx - uz * dy) * s;
    }
    function zoom(f, x, y) {
      const nd = clamp(cam.d * f, rad * 0.05, rad * 12);
      if (x !== undefined) {
        // Towards the point under the pointer on the plane through the target.
        const nx = (x / W) * 2 - 1, ny = 1 - (y / H) * 2, hh = cam.d * TAN, hw = hh * W / H;
        const k = 1 - nd / cam.d;
        pan(-nx * hw * k / (2 * cam.d * TAN / H), ny * hh * k / (2 * cam.d * TAN / H));
      }
      cam.d = nd;
      flight = null;
      wake();
    }
    on(canvas, 'contextmenu', (e) => e.preventDefault());
    on(canvas, 'pointerdown', (e) => {
      touched();
      flight = null;
      vel = { yaw: 0, pitch: 0 };
      canvas.focus({ preventScroll: true });
      if (e.pointerType === 'touch') { touches.set(e.pointerId, local(e)); }
      drag = { x: e.clientX, y: e.clientY, id: e.pointerId, panning: e.button === 2 || e.shiftKey, t: performance.now() };
      moved = false;
    });
    on(canvas, 'pointermove', (e) => {
      const at = local(e);
      if (e.pointerType === 'touch' && touches.has(e.pointerId)) {
        // Three fingers or more do nothing.
        if (touches.size > 2) { touches.set(e.pointerId, at); return; }
        if (touches.size === 2) {
          const [a, b] = [...touches.values()];
          const other = [...touches.entries()].find(([k]) => k !== e.pointerId)[1];
          const before = Math.hypot(a.x - b.x, a.y - b.y), mx = (a.x + b.x) / 2, my = (a.y + b.y) / 2;
          touches.set(e.pointerId, at);
          const after = Math.hypot(at.x - other.x, at.y - other.y);
          pan((at.x + other.x) / 2 - mx, (at.y + other.y) / 2 - my);
          if (before > 0 && after > 0) zoom(before / after);
          moved = true;
          touched();
          wake();
          return;
        }
        touches.set(e.pointerId, at);
      }
      if (!drag) {
        pointer = at;
        tipAt = at;
        keyTip = false;
        pick = true;
        wake();
        return;
      }
      if (!(e.buttons & 3) && e.pointerType !== 'touch') { drag = null; return; }
      // The drag follows the pointer that started it; another finger's moves are not measured
      // from its place.
      if (e.pointerId !== drag.id) return;
      const dx = e.clientX - drag.x, dy = e.clientY - drag.y;
      if (!moved) {
        if (Math.hypot(dx, dy) < 4) return;
        moved = true;
        canvas.setPointerCapture(drag.id);
        canvas.classList.add('dragging');
        setHover(-1);
      }
      drag.x = e.clientX; drag.y = e.clientY;
      const now = performance.now(), dtm = Math.max(1, now - drag.t) / 1000;
      drag.t = now;
      if (drag.panning || (e.shiftKey && e.pointerType !== 'touch')) pan(dx, dy);
      else {
        cam.yaw -= dx * 0.0075;
        cam.pitch = clamp(cam.pitch + dy * 0.0075, -1.45, 1.45);
        vel = { yaw: -dx * 0.0075 / dtm * 0.6, pitch: dy * 0.0075 / dtm * 0.6 };
      }
      touched();
      wake();
    });
    const end = (e) => {
      touches.delete(e.pointerId);
      if (drag && performance.now() - drag.t > 80) vel = { yaw: 0, pitch: 0 };
      drag = null;
      canvas.classList.remove('dragging');
      wake();
    };
    on(canvas, 'pointerup', end);
    on(canvas, 'pointercancel', end);
    on(canvas, 'pointerleave', () => { if (!drag) { pointer = null; setHover(-1); } });
    on(canvas, 'wheel', (e) => {
      e.preventDefault();
      touched();
      const at = local(e);
      zoom(Math.exp(e.deltaY * 0.0015), at.x, at.y);
    }, { passive: false });
    // A move started in the drawing keeps the focus there (graph.js reads it from the callbacks).
    on(canvas, 'click', (e) => {
      if (moved) { moved = false; return; }
      if (e.detail > 1) return;
      const at = local(e), i = hit(at.x, at.y);
      if (i < 0) return;
      const d = nodes[i];
      if (d.choose) { keyTip = false; if (opts.stepChooses) setChosen(i, false); d.choose(); }
    });
    on(canvas, 'dblclick', (e) => {
      const at = local(e), i = hit(at.x, at.y);
      if (i < 0) { touched(); fit(); return; }
      const d = nodes[i];
      if (d.open && d.open !== d.choose) openNode(i);
    });
    // The keyboard: arrows turn, + and - zoom, 0 fits, ] and [ step through the nodes in order
    // of importance, Enter opens, Space chooses, Escape clears.
    const steps = byRank.filter((i) => nodes[i].choose || nodes[i].open);
    on(canvas, 'keydown', (e) => {
      if (e.altKey || e.ctrlKey || e.metaKey) return;
      const k = e.key, was = { input: input, fitted: fitted };
      let done = true;
      touched();
      if (k.startsWith('Arrow')) { flight = null; vel = { yaw: 0, pitch: 0 }; }
      // Shift with an arrow key pans by 80 px, as in 2D.
      const step = { ArrowLeft: [1, 0], ArrowRight: [-1, 0], ArrowUp: [0, 1], ArrowDown: [0, -1] }[k];
      if (step && e.shiftKey) pan(step[0] * 80, step[1] * 80);
      else if (k === 'ArrowLeft') cam.yaw += 0.12;
      else if (k === 'ArrowRight') cam.yaw -= 0.12;
      else if (k === 'ArrowUp') cam.pitch = clamp(cam.pitch + 0.1, -1.45, 1.45);
      else if (k === 'ArrowDown') cam.pitch = clamp(cam.pitch - 0.1, -1.45, 1.45);
      else if (k === '+' || k === '=') zoom(0.8);
      else if (k === '-' || k === '_') zoom(1.25);
      else if (k === '0') fit();
      else if ((k === ']' || k === '[') && steps.length) {
        const at = steps.indexOf(chosen);
        const next = at < 0 ? (k === ']' ? 0 : steps.length - 1) : (at + (k === ']' ? 1 : steps.length - 1)) % steps.length;
        const i = steps[next];
        keyTip = true;
        setChosen(i, true);
        if (opts.stepChooses && nodes[i].choose) nodes[i].choose();
      } else if (k === 'Enter' && chosen >= 0 && nodes[chosen].open) openNode(chosen);
      else if (k === ' ' && chosen >= 0 && nodes[chosen].choose) nodes[chosen].choose();
      else if (k === 'Escape' && chosen >= 0) { setChosen(-1); if (opts.onClear) opts.onClear(); }
      else done = false;
      // A key the canvas does not handle leaves the slow turn's clock and the fit alone.
      if (done) e.preventDefault();
      else { input = was.input; fitted = was.fitted; }
      wake();
    });
    on(canvas, 'blur', () => { keyTip = false; wake(); });
    on(document, 'visibilitychange', () => { if (!document.hidden) wake(); });
    if (MOTION) on(MOTION, 'change', () => wake());
    // The backing store follows the device pixel ratio while the loop sleeps too.
    const ratio = () => { if (window.matchMedia) on(window.matchMedia('(resolution: ' + (window.devicePixelRatio || 1) + 'dppx)'), 'change', () => { wake(); ratio(); }, { once: true }); };
    ratio();
    const seen = new IntersectionObserver((list) => { visible = list[list.length - 1].isIntersecting; if (visible) wake(); });
    seen.observe(wrap);
    const resized = new ResizeObserver((list) => {
      const b = list[list.length - 1].contentRect;
      box0 = [Math.round(b.width), Math.round(b.height)];
      wake();
    });
    resized.observe(wrap);
    // A view whose canvas left the page (another level, another tab) frees its buffers.
    const gone = new MutationObserver(() => { if (!canvas.isConnected) destroy(); });
    gone.observe(document.body, { childList: true, subtree: true });

    // `near`: also come at least this close.
    function setChosen(i, follow, near) {
      if (opts.onChoice && i !== chosen) opts.onChoice(i);
      chosen = i;
      live.textContent = i >= 0 ? nodes[i].aria || nodes[i].label || '' : 'Nothing chosen';
      if (i >= 0 && follow) fitted = false;
      relight();
      if (i >= 0 && follow) flyTo({ t: [pos[i * 3], pos[i * 3 + 1], pos[i * 3 + 2]], d: near ? Math.min(cam.d, near) : undefined }, near ? 650 : 420);
      wake();
    }
    // A node with `dive` (a distance) is flown into before it opens.
    function openNode(i) {
      const d = nodes[i];
      if (!d.dive || still()) { d.open(); return; }
      flyTo({ t: [pos[i * 3], pos[i * 3 + 1], pos[i * 3 + 2]], d: d.dive }, 320);
      setTimeout(() => { if (!destroyed) d.open(); }, 330);
    }

    // ---- the buttons that go with the canvas ----
    const pauseBtn = document.createElement('button');
    const fitBtn = document.createElement('button');
    fitBtn.type = pauseBtn.type = 'button';
    fitBtn.textContent = 'Fit';
    fitBtn.title = 'Show the whole scene';
    fitBtn.addEventListener('click', () => { touched(); fit(); });
    const showPause = () => {
      pauseBtn.textContent = paused ? 'Turn' : 'Pause';
      pauseBtn.title = paused ? 'Turn the scene slowly when nothing is touched, and run the pulses' : 'Stop the slow turn and the pulses';
      pauseBtn.setAttribute('aria-pressed', String(paused));
    };
    pauseBtn.addEventListener('click', () => {
      paused = PAUSED = !paused;
      if (!paused && SLOW) { SLOW = false; slowSince = 0; if (opts.onSlow) opts.onSlow(false); }
      showPause();
      touched();
      wake();
    });
    showPause();
    if (reduced()) pauseBtn.disabled = true;
    // Every line, or only those of the node under the pointer or chosen; kept for the page.
    const linesBtn = document.createElement('button');
    linesBtn.type = 'button';
    linesBtn.textContent = 'Lines';
    linesBtn.title = 'Show every line, or only the lines of the node under the pointer or chosen';
    const showLines = () => linesBtn.setAttribute('aria-pressed', String(edgeMode === 'all'));
    linesBtn.addEventListener('click', () => { edgeMode = LINES = edgeMode === 'all' ? 'focus' : 'all'; showLines(); relight(); });
    showLines();
    const tools = document.createElement('div');
    tools.className = 'seg';
    tools.setAttribute('role', 'group');
    tools.setAttribute('aria-label', '3D view');
    tools.append(fitBtn, linesBtn, pauseBtn);

    function lost() {
      if (raf) { cancelAnimationFrame(raf); raf = 0; }
      B = null;
      lostTimer = setTimeout(() => { if (r.lost && !destroyed && opts.onLost) { const f = opts.onLost; destroy(); f(); } }, 2000);
    }
    function restored() {
      clearTimeout(lostTimer);
      upload();
      relight();
      wake();
    }
    function destroy() {
      if (destroyed) return;
      destroyed = true;
      if (raf) cancelAnimationFrame(raf);
      clearTimeout(turnTimer);
      clearTimeout(lostTimer);
      stop.abort();
      seen.disconnect();
      resized.disconnect();
      gone.disconnect();
      release();
      if (r.owner === api) r.owner = null;
      canvas.classList.remove('over', 'dragging');
    }
    const api = {
      node: wrap,
      tools: tools,
      lost: lost,
      restored: restored,
      destroy: destroy,
      fit: () => fit(),
      // Chooses node i (-1: none) from outside, the camera following it.
      // `near`: also bring the camera at least this close.
      choose: (i, near) => { if (i === chosen && near === undefined) return; keyTip = false; setChosen(i, i >= 0, near); },
      // Lights the nodes `list` (indices) as the hovered node's neighbours are lit, dimming the
      // rest, until it is called again (null: none).
      light(list) { lit = list && list.length ? list : null; relight(); },
      // Changes a node's colour, size or brightness without laying the scene out again. Only the
      // edges at a node whose size changed are worked out again.
      restyle(fn) {
        const resized = [];
        for (let i = 0; i < n; i++) {
          const s = fn(i);
          if (!s) continue;
          if (s.color) style.set(rgbOf(s.color), i * S);
          if (s.size !== undefined && Math.fround(s.size) !== style[i * S + 3]) { style[i * S + 3] = s.size; resized.push(i); }
          if (s.bright !== undefined) style[i * S + 4] = s.bright;
          if (s.ring !== undefined) style[i * S + 5] = s.ring ? 1 : 0;
        }
        if (m) for (const i of resized) for (const k of adj[i]) edgeRow(k);
        if (r.lost || !B) return;
        gl.bindBuffer(gl.ARRAY_BUFFER, B.style); gl.bufferSubData(gl.ARRAY_BUFFER, 0, style);
        if (resized.length && m) { gl.bindBuffer(gl.ARRAY_BUFFER, B.edge); gl.bufferSubData(gl.ARRAY_BUFFER, 0, edgeRows); }
        wake();
      },
      // Draws the edges `list` (indices; null: none) marked in `color` whatever the Lines choice:
      // with 'all' every edge is drawn, with 'focus' those of the hovered or chosen node, the
      // edges marked `always`, and these.
      mark(list, color) {
        subset = list && list.length ? list.slice() : null;
        if (subset && color) { subset.lit = true; markColor = color; }
        relight();
      },
      // What a script checking the page needs: each node's place on the canvas in CSS pixels
      // (null when hidden or behind the camera), the hovered and chosen nodes, whether it runs.
      inspect() {
        if (!VP) matrices();
        const b = canvas.getBoundingClientRect();
        return { stats: opts.stats || null, scene: scene, hovered: hovered, chosen: chosen, running: !!raf, flying: !!flight, mix: mix, fade: fade, yaw: cam.yaw, pitch: cam.pitch, distance: cam.d,
          nodes: nodes.map((d, i) => {
            const p = style[i * S + 3] > 0 ? project(pos[i * 3], pos[i * 3 + 1], pos[i * 3 + 2]) : null;
            return { label: d.label || null, x: p ? b.left + p[0] : null, y: p ? b.top + p[1] : null, r: p ? style[i * S + 3] * pxPerUnit(p[2]) : 0 };
          }),
          // A group's outline: 48 points of the shell's drawn edge (null when part is behind the
          // eye), and `r` the furthest of them from its projected centre.
          groups: groups.map((g) => {
            const p = project(g.x, g.y, g.z), rim = p ? shellRim(g, 48) : null;
            return { label: g.label || null, hub: g.hub === undefined ? null : g.hub, x: p ? b.left + p[0] : null, y: p ? b.top + p[1] : null,
              r: rim ? Math.max(...rim.map((q) => Math.hypot(q[0] - p[0], q[1] - p[1]))) : 0, outline: rim ? rim.map((q) => [b.left + q[0], b.top + q[1]]) : null };
          }),
          labels: labelHits.map(([q, i]) => ({ node: i, x: b.left + (q[0] + q[2]) / 2, y: b.top + (q[1] + q[3]) / 2 })),
          lit: lit ? lit.length : 0, ring: nodes.map((d, i) => style[i * S + 5]).filter((x) => x > 0).length, edgesShown: estate.filter((x) => x > 0.5).length };
      },
    };
    r.owner = api;
    wake();
    return api;
  }
  let LAST = null, PAUSED = false, LINES = null, SCENES = 0, SLOW = false, onRestored = null;

  return {
    supported: () => !!renderer(),
    // `f()` runs when a lost context comes back while no scene holds it.
    restored: (f) => { onRestored = f; },
    // Whether frames came too slowly, so the scenes stay still (see `slowFrames`).
    slow: () => SLOW,
    view: view,
    force: force,
    sphere: sphere,
    ring: ring,
    separate: separate,
    // GL buffers, arrays and programs alive, for checking that scenes do not leak.
    objects: () => objects,
    inspect: () => (R && R.owner ? R.owner.inspect() : null),
  };
})();
