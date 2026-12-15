/* The app shell: navigation, the one-second poll on /api/state (live session, imports, updates), and the
   pages without tools of their own: Home, History, Driver, Settings, About. Lap Analysis lives in lap.js,
   Setup in setup.js. Sessions open from Home, History or the live game; S.history marks one opened by hand. */
import {$, el, sv, loopPath, outlinePoints, fmtLap, fx, when, fmtStamp, api, ipc, LANGS, LANG, t, loadStrings, UNIT, setShortTracks, shortTrack, className, carName, showError,
 S, C, ICON, icon, heading, menu, seg, placeSegs} from "./state.js";
import {loadStints, refreshLap, showLap, leaveLap, initLap} from "./lap.js";
import {loadProposal, renderSetup} from "./setup.js";
import {openGuide, firstRun} from "./guide.js";

const SCREENS = ["home", "lap", "setup", "history", "driver", "settings"];

// ---------- screens and nav ----------
function show(screen) {
 if (S.screen === "lap" && screen !== "lap") leaveLap();
 S.screen = screen;
 for (const s of SCREENS) $("s-" + s).classList.toggle("on", s === screen);
 renderNav();
 if (screen === "home") loadHome();
 if (screen === "lap") showLap();
 if (screen === "setup") { if (!S.proposal) loadProposal(); renderSetup(); }
 if (screen === "history") loadHistory();
 if (screen === "driver") loadDriver();
 if (screen === "settings") loadSettings();
 requestAnimationFrame(placeSegs);
}

for (const b of document.querySelectorAll(".navlink[data-screen]")) b.onclick = () => { if (!b.disabled && !b.classList.contains("on")) show(b.dataset.screen); };
$("more").onclick = e => menu(e.currentTarget, [["driver", "menu.driver"], ["settings", "menu.settings"], ["guide", "menu.guide"], ["about", "menu.about"]].map(([v, k]) => ({v, label: t(k), on: S.screen === v})),
 v => v === "about" ? openAbout() : v === "guide" ? openGuide(show, guideSession) : show(v));
$("allhist").onclick = () => show("history");

function renderNav() {
 const has = !!S.session, o = S.live;
 for (const b of document.querySelectorAll(".navlink[data-screen]")) {
  b.classList.toggle("on", b.dataset.screen === S.screen);
  b.disabled = (b.dataset.screen === "lap" && !has && o.state !== "live") || (b.dataset.screen === "setup" && !has);
 }
 $("live").hidden = o.state !== "live";
 $("live-text").textContent = o.state === "live" ? t("nav.live", {session: o.session_name || o.track || ""}) : "";
 $("hist-back").hidden = !(S.history && o.state === "live");
}

$("hist-back").onclick = async () => {
 S.history = false;
 if (S.live.state === "live" && S.live.session) { await openSession(S.live.session, false); show("lap"); }
 else { S.session = null; S.stints = []; renderNav(); show("home"); }
};

// ---------- tooltips ----------
const tip = $("tip");
document.addEventListener("mouseover", e => { const x = e.target.closest("[data-tip]"); if (!x) { tip.style.display = "none"; return; } tip.textContent = x.getAttribute("data-tip"); tip.style.display = "block"; });
document.addEventListener("mousemove", e => { if (tip.style.display !== "block") return; tip.style.left = Math.min(e.clientX + 14, innerWidth - tip.offsetWidth - 8) + "px"; tip.style.top = Math.min(e.clientY + 14, innerHeight - tip.offsetHeight - 8) + "px"; });

// ---------- sessions ----------
async function openSession(id, history) {
 const sessions = (await api("/api/sessions")).sessions;
 S.session = sessions.find(s => s.id === id) || null;
 S.history = history && !!S.session;
 S.a = S.b = null; S.proposal = null; S.from = null; S.status = ""; S.open = new Set();
 renderNav();
 await loadStints(false);
}

// The walkthrough shows Lap Analysis and Setup on the newest session when none is open.
async function guideSession() {
 if (S.session) return;
 try { const s = (await api("/api/sessions")).sessions.filter(x => x.laps > 0).sort((a, b) => when(b.recorded_at).k.localeCompare(when(a.recorded_at).k))[0]; if (s) await openSession(s.id, true); } catch (e) {}
}

