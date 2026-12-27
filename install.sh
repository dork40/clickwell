#!/bin/sh
# Clickwell installer: ./install.sh   (or ./install.sh --uninstall)
set -e
here=$(cd "$(dirname "$0")" && pwd)
share=${XDG_DATA_HOME:-$HOME/.local/share}
dest=$share/clickwell
bin=$HOME/.local/bin

if [ "$1" = "--uninstall" ]; then
    systemctl --user disable --now clickwell-debounce.service clickwell.service 2>/dev/null || true
    for r in hyperx glorious; do
        [ ! -f "/etc/udev/rules.d/70-clickwell-$r.rules" ] || sudo rm -f "/etc/udev/rules.d/70-clickwell-$r.rules"
    done
    rm -rf "$dest" "$bin/clickwell" "$share/applications/io.github.dork40.Clickwell.desktop" \
           "$share/icons/hicolor/scalable/apps/io.github.dork40.Clickwell.svg"
    echo "Clickwell removed. Your settings are still in ~/.config/clickwell."
    exit 0
fi

need() { /usr/bin/python3 -c "$1" 2>/dev/null; }
if ! need "import gi; gi.require_version('Adw','1')" || ! need "import evdev"; then
    echo "Installing dependencies (GTK4, libadwaita, python-gobject, python-evdev)..."
    if   command -v pacman  >/dev/null; then sudo pacman -S --needed --noconfirm python-gobject gtk4 libadwaita python-evdev
    elif command -v dnf     >/dev/null; then sudo dnf install -y python3-gobject gtk4 libadwaita python3-evdev
    elif command -v apt-get >/dev/null; then sudo apt-get install -y python3-gi gir1.2-gtk-4.0 gir1.2-adw-1 python3-evdev
    elif command -v zypper  >/dev/null; then sudo zypper install -y python3-gobject typelib-1_0-Adw-1 python3-evdev
    else echo "Install python-gobject, gtk4, libadwaita and python-evdev with your package manager, then run this again."; exit 1
    fi
fi

# libratbag (ratbagd): DPI, polling rate, buttons and LEDs on Logitech, SteelSeries, Roccat, Glorious...
if ! command -v ratbagd >/dev/null && [ ! -x /usr/bin/ratbagd ] && [ ! -x /usr/lib/ratbagd ]; then
    echo "Installing libratbag (hardware settings for many gaming mice)..."
    if   command -v pacman  >/dev/null; then sudo pacman -S --needed --noconfirm libratbag || true
    elif command -v dnf     >/dev/null; then sudo dnf install -y libratbag-ratbagd || true
    elif command -v apt-get >/dev/null; then sudo apt-get install -y ratbagd || true
    elif command -v zypper  >/dev/null; then sudo zypper install -y libratbag-tools || true
    fi
fi
# ratbagd is D-Bus activated; enabling just makes the first start faster
systemctl list-unit-files ratbagd.service >/dev/null 2>&1 && sudo systemctl enable --now ratbagd.service 2>/dev/null || true
# OpenRGB (optional): lighting for hundreds more mice. It ships its own udev rules (60-openrgb.rules).
command -v openrgb >/dev/null || echo "Tip: install OpenRGB (package 'openrgb') to control RGB on many more mice."

mkdir -p "$dest" "$bin" "$share/applications" "$share/icons/hicolor/scalable/apps"
rm -rf "$dest/clickwell"
cp -r "$here/clickwell" "$dest/"
install -m755 "$here/bin/clickwell" "$dest/clickwell-bin"
ln -sf "$dest/clickwell-bin" "$bin/clickwell"
install -m644 "$here/data/io.github.dork40.Clickwell.desktop" "$share/applications/"
install -m644 "$here/data/io.github.dork40.Clickwell.svg" "$share/icons/hicolor/scalable/apps/"
# Lighting for HyperX Pulsefire Haste needs write access to its USB device node.
rules=/etc/udev/rules.d/70-clickwell-hyperx.rules
if ! cmp -s "$here/data/70-clickwell-hyperx.rules" "$rules" 2>/dev/null; then
    echo "Installing udev rule for mouse lighting (needs sudo)..."
    if sudo install -m644 "$here/data/70-clickwell-hyperx.rules" "$rules"; then
        sudo udevadm control --reload-rules
        sudo udevadm trigger --action=change --subsystem-match=usb --attr-match=idVendor=03f0 --attr-match=idProduct=0f8f || true
    fi
fi
# The same for a Glorious Model I 2 Wireless, only if one is plugged in (the Rust version controls it).
rules=/etc/udev/rules.d/70-clickwell-glorious.rules
if grep -qsE '^HID_ID=0003:0000093A:0000821[AD]$' /sys/class/hidraw/*/device/uevent &&
    ! cmp -s "$here/data/70-clickwell-glorious.rules" "$rules" 2>/dev/null; then
    echo "Installing udev rule for the Glorious Model I 2 (needs sudo)..."
    if sudo install -m644 "$here/data/70-clickwell-glorious.rules" "$rules"; then
        sudo udevadm control --reload-rules
        sudo udevadm trigger --action=change --subsystem-match=hidraw || true
    fi
fi
command -v update-desktop-database >/dev/null && update-desktop-database "$share/applications" 2>/dev/null || true
echo "Clickwell installed. Open it from your app menu."
