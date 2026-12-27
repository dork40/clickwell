#!/bin/sh
# Install the Rust preview of Clickwell next to the released app, for this user only:
#   packaging/rust/install.sh            build and install
#   packaging/rust/install.sh --uninstall
# It is a program of its own ("clickwell-rs"). The installed Clickwell, its services and the
# system are not touched, and nothing here asks for a password. Both use the same settings.
set -eu
here=$(cd "$(dirname "$0")/../.." && pwd)
bin=${CLICKWELL_BINDIR:-$HOME/.local/bin}
share=${XDG_DATA_HOME:-$HOME/.local/share}
conf=${XDG_CONFIG_HOME:-$HOME/.config}
id=io.github.dork40.ClickwellRs

if [ "${1-}" = "--uninstall" ]; then
    for u in clickwell-rs.service clickwell-rs-filter.service; do
        if [ -f "$conf/systemd/user/$u" ]; then
            systemctl --user disable --now "$u" 2>/dev/null || true
            rm -f "$conf/systemd/user/$u"
        fi
    done
    rm -f "$bin/clickwell-rs" "$bin/clickwell-rs-window" "$share/applications/$id.desktop" \
        "$share/icons/hicolor/scalable/apps/$id.svg"
    echo "The preview is gone. Your settings are still in $conf/clickwell."
    exit 0
fi

command -v cargo >/dev/null || { echo "Rust 1.93 or newer is needed to build this (rustup.rs)."; exit 1; }
if ! pkg-config --atleast-version=4.14 gtk4 || ! pkg-config --atleast-version=1.5 libadwaita-1; then
    echo "GTK 4.14 and libadwaita 1.5 or newer are needed, with their development files:"
    echo "  Arch: gtk4 libadwaita   Fedora: gtk4-devel libadwaita-devel   Debian/Ubuntu: libgtk-4-dev libadwaita-1-dev"
    exit 1
fi
cd "$here"
cargo build --release --locked -j"${JOBS:-3}" -p clickwell-cli -p clickwell-app
target=${CARGO_TARGET_DIR:-target}/release
install -Dm755 "$target/clickwell-rs" "$bin/clickwell-rs"
install -Dm755 "$target/clickwell-rs-window" "$bin/clickwell-rs-window"
install -Dm644 "data/$id.svg" "$share/icons/hicolor/scalable/apps/$id.svg"
mkdir -p "$share/applications"
sed "s|^Exec=.*|Exec=\"$bin/clickwell-rs\"|" "data/$id.desktop" >"$share/applications/$id.desktop"
if grep -qsE '^HID_ID=0003:0000093A:0000821[AD]$' /sys/class/hidraw/*/device/uevent &&
    [ ! -f /etc/udev/rules.d/70-clickwell-glorious.rules ]; then
    echo "For the settings inside your Glorious mouse, open the health check in the menu once: it adds a udev rule."
fi
echo "Installed. Open \"Clickwell (Rust preview)\" from your app menu."
if pgrep -x clickwell-rs-wi >/dev/null 2>&1; then
    echo "It is open now with the old version: close it and open it again."
fi
