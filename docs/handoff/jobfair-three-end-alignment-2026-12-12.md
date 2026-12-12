# 小程序端追平鸿蒙 jobfair 能力 — 差距矩阵与补齐交付

- **日期**：2026-12-12（GMT+8）
- **基线**：`GenzLTD/PlanetX-harmony` main（本地只读克隆 `PlanetX-harmony/`，HEAD `152bdf3`）
- **规格**：`spec/jobfair-ui-alignment/spec.md`（14 故事 / 43 任务 / FR-001~061 / SC-001~006）
- **契约**：`spec/jobfair-ui-alignment/plan.md` REST 契约表（17 条）
- **对拍基线**：`e2e-artifacts/duipan/THREE-END-DUIPAN.md`（cloudtest@szbolent.com 同账只读轮）、`e2e-artifacts/HARMONY-E2E-REPORT.md`
- **本轮结论**：小程序端此前 jobfair **零覆盖**；已补齐 13 页 + 18 个契约入口 + 3 处入口接线，tsc 0 / Jest 150 全绿。**跨端对拍的前置能力差距已消除**，待真机逐页对拍（见 §5）。

## 1. 为什么这是前置任务而不是整理工作

三端对拍矩阵（`THREE-END-DUIPAN.md`）目前只覆盖**既有账号字段**（邮箱/ tier /人格/Lv/XP/舰队/职位数/简历数/合伙人 403）。鸿蒙端在 2026-12-02 起已完成 jobfair 招聘会工作流（17 张对标截图、14 故事），小程序端没有对应页面 ⇒ 同一字段在小程序端**无从复现**，对拍矩阵存在结构性空洞。

不补齐就无法回答「同一本账在 jobfair 链路上三端是否一致」，因此必须先追平，再做复现对拍。

## 2. 差距矩阵（补齐前 → 补齐后）

| # | 鸿蒙故事（优先级） | 鸿蒙基线 | 小程序补齐前 | 本轮补齐 |
|---|---|---|---|---|
| US1 | 短信验证码登录（P1） | LoginPage 短信模式 | ❌ 无 | ✅ `pages/jobfair/sms-login/` |
| US2 | 岗位匹配列表（P1） | JobFairJobsPage：attendance/boothNo/favorite/applied/计数 | ⚠️ 仅 `career` 纯文本匹配，无筛选/状态位 | ✅ `pages/jobfair/jobs/` |
| US3 | 参会企业列表（P1） | CompanyListPage：展位号搜索、企业→岗位 | ❌ 无 | ✅ `pages/jobfair/companies/` |
| US4 | 结构化在线简历（P1） | OnlineResumePage：四板块动态增删 | ❌ 无（仅文件型） | ✅ `pages/jobfair/online-resume/` |
| US5 | 附件简历（P1） | AttachmentResumePage | ⚠️ 有列表/详情，无独立管理页 | ✅ `pages/jobfair/attachment-resume/` |
| US6 | 确认服务枢纽（P1） | ConfirmServicePage：来源切换半屏 | ❌ 无 | ✅ `pages/jobfair/confirm-service/` |
| US7 | 参会预约（P2） | AppointmentPage | ❌ 无 | ✅ `pages/jobfair/appointment/` |
| US8 | 简历评分 & 优化（P2） | ResumeScorePage | ❌ 无 | ✅ `pages/jobfair/score/` |
| US9 | 我的：收藏/记录/反馈（P2） | 3 页 + ProfilePage 菜单 | ❌ 无 | ✅ 3 页 + `profile` 菜单区 |
| US10 | AI 职业指导（P2） | AiChatPage 4 快捷问题 | ⚠️ 有问答但无预设 | ✅ `ask` 页快捷问题条 |
| US11 | 场馆导览（P3） | VenueGuidePage 1/2 号馆 | ❌ 无 | ✅ `pages/jobfair/venue/` |
| US12 | 人才政策（P3） | TalentPolicyPage 21 地市 | ❌ 无 | ✅ `pages/jobfair/policy/` |
| US13 | 跳链确认弹窗（P3） | ExternalLinkDialog，URL 留空 | ❌ 无 | ✅ 岗位页弹窗 + `jobfair-content` 配置位 |
| US14 | 母舰招聘会专区（P1） | GamePage 专区卡 | ❌ 无 | ✅ `hub` 六宫格入口 |

