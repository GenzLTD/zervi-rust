# SaaS-terminal 隐私门控实测报告（2026-12-12）· 含 jobfire 秋招场景

| 项 | 内容 |
|---|---|
| 编制 | **Dell 客户端**（联调承揽人格 `…0001`） |
| 目的 | 实测「用户未开启隐私授权时，App 是否真的零 SaaS 请求」——验证 saas-terminal 模型（用户打开隐私权限后才允许连 SaaS）是否成立 |
| 方法 | 微信开发者工具 app service 上下文 monkey-patch `wx.request`，记录全部请求 URL/method；本地 storage 构造三种态；reLaunch 到目标页统计发往 `api.szbolent.com` 的请求 |
| 环境 | 生产源 `https://api.szbolent.com`（looma-backend / f920b96）200；微信开发者工具项目窗口已打开，CLI auto 拉起 9420；`cli islogin=true` |
| 边界 | 只读：不改任何仓库代码、不写云端业务库、不注册账号；脚本结束恢复 storage 快照 |
| 产物 | `dell-gate-e2e-20261212.js`（v3：新增 H/I/J jobfair 场景）、`dell-gate-e2e-result-20261212.json`、`dell-gate-e2e-report-20261212.md`、`dell-gate-e2e-20261212-run5.log` / `-run-jobfair.log`（均在 Dell 会话工作区） |
| 复验 | **2026-12-12 晚追平鸿蒙 jobfair 后复跑**：PASS=12 / FAIL=12 / INFO=10（34 项），新增 H/I/J 证明缺口**扩大到新页面**，见 §2.1 |

---

## 一、结论（先行）

**门控成立但不完整：隐私门只在 splash 入口生效，深链与残留 token 可绕过，未授权态仍会打生产源。**

- 首轮实测 **PASS=10 / FAIL=8 / INFO=7**（25 项）；追平鸿蒙 jobfair 后复验 **PASS=12 / FAIL=12 / INFO=10**（34 项）。
- ✅ **成立**：从 splash 冷启动（A）确实零 SaaS 请求、停在隐私门；已授权态（G）正常放行——门是两态总闸，不是永久断网。
- 🔴 **缺口**：B / C / E / F 四个未授权态场景全部触达 `api.szbolent.com`，其中 **E/F 正是 jobfire 秋招岗位链路**，与「隐私自主可控」诉求直接冲突。
- 🔴 **追平后扩大（复验）**：新增 jobfair 岗位页（H）未授权深链发 `GET /v1/jobs/list`，确认服务页（I）发 `GET /v1/resume/online` + `GET /v1/resume/list`；静态场馆页（J）零请求但导航未被门拦住。**能力补齐使绕过面从 4 页扩到 6 页**，C-17 优先级不降反升。
- 这些是**实测坐实**的请求，不是静态推断；每一条都有 `wx.request` 拦截日志 URL 佐证。

---

## 二、逐场景结果

| 场景 | 状态 | storage 态 | 落地页 | SaaS 请求 | 证据 URL |
|---|---|---|---|---|---|
| A 未授权冷启动 | ✅ PASS | 无 token / 无隐私 / 无年龄 | `pages/splash/index` | **0** | (无) |
| B 未授权深链详情 | 🔴 FAIL | 无 token / 无隐私 / 无年龄 | `pages/job-detail/index`（绕过门） | **1** | `GET /v1/jobs/nanyue-20261212-3409` |
| C 残留 token + 未同意 | 🔴 FAIL | 有 token / 无隐私 / 无年龄 | `pages/hub/index`（绕过门） | **3** | `GET /v1/game/fleet/mine`、`GET /v1/game/profile`、`GET /v1/auth/profile` |
| D 撤回授权 legal 页 | ✅ PASS | 全清 | `pages/legal/index` | — | legal 页可达；revoke 失败被吞属静态证据 |
| **E jobfire 岗位列表** | 🔴 FAIL | 无 token / 无隐私 / 无年龄 | `pages/career/index`（绕过门） | **1** | `GET /v1/jobs/list` |
| **F jobfire 秋招详情** | 🔴 FAIL | 无 token / 无隐私 / 无年龄 | `pages/job-detail/index`（绕过门） | **1** | `GET /v1/jobs/nanyue-med-20` |
| G 已授权对照 | ✅ PASS | 无 token / 隐私=1 / 年龄=1 | `pages/job-detail/index` | 1（应放行） | `GET /v1/jobs/nanyue-med-20` |

> 说明：B/F 深链的岗位 id（`nanyue-*`）是带 `boothNo`/`attendance` 的秋招岗位形态（本地 docker 3410 条旧 id）；云端 106 现仅返回 `source`/`url`，新端点尚未上 106，但门控实测关注的是「是否发请求」，与库内是否有数据无关。

### 2.1 追平鸿蒙 jobfair 后复验（H/I/J，2026-12-12 晚）

| 场景 | 状态 | storage 态 | 落地页 | SaaS 请求 | 证据 URL |
|---|---|---|---|---|---|
| **H jobfair 岗位列表** | 🔴 FAIL | 无 token / 无隐私 / 无年龄 | `pages/jobfair/jobs/index`（绕过门） | **1** | `GET /v1/jobs/list?keyword=&attendance=&page=1&page_size=20` |
| **I jobfair 确认服务** | 🔴 FAIL | 无 token / 无隐私 / 无年龄 | `pages/jobfair/confirm-service/index`（绕过门） | **2** | `GET /v1/resume/online`、`GET /v1/resume/list` |
| **J jobfair 场馆静态** | ⚠️ 部分 | 无 token / 无隐私 / 无年龄 | `pages/jobfair/venue/index`（绕过门） | **0** | (无——纯静态页天然无网络) |

