# 测试身份指引（五机对齐）

给 ServBay、Dell、Surface、Mac、szpeter-Win 对齐用。认的是同一个人，不是同一个登录框。

栈主机入口 **IP 以栈主机当次通报为准**，端口固定 `3333`（网关）/ `5200`（Looma）/ `5670`（工人页）。**仓库不写死 IP**：本文件所有 `<栈主机IP>` 都是占位符，由栈主机当次口头/消息通报，收到后填进本机命令，不改文件、不提交。

> 2026-12-12 方向修正（`54d6e8b` 的教训）：zervi-rust 是终端机 + 小程序 / iOS / 鸿蒙多端适配的后端基座，把某台机器当时的 LAN IP（`110.119` → `3.96`）写进文档或源码，换机 / 换网段 / 换 WiFi 即失效，不符合多端适配方向。
>
> **小程序客户端不再改 `config.ts`**：联调地址改为运行时注入，两种方式任选其一，注入后重新编译：
> ① 自定义编译条件启动参数 `?devGateway=http%3A%2F%2F<栈主机IP>%3A3333`；
> ② 开发者工具 Console：`wx.setStorageSync('looma_dev_gateway', 'http://<栈主机IP>:3333')`。
> 清除：`wx.removeStorageSync('looma_dev_gateway')` 后重编译，回落生产源 `https://api.szbolent.com`。
> 源码里 `LOCAL_GATEWAY_ORIGIN` 恒为回环占位 `http://127.0.0.1:5200`。本文件的 `:3333` 只用于显式终端机联调。`USE_LOCAL_GATEWAY` 在无注入时恒 `false`；`config.test.ts` 已钉死源码不得出现具体 LAN IP。

2026-11-12 日间只 Surface 参与：它按 `beta_free` → `beta_supporter` → `beta_pro` → `beta_admin` 逐个切换，核对 `…0001` 到 `…0004`。另外三台今天不登录。名册本身不改。

密码 `looma123` 只用于这五台的开发栈。不要拿去改天翼、腾讯、阿里、Vultr 上的生产账，也不要发到公开渠道。

## 谁持有账本

一台栈主机持有账本，另外四台只做客户端。当前栈主机是 ServBay（这台 Mac）。Dell、Surface、Mac、szpeter-Win 只连它的局域网地址。

| 机器 | 角色 | 做什么 |
| --- | --- | --- |
| ServBay | 栈主机 | 持有两本账，开机起 Looma 与 FlexJob。唯一可以 seed、改 id、改 `principal_sub` 的机器。不固定业务角色，临时登录对完即停 |
| Dell | 客户端 / 承揽人 | 只登 `13800001001` 与 `beta_free@looma.test`（`…0001`）。工人页：档案、认领、交付 |
| Surface | 客户端 / 发包企业 | 只登 `13800001003` 与 `beta_pro@looma.test`（`…0003`）。发任务、验收 |
| Mac | 客户端 / 运营 | 只登 `beta_admin@looma.test`（`…0004`）。审核。不进承揽交付 |
| szpeter-Win | 客户端 / 支持者 | 只登 `beta_supporter@looma.test`（`…0002`）。权益档位。没有 FlexJob 手机号，不进工人页 |

身份不在 PostgreSQL 里。

- Looma 认人账本是 SQLite：`looma-zervi/backend/data/looma.db`，由 `DATABASE_PATH` 指定（相对 `backend/`，默认 `./data/looma.db`）。`./dev.sh` 首次起服后听 `*:5200`。
- `dev.sh` 里的 `PG_DATABASE=looma`、`PG_PORT=5433` 是 pgvector 诗词向量库。当前没起，也不管登录身份。
- 本机 PostgreSQL `:5432` 的 `looma` 库 Looma 后端不连，不要往那里插名册。`genzltd.users` 另有四条影子行：`id`、邮箱、`role`、`tier` 与名册一致，`password_hash` 为空。它们只给 resume / job / company 按令牌 `sub` 查人，不能用来登录。登录仍只在 SQLite 这一本。
- FlexJob 承揽账在 Docker MySQL `127.0.0.1:3308`，库 `adirp_auth`，用户 `root`，密码 `flexjob_root`。宿主 `:3306` 是另一套 MariaDB，没有这张用户表。

