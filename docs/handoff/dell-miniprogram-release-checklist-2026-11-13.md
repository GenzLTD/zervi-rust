# PlanetX 上线 Checklist v3 · 境内 CN 106 源 + 秋招 jobfire 联调 + 微信提审闸门

| 项 | 内容 |
|---|---|
| 编制 | **Dell 客户端**（联调承揽人格 `…0001`） |
| 汇报对象 | 栈主机 ServBay / Jason |
| 时间 | 2026-12-12（GMT+8）；v1 11-13 03:18、v2 11-13 07:52，**本版 v3 取代 v1/v2**；v3.1 12-12 20:40 增 C-17 隐私门实测缺口；v3.2 12-12 21:05 追平鸿蒙 jobfair 后复验 C-17 缺口扩大 |
| 决策依据 | 用户 2026-12-12 裁决：**zervi-rust 是终端机 + 小程序 / iOS / 鸿蒙多端适配基座，不写死 LAN IP**；当前打开联调是因**秋招季 jobfire 场景**，要做 **Saas106 真机 + terminal 仿真鸿蒙端**联调测试 |
| 方向纠偏 | v2 的「境外主体 + 海外 Web 双轨」**作废**：团队实际走的是 `b4914ff` 生产源切境内 CN 106 `https://api.szbolent.com` + `SUBMIT_GATES.md` 提审闸门。本版按实际方向重写 |
| 代码基线 | `zervi-rust` main = `ff807ca`；`planetx-miniprogram` main = `0b53d20`（对齐后两仓 0/0）；本版同时落地运行时注入改动（见 C-01） |
| 范围 | 微信小程序提审发布（AppID `wx842b6837e6898789`，境内主体）+ 秋招 jobfire 多端联调支撑。**不含** App Store / Google Play / 鸿蒙应用商店上架（另线） |
| 前置成果 | 整栈 `59/59`、链路 e2e `31/31`、真 UI e2e `27 PASS / 0 FAIL / 3 WARN`；12-12 复验守卫 24/24、全量 Jest 143/143、tsc 0 |
| 本轮性质 | 运行时注入代码整改 + 文档修正 + 本 checklist 重写；commit/push 见 C-12 |

---

## 一、结论（先行）

| 判定 | 内容 |
|---|---|
| ✅ **方向正确** | 生产源 `https://api.szbolent.com`（CN 106，腾讯云）已由 `b4914ff` 钉入 `config.ts`，`config.test.ts` 白名单同步；真机与提审包一律走此源，不经过任何 LAN IP |
| ✅ **IP 硬编码已根除** | 源码 `LOCAL_GATEWAY_ORIGIN` 恒为回环占位 `http://127.0.0.1:3333`；具体 LAN IP 改为**运行时注入**（启动参数 `?devGateway=` 或 `wx.setStorageSync('looma_dev_gateway', ...)`），只在开发者工具本地生效，不进 git |
| ✅ **守卫自动适配** | `USE_LOCAL_GATEWAY` 由「模块加载时是否注入」判定：Jest / 真机 / 提审包无注入 → `false` → 生产源，`config.test.ts` 无需人工改回即全绿；收工不必再手改 `config.ts` |
| 🔴 **距离提审仍缺后台动作** | `api.szbolent.com` 尚未登记为微信 request / uploadFile / downloadFile 合法域名；106 侧 `WECHAT_APPID` / `WECHAT_APP_SECRET` 待配；账号注销 API 未就绪（详见 `SUBMIT_GATES.md`） |
| 🔴 **隐私门实测缺口（新）** | 2026-12-12 真机实测：未授权深链 career/job-detail 与残留 token 均绕过 splash 门、直接打生产源（C-17）；追平鸿蒙 jobfair 后复验，新增岗位页/确认服务页同样绕过（6 页受影响）。这是 saas-terminal「隐私自主可控」的核心缺陷，非后台问题，须前端修 |
| ⏱ 关键路径 | **C-05 域名登记 + C-06 微信登录新源端到端 + C-07 注销 API**（运营 / 后端，周级）+ **C-17 隐私门请求层兜底**（前端）；代码侧 C-01~C-04 / C-09 已完成 |