// ---------- the poll on /api/state (watcher, live session, updates) ----------
let importStamp = null, uiStamp = null, down = false, refreshing = false;  // uiStamp: changes when a debug build sees web/ edited
async function applyState(st) {
 S.state = st;
 renderUpdate(st.update);
 if (down || (uiStamp != null && st.ui && st.ui !== uiStamp)) { location.reload(); return; }
 if (st.ui) uiStamp = st.ui;
 const w = st.watcher || {};
 showError(w.last_error);
 if (st.live) {
  const o = st.live, was = S.live;
  S.live = o;
  if (!S.history && o.state === "live") {
   if (o.session && (!S.session || S.session.id !== o.session)) { await openSession(o.session, false); if (S.screen === "home") show("lap"); }
   else if (!o.session && S.screen === "home") show("lap");
  }
  if (was.state !== o.state) { renderNav(); refreshLap(); if (S.screen === "home") loadHome(); }
 }
 const stamp = `${w.imported}|${w.last_import}`, imported = importStamp !== null && stamp !== importStamp;
 importStamp = stamp;
 if (imported && S.session) {
  if (!S.history && S.live.session && S.live.session !== S.session.id) await openSession(S.live.session, false);
  else { if (!S.history) S.from = null; await loadStints(true); }
 }
 if (imported && S.screen === "home") loadHome();
}

async function refresh() {
 if (refreshing) return;
 refreshing = true;
 try { await applyState(await api("/api/state")); }
 catch (e) { down = true; }
 finally { refreshing = false; }
}

