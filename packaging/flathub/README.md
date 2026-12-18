# Flathub packaging

`io.github.dork40.Clickwell.yml` builds Clickwell from the tagged GitHub release on
`org.gnome.Platform` with python-evdev built from its pinned PyPI sdist.

## How the sandboxed app reaches the desktop

Clickwell changes desktop settings, so it cannot work fully sandboxed:

- Desktop tools (`hyprctl`, `swaymsg`, `gsettings`, `qdbus`, `kwriteconfig`, `xinput`, `systemctl`,
  `openrgb`) run on the host. `clickwell/hostcmd.py` detects `/.flatpak-info` and prefixes every
  external command with `flatpak-spawn --host` (needs `--talk-name=org.freedesktop.Flatpak`).
  Outside Flatpak it does nothing.
- Persistent settings are written to the host's `~/.config/{hypr,sway,autostart,gtk-*,kdeglobals}`,
  so those paths are exposed. Clickwell's own settings stay in `~/.var/app/io.github.dork40.Clickwell`.
- The background mode and input filter are systemd `--user` units written to the host's
  `~/.config/systemd/user` and started with `systemctl --user` on the host. Their `ExecStart` is
  `flatpak run --command=clickwell io.github.dork40.Clickwell --daemon|--filter`, so they run
  inside the same sandbox and read the same settings.
- Input devices, uinput and HyperX usbfs need `--device=all`; the OpenRGB SDK server is reached
  on localhost (`--share=network`); libratbag and UPower over the system bus.

## Trade-offs

- `flatpak-spawn --host` access is effectively unsandboxed (flatpak-builder-lint warns
  `finish-args-flatpak-spawn-access`); Flathub needs a linter exception for it. Ask for it in the PR
  with the reasons above. Several settings apps on Flathub have the same exception.
- The udev rule (`data/70-clickwell-hyperx.rules`) cannot be installed by a Flatpak. The health
  check's "Fix" buttons run `pkexec` on the host to install it; native packages ship it.
- Host checks in the health page that look at files (e.g. `/usr/lib/ratbagd`) see the sandbox, not
  the host; the D-Bus checks are accurate.

## Local test

```sh
flatpak install --user flathub org.flatpak.Builder org.gnome.Sdk//51
flatpak run org.flatpak.Builder --user --install --force-clean --install-deps-from=flathub build io.github.dork40.Clickwell.yml
flatpak run io.github.dork40.Clickwell
flatpak run --command=flatpak-builder-lint org.flatpak.Builder manifest io.github.dork40.Clickwell.yml
```

## Submitting

Fork `flathub/flathub` with all branches, branch from `new-pr`, add this manifest only, and open a
PR against `new-pr` using Flathub's template checklist (description, a short Flatpak demo video,
the ID/policy boxes) and an explanation of every permission above.