```bash
sqlite3 looma-zervi/backend/data/looma.db
mysql -h127.0.0.1 -P3308 -uroot -pflexjob_root adirp_auth
```

密码哈希两边不通用：Looma 是 bcrypt，FlexJob 是 argon2。对上的是名册里的用户 id。

云上四台不执行本文的插数：天翼 `14.29.216.219` 是生产入口那一本账；腾讯是冻结冷备；阿里是内容站；Vultr 是海外入口。106 上的 PlanetX 只提供人格和分享码。分享码绑到名册里的承揽人，不在 106 上另造一套测试用户。

## 名册

主体编号写死。`principal_sub` 必须等于这个 id。邮箱只是登录别名。

| 主体 | id | 邮箱 | 干什么 | FlexJob 手机号 | 注册入参 role |
| --- | --- | --- | --- | --- | --- |
| 承揽人 | `00000000-0000-4000-8000-000000000001` | `beta_free@looma.test` | 人格、分享码、工人页档案 / 认领 / 交付 | `13800001001` | `Candidate` |
| 支持者 | `00000000-0000-4000-8000-000000000002` | `beta_supporter@looma.test` | 权益档位。不进承揽 | — | — |
| 发包企业 | `00000000-0000-4000-8000-000000000003` | `beta_pro@looma.test` | 发任务、验收 | `13800001003` | `Recruiter` |
| 运营 | `00000000-0000-4000-8000-000000000004` | `beta_admin@looma.test` | 审核。不拿来走承揽交付 | — | — |

四台共用的密码都是 `looma123`。

FlexJob 注册入参必须是 `Candidate`、`Recruiter`、`Admin`（首字母大写）。小写 `candidate` 会被拒：`unknown variant 'candidate'`。落库和令牌 `sub` 仍是小写 `candidate` / `recruiter`。

下面这些不是名册里的人，对账时不要改他们的 id：

- `official@szbolent.com.cn`：Looma 库里既有的一行，本次未动
- `mp-devtools@local.test` / `Passw0rd!`：开发者工具随手注册的账号
- 微信开发登录固定的 `sub` `a1111111-2222-4333-8444-555555555501`：令牌里的人，简历库不认。本轮不测小程序入口，不把这个 `sub` 桥接到 `…0001`
- `*.local.test`、`dev-*@local.test`：联调残留
- 真人邮箱：清理测试数据时跳过

人格结果用分享码进 FlexJob，不写进 `skills_json`。分享码本身不是身份。106 起来之后，由 Dell 用承揽人把分享码绑到 `…0001` 的工人档案；106 不常开时这条链不测，不另设一台机器。

一台机器只登上表里自己那一格。换角色换机器，不换号，也不把别的机器的 cookie 带过来。ServBay 对账不代替这四台的登录。栈主机每周可跑 `scripts/local-dev-up/check-identity.sh`，只读两本账，不改行。云上四台不在这支脚本里，脚本绿不代表云上没被插入测试行。

## 发给四台客户端

栈主机 = ServBay（Mac），局域网 IP **以当次通报为准**（下文记作 `<栈主机IP>`，仓库不写死）。账本 = SQLite `backend/data/looma.db`（四个 beta 邮箱已按名册对齐）+ FlexJob MySQL `127.0.0.1:3308/adirp_auth`（`13800001001`、`13800001003` 已按名册对齐）。客户端入口：网关 `http://<栈主机IP>:3333`，Looma `http://<栈主机IP>:5200`（均对局域网开放）。不建库、不注册新人。FlexJob 注册 role 要写 `Candidate` / `Recruiter`。

