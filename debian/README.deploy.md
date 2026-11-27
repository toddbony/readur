# Readur (scanstation fork): deploying the .deb

Built on **dev01** from `toddbony/readur`, branch `scanstation`; installed on
**LXC 104** (`readur`, 192.168.1.211). Never build on 104.

## What the package installs

| Path | What |
|---|---|
| `/usr/bin/readur` | the server (migrations are compiled in and run at startup) |
| `/usr/share/readur/frontend/dist/` | the web UI (the unit's `WorkingDirectory` is `/usr/share/readur`) |
| `/usr/lib/systemd/system/readur.service` | the unit: `User=readur`, `EnvironmentFile=/etc/readur.env` |
| `/usr/share/doc/readur/local.conf.example` | drop-in template for host-local settings (webhook) |

It **never** ships or edits `/etc/readur.env` (secrets). A first install enables
and starts nothing; an upgrade restarts the service if it was running.

## Host-local settings

- Secrets and paths: `/etc/readur.env` (`DATABASE_URL`, `JWT_SECRET`, `UPLOAD_PATH`,
  `CONCURRENT_OCR_JOBS`, ...).
- Unit overrides: `/etc/systemd/system/readur.service.d/local.conf`. The post-OCR
  webhook goes here (`Environment=READUR_OCR_WEBHOOK_URL=...`), not in a copied unit.

## Upgrade / rollback

```
systemctl stop readur
dpkg -i readur_<version>_amd64.deb      # postinst does daemon-reload
systemctl start readur && journalctl -u readur -f
```
Rollback = `dpkg -i` the previous .deb. **Database migrations are one-way**: rolling
the package back across a migration also needs the matching database restore.
Keep the previous .deb under `/root/readur-debs/`.

Trap: `systemctl stop` does not survive a package upgrade if the unit is enabled and
something restarts it; to keep it down across an install, `systemctl disable --now
readur` first, then `enable --now` afterwards.
