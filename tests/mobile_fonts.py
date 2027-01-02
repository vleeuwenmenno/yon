"""Check the exact terminal fonts, including supplementary-plane eza icons."""
from pathlib import Path
import plistlib
import subprocess

fonts = plistlib.loads(Path("ios/Info.plist").read_bytes())["UIAppFonts"]
assert len(fonts) == 2
for face in ("Regular", "Bold"):
    path = f"fonts/HackNerdFontMono-{face}.ttf"
    assert path in fonts and path in Path("android/TerminalDeck.java").read_text()
    name, ranges = subprocess.check_output(
        ["fc-query", "--format", "%{postscriptname}\\n%{charset}", "assets/" + path], text=True
    ).splitlines()
    assert name == "HackNFM-" + face and name in Path("ios/Yon.swift").read_text()
    coverage = [tuple(int(n, 16) for n in r.split("-")) for r in ranges.split()]
    for icon in (0xF115, 0xF108, 0xF0C82, 0xF024D, 0xF1359, 0xF024F, 0xF03D, 0xE0B0):
        assert any(r[0] <= icon <= r[-1] for r in coverage), (name, hex(icon))
    print(name, "covers folder, desktop, documents, downloads, music, pictures, videos and Powerline")
