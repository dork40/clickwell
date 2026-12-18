"""DPI / sensitivity calculator (pure maths, no GTK).

Every game turns the camera by  yaw x sensitivity  degrees per mouse count, so

    cm/360 = 360 / (yaw x sens x DPI) x 2.54

and converting between games keeps  yaw x sens x DPI  constant.

Yaw constants (degrees per count at sensitivity 1), cross-checked against several converters:
  - Source / CS:GO / CS2 / Apex / Quake: 0.022  (Source engine m_yaw default 0.022)
  - Valorant: 0.07  (Riot-documented; 0.07 / 0.022 = 3.1818 CS->Val ratio)
  - Overwatch 2: 0.0066
  - Fortnite: 0.005555 per 1 % of the X-axis slider (0.5555 at 100 %)
  - Rainbow Six Siege: 0.00572958 at the default MouseSensitivityMultiplierUnit 0.02
  Sources: https://mousetester.io/sensitivity-converter/ ,
           https://instincttweaks.com/tools/sens-converter ,
           https://keymap.io/sensitivity-converter/fortnite-to-valorant/ ,
           https://rigpolice.com/mouse/sensitivity/
  - Minecraft (Java): not linear. f = s*0.6 + 0.2, degrees/count = f^3 * 8 * 0.15 = 1.2 f^3, where s is
    options.txt mouseSensitivity (0..1, the in-game 100 % = 0.5, so % = s*200). From the decompiled
    MouseHandler (turnPlayer) / Entity.turn (x0.15).
  - Roblox: no published constant; the community value used here (0.5 per unit of camera sensitivity) is
    an approximation — the UI labels it as such.
"""
import math

CM_PER_INCH = 2.54

# key: (label, yaw or None for non-linear, unit hint)
GAMES = {
    "cs2": ("CS2 / CS:GO", 0.022, ""),
    "valorant": ("Valorant", 0.07, ""),
    "apex": ("Apex Legends", 0.022, ""),
    "ow2": ("Overwatch 2", 0.0066, ""),
    "fortnite": ("Fortnite", 0.005555, "%"),
    "r6": ("Rainbow Six Siege", 0.00572958, ""),
    "roblox": ("Roblox (approx.)", 0.5, ""),
    "minecraft": ("Minecraft Java", None, "%"),
    "source": ("Quake / Source yaw", 0.022, ""),
    "custom": ("Custom yaw", None, ""),
}


def deg_per_count(game, sens, custom_yaw=0.022):
    """Degrees turned per mouse count at this in-game sensitivity."""
    if game == "minecraft":            # sens given as the in-game percentage (100 % = 0.5 in options.txt)
        f = (sens / 200.0) * 0.6 + 0.2
        return 1.2 * f ** 3
    yaw = custom_yaw if game == "custom" else GAMES[game][1]
    return yaw * sens


def sens_for_deg(game, deg, custom_yaw=0.022):
    """Inverse of deg_per_count."""
    if game == "minecraft":
        f = (deg / 1.2) ** (1 / 3)
        return (f - 0.2) / 0.6 * 200.0
    yaw = custom_yaw if game == "custom" else GAMES[game][1]
    return deg / yaw


def cm360(game, sens, dpi, custom_yaw=0.022):
    d = deg_per_count(game, sens, custom_yaw) * dpi
    return math.inf if d <= 0 else 360.0 / d * CM_PER_INCH


def in360(game, sens, dpi, custom_yaw=0.022):
    return cm360(game, sens, dpi, custom_yaw) / CM_PER_INCH


def convert(src, sens, dst, dpi_from=800, dpi_to=None, yaw_src=0.022, yaw_dst=0.022):
    """Sensitivity in `dst` (at dpi_to) that gives the same cm/360 as `sens` in `src` at dpi_from."""
    dpi_to = dpi_to or dpi_from
    deg = deg_per_count(src, sens, yaw_src) * dpi_from / dpi_to
    return sens_for_deg(dst, deg, yaw_dst)


def sens_for_cm(game, cm, dpi, custom_yaw=0.022):
    """Sensitivity that gives exactly `cm` per 360 at `dpi`."""
    deg = 360.0 * CM_PER_INCH / (cm * dpi)
    return sens_for_deg(game, deg, custom_yaw)
