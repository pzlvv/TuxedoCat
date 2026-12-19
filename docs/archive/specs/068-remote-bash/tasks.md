# 任务分解：RemoteBash 跨工作区命令执行与 Electron 能力收紧

执行顺序：Core 工具与权限 → Core 事件/执行/提示词 → 共享契约与宿主接线 → webview 卡片 →
夹具与测试 → 文档与 e2e → 收敛归档。每条任务对应 `spec.md` 的 FR，勾选状态即进度。

## 任务清单

- [x] **T001**（FR-001）：`RemoteBash` 工具定义、入参校验与执行入口——`tools.rs` 增定义/执行/
  校验/并发安全与 `ToolContext.remote_bash` 钩子，`tool_input.rs` 增 `remote_bash_fields`，
  新增 `tools/remote_bash.rs`（入参读取、detach 闸门、能力位检查、结果映射）；依赖：—；
  完成判据：`cargo test` 的工具 schema/入参用例通过，`toolSchema.json` 对照绿。
- [x] **T002**（FR-005）：权限与角色接线——`permission.rs` 的 `RemoteBash` 分支、风险命令与
  detach 逃生命中、确认文案；`is_concurrency_safe` 与 Explorer 白名单口径；依赖：T001；
  完成判据：`permission_tests` / RemoteBash 权限用例覆盖只读放行、manual 询问、risk 分流、
  auto 放行与非法入参直接拒绝。
- [x] **T003**（FR-003）：目标 Core 的 `remoteBashRequested` 执行实现——复用 Bash shell /
  PATH / 管道读取 / 超时 / 进程树终止，返回 `{ output, exitCode, canceled, timedOut }` 或
  `{ error }`；`frame_loop.rs` 列入慢请求；依赖：T001；完成判据：`main_tests` 覆盖
  dispatch 分支与慢请求判定，`tools_remote_bash_tests` 覆盖 cwd / 输出 / 退出码 / 超时 /
  detach / 非 restricted。
- [x] **T004**（FR-002、FR-004）：Core 事件与取消——`config.rs` 能力位、`Core` 取消登记表、
  `engine` 的 `RemoteBashHook` 与 `crossWorkspaceRemoteBashRequested` 发射、取消事件
  `crossWorkspaceRemoteBashCancelRequested`、`ui_event.rs` 的 `remoteBashCancelRequested`
  置位；依赖：T003；完成判据：`engine_cross_workspace_tests` 覆盖请求载荷、取消路径与
  `eventTypes.json` 双向锁定绿。
- [x] **T005**（FR-006、FR-007）：提示词与 `@` reminder——`prompt.rs` 增 `### RemoteBash`、
  `### Transfer` / `### RemoteBash` 按工具清单条件拼接；`engine/command.rs` 的 reminder
  按 `crossWorkspaceRemoteBash` 能力位补充 RemoteBash；依赖：T001、T004；完成判据：
  `prompt_tests`（工具清单过滤、RemoteBash 段、Transfer 条件段）与
  `engine_runtime_mention_tests`（双工具 reminder / 降级形态）绿。
- [x] **T006**（FR-002、FR-004、FR-006）：TS 共享契约与宿主接线——`AssistantEventBus.ts`
  四组联合类型/结果映射/能力位、`bootstrapCore.ts` / `extension.ts` / `electron/main.ts` /
  TUI / PyCharm 能力位、`crossWorkspaceRouting.ts` 的 `requestCore`、`WebViewUI.ts` 的
  `requestCrossWorkspaceRemoteBash` 与取消路由；依赖：T004；完成判据：`npm run check-types`
  绿且 `src/test/crossWorkspaceRemoteBash.test.ts` 覆盖解析/路由/取消/错误分支。
- [x] **T007**（FR-008）：webview `RemoteBash` 卡片——Bash 组件按工具名展示目标工作区、
  隐藏转后台按钮；新增 `tools/RemoteBash.tsx`、`tools/index.ts`、`itemParts.ts` 映射与
  i18n；依赖：T006；完成判据：`src/test/remoteBashCard.test.ts` 与 `npm run check-types`
  绿，卡片无「转后台」按钮且目标身份可见。
- [x] **T008**（FR-001 ～ FR-007）：夹具与既有测试适配——更新 `eventTypes.json`、
  `toolSchema.json`、`systemPrompt.json`、`helpers/fixtures.ts` 与所有 host env /
  CoreRequest 夹具；补 `core-rs/src/tools_remote_bash_tests.rs`、`engine` / `permission` /
  `prompt` / `mention` / `main` 用例；依赖：T001～T007；完成判据：`npm run test:core` 与
  `npm run test:unit` 全绿。
- [x] **T009**（FR-002、FR-003、FR-006、FR-007、FR-008）：e2e 用例——新增
  `e2e/electron/crossWorkspaceRemoteBash.spec.ts`（本地↔本地、目标解析错误、卡片与 `@`
  reminder），并在 `e2e/electron/remoteSshExecution.spec.ts` 补真实 SSH 往返；依赖：T006、
  T007；完成判据：`npm run check-types:e2e`（或 `check-types`）绿，用例按 e2e 既有夹具编译。
- [x] **T010**（FR-001 ～ FR-008）：文档基线同步——新增
  `docs/features/cross-workspace-remote-bash.md` 并登记地图；同步 `events.md`、
  `standalone-core.md`、`webview-ui.md`、`cross-workspace-agent.md`、
  `cross-workspace-transfer.md`、`background-bash.md`、`user-stories/tools.md`（US-82）、
  `user-stories/desktop.md`（US-57 / US-60）与 `user-stories.md` 附录；依赖：T001～T009；完成判据：
  `npm run test:unit -- docs-lint` 全绿且文档行数上限通过。
- [x] **T011**（FR-001 ～ FR-008）：全量验证与收敛——`npm run check-types`、`npm run lint`、
  `npm run test:unit -- docs-lint`、`npm run test:core`（先 `npm run build:core:host`）；
  填收敛记录、spec 改「已收敛」并 `git mv` 归档；依赖：T010；完成判据：上述命令全绿、
  归档目录位于 `docs/archive/specs/068-remote-bash/`。
