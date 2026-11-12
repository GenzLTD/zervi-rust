# 「修复不成功」根因诊断报告（Dell · 2026-11-12 20:51–21:0x）

| 项 | 内容 |
|---|---|
| 汇报方 | Dell（客户端 / 承揽人 `…0001`） |
| 对象 | 栈主机 ServBay + Surface（终端不可用） |
| 远端 | `GenzLTD/planetx-miniprogram` main = `a4427f0`（含 `2c4e7f0`） |
| Dell 本地 HEAD | **`ae36fce`（旧代码，behind 5）** |
| 手段 | `git archive origin/main` 导出到临时目录跑 jest，**主仓零改动** |

---

## 一、结论先行

**没有一层是「名册登录逻辑写错了」。** 修复不成功是四层叠加，其中三层是环境/同步，一层是测试自身假阳性：

| # | 阻断 | 证据 | 归属 |
|---|---|---|---|
| **1** | **代码根本没到 Dell** | 开发者工具项目路径指向 `…\2026-10-29-08-47-16\planetx-miniprogram\packages\miniprogram`，该仓 HEAD 仍是 `ae36fce`；`dev-roster.test.ts` 本地不存在。开发者工具编译的是**旧代码**（仍是 mp-devtools 自动注册那套） | Dell，需 pull |
| **2** | **栈主机服务没起** | `192.168.3.96` ping 通（0% 丢包）、`:80` 是 ServBay 默认页，但 `:3333/:5200/:5670` 全 `CLOSED`（curl exit 7 / TCP refused）。**就算代码对了，登录请求也连不上网关** | 栈主机 |
| **3** | **开发者工具游客态** | 日志 `hasUser:false`、`requestRefreshTicket error 42002`、`access_token missing`、`_fetchDevelopLibInfo failed`、`start sync error` → 基础库拉不到，编译链路不完整；日志里**没有任何小程序登录请求记录** | 需扫码登录 |
| **4** | **守卫测试 1 条假阳性** | 远端原样跑：**1 failed / 14 passed**。红的是 `app.ts 的联调分支在 wx.login 之前就 return` | 代码（一行可修） |

**网段这条是清白的**：Dell 是 `192.168.3.44/24`，与栈主机 `192.168.3.96` 同网段。`192.168.110.x` 是 Surface 那台机的问题，与 Dell 无关。

---

## 二、运行时证据（Surface 缺的那一块）

用 `git archive origin/main` 导出 `a4427f0` 到 `.workbuddy\verify-a4427f0`，挂 junction 复用主仓 `node_modules`，`jest --runInBand --no-coverage`：

| 场景 | 结果 |
|---|---|
| **远端原样**（收工态 `false`）两个测试 | ❌ `1 failed, 14 passed, 15 total` |
| 应用「修法 B」后，守卫单跑 | ✅ `9 passed` |
| 应用「修法 A」后，守卫单跑 | ✅ `9 passed` |
| 联调态（`true` + `192.168.3.96:3333`）两个测试 | ✅ `2 suites / 15 passed` |
| 收工态下 `config.test.ts` | ✅ `4 passed` → **远端提交本身健康** |
| 全量（联调态，归档环境） | 11 failed / 9 passed —— 见下「噪音」 |

**用例数与通报不符**：实际是 **守卫 9 + 名册 6 = 15**，不是「7 + 5 = 12」。`a4427f0` 改写守卫后增加了用例。

### 唯一的真实代码缺陷（不是预判的那三种）

守卫测试写的是：

```ts
const wxLogin = appSrc.indexOf('wx.login(')
expect(devBranch).toBeLessThan(wxLogin)
```

`indexOf` 命中的**第一次出现是 `app.ts:58` 注释里的 `wx.login()`**（索引 2088），早于真实联调分支 `if (USE_LOCAL_GATEWAY) {`（索引 2328）。代码本身完全正确：

```
64:    if (USE_LOCAL_GATEWAY) {
66:      void this.devRosterLogin()
67:      return
68:    }
69:    wx.login({          ← 真实调用，索引 2491
```

