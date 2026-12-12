# jobfair 本地适配基线（后端发版前）

- 时间：2026-12-12（GMT+8）
- 范围：招聘会（jobfair）17 条 REST 契约在「106 未部署」阶段的本地适配与实测
- 结论：**小程序端已能在本地对准同一份契约跑通 15 个页面（19 项断言全绿）**；本轮实测发现并修掉 **4 处跨端字段漂移 + 1 处页面逻辑缺陷**
- 产物：`zervi-rust/scripts/jobfair-mock/server.js`、Dell 工作区 `jobfair-local-adapt-20261212/`（截图 + result.json + report.md）

> 部署节奏：按项目口径，106 生产源在本地适配测试通过后才启动部署。本文即「本地适配通过」的可复核证据，不是 106 已就绪的声明。

---

## 一、契约权威源

| 项 | 位置 |
|---|---|
| 数据模型（字段形状） | `PlanetX-harmony/entry/src/main/ets/common/JobFairModels.ets` |
| 端点常量（17 条） | `PlanetX-harmony/entry/src/main/ets/shared-core/api/endpoints.ts` |
| 故事与验收 | `PlanetX-harmony/spec/jobfair-ui-alignment/{spec,tasks,plan}.md` |
| 小程序落点 | `planetx-miniprogram/packages/miniprogram/utils/api.ts`（`jobfairApi`） |
| 小程序适配层 | `planetx-miniprogram/packages/miniprogram/utils/jobfair-wire.ts` |

**纪律**：鸿蒙端字段名是 wire 基线。小程序内部可用短名，但读/写都必须在 `jobfair-wire.ts` 归一，不得让页面直接吃鸿蒙字段、也不得让 PUT 把内部键写到后端。

---

## 二、17 条契约与本地 mock 覆盖

| # | 方法与路径 | 关键响应形状 | mock |
|---|---|---|---|
| 1 | `POST /v1/auth/sms/send-code` | `{ok, ttl}` | ✅ |
| 2 | `POST /v1/auth/sms/login` | `{access_token, user}` | ✅ |
| 3 | `GET /v1/jobs/list` | `{jobs[], counts{online_offline,online_only}, total, page, size, has_more}` | ✅ 12 条 |
| 4 | `GET /v1/jobs/:id` | 岗位 + `description` | ✅ |
| 5 | `GET /v1/companies` | `{companies[], counts, total, page, size}` | ✅ 6 家 |
| 6 | `GET /v1/companies/:id/jobs` | 同 jobs/list | ✅ |
| 7 | `POST /v1/favorites` | `{favorited}`（幂等切换） | ✅ |
| 8 | `GET /v1/favorites` | `{favorites[], total}` | ✅ |
| 9 | `POST /v1/application` | `{already_exists}` | ✅ |
| 10 | `GET /v1/resume/online` | `{doc, lastSavedAt}` | ✅ |
| 11 | `PUT /v1/resume/online` | `{ok, lastSavedAt}` | ✅ 内存持久 |
| 12 | `POST /v1/resume/score` | `{score, dimensions[], suggestions[]}` | ✅ |
| 13 | `POST /v1/resume/improve` | `{text}` | ✅ |
| 14 | `GET /v1/resume/list` | `{resumes[]}` | ✅ 2 份 |
| 15 | `GET /v1/appointments/sessions` | `{sessions[]}` | ✅ 3 场 |
| 16 | `POST /v1/appointments` | `{record}` | ✅ 扣减 remaining |
| 17 | `GET /v1/appointments/mine` | `{record}` / `{record:null}` | ✅ |
| 18 | `GET /v1/service-records` | `{records[]}` | ✅ 3 条 |
| 19 | `POST /v1/feedback` | `{ok,id}` | ✅ |
| 20 | `POST /v1/ask` | `{answer}` | ✅ |

（表内 20 行 = 17 条 jobfair 契约 + 复用的 application / ask / resume/improve，便于一次性打通链路。）

另有 `POST /__reset`：清收藏/投递/预约，供反复实测拿干净初态，不动在线简历。

---

## 三、怎么跑

```bash
# 1) 起 mock（零依赖，默认 127.0.0.1:3399）
node zervi-rust/scripts/jobfair-mock/server.js

# 2) 起自动化（需开发者工具已打开项目）
node ../../.workbuddy/ui-e2e-tools/auto-<port>.js   # 或 cli.bat auto --project <mp> --auto-port <port>

# 3) 跑适配验证
WS=ws://127.0.0.1:9423 node jobfair-local-adapt-20261212-v2.js
```

两种把请求指到 mock 的方式：

| 方式 | 做法 | 代价 |
|---|---|---|
| 运行时网关注入（正式口径） | Console `wx.setStorageSync('looma_dev_gateway','http://127.0.0.1:3399')` | **需重新编译**（`config.ts` 模块加载时求值一次） |
| 请求原点改写（本轮实测用） | automation 内替换 `wx.request`，把 origin 换成 mock | 无需重编译；仅本次会话有效，结束还原 |

两者都不改仓库配置、不写死 IP。本轮用第二种，因为自动化无法触发重新编译。

---

