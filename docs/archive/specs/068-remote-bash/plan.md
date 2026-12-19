# 实施方案：RemoteBash 跨工作区命令执行与 Electron 能力收紧

本方案对应 `spec.md`（specs/068）。技术路线：`RemoteBash` 作为新的内置工具定义在
`core-rs/src/tools/remote_bash.rs`；发起方 Core 发出 `CoreRequest.crossWorkspaceRemoteBashRequested`
交给宿主，宿主按工作区代理身份解析目标 Connection 并向目标 Core 发
`UiRequest.remoteBashRequested`，目标 Core 在自己的机器上以共享前台 shell 执行器运行命令
并把结构化结果回传。中止走 `CoreEvent.crossWorkspaceRemoteBashCancelRequested` → 宿主 →
`UiEvent.remoteBashCancelRequested` 的单向取消事件，目标 Core 用按 `executionId` 登记的
取消标记终止进程树。`Transfer` 与 `RemoteBash` 的注入由宿主能力位控制，非 Electron 宿主
不进入工具清单与提示词。

## 技术方案

### 1. Core 工具面无状态部分

- `core-rs/src/tools.rs`：`definitions()` 在 `Transfer` 之后、`AskUserQuestion` 之前加入
  `RemoteBash`；`execute` / `validate_input` / `is_concurrency_safe` 接入新工具；
  `ToolContext` 增 `remote_bash: Option<RemoteBashHook>`。
- `core-rs/src/tool_input.rs`：`remote_bash_fields()`（`command` / `description` / `target`
  必填，`cwd` / `detach` 可选，严格对象）并接入 `parse_input`。
- `core-rs/src/tools/remote_bash.rs`（新增）：
  - 入参读取与语义校验（command 非空且 ≤10000、description 非空、target 非空）；
  - `detach` 闸门复用 `find_detach_construct` / heredoc 屏蔽口径，失败文案按 `RemoteBash`
    适配（只引导 `detach: true`）；
  - 能力位检查 `config::cross_workspace_remote_bash()`；
  - 调用 `RemoteBashHook`，按结果组装 `ToolOutcome`；
  - `execute_remote_bash_request`：目标 Core 的 `UiRequest.remoteBashRequested` 业务实现，
    复用 Bash 的 shell 选择 / `shell_env` / 管道收集 / `read_pipe` / `kill_tree` /
    `default_bash_timeout_ms`，按前台一次性执行并返回
    `{ output, exitCode, canceled, timedOut }` 或 `{ error }`。
- `core-rs/src/permission.rs`：`base_check` 增 `RemoteBash` 分支（与 Bash 同权限路径但无
  `restricted` 闸门）；`is_operation_risky` / `is_detach_escape` 覆盖 `RemoteBash`；
  `ask_message` / `ask_choices` 展示目标身份与命令。

### 2. Core 状态与事件接线

- `core-rs/src/config.rs`：`HostEnvironment` 增 `cross_workspace_remote_bash`，新增
  `cross_workspace_remote_bash()` 读取（缺省 false）。
- `core-rs/src/engine.rs`：`Core` 增 `remote_bash_cancels: Mutex<HashMap<String, Arc<AtomicBool>>>`
  与 `cancel_remote_bash(execution_id)`。
- `core-rs/src/engine/subagent.rs`（或同 impl）：`remote_bash_hook()` 发
  `CoreRequest.crossWorkspaceRemoteBashRequested`，用 `cancellable_request` 切片等待取消；
  取消时发 `CoreEvent.crossWorkspaceRemoteBashCancelRequested` 并返回中断结果。
- `core-rs/src/engine/consumer.rs`：`execute_tool` 注入 `remote_bash` 钩子。
- `core-rs/src/engine/query_loop.rs`：把 `Transfer` / `RemoteBash` 按能力位从注入清单剔除
  （与 WebSearch 同位置），能力位只读配置，不做宿主嗅探。
- `core-rs/src/ui_event.rs`：解析 `hostEnvironmentProvided.crossWorkspaceRemoteBash`；
  新增 `remoteBashCancelRequested` 分支置位取消标记。