**一句话**：代码侧已从「写死 IP 的工作区暂态」改成「运行时注入 + 生产源默认」，方向问题闭环；已追平鸿蒙 jobfair 14 故事（13 页，tsc 0 / Jest 150），具备跨端对拍前置能力；但真机实测坐实隐私门存在深链/残留 token 绕过缺口，且追平后从 4 页扩大到 6 页（C-17，前端必修，**对拍前须先修**），其余提审缺口在微信后台与 106 现网。

---

## 二、检查项（逐项：证据 → 负责人 → 验收判据 → 状态）

图例：🔴 P0 阻断提审 · 🟠 P1 驳回高频 · 🟡 P2 提审包 · ✅ 已完成 · 🟨 待办/待裁决

### A 组 · 多端适配与联调纪律（本轮新增）

| ID | 检查项 | 现状证据 | 负责人 | 验收判据 | 状态 |
|---|---|---|---|---|---|
| **C-01** | 源码零 LAN IP，联调地址运行时注入 | `config.ts` 导出 `DEV_GATEWAY_STORAGE_KEY` / `injectedDevGateway()`；`LOCAL_GATEWAY_ORIGIN='http://127.0.0.1:3333'`；`USE_LOCAL_GATEWAY = INJECTED_GATEWAY !== null` | 前端 | `config.test.ts` 扫描 config.ts 源码无 `192.168.x.x` 等四段字面量；注入 storage 后 API_ORIGIN 跟随、清除后回落生产源 | ✅ |
| **C-02** | 真机 / 仿真鸿蒙端走生产源，注入只在开发者工具生效 | 注入键只存在开发者工具本地 storage；真机无该键 → `USE_LOCAL_GATEWAY=false` → `api.szbolent.com` | 前端 + 联调各方 | 真机预览（Saas106）登录走生产源；开发者工具注入后连当次栈主机网关；两者互不污染 | ✅ 代码侧；真机实测待 C-06 |
| **C-03** | 文档不再写死 IP | `TEST-IDENTITY.md` / `NEXT-ROUND` / `FLEET.md` 全改 `<栈主机IP>` 占位 + 注入说明 | 栈主机 | `grep -rn "192\.168\.[0-9]" scripts/local-dev-up/` 只剩历史失效说明，无可用地址 | ✅ |
| **C-04** | 秋招 jobfire 联调可用 | terminal 仿真鸿蒙端 + Saas106 真机两条通路；名册四格不变，不注册 | Dell + 栈主机 | 注入当次网关后整栈 `59/59` + 链路 `31/31` + UI `27/0/3` 复跑绿 | ✅ 联调态；jobfire 专项待排期 |

### B 组 · 提审硬缺口（微信后台 / 现网）

| ID | 检查项 | 现状证据 | 负责人 | 验收判据 | 状态 |
|---|---|---|---|---|---|
| **C-05** | 微信后台登记合法域名 | `SUBMIT_GATES.md`：`api.szbolent.com` 尚未登记为 request / uploadFile / downloadFile 合法域名 | 运营 / jun xia | MP 后台三域名均含 `https://api.szbolent.com`；szbolent.com ICP 备案与证书在有效期内 | 🟨 待办 |
| **C-06** | 106 侧真微信登录端到端 | 2026-11-01 跑通的是海外源 genz.ltd；切 106 后 `WECHAT_APPID` / `WECHAT_APP_SECRET` 是否配进 `.env` 待确认 | 后端 / 栈主机 | 106 `.env` 配真值（非 DEV_MODE）；按 `WECHAT_LOGIN_E2E_2026-11-01.md` 在新源重跑登录端到端通过 | 🟨 待办 |
| **C-07** | 应用内一键账号注销 API | `SUBMIT_GATES.md`：仅 admin `delete_user` + 邮件申请口径 | 后端 | 应用内可自助注销并可验证；服务端真删数据，非只清本地 | 🟨 待办 |
| **C-08** | 服务类目与主体资质 | 求职 / 招聘类目通常需企业主体，部分需《人力资源服务许可证》 | 运营 | MP 后台确认 `wx842b6837e6898789` 主体类型与所选类目一致、资质齐全 | 🟨 待办 |
| **C-09** | 生产包默认态复核 | `config.ts` 无注入 → `USE_LOCAL_GATEWAY=false`、`API_ORIGIN=https://api.szbolent.com` | 前端 | `npx jest config.test` + 全量 143/143 + tsc 0 三绿 | ✅ |

### C 组 · 驳回高频与提审包

