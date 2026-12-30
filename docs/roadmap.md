# Roadmap

Resguard watches and controls **one Ubuntu desktop**. This list shows what it can do and what may come next.

## Ready

| Area | Content |
|---|---|
| Overview | State of the computer, warnings, failed services, apps with the most memory; choose the values shown |
| Processor | Every core, programs / system / waiting, load, speed, temperature, slowing by heat, pressure |
| Memory | Use, cache, swap and its traffic, page faults, programs closed by Ubuntu, processes that only grow |
| Disks | Space, number of files, traffic, health, temperature, RAID, LVM and ZFS, deleted files still open, largest folders and files |
| Network | Traffic, addresses, routes, name servers, errors, connections, open ports, connection test |
| Processes | List, tree, search, details; end, force, pause, signal, priority, cores, copy, save |
| Services | List, search, log, configuration, dependencies; start, stop, restart, reload, start with Ubuntu |
| Logs | Time, severity, source, search, live, repeated messages, save |
| History | Stored for 30 days, average and highest value, when the disk is full, CSV and JSON |
| Limits, automatic actions | Per group of apps; end or pause above a level, after a countdown |
| Cleaning | Caches, Docker, logs, packages, old snaps, temporary files, developer folders |

Not in these areas yet: restarting a process, network traffic of one process, history of single processes and services,
choosing table columns, PDF reports.

## Next: management

- Storage: mount and unmount, old logs, duplicate files, journal and package cache
- Network: firewall, turn a connection off and on, traceroute, test a port
- One place for all actions, with preview, result and undo
- A read-only mode

## Later

- Docker: containers, images, volumes and their logs
- Graphics card, memory errors, more sensors
- Security: logins, sudo, firewall, certificates that run out
- More warnings: disk health, failed services, temperature
- Diagnosis: why is it slow, a report to share

## Some day

- Full list of the hardware, packages and updates, old kernels, planned maintenance

## Rules for every new feature

- Nothing is removed, stopped or changed without a confirmation. Automatic actions are off until somebody switches them on.
- No password is stored, and no command can be typed in to run as administrator.
- Passwords in environments of processes are never shown.
- Without the window Resguard stays under 1% of one core.
