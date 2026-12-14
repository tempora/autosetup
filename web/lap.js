/* Lap Analysis as four tools that fold from a shelf: map (where), time gap (when / how much), inputs (why), laps (which).
   Lap A is the lap on screen, lap B the optional compared lap. Every tool shares one distance axis in metres of
   lap A; the playhead V.d is a distance in lap A, and lap B is drawn where it was at the same time into its lap.
   Map coordinates are metres east and north, y flipped for SVG; the map's viewBox is the camera.
   Delta is lap A's time minus lap B's at the same distance: positive = A behind (red ▲), negative = A ahead (blue ▼). */
import {$, el, sv, clamp, loopPath, outlinePoints, CALM, api, t, S, C, SH, glyph, ICON, icon, menu, UNIT, cv, fmtLap, fmtClock, signed, showError,
 stintNo, racingLaps, lapKey, parseKey, bestLap, keyOk} from "./state.js";
import {loadProposal} from "./setup.js";

const V = {d: 0, play: false, rate: 1, line: "inputs", follow: false, z: [0, 1], key: true, firstMarks: true,
 vis: {map: true, gap: true, inp: true, laps: true}, lanes: ["speed", "throttle", "brake"]};
const TOOLS = [["map", "map", C.blue, "lap.map", "lap.map_s"], ["gap", "gap", C.yellow, "lap.gap", "lap.gap_s"], ["inp", "inp", C.red, "lap.inputs", "lap.inputs_s"], ["laps", "list", C.cream, "lap.laps", "lap.laps_s"]];
const GUT = 140;
let A = null, B = null, N = 0, LEN = 1, LAPT = 0, SB = [0, 1], P = [], delta = null, MINI = [];

// ---------- traces: values at a distance or a time, linear between samples ----------
function at(tr, key, d) {
 const xs = tr.distance, ys = tr[key]; let lo = 0, hi = xs.length - 1;
 if (!ys || hi < 0) return null;
 if (d <= xs[0]) return ys[0]; if (d >= xs[hi]) return ys[hi];
 while (hi - lo > 1) { const m = (lo + hi) >> 1; xs[m] <= d ? lo = m : hi = m; }
 const f = (d - xs[lo]) / (xs[hi] - xs[lo] || 1), a = ys[lo], b = ys[hi];
 return a == null || b == null ? (a ?? b) : a + (b - a) * f;
}
function distAtTime(tr, s) {
 const ts = tr.time; let lo = 0, hi = ts.length - 1;
 if (s <= ts[0]) return tr.distance[0]; if (s >= ts[hi]) return tr.distance[hi];
 while (hi - lo > 1) { const m = (lo + hi) >> 1; ts[m] <= s ? lo = m : hi = m; }
 return tr.distance[lo] + (tr.distance[hi] - tr.distance[lo]) * (s - ts[lo]) / (ts[hi] - ts[lo] || 1);
}
const tAt = d => at(A, "time", d) ?? 0;
const dAt = d => delta ? at({distance: A.distance, v: delta}, "v", d) ?? 0 : 0;
const compare = () => !!(A && B);

function derive() {
 A = S.lapA ? S.lapA.trace : null; B = S.lapB ? S.lapB.trace : null;
 if (!A || !A.distance.length) { A = B = null; N = 0; delta = null; return; }
 N = A.distance.length; LAPT = A.time[N - 1];
 const len = (S.map && S.map.length) || A.distance[N - 1];
 if (len !== LEN) { LEN = len; V.z = [0, LEN]; }
 SB = [0, ...((S.map && S.map.sectors) || []), LEN];
 P = S.map && S.map.points.length ? outlinePoints(S.map) : A.x.flatMap((x, i) => x == null || A.y[i] == null ? [] : [[x, -A.y[i]]]);
 delta = B ? A.distance.map((d, i) => A.time[i] == null ? null : A.time[i] - at(B, "time", d)) : null;
 MINI = []; for (let s = 0; s < SB.length - 1; s++) for (let k = 0; k < 8; k++) MINI.push({d0: SB[s] + (SB[s + 1] - SB[s]) * k / 8, d1: SB[s] + (SB[s + 1] - SB[s]) * (k + 1) / 8});
 V.d = clamp(V.d, 0, LEN - 1);
 if (!compare() && V.line === "gap") V.line = "inputs";
}

// ---------- stints and laps ----------
let stintsRun = null, stintsQueued = null;
export function loadStints(keep = true) {
 if (stintsRun) { stintsQueued = stintsQueued === null ? keep : stintsQueued && keep; return stintsRun; }
 stintsRun = (async () => { try { await loadStintsNow(keep); } finally { stintsRun = null; if (stintsQueued !== null) { const k = stintsQueued; stintsQueued = null; loadStints(k); } } })();
 return stintsRun;
}

async function loadStintsNow(keep) {
 if (!S.session) { S.stints = []; S.lapA = S.lapB = null; refreshLap(); return; }
 S.stints = (await api(`/api/stints?session=${S.session.id}`)).stints;
 if (!keep) { S.a = S.b = null; }
 S.proposal = null; S.feelTarget = null;
 await loadMap();
 pickDefaults();
 await loadLaps();
 if (S.screen === "setup") loadProposal();
}

function pickDefaults() {
 if (!keyOk(S.a)) { const st = [...S.stints].reverse().find(s => bestLap(s)) || null, l = st && bestLap(st); S.a = l ? lapKey(st.id, l.seq) : null; }
 if (S.b && (!keyOk(S.b) || S.b === S.a)) S.b = null;
 for (const k of [S.a, S.b]) if (k) S.open.add(parseKey(k).stint);
}

