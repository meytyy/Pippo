#!/usr/bin/env python3
"""Generates the README artwork in assets/readme/ (banner, download buttons, step icons).

Pure SVG in the app's style: black background, violet → pink → orange → teal → blue
neon gradient. Re-run after changing colours or texts:  python3 scripts/readme-art.py
"""
import math
from pathlib import Path

OUT = Path(__file__).resolve().parent.parent / "assets" / "readme"
NEON = [(0, "#a855f7"), (0.28, "#ff3dbb"), (0.52, "#ff8a3d"), (0.76, "#22e5d4"), (1, "#3b82f6")]
FONT = ("-apple-system, BlinkMacSystemFont, &quot;SF Pro Display&quot;, &quot;Segoe UI&quot;, "
        "Inter, Helvetica, Arial, sans-serif")


def grad(gid, x1="0", y1="0", x2="1", y2="0", user_space=False):
    stops = "".join(f'<stop offset="{o}" stop-color="{c}"/>' for o, c in NEON)
    units = ' gradientUnits="userSpaceOnUse"' if user_space else ""
    return f'<linearGradient id="{gid}" x1="{x1}" y1="{y1}" x2="{x2}" y2="{y2}"{units}>{stops}</linearGradient>'


def banner():
    w, h = 1280, 360
    n, bw, gap, cy = 44, 6, 8.6, 252
    x0 = w / 2 - (n * bw + (n - 1) * gap) / 2
    bars = []
    for i in range(n):
        t = i / (n - 1)
        env = math.exp(-((t - 0.5) / 0.28) ** 2)
        bh = 10 + 92 * env * (0.55 + 0.45 * abs(math.sin(i * 1.7)))
        bars.append(f'<rect x="{x0 + i * (bw + gap):.1f}" y="{cy - bh / 2:.1f}" width="{bw}" height="{bh:.1f}" rx="3"/>')
    bars = "".join(bars)
    return f"""<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" role="img" aria-label="Pippo — Speak anywhere. Type nowhere.">
<defs>
{grad("bars", f"{x0:.0f}", "0", f"{w - x0:.0f}", "0", user_space=True)}
{grad("text", "0.3", "0", "0.7", "0")}
{grad("edge")}
<radialGradient id="glow" cx="0.5" cy="0.72" r="0.62"><stop offset="0" stop-color="#ff3dbb" stop-opacity="0.20"/><stop offset="0.5" stop-color="#a855f7" stop-opacity="0.07"/><stop offset="1" stop-color="#000" stop-opacity="0"/></radialGradient>
<filter id="blur" x="-20%" y="-60%" width="140%" height="220%"><feGaussianBlur stdDeviation="14"/></filter>
</defs>
<rect width="{w}" height="{h}" rx="24" fill="#000"/>
<rect width="{w}" height="{h}" rx="24" fill="url(#glow)"/>
<rect x="0.5" y="0.5" width="{w - 1}" height="{h - 1}" rx="23.5" fill="none" stroke="url(#edge)" stroke-opacity="0.35"/>
<text x="{w / 2}" y="120" text-anchor="middle" font-family="{FONT}" font-size="84" font-weight="800" letter-spacing="-2" fill="url(#text)">Pippo</text>
<text x="{w / 2}" y="166" text-anchor="middle" font-family="{FONT}" font-size="26" font-weight="500" fill="#c9c9d2">Speak anywhere. Type nowhere.</text>
<g fill="url(#bars)" filter="url(#blur)" opacity="0.7">{bars}</g>
<g fill="url(#bars)">{bars}</g>
</svg>
"""


def button(title, sub, icon):
    w, h = 320, 72
    return f"""<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" role="img" aria-label="{title} — {sub}">
<defs>{grad("g")}<filter id="b" x="-10%" y="-40%" width="120%" height="180%"><feGaussianBlur stdDeviation="6"/></filter></defs>
<rect x="6" y="6" width="{w - 12}" height="{h - 12}" rx="18" fill="none" stroke="url(#g)" stroke-width="3" filter="url(#b)" opacity="0.55"/>
<rect x="6" y="6" width="{w - 12}" height="{h - 12}" rx="18" fill="#000" stroke="url(#g)" stroke-width="2"/>
<g transform="translate(30 20)" fill="none" stroke="url(#g)" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round">{icon}</g>
<text x="80" y="35" font-family="{FONT}" font-size="19" font-weight="700" fill="#f4f4f6">{title}</text>
<text x="80" y="55" font-family="{FONT}" font-size="13" font-weight="500" fill="#8b8b96">{sub}</text>
</svg>
"""


def step(num, inner):
    return f"""<svg xmlns="http://www.w3.org/2000/svg" width="120" height="120" viewBox="0 0 120 120" role="img" aria-label="Step {num}">
<defs>{grad("g", "0", "0", "1", "1")}<filter id="b" x="-30%" y="-30%" width="160%" height="160%"><feGaussianBlur stdDeviation="7"/></filter></defs>
<rect x="12" y="12" width="96" height="96" rx="28" fill="none" stroke="url(#g)" stroke-width="3" filter="url(#b)" opacity="0.6"/>
<rect x="12" y="12" width="96" height="96" rx="28" fill="#000" stroke="url(#g)" stroke-width="2"/>
{inner}
<circle cx="100" cy="20" r="13" fill="#000" stroke="url(#g)" stroke-width="2"/>
<text x="100" y="25.5" text-anchor="middle" font-family="{FONT}" font-size="15" font-weight="800" fill="#f4f4f6">{num}</text>
</svg>
"""


def main():
    OUT.mkdir(parents=True, exist_ok=True)
    (OUT / "banner.svg").write_text(banner())

    laptop = '<rect x="3" y="3" width="26" height="18" rx="3"/><path d="M0 27h32"/><path d="M16 7v9M12.5 12.5 16 16l3.5-3.5"/>'
    windows = ('<rect x="2" y="2" width="12" height="12" rx="1.5"/><rect x="18" y="2" width="12" height="12" rx="1.5"/>'
               '<rect x="2" y="18" width="12" height="12" rx="1.5"/><rect x="18" y="18" width="12" height="12" rx="1.5"/>')
    (OUT / "download-macos.svg").write_text(button("Download for macOS", "Apple Silicon &amp; Intel · macOS 12+", laptop))
    (OUT / "download-windows.svg").write_text(button("Download for Windows", "Windows 10 / 11 · x64", windows))

    key = (f'<rect x="28" y="42" width="64" height="38" rx="9" fill="none" stroke="url(#g)" stroke-width="3"/>'
           f'<text x="60" y="67.5" text-anchor="middle" font-family="{FONT}" font-size="17" font-weight="700" fill="#f4f4f6">hotkey</text>')
    waves = "".join(
        f'<rect x="{29 + i * 8}" y="{60 - bh / 2}" width="4.5" height="{bh}" rx="2.25" fill="url(#g)"/>'
        for i, bh in enumerate([8, 18, 30, 44, 26, 38, 16, 24, 10])
    )
    cursor = (f'<text x="32" y="70" font-family="{FONT}" font-size="24" font-weight="700" fill="#f4f4f6">Aa</text>'
              '<rect x="72" y="43" width="3.5" height="35" rx="1.75" fill="url(#g)"/>'
              '<path d="M36 85h48" stroke="#55555e" stroke-width="3" stroke-linecap="round"/>')
    (OUT / "step-1.svg").write_text(step(1, key))
    (OUT / "step-2.svg").write_text(step(2, waves))
    (OUT / "step-3.svg").write_text(step(3, cursor))


if __name__ == "__main__":
    main()
