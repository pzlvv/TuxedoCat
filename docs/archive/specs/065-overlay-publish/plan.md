# 实施方案：Overlay 分支发布（publish）

## 1. 技术方案

publish 的唯一一致性判据是 `baseBranch === viewBranch`。实现拆成两条 git 执行链：

| 侧 | 执行体 | 为什么 |
| --- | --- | --- |
| 视图 | `work_view_changes::GitView`（经常驻挂载代理） | 视图只在代理的私有挂载命名空间里；Core 自己 spawn 的 git 看到的是真实磁盘 |
| 真实仓库 | `work_view_publish::DiskGit`（`git -C <workspace>`） | Core 的路径就是真实磁盘，工作树 / index / 当前分支都不需要改 |

流程：

1. `workViewPublishStateRequested`：`overlay_owner` → `ensure_work_view` → 繁忙闸门 →
   `DiskGit::repo_shape` + `base_branch` / `base_commit` + `GitView::publish_facts`；
   只比较两边分支名，返回 `PublishState`（字段全必选，没有用 `null`）。
2. `workViewPublishRequested`：同样的前置检查 → `begin_publish`（publishing 标记）→
   `workView_publish::publish`：
   - 校验目标分支名 + 不存在 + 无 `refs/heads` 前缀冲突；
   - `GitView::bundle_create`（base tip 在视图对象库里才用作 `--not`，否则完整 bundle）；
   - `DiskGit::unbundle` 只写对象；
   - `git update-ref --stdin` 的 `create refs/heads/<name> <view-head>` 原子创建；
   - 校验 ref tip，清理 bundle。
3. 繁忙闸门：`Core::is_session_idle`（含本地子代理）+ 后台 Bash（递归子代理）+
   `is_publishing` + `active_ops`。
4. 视图稳定性：
   - `begin_publish` 置 publishing；`ensure_work_view` 在 publishing 时回 `ViewUnavailable`；
   - `workViewFileIoRequested` 走 `begin_view_op`（在途计数），发布前置要求 0；
   - `release` / `remove` 在 publishing 时起线程等待发布结束再拆视图。

## 2. 受影响模块与契约

| 文件 | 变更 |
| --- | --- |
| `core-rs/src/work_view_publish.rs` | 新增：`PublishState` / `PublishOutcome` / `DiskGit` / `PublishView` trait / 状态与发布算法 |
| `core-rs/src/work_view_publish_tests.rs` | 新增：临时真实 git 仓库的 10 条发布逻辑用例 |
| `core-rs/src/work_view_changes.rs` | `GitView::publish_facts` / `bundle_create`；`Runner` 读分支 / HEAD / status |
| `core-rs/src/work_view_linux.rs` | publishing / active_ops 守卫；`publish_state` / `publish`；release/remove 延后 |
| `core-rs/src/work_view_unsupported.rs` | 同签名占位 |
| `core-rs/src/work_view.rs` | 重导出 |
| `core-rs/src/main.rs` | 两个 UiRequest 分支、`is_slow_ui_request`、繁忙闸门、文件 IO 守卫 |
| `core-rs/src/engine.rs` | `ensure_work_view` 在 publishing 时 fail-closed |
| `src/shared/workViewPublish.ts` | 新增叶子形状（避免 webview tsconfig 拉入 Node 链） |
| `src/shared/AssistantEventBus.ts` | 两个 UiRequest + 结果映射；重导出 publish 形状 |
| `src/host/coreFacts.ts` | 两个请求包装 |
| `src/host/webviewMessages.ts` | 2 条上行 + 2 条下行消息 |
| `src/host/ui/webviewMessageHandler.ts` | 两个处理器；错误兜底 |
| `src/webview/OverlayPublish.tsx` | 按钮 / 右键菜单 / 分支名弹框 / 成功与错误 |
| `src/webview/App.tsx` | 头部入口；`conversationStorage` / publish state 状态 |
| `src/webview/hooks/useMessageHandler.ts`、`handlers/conversationHandlers.ts` | 收下 `conversationLoaded.metadata.storage` 与 publish 状态 / 结果 |
| `src/webview/i18n/{zh,en}.ts` | 文案 |
| `e2e/helpers/fakeHost.ts` | publish 状态 / 结果脚本；`initialSessionId` 注入 |
| `e2e/webview/overlayPublish.spec.ts` | 5 条 UI E2E（单 / 多视图、blocked、branch-exists、入口显隐） |
| `src/test/overlayPublishHost.test.ts` | 宿主翻译 / 错误兜底 |

