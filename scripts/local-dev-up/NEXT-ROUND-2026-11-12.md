# 下一轮联调指令（2026-11-12 起）

给 ServBay、Dell、Surface、Mac、szpeter-Win。上一轮五机身份闭环已达成（四台客户端回执 + 栈主机对账全绿），本轮在此基础上收尾 devtools 链路、复测工人页自适应，并预备收工。

身份口径、名册、客户端纪律一切以 `TEST-IDENTITY.md` 为准，本文不重复，只写增量。

## 今日口径（2026-11-12 日间）

只 Surface 参与。它逐个切换这四个号，和栈主机后端对账，每换一个号核对返回的 id，对不上就停：

| 顺序 | 邮箱 | 期望 id |
| --- | --- | --- |
| 1 | `beta_free@looma.test` | `…0001` |
| 2 | `beta_supporter@looma.test` | `…0002` |
| 3 | `beta_pro@looma.test` | `…0003` |
| 4 | `beta_admin@looma.test` | `…0004` |

密码仍是 `looma123`。Dell、Mac、szpeter-Win 今天不登录。FlexJob 手机号仍按名册：`…0001` 用 `13800001001`，`…0003` 用 `13800001003`，由 Surface 在对应顺序里登。

栈主机局域网 IP **以栈主机当次通报为准**（记作 `<栈主机IP>`，仓库与本文不写死；历史通报 `110.119` / `3.96` 均已失效，不要按旧值连）。入口：`http://<栈主机IP>:3333`、`http://<栈主机IP>:5200`、工人页 `http://<栈主机IP>:5670`。小程序客户端用运行时注入（`wx.setStorageSync('looma_dev_gateway', ...)` 或启动参数 `?devGateway=`），不改 `config.ts`。

## 一、上一轮结束时的事实基线（2026-11-12 凌晨）

- 五机各登一格全部 PASS：Dell `…0001`、szpeter-Win `…0002`、Surface `…0003`、Mac `…0004`（Looma 与 FlexJob 双端）。
- Surface 发现的 devtools 阻塞（`:3333/v1/auth/*` 全 404）已修：根因是 :3333 上跑的是 FlexJob 树的旧网关（无 looma 面、无 fallback）。已换成 zervi-rust 网关并补齐路由。
- 修复后栈主机实测：`/v1/auth/wechat` 200（Looma 签真 JWT）、`/v1/auth/login` beta_pro → `…0003`、`/api/v1/auth/login/password` → sub `…0001`/`…0003`、对账脚本绿、工人页 :5670 200。
- 网关与工人页已在远端：zervi-rust `779c659`（`main`），FlexJob `886db51`（`feat/flexjob-mvp`）。四台 `git pull` 即可拿到。
- 人格分享码（FlexJob）与本指令随其后的提交进入远端，不再留在栈主机工作区。

## 二、改动清单

### zervi-rust（2 个文件，全部本轮改动）

| 文件 | 改了什么 | 验收要点 |
|---|---|---|
| `api-gateway/src/main.rs` | ① `/v1/auth/register\|login\|me` 改为按 `ZERVI_DEV_AUTH` 条件注册，关闭时落 fallback → :5200；② 新增 `route_to_service_short`（剥 `/api/v1/<svc>` 前缀，对齐旧 FlexJob 网关行为）；③ 补 `/api/v1/flexjob/*` → :3008 | 本文第三节 R1 的三条 curl 全过 |
| `scripts/local-dev-up/TEST-IDENTITY.md` | 第 4 条后加第 5 条（工人页网关自适应说明） | 文字审阅 |

### FlexJob（区分两拨，不要混一个 commit）

| 归属 | 内容 | 说明 |
|---|---|---|
| **本轮改动** | `worker-web/index.html` 的网关自适应（注：`worker-web/` 整目录本就 untracked，commit 时是整目录入库） | R2 验收 |
| **人格分享码**（与网关改动分开提交） | `README.md`、`admin-web/.../flexjob.ts`、`flexjob-service/{db,handlers,main,models}.rs`、`personality.rs`、`docs/联调确认函_大纲.md` | 分享码绑定与合规确认函大纲，已入库，不和 `886db51` 混提 |

### 单账本口径（重要，验收时对齐认知）

网关以 `ZERVI_DEV_AUTH=0` 启动（压掉 `.env` 的 `=1`）：`/v1/auth/login|me|register` 一律落 Looma 真账。后果两条：
- 名册号（`beta_*@looma.test`）在 `:3333` 可直接邮箱登录；
- `mp-devtools@local.test` 联调号**登不进**（Looma 无此号）——这是设计行为，不是 bug。谁要恢复联调号需先推翻单账本口径，不许静默改。

## 三、本轮任务

### R1 · Surface devtools 复测（收工信号的前置门）

网关已修，按 Surface 报告第六节备好的 10 分钟流程重跑。栈主机侧验收命令（Surface 也可在 devtools 外先 curl 预检）：

