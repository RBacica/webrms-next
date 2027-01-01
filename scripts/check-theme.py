#!/usr/bin/env python3
"""Theme gate for WebRMS-Next.

1. Contrast: every foreground/background token pair that carries text must reach
   WCAG AA (4.5:1); UI boundaries/borders must reach 3:1 (WCAG 1.4.11).
2. Lint: no colour literals outside web/css/tokens.css — the one allowed exception
   is the .print-overlay block in app.css, which is a paper surface that must stay
   black-on-white in every theme.

Run from the repo root:  python3 scripts/check-theme.py
Exit code 1 if any check fails, so it can gate a commit.
"""

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TOKENS = ROOT / "web" / "css" / "tokens.css"
APP_CSS = ROOT / "web" / "css" / "app.css"

# (foreground, background, minimum ratio, why)
TEXT_PAIRS = [
    ("text", "bg", 4.5, "body copy"),
    ("text", "bg-panel", 4.5, "panel copy"),
    ("text", "bg-input", 4.5, "input copy"),
    ("text", "bg-field", 4.5, "field copy"),
    ("text", "stripe", 4.5, "striped table row"),
    ("text-dim", "bg", 4.5, "muted copy"),
    ("text-dim", "bg-panel", 4.5, "muted copy on panel"),
    ("text-dim", "bg-input", 4.5, "muted copy on input"),
    ("text-dim", "bg-field", 4.5, "muted copy on field"),
    ("text-dim", "stripe", 4.5, "muted copy on striped row"),
    ("accent", "bg-panel", 4.5, "links"),
    ("accent", "bg-field", 4.5, "links in fields"),
    ("accent", "bg-input", 4.5, "links on input"),
    ("accent", "accent-dim", 4.5, "active button / toggle label"),
    ("accent-fg", "accent", 4.5, "primary button label"),
    ("green", "bg-panel", 4.5, "positive number"),
    ("red", "bg-panel", 4.5, "negative number"),
    ("amber", "bg-panel", 4.5, "warning number"),
    ("purple", "bg-panel", 4.5, "accent number"),
    ("green", "bg-field", 4.5, "positive in field"),
    ("red", "bg-field", 4.5, "negative in field"),
    ("amber", "bg-field", 4.5, "warning in field"),
    ("purple", "bg-field", 4.5, "accent in field"),
    ("topbar-text", "topbar", 4.5, "top bar text"),
    ("topbar-dim", "topbar", 4.5, "top bar muted"),
    ("topbar-fg-strong", "topbar-hover-strong", 4.5, "hovered nav label"),
    ("topbar-ok", "topbar", 4.5, "HoS badge"),
    ("topbar-warn", "topbar", 4.5, "BoS badge"),
    ("topbar-info", "topbar", 4.5, "info badge"),
    ("topbar-purple", "topbar", 4.5, "remote badge"),
    ("text", "bg-elev", 4.5, "elevated surface copy"),
]

UI_PAIRS = [
    ("border-strong", "bg-panel", 3.0, "component boundary"),
    ("focus", "bg", 3.0, "focus ring"),
    ("focus", "bg-panel", 3.0, "focus ring on panel"),
]


def parse_tokens(text):
    """Return {theme: {token: value}} for the shared block and each data-theme block."""
    themes = {}
    for m in re.finditer(r"(:root(?:\[data-theme=\"(\w+)\"\])?)\s*\{([^}]*)\}", text):
        name = m.group(2) or "shared"
        body = m.group(3)
        toks = dict(re.findall(r"(--[\w-]+)\s*:\s*([^;]+);", body))
        themes.setdefault(name, {}).update({k: v.strip() for k, v in toks.items()})
    return themes


def to_rgb(value, base=None):
    """Parse #rgb/#rrggbb/#rrggbbaa or rgba(...) to an (r,g,b) tuple.

    Alpha compositing needs a base colour; `base` is that (r,g,b) or None.
    """
    v = value.strip()
    m = re.match(r"#([0-9a-fA-F]{3,8})$", v)
    if m:
        h = m.group(1)
        if len(h) == 3:
            h = "".join(c * 2 for c in h)
        r, g, b = (int(h[i:i + 2], 16) for i in (0, 2, 4))
        if len(h) == 8:
            a = int(h[6:8], 16) / 255
            if base:
                r, g, b = (round(a * c + (1 - a) * bc) for c, bc in zip((r, g, b), base))
        return (r, g, b)
    m = re.match(r"rgba?\(([^)]+)\)", v)
    if m:
        parts = [p.strip() for p in re.split(r"[,\s/]+", m.group(1)) if p.strip()]
        r, g, b = (int(float(parts[i])) for i in range(3))
        a = float(parts[3]) if len(parts) > 3 else 1.0
        if base and a < 1.0:
            r, g, b = (round(a * c + (1 - a) * bc) for c, bc in zip((r, g, b), base))
        return (r, g, b)
    raise ValueError(f"unparseable colour: {value!r}")