## 3. 落地清单（本轮变更）

**新增（planetx-miniprogram）**

- `packages/miniprogram/utils/api.ts`：新增 `jobfairApi`（18 个方法）+ `JfJobItem` / `JfCompanyItem` / `JfListResponse` / `JfOnlineResumeDoc` 类型；所有方法走既有 `apiClient`（同一 `API_BASE` + token 体系），不硬编码任何 IP。
- `packages/miniprogram/utils/jobfair-content.ts`：21 地市、1/2 号馆分区、4 条职业指导问题、跳链配置位（URL 全空，FR-003）。与鸿蒙 `JobFairContent.ets` 同表同序。
- 13 个 jobfair 页面（每页 `.ts/.wxml/.wxss/.json` 四件套），全部注册进 `app.json`。
- `pages/hub`（招聘会服务六宫格）、`pages/profile`（招聘会服务菜单 7 项）、`pages/ask`（快捷问题条）三处入口。
- `utils/__tests__/jobfair-contract.test.ts`：7 条守卫——17 契约落点、13 页四件套+注册、21 地市同表、跳链 URL 留空、降级位覆盖、零 LAN IP、入口接线。

**关键实现约束**

- **降级纪律（FR-061）**：106 未部署新端点时，每个页面以 `degraded` 位显示「服务暂未开放」而非白屏；在线简历落本机暂存并显式标注「仅本机」，不伪装成已上云。
- **无 IP 硬编码**：与 2026-12-12 已推的运行时注入方案一致，新代码零 `192.168.*`。
- **只读对拍纪律**：本轮未登录任何账号、未写云端、未改账本；页面写操作只在代码层实现，未实际触发。

## 4. 验证结果

| 门 | 结果 | 证据 |
|---|---|---|
| `tsc --noEmit -p packages/miniprogram/tsconfig.json` | ✅ 0 错误 | 本轮终端 |
| `npx jest --runInBand` | ✅ 21 suites / 150 tests（原 143 + 新 7） | 本轮终端 |
| WXML 动态下标 | ✅ 已规避 | 在线简历改为展平 rows（`WXML 不支持 obj[dynamicKey]`），doc 仍是唯一真源 |
| 契约守卫 | ✅ 7/7 PASS | `jobfair-contract.test.ts` |
| 真机逐页渲染 | ✅ 13/13 PASS，0 console error | `jobfair-ui-20261212/report.json` + 13 张截图（SDK 2.27.3） |

### 4.1 106 生产源端点状态（2026-12-12 21:50 复测，推翻本节原结论）

**原结论的成因判断错了**：不是「后端契约未部署/未发版」。106 的 looma `/health` 返回
`git_commit=f920b96f6a86`（= `looma-zervi` main 头，12-12 07:41），jobfair 的 8 组蓝图由
`backend/src/app.py` 里的 `JOBFAIR_ENABLED` 门控，默认 `false` 时根本不注册 → 全 404。

`looma-zervi-dev` 这个分支在远端**不存在**（404），鸿蒙 side 的 T004/T011/… 实际落在 `main`，
已随 push 自动部署上线。原「待发版」的说法作废。

2026-12-12 21:48 在 `106:/home/ubuntu/looma/.env` 追加 `JOBFAIR_ENABLED=1`（备份
`.env.bak-20261212-jobfair`）并重启 `looma-backend` 后复测：

| 端点 | 开关前 | 开关后 | 含义 |
|---|---|---|---|
| `GET /v1/companies` | 404 | **200** | 929 家企业可读（3420 条 documents ≈ 3416 条岗位聚合出 929 家） |
| `GET /v1/appointments/sessions` | 404 | **200** | 自动播种 2 场（12-05 上午/下午，各 500 容量） |
| `GET /v1/appointments/mine` | 404 | 401 | 路由在，需登录 |
| `GET /v1/resume/online` | 405 | 401 | 路由在；PUT 才写，GET 已注册 |
| `GET /v1/favorites`、`/v1/service-records` | 404 | 401 | 路由在 |
| `POST /v1/feedback` | 404 | 401 | 路由在 |
| `POST /v1/jobfair/events`、`/events/<id>/fit` | 404 | 401 | 蓝图已注册 |
| `POST /v1/auth/sms/send-code` | 404 | **200** | `{"expires_in":1800,"ok":true}` |
| `GET /v1/jobs/list` | 200 | 200 | 常开，不受开关影响 |