async function loadMap() {
 if (!S.session) { S.map = null; return; }
 if (S.mapCtx === S.session.context && S.map) return;
 try { S.map = (await api("/api/trackmap?context=" + encodeURIComponent(S.session.context))).map; S.mapCtx = S.session.context; } catch (e) { S.map = null; }
}

const lapCache = new Map();
async function getLap(k) {
 if (!k) return null;
 if (lapCache.has(k)) return lapCache.get(k);
 const {stint, seq} = parseKey(k);
 try { const l = await api(`/api/lap?stint=${stint}&seq=${seq}`); lapCache.set(k, l); return l; } catch (e) { showError(t("err.lap", {e: e.message})); return null; }
}

let lapsSeq = 0;
async function loadLaps() {
 const my = ++lapsSeq;
 const [a, b] = await Promise.all([getLap(S.a), getLap(S.b)]);
 if (my !== lapsSeq) return;  // a newer pick is already loading
 S.lapA = a; S.lapB = b;
 refreshLap();
}

function setA(k) { if (k === S.a) return; if (k === S.b) S.b = S.a; S.a = k; loadLaps(); }
function setB(k) { if (k === S.a) return; S.b = k === S.b ? null : k; loadLaps(); }

// ---------- top bar: the gap between the two laps ----------
function drawPair() {
 const box = $("pair");
 if (S.screen !== "lap" || !compare()) { box.replaceChildren(); return; }
 const g = S.lapA.time - S.lapB.time, c = g > 0 ? C.red : C.blue;
 box.innerHTML = `<span class="gap">${glyph(g > 0 ? "tri" : "down", c)}<span style="color:${c}">${signed(g, 3)} s</span></span>`;
}

// ---------- shelf: each tool's pictogram shows or folds it ----------
// The time gap only exists against a compared lap: without one it stays folded and its switch is off.
const shown = () => ({...V.vis, gap: V.vis.gap && compare()});
function shelf() {
 const sh = $("shelf"); sh.querySelectorAll(".tok").forEach(x => x.remove());
 const vis = shown();
 TOOLS.slice().reverse().forEach(([id, ic, col, name, short], i) => {
  const on = vis[id], b = el("button", {type: "button", class: "tok", "aria-pressed": on, "aria-label": t(on ? "lap.fold" : "lap.show", {name: t(name)})});
  if (id === "gap" && !compare()) { b.disabled = true; b.title = t("lap.gap_needs_b"); }
  b.innerHTML = `<svg viewBox="0 0 24 24">${ICON[ic](col)}</svg>`;
  b.append(el("span", {class: "lab"}, t(short)), el("span", {class: "k"}, `${t(name)} · ${TOOLS.length - i}`));
  b.onclick = () => toggle(id);
  if (!CALM && V.firstShelf !== false) b.style.animation = `pop .5s var(--spring) ${.2 + i * .06}s both`;
  sh.prepend(b);
 });
 V.firstShelf = false;
}
function toggle(id) { V.vis[id] = !V.vis[id]; if (!Object.values(shown()).some(Boolean)) V.vis[id] = true; layout(); shelf(); }
function layout() {
 const w = $("lapwork").style, v = shown();
 w.setProperty("--lw", v.laps ? "290px" : "0px");
 w.setProperty("--mh", v.map ? "1.55fr" : "0fr"); w.setProperty("--gh", v.gap ? (v.map ? ".62fr" : ".8fr") : "0fr"); w.setProperty("--ih", v.inp ? "1.15fr" : "0fr");
 const left = ["map", "gap", "inp"].filter(id => v[id]), tl = left[0], br = v.laps ? "laps" : left[left.length - 1];
 for (const id of Object.keys(v)) { const e = $("t-" + id); e.classList.toggle("off", !v[id]); e.classList.toggle("atl", id === tl); e.classList.toggle("abr", id === br); e.classList.toggle("below", left.indexOf(id) > 0); }
}

// ---------- laps: stints fold open; the bar is the gap to the best clean lap ----------
// A = the lap on screen (filled yellow), B = the compared lap (cream ring), an empty ring = free.
const PIN = (c, ink, letter, fill) => `<svg viewBox="0 0 20 20"><circle cx="10" cy="10" r="${fill ? 9 : 8}" fill="${fill ? c : "none"}" stroke="${c}" stroke-width="${fill ? 0 : 1.8}"/>` +
 (letter ? `<text x="10" y="14.2" text-anchor="middle" fill="${ink}">${letter}</text>` : "") + `</svg>`;
