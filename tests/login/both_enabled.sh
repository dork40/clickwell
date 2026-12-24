#!/bin/bash
# What happens at login when the filter of the Python app and this one are both enabled?
#   tests/login/both_enabled.sh [times]
# Both are wanted by graphical-session.target, and this one has Conflicts= with the other. Uses a
# systemd user manager of its own with a temporary home; the real one only lends it a cgroup.
# The [Unit] and [Install] parts are those of units.rs, the programs are stand-ins.
set -eu
one() {
    t=$(mktemp -d)
    u=$t/cfg/systemd/user
    mkdir -p "$u/graphical-session.target.wants"
    mkdir -m 700 "$t/run"
    printf '[Unit]\nDescription=a made-up session\n' >"$u/graphical-session.target"
    unit() { # name, more for [Unit]
        printf '[Unit]\nPartOf=graphical-session.target\n%b[Service]\nExecStart=/bin/sh -c "echo %s >>%s/log; exec sleep 60"\nRestart=on-failure\n[Install]\nWantedBy=graphical-session.target\n' \
            "$2" "$1" "$t" >"$u/$1.service"
        ln -s "../$1.service" "$u/graphical-session.target.wants/"
    }
    unit clickwell-debounce ""
    unit clickwell-rs-filter "After=graphical-session.target\nConflicts=clickwell-debounce.service\n"
    cat >"$t/go.sh" <<E
export XDG_RUNTIME_DIR=$t/run XDG_CONFIG_HOME=$t/cfg HOME=$t DBUS_SESSION_BUS_ADDRESS=unix:path=$t/run/bus
unset NOTIFY_SOCKET LISTEN_FDS LISTEN_PID MANAGERPID INVOCATION_ID
/usr/lib/systemd/systemd --user --unit=basic.target --log-target=console >$t/systemd.log 2>&1 &
for i in \$(seq 50); do [ -S $t/run/systemd/private ] && break; sleep 0.1; done
sleep 0.3
systemctl --user start graphical-session.target
sleep 1
echo "python: \$(systemctl --user is-active clickwell-debounce) rust: \$(systemctl --user is-active clickwell-rs-filter)"
systemctl --user exit
wait
exit 0
E
    got=$(systemd-run --user --quiet --wait --pipe --collect -p Delegate=yes bash "$t/go.sh")
    chmod -R u+rwx "$t"
    rm -rf "$t"
    echo "$got"
    [ "$got" = "python: inactive rust: active" ]
}
for _ in $(seq "${1:-3}"); do one; done
