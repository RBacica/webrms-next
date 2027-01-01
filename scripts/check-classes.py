#!/usr/bin/env python3
"""Class-name lint for WebRMS-Next.

The views are plain ES modules that set class names as strings, so a stylesheet
rewrite that drops or renames a class fails silently: the panel renders blank or
unstyled with no error anywhere. This compares every class name the views and
index.html ask for against the names app.css actually defines.

Dynamic fragments (`class="${cls}"`, `classList.add(x)`) cannot be resolved
statically and are ignored; report those by eye. Run from the repo root:
    python3 scripts/check-classes.py
Exit code 1 when a used class has no definition.
"""

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
WEB = ROOT / "web"
CSS_FILES = [WEB / "css" / "app.css", WEB / "css" / "tokens.css"]
SOURCES = list((WEB / "js").rglob("*.js")) + [WEB / "index.html"]

# Classes that are intentionally style-free. Most are JS selectors or
# behavioural hooks (a row marker, a click target, a `querySelector` handle);
# `.l` lives only inside the fenced print documents, which carry their own
# inline stylesheet. Verified 2027-01-01: none of these were ever defined in a
# previous stylesheet either, so allowing them hides no regression.
ALLOWED_UNDEFINED = {
    "badge-ish",     # items.js inline badge chrome
    "c-desc",        # ordering/stocktake colgroup hint (no-op by design)
    "c-num",         # colgroup hint; alignment comes from th.num/td.num
    "c-sel",         # payables select-column hint
    "chk",           # checkbox rows; styled via input[type=checkbox]
    "in-cell-file",  # incoming.js cell hook
    "in-del",        # incoming.js delete-button hook
    "it-open",       # items.js row hook
    "l",             # print-surface only (left-align inside a numeric table)
    "od-qty",        # ordering.js querySelector handle
    "od-qty-down",   # ordering.js stepper hook
    "od-qty-over",   # state set by JS, styled as input.od-qty-over
    "od-qty-up",     # ordering.js stepper hook
    "od-qty-warn",   # state set by JS, styled as input.od-qty-warn
    "ov",            # overview wrapper (children carry the styling)
    "ov-dm-mover-child",
    "ov-dm-mover-hdr",
    "ov-dm-row",
    "ov-mover-row",
    "pa-sel",        # payables row hook
    "pm-expand",     # promotions.js expand-button hook
    "pm-items",      # promotions.js items-row hook
    "rankPeriod",    # reports.js period-button selector
    "st-del",        # stocktake delete hook
    "st-var",        # stocktake variance hook (styling via tr.has-variance)
    "sterm-days",    # payables terms-form fields (styled generically)
    "sterm-order",
    "sterm-save",
    "sterm-type",
}


def defined_classes() -> set:
    names = set()
    for f in CSS_FILES:
        text = f.read_text()
        text = re.sub(r"/\*.*?\*/", "", text, flags=re.S)
        for sel in re.finditer(r"([^{}]+)\{", text):
            for cls in re.findall(r"\.([a-zA-Z][\w-]*)", sel.group(1)):
                names.add(cls)
    return names


def used_classes() -> dict:
    """{class: [where]} for every literal class name a view asks for."""
    used = {}
    for f in SOURCES:
        text = f.read_text()
        rel = str(f.relative_to(ROOT))
        found = []
        # class="a b c"  /  className = "a b"  (interpolations stripped first)
        for m in re.finditer(r'(?:class|className)\s*=\s*[`"\']([^`"\']*)[`"\']', text):
            found.extend(m.group(1).split())
        # classList.add/remove/toggle("x")
        for m in re.finditer(r'classList\.(?:add|remove|toggle|contains)\("([^"]+)"', text):
            found.append(m.group(1))
        for name in found:
            # skip anything that came from an interpolation or a selector-ish token
            if not re.fullmatch(r"[a-zA-Z][\w-]*", name):
                continue
            used.setdefault(name, set()).add(rel)
    return used


def main():
    defined = defined_classes()
    used = used_classes()
    missing = {
        c: sorted(w) for c, w in used.items()
        if c not in defined and c not in ALLOWED_UNDEFINED
    }
    print(f"classes defined in css: {len(defined)}")
    print(f"class names referenced by views/index.html: {len(used)}")
    if missing:
        print(f"\nUNDEFINED CLASS NAMES ({len(missing)}):")
        for c, where in sorted(missing.items()):
            print(f"  .{c:<24} used in {', '.join(where)}")
        return 1
    print("\nevery referenced class name has a definition")
    return 0


if __name__ == "__main__":
    sys.exit(main())
