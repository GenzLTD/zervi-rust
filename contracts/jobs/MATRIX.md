# 匹配能力契约矩阵（MATRIX）

> P0 契约补录产物（2026-12-13）。对拍测试的判据真源：runner（L2）与参数化套件（L1）以本表判定
> 「可比 / 只比结构 / 不可比 / 单端独有」，不要按端点字面路径对打。
>
> 契约文件真源：`library_match.v1.json`（Rust 库内匹配）、`jd_match.v1.json`（Rust JD 匹配）、
> `saas_match.v1.json`（Python SaaS 匹配）、`fair_match.v1.json`（SaaS 招聘会撮合推荐，目标态）、
> `resume_identity.v1.json`（简历 external_id 稳定引用与幂等入库，P1 决议 A 落地）。
> 本表是五者的能力视图 + 跨后端裁决表。

## 一、横切事实（先读这个）

| 维度 | zervi-rust（终端机后端，pg） | looma-zervi（SaaS，sqlite/云端） | 对拍裁决 |
|---|---|---|---|
| 错误信封 | `{error, message}`（LoomaError） | `{error, message}`（jsonify） | **精确可比** |
| 配额 | consume_daily，无 boost，超限 429 `quota_exceeded` | consume_with_boost，超限 429 `quota_exceeded` + `upgrade` | 状态码可比；Python 多 upgrade 字段（只比 error 码） |
| resume_id 域 | documents.id = **i64 数字串**（pg BIGSERIAL），`parse::<i64>` 失败即 400 | documents.id = **UUID 字符串**，按 `metadata.user_id` 归属校验 | **不同域，不可互传**；稳定引用统一走 `external_id`（`resume_identity.v1.json`：sha256(owner+markdown)，同后端幂等，跨后端仍各自重传）。对拍场景各自上传、各取各 id，报告做 id 归一化 |
| 鉴权 | resolve_principal（AuthMode Optional/Required；本地 ZERVI_DEV_AUTH=1） | @optional_auth / @require_login（JWT） | 语义可比（401 信封一致） |
| consent | require_consent（resume-service 侧） | @require_consent("jobseeker_core")（match/upload） | 403 consent_required 语义可比 |
| LLM | 本机 Ollama 优先（未脱敏简历不出网），X1/DeepSeek 兜底 | DeepSeek（云端）+ Tatha 多维 pipeline | **输出非确定性，文本不可比** |

## 二、能力矩阵