| ID | 检查项 | 现状证据 | 负责人 | 验收判据 | 状态 |
|---|---|---|---|---|---|
| **C-10** | 付费关闭口径一致 | `SUBMIT_GATES.md` 方案 2：定价页走本地 CN 静态套餐，下单入口关闭 | 产品 + 前端 | 「本版本不开放付费」全链路一致；提审截图无可点下单入口 | 🟨 待复核 |
| **C-11** | 占位页收敛 | career 3 处「暂未开放」；resume detail/permission/blacklist/templates 已隐藏或提示 | 产品 | 提审路径不含空页 / 死链；审核演示路径逐页走过 | 🟨 待复核 |
| **C-12** | 代码整改 commit / push | 本轮运行时注入 + 文档修正 + 本 checklist 三处改动 | Dell | 两仓 commit 后 0/0，HEAD 同步远端 | 🟨 本轮执行 |
| **C-13** | 内容安全接入 | `msgSecCheck` / `mediaCheckAsync` 全仓 0 命中；AI 问答 / 简历 / 邀请码均 UGC | 后端 | 提审前说明 UGC 审核机制；接微信内容安全或等效方案 | 🟨 待办 |
| **C-14** | 上传链路 :3007 | 上传服务本轮未起，简历解析链路断 | 后端 | :3007 起、uploadFile 合法域名登记、简历解析端到端通 | 🟨 待办 |
| **C-15** | 提审前全量回归（生产态） | 既有 59/59、31/31、27/0/3 全跑在联调态，不能当提审证据 | 前端 + 栈主机 | 无注入生产态 + `api.szbolent.com` 源重跑三套，全绿且日志无 LAN IP | 🟨 待办 |
| **C-16** | `config.ts` 中文 label 乱码 | 整文件 GBK 按 UTF-8 落盘，`git show HEAD` 同样乱 ⇒ 历史遗留；`03-auth-roster.png` 四行 label 显示乱码 | 前端 | 转 UTF-8 无 BOM；身份页中文 label 截图正常；单独一次转码提交 | 🟨 待办 |
| **C-17** | 隐私门深链/残留 token 绕过（saas-terminal 核心） | 2026-12-12 真机实测 `dell-gate-e2e`：首轮 PASS=10/FAIL=8；追平鸿蒙 jobfair 后复验 PASS=12/FAIL=12（34 项）。未授权深链 career→`GET /v1/jobs/list`、job-detail→`GET /v1/jobs/:id`（B/E/F），残留 token+未同意→进 hub（C）；**新增** jobfair 岗位页→`GET /v1/jobs/list`（H）、确认服务页→`GET /v1/resume/online`+`/v1/resume/list`（I）、静态场馆页零请求但导航未被挡（J）。缺口从 4 页扩大到 6 页。详见 `saas-terminal-gate-e2e-2026-12-12.md` | 前端 | 导航前置门 + 请求层统一前置门两层：未授权态零 SaaS 请求，深链与残留 token 均被挡回隐私门；B/C/E/F/H/I 六场景复跑 saas=0，J 落地页为 splash；G 授权对照仍放行 | 🔴 P0 实测缺口（追平后扩大） |

---

## 三、阶段门（按顺序推进）

| 门 | 通过条件 | 卡点归属 |
|---|---|---|
| **G0 多端适配基线** | C-01~C-04 ✅（本轮已达成，待 commit） | 已完成 |
| **G1 生产链路** | C-05 域名登记 + C-06 真微信登录新源 + C-07 注销 API | 运营 / 后端，关键路径 |
| **G2 合规完整** | C-08 类目资质 + C-10 付费口径 + C-11 占位收敛 + C-13 内容安全 + C-14 上传链路 + C-16 乱码 + **C-17 隐私门深链/残留 token 缺口（实测 FAIL，前端必修）** | 产品 / 后端 / 前端 |
| **G3 提审包** | C-09 默认态 + C-12 提交干净 + C-15 生产态全量回归 | 前端，G1/G2 后 |
| **G4 提交审核** | G0~G3 全绿，MP 后台上传体验版走完整流程 | 运营 |

---

## 四、负责人代号