function laps() {
 const box = $("lapsbody"), all = S.stints.flatMap(racingLaps), clean = all.filter(l => l.clean), best = Math.min(...(clean.length ? clean : all).map(l => l.time));
 const shown = [...S.stints].reverse().filter(s => racingLaps(s).length);
 if (!shown.length) { box.replaceChildren(el("div", {class: "empty"}, t("stints.none"))); return; }
 box.replaceChildren(...shown.map(st => {
  const ls = racingLaps(st), open = S.open.has(st.id), d = el("div", {class: "stn" + (open ? " open" : "")});
  const h = el("button", {type: "button", class: "sth", "aria-expanded": open});
  const name = el("span"); name.append(el("b", {}, t("stint.n", {n: stintNo(st)})), el("small", {}, t(ls.length === 1 ? "stint.lap" : "stint.laps", {n: ls.length})));
  h.append(el("span", {class: "tri2"}), name, el("span", {class: "bt"}, fmtLap(bestLap(st).time)));
  h.onclick = () => { S.open.has(st.id) ? S.open.delete(st.id) : S.open.add(st.id); d.classList.toggle("open"); h.setAttribute("aria-expanded", d.classList.contains("open")); };
  const rows = el("div"), inner = el("div"); rows.className = "rows"; rows.append(inner);
  for (const l of ls) {
   const k = lapKey(st.id, l.seq), r = el("div", {class: "lr" + (k === S.a ? " a" : k === S.b ? " b" : "")});
   const pin = el("button", {type: "button", class: "pin", "aria-label": t("laps.show", {n: l.lap})});
   pin.innerHTML = k === S.a ? PIN(C.yellow, C.bg, "A", true) : k === S.b ? PIN(C.cream, C.cream, "B") : PIN(C.ink4);
   pin.onclick = () => setA(k);
   const pick = el("button", {type: "button", class: "pick", "aria-label": t(k === S.b ? "laps.uncompare" : "laps.compare", {n: l.lap})});
   const nm = el("span", {class: "t" + (l.clean ? "" : " off")}, t("lap.n", {n: l.lap}));
   if (!l.clean) nm.append(el("small", {}, t(l.off_track ? "lap.offtrack" : "lap.notclean")));
   const bar = el("span", {class: "bar"}); bar.style.width = clamp(1 - (l.time - best) / 2, .04, 1) * 100 + "%";
   pick.append(nm, el("span", {class: "t"}, fmtLap(l.time)), bar);
   pick.onclick = () => setB(k);
   r.append(pin, pick); inner.append(r);
  }
  d.append(h, rows);
  return d;
 }));
 $("swap").disabled = !compare();
}

// ---------- map (metres, y flipped; the viewBox is the camera) ----------
const msvg = $("msvg"), M = {};
let vb = null;
function boxOf(pts) {
 const r = msvg.getBoundingClientRect(), pad = 55;
 if (!pts.length || !r.width) return {x: 0, y: 0, w: 1, h: 1};
 const xs = pts.map(p => p[0]), ys = pts.map(p => p[1]);
 const x0 = Math.min(...xs) - pad, x1 = Math.max(...xs) + pad, y0 = Math.min(...ys) - pad, y1 = Math.max(...ys) + pad, s = Math.max((x1 - x0) / r.width, (y1 - y0) / (r.height || 1));
 return {x: (x0 + x1) / 2 - r.width * s / 2, y: (y0 + y1) / 2 - r.height * s / 2, w: r.width * s, h: r.height * s};
}
const fitBox = () => boxOf(P);
const upp = () => vb.w / (msvg.getBoundingClientRect().width || 1);
const xy = (tr, d) => [at(tr, "x", d), -at(tr, "y", d)];

/* The track surface from the lap on screen. LMU's Path Lateral (plat) is the car's offset from the track
   centreline, positive to the right of travel, and Track Edge (edge) the distance from the centreline to the
   edge on the car's side, positive on the right. The centreline is the car moved back by plat. Each side's
   half-width is known only while the car is on that side (and clearly off centre, where edge is steady), so
   it is filled in between those readings along the lap and smoothed over about 20 m either way.
   Two laps give centrelines a median 0.15 m apart, so the surface does not depend on the line driven and its
   edges close on their own at the start/finish. Null when the recording lacks the channels. */