- `core-rs/src/ui_request.rs` + `frame_loop.rs`：新增 `remoteBashRequested` 分支（登记取消
  标记 → 执行 → 注销并返回结果），并列入 `is_slow_ui_request` 走异步应答线程。
- `core-rs/src/prompt.rs`：新增 `REMOTE_BASH_DETAILS`；`tool_usage_section` 按工具是否存在
  拼接 `### Transfer` 与 `### RemoteBash`（与 WebSearch 同型）。
- `core-rs/src/engine/command.rs`：`build_mention_reminder` 支持按 `RemoteBash` 能力位拼出
  「Agent + RemoteBash」或仅 Agent 的 reminder。

### 3. 宿主与共享契约

- `src/shared/AssistantEventBus.ts`：新增 `CoreRequest.crossWorkspaceRemoteBashRequested`、
  `UiRequest.remoteBashRequested`、`CoreEvent.crossWorkspaceRemoteBashCancelRequested`、
  `UiEvent.remoteBashCancelRequested` 与 `CoreRequestResultMap` / `UiRequestResultMap` 项；
  `hostEnvironmentProvided` 增必选 `crossWorkspaceRemoteBash` 并改写
  `crossWorkspaceTransfer` 注释。
- `src/host/crossWorkspaceRouting.ts`：`CrossWorkspaceRoute` 增 `requestCore` 窄能力。
- `src/host/WebViewUI.ts`：
  - `crossWorkspaceRemoteBashRequested` 处理器：解析来源与目标工作区（复用
    `resolveCrossWorkspaceTarget`）→ 目标 `requestCore(remoteBashRequested)` → 原样回传，
    失败转 `{ error }`；
  - `crossWorkspaceRemoteBashCancelRequested` 处理器：解析目标 Connection → 发
    `UiEvent.remoteBashCancelRequested`，目标不可达记日志丢弃。
- `src/host/bootstrapCore.ts` + `src/extension.ts` + `electron/main.ts`：能力位透传
  （Electron true，VS Code false）；TUI / PyCharm 显式或按缺省 false。
- 所有 CoreRequest 处理器夹具补 `crossWorkspaceRemoteBashRequested`。

### 4. Webview 卡片

- `src/webview/tools/Bash.tsx` 按 `toolName === 'RemoteBash'` 展示 `RemoteBash` 标题、目标
  工作区行，并隐藏「转后台」按钮；`src/webview/tools/RemoteBash.tsx` 为薄包装并登记进
  `tools/index.ts` 与 `messages/itemParts.ts`；i18n 补目标标签。

### 5. 夹具与测试

- 更新 `core-rs/fixtures/eventTypes.json`、`toolSchema.json`、`systemPrompt.json`。
- 新增 `core-rs/src/tools_remote_bash_tests.rs`，覆盖入参矩阵、权限、执行/超时/取消、
  UiRequest 应答与提示词/reminder。
- 新增 `src/test/crossWorkspaceRemoteBash.test.ts`，覆盖宿主解析与路由、取消路由、
  非 Electron 清单过滤与 CoreRequest 响应；更新既有测试夹具与 `bootstrapWiring` 期望。
- e2e：`e2e/electron/crossWorkspaceRemoteBash.spec.ts`（本地↔本地与 @ reminder）与
  `e2e/electron/remoteSshExecution.spec.ts` 补真实 SSH 往返用例。

## 受影响模块与契约

