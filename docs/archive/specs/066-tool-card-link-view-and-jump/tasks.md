# 任务分解：工具卡片链接按来源决定初始视图与行定位

按「契约 → 宿主来源判定 → 查看器定位 → 测试 → 文档」顺序推进；每条完成即勾选。
需求与验收见同目录 [spec.md](spec.md)，技术方案见 [plan.md](plan.md)。

## 任务清单

- [x] **T001**（FR-004）：`webviewMessages.ts` 新增 `OpenFileLinkSource` 与 `openFile.linkSource`，`UIHost.openFile` 追加必填第四参，`WebviewMessageHandler` 转发并记日志，`VSCodeUIHost` 忽略该参，所有 webview 生产者（ReadFile → `read`、EditFile → `edit`、Write/Bash/persistedOutput/MessageItems → `other`）显式传入；依赖：—；完成判据：`npm run check-types` 绿（缺字段的调用点编译报错），`src/test/openFileViewContext.test.ts` 断言第四参透传。
- [x] **T002**（FR-001、FR-003、FR-005）：新增 `electron/monaco/lineTarget.ts`（`LineTarget` / `parseLineTarget` / `clampLineTarget`）；`electron/fileOpen.ts` 扩展 `OpenSource` 并新增 `openSourceForLink` / `lineTargetForLink`、改 `resolveInitialView`、bridge 入参改 `lineTarget`；`ElectronUIHost` 本地 / 远端 / Overlay 三个分支按来源给 `initialView` 与 `lineTarget`；`electron/main.ts` 侧栏 bridge 与内部 `openFile` 调用点同步；依赖：T001；完成判据：`npm run check-types:electron` 绿，`src/test/fileOpen.test.ts` 覆盖新来源映射与行目标。
- [x] **T003**（FR-002、FR-003）：`electron/monaco/monacoSetup.ts` 以 `revealLineTarget` / `revealDiffLineTarget` 替换 `revealLines`（夹紧、Immediate 滚动、Read 全行区间选中、Edit 不选中）；`electron/monaco/main.ts` 用一次性 `pendingLineTarget` 在首次全文 / 首次变更渲染定位，切档不重复；依赖：T002；完成判据：`npm run build:monaco` 产物构建通过、`npm run check-types:electron` 绿。
- [x] **T004**（FR-001、FR-002、FR-003）：`electron/monaco/markdownMain.ts` 初始档位改为「可变更且入口是变更 → 变更；否则有行目标 → 全文档；否则渲染」，首建编辑器 / 首建 DiffEditor 各消费一次行目标（Read 选中、Edit 仅定位）；依赖：T003；完成判据：`npm run build:monaco` 通过，Markdown 相关 e2e 用例绿。
- [x] **T005**（FR-001、FR-002、FR-003、FR-004）：单测：`src/test/fileOpen.test.ts` 补 `openSourceForLink` / `lineTargetForLink` / `resolveInitialView` 新组合与 Overlay 行目标；新增 `src/test/monacoLineTarget.test.ts` 覆盖解析与夹紧；`src/test/openFileViewContext.test.ts` 补 `linkSource` 透传；依赖：T002、T003；完成判据：`npm run test:unit -- fileOpen`、`npm run test:unit -- monaco-line-target`、`npm run test:unit -- open-file-view-context` 全绿。
- [x] **T006**（FR-001、FR-002、FR-003）：本地 e2e（`e2e/electron/preview.spec.ts`）：git 仓内 Read 链接（带 offset/limit）落全文并选中行区间；git 仓内 Edit 链接落变更档并滚到编辑段、无选区；非 git Edit 链接落全文并定位编辑段、无选区；Markdown Edit 链接落变更档；依赖：T004；完成判据：`npx playwright test -c e2e/playwright.config.ts --project=electron-app e2e/electron/preview.spec.ts` 全绿。
- [x] **T007**（FR-005）：远端 / Overlay e2e 用例按新口径更新：`e2e/electron/remoteSshExecution.spec.ts` 的卡片链接用例改为 Read 落全文、Edit 落变更档（带定位断言）；Overlay 卡片链接用例回归；依赖：T004；完成判据：对应 playwright 用例（本地可跑项）绿，SSH 车道在 CI 覆盖。
- [x] **T008**（文档同步）：按 spec 影响基线修订 [desktop.md US-38](../../docs/features/user-stories/desktop.md#us-38-文件与虚拟文档预览) 验收 1 / 8、[contracts.md 第 1 节](../../docs/architecture/contracts.md#1-uihost对话-webview-的宿主能力)、[host-matrix.md 第 2 节](../../docs/hosts/host-matrix.md#2-electronuihost) / [第 3 节](../../docs/hosts/host-matrix.md#3-uihost-实现对照表) / [第 6 节](../../docs/hosts/host-matrix.md#6-宿主固有差异有意保留)；依赖：T001～T004；完成判据：`npm run test:unit -- docs-lint` 绿。
- [x] **T009**（收敛校验）：跑 `npm run check-types`、`npm run lint`、`npm run test:unit`、`npm run build:monaco`、`npm run build:webview`（或 `npm run compile` 覆盖）；依赖：T005～T008；完成判据：全部命令绿，spec「收敛记录」填完并归档到 `docs/archive/specs/066-tool-card-link-view-and-jump/`。
