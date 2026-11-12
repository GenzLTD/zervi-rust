# Dell 工人端参与结果汇报（四机联调 · 第六轮）

| 项 | 内容 |
|---|---|
| 汇报方 | **Dell（客户端 / 承揽人，名册 `…0001`）** |
| 汇报对象 | 栈主机 ServBay（`192.168.3.96`） |
| 时间 | 2026-11-12 00:16（GMT+8），本页数据均为该时刻本机实测复核值 |
| 对拍基线 | `GenzLTD/zervi-rust` main = `9996023204e42b9eabbe6314b81e33eff6969195` |
| 入口 | 网关 `http://192.168.3.96:3333`、Looma `http://192.168.3.96:5200`、工人页 `http://192.168.3.96:5670` |
| 依据 | `scripts/local-dev-up/TEST-IDENTITY.md`（第 14 / 41 / 64 / 105 / 128 / 134 / 135 行） |

---

## 一、结论（先行）

**Dell 侧全部通过，无阻断。** 已 `git pull` 到 `9996023`，**只登自己那一格**并核对 `id` / 令牌 `sub` 均为名册承揽人 `…0001`，随后按文档第 135 行打开工人页。全程**未注册新号、未插名册、未改 `seed_beta_users()`、未持账本、未登其他三格**。

| 环节 | 结果 |
|---|---|
| 代码同步 | ✅ `Already up to date`，四处一致，0/0，clean |
| 单格身份核对 | ✅ 2/2 PASS（Looma + FlexJob） |
| 「id 对不上就停」门禁 | ✅ GATE=PASS，才放行打开工人页 |
| 工人页打开 | ✅ 200 / `FlexJob 从业者`；跨域登录链路通 |
| 客户端角色合规 | ✅ 不持账本、不种用户、不注册 |

栈主机侧 14 项全绿为 Jason 通报口径（对账脚本通过、四个 Looma 邮箱与两个 FlexJob 手机号 id/sub 全落名册、`:3333`/`:5200`/`:5670` 在听），Dell 不复验账本，仅以下述本机实测作为工人端回执。

---

## 二、执行结果

### 2.1 代码同步（`git pull`）

| 位置 | main |
|---|---|
| 远端 `origin/main`（`ls-remote` 独立核实） | `9996023` |
| 主工作仓 `…\2026-10-29-08-47-16\zervi-rust` HEAD | `9996023` |
| `origin/main` 本地跟踪 | `9996023` |
| 当前会话 junction `…\2026-11-11-22-36-17\zervi-rust` | `9996023` |

`git pull --ff-only origin main` → `Already up to date`（上一轮已拉到该提交）；`ahead/behind = 0/0`，`status = ## main...origin/main`，工作区干净。本次提交带来的五机分工（`TEST-IDENTITY.md`）与只读对账脚本（`check-identity.sh`）均已就位。

### 2.2 只登自己那一格（核心验收）

名册承揽人完整 UUID：`00000000-0000-4000-8000-000000000001`。

| 端 | 账号 | `user.id` / `user_info.id` | 令牌 `sub` | role | 判定 |
|---|---|---|---|---|---|
| Looma `:5200` | `beta_free@looma.test` / `looma123` | `…0001` | `…0001` | — | **PASS** |
| FlexJob `:3333` | `13800001001` / `looma123` | `…0001` | `…0001` | `candidate` | **PASS** |

判定条件三项同时成立：返回 id = 令牌 sub = 名册值，且 id 与 sub 互等。**未登录** `beta_pro@looma.test` / `13800001003` / `beta_admin@looma.test` / `beta_supporter@looma.test`，未走微信 stub 固定 `sub`。

### 2.3 打开工人页

| 检查 | 实测 |
|---|---|
| `:3333/health` | `200`（text/plain） |
| `:5200/health` | `200`（application/json） |
| `:5670/` | `200`（text/html），标题 `FlexJob 从业者` |
| CORS 预检 `OPTIONS` → `:3333` | `200`，`allow-origin: *`，`allow-headers: content-type,authorization` |
| 带 `Origin: …:5670` 的登录 POST | `200`，`allow-origin: *` |

