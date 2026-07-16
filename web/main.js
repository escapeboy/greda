// Greda web UI (S7). Renders layout computed by greda-core::layout compiled to
// WASM — it does NOT compute layout itself. Four views: call chain, blast radius,
// architecture map, routes (a table). The call-chain canvas is the one the S7
// fps gate measures.
import { instantiate, layout } from './wasm_layout.mjs';

const EDGE_STYLE = {
  lsp:       { color: 'var(--lsp)',  dash: [],     w: 1.1 },
  runtime:   { color: 'var(--lsp)',  dash: [],     w: 1.6 },
  syntactic: { color: 'var(--syn)',  dash: [6, 4], w: 1.0 },
  heuristic: { color: 'var(--heur)', dash: [2, 3], w: 1.0 },
};
function cssColor(name) {
  return getComputedStyle(document.documentElement).getPropertyValue(name.replace('var(', '').replace(')', '')).trim() || name;
}

const state = {
  exports: null,
  subgraph: null,     // { root, root_id, nodes:[{id,qname}], edges:[{src,dst,provenance}] }
  coverage: null,     // { covered_count, nodes:[{id,covered}] }
  positions: null,    // [{id,layer,x,y}] from WASM
  posById: new Map(),
  depthById: new Map(),
};

async function boot() {
  const [subgraph, coverage, wasmBytes] = await Promise.all([
    fetch('s7-koel-subgraph.json').then(r => r.json()),
    fetch('s7-koel-coverage.json').then(r => r.json()).catch(() => null),
    fetch('greda_wasm.wasm').then(r => r.arrayBuffer()),
  ]);
  state.subgraph = subgraph;
  state.coverage = coverage;
  state.exports = await instantiate(wasmBytes);

  // THE WASM PATH: positions come from greda-core::layout running as WASM.
  state.positions = layout(state.exports, subgraph);
  for (const p of state.positions) state.posById.set(p.id, p);
  computeDepths();
  populateSidebar();

  buildCallChain();
  buildBlast();
  buildArch();
  buildRoutes();

  // Expose for the harness (parity dump + fps).
  window.__s7 = { positions: state.positions, fps: null, ready: true };
  window.__runFps = runFpsSync;

  // Prefer the vsync-paced rAF loop when the tab is visible; fall back to the
  // synchronous burst when it is not (background tabs pause requestAnimationFrame,
  // which would otherwise stall the measurement forever).
  const fps = document.visibilityState === 'visible'
    ? await Promise.race([runFpsBench(), watchdog(4000)]).then(r => r || runFpsSync())
    : runFpsSync();
  publishFps(fps);
}
function publishFps(fps) {
  window.__s7.fps = fps;
  window.__s7.done = true;
  document.getElementById('status').textContent =
    `${state.positions.length} nodes · min ${fps.min_fps.toFixed(0)} fps (p99 frame ${fps.p99_frame_ms.toFixed(2)} ms, ${fps.mode})`;
}
function watchdog(ms) { return new Promise(r => setTimeout(() => r(null), ms)); }

function computeDepths() {
  // BFS depth from root over inbound CALLS (callers), for blast-radius shading.
  const inAdj = new Map();
  for (const e of state.subgraph.edges) {
    if (!inAdj.has(e.dst)) inAdj.set(e.dst, []);
    inAdj.get(e.dst).push(e.src);
  }
  const root = state.subgraph.root_id;
  const q = [[root, 0]];
  state.depthById.set(root, 0);
  while (q.length) {
    const [u, d] = q.shift();
    for (const v of (inAdj.get(u) || [])) {
      if (!state.depthById.has(v)) { state.depthById.set(v, d + 1); q.push([v, d + 1]); }
    }
  }
}

function populateSidebar() {
  const sg = state.subgraph;
  document.getElementById('p-name').textContent = 'koel-app';
  document.getElementById('p-nodes').textContent = `${sg.nodes.length} nodes · ${sg.edges.length} CALLS edges`;
  // Provenance mix across the subgraph edges → the honesty bar.
  const mix = { lsp: 0, runtime: 0, syntactic: 0, heuristic: 0 };
  for (const e of sg.edges) mix[e.provenance] = (mix[e.provenance] || 0) + 1;
  const total = sg.edges.length || 1;
  const bar = document.getElementById('p-provbar');
  bar.innerHTML = '';
  for (const [k, col] of [['lsp', '--lsp'], ['runtime', '--lsp'], ['syntactic', '--syn'], ['heuristic', '--heur']]) {
    if (!mix[k]) continue;
    const i = document.createElement('i');
    i.style.width = `${(mix[k] / total) * 100}%`;
    i.style.background = cssColor(col);
    bar.appendChild(i);
  }
  const lspPct = Math.round(((mix.lsp + mix.runtime) / total) * 100);
  document.getElementById('p-provtext').textContent = `${lspPct}% LSP-resolved`;
}

