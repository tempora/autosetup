/* Setup: balance per corner phase, the car from the side, stint numbers against the previous stint, damper histograms, and Next setup
   (feel sliders, flags, the changes with locks, Write setup). Nothing folds. Balance is steering degrees against
   the car's target: positive = understeer (blue), negative = oversteer (red); the dot is now, the ring after the
   changes. Stint numbers are per-lap means over flying laps. Damper speeds are mm/s, bump positive. The proposal comes from S.from, the last stint with laps by default. */
import {$, el, sv, clamp, fx, signed, cv, UNIT, api, onEvent, t, S, C, heading, menu, seg, showError, stintById, stintNo, fromStint, bestLap, fmtLap, when} from "./state.js";
import {CARS, family, drawSide} from "./cars.js";

let proposalTimer = null, proposalRunning = false, proposalAgain = false, searchTick = null;
export const scheduleProposal = () => { clearTimeout(proposalTimer); proposalTimer = setTimeout(loadProposal, 120); };

const fmtElapsed = ms => ms < 1000 ? `${Math.max(0, Math.round(ms))} ms` : `${(ms / 1000).toFixed(ms < 10000 ? 1 : 0)} s`;
const fmtCount = n => Number(n || 0).toLocaleString();

function searchText(sr) {
 const n = fmtCount(sr.candidates);
 if (sr.active) {
  switch (sr.stage) {
   case "balance": return sr.step > 0 ? t("search.balance_step", {step: sr.step, n}) : t("search.balance");
   case "hint": return t("search.hint", {n});
   case "dampers": return t("search.dampers", {n});
   case "labels": return t("search.labels");
   default: return t("search.loading");
  }
 }
 return sr.candidates > 0 ? t("search.done", {n}) : t("search.ready");
}

function syncProgress() {
 const box = $("sprog"); if (!box) return;
 const sr = S.search, active = sr.active, done = !active && sr.stage === "done";
 box.hidden = !active && !done;
 box.classList.toggle("run", active);
 box.classList.toggle("done", done);
 const pct = active ? Math.max(4, Math.min(99, Math.round(sr.fraction * 100))) : done ? 100 : 0;
 box.setAttribute("aria-valuenow", String(pct));
 const msg = $("sprog-msg"), tm = $("sprog-time"), fill = $("sprog-fill");
 if (msg) msg.textContent = searchText(sr);
 if (tm) tm.textContent = active || done ? fmtElapsed(sr.elapsedMs) : "";
 if (fill) fill.style.width = pct + "%";
}

onEvent("proposal-progress", ev => {
 if (!ev || !S.search.active || ev.stint !== S.search.stint) return;
 S.search.stage = ev.stage;
 S.search.step = ev.step || 0;
 S.search.candidates = ev.candidates || 0;
 S.search.fraction = Math.max(S.search.fraction, ev.fraction || 0);
 S.search.elapsedMs = Math.max(performance.now() - S.search.startedAt, ev.elapsed_ms || 0);
 syncProgress();
});

export async function loadProposal() {
 clearTimeout(proposalTimer);
 if (proposalRunning) { proposalAgain = true; return; }
 const st = fromStint();
 if (!st) {
  S.proposal = null;
  S.search = {active: false, stint: null, stage: null, step: 0, candidates: 0, fraction: 0, startedAt: 0, elapsedMs: 0};
  if (S.screen === "setup") renderSetup();
  return;
 }
 proposalRunning = true;
 const startedAt = performance.now();
 S.search = {active: true, stint: st.id, stage: "loading", step: 0, candidates: 0, fraction: 0.06, startedAt, elapsedMs: 0};
 clearInterval(searchTick);
 searchTick = setInterval(() => {
  if (!S.search.active) return;
  S.search.elapsedMs = performance.now() - startedAt;
  syncProgress();
 }, 50);
 setBusy(true);
 syncProgress();
 let pr = null, failed = null;
 try { pr = await api("/api/proposal?stint=" + st.id); } catch (e) { failed = e; } finally {
  proposalRunning = false;
  clearInterval(searchTick);
  searchTick = null;
 }
 if (proposalAgain) { proposalAgain = false; return loadProposal(); }
 S.proposalBusy = false;
 const totalMs = pr && typeof pr.search_ms === "number" ? pr.search_ms : performance.now() - startedAt;
 const totalCands = pr && pr.search ? (pr.search.candidates || 0) + (pr.search.damper_candidates || 0) : S.search.candidates;
 S.search = failed
  ? {active: false, stint: st.id, stage: null, step: 0, candidates: 0, fraction: 0, startedAt, elapsedMs: totalMs}
  : {active: false, stint: st.id, stage: "done", step: 0, candidates: totalCands, fraction: 1, startedAt, elapsedMs: totalMs};
 if (failed) showError(failed.message);
 S.proposal = pr;
 if (S.screen === "setup") renderSetup();
}

