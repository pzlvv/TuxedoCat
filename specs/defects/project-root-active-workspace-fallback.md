---
status: 已修
---

# 缺陷：`project_root` 回退遗留活动工作目录，与工作目录按会话解析的口径不一致

Core 的项目根解析在生产链路上按会话登记（`set_session_workspace` / `session_workspace`），
但 `core-rs/src/config.rs` 的 `project_root(session_id)` 在会话未登记时仍回退到
进程级活动工作目录全局值。该全局值只由遗留事件 `UiEvent.workspaceChanged` 写入，而 TS 宿主
已不再发送该事件。结果是同一份「未登记会话」事实有两种可能结果：文档与生产链路说报错，
代码在遗留事件被喂入后返回一个未经会话归属的目录，依赖它的读盘路径（对话列表）会读到
别的工作区。

## 现状

- `core-rs/src/config.rs` 的 `project_root(session_id)`：会话未登记时读取
  进程级活动工作目录全局值，非空即返回，两者皆无才返回 `Err`。
- `core-rs/src/ui_event.rs` 的 `dispatch_ui_event` 仍保留 `workspaceChanged` 分支，把
  `workspacePath` 写入进程级活动工作目录全局值；`core-rs/src/engine.rs` 的
  `on_workspace_changed` 是该写入的唯一入口。该事件不在 `UiEvent` 词汇表里
  （`src/shared/AssistantEventBus.ts`），main.rs 的注释也写明这是遗留事件。
- `core-rs/src/history.rs` 的 `load_conversation_list(workspace_path)` 在
  `workspacePath` 为 `None` 时同样回退进程级活动工作目录全局值，于是
  `UiRequest.conversationListRequested` 缺省 `workspacePath` 时会读隐藏的全局目录。
- 文档口径与之相反：[docs/architecture/events.md 第 2.2 节](../../docs/architecture/events.md#22-corerequestcore--ui请求-响应)
  写明「`project_root(sessionId)` 只按会话解析，未登记时报错」「core 不感知『当前工作目录是谁』」；
  [docs/architecture/principles.md 第 1 节](../../docs/architecture/principles.md#1-不过度-fallback)
  把 `project_root(sessionId)` 未登记报错列为「不过度 fallback」的落点。
- 生产链路当前等价：TS 宿主不发 `workspaceChanged`，进程级活动工作目录全局值恒为 `None`。
  缺口只在遗留事件被重放、旧测试桩或外部 Core 客户端喂入该事件时暴露。

复现：`Sandbox::new` 后分发
`{"type":"workspaceChanged","workspacePath":"<workspace>"}`，再查
`config::project_root("s1")`——当前返回 `Ok(<workspace>)`，而不是未登记会话应有的 `Err`。

## 期望

1. `project_root(session_id)` 只按会话登记解析：会话已登记返回登记值，未登记返回 `Err`；
   不存在任何全局目录兜底。
2. `UiEvent.workspaceChanged` 不再改变 Core 的任何目录解析——它不在 `UiEvent` 词汇表里，
   按未知事件记 log 丢弃；进程级活动工作目录全局值与 `on_workspace_changed` 从产品代码移除。
3. `UiRequest.conversationListRequested` 缺省 `workspacePath` 时返回空表，不按隐藏的
   全局目录读盘；带 `workspacePath` 时的读盘行为不变。
4. 测试夹具自行提供工作目录（按会话登记，或仅测试构建可见的默认沙箱目录），不依赖
   产品代码的全局兜底。

## 不变量

- `set_session_workspace(null / "")` 清除登记，非空值归一化后生效；`project_of` 的
  会话内存态 `project` → `meta.json` 的 `project` → `project_root` 优先级不变。
- `UiEvent.userMessageSubmitted` 携带 `workspacePath` 时仍可为**未登记**会话恢复登记，
  已有登记不被覆盖。
- `conversationListRequested` 带 `workspacePath` 的读盘结果、排序与过滤规则不变。
- 落盘格式（meta.json / JSONL / 项目清单）与帧协议不变。
- 文档仍与代码一致，`npm run test:unit -- docs-lint` 绿。

## 回归测试

- **RT-1**：分发遗留 `workspaceChanged` 后，未登记会话的 `project_root("s1")` 仍返回
  `Err`（落点：`core-rs/src/main_tests.rs` 的
  `legacy_workspace_changed_does_not_resolve_project_root`）。
- **RT-2**：工作目录里已有会话时，分发遗留 `workspaceChanged` 后
  `conversationListRequested` 不带 `workspacePath` 仍返回空表（落点：
  `core-rs/src/main_tests.rs` 的
  `conversation_list_without_workspace_path_returns_empty`）。

## 验证记录

| 检查 | 命令 | 结果 | 备注 |
| --- | --- | --- | --- |
| 回归用例（修复前） | `cargo test --manifest-path core-rs/Cargo.toml legacy_workspace_changed_does_not_resolve_project_root` | 红 | 断言「未登记会话不得回退到遗留活动工作目录」失败：`project_root("s1")` 返回 `Ok(<workspace>)` |
| 回归用例（修复前） | `cargo test --manifest-path core-rs/Cargo.toml conversation_list_without_workspace_path_returns_empty` | 红 | 回退活动目录后返回 1 条会话，期望空表 |
| 回归用例（修复后） | `cargo test --manifest-path core-rs/Cargo.toml legacy_workspace_changed_does_not_resolve_project_root` | 绿 | — |
| 回归用例（修复后） | `cargo test --manifest-path core-rs/Cargo.toml conversation_list_without_workspace_path_returns_empty` | 绿 | — |
| 既有回归 | `cargo test --manifest-path core-rs/Cargo.toml` | 绿 | 1281 passed / 0 failed |
| 生产构建 | `cargo check --manifest-path core-rs/Cargo.toml` | 绿 | 非 `cfg(test)` 构建无告警 |
| 格式 | `npm run fmt:rust:check` | 绿 | 四个 crate 的 rustfmt 基线 |
| 文档一致性 | `npm run test:unit -- docs-lint` | 绿 | docs-lint 与 docsLintLocalOnlyPaths 均通过 |
