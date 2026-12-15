/* The how-to-use walkthrough: a card per step over a dimmed window, the step's panel cut out of the dim.
   Opens once on the first start (not while LMU is live) and again from More → how to use. A step names a
   screen and a CSS selector. Opening asks the shell for the newest session when none is open; a screen the
   nav still cannot open or a target not on the page leaves the card centred with no cut-out. Closing
   returns to the screen the walkthrough started on. */
import {$, el, t, S} from "./state.js";

const SEEN = "autosetup.guide";
const STEPS = [
 {k: "welcome"},
 {k: "before"},
 {k: "status", screen: "home", at: "#s-home .h-status"},
 {k: "continue", screen: "home", at: "#s-home .h-cont"},
 {k: "map", screen: "lap", at: "#t-map"},
 {k: "laps", screen: "lap", at: "#t-laps"},
 {k: "gap", screen: "lap", at: "#t-gap:not(.off), #t-inp"},
 {k: "balance", screen: "setup", at: "#s-setup .s-bal"},
 {k: "feel", screen: "setup", at: "#nextbody .feel"},
 {k: "changes", screen: "setup", at: "#nextbody .list"},
 {k: "write", screen: "setup", at: "#nextbody .foot"},
 {k: "history", screen: "history", at: "#history .hgrp"},
 {k: "more", at: "#more"},
];

const seen = () => { try { return !!localStorage.getItem(SEEN); } catch (e) { return true; } };
const markSeen = () => { try { localStorage.setItem(SEEN, "1"); } catch (e) {} };
const canOpen = screen => { const b = document.querySelector(`.navlink[data-screen="${screen}"]`); return !!b && !b.disabled; };

export const firstRun = () => !seen();

// show(screen) switches pages, session() opens the newest session if none is open (both from app.js).
export async function openGuide(show, session) {
 if ($("guide")) return;
 await session();
 if ($("guide")) return;
 const back = S.screen, root = el("div", {class: "guide", id: "guide"}), hole = el("div", {class: "guide-hole"});
 const card = el("div", {class: "guide-card", role: "dialog", "aria-modal": "true", "aria-labelledby": "guide-title"});
 root.append(hole, card); document.body.append(root);
 let i = 0, frame = 0;

 const target = () => { const s = STEPS[i]; if (!s.at) return null; const e = document.querySelector(s.at); if (!e) return null;
  const r = e.getBoundingClientRect(); return r.width && r.height ? r : null; };

 // Beside the cut-out where the card fits (right, left, below, above), else centred.
 function place() {
  const r = target(), cw = card.offsetWidth, ch = card.offsetHeight, m = 16, pad = 6;
  hole.hidden = !r;
  if (r) Object.assign(hole.style, {left: r.left - pad + "px", top: r.top - pad + "px", width: r.width + 2 * pad + "px", height: r.height + 2 * pad + "px"});
  let x = (innerWidth - cw) / 2, y = (innerHeight - ch) / 2;
  if (r) {
   const cy = Math.min(Math.max(r.top, m), innerHeight - ch - m), cx = Math.min(Math.max(r.left, m), innerWidth - cw - m);
   const fits = [[r.right + 20 + cw <= innerWidth - m, r.right + 20, cy], [r.left - 20 - cw >= m, r.left - 20 - cw, cy],
    [r.bottom + 20 + ch <= innerHeight - m, cx, r.bottom + 20], [r.top - 20 - ch >= m, cx, r.top - 20 - ch]].find(f => f[0]);
   if (fits) [, x, y] = fits;
  }
  card.style.left = x + "px"; card.style.top = y + "px";
  frame = requestAnimationFrame(place);  // panels rise in and the window resizes: follow the target
 }

 function render() {
  const s = STEPS[i], last = i === STEPS.length - 1;
  if (s.screen && s.screen !== S.screen && canOpen(s.screen)) show(s.screen);
  const missing = s.screen && s.screen !== S.screen;
  const skip = el("button", {type: "button", class: "linkbtn"}, t("guide.skip")), prev = el("button", {type: "button", class: "btn s"}, t("guide.back")),
   next = el("button", {type: "button", class: "btn p"}, t(last ? "guide.done" : "guide.next"));
  prev.disabled = !i; skip.hidden = last;
  skip.onclick = close; prev.onclick = () => go(-1); next.onclick = () => (last ? close() : go(1));
  const acts = el("div", {class: "acts"}); acts.append(skip, el("span", {class: "sp"}), prev, next);
  const body = [el("div", {class: "step"}, t("guide.step", {n: i + 1, of: STEPS.length})), el("h3", {id: "guide-title"}, t(`guide.${s.k}.title`)),
   ...t(`guide.${s.k}.body`).split("\n").map(p => el("p", {}, p))];
  if (missing) body.push(el("p", {class: "later"}, t("guide.later")));
  card.replaceChildren(...body, acts);
  card.classList.remove("in"); void card.offsetWidth; card.classList.add("in");
  next.focus();
 }

 const go = d => { i = Math.min(Math.max(i + d, 0), STEPS.length - 1); render(); };
 const key = e => {
  if (e.key === "Escape") close();
  else if (e.key === "ArrowRight") go(1);
  else if (e.key === "ArrowLeft") go(-1);
  else return;
  e.preventDefault(); e.stopPropagation();
 };
 function close() {
  cancelAnimationFrame(frame); document.removeEventListener("keydown", key, true); root.remove(); markSeen();
  if (S.screen !== back && (back === "home" || canOpen(back))) show(back);
 }
 document.addEventListener("keydown", key, true);
 render(); place();
}
