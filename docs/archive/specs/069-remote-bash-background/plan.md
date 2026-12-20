# 实施方案：RemoteBash 的自动 / 手动转后台机制

本方案对应 `spec.md`（specs/069）。技术路线：目标 Core 的 `remoteBashRequested` 只负责把
命令执行到自然退出或取消（去掉目标侧超时与 `timedOut` 结果字段）；发起方 Core 的 RemoteBash
前台等待循环同时监听目标应答、前台死线、手工转后台标记与通知驱动的自动转后台信号，任一
转后台信号先到时把仍在等待的请求交给后台线程并登记为发起方后台任务。后台任务复用
`bash_task` 的统一注册表 / 完成通知 / 提醒 / 中止事实，RemoteBash 任务以
`target_workspace_id` 区分：中止改发既有跨工作区取消事件，提醒省略 pid / kill 命令与部分
输出，完成时把最终输出写入发起方任务输出文件并注入既有完成通知。

## 技术方案

### 1. 目标 Core：去超时与结果契约

- `core-rs/src/tools/remote_bash.rs`：`execute_foreground_command` 去掉 deadline / timedOut
  分支，只保留完成与取消（取消仍 `kill_tree`）；`execute_remote_bash_request` 返回
  `{ output, exitCode, canceled }` 或 `{ error }`。
- `core-rs/src/tools.rs` 的 `RemoteBashResult` 去掉 `timed_out`；`RemoteBashRequest` 增
  `tool_use_id` 与 `timeout_ms`（发起方前台死线，`run_remote_bash` 用隐藏的 `timeout` 覆盖
  供单测驱动，schema 不含该字段）。
- `src/shared/AssistantEventBus.ts`、`src/host/WebViewUI.ts`：两个 RemoteBash 结果类型改用
  `{ output, exitCode, canceled } | { error }`；同步 Rust 解析与文档。

### 2. 发起方 Core：前台等待与转后台

- `core-rs/src/engine/permission.rs`：暴露 `start_request`（发 CoreRequest 但不等待）与
  取消 pending 的入口给引擎内部使用。
- `core-rs/src/engine/subagent.rs` 的 `remote_bash_hook`：
  - 发 `crossWorkspaceRemoteBashRequested` 后用 `recv_timeout(CANCEL_POLL_SLICE_MS)` 循环；
  - 订阅 `bash_task::on_task_completed` 与 `subagent::on_reply_delivered` 复刻 Bash 的通知
    驱动判据（`scripts::tools::should_auto_background`：`sleep` 立即、普通命令 ≥3s）；
  - 响应先到时返回 `Completed`；取消命中时移除 pending、发既有取消事件并返回中断结果；
  - 手工标记 / 前台死线 / 通知驱动先到时转入后台：生成 `bg-auto-*` 任务 ID，调用
    `bash_task::register_remote_task`（创建输出文件、登记远程任务、kill 回调发取消事件），
    把仍持有 `Receiver<Value>` 的应答等待交给后台线程，返回 `Backgrounded { task_id,
    elapsed_ms, output_path, target_workspace_id, manual }`；
  - 转换失败（登记 / 输出文件失败）时取消 pending 与目标执行并返回错误。
- 后台线程收到目标应答后调用 `bash_task::finish_remote_task`：写完整输出到任务输出文件、
  移除运行中状态、同步后台事实、注入完成 / 失败通知（目标身份 + 500 字符预览）。

### 3. 后台任务注册表与提醒（`bash_task` / engine）

- `core-rs/src/bash_task.rs`：
  - `TaskRecord` 增 `target_workspace_id: Option<String>` 与 `on_kill: Option<Arc<dyn Fn()>>`；
    `RunningTask` / `FinishedTask` 增 `target_workspace_id`；
  - 新增 `register_remote_task`、`finish_remote_task`、`build_remote_background_reminder_text`；
  - `abort_tasks_for_session` 移除记录后置 kill 并调用 `on_kill`（远程任务由此发取消事件）；
  - `build_completion_notification` 按 `target_workspace_id` 追加 `Workspace:` 行并支持失败
    原因行（本地 Bash 输出逐字不变）；
  - `build_running_tasks_section` 对含远程任务的清单改用通用措辞并为远程任务附目标身份
    （纯本地清单输出逐字不变）。
- `core-rs/src/engine/background.rs`：周期提醒按任务类型选远程文案（无输出预览、无
  pid/kill）；`tick_background_reminders` 的时钟 / 空闲判定保持不变。
- `core-rs/src/engine/command.rs` 的 `background_reminder`：远程任务条目无 pid / kill 行，
  指令改为通过中止 / 关闭会话停止；纯本地任务输出逐字不变。
- `core-rs/src/tools.rs`：RemoteBash 前台执行复用 `MANUAL_BG` 注册表（`tool_use_id`），
  `run_remote_bash` 在调用钩子前登记、返回后注销；`Backgrounded` 结果转成功文案，manual
  时置 `ctx.pause.request(Some(task_id))` 并抑制兜底提醒；`is_concurrency_safe` / 权限不变。
- 运行时快照、abort 按钮三态、压缩运行中任务清单自动跟随 `running_tasks_for_session`，
  无需新增契约成员。

### 4. 提示词与卡片

- `core-rs/src/prompt.rs` 的 `REMOTE_BASH_DETAILS` 补「前台长命令可能自动转后台、完成会
  通知、不要 sleep 轮询」；不列出 `run_in_background`。`systemPrompt.json` 同步。
