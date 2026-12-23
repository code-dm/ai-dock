# 后台部署与维护

后台由三部分组成，用 Docker Compose 一起启动：

- **server**：给客户端和管理页面提供接口
- **postgres**：数据库，保存所有配置、二维码图片和统计
- **nginx**：对外的入口，负责 HTTPS，也包含管理页面

下面的命令都在服务器上运行，除非特别说明，都在仓库的 `deploy/` 目录里运行。

## 第一次部署

### 1. 准备

- 一台 Linux 云服务器。首次构建比较吃内存，建议至少 2 核 4 GB，磁盘剩余 20 GB 以上。
- 安装好 Docker（自带 `docker compose`）。运行 `docker compose version`，能显示版本号就可以。
- 两个域名，都解析到这台服务器（服务器在国内时，域名需要先完成 ICP 备案）：
  - API 域名，例如 `api.example.com`，客户端访问用
  - 管理域名，例如 `admin.example.com`，只有你自己用
- 在云服务商的安全组里放行 80 和 443 端口，**不要**放行其他端口（22 端口建议只允许自己的 IP）。

### 2. 填写配置

```bash
git clone <仓库地址> aidock && cd aidock/deploy
cp .env.example .env
chmod 600 .env
openssl rand -hex 24      # 生成一个数据库密码，复制到 .env 的 POSTGRES_PASSWORD
nano .env                 # 填写两个域名和数据库密码
```

### 3. 放入 HTTPS 证书

在云服务商申请两个域名的证书（免费的即可），下载 **Nginx** 格式，改名后放到 `deploy/certs/`：

| 文件 | 内容 |
|---|---|
| `api.crt`、`api.key` | API 域名的证书和私钥 |
| `admin.crt`、`admin.key` | 管理域名的证书和私钥 |

下载到的证书文件可能叫 `.pem` 或 `bundle.crt`，内容一样，直接改名即可。

### 4. 放入工具清单

把 CI 签好名的 `catalog.json` 放到 `deploy/catalog/catalog.json`。

清单必须在 CI 或离线电脑上签名（见 README 的"清单签名"）。**签名私钥绝不能放到这台服务器上**：
这样即使服务器被入侵，对方也改不了工具的下载地址。

### 5. 启动

```bash
docker compose up -d --build
docker compose ps         # 三个服务都应该是 running
```

第一次构建可能要十几分钟。下载依赖很慢时，把 `.env` 末尾两行镜像设置的注释去掉再试。
拉取 `postgres`、`nginx` 等镜像失败时，需要先给 Docker 配置镜像加速地址（云服务商的文档里有）。

### 6. 创建管理员

```bash
docker compose exec server aidock-server create-admin --username <用户名>
```

按提示输入两次密码（至少 12 个字符，输入时不显示）。没有默认账号和默认密码，只能有一个管理员。
用户名不要用 `admin` 这类容易猜到的，否则别人故意输错密码就能让你的账号一直处于锁定状态。

### 7. 检查

- 打开 `https://<管理域名>`，能登录，"概览"没有红色提醒。
- 打开 `https://<API 域名>/api/v1/config`，能看到一段 JSON。

## 日常使用

| 要做的事 | 怎么做 |
|---|---|
| 更换群二维码 | "交流群" → 编辑 → 换一张。普通群二维码要同时改过期时间；到期前 2 天"概览"会提醒，过期后客户端自动隐藏 |
| 工具页顶部的二维码 | 显示"客服"里的微信二维码，和"交流群"里排在最前、有二维码且没过期的群；都没有就不显示。其余的群在"帮助"页。请上传裁剪好的正方形二维码，不要传整张截图 |
| 更新工具清单 | 把新签名的文件覆盖到 `deploy/catalog/catalog.json`，不用重启。清单有有效期，到期前 7 天"概览"会提醒 |
| 发布新版本 | "版本发布" → 登记新版本 → 粘贴 `latest.json` 的内容 → 设置灰度比例 → 发布 |
| 更换证书 | 覆盖 `deploy/certs/` 里的文件，然后运行 `docker compose restart nginx` |

- 修改后，服务器约 1 分钟后返回新内容；AIDock 启动时和之后每 30 分钟更新一次。
- 灰度比例先设为 10%，观察"概览"里的失败情况，没有问题再调到 100%。
- 下线一个版本，只是不再推送给还没更新的用户，已经更新的用户不会退回旧版本。

## 备份

所有数据都在数据库里，每天备份一次即可：

```bash
mkdir -p ~/aidock-backup
docker compose exec -T postgres pg_dump -U aidock -Fc aidock > ~/aidock-backup/$(date +%F).dump
```

自动备份：运行 `crontab -e`，加入下面两行（把 `/root/aidock` 换成实际目录）。每天 3 点备份，保留 30 天：

```cron
0 3 * * * cd /root/aidock/deploy && docker compose exec -T postgres pg_dump -U aidock -Fc aidock > ~/aidock-backup/$(date +\%F).dump
30 3 * * * find ~/aidock-backup -name '*.dump' -mtime +30 -delete
```

