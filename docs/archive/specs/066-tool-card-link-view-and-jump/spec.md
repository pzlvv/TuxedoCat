---
status: 已收敛
---

# 改动规格：工具卡片链接按来源决定初始视图与行定位

在 Electron 宿主里点击工具卡片上的文件链接时，当前所有卡片都被当作同一个「工具卡片
链接」来源：git 仓库内非新增文件一律先落变更档，Read 与 Edit 表现完全相同；Edit 链接
带的编辑行号在变更档里不起作用，Read 链接带了 offset / limit 时若初始落变更档也看不到
行选中。本改动把链接来源（Read / Edit / 其它）纳入打开请求：Read 链接优先全文并按读到
的行号定位选中；Edit 链接优先变更并在变更画面里定位到编辑段（不选中）；非 git 工作区
的 Edit 链接回落到全文并定位到编辑段。VS Code 与 PyCharm 宿主的打开行为保持不变。

## 影响基线

| 基线文档 | 章节 | 变更 | 说明 |
| --- | --- | --- | --- |
| [docs/features/user-stories/desktop.md](../../docs/features/user-stories/desktop.md) | [US-38 文件与虚拟文档预览](../../docs/features/user-stories/desktop.md#us-38-文件与虚拟文档预览) | 修改 | 验收 1 / 8 补工具卡片链接按来源决定初始视图；补 Read 选中行区间与 Edit 定位不选中的语义 |
| [docs/architecture/contracts.md](../../docs/architecture/contracts.md) | [第 1 节 UIHost：对话 webview 的宿主能力](../../docs/architecture/contracts.md#1-uihost对话-webview-的宿主能力) | 修改 | `openFile` 契约增加必填的链接来源参数，成员全必选 |
| [docs/hosts/host-matrix.md](../../docs/hosts/host-matrix.md) | [第 3 节 UIHost 实现对照表](../../docs/hosts/host-matrix.md#3-uihost-实现对照表) | 修改 | `openFile` 行补链接来源与 Electron 的初始视图 / 定位口径；VS Code 忽略来源 |
| [docs/hosts/host-matrix.md](../../docs/hosts/host-matrix.md) | [第 6 节 宿主固有差异（有意保留）](../../docs/hosts/host-matrix.md#6-宿主固有差异有意保留) | 修改 | 查看器行：工具卡片链接初始视图按 Read / Edit / 其它区分，Read 选中、Edit 仅定位 |

## 用户场景与验收标准

- 场景 1：初始视图按链接来源决定（Electron，git 仓库内非新增文件）
  - **AC-1**（FR-001）：GIVEN git 工作区内已跟踪且相对 HEAD 有改动的文本文件 WHEN 点击 Read 卡片的路径链接 THEN 查看器落在全文档（`全文` 状态按钮处于选中态），不出现 `.monaco-diff-editor`
  - **AC-2**（FR-001）：GIVEN 同一文本文件 WHEN 点击 Edit 卡片的路径链接 THEN 查看器落在变更档并显示左右对比（`变更` 状态按钮处于选中态且可点）
  - **AC-3**（FR-001）：GIVEN 已跟踪且有改动的 Markdown 文件 WHEN 点击 Edit 卡片的路径链接 THEN Markdown 预览窗口落在变更档（正文区是 `.monaco-diff-editor`），不因带行号退回全文档
  - **AC-4**（FR-001）：GIVEN 已跟踪且无改动的文本文件 WHEN 点击 Edit 卡片链接 THEN 落变更档并显示「没有改动」空态（既有 AC-2 口径）
- 场景 2：新增文件与非 git 工作区
  - **AC-5**（FR-001）：GIVEN 工作区在 git 仓库内、目标文件是新增（未跟踪 / 无 HEAD 版本）WHEN 点击 Edit 或 Read 卡片链接 THEN 查看器落全文档（不落空白 diff），且 Edit 链接仍定位到编辑段
  - **AC-6**（FR-001）：GIVEN 工作区不在 git 仓库内 WHEN 点击 Read 或 Edit 卡片链接 THEN 查看器落全文档，变更按钮置灰并提示「不在 git 仓库内，无法显示变更」（既有 AC-9 口径）；Edit 链接定位到编辑段
- 场景 3：行定位与选中
  - **AC-7**（FR-002）：GIVEN Read 卡片带 `offset` / `limit` WHEN 点击其路径链接 THEN 查看器落在全文档并选中该 1-based 行区间（含端点），首行滚入视口
  - **AC-8**（FR-002）：GIVEN Read 卡片不带 `offset` / `limit` WHEN 点击其路径链接 THEN 查看器落在全文档且不创建任何选区
  - **AC-9**（FR-003）：GIVEN Edit 卡片带编辑行号（`startLine` / `endLine`）WHEN 在变更档打开 THEN 视口滚到编辑段所在行（修改侧），且不创建选区
  - **AC-10**（FR-003）：GIVEN Edit 卡片带编辑行号 WHEN 在全文视图打开（非 git / 新增文件）THEN 视口滚到编辑段起始行，且不创建选区
  - **AC-11**（FR-003）：GIVEN Edit 卡片带编辑行号、文件是 Markdown WHEN 在变更档打开 THEN 视口滚到编辑段所在行，且不创建选区
  - **AC-12**（FR-003）：GIVEN 查看器已按链接定位 WHEN 用户手动滚动或切换视图档位再切回 THEN 定位不重复触发，不把视口重新拉回定位行
- 场景 4：链接来源之外的既有行为不变
  - **AC-13**（FR-001）：GIVEN 非新增 git 文本文件 WHEN 点击 Write 卡片、Bash 持久化输出或消息里的文件链接 THEN 仍按既有工具卡片口径落变更档
  - **AC-14**（FR-004）：GIVEN VS Code 或 PyCharm 宿主 WHEN 点击 Read / Edit 卡片链接 THEN 行为与改动前一致（编辑器打开并选中行号区间），不因新增来源字段改变
- 场景 5：远端与 Overlay
  - **AC-15**（FR-005）：GIVEN 远端（SSH）git 工作区里已跟踪且有改动的文件 WHEN 点击 Read 链接 THEN 落全文档；WHEN 点击 Edit 链接 THEN 落变更档并定位到编辑段（两侧原文仍经 SSH 取回）
  - **AC-16**（FR-005）：GIVEN Overlay 对话里的文件链接 WHEN 点击 Read / Edit 链接 THEN 与本地同一口径按来源决定全文 / 变更与非 git 回落；内容仍来自对话叠加视图

## 功能需求

### FR-001：工具卡片链接的初始视图按来源区分

Electron 宿主打开工具卡片链接时按链接来源区分初始视图，且不区分本地、远端与 Overlay：

| 链接来源 | git 非新增 | git 新增（无 HEAD 版本） | 非 git 工作区 |
| --- | --- | --- | --- |
| Read | 全文 | 全文 | 全文 |
| Edit | 变更 | 全文 | 全文 |
| 其它（Write / 持久化输出 / 消息文件链接） | 变更 | 全文 | 全文 |

- Markdown 文件在「全文」口径下再叠既有规则：不带行目标落渲染档，带行目标（Read 行区间或
  Edit 编辑行）落全文档（源文）以便定位；「变更」口径不变，落变更档。
- 「是否新增」仍由宿主按 git 口径（`hasHeadVersion` / 视图里的 HEAD）判定一次，不从行号或
  路径形态推断。
- 非 git 工作区的变更按钮仍置灰并提示「不在 git 仓库内，无法显示变更」，不渲染空白 diff。
- VS Code 与 PyCharm 宿主不消费链接来源，保持既有打开并选中行号的行为。

### FR-002：Read 链接的行定位与选中

- Read 链接带 1-based 行区间（`offset` / `limit` 派生）时，在全文档视图滚动到该区间并把
  整个区间设为选区（含端点行）。
- Read 链接不带行区间时不做选区，也不额外滚动。
- Markdown 预览窗口的 Read 链接与文本查看器同一语义：带行区间落全文档并选中，不带落渲染档。
- 行区间越界时夹紧到文件有效行范围（起始不小于 1、结束不小于起始、不超过末行），不抛错。

### FR-003：Edit 链接的定位与不选中

- Edit 链接带编辑行号（`startLine` / `endLine`）时：
  - 变更档：在 diff 渲染完成后把视口滚到编辑段所在行（修改侧对应行），不创建选区；
  - 全文视图（非 git / 新增文件 / 用户切回全文）：把编辑段起始行滚入视口，不创建选区。
- Markdown 预览窗口的变更档与全文档档按同一口径定位，不创建选区。
- 没有编辑行号（历史数据缺 `startLine` / `endLine`）时不定位，落查看器默认位置；变更档
  没有可对比改动时落「没有改动」空态，不尝试定位。
- 定位只在打开时首次呈现对应视图时执行一次；用户之后切档再切回不重复触发，既有滚动 /
  视图状态记忆不被重置。

### FR-004：打开请求携带链接来源

webview 到宿主的 `openFile` 消息与 `UIHost.openFile` 契约增加必填的链接来源（Read / Edit /
其它），由 webview 各链接生产者显式给出，宿主不得从路径、扩展名或是否有行号反推来源。
宿主内部调用（侧栏打开、Overlay 兜底等）按「其它」传入。不新增 webview 消息类型。
消息形状变更只增加字段，既有字段（`filePath`、`selectedLines`）语义不变。

### FR-005：远端与 Overlay 沿用同一来源判定

- 远端（SSH）工作区：来源判定与本地同一口径；git 事实上仍走远端 git 口径，变更两侧原文
  仍经 SSH exec + SFTP 取回；工作区外或非 git 工作区按非 git 处理。
- Overlay 对话：来源判定与本地同一口径；内容与「视图里的 HEAD 版本」仍由 Core 从视图读出，
  非 git 视图按非 git 处理。
- 图片与二进制打开路径不受来源影响。

## 边界与错误路径

- 行号越界（小于 1、结束小于起始、超过文件总行数）：夹紧到有效范围后定位，不抛错。
- 目标行不在当前视图（例如文件在定位前被外部改短）：夹紧到末行，不空白。
- 变更档没有可对比改动（相对 HEAD 一致）：显示「没有改动」空态，不定位。
- 变更档取数失败（git 命令失败 / 远端断链）：显示既有错误文案，不定位、不静默空态。
- 文件不可读（ENOENT / SFTP 失败）：沿用既有兜底窗口（内容为错误说明），初始落全文档、
  不做行定位。
- 新增文件无 HEAD 版本：任何来源都落全文；Edit 链接仍定位编辑段。
- 工作区外路径（非 git 上下文）：按非 git 处理，`canDiff` 为假、初始落全文、按钮置灰。
- 同一文件在多个工作区出现：归属沿用既有解析（活动项优先），不因来源判定改变。

## 非目标

- 不改变 VS Code、PyCharm、TUI 宿主的打开行为（它们忽略链接来源）。
- 不改变 Write 卡片、Bash 持久化输出、消息文件链接的初始视图口径（仍按「其它」）。
- 不把工具卡片的 diff 下沉到 Electron 宿主（`ElectronUIHost.showDiff` 仍为空实现）。
- 不做变更档内的逐 hunk 跳转（上一处 / 下一处差异）。
- 不改变侧栏文件浏览器与「全部变更」视图的双击打开行为。
- 不在变更档里支持文本选区（只读对比视图只定位、不选中）。

## 对需求基线的影响

修改 [US-38 文件与虚拟文档预览](../../docs/features/user-stories/desktop.md#us-38-文件与虚拟文档预览)
的验收 1 与 8：工具卡片链接不再统一按「非新增落变更」处理，改为按 Read / Edit / 其它
来源区分初始视图，并补 Read 选中行区间与 Edit 定位（不选中）的语义。无新增 US，e2e 用例
补进既有 `e2e/electron/preview.spec.ts` 与远端 / Overlay 相关用例。

## 追溯矩阵

| 需求 | 实现落点 | 测试落点 | 覆盖 |
| --- | --- | --- | --- |
| FR-001 | `src/host/webviewMessages.ts`、`src/host/ui/webviewMessageHandler.ts`、`electron/fileOpen.ts`、`electron/ElectronUIHost.ts` | `src/test/fileOpen.test.ts`、`e2e/electron/preview.spec.ts` | 自动 |
| FR-002 | `electron/monaco/monacoSetup.ts`、`electron/monaco/main.ts`、`electron/monaco/markdownMain.ts` | `src/test/monacoLineTarget.test.ts`、`e2e/electron/preview.spec.ts` | 自动 |
| FR-003 | `electron/monaco/monacoSetup.ts`、`electron/monaco/main.ts`、`electron/monaco/markdownMain.ts` | `src/test/monacoLineTarget.test.ts`、`e2e/electron/preview.spec.ts` | 自动 |
| FR-004 | `src/host/webviewMessages.ts`、`src/host/UIHost.ts`、`src/host/ui/webviewMessageHandler.ts`、`src/webview/tools/ReadFile.tsx`、`src/webview/tools/EditFile.tsx` | `src/test/openFileViewContext.test.ts`、`src/test/readFileCard.test.ts` | 自动 |
| FR-005 | `electron/fileOpen.ts`、`electron/ElectronUIHost.ts` | `e2e/electron/remoteSshExecution.spec.ts`、`e2e/electron/overlayMountProxyRemote.spec.ts` | 自动 |

## 待澄清

（无）

## 收敛记录

- 已满足：
  - AC-1 / AC-13 / AC-14（FR-001）：`electron/fileOpen.ts` 的 `openSourceForLink` / `resolveInitialView`（`read → readLink → 恒 full`；`other → toolLink` 沿用非新增落变更），单测 `src/test/fileOpen.test.ts` 覆盖全部来源 × 新增组合与映射；本地 e2e `e2e/electron/preview.spec.ts` 的「US-38 specs/066 Read 卡片链接：git 非新增文件落全文并选中读取的行区间」；远端 e2e `e2e/electron/remoteSshExecution.spec.ts` 的「US-38 specs/066 远程工作区：Read 卡片链接落全文，Edit 卡片链接落变更档并定位」。VS Code 宿主 `src/VSCodeUIHost.ts` 仅接受并忽略 `linkSource`，行为未改。
  - AC-2 / AC-3 / AC-4（FR-001）：Edit 链接映射为 `editLink` + 非新增落 `changes`（单测 + e2e「US-38 specs/066 Edit 卡片链接：git 非新增落变更档并定位编辑行（不选中）」与「US-38 specs/066 Markdown Edit 链接：git 非新增落变更档并定位编辑行」）；相对 HEAD 无改动的「没有改动」空态仍走既有 `buildDiffResult` / `renderDiffReply` 分支，既有 e2e「US-38 specs/040 AC-2/FR-001 没有改动的文件点变更显示空态（不是空白编辑器）」保持绿。
  - AC-5 / AC-6（FR-001）：新增文件与非 git 工作区落全文（单测 `editLink + 新增 → full`、`resolveInitialView` 非新增对照；e2e「US-38 specs/066 Edit 卡片链接：git 仓库内新增文件落全文并定位编辑段」与「US-38 specs/066 Edit 卡片链接：非 git 工作区落全文并定位编辑段（不选中）」）。
  - AC-7 / AC-8（FR-002）：`electron/monaco/monacoSetup.ts` 的 `revealLineTarget`（夹紧 + 全行区间选区，修正单行空选区），e2e Read 用例断言第 85-86 行均被 `.selected-text` 覆盖；无 offset 的 Read 用例断言无 `.selected-text`。
  - AC-9 / AC-10 / AC-11（FR-003）：`revealDiffLineTarget` / `revealLineTarget` 在 `select: false` 下只 `revealLineInCenter`；e2e 三条 Edit 用例分别断言变更档（文本）、全文（非 git）、变更档（Markdown）视口定位到编辑行且无选区；`electron/monaco/markdownMain.ts` 初始档位改为「可变更且入口是变更 → 变更」优先于行目标。
  - AC-12（FR-003）：`pendingLineTarget` 只在首次呈现对应视图消费一次；e2e Edit（git）用例在落变更档后切「全文」再切回「变更」，断言第 95 行不再被拉回视口。
  - AC-15（FR-005）：真实 SSH 远端 e2e 用例通过：Read 链接落全文且「变更」按钮可用，Edit 链接落变更档并定位修改侧第 90 行、无选区。
  - AC-16（FR-005）：Overlay 编排复用同一 `openSourceForLink` / `lineTargetForLink` / `resolveInitialView`，`src/test/fileOpen.test.ts` 覆盖 Overlay 行目标透传与初始视图；Overlay 远端 e2e 本机因 `e2e/environments.json` 缺 `ssh.sudoPasswordRequired` 段无法启动（既有环境限制），由 CI 的 `e2e-ssh` 车道覆盖。
- 偏差：无。实现与 spec 一致；`FileOpenBridge` / `monaco-init` / `markdown-init` 的内部行目标载荷由 `selectedLines` 收成 `LineTarget`（仅 Electron 窗口内部形状，非跨宿主契约）。
- 未做：无。T001 ～ T009 全部完成。

验证：`npm run check-types`、`npm run check-types:e2e`、`npm run lint`、`npm run test:unit`（含 docs-lint）、`npm run build:monaco`、`npm run build:webview`、`npm run build:electron` 全绿；本地 `electron-app` 车道 `e2e/electron/preview.spec.ts` 既有 19 条（18 通过 + 1 条断言口径修正后单跑通过）与 specs/066 新增 / 更新用例通过；真实 SSH 车道 specs/066 远端用例通过；Overlay 用例本机 skipped（缺 `ssh.sudoPasswordRequired`，CI 覆盖）。