function setBusy(on) { S.proposalBusy = on; const l = document.querySelector("#nextbody .list"); if (l) l.classList.toggle("busy", on); const w = $("write"); if (w && on) w.disabled = true; const f = $("finalize"); if (f && on) f.disabled = true; setStatus(on ? "" : S.status); }
function setStatus(text, error) { const s = $("status"); if (!s) return; s.textContent = text || ""; s.classList.toggle("error", !!error); }

// ---------- balance: one scale per phase, oversteer left, understeer right ----------
const PHASES = ["braking", "entry", "mid", "exit"], BANDS = ["high", "low"];
function balance(box, plan) {
 const tg = plan && plan.target || {}, cells = tg.cells || {}, tol = tg.tolerance || {}, meas = (plan && plan.measured && plan.measured.cells) || {}, pred = (plan && plan.predicted) || {};
 if (!Object.keys(cells).length) { box.replaceChildren(el("div", {class: "empty"}, t("balance.none"))); return; }
 const M = 2.5, pct = v => ((clamp(v, -M, M) + M) / (2 * M) * 100).toFixed(2) + "%";
 const word = (v, band) => Math.abs(v) <= band ? t("balance.ontarget") : t(v > 0 ? "balance.us" : "balance.os", {v: Math.abs(v).toFixed(1)});
 const cls = (v, band) => Math.abs(v) <= band ? "" : v > 0 ? "us" : "os";
 let n = 0;
 box.replaceChildren(...BANDS.map(band => {
  const g = el("div", {class: "grp"}), ends = el("div", {class: "ends"}), e = el("div");
  e.append(el("span", {}, t("balance.left")), el("span", {}, t("balance.mid")), el("span", {}, t("balance.right")));
  ends.append(el("span"), e); g.append(el("h3", {}, t("band." + band)), ends);
  for (const ph of PHASES) {
   const c = `${ph}_${band}`, target = cells[c], m = meas[c] ? meas[c][0] : null, p = pred[c] ? pred[c][0] : null, B = tol[c] || 0.15;
   if (ph === "braking" && target == null && m == null) continue;  // no braking zone measured in this band
   const row = el("div", {class: "br"}), sc = el("div", {class: "scale"}), w = el("span", {class: "w"});
   row.append(el("span", {class: "phl"}, t("phase." + ph)), sc, w);
   sc.innerHTML = `<span class="tr"></span><span class="band" style="left:${pct(-B)};right:calc(100% - ${pct(B)})"></span><span class="mid"></span>`;
   if (target != null && m != null) {
    const now = m - target, aft = p != null ? p - target : now, moves = Math.abs(now - aft) > 0.05;
    if (moves) sc.insertAdjacentHTML("beforeend", `<span class="path" style="left:${pct(Math.min(now, aft))};right:calc(100% - ${pct(Math.max(now, aft))})"></span><span class="aft" style="left:${pct(aft)}"></span>`);
    sc.insertAdjacentHTML("beforeend", `<span class="now ${cls(now, B)}" style="left:${pct(now)};animation-delay:${.3 + n++ * .07}s"></span>`);
    w.append(el("b", {class: cls(now, B)}, word(now, B)));
    if (moves && word(now, B) !== word(aft, B)) w.append(" → " + word(aft, B));
    row.setAttribute("data-tip", t("tip.balancecell", {now: fx(m), target: fx(target), tol: fx(B), after: p == null ? "–" : fx(p)}));
   } else w.textContent = "–";
   g.append(row);
  }
  return g;
 }));
}

// ---------- dampers: velocity histograms per wheel, this stint against the one before ----------
function histOf(stint) { const k = `${stint}|${S.kerbs}`; if (!S.hists[k]) S.hists[k] = api(`/api/histograms?stint=${stint}&kerbs=${S.kerbs}&bin=10`).catch(() => null); return S.hists[k]; }

async function dampers(box) {
 const st = fromStint(), prev = st ? S.stints[S.stints.indexOf(st) - 1] : null, my = (box.seq = (box.seq || 0) + 1);
 const [cur, before] = await Promise.all([histOf(st.id), prev ? histOf(prev.id) : null]);
 if (my !== box.seq) return;
 if (!cur) { box.replaceChildren(el("div", {class: "empty"}, t("dampers.none"))); return; }
 box.replaceChildren(...["fl", "fr", "rl", "rr"].map(w => histogram(w, cur.wheels[w], before && before.wheels[w], cur.knee)));
}

