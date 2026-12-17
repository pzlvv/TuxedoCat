---
status: 已修
---

# 缺陷：已收尾子代理被后台自动入口重新拉起，跨工作区主对话停在 idle

子代理调用 `Reply` 或驱动收尾后，会话已宣告「对话已结束」
（[docs/features/user-message-pipeline.md](../../docs/features/user-message-pipeline.md) FR-008），
但后台任务的两条自动入口（完成通知、周期性提醒）没有收尾守卫，仍会把会话重新置为
运行态并起消费循环。目标工作区 Core 上的跨工作区子代理尤其致命：驱动收尾时已发出结束事件，
发起方已注销远程登记、刷新运行时快照；重新拉起的一轮没有驱动、不再发结束事件，发起方也无从
重新登记，于是主对话长期显示 `idle`，而目标工作区的子代理仍在运行、甚至再次 `Reply`。

## 现状

- 远端 `run_sub_agent` 在 `sub_agent_has_reply` 检出后退出（`core-rs/src/engine/subagent.rs`），
  跨工作区路径（`remote_origin_of` 有值）发 `crossWorkspaceAgentEnded`；宿主转
  `crossWorkspaceAgentCompleted` 回到发起方 Core，`on_cross_workspace_agent_completed` 注销
  `REMOTE_AGENTS` 登记、释放并发槽位并 `emit_runtime()`（`core-rs/src/engine/subagent.rs`）。
- 发起方 `Core::is_idle_deep` 对仍登记在 `REMOTE_AGENTS` 里的跨工作区子代理一律返回非空闲；
  登记被注销后发起方会话按自身状态得出 `idle=true`（`core-rs/src/engine/runtime.rs`）。
- 目标 Core 侧「已收尾不再受理」的判据是
  `state.is_sub_agent_session() && (state.sub_agent_reply_called || state.sub_agent_driver_done)`，
  目前只在 `on_user_message` 与 `on_query_retry_requested` 两处有守卫
  （`core-rs/src/engine/turn.rs`）；以下两个自动入口没有守卫：
  - `Core::enqueue_agent_message`（`core-rs/src/engine/background.rs`）：只挡 `WorkMode::Spin`，
    空闲时把 `running=true` 并 `spawn(run_consumer)`。后台 Bash 完成通知
    （`enqueue_bash_notification`）与自动消息（含 `deliver_agent_reply` 投递的追加消息）都经它入队。
  - `Core::deliver_background_reminder`（`core-rs/src/engine/background.rs`）：只挡 `cancel`
    与 `compacting`，同样会在空闲时置 `running=true` 并起消费循环。
- 被重新拉起的一轮不是 `run_sub_agent` 驱动：此前 `run_sub_agent` 已收尾（唯一发
  `crossWorkspaceAgentEnded` 的位点是它的收尾段），这一轮结束时不再发结束事件；发起方远程登记
  已在第一次收尾时注销，没有任何重新登记通道，主对话的快照一直停在 `idle=true`。
- 证据（本机会话 `<configDir>/conversations/<工作区编码目录>/session_1797505987153_295cjsz.jsonl`，
  子代理 `sub_1797510411533_jb35wb3` 运行在 SSH 远程工作区 `<主机>:<远程工作区路径>`）：
  - 12:29:12 第一条回投（进度更新）：`_meta.param = "<主机>:<远程工作区路径>:agent:sub_1797510411533_jb35wb3"`，
    并带 `_meta.workspaceId`——当时远程登记仍在册；
  - 12:32:23 第二条回投（全流程完成）：`_meta.param = "<本机主机名>:agent:sub_1797510411533_jb35wb3"`，
    无 `workspaceId`——`from_workspace_identity`（`core-rs/src/engine/command.rs`）先查
    `remote_workspace_of(fromSessionId)`，查不到才退回 `agent_source_info`（本机 hostname），
    说明登记在 12:29:12 之后、12:32:23 之前已被注销；
  - 两条回投的 `agentId` 相同，即同一子代理在登记注销之后仍在运行。