`devBranch(2328) < 真实 wx.login(2491)` 成立，只是被注释误伤。**两种修法都已实测转绿**：

- **修法 B（推荐，改测试，一劳永逸）**：`appSrc.indexOf('wx.login(')` → `appSrc.indexOf('wx.login({')`
- **修法 A（最小，改注释）**：`app.ts:58` 的 `· 生产 —— wx.login() →` → `· 生产 —— 微信登录接口 →`

推荐 B：注释里以后再写 `wx.login()` 也不会重新踩坑。你预判的三种（分支被挪后、`devApi.enabled` 被改、mp-devtools 字面量回潮）**逐条核对均为 ✓，没有发生**。

### 全量 11 红是环境噪音，不是回归

抽 `not-implemented.test.ts` / `hydrate.test.ts`：均为 `TS2307 Cannot find module '@looma/shared-core'`（归档 + junction 的类型解析问题）。**同一测试在主仓旧代码下 `8 passed`**。`config.test.ts` 在联调态下红是设计使然（`USE_LOCAL_GATEWAY` 必须 `false`、`API_ORIGIN` 必须 HTTPS），你说得对。

---

## 三、还有两处状态不一致（易误判）

| 项 | 远端 `a4427f0` | Dell 本地 |
|---|---|---|
| `USE_LOCAL_GATEWAY` | **`false`**（收工态） | `true`（联调态，未提交） |
| `LOCAL_GATEWAY_ORIGIN` | **`127.0.0.1:3333`** | `192.168.3.96:3333` |
| 名册常量 / `localRosterLogin` | 有 | **无**（旧代码） |

也就是说：本机那个「联调态 `true`」是**贴在旧代码上的**，旧 `api.ts` 里没有 `localRosterLogin` / `LOCAL_ROSTER`，开关打开也不会走名册登录。**直接 `git pull` 会冲突**（远端也改了 `config.ts`，+96/−21），必须先备份本地两行再合并。

**`urlCheck` 有冲突值**：`project.config.json` 是 `urlCheck: true`（会拦局域网 HTTP），`project.private.config.json` 是 `false`。private 通常优先，但既然你要勾「不校验合法域名」，建议在「详情 → 本地设置」里肉眼确认一次，别只信文件。

---

## 四、行动项（按归属）

| 谁 | 动作 |
|---|---|
| **栈主机** | 把 `:3333` / `:5200` / `:5670` 拉起来，确认 `curl http://192.168.3.96:3333/health` 返回 `200 API Gateway is running`。**当前三个端口全关，这一步不做，后面全白做** |
| **Surface / 提交方** | 把守卫测试按「修法 B」改一行（或改注释按 A），推第三个提交；用例数按 15 对齐 |
| **Dell（待你点头）** | 安全同步到 `a4427f0`：备份本地 `config.ts` → 处理冲突 → `pull --ff-only` → 把联调态两行写回（**按你既定决策，`true` 保持不变**）。因涉及未提交文件与冲突合并，我没擅自动 |
| **你（界面操作）** | 开发者工具扫码登录（当前游客态）→ 确认「不校验合法域名」→ 编译 → 过隐私门 → 看日志 `名册登录成功 key=beta_pro` + `id=…0003` |

**顺序建议**：栈主机起服务 → 修守卫 → Dell 同步 → 工具登录 → 编译实测。跳步会继续「看起来不成功」。

---

## 五、零改动声明

- 主仓 `…\2026-10-29-08-47-16\planetx-miniprogram`：**HEAD 仍 `ae36fce`**，工作区仍只有原本那一个 ` M config.ts`，未 pull、未改、未提交。
- 未触碰 5 个 devtools 产物（`project.config.json`、`app.miniapp.json`、`i18n/`、`minitest/`、`project.miniapp.json`）。
- 验证在 `.workbuddy\verify-a4427f0`（`git archive` 归档，非 git 仓库）进行；`node_modules` junction 已安全移除、主仓依赖完好。
- 未对栈主机做任何启动/写入操作；未注册任何账号。