function histogram(w, h, prev, knee) {
 const cell = el("div", {class: "hw"}), s = (h && h.stats) || {}, pct = v => v == null ? "–" : `${Math.round(v * 100)} %`, top = el("div", {class: "t"});
 top.append(el("b", {}, t("wheel." + w)), el("span", {}, t("dampers.stats", {bump: pct(s.bump), slow: pct(s.slow)})));
 const total = h ? h.counts.reduce((a, b) => a + b, 0) : 0, ax = el("div", {class: "ax"}), lim = 200;
 ax.append(el("span", {}, t("dampers.rebound", {v: lim})), el("span", {}, "0"), el("span", {}, t("dampers.bump", {v: lim})));
 if (!total) { cell.append(top, el("div", {class: "empty"}, t("dampers.nodata")), ax); return cell; }
 const W = 400, H = 100, X = v => (clamp(v, -lim, lim) + lim) / (2 * lim) * W, width = h.edges[1] - h.edges[0];
 const dens = (c, n) => c.map(k => k / n / width), d = dens(h.counts, total), ptot = prev ? prev.counts.reduce((a, b) => a + b, 0) : 0, pd = ptot ? dens(prev.counts, ptot) : null;
 const inside = (e, i) => Math.abs((e.edges[i] + e.edges[i + 1]) / 2) <= lim;
 const max = Math.max(...d.filter((_, i) => inside(h, i)), ...(pd ? pd.filter((_, i) => inside(prev, i)) : [0])) || 1;
 const steps = (e, v) => { let p = `M${X(-lim)} ${H}`; v.forEach((y, i) => { if (!inside(e, i)) return; const yy = (H - y / max * (H - 4)).toFixed(1); p += ` L${X(e.edges[i]).toFixed(1)} ${yy} L${X(e.edges[i + 1]).toFixed(1)} ${yy}`; }); return p + ` L${X(lim)} ${H}`; };
 const svg = sv("svg", {viewBox: `0 0 ${W} ${H}`, preserveAspectRatio: "none", "aria-hidden": "true"});
 svg.append(sv("rect", {x: X(-knee), y: 0, width: X(knee) - X(-knee), height: H, fill: C.panel2}), sv("line", {x1: W / 2, x2: W / 2, y1: 0, y2: H, stroke: C.ink4, "vector-effect": "non-scaling-stroke"}));
 if (pd) svg.append(sv("path", {d: steps(prev, pd), fill: "none", stroke: C.ink3, "stroke-width": 1.5, "vector-effect": "non-scaling-stroke"}));
 svg.append(sv("path", {d: steps(h, d), fill: C.cream, "fill-opacity": .1, stroke: C.cream, "stroke-width": 2, "vector-effect": "non-scaling-stroke"}),
  sv("line", {x1: 0, x2: W, y1: H - .5, y2: H - .5, stroke: C.line, "vector-effect": "non-scaling-stroke"}));
 cell.append(top, svg, ax);
 return cell;
}

// ---------- stint numbers: this stint against the previous one in the session ----------
// Scalar rows read [label, value of a stint, decimals]; wheel rows give {fl, fr, rl, rr}, axle rows {front, rear}.
// Tyre numbers are temperature differences: °F scales by 1.8 without an offset.
const dT = w => w && Object.fromEntries(Object.entries(w).map(([k, v]) => [k, v == null ? v : UNIT.temp === "°F" ? v * 1.8 : v]));
const STATS = [
 {key: "pace", rows: [
  ["best", s => s.summary.best, 3, fmtLap], ["median", s => s.summary.median, 3, fmtLap], ["sigma", s => s.summary.consistency, 3],
  ["vmax", s => s.stats.v_max_ms == null ? null : cv("speed", s.stats.v_max_ms * 3.6), 0], ["flat", s => s.stats.straight_time_s, 1]]},
 {key: "aids", rows: [["tc", s => s.stats.tc_s, 1], ["tcn", s => s.stats.tc_events, 1], ["cs", s => s.stats.cs_exit, 1]]},
 {key: "tyres", wheels: true, rows: [["crown", s => dT(s.stats.t_crown), 1], ["spread", s => dT(s.stats.t_spread), 1]]},
 {key: "platform", wheels: true, rows: [["rh", s => s.stats.rh_min_mm, 1],
  ["bottom", s => ({front: s.stats.bottoming_s, rear: s.stats.bottoming_rear_s}), 2],
  ["packers", s => { const p = s.stats.third_packers || {}; return {front: p.front == null ? null : p.front * 100, rear: p.rear == null ? null : p.rear * 100}; }, 0]]},
];
const WHEELS = ["fl", "fr", "rl", "rr"];
const delta = (a, b, d) => a == null || b == null ? "" : signed(+(a - b).toFixed(d) || 0, d);

