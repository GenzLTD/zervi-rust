# 本地全量复测

另一台机器自己把栈拉起来，再经 `http://127.0.0.1:3333` 复测。不要连到已经跑着的那台 Mac：`127.0.0.1` 指向的是执行命令的那一台。

这次对照来自 2026-11-03 在 Mac 上的实跑，代码是 `zervi-rust` 分支 `feat/job-library-match`（`40b6ec1`，网关开放不鉴权的 `/v1/mbti`，职位匹配查本机职位库）。Windows 的 `up.ps1` / `up.sh` 是另一套：临时库 `genzltd_sim` 在 `:55433`，不起 Tatha。Mac 用 `scripts/local-dev-up/up-mac.sh`，数据库仍是本机 ServBay 的 `:5432/genzltd`。

## 要起来的进程

| 端口 | 进程 | 监听 | 作用 |
| --- | --- | --- | --- |
| 5432 | PostgreSQL | `127.0.0.1` | 库 `genzltd`。端口可改，但必须和 `DATABASE_URL` 一致 |
| 11434 | Ollama | `127.0.0.1` | 简历解析、分析、改进。模型 `qwen2.5:7b` |
| 8010 | Tatha | `127.0.0.1` | `/v1/mbti` 的上游 |
| 5200 | legacy stub v2 | `127.0.0.1` | 网关未迁移路径，含 `POST /v1/auth/wechat` |
| 3003 | resume-service | `0.0.0.0` | 简历 |
| 3004 | job-service | `0.0.0.0` | 职位列表和库内匹配。入库一段不少于 20 字的简历时，resume 会来打它 |
| 3333 | api-gateway | `0.0.0.0` | 唯一对外入口。复测只打这个端口 |

不需要把 `:3001`–`:3009` 整组拉起来。

## 仓库

```bash
git clone git@github.com:GenzLTD/zervi-rust.git
cd zervi-rust
git checkout feat/job-library-match

git clone git@github.com:GenzLTD/planetx-tatha.git
```

微信桩和 Windows 一键脚本都在 `scripts/local-dev-up/`。Mac 不要跑 `up.sh` / `up.ps1`：它们为 Windows ServBay 准备，会在 `.tmp-pg/data` 里 initdb 一个 `:55433/genzltd_sim`。这台机器用已经在跑的 ServBay Postgres。

```bash
bash scripts/local-dev-up/up-mac.sh
```

它读取仓根 `.env` 的 `DATABASE_URL`，缺表时才灌 `shared/*.sql`，然后拉起 stub、resume、job、gateway。不启动、不停止 `:5432`。`.tmp-pg/` 只留日志和 consent，已写进 `.gitignore`。Ollama 与 Tatha 仍要按下一节另开；全量判定也可以不用 `up-mac.sh`，继续用手开的三个终端。

工具：rustup 的 stable（`cargo` 可用）、Python 3.10 及以上、PostgreSQL、Ollama。`cargo` 若报 `File exists (os error 17)`，是 `~/.rustup` 指到了没挂上的磁盘，先修好工具链再编译。

## 环境变量

在 `zervi-rust` 仓根写 `.env`。该文件已 gitignore，不要提交，也不要写生产密钥。`JWT_SECRET` 与 `GATEWAY_JWT_SECRET` 必须是同一把；下面这把只用于本机联调。

```
DATABASE_URL=postgres://postgres:postgres@127.0.0.1:5432/genzltd
DEPLOY_REGION=CN
DEEPSEEK_API_KEY=
LLM_PROVIDER_ORDER=deepseek,ollama
OLLAMA_HOST=http://127.0.0.1:11434
OLLAMA_MODEL=qwen2.5:7b
OLLAMA_NUM_CTX=8192
LLM_TIMEOUT_SECS=300
JWT_SECRET=local-dev-secret
GATEWAY_JWT_SECRET=local-dev-secret
ZERVI_DEV_AUTH=1
ZERVI_DEV_BYPASS_CONSENT=1
WECHAT_DEV_MODE=1
TATHA_BASE_URL=http://127.0.0.1:8010
```

`DEPLOY_REGION` 不写时按海外处理，简历类调用会丢掉云端模型。`DEEPSEEK_API_KEY` 留空时解析走本机 Ollama。`TATHA_BASE_URL` 不写时，`/v1/mbti` 返回 503。改完 `.env` 必须重启网关、resume、job，进程只在启动时读这份文件。三个 Rust 进程的工作目录必须是仓根，否则 dotenv 读不到 `.env`。

