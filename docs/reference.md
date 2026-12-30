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

A value over the warning level is orange, over the critical level red. Where the taskbar cannot show colours, for example
before the first login after an installation, `!` and `!!` stand before the value instead (`warn_marker`, `critical_marker`).
Speeds are short: `↓5K` is 5 KB/s, `↓1.2M` is 1.2 MB/s.

Ubuntu opens the menu of a taskbar item on a left click and does not let the app change that. `install.sh`
therefore adds a small GNOME extension (`packaging/gnome-extension`) that sends the left click to Resguard and draws the
colours. GNOME loads it at the next login; without it both buttons open the menu. The usage text is drawn by GNOME,
the window and the warning tooltip by Slint.

The menu opens the most used pages, silences the warnings, chooses the values in the taskbar, sets how often usage is
measured (1 to 60 seconds) and switches the format.

**Network:** ↓ download and ↑ upload of all real network cards together; traffic of containers and VPNs passes them anyway.
Settings > General chooses which values are shown and in which order.

## Warnings

One small window lists all warnings, the worst first, with current numbers. Each row has a link to the page that helps
and an × to close it. "Close all" closes the rest. The window goes away by itself, but not under the mouse.

**Silence** stops the warnings, Ubuntu notifications included, for 1 to 24 hours or for a time of your own (Warnings
page). It is in the window, in the taskbar menu and on the Warnings page, and also holds after a restart
(`~/.local/state/resguard/silent`). The countdown before an automatic action is always shown, because it is the only
chance to say no.

**Download and upload** have levels like everything else, as a share of the speed of the line. Their warnings are off at
first, because a full line is normal during a big download. The speed is the one of the network card; enter your own when
the internet connection is slower (`speed` of the metric, in Mbit/s). Wi-Fi cards do not tell their speed, so there are no
warnings on Wi-Fi until you enter it, and the chart takes 100 Mbit/s as 100%.

**Other problems** (Warnings page, section `checks` of the settings file):

- **Disks** that report a problem (SMART) and **services** that failed: asked every 10 minutes. What had failed before
  Resguard started is no news and only shown on the Overview page. A broken disk is told once a day.