function stats(box, st, prev) {
 if (!st.stats) { box.replaceChildren(el("div", {class: "empty"}, t("stats.none"))); return; }
 const grid = el("div", {class: "stgrid"});
 for (const g of STATS) {
  const tb = el("table", {class: g.wheels ? "stt wh" : "stt"}), head = el("tr");
  head.append(el("th"), ...(g.wheels ? WHEELS.map(w => t("wheel." + w)) : [t("stats.this"), t("stats.change")]).map(h => el("th", {}, h)));
  tb.append(head);
  for (const [k, get, d, f = v => fx(v, d)] of g.rows) {
   const now = get(st), was = prev ? get(prev) : null, tr = el("tr");
   const was1 = v => prev ? {"data-tip": t("stats.prevtip", {v: f(v)})} : {};
   tr.append(el("td", {class: "l", "data-tip": t(`tip.stats.${k}`)}, t("stats." + k, {speed: UNIT.speed, temp: UNIT.temp})));
   if (!g.wheels) tr.append(el("td", {class: "v"}, f(now)), el("td", {class: "d", ...was1(was)}, delta(now, was, d)));
   else {
    if (!now || Object.values(now).every(v => v == null)) continue;  // e.g. no third spring to reach its packers
    const span = "front" in now;
    tr.append(...(span ? ["front", "rear"] : WHEELS).map(w => {
     const td = el("td", {class: "v", colspan: span ? 2 : 1, ...was1(was && was[w])}, f(now[w])), dd = was ? delta(now[w], was[w], d) : "";
     if (dd) td.append(el("small", {}, dd));
     return td;
    }));
   }
   tb.append(tr);
  }
  const grp = el("div", {class: "stg"});
  grp.append(el("h3", {}, t("stats." + g.key)), tb);
  grid.append(grp);
 }
 box.replaceChildren(grid);
}

// ---------- the page ----------
const dir = c => Math.sign((c.after ?? 0) - (c.before ?? 0));
const LOCK = '<svg viewBox="0 0 24 24"><rect x="5" y="11" width="14" height="10" rx="1"/><path d="M8 11V7a4 4 0 0 1 8 0v4"/></svg>';
const UNLOCK = '<svg viewBox="0 0 24 24"><rect x="5" y="11" width="14" height="10" rx="1"/><path d="M8 11V7a4 4 0 0 1 7.5-2"/></svg>';
const FLOPPY = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M5 3.5h11.5l3.5 3.5v11.5a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-13a2 2 0 0 1 2-2z"/><path class="sh2" d="M7.5 3.5v5h7v-5"/><rect x="6.5" y="13" width="11" height="7.5" rx="1"/></svg>';

export function renderSetup() {
 for (const [id, k, c, key] of [["h-bal", "bal", C.yellow, "balance.title"], ["h-side", "side", C.blue, "side.title"], ["h-stats", "stats", C.blue, "stats.title"], ["h-damp", "damp", C.red, "dampers.title"], ["h-next", "sliders", C.cream, "next.title"]])
  heading(id, k, c, t(key));
 const st = fromStint(), pr = S.proposal && st && S.proposal.stint_id === st.id ? S.proposal : null, plan = pr && pr.plan;
 $("key2").innerHTML = `<span><i style="background:${C.cream}"></i>${t("dampers.this")}</span><span><i style="background:${C.ink3}"></i>${t("dampers.prev")}</span><span><i style="background:${C.panel2};height:10px;vertical-align:-1px"></i>${t("dampers.slow")}</span>`;
 seg($("kerbs"), ["off", "on", "both"], [t("kerbs.off"), t("kerbs.on"), t("kerbs.both")], S.kerbs, v => { S.kerbs = v; if (fromStint()) dampers($("dampbody")); });
 if (!S.session || !st) {
  $("balbody").replaceChildren(el("div", {class: "empty"}, t("stints.none")));
  for (const id of ["sidev", "statsbody", "dampbody", "nextbody"]) $(id).replaceChildren();
  $("fromv").textContent = ""; $("fromdd").disabled = true; $("why").disabled = true;
  return;
 }
 balance($("balbody"), plan);
 const car = CARS[family((pr && pr.car_class) || (S.session && S.session.car_class))];
 $("sidev").replaceChildren(); drawSide($("sidev"), plan && plan.platform, car);
 stats($("statsbody"), st, S.stints[S.stints.indexOf(st) - 1]);
 dampers($("dampbody"));
 renderNext(st, pr, plan);
}