// ---- Canvas camera + renderer (shared by call-chain and blast) ----
class Scene {
  constructor(canvas, opts) {
    this.canvas = canvas;
    this.ctx = canvas.getContext('2d', { alpha: false });
    this.opts = opts; // { blast: bool }
    this.cam = { x: 0, y: 0, s: 1 };
    this.resize();
    this.fit();
    this._drag = null;
    canvas.addEventListener('mousedown', e => { this._drag = { x: e.clientX, y: e.clientY, cx: this.cam.x, cy: this.cam.y }; });
    window.addEventListener('mouseup', () => { this._drag = null; });
    window.addEventListener('mousemove', e => {
      if (!this._drag) return;
      this.cam.x = this._drag.cx + (e.clientX - this._drag.x);
      this.cam.y = this._drag.cy + (e.clientY - this._drag.y);
      this.draw();
    });
    canvas.addEventListener('wheel', e => {
      e.preventDefault();
      const f = Math.exp(-e.deltaY * 0.001);
      const r = canvas.getBoundingClientRect();
      const mx = e.clientX - r.left, my = e.clientY - r.top;
      this.cam.x = mx - (mx - this.cam.x) * f;
      this.cam.y = my - (my - this.cam.y) * f;
      this.cam.s *= f;
      this.draw();
    }, { passive: false });
    if (!opts.blast) {
      canvas.addEventListener('click', e => this.pick(e));
    }
  }
  resize() {
    const dpr = window.devicePixelRatio || 1;
    const r = this.canvas.getBoundingClientRect();
    this.canvas.width = Math.max(1, Math.floor(r.width * dpr));
    this.canvas.height = Math.max(1, Math.floor(r.height * dpr));
    this.dpr = dpr; this.w = r.width; this.h = r.height;
  }
  fit() {
    const ps = state.positions;
    let minx = Infinity, miny = Infinity, maxx = -Infinity, maxy = -Infinity;
    for (const p of ps) { minx = Math.min(minx, p.x); maxx = Math.max(maxx, p.x); miny = Math.min(miny, p.y); maxy = Math.max(maxy, p.y); }
    const gw = (maxx - minx) || 1, gh = (maxy - miny) || 1;
    const pad = 40;
    const s = Math.min((this.w - pad * 2) / gw, (this.h - pad * 2) / gh);
    this.cam.s = s;
    this.cam.x = pad - minx * s + ((this.w - pad * 2) - gw * s) / 2;
    this.cam.y = pad - miny * s + ((this.h - pad * 2) - gh * s) / 2;
    this._bbox = { minx, miny, maxx, maxy };
  }
  draw() {
    const { ctx } = this;
    ctx.save();
    ctx.scale(this.dpr, this.dpr);
    ctx.fillStyle = cssColor('--bg');
    ctx.fillRect(0, 0, this.w, this.h);
    ctx.translate(this.cam.x, this.cam.y);
    ctx.scale(this.cam.s, this.cam.s);

    // Edges, grouped by provenance style to minimise state changes.
    const groups = { lsp: [], runtime: [], syntactic: [], heuristic: [] };
    for (const e of state.subgraph.edges) {
      (groups[e.provenance] || groups.heuristic).push(e);
    }
    for (const key of Object.keys(groups)) {
      const st = EDGE_STYLE[key] || EDGE_STYLE.heuristic;
      ctx.strokeStyle = cssColor(st.color);
      ctx.lineWidth = st.w / this.cam.s;
      ctx.setLineDash(st.dash.map(d => d / this.cam.s));
      ctx.globalAlpha = this.opts.blast ? 0.25 : 0.5;
      ctx.beginPath();
      for (const e of groups[key]) {
        const a = state.posById.get(e.src), b = state.posById.get(e.dst);
        if (!a || !b) continue;
        ctx.moveTo(a.x, a.y); ctx.lineTo(b.x, b.y);
      }
      ctx.stroke();
    }
    ctx.setLineDash([]);
    ctx.globalAlpha = 1;

    // Nodes.
    const covered = this.opts.blast ? coveredSet() : null;
    const R = 5;
    for (const p of state.positions) {
      if (this.opts.blast) {
        const d = state.depthById.get(p.id);
        // Risk shade by depth from root (closer = hotter).
        const isRoot = p.id === state.subgraph.root_id;
        ctx.fillStyle = isRoot ? cssColor('--accent')
          : d === undefined ? cssColor('--node')
          : `hsl(${Math.max(0, 12 - d * 3)}, 70%, ${45 + Math.min(30, d * 6)}%)`;
        ctx.beginPath(); ctx.arc(p.x, p.y, isRoot ? R + 2 : R, 0, Math.PI * 2); ctx.fill();
        // Test-coverage ring.
        ctx.lineWidth = 2 / this.cam.s;
        ctx.strokeStyle = covered.has(p.id) ? cssColor('--ok') : cssColor('--risk');
        ctx.beginPath(); ctx.arc(p.x, p.y, R + 3, 0, Math.PI * 2); ctx.stroke();
      } else {
        ctx.fillStyle = p.id === state.subgraph.root_id ? cssColor('--accent') : cssColor('--node');
        ctx.fillRect(p.x - R, p.y - R, R * 2, R * 2);
      }
    }
    ctx.restore();
  }
  pick(e) {
    const r = this.canvas.getBoundingClientRect();
    const mx = (e.clientX - r.left - this.cam.x) / this.cam.s;
    const my = (e.clientY - r.top - this.cam.y) / this.cam.s;
    let best = null, bestD = 12 / this.cam.s;
    for (const p of state.positions) {
      const d = Math.hypot(p.x - mx, p.y - my);
      if (d < bestD) { bestD = d; best = p; }
    }
    showInspector(best);
  }
}
function coveredSet() {
  const s = new Set();
  if (state.coverage) for (const n of state.coverage.nodes) if (n.covered) s.add(n.id);
  return s;
}
function showInspector(p) {
  const el = document.getElementById('inspector');
  if (!p) { el.style.display = 'none'; return; }
  const node = state.subgraph.nodes.find(n => n.id === p.id);
  const callees = state.subgraph.edges.filter(e => e.src === p.id).length;
  const callers = state.subgraph.edges.filter(e => e.dst === p.id).length;
  const cov = coveredSet().has(p.id);
  el.innerHTML =
    `<h3>${node ? node.qname : p.id}</h3>` +
    `<div><span class="k">layer</span> ${p.layer} · <span class="k">callers</span> ${callers} · <span class="k">callees</span> ${callees}</div>` +
    `<div><span class="k">test coverage</span> ${cov ? '🟢 covered' : '🔴 none'}</div>` +
    `<div style="margin-top:6px"><span class="k">resource</span> greda://koel-app/${p.id}</div>`;
  el.style.display = 'block';
}

