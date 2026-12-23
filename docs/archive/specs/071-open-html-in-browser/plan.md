# 实施方案：Electron 侧栏文件视图双击 HTML 用系统浏览器打开

对应 [spec.md](spec.md)。技术路线：把 `.html` / `.htm` 从代码类扩展名里拆出为独立的 `html`
打开类型，在 `electron/fileOpen.ts` 的三条打开编排（本地 / 远程 / Overlay）里只对**文件视图
（`source !== 'changes'`）**短路到浏览器出口；本地直接 `file://` 真实路径，远程与 Overlay
先把内容落到本机临时 HTML 文件再 `file://`；对话链接走 `ElectronUIHost` 自己的分支，不经过
这条短路，行为不变。

## 技术方案

**1. 打开类型（`electron/fileTypes.ts`）**

新增 `FILE_HTML_EXTS`（`html` / `htm`），从 `FILE_CODE_EXTS` 移出；
`classifyFileForOpen` 在代码类判定之前返回 `'html'`；`FileOpenKind` 增加 `'html'`。
图标着色与扩展名集合是同一份根：`electron/sidebar/filesPanel.ts` 的 `fileIconFor` 对
`FILE_HTML_EXTS` 仍返回代码类图标（`ficon-code` + `FICON_FILE_CODE`），保持 spec FR-001 的
「图标与配色不变」。

**2. 浏览器出口（`electron/fileOpen.ts` 的 `FileOpenBridge`）**

`FileOpenBridge` 增必选成员 `openInBrowser(url: string): Promise<void>`；`main.ts` 注入
`shell.openExternal(url)`（FR-002 要求以 `file://` 地址交系统默认浏览器，不复用
`openWithSystemApp` 的 `shell.openPath`——后者按扩展名关联应用，不保证是浏览器）。
URL 由 `pathToFileURL(abs).href` 生成（Windows 盘符 / 中文路径由 Node 统一转义）。

**3. 本地 / 远程 / Overlay 三条编排**

- `openLocalWorkspaceFile`：`kind === 'html' && source !== 'changes'` 时先 `fs.promises.stat`
  确认文件存在且是普通文件（缺失 / 非文件直接抛错 → FR-004 的提示框通道），再
  `bridge.openInBrowser(file://真实路径)`；不读内容、不落临时文件（FR-002）。
  `source === 'changes'` 仍按文本走进内置查看器（差异视图双击保留 diff，FR-001）。
- `openRemoteWorkspaceFile`：`kind === 'html' && source !== 'changes'` 时经注入的
  `RemoteFileReader.readBytes` 读远端原始字节（复用既有 SFTP 读原语，浏览器不接触 SSH 凭据），
  调临时文件模块落盘，再 `bridge.openInBrowser(file://临时路径)`（FR-003）。
- `openOverlayWorkspaceFile`：签名增加必填判别参数 `entry: 'filesView' | 'link'`
  （侧栏 `sidebar:files-open-overlay` 传 `filesView`，`ElectronUIHost.openOverlayFile` 传
  `link`）。`kind === 'html' && entry === 'filesView' && source !== 'changes'` 时调既有
  `reader.readDiff(rel)` 取视图内容（`after`，与 Overlay 双击其它类型同一份取数，一次请求），
  落临时文件后交浏览器；`link` 与 `changes` 仍走既有的内置文本 / 变更查看器（FR-001）。
  三条编排里 `kind === 'html'` 在非浏览器分支都按文本处理（并入既有 `textual` / 文本查看器
  分支），不计算额外的初始化差异逻辑。

**4. 临时文件（新增 `electron/htmlTempFiles.ts`）**

纯 Node 模块（不 import electron，可单测）：

- 根目录：`<os.tmpdir()>/<EXTENSION_NAME>-html-open`（产品身份取 `src/config/project.ts`，
  不写字面量；`mkdir` 带 `0700`）；
- 每次打开新建唯一子目录 `<时间戳>-<randomUUID>`，文件名为清洗后的原 basename（保留
  `index.html` 之类的原名；只把 Windows 非法字符 / 控制字符换成 `_`，空名兜底
  `index.html`），写盘模式 `0600`；
- 模块级登记本次进程创建的全部文件路径；`removeHtmlTempFile(path)` 供「浏览器拉起失败」时
  即时回滚刚写的副本；`cleanupHtmlTempFiles()` 同步删除本次创建的全部文件、子目录与空根目录
  （失败只忽略——退出路径不能抛）。`main.ts` 的 `will-quit` 在释放 SSH 连接之后调用它，
  满足「工作区关闭不删、应用退出删除」。

**5. 失败通道（FR-004）**

`fileOpen` 的编排不吞错：越界、缺失、SFTP / Core 取数失败、临时文件写失败、浏览器拉起失败
一律上抛。`main.ts` 两个 IPC 处理器已有的 catch 会把非「不支持打开」错误落日志并弹
「无法打开「<路径>」」提示框，错误原文进 detail；无需新增分支。`sidebar:files-open-overlay`
与 `sidebar:files-open` 同一通道。

**6. 测试**

- 单测：`src/test/fileOpen.test.ts` 扩展 `classifyFileForOpen` 的 HTML 分流、本地 / 远程 /
  Overlay 的 HTML 浏览器出口、差异视图与链接保持内置查看器、失败路径；新增
  `src/test/htmlTempFiles.test.ts` 覆盖清洗、唯一性、字节落盘、退出清理。