## 3. 被否决的替代方案

- **publish 顺手创建 commit**：用户明确 publish 不做 commit；视图必须先在对话里提交。
- **直接写真实工作树**：会覆盖用户未提交改动、没有历史、无法 review；分支模式把冲突交给 base 对话。
- **快进 / 覆盖已有分支**：用户要求目标分支必须新建；原子 `create` 是无冲突的唯一路径。
- **校验 tip / 祖先 / 分叉**：用户明确只要求 base 与视图当前分支同名；其余由 base 对话解决。
- **native 宿主菜单**：同一条交互要在 Electron 多视图与 VS Code 单视图出现；共享 webview 自绘菜单只写一份。
- **Core 自己跑视图 git**：Core 不在挂载命名空间里，会看到真实磁盘（ADR-0018）。

## 4. 宪章检查

- **分层与依赖**：publish 形状放 `src/shared/workViewPublish.ts`（叶子，无 Node / 宿主 import）；webview 只发 wire、host 只翻译、Core 是 git 事实唯一 owner。**通过**。
- **架构铁律 1（不过度 fallback）**：视图 / 代理 / git 失败一律 blocked 或失败结果，不退化成读磁盘、不静默 no-op。**通过**。
- **铁律 2（不让接口可选）**：`PublishState` / `PublishOutcome` 字段全必选，没有用 `null`；UiRequest / webview 消息全必填。**通过**。
- **铁律 3（core 描述事实，UI 决定表现）**：base/view 分支、reason、suggestedBranch 都是 Core 事实；webview 只取本地化文案与开关弹框。**通过**。
- **铁律 4（一份事实一个写入点）**：分支 / HEAD / ref 由 Core 读；真实 ref 只由 `DiskGit` 的原子 `create` 写；视图写路径不变。**通过**。
- **Core 行为与落盘格式同步义务**：不新增会话落盘格式；bundle 是视图外临时文件，ref 是真实仓库的普通分支。**不涉及新增落盘格式**。
- **文档同步义务**：新增 `docs/core/overlay-publish.md`，同步 conversation-work-view、standalone-core、events、host-ui-modules、host-info、US-81 与 e2e 映射；docs-lint 作为独立任务。**通过**。

## 5. 测试策略

- Core 逻辑：`work_view_publish_tests.rs` 用真实临时 git 仓库锁 branch match / mismatch / detached /
  no-commits / 分歧 tip / 新建分支 / 同名拒绝 / invalid / prefix conflict / 原子 create /
  non-git / worktree / LFS / submodule / 空 base 分支。
- 真 overlay：`work_view_tests.rs` 新增一条经代理写视图、提交、publish，再断言真实仓库分支出现且
  两侧 HEAD / 工作树不变（overlay 不可用时按既有口径跳过）；另加 `publishing` / `active_ops` /
  release 延后的守卫用例（不需要挂载，Linux 上始终运行）。
- 宿主：`overlayPublishHost.test.ts` 锁两条 wire → UiRequest 的翻译、会话回包与错误兜底。
- UI E2E：`e2e/webview/overlayPublish.spec.ts` 在单视图与多视图 `hostInfo` 下跑右键菜单、ready /
  blocked、branch-exists、入口显隐。
- 全链路（真实 overlay + git + 宿主）需要 mount proxy 与可写仓库，CI e2e 车道不提供，按既有
  overlay 豁免口径登记；真实 overlay 的语义由 `work_view_tests` 在可用环境锁定。
