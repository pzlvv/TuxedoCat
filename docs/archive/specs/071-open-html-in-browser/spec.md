---
status: 已收敛
---

# 改动规格：Electron 侧栏文件视图双击 HTML 用系统浏览器打开（含远程 SSH 与 Overlay）

Electron 宿主里，侧栏文件浏览器双击 `.html` / `.htm` 文件目前与普通代码文件同一分流，进内置 Monaco
文本查看器，看到的是源码而不是页面。本改动只把**侧栏文件视图双击**这一入口的 HTML 改成用系统默认
浏览器打开：本地工作区直接以真实路径的 `file://` 打开；远程（SSH）工作区与 Overlay（对话隔离工作
视图）把内容落成本机临时 `.html` 文件后以 `file://` 打开。对话内工具卡片 / 消息文件链接与「差异」
视图双击维持既有内置查看器不变。其它宿主（VS Code / PyCharm / TUI）不在本次范围。

## 影响基线

| 基线文档 | 章节 | 变更 | 说明 |
| --- | --- | --- | --- |
| [docs/features/user-stories/desktop.md](../../docs/features/user-stories/desktop.md) | [US-38 文件与虚拟文档预览](../../docs/features/user-stories/desktop.md#us-38-文件与虚拟文档预览) | 修改 | 验收 1 补明：文件链接指向 HTML 仍进内置查看器；HTML 的浏览器打开仅来自侧栏文件视图双击 |
| [docs/features/user-stories/desktop.md](../../docs/features/user-stories/desktop.md) | [US-42 侧栏文件浏览器](../../docs/features/user-stories/desktop.md#us-42-侧栏文件浏览器) | 修改 | 验收 6 双击分流补 HTML：文件视图（「全部」）双击走系统浏览器（本地 `file://`、远程与 Overlay 落本机临时文件）；「差异」视图双击仍进内置变更视图；图标保持代码类 |
| [docs/hosts/host-matrix.md](../../docs/hosts/host-matrix.md) | [第 6 节 宿主固有差异（有意保留）](../../docs/hosts/host-matrix.md#6-宿主固有差异有意保留) | 修改 | 「侧栏文件浏览器」行补 HTML 打开口径：文件视图双击、临时文件落盘与退出清理、失败提示通道 |
| [docs/hosts/electron-multi-workspace.md](../../docs/hosts/electron-multi-workspace.md) | [第 9 节 侧栏](../../docs/hosts/electron-multi-workspace.md#9-侧栏) | 修改 | 「Overlay 对话下的取数来源」一段补：文件视图双击 HTML 走同一 Core 视图取数，落临时文件交浏览器 |

## 用户场景与验收标准

- 场景 1：本地工作区的 HTML 从文件视图双击进系统浏览器
  - **AC-1**（FR-001）：GIVEN Electron 打开了含 `index.html` 的本地工作区 WHEN 在侧栏文件视图（「全部」模式的目录树）双击该行 THEN 系统默认浏览器被拉起打开该文件的 `file://` 地址，内置文本查看器窗口不出现（查看器窗口名额不被占用）
  - **AC-2**（FR-001）：GIVEN 同一工作区含大写扩展名 `PAGE.HTM` 与未知扩展名 `data.bin` WHEN 在文件视图分别双击 THEN `PAGE.HTM` 走系统默认浏览器，`data.bin` 仍按既有「嗅探后进文本查看器或系统应用」口径分流
  - **AC-3**（FR-001）：GIVEN 侧栏切到「差异」视图并列出有改动的 `.html` 文件 WHEN 双击该行 THEN 仍进内置查看器并落变更档（`.monaco-diff-editor` 呈现），不拉起浏览器
  - **AC-4**（FR-001）：GIVEN 对话里 Write / Read / Edit 工具卡片或消息文件链接指向 `.html`（本地或远程，带或不带行区间）WHEN 点击链接 THEN 仍按既有口径进内置查看器（文本窗口 / 变更档 / 行定位），不拉起浏览器
  - **AC-5**（FR-002）：GIVEN 本地 `report/index.html` 引用 `./style.css` 与 `images/logo.png` WHEN 在文件视图双击 THEN 打开地址是该 HTML 真实路径的 `file://` URL（未复制、未落临时文件），浏览器按相对路径从本地磁盘加载到这两个资源
  - **AC-6**（FR-001）：GIVEN 本地或远程工作区的文件树里出现 `.html` 文件 WHEN 查看该行图标与配色 THEN 与改动前一致（代码类图标）
- 场景 2：远程（SSH）工作区的 HTML 落本机临时文件后进浏览器
  - **AC-7**（FR-003）：GIVEN 已打开的远程 SSH 工作区含 `index.html` WHEN 在文件视图双击该行 THEN 系统默认浏览器被拉起打开本机临时目录下该 HTML 副本的 `file://` 地址，副本字节与远端文件一致、文件名保留 `index.html`
  - **AC-8**（FR-003）：GIVEN 同一远程 HTML WHEN 先后两次在文件视图双击 THEN 两次打开的是路径不同的两个临时文件，不复用前一次副本
  - **AC-9**（FR-003）：GIVEN 远程 HTML 已在浏览器打开 WHEN 关闭该 HTML 所属的工作区 THEN 已落盘的临时文件仍在，浏览器刷新仍呈现该页面
  - **AC-10**（FR-003）：GIVEN 本次运行打开过远程或 Overlay 的 HTML WHEN 退出应用 THEN 本次运行创建的全部临时 HTML 文件与所在子目录被删除
- 场景 3：Overlay（对话隔离工作视图）的 HTML
  - **AC-11**（FR-001）：GIVEN Overlay 对话里的 `index.html` 相对磁盘被修改或为对话内新建 WHEN 在侧栏文件视图双击该行 THEN 浏览器打开该 HTML 的临时副本，其内容是该对话视图里的版本（与 Overlay 双击其它类型的 Core 只读取数同源），不是磁盘旧版
  - **AC-12**（FR-001）：GIVEN Overlay 对话里的工具卡片或消息文件链接指向 `.html` WHEN 点击链接 THEN 仍按既有口径进内置内容窗口（Core 视图取数 + Monaco），不拉起浏览器
- 场景 4：失败路径
  - **AC-13**（FR-004）：GIVEN 本地 HTML 路径越出工作区根或文件不存在 WHEN 在文件视图双击 THEN 不拉起浏览器、不落临时文件，主进程记日志并弹「无法打开「<路径>」」提示框（detail 为错误原文）
  - **AC-14**（FR-004）：GIVEN 远程 HTML 不存在或 SFTP 读取失败 WHEN 在文件视图双击 THEN 不落临时文件、不拉起浏览器，弹「无法打开」提示框（detail 为错误原文）
  - **AC-15**（FR-004）：GIVEN Overlay 对话视图不可用（Core 不可用或视图建不起来）WHEN 在文件视图双击该 HTML THEN 不落临时文件、不拉起浏览器，弹「无法打开」提示框（detail 含原因）
  - **AC-16**（FR-004）：GIVEN 拉起系统默认浏览器失败（`shell.openExternal` reject）WHEN 打开 HTML THEN 不静默，弹「无法打开」提示框（detail 含错误原文）

## 功能需求

### FR-001：HTML 只在侧栏文件视图双击时交系统浏览器

Electron 宿主中，侧栏文件浏览器的**文件视图**（「全部」模式的目录树）双击 `.html` / `.htm`（扩展名
大小写不敏感）时交系统默认浏览器打开，不再进内置文本查看器；本地工作区、远程（SSH）工作区与
Overlay 对话三种来源采用同一分流规则。

下列入口与模式保持既有行为，不由本改动改变：

- 「差异」视图双击 HTML：仍进内置查看器并落变更档（与 HEAD 的对比保留在应用内）；
- 对话内工具卡片与消息里的文件链接（含 Overlay 会话的链接，本地与远程）：仍按既有口径进内置
  查看器（文本 / 变更 / 内容窗口），初始视图与行目标语义不变；
- HTML 在文件树中的图标与配色保持现状（代码类）；未知扩展名的嗅探分流与 Markdown / 图片 / 文本 /
  二进制既有分流不变（「文档」视图只列 Markdown，不涉及 HTML）。

### FR-002：本地工作区的 HTML 以真实路径 `file://` 打开

本地工作区的 HTML 以该文件真实路径的 `file://` 地址交系统默认浏览器：不复制、不改写内容、不落临时
文件，页面引用的相对资源（CSS / JS / 图片）由浏览器直接从本地磁盘加载。打开前确认路径落在工作区根
内（与其它类型双击同一越界校验）且文件存在可读。

### FR-003：远程 SSH 与 Overlay 的 HTML 落本机临时文件后打开

远程（SSH）工作区与 Overlay 对话的 HTML 由宿主写到本机临时目录下应用专属子目录中的临时 `.html`
文件，再以该文件的 `file://` 地址交系统默认浏览器：

- 远程 SSH 工作区：经既有 SSH / SFTP 会话读取远端文件的原始字节并按原字节落盘（不做编码转换），
  浏览器不接触 SSH 凭据；
- Overlay 对话：经既有 Core 只读请求读取该对话视图里的文件内容（与 Overlay 双击其它类型同一份
  取数），浏览器呈现的是视图内容而不是磁盘上的旧版；
- 临时文件保留原文件名（basename）；每次打开生成独立的新文件，不复用此前打开的副本；
- 临时文件落在仅当前用户可访问的应用专属临时子目录下；
- 生命周期：工作区关闭不删除临时文件（浏览器里已打开的页面仍可刷新）；应用正常退出时删除本次
  运行创建的全部临时文件与子目录；异常退出（崩溃 / 被强杀）留下的副本由系统临时目录机制回收。

### FR-004：打开失败的反馈

文件视图双击打开 HTML 失败（路径越界、文件不存在、不可读、SSH / SFTP 失败、Core 视图取数失败、
临时文件写失败、拉起浏览器失败）不静默：主进程记日志并弹自绘提示框「无法打开「<路径>」」，detail
为错误原文（与既有侧栏打开失败同一通道）。HTML 不属于「不支持打开」类型，不套用远程二进制 /
Overlay 二进制的静默忽略语义。

## 边界与错误路径

- 远程 / Overlay 的 HTML 若引用相对 CSS / JS / 图片，这些资源不随 HTML 落盘，浏览器里加载不到
  （页面结构仍可读）；需要完整资源加载时另有方案（见非目标）。
- 临时副本是打开时刻的快照：远端或视图里的文件之后变化，需重新在文件视图双击打开才看到新内容
  （每次打开新建副本，不复用旧文件）。
- 同一 HTML 多次双击会累积多个临时副本，全部在应用退出时统一清理；应用运行期间不逐个删除，避免
  浏览器里已打开的标签页刷新失败。
- 系统临时目录不可写时不退回其它目录静默落盘，按 FR-004 提示框。
- 拉起系统默认浏览器是非阻塞调用：浏览器未启动完宿主即返回，宿主不等待浏览器退出。
- 打开 HTML 不占用内置查看器窗口名额，也不顶替现存查看器窗口；内置查看器随源文件自动刷新（US-38
  验收 6）的语义不适用于浏览器打开的 HTML。
- 侧栏目录行双击不触发打开（既有行为）；越界路径在拉起浏览器与落临时文件之前拒绝。
- 本地 HTML 走 `file://` 时，页面里的 ES module 与 `fetch` 受浏览器对 `file://` 源的跨源限制。

## 非目标

- 对话内工具卡片 / 消息文件链接的 HTML 浏览器打开：保持内置查看器（后续如需按来源区分再开 spec）。
- 「差异」视图双击 HTML 交浏览器：保留应用内变更对比。
- 远程 / Overlay HTML 的相对资源随页面落盘（下载同目录其它文件，或起本机回环 HTTP 服务代理远端
  工作区）：后续 spec。
- 本地 HTML 走本机回环 HTTP 服务以绕开 `file://` 的 ES module / `fetch` 限制：不做。
- 应用内嵌浏览器窗口（BrowserWindow）呈现 HTML：统一交系统默认浏览器。
- 浏览器内页面的自动刷新 / 热重载：手动刷新或重新双击打开即可。
- 其它宿主（VS Code / PyCharm / TUI）的 HTML 打开行为：不变。
- HTML 之外的预览分流（Markdown / 图片 / 文本 / 二进制 / 未知扩展名嗅探）：不变。

## 对需求基线的影响

- 修改 [US-38 文件与虚拟文档预览](../../docs/features/user-stories/desktop.md#us-38-文件与虚拟文档预览)
  验收 1：文件链接指向 HTML 仍进内置查看器；HTML 的浏览器打开仅由侧栏文件视图双击触发。
- 修改 [US-42 侧栏文件浏览器](../../docs/features/user-stories/desktop.md#us-42-侧栏文件浏览器)
  验收 6：双击分流补 HTML——文件视图（「全部」模式）双击 `.html` / `.htm`：本地以真实路径
  `file://` 交系统默认浏览器，远程 SSH 与 Overlay 对话落本机临时文件后交系统浏览器；「差异」视图
  双击仍进内置变更视图；图标保持代码类。
- 不新增 US（验收面在既有 US-38 / US-42 上扩展）；e2e 在既有 ui / electron / ssh 车道的 US-42 /
  US-38 用例集内补用例，不需要豁免登记。

## 追溯矩阵

| 需求 | 实现落点 | 测试落点 | 覆盖 |
| --- | --- | --- | --- |
| FR-001 | `electron/fileTypes.ts`（HTML 打开类型）、`electron/fileOpen.ts`（本地 / 远程 / Overlay 分流）、`electron/sidebar/filesPanel.ts`（HTML 保持代码类图标） | `src/test/fileOpen.test.ts`（分流 / 各入口 / 差异视图与链接保持内置查看器）；`e2e/electron/fileExplorer.spec.ts`（本地文件视图双击、差异视图仍进内置查看器）；`e2e/electron/remoteSshExecution.spec.ts`（真实 SSH 远程双击） | 自动 |
| FR-002 | `electron/fileOpen.ts` 本地 HTML 分支（真实路径 `file://` 交 `shell.openExternal`） | `src/test/fileOpen.test.ts`（bridge 注入断言地址）；`e2e/electron/fileExplorer.spec.ts`（stub 浏览器拉起断言 URL） | 自动 |
| FR-003 | `electron/fileOpen.ts`（远程 SFTP 读字节 / Overlay Core 取数后落临时文件）、`electron/htmlTempFiles.ts`（临时子目录、唯一文件名、退出清理）、`electron/main.ts`（退出清理接线） | `src/test/htmlTempFiles.test.ts`；`src/test/fileOpen.test.ts`（远程与 Overlay 分流、独立副本、回滚）；`e2e/electron/fileExplorer.spec.ts`；`e2e/electron/remoteSshExecution.spec.ts`（真实 SSH 远程副本内容与远端一致） | 自动 |
| FR-004 | `electron/main.ts`（`sidebar:files-open` / `sidebar:files-open-overlay` 的失败提示框）、`electron/fileOpen.ts`（失败上抛与浏览器拉起失败回滚） | `src/test/fileOpen.test.ts`（越界 / 缺失 / SFTP 失败 / Core 视图失败 / 浏览器拉起失败）；`e2e/electron/fileExplorer.spec.ts`（打开失败弹「无法打开」提示框且不拉起浏览器） | 自动 |

## 待澄清

## 收敛记录

- 已满足：
  - AC-1 / AC-2 / AC-5 / AC-6（FR-001、FR-002）：`electron/fileTypes.ts` 新增 `FILE_HTML_EXTS`，`classifyFileForOpen` 先于代码类返回 `html`；`electron/fileOpen.ts` 的 `openLocalWorkspaceFile` 在 `kind === 'html' && source !== 'changes'` 时经 `fs.promises.stat` 校验是普通文件后 `openInBrowser(pathToFileURL(abs).href)`（不复制、不落临时文件）；`electron/main.ts` 注入 `openInBrowser` → `shell.openExternal`；`electron/sidebar/filesPanel.ts` 的 `fileIconFor` 对 HTML 仍回代码类图标。证据：`src/test/fileOpen.test.ts`（`html 分流为 html`、`htm 分流为 html`、`本地 html 文件视图 → 浏览器出口`、`本地 html 打开地址是真实路径的 file:// URL`、`本地大写 .HTM 同样走浏览器`）；`e2e/electron/fileExplorer.spec.ts`「US-42 specs/071 文件视图双击 HTML 交系统浏览器」。
  - AC-3 / AC-4 / AC-12（FR-001）：差异视图双击（`source === 'changes'`）落内置文本查看器的变更档并带 `diffSource`；`ElectronUIHost.openFile` 的本地 / 远程链接分支未改（HTML 落 Monaco，初始视图与行目标照旧）；Overlay 链接入口以必填 `entry: 'link'` 传入 `openOverlayWorkspaceFile`，仍走内置文本查看器并保留初始视图与 Edit 行目标（不选中）。证据：`src/test/fileOpen.test.ts`（`本地 html 差异视图仍走文本查看器`、`本地 html 差异视图落变更档并带本地 diffSource`、`远程 html 差异视图仍走文本查看器并落变更档`、`Overlay html 对话链接仍走内置文本查看器`、`Overlay html 对话链接保留变更档与 Edit 行目标（不选中）`）；`e2e/electron/fileExplorer.spec.ts`「US-42 specs/071 差异视图双击 HTML 仍进内置查看器」。
  - AC-7 / AC-8 / AC-9 / AC-10（FR-003）：远程经 `RemoteFileReader.readBytes` 读远端原始字节，由 `electron/htmlTempFiles.ts` 的 `writeHtmlTempFile` 落 `<tmp>/<EXTENSION_NAME>-html-open/<时间戳>-<UUID>/<basename>`（每次打开独立子目录与文件、保留 basename、`0700` / `0600`），再以 `pathToFileURL` 交 `openInBrowser`；工作区关闭不触发清理（只有 `electron/main.ts` 的 `will-quit` 调 `cleanupHtmlTempFiles()`），清理只删本进程登记的文件、空根才移除。证据：`src/test/fileOpen.test.ts`（`远程 html 落本机应用临时目录并保留原 basename`、`远程 html 临时副本字节与远端一致`、`远程 html 每次打开生成独立的新临时文件`）；`src/test/htmlTempFiles.test.ts`（17 项：清洗 / 字节一致 / 独立文件 / 退出清理 / 不误删其它实例文件）；`e2e/electron/remoteSshExecution.spec.ts`「US-42 specs/071 远程 HTML 文件视图双击」（真实 SSH 远端通过）。
  - AC-11（FR-001、FR-003）：Overlay 文件视图双击沿用 `reader.readDiff(rel)` 的一次 Core 取数，用其中的视图内容（`after`）落临时副本交浏览器，不读磁盘；视图取数失败时不落盘、不拉起浏览器。证据：`src/test/fileOpen.test.ts`（`Overlay html 文件视图 → 浏览器出口`、`Overlay html 临时副本内容来自 Core 视图而非磁盘`、`Overlay html 视图取数失败上抛且不打开浏览器`）。
  - AC-13 / AC-14 / AC-15 / AC-16（FR-004）：三条编排的错误（越界、缺失、SFTP 失败、Core `ok: false`、临时目录写失败、浏览器拉起失败）一律上抛到 `electron/main.ts` 两个 IPC 处理器既有的 catch（日志 + 「无法打开「<路径>」」提示框，detail 为错误原文）；浏览器拉起失败时 `removeHtmlTempFile` 即时回滚刚写的副本；HTML 不落入「不支持打开」的静默忽略语义。证据：`src/test/fileOpen.test.ts`（`本地 html 不存在时不拉起浏览器并上抛 ENOENT`、`远程 html 读失败时不拉起浏览器并上抛原错误`、`浏览器拉起失败原样上抛`、`浏览器拉起失败时临时副本即时回滚`）；`e2e/electron/fileExplorer.spec.ts`「US-42 specs/071 文件视图双击 HTML 失败：不拉起浏览器，弹「无法打开」提示框」（断言提示框文案、`ENOENT` detail 与浏览器调用为空）。
  - 影响基线 4 处 delta 已并入：US-38 验收 1、US-42 验收 6、[docs/hosts/host-matrix.md 第 6 节](../../docs/hosts/host-matrix.md#6-宿主固有差异有意保留)「侧栏文件浏览器」行、[docs/hosts/electron-multi-workspace.md 第 9 节](../../docs/hosts/electron-multi-workspace.md#9-侧栏) Overlay 取数段；无新增文档、无新增事件 / 契约成员。
  - 验证：`npm run check-types`、`npm run check-types:e2e`、`npm run lint` 绿；`npm run test:unit -- fileOpen`（100 通过）、`npm run test:unit -- htmlTempFiles`（17 通过）、`npm run test:unit -- docs-lint` 绿；`npx playwright test -c e2e/playwright.config.ts --project=electron-app fileExplorer -g "specs/071"`（3 条通过）、`--project=electron-ssh remoteSshExecution -g "specs/071"`（1 条通过，真实 SSH 远端）。
- 偏差：无实现偏差。收敛时按实际落点把追溯矩阵的 FR-001 / FR-003 / FR-004 测试列写准（远程用例在 `e2e/electron/remoteSshExecution.spec.ts`；Overlay 由 `src/test/fileOpen.test.ts` 单测覆盖、无 Overlay e2e；FR-004 补了提示框 e2e）。
- 未做：无（T001 ～ T010 全部完成）。
