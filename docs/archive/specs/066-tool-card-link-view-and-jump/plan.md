# 实施方案：工具卡片链接按来源决定初始视图与行定位

本方案落实 [spec.md](spec.md)：在 `openFile` 链路显式携带链接来源（Read / Edit / 其它），
宿主据此在本地 / 远端 / Overlay 三条打开路径上决定初始视图，并把「定位行区间 + 是否选中」
作为一份行目标（`LineTarget`）下发到 Monaco / Markdown 查看器窗口。定位只在首次呈现对应
视图时执行一次，随后切档不重复触发。

## 技术方案

### 1. 契约与来源透传

- `src/host/webviewMessages.ts` 新增导出类型
  `OpenFileLinkSource = 'read' | 'edit' | 'other'`；`WebviewToHostMessage` 的 `openFile` 成员
  增加**必填**字段 `linkSource: OpenFileLinkSource`（不新增消息类型）。
- `src/host/UIHost.ts` 的 `openFile` 契约追加必填第四参
  `linkSource: OpenFileLinkSource`（成员全必选；不改成可选参数）。
- `WebviewMessageHandler.handleOpenFile` 原样转发 `linkSource`（与 `selectedLines`、来源视图
  一并传）；日志带上来来源。
- webview 生产者显式给出：`ReadFile` → `'read'`、`EditFile` → `'edit'`、其余
  （`WriteFile` / `Bash` 持久化输出 / `persistedOutput` / `MessageItems` 文件消息）→ `'other'`。
- VS Code / PyCharm 宿主不消费该值：`VSCodeUIHost.openFile` 接受并忽略第四参；PyCharm 的
  Kotlin 侧按 JSON 取既有字段，未知字段自然忽略。

### 2. 打开来源与初始视图

- `electron/fileOpen.ts` 的 `OpenSource` 扩展为
  `'tree' | 'changes' | 'toolLink' | 'readLink' | 'editLink'`，并新增纯函数：
  - `openSourceForLink(linkSource)`：`read → readLink`、`edit → editLink`、`other → toolLink`；
  - `lineTargetForLink(linkSource, target)`：无 target 回 `null`，否则
    `{ start, end, select: linkSource !== 'edit' }`（Edit 恒不选中）。
- `resolveInitialView`：`tree` 与 `readLink` 恒 `full`；`changes` / `toolLink` / `editLink`
  在新增文件落 `full`、非新增落 `changes`。非 git 工作区由调用方保持既有 `full` +
  `diffSource: null` 分支。
- `FileOpenBridge` 的 `openMarkdownViewer` / `openTextViewer` 入参把
  `selectedLines` 换成 `lineTarget: LineTarget | null`；`openOverlayWorkspaceFile` 同步接受
  `LineTarget | null`（侧栏双击传 `null`）。
- `ElectronUIHost.openFile` 用上述纯函数算出 `source` 与 `lineTarget`，本地 / 远端 /
  Overlay 三个分支共用；`openMonacoWindow` / `openMarkdownPreviewWindow` 的 init 增加
  `lineTarget: LineTarget | null`，经 `monaco-init` / `markdown-init` 下发。

### 3. 行目标与查看器定位

- 新增纯模块 `electron/monaco/lineTarget.ts`（不依赖 Monaco / DOM，可被主进程与页面两侧
  导入、单测直接驱动）：
  - `LineTarget { start; end; select }`；
  - `parseLineTarget(unknown)`：非法载荷回 `null`；
  - `clampLineTarget(target, lineCount)`：1-based 夹紧（起点 ≥ 1、终点 ≥ 起点、不超过总行数）。
- `electron/monaco/monacoSetup.ts` 用一份实现替换旧的 `revealLines`：
  - `revealLineTarget(editor, target)`：夹紧后 `revealLineInCenter`（Immediate），`select`
    为真时选区覆盖首行行首到末行行尾（含端点行，修正单行选区为空的问题）；为假时不设选区。
  - `revealDiffLineTarget(diffEditor, target)`：夹紧后在修改侧 `revealLineInCenter`，不选中。
- `electron/monaco/main.ts`：用一次性的 `pendingLineTarget` 承接打开时的定位；初始落全文时
  在首次 `initView` 消费，初始落变更档时在首次 diff 渲染消费；`showFullView` 重建全文
  编辑器、切档回放 diff 都不再传目标。
- `electron/monaco/markdownMain.ts`：初始档位改为
  `changes && canDiff ? 'changes' : (lineTarget ? 'full' : 'rendered')`（Edit 带行号也先落
  变更档）；全文档首次建编辑器与变更档首次建 DiffEditor 各自消费一次
  `pendingLineTarget`，切档重建不重复定位。

### 4. 测试策略

- 单测：`fileOpen.test.ts` 补 `openSourceForLink` / `lineTargetForLink` /
  `resolveInitialView` 新组合与 Overlay 行目标透传；新增 `monacoLineTarget.test.ts` 锁
  `parseLineTarget` / `clampLineTarget`；`openFileViewContext.test.ts` 锁 `linkSource` 透传
  到 `UIHost.openFile` 第四参。