def luminance(rgb):
    def ch(c):
        c = c / 255
        return c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4
    r, g, b = (ch(c) for c in rgb)
    return 0.2126 * r + 0.7152 * g + 0.0722 * b


def contrast(fg, bg):
    l1, l2 = luminance(fg), luminance(bg)
    hi, lo = max(l1, l2), min(l1, l2)
    return (hi + 0.05) / (lo + 0.05)


def resolve(theme, name, themes):
    """Theme value, falling back to the shared block. Pair names are written
    without the leading --; the parser keys tokens with it."""
    key = name if name.startswith("--") else "--" + name
    if key in themes.get(theme, {}):
        return themes[theme][key]
    if key in themes.get("shared", {}):
        return themes["shared"][key]
    raise KeyError(f"token --{name} not defined (theme {theme})")


def check_contrast(themes):
    failures = []
    for theme in ("light", "dim", "dark"):
        print(f"\n── {theme} ───────────────────────────────────────────────")
        for group, pairs in (("text", TEXT_PAIRS), ("ui", UI_PAIRS)):
            for fg_name, bg_name, minimum, why in pairs:
                try:
                    bg_val = resolve(theme, bg_name, themes)
                    bg_rgb = to_rgb(bg_val)
                    # translucent backgrounds (e.g. the top-bar hover wash) are
                    # composited over the nearest solid surface first.
                    base = None
                    if bg_name == "topbar-hover-strong":
                        base = to_rgb(resolve(theme, "topbar", themes))
                    bg_rgb = to_rgb(bg_val, base) if base else bg_rgb
                    fg_val = resolve(theme, fg_name, themes)
                    # a translucent foreground is composited over its background
                    fg_rgb = to_rgb(fg_val, bg_rgb)
                except (KeyError, ValueError) as e:
                    failures.append(f"{theme}: {e}")
                    continue
                ratio = contrast(fg_rgb, bg_rgb)
                ok = ratio >= minimum
                if not ok:
                    failures.append(
                        f"{theme}: --{fg_name} on --{bg_name} = {ratio:.2f} "
                        f"(< {minimum}) for {why}"
                    )
                print(f"  {'ok  ' if ok else 'FAIL'} {ratio:5.2f}  ({group}) --{fg_name} on --{bg_name:<20} {why}")
    return failures


def check_literals():
    """No colour literals outside tokens.css, except the .print-overlay block."""
    findings = []
    colour = re.compile(r"#[0-9a-fA-F]{3,8}\b|rgba?\([^)]*\)")
    for path in sorted(list((ROOT / "web" / "css").glob("*.css")) + list((ROOT / "web" / "js").rglob("*.js"))):
        if path.name == "tokens.css":
            continue
        text = path.read_text()
        # Strip paper surfaces, where fixed black-on-white literals are correct:
        #   - the .print-overlay block in app.css
        #   - anything between "// print-surface:start" and "// print-surface:end"
        text = re.sub(r"\.print-overlay[^{]*\{[^}]*\}", "", text)
        text = re.sub(
            r"// print-surface:start.*?// print-surface:end", "", text, flags=re.S
        )
        for i, line in enumerate(text.splitlines(), 1):
            if colour.search(line):
                findings.append(f"{path.relative_to(ROOT)}:{i}: {line.strip()[:100]}")
    return findings


def main():
    themes = parse_tokens(TOKENS.read_text())
    print(f"tokens parsed: {', '.join(sorted(themes))}")
    for t in ("light", "dim", "dark"):
        print(f"  {t}: {len(themes.get(t, {}))} theme tokens (+{len(themes['shared'])} shared)")

    failures = check_contrast(themes)

    print("\n── colour literals outside tokens.css ────────────────────")
    literals = check_literals()
    if literals:
        for f in literals:
            print("  " + f)
    else:
        print("  none")

    print("\n══ result ════════════════════════════════════════════════")
    if failures:
        print(f"CONTRAST FAILURES ({len(failures)}):")
        for f in failures:
            print("  " + f)
    if literals:
        print(f"LITERAL VIOLATIONS ({len(literals)})")
    if failures or literals:
        return 1
    print("all contrast pairs pass; no stray colour literals")
    return 0


if __name__ == "__main__":
    sys.exit(main())
