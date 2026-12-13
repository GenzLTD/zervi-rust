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
