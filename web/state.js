/* Shared state, the API bridge, strings, number formats, and the few controls every page uses
   (dropdown menus, joined selectors, pictograms). Distances are metres into the lap, times seconds,
   speeds km/h as logged (converted only for display), pedals 0..1. */
export const $ = id => document.getElementById(id);
export const SVGNS = "http://www.w3.org/2000/svg";

export function el(tag, attrs = {}, text) {
 const e = document.createElement(tag);
 for (const [k, v] of Object.entries(attrs)) { if (v == null) continue; if (k === "class") e.className = v; else if (k.startsWith("on")) e[k] = v; else e.setAttribute(k, v); }
 if (text != null) e.textContent = text;
 return e;
}

export function sv(tag, attrs = {}, text) {
 const e = document.createElementNS(SVGNS, tag);
 for (const [k, v] of Object.entries(attrs)) if (v != null) e.setAttribute(k, v);
 if (text != null) e.textContent = text;
 return e;
}

export function svgBox(box, width, height) {
 const s = sv("svg", {viewBox: `0 0 ${width} ${height}`, role: "img", preserveAspectRatio: "xMidYMid meet"});
 box.append(s);
 return s;
}

export const clamp = (v, a, b) => Math.max(a, Math.min(b, v));

// The track outline as [x, y] points (y flipped for SVG), closed into one continuous loop. The outline is one
// recorded lap, whose start and end are two passes over the line a few metres apart; that mismatch at the line
// is faded out over the last SEAM_M metres so the end runs into the start instead of stepping sideways.
export function outlinePoints(map) {
 const P = map.points.map(p => [p[1], -p[2]]), D = map.points.map(p => p[0]), n = P.length, SEAM_M = 150;
 if (n < 3) return P;
 const rest = map.length - D[n - 1], seg = Math.hypot(P[n - 1][0] - P[n - 2][0], P[n - 1][1] - P[n - 2][1]) || 1, k = rest / seg;
 const atLine = [P[n - 1][0] + (P[n - 1][0] - P[n - 2][0]) * k, P[n - 1][1] + (P[n - 1][1] - P[n - 2][1]) * k];
 const ex = atLine[0] - P[0][0], ey = atLine[1] - P[0][1];
 return P.map((p, i) => { const w = clamp((D[i] - (map.length - SEAM_M)) / SEAM_M, 0, 1); return [p[0] - ex * w, p[1] - ey * w]; });
}

// A lap as one closed SVG path through [x, y] points. A recorded lap can end a few metres past its
// own start; joining that end straight back would run against the direction of travel and leave a
// wedge at the line, so trailing points that do are dropped before the loop closes on the start.
export function loopPath(pts) {
 const q = pts.slice(), [x0, y0] = q[0] || [0, 0];
 while (q.length > 3) {
  const [ax, ay] = q[q.length - 2], [bx, by] = q[q.length - 1];
  if ((bx - ax) * (x0 - bx) + (by - ay) * (y0 - by) >= 0) break;  // the closing step still runs forwards
  q.pop();
 }
 return q.map((p, i) => `${i ? "L" : "M"}${p[0].toFixed(1)},${p[1].toFixed(1)}`).join("") + "Z";
}
export const CALM = matchMedia("(prefers-reduced-motion: reduce)").matches;

// Inside the desktop app the API is the Tauri `api` command (same paths and bodies); in a browser, the Python server.
const IPC = window.__TAURI__ && window.__TAURI__.core;
const EVT = window.__TAURI__ && window.__TAURI__.event;
const msg = e => typeof e === "string" ? e : (e && e.message) || String(e);
// Desktop-only commands (updates) and event listeners; no-ops in a browser.
export const ipc = IPC ? (cmd, args) => IPC.invoke(cmd, args || {}).catch(e => { throw new Error(msg(e)); }) : null;
export const onEvent = EVT ? (name, fn) => { EVT.listen(name, e => fn(e.payload)).catch(() => {}); } : () => {};
export async function api(url, body) {
 if (IPC) {
  try { return await IPC.invoke("api", {path: url, body: body === undefined ? null : body}); }
  catch (e) { throw new Error(msg(e)); }
 }
 const opt = body === undefined ? {cache: "no-store"} : {method: "POST", headers: {"Content-Type": "application/json"}, body: JSON.stringify(body)};
 const r = await fetch(url, opt);
 const data = await r.json().catch(() => ({}));
 if (!r.ok) throw new Error(data.error || r.statusText);
 return data;
}

// ---------- strings: every visible text comes from web/i18n/<lang>.json ----------
export let STR = {}, LANGS = {en: "English"}, LANG = "en";
export const t = (k, v) => { let s = STR[k] ?? k; if (v) for (const [a, b] of Object.entries(v)) s = s.split("{" + a + "}").join(b ?? ""); return s; };