let callScene, blastScene;
function buildCallChain() {
  callScene = new Scene(document.getElementById('cv-call'), { blast: false });
  callScene.draw();
}
function buildBlast() {
  blastScene = new Scene(document.getElementById('cv-blast'), { blast: true });
}
function buildArch() {
  // Architecture map: community boxes by top-level namespace prefix (a Louvain
  // proxy — koel's PHP graph carries no community edges yet), sized by node count.
  const groups = new Map();
  for (const n of state.subgraph.nodes) {
    const seg = (n.qname.split(/[\\/:]/)[0] || '(root)').slice(0, 24) || '(root)';
    groups.set(seg, (groups.get(seg) || 0) + 1);
  }
  const sorted = [...groups.entries()].sort((a, b) => b[1] - a[1]).slice(0, 24);
  const max = sorted.length ? sorted[0][1] : 1;
  const host = document.getElementById('arch-boxes');
  host.innerHTML = '<div class="empty" style="padding:0 0 10px">Communities in the extracted subgraph (proxy: namespace prefix), sized by node count.</div>';
  for (const [name, count] of sorted) {
    const box = document.createElement('div');
    box.className = 'box';
    const scale = 1 + (count / max);
    box.style.fontSize = `${11 * scale}px`;
    box.innerHTML = `<div class="t">${name}</div><div class="c">${count} symbols</div>`;
    host.appendChild(box);
  }
}
function buildRoutes() {
  // Routes: a TABLE (never a graph). koel is a SPA whose PHP routes are declared
  // dynamically, so the syntactic index has no Route nodes — the table renders
  // the honest empty state rather than inventing rows.
  const routes = state.subgraph.nodes.filter(n => /Controller/.test(n.qname));
  const wrap = document.getElementById('routes-wrap');
  if (!routes.length) {
    wrap.innerHTML = '<div class="empty">No Route nodes indexed for koel-app (routes are registered dynamically; syntactic extraction sees no route table). Method / path / handler / depth / touches-DB / has-test would populate here for a codebase with static routes.</div>';
    return;
  }
  const covered = coveredSet();
  const rows = routes.slice(0, 300).map(n => {
    const depth = state.depthById.get(n.id);
    return `<tr><td>${n.qname}</td><td>${depth ?? '—'}</td><td>${covered.has(n.id) ? '🟢' : '🔴'}</td></tr>`;
  }).join('');
  wrap.innerHTML = `<table><thead><tr><th>handler</th><th>call depth</th><th>has-test</th></tr></thead><tbody>${rows}</tbody></table>`;
}

