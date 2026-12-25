# 使用说明

一款基于 Rust 开发的数据库备份工具，支持单实例 PostgreSQL/MySQL 数据库的自动备份、加密、压缩，并可将备份文件上传至腾讯云 COS 或阿里云 OSS或兼容 S3 协议的其他云存储。

开发动机是本人维护着很多单体服务分布在各个云服务器上，每个单体服务都使用各自的数据库实例，因为甲方预算原因没有配置数据库主从备份。
但又有备份的需求，所以只好写个工具使用数据库自带的 dump 工具备份，再加密压缩上传到云存储。

## 功能特性

- 支持 PostgreSQL\MySql 数据库自动备份
- 备份文件自动加密、压缩
- 一键上传备份到腾讯云 COS\阿里云 OSS\兼容S3协议的其他云存储
- 支持备份文件的批量上传、批量删除、列表查看
- 支持自定义配置文件
- 支持加密配置文件以防泄漏关键配置
- 支持 webhook 通知进度消息

## 前置条件

请确保服务器已安装 `7z`。  
安装命令（Debian/Ubuntu）：

```bash
sudo apt install p7zip-full
```

默认不会自动安装 `7z`。如确实需要在 root 或免密 sudo 下自动安装，可设置环境变量
`BACKUPDBTOOL_AUTO_INSTALL_7Z=1`。

---

## 快速开始

1. 从 [release 页面](https://github.com/iKeepLearn/db-back-tool/releases) 下载可执行文件的 zip 包。
2. 解压后，修改其中的 `config.yaml` 配置文件为正确的配置。

---

## 常用命令示例

- **加密配置文件**

  ```bash
  ./backupdbtool --config config.yaml encrypt -d encrypted.yaml -p password
  ```
  > 加密完成并测试成功后可删除原始 `config.yaml` 文件

- **备份指定数据库**

  ```bash
  ./backupdbtool --config config.yaml backup <database_name>
  ```

  使用加密配置文件

   ```bash
  ./backupdbtool --config encrypted.yaml -p password backup <database_name>
  ```

- **上传所有待上传备份文件**

  ```bash
  ./backupdbtool --config config.yaml upload --all
  ```

  使用加密配置文件

   ```bash
  ./backupdbtool --config encrypted.yaml -p password upload --all
  ```

- **上传单个备份文件**

  ```bash
  ./backupdbtool --config config.yaml upload --file /path/to/filename.ext
  ```

  使用加密配置文件

   ```bash
  ./backupdbtool --config encrypted.yaml -p password upload --file /path/to/filename.ext
  ```

- **删除两天前的备份以减少云存储成本（每个数据库至少保留最近 3 份；本地文件只在远端确认存在后删除）**

  ```bash
  ./backupdbtool --config config.yaml delete --all
  ```

  使用加密配置文件

   ```bash
  ./backupdbtool --config encrypted.yaml -p password delete --all
  ```

- **删除单个云存储文件**

  ```bash
  ./backupdbtool --config config.yaml delete --key key
  ```

  使用加密配置文件

   ```bash
  ./backupdbtool --config encrypted.yaml -p password delete --key key
  ```

  > key 为云存储中的完整路径，比如想删除下方 list 中的 config.yaml 则 key 为 db/config.yaml。

  > 完整示例: ./backupdbtool --config config.yaml delete --key db/config.yaml。

- **列出所有备份文件**
  ```bash
  ./backupdbtool --config config.yaml list
  ```

  使用加密配置文件

   ```bash
  ./backupdbtool --config encrypted.yaml -p password list
  ```

  ![list](images/list.png)

## 更新

```bash
./backupdbtool update --check   # 只检查是否有新版本
./backupdbtool update           # 从 GitHub release 下载并替换当前可执行文件
```

不需要配置文件，也不会改动 `config.yaml`。需要已安装 `7z`，并且对可执行文件所在目录有写权限。
OpenBSD 上请用完整路径执行。

支持自动更新的平台：Linux x86_64 / aarch64（统一下载 musl 静态版）、FreeBSD x86_64、OpenBSD x86_64。
macOS 和 Windows 没有预编译包，需要自行编译。

## 重新加密历史备份

旧版本生成的 `.7z` 实际没有加密。先预览，确认后再加 `--apply`：

```bash
./backupdbtool --config config.yaml reencrypt
./backupdbtool --config config.yaml reencrypt --apply
```

命令只处理符合 `{数据库名}_{YYYYmmdd}_{HHMMSS}.7z` 命名的备份，其他 `.7z` 会被跳过。
执行期间请暂停定时任务。命令先处理本地备份目录，再处理云端，需要能下载对象的权限和足够的磁盘空间；
预览模式也会把旧归档临时下载到本地的 `.reencrypt` 目录，结束后删除。
`compress_password` 必须是有效密码（不能为空或包含换行），否则命令会在开始处理前失败。
如果 bucket 开启了版本控制，旧的明文版本仍然存在，需要在控制台删除。

## 解密密码的传递方式

下面示例里的 `-p password` 会出现在 `ps` 和 crontab 里。定时任务建议改用密码文件：

```bash
chmod 600 /path/to/password.txt
./backupdbtool --config encrypted.yaml --password-file /path/to/password.txt backup <database_name>
```

也可以设置环境变量 `BACKUPDBTOOL_PASSWORD`。

## 定时任务（Cron）推荐配置

- **每日凌晨 2 点自动备份数据库**

  ```bash
  0 2 * * * /path/to/backupdbtool --config /path/to/config.yaml backup <database_name>
  ```

  使用加密配置文件

   ```bash
  0 2 * * * /path/to/backupdbtool --config /path/to/encrypted.yaml --password-file /path/to/password.txt backup <database_name>
   ```


- **每日凌晨 2:30 上传所有待上传备份**

  ```bash
  30 2 * * * /path/to/backupdbtool --config /path/to/config.yaml upload --all
  ```

  使用加密配置文件

   ```bash
  30 2 * * * /path/to/backupdbtool --config /path/to/encrypted.yaml --password-file /path/to/password.txt upload --all
   ```

- **每周日凌晨 3 点清理过期备份（每个数据库保留最近 3 份）**
  ```bash
  0 3 * * 0 /path/to/backupdbtool --config /path/to/config.yaml delete --all
  ```

  使用加密配置文件

   ```bash
   0 3 * * 0 /path/to/backupdbtool --config /path/to/encrypted.yaml --password-file /path/to/password.txt delete --all
   ```

> 请将 `/path/to/backupdbtool` 和 `/path/to/config.yaml` 替换为实际路径，`<database_name>` 替换为目标数据库名称。

## 联系方式

如有疑问，请联系开发者。

![联系作者](images/ccwechat.jpg)