```bash
# ① devtools 自动登录链（隐私门→同意→wx.login dev）
curl -s -X POST http://<栈主机IP>:3333/v1/auth/wechat \
  -H 'Content-Type: application/json' -d '{"code":"dev"}'        # 200，iss=looma

# ② 名册号邮箱登录（经网关落 Looma 真账）
curl -s -X POST http://<栈主机IP>:3333/v1/auth/login \
  -H 'Content-Type: application/json' \
  -d '{"email":"beta_pro@looma.test","password":"looma123"}'     # user.id = …0003
```

PASS 后 Surface 回执；**四台客户端仍各登自己那一格**，id 对不上名册就停。

### R2 · Dell 工人页自适应复测

工人页 `#api` 输入框按**页面 host** 自适应：取当前 host 只保留端口 3333（本机打开默认 `127.0.0.1:3333`），与具体 IP 无关——栈主机换网段无需手改。Dell **强刷一次**（Ctrl+F5）；若 sessionStorage 存过旧值，以输入框现值为准手改一次后即被记住。验收标准：不手改输入框直接登录成功，令牌 sub = `…0001`。

### R3 · 企业面入口（待拍板后执行）

Surface 报告 P1-1：「发任务 / 验收」从哪个 UI 进（admin-web？小程序企业端？）仍无口径。栈主机拍板后补进 `TEST-IDENTITY.md`，Surface 才开测。拍板前 Surface 不开工。

### R4 · 106 分享码绑定（106 在线才做）

106 起来后由 Dell 在 106 生成分享码并绑到 `…0001` 工人档案，回执附绑定关系截图或 API 返回。106 不在线则本轮跳过，口径不变。

### R5 · 收工流程（R1 绿后由栈主机发信号）

1. 各客户端 `config.ts` 还原：`USE_LOCAL_GATEWAY=false`，复核 `git status` 无本机改动混入。
2. F 盘备份仓同步（Dell 报告 D 项）：`GenzLTD_org_backup_github\zervi-rust` 与 mirror 从 `2d465ac` 追到当期 main——**等授权，不自行同步**。
3. 栈主机改动 commit + push（见第四节）。

## 四、已推送的提交

| 仓 | 提交 | 内容 |
|---|---|---|
| zervi-rust `main` | `779c659` | `api-gateway/src/main.rs` + `TEST-IDENTITY.md` 第 5 条 |
| FlexJob `feat/flexjob-mvp` | `886db51` | 只含 `worker-web/` |
| FlexJob `feat/flexjob-mvp` | 人格分享码与联调确认函大纲另提，不并进 `886db51` | `personality.rs`、四个 rs、`flexjob.ts`、`README.md`、`docs/联调确认函_大纲.md` |
| zervi-rust `main` | 本文件 | 下一轮指令。四台拉取后以本文第三节执行 |

## 五、边界与已知限制（本轮继续有效）

- 微信 stub 固定 sub 不桥接名册；`*.local.test`、`dev-*@local.test` 不是名册人。
- 云上四台（天翼/腾讯/阿里/Vultr）不进对账、不插数。
- `/api/v1/slice/*` 现指向 :3008（被 FlexJob flexjob-service 占用）；jobfirst-claw 要用 slice 时需先解端口冲突，本轮不碰。
- `check-identity.sh` 仅栈主机执行（依赖本机 looma.db + flexjob-mysql 容器 + sqlite3）。
- FlexJob 的 flexjob-service（:3008）、auth-service（:3001）二进制来自 FlexJob 树 debug 构建，进程由栈主机持有；重启机器后按 `worker-web` 所在树的启动脚本拉起，顺序：MySQL 容器 → Redis → auth/flexjob/user/company-service（FlexJob :3001/:3002/:3006/:3008）→ 网关（zervi-rust，`ZERVI_DEV_AUTH=0`）→ Looma `./dev.sh`。
- zervi-rust 服务域（11-12 补起）：resume :3003、job :3004、application :3005、payment :3009、company :3010（企业面 `/v1/enterprise/*` 已从 FlexJob 的 :3006 挪到此处）。**启动时必须带 looma 的 `JWT_SECRET` 覆盖**（`export JWT_SECRET=$(grep -E '^JWT_SECRET=' /Applications/ServBay/www/looma-zervi/backend/.env | cut -d= -f2)`），否则名册令牌验不过。
- 已拍板：`genzltd.users` 有四条无口令影子行（id 与名册一致）。`/v1/enterprise/profile` 对 `beta_pro` 返回 404「不属于任何企业」，不再是 401 `user not found`。这四行不能用来登录。

## 六、回滚预案

- 网关异常：`kill` zervi-rust 网关进程，改回 `/Applications/ServBay/www/FlexJob/target/debug/api-gateway`（旧网关仍在，仅缺 `/v1/auth/*` 面——即回到 Surface 报告前的状态）。
- 工人页自适应异常：`worker-web/index.html` 初始化段还原为 `if (savedApi) ...` 两行，客户端继续手填网关。
- 名册漂移：跑 `check-identity.sh`，哪项红按 `TEST-IDENTITY.md` 第 86-89 行的成对 UPDATE 修（改 id 必须同条 UPDATE 写 `principal_sub`）。