- **Heat:** the processor is at 95 °C or more for over a minute. The level can be changed.
- **Certificates** that run out within 14 days, see [Security](#security). Looked at once a day.

## Why is it slow?

The button on the Overview page measures for two seconds, looks at the last minute and names the reasons, the worst first:
memory, processor, disk, heat, a power mode that is too low, a full or broken disk, programs that only grow, services that failed.
Each has a link to the page that helps. Below is a **report to share**. It leaves out your name, the name of the computer,
addresses, files and other disks; names of programs are in it. Nothing is sent: copy it or save it to Downloads.

## Performance

Charts for the processor, memory, disks and network. "Live" shows the last minutes; the other choices show stored
measurements of up to 30 days. Move the mouse over a chart to read the values. Dashed lines are the warning and the
critical level from the Warnings page.

- **Stored measurements:** one line per minute in `~/.local/state/resguard/history`, about 5 MB for 30 days, only on
  this computer. Settings > General sets the number of days or switches it off, and saves everything as CSV or JSON.
- **Disks** also shows the health of a disk, when it will be full (from the last weeks), and deleted files that a
  program still holds open.
- **Memory** shows errors that the memory repaired or not, when it has a check for them (ECC).
- **Graphics card:** use, speed, own memory, temperature, power and screens. Intel and AMD through the kernel, NVIDIA
  through `nvidia-smi` of its driver. What a card does not tell is left out.
- **Sensors:** every temperature, fan, voltage and power the kernel knows, and the health of the battery. Both are only
  read while they are shown.
- **Network > Test the connection** asks your router and `connectivity-check.ubuntu.com` for an answer and looks up
  its name. It only runs when you press the button.

## Disks and network

Both are parts of the Performance page.

- **Disks:** "Mount" and "Unmount" for disks and sticks. Only what is mounted under `/media`, `/mnt` or `/run/media` can be
  unmounted, because Ubuntu needs the rest.
- **Connection test:** router, internet and name server; one port of another computer; and the way there, computer by computer.
- **Connections:** turn cable, Wi-Fi and VPN on and off. Bridges of Docker and the like are not listed.
- **Firewall:** turn the firewall of Ubuntu (`ufw`) on and off and see its rules. Needs the administrator password.

## Processes

"Suggested to end" lists processes with a reason: much memory, busy for a long time, or left behind by a
terminal command. While memory or the processor is over its warning level, the biggest ones are always listed.
"End" asks the process to stop; when it does not react within 5 seconds the button changes to "Force to end".
Processes that the desktop needs are protected. Processes of other users can be seen, but not changed.

**Duration** is the time since the start. The apps on the Overview page and the services have the same column; an app counts
from the start of its oldest part. Click a heading to sort by it, and again to turn the order around: ↓ is the largest or
longest first. The order stays until Resguard is started again.

Click a name for the details: open files, connections, a chart, and controls to pause it, send a signal, lower its
priority or give it fewer processor cores. Of its environment only the names are shown, because the values are often
passwords.

## Services

Start, stop or restart background services, or choose whether they start with Ubuntu. Before anything changes, Resguard shows
what it means and which command runs. Services of the computer need an
administrator password, your own do not. Services that the desktop or the login needs cannot be stopped here
(`services.protected`).

## Logs

Ubuntu only lets members of the group `adm` read the log of the whole computer. For everybody else, "Read with password"
reads it once. "Repeated only" counts messages that come again and again. "Save" writes what is shown to a file.

## Security

- **Logins:** who was logged in, from where, and when the computer was started. Wrong passwords need the administrator password.
- **Administrator rights:** use of `sudo` in the last 30 days. Only the name of the program is shown, because the rest of a
  command can hold a password.
- **Open to the network:** programs that other computers can reach when the firewall lets them.
- **Certificates:** files in the usual folders of web servers (`/etc/ssl/localcerts`, `/etc/nginx/ssl`, `/etc/apache2/ssl`,
  `/usr/local/share/ca-certificates`), and the files, folders and servers that you enter. Only those servers are asked, when
  the page opens and once a day.

## Actions

**Done** lists everything that was changed through Resguard, with the command and the result. "Undo" is there where a way
back exists: a stopped service or container, a connection, a mounted disk, the firewall, a paused process, files in the trash.
It asks first, like every other change. What is removed for good has a red button and no undo.

**Automatic** is off at first. Each action has a value to watch, a level, how long it must stay above it, and what to do then: end the process, end it
and force it if needed, pause it, or only tell you. All of them are off at first.

- Before anything happens, a window counts down (10 seconds). "Keep it running" leaves that process alone for
  30 minutes. When the window cannot be shown, nothing is done.
- The process that uses the most is chosen, or only programs you name.
- Never chosen: processes of other users, of the desktop, Resguard itself, and names under "Never touch these programs".
- Levels for one process are a share of the whole computer: 50% of the processor is half of all cores.
- Everything that was done is listed under Done, and together with the warnings under Warnings > History.

## Disk cleanup

**Clean up** shows what can be removed on the whole computer and how much it frees. "Scan" looks at everything, developer
folders too. Nothing is scanned by itself: the page shows the last scan and its time, also after a restart
(`~/.local/state/resguard/scan.json`). Choose, then confirm once.

- *Without a password:* trash, caches of developer tools and browsers, Docker build cache, images without a container and
  stopped containers, own files in `/tmp` and `/var/tmp` unused for 10 days, files in `~/.cache` unused for 90 days. The
  commands are in the settings file and can be changed there.
- *With the administrator password* (asked for once for all chosen): the system log except the newest 200 MB
  (`cleanup.keep_log_mb`), finished log files in `/var/log`, downloaded Ubuntu packages, old versions of snap apps, crash
  reports. These commands are fixed in the program.
- Never offered: Docker volumes, `/usr`, `/var/lib`, and logs of the security audit. Rows with nothing to remove are hidden.
- A line in orange names programs that still hold more than 500 MB of removed files.

**Developer folders** looks for folders that a tool creates again, on all disks of the computer: Node.js packages,
Terraform, Terragrunt, Python environments and cache files, builds of Rust, Java, Android, web tools and cloud
deployments. Not searched: hidden folders directly in your home, snaps, network drives and folders of other users.
These are found but cannot be chosen:

- folders that a program is using now,
- folders with files that belong to a git project,
- `.terragrunt-cache` with a Terraform state in it, because the state would be lost.

A Python environment without a list of packages beside it is marked and never chosen together with the others. Every
folder is checked again right before it is removed, and removed for good, not into the trash. The chosen Terraform
workspace is kept.

**Largest files** shows what takes the most space and changes nothing. "Whole disk" measures all disks and asks for the
administrator password, to see folders like `/var/lib/docker` too; without it, their size is missing. Well-known folders have a
note that says what they are and whether Clean up can help.

**Duplicate files** finds files over 1 MB with the same content in your home folder. Every byte is compared. Hidden folders,
developer folders, snaps and other disks are left out, and two names of one file do not count. One file of each group always
stays. The others go to the trash after they were compared once more.

## Docker

Containers with their state, memory, processor use and log; images and volumes with their size and who uses them. Containers
can be started, stopped, restarted, paused, and removed when they do not run; images can be removed when no container uses
them. Volumes are only shown, because they hold data. The page only exists where the `docker` command is installed, and
Docker is only asked while the page is open.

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
| `checks` | warnings about disks, services, heat (`temperature_limit`) and certificates (`certificate_days`, `certificate_list`) |
| `limits` | groups (`units`: systemd unit names, `*` allowed), values in percent, presets |
| `system` | offered Ubuntu settings, only `vm.*`, log size and memory pressure |
| `processes` | when a process is suggested, protected names, time until "Force to end" |
| `cleanup` | clean-up commands, they run as your user |
| `actions` | automatic actions, countdown, rest between two actions, minutes for "Keep it running", programs never touched |
| `developer` | `kinds`: names of the folders and what must stand beside or in them; `skip`: folders not searched |
| `services` | services that cannot be stopped |
| `history` | stored measurements: on or off, days to keep |

Unit names of running apps: `systemctl --user list-units --type=scope,slice`

## New versions

Once a day Resguard asks GitHub for the number of the newest release; nothing about the computer is sent. **Restart to
upgrade** in the sidebar then downloads that release, installs it like the first time and opens the window again.
Settings > About has a button to look right away, and switches the daily check off (`check_updates`). A program built
from a commit without a release number is never offered an upgrade. The time of the last check is in
`~/.local/state/resguard/update`.

## Own use of resources

Without the window: well under 1% of one processor core and about 5 MB of own memory; with the Performance page open
about 1% of one core. Apps, processes, services and logs are only examined while their page is open, a warning is due or
an automatic action is on. While nothing is near the level of an automatic action, processes are only examined every 3
to 15 seconds. The text in the taskbar follows changes below 2 points only every 15 seconds, because drawing it costs
the desktop more than the measurement. Searching for folders runs with the lowest priority.

Linux counts every file a service has looked at as memory of that service, until somebody else needs it. Resguard gives
these caches back during and after a search and once a minute. The memory shown for apps and services leaves such caches
out, so `systemctl status` can show more for other services.

Texts are in `translations/vi/LC_MESSAGES/resguard.po`; a test checks that none is missing.

## Command line

`resguard open|toggle|status|test-warning|clear-limits|quit|--version`, see `resguard --help`.
Log: `journalctl --user -u resguard`. Tests: `cargo test`. `tools/test-session.sh` tries the program in a separate desktop.

## Build from the source code

Needs Rust. No extra packages.

    git clone https://github.com/v2d27/resguard.git
    cd resguard
    ./install.sh

`tools/make-screenshots.sh` draws the window pictures in `docs/images` again, with made-up data.
`tools/release.sh` publishes a new version. Its number is the time of the release: `YYYYMMdd-HHmm`.