`WECHAT_DEV_MODE=1` 是本地联调专用：`/v1/auth/wechat` 不调微信接口，任意 code 都换出 openid。不写它、又配了 `WECHAT_APPID` / `WECHAT_APP_SECRET` 时，网关默认**拒绝**登录（fail closed），要直连 `jscode2session` 得再显式写 `WECHAT_DIRECT_EXCHANGE=1`。删掉 `WECHAT_APPID` / `WECHAT_APP_SECRET` 则回到开发态。

招聘会演示数据（演示企业、演示场次）默认只在 `ZERVI_DEV_AUTH=1` 时灌；只想起 job-service 不灌演示数据，把 `ZERVI_DEV_AUTH` 去掉。云端库要在非开发态灌演示数据时显式 `JOBFAIR_SEED_DEMO=1`。建表失败只记日志、不拦启动，所以这个开关在缺表时也不报错。

## 数据库

库已有 `documents` 和 `resume_blacklist` 就跳过建表。空库执行：

```bash
psql "postgres://postgres:postgres@127.0.0.1:5432/postgres" -c "CREATE DATABASE genzltd;"
psql "postgres://postgres:postgres@127.0.0.1:5432/genzltd" -v ON_ERROR_STOP=1 -f shared/genzltd_schema_v0.3.sql
psql "postgres://postgres:postgres@127.0.0.1:5432/genzltd" -v ON_ERROR_STOP=1 -f shared/resume_blacklist_v0.1.sql
```

2026-11-03 那台 Mac 用的是 ServBay 里已经有数据的 `genzltd`，职位列表里有 6 条。新库是空的，后面要用 `seed-demo` 灌一条演示职位。空库上的 `total_evaluated` 不会等于 6。

## 启动

各自一个终端，都先确认端口没被占用。

```bash
ollama serve
ollama pull qwen2.5:7b
```

Tatha。在 `planetx-tatha` 仓根建自己的虚拟环境并安装 `pyproject.toml` 的依赖，然后：

```bash
cd planetx-tatha
PYTHONPATH=src .venv/bin/python -m uvicorn tatha.api.app:app --host 127.0.0.1 --port 8010
```

不要用 `uv run` 来启动：它会按锁文件重拉依赖。这台 Mac 上现成的 `.venv/bin/uvicorn` 解释器路径是坏的，所以用 `python -m uvicorn`，并且 `PYTHONPATH=src`。

微信桩。密钥要和 `.env` 里的 `JWT_SECRET` 相同：

```bash
cd zervi-rust
JWT_SECRET=local-dev-secret python3 scripts/local-dev-up/legacy_stub_v2.py --port 5200 --store /tmp/planetx-e2e-consent.json
```

三个 Rust 进程，工作目录都是 `zervi-rust`：

```bash
cargo run -p resume-service
cargo run -p job-service
cargo run -p api-gateway
```

看到这三行再测：

- `resume-service listening on 0.0.0.0:3003`
- `job-service listening on 0.0.0.0:3004`
- `API Gateway listening on http://0.0.0.0:3333`

编译时 `num-bigint-dig`、`proc-macro-error2`、`sqlx-postgres` 的 future-incompat 警告不表示启动失败。

## 全量判定

下面的脚本覆盖这次实跑的请求。它会在库里留下两份简历和一份上传文件，屏蔽企业会删掉。账号是 `mp-devtools@local.test` / `Passw0rd!`，第二次注册得到 409 算通过。

职位库为空时先灌演示数据（幂等，已有则跳过）：

```bash
# 先拿到 token 再调用；脚本里也会再灌一次
curl -s -X POST http://127.0.0.1:3333/v1/jobs/seed-demo \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d '{}'
```

保存为 `full_check.py`，在任意目录执行 `python3 full_check.py`。退出码 0 表示判定全部符合。