- 现有用例覆盖了「收尾后拒收用户消息」（`core-rs/src/engine_session_tests.rs` 的
  `finished_sub_agent_rejects_user_message`），没有覆盖后台自动入口；`e2e/electron/crossWorkspaceAgent.spec.ts`
  也没有「Reply 收尾后再收到后台任务通知」的场景。

## 期望

- 已收尾子代理（`sub_agent_reply_called` 或 `sub_agent_driver_done` 为真）不再被任何后台自动入口
  重新拉起：`enqueue_agent_message` 与 `deliver_background_reminder` 与 `on_user_message` /
  `on_query_retry_requested` 同口径丢弃（不写 `agent_messages` / `pending_reminder`、不置
  `running`、不起消费循环、不落盘）。
- 未收尾的子代理会话、普通会话、spin 会话的后台完成通知与周期提醒行为不变。
- 跨工作区场景下，子代理第一次收尾后不再出现「主对话 `idle=true` 而子代理仍被拉起运行」的
  状态：后台任务结束只会让 `backgroundRunning` 归假，会话保持已收尾空闲。

## 不变量

- `crossWorkspaceAgentEnded` 仍只由 `run_sub_agent` 收尾段发出；发起方仍以
  `crossWorkspaceAgentCompleted` 为注销登记与释放槽位的唯一信号，重复 / 迟到幂等
  （`release_slot_if_held`）不变。
- `Core::is_idle_deep` / `has_busy_subagent` 对已登记远程子代理「结束事件前恒算非 idle」的口径不变；
  快照字段集合不变（`core-rs/fixtures/runtimeState.json` 不动）。
- 运行中（未收尾）子代理收到后台完成通知 / 周期提醒必须照常入队并续跑（`docs/features/background-bash.md`）；
  这正是一次「等 CI」的子代理被续跑的唯一合法路径。
- Spin 模式丢弃自动消息、`on_user_message` / `on_query_retry_requested` 的收尾守卫、子代理
  `Reply` 置位语义与落盘格式（含 `_meta`）均不变。

## 回归测试

- **RT-1**：`sub_agent_reply_called = true` 的子代理会话收到 `enqueue_bash_notification` 后，
  `agent_messages` 为空、`running` 为假、`messages` 为空、`is_session_idle` 为真、无 `queryBegin`
  事件（落点：`core-rs/src/engine_session_tests.rs` `finished_sub_agent_ignores_background_completion_notice`）。
- **RT-2**：`sub_agent_driver_done = true` 的子代理会话收到 `deliver_background_reminder` 后，
  `pending_reminder` 为空、`running` 为假、`is_session_idle` 为真、无 `queryBegin` 事件
  （落点：`core-rs/src/engine_session_tests.rs` `finished_sub_agent_ignores_background_reminder`）。
- **RT-3**：已收尾的跨工作区对话（`creator` 为带 `workspaceId` 的 agent 形态且
  `sub_agent_reply_called = true`）收到发起方追加消息（`on_agent_reply_received`）后，
  `agent_messages` 为空、`running` 为假、`is_session_idle` 为真、无 `queryBegin` 事件
  （落点：`core-rs/src/engine_cross_workspace_tests.rs` `finished_cross_workspace_subagent_discards_append_message`）。
- **RT-4**：整应用 e2e：两工作区 A/B，B 侧跨工作区子代理先起一个真实后台 Bash（`run_in_background`）
  再调用 `Reply`（进度）收尾（运行中由查询结束兜底提醒续的那一轮属合法轮次）；后台任务完成、
  会话回到 `none` 后，不得出现带后台完成通知（`Background task completed`）的新 B 侧 LLM 请求，
  页面不出现「被后台通知拉起」的应答文本
  （落点：`e2e/electron/crossWorkspaceAgent.spec.ts`
  `US-56 跨工作区子代理 Reply 收尾后，后台任务自动入口不得再拉起它（specs/defects/finished-subagent-revived-by-background-notice RT-4）`）。

## 验证记录