function renderNext(st, pr, plan) {
 const box = $("nextbody"), n = pr ? pr.changes.length : 0;
 $("fromdd").disabled = false;
 $("fromv").textContent = pr ? t(n === 1 ? "next.sub1" : "next.sub", {n, stint: stintNo(st)}) : t("stint.n", {n: stintNo(st)});
 $("fromdd").onclick = e => menu(e.currentTarget, [...S.stints].reverse().filter(s => s.laps.some(l => !l.in_pits)).map(s => { const b = bestLap(s);
  return {v: s.id, label: t("stint.n", {n: stintNo(s)}), r: b ? fmtLap(b.time) : "", on: s.id === st.id}; }), v => { S.from = v; S.proposal = null; S.status = ""; loadProposal(); renderSetup(); });
 $("why").disabled = !(pr && pr.why); $("why").onclick = () => whyDialog(pr.why);
 const parts = [];
 const tg = S.feelTarget && plan && S.feelTarget.car_key === plan.car_key ? S.feelTarget : plan && plan.target;
 const feel = el("div", {class: "feel"});
 if (plan && tg) for (const [axis, neg, pos] of [["front", "feel.pointier", "feel.lazier"], ["rear", "feel.looser", "feel.safer"], ["fast", "feel.looser", "feel.planted"]])
  feel.append(feelSlider(axis, t("feel." + axis), t(neg), t(pos), tg));
 parts.push(feel);
 const flags = el("div", {class: "flags"}), r = st.rating || {};
 if (plan && tg) {
  const it = el("button", {type: "button", class: "flag", "aria-pressed": tg.anchor === "fingerprint" && !tg.front && !tg.rear && !tg.fast, "data-tip": t("tip.thisisit")});
  it.innerHTML = '<svg class="g" viewBox="0 0 12 12"><circle cx="6" cy="6" r="4.6" fill="none" stroke="currentColor" stroke-width="1.8"/></svg>'; it.append(t("feel.thisisit"));
  it.onclick = () => feelPost({lock: true}); flags.append(it);
 }
 const rate = (key, label) => { const b = el("button", {type: "button", class: "flag", "aria-pressed": !!r[key]}, t(label));
  b.onclick = async () => { try { st.rating = (await api("/api/rating", {file_name: st.file_name, [key]: !r[key]})).rating; scheduleProposal(); renderSetup(); } catch (e) { setStatus(e.message, true); } }; flags.append(b); };
 if (pr && pr.brake_pressure_by_feel) rate("lockups", "next.brakes");
 rate("kerbs_unstable", "next.kerbs");
 parts.push(flags);
 const prog = el("div", {class: "sprog", id: "sprog", role: "progressbar", "aria-valuemin": "0", "aria-valuemax": "100", "aria-valuenow": "0"});
 const prow = el("div", {class: "sprog-row"});
 prow.append(el("span", {class: "sprog-msg", id: "sprog-msg"}), el("span", {class: "sprog-time", id: "sprog-time"}));
 const pbar = el("div", {class: "sprog-bar"});
 pbar.append(el("span", {class: "sprog-fill", id: "sprog-fill"}));
 prog.append(prow, pbar);
 parts.push(prog);
 const q = plan && plan.short, wrap = el("div", {class: "list" + (S.proposalBusy ? " busy" : "")});
 if (q) {
  const sst = stintById(q.stint), row = el("div", {class: "short"});
  row.append(el("span", {}, t("next.short", {n: sst ? stintNo(sst) : "?"})), seg(null, [true, false], [t("next.undrivable"), t("next.fine")], q.undrivable, async v => {
   if (!sst) return; try { sst.rating = (await api("/api/rating", {file_name: sst.file_name, undrivable: v})).rating; await loadProposal(); } catch (e) { setStatus(e.message, true); } }));
  wrap.append(row);
 }
 const hot = (i, on) => document.querySelectorAll(`#s-setup [data-k="${i}"]`).forEach(e => e.classList.toggle("hot", on));
 for (const [i, c] of (pr ? pr.changes : []).entries()) {
  const li = el("div", {class: "li", "data-k": i, "data-tip": c.reason || null}), info = el("div"), d = dir(c);
  li.innerHTML = `<svg class="g" viewBox="0 0 12 12">${d ? `<path d="${d > 0 ? "M6 1 11.4 10.8H.6Z" : "M6 11 11.4 1.2H.6Z"}" fill="${C.cream}"/>` : ""}</svg>`;
  info.append(el("div", {class: "n"}, c.name), el("div", {class: "s"}, `${c.before_text} → ${c.approx ? "≈ " : ""}${c.after_text}`));
  const b = el("button", {type: "button", class: "lock", "aria-pressed": "false", "aria-label": t("lock.lock", {name: c.name}), title: t("tip.lock")}); b.innerHTML = UNLOCK;
  b.onclick = () => setLock(c.keys, true);
  li.append(info, b); li.onmouseenter = () => hot(i, true); li.onmouseleave = () => hot(i, false);
  wrap.append(li);
 }
 for (const l of (pr && pr.locks) || []) {
  const li = el("div", {class: "li locked"}), b = el("button", {type: "button", class: "lock", "aria-pressed": "true", "aria-label": t("lock.unlock", {name: l.name}), title: t("tip.unlock")}); b.innerHTML = LOCK;
  b.onclick = () => setLock([l.key], false); li.append(el("span"), el("div", {class: "n"}, l.name), b); wrap.append(li);
 }
 if (pr && !pr.changes.length && pr.why) wrap.append(el("div", {class: "empty"}, pr.why.headline || pr.why.text || ""));
 parts.push(wrap, el("div", {class: "status", id: "status"}));
 const foot = el("div", {class: "foot"}), lap = plan && plan.lap, tt = el("span", {class: "t"});
 if (lap && lap.delta != null) { tt.textContent = `${signed(lap.delta, 2)} s`; tt.append(el("small", {}, t("next.predicted", {sd: fx(lap.sd, 2)}))); }
 const fin = el("button", {type: "button", class: "flag finalize", id: "finalize", "data-tip": t("pack.tip")}, t("pack.button"));
 fin.disabled = S.proposalBusy;
 fin.onclick = () => finalizeDialog(st);
 const ready = !!(pr && pr.changes.length && pr.target && !pr.error), done = ready && S.written.has(pr.signature);
 const w = el("button", {type: "button", class: "write" + (done ? " done" : ""), id: "write"}); w.innerHTML = FLOPPY; w.append(el("span", {}, t(done ? "next.written" : "next.write")));
 w.disabled = !ready || done || S.proposalBusy;
 w.onclick = async () => { w.disabled = true; try { await api("/api/write", {stint: st.id, signature: pr.signature}); S.written.add(pr.signature); S.status = t("next.writtenmsg"); } catch (e) { S.status = ""; setStatus(e.message, true); await loadProposal(); return; } renderSetup(); };
 foot.append(tt, fin, w); parts.push(foot);
 box.replaceChildren(...parts);
 syncProgress();
 if (pr && pr.error) setStatus(pr.error, true); else setStatus(S.proposalBusy ? "" : S.status);
}