- e2e（`e2e/electron/preview.spec.ts`）：git 仓内 Read 链接落全文并选中读到的行、Edit 链接
  落变更档并滚到编辑段且无选区、非 git Edit 落全文并定位、Markdown Edit 落变更档；
  远端（`remoteSshExecution.spec.ts`）与 Overlay 既有卡片链接用例按新口径调整。

## 受影响模块与契约

| 模块 / 文件 | 改动 | 契约影响 |
| --- | --- | --- |
| `src/host/webviewMessages.ts` | 修改 | 新增 `OpenFileLinkSource`；`openFile` 载荷新增必填 `linkSource` |
| `src/host/UIHost.ts` | 修改 | `openFile` 新增必填第四参 `linkSource` |
| `src/host/ui/webviewMessageHandler.ts` | 修改 | `openFile` 转发 `linkSource` |
| `src/VSCodeUIHost.ts` | 修改 | 接受并忽略 `linkSource`（行为不变） |
| `src/webview/tools/ReadFile.tsx`、`EditFile.tsx`、`WriteFile.tsx`、`Bash.tsx`、`persistedOutput.tsx`、`src/webview/messages/MessageItems.tsx` | 修改 | 生产者给出 `linkSource` |
| `electron/fileOpen.ts` | 修改 | `OpenSource` 新增 `readLink` / `editLink`；bridge 入参 `lineTarget` |
| `electron/monaco/lineTarget.ts` | 新增 | 纯类型与夹紧 / 解析 |
| `electron/ElectronUIHost.ts` | 修改 | 本地 / 远端 / Overlay 打开按来源决定初始视图与行目标 |
| `electron/main.ts` | 修改 | 侧栏 bridge 传 `lineTarget`；内部 `openFile` 调 `'other'` |
| `electron/monaco/monacoSetup.ts`、`main.ts`、`markdownMain.ts` | 修改 | 一次性行目标定位与选中 / 仅定位 |
| `docs/**`（US-38 / contracts / host-matrix） | 修改 | as-built 规格同步（delta 并入） |

## 宪章检查

- [x] 分层与依赖（[AGENTS.md 第 1 节](../../AGENTS.md#1-分层与依赖评审必查)）：`src/shared/` 未动；`UIHost` 契约只在 `src/host/`；
      `electron/monaco/lineTarget.ts` 是纯模块，不 import 宿主 API；不做 `host.kind` 嗅探，
      来源差异经消息字段与契约参数表达。
- [x] 架构铁律（[AGENTS.md 第 4 节](../../AGENTS.md#4-架构铁律docsarchitectureprinciplesmddocsarchitectureprinciplesmd)）：`linkSource` 与 `openFile` 第四参均必选；来源映射与
      行夹紧各只有一份纯函数；不改默认值来源；无静默降级（找不到 git 上下文仍按既有非 git
      口径，不猜来源）。
- [x] Core 行为与落盘格式同步义务（[AGENTS.md 第 5 节](../../AGENTS.md#5-工作流)）：不涉及——不改 core-rs / 工具语义 /
      落盘格式，Read / Edit 产出的 `startLine` / `endLine` / `selectedLines` 事实不变。
- [x] 文档同步义务（[AGENTS.md 第 0 节](../../AGENTS.md#0-文档要求)）：实施后同步 US-38 验收 1 / 8、
      [contracts.md 第 1 节](../../docs/architecture/contracts.md#1-uihost对话-webview-的宿主能力)、
      [host-matrix.md 第 2 节](../../docs/hosts/host-matrix.md#2-electronuihost) /
      [第 3 节](../../docs/hosts/host-matrix.md#3-uihost-实现对照表) /
      [第 6 节](../../docs/hosts/host-matrix.md#6-宿主固有差异有意保留)，
      并跑 `npm run test:unit -- docs-lint`。

## 被否决的替代方案

1. **新增独立消息类型（如 `openReadFile` / `openEditFile`）**：会把 webview 消息类型数与
   分发器拆成三份，且后续来源扩展要继续加类型；在既有 `openFile` 上增加一个来源字段更小、
   更单一职责。
2. **从 `selectedLines` 有无反推 Read / Edit**：Read 不带 `offset` 时没有行区间、Edit 正常
   都带 `startLine` / `endLine`，两者在形状上不可分；从形状猜来源会在边界上判错。
3. **变更档用 `revealFirstDiff()` 代替编辑行**：文件可能有多处改动，用户点 Edit 卡片想看
   的是本次编辑段，首个 diff 不一定是它；Edit 的 `startLine` / `endLine` 是现成事实。
4. **变更档用 `setSelection` 高亮编辑行**：只读 diff 视图无选区需求，且 spec 明确 Edit 不
   选中；只用 `revealLineInCenter` 定位。
5. **把行目标留在 `selectedLines` 里再加一个 `select` 布尔**：两个字段的组合有非法态；
   单一 `LineTarget` 对象（含 `select`）是一份完整事实。
