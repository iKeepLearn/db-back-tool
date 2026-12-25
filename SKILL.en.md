---
name: backupdbtool
description: Use backupdbtool to back up PostgreSQL/MySQL, compress and encrypt the dumps, upload them to object storage (Tencent Cloud COS, Aliyun OSS, S3-compatible) or a local directory, and manage and clean up backups. Use this skill whenever the user wants to back up a database, upload/list/delete backups, schedule backup jobs, encrypt the backup configuration, re-encrypt legacy backups or upgrade backupdbtool, even if they do not name the tool.
---

# backupdbtool usage guide

## Before running anything

1. Run `backupdbtool version` and `backupdbtool --help`: confirm the tool works, and trust the subcommands the help actually lists.
2. Run `command -v 7z`: backup and re-encryption both depend on it.
3. Before a backup, check for `pg_dump` or `mysqldump`, according to `db_type`.
4. If a dependency is missing, give the user the install command and install only with their consent.

## Invocation

`--config`, `--password` and `--password-file` are top-level options and **must come before the subcommand**.

```bash
backupdbtool --config /path/config.yaml <subcommand> [args]
# Encrypted configuration
backupdbtool --config /path/encrypted.yaml --password-file /path/pw.txt <subcommand> [args]
```

- `version` and `update` do not need `--config`.
- Prefer `--password-file` (mode 600) or the `BACKUPDBTOOL_PASSWORD` environment variable. `-p` exposes the password in `ps` and shell history.
- Whenever a password is supplied (including through the environment), the configuration file is read as encrypted. Run `unset BACKUPDBTOOL_PASSWORD` before using a plaintext configuration.

## Commands

| Goal | Subcommand | Changes data? |
|---|---|---|
| Back up a database | `backup <database>` | Adds a `.7z` in `backup_dir` |
| Upload all backups | `upload --all` | Writes to remote |
| Upload one file | `upload --file <local path>` | Writes to remote |
| List backups | `list` | Read-only |
| Clean up expired backups | `delete --all` | **Deletes** |
| Delete one object | `delete --key <full key>` | **Deletes** |
| Encrypt the configuration | `encrypt -d <output file> -p <password>` | Adds a file |
| Preview legacy plaintext backups | `reencrypt` | Replaces nothing, but downloads temporarily |
| Re-encrypt | `reencrypt --apply` | **Overwrites** |
| Check for a new version | `update --check` | Read-only |
| Upgrade | `update` | **Replaces the executable** |

### Back up and upload

```bash
backupdbtool --config config.yaml backup mydb && \
backupdbtool --config config.yaml upload --all && \
backupdbtool --config config.yaml list
```

Backup files are named `{database}_{YYYYmmdd}_{HHMMSS}.7z`, with the time in UTC. Before reporting success, use `list` to confirm that the new file exists and its size is not 0.

### Deleting

- `delete --all` only handles files matching the naming format above. It deletes backups dated (UTC) earlier than yesterday, but always keeps the latest 3 per database. A local file is removed only when a remote copy with the same name and size exists.
- `delete --key` ignores the retention rules. Copy the key exactly from the `list` output, for example `db/mydb_20260101_020000.7z`; in `local` mode it is the file name.

### Re-encrypting

Run `reencrypt` first and review the result. Before `--apply`, ask the user to pause scheduled jobs and make sure there is enough disk space. In a bucket with versioning enabled, the old plaintext versions remain; tell the user.

## Configuration file

Every section below except `webhook` must be present. Keep placeholder values in the storage and database sections you do not use.

```yaml
app:
  backup_dir: "/var/backups/db"   # Use a dedicated directory: the tool changes its mode to 0700
  db_type: "postgresql"           # postgresql | mysql
  cos_provider: "s3"              # tencent_cos | aliyun_oss | s3 | local
  cos_path: "db/"
  compress_password: "<strong password>"  # Not empty, no newlines; backups cannot be opened if it is lost

postgresql: { host: "localhost", port: 5432, username: "postgres", password: "<password>" }
mysql:      { host: "localhost", port: 3306, username: "root", password: "<password>" }

tencent_cos: { secret_id: "", secret_key: "", region: "", bucket: "" }
aliyun_oss:  { secret_id: "", secret_key: "", end_point: "", bucket: "" }
s3:
  secret_id: "<id>"
  secret_key: "<key>"
  end_point: "<endpoint>"   # Use either end_point or region, set the other to null
  region: null
  bucket: "<bucket>"
  path_style: false         # true for MinIO and similar services

# webhook:                  # Optional
#   url: "https://example.com/webhook"
#   token: "<token>"
```

## Scheduled jobs

Use absolute paths. cron has a short `PATH`, so make sure `7z` and the dump tool can be found.

```cron
PATH=/usr/local/bin:/usr/bin:/bin
0 2 * * *  /opt/bk/backupdbtool --config /opt/bk/encrypted.yaml --password-file /opt/bk/pw.txt backup mydb
30 2 * * * /opt/bk/backupdbtool --config /opt/bk/encrypted.yaml --password-file /opt/bk/pw.txt upload --all
0 3 * * 0  /opt/bk/backupdbtool --config /opt/bk/encrypted.yaml --password-file /opt/bk/pw.txt delete --all
```

Check the existing entries with `crontab -l` before editing. Append to them; do not overwrite.

## Safety rules

- Before `delete`, `reencrypt --apply` or `update`, explain what will be affected and get the user's confirmation.
- Do not repeat passwords or keys from the configuration in replies or log summaries.
- After encrypting the configuration, confirm that `list` succeeds with it, and let the user decide whether to delete the plaintext file.
- The tool has no restore command. To restore, get the `.7z`, extract the SQL with `7z e` (enter `compress_password` at the prompt), then import it with `psql` or `mysql` after the user confirms.

## Troubleshooting

| Symptom | What to do |
|---|---|
| `yaml file decrypt failed` | Wrong password, or a password was supplied for a plaintext configuration |
| `7z (p7zip-full) was not found` | Install it as the message suggests |
| `pg_dump` / `mysqldump` fails | Check that the client is installed, its version, connection details and permissions |
| `upload --all` partly fails | The command exits non-zero; fix the cause and run it again |
| `update` returns 403 | Most likely GitHub API rate limiting; retry later |
| No `update` subcommand | The version is old; upgrade manually from the release page |

Judge success by the exit code: non-zero means failure. Report the error message to the user.
