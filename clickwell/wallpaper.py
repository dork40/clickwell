"""Find the current wallpaper and its dominant colour (for 'match wallpaper' lighting).

Tries, in order: swww / awww (`query`), hyprpaper (`hyprctl hyprpaper listactive`, then its config),
GNOME/Cinnamon gsettings picture-uri, KDE's config, then a common ~/.config/clickwell override.
The colour is computed with GdkPixbuf (already needed by GTK), no extra libraries.
"""
import colorsys
import os
import re
import shutil
import subprocess
from pathlib import Path
from urllib.parse import unquote, urlparse

IMAGE_EXT = (".png", ".jpg", ".jpeg", ".webp", ".bmp", ".gif", ".tif", ".tiff", ".avif", ".jxl")


def _run(cmd, timeout=3):
    if not shutil.which(cmd[0]):
        return ""
    try:
        return subprocess.run(cmd, capture_output=True, text=True, timeout=timeout).stdout or ""
    except (OSError, subprocess.TimeoutExpired):
        return ""


def _existing(p):
    p = os.path.expanduser(unquote(p.strip().strip("'\"")))
    if p.startswith("file://"):
        p = unquote(urlparse(p).path)
    return p if p and os.path.isfile(p) else None


def from_swww_query(text):
    """`swww query` / `awww query` output -> first image path.
    e.g. 'DP-1: 2560x1440, scale: 1, currently displaying: image: /path/a.jpg'"""
    for m in re.finditer(r"image:\s*(.+?)\s*$", text, re.M):
        p = _existing(m.group(1))
        if p:
            return p
    return None


def from_hyprpaper(text):
    """hyprpaper listactive ('DP-1 = /p.png') or hyprpaper.conf ('wallpaper = DP-1,/p.png' / 'path = /p.png')."""
    for line in text.splitlines():
        line = line.split("#", 1)[0]
        if "=" not in line:
            continue
        k, v = (s.strip() for s in line.split("=", 1))
        for cand in (v, v.split(",", 1)[-1]):
            p = _existing(cand)
            if p and p.lower().endswith(IMAGE_EXT):
                return p
    return None


def wallpaper_path(env=os.environ):
    for tool in ("swww", "awww"):
        p = from_swww_query(_run([tool, "query"]))
        if p:
            return p
    p = from_hyprpaper(_run(["hyprctl", "hyprpaper", "listactive"]))
    if p:
        return p
    conf = Path(env.get("XDG_CONFIG_HOME") or Path.home() / ".config")
    try:
        p = from_hyprpaper((conf / "hypr" / "hyprpaper.conf").read_text())
        if p:
            return p
    except OSError:
        pass
    dark = "dark" in _run(["gsettings", "get", "org.gnome.desktop.interface", "color-scheme"])
    for schema, keys in (("org.gnome.desktop.background", ("picture-uri-dark", "picture-uri") if dark
                          else ("picture-uri", "picture-uri-dark")),
                         ("org.cinnamon.desktop.background", ("picture-uri",))):
        for key in keys:
            p = _existing(_run(["gsettings", "get", schema, key]))
            if p:
                return p
    try:   # KDE Plasma
        m = re.search(r"^Image=(.+)$", (conf / "plasma-org.kde.plasma.desktop-appletsrc").read_text(), re.M)
        if m:
            p = _existing(m.group(1))
            if p:
                return p
    except OSError:
        pass
    return None


def dominant(pixels, n_channels=3):
    """Dominant 'accent' colour of raw RGB(A) bytes: bucket hues of reasonably saturated pixels,
    weight by saturation, return the mean colour of the heaviest bucket (boosted so a mouse LED
    shows it). Falls back to the plain average for grey images."""
    buckets = {}
    total = [0, 0, 0, 0]
    for i in range(0, len(pixels) - n_channels + 1, n_channels):
        r, g, b = pixels[i], pixels[i + 1], pixels[i + 2]
        total[0] += r
        total[1] += g
        total[2] += b
        total[3] += 1
        h, s, v = colorsys.rgb_to_hsv(r / 255, g / 255, b / 255)
        if s < 0.25 or v < 0.15:
            continue
        w = s * v
        k = int(h * 24) % 24
        acc = buckets.setdefault(k, [0.0, 0.0, 0.0, 0.0])
        acc[0] += r * w
        acc[1] += g * w
        acc[2] += b * w
        acc[3] += w
    if not total[3]:
        return (255, 255, 255)
    if buckets:
        acc = max(buckets.values(), key=lambda a: a[3])
        if acc[3] > 0.02 * total[3]:
            r, g, b = (acc[j] / acc[3] for j in range(3))
            h, s, v = colorsys.rgb_to_hsv(r / 255, g / 255, b / 255)
            r, g, b = colorsys.hsv_to_rgb(h, max(s, 0.6), 1.0)   # LEDs look washed out otherwise
            return tuple(round(c * 255) for c in (r, g, b))
    return tuple(round(total[j] / total[3]) for j in range(3))


def dominant_of_file(path, size=64):
    import gi
    gi.require_version("GdkPixbuf", "2.0")
    from gi.repository import GdkPixbuf
    pb = GdkPixbuf.Pixbuf.new_from_file_at_scale(path, size, size, True)
    w, h, rs, nc = pb.get_width(), pb.get_height(), pb.get_rowstride(), pb.get_n_channels()
    data = pb.get_pixels()
    rows = b"".join(bytes(data[y * rs: y * rs + w * nc]) for y in range(h))
    return dominant(rows, nc)


def wallpaper_colour():
    """(rgb, path) or (None, None) if no wallpaper could be found/read."""
    p = wallpaper_path()
    if not p:
        return None, None
    try:
        return dominant_of_file(p), p
    except Exception:  # noqa: BLE001  unreadable/unsupported image
        return None, p
