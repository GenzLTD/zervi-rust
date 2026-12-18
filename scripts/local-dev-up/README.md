# local-dev-up —— 本机联调一键栈

把「开发者工具一次点通」变成可复用路径：resume-service + **job-service** + api-gateway。`:5200` 留给真 looma，与 106 同一套实现。已在听则复用；只有 `USE_LEGACY_STUB=1` 时才用 legacy stub 顶替 Flask。

本地验收默认走本机 looma `:5200`，与 106 同一套实现。下面这条栈只用于**显式终端机联调**：客户端注入 `:3333` 后才进入。

```
小程序显式注入 :3333
        │
        ▼
 api-gateway :3333
   ├─ /v1/resume/*     → resume-service :3003（online/score 除外，见下）
   ├─ /v1/jobs/*       → job-service :3004
   ├─ /v1/companies /appointments /favorites /feedback /service-records
   │  /v1/resume/online|score → job-service（同一份 Postgres）
   ├─ /v1/ask          → 网关自己答（Ollama 或底座简答）
   ├─ /v1/auth/register|login|me|wechat → local_auth（ZERVI_DEV_AUTH=1）
   └─ 其余 fallback    → 本机 looma :5200（与 106 同一套实现）
 pg :55433 / genzltd_sim   （仅 Windows 临时库；Mac 用本机 :5432/genzltd）
```

演示职位需另调一次 `POST /v1/jobs/seed-demo`（幂等）；`up` 不自动灌。

## 一键起 / 收尾

### macOS（本机 ServBay Postgres）

不拉起 `:55433` 临时库，也不停止已经在听 `:5432` 的 Postgres。连接用仓根 `.env` 的 `DATABASE_URL`（本机是 `127.0.0.1:5432/genzltd`）。`.tmp-pg/` 只放日志、PID 和 consent，已 gitignore。

```bash
bash scripts/local-dev-up/up-mac.sh
bash scripts/local-dev-up/smoke_check.sh
bash scripts/local-dev-up/down-mac.sh
```

`SKIP_BUILD=1` 跳过编译。Ollama 和 Tatha 仍按 `docs/local-full-test.md` 另开。

### Windows PowerShell

在 `zervi-rust` 仓根：

```powershell
powershell -File scripts/local-dev-up/up.ps1
powershell -File scripts/local-dev-up/smoke_check.ps1
# …开发者工具联调…
powershell -File scripts/local-dev-up/down.ps1
```

参数：`-SkipBuild`、`-RefreshEnv`、`-LoomaEnv <path>`。

### 整栈验收 `verify-stack.ps1`

`smoke_check.ps1` 证明「栈起了、网关注得进」；`verify-stack.ps1` 是**整栈验收面**：名册四人的身份/档位/签发方、FlexJob 手机号登录、各业务端口的读接口、档位隔离负例、已知缺口，以及 `config.ts` 的基址与实活基址是否一致。**只读**（只发登录 + GET，不 claim/create/join/upload），任何机器 clone 后跑同一张表。

```powershell
# 仓根执行；默认自动找兄弟目录 ../planetx-miniprogram
powershell -ExecutionPolicy Bypass -File scripts/local-dev-up/verify-stack.ps1
powershell -ExecutionPolicy Bypass -File scripts/local-dev-up/verify-stack.ps1 -Base http://192.168.3.96:3333
powershell -ExecutionPolicy Bypass -File scripts/local-dev-up/verify-stack.ps1 -SkipSync -SkipTests   # 只跑 HTTP
```

| 参数 | 含义 |
| --- | --- |
| `-Base` | 不传时依次试 `config.ts` 的 `LOCAL_GATEWAY_ORIGIN`、已知局域网 IP、`127.0.0.1` |
| `-Miniprogram` / `-ZerviRust` | 两个仓不在兄弟目录时显式指定 |
| `-ReportDir` | 报告目录，默认 `.tmp-pg/roles/`（已 gitignore） |
| `-SkipSync` | 不做 `git fetch` / ahead-behind 对比 |
| `-SkipTests` | 不跑 jest 守卫用例（无 node_modules 时用它） |
| `-SkipLooma` | 不直连 `:5200` |

- 判据是 `FAIL=0`，报告落 `.tmp-pg/roles/stack-<yyyyMMdd-HHmm>.md`
- 若每行都是 `code 0`，那是**基址错不是登录 bug**：用 `-Base` 指定当前网段（栈主机 IP 每轮通报，不写死）
- 名册、端口、密码见 [TEST-IDENTITY.md](./TEST-IDENTITY.md)；`section 2` 只跑两个守卫用例，`config.test.ts` 在本地态本来就是红的

