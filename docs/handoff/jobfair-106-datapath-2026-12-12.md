# jobfair 106 数据链路：从"点了看不到岗位"到可对拍（2026-12-12 夜）

现象：小程序企业列表点「查看岗位」，页面显示「暂无岗位」，企业列表每个企业都标 0 个岗位。

结论：**不是渲染问题，也不是没灌数据**。库里有 3416 条岗位、929 家参会企业且 100% 有岗位，
是读路径上的三处取数/契约缺陷叠加。全部已在 106 上线并实测。

## 一、三个根因（都实测，不是推断）

### 1. 企业→岗位只扫最新 50 条（主因）

`company_jobs` 复用 `_get_persisted_jobs()` 的默认 `limit=50`，再在内存里按企业名精确匹配；
列表的 `jobCount` 走同一窗口的聚合。池子 3416 条时：

| 企业 | 是否在前 50 条 | 修复前 `/v1/companies/{id}/jobs` |
|---|---|---|
| 深圳市人力资源服务有限公司 | 是 | `total=2` ✅ |
| Boss直聘（列表第一条） | 否 | `total=0` ❌ |

前 50 条只覆盖 33/929 家企业 → **96.4% 的企业点进去都是空**。

### 2. 搜索参数名漂移：后端认 `q`，前端传 `keyword`

| 请求 | 修复前 total |
|---|---|
| `/v1/companies?q=深圳市人力` | 2 ✅ |
| `/v1/companies?keyword=深圳市人力` | 929 ❌（原样全量） |
| `/v1/jobs/list?q=工程师` | 3416 ❌（该端点不处理 q） |
| `/v1/jobs/search?q=工程师` | 13（且只在 50 条窗口里搜） |

鸿蒙端（权威源 `CompanyListPage.ets` / `JobFairJobsPage.ets`）传的是 `q`，且关键词检索走
`/v1/jobs/search`。小程序此前一律走 `/v1/jobs/list` + `keyword`，等于没搜。

### 3. 招聘会池自身被默认值截断

`list_jobs` 的 `scene=jobfair` 分支同样 `persisted = _get_persisted_jobs()`：

| 请求 | 修复前 | 修复后 |
|---|---|---|
| `/v1/jobs/list?scene=jobfair` | total **50** | total **3416** |
| `/v1/jobs/search?q=工程师` | 13 | **417** |

## 二、修法

### 后端（looma-zervi）

- `_get_persisted_jobs(limit: int | None = None)`：默认全量，SQL 只在显式传 limit 时拼 LIMIT。
  一次修掉 8 个调用点（企业→岗位、搜索、推荐、岗位详情回退、收藏/投递反查、open_items 计数）。
- `_get_persisted_jobs_by_company()` / `_count_persisted_jobs_by_company()`：企业名下沉到 SQL，
  JSON1 双路径 `COALESCE($.parsed.company, $.company)`，与按 id 查详情同法。
- `_job_from_row`：company 增补顶层 `$.company` 回退。

### 小程序（planetx-miniprogram）

- `jobs()`：有关键词走 `/v1/jobs/search?q=`，否则 `/v1/jobs/list?scene=jobfair`
- `companies()`：关键词改传 `q`
- `companyJobs()`：company 模式支持关键词，透传 `q`
- `companies` 页 `onLoad` 接受 `id`：岗位页点企业名传的是 `id`，原实现只读 `keyword`，
  白跳到全量列表；改为转岗位页 company 模式。

## 三、QCC 甄别的放行门（性能修复的连带发现）

池子放开到全量后，`_enrich_and_filter` 会对 929 家企业批量打 QCC，首屏回到 **6.1~6.3s**
（单家实测 0.18~0.88s，`_MAX_VERIFY_PER_CALL=24` 正好凑出这个数）。

核对结论：**代码里原本不存在任何 QCC 放行门**——
`verify_companies_for_jobfair()` 只收企业名，无 user_id/简历/分数入参；`credit/` 与
`zervi-rust/src` 搜 `qcc + score/阈值` 零命中；`company_verified` 两端都不展示
（小程序 `adaptJfJob` 未映射，鸿蒙 `ets` 无引用）。任何请求都会触发批量外呼。

按产品约定补门：

| 项 | 实现 |
|---|---|
| 放行条件 | 登录 + 已授权 `jobseeker_core` + `online_resumes` 有非空 doc |
| 未放行 | `allow_network=False`：只读缓存，未命中标 `skipped`，零外呼 |
| `/match` | 显式 `allow_network=True`（本身 `require_consent`、请求体自带简历、结果集 top-N） |
| 单次上限 | 24 → 6（`JOBFAIR_VERIFY_PER_CALL` 可调） |
| 缓存容量 | 256 → 2048（盖住 929 家，避免互斥淘汰反复外呼） |
| 排序口径 | 「线下参会优先，其次已核实」——原口径只抬「已核实+线下」，门挡住时整张列表退化为导入顺序 |

## 四、106 实测（部署 `60e1bef6` 后）

| 场景 | 修复前 | 修复后 |
|---|---|---|
| 匿名 `/v1/jobs/list?scene=jobfair` | 6.1~6.3s / total 50 | **0.09~0.11s / total 3416** |
| 匿名（第二轮） | — | 0.086s |
| `Boss直聘` 岗位 | `total=0` | **`total=1`**，列表 `jobCount=1` |
| `/v1/companies?q=` | 2 | 2 |
| `/v1/jobs/search?q=工程师` | 13 | **417** |
| 放行态（有在线简历用户，首屏） | — | 2.12s，本页 verified 0→20（第二轮缓存命中） |

放行态的 2.12s 是「6 家 × ~0.35s」的确定成本，只影响「已登录 + 已授权 + 填过在线简历」
的用户；其余用户恒定亚秒级。缓存积累后同页全部命中。

## 五、复跑命令

```bash
# 池子规模与数据完整度（106 本机）
sqlite3 -readonly /home/ubuntu/looma/data/looma.db \
  "select count(*) from documents where doc_type='job' and status='processed';"   # 3416
sqlite3 -readonly /home/ubuntu/looma/data/looma.db "select count(*) from companies;"  # 929

# 三条读路径
curl -s "http://127.0.0.1:5200/v1/jobs/list?scene=jobfair&page_size=1"   # total=3416
curl -s "http://127.0.0.1:5200/v1/jobs/search?q=工程师&page_size=1"       # total=417
curl -s "http://127.0.0.1:5200/v1/companies?q=深圳市人力&page_size=1"     # total=2

# 首屏耗时
curl -s -o /dev/null -w "%{time_total}\n" "http://127.0.0.1:5200/v1/jobs/list?scene=jobfair&page_size=20"
```

## 六、已知遗留

1. **短信无供应商**（内测期）：`send-code` 只入库不打短信，生产态不回 `dev_code`。
   自测通道：从 `sms_code_sessions` 取 `code_hash` 反解 6 位码（已验证可行）；
   **连续 send-code 会限流**，取到作废码会导致登录失败——验证时优先用 `sign_token` 直签。
2. **在线简历保存的键名必须是 `basics`（复数）**：`_normalize_doc` 只认
   `_DOC_TOP_KEYS`，传 `basic` 会被静默清成 `{}`，前端保存后看起来「保存成功但内容没了」。
   联调时注意。
3. 放行态首屏 2.12s 仍可优化（提高 `JOBFAIR_VERIFY_PER_CALL` 或改后台预热），
   当前按「有简历用户可接受」定档。
