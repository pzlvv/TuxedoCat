# 任务分解：RemoteBash 的自动 / 手动转后台机制

执行顺序：结果契约与目标去超时 → 发起方前台等待与自动转后台 → 后台任务注册表 /
通知 → 手动转后台 / 提醒 / 中止 → 提示词与卡片 → 测试与文档 → 全量验证归档。每条任务
对应 `spec.md` 的 FR，勾选状态即进度。

## 任务清单

- [x] **T001**（FR-006）：结果契约与目标 Core 去超时——`RemoteBashResult` / TS 结果类型去掉
  `timedOut`；`execute_foreground_command` / `execute_remote_bash_request` 去掉 target 超时，
  只保留完成与取消；依赖：—；完成判据：`cargo test` 的 `tools_remote_bash_tests` / `main_tests`
  与 `npm run compile-tests` 绿，事件 / standalone 文档口径可同步。
- [x] **T002**（FR-001）：发起方前台等待与自动转后台——`start_request`、前台死线、通知驱动
  判据（`should_auto_background`）、`RemoteBashOutcome::Backgrounded` 与后台等待线程；
  依赖：T001；完成判据：`tools_remote_bash_tests` 覆盖超时自动转后台、通知驱动、正常完成、
  `detach` 与转换失败取消。
- [x] **T003**（FR-003）：后台任务注册表——`bash_task` 增远程任务记录 / `register_remote_task`
  / `finish_remote_task` / 完成通知（目标身份 + 失败原因）/ 输出文件 / `on_kill`；依赖：T002；
  完成判据：`bash_task_tests` 覆盖远程任务注册、完成、中止回调、失败通知；`running_tasks_for_session`
  与 `backgroundRunning` 覆盖远程任务。
- [x] **T004**（FR-002）：手动转后台——`run_remote_bash` 复用 `MANUAL_BG` 注册与注销；
  `Backgrounded` 结果转 `auto_backgrounded` 成功文案并在 manual 时置 `pause_loop`（含兜底
  抑制）；重复 / 无匹配调用幂等；依赖：T002、T003；完成判据：
  `tools_remote_bash_tests` 覆盖手动转换、暂停、幂等。
- [x] **T005**（FR-004）：后台提醒——周期提醒与查询结束兜底提醒按任务类型分支：远程任务
  无 pid / kill 命令、无输出预览，包含目标工作区身份；本地任务输出逐字不变；依赖：T003；
  完成判据：`bash_task_tests` / `engine_cross_workspace_tests` / `engine_context_reminder_tests`
  覆盖远程提醒文案与时钟。
- [x] **T006**（FR-005）：中止 / 关闭 / 目标不可达——`abort_tasks_for_session` 调用远程任务
  `on_kill` 发取消事件；前台与后台中止范围 / 竞态 / 重复事件幂等；目标链路断开按失败通知；
  依赖：T003；完成判据：`tools_remote_bash_tests` / `engine_cross_workspace_tests` 覆盖
  中止、前台范围、竞态与不可达。
- [x] **T007**（FR-007）：提示词与卡片——`REMOTE_BASH_DETAILS` 补自动转后台 / 不轮询说明；
  `remoteBashCard.ts` 恢复运行中「转后台」按钮（Bash 与 RemoteBash 一致）；依赖：T004；
  完成判据：`prompt_tests`、`remoteBashCard.test.ts` 绿，`systemPrompt.json` 同步。
- [x] **T008**（FR-001 ～ FR-007）：夹具、单测与 e2e——更新 `AssistantEventBus.ts` 结果类型与
  TS fixtures / `crossWorkspaceRemoteBash.test.ts` / `coreRequestWaiting.test.ts`；补 Rust
  单测覆盖全部新分支；扩展 `e2e/electron/crossWorkspaceRemoteBash.spec.ts` 手动转后台 +
  完成通知；依赖：T001～T007；完成判据：`npm run test:unit`、`npm run test:core`（先
  `build:core:host`）、`npm run check-types` / `lint` / `check-types:e2e` /
  `test:e2e:electron -- crossWorkspaceRemoteBash` 绿。
- [x] **T009**（FR-001 ～ FR-007）：文档基线同步——按 `spec.md` 影响基线更新
  `docs/features/cross-workspace-remote-bash.md`、`background-bash.md`、`events.md`、
  `standalone-core.md`、`session-runtime.md`、`abort-button.md`、`compaction.md`、
  `user-stories/tools.md`、`user-stories.md`；依赖：T008；完成判据：
  `npm run test:unit -- docs-lint` 全绿。
- [x] **T010**（FR-001 ～ FR-007）：收敛归档——逐条核对 AC 并填写收敛记录、spec 改「已收敛」、
  跑 docsLint、`git mv` 归档到 `docs/archive/specs/069-remote-bash-background/`；依赖：T009；
  完成判据：归档完成且 docsLint 绿。
