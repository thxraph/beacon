# 0035: The Graph tab is drawn in 3D with hand-written WebGL2, beside the 2D drawing it keeps

- **Date:** 2026-11-16
- **Status:** accepted

## Context

The user asked for the graph view in "full 3D with webgl, as cool as possible". The page is embedded in the binary, loads nothing from elsewhere and runs under `Content-Security-Policy: default-src 'self'` ([decision 0028](0028-browser-ui.md)). Its 2D drawing (`graph.js`, wave 7.3b) was reviewed in the second audit, and its lists are the route for the keyboard and screen readers. A later wave (11.3) puts a whole-repo map of up to 20,000 files on the same renderer and lights up subsets of it (changed files, an impact radius by hop distance), so the renderer has to take many points and restyle them without a new layout.

Considered:

- **three.js vendored into the binary.** About 700 KB of script, kept current either by a build step (the page has none) or by hand. Nothing else in the page uses a library, and what the graph needs (spheres, lines, a few shells, a camera) is a small part of it.
- **A 3D-only tab.** No drawing at all where WebGL is off (remote desktops, some locked-down browsers, a lost GPU), and the audited 2D code thrown away.

## Decision

- **Hand-written WebGL2, no library.** One plain script, `assets/ui/graph3d.js`, served at `/graph3d.js` like `graph.js`: no modules, no `eval`, no inline styles, no markup from strings. Spheres are instanced camera-facing quads whose fragment shader casts a ray at the sphere (outline, shading and depth of a real sphere); edges are instanced ribbons along a quadratic curve, widened in screen space, with an arrowhead at the target's surface and pulses moving from importer to needed thing driven by one time uniform; groups are translucent shells; a halo sprite per node gives the glow; fog, a static star field and a faint chart of rings under the scene give depth. One draw call per kind, buffers built once per scene; per frame only uniforms and the label canvas change. A real glow pass (half-size target, blur, add) was not built: the additive halos give the look, cost one more instanced draw, and need no render targets on weak GPUs.
- **The 2D drawing stays,** as the fallback and as a choice. 3D is the default when WebGL2 is available; a `2D | 3D` switch sits with the canvas buttons and the choice is kept in `localStorage` (the page works without it). When WebGL2 cannot be created, or the context is lost and not restored within 2 seconds, the tab shows the 2D drawing and the sentence `3D is not available in this browser.`. While 3D is shown the 2D drawing is not laid out; it is drawn when first shown.
- **The lists do not change.** Everything the 3D scene shows is in the lists; choosing and opening mean the same in 2D, in 3D and in the lists (level 1: a click chooses, a double click or Enter opens; other levels: a click opens; the second click of a double click is ignored). The address format does not change.
- **The module graph reads top to bottom.** The 3D force layout of the brief got one more pull: each step moves a module part of the way to its height by dependency (the 2D layers' cycle-breaking order, then the longest chain of needs below it). In the first pictures the hubs every module imports sat in the middle of a ball and the direction of the arrows only showed through the pulses; with the pull they sit low on the chart and the arrows run downwards, a reading that survives any turn of the scene since it turns about the vertical. A module's files at level 2 were tried the same way and left as a ball: their chains are short and the layers only flattened it.
- **Deterministic.** No `Math.random`: layouts start from fixed positions (a Fibonacci sphere, most connected nodes in the middle) and run a fixed number of steps; the star field comes from a fixed seed. The same answer gives the same scene.
- **The renderer knows nothing of Beacon's levels.** `graph3d.js` takes a scene (nodes with position, size, colour, brightness, label, title and their choose and open functions; edges with width and kind; groups; marks; loops) and draws it. `graph.js` keeps the levels: each `show…` function builds a scene from the same answer and mounts the 3D view or the 2D drawing. Node colour, size and brightness can be changed after the scene is built (`restyle`), and edges can be shown for the hovered or chosen node only (`edges('focus')`), for wave 11.3. The force layout helper compares all pairs and is meant for up to about a thousand nodes; the map of wave 11.3 brings its own positions.
- **One canvas and one context for the page.** A new scene frees the buffers of the one before and moves the same canvas into its place, so level changes do not create contexts or leak GL objects (50 level changes leave the count unchanged). The render loop runs only while something moves (a flight, inertia, the slow turn, pulses) and stops when the tab is hidden, the canvas is off screen, or the Graph tab is left.
- **Picking on the CPU** from the projected node centres, never by reading pixels back from the GPU.
- **Reduced motion is honoured:** with `prefers-reduced-motion: reduce` there is no slow turn and no pulses, and opening a level cuts instead of flying.

## Consequences

- The page's script grows by one file of about 1,000 lines, and the shaders live in it as strings; there is no build step to check them, so a shader that fails to compile shows the 2D drawing with the sentence and a console warning naming the error.
- A browser without WebGL2 (or with it blocked) gets the 2D drawing it had before; nothing is lost.
- Text in the 3D view is drawn on a 2D canvas over the GL canvas, so it is not in the document; the lists and the canvas's `aria-label` carry it, and a live region names the node the keyboard steps to.
- Measured in headless Edge (see [development.md](../development.md#the-page-in-headless-edge)): software GL (SwiftShader) is a floor, about 3 frames a second for 3,000 nodes and 10,000 edges; the development machine's discrete GPU holds 60 frames a second for that scene and for 20,000 points in 40 groups, with 0.5 to 2.5 ms of page script per frame. No integrated GPU was available to measure.
