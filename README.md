<div align="center">

<img src="data/io.github.dork40.Clickwell.svg" width="96">

# Clickwell, written in Rust

Mouse settings for Linux: speed, acceleration, scrolling, buttons, click debounce, and hardware settings
(RGB, DPI, polling rate, button mapping) on mice supported by libratbag or OpenRGB.

![license](https://img.shields.io/badge/license-MIT-blue)
![Written in Rust, 1.93 or newer](https://img.shields.io/badge/Rust-1.93+-b7410e?logo=rust&logoColor=white)
![gtk](https://img.shields.io/badge/GTK-4.14+-informational)
![status: preview](https://img.shields.io/badge/status-preview-orange)

<img src="https://raw.githubusercontent.com/dork40/clickwell/main/docs/rust-preview.png" width="640" alt="The window: a drawing of the mouse glowing orange, next to the colour, brightness and effect settings">

</div>

This branch is Clickwell rewritten in Rust. It's a preview: the released Clickwell is still the
[Python version on `main`](https://github.com/dork40/clickwell), and its files are still in this branch
too, because the tests compare the two.

## Build and install

You need Rust 1.93 or newer ([rustup.rs](https://rustup.rs)), GTK 4.14 and libadwaita 1.5 with their
development files. That means Ubuntu 24.04 or newer, a current Fedora, or Arch.

| | |
|---|---|
| Arch | `sudo pacman -S --needed git base-devel rust gtk4 libadwaita` |
| Fedora | `sudo dnf install git gcc gtk4-devel libadwaita-devel` |
| Debian / Ubuntu | `sudo apt install git build-essential libgtk-4-dev libadwaita-1-dev` |

```sh
git clone -b rust https://github.com/dork40/clickwell clickwell-rs && cd clickwell-rs
packaging/rust/install.sh
```

It installs as `clickwell-rs` in `~/.local/bin`, for your user only, next to the normal Clickwell. Both use the
same settings. To remove it: `packaging/rust/install.sh --uninstall`.

To only build it, or run the tests (they never touch your real mouse or settings):

```sh
cargo build --release --locked -p clickwell-cli -p clickwell-app
cargo test --locked -p clickwell-core -p clickwell-cli
```

## What's in here

| Crate | |
|---|---|
| `crates/core` | settings files, desktops, mice, the click filter and the background service |
| `crates/cli` | `clickwell-rs`: command line and services, without GTK so it stays small |
| `crates/app` | `clickwell-rs-window`: the window |

[PARITY.md](PARITY.md) lists every feature, the test that covers it, and what differs from Python on purpose.
Compared with the Python version, measured on 22 December 2026 with the first preview (window: median of 6
starts on a virtual display with software drawing; click filter: one run in a virtual machine):

| | Python | Rust |
|---|---|---|
| Window visible | 496 ms | 227 ms |
| Window memory | 53 MB | 38 MB |
| Click filter memory | 24 MB | 2.7 MB |
| Background service memory | 14.7 MB | 2.1 MB |

Not done yet: real mice other than the HyperX Pulsefire Haste, real desktops other than Hyprland, a Flatpak
build, and a try with a screen reader.

## What it does

| | |
|---|---|
| Speed | -1 to +1, applied as you drag |
| Acceleration | on (adaptive) or off (flat, 1:1, good for games) |
| Scrolling | natural scrolling and scroll speed |
| Buttons | left-handed, middle click by pressing left + right together |
| Single clicks or butterfly | one switch you turn yourself: one press is one click (with a time from 5 to 300 ms), or every press counts |
| Click test | CPS counter (now + best), and for each press how long the button was up and whether it passed |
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
<summary>Single clicks and butterfly</summary>

The switch is at the top of the *Clicks* page, for all mice. Games, windows and profiles never change it. From a
terminal or a panel button: `clickwell-rs --click-mode single`, `butterfly` or `toggle`; it prints the new mode.

The mouse is taken over and its events pass through a virtual copy with the same name.

**Butterfly:** every press and release goes through as it comes. With two fingers on one button it can be open
for only a few ms between presses, and libinput, which handles mice on Linux desktops, takes that for a bouncing
contact: in a test with 15 to 25 presses a second and 5 to 10 ms in between nearly all of them were lost
without Clickwell. In this mode all arrived. A mouse may still filter clicks itself; nothing here can
bring those back.

**Single clicks:** clicks pass at once, too.
A press that comes too soon after the button opened (the time you set, at least 15 ms) isn't a new click. If you
then hold it for 250 ms it counts after all, as a drag. A button that has been seen opening in the middle
of a click also has its releases wait a little, at most 15 ms, so drags survive.

It runs as the `clickwell-rs-filter` user service, only while something needs it, and follows your settings while it
runs. If it ever stops or hangs, the mouse goes back to normal by itself.

It adds about 0.02 ms to movement and clicks, about 0.1 ms to the slowest of 100 (measured in a virtual machine).
That is little, not nothing: [docs/latency.md](docs/latency.md) has all numbers and says when a release waits.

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
| Built-in (Rust version) | Glorious Model I 2 Wireless (cable `093a:821a`, receiver `093a:821d`) | colour, brightness, effects, DPI levels, report rate; battery through the receiver. Colours and DPI levels shown to work on the cable; the receiver is untested |
| [libratbag](https://github.com/libratbag/libratbag) (`ratbagd`, D-Bus) | Logitech G/MX (HID++), SteelSeries, Roccat, some Razer, Glorious/Sinowealth, ... — [device list](https://github.com/libratbag/libratbag/tree/master/data/devices) | DPI, polling rate, button mapping, LEDs, written to the mouse |
| [OpenRGB](https://openrgb.org) (SDK server, port 6742) | hundreds of RGB mice — [device list](https://openrgb.org/devices.html) | colour, brightness, effects |

Install libratbag yourself if you want it (`libratbag`, or `ratbagd` on Debian and Ubuntu). OpenRGB is optional (`openrgb` package; it ships its own udev rules,
`60-openrgb.rules`, needed for access without root). If no OpenRGB server is running, Clickwell starts
a headless one (`openrgb --server --noautoconnect`) and stops it when Clickwell closes. If no
provider knows your mouse, Clickwell says so; there's no hardware control for it on Linux yet.

**Honestly tested:** the HyperX on real hardware; listing controllers from a real OpenRGB 1.1 server;
ratbagd starting and listing devices (none supported on the test PC). The libratbag and OpenRGB
write paths are covered by unit tests against fakes and by emulated devices (see [docs/devices.md](docs/devices.md)),
not by real Logitech/Razer/SteelSeries mice. The Glorious Model I 2 was tried on its cable only (colours and DPI levels). Reports welcome.

Glorious protocol: [docs/glorious-protocol.md](docs/glorious-protocol.md). It needs the udev rule
[70-clickwell-glorious.rules](data/70-clickwell-glorious.rules), which *Health check* offers to add. This mouse can't be
read: Clickwell shows what it last sent. DPI levels go to the mouse all together with *Save to mouse*, nothing
before that. If its lights stay dark, unplug the mouse and plug it back in.

HyperX protocol: [docs/hyperx-protocol.md](docs/hyperx-protocol.md). The light needs the udev rule
[70-clickwell-hyperx.rules](data/70-clickwell-hyperx.rules). *Health check* in the menu offers to add it; replug the
mouse once afterwards. From a terminal: `clickwell-rs --light ff8800 [brightness%]` or `clickwell-rs --light off`.
A new colour, and turning the light off or on, is stored in the mouse within about two seconds; the pointer
stops once for about a second then. Breathing, Rainbow and a profile's own colour have to be sent all the
time while the mouse rests, and make it slow for up to 2 seconds when you pick it up.
</details>

## Battery, backup and health check

- **Battery:** wireless mice (and keyboards) report their charge through the kernel
  (`/sys/class/power_supply/*` with `scope=Device`, e.g. Logitech `hidpp_battery_*`) or UPower.
  Clickwell shows it in the header and warns once when it drops to 20 %.
  `clickwell-rs --battery` prints every level as JSON.
- **Export / import:** menu → *Export settings…* writes everything (pointer settings, debounce,
  lighting, hardware, profiles) to one `.clickwell.json`; *Import settings…* checks the file, asks,
  then merges it per mouse. From a terminal: `clickwell-rs --export FILE`, `clickwell-rs --import FILE [--yes]`.
- **Health check:** menu → *Health check* (also opens by itself on first launch if something is
  missing) lists the pieces Clickwell uses and offers a *Fix* button. Fixes ask for your password with
  `pkexec` and the command is shown in the tooltip. Terminal version: `clickwell-rs --health`.

### Waybar module

```jsonc
// ~/.config/waybar/config
"custom/mouse-battery": {
    "exec": "clickwell-rs --battery --waybar",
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

## Profiles and background mode

Profiles are named sets of pointer speed, acceleration, scroll speed and (on mice with hardware DPI) DPI.
Give a profile some app window classes and it switches on while that app has focus (Hyprland and Sway;
on GNOME/KDE profiles work through the quick toggle only). Turn on **Run in background** to keep switching
with the window closed: that enables the `clickwell-rs` user service (`clickwell-rs --daemon`), which also shows a
tray icon when your panel has one (left click opens Clickwell, right click toggles Gaming mode).

`clickwell-rs --toggle gaming` flips the Gaming quick profile (flat acceleration) and prints 1/0;
`clickwell-rs --status gaming` prints 1 or 0, handy for panel buttons.