function halfWidth(tr, side) {
 const n = tr.distance.length, raw = tr.edge.map((e, i) => e != null && tr.plat[i] != null && Math.sign(e) === side && Math.abs(tr.plat[i]) > .5 ? Math.abs(e) : null);
 const known = raw.flatMap((v, i) => v == null ? [] : [i]);
 if (known.length < 4) return null;
 const filled = raw.map((v, i) => {
  if (v != null) return v;
  let k = known.findIndex(q => q > i); if (k < 0) k = 0;  // the next reading, wrapping round the lap
  const b = known[k], a = known[(k - 1 + known.length) % known.length], span = (b - a + n) % n || n, f = ((i - a + n) % n) / span;
  return raw[a] + (raw[b] - raw[a]) * f;
 });
 return filled.map((_, i) => { let sum = 0; for (let k = -4; k <= 4; k++) sum += filled[(i + k + n) % n]; return sum / 9; });
}
function surface(tr) {
 const n = tr.distance.length, wl = halfWidth(tr, -1), wr = halfWidth(tr, 1), L = [], R = [];
 if (!wl || !wr) return null;
 for (let i = 0; i < n; i++) {
  const a = Math.max(0, i - 1), b = Math.min(n - 1, i + 1);
  if ([tr.x[i], tr.y[i], tr.plat[i], tr.x[a], tr.x[b], tr.y[a], tr.y[b]].some(v => v == null)) continue;
  const dx = tr.x[b] - tr.x[a], dy = tr.y[b] - tr.y[a], l = Math.hypot(dx, dy) || 1, nx = -dy / l, ny = dx / l;  // left of travel
  const cx = tr.x[i] + tr.plat[i] * nx, cy = tr.y[i] + tr.plat[i] * ny;
  L.push([cx + wl[i] * nx, -(cy + wl[i] * ny)]); R.push([cx - wr[i] * nx, -(cy - wr[i] * ny)]);
 }
 return L.length > n * .9 ? loopPath(L) + loopPath(R) : null;
}
function mapBase() {
 msvg.replaceChildren();
 if (!P.length) return;
 const road = A && A.plat && A.edge ? surface(A) : null;
 // The edges also carry a fixed 7 px outline so the road still reads as a band when zoomed out.
 const rib = road ? sv("path", {d: road, fill: C.panel2, "fill-rule": "evenodd", stroke: C.panel2, "stroke-width": 7, "stroke-linejoin": "round", "vector-effect": "non-scaling-stroke"})
  : sv("path", {d: loopPath(P), fill: "none", stroke: C.panel2, "stroke-width": 24, "stroke-linejoin": "round", pathLength: 1});
 // The fallback band draws in with a dash; a dashed closed path ends in square cuts instead of a join, so it goes once drawn.
 if (!CALM && road) rib.style.animation = "fade .9s var(--ease) .15s both";
 else if (!CALM) { rib.style.cssText = "stroke-dasharray:1;animation:draw 1.4s cubic-bezier(.16,1,.3,1) .2s both"; rib.addEventListener("animationend", () => { rib.style.cssText = ""; }, {once: true}); }
 M.line = sv("g", {"stroke-linecap": "butt"}); M.marks = sv("g"); M.cars = sv("g");
 M.cb = sv("circle", {fill: "none", stroke: C.cream}); M.ca = sv("circle", {fill: C.yellow, stroke: C.bg});
 M.cars.append(M.cb, M.ca); msvg.append(rib, M.line, M.marks, M.cars);
}
function mapLine() {
 if (!M.line || !A) return;
 // One path per run of samples with the same colour: a few dozen elements instead of one per 5 m.
 M.line.replaceChildren(); const tr = A, [z0, z1] = V.z, zoomed = z1 - z0 < LEN - 1;
 // The lap's start and end are two passes over the line, a lap apart, so they are not joined. The trace
 // stops at its last 5 m step before the line; that last stretch is drawn on along the car's heading.
 const ok = i => tr.x[i] != null && tr.y[i] != null;
 let end = N - 1;
 while (end > 0 && !ok(end)) end--;
 let run = null;
 const flush = () => { if (run) M.line.append(sv("path", {d: run.d, fill: "none", stroke: run.c, "stroke-opacity": run.op, "stroke-width": 6, "stroke-linejoin": "round", "vector-effect": "non-scaling-stroke"})); run = null; };
 for (let i = 0; i < end; i++) {
  if (!ok(i) || !ok(i + 1)) { flush(); continue; }
  let c;
  if (V.line === "gap") { const s = ((delta[Math.min(N - 1, i + 2)] ?? 0) - (delta[Math.max(0, i - 2)] ?? 0)) / 4; c = s > .0012 ? C.red : s < -.0012 ? C.blue : C.coast; }
  else { const br = tr.brake[i] || 0, th = tr.throttle[i] || 0; c = br > .05 ? C.red : th > .9 ? C.blue : th > .05 ? C.blue2 : C.coast; }
  const op = zoomed && (tr.distance[i] < z0 || tr.distance[i] > z1) ? .2 : 1;
  if (!run || run.c !== c || run.op !== op) { flush(); run = {c, op, d: `M${tr.x[i]},${-tr.y[i]}`}; }
  run.d += `L${tr.x[i + 1]},${-tr.y[i + 1]}`;
 }
 const rest = LEN - tr.distance[end];
 if (run && end > 0 && ok(end - 1) && rest > 0 && rest <= 2 * (tr.distance[end] - tr.distance[end - 1])) {
  const dx = tr.x[end] - tr.x[end - 1], dy = tr.y[end] - tr.y[end - 1], k = rest / (Math.hypot(dx, dy) || 1);
  run.d += `L${tr.x[end] + dx * k},${-(tr.y[end] + dy * k)}`;
 }
 flush();
}
const onsets = tr => { const o = []; for (let i = 1; i < tr.brake.length; i++) if ((tr.brake[i] || 0) >= .1 && (tr.brake[i - 1] || 0) < .1 && tr.x[i] != null) o.push(i); return o; };
// Braking points as short lines across the track; sector glyphs beside each sector start.
function mapMarks() {
 if (!M.marks || !A || !vb) return;
 M.marks.replaceChildren(); const u = upp(); marksW = vb.w;
 const across = (tr, i, half, col, w) => { const j = Math.min(tr.x.length - 1, i + 1), x = tr.x[i], y = -tr.y[i], dx = (tr.x[j] ?? x) - x, dy = -(tr.y[j] ?? -y) - y, l = Math.hypot(dx, dy) || 1;
  M.marks.append(sv("line", {x1: x + dy / l * half * u, y1: y - dx / l * half * u, x2: x - dy / l * half * u, y2: y + dx / l * half * u, stroke: col, "stroke-width": w, "vector-effect": "non-scaling-stroke"})); };
 if (V.line === "inputs") { if (B) onsets(B).forEach(i => across(B, i, 12, C.ink2, 2.5)); onsets(A).forEach(i => across(A, i, 14, C.cream, 4)); }
 // Sector starts: a dashed line across the track and an "S1" tag beside it.
 SB.slice(0, -1).forEach((d, k) => {
  const [x, y] = xy(A, d + 1), [x2, y2] = xy(A, d + 30); if (x == null || x2 == null) return;
  const nx = -(y2 - y), ny = x2 - x, nl = Math.hypot(nx, ny) || 1, cx = x + nx / nl * 34 * u, cy = y + ny / nl * 34 * u;
  M.marks.append(sv("line", {x1: x + nx / nl * 18 * u, y1: y + ny / nl * 18 * u, x2: x - nx / nl * 18 * u, y2: y - ny / nl * 18 * u, stroke: C.ink2, "stroke-width": 2, "stroke-dasharray": "3 3", "vector-effect": "non-scaling-stroke"}));
  M.marks.append(sv("rect", {x: cx - 15 * u, y: cy - 10.5 * u, width: 30 * u, height: 21 * u, rx: 6 * u, fill: C.panel2}),
   sv("text", {x: cx, y: cy + 5 * u, "text-anchor": "middle", fill: C.cream, "font-size": 14 * u, "font-weight": 500, "font-family": "Jost, sans-serif"}, t("sector.n", {n: k + 1})));
 });
}
function cars() {
 if (!vb || !A || !M.ca) return;
 const u = upp(), [ax, ay] = xy(A, V.d);
 const set = (e, o) => Object.entries(o).forEach(([k, v]) => e.setAttribute(k, v));
 if (ax != null) set(M.ca, {cx: ax, cy: ay, r: 8 * u, "stroke-width": 3 * u});
 if (B) { const [bx, by] = xy(B, distAtTime(B, tAt(V.d))); set(M.cb, {cx: bx, cy: by, r: 6.5 * u, "stroke-width": 2.5 * u, visibility: "visible"}); }
 else M.cb.setAttribute("visibility", "hidden");
 if (V.follow && ax != null) { vb = {...vb, x: ax - vb.w / 2, y: ay - vb.h / 2}; msvg.setAttribute("viewBox", `${vb.x} ${vb.y} ${vb.w} ${vb.h}`); }
}
// Pointer and wheel moves set vb at once and redraw at most once per frame.
let viewAnim = 0, viewQueued = false, marksW = 0;
function setView(v, anim) {
 const my = ++viewAnim;
 if (!anim || CALM || !vb) { vb = v; if (!viewQueued) { viewQueued = true; requestAnimationFrame(() => { viewQueued = false; applyView(); }); } return; }
 const f = {...vb}, t0 = performance.now();
 const st = now => { if (my !== viewAnim) return; const k = Math.min(1, (now - t0) / 650), e = k === 1 ? 1 : 1 - 2 ** (-10 * k); vb = Object.fromEntries(Object.keys(v).map(q => [q, f[q] + (v[q] - f[q]) * e])); applyView(); if (k < 1) requestAnimationFrame(st); };
 requestAnimationFrame(st);
}
// Marks are sized in screen pixels, so they only need rebuilding when the zoom changes, not on a pan.
function applyView() { if (!vb) return; msvg.setAttribute("viewBox", `${vb.x} ${vb.y} ${vb.w} ${vb.h}`); if (Math.abs(vb.w - marksW) > marksW * 1e-3) mapMarks(); cars(); }
function mapKey() {
 const it = V.line === "gap" ? [[C.blue, t("key.awins")], [C.red, t("key.bwins")], [C.coast, t("key.even")]]
  : [[C.blue, t("key.full")], [C.blue2, t("key.part")], [C.red, t("key.brake")], [C.coast, t("key.coast")], [C.cream, t("key.bpoint"), 1]];
 $("key").replaceChildren(...it.map(([c, s, m]) => { const r = el("span"), i = el("i"); i.style.background = c; if (m) i.style.cssText += ";width:4px;height:14px;margin:0 7px"; r.append(i, s); return r; }));
 $("key").classList.toggle("hide", !V.key || !A);
 $("linev").textContent = t("line." + V.line);
}
const setFollow = on => { V.follow = on; $("follow").setAttribute("aria-pressed", on); };