| # | 能力 | zervi-rust | looma-zervi SaaS | 对拍可比性 |
|---|---|---|---|---|
| C1 | 库内匹配（简历→职位库） | `POST /v1/jobs/match` `{resume_text≥20}` → `{matches:[{job_id,title,company,score:0..1,reasons,gaps}], total_evaluated, match_status}`；缺 resume_text **422**（在扣配额前，不烧配额） | 同路径 `{resume_text\|resume_id, job_id?\|job_description?, scene?}` → `{matches:[{scores:{overall:0..100,fit_bullets,gap_analysis,improvement_plan},…}], total_evaluated}`；两参全空 **400** | **同路径不同体**。可比：状态码/信封/total_evaluated 自洽性。只比结构：matches 数组（job_id 可解析）。**分数不可比**（0..1 词面 vs 0..100 多维），×100 也不解决语义差 |
| C2 | JD ↔ 指定简历匹配 | `POST /v1/jobs/jd-match`（同步 provisional + 后台 refine）+ `GET /v1/jobs/jd-match/:match_id`（轮询 pending\|partial\|processed）→ `jd_match.v1.json` | **无**（405/404）。等价能力 = C1 + `job_description` | 机制不同（异步轮询 vs 同步）。对拍按**能力等价**走：两端各调各的机制，比最终 match_status/score 域结构 |
| C3 | 深度匹配（钱多事少离家近） | `POST /v1/jobs/jd-deep-match`（QCC + X1 三维 money/ease/distance 0..1\|-1） | **无** | 单端独有，不对拍；鸿蒙入口保持隐藏直至 SaaS 补齐 |
| C4 | JD 解析 | `POST /v1/jobs/parse` `{text}` → `{parsed}` 规则 sketch，**不入库** | 同路径，解析后**入库 job pool** | 响应结构可比；**写副作用不同**——云端对拍只跑只读链路或用后清理 |
| C5 | 投递 | `POST /v1/application` `{resume_id, job_id, enterprise_id?, source?}` → 201/200 `already_exists` | 同形状（resume_id 为 UUID）→ 201/200 `already_exists`（`_job_exists` 修后 ownerless 岗位 404→201） | **语义对齐可比**（id 域除外）：状态码 + already_exists 布尔 |
| C6 | 简历 thin-ingest | `POST /v1/resume/ingest` `{markdown, filename?, extracted?}` → `{resume_id(数字串), status}`（sha256 幂等） | 同路径同形状（DemoPeter thin-ingest）→ `{resume_id(UUID), status}` | **形状对齐**（两端有意对过）；id 域不同；幂等性各自断言 |
| C7 | 招聘会现场优先 | 无 scene 概念 | `scene=jobfair`（JOBFAIR_ENABLED 门控）+ QCC 甄别重排 | 单端独有；对拍不跑 |
| C8 | 简历文件上传（multipart） | `POST /v1/resume/upload`（multipart，走 Ollama 脱敏/提取） | `POST /v1/resume/upload`（multipart → LLM 提取） | 大链路两端皆有，请求相同；**响应 extracted 结构需 P2 实测补录**，LLM 字段只比结构 |
| C9 | 招聘会撮合推荐（全库 ranked） | **无**（本地撮合由 C1 词面匹配承担） | `POST /v1/jobs/match` 全库模式升级（`fair_match.v1.json`，目标态）：漏斗 L0 硬过滤→L1 预排→L2 LLM top-K≤60→L3 jobfair 重排 → Top-N；落 `match_reports`（report_type='fair_match'）返回 report_id，回读走既有 `GET /v1/match-reports/:id` | **SaaS 为主、众多终端消费**（鸿蒙/小程序只调不比分数）。判据：rank 1..N 连续、total_evaluated==funnel.llm_scored 自洽、report 可回读、401/403/429 信封沿用。现状全库模式逐岗串行 LLM 不可行（3418 次 ≈2.7h），**落地前禁止触发**（safety 条款），网关先加保护 |

## 三、对拍判据速查（runner 实现规则）

1. **精确比对**：HTTP 状态码、`error` 码、`already_exists`、`status` 枚举值、`total_evaluated` 自洽性（total == 本库该过滤条件下的实际命中数，不跨库比总数——3410 vs 3418 语料差异）。
2. **结构比对**：`matches[]`（job_id/title/company 存在且类型正确）、`scores` 键集、数组非空性。分数**不比数值**。
3. **归一化**：id/时间戳/tier/upgrade 字段屏蔽后再 diff；resume_id 按「各自上传后取回的本地 id」映射。
4. **单端独有**（C3/C7、C9 撮合推荐、SaaS 的 jd-* 缺失）：runner 按 `backend: rust-only | saas-only` 标注跳过，不判红。
5. **写链路**：云端侧默认只读（C1 只读分支/C2 等价分支/C4 不跑或清理）；投递/上传写链路只在本地两栈（zervi-rust vs 本地 looma-zervi）之间对拍。

## 四、P1 决议（2026-12-13 拍板，2026-12-14 落契约）

- **resume_id 跨后端域**：已拍板 **A**——后端加 `external_id = sha256(owner + markdown)` 映射，两端 ingest 返回且接受、match/jd-match/application 按 external_id 解析。**契约已落**：`resume_identity.v1.json`（公式钉死 zervi-rust 既有 `content_fp`；ingest/upload 幂等 + duplicate=true；match/jd-match/application 接受 `resume_external_id`；跨后端同值不在承诺内，跨源仍按 B 重传）。**A 落地前** runner/前端一律按 B 语义实现（切源重传，404 → 引导重新上传），A 合入后 runner 自动受益不返工。

## 五、本地终端栈 vs 106 线上：招聘会 / 网关接口偏离登记（PR #42 评审，2026-12-17）