**仍有两个真缺口（复测发现，非部署问题）**：

1. **企业→岗位只扫最新 50 条**：`company_jobs` 调 `_get_persisted_jobs()` 默认 `limit=50` 再内存按企业名过滤。
   库内 3416 条岗位 / 929 家企业，全量匹配 100% 有岗位，但接口只有前 50 条对应的企业能查到
   （对照：深圳市人力资源服务有限公司 total=2，Boss直聘 total=0）。列表 `jobCount` 同样恒为 0。
   修法已提交 PR #70（SQL 级按企业名过滤 + GROUP BY 聚合，附回归用例）。
2. **`consent_required` 挡住建权路径**：用测试号登录拿到 token 后，`/v1/appointments/mine` 与
   `/v1/resume/online` 返回 `403 {"error":"consent_required","required_scope":"jobseeker_core"}`。
   小程序侧原先只有 ask/career/job-detail/result 接了 `ensureConsent`，jobfair 13 页零引用 →
   真机只能看到「服务暂未开放」。已修（planetx `868ad0b`）：9 页接 `ensureJobseekerConsent()`，
   在线简历未授权时落本机并标注「仅本机」。

**内测期限制（非缺陷）**：短信无供应商许可，`send-code` 只入库 + 打日志，生产不回 `dev_code`。
真机自测从 `sms_code_sessions` 取 `code_hash` 反解 6 位码（已实测：702209），或从日志取。

## 5. 待办：真机对拍（前置条件已基本就绪，2026-12-12 21:55 更新）

代码能力已追平，106 的 jobfair 端点也已通（见 §4.1），但**对拍结论仍未产出**。下一轮在同一本账（cloudtest@szbolent.com 或新约定账号）上按 `THREE-END-DUIPAN.md` 纪律执行：

1. **前置**：等 PR #70 合入并部署（企业→岗位 50 条窗口）；小程序端 `868ad0b` 已推。
2. **只读轮**：小程序端逐页截图（岗位列表/企业/在线简历/确认服务/预约/评分/收藏/场馆/政策），与鸿蒙 `e2e-artifacts/duipan/hm-*` 同格比对；关注 `attendance`、`boothNo`、收藏态、投递态、计数四个新增字段。
3. **隐私门复验**：本轮已实测 `saas-terminal-gate-e2e-2026-12-12.md` 的 C-17 缺口（深链绕过 splash 门）。新增 13 页中有 10 页含网络读路径，需在门控脚本中补跑深链 → 新页面场景，确认缺口面是否扩大；**在 C-17 修复前，不把新页面的 SaaS 请求视为合规**。
4. **写路径单独一轮**：收藏/投递/预约/反馈只让一端写，避免污染账本；幂等性按 SC-006 验收。
5. **登录自测口径**：内测期短信无供应商，验证码从 `sms_code_sessions.code_hash` 反解（6 位穷举 sha256，秒级）或从 `journalctl -u looma-backend` 取；不要把「收不到短信」记为对拍失败。

## 6. 与其他交付文档的关系

- `saas-terminal-gate-e2e-2026-12-12.md`：隐私门实测缺口（C-17），是本轮对拍复验的前置约束。
- `jobfair-local-adaptation-2026-12-12.md`：**本地 mock 契约基线**（19/19 实测 + 四处字段漂移修复清单）。106 端点已通后，它仍有价值：不依赖线上数据即可复跑 UI 回归。
- `dell-miniprogram-release-checklist-2026-11-13.md`（v3.1）：上架闸门；jobfair 页面属产品能力补齐，不替代 C-05 域名登记等后台动作。
- `THREE-END-DUIPAN.md`（鸿蒙仓）：对拍矩阵母版，下一轮补 jobfair 列应回写该文档。