// ---------- one distance axis for the gap and the inputs; a 140 px gutter on the left of each ----------
let X = d => d, PW = 1;
function axisX(W) { const [z0, z1] = V.z; PW = Math.max(1, W - GUT - 14); X = d => GUT + (d - z0) / (z1 - z0) * PW; }
function gapTool() {
 const body = $("gapbody"), W = body.clientWidth, H = body.clientHeight, [z0, z1] = V.z, svg = $("gsvg");
 axisX(W); svg.setAttribute("viewBox", `0 0 ${W} ${H}`); svg.replaceChildren(); $("marks").replaceChildren();
 const secA = S.lapA ? S.lapA.trace.sectors || [] : [], secB = S.lapB ? S.lapB.trace.sectors || [] : [];
 $("secchips").replaceChildren(...(compare() ? secA : []).map((v, s) => {
  const c = el("span", {class: "chip"}), dv = compare() && secB[s] != null ? v - secB[s] : null;
  const b = el("b", {}, dv == null ? (v < 60 ? v.toFixed(3) : fmtLap(v)) : signed(dv, 3)); if (dv != null) b.style.color = dv > 0 ? C.red : C.blue;
  c.append(t("sector.n", {n: s + 1}) + " ", b); return c;
 }));
 if (!A || H < 30) return;
 const top = 26, bot = H - 8, y0 = (top + bot) / 2;
 SB.forEach(d => { if (d > z0 && d < z1) svg.append(sv("line", {x1: X(d), x2: X(d), y1: top - 6, y2: bot, stroke: C.ink4, "stroke-dasharray": "2 4"})); });
 svg.append(sv("line", {x1: GUT, x2: GUT + PW, y1: y0, y2: y0, stroke: C.ink4}));
 if (!compare()) return;
 const inR = i => A.distance[i] >= z0 - 20 && A.distance[i] <= z1 + 20;
 let m = .05; for (let i = 0; i < N; i++) if (inR(i) && delta[i] != null) m = Math.max(m, Math.abs(delta[i]));
 const Y = v => y0 - (v ?? 0) / m * (bot - top) / 2;
 for (let i = 0; i < N - 1; i++) {
  if (!inR(i) || delta[i] == null || delta[i + 1] == null) continue;
  const s = delta[i + 1] - delta[i], x0 = X(A.distance[i]), x1 = X(A.distance[i + 1]);
  svg.append(sv("path", {d: `M${x0},${y0} L${x0},${Y(delta[i])} L${x1},${Y(delta[i + 1])} L${x1},${y0}Z`, fill: s > 0 ? C.red : C.blue, "fill-opacity": clamp(Math.abs(s) / .004, .15, .85)}));
 }
 let dl = ""; for (let i = 0; i < N; i++) if (inR(i) && delta[i] != null) dl += (dl ? "L" : "M") + X(A.distance[i]).toFixed(1) + "," + Y(delta[i]).toFixed(1);
 svg.append(sv("path", {d: dl, fill: "none", stroke: C.cream, "stroke-width": 1.6, "stroke-linejoin": "round"}));
 svg.append(sv("text", {x: 0, y: top + 10, "font-size": 12, fill: C.red}, t("gap.behind")), sv("text", {x: 0, y: bot - 2, "font-size": 12, fill: C.blue}, t("gap.ahead")));
 // triangles mark the stretches that cost (▲ red) or win (▼ blue) the most; click one to go there
 const segs = MINI.map(g => ({...g, dd: dAt(g.d1) - dAt(g.d0)}));
 const picks = [...segs.filter(g => g.dd > .01).sort((p, q) => q.dd - p.dd).slice(0, 3), ...segs.filter(g => g.dd < -.01).sort((p, q) => p.dd - q.dd).slice(0, 2)];
 $("marks").replaceChildren(...picks.filter(g => (g.d0 + g.d1) / 2 >= z0 && (g.d0 + g.d1) / 2 <= z1).map((g, i) => {
  const c = g.dd > 0 ? C.red : C.blue, b = el("button", {type: "button", class: "mk" + (CALM || !V.firstMarks ? " calm" : ""), "aria-label": t("gap.goto", {v: signed(g.dd, 3)})});
  b.style.left = X((g.d0 + g.d1) / 2) + "px"; b.style.setProperty("--i", i);
  b.innerHTML = `<svg viewBox="0 0 12 12">${g.dd > 0 ? SH.tri(c) : SH.down(c)}</svg>`; const n = el("span", {}, signed(g.dd, 2)); n.style.color = c; b.append(n);
  b.onclick = e => { e.stopPropagation(); focusOn(g.d0, g.d1); };
  return b;
 }));
 V.firstMarks = false;
}