| 模块 / 文件 | 改动 | 契约影响 |
| --- | --- | --- |
| `core-rs/src/tools.rs` / `tools/remote_bash.rs` / `tool_input.rs` | 新增 / 修改 | `RemoteBash` 工具定义与入参 |
| `core-rs/src/permission.rs` | 修改 | `RemoteBash` 权限分支、风险与 detach 判据 |
| `core-rs/src/config.rs` / `ui_event.rs` | 修改 | `hostEnvironmentProvided.crossWorkspaceRemoteBash` |
| `core-rs/src/engine.rs` / `engine/*` / `ui_request.rs` / `frame_loop.rs` | 修改 | `CoreRequest.crossWorkspaceRemoteBashRequested`、`CoreEvent.crossWorkspaceRemoteBashCancelRequested`、`UiEvent.remoteBashCancelRequested`、`UiRequest.remoteBashRequested` |
| `core-rs/src/prompt.rs` / `engine/command.rs` | 修改 | `### RemoteBash` 段、`### Transfer` 条件段、`@` reminder |
| `src/shared/AssistantEventBus.ts` | 修改 | 四组联合类型与结果映射、宿主能力位 |
| `src/host/crossWorkspaceRouting.ts` / `WebViewUI.ts` / `bootstrapCore.ts` / `extension.ts` | 修改 | 宿主解析、路由、取消转发与能力位透传 |
| `electron/main.ts` / `tui-rs/src/host.rs` / `pycharm-plugin/.../PanelController.kt` | 修改 | 宿主能力位发送点 |
| `src/webview/tools/Bash.tsx` / `RemoteBash.tsx` / `itemParts.ts` / i18n | 修改 / 新增 | 卡片展示 |
| `docs/features/cross-workspace-remote-bash.md` 等 | 新增 / 修改 | 见 `spec.md` 影响基线 |

## 宪章检查

- [x] 分层与依赖（[AGENTS.md 第 1 节](../../AGENTS.md#1-分层与依赖评审必查)）：core 不 import host 实现；宿主差异只经
      `hostEnvironmentProvided` 能力位表达，不做 `host.kind` 嗅探；共享类型只放
      `src/shared/AssistantEventBus.ts`；`src/host/` 不 import `vscode` / `electron`。
- [x] 架构铁律（[AGENTS.md 第 4 节](../../AGENTS.md#4-架构铁律docsarchitectureprinciplesmddocsarchitectureprinciplesmd)）：契约成员全必选（`cwd` 用 `string | null`、结果用
      判别联合）；默认值单源（`detach` 缺省只在运行期读取一处）；失败不静默降级（宿主
      解析失败返回 `{ error }`，目标执行失败返回错误）；一份事实一个写入点（取消标记归
      目标 Core 的登记表）。
- [x] Core 行为与落盘格式同步义务（[AGENTS.md 第 5 节](../../AGENTS.md#5-工作流)）：Core 行为改动全在 `core-rs/` 并
      配 Rust 单测；不新增落盘格式（无 `history` / JSONL 字段变更），无需落盘对照表改动。
- [x] 文档同步义务（[AGENTS.md 第 0 节](../../AGENTS.md#0-文档要求)）：按 `spec.md` 影响基线同步 `events.md`、
      `standalone-core.md`、`webview-ui.md`、跨工作区两份特性规格、`background-bash.md`、
      用户故事与 `docs/README.md`；新增特性文档独立成篇；完成后跑 docsLint。

## 被否决的替代方案

- **宿主直接执行 shell（本地 fs / SSH exec）**：否决——会复制 shell 选择、PATH、超时与
  进程树终止逻辑，且绕开目标工作区 Core 的环境事实。目标 Core 本身就在目标机器上，统一
  走 `UiRequest.remoteBashRequested` 同时覆盖本机与 SSH。
- **在既有 Bash 上加 `target` 参数而不是新工具**：否决——需求明确新增 `RemoteBash`，且
  固定非 restricted、仅在 Electron 注入，与 Bash 的能力面不同。
- **RemoteBash 支持 `run_in_background` / 自动转后台**：否决——跨 Core 后台任务通知、
  提醒与 abort 生命周期超出本次范围，已列为非目标；本工具一次请求-响应返回结果。
- **只在执行侧拦截 `Transfer`、继续恒定注入提示词**：否决——需求要求 `Transfer` 只在
  Electron 生效；保留提示词会让非 Electron 模型看到不存在的工具。
- **为远程执行结果新增事件流 / 进度上报**：否决——一次 `UiRequest` 请求-响应已满足
  「执行完成后返回结果」，取消只需单向取消事件，避免为进度引入新事件族。