- `src/webview/remoteBashCard.ts`：`showBackgroundButton` 改为 `status === 'running'`
  （Bash 与 RemoteBash 一致）；`Bash.tsx` 既有按钮逻辑与消息路径不变。
- 完成通知复用既有 `autoMessageCard` 解析；`source` 仍为 `bash`（既有后台通知通道）。

### 5. 测试

- Rust：`tools_remote_bash_tests.rs` 覆盖超时 / 通知驱动 / 正常完成 / detach / 转换失败 /
  手动转换 / 暂停与兜底抑制 / 幂等 / 后台完成通知 / 失败 / 提醒 / 中止 / 目标不可达；
  `bash_task_tests.rs` 覆盖远程任务注册 / 完成 / 中止 / 提醒文案；`main_tests.rs` 更新请求
  结果字段；`prompt_tests.rs` 更新 RemoteBash 段断言。
- TS：`remoteBashCard.test.ts` 改为 RemoteBash 运行中显示按钮；`crossWorkspaceRemoteBash.test.ts`
  去掉 `timedOut`；`coreRequestWaiting.test.ts` 保持场景。
- e2e：扩展 `e2e/electron/crossWorkspaceRemoteBash.spec.ts` 覆盖手动「转后台」按钮 →
  `bg-auto-` 结果 → 后台完成通知；超时自动转后台由 Rust 单测以隐藏 `timeout` 驱动。

## 受影响模块与契约

| 模块 / 文件 | 改动 | 契约影响 |
| --- | --- | --- |
| `core-rs/src/tools/remote_bash.rs`、`tools.rs` | 修改 | 去目标超时；`RemoteBashOutcome` 内部类型；结果去 `timedOut` |
| `core-rs/src/engine/subagent.rs`、`permission.rs`、`engine/background.rs`、`engine/command.rs`、`engine/abort.rs` | 修改 | 前台自动 / 手动转后台、远程后台任务收敛；无新事件类型 |
| `core-rs/src/bash_task.rs` | 修改 | 远程任务记录 / 完成 / 中止回调 / 提醒文案 |
| `src/shared/AssistantEventBus.ts`、`src/host/WebViewUI.ts` | 修改 | 去掉结果 `timedOut`；`bashBackgroundRequested` 注释覆盖 RemoteBash |
| `src/webview/remoteBashCard.ts`、`Bash.tsx` | 修改 | RemoteBash 运行中显示「转后台」按钮 |
| `core-rs/src/prompt.rs`、`fixtures/systemPrompt.json` | 修改 | RemoteBash 段补充后台化说明 |
| 文档（见 `spec.md` 影响基线） | 修改 | 同步 as-built 规格与用户故事 |

## 宪章检查

- [x] 分层与依赖（[AGENTS.md 第 1 节](../../AGENTS.md#1-分层与依赖评审必查)）：不新增层间依赖；
      宿主仍只做目标解析 / 转发 / 取消路由；后台任务事实在 Core；无宿主类型嗅探。
- [x] 架构铁律（[AGENTS.md 第 4 节](../../AGENTS.md#4-架构铁律docsarchitectureprinciplesmddocsarchitectureprinciplesmd)）：后台任务事实单一写入点
      在 `bash_task` 注册表；提醒 / 中止 / 快照 / 压缩都读同一份投影；契约成员必选且结果
      使用判别联合（去死字段 `timedOut`）；转换失败不静默降级（取消目标并报错）。
- [x] Core 行为与落盘格式同步义务（[AGENTS.md 第 5 节](../../AGENTS.md#5-工作流)）：Core 行为改动全在
      `core-rs/` 并配 Rust 单测；不新增会话 JSONL / meta 落盘字段，后台任务输出沿用既有
      `bash_task` 输出目录约定（不改变已有格式）。
- [x] 文档同步义务（[AGENTS.md 第 0 节](../../AGENTS.md#0-文档要求)）：按 `spec.md` 影响基线同步
      RemoteBash、background-bash、events、standalone-core、session-runtime、
      abort-button、compaction 与用户故事；`npm run test:unit -- docs-lint` 为门禁。

## 被否决的替代方案

- **让目标 Core 在超时时自己转后台并返回任务 ID**：否决——目标 Core 没有发起方会话与后台
  任务事实，通知 / 提醒 / 中止仍要跨 Core 回传；把前台死线与后台转换放在发起方 Core，
  目标 Core 只执行到结束或取消，复用现有请求-响应与取消事件，不新增总线事件。
- **为后台化新增目标完成事件 / 新 UiRequest**：否决——现有 `crossWorkspaceRemoteBashRequested`
  请求-响应可由后台线程继续等待，转换只需把 Receiver 交给线程；新增事件会让宿主承担事件
  路由与竞态收敛，且无必要的契约面膨胀。
- **在发起方展示目标 pid 或给模型 kill 命令**：否决——pid 属于目标机器且目标 Core 需要
  额外回传通道；停止统一走既有 abort / 会话关闭清理链，提醒文案不误导模型在发起方机器杀进程。
- **后台运行期间流式回传部分输出**：否决——当前通道是请求-响应而非流式帧；本次只要求转后台
  与后台任务机制，运行中无输出预览、完成时一次性落盘并给 500 字符预览，已登记为非目标。