// ---- View switching ----
document.getElementById('seg').addEventListener('click', e => {
  const btn = e.target.closest('button'); if (!btn) return;
  const view = btn.dataset.view;
  for (const b of document.querySelectorAll('#seg button')) b.setAttribute('aria-selected', String(b === btn));
  for (const v of ['callchain', 'blast', 'arch', 'routes']) {
    document.getElementById('v-' + v).hidden = v !== view;
  }
  document.getElementById('blast-legend').hidden = view !== 'blast';
  if (view === 'blast' && blastScene) { blastScene.resize(); blastScene.fit(); blastScene.draw(); }
  if (view === 'callchain' && callScene) { callScene.resize(); callScene.fit(); callScene.draw(); }
});

// ---- FPS benchmark on the call-chain canvas ----
function runFpsBench(durationMs = 2500) {
  return new Promise(resolve => {
    const scene = callScene;
    const work = [];      // per-frame render time (ms)
    const rafTs = [];     // rAF timestamps
    const base = { x: scene.cam.x, y: scene.cam.y, s: scene.cam.s };
    let start = null;
    function frame(ts) {
      if (start === null) start = ts;
      const el = ts - start;
      const t = el / 1000;
      // Scripted pan + zoom — a real, continuously changing transform.
      scene.cam.s = base.s * (1 + 0.35 * Math.sin(t * 2.2));
      scene.cam.x = base.x + 220 * Math.sin(t * 1.6);
      scene.cam.y = base.y + 140 * Math.cos(t * 1.3);
      const w0 = performance.now();
      scene.draw();
      const w1 = performance.now();
      work.push(w1 - w0);
      rafTs.push(ts);
      if (el < durationMs) requestAnimationFrame(frame);
      else { scene.cam = base; scene.draw(); resolve(summarize(work, rafTs)); }
    }
    requestAnimationFrame(frame);
  });
}
// Synchronous burst: render `frames` real pan/zoom frames as fast as possible,
// timing each draw. Visibility-independent (no rAF/vsync dependency), so it
// measures the render loop's true per-frame cost. min_fps is derived from the
// p99 frame time — the sustained frame budget.
function runFpsSync(frames = 600) {
  const scene = callScene;
  const base = { x: scene.cam.x, y: scene.cam.y, s: scene.cam.s };
  const work = [];
  const t0 = performance.now();
  for (let i = 0; i < frames; i++) {
    const t = i / 60; // simulate a 60 fps timeline of transform changes
    scene.cam.s = base.s * (1 + 0.35 * Math.sin(t * 2.2));
    scene.cam.x = base.x + 220 * Math.sin(t * 1.6);
    scene.cam.y = base.y + 140 * Math.cos(t * 1.3);
    const w0 = performance.now();
    scene.draw();
    work.push(performance.now() - w0);
  }
  const wall = performance.now() - t0;
  scene.cam = base; scene.draw();
  const out = summarize(work, null);
  out.mode = 'sync-burst';
  out.wall_fps = frames / (wall / 1000); // frames actually rendered per wall second
  return out;
}
function summarize(work, rafTs) {
  // Drop warmup frames (first 12) so JIT/first-paint costs don't skew the number.
  const w = work.slice(12).sort((a, b) => a - b);
  const pct = q => w[Math.min(w.length - 1, Math.floor(q * w.length))];
  const p50 = pct(0.50), p95 = pct(0.95), p99 = pct(0.99), max = w[w.length - 1];
  // min_fps = sustained render-loop capability: at least 99% of real pan/zoom
  // frames render within the p99 budget, i.e. support this fps or better.
  const min_fps = p99 > 0 ? 1000 / p99 : 0;
  let raf_fps = null;
  if (rafTs) {
    const ts = rafTs.slice(12);
    const spanS = (ts[ts.length - 1] - ts[0]) / 1000;
    raf_fps = spanS > 0 ? (ts.length - 1) / spanS : 0;
  }
  return {
    mode: 'raf',
    metric: 'sustained pan/zoom on the call-chain canvas; min_fps = 1000 / p99 per-frame render time',
    nodes: state.positions.length,
    edges: state.subgraph.edges.length,
    frames_measured: w.length,
    p50_frame_ms: p50, p95_frame_ms: p95, p99_frame_ms: p99, max_frame_ms: max,
    raf_fps_observed: raf_fps,
    min_fps,
  };
}

boot().catch(err => {
  document.getElementById('status').textContent = 'error: ' + err.message;
  console.error(err);
});
