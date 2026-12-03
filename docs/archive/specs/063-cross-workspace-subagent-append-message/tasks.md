# 任务分解：跨工作区子代理的追加消息投递

执行顺序：契约与宿主接线（T001）→ 发起方 Core（T002）→ 目标 Core 鉴权与 From 头
（T003–T004）→ 提示词（T005）→ 文档同步（T006）→ e2e（T007）→ 全量验证（T008）→
收敛归档（T009）。指向 `spec.md` / `plan.md`。

## 任务清单

- [x] **T001**（FR-001、FR-002）：`AssistantEventBus.ts` 加 `CoreEvent.crossWorkspaceAgentAppendMessageRequested` 成员；`WebViewUI.ts` 加 handler 映射与 link 表路由方法；`src/test/helpers/fixtures.ts` 夹具补成员；依赖：—；完成判据：`npm run check-types` 绿（handler 映射的穷举性由编译保证）。
- [x] **T002**（FR-001）：`engine.rs` 的 `deliver_agent_reply` 把 `remote_workspace_of` 命中分支改为 emit 新事件 + `Ok(())`；engine_tests 的 RT-1 / RT-2 改写为投递成功路径（事件载荷断言 + 工具返回 message 原文 + 不发回投事件的自激环守卫）；依赖：T001；完成判据：`cargo test --manifest-path core-rs/Cargo.toml -- reply_` 绿且含改写后的 RT-1 / RT-2。
- [x] **T003**（FR-002）：`on_agent_reply_received` 加 creator 写入鉴权（跨工作区子代理落点会话 + from 不匹配 → 记日志丢弃）；engine_tests 新增受理与拒绝两条用例；依赖：T002；完成判据：`cargo test --manifest-path core-rs/Cargo.toml -- append_message` 绿。
- [x] **T004**（FR-002）：`build_auto_message` 加 `core` + 落点会话参数，新增 `from_workspace_identity` 单点派生（回投登记表 → creator.workspaceId）；engine_tests 新增 From 头 `_meta` 断言用例（发起方身份 + workspaceId）；依赖：T003；完成判据：`cargo test --manifest-path core-rs/Cargo.toml -- from_workspace` 绿。
- [x] **T005**（FR-003）：`prompt.rs` 核心原则 / `Agent` 工具说明 / `Reply` 段三处改写；`fixtures/systemPrompt.json` 同步；`prompt_tests.rs` RT-4 反向改写（必须含跨工作区可投递承诺、不得残留收窄句）；依赖：—；完成判据：`cargo test --manifest-path core-rs/Cargo.toml -- prompt_tests reply_promise` 绿。
- [x] **T006**（影响基线）：`docs/architecture/events.md` 2.1 表加行（触发点列点名 `engine.rs`）；`docs/features/cross-workspace-agent.md` 的 FR-003 / 3.2 / [第 4 节](../../docs/features/cross-workspace-agent.md#4-边界与错误路径)修订；依赖：T002–T005；完成判据：`npm run test:unit -- docs-lint` 绿。
- [x] **T007**（对需求基线）：`e2e/electron/crossWorkspaceAgent.spec.ts` 补「追加消息到达目标工作区对话」用例；依赖：T001–T004；完成判据：`npm run test:e2e -- --project=electron crossWorkspaceAgent` 绿（本地跑）。
- [x] **T008**（全量验证）：`npm run check-types`、`npm run lint`、`npm run test:unit -- docs-lint`、`npm run test:core`；依赖：T001–T007；完成判据：四项全绿。
- [x] **T009**（收敛）：spec 收敛记录三分类 + 反向对照；删除 [docs/architecture/open-questions.md](../../docs/architecture/open-questions.md) 的「跨工作区子代理的追加消息投递」条目；status 改「已收敛」后 `git mv` 整目录归档 `docs/archive/specs/063-cross-workspace-subagent-append-message`；依赖：T008；完成判据：归档后 `npm run test:unit -- docs-lint` 仍绿。
