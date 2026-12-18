"""Battery levels of wireless mice and keyboards.

Sources, merged and de-duplicated by name:
  * kernel power_supply class (/sys/class/power_supply/*, scope=Device, e.g. hidpp_battery_0)
  * UPower over D-Bus (org.freedesktop.UPower), mice and keyboards only
libratbag's D-Bus API does not expose battery levels, so wireless mice it drives
show up through the kernel/UPower entries instead.
"""
import json
import os
from pathlib import Path

SYSFS = Path(os.environ.get("CLICKWELL_POWER_SUPPLY", "/sys/class/power_supply"))
LOW, CRITICAL = 20, 10
UPOWER_TYPES = {5: "mouse", 6: "keyboard"}      # UPower Device.Type enum
UPOWER_STATES = {1: "Charging", 2: "Discharging", 3: "Empty", 4: "Full", 5: "Not charging", 6: "Discharging"}
LEVELS = {"Critical": 5, "Low": 15, "Normal": 60, "High": 85, "Full": 100}   # capacity_level fallback


def _read(p):
    try:
        return p.read_text().strip()
    except OSError:
        return None


def from_sysfs(root=None):
    root = Path(root) if root else SYSFS
    out = []
    try:
        entries = sorted(root.iterdir())
    except OSError:
        return out
    for d in entries:
        if _read(d / "scope") != "Device":       # skip laptop batteries and AC adapters
            continue
        cap = _read(d / "capacity")
        pct = int(cap) if cap and cap.lstrip("-").isdigit() else LEVELS.get(_read(d / "capacity_level") or "")
        if pct is None:
            continue
        name = _read(d / "model_name") or d.name
        out.append({"name": name, "percent": max(0, min(100, pct)), "status": _read(d / "status") or "Unknown",
                    "kind": "keyboard" if "keyboard" in name.lower() else "mouse", "source": "kernel",
                    "id": d.name})
    return out


def _upower_devices():
    """[(path, props-dict)] straight from UPower; [] when it isn't there."""
    from gi.repository import Gio, GLib
    bus = Gio.bus_get_sync(Gio.BusType.SYSTEM, None)
    r = bus.call_sync("org.freedesktop.UPower", "/org/freedesktop/UPower", "org.freedesktop.UPower",
                      "EnumerateDevices", None, GLib.VariantType("(ao)"), 0, 2000, None)
    out = []
    for path in r.unpack()[0]:
        p = bus.call_sync("org.freedesktop.UPower", path, "org.freedesktop.DBus.Properties", "GetAll",
                          GLib.Variant("(s)", ("org.freedesktop.UPower.Device",)),
                          GLib.VariantType("(a{sv})"), 0, 2000, None)
        out.append((path, p.unpack()[0]))
    return out


def from_upower(fetch=None):
    try:
        devs = (fetch or _upower_devices)()
    except Exception:  # noqa: BLE001  no UPower / no system bus
        return []
    out = []
    for path, p in devs:
        kind = UPOWER_TYPES.get(p.get("Type"))
        if not kind or not p.get("IsPresent", True):
            continue
        out.append({"name": p.get("Model") or p.get("NativePath") or path.rsplit("/", 1)[-1],
                    "percent": int(round(p.get("Percentage", 0))),
                    "status": UPOWER_STATES.get(p.get("State"), "Unknown"), "kind": kind,
                    "source": "upower", "id": p.get("NativePath") or path})
    return out


def levels(root=None, fetch=None):
    seen, out = set(), []
    for b in from_sysfs(root) + from_upower(fetch):
        keys = {b["name"].lower(), b["id"]}
        if keys & seen:                    # UPower mirrors the kernel's hidpp entries
            continue
        seen |= keys
        b["level"] = "critical" if b["percent"] <= CRITICAL else "low" if b["percent"] <= LOW else "normal"
        if b["status"] == "Charging":
            b["level"] = "charging"
        out.append(b)
    return out


def icon(b):
    if b is None:
        return "battery-missing-symbolic"
    step = min(100, (b["percent"] + 5) // 10 * 10)
    return f"battery-level-{step}{'-charging' if b['status'] == 'Charging' else ''}-symbolic"


def match(bats, name):
    """The battery entry belonging to a device called `name`, if any."""
    n = (name or "").lower()
    for b in bats:
        bn = b["name"].lower()
        if n and (bn in n or n in bn):
            return b
    return None


def waybar(bats):
    if not bats:
        return {"text": "", "tooltip": "No wireless mouse battery found", "class": "none"}
    mice = [b for b in bats if b["kind"] == "mouse"] or bats
    worst = min(mice, key=lambda b: b["percent"])
    return {"text": f"\U0001F5B1 {worst['percent']}%",
            "tooltip": "\n".join(f"{b['name']}: {b['percent']}% ({b['status']})" for b in bats),
            "class": worst["level"], "percentage": worst["percent"]}


def main(argv):
    bats = levels()
    print(json.dumps(waybar(bats) if "--waybar" in argv else bats))
    return 0