// The Why? popup: short natural-language summary of the proposal.
function whyDialog(w) {
 const scrim = el("div", {class: "scrim"}), dlg = el("div", {class: "dlg", role: "dialog", "aria-modal": "true"});
 const close = el("button", {type: "button", class: "sq", "aria-label": t("about.close"), title: t("about.close")}); close.innerHTML = '<svg viewBox="0 0 24 24"><path d="M18 6 6 18M6 6l12 12"/></svg>';
 const h = el("h3", {}, t("why.title")); h.append(close);
 dlg.append(h, el("p", {class: "why-head"}, w.headline || w.text || ""));
 const prose = (k, lines) => { if (!lines || !lines.length) return; dlg.append(el("h4", {}, t(k)), el("p", {class: "why-p"}, lines.join(" "))); };
 prose("why.observed", w.observed);
 if (w.changes && w.changes.length) {
  const ul = el("ul"); for (const l of w.changes) ul.append(el("li", {}, l));
  dlg.append(el("h4", {}, t("why.changes")), ul);
 }
 prose("why.effect", w.effect);
 prose("why.notes", w.notes || w.facts);
 scrim.append(dlg); document.body.append(scrim);
 const esc = e => { const top = [...document.querySelectorAll(".scrim:not([hidden])")].at(-1); if (e.key === "Escape" && top === scrim) { e.stopPropagation(); shut(); } };
 const shut = () => { scrim.remove(); document.removeEventListener("keydown", esc, true); };
 close.onclick = shut; scrim.onclick = e => { if (e.target === scrim) shut(); };
 document.addEventListener("keydown", esc, true); close.focus();
}

