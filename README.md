# Resguard

See processor, memory and disk use in the Ubuntu taskbar, get a warning before the computer gets stuck,
and limit or end the apps that take too much. In English and Vietnamese.

![Resguard in the taskbar](docs/images/taskbar.png)

| Dark | Light |
|---|---|
| ![Overview, dark](docs/images/overview-dark.png) | ![Overview, light](docs/images/overview-light.png) |
| ![Processes, dark](docs/images/processes-dark.png) | ![Processes, light](docs/images/processes-light.png) |
| ![Limits, dark](docs/images/limits-dark.png) | ![Limits, light](docs/images/limits-light.png) |
| ![Settings, dark](docs/images/settings-dark.png) | ![Settings, light](docs/images/settings-light.png) |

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
- 🟠 means high, 🔴 means critical.

- **Processes** ends what takes too much. **Limits** keeps apps within bounds; they are off until you switch them on.
- **Settings**, at the bottom of the sidebar, has the theme, the language and the settings of Ubuntu itself.

More: [all settings, commands and building from source](docs/reference.md) · License: [GPL-3.0](LICENSE)