```python
import json, urllib.request, urllib.error
BASE = "http://127.0.0.1:3333"
PASS, FAIL = [], []

def call(method, path, body=None, token=None, timeout=40, raw=None, content_type="application/json"):
    data = raw if raw is not None else (None if body is None else json.dumps(body).encode())
    req = urllib.request.Request(BASE + path, data=data, method=method)
    if data is not None and content_type:
        req.add_header("Content-Type", content_type)
    if token:
        req.add_header("Authorization", "Bearer " + token)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            return resp.status, resp.read().decode()
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode()
    except Exception as e:
        return "ERR", str(e)

def expect(name, status, raw, want, pred):
    ok = status == want and pred(raw)
    (PASS if ok else FAIL).append(name)
    print(("ok  " if ok else "FAIL ") + f"{name}  {status}  {raw[:160].replace(chr(10), ' ')}")

st, raw = call("GET", "/health", content_type=None)
expect("gateway /health", st, raw, 200, lambda s: "OK" in s)

st, raw = call("POST", "/v1/auth/register", {"email": "mp-devtools@local.test", "password": "Passw0rd!", "name": "dev"})
expect("register", st, raw, st, lambda s: st in (200, 201, 409))

st, raw = call("POST", "/v1/auth/login", {"email": "mp-devtools@local.test", "password": "Passw0rd!"})
token = json.loads(raw).get("token") if st == 200 else None
expect("login", st, raw, 200, lambda s: bool(token))
if not token:
    print(f"PASS={len(PASS)} FAIL={len(FAIL)}")
    raise SystemExit(1)

call("POST", "/v1/jobs/seed-demo", {}, token)
st, raw = call("GET", "/v1/resume/templates", token=token, content_type=None)
expect("templates", st, raw, 200, lambda s: "standard-zh" in s)
st, raw = call("GET", "/v1/resume/list", token=token, content_type=None)
expect("list", st, raw, 200, lambda s: "resumes" in s)
st, raw = call("GET", "/v1/resume/blacklist", token=token, content_type=None)
expect("blacklist empty-or-list", st, raw, 200, lambda s: "items" in s)
st, raw = call("GET", "/v1/resume/analysis", token=token, content_type=None)
expect("analysis missing id", st, raw, 400, lambda s: "resume_id required" in s)

md = "张三，本科，熟悉 Python 与 FastAPI，有三年后端经验，注重计划与细节。"
st, raw = call("POST", "/v1/resume/ingest", {"markdown": md, "filename": "e2e-trial.md", "extracted": {"name": "张三"}}, token, 25)
body = json.loads(raw) if st == 200 else {}
expect("ingest", st, raw, 200, lambda s: body.get("resume_id") and body.get("match_status") in ("ok", "no_fit", "skipped_duplicate"))
rid = str(body.get("resume_id") or "")

if rid:
    st, raw = call("GET", f"/v1/resume/{rid}", token=token, content_type=None)
    expect("detail", st, raw, 200, lambda s: rid in s)
    st, raw = call("GET", f"/v1/resume/analysis?resume_id={rid}", token=token, content_type=None)
    expect("analysis", st, raw, 200, lambda s: "analysis" in s)
    st, raw = call("GET", f"/v1/resume/{rid}/permission", token=token, content_type=None)
    expect("permission get", st, raw, 200, lambda s: "visibility" in s)
    st, raw = call("PUT", f"/v1/resume/{rid}/permission", {"visibility": "private", "grants": []}, token)
    expect("permission put", st, raw, 200, lambda s: "private" in s)
    st, raw = call("PUT", f"/v1/resume/{rid}", {"title": "联调试用简历"}, token)
    expect("update title", st, raw, 200, lambda s: "联调试用简历" in s)

md2 = "李四，硕士，五年 Java 与分布式系统经验，带过三人小组，负责支付与简历匹配。"
st, raw = call("POST", "/v1/resume/ingest", {"markdown": md2, "filename": "e2e-match.md", "extracted": {"name": "李四"}}, token, 40)
expect("ingest match", st, raw, 200, lambda s: "resume_id" in s and "unavailable" not in s)
st, raw = call("POST", "/v1/jobs/match", {"resume_text": md2}, token, 40)
expect("jobs match", st, raw, 200, lambda s: "total_evaluated" in s and "empty_library" not in s)
st, raw = call("GET", "/v1/jobs/list", token=token, content_type=None)
expect("jobs list", st, raw, 200, lambda s: "jobs" in s)
st, raw = call("POST", "/v1/resume/improve", {"resume_text": md2, "focus": "突出项目结果"}, token, 40)
expect("improve", st, raw, 200, lambda s: "improvements" in s)
st, raw = call("POST", "/v1/resume/parse", {"text": md}, token, 40)
expect("parse", st, raw, 200, lambda s: "extracted" in s)

boundary = "----e2e"
upload = (
    f"--{boundary}\r\n"
    'Content-Disposition: form-data; name="file"; filename="plain.txt"\r\n'
    "Content-Type: text/plain\r\n\r\n"
    "王五，本科计算机，两年测试经验，熟悉接口测试与缺陷跟踪。\r\n"
    f"--{boundary}--\r\n"
).encode()
st, raw = call("POST", "/v1/resume/upload", token=token, timeout=40, raw=upload, content_type="multipart/form-data; boundary=" + boundary)
expect("upload text", st, raw, 200, lambda s: "resume_id" in s)

st, raw = call("POST", "/v1/resume/blacklist", {"match": "exact_name", "company_name": "联调屏蔽公司"}, token)
item = json.loads(raw).get("id") if st == 200 else None
expect("blacklist add", st, raw, 200, lambda s: bool(item))
if item:
    st, raw = call("DELETE", f"/v1/resume/blacklist/{item}", token=token, content_type=None)
    expect("blacklist delete", st, raw, 200, lambda s: "removed" in s)

st, raw = call("POST", "/v1/mbti", {"text": "我习惯独立思考，注重逻辑和计划，做事会把步骤和细节拆开。"})
expect("mbti ok", st, raw, 200, lambda s: '"status":"ok"' in s.replace(" ", "") or '"status": "ok"' in s)
st, raw = call("POST", "/v1/mbti", {"text": "你好"})
expect("mbti short", st, raw, 200, lambda s: "text_too_short" in s)

st, raw = call("POST", "/v1/auth/wechat", {"code": "e2e"})
wx = json.loads(raw).get("access_token") if st == 200 else None
expect("wechat stub", st, raw, 200, lambda s: bool(wx))
if wx:
    st, raw = call("GET", "/v1/resume/list", token=wx, content_type=None)
    expect("wechat token cannot list resumes", st, raw, 401, lambda s: "user not found" in s)

print(f"PASS={len(PASS)} FAIL={len(FAIL)}")
raise SystemExit(1 if FAIL else 0)
```