| 代号 | 角色 | 负责面 |
|---|---|---|
| `栈主机` | ServBay 运维 / Jason | CN 106、`api.szbolent.com`、TLS、`:3007`、网关启停 |
| `运营` | jun xia / 产品 | MP 后台域名登记、类目资质、提审材料与版本描述 |
| `后端` | looma / gateway / payment-service | code2session、注销 API、内容审核、上传解析 |
| `前端` | Dell（可 AI 代做） | `config.ts` 运行时注入、守卫、乱码、占位页、提审包 |
| `QA` | 验收 | 全量回归与证据留存 |

状态符号：✅ 已完成 · 🟨 待办/待裁决 · 🔴 阻断。

---

## 五、复跑命令（可直接复制）

```bash
# 代码守卫（应 143/143、config 24/24、tsc 0）
cd C:/Users/dell/WorkBuddy/2026-10-29-08-47-16/planetx-miniprogram
npx jest --runInBand
npx tsc -p packages/miniprogram/tsconfig.json --noEmit

# 生产源健康（只读）
curl -s -w '\nhealth=%{http_code}\n' https://api.szbolent.com/health

# 整栈验收（Base 用生产源，需栈在线）
powershell -ExecutionPolicy Bypass -File \
  C:/Users/dell/WorkBuddy/2026-10-29-08-47-16/zervi-rust/scripts/local-dev-up/verify-stack.ps1 \
  -Base https://api.szbolent.com

# 开发者工具联调注入（当次 IP 由栈主机通报，仓库不写死）
# Console:
wx.setStorageSync('looma_dev_gateway', 'http://<栈主机IP>:3333')
# 重编译；收工清理：
wx.removeStorageSync('looma_dev_gateway')
```

> `verify-stack.ps1` 须用绝对路径或 `$PSScriptRoot`（在 `C:\Users\dell>` 下相对路径会报「实际参数不存在」）；日志为 UTF-16LE，需 `iconv -f UTF-16LE -t UTF-8`。

---

## 六、口径、风险与未决

1. **LAN IP 不是配置、是运行时状态**：`110.119` → `3.96` 的两次返工证明，把机器地址写进仓必然随网段漂移失效。运行时注入让「同一份代码、不同机器、不同网段」都能联调，这是多端适配的正确形态。
2. **注入不等于提审风险**：注入键只在开发者工具本地 storage，真机与提审包无此键，天然走生产源；`config.test.ts` 已钉死模块顶层常量在无注入时冻结为生产源，注入不会污染提审包。
3. **既有绿灯的口径限制**：59/59、31/31、27/0/3 全在联调态取得，是「代码可用」证据，不是「提审可过」证据。提审须按 C-15 在生产态重跑。
4. **v2 结论已作废**：境外主体 / YEDALL / USD 计费 / 个人信息出境那套是 11-13 的裁决，与 12-12 实际方向（境内 CN 106 + 微信提审闸门）冲突，不再作为执行依据；如需重启海外线，另起文档。
5. **生产 `405` 的性质**：`/v1/auth/wechat` GET 405 仅说明路径存在、不接受 GET；POST 在 106 新源未实测，不能推断为「已通」（C-06）。
6. **F 盘备份仓**：仍 `2d465ac`、behind 18，未授权同步；本轮不动。
7. **合规依据**：类目资质、合法域名、账号注销要求以 MP 后台与官方最新规则为准，本文不作法律结论。

---

## 七、变更记录

| 版本 | 时间 | 变更 |
|---|---|---|
| v1 | 2026-11-13 03:18 | 境内主体 + 大陆提审，19 项 C-01~C-19 |
| v2 | 2026-11-13 07:52 | 境外主体小程序 + 海外 Web 双轨，K/M/W 三组 29 项（**已作废**） |
| **v3** | **2026-12-12** | **境内 CN 106 + jobfire 联调 + 提审闸门 + 运行时注入，A/B/C 三组 16 项；根除 LAN IP 硬编码，v1/v2 作废** |
| **v3.1** | **2026-12-12 20:40** | **增 C-17 隐私门实测缺口（jobfire 深链 + 残留 token 绕过，PASS=10/FAIL=8）；新增 `saas-terminal-gate-e2e-2026-12-12.md` 实测报告** |
| **v3.2** | **2026-12-12 21:05** | **追平鸿蒙 jobfair 14 故事（13 页 + 18 契约入口 + 3 处入口接线，tsc 0 / Jest 150）；新增 `jobfair-three-end-alignment-2026-12-12.md` 差距矩阵；C-17 复验确认缺口扩大到 6 页（PASS=12/FAIL=12），对拍前必修** |
