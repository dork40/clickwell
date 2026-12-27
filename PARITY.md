# Clickwell in Rust: what is there, and how it was checked

Compared with the Python version 1.2.0 plus its unreleased "Follow power profile".
The Python files are still in this repository; nothing was removed.

**Proven** means an automated test ran it. **Same as Python** means it was compared with output
recorded from the Python code (`tests/parity/gen_fixtures.py`, `crates/core/tests/fixtures`).
"Live" in the last column is what no test could do: it needs a real mouse or a real desktop session.

## Settings and command line

| Feature | Status | Test | Still needs live |
|---|---|---|---|
| `settings.json`, `profiles.json`, `lighting.json`, export file | done, byte for byte same as Python | `settings_files_are_byte_identical`, `both_versions_share_their_files` (Python reads ours, we read Python's) | |
| `hardware.json` | done | `light_is_stored_like_the_python_window_does` | |
| `--status --toggle --click-mode --power-state --battery --waybar --health --export --import --yes --apply --version` | done | `crates/cli/tests/world.rs` runs the program | |
| `--daemon` | done | `background_service_switches_profiles_and_shows_a_tray_icon` | your panel |
| `--filter` (and the old name `--debounce`) | done | `tests/vm/filter_vm.py` | your mouse |
| `--light RRGGBB [%]` (was `python -m clickwell.hyperx`) | done | VM | your mouse |
| User services | done; own names while on trial (`clickwell-rs.service`, `clickwell-rs-filter.service`), never together with the old ones | `services_start_stop_and_never_run_beside_the_old_ones` (fake systemctl) | real systemd |
| udev rule | the same file, and one for the Glorious | `health_offers_fixes_through_pkexec_only`, `a_missing_permission_is_said_and_offers_the_rule` | |

## Desktops

| Desktop | Status | Test | Still needs live |
|---|---|---|---|
| Hyprland, Lua and classic config | done, same commands and files as Python | `applying_runs_the_same_commands`, `desktop_texts_match`, `hook_line_is_added_once_with_a_backup` | yes |
| Sway, KDE Plasma, GNOME, X11 | done, same commands | the same tests | yes |
| Unsupported desktop | done, explained in the window | window test | |
| Per-app profiles (Hyprland, Sway) | done | `window_events_match`, `world.rs` with a fake Hyprland socket | yes |
| Flatpak: commands run on the host | done | `flatpak_runs_tools_on_the_host` | a Flatpak was not built |

## Mice

| Feature | Status | Test | Still needs live |
|---|---|---|---|
| HyperX Pulsefire Haste 03f0:0f8f: colour, brightness, save | done, packets byte for byte same except the settings block, which stays the mouse's own; stored once, about 1 to 2 s after the choice | `hyperx_packets_are_byte_identical`, `storing_a_colour_leaves_the_mouses_own_settings_alone`, `a_picked_colour_is_stored_once_in_the_first_pause`, `a_still_colour_is_never_sent_as_a_frame`, VM; on a real mouse its owner felt no lag any more after picking colours (2026-12-23) | |
| Glorious Model I 2 Wireless 093a:821a and 821d: light, effects, DPI levels, report rate, battery (not in Python) | done, reports byte for byte those of the maker's program | `glorious_tests.rs`, window test, VM with a virtual mouse | Save from the window, power off, receiver, battery: docs/glorious-protocol.md |
| libratbag: light, effects, DPI, report rate, buttons | done | fake bus, and `ratbag_dbus.rs` over a private D-Bus that checks value types | a libratbag mouse |
| OpenRGB SDK | done, packets byte for byte same | `openrgb_packets_are_byte_identical` | a real server |
| Starting and stopping the OpenRGB server | done | none | yes |
| One mouse seen by two providers | done | `a_mouse_from_two_providers_is_listed_once` | |
| Battery: kernel and UPower | done | `batteries_match`, `batteries_come_from_the_kernel_once` | UPower itself |

## Click filter

| Feature | Status | Test | Still needs live |
|---|---|---|---|
| Debounce, click-lock, remaps (button, key, macro, command, off) | done; click-lock and remaps decide as Python does, debounce is better on purpose | `a_button_that_opens_in_the_middle_of_a_click_learns_to_wait`, `feel_tests`, `click_lock_decides_the_same`, `remaps_behave_the_same`, VM | feel |
| Mouse comes back after kill, stop, hang | done | VM, with real kernel devices | |
| No stuck buttons | done | `no_sequence_leaves_a_button_stuck` (300 random runs), VM | |
| Mouse plugged in later | done | VM | |
| Software light effects | done | `a_software_effect_plays_about_8_frames_a_second_and_ends_without_another` | your mouse |

## Window

| Python | Rust | Test |
|---|---|---|
| Settings tab: speed, acceleration, scrolling, natural | Pointer page | window test |
| Left-handed, middle click with two buttons, remaps, press-a-button | Buttons page, also by clicking the drawing | remaps: window test; press-a-button needs a real mouse |
| Lighting: colour, brightness, on/off, wallpaper, effects, power profile | Light page, first | window test |
| DPI, report rate, buttons stored in the mouse | Pointer and Buttons pages | DPI and rate: window test; buttons: `ratbag_writes_then_commits` |
| Debounce, double-click time, click-lock, click test | Clicks page | click modes, time and click test: window test; `double_click_time_keeps_the_rest_of_the_file`, `clicks_are_counted` |
| Profiles, Gaming mode, background mode | Profiles page | window test |
| Test tab: report rate, jitter, graph | Tools page | maths: `report_rate_maths_matches`; reading a mouse is only written |
| Calculator tab | Tools page | `sensitivity_maths_matches`, window test |
| Battery, health check, export/import, reset | top of the window, menu | battery and health: window test; the file dialogs are only written |

The window test (`tests/ui/run.sh`; the parts done with a pointer also on a private KWin with
`tests/ui/run.sh wayland`) also checks names for screen readers, reaching the colours with
Tab, sizes down to 340x420, that nothing moves when animations are off, and how many
frames are drawn (none while nothing changes). No screen reader was used.

## Different on purpose

- Debounce is one switch for all mice, "Single clicks" (30 ms at first, slider from 5 to 300 ms) or "Butterfly"
  (every press passes; `t_butterfly_clicks_all_arrive` in the VM counts them through the real libinput).
  Only the user changes it, in the window or with `--click-mode`; profiles can't. In settings.json `debounce_ms`
  is the time as before; butterfly is 0 there plus `butterfly` and `debounce_kept`, which Python ignores.
  0 without that is off, as before: the desktop's own 25 ms apply. The window doesn't offer that state, `--click-mode off` does.
- The click test shows for each press how long the button was up and whether it passed, from the filter itself.
- Debounce: Python passes a release at once, so a worn contact that opens in the middle of a click still
  gives two clicks and ends drags (its VM test fails). Here a press within the chosen time (at least 15 ms)
  of the button opening is no new click; only if it is then held for 250 ms it counts, as a drag. A button
  seen opening in the middle of a click also has its releases wait 1.5 times its longest gap + 1 ms, at
  most 15 ms, so drags survive. All other clicks pass at once, and a press never waits. So with a time below
  25 ms a short contact 15 to 25 ms after a release is a click, which libinput would drop. Without a time the
  filter does what libinput does, because that leaves virtual mice alone. docs/latency.md has the whole table.
- Events have a thread of their own with realtime priority, and the filter measures what it adds.
- A mouse that nothing is wanted for any more goes back to the desktop, also when the filter runs on for a light effect.
- Scrolling over a slider never changes it, sideways neither.
- The filter follows settings.json and lighting.json while it runs. Python restarts it for every change,
  which lets go of the mouse and takes it again.
- A HyperX colour that is picked is stored by `--store-light`, once: when it hasn't changed for 0.7 s, in the
  first pause of 0.25 s, 2 s after the choice at the latest. Switching the light off or on is the same. The
  pointer stops for 0.6 to 1.4 s that one time. Nothing shows it before that: a direct frame makes the pointer
  crawl for 2 s (measured, docs/hyperx-protocol.md). Python shows every step with frames and stores after
  every pause. The colour not yet stored is in `light-unsaved`, a file Python ignores.
- A colour nobody picked by hand (the power profile's, one left over) is stored after 20 s without a touch.
  One left over is stored by the services, not by opening the window.
- `--light` also writes lighting.json, and an open window follows that file.
- Effects and the colour of a profile pause while the mouse is used. They need direct frames, so picking the
  mouse up within 2 s of one still finds it slow. A stopped effect sends no last frame.
- After an update the window has the running filter replaced, when no button is held and the mouse rests.
- Storing a colour leaves the mouse's other settings as they are. Python overwrites them, probably
  including the DPI levels, with the ones NGENUITY had in the capture.
- Double-click time also sets `org.gnome.desktop.peripherals.mouse double-click` outside GNOME, because GTK
  on Wayland uses that and not settings.ini.
- A mouse plugged in while the filter runs is picked up. Python's test for this fails.
- Starting the filter while a button is held waits for the release. Python leaves the button stuck.
- A filter that hangs is ended by the kernel, after 0.2 s of computing with realtime priority and after 3 s
  without, which gives the mouse back.
- Macros no longer hold up the pointer while they are typed.
- The window shows the mouse at once and adds OpenRGB's mice when its server is ready.
- Command line and services are one program without GTK; the window is a second one.

## Needs

Rust 1.93 to build, GTK 4.14, libadwaita 1.5 (Ubuntu 24.04 and newer; CI builds and tests there and on Arch).