## 四、实测结果（2026-12-12，19/19 PASS）

| 场景 | 断言 | 结果 |
|---|---|---|
| A 岗位列表 | `.job`×12，企业名「南粤医疗科技」 | PASS |
| B 仅线上筛选 | `.job`×4，标签含「仅线上」 | PASS |
| C 企业→岗位联动 | `.job`×3，同企业 | PASS |
| D 参会企业 | `.company`×6，含「展位 A-12 · 3 个岗位」 | PASS |
| E 在线简历回显 | `.block`×4（工作/项目/教育/证书） | PASS |
| F 附件简历 | `.file`×2，「陈嘉禾-前端-2026.pdf」 | PASS |
| G 确认服务（展开抽屉） | 「2 份附件简历」 | PASS |
| H 参会预约 | `.session`×3，「1 号馆 主会场 2026-12-20 09:00-12:00」 | PASS |
| I 我的收藏 | `.row`×1「前端工程师」 | PASS |
| J 服务记录 | `.row`×3「在线简历评分 82 分」 | PASS |
| K–O 静态页 | 评分/短信登录/反馈/场馆/政策 容器均渲染 | PASS |

每项都用 DOM 断言（元素数量 + 真实文案），不是「页面没崩」就算过。原因：该 IDE 版本 `Page.getData` 返回空、`getCurrentPages()` 在 automation 上下文只给 `__webviewId__`，元素断言反而更硬。

---

## 五、本轮实测发现并修复的问题

### 1）四处在 wire 层的字段漂移（后端若照鸿蒙契约发版，小程序会白屏/错值）

| 位置 | 鸿蒙 wire | 小程序内部（修前） | 修后 |
|---|---|---|---|
| 岗位条目 | `companyName` / `companyId` | `company` | `adaptJfJob` 归一 |
| 在线简历 | `basics` / `summary` / `workExperiences` / `projectExperiences` / `educations` / `certificates`，`birthYear` | `basic` / `self_intro` / `work` / `project` / `education` / `honors`，`birth_year` | `adaptOnlineResumeDoc` 读归一、`toWireOnlineResumeDoc` 写回鸿蒙形状 |
| 附件简历 | `fileName` / `parseStatus` / `uploadedAt` | `filename` / `status` / `dateLabel` | `adaptAttachment` |
| 预约记录 / 场次 | `sessionLabel` / `submittedAt`；`venue`+`date`+`timeSlot` | `session_label`；整段退化显示 `s-1` | `adaptAppointmentRecord`、`adaptAppointmentSession`（合成 `label`） |

修前实测证据：附件页显示「未命名简历」、预约场次显示「s-1」、岗位企业名可能为空。

### 2）一处页面逻辑缺陷（与后端无关）

`pages/jobfair/appointment/index.ts` 原写法 `const record = res && (res.record || res) || null`：当响应是 `{record: null}` 时把**整个响应体**当成预约记录，于是「已预约 · 场次待定」卡片盖住了报名表单，用户无法报名。已改为只认 `res.record`，并校验 `session_label/sessionLabel/id` 任一存在。

> 这条只有真跑才能发现——离线静态检查看不出来，属于本轮实测的直接收益。

### 3）守卫测试

`utils/__tests__/jobfair-contract.test.ts` 从 12 条增到 **16 条**：新增附件/预约记录/场次的归一断言，以及「预约页不得把空响应当记录」的源码防回退断言。

---

## 六、后端落地 checklist（106 实现时照此对齐）

- [ ] 岗位列表返回 `companyName`/`companyId`/`boothNo`/`attendance`/`favorite`/`applied`，并返回 `counts`（按 **全量** 统计，不受筛选影响）
- [ ] `page_size` 为唯一分页参数（106 现状忽略 `size`，只认 `page_size=50` 这一档，需一并收口）
- [ ] 在线简历 PUT 收 `{doc:{basics,summary,workExperiences,projectExperiences,educations,certificates}}`，GET 回 `{doc,lastSavedAt}`
- [ ] 附件列表返回 `fileName/fileType/fileSize/parseStatus/uploadedAt`
- [ ] `appointments/mine` 无预约时返回 `{record: null}`（**不要返回 `{}`**，否则客户端旧兜底会误判）
- [ ] 场次返回 `venue/date/timeSlot/capacity/remaining/deadline/status`
- [ ] 收藏 POST 幂等切换，返回 `{favorited}`
- [ ] 评分/润色走 60s 超时档，失败要有可区分的错误码（客户端按 404/405 判「未就绪」降级）

---

## 七、边界与后续

- **本轮不碰隐私门**：C-17（深链/残留 token 绕过 splash）仍是 P0 未修，jobfair 新页同样在绕过面内（见 `saas-terminal-gate-e2e-2026-12-12.md` 的 H/I/J）。本地适配只验证「有数据时页面正确」，不等于合规。
- mock 只在内存，无鉴权、无持久化，**不可当预发环境**。
- 106 部署后，同一套脚本把 `MOCK` 换成 106 域名即可做一次「契约回归」；届时差异应只剩业务数据。
- 鸿蒙端可直接复用本 mock 做同样的本地适配，形成三端同源对拍。
