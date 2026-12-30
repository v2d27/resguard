# Resguard: rules and decisions

Resource monitor and limiter in the taskbar of Ubuntu GNOME, for one person's desktop. Rust and Slint, English and
Vietnamese, public at https://github.com/v2d27/resguard. This file holds what the owner has decided. It wins over habits
and general best practice. When the owner decides something new that lasts, add it here in the same change.

**New computer:** clone, run `tools/setup.sh` once (identity for commits, checks before a commit), then follow what it prints.

## Must follow

1. Commits are made as `v2d27` with the GitHub noreply address. Do not set another name or email.
2. No Claude co-author line in commit messages.
3. This is a personal project. Never mention the owner's employer, its customers or a work email address in files, commits,
   branches, pull requests or releases. The words are not listed here because the repository is public; they belong into
   `.git/info/private-words`, which `.githooks/commit-msg` checks. If that file is empty, ask the owner.
4. Never put real data of the owner's computer into pictures, tests or documents. Pictures show made-up data.
5. When a requested change is finished and every check passed: commit, pull request, merge, release and install on this
   computer without asking (the owner's standing choice since 2026-12-30). Use the `release` skill
   (`.claude/skills/release/SKILL.md`). Stop and report when a check fails. This covers only these steps for Resguard:
   removing data, rewriting history or changing anything else on the computer still needs a question.
6. Never merge with `gh pr merge` or the button on GitHub: it writes the private email address into the commit.
   Fast-forward `main` instead.
7. Keep every existing feature when optimising or redesigning, unless the owner asks to remove it.
8. Every change must be good for months without a restart: see "Cost" below.

## Working with the owner

- Messages are short and list several wishes. Do all of them, choose sensible defaults, and say which ones you chose.
- Report plainly: what works, measured numbers, what was not tested. No claim without a check.
- Ask only when an answer changes the result or something cannot be undone.

## The product

- **Taskbar:** left click switches percent and used / maximum, right click opens the menu. The menu stays short: pages
  first, then what changes the taskbar, no numbers. Values and their order can be chosen in Settings and in the menu.
  The item takes as little space as possible: short speeds (`↓5K`), small gaps, and coloured text for high values, no
  coloured circles or other symbols.
- **Window:** sober, like a tool for work, not like a generated template. Fluent style, flat, no cards, gradients or
  decoration. Colours only mean a level (orange warning, red critical); dashed lines are levels; charts have a legend.
  Sidebar can be collapsed, "Settings" (not "Ubuntu settings") and the version are at its bottom. Works from 900 × 560.
- **Warnings:** one small window for all of them, content before buttons, "Close all" and "Silence" for some hours. The
  countdown before an automatic action is always shown, also while warnings are silent.
- **Network:** speed, not percent. Warnings about it are off at first, because a full line is normal during a download.
  Wi-Fi does not tell its speed: never warn against a guessed one.
- **Updates:** one look at GitHub per day, "Restart to upgrade" at the bottom of the sidebar, a button in Settings > About.
  Nothing about the computer is sent.
- **Safety:** limits and automatic actions are off until switched on. Nothing is removed or ended without a confirmation or
  a countdown. No password is stored, no free text runs as administrator, passwords of processes are not shown.
- **Disk cleanup** scans only when somebody presses "Scan", and shows the last scan with its time. It covers the whole
  computer: choose several, one confirmation, one password. Never Docker volumes, `/usr` or `/var/lib` by hand. What runs as administrator is fixed in `src/cleaning.rs`, never taken from the settings file.
- **Changes:** every change on request is an `Act` (`src/act.rs`): preview with the command, result, entry under Actions, and
  undo where a way back exists. Red only where something is lost for good. Values are checked again before they are used.
- **Diagnosis and security:** a report never holds names of people, of the computer, addresses or files, and is shown before it is
  saved; nothing is sent. Of `sudo` only the name of the program is shown. Only servers that the owner entered are asked for a certificate.
- **Texts:** simple words and short sentences. Every text has a Vietnamese one in
  `translations/vi/LC_MESSAGES/resguard.po`; a test fails otherwise.
- **README:** few sections, for a new user: pictures in both themes, one command to install, how to use. Everything else
  goes to `docs/reference.md`, plans to `docs/roadmap.md`. Pictures are in `docs/images`.
- **Versions** are the time of the release: `YYYYMMdd-HHmm`.

## Cost

Resguard runs all day. Without the window: well under 1% of one core and about 5 MB of own memory.

- Read each kernel file once per measurement and share the text (`Sampler`). Remember what does not change.
- A new taskbar text costs the desktop more than a whole measurement. Small changes wait (`is_near`, 15 seconds).
- Look at all apps or processes only while a page shows them, a warning is due or a rule needs them. Nothing for a
  minimized window.
- Every list that grows has a limit. Free what a page needed when the window closes.
- Slow work and other programs run on threads, never on the UI thread. No polling faster than the measurement.
- After a change to the loop, compare with the installed version: `cpu` and the memory rounds in
  `tools/session/example.sh`. Single runs differ a lot, so alternate old and new several times.

## Code

| Where | What |
|---|---|
| `src/app.rs`, `src/app/*.rs` | State on the UI thread, one file per page; `on_tick` is the loop. `with` runs now, `post` later |
| `src/sample.rs`, `vitals.rs`, `network.rs` | Measurements: taskbar values, chart values, traffic |
| `src/alerts.rs`, `app/tips.rs` | When to warn, and the warning window |
| `src/auto.rs`, `app/actions.rs` | Automatic actions |
| `src/act.rs`, `app/acting.rs`, `ui/ask.slint` | All changes on request: question, result, undo |
| `src/docker.rs`, `connections.rs`, `duplicates.rs`, `hardware.rs` | Docker, network tools, equal files, disks |
| `src/checks.rs`, `diagnosis.rs`, `security.rs` and the files with these names in `src/app` | Warnings that are not about usage, reasons for slowness, Security page |
| `src/config.rs` | All settings, `~/.config/resguard/config.toml`. New entries in lists need a step in `upgrade` |
| `src/tray.rs`, `packaging/gnome-extension` | Taskbar item (D-Bus) and the left click |
| `src/cleaning.rs`, `finder.rs`, `app/cleaning.rs`, `app/disk.rs` | Disk cleanup: clean up, folders, largest files |
| `src/update.rs`, `app/about.rs` | New versions |
| `ui/*.slint` | `app.slint` window, `theme.slint` and `widgets.slint` parts, `api.slint` callbacks (`Api`) and values (`Live`) |

- Rust edition 2024, few dependencies, no `-dev` packages needed to build. Small functions, comments say why.
- Change rows with `update_model`, so that open controls keep their state. Callbacks that change their own row use `post`.
- The taskbar font (`icons/`) is loaded by GNOME only at login: avoid changing it, ordinary letters like ↓ need no login.
- The taskbar text has no colours of its own: `sample.rs` puts invisible signs around high values, `extension.js` paints
  them. GNOME loads a changed extension only at login, so the old one must be able to live with a new text. `taskbar NAME`
  in a test script takes a picture of the real taskbar.
- A test never changes the real computer. `tools/test-session.sh` refuses what would (Docker, snap, deleting in `/tmp`, services,
  connections, mounting, firewall, files outside the test, administrator); a new changing command needs a refusal there first. Before a test presses a button that removes
  something, it checks that its own settings were accepted (`resguard: Settings file has a mistake` in the log), because
  otherwise the real defaults are on the page.
- `App` must not be used inside a callback that `App` itself triggers; "event skipped, the app was busy" means that.

## Commands

    cargo test --locked                      # all tests, also translations
    cargo build --release --locked           # needed for the next one
    tools/test-session.sh tools/session/example.sh   # real program in a separate desktop, pictures in target/session
    tools/make-screenshots.sh                # pictures for README and docs, needs Pillow
    tools/release.sh                         # tag and publish the current main, see the release skill

GitHub Actions (`.github/workflows/release.yml`) tests and packages at the same time, on Ubuntu 24.04 because the program
must run there. Dependencies come from a cache that only runs on `main` fill. Use the latest major version of every action.