// Finalize setups dialog: preview Quali / Race / Safe trims and clean up untouched working files.
async function finalizeDialog(st) {
 const scrim = el("div", {class: "scrim"}), dlg = el("div", {class: "dlg pack-dlg", role: "dialog", "aria-modal": "true"});
 const close = el("button", {type: "button", class: "sq", "aria-label": t("about.close"), title: t("about.close")});
 close.innerHTML = '<svg viewBox="0 0 24 24"><path d="M18 6 6 18M6 6l12 12"/></svg>';
 const h = el("h3", {}, t("pack.title")); h.append(close);
 const best = bestLap(st), sub = el("p", {class: "pack-sub"}, best ? t("pack.fromlap", {stint: stintNo(st), lap: fmtLap(best.time)}) : t("pack.from", {stint: stintNo(st)}));
 const body = el("div", {}, el("div", {class: "empty"}, t("pack.loading")));
 dlg.append(h, sub, body); scrim.append(dlg); document.body.append(scrim);
 const esc = e => { const top = [...document.querySelectorAll(".scrim:not([hidden])")].at(-1); if (e.key === "Escape" && top === scrim) { e.stopPropagation(); shut(); } };
 const shut = () => { scrim.remove(); document.removeEventListener("keydown", esc, true); };
 close.onclick = shut; scrim.onclick = e => { if (e.target === scrim) shut(); };
 document.addEventListener("keydown", esc, true); close.focus();
 let pk;
 try { pk = await api("/api/pack?stint=" + st.id); }
 catch (e) { body.replaceChildren(el("div", {class: "status error"}, e.message)); return; }
 if (!scrim.isConnected) return;
 const trimBoxes = [], workBoxes = [];
 const tlist = el("div", {class: "pack-list"});
 for (const tr of pk.trims || []) {
  const ok = !tr.error;
  const item = el("label", {class: "pack-item" + (ok ? "" : " off")});
  const cb = el("input", {type: "checkbox"});
  cb.checked = ok && (tr.trim === "quali" || tr.trim === "race");
  cb.disabled = !ok;
  trimBoxes.push({trim: tr.trim, cb});
  const head = el("div", {class: "pack-head"});
  head.append(el("b", {}, tr.label), ok ? el("span", {class: "pack-file", title: tr.file || ""}, tr.file || "") : el("span", {class: "pack-err"}, tr.error));
  const diffs = el("div", {class: "pack-diffs"});
  if (tr.changes && tr.changes.length) {
   for (const c of tr.changes) diffs.append(el("span", {}, `${c.name}: ${c.before_text} → ${c.approx ? "≈ " : ""}${c.after_text}`));
  } else {
   diffs.append(el("span", {}, t("pack.nochanges")));
  }
  item.append(cb, head, diffs);
  if (tr.why) {
   const eff = (tr.why.effect || []).find(l => l.startsWith("Overall:")) || (tr.why.effect || [])[0] || "";
   const wr = el("div", {class: "pack-why"});
   if (eff) wr.append(el("span", {}, eff));
   const wb = el("button", {type: "button", class: "linkbtn"}, t("why.button"));
   wb.onclick = e => { e.preventDefault(); e.stopPropagation(); whyDialog(tr.why); };
   wr.append(wb);
   item.append(wr);
  }
  tlist.append(item);
 }
 const parts = [el("h4", {}, t("pack.trims")), tlist];
 const working = pk.working || [];
 if (working.length) {
  parts.push(el("h4", {}, t("pack.cleanup", {n: working.length})));
  const wlist = el("div");
  for (const w of working) {
   const row = el("label", {class: "pack-work"});
   const cb = el("input", {type: "checkbox"});
   cb.checked = pk.cleanup_working !== false && !w.modified;
   workBoxes.push({id: w.id, modified: !!w.modified, cb});
   const info = el("span", {class: "pw-name", title: w.file || ""}, w.file || "");
   const dt = when(w.written_at);
   if (dt.d) info.append(el("span", {class: "pw-sub"}, `${dt.d} ${dt.t}`.trim()));
   row.append(cb, info, w.modified ? el("span", {class: "pack-badge", "data-tip": t("pack.modifiedtip")}, t("pack.modified")) : el("span"));
   wlist.append(row);
  }
  parts.push(wlist);
 }
 const errBox = el("div", {class: "status error"});
 const foot = el("div", {class: "pack-foot"});
 const cancel = el("button", {type: "button", class: "flag"}, t("settings.cancel")); cancel.onclick = shut;
 const go = el("button", {type: "button", class: "btn p"});
 const syncBtn = () => {
  const nt = trimBoxes.filter(x => x.cb.checked).length, nw = workBoxes.filter(x => x.cb.checked).length;
  go.disabled = !nt && !nw;
  go.textContent = nt ? t(nt === 1 ? "pack.write1" : "pack.write", {n: nt}) : t("pack.cleanonly", {n: nw});
 };
 for (const x of [...trimBoxes, ...workBoxes]) x.cb.onchange = syncBtn;
 syncBtn();
 go.onclick = async () => {
  const trims = trimBoxes.filter(x => x.cb.checked).map(x => x.trim);
  const prune = workBoxes.filter(x => x.cb.checked).map(x => x.id);
  const force = workBoxes.filter(x => x.cb.checked && x.modified).map(x => x.id);
  if (!trims.length && !prune.length) return;
  go.disabled = true; go.textContent = t("pack.writing"); errBox.textContent = "";
  try {
   const r = await api("/api/pack-write", {stint: st.id, trims, prune, force});
   const wn = (r.written || []).length, pn = (r.pruned || []).length, sn = (r.skipped || []).length;
   const notes = [];
   if (wn) notes.push(t(wn === 1 ? "pack.done1" : "pack.done", {n: wn}));
   if (pn) notes.push(t(pn === 1 ? "pack.clean1" : "pack.cleaned", {p: pn}));
   if (sn) notes.push(t("pack.skipped", {s: sn}));
   const msg = notes.join(" ");
   S.status = msg;
   shut();
   setStatus(msg);
  } catch (e) {
   errBox.textContent = e.message;
   syncBtn();
  }
 };
 foot.append(cancel, go);
 parts.push(errBox, foot);
 body.replaceChildren(...parts);
}