| 检查 | 命令 | 结果 | 备注 |
| --- | --- | --- | --- |
| 回归用例（修复前，RT-1 / RT-2） | `cd core-rs && cargo test --target x86_64-pc-windows-msvc finished_sub_agent_ignores_background -- --test-threads=1` | 红 | 2 failed：RT-1 失败在 `收尾后的子代理不得接收后台完成通知`（`agent_messages` 被写入）；RT-2 失败在 `收尾后的子代理不得写入后台任务周期提醒`（`pending_reminder` 被写入）。两条用例都在断言前已释放会话锁，失败不毒化 Mutex |
| 回归用例（修复前，RT-3） | `cd core-rs && cargo test --target x86_64-pc-windows-msvc finished_cross_workspace_subagent_discards_append_message -- --test-threads=1` | 红 | 1 failed：失败在 `已收尾的跨工作区对话不得被追加消息拉起消费循环`（`on_agent_reply_received` → `deliver_agent_reply` → `enqueue_agent_message` 把已收尾的跨工作区对话重新置运行态） |
| 回归用例（修复前，RT-4 e2e） | `npx playwright test -c e2e/playwright.config.ts --project=electron-app e2e/electron/crossWorkspaceAgent.spec.ts -g "RT-4"` | 红 | `expect(resurrectedRequests.length).toBe(0)` 失败（Received: 1）：B 侧请求摘要第 5 条的最后一条消息是 `Background task completed\nTask: bg-…`（`bgCompleted: true`），证明后台完成通知把已收尾的跨工作区对话重新拉起；同页会出现 `RESURRECTED` 文本。运行中合法的查询结束兜底提醒轮次（`<reminder> You still have 1 background bash command(s) running`）未计入该断言 |
| 回归用例（修复后，RT-1 / RT-2） | `cd core-rs && cargo test --target x86_64-pc-windows-msvc finished_sub_agent_ignores_background -- --test-threads=1` | 绿 | 2 passed / 0 failed（0.15s）：修复是 `SessionState::is_finished_sub_agent`（`core-rs/src/engine/state.rs`）作单一收尾判据；`enqueue_agent_message` 与 `deliver_background_reminder`（`core-rs/src/engine/background.rs`）在锁内丢弃并记日志；`turn.rs` 的 `on_user_message` / `on_query_retry_requested` 复用同一判据 |
| 回归用例（修复后，RT-3） | `cd core-rs && cargo test --target x86_64-pc-windows-msvc finished_cross_workspace_subagent_discards_append_message -- --test-threads=1` | 绿 | 1 passed / 0 failed（0.02s）：发起方追加消息经 `deliver_agent_reply` → `enqueue_agent_message` 被同一收尾守卫丢弃 |
| 回归用例（修复后，RT-4 e2e） | `npx playwright test -c e2e/playwright.config.ts --project=electron-app e2e/electron/crossWorkspaceAgent.spec.ts -g "RT-4"` | 绿 | 1 passed（13.7s）：后台任务完成时通知被守卫丢弃，无带 `Background task completed` 的新 B 侧 LLM 请求、页面无 `RESURRECTED` 文本、abort 状态落回 `none` |
| 既有回归（core 全量） | `cd core-rs && cargo test --target x86_64-pc-windows-msvc -- --test-threads=1` | 绿 | 1301 passed / 0 failed（525.35s），含既有 FR-008 子代理守卫、后台任务通知 / 周期提醒、跨工作区派发与回投全部用例 |
| 既有回归（e2e 整文件） | `npx playwright test -c e2e/playwright.config.ts --project=electron-app e2e/electron/crossWorkspaceAgent.spec.ts` | 绿 | 7 passed（1.2m）：一并覆盖跨工作区派发、追加消息、输入禁用与跳转、配置继承、标签页选中与跳转 |
| 静态检查 | `npm run check-types && npm run lint && npm run fmt:rust:check && npm run check-types:e2e` | 绿 | 无输出即通过；Rust 改动已跑 `npm run fmt:rust` 落格式 |
| 文档守卫 | `npm run test:unit -- docs-lint` | 绿 | 49 通过 / 0 失败（回填修复后绿行后） |
