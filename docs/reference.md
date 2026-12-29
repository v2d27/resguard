# Resguard reference

For a first start, see the [README](../README.md). This page explains the details.

## Taskbar

| Action | Result |
|---|---|
| Left click | Switches between percent (`47%`) and used / maximum (`7.2/15.4G`) |
| Right click | Opens the menu |
| Middle click | Switches the format |

Symbols for processor, memory and disk stand in front of the numbers; Settings can change them to names. In the
settings file, `icon` of a metric takes any other text or emoji. The symbols are a small font
(`tools/make-icons.py`), which GNOME loads at the next login.

🟠 marks a value over the warning level, 🔴 over the critical level.

Ubuntu opens the menu of a taskbar item on a left click and does not let the app change that. `install.sh`
therefore adds a small GNOME extension (`packaging/gnome-extension`) that sends the left click to Resguard.
GNOME loads it at the next login; without it both buttons open the menu. The usage text is drawn by GNOME,
the window and the warning tooltip by Slint.

The menu also sets how often usage is measured (1 to 60 seconds) and pauses the warnings.

## Processes

"Suggested to end" lists processes with a reason: much memory, busy for a long time, or left behind by a
terminal command. While memory or the processor is over its warning level, the biggest ones are always listed.
"End" asks the process to stop; when it does not react within 5 seconds the button changes to "Force to end".
Processes that the desktop needs are protected. Only your own processes are shown.

## Limits

Limits use systemd (cgroups) and need no password. They are off until you switch them on.

- **Memory: slow down at** makes the app slower and moves memory to swap. Nothing is closed.
- **Memory: never above** closes the app when it needs more. It is not applied while the app already uses more.
- When several groups match an app, the first one in the list counts.
- Containers of Docker and system services are not covered: they do not belong to your user.
- Limits on disk speed are not included, because Ubuntu does not allow them without an administrator.

**Settings > System** changes files of Ubuntu itself (`/etc/.../90-resguard.conf`). The commands are shown first,
an administrator password is needed, and "Undo all" restores the old values.

## Settings file

`~/.config/resguard/config.toml` holds everything, also what the window does not show. Changes are used
immediately. A file with a mistake is reported and not overwritten.

| Section | Content |
|---|---|
| `general` | language (`auto`, `en`, `vi`), intervals and their choices in the menu, theme, font, window size, history length, names for apps |
| `panel` | format, `labels` (`icons`, `text`), separator, markers, what left click / middle click / scroll do (`toggle`, `open`, `none`) |
| `alerts` | tooltip, notification, waiting and repeat times, position |
| `metrics` | one block per value: `cpu`, `memory`, `swap`, `disk` (with `path`), `io`; add more disks here |
| `limits` | groups (`units`: systemd unit names, `*` allowed), values in percent, presets |
| `system` | offered Ubuntu settings, only `vm.*`, log size and memory pressure |
| `processes` | when a process is suggested, protected names, time until "Force to end" |
| `cleanup` | clean-up commands, they run as your user |

Unit names of running apps: `systemctl --user list-units --type=scope,slice`

## New versions

Once a day Resguard asks GitHub for the number of the newest release; nothing about the computer is sent.
**Restart to upgrade** in the sidebar then downloads that release, installs it like the first time and opens the
window again. Settings > General switches the check off (`check_updates`). A program built from a commit without
a release number is never offered an upgrade. The time of the last check is in `~/.local/state/resguard/update`.

## Own use of resources

Without the window: well under 1% of one processor core and about 25 MB of memory. Apps and processes are
only examined while their page is open or a warning is due, and the menu is only filled when it opens.

Texts are in `translations/vi/LC_MESSAGES/resguard.po`; a test checks that none is missing.

## Command line

`resguard open|toggle|status|test-warning|clear-limits|quit|--version`, see `resguard --help`.
Log: `journalctl --user -u resguard`. Tests: `cargo test`.

## Build from the source code

Needs Rust. No extra packages.

    git clone https://github.com/v2d27/resguard.git
    cd resguard
    ./install.sh

`tools/make-screenshots.sh` draws the window pictures in `docs/images` again, with made-up data.
`tools/release.sh` publishes a new version. Its number is the time of the release: `YYYYMMdd-HHmm`.