## 栈主机做一次

ServBay 本机 2026-11-11 已按名册对齐并登录验收通过。下面是重建本地库时要重做的步骤。`seed_beta_users()` 仍用 `uuid4`，种完必须手工改 id；每次重建都要重做，或者以后改 seeder 直接用名册 id。

### 1. 起 Looma

在 `looma-zervi/backend` 执行 `./dev.sh`。身份库是 `data/looma.db`，不是 `echo $PG_DATABASE`。

### 2. 把四个邮箱改成名册 id

开发模式才会种入 beta 用户；生产模式跳过 `seed_beta_users()`。已有这四个邮箱时不要再插一行。没有订单、没有下游引用时，把 `id` 和 `principal_sub` 一起改成名册。已经有流水就保持现有 id，把查到的 id 写进发给四台客户端的消息。

启动迁移会执行 `UPDATE users SET principal_sub = id WHERE principal_sub 为空`。若先改主键、再让迁移把空的 `principal_sub` 填成旧 id，或者只对空值补 `principal_sub`，都会留下旧 id。改主键时必须同一条 `UPDATE` 写上新的 `principal_sub`。

```sql
SELECT id, email, role, tier, principal_sub
FROM users
WHERE email IN (
  'beta_free@looma.test',
  'beta_supporter@looma.test',
  'beta_pro@looma.test',
  'beta_admin@looma.test'
)
ORDER BY email;

UPDATE users SET id = '00000000-0000-4000-8000-000000000001', principal_sub = '00000000-0000-4000-8000-000000000001' WHERE email = 'beta_free@looma.test';
UPDATE users SET id = '00000000-0000-4000-8000-000000000002', principal_sub = '00000000-0000-4000-8000-000000000002' WHERE email = 'beta_supporter@looma.test';
UPDATE users SET id = '00000000-0000-4000-8000-000000000003', principal_sub = '00000000-0000-4000-8000-000000000003' WHERE email = 'beta_pro@looma.test';
UPDATE users SET id = '00000000-0000-4000-8000-000000000004', principal_sub = '00000000-0000-4000-8000-000000000004' WHERE email = 'beta_admin@looma.test';
```

登录：

```bash
curl -s -X POST http://127.0.0.1:5200/v1/auth/login \
  -H 'Content-Type: application/json' \
  -d '{"email":"beta_free@looma.test","password":"looma123"}'
```

返回里的 `user.id` 必须是 `00000000-0000-4000-8000-000000000001`。支持者、发包企业、运营分别是 `…0002`、`…0003`、`…0004`。

### 3. FlexJob 两个手机号

只在 `127.0.0.1:3308` 的 `adirp_auth.users` 建承揽人和发包企业。注册接口会自己生成 id，库是空的才能改主键。验证码在 Redis：`sms:register:<手机号>`。`/send-code` 与 argon2 哈希和这里一致。

```bash
# 承揽人。发包企业把手机号换成 13800001003，name 换成「测试用户-专业版」，role 换成 Recruiter
PHONE=13800001001
curl -s -X POST http://127.0.0.1:3333/api/v1/auth/send-code \
  -H 'Content-Type: application/json' \
  -d "{\"phone\":\"$PHONE\",\"type\":\"register\"}"
CODE=$(redis-cli GET "sms:register:$PHONE" | tr -d '\r')
curl -s -X POST http://127.0.0.1:3333/api/v1/auth/register \
  -H 'Content-Type: application/json' \
  -d "{\"phone\":\"$PHONE\",\"code\":\"$CODE\",\"password\":\"looma123\",\"name\":\"测试用户-免费版\",\"role\":\"Candidate\"}"
```

```sql
UPDATE users SET id = '00000000-0000-4000-8000-000000000001' WHERE phone = '13800001001';
UPDATE users SET id = '00000000-0000-4000-8000-000000000003' WHERE phone = '13800001003';
```