async function setLock(keys, locked) { const st = fromStint(); if (!st) return; try { await api("/api/locks", {stint: st.id, keys, locked}); await loadProposal(); } catch (e) { setStatus(e.message, true); } }

// A feel slider: centred is "as it was", either end is the span (deg); the shaded middle
// is the dead zone, a move too small for the stint's measurement to act on.
function feelSlider(axis, q, neg, pos, tg) {
 const span = tg.span || 0.5, dz = Math.min(span, (tg.deadzone || {})[axis] || 0), v0 = tg[axis] || 0, dzp = dz / span * 50;
 const box = el("div", {class: "fs"}), ends = el("div", {class: "ends2"}), val = el("span", {class: "v"});
 const inp = el("input", {type: "range", min: -span, max: span, step: 0.025, value: v0, "aria-label": `${neg} / ${pos}`});
 inp.style.setProperty("--trk", `linear-gradient(to right, transparent calc(50% - 1px), ${C.ink3} calc(50% - 1px), ${C.ink3} calc(50% + 1px), transparent calc(50% + 1px)), linear-gradient(to right, ${C.panel2} ${50 - dzp}%, ${C.line} ${50 - dzp}%, ${C.line} ${50 + dzp}%, ${C.panel2} ${50 + dzp}%)`);
 const show = v => { const a = Math.abs(v); val.textContent = a < 1e-9 ? t("feel.asitwas") : `${v < 0 ? neg : pos} ${+a.toFixed(3)}°` + (a <= dz ? " · " + t("feel.small") : ""); val.classList.toggle("small", a > 1e-9 && a <= dz); };
 show(v0);
 inp.oninput = () => show(+inp.value);
 inp.onchange = () => feelPost({axis, value: +inp.value});
 inp.ondblclick = () => { inp.value = 0; show(0); feelPost({axis, value: 0}); };
 ends.append(el("span", {}, neg), val, el("span", {}, pos));
 box.append(el("span", {class: "q"}, q), inp, ends);
 return box;
}

let feelBusy = false;
async function feelPost(body) {
 const st = fromStint(); if (!st || feelBusy) return; feelBusy = true;
 try { const r = await api(body.lock ? "/api/lock" : "/api/feedback", {stint: st.id, ...body}); S.feelTarget = r.target; await loadProposal(); S.feelTarget = null; if (S.screen === "setup") renderSetup(); }
 catch (e) { setStatus(e.message, true); } finally { feelBusy = false; }
}
