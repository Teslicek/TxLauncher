"""Rebuilds assets/fonts/icons-*.ttf: the icon glyphs the UI uses, cut out of egui's default
fonts. Text itself uses the system fonts (Segoe UI and friends), so only icons are embedded.

Run after adding an icon to the UI:  python3 tools/subset-icons.py
Needs fonttools (pip install fonttools) and the epaint_default_fonts crate in the cargo cache.
"""

import glob
import os
import sys

from fontTools import subset
from fontTools.ttLib import TTFont

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
# Everything below this is ordinary text and comes from the system font.
FIRST_ICON = 0x2190

sources = sorted(
    glob.glob(os.path.expanduser("~/.cargo/registry/src/*/epaint_default_fonts-*/fonts"))
)
if not sources:
    sys.exit("epaint_default_fonts not found in ~/.cargo/registry; build with egui once first")
fonts_dir = sources[-1]

wanted = set()
for path in glob.glob(os.path.join(ROOT, "src", "**", "*.rs"), recursive=True):
    with open(path, encoding="utf-8") as f:
        wanted.update(ord(c) for c in f.read() if ord(c) >= FIRST_ICON)

# Same priority as egui's defaults: Noto Emoji first, then the icon font.
outputs = [("NotoEmoji-Regular", "icons-noto.ttf"), ("emoji-icon-font", "icons-ui.ttf")]
left = set(wanted)
for name, out in outputs:
    src = os.path.join(fonts_dir, name + ".ttf")
    cmap = TTFont(src).getBestCmap()
    mine = sorted(c for c in left if c in cmap)
    left -= set(mine)
    options = subset.Options()
    options.layout_features = []
    options.name_IDs = ["*"]
    options.notdef_outline = True
    font = subset.load_font(src, options)
    sub = subset.Subsetter(options)
    sub.populate(unicodes=mine)
    sub.subset(font)
    dest = os.path.join(ROOT, "assets", "fonts", out)
    subset.save_font(font, dest, options)
    print(f"{out}: {len(mine)} glyphs, {os.path.getsize(dest)} bytes")

if left:
    print("not in any icon font:", " ".join(f"U+{c:04X} {chr(c)}" for c in sorted(left)))
    sys.exit(1)