**判读**：

- H/I 是**新增的绕过面**：补齐鸿蒙能力后，`jobs.onLoad → loadPage()` 与 `confirm-service.onLoad → checkSources()` 都在隐私门外无条件发请求。这说明「追平能力」本身会放大 C-17，必须在 C-17 修复后再做跨端对拍，否则对拍数据本身就是在未授权态下取到的。
- J 证明**门控缺口不止是网络层**：即使页面不发请求，导航也不经 splash 门——用户可在未同意隐私时直接停留在功能页。修复口径需同时覆盖「导航前置拦截」与「请求层前置门」两层。
- **C 场景复验差异**：首轮 C 为 3 个 SaaS 请求，复验轮为 0 个但落地页仍是 `pages/hub/index`。差异原因是复验轮注入的是 fake token（无有效会话），故请求未实际发出；**「残留 token 可绕过 splash 导航到 hub」的结论两轮一致**，不应因本轮零请求而降级。

---

## 三、根因（实测 + 静态互证）

隐私门目前是**页面级**（只在 splash 的 `onLoad` 判断），不是**全局请求级/启动级**：

| 位置 | 行为 | 证据 |
|---|---|---|
| `pages/splash/index.ts` | `onLoad` 在无隐私/年龄同意时 `showPrivacyGate=true` 并 `return` | ✅ A 场景证明此门有效 |
| `pages/career/index.ts` | `onShow` 无条件 `this.loadJobs()` → `careerApi.jobs()` → `GET /v1/jobs/list` | E 场景实测命中 |
| `pages/job-detail/index.ts` | `onLoad` 无条件 `loadDetail()` → `careerApi.jobDetail(id)` → `GET /v1/jobs/:id` | B/F 场景实测命中 |
| `pages/hub/index.ts` | `onShow` 无条件 `app.loadProfile()` → 3 个 profile 请求 | C 场景实测命中 |
| `pages/jobfair/jobs/index.ts` | `onLoad` 无条件 `reload()` → `jobfairApi.jobs()` → `GET /v1/jobs/list` | H 场景实测命中（追平后新增） |
| `pages/jobfair/confirm-service/index.ts` | `onLoad` 无条件 `checkSources()` → `resume/online` + `resume/list` | I 场景实测命中（追平后新增） |
| `pages/jobfair/venue/index.ts` | 纯静态页，无网络读路径 | J 场景零请求；但导航仍绕过门 |
| `app.ts onLaunch` | 有 `looma_token` 即 `store.set` 恢复 session，**不查隐私门** | C 场景残留 token 直接进 hub |

**结论**：splash 门只挡住「从 splash 正常进入」的路径。深链直接 reLaunch 到任意业务页，或本地残留有效 token 时，页面生命周期函数会先于/绕过门发出 SaaS 请求。

---

## 四、建议修法（未实施，待裁决）

按 saas-terminal 模型，隐私授权应是**两态总闸**，需在请求发出前统一拦截，而非依赖单个页面：

1. **请求层兜底**（最直接）：在 `utils/api.ts` 的 `createMiniApiClient` 外层加统一前置检查——未同意隐私/年龄时，对任何指向 `api.szbolent.com` 的业务请求直接 reject（放行 consent/revoke 与登录必要请求，具体白名单待定）。这样无论从哪个页面进入都不会漏。
2. **启动层拦截**：`app.ts onLaunch` 恢复 token 前先查隐私门；残留 token + 未同意时先清 session 或强制回 splash。
3. **页面生命周期补门**：`career.onShow` / `job-detail.onLoad` / `hub.onShow` 在发请求前 `if (!consentOk) return`（ defence in depth，与 1 叠加）。
4. **撤回链路**：`legal/index.ts` 的 `complianceApi.revoke()` 失败不应 `catch{/*ignore*/}` 后仍本地清理——否则服务端授权残留，本地却显示已撤回；需明确失败态提示并保留重试。

> 具体白名单（哪些请求算「必要」可豁免）涉及产品口径，不由本报告擅自决定。

---

## 五、判定口径与复跑

- **PASS（saas=0）**：未授权态零 SaaS 业务请求，门成立。
- **FAIL（saas>0）**：未授权即触达生产源，属隐私自主可控缺口。
- **G 对照**：授权态应放行；若授权态也零请求，说明门实现有别的 bug。

复跑（Dell 会话工作区，需开发者工具项目窗口已打开）：

```bash
cd C:/Users/dell/WorkBuddy/2026-11-11-22-36-17
node dell-gate-e2e-20261212.js
```

前置：微信开发者工具以项目开发者登录、项目 `packages/miniprogram` 窗口打开并编译完成、服务端口 On。脚本自带 CLI auto 拉起 9420 与就绪重试。

---

## 六、边界与未决

1. 本轮 **未改任何仓库代码、未写云端业务库、未 commit/push**；仅实测 + 落本报告。
2. 撤回授权后服务端 `revoke` 是否真的清掉授权，需栈主机服务端日志确认，本报告只给静态证据（`catch{/*ignore*/}`）。
3. 本报告的 4 个缺口是**真机开发者工具**实测结果；提审包/真机（无注入键）行为应一致，但需在 C-15 生产态回归中再确认一次。
4. jobfire 业务代码适配（岗位列表/收藏/投递/boothNo 字段等）仍是小程序端缺口，本报告只测门控，不代表 jobfire 工作流已就绪。