export async function loadStrings() {
 try { LANG = localStorage.getItem("autosetup.lang") || "en"; } catch (e) {}
 try { LANGS = await (await fetch("/i18n/languages.json", {cache: "no-store"})).json(); } catch (e) {}
 const get = async l => (await fetch(`/i18n/${l}.json`, {cache: "no-store"})).json();
 try { STR = await get("en"); } catch (e) { STR = {}; }
 if (LANG !== "en") { try { STR = {...STR, ...(await get(LANG))}; } catch (e) { LANG = "en"; } }
 document.documentElement.lang = LANG;
 document.title = t("app.title");
 for (const e of document.querySelectorAll("[data-t]")) e.textContent = t(e.dataset.t);
 for (const e of document.querySelectorAll("[data-tt]")) { e.setAttribute("aria-label", t(e.dataset.tt)); e.setAttribute("title", t(e.dataset.tt)); }
}

// ---------- units and numbers ----------
export const UNIT = {speed: "km/h", temp: "°C", pressure: "kPa"};
export const cv = (q, v) => v == null || !isFinite(v) ? v : q === "speed" && UNIT.speed === "mph" ? v * 0.621371 : v;
export const fmtLap = s => s == null || !isFinite(s) ? "–" : `${Math.floor(s / 60)}:${(s % 60).toFixed(3).padStart(6, "0")}`;
export const fmtClock = s => s == null || !isFinite(s) ? "–" : `${Math.floor(s / 60)}:${(s % 60).toFixed(1).padStart(4, "0")}`;
export const fx = (v, d = 2) => v == null || !isFinite(v) ? "–" : Number(v).toFixed(d);
export const signed = (v, d = 0) => v == null || !isFinite(v) ? "–" : (v > 0 ? "+" : v < 0 ? "−" : "") + Math.abs(v).toFixed(d);
export const when = s => { const m = String(s || "").match(/(\d{4})-(\d\d)-(\d\d)T(\d\d)_(\d\d)/); return m ? {d: t("fmt.date", {d: +m[3], m: +m[2], y: m[1]}), t: `${m[4]}:${m[5]}`, k: m.slice(1).join(""), date: new Date(+m[1], +m[2] - 1, +m[3])} : {d: String(s || ""), t: "", k: String(s || ""), date: new Date(0)}; };
export const fmtStamp = s => { const m = String(s).match(/(\d{4})-(\d\d)-(\d\d)/); return m ? t("fmt.date", {d: +m[3], m: +m[2], y: m[1]}) : String(s); };
let SHORT = {};  // track → short name, from the server: the same names the setup files use
export const setShortTracks = s => { SHORT = s || SHORT; };
export const shortTrack = n => SHORT[n] || n || "";
const CLASS = {LMP2_ELMS: "LMP2 ELMS"};  // WEC's LMP2 and ELMS's are separate classes: keep their names apart
export const className = c => CLASS[c] || c || "";
export const carName = k => String(k).replace(/_/g, " ");
export const showError = m => { $("err").textContent = m || ""; $("err").title = m || ""; };

// ---------- state ----------
// a, b: "stint:seq" keys of the lap on screen and the compared lap; from: the stint Next setup proposes from.
export const S = {screen: "home", state: null, live: {state: "off"}, history: false, session: null, stints: [], open: new Set(),
 a: null, b: null, lapA: null, lapB: null, map: null, mapCtx: null,
 proposal: null, proposalBusy: false, search: {active: false, stint: null, stage: null, step: 0, candidates: 0, fraction: 0, startedAt: 0, elapsedMs: 0},
 from: null, written: new Set(), kerbs: "off", hists: {}, feelTarget: null, status: "",
 settings: null, hq: "", hcls: "all", hsort: "recent", hopen: new Set()};

// ---------- stint & lap helpers ----------
export const stintNo = st => S.stints.indexOf(st) + 1;
export const stintById = id => S.stints.find(s => s.id === id) || null;
export const racingLaps = st => st.laps.filter(l => l.complete && !l.in_pits);
export const lapKey = (stint, seq) => `${stint}:${seq}`;
export const parseKey = k => { const [a, b] = String(k).split(":").map(Number); return {stint: a, seq: b}; };
export function bestLap(st) { const laps = racingLaps(st), clean = laps.filter(l => l.clean), pool = clean.length ? clean : laps; return pool.length ? pool.reduce((a, l) => (l.time < a.time ? l : a)) : null; }
export const baseStint = () => [...S.stints].reverse().find(s => s.laps.some(l => !l.in_pits)) || S.stints[S.stints.length - 1] || null;
export const fromStint = () => stintById(S.from) || baseStint();
export const keyOk = k => k && S.stints.some(s => racingLaps(s).some(l => lapKey(s.id, l.seq) === k));

