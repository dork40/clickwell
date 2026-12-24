<div align="center">

<img src="data/io.github.dork40.Clickwell.svg" width="96">

# Clickwell

Mouse settings for Linux: speed, acceleration, scrolling, buttons, click debounce, and hardware settings
(RGB, DPI, polling rate, button mapping) on mice supported by libratbag or OpenRGB.

![license](https://img.shields.io/badge/license-MIT-blue) ![gtk](https://img.shields.io/badge/GTK-4-informational)
![current version: Python](https://img.shields.io/badge/current_version-Python-3776ab?logo=python&logoColor=white)
[![Rust rewrite: preview](https://img.shields.io/badge/Rust_rewrite-preview-b7410e?logo=rust&logoColor=white)](https://github.com/dork40/clickwell/tree/rust)

<img src="docs/screenshot.png" width="460">

</div>

```sh
git clone https://github.com/dork40/clickwell && cd clickwell && ./install.sh
```

## The Rust rewrite (preview)

<img src="docs/rust-preview.png" width="640" alt="The new window: a drawing of the mouse glowing orange, next to the colour, brightness and effect settings">

I'm rewriting Clickwell in Rust, with a new window. It's on the
[`rust` branch](https://github.com/dork40/clickwell/tree/rust) and in
[pull request #1](https://github.com/dork40/clickwell/pull/1).

**It isn't released yet.** Clickwell 1.2.0, which the command above installs, is still the Python version.

| | Python | Rust |
|---|---|---|
| Window visible | 496 ms | 227 ms |
| Window memory | 53 MB | 38 MB |
| Click filter memory | 24 MB | 2.7 MB |
| Background service memory | 14.7 MB | 2.1 MB |

<sub>Measured on 22 December 2026 with the first preview. Window: median of 6 starts on a virtual
display with software drawing. Click filter: one run in a virtual machine.</sub>

The click filter works better too. It catches a worn switch that lets go in the middle of a click, and it
picks up a mouse you plug in later. The Python one misses both.

What isn't finished:

- The only real mouse it has run with is the HyperX Pulsefire Haste, on Hyprland. The other mice and
  desktops are tested against stand-ins.
- The Flatpak hasn't been built, and nobody has tried it with a screen reader.

It installs next to the normal Clickwell as `clickwell-rs` and uses the same settings. You need Rust 1.93,
GTK 4.14 and libadwaita 1.5 (Ubuntu 24.04 or newer):

```sh
git clone -b rust https://github.com/dork40/clickwell clickwell-rs && cd clickwell-rs
packaging/rust/install.sh               # remove it again with --uninstall
```

[PARITY.md](https://github.com/dork40/clickwell/blob/rust/PARITY.md) lists every feature and its test.

## What it does

| | |
|---|---|
| Speed | -1 to +1, applied as you drag |
| Acceleration | on (adaptive) or off (flat, 1:1, good for games) |
| Scrolling | natural scrolling and scroll speed |
| Buttons | left-handed, middle click by pressing left + right together |
| Click debounce | 0–80 ms per mouse, for worn switches that double-click or drop drags |
| Click test | CPS counter (now + best) and the time between clicks |
| Lighting | colour, brightness, on/off and effect, for mice with a hardware provider (below) |
| Performance | DPI and polling rate, where libratbag supports the mouse |
| Button mapping | stored in the mouse, where libratbag supports it |

Pick **All mice** or one mouse. Changes apply instantly and are kept after a restart.

<details>
<summary>Desktops</summary>

| Desktop | How it's applied | Per mouse |
|---|---|---|
| Hyprland (Lua or classic config) | `hyprctl`, plus one include line in your config | yes |
| Sway | `swaymsg`, plus an `include` line | yes |
| KDE Plasma (Wayland) | KWin D-Bus + `kcminputrc` | yes |
| GNOME and friends | `gsettings` | no, one setting for all |
| Any X11 desktop | `xinput` (libinput driver), re-applied at login | yes |

Clickwell only adds one line to your Hyprland or Sway config, and saves a copy of the original
next to it as `*.bak-clickwell` first. Everything else lives in its own file.
</details>

<details>
<summary>How the debounce works</summary>

The mouse is taken over and its events pass through a virtual copy with the same name. The first
press or release of a button goes through straight away, then further changes of that button are
ignored for the time you set. If the button really did change during that window, the real state
is sent when it ends, so a button can't get stuck. It runs as the `clickwell-debounce` user
service and only while at least one mouse has debounce on. If it ever stops, the mouse goes back
to normal by itself.

Needs read access to `/dev/input/event*` (the `input` group) and `/dev/uinput`, which most
desktops already give the logged-in user.
</details>

<details open>
<summary>Supported mice (hardware settings)</summary>

Desktop settings (speed, scrolling, buttons, debounce) work with **every** mouse. Settings that live
inside the mouse need a driver that speaks its protocol. Clickwell asks, in this order, and shows only
what the chosen one supports:

| Provider | Mice | What |
|---|---|---|
| Built-in | HyperX Pulsefire Haste (wired, `03f0:0f8f`) | colour, brightness, on/off, saved in the mouse |
| [libratbag](https://github.com/libratbag/libratbag) (`ratbagd`, D-Bus) | Logitech G/MX (HID++), SteelSeries, Roccat, some Razer, Glorious/Sinowealth, ... — [device list](https://github.com/libratbag/libratbag/tree/master/data/devices) | DPI, polling rate, button mapping, LEDs, written to the mouse |
| [OpenRGB](https://openrgb.org) (SDK server, port 6742) | hundreds of RGB mice — [device list](https://openrgb.org/devices.html) | colour, brightness, effects |

`install.sh` installs libratbag. OpenRGB is optional (`openrgb` package; it ships its own udev rules,
`60-openrgb.rules`, needed for access without root). If no OpenRGB server is running, Clickwell starts
a headless one (`openrgb --server --noautoconnect`) and stops it when Clickwell closes. If no
provider knows your mouse, Clickwell says so; there's no hardware control for it on Linux yet.

**Honestly tested:** the HyperX on real hardware; listing controllers from a real OpenRGB 1.1 server;
ratbagd starting and listing devices (none supported on the test PC). The libratbag and OpenRGB
write paths are covered by unit tests against fakes and by emulated devices (see [docs/devices.md](docs/devices.md)),
not by real Logitech/Razer/SteelSeries mice. Reports welcome.

HyperX protocol: [docs/hyperx-protocol.md](docs/hyperx-protocol.md). `install.sh` adds a udev rule
(`70-clickwell-hyperx.rules`, `TAG+="uaccess"`); replug once afterwards. From a terminal:
`python3 -m clickwell.hyperx ff8800 [brightness%]` or `python3 -m clickwell.hyperx off`.
</details>

## Battery, backup and health check

- **Battery:** wireless mice (and keyboards) report their charge through the kernel
  (`/sys/class/power_supply/*` with `scope=Device`, e.g. Logitech `hidpp_battery_*`) or UPower.
  Clickwell shows it in the header and warns once when it drops to 20 %.
  `clickwell --battery` prints every level as JSON.
- **Export / import:** menu → *Export settings…* writes everything (pointer settings, debounce,
  lighting, hardware, profiles) to one `.clickwell.json`; *Import settings…* checks the file, asks,
  then merges it per mouse. From a terminal: `clickwell --export FILE`, `clickwell --import FILE [--yes]`.
- **Health check:** menu → *Health check* (also opens by itself on first launch if something is
  missing) lists the pieces Clickwell uses and offers a *Fix* button. Fixes ask for your password with
  `pkexec` and the command is shown in the tooltip. Terminal version: `clickwell --health`.

### Waybar module

```jsonc
// ~/.config/waybar/config
"custom/mouse-battery": {
    "exec": "clickwell --battery --waybar",
    "return-type": "json",
    "interval": 60,
    "format": "{}",
    "tooltip": true
}
```

```css
/* ~/.config/waybar/style.css */
#custom-mouse-battery.low      { color: #f5a97f; }
#custom-mouse-battery.critical { color: #ed8796; }
#custom-mouse-battery.none     { padding: 0; }
```

Output is `{"text", "tooltip", "class", "percentage"}`; `class` is `normal`, `charging`, `low`,
`critical` or `none` (no wireless mouse found, empty text).

## Uninstall

```sh
./install.sh --uninstall
```

## Profiles and background mode

Profiles are named sets of pointer speed, acceleration, scroll speed and (on mice with hardware DPI) DPI.
Give a profile some app window classes and it switches on while that app has focus (Hyprland and Sway;
on GNOME/KDE profiles work through the quick toggle only). Turn on **Run in background** to keep switching
with the window closed: that enables the `clickwell` user service (`clickwell --daemon`), which also shows a
tray icon when your panel has one (left click opens Clickwell, right click toggles Gaming mode).

`clickwell --toggle gaming` flips the Gaming quick profile (flat acceleration) and prints 1/0;
`clickwell --status gaming` prints 1 or 0, handy for panel buttons.

## License

[MIT](LICENSE). In short: free to use, change and fork, without any warranty, and at your own risk.
See the [disclaimer](DISCLAIMER.md).
