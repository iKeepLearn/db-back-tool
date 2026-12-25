---
name: backupdbtool
description: 使用 backupdbtool 备份 PostgreSQL/MySQL，加密压缩后上传到对象存储（腾讯云 COS、阿里云 OSS、S3 兼容）或本地目录，并管理、清理备份。当用户要求备份数据库、上传/查看/删除备份、配置备份定时任务、加密备份配置、重新加密历史备份或升级 backupdbtool 时使用，即使没有直接提到工具名。
---

# backupdbtool 使用指南

## 执行前检查

1. `backupdbtool version` 和 `backupdbtool --help`：确认工具可用，以帮助里实际列出的子命令为准。
2. `command -v 7z`：备份和重新加密都依赖它。
3. 备份前按 `db_type` 检查 `pg_dump` 或 `mysqldump`。
4. 缺依赖时把安装命令告诉用户，经同意再安装。

## 调用格式

`--config`、`--password`、`--password-file` 是顶层参数，**必须写在子命令之前**。

```bash
backupdbtool --config /path/config.yaml <子命令> [参数]
# 加密配置
backupdbtool --config /path/encrypted.yaml --password-file /path/pw.txt <子命令> [参数]
```

- `version`、`update` 不需要 `--config`。
- 优先用 `--password-file`（权限 600）或环境变量 `BACKUPDBTOOL_PASSWORD`，避免 `-p` 把密码暴露在 `ps` 和 shell 历史里。
- 只要提供了密码（包括环境变量），配置文件就会按加密文件解析。使用明文配置时先 `unset BACKUPDBTOOL_PASSWORD`。

## 命令

| 目的 | 子命令 | 是否改动数据 |
|---|---|---|
| 备份数据库 | `backup <库名>` | 在 `backup_dir` 新增 `.7z` |
| 上传全部备份 | `upload --all` | 写远端 |
| 上传单个文件 | `upload --file <本地路径>` | 写远端 |
| 列出备份 | `list` | 只读 |
| 清理过期备份 | `delete --all` | **删除** |
| 删除指定对象 | `delete --key <完整 key>` | **删除** |
| 加密配置 | `encrypt -d <输出文件> -p <密码>` | 新增文件 |
| 预览历史明文备份 | `reencrypt` | 不替换文件，但会临时下载 |
| 重新加密 | `reencrypt --apply` | **覆盖** |
| 检查新版本 | `update --check` | 只读 |
| 升级 | `update` | **替换可执行文件** |

### 备份并上传

```bash
backupdbtool --config config.yaml backup mydb && \
backupdbtool --config config.yaml upload --all && \
backupdbtool --config config.yaml list
```

备份文件名为 `{库名}_{YYYYmmdd}_{HHMMSS}.7z`，时间是 UTC。用 `list` 确认新文件存在且大小不为 0，再向用户报告成功。

### 删除

- `delete --all` 只处理符合上述命名的文件。删除日期（UTC）早于昨天的备份，但每个库至少保留最近 3 份。本地文件只有在远端存在同名、同大小的副本时才删除。
- `delete --key` 不受保留规则约束。key 从 `list` 输出中原样复制，例如 `db/mydb_20260101_020000.7z`；`local` 模式下是文件名。

### 重新加密

先运行 `reencrypt` 看结果。执行 `--apply` 前请用户暂停定时任务，并确认磁盘空间足够。开启了版本控制的 bucket 里旧明文版本仍会保留，要提醒用户。

## 配置文件

除 `webhook` 外，下面所有段落都必须存在，未使用的存储或数据库段落保留占位值即可。

```yaml
app:
  backup_dir: "/var/backups/db"   # 用专用目录：工具会把它的权限改为 0700
  db_type: "postgresql"           # postgresql | mysql
  cos_provider: "s3"              # tencent_cos | aliyun_oss | s3 | local
  cos_path: "db/"
  compress_password: "<强密码>"    # 不能为空、不能含换行；丢失后备份无法解开

postgresql: { host: "localhost", port: 5432, username: "postgres", password: "<密码>" }
mysql:      { host: "localhost", port: 3306, username: "root", password: "<密码>" }

tencent_cos: { secret_id: "", secret_key: "", region: "", bucket: "" }
aliyun_oss:  { secret_id: "", secret_key: "", end_point: "", bucket: "" }
s3:
  secret_id: "<id>"
  secret_key: "<key>"
  end_point: "<endpoint>"   # end_point 和 region 二选一，另一个填 null
  region: null
  bucket: "<bucket>"
  path_style: false         # MinIO 等设为 true

# webhook:                  # 可选
#   url: "https://example.com/webhook"
#   token: "<token>"
```

## 定时任务

使用绝对路径。cron 的 `PATH` 很短，要确保能找到 `7z` 和 dump 工具。

```cron
PATH=/usr/local/bin:/usr/bin:/bin
0 2 * * *  /opt/bk/backupdbtool --config /opt/bk/encrypted.yaml --password-file /opt/bk/pw.txt backup mydb
30 2 * * * /opt/bk/backupdbtool --config /opt/bk/encrypted.yaml --password-file /opt/bk/pw.txt upload --all
0 3 * * 0  /opt/bk/backupdbtool --config /opt/bk/encrypted.yaml --password-file /opt/bk/pw.txt delete --all
```

修改前先用 `crontab -l` 查看现有内容，只追加，不覆盖。

## 安全规则

- 执行 `delete`、`reencrypt --apply`、`update` 前，说明将影响什么，并取得用户确认。
- 不要在回复或日志摘要中复述配置里的密码和密钥。
- 加密配置后，确认能用它成功执行 `list`，并由用户决定是否删除明文配置。
- 这个工具没有恢复命令。需要恢复时，先取得 `.7z`，用 `7z e` 按提示输入 `compress_password` 解出 SQL，再经用户确认后用 `psql` 或 `mysql` 导入。

## 排错

| 现象 | 处理 |
|---|---|
| `yaml file decrypt failed` | 密码错误，或给明文配置提供了密码 |
| `7z (p7zip-full) was not found` | 按提示安装 |
| `pg_dump` / `mysqldump` 失败 | 检查客户端是否安装、版本、连接信息和权限 |
| `upload --all` 部分失败 | 命令返回非零；修复后重新执行 |
| `update` 返回 403 | 多半是 GitHub API 限流，稍后再试 |
| 没有 `update` 子命令 | 版本较旧，需手动从 release 页面下载升级 |

以退出码判断成败，非零即失败，并把错误信息告诉用户。