- 备份要定期下载到**另一台电脑**，否则服务器坏了备份也没了。
- `.env` 和 `certs/` 不在数据库里，请另外保存一份。它们和备份文件都含有敏感内容，不要发给别人。

恢复（会覆盖现有数据）：

```bash
docker compose stop server
docker compose exec -T postgres pg_restore -U aidock -d aidock --clean --if-exists < ~/aidock-backup/<日期>.dump
docker compose start server
```

建议部署好之后就在测试服务器上试着恢复一次，确认备份能用。

## 升级

```bash
# 1. 先按上一节备份
# 2. 更新代码并重新构建
git pull
docker compose up -d --build
docker compose logs --tail 20 server      # 看到"已启动"就可以了
```

数据库结构会在启动时自动升级。**升级后不能直接退回旧版本**：需要退回时，先切换到旧代码，再用升级前的备份恢复。

数据库镜像固定在 PostgreSQL 17。不要自己改成更高的大版本，否则数据库无法启动。

## 接入 CDN（可选）

- 只给 **API 域名**接入 CDN，管理域名直接解析到服务器。
- 回源协议选 HTTPS，缓存规则选"遵循源站"，缓存键要**保留全部查询参数**（版本检查靠它区分平台和灰度）。
- `/api/v1/events` 设置为不缓存。
- 在 CDN 控制台查到回源 IP 段，填到 `deploy/nginx/real-ip.conf`，然后运行 `docker compose restart nginx`。
  不填的话，所有用户会被当成同一个 IP 限流，安装统计会大量丢失。

## 与其他网站共用服务器

服务器的 80、443 端口已经被别的网站的 Caddy 占用时，用 `deploy/shared/` 里的配置：由那个 Caddy 签发证书并转发，
AIDock 不开放任何端口。镜像在 GitHub 上构建，服务器上不需要源码，也不用编译，1 核 1 GB 的空闲资源就够。

把 `docker-compose.yml`、`nginx.conf.template`、`.env.example`（改名为 `.env` 并填写）放到服务器的 `/opt/aidock`，
再把 `Caddyfile.snippet` 改成自己的域名，加到那个网站的 Caddyfile 末尾。

- **那个网站发布时如果会覆盖 Caddyfile，要保留这一段**，否则 AIDock 的全部域名都会失效。
- 要删掉那个网站的 Docker 网络（例如 `docker compose down`）时，先停掉 AIDock；它启动后再启动 AIDock。

更新后台：

```bash
# 在开发电脑上
gh workflow run server-image.yml                       # 等它完成
gh run download <run id> -n aidock-images
scp aidock-images.tar.gz root@<服务器>:/opt/aidock/
# 在服务器的 /opt/aidock 里（先备份数据库，见“备份”）
docker load -i aidock-images.tar.gz
nano .env                                              # IMAGE_TAG 改为新的提交号（前 7 位）
docker compose up -d
```

目录：`site/` 官网，`get/` 安装脚本，`dl/aidock/` 安装包、`latest.json` 和 `catalog.json`，`catalog/` 后台读取的 `catalog.json`。
签好名的工具清单 `catalog.json` 要同时放到 `catalog/` 和 `dl/aidock/`，更新时两处一起换：用户的 AIDock 从
`dl/aidock/` 下载，只换 `catalog/` 的话，后台显示正常，用户却收不到。
修改 Caddyfile 后，把它复制进 Caddy 容器，先 `caddy validate` 再 `caddy reload`，不要直接用容器里的
`/etc/caddy/Caddyfile`：磁盘上的文件如果被整个替换过，容器重启之前看到的一直是旧内容。

## 常见问题

**忘记密码，或者提示"登录失败次数过多"**

连续输错 5 次会锁定 15 分钟，等一会儿再试。也可以重置密码，会同时解除锁定、让所有已登录的设备退出：

```bash
docker compose exec server aidock-server reset-password
```

**网页打不开**

```bash
docker compose ps                         # 看哪个服务不是 running
docker compose logs --tail 50 nginx       # 证书文件缺失或名字不对时，这里会有提示
docker compose logs --tail 50 server      # 连不上数据库时，这里会有提示
```

**提示数据库密码不对**

数据库密码只在第一次启动时写入，之后改 `.env` 不会改数据库里的密码。请把 `.env` 改回原来的值。

**"概览"提示没有工具清单**

确认文件在 `deploy/catalog/catalog.json`，并且所有人可读：`chmod 644 catalog/catalog.json`。

## 隐私说明

- 安装统计只记录"哪天、哪个工具、什么操作、成功或失败、失败类别、平台、AIDock 版本"的**次数**，
  不保存单条记录，也不保存 IP、设备或用户标识。限流用的 IP 只在内存里，不写入磁盘。
- nginx 不记录统计接口的访问日志；其他接口的访问日志包含 IP，用于排查问题。
- 操作日志会记录管理员登录时的 IP。