> 评审以 106 生产 `api.szbolent.com`（`5260799`）全量快照（929 企业 / 3421 岗位 / 4 场次）
> 灌本地 PG 后逐接口对拍。下表把「已对齐」与「有意保留的偏离」登记为契约判据真源，
> 三端/对拍 runner 按此裁决（标 ✅ 已对齐；标 📝 有意偏离，以本仓为准）。
>
> 已修阻断项：D4（`is_jobfair_job` 非空判定）、D5（`/v1/jobs/recommend` 鉴权 + `limit`）、
> S1（演示种子与 106 快照混库）、CI 门禁（`job-service` 加入 `.github/workflows/ci.yml`）。
>
> 复审（2026-12-19）阻断项修复：D8（求职会话门控默认过渡兼容 + 24h 空闲 TTL）、
> D9（`application_submit` 过渡兼容 `jobseeker_core`，可切严格）、`seeking_sessions` 进删号
> policy、recommend 补 `match_score`。**三端共用终端机基座：会改变既有调用行为的门控一律
> 默认兼容，等小程序/鸿蒙/iOS 都接入后再用环境变量切严格。**

| 编号 | 端点 / 行为 | 106 线上 | 本仓（zervi-rust 本地栈） | 裁决 |
|---|---|---|---|---|
| D1 | `GET /v1/companies` 关键词 | 只认 `q`，忽略 `keyword` | `q` 与 `keyword` 都认（mock 契约发 `keyword`；三端发 `q`） | 📝 兼容别名，对外契约仍以 `q` 为准 |
| D2 | `/v1/jobs/list`、`/v1/companies/:id/jobs` 分页缺省 | `page=1&page_size=50`，`has_more=true` | 已对齐：缺省 `page=1&page_size=50` | ✅ 已对齐 |
| D2b | 整表拉取 | 无此概念 | 显式 `all=1` 或 `page_size=0`（`size=0` 同义）才返回全量；缺省不再返回全量（原「107 整表拉」需带显式参数） | 📝 写入契约：整表拉取必须显式 |
| D3 | `GET /v1/jobs/search` | 忽略分页，一次回全部命中 `{jobs,total}` | 同样忽略分页（`page_size` 等被忽略，返回全部命中）；响应在 `{jobs,total}` 上多 `counts/page/size/page_size/has_more`（超集，旧消费方只读 `jobs/total`） | ✅ 行为对齐，形状为超集 |
| D4 | `scene=jobfair` 的 `counts.online_offline` | 3416（排除 5 条 `source=upload` 无企业岗） | `is_jobfair_job` 改为非空判定（空串 `attendance`/`boothNo` 不算），同口径排除 upload 岗 → 3416 | ✅ 已对齐 |
| D5 | `GET /v1/jobs/recommend` | 未登录 401 `unauthorized`；认 `limit` | 登录 + `jobseeker_core` consent；未登录 401；`limit` 缺省 10、上限 100；只读 JD/动作记录，不读简历；求职会话门控见 D8；返回项同时带 `signal_score` 与 `match_score`（同值；三端按 `match_score` 读） | ✅ 对齐 + 过渡兼容（见 D8） |
| D8 | 求职会话门控（`seeking/start` / `stop` / `status`） | 无此机制 | 默认**过渡兼容**：无会话记录的旧三端放行；`stop` 后（`ended`）或 active 超过 24h 空闲 TTL → 403 `seeking_inactive`；会话内访问滑动续期 `last_seen`。`ZERVI_ENFORCE_SEEKING_SESSION=1` 切严格（必须 active 会话）。三端接入 start/stop 后再改默认强制 | 📝 过渡兼容，待三端接入后收紧 |
| D9 | `application_submit` 同意 | 由 `jobseeker_core` 子 scope 覆盖 | 默认**过渡兼容**：显式 `application_submit`（purpose=explicit）或 `jobseeker_core` 均可投递；`ZERVI_REQUIRE_EXPLICIT_APPLICATION_CONSENT=1` 切严格（只认显式授权）；`GET /v1/consents` 的 `status.application_submit` 同步镜像 | 📝 过渡兼容，待三端显式授权弹窗上线后收紧 |
| D6 | 场次 `closed` | 只看 `status != 'open'`（过期场次仍 `closed=false`） | `status != 'open' \|\| past_deadline(deadline)`（过期即 `closed=true`，与预约截止校验一致） | 📝 有意偏离，三端按 `closed` 渲染以本仓为准；待 106 跟进 |
| D7 | 预约校验 | `id_type`/`id_number` 必填；重复 409 `already_booked`；不校验 deadline；证件号落库 | 证件选填（填了校验 4–32 位）；重复预约 200 幂等 `{record, already_booked:true}`（先于截止校验）；校验 deadline → 409 `session_closed`；证件号不落库不回显 | 📝 有意偏离（隐私正向），待产品确认口径；当前以本仓为准 |
| A1 | `POST /v1/ask` | `@optional_auth` + `@require_consent("ask_rag")` + `consume_with_boost(RESOURCE_ASK)`，走 RAG（`sources` 非空） | 本地 dev 替身：只校验本仓登录 token（`bearer_sub`，未登录 401），不校验 `ask_rag` consent、不计每日配额、`sources` 恒为空；Ollama 不在则回本地模板答复 | 📝 单端差异（本地 dev 替身）；生产路径需补 consent + 配额 + RAG |
| S1 | 演示企业 / 演示场次种子 | 无（快照即数据） | `JOBFAIR_SEED_DEMO=1` 或 `ZERVI_DEV_AUTH=1` 时，仅当 `companies` / `appointment_sessions` / `documents(doc_type='job')` **三表全空**才灌 7 家演示企业 + 4 场 `s-demo-*` 场次；已有任意快照数据一律不补种 | ✅ 已对齐（不会与 106 真数据混库） |
| S2 | 106 快照导入脚本 | — | `scripts/jobfair-import-106.*`（拉 `/v1/companies`、`/v1/jobs/list?scene=jobfair`、`/v1/appointments/sessions` 幂等 UPSERT，`--shift-sessions` 本地平移过期场次） | 后续小 PR（评审 `:28` 建议，本次不改数据演示链路） |
| P1 | `5d90a8a`（`rust-toolchain.toml` + CI pin 1.99.1） | — | 单独摘出合 main，修 main 自 12-13 起的连续 CI failure | 仓库级事项，不随 #42 代码改动；main 现状已复核实为 failure |
| W1 | 求职窗口 `GET /v1/jobs/seeking/windows`，`POST /v1/jobs/seeking/start` 可带 `event_id` | 无此机制 | 个人求职期，或本场开放且本人为求职者；场次匹配只保留已登记企业的岗位。门控沿用 D8：`last_seen`、24h TTL、过渡兼容。场次账本在本机 Postgres：`jobfair_events` / `jobfair_event_members` / `jobfair_event_companies`。分数仍是库内 0..1 词面匹配 | 📝 后端已就绪（PR #54 合入 main）；窗口调用待三端联调验收，场次管理接口待三端接入；106 无对等机制。分数域仍按 C1 不可比 |

