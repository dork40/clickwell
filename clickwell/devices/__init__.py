"""Hardware providers. Order of preference: native drivers > libratbag > OpenRGB.

detect() returns (devices, hints). A mouse found by more than one provider is
only listed once, by the most capable provider.
"""
import re

from .base import Device  # noqa: F401

COMMON = {"mouse", "gaming", "wireless", "wired", "optical", "usb", "receiver", "edition", "inc", "the",
          "hp", "rgb"}


def words(name):
    return {w for w in re.findall(r"[a-z0-9]+", name.lower()) if w not in COMMON}


def same_mouse(a, b):
    """Fuzzy: 'HyperX Pulsefire Haste' vs 'HP, Inc HyperX Pulsefire Haste' -> True."""
    wa, wb = words(a), words(b)
    return bool(wa and wb) and (wa <= wb or wb <= wa)


def merge(*groups):
    out = []
    for group in groups:
        earlier = list(out)              # never merge two mice from the same provider
        out += [d for d in group if not any(same_mouse(d.name, o.name) for o in earlier)]
    return out


def detect(openrgb_enabled=True):
    from . import native, ratbag
    hints = []
    nat = native.probe()
    rb, hint = ratbag.probe()
    if hint:
        hints.append(hint)
    orgb = []
    if openrgb_enabled:
        from . import openrgb
        try:
            orgb, hint = openrgb.probe()
        except (OSError, ValueError) as e:
            orgb, hint = [], f"OpenRGB: {e}"
        if hint:
            hints.append(hint)
    return merge(nat, rb, orgb), hints


def shutdown():
    from . import openrgb
    openrgb.stop_server()