// ---------- home ----------
const daysAgo = (d, n) => { const x = new Date(d); x.setDate(x.getDate() - n); return x; };
const stampOf = d => `${t("fmt.date", {d: d.getDate(), m: d.getMonth() + 1, y: d.getFullYear()})} ${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
async function loadHome() {
 heading("h-cont", "cont", C.yellow, t("home.continue")); heading("h-status", "status", C.yellow, t("home.status"));
 heading("h-week", "week", C.blue, t("home.week")); heading("h-rec", "list", C.cream, t("home.recent"));
 let sessions = [];
 try { sessions = (await api("/api/sessions")).sessions; } catch (e) { showError(e.message); }
 const live = sessions.filter(s => s.laps > 0).sort((a, b) => when(b.recorded_at).k.localeCompare(when(a.recorded_at).k));
 // status
 const o = S.live, w = S.state && S.state.watcher, lv = el("span", {class: "hlive" + (o.state === "live" ? " on" : "")}); lv.append(el("i"),
  o.state === "live" ? t("nav.live", {session: o.session_name || o.track || ""}) : o.state === "menu" ? t("nav.menu_open") : t("nav.off"));
 const stat = (k, v) => { const r = el("div", {class: "hst"}); r.append(el("span", {}, t(k)), el("b", {}, v)); return r; };
 $("statbody").replaceChildren(lv, stat("home.sessions", String(sessions.length)), ...(w && w.last_import ? [stat("home.lastimport", stampOf(new Date(w.last_import * 1000)))] : []));
 // continue
 const cont = $("contbody");
 if (!live.length) { cont.className = "body contbody solo"; cont.replaceChildren(el("div", {class: "empty"}, t("home.start"))); }
 else {
  const last = live[0], lw = when(last.recorded_at), who = el("div", {class: "who"}), top = el("div"), car = el("div", {class: "car"}), best = el("div", {class: "best"});
  car.append(el("span", {}, last.model || last.car_name), el("span", {class: "cls"}, className(last.car_class)));
  best.append(el("b", {}, fmtLap(last.best)), el("span", {}, t("home.best", {date: lw.d})));
  top.append(el("div", {class: "trk"}, shortTrack(last.track)), car, best);
  const acts = el("div", {class: "acts"}), a1 = el("button", {type: "button", class: "btn p"}), a2 = el("button", {type: "button", class: "btn s"});
  a1.innerHTML = `<svg viewBox="0 0 24 24">${ICON.map(C.bg)}</svg>`; a1.append(t("home.open"));
  a2.innerHTML = `<svg viewBox="0 0 24 24">${ICON.sliders(C.cream)}</svg>`; a2.append(t("home.next"));
  a1.onclick = async () => { await openSession(last.id, true); show("lap"); }; a2.onclick = async () => { await openSession(last.id, true); show("setup"); };
  acts.append(a1, a2); who.append(top, acts);
  const mapBox = el("div", {class: "hmap"});
  cont.className = "body contbody"; cont.replaceChildren(who, mapBox);
  api("/api/trackmap?context=" + encodeURIComponent(last.context)).then(r => r && r.map && outline(mapBox, r.map)).catch(() => {});
  // this week: the seven days up to the last session
  const ws = daysAgo(lw.date, 6), wk = live.filter(s => when(s.recorded_at).date >= ws);
  $("weekbody").replaceChildren(...[[wk.length, "home.wk_sessions", "cont", C.yellow], [wk.reduce((a, s) => a + s.laps, 0), "home.wk_laps", "map", C.blue], [new Set(wk.map(s => s.track)).size, "home.wk_tracks", "week", C.red]]
   .map(([v, k, ic, c]) => { const d = el("div", {class: "wk"}); d.innerHTML = icon(ic, c, 20); d.append(el("b", {}, String(v)), el("span", {}, t(k))); return d; }));
 }
 if (!live.length) $("weekbody").replaceChildren();
 // recent: one row per car and track pair, newest first
 const seen = new Set(), rows = [];
 for (const s of live) {
  const k = s.car_name + "|" + s.track; if (seen.has(k)) continue; seen.add(k); if (seen.size > 6) break;
  const r = el("button", {type: "button", class: "rr", "data-tip": t("tip.openanalysis")}), car = el("span", {class: "s"});
  car.append(el("span", {}, s.model || s.car_name), el("span", {class: "cls"}, className(s.car_class)));
  r.append(el("span", {class: "t"}, shortTrack(s.track)), car, el("span", {class: "b"}, fmtLap(s.best)), el("span", {class: "d"}, when(s.recorded_at).d), el("span", {class: "arr"}));
  r.onclick = async () => { await openSession(s.id, true); show("lap"); };
  rows.push(r);
 }
 $("recbody").replaceChildren(...rows);
}

// The track of the last session from its recorded outline, the start line marked.
function outline(box, map) {
 const P = outlinePoints(map); if (!P.length) return;
 const xs = P.map(p => p[0]), ys = P.map(p => p[1]), pad = 40, x0 = Math.min(...xs) - pad, y0 = Math.min(...ys) - pad;
 const svg = sv("svg", {viewBox: `${x0} ${y0} ${Math.max(...xs) + pad - x0} ${Math.max(...ys) + pad - y0}`, preserveAspectRatio: "xMidYMid meet", "aria-label": map.layout});
 const d = loopPath(P);
 const line = sv("path", {d, fill: "none", stroke: C.cream, "stroke-width": 5, "stroke-linejoin": "round", pathLength: 1, style: "stroke-dasharray:1;animation:draw 1.8s cubic-bezier(.16,1,.3,1) .3s both"});
 line.addEventListener("animationend", () => line.removeAttribute("style"), {once: true});  // a dashed loop ends in square cuts at its start
 svg.append(sv("path", {d, fill: "none", stroke: C.panel2, "stroke-width": 26, "stroke-linejoin": "round"}),
  line,
  sv("circle", {cx: P[0][0], cy: P[0][1], r: 13, fill: C.yellow}));
 box.replaceChildren(svg);
}

// ---------- history: one group per car and track, sessions inside ----------
async function loadHistory() {
 let sessions = [];
 try { const r = await api("/api/sessions"); sessions = r.sessions; S.vehicles = r.vehicles || []; } catch (e) { showError(e.message); }
 const m = new Map();
 sessions.filter(s => s.laps > 0).forEach(s => { const k = s.car_name + "|" + s.track; if (!m.has(k)) m.set(k, {k, car: s.car_name, model: s.model || "", track: s.track, cls: className(s.car_class), rcls: s.car_class, unknown: new Set(), sess: []}); const g = m.get(k); g.sess.push(s); if (!s.model) g.unknown.add(s.livery); });
 S.groups = [...m.values()].map(g => { g.sess.sort((a, b) => when(b.recorded_at).k.localeCompare(when(a.recorded_at).k)); const bs = g.sess.map(s => s.best).filter(v => v != null); g.best = bs.length ? Math.min(...bs) : null; g.laps = g.sess.reduce((a, s) => a + s.laps, 0); g.last = when(g.sess[0].recorded_at); return g; });
 if (!S.hopen.size && S.groups.length) S.hopen.add([...S.groups].sort((a, b) => b.last.k.localeCompare(a.last.k))[0].k);
 renderHistory();
}

// A livery LMU's car list lacks (an older season): the driver says which car it is.
function pickCar(g, opts) {
 const row = el("label", {class: "pickcar"}), sel = el("select");
 sel.append(el("option", {value: ""}, t("history.pickcar")), ...opts.map(v => el("option", {value: v.folder}, v.name)));
 sel.onchange = async () => {
  if (!sel.value) return;
  sel.disabled = true;
  try { for (const livery of g.unknown) await api("/api/livery", {livery, vehicle: sel.value}); } catch (e) { showError(e.message); }
  await loadHistory();
 };
 row.append(el("span", {}, t("history.whichcar")), sel);
 return row;
}

// Best so far, session by session.
function spark(g) {
 const pts = [...g.sess].reverse().map(s => s.best).filter(v => v != null);
 if (pts.length < 2) return el("span", {class: "sub"}, t("history.one"));
 let run = Infinity; const pb = pts.map(v => (run = Math.min(run, v))), lo = Math.min(...pb), hi = Math.max(...pb), W = 150, H = 30, X = i => i / (pb.length - 1) * (W - 8) + 4, Y = v => hi === lo ? H / 2 : 4 + (v - lo) / (hi - lo) * (H - 8);
 const s = sv("svg", {class: "spark", viewBox: `0 0 ${W} ${H}`, "aria-label": t("history.trend")});
 s.append(sv("path", {d: pb.map((v, i) => `${i ? "L" : "M"}${X(i).toFixed(1)},${Y(v).toFixed(1)}`).join(""), fill: "none", stroke: C.cream, "stroke-width": 1.8, "stroke-linejoin": "round"}), sv("circle", {cx: X(pb.length - 1), cy: Y(pb.at(-1)), r: 3.5, fill: C.yellow}));
 return s;
}

function renderHistory() {
 const groups = S.groups || [], bar = $("histbar"), h = el("h2"); h.innerHTML = icon("list", C.cream); h.append(t("nav.history"));
 const search = el("label", {class: "search"}), inp = el("input", {type: "search", placeholder: t("history.search"), "aria-label": t("history.search")});
 inp.value = S.hq; inp.oninput = () => { S.hq = inp.value; renderList(); };
 search.innerHTML = '<svg viewBox="0 0 24 24"><circle cx="11" cy="11" r="7"/><path d="m20 20-4-4"/></svg>'; search.append(inp);
 const classes = ["all", ...[...new Set(groups.map(g => g.cls))].sort()], count = el("span", {class: "count"});
 bar.replaceChildren(h, search, seg(null, classes, classes.map(c => c === "all" ? t("history.all") : c), S.hcls, v => { S.hcls = v; renderList(); }),
  seg(null, ["recent", "track", "laps"], [t("history.recent"), t("history.track"), t("history.mostlaps")], S.hsort, v => { S.hsort = v; renderList(); }), el("span", {class: "sp"}), count);
 const list = $("history");
 function renderList() {
  const q = S.hq.trim().toLowerCase();
  const gs = groups.filter(g => (S.hcls === "all" || g.cls === S.hcls) && (!q || (g.car + " " + g.model + " " + g.track + " " + shortTrack(g.track)).toLowerCase().includes(q)));
  gs.sort(S.hsort === "track" ? (a, b) => shortTrack(a.track).localeCompare(shortTrack(b.track)) : S.hsort === "laps" ? (a, b) => b.laps - a.laps : (a, b) => b.last.k.localeCompare(a.last.k));
  count.textContent = t("history.count", {n: gs.length, s: gs.reduce((a, g) => a + g.sess.length, 0)});
  if (!gs.length) { list.replaceChildren(el("div", {class: "empty"}, groups.length ? t("history.nomatch") : t("history.none"))); return; }
  list.replaceChildren(...gs.map(g => {
   const open = S.hopen.has(g.k), d = el("div", {class: "hgrp" + (open ? " open" : "")}), hb = el("button", {type: "button", class: "gh", "aria-expanded": open});
   const tc = el("div"); tc.append(el("div", {class: "t"}, shortTrack(g.track)), el("div", {class: "sub"}, g.track));
   const cc = el("div"), car = el("div", {class: "car"}); car.append(el("span", {}, g.model || g.car), el("span", {class: "cls"}, g.cls)); cc.append(car); if (g.model) cc.append(el("div", {class: "sub"}, g.car));
   const n1 = el("div", {class: "num"}, String(g.sess.length)); n1.append(el("small", {}, t(g.sess.length === 1 ? "history.session" : "history.sessions")));
   const n2 = el("div", {class: "num"}, fmtLap(g.best)); n2.append(el("small", {}, t(g.laps === 1 ? "stint.lap" : "stint.laps", {n: g.laps})));
   const sp = el("div"); sp.append(spark(g));
   const dt = el("div", {class: "date"}, g.last.d); dt.append(el("div", {class: "sub"}, g.last.t));
   hb.append(tc, cc, n1, n2, sp, dt, el("span", {class: "arr"}));
   hb.onclick = () => { S.hopen.has(g.k) ? S.hopen.delete(g.k) : S.hopen.add(g.k); renderList(); };
   d.append(hb);
   if (open) {
    const opts = (S.vehicles || []).filter(v => v.class === g.rcls);
    if (g.unknown.size && opts.length) d.append(pickCar(g, opts));
    const ss = el("div", {class: "hsess"}), hd = el("div", {class: "shead"});
    for (const k of ["history.h_session", "history.h_stints", "history.h_laps", "history.h_best", "history.h_tobest"]) hd.append(el("span", {}, t(k)));
    hd.append(el("span")); ss.append(hd);
    for (const s of g.sess) {
     const w = when(s.recorded_at), pb = s.best === g.best, r = el("button", {type: "button", class: "sr", "data-tip": t("tip.openanalysis")}), dd = el("span", {}, w.d + " ");
     dd.append(el("span", {class: "k"}, w.t));
     r.append(dd, el("span", {}, String(s.stints)), el("span", {}, String(s.laps)), el("span", {class: pb ? "pb" : ""}, fmtLap(s.best)), el("span", {class: "d"}, pb ? t("history.isbest") : `+${fx(s.best - g.best, 3)} s`), el("span", {class: "arr"}));
     r.onclick = async () => { await openSession(s.id, true); show("lap"); };
     ss.append(r);
    }
    d.append(ss);
   }
   return d;
  }));
 }
 renderList();
 requestAnimationFrame(placeSegs);
}

// ---------- driver: each car's fingerprint on three feel axes ----------
async function loadDriver() {
 heading("h-driver", "driver", C.yellow, t("menu.driver"));
 const box = $("driver");
 let d; try { d = await api("/api/driver"); } catch (e) { showError(e.message); return; }
 if (!d.classes.length) { box.replaceChildren(el("div", {class: "empty"}, t("stints.none"))); return; }
 const COLS = [C.yellow, C.blue, C.red, C.cream];
 const say = (v, neg, pos) => v == null ? t("driver.nofast") : Math.abs(v) < 0.005 ? t("driver.asusual") : `${t(v < 0 ? neg : pos)} ${fx(Math.abs(v), 2)}°`;
 const grid = el("div", {class: "drvgrid"});
 grid.append(...d.classes.map(c => {
  const sec = el("div", {class: "drv"}), h = el("h3", {}, className(c.car_class)); h.append(el("small", {}, t("stint.laps", {n: c.laps}))); sec.append(h);
  if (!c.cars.length) { sec.append(el("div", {class: "empty"}, t("driver.none"))); return sec; }
  const col = i => COLS[i % COLS.length], step = c.step || 0.25, M = c.span || 2 * step, OUT = 26;
  const W = 600, H = 500, cx = W / 2, cy = H / 2 + 6, R = 180, AX = [
   {k: "front", a: -90, pos: "feel.lazier", neg: "feel.pointier", name: "driver.front"},
   {k: "rear", a: -30, pos: "feel.safer", neg: "feel.looser", name: "driver.rear"},
   {k: "fast", a: -150, pos: "feel.planted", neg: "feel.looser", name: "driver.fast"}];
  const rad = v => { const a = Math.abs(v); return Math.sign(v) * (a <= M ? a / M * R : R + OUT * (1 - M / a)); };
  const pt = (ax, v, r = rad(v)) => { const th = ax.a * Math.PI / 180; return [cx + r * Math.cos(th), cy + r * Math.sin(th)]; };
  const s = sv("svg", {viewBox: `0 0 ${W} ${H}`, role: "img"});
  const ring = r => Array.from({length: 6}, (_, i) => { const th = (i * 60 - 90) * Math.PI / 180; return `${cx + r * Math.cos(th)},${cy + r * Math.sin(th)}`; }).join(" ");
  s.append(sv("polygon", {points: ring(R + OUT + 6), fill: C.panel2}));
  for (let k = step; k <= M + 1e-9; k += step) { const edge = k + step > M + 1e-9; s.append(sv("polygon", {points: ring(k / M * R), fill: "none", stroke: edge ? C.ink3 : C.line, "stroke-dasharray": edge ? "4 4" : null})); }
  for (const ax of AX) {
   const [x1, y1] = pt(ax, 0, R + OUT), [x2, y2] = pt(ax, 0, -R - OUT); s.append(sv("line", {x1, y1, x2, y2, stroke: C.ink4}));
   for (const [v, key] of [[M, ax.pos], [-M, ax.neg]]) {
    const [x, y] = pt(ax, 0, Math.sign(v) * (R + OUT + 22)), anchor = Math.abs(x - cx) < 5 ? "middle" : x < cx ? "end" : "start", up = y < cy;
    s.append(sv("text", {x, y: y + (up ? -4 : 12), "text-anchor": anchor, fill: C.cream, "font-size": 14, "font-weight": 500}, t(key)), sv("text", {x, y: y + (up ? 13 : 29), "text-anchor": anchor, fill: C.ink3, "font-size": 12}, t(ax.name)));
   }
  }
  s.append(sv("circle", {cx, cy, r: 4, fill: C.ink3}));
  c.cars.forEach((x, i) => {
   const ps = AX.map(ax => pt(ax, x[ax.k] ?? 0)), g = sv("g", {"data-tip": [carName(x.car_key), ...AX.map(ax => `${t(ax.name)}: ${say(x[ax.k], ax.neg, ax.pos)}`)].join(" · ")});
   g.append(sv("polygon", {points: ps.map(p => p.join(",")).join(" "), fill: col(i), "fill-opacity": .14, stroke: col(i), "stroke-width": 2.5, "stroke-linejoin": "round"}));
   ps.forEach(([px, py], j) => { const v = x[AX[j].k]; if (v == null) return; const far = Math.abs(v) > M;
    g.append(sv("circle", {cx: px, cy: py, r: 6, fill: far ? C.panel : col(i), stroke: far ? col(i) : C.panel, "stroke-width": far ? 3 : 2}));
    if (far) { const right = px >= cx; g.append(sv("text", {x: px + (right ? 12 : -12), y: py + 4, "text-anchor": right ? "start" : "end", fill: col(i), "font-size": 12.5, "font-weight": 600}, `${fx(Math.abs(v), 2)}°`)); } });
   s.append(g);
  });
  const lines = el("div");
  c.cars.forEach((x, i) => { const l = el("div", {class: "carl", "data-tip": `${x.layout} · ${fmtStamp(x.created_at)}`}), b = el("b"), dot = el("span", {class: "d"}); dot.style.background = col(i);
   b.append(dot, carName(x.car_key)); l.append(b, el("span", {}, x.line)); for (const ax of AX) l.append(el("span", {class: "ax"}, `${t(ax.name)}: ${say(x[ax.k], ax.neg, ax.pos)}`)); lines.append(l); });
  const wrap = el("div", {class: "wrap"}); wrap.append(s, lines); sec.append(wrap); return sec;
 }));
 box.replaceChildren(grid);
}

// ---------- settings ----------
const FOLDER = {install: "settings.f_install", telemetry: "settings.f_telemetry", settings: "settings.f_settings", database: "settings.f_database"};
let confirmForget = null, dataStatus = "";
async function loadSettings() { heading("h-settings", "gear", C.ink2, t("menu.settings")); try { S.settings = await api("/api/settings"); Object.assign(UNIT, S.settings.units); setShortTracks(S.settings.short_tracks); } catch (e) { showError(e.message); return; } renderSettings(); }
async function putSettings(body) { try { S.settings = await api("/api/settings", body); Object.assign(UNIT, S.settings.units); } catch (e) { showError(e.message); return; } renderSettings(); if (body.units || body.single_working_slot !== undefined) { S.proposal = null; if (S.screen === "setup") await loadProposal(); } }
const row = (label, mid, right) => { const r = el("div", {class: "row"}); r.append(el("span", {class: "k"}, label), mid || el("span"), right || el("span")); return r; };
const sec = (title, ...rows) => { const s = el("div", {class: "sec"}); s.append(el("h3", {}, title), ...rows); return s; };
const tb = (label, warn) => el("button", {type: "button", class: "flag" + (warn ? " warn" : "")}, label);

function renderSettings() {
 const st = S.settings, box = $("settings"); if (!st) return;
 const ch = st.unit_choices, langs = Object.keys(LANGS);
 const units = sec(t("settings.units"),
  row(t("settings.speed"), null, seg(null, ch.speed, ch.speed, st.units.speed, v => putSettings({units: {speed: v}}))),
  row(t("settings.temp"), null, seg(null, ch.temp, ch.temp, st.units.temp, v => putSettings({units: {temp: v}}))),
  row(t("settings.pressure"), null, seg(null, ch.pressure, ch.pressure, st.units.pressure, v => putSettings({units: {pressure: v}}))));
 if (langs.length > 1) units.append(row(t("settings.language"), null, seg(null, langs, langs.map(l => LANGS[l]), LANG, async v => { try { localStorage.setItem("autosetup.lang", v); } catch (e) {} await loadStrings(); renderNav(); show(S.screen); })));
 const tp = st.templates || {}, target = S.proposal && S.proposal.target;
 const tpl = (key, label, preview) => { const f = el("label", {class: "field"}), i = el("input", {type: "text", value: tp[key] ?? tp["default_" + key], placeholder: key === "notes" ? t("settings.nonotes") : null, spellcheck: "false", "aria-label": label});
  i.onchange = async () => { await putSettings({templates: {[key]: key === "notes" ? i.value : i.value || tp["default_" + key]}}); S.proposal = null; if (S.screen === "setup") await loadProposal(); renderSettings(); }; f.append(i, el("span", {class: "prev"}, preview || "")); return row(label, f); };
 const files = sec(t("settings.files"),
  tpl("name", t("settings.name"), target && target.file),
  tpl("final", t("settings.finalname")),
  row(t("settings.tokens"), el("span", {class: "path"}, t("settings.tokenhint"))),
  tpl("notes", t("settings.desc"), target && target.notes),
  row(t("settings.cleanup_working"), null, seg(null, [true, false], [t("settings.on"), t("settings.off")], st.cleanup_working !== false, v => putSettings({cleanup_working: v}))),
  row(t("settings.single_slot"), el("span", {class: "path"}, t("settings.single_slottip")), seg(null, [false, true], [t("settings.off"), t("settings.on")], !!st.single_working_slot, v => putSettings({single_working_slot: v}))));
 const data = sec(t("settings.data"));
 for (const f of st.folders) { const o = tb(t("settings.open")); o.disabled = !f.path; o.onclick = async () => { try { await api("/api/open-folder", {which: f.which}); } catch (e) { showError(e.message); } }; data.append(row(t(FOLDER[f.which] || f.which), el("span", {class: "path", title: f.path || ""}, f.path || "–"), o)); }
 const imp = tb(t("settings.import")); imp.onclick = async () => { imp.disabled = true; try { const r = await api("/api/import", {}); dataStatus = t("settings.imported", {n: r.imported}); } catch (e) { showError(e.message); } renderSettings(); };
 const rec = tb(st.recomputing ? t("settings.recomputing") : t("settings.recompute")); rec.disabled = st.recomputing;
 rec.onclick = async () => { try { await api("/api/recompute", {}); } catch (e) { showError(e.message); return; } await loadSettings(); pollRecompute(); };
 const acts = el("div", {class: "acts"}); acts.append(imp, rec);
 data.append(row(t("settings.recordings"), el("span", {class: "path"}, st.recomputing ? t("settings.recomputing") : dataStatus || t("settings.uptodate")), acts));
 const wc = st.working_count || 0, cln = tb(t("settings.cleanup_btn")); cln.disabled = !wc; cln.onclick = openWorkingCleanup;
 data.append(row(t("settings.working"), el("span", {class: "path"}, wc === 0 ? t("settings.working_none") : wc === 1 ? t("settings.working_one") : t("settings.working_n", {n: wc})), cln));
 const prof = sec(t("settings.profile")), fps = st.fingerprints || [];
 if (!fps.length) prof.append(el("div", {class: "empty"}, t("driver.none")));
 for (const f of fps) {
  const info = el("span", {class: "path"}, `${className(f.car_class)} · ${f.layout} · ${fmtStamp(f.created_at)}`);
  if (confirmForget === f.car_key) {
   const a2 = el("div", {class: "acts"}), no = tb(t("settings.cancel")), yes = tb(t("settings.confirmforget"), true);
   no.onclick = () => { confirmForget = null; renderSettings(); }; yes.onclick = async () => { confirmForget = null; try { await api("/api/forget", {car_key: f.car_key}); } catch (e) { showError(e.message); } S.proposal = null; await loadSettings(); };
   a2.append(no, yes); prof.append(row(carName(f.car_name || f.car_key), info, a2));
  } else { const b = tb(t("settings.forget"), true); b.onclick = () => { confirmForget = f.car_key; renderSettings(); }; prof.append(row(carName(f.car_name || f.car_key), info, b)); }
 }
 const grid = el("div", {class: "sets"}); grid.append(units, files, data, prof);
 box.replaceChildren(grid);
 requestAnimationFrame(placeSegs);
}

async function pollRecompute() { await loadSettings(); if (S.settings && S.settings.recomputing) setTimeout(pollRecompute, 1000); }

async function openWorkingCleanup() {
 const scrim = el("div", {class: "scrim"}), dlg = el("div", {class: "dlg pack-dlg", role: "dialog", "aria-modal": "true"});
 const close = el("button", {type: "button", class: "sq", "aria-label": t("about.close"), title: t("about.close")});
 close.innerHTML = '<svg viewBox="0 0 24 24"><path d="M18 6 6 18M6 6l12 12"/></svg>';
 const h = el("h3", {}, t("settings.cleanup_title")); h.append(close);
 const body = el("div", {}, el("div", {class: "empty"}, t("pack.loading")));
 dlg.append(h, body); scrim.append(dlg); document.body.append(scrim);
 const esc = e => { const top = [...document.querySelectorAll(".scrim:not([hidden])")].at(-1); if (e.key === "Escape" && top === scrim) { e.stopPropagation(); shut(); } };
 const shut = () => { scrim.remove(); document.removeEventListener("keydown", esc, true); };
 close.onclick = shut; scrim.onclick = e => { if (e.target === scrim) shut(); };
 document.addEventListener("keydown", esc, true); close.focus();
 let data;
 try { data = await api("/api/working-setups"); }
 catch (e) { body.replaceChildren(el("div", {class: "status error"}, e.message)); return; }
 if (!scrim.isConnected) return;
 const list = data.working || [];
 if (!list.length) { body.replaceChildren(el("div", {class: "empty"}, t("settings.cleanup_empty"))); await loadSettings(); return; }
 const boxes = [], wrap = el("div");
 for (const w of list) {
  const r = el("label", {class: "pack-work"});
  const cb = el("input", {type: "checkbox"}); cb.checked = !w.modified;
  boxes.push({id: w.id, modified: !!w.modified, cb});
  const info = el("span", {class: "pw-name", title: w.file || ""}, w.file || "");
  const meta = [w.folder, when(w.written_at).d].filter(Boolean).join(" · ");
  if (meta) info.append(el("span", {class: "pw-sub"}, meta));
  r.append(cb, info, w.modified ? el("span", {class: "pack-badge", "data-tip": t("pack.modifiedtip")}, t("pack.modified")) : el("span"));
  wrap.append(r);
 }
 const errBox = el("div", {class: "status error"}), foot = el("div", {class: "pack-foot"});
 const cancel = tb(t("settings.cancel")); cancel.onclick = shut;
 const del = tb("", true);
 const sync = () => {
  const n = boxes.filter(x => x.cb.checked).length;
  del.disabled = !n;
  del.textContent = t(n === 1 ? "settings.cleanup_delete1" : "settings.cleanup_delete", {n});
 };
 for (const x of boxes) x.cb.onchange = sync;
 sync();
 del.onclick = async () => {
  const prune = boxes.filter(x => x.cb.checked).map(x => x.id);
  const force = boxes.filter(x => x.cb.checked && x.modified).map(x => x.id);
  if (!prune.length) return;
  del.disabled = true; errBox.textContent = "";
  try {
   await api("/api/working-cleanup", {prune, force});
   shut();
   await loadSettings();
  } catch (e) { errBox.textContent = e.message; sync(); }
 };
 foot.append(cancel, del);
 body.replaceChildren(wrap, errBox, foot);
}

// ---------- about ----------
async function openAbout() {
 $("about").hidden = false; $("about-close").focus();
 const b = $("about-body"); b.replaceChildren();
 try { const a = await api("/api/about"); for (const [k, v] of [["about.version", a.build ? `${a.version} (${a.build})` : a.version], ["about.metrics", a.metrics_version], ["about.database", a.database], ["about.recordings", a.recordings], ["about.laps", a.laps]]) b.append(el("dt", {}, t(k)), el("dd", {}, String(v ?? "–"))); }
 catch (e) { b.append(el("dd", {}, e.message)); }
 if (ipc && S.state && S.state.update) renderAboutUpdate(S.state.update); else $("about-upd").hidden = true;
}

// ---------- updates (desktop app only): a pill in the top bar when a release is out, details in About ----------
function renderUpdate(u) {
 const b = $("upd"), on = !!(u && u.available && !u.dismissed && u.installing == null);
 b.hidden = !on; if (on) { b.textContent = t("upd.pill", {v: u.available.version}); b.onclick = openAbout; }
 if (!$("about").hidden && u) renderAboutUpdate(u);
}

function renderAboutUpdate(u) {
 const box = $("about-upd"); box.hidden = false; box.replaceChildren(el("h4", {}, t("upd.title")));
 const line = s => box.append(el("p", {}, s)), acts = el("div", {class: "acts"});
 const btn = (key, warn, fn) => { const x = tb(t(key), warn); x.onclick = async () => { x.disabled = true; try { await fn(); } catch (e) { line(t("upd.failed", {e: e.message})); x.disabled = false; } }; acts.append(x); };
 if (!u.enabled) { line(t("upd.off")); return; }
 if (u.installing != null) { line(t("upd.installing", {p: `${Math.round(u.installing * 100)} %`})); return; }
 if (u.available) {
  line(t("upd.new", {v: u.available.version, cur: u.current}));
  if (u.available.notes) box.append(el("pre", {}, u.available.notes));
  btn("upd.install", false, async () => { const poll = setInterval(refresh, 500); try { await ipc("update_install"); } finally { clearInterval(poll); } });
  if (!u.dismissed) btn("upd.later", false, async () => renderUpdate(await ipc("update_dismiss")));
 } else if (u.checking) line(t("upd.checking"));
 else if (u.error) line(t("upd.failed", {e: u.error}));
 else if (u.checked) line(t("upd.uptodate", {v: u.current}));
 btn("upd.check", false, async () => renderUpdate(await ipc("update_check")));
 box.append(acts);
}

$("about-close").onclick = () => { $("about").hidden = true; };
$("about").addEventListener("click", e => { if (e.target === $("about")) $("about").hidden = true; });
document.addEventListener("keydown", e => {
 if (e.key === "Escape" && !$("about").hidden) $("about").hidden = true;
 if (e.key === "F5" || (e.ctrlKey && e.key.toLowerCase() === "r")) { e.preventDefault(); location.reload(); }
});

// ---------- start ----------
initLap();
(async () => {
 await loadStrings();
 try { const st = await api("/api/state"); S.state = st; uiStamp = st.ui || null; const w = st.watcher || {}; showError(w.last_error); importStamp = `${w.imported}|${w.last_import}`; if (st.live) S.live = st.live; renderUpdate(st.update); } catch (e) { showError(e.message); }
 try { S.settings = await api("/api/settings"); Object.assign(UNIT, S.settings.units); setShortTracks(S.settings.short_tracks); } catch (e) {}
 renderNav();
 if (S.live.state === "live" && S.live.session) { await openSession(S.live.session, false); show("lap"); }
 else if (S.live.state === "live") show("lap");
 else show("home");
 if (firstRun() && S.live.state !== "live") openGuide(show, guideSession);
 setInterval(refresh, 1000);
})();
