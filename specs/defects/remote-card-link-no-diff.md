---
status: 已修
---

# 缺陷：远程（SSH）工作区的工具卡片文件链接拿不到变更档

远程工作区里点 Read / Edit / Write 卡片上的文件路径，内置查看器恒落全文档、变更按钮
置灰并提示「不在 git 仓库内，无法显示变更」——同一个文件在**本地**工作区点同一张卡片，
非新增时直接落左右对比。即 [US-38 验收 8/9](../../docs/features/user-stories/desktop.md#us-38-文件与虚拟文档预览)
定义的「工具卡片的文件链接在非新增文件上落变更视图」与「远端工作区沿用同一个
`GitCommandRunner` 的 SSH exec 实现，行为一致」在远程链路上没有落地。

## 现状

`ElectronUIHost.openFile()` 对远程工作区的卡片链接走 `openRemoteFile(endpoint, workspacePath, abs, target)`
（`electron/ElectronUIHost.ts`）。该方法的两个出口（Markdown 预览 / Monaco 文本）把变更视图
所需的三项**写死**：

```ts
initialView: 'full',
diffSource: null,
canDiff: false,
```

它没有任何 git 判定——即使文件就在工作区内的 git 仓库里、相对 HEAD 有改动也一样。
对照本地链接：`openFile()` 用 `localGitFile()` 跑本仓的 `rev-parse --is-inside-work-tree`
与 `hasHeadVersion`，非新增时给 `initialView: 'changes'` 与 `diffSource: { kind: 'local', … }`
（`electron/fileOpen.ts` 的 `resolveInitialView('toolLink', …)`）。

页面侧因此把状态按钮置灰（`electron/monaco/main.ts`：`button.disabled = !state.canDiff`，
title 写「不在 git 仓库内，无法显示变更」），Markdown 预览则只有渲染档可选——用户点开
远程文件后无法看这次改动，只能自己去侧栏找同一个文件。

远程侧的 git 取数与「是否新增」判定本来就有现成实现：`createRemoteGitRunner`
（`electron/remoteGitRunner.ts`）跑 SSH exec、`fileContentRunner()`（`electron/gitFileContent.ts`）
给 `hasHeadVersion` / `showAtHead`；侧栏双击与「全部变更」视图已经在用同一条口径
（`specs/defects/remote-monaco-diff-reads-local-disk.md`）。缺的只是 `openRemoteFile`
这一条链路没有调用它们。

## 期望

1. 远程工作区的工具卡片链接与本地同一语义：文件落在该远程工作区内、工作区在 git 仓库里、
   且文件有 HEAD 版本时，打开即落变更档（`initialView: 'changes'`），`diffSource` 是带
   endpoint 的 remote 判别值，两侧原文经 SSH exec + SFTP 取回。
2. 新增文件（未跟踪 / 无 HEAD 版本）落全文；变更按钮仍可用（`canDiff` 为真），用户可自行切到变更档。
3. 路径不在该工作区内（`resolveRemoteFileWorkspace` 的来源视图兜底，如 `/etc/hosts`）、
   或工作区不在 git 仓库里时：不给 `diffSource`、`canDiff` 为假、初始落全文，按钮置灰。
4. 「在不在仓库里 / 有没有 HEAD 版本」由宿主按**远端** git 口径判定一次（`rev-parse --is-inside-work-tree`
   + `cat-file -e HEAD:<rel>`），不从路径形态或行号猜测。
5. Markdown 链接与文本链接走同一份判定（前者在其上叠一层：全文落渲染、变更落变更档）。

## 不变量

- `openFile` 的 webview 消息形状、`monaco-init` / `monaco-diff` 载荷不变；渲染层不改。
- 本地链接与 Overlay 链接的行为不变（Overlay 仍由 Core 在视图里取两侧原文）。
- 远端链接打开的**内容**仍经 SFTP 读（本次只补 git 上下文，不动读内容路径）。
- 远端 git 调用仍走共享的 `createRemoteGitRunner` 与 `GIT_COMMON_ARGS`（只读锁参数），
  不改写远端 `.git/index`、不新增 IPC 通道与落盘字段。
- 同一路径命中多个远程工作区时，diff 的归属沿用 `resolveRemoteFileWorkspace` 已选定的那个
  引用（活动项优先），不另写一套选择逻辑。
- 侧栏双击与「全部变更」视图的远程变更档行为不变（`specs/defects/remote-monaco-diff-reads-local-disk.md`
  的 RT-1 仍绿）。

## 回归测试

- **RT-1**：远程（真实 SSH）工作区建仓并改一处已跟踪文本文件 → 让模型的 Read 工具读它 →
  点卡片上的文件路径 → 查看器「变更」档按钮 enabled（证明远程 git 上下文可用）；再点 Edit
  卡片链接 → 打开即出现 `.monaco-diff-editor`、「变更」档 `aria-pressed="true"` 并定位编辑行。
  修复前 Read 链接的「变更」按钮 disabled、Edit 链接也永远没有 diff。（落点：
  `e2e/electron/remoteSshExecution.spec.ts` 的「US-38 specs/066 远程工作区：Read 卡片链接落
  全文，Edit 卡片链接落变更档并定位」；Read 链接初始落全文是 specs/066 FR-001 的口径）
- **RT-2**：远程绝对路径 → 工作区相对路径的纯函数：根内给 '/' 分隔相对路径、根自身与根外
  给 `null`。（落点：`src/test/remoteFileResolve.test.ts` 的 `posixRelWithinRoot` 用例）
- **RT-3**：git 文件事实的纯判定：非仓库 → `inGit: false`；仓库内新增文件 → `hasHeadVersion: false`；
  有 HEAD 版本 → `true`，且探测命令带 `GIT_COMMON_ARGS`。（落点：`src/test/gitFileContent.test.ts`）
- **RT-4**（既有回归）：`e2e/electron/preview.spec.ts` 的「打开来源决定初始视图」与本地卡片
  链接相关用例、`e2e/electron/remoteSshExecution.spec.ts` 的远程文本窗口变更档用例、
  `e2e/electron/overlayMountProxyRemote.spec.ts` 的 Overlay 卡片链接用例、`src/test/fileOpen.test.ts`。

## 验证记录

| 检查 | 命令 | 结果 | 备注 |
| --- | --- | --- | --- |
| RT-1（修复前） | `npx playwright test -c e2e/playwright.config.ts --project=electron-ssh e2e/electron/remoteSshExecution.spec.ts -g "卡片链接在非新增文件上落变更档"` | 红 | 1.4m：`expect(locator('.monaco-diff-editor')).toBeVisible()` 超时（用例第 359 行）；失败现场快照里查看器停在全文档，`button "变更" [disabled]`——正是 `canDiff: false` 的呈现 |
| RT-1（修复后） | 同上 | 绿 | 10.6s（整轮 14.5s）：打开即 `.monaco-diff-editor`，「变更」档 `aria-pressed="true"` 且 enabled |
| RT-2 / RT-3 | `npm run test:unit -- remoteFileResolve`、`npm run test:unit -- gitFileContent` | 绿 | 17 通过 / 0 失败、18 通过 / 0 失败（含新增的 `posixRelWithinRoot`、`readGitFileFacts` 用例；两条的「先红」由 RT-1 承载——被测函数在修复前不存在） |
| 单测全量 | `npm run test:unit` | 绿 | 150 通过 / 0 失败 / 2 跳过（跳过是平台前置：Windows 不允许符号链接、文件名不能含 `"`），docs-lint 在内 |
| RT-4 既有本地链接 / 变更档 e2e | `npx playwright test -c e2e/playwright.config.ts --project=electron-app e2e/electron/preview.spec.ts` | 绿 | 15 passed（2m12s），含「打开来源决定初始视图」「文本文件变更视图」「非 git 置灰」 |
| 上一个缺陷的远程变更档 e2e | `… --project=electron-ssh e2e/electron/remoteSshExecution.spec.ts -g "远程文本窗口"` | 绿 | 9.2s：侧栏双击 → 变更档不受本次改动影响 |
| Overlay 卡片链接用例 | `… --project=electron-ssh e2e/electron/overlayMountProxyRemote.spec.ts -g "Edit 卡片链接打开的是视图内容"` | skipped | 本机 `e2e/environments.json` 缺 `ssh.sudoPasswordRequired` 段（该 spec 在收集期即报错），本机跑不了；由 CI 的 `e2e-ssh` 车道覆盖 |
| 类型 / lint / docs-lint | `npm run check-types`、`npm run check-types:e2e`、`npm run lint`、`npm run test:unit -- docs-lint` | 绿 | 无 TS / eslint / 文档守卫报错 |
