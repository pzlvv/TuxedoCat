---
status: 已修
---

# 缺陷：远程（SSH）工作区的查看器变更档恒报「无法读取变更，请重试」

远程 SSH 工作区里从侧栏文件资源管理器双击一个相对 HEAD 有改动的文本 / Markdown 文件，
查看器标题栏的「变更」按钮可点（非 git 工作区才置灰），点下去却是错误态
「无法读取变更，请重试」，两侧对比永远出不来。同一文件在本地工作区打开时正常，因此
远程工作区的「变更」档实际上是不可用的——[US-38 验收 9](../../docs/features/user-stories/desktop.md#us-38-文件与虚拟文档预览)
要求「远端工作区沿用同一个 `GitCommandRunner` 的 SSH exec 实现，行为一致」。

## 现状

变更档的两侧原文由查看器窗口向主进程按需索取。页面的 `monaco-request-diff` 应答在
`electron/ElectronUIHost.ts` 的 `registerDiffResponder()`，`kind === 'disk'` 那一支是
**写死的本地取数**：

```ts
const runner = localFileContentRunner(localGitRunner(source.root));
const [head, current] = await Promise.all([
  runner.showAtHead(source.rel),
  fs.promises.readFile(path.join(source.root, source.rel), 'utf-8'),
]);
```

而远程工作区的打开编排（`electron/main.ts` 的 `sidebar:files-open` → `electron/fileOpen.ts`
的 `openRemoteWorkspaceFile`）给出的判别值和本地**一模一样**：

```ts
const diffSource: DiffSource | null = git.inGit ? { kind: 'disk', root, rel } : null;
```

这里的 `root` 是远端机上的 POSIX 路径，`DiffSource` 的 `disk` 分支没有任何 endpoint
字段。于是远端路径被当成宿主本地路径交给 `git -C` 与 `fs.promises.readFile`：宿主上
既不是仓库也不存在该文件，两侧都抛错，被 `registerDiffResponder()` 的 `catch` 归一成
`{ kind: 'error' }`，页面渲染错误态（`electron/monaco/main.ts` 的 `state.sourceView === 'error'`
分支，文案「无法读取变更，请重试」）。

`openRemoteWorkspaceFile` 里「主进程按 endpoint 选 SSH exec 的 runner」只是注释，
载荷里没有 endpoint，应答侧也没有第二条取数路径。同时 `gitContext` 走的是远端 SSH
口径（`remoteGitRunner`），`inGit` / `hasHeadVersion` 都判得对，所以按钮不是置灰而是
可点——失败发生在点下去之后的取数阶段，用户看到的是「按钮能用、点了报错」。

影响面（两条开窗路径共用同一个应答）：

- 侧栏文件资源管理器双击远程文本文件（来源 `tree`）→ 点「变更」；
- 侧栏「全部变更」/「文档」视图双击远程 M 行（来源 `changes`，初始就落变更档）
  → 打开即错误态；
- 远程 Markdown 预览窗口的「变更」档（`openMarkdownPreviewWindow` 注册的是同一个
  `registerDiffResponder`）同样恒失败。

复现路径（远程 SSH 工作区，工作区在 git 仓库内且文件相对 HEAD 有改动）：展开侧栏
「文件资源管理器」→ 双击该文件 → 点标题栏「变更」→ 页面中部「无法读取变更，请重试」。
回归用例见 RT-1。

## 期望

1. 远程工作区（`WorkspaceRef.endpoint` 非 `null`）打开的文本查看器，变更档显示左右对比：
   原始侧取远端 `git show HEAD:<rel>`，当前侧取远端文件内容（SFTP），三态判定与本地
   仍是同一份 `buildDiffResult()`（`diff` / `empty` / `error`）。
2. 「全部变更」/「文档」视图双击 M 行（初始落变更档）直接出对比，不经过一次错误态。
3. 远程 Markdown 预览窗口的「变更」档与文本查看器同一行为（同一应答）。
4. 取数来源的判别值必须能区分本地与远程：`disk` 判别值带 endpoint（或等价的独立
   判别值），宿主据判别值选择本地 spawn / SSH exec 与本地读盘 / SFTP 读，不再靠注释。
5. 远端取数失败（git 报错 / 文件读不到 / 断链）仍是错误态文案，不静默成「没有改动」。
6. 非 git 远程工作区仍不给 `diffSource`、变更按钮置灰（`canDiff === false`，AC-9）；
   新增文件（无 HEAD 版本）仍落全文。

## 不变量

- 本地工作区的变更档不变：仍是 `git -C <root>` + `fs.promises.readFile`，两条路径互不影响。
- Overlay 对话的变更档不变：仍由 `UiRequest.workViewFileDiffRequested` 在 Core 侧取两侧原文，
  宿主不自己跑 git。
- 请求 / 回包契约不变：`sidebar:files-open`、`sidebar:files-open-overlay` 的形状、
  `monaco-request-diff`、`monaco-diff`、`monaco-init` 的载荷与窗口名额语义（specs/016）
  都不改；渲染层代码不需要改。
- 变更档的缓存回放与过期应答丢弃语义不变（`specs/defects/monaco-diff-cached-reply-dropped.md`）：
  请求 id 校验仍在应答入口，缓存回放仍走纯落地动作。
- 远端 git 调用仍由 `electron/sidebarDocView.ts` 的 `GIT_COMMON_ARGS`（只读锁参数）拼，
  不再新写一套 git 命令口径；远端取数不改写远端 `.git/index`、不触发变更视图自己的哨兵。
- 远端取数不新增 IPC 通道、不新增落盘字段；两侧原文仍不经 Core 总线传输。
- 工具卡片文件链接的远程分支（`ElectronUIHost.openRemoteFile`）现状是不给变更来源
  （`diffSource: null` / `canDiff: false`），本次不改这条表面。

## 回归测试

- **RT-1**：远程（真实 SSH）工作区建一个 git 仓、改一处已跟踪文本文件 → 文件资源管理器
  双击该文件（落全文）→ 点「变更」→ 出现 `.monaco-diff-editor`、`#empty-state` 隐藏
  （空态 / 错误态共用该节点）、「变更」按钮 `aria-pressed="true"`；修复前停在错误态
  「无法读取变更，请重试」。（落点：`e2e/electron/remoteSshExecution.spec.ts` 的
  「US-38 specs/040 FR-004 远程文本窗口：双击改动文件后点「变更」显示左右对比」）
- **RT-2**：`openRemoteWorkspaceFile` 在 `inGit + hasHeadVersion` 时给出的变更来源带
  endpoint（与本地来源互斥），初始视图落变更档。（落点：`src/test/fileOpen.test.ts` 的
  「远程变更来源是带 endpoint 的判别值（与本地来源互斥）」与「远程 txt 非新增 + changes
  来源 → 初始落变更视图」）
- **RT-3**（既有回归）：本地变更档 e2e —— `e2e/electron/preview.spec.ts` 的
  「US-38 specs/040 AC-1/FR-001 文本文件变更视图」「变更档回放缓存应答」「缓存的是空态时同样回放」
  与 `e2e/electron/fileExplorer.spec.ts` 的「US-63 specs/055 AC-9 A 行双击落全文视图，
  M 行双击落变更视图」；单测 `src/test/fileOpen.test.ts`、`src/test/monacoDiff.test.ts`、
  `src/test/gitFileContent.test.ts` 全文件。

## 验证记录

| 检查 | 命令 | 结果 | 备注 |
| --- | --- | --- | --- |
| RT-2（修复前） | `npm run test:unit -- fileOpen` | 红 | `FAIL 远程变更来源是带 endpoint 的判别值（与本地来源互斥）`：实际 `{"kind":"disk","root":"/srv/remote","rel":"note.txt"}`（1 项断言失败 / 65 通过） |
| RT-1（修复前） | `npx playwright test -c e2e/playwright.config.ts --project=electron-ssh e2e/electron/remoteSshExecution.spec.ts -g "远程文本窗口"` | 红 | 1.2m：`expect(locator('.monaco-diff-editor')).toBeVisible()` 超时（用例第 584 行），失败现场快照（`test-results/…/error-context.md`）里查看器页面正是 `text: 无法读取变更，请重试`——与用户截图同一形态 |
| RT-1（修复后） | 同上 | 绿 | 9.3s（整轮 14.1s）：`.monaco-diff-editor` 可见、「变更」档 `aria-pressed="true"`、`#empty-state` 隐藏 |
| RT-2（修复后） | `npm run test:unit -- fileOpen` | 绿 | 66 通过 / 0 失败（新增两条远程判别值用例在内） |
| 单测全量 | `npm run test:unit` | 绿 | 150 通过 / 0 失败 / 2 跳过——跳过是平台前置（Windows 不允许符号链接、文件名不能含 `"`），与本次改动无关；docs-lint 与 docsLintLocalOnlyPaths 在内 |
| RT-3 本地变更档 e2e | `npx playwright test -c e2e/playwright.config.ts --project=electron-app e2e/electron/preview.spec.ts` | 绿 | 15 passed（2.3m），含「文本文件变更视图」「变更档回放缓存应答」「缓存的是空态时同样回放」「没有改动空态」「非 git 置灰」 |
| RT-3「双击落变更档」e2e | `… --project=electron-app e2e/electron/fileExplorer.spec.ts -g "AC-9"` | 绿 | 2 passed（21.1s），含「A 行双击落全文视图，M 行双击落变更视图」 |
| 远端取数计数（回归） | `… --project=electron-ssh e2e/electron/remoteChangeList.spec.ts -g "往返次数与条目数解耦"` | 绿 | 13.1s：121 条改动 `{run:1, runBatch:1, lineCounts:1, readFile:0, exists:0}`，与修复前同形——`remoteGitRunner` 抽成共享模块后 e2e 计数钩子仍接通 |
| 类型 / lint | `npm run check-types`、`npm run check-types:e2e`、`npm run lint` | 绿 | 无 TS / eslint 报错 |