// ---------- colours, shapes and pictograms ----------
export const C = {cream: "#efe8da", ink2: "#b5b0c2", ink3: "#7a7792", ink4: "#4a4866", line: "#2e2e48", panel: "#181826", panel2: "#222236", bg: "#0f0f1a",
 blue: "#5065ff", blue2: "#3a46a8", red: "#ec5034", yellow: "#f3c234", coast: "#4b4a6c"};
// Shapes keep one meaning everywhere: circle = position, triangle = change (gain ▼ / loss ▲), square = a value.
export const SH = {
 circle: (c, o) => `<circle cx="6" cy="6" r="${o ? 4.6 : 5.5}" fill="${o ? "none" : c}" stroke="${c}" stroke-width="${o ? 1.8 : 0}"/>`,
 tri: (c, o) => `<path d="M6 1 11.4 10.8H.6Z" fill="${o ? "none" : c}" stroke="${c}" stroke-width="${o ? 1.6 : 0}" stroke-linejoin="round"/>`,
 sq: (c, o) => `<rect x="${o ? 1.6 : 1}" y="${o ? 1.6 : 1}" width="${o ? 8.8 : 10}" height="${o ? 8.8 : 10}" fill="${o ? "none" : c}" stroke="${c}" stroke-width="${o ? 1.6 : 0}"/>`,
 half: (c, o) => `<path d="M.8 9.5a5.2 5.2 0 0 1 10.4 0Z" fill="${o ? "none" : c}" stroke="${c}" stroke-width="${o ? 1.6 : 0}" stroke-linejoin="round"/>`,
 down: c => `<path d="M6 11 11.4 1.2H.6Z" fill="${c}"/>`,
};
export const glyph = (k, c, o) => `<svg class="g" viewBox="0 0 12 12">${SH[k](c, o)}</svg>`;
// Tool pictograms on a 24 grid.
export const ICON = {
 cont: c => `<path d="M7 4.5v15l13-7.5z" fill="${c}"/>`,
 status: c => `<circle cx="12" cy="12" r="4" fill="${c}"/><circle cx="12" cy="12" r="9" fill="none" stroke="${c}" stroke-width="2.2"/>`,
 week: c => [0, 1, 2, 3].map(i => `<rect x="${3 + (i % 2) * 10}" y="${3 + Math.floor(i / 2) * 10}" width="8" height="8" fill="${i === 3 ? "none" : c}" stroke="${c}" stroke-width="1.6"/>`).join(""),
 list: c => [5, 12, 19].map(y => `<circle cx="4.6" cy="${y}" r="2.6" fill="${c}"/><rect x="10" y="${y - 1.2}" width="12" height="2.4" fill="${c}"/>`).join(""),
 map: c => `<path d="M8 5h8a7 7 0 0 1 0 14H8A7 7 0 0 1 8 5Z" fill="none" stroke="${c}" stroke-width="2.6"/><circle cx="16.5" cy="19" r="3.2" fill="${c}"/>`,
 gap: c => `<circle cx="12" cy="13.5" r="8.2" fill="none" stroke="${c}" stroke-width="2.6"/><path d="M9.5 2.6h5M12 13.5 15.6 9.2" stroke="${c}" stroke-width="2.6" stroke-linecap="round"/><circle cx="12" cy="13.5" r="1.9" fill="${c}"/>`,
 inp: c => `<rect x="3.5" y="11" width="6.5" height="10" fill="${c}"/><rect x="14" y="3" width="6.5" height="18" fill="${c}"/><path d="M1.5 22.4h21" stroke="${c}" stroke-width="1.6"/>`,
 sliders: c => [[5, 15], [12, 7], [19, 12]].map(([y, x]) => `<path d="M2.5 ${y}h19" stroke="${c}" stroke-width="2" stroke-linecap="round"/><circle cx="${x}" cy="${y}" r="3.2" fill="${c}" stroke="#181826" stroke-width="1.4"/>`).join(""),
 bal: c => `<path d="M2.5 11.5 21.5 7.5" stroke="${c}" stroke-width="2.6" stroke-linecap="round"/><path d="M12 9.5 17 20H7Z" fill="${c}"/><circle cx="3.5" cy="11.3" r="2" fill="${c}"/><circle cx="20.5" cy="7.7" r="2" fill="${c}"/>`,
 side: c => `<path d="M1.5 16.5v-3.2l3.6-1.3 3.4-4h7.2l3.6 4 3.2 1.1v3.4Z" fill="${c}"/><circle cx="7" cy="17" r="3" fill="${c}" stroke="#181826" stroke-width="1.6"/><circle cx="17.5" cy="17" r="3" fill="${c}" stroke="#181826" stroke-width="1.6"/>`,
 stats: c => [[3, 13], [10, 5], [17, 9]].map(([x, y]) => `<rect x="${x}" y="${y}" width="4.5" height="${20 - y}" fill="${c}"/>`).join("") + `<path d="M1.5 21.6h21" stroke="${c}" stroke-width="1.6"/>`,
 damp: c => `<path d="M7 2.5h10M7 21.5h10" stroke="${c}" stroke-width="2.6" stroke-linecap="round"/><path d="M12 2.5v2.5l-5 2.5 10 3-10 3 10 3-5 2.5v2.5" fill="none" stroke="${c}" stroke-width="2.2" stroke-linejoin="round"/>`,
 driver: c => `<path d="M2.5 18C2.5 9.5 7.5 4.5 13 4.5S21.5 8.5 21.5 13.5V18Z" fill="${c}"/><path d="M11 9.5h10.5v4.5H13Z" fill="#181826"/>`,
 gear: c => `<circle cx="12" cy="12" r="3.4" fill="${c}"/>` + [0, 45, 90, 135].map(a => `<rect x="10.6" y="2" width="2.8" height="20" fill="${c}" transform="rotate(${a} 12 12)"/>`).join("") + `<circle cx="12" cy="12" r="6.5" fill="none" stroke="${c}" stroke-width="2.4"/>`,
};
export const icon = (k, c, w = 17) => `<svg class="g" viewBox="0 0 24 24" style="width:${w}px;height:${w}px">${ICON[k](c)}</svg>`;
export const heading = (id, k, c, label) => { $(id).innerHTML = icon(k, c); $(id).append(label); };

