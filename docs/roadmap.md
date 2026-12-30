# Roadmap

Resguard watches and controls **one Ubuntu desktop**. This list shows what it can do and what may come next.

## Ready

| Area | Content |
|---|---|
| Overview | State of the computer, warnings, failed services, apps with the most memory; choose the values shown |
| Processor | Every core, programs / system / waiting, load, speed, temperature, slowing by heat, pressure |
| Memory | Use, cache, swap and its traffic, page faults, programs closed by Ubuntu, processes that only grow |
| Disks | Space, number of files, traffic, health, temperature, RAID, LVM and ZFS, deleted files still open, largest folders and files, duplicate files, mount and unmount |
| Network | Traffic, addresses, routes, name servers, errors, connections, open ports, connection test, one port, the way to another computer, connections on and off, firewall |
| Processes | List, tree, search, details; end, force, pause, signal, priority, cores, copy, save |
| Services | List, search, log, configuration, dependencies; start, stop, restart, reload, start with Ubuntu |
| Logs | Time, severity, source, search, live, repeated messages, save |
| History | Stored for 30 days, average and highest value, when the disk is full, CSV and JSON |
| Limits, automatic actions | Per group of apps; end or pause above a level, after a countdown |
| Actions | Preview, result and undo for every change |
| Security | Logins, wrong passwords, use of `sudo`, open ports, firewall, certificates that run out |
| Diagnosis | Reasons why the computer is slow, a report to share without private data |
| Warnings | Usage, disk health, failed services, heat, certificates; silence for some hours |
| Graphics card, sensors | Use, speed, memory, temperature, power; all sensors, battery, memory errors |
| Docker | Containers and their logs, images, volumes |
| Cleaning | Scan on request. Caches, Docker, logs, packages, old snaps, temporary files, developer folders |

Not in these areas yet: restarting a process, network traffic of one process, history of single processes and services,
choosing table columns, PDF reports.

## Next: management

- A read-only mode

## Some day

- Full list of the hardware, packages and updates, old kernels, planned maintenance

## Rules for every new feature

- Nothing is removed, stopped or changed without a confirmation. Automatic actions are off until somebody switches them on.
- No password is stored, and no command can be typed in to run as administrator.
- Passwords in environments of processes are never shown.
- Without the window Resguard stays under 1% of one core.