const LANE = {speed: {g: ["circle", C.cream], w: 1.7, f: v => Math.round(cv("speed", v)), u: () => UNIT.speed},
 throttle: {g: ["half", C.blue], w: 1, p: 1, c: C.blue, f: v => Math.round(v * 100), u: () => "%"},
 brake: {g: ["sq", C.red], w: 1, p: 1, c: C.red, f: v => Math.round(v * 100), u: () => "%"},
 steer: {g: ["tri", C.cream], w: 1.1, mid: 1, f: v => Math.round(v), u: () => "°"},
 gear: {g: ["sq", C.ink2], w: .8, f: v => Math.round(v), u: () => ""}};
let laneText = {};
function inputsTool() {
 const body = $("inpbody"), W = body.clientWidth, H = body.clientHeight, [z0, z1] = V.z, svg = $("isvg");
 axisX(W); svg.setAttribute("viewBox", `0 0 ${W} ${H}`); svg.replaceChildren(); laneText = {};
 $("lanev").textContent = V.lanes.map(k => t("lane." + k)).join(" · ") || t("lane.none");
 if (!A || H < 30 || !V.lanes.length) return;
 const gap = 14, tw = V.lanes.reduce((s, k) => s + LANE[k].w, 0), avail = H - 8 - gap * (V.lanes.length - 1); let y = 4;
 for (const k of V.lanes) {
  const L = LANE[k], h = avail * L.w / tw, top = y, all = [...A[k], ...(B ? B[k] : [])].filter(v => v != null);
  let lo, hi; if (L.p) { lo = 0; hi = 1; } else if (L.mid) { const m = Math.max(5, ...all.map(Math.abs)); lo = -m; hi = m; } else { lo = Math.min(...all); hi = Math.max(...all); const p = (hi - lo) * .06 || 1; lo -= p; hi += p; }
  const Y = v => top + h - (clamp(v, lo, hi) - lo) / ((hi - lo) || 1) * h;
  svg.append(sv("line", {x1: GUT, x2: GUT + PW, y1: top + h, y2: top + h, stroke: C.line}));
  if (L.mid) svg.append(sv("line", {x1: GUT, x2: GUT + PW, y1: Y(0), y2: Y(0), stroke: C.line}));
  const g = sv("g", {transform: `translate(0 ${top + 3}) scale(1.05)`}); g.innerHTML = SH[L.g[0]](L.g[1]); svg.append(g);
  svg.append(sv("text", {x: 20, y: top + 13, "font-size": 14, fill: C.cream, "font-weight": 500}, t("lane." + k)));
  laneText[k] = sv("text", {x: 0, y: top + 32, "font-size": 13, fill: C.ink2}); svg.append(laneText[k]);
  const line = (tr, col, w, op) => { let d = ""; for (let i = 0; i < tr.distance.length; i++) { const v = tr[k][i], dd = tr.distance[i]; if (v != null && dd >= z0 - 20 && dd <= z1 + 20) d += (d ? "L" : "M") + X(dd).toFixed(1) + "," + Y(v).toFixed(1); }
   svg.append(sv("path", {d, fill: "none", stroke: col, "stroke-width": w, "stroke-opacity": op, "stroke-linejoin": "round"})); };
  const col = L.c || C.cream; if (B) line(B, col, 1.3, .4); line(A, col, 2.1, 1);
  y += h + gap;
 }
}
function focusOn(d0, d1) {
 const pad = (d1 - d0) * .8; V.z = [clamp(d0 - pad, 0, LEN), clamp(d1 + pad, 0, LEN)]; V.d = d0; setFollow(false);
 const pts = []; for (let i = 0; i < N; i++) if (A.distance[i] >= V.z[0] && A.distance[i] <= V.z[1] && A.x[i] != null) pts.push([A.x[i], -A.y[i]]);
 if (pts.length) setView(boxOf(pts), true);
 mapLine(); axis(); tick();
}
const axis = () => { gapTool(); inputsTool(); };
const PLAY = '<svg viewBox="0 0 24 24"><path d="M7 4.5v15l13-7.5z"/></svg>', PAUSE = '<svg viewBox="0 0 24 24"><rect x="5.5" y="4.5" width="4.5" height="15"/><rect x="14" y="4.5" width="4.5" height="15"/></svg>';
function tick() {
 const [z0, z1] = V.z, inV = !!A && V.d >= z0 && V.d <= z1, x = X(V.d) + "px";
 for (const id of ["ph1", "ph2"]) { $(id).style.left = x; $(id).style.opacity = inV ? 1 : 0; }
 const p = A ? V.d / LEN * 100 : 0;
 $("tlknob").style.top = p + "%"; $("tlfill").style.height = p + "%"; $("tl").setAttribute("aria-valuenow", Math.round(p));
 $("clock").innerHTML = A ? `<b>${fmtClock(tAt(V.d))}</b><br>${(V.d / 1000).toFixed(2)} km` : "";
 const gn = $("gapnow");
 if (compare()) { const g = dAt(V.d), c = g > 0 ? C.red : C.blue; gn.innerHTML = `${glyph(g > 0 ? "tri" : "down", c)}<b style="color:${c}">${signed(g, 3)} s</b>`; gn.prepend(t("gap.here") + " "); }
 else gn.replaceChildren();
 if (A) for (const k of V.lanes) if (laneText[k]) { const L = LANE[k], a = at(A, k, V.d), b = B ? at(B, k, distAtTime(B, tAt(V.d))) : null;
  laneText[k].textContent = `${L.f(a ?? 0)}${B ? " / " + L.f(b ?? 0) : ""} ${L.u()}`; }
 cars();
}