### Git Bash

```bash
bash scripts/local-dev-up/up.sh
bash scripts/local-dev-up/smoke_check.sh
bash scripts/local-dev-up/down.sh
```

| 变量 | 含义 |
| --- | --- |
| `LOOMA_ENV` | 从哪份 looma `.env` 抽 `JWT_SECRET` / `SUPABASE_JWT_SECRET` / `DEEPSEEK_*` |
| `SKIP_BUILD=1` | 不重编，直接用现有 `target/debug/*.exe` |
| `REFRESH_ENV=1` | 强制重写 `.tmp-pg/runtime.env` |
| `PG_BIN` | 覆盖 ServBay PostgreSQL 16 bin 路径 |

Windows 的运行态进 **`.tmp-pg/`**（已 gitignore）：临时数据目录、日志、PID、consent 落盘、runtime.env。Mac 的数据库不在这个目录里，Postgres 仍是 ServBay 自己的数据目录；`.tmp-pg/` 在 Mac 上只有日志、PID 和 consent。

## 多机（Surface / Mac / Dell）

**一机跑栈、多机跑开发者工具。** Windows 栈主机用 `up.ps1`；Mac 栈主机用 `up-mac.sh`，库是本机 `:5432/genzltd`。客户端只改 `LOCAL_GATEWAY_ORIGIN` 指栈主机局域网 IP。

完整角色、防火墙、clone 纪律见 **[FLEET.md](./FLEET.md)**。Windows 栈主机首次需管理员跑 `open-firewall-3333.ps1`。

## 小程序开关

`planetx-miniprogram/packages/miniprogram/utils/config.ts`：

```ts
// 源码占位是本机 looma :5200。终端机联调才运行时注入 :3333。
wx.setStorageSync('looma_dev_gateway', 'http://127.0.0.1:3333')
// 跨机：wx.setStorageSync('looma_dev_gateway', 'http://192.168.x.x:3333')
```

- 无注入时 `USE_LOCAL_GATEWAY` 恒为 `false`，请求回落生产源
- 开发者工具：详情 → 本地设置 → **不校验合法域名** → 清缓存并编译

详见同级清单下一节；planetx 侧速查：`packages/miniprogram/LOCAL_DEV.md`。

## 开发者工具一次点通清单

1. `bash scripts/local-dev-up/up.sh` 等到打印「栈已起」
2. `bash scripts/local-dev-up/smoke_check.sh` → `FAIL=0`
3. 小程序运行时注入 `http://127.0.0.1:3333`，不校验合法域名，重新编译
4. 启动 → splash → **求职 Tab**
5. 贴简历 → 解析  
   - 配了 `DEEPSEEK_API_KEY`：应「已入库 #…」+「我的简历」  
   - 未配 key：parse 可能失败；可先只验证模板/屏蔽/已有列表进 detail
6. 点简历条目 → detail 编辑 / 谁可看
7. consent：v2 stub 下 **授权一次后跨重启仍直接放行**（落盘 `.tmp-pg/consent_store.json`）
8. 收尾：`bash scripts/local-dev-up/down.sh`，开关改回 `false`

### 已知空白 / 预期

| 项 | 现象 | 说明 |
| --- | --- | --- |
| `/v1/jobs/match` | LLM 即席，**不查职位库** | 列表是真库；匹配是演示行为 |
| 真 Flask 栈 | `:5200` 留给真 looma；只有 `USE_LEGACY_STUB=1` 才用 stub | 本地验收默认打 `:5200` |
| `/v1/game/match` | 游戏域，**不是**求职岗位匹配 | 勿当 career 验收 |

## stub v2 行为

- `GET /v1/compliance/consent/status` → `{ status: { jobseeker_core: bool, … } }`
- `POST …/grant` / `…/revoke` → 按 JWT `sub`（不验签，仅开发）落盘
- 其它路径回声 `{ via: "legacy-stub", method, path, auth }`，供网关透传探针

## 鉴权注意

| 登录方式 | resume 需要的密钥 |
| --- | --- |
| 网关 `local_auth`（冒烟默认） | `JWT_SECRET`（iss=`looma`） |
| 小程序 `wx.login` → 若仍走兼容 wechat 签发 | 另需 `SUPABASE_JWT_SECRET` 与签发方一致 |

`up.sh` 会尽量从 `looma-zervi/backend/.env` 自动灌入。