### W1 后续跟进（PR #54 合并后登记；2026-12-19 规范化修复已落）

已修复（2026-12-19，W1 规范化跟进 PR）：
- `open_event` 重开已过结束时间的场次 → 409 `event_expired`（日期按当天 23:59:59、时间戳按 +0800 判定；`ends_at` 为空视为不结束）。
- `list_events` 改为单条 SQL 聚合 `company_count`（去掉逐场 COUNT / N+1）。
- 窗口过滤按企业 id 优先：岗位带 `companyId`/`company_id` 时只认 id，无 id 的老数据回退企业名精确匹配（避免同名/改名误判）。
- `seeking_window` 单测 4 → 6（新增企业 id 优先/名回退、过期场次判定）。

仍待跟进（不阻断）：
- 窗口范围：`/v1/jobs/list`、`/v1/jobs/search`、`/v1/jobs/:job_id` 当前不按场次企业收窄，需产品确认是否收窄。
- 单岗匹配：场次窗口下 `POST /v1/jobs/match`（带 `job_description`）要求 `job_company` 属本场登记企业，否则 403 `not_in_event`；待三端 JdMatch 页联调确认是否传 `job_company`。
- 场次状态：`create_event` 写入 `status='open'`（表默认 `draft`，保留现状）。
- 管理接口：`ZERVI_DEV_AUTH=1` 时 `can_open_event` 放行任意已登录用户，而 `can_manage` 仅 admin/本场主办方；生产禁开 dev 开关。
- 测试：仍缺授权拒绝、场次关闭/角色变化、外键/状态一致性的库或 HTTP 测试（CI 无 Postgres，需另搭）。
- 收紧门控：D8 / D9 默认强制待三端对窗口与投递接口联调验收后再切（`ZERVI_ENFORCE_SEEKING_SESSION=1` / `ZERVI_REQUIRE_EXPLICIT_APPLICATION_CONSENT=1`）。
