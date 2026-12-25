# Documentation

English | [简体中文](README.md)

A Rust-based backup tool for single-instance PostgreSQL/MySQL databases. It supports automatic backup, encryption, and compression, and can upload backup files to Tencent Cloud COS, Aliyun OSS, or other S3-compatible object storage.

I maintain many monolithic services across different cloud servers. Each service has its own database instance, and for budget reasons none of them has a primary/replica setup. Since backups are still required, I built this tool to back up databases with their native dump tools, then encrypt, compress, and upload the backups to object storage.

## Features

- Automatic PostgreSQL/MySQL database backups
- Automatic encryption and compression of backup files
- One-command upload to Tencent Cloud COS, Aliyun OSS, and other S3-compatible object storage
- Batch upload, batch deletion, and listing of backup files
- Custom configuration file
- Encrypted configuration files to protect sensitive settings
- Webhook notifications for progress updates

## Prerequisites

Make sure `7z` is installed on the server.  
Install command (Debian/Ubuntu):

```bash
sudo apt install p7zip-full
```

`7z` is not installed automatically by default. If you want the tool to install it
automatically as root or with passwordless sudo, set the environment variable
`BACKUPDBTOOL_AUTO_INSTALL_7Z=1`.

---

## Quick Start

1. Download the executable zip package from the [release page](https://github.com/iKeepLearn/db-back-tool/releases).
2. Extract it and update `config.yaml` with your settings.

---

## Common Commands

- **Encrypt the configuration file**

  ```bash
  ./backupdbtool --config config.yaml encrypt -d encrypted.yaml -p password
  ```
  > After encryption succeeds and you have verified it, you may delete the original `config.yaml`.

- **Back up a specific database**

  ```bash
  ./backupdbtool --config config.yaml backup <database_name>
  ```

  With an encrypted configuration file:

  ```bash
  ./backupdbtool --config encrypted.yaml -p password backup <database_name>
  ```

- **Upload all pending backup files**

  ```bash
  ./backupdbtool --config config.yaml upload --all
  ```

  With an encrypted configuration file:

  ```bash
  ./backupdbtool --config encrypted.yaml -p password upload --all
  ```

- **Upload a single backup file**

  ```bash
  ./backupdbtool --config config.yaml upload --file /path/to/filename.ext
  ```

  With an encrypted configuration file:

  ```bash
  ./backupdbtool --config encrypted.yaml -p password upload --file /path/to/filename.ext
  ```

- **Delete backups older than two days to reduce storage costs (each database keeps at least the latest 3 backups; local files are removed only after the remote copy is confirmed)**

  ```bash
  ./backupdbtool --config config.yaml delete --all
  ```

  With an encrypted configuration file:

  ```bash
  ./backupdbtool --config encrypted.yaml -p password delete --all
  ```

- **Delete a single object storage file**

  ```bash
  ./backupdbtool --config config.yaml delete --key key
  ```

  With an encrypted configuration file:

  ```bash
  ./backupdbtool --config encrypted.yaml -p password delete --key key
  ```

  > `key` is the full path in object storage. For example, to delete the `config.yaml` shown by `list`, use `db/config.yaml`.

  > Complete example: `./backupdbtool --config config.yaml delete --key db/config.yaml`.

- **List all backup files**

  ```bash
  ./backupdbtool --config config.yaml list
  ```

  With an encrypted configuration file:

  ```bash
  ./backupdbtool --config encrypted.yaml -p password list
  ```

  ![list](images/list.png)

## Updating

```bash
./backupdbtool update --check   # only check for a newer version
./backupdbtool update           # download from GitHub releases and replace this executable
```

No configuration file is needed and `config.yaml` is left untouched. Requires `7z` and write
access to the directory holding the executable. On OpenBSD, run it using the full path.

Supported platforms: Linux x86_64 / aarch64 (always the static musl build), FreeBSD x86_64 and
OpenBSD x86_64. There are no prebuilt macOS or Windows packages; build from source.

## Re-encrypting Legacy Backups

Backups created by older versions of this tool used `.7z` files that were not actually encrypted. Preview first, then add `--apply` once you have verified the result:

```bash
./backupdbtool --config config.yaml reencrypt
./backupdbtool --config config.yaml reencrypt --apply
```

The command only processes backups named `{database}_{YYYYmmdd}_{HHMMSS}.7z`; other `.7z` files are skipped.
Pause scheduled jobs while the command runs. It processes the local backup directory first and then the remote storage, so it requires permission to download objects and enough disk space. Preview mode also temporarily downloads legacy archives into the local `.reencrypt` directory and removes them afterwards.
`compress_password` must be a valid password (not empty and not containing newlines), otherwise the command fails before processing anything.
If bucket versioning is enabled, old plaintext versions still exist and must be deleted in the console.

## Passing the Decryption Password

The `-p password` option used in the examples below is visible through `ps` and in crontab entries. For scheduled jobs, use a password file instead:

```bash
chmod 600 /path/to/password.txt
./backupdbtool --config encrypted.yaml --password-file /path/to/password.txt backup <database_name>
```

You can also set the `BACKUPDBTOOL_PASSWORD` environment variable.

## Recommended Cron Configuration

- **Back up the database every day at 2:00 AM**

  ```bash
  0 2 * * * /path/to/backupdbtool --config /path/to/config.yaml backup <database_name>
  ```

  With an encrypted configuration file:

  ```bash
  0 2 * * * /path/to/backupdbtool --config /path/to/encrypted.yaml --password-file /path/to/password.txt backup <database_name>
  ```

- **Upload all pending backups every day at 2:30 AM**

  ```bash
  30 2 * * * /path/to/backupdbtool --config /path/to/config.yaml upload --all
  ```

  With an encrypted configuration file:

  ```bash
  30 2 * * * /path/to/backupdbtool --config /path/to/encrypted.yaml --password-file /path/to/password.txt upload --all
  ```

- **Clean up expired backups every Sunday at 3:00 AM (keep the latest 3 per database)**
  ```bash
  0 3 * * 0 /path/to/backupdbtool --config /path/to/config.yaml delete --all
  ```

  With an encrypted configuration file:

  ```bash
  0 3 * * 0 /path/to/backupdbtool --config /path/to/encrypted.yaml --password-file /path/to/password.txt delete --all
  ```

> Replace `/path/to/backupdbtool` and `/path/to/config.yaml` with the actual paths, and `<database_name>` with the target database name.

## Contact

If you have any questions, please contact the developer.

![Contact the author](images/ccwechat.jpg)