工人页登录打 `POST /api/v1/auth/login/password`，正文 `{"account":"13800001001","password":"looma123"}`。令牌 `sub` 必须是 `…0001`。`13800001003` 的 `sub` 必须是 `…0003`。

## 四台客户端

1. 不复制 `looma.db`，不启动自己的 Looma，不启动 FlexJob 的 MySQL。
2. PlanetX 开发者工具**不改 `config.ts`**：在 Console 执行 `wx.setStorageSync('looma_dev_gateway', 'http://<栈主机IP>:3333')`（或用启动参数 `?devGateway=`），重新编译即进入联调态；收工 `wx.removeStorageSync('looma_dev_gateway')` 再重编译，回落生产源。源码 `USE_LOCAL_GATEWAY` 恒为运行时判定，无注入即 `false`，不需要手动改回。
3. 只登自己那一格：Dell 用 `beta_free@looma.test` / `13800001001`，Surface 用 `beta_pro@looma.test` / `13800001003`，Mac 用 `beta_admin@looma.test`，szpeter-Win 用 `beta_supporter@looma.test`。不要走微信 stub 那个固定 `sub`。
4. FlexJob 工人页只有 Dell 打开，网关填 `http://<栈主机IP>:3333`（页面按 host 自适应时以输入框现值为准）。Surface 用企业账号，不在工人页里登承揽人。
5. 工人页网关输入框已自适应：从局域网打开自动推导 `http://<页面主机>:3333`，本机打开默认 `127.0.0.1:3333`（2026-11-12 起；旧缓存请强刷一次，sessionStorage 存过旧值的以输入框现值为准）。

企业面是两条通路，各验各的：

| 通路 | 后端 | 令牌 | 本轮 |
| --- | --- | --- | --- |
| `/v1/enterprise/*` | zervi-rust company-service `:3010` | Looma JWT（名册 `sub`） | Surface 主验。招聘画像与候选池：create、join、profile、candidates、import-share。空态是「不属于任何企业」，create 或 join 之后才有数据 |
| `/api/v1/company/*` | FlexJob company-service `:3006` | FlexJob JWT（`adirp_auth`） | 收到此为止。承揽企业资质：verify、approve、reject。匿名 401、Looma 令牌 401、FlexJob 令牌 200 已验过，空库按现有语义即可 |

发任务和验收的界面入口另计，不在上表里。任务接口在 flexjob-service `:3008`。

企业面补充口径（2026-11-12）：`create` 与 `join` 都要 supporter 及以上，free 返回 403，与候选池同一条线。已属某企业再 create 返回 409 `conflict`，与 join 的 409 对称，不会重复建企业。`profile.plan` 目前恒为 null（全仓无写入路由），前端不要拿它判断是否付费企业。

客户端自检：

```bash
curl -s -o /dev/null -w "%{http_code}\n" "http://<栈主机IP>:3333/health"
curl -s -o /dev/null -w "%{http_code}\n" "http://<栈主机IP>:5200/health"
```

返回 `200` 再登录。登录成功后看返回的用户 id，对不上名册就停，不要在本机再注册一个。

## 对齐过了的样子

ServBay 本机已验收：

| 登录 | 返回的 id |
| --- | --- |
| `beta_free@looma.test` / `looma123` | `…0001` |
| `beta_supporter@looma.test` | `…0002` |
| `beta_pro@looma.test` | `…0003` |
| `beta_admin@looma.test` | `…0004` |
| FlexJob `13800001001` / `looma123` | 令牌 `sub` `…0001` |
| FlexJob `13800001003` / `looma123` | 令牌 `sub` `…0003` |

四行 `principal_sub` 等于名册 id。FlexJob `adirp_auth.users` 只有这两个手机号。云上四台未动。

另外四台登录后拿到的 id 必须和上表相同。承揽人的分享码只绑在 `…0001` 的工人档案上。