解析、分析、改进、纯文本上传要等 Ollama，单次大约几秒到几十秒。脚本超时是 40 秒。模型没拉下来时这几项会是 500，`parse_failed`，先修 Ollama，不要改接口。

`match_status` 为 `unavailable` 且正文里是 `:3004` connection refused：job-service 没起来。`empty_library`：还没执行 `seed-demo`。`no_fit` 是合法结果，表示库里的职位和这段简历没有足够重合。2026-11-03 那次对已有的 6 条职位就是 `no_fit`。

PDF 或 DOCX 上传会 422，`convert_failed`。本服务没有接 MarkItDown，这不是复测失败。

## 2026-11-03 Mac 对照

同一套请求在已有数据的 `genzltd` 上得到：

| 检查 | 结果 |
| --- | --- |
| 网关 `/health`、登录、模板、列表、详情、分析、权限读写、改标题 | 200 |
| 缺 `resume_id` 的分析 | 400 `resume_id required` |
| 解析、改进、纯文本上传 | 200，抽出姓名和经历 |
| 入库后匹配 | 200，`match_status=no_fit`，`total_evaluated=6` |
| `/v1/jobs/list` | 200，6 条已有职位 |
| 屏蔽企业添加、列表、删除 | 200 |
| `/v1/mbti` 一段自述 | 200，`status=ok`，类型 ISTJ |
| `/v1/mbti` 文本「你好」 | 200，`insufficient`，`text_too_short`，无职业建议 |
| `POST /v1/auth/wechat` | 200，带 `access_token` |
| 用该微信令牌调 `/v1/resume/list` | 401 `user not found` |

微信令牌的 `sub` 固定是 `a1111111-2222-4333-8444-555555555501`。简历服务只认 `users` 表里的 id，这个 `sub` 不在表里。本地账号 `mp-devtools@local.test` 名下的简历，开发者工具若走这条微信登录，列表是 401，不是空列表。这是预期，脚本把 401 计为通过。

性格类型由关键词决定。换一段自述，四字母可以不是 ISTJ，只要 `status=ok` 且不是 `XXXX`。

## 小程序

HTTP 复测不依赖微信开发者工具。要在同一台机器上看页面时，只改本机、不要提交：

- `planetx-miniprogram/packages/miniprogram/utils/config.ts`：`USE_LOCAL_GATEWAY = true`，`LOCAL_GATEWAY_ORIGIN = 'http://127.0.0.1:3333'`
- 开发者工具导入该仓的 `packages/miniprogram`，本地设置关闭域名校验

提交前把开关改回 `false`。`config.test.ts` 会拦住带着 `127.0.0.1` 或 `:3333` 的提交。真机访问不了这台电脑的回环。

## 收尾

停掉 `cargo run`、uvicorn、桩和 Ollama 即可。Postgres 不用停。库里会留下这次的简历；再跑一遍时，相同正文再次入库会得到 `skipped_duplicate`，脚本同样算通过。