// ---------- playback ----------
let last = 0;
function frame(now) {
 if (!V.play || !A) return;
 const s = (tAt(V.d) + (last ? (now - last) / 1000 * V.rate : 0)) % LAPT; last = now; V.d = distAtTime(A, s);
 if (V.d > V.z[1] || V.d < V.z[0]) { const w = V.z[1] - V.z[0], a = clamp(V.d - w * .1, 0, LEN - w); V.z = [a, a + w]; if (w < LEN - 1) { mapLine(); axis(); } }
 tick(); requestAnimationFrame(frame);
}
export function setPlay(on) {
 V.play = !!on && !!A && S.screen === "lap"; last = 0;
 $("play").innerHTML = V.play ? PAUSE : PLAY; $("play").setAttribute("aria-label", t(V.play ? "play.pause" : "play.play")); $("play").disabled = !A;
 if (V.play) requestAnimationFrame(frame);
}

// ---------- everything on the page ----------
function all() { drawPair(); laps(); mapKey(); mapLine(); mapMarks(); axis(); tick(); }

function waiting() { const w = !S.history && S.live.state === "live" && !S.stints.length; $("wait").hidden = !w; $("wait").textContent = w ? t("analysis.waiting") : ""; }

// The laps changed (or the page opened): rebuild the drawings.
export function refreshLap() {
 derive(); waiting();
 if (S.screen !== "lap") return;
 layout(); shelf();
 mapBase(); if (!V.follow || !vb) vb = fitBox(); applyView(); all(); setPlay(V.play);
}

export function showLap() {
 for (const [id, ic, col, name] of TOOLS) { $("h-" + id).innerHTML = icon(ic, col); $("h-" + id).append(t(name)); }
 refreshLap();
}
export const leaveLap = () => { setPlay(false); $("pair").replaceChildren(); };