// ---------- dropdown: a menu of options, single or multiple choice ----------
export function menu(btn, items, pick, multi) {
 const had = btn.getAttribute("aria-expanded") === "true"; closeMenus(); if (had) return;
 const m = el("div", {class: "menu", role: "menu"});
 for (const it of items) {
  if (it.head) { m.append(el("h4", {}, it.head)); continue; }
  const b = el("button", {type: "button", role: multi ? "menuitemcheckbox" : "menuitemradio", "aria-checked": !!it.on});
  b.innerHTML = it.g || ""; b.append(el("span", {}, it.label)); if (it.r) b.append(el("span", {class: "r"}, it.r));
  if (it.off) { b.disabled = true; if (typeof it.off === "string") b.title = it.off; }
  b.onclick = e => { e.stopPropagation(); if (multi) b.setAttribute("aria-checked", b.getAttribute("aria-checked") !== "true"); pick(it.v); if (!multi) closeMenus(); };
  m.append(b);
 }
 document.body.append(m); btn.setAttribute("aria-expanded", "true");
 const r = btn.getBoundingClientRect(), up = r.bottom + 6 + m.offsetHeight > innerHeight;
 m.style.left = Math.max(12, Math.min(r.left, innerWidth - m.offsetWidth - 12)) + "px";
 m.style.top = (up ? Math.max(12, r.top - 6 - m.offsetHeight) : r.bottom + 6) + "px";
 if (up) m.style.borderRadius = "20px 20px 20px 0";
}
export function closeMenus() { document.querySelectorAll(".menu").forEach(m => m.remove()); document.querySelectorAll('[aria-haspopup][aria-expanded="true"]').forEach(b => b.setAttribute("aria-expanded", "false")); }
addEventListener("click", e => { if (!e.target.closest(".menu") && !e.target.closest("[aria-haspopup]")) closeMenus(); });
addEventListener("keydown", e => { if (e.key === "Escape") closeMenus(); });

// ---------- joined selector: one shape, the chosen option a knob that slides between options ----------
export function seg(box, values, labels, current, onPick) {
 const g = box || el("div");
 g.className = "seg";
 const knob = el("span", {class: "knob"});
 const place = () => { const b = g.querySelector('[aria-pressed="true"]'); if (!b || !g.offsetWidth) return; knob.style.left = b.offsetLeft + "px"; knob.style.width = b.offsetWidth + "px"; };
 g.replaceChildren(knob, ...values.map((v, i) => {
  const b = el("button", {type: "button", "aria-pressed": v === current}, labels[i]);
  b.onclick = () => { if (b.getAttribute("aria-pressed") === "true") return; g.querySelectorAll("button").forEach(x => x.setAttribute("aria-pressed", x === b)); place(); onPick(v); };
  return b;
 }));
 g.place = place;
 requestAnimationFrame(place);
 return g;
}
export const placeSegs = () => document.querySelectorAll(".seg").forEach(g => g.place && g.place());
addEventListener("resize", placeSegs);
