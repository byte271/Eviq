# The system

Look first, change second, and ask before anything that affects the machine beyond the workspace
(installing, services, users, firewall, boot).

| Question | Linux | macOS |
|---|---|---|
| What is using CPU or memory? | `ps aux --sort=-%mem \| head`, `top -b -n1` | `ps aux -m \| head`, `top -l1` |
| What is on this port? | `ss -ltnp` | `lsof -nP -iTCP -sTCP:LISTEN` |
| Disk space | `df -h`, `du -sh * \| sort -h` | same |
| What fills the disk? | `du -xh / --max-depth=2 2>/dev/null \| sort -h \| tail` | `du -xh -d2 / 2>/dev/null \| sort -h \| tail` |
| Services | `systemctl status NAME`, `journalctl -u NAME -n 100` | `launchctl list`, `log show --last 10m` |
| Network | `ping -c3`, `curl -v URL`, `dig NAME`, `ip addr` | `ping -c3`, `curl -v`, `dig`, `ifconfig` |
| Versions | `uname -a`, `cat /etc/os-release` | `sw_vers` |

## Diagnosing

1. Reproduce and read the exact error, then the logs around it (`journalctl`, `/var/log`, app logs).
2. Check the boring causes: disk full, permissions, wrong user, missing environment variable,
   port in use, DNS, clock skew.
3. Change one thing at a time and note it, so it can be undone.

## Changing

- Packages: say the exact command (`apt install X`, `brew install X`) and let the user approve it.
- Config files: copy to `name.bak` before editing; validate (`nginx -t`, `sshd -t`) before reloading.
- Permissions: the narrowest that works; never `chmod 777`, never disable security tools to make
  something pass.
- Never use `sudo` unless the user asked for that change.
