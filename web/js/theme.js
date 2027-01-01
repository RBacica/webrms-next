/* Theme engine — light · dim · dark.
 *
 * Three explicit states, no "auto" mode: the OS preference only seeds the
 * FIRST visit (the inline bootstrap in index.html), after which the manual
 * choice sticks in localStorage. Tokens live in css/tokens.css.
 */
export const THEMES = ["light", "dim", "dark"];
export const LABELS = { light: "Light", dim: "Dim", dark: "Dark" };
const KEY = "webrms-theme";

const root = () => document.documentElement;
const valid = (t) => THEMES.includes(t);

export function get() {
  const t = root().getAttribute("data-theme");
  return valid(t) ? t : "light";
}

export function set(name) {
  const t = valid(name) ? name : "light";
  root().setAttribute("data-theme", t);
  try {
    localStorage.setItem(KEY, t);
  } catch (e) {
    /* private mode / storage disabled — the theme still applies for this page */
  }
  window.dispatchEvent(new CustomEvent("webrms:theme", { detail: t }));
  return t;
}

export function cycle() {
  return set(THEMES[(THEMES.indexOf(get()) + 1) % THEMES.length]);
}

/* Segmented three-way control. Kept as buttons (not a select) so the current
   theme is visible at a glance and one click reaches any theme. */
export function mount(el) {
  if (!el) return;
  const paint = () => {
    for (const b of el.querySelectorAll("button")) {
      const on = b.dataset.theme === get();
      b.classList.toggle("active", on);
      b.setAttribute("aria-pressed", on ? "true" : "false");
    }
  };
  el.innerHTML = THEMES.map(
    (t) =>
      `<button type="button" data-theme="${t}" title="${LABELS[t]} theme" aria-pressed="false">${LABELS[t]}</button>`
  ).join("");
  for (const b of el.querySelectorAll("button")) {
    b.onclick = () => {
      set(b.dataset.theme);
      paint();
    };
  }
  paint();
  window.addEventListener("webrms:theme", paint);
}