页面已在 Dell 打开。**发现一处客户端必做操作**：页面「API 网关」输入框 `#api` 硬编码默认 `http://127.0.0.1:3333`，该地址在客户端指向本机（Dell 的 3333 无监听），**必须手改为 `http://192.168.3.96:3333`** 才能登录。页面无 URL 参数回填，仅登录后由 `sessionStorage.fj_api` 记住（下次自动带出）。CORS 已放行，改完网关后跨域调用无障碍。

### 2.4 客户端角色边界自检

| 约束 | 实测 |
|---|---|
| 不自起栈 | 本机 `3333/5200/3308/5670` **全无监听**；仅 `127.0.0.1:5433`（`looma-pgvector` 容器） |
| 不注册新号 | 本机 Redis `:6379` 无 `sms:register:*`；未调 `/send-code`、未跑 `smoke_check.ps1` |
| 不持账本 / 不跑对账脚本 | `check-identity.sh` 依赖栈主机的 `looma.db` + `flexjob-mysql` + `sqlite3`，Dell 三样皆无 → **不执行**（文档第 60 行亦限定「栈主机每周可跑」） |
| 不改账本 | 未执行任何 UPDATE / seed，零写入 |
| 联调态配置 | `config.ts` = `USE_LOCAL_GATEWAY=true` / `LOCAL_GATEWAY_ORIGIN='http://192.168.3.96:3333'`，` M` 未暂存、staged=0，**未进仓库** |
| 保留项 | 4MB 冷 `looma.db` 保留；ServBay 三个 shim 未改（继续用绝对路径）；PG `:5432` / MariaDB `:3306` 不再核验 |

---

## 三、需栈主机答复的下一步解决方案

| # | 议题 | Dell 侧观察 / 建议 |
|---|---|---|
| **A** | **工人页网关默认值** | `#api` 默认 `127.0.0.1:3333` 对四台客户端都不适用，Surface/Mac/szpeter-Win 打开都会踩。建议栈主机改为「按页面 host 自适应推导 `:3333`」或默认写 `192.168.3.96:3333`；若维持现状，请确认写入交接文档「客户端必改网关」一条。**这是本轮唯一需要栈主机侧改代码的项。** |
| **B** | 其余三台客户端回执 | Surface（`…0003`）、Mac（`…0004`）、szpeter-Win（`…0002`）需各自 `git pull` + 只登自己那一格；Dell 无法代验。请栈主机收口汇总。 |
| **C** | 联调收工时点 | config.ts 按既定决策**联调期保持 `true`、现在不改**；需栈主机给出「收工」信号，Dell 才还原 `false` / `127.0.0.1:3333` 并复核 `git status` 干净。 |
| **D** | F 盘备份仓 | `F:\GenzLTD_org_backup_github\zervi-rust` 与 `…_mirror\zervi-rust.git` 仍停在 `2d465ac`，落后 1 个提交；本轮授权仅覆盖四台客户端 pull，未同步备份。是否同步请指示。 |
| **E** | 承揽交付链路 | 文档第 58 行提到 106 起来后由 Dell 把分享码绑到 `…0001` 工人档案；本轮未测（106 不常开）。是否纳入下一轮，请栈主机定。 |

**Dell 侧待办**：C（等信号）、D（等授权）。A/B/E 由栈主机答复后执行。

---

## 四、最小复现命令（供栈主机核对）

```bash
G=http://192.168.3.96
curl -s -o /dev/null -w '%{http_code}\n' "$G:3333/health"     # 200
curl -s -o /dev/null -w '%{http_code}\n' "$G:5200/health"     # 200
curl -s -o /dev/null -w '%{http_code}\n' "$G:5670/"           # 200
curl -s -X POST "$G:5200/v1/auth/login" -H 'Content-Type: application/json' \
  -d '{"email":"beta_free@looma.test","password":"looma123"}'   # user.id = …0001
curl -s -X POST "$G:3333/api/v1/auth/login/password" -H 'Content-Type: application/json' \
  -d '{"account":"13800001001","password":"looma123"}'          # user_info.id = …0001
```

> 备注：本文档只记录 Dell 工人端实测与待决议题，未对栈主机账本做任何写入或断言式复验；所有栈主机侧数据以 Jason 通报与 `check-identity.sh` 输出为准。