export function initLap() {
 const mb = $("mapbody"); let pan = null;
 mb.addEventListener("wheel", e => { if (!vb) return; e.preventDefault(); const r = msvg.getBoundingClientRect(), f = Math.exp(e.deltaY * .0015), px = vb.x + (e.clientX - r.left) / r.width * vb.w, py = vb.y + (e.clientY - r.top) / r.height * vb.h;
  const w = clamp(vb.w * f, 100, fitBox().w * 1.4), k = w / vb.w; setView({x: px - (px - vb.x) * k, y: py - (py - vb.y) * k, w, h: vb.h * k}); }, {passive: false});
 mb.addEventListener("pointerdown", e => { if (e.button !== 0 || e.target.closest("button") || !vb) return; e.preventDefault(); pan = {x: e.clientX, y: e.clientY, vb: {...vb}}; mb.setPointerCapture(e.pointerId); });
 mb.addEventListener("pointermove", e => { if (pan && !(e.buttons & 1)) pan = null; if (!pan) return; const k = upp(); setFollow(false); setView({...pan.vb, x: pan.vb.x - (e.clientX - pan.x) * k, y: pan.vb.y - (e.clientY - pan.y) * k}); });
 for (const ev of ["pointerup", "pointercancel", "lostpointercapture"]) mb.addEventListener(ev, () => pan = null);
 mb.addEventListener("dblclick", e => { if (!e.target.closest("button")) { setFollow(false); setView(fitBox(), true); } });
 $("fit").onclick = () => { setFollow(false); setView(fitBox(), true); };
 $("follow").onclick = () => { setFollow(!V.follow); if (V.follow && vb && vb.w > 600) { const k = 480 / vb.w; setView({...vb, w: vb.w * k, h: vb.h * k}); } cars(); };
 $("keyb").onclick = e => { V.key = !V.key; e.currentTarget.setAttribute("aria-pressed", V.key); mapKey(); };
 $("linedd").onclick = e => menu(e.currentTarget, [{v: "inputs", g: glyph("sq", C.red)}, {v: "gap", g: glyph("tri", C.yellow), off: !compare()}]
  .map(it => ({...it, label: t("line." + it.v), on: V.line === it.v})), v => { V.line = v; mapLine(); mapMarks(); mapKey(); });
 $("lanedd").onclick = e => menu(e.currentTarget, Object.entries(LANE).map(([k, L]) => ({v: k, label: t("lane." + k), g: glyph(L.g[0], L.g[1]), on: V.lanes.includes(k)})),
  k => { V.lanes = V.lanes.includes(k) ? V.lanes.filter(x => x !== k) : Object.keys(LANE).filter(x => x === k || V.lanes.includes(x)); inputsTool(); tick(); }, true);
 $("swap").onclick = () => { if (!S.b) return; [S.a, S.b] = [S.b, S.a]; loadLaps(); };
 for (const id of ["gapbody", "inpbody"]) {
  const box = $(id); let dragging = false;
  const toD = e => { const r = box.getBoundingClientRect(); return clamp(V.z[0] + (e.clientX - r.left - GUT) / PW * (V.z[1] - V.z[0]), 0, LEN - 1); };
  box.addEventListener("pointerdown", e => { if (e.button !== 0 || e.target.closest(".mk") || !A) return; dragging = true; box.setPointerCapture(e.pointerId); V.d = toD(e); setPlay(false); tick(); });
  box.addEventListener("pointermove", e => { if (dragging && !(e.buttons & 1)) dragging = false; if (dragging) { V.d = toD(e); tick(); } });
  for (const ev of ["pointerup", "pointercancel", "lostpointercapture"]) box.addEventListener(ev, () => dragging = false);
  box.addEventListener("wheel", e => { if (!A) return; e.preventDefault(); const c = toD(e), w = clamp((V.z[1] - V.z[0]) * Math.exp(e.deltaY * .0015), 150, LEN), f = (c - V.z[0]) / (V.z[1] - V.z[0]);
   const a = clamp(c - w * f, 0, LEN - w); V.z = [a, a + w]; mapLine(); axis(); tick(); }, {passive: false});
  box.addEventListener("dblclick", () => { V.z = [0, LEN]; mapLine(); axis(); tick(); setView(fitBox(), true); });
 }
 const tl = $("tl"); let drag = false;
 const toD = e => { const r = tl.getBoundingClientRect(); return clamp((e.clientY - r.top) / r.height, 0, .9999) * LEN; };
 const go = d => { if (!A) return; V.d = d; if (V.d < V.z[0] || V.d > V.z[1]) { const w = V.z[1] - V.z[0], a = clamp(V.d - w / 2, 0, LEN - w); V.z = [a, a + w]; if (w < LEN - 1) { mapLine(); axis(); } } tick(); };
 tl.addEventListener("pointerdown", e => { if (e.button !== 0) return; drag = true; tl.setPointerCapture(e.pointerId); setPlay(false); go(toD(e)); });
 tl.addEventListener("pointermove", e => { if (drag && !(e.buttons & 1)) drag = false; if (drag) go(toD(e)); });
 for (const ev of ["pointerup", "pointercancel", "lostpointercapture"]) tl.addEventListener(ev, () => drag = false);
 tl.addEventListener("keydown", e => { const k = {ArrowDown: 40, ArrowUp: -40}[e.key]; if (k) { e.preventDefault(); go(clamp(V.d + k, 0, LEN - 1)); } });
 $("play").onclick = () => setPlay(!V.play);
 $("speed").onclick = e => menu(e.currentTarget, [.25, .5, 1, 2].map(r => ({v: r, label: r + "×", on: V.rate === r})), r => { V.rate = r; $("spdv").textContent = r + "×"; });
 addEventListener("keydown", e => {
  if (S.screen !== "lap" || /INPUT|TEXTAREA|SELECT/.test(e.target.tagName)) return;
  const n = +e.key; if (n >= 1 && n <= 4 && !e.ctrlKey && !e.altKey) { toggle(TOOLS[n - 1][0]); return; }
  if (e.code === "Space" && e.target.tagName !== "BUTTON") { e.preventDefault(); setPlay(!V.play); }
  if ((e.key === "ArrowRight" || e.key === "ArrowLeft") && A && e.target !== tl) { V.d = clamp(V.d + (e.key === "ArrowRight" ? 20 : -20), 0, LEN - 1); tick(); }
 });
 // While a tool folds or opens the charts just stretch (preserveAspectRatio none); they redraw once the size settles.
 let settle = 0;
 const redraw = () => { clearTimeout(settle); settle = setTimeout(() => { if (S.screen !== "lap" || !A) return; if (V.z[1] - V.z[0] >= LEN - 1 && !V.follow) vb = fitBox(); applyView(); axis(); tick(); }, 120); };
 for (const id of ["lapwork", "t-map", "t-gap", "t-inp"]) new ResizeObserver(redraw).observe($(id));
 setPlay(false);
}
