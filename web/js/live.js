/* Staying current.
 *
 * The connector moves the data every 60 seconds. The screens used to move only when
 * you navigated, so a table could sit an hour behind while the status pill —
 * correctly — reported the data as seconds old. That is the worst of both: a stale
 * number wearing a fresh badge.
 *
 * One rule in one place: a view re-runs its own query on the connector's cadence,
 * keeping the reader's place, and offers a manual ↻ for the times you know something
 * just landed.
 *
 * Read-only sales faces only. A view with a form open — ordering, payables,
 * stocktake — would have work in progress clobbered by a redraw, which is why the
 * old WebRMS made its live mode an opt-in toggle rather than always on.
 */
"use strict";

/// The connector's light poll interval. Refreshing faster than the data moves only
/// redraws the same numbers.
export const REFRESH_MS = 60000;

/// Wrap a redraw so the reader keeps their place — a full re-render replaces the pane
/// and would otherwise throw the scroll position away every minute.
export async function keepPlace(el, redraw) {
  const top = el.scrollTop;
  await redraw();
  el.scrollTop = top;
}

/// Re-run `redraw` on the cadence. Registered with the router so navigating away
/// clears it (the `el._timers` contract in app.js's route()).
export function autoRefresh(el, redraw) {
  el._timers = el._timers || [];
  el._timers.push(setInterval(() => {
    // Not while the tab is hidden: nobody is reading it, and browsers throttle
    // background timers anyway.
    if (!document.hidden) keepPlace(el, redraw);
  }, REFRESH_MS));
}

/// Wire a ↻ button wherever the view chooses to put it. Call this after every
/// rebuild of that markup — a redraw that replaces the button takes its handler with
/// it, so wiring once at mount is not enough.
export function wireRefresh(el, selector, redraw) {
  const b = el.querySelector(selector);
  if (b) b.onclick = () => keepPlace(el, redraw);
}

/// "updated 16:57:31" — when this view last read the server, which is not the same
/// claim as the age of the data behind it (the status pill carries that). Saying
/// which of the two you mean is the whole point of showing it.
export function stampNow(date = new Date()) {
  const p = (n) => String(n).padStart(2, "0");
  return `updated ${p(date.getHours())}:${p(date.getMinutes())}:${p(date.getSeconds())}`;
}
