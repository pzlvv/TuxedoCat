---
status: 已修
---

# 缺陷：多 SSH 工作区下 Read 链接前缀命中另一工作区时按错机器读 SFTP

同时打开多个 SSH 工作区时，某条对话里 Read 工具卡片的文件链接，如果路径前缀落在另一个
已打开工作区（另一台 SSH 机器）的 root 下，点击后按那个工作区的 endpoint 走 SFTP 读取，
那台机器上没有这个文件，查看器只显示「无法读取远程文件: SFTP read failed ...」，文件无法预览。
单 SSH 工作区、或路径只命中本对话工作区 root 时不触发。

## 现状

复现路径（Electron 宿主）：

1. 同时打开两个 SSH 工作区：W1 = `lab-a:/home/pz/proj`（对话 A 所属）、
   W2 = `lab-b:/home/pz/other`。
2. 在对话 A 里让助手 Read 一个路径前缀落在 W2 root 下的文件，例如 W1 机器上的
   `/home/pz/other/x.ts`——Read 的 `file_path` 是 Core 所在机器上的绝对路径，与另一台
   机器上的工作区 root 可以同前缀。
3. 点击 Read 卡片上的路径链接。

实际结果：预览窗口显示「无法读取远程文件: SFTP read failed (/home/pz/other/x.ts): ...」，
SFTP 连的是 `lab-b` 而不是对话 A 的 `lab-a`。

证据链（只读代码定位）：

- webview 的工具卡片链接统一发 `openFile`，宿主侧 `WebviewMessageHandler.handleOpenFile`
  把 `ctx.sender`（来源视图）与 `filePath` 一起交给 `UIHost.openFile`
  （`src/host/ui/webviewMessageHandler.ts` 的 `handleOpenFile`）。
- `ElectronUIHost.openFile` 经 `getWorkspaceRefForView(view)` 拿到来源视图所属工作区引用
  （`viewRef`），但随后调用的 `resolveRemoteFileWorkspace(filePath, openRemoteRefsByActivity(), viewRef)`
  先做打开集合的 `/` 前缀匹配（活动项优先）：命中任何已打开远程工作区 root 就直接用那个
  工作区的 endpoint，`viewRef` 只在「一个 root 都不命中」时才参与
  （`src/host/remoteFileResolve.ts`）。
- 于是路径前缀命中另一台机器的已打开工作区 root 时，机器归属取的是那个工作区的 endpoint：
  SFTP 连到错机器、读不到文件，`openRemoteFile` 的失败兜底开内容窗口显示原因。
