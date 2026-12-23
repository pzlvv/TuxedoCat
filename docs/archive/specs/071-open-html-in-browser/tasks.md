# 任务分解：Electron 侧栏文件视图双击 HTML 用系统浏览器打开

按依赖顺序推进：先分流类型与临时文件模块，再三条打开编排与失败通道，随后测试与文档同步，
最后收敛归档。对应 [spec.md](spec.md) 与 [plan.md](plan.md)。

## 任务清单

- [x] **T001**（FR-001）：`electron/fileTypes.ts` 新增 `FILE_HTML_EXTS`（`html` / `htm`）与
      `html` 打开类型，`electron/sidebar/filesPanel.ts` 的 `fileIconFor` 保持代码类图标；
      依赖：—；完成判据：`src/test/fileOpen.test.ts` 的 `classifyFileForOpen` 用例覆盖
      `.html` / `.HTM` → `html` 且其余类型不回归，`npm run test:unit -- fileOpen` 绿
- [x] **T002**（FR-001、FR-002）：`electron/fileOpen.ts` 的 `FileOpenBridge` 增必选
      `openInBrowser`，本地编排在 `kind === 'html' && source !== 'changes'` 时校验可读后以
      真实路径 `file://` 交浏览器，`source === 'changes'` 仍落内置文本 / 变更查看器；
      `electron/main.ts` 注入 `shell.openExternal` 实现；依赖：T001；完成判据：
      `src/test/fileOpen.test.ts` 本地 HTML（文件视图 → 浏览器、差异视图 → 内置查看器、
      缺失文件上抛）用例绿，`npm run check-types` 绿
- [x] **T003**（FR-003）：新增 `electron/htmlTempFiles.ts`（产品身份临时根目录 `0700`、每次
      打开唯一子目录与清洗后 basename、`0600` 落盘、失败即时回滚、退出同步清理）与
      `src/test/htmlTempFiles.test.ts`；依赖：—；完成判据：`npm run test:unit -- htmlTempFiles`
      绿（清洗 / 唯一性 / 字节一致 / 清理后文件与目录不存在）
- [x] **T004**（FR-003）：`openRemoteWorkspaceFile` 的 HTML 文件视图分支经
      `RemoteFileReader.readBytes` 读远端字节落临时文件后交浏览器，差异视图仍走内置查看器；
      依赖：T001、T002、T003；完成判据：`src/test/fileOpen.test.ts` 远程 HTML 用例绿（临时
      文件字节与远端一致、文件名保留 basename、浏览器收到 `file://` URL）
- [x] **T005**（FR-001、FR-003）：`openOverlayWorkspaceFile` 增必填 `entry: 'filesView' | 'link'`
      判别参数：文件视图 HTML 经 `reader.readDiff` 的 `after` 落临时文件交浏览器，`link` 与
      差异视图仍走内置查看器；`electron/main.ts` 的侧栏 Overlay 打开传 `filesView`、
      `electron/ElectronUIHost.ts` 的 `openOverlayFile` 传 `link`；依赖：T003、T004；
      完成判据：`src/test/fileOpen.test.ts` 的 Overlay HTML 用例绿（文件视图用 Core 内容而非
      磁盘、链接仍进文本查看器）
- [x] **T006**（FR-003）：`electron/main.ts` 的 `will-quit` 在释放 SSH 连接后调用
      `cleanupHtmlTempFiles()`；依赖：T003；完成判据：`htmlTempFiles` 单测的清理用例绿，
      且 `electron/main.ts` 退出路径调用点可 grep 到
- [x] **T007**（FR-004）：失败路径闭环——三条编排的错误上抛不吞、临时文件在浏览器拉起失败时
      即时回滚、越界 / 缺失 / SFTP / Core 视图失败均不落盘不拉起浏览器；依赖：T002、T004、T005；
      完成判据：`src/test/fileOpen.test.ts` 失败用例绿（越界、缺失、SFTP 抛错、Core
      `ok: false`、`openInBrowser` reject 后临时文件已删）
- [x] **T008**（FR-001、FR-002、FR-003）：e2e——`e2e/electron/fileExplorer.spec.ts` 增本地
      HTML 文件视图双击（stub `shell.openExternal` 断言 `file://` URL）与差异视图双击仍进
      内置查看器；`e2e/electron/remoteSshExecution.spec.ts` 增真实 SSH 远端 HTML 双击（断言
      本机临时副本内容与远端一致）；依赖：T002、T004、T005；完成判据：
      `npx playwright test -c e2e/playwright.config.ts --project=electron-app fileExplorer`
      全绿，远程用例在 `electron-ssh` 车道可收集（本机无 SSH 环境记 not-run 并在收敛记录注明）
- [x] **T009**（FR-001、FR-002、FR-003、FR-004）：文档同步——按 spec「影响基线」把 delta 并入
      `docs/features/user-stories/desktop.md`（US-38 验收 1、US-42 验收 6）、
      [docs/hosts/host-matrix.md 第 6 节](../../docs/hosts/host-matrix.md#6-宿主固有差异有意保留)「侧栏文件浏览器」行、
      [docs/hosts/electron-multi-workspace.md 第 9 节](../../docs/hosts/electron-multi-workspace.md#9-侧栏)
      的 Overlay 取数段；依赖：T001 ～ T007；
      完成判据：`npm run test:unit -- docs-lint` 绿
- [x] **T010**（FR-001 ～ FR-004）：收敛与归档——逐条 AC 对证据写 `spec.md` 的收敛记录、修正
      矩阵虚指、status 改「已收敛」、`npm run check-types && npm run lint` 与 docs-lint 复跑绿，
      `git mv specs/071-open-html-in-browser docs/archive/specs/071-open-html-in-browser`；依赖：T008、T009；
      完成判据：归档目录存在且 `npm run test:unit -- docs-lint` 绿