- e2e：`e2e/electron/fileExplorer.spec.ts` 增本地 HTML（文件视图双击 + stub
  `shell.openExternal` 断言 `file://` URL；差异视图双击仍进内置查看器）；
  `e2e/electron/remoteSshExecution.spec.ts` 增真实 SSH 远端 HTML 双击（断言打开的是本机
  临时副本、内容与远端字节一致、文件名保留 basename）。

## 受影响模块与契约

| 模块 / 文件 | 改动 | 契约影响 |
| --- | --- | --- |
| `electron/fileTypes.ts` | 修改：新增 `FILE_HTML_EXTS`、`FileOpenKind` 增加 `html` | 无（宿主内部纯数据） |
| `electron/sidebar/filesPanel.ts` | 修改：HTML 仍走代码类图标 | 无 |
| `electron/fileOpen.ts` | 修改：`FileOpenBridge.openInBrowser` 新增必选成员；三条编排的 HTML 分流；`openOverlayWorkspaceFile` 增加 `entry` 参数 | 无跨宿主契约（`UIHost.openFile` 签名与语义不变） |
| `electron/htmlTempFiles.ts` | 新增：临时目录 / 文件名清洗 / 落盘与清理 | 无 |
| `electron/main.ts` | 修改：bridge 注入 `openInBrowser`；Overlay 侧栏打开传 `filesView`；`will-quit` 调 `cleanupHtmlTempFiles` | 无 |
| `electron/ElectronUIHost.ts` | 修改：`openOverlayFile` 调编排时传 `link`（其余链接分支不改） | 无 |
| `src/test/fileOpen.test.ts` | 修改：HTML 分流 / 出口 / 失败用例 | 无 |
| `src/test/htmlTempFiles.test.ts` | 新增：临时文件模块单测 | 无 |
| `e2e/electron/fileExplorer.spec.ts`、`e2e/electron/remoteSshExecution.spec.ts` | 修改：本地与真实 SSH 的 HTML 双击用例 | 无 |
| `docs/features/user-stories/desktop.md`、`docs/hosts/host-matrix.md`、`docs/hosts/electron-multi-workspace.md` | 修改：delta 并入 4 处基线 | 无 |

## 宪章检查

- [x] 分层与依赖（[AGENTS.md 第 1 节](../../AGENTS.md#1-分层与依赖评审必查)）：改动全在 `electron/`（宿主实现）与测试；新增的
      `htmlTempFiles.ts` 只依赖 Node 内置模块与 `src/config/project.ts`（共享叶子层常量），
      不 import `vscode` / `electron`；`src/shared/` 与 `src/host/` 不动，无宿主嗅探。
- [x] 架构铁律（[AGENTS.md 第 4 节](../../AGENTS.md#4-架构铁律docsarchitectureprinciplesmddocsarchitectureprinciplesmd)）：`openInBrowser` 为必选成员（「没有」用 `null` /
      判别联合，不引入可选参数）；`entry: 'filesView' | 'link'` 用必填判别联合而不是可选布尔；
      不新增 fallback——临时目录不可写 / 浏览器拉起失败一律上抛到既有提示框；临时文件路径
      只有 `htmlTempFiles.ts` 一个写入点；默认值（临时根目录基于 `EXTENSION_NAME`）单一来源。
- [x] Core 行为与落盘格式同步义务（[AGENTS.md 第 5 节](../../AGENTS.md#5-工作流)）：不涉及——不改 `core-rs/`，不改
      `src/shared/history/` 与会话落盘格式；临时 HTML 文件不是会话落盘格式。
- [x] 文档同步义务（[AGENTS.md 第 0 节](../../AGENTS.md#0-文档要求)）：delta 落 4 处——US-38 验收 1、US-42 验收 6、
      [docs/hosts/host-matrix.md 第 6 节](../../docs/hosts/host-matrix.md#6-宿主固有差异有意保留)「侧栏文件浏览器」行、
      [docs/hosts/electron-multi-workspace.md 第 9 节](../../docs/hosts/electron-multi-workspace.md#9-侧栏)
      的 Overlay 取数段；无新增文档与地图登记；不新增事件 / 契约成员，`docs/architecture/events.md`
      不动。

## 被否决的替代方案

- **远程 HTML 走本机回环 HTTP 服务代理 SFTP**（上一版 spec 的方案）：能加载相对资源，但要引
  入端口、令牌、媒体类型、访问范围与生命周期一整套状态机；评审后按用户要求改为本机临时文件，
  代价是相对资源加载不到（已写进 spec 非目标）。
- **复用 `openWithSystemApp`（`shell.openPath`）打开 HTML**：按扩展名关联应用，不保证是浏览器；
  spec FR-002 / FR-003 要求以 `file://` 地址交系统默认浏览器，故新增 `openInBrowser` 走
  `shell.openExternal`。
- **把「是否浏览器打开」塞进 `openSourceForLink` / 用 `lineTarget === null` 推断入口**：入口
  来源（文件视图双击 vs 对话链接）是独立事实，不从别的字段反推；用 `entry` 判别参数显式传入。
- **启动时清扫整个临时目录**：会误删并发运行的另一实例正在使用的副本；只清理本进程登记的文件，
  崩溃残留交给系统临时目录机制（spec 边界已写）。