- 机器归属的事实来源是来源视图所属工作区（[docs/architecture/contracts.md 第 1 节](../../docs/architecture/contracts.md#1-uihost对话-webview-的宿主能力)：
  `view` 是链接来源视图，宿主按视图所属工作区解析机器归属）。
- [docs/hosts/host-matrix.md 第 3 节](../../docs/hosts/host-matrix.md#3-uihost-实现对照表) 的 `openFile` 行仍按
  「先打开集合前缀匹配、未命中才按来源视图」描述当前实现，与上述契约口径冲突。

同一处解析还有反向表现：来源视图所属工作区是**本地**、路径恰好以某个已打开远程工作区
root 开头时，也会被前缀匹配劫持成远程 SFTP 读取，违反
[specs/defects/remote-open-file-outside-workspace.md](remote-open-file-outside-workspace.md)
的不变量「本地工作区视图下的绝对路径都走本地分支」。

## 期望

- 机器归属由**来源视图所属工作区**决定（[docs/architecture/contracts.md 第 1 节](../../docs/architecture/contracts.md#1-uihost对话-webview-的宿主能力)）：
  1. `viewRef` 存在且其工作区在远程（`endpoint` 非空）→ 文件就在这台机器上；只在**同一
     endpoint** 的已打开工作区里按 `/` 前缀匹配（活动项优先）挑工作区根，未命中就用来源
     视图工作区自身的 root（endpoint 取来源视图工作区，`abs` 原样透传）；
  2. `viewRef` 存在且其工作区在本地 → 本地语义，返回 `null`，不被任何远程工作区 root
     前缀劫持；
  3. `viewRef` 为 `undefined`（宿主主动调用 / 侧栏 `openLocalFile`）→ 维持打开集合的
     `/` 前缀匹配（活动项优先）；
  4. 非 POSIX 绝对路径（Windows 盘符、相对路径、非字符串）→ `null`。
- 跨机器同前缀场景下，点击链接按对话所属机器经 SFTP 读出文件，与命中本机 root 的远端
  路径同一套窗口与读失败兜底。
- [docs/hosts/host-matrix.md 第 3 节](../../docs/hosts/host-matrix.md#3-uihost-实现对照表) 的 `openFile`
  说明同步为新口径。

## 不变量

- 同一 endpoint 上多个已打开工作区（含嵌套 root）的 `/` 前缀命中仍按打开集合活动项优先
  挑 root，git 变更上下文 / 查看器监听路由的现有行为不变。
- 来源视图在远程、路径在任何已打开 root 之外（如 `/etc/hosts`）时，仍按来源视图工作区的
  endpoint 解析（[specs/defects/remote-open-file-outside-workspace.md](remote-open-file-outside-workspace.md)
  的既有行为不变）。
- 无来源视图（`view` 为 `null`）的解析路径与本地语义不变；`openFile` 契约签名与 wire
  载荷不变。
- 读失败仍开内容窗口显示原因（「点击有响应」）；图片 / Markdown / 文本分流不变。
- VS Code 宿主（无远程工作区入口）行为不变。

## 回归测试

- **RT-1**：跨机器前缀命中不改变机器归属——来源视图工作区在 `lab-b`、链接路径落在
  `lab-a` 已打开工作区 root 内 → 解析到 `lab-b`，工作区根为来源视图工作区
  （`/home/pz/other`），`abs` 原样；反向（来源视图 `lab-a`、路径落在 `lab-b` root 内）
  同样解析到 `lab-a`（落点：`src/test/remoteFileResolve.test.ts`，用例名「前缀命中另一台
  机器的工作区时不改机器归属」「跨机器命中时工作区根取来源视图工作区（路径在其 root 外）」
  「前缀命中另一台机器的工作区时（反向）仍按来源视图机器解析」）。
- **RT-2**：同一 endpoint 多工作区（含嵌套 root）仍按活动项优先挑 root（落点：
  `src/test/remoteFileResolve.test.ts`，用例名「同机多工作区：前缀命中按活动项优先挑 root」）。
- **RT-3**：来源视图在远程、路径在已打开 root 之外 → 仍按来源视图 endpoint 解析（落点：
  `src/test/remoteFileResolve.test.ts`，用例名「工作区外路径按来源视图解析为远程」）。
- **RT-4**：来源视图是本地工作区、路径落在已打开远程工作区 root 内 → 返回 `null`
  （本地语义）（落点：`src/test/remoteFileResolve.test.ts`，用例名「本地来源视图不被远程
  工作区 root 前缀劫持」）。

## 验证记录

| 检查 | 命令 | 结果 | 备注 |
| --- | --- | --- | --- |
| 回归用例（修复前） | `npm run test:unit -- remote-file-resolve` | 红 | 16 通过 / 4 失败：RT-1 三项（错解析到 `pz@lab-a`、工作区根为 `/home/pz/proj`）与 RT-4（被劫持成远程）失败 |
| 回归用例（修复后） | `npm run test:unit -- remote-file-resolve` | 绿 | 20 通过 / 0 失败（RT-1 ～ RT-4 全过） |
| 既有回归 | `npm run test:unit` | 绿 | 153 通过 / 0 失败 / 2 跳过（`sidebarFiles`、`sidebarDocViewGit` 缺本机 SSH 凭证，文档化常态）。首次跑时 `docsLint` 因本规格尚未回填绿行而红、`docsLintLocalOnlyPaths` 环境性失败；回填并复跑后均绿 |
| docsLint（聚焦复跑） | `npm run test:unit -- docs-lint` | 绿 | 回填验证记录并同步 `docs/hosts/host-matrix.md` 后全组 49 项通过 |
| 类型 / lint | `npm run check-types && npm run lint` | 绿 | 主 / webview / electron 三份 tsconfig 与 eslint 均过 |
| 既有回归（core 未涉及） | `npm run test:core` | not-run | 纯宿主侧纯函数改动，不触 core-rs |
| 真机多 SSH 复现路径 | 手动（Electron 接入两台真实远端，同时打开两个远程工作区后点 Read 链接） | skipped | 需要两台可连的外部机器；解析判定由单测覆盖，SFTP 读取与查看器窗口链路由既有 e2e electron 车道覆盖 |
