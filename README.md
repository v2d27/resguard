# Resguard

See processor, memory, disk and network use in the Ubuntu taskbar, get a warning before the computer gets stuck,
end or limit what takes too much, and clean up what developer tools leave behind. In English and Vietnamese.

![Resguard in the taskbar](docs/images/taskbar.png)

| Dark | Light |
|---|---|
| ![Overview, dark](docs/images/overview-dark.png) | ![Overview, light](docs/images/overview-light.png) |
| ![Performance, dark](docs/images/performance-dark.png) | ![Performance, light](docs/images/performance-light.png) |
| ![Processes, dark](docs/images/processes-dark.png) | ![Processes, light](docs/images/processes-light.png) |
| ![Developer folders, dark](docs/images/developer-folders-dark.png) | ![Developer folders, light](docs/images/developer-folders-light.png) |
| ![Why is it slow, dark](docs/images/why-slow-dark.png) | ![Why is it slow, light](docs/images/why-slow-light.png) |
| ![Warnings, dark](docs/images/warning-window-dark.png) | ![Warnings, light](docs/images/warning-window-light.png) |
| ![Automatic actions, dark](docs/images/actions-dark.png) | ![Automatic actions, light](docs/images/actions-light.png) |

The pictures of the window show made-up data.

## Install

For Ubuntu 24.04 or newer (GNOME, 64-bit Intel/AMD). Paste this into a terminal, no password needed:

```bash
curl -fsSL https://github.com/v2d27/resguard/releases/latest/download/install.sh | bash
```

Then **log out and in once**. Resguard starts by itself from now on.

When there is a new version, **Restart to upgrade** appears in the sidebar. To uninstall, put `-s remove` at the end:

```bash
curl -fsSL https://github.com/v2d27/resguard/releases/latest/download/install.sh | bash -s remove
```

## Use

- **Left click** on the numbers switches between percent and used / maximum.
- **Right click** opens the menu, and from there the window.
- An orange value is high, a red one is critical.

| Page | For |
|---|---|
| **Overview** | Everything at a glance, and "Why is it slow?" with a report to share |
| **Performance** | Charts of processor, memory, disks and network, now or up to 30 days back; graphics card, sensors; mount disks, test and switch connections |
| **Processes**, **Services**, **Logs** | See what runs, end or restart it, find out what went wrong |
| **Security** | Logins, use of administrator rights, open ports, certificates that run out |
| **Limits** | Keep apps within bounds |
| **Actions** | Everything you changed, with undo. End or pause a process by itself when usage stays too high, after a countdown you can stop |
| **Disk cleanup** | Clean the whole computer: caches, Docker, old logs, snap versions, `node_modules`, `.terraform`, Python environments; find the largest and duplicate files |
| **Docker** | Containers with their logs, images and volumes |
| **Settings** | Values in the taskbar, theme, language, updates, and the settings of Ubuntu itself |

Limits and automatic actions are off until you switch them on. Nothing is removed until you confirm.

More: [all settings, commands and building from source](docs/reference.md) · [What is planned](docs/roadmap.md) · License: [GPL-3.0](LICENSE)
