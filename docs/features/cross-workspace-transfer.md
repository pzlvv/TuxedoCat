---
owner: pzlvz
last_reviewed: 2026-12-21
---

# 规格：跨工作区文件传输（`Transfer` 工具）

本规格界定 Electron 多工作区宿主上的跨工作区文件传输：内置工具 `Transfer` 把文件 /
目录在两个已打开工作区之间递归搬运——本机两个本地工作区之间直接复制，涉及 SSH
远程工作区时由宿主经传输专用的 SSH 连接（SFTP）完成，SSH↔SSH 由宿主逐文件流式中继。
两端以工作区代理身份寻址（与 `Agent.target` 同一口径，见
[docs/features/cross-workspace-agent.md 第 2 节](cross-workspace-agent.md#fr-001工作区代理身份)）：
`sourceTarget` / `destTarget` **有且只有一个为空**——不传、`null`、空串（含纯空白）都算空，
空的那一端即发起对话所属的工作区。VS Code / TUI / PyCharm 宿主不提供本能力：工具不进会话
工具清单与系统提示词，直接构造调用返回「当前宿主不支持」（specs/068 FR-006）。

交叉引用：工作区身份与跨工作区路由见
[docs/features/cross-workspace-agent.md](cross-workspace-agent.md)；
事件与载荷见 [docs/architecture/events.md 第 2 节](../architecture/events.md#2-事件词汇表)；
SSH 接入（SFTP 同源的凭证与链路）见
[docs/core/core-remote.md 第 2.8 节](../core/core-remote.md#28-ssh-接入ssh-scheme)；
中止范围见 [docs/features/abort-button.md](abort-button.md)。

## 用户场景与验收标准

- 场景 1：本地 ↔ 本地递归传输
  - **AC-1**（FR-001）：GIVEN 一次调用 WHEN `sourceTarget` / `destTarget` 有且只有一个为空（不传、`null`、空串都算空）THEN 空端按发起会话工作区解析、请求照常发给宿主；两端都不为空或都为空 THEN 入参错误且宿主收不到请求。
  - **AC-1**（FR-003）：GIVEN 两个本地工作区打开 WHEN `Transfer` 源目录到另一工作区的目标路径 THEN 目标端出现整棵子树（含点文件），目标父目录自动创建，无暂存残留。
  - **AC-2**（FR-003）：GIVEN 目标端已有同名文件与多余文件 WHEN 传输 THEN 同名文件被覆盖、多余文件保留。
  - **AC-20**（FR-001）：GIVEN 目标端是 Windows 工作区 WHEN 目标路径写成无盘符的绝对路径（`/tmp/a.txt`）THEN 工具错误点名「无盘符」并给出本次调用的真实落点，两端零写入；GIVEN 目标端是 POSIX 工作区 THEN 同一样写法按根路径照常接受。
- 场景 2：两端解析守卫
  - **AC-3**（FR-002）：GIVEN 解析后两端同工作区（含显式身份指向发起会话工作区）WHEN 调用 THEN 工具错误提示同工作区用 Bash（cp / mv），两端零写入。
  - **AC-4**（FR-002）：GIVEN 任一 target 未命中打开集合或匹配多项 WHEN 调用 THEN 工具错误点名身份、并说明是 `source` 还是 `destination` 端，两端零写入。
- 场景 3：能力边界
  - **AC-5**（FR-004）：GIVEN manual 模式 WHEN 调 `Transfer` THEN 弹出含源 → 目标路径的确认框；Explorer 角色的工具清单不含 `Agent` 也不含 `Transfer`。
- **AC-7**（FR-005）：GIVEN 非 Electron 宿主 WHEN 组装会话工具清单与提示词 THEN 不出现 `Transfer` 定义与说明段；直接构造调用 THEN 返回「当前宿主不支持」且两端零写入。
  - **AC-6**（FR-006）：GIVEN 跨工作区子代理会话 WHEN 组装提示词 THEN `### Transfer` 段为详细形态并点名发起方身份；普通会话为简述且不含参数表。
- **AC-8**（FR-007）：GIVEN 传输进行中 WHEN 发起会话被中止 THEN 传输取消、按「工具被中止」收尾，已完成文件保留且无半写文件。
- 场景 4：工具卡片
  - **AC-9**（FR-008）：GIVEN 一次成功的跨工作区传输 WHEN 看消息区的工具卡片 THEN 显示两端身份、文件数与总字节数，并逐条列出文件相对路径（不超过 20 条）。
  - **AC-10**（FR-008）：GIVEN 传输结果有跳过的符号链接 WHEN 看卡片 THEN 显示「跳过 N 个符号链接」；为 0 时整段不渲染。
  - **AC-11**（FR-008）：GIVEN 文件数超过 20 WHEN 看卡片 THEN 只列前 20 条并追加「还有 M 个文件」。
  - **AC-12**（FR-008）：GIVEN 传输失败 WHEN 看卡片 THEN 失败态显示工具返回的错误原文，不渲染统计与清单。
  - **AC-13**（FR-008）：GIVEN 历史会话重新打开 WHEN 看 Transfer 卡片 THEN 两端身份与统计与传输当时一致（卡片信息全部来自工具入参与结果文本）。
- 场景 5：Overlay 对话
  - **AC-14**（FR-009）：GIVEN 对话归属是 `isolated` WHEN 传一个只存在于该对话视图里的文件到另一个工作区 THEN 目标端内容等于视图内容，磁盘上该工作区仍没有这个文件。
  - **AC-15**（FR-009）：GIVEN 对话归属是 `isolated` WHEN 从另一个工作区传入文件 THEN 该对话的 `Read` / `Bash` 能看到它，磁盘上没有，其他对话也看不到。
  - **AC-16**（FR-009）：GIVEN 对话归属是 `isolated` 但视图不可用 WHEN 调用 `Transfer` THEN 工具错误点名原因、两端零写入，不退回真实磁盘。
  - **AC-17**（FR-009）：GIVEN 视图端路径落在该对话工作区之外 WHEN 调用 `Transfer` THEN 工具错误且两端零写入。
  - **AC-18**（FR-009）：GIVEN 视图端是目标端且传输被 abort WHEN 收尾 THEN 视图里无半写文件与 `.tuxedo-transfer-tmp` 暂存件，已完成文件保留。
  - **AC-19**（FR-009）：GIVEN 非 Overlay 对话 WHEN 调用 `Transfer` THEN 通道选择、守卫、确认框、统计行与卡片与改动前逐项一致。

## 功能需求

### FR-001：入参形态

- `Transfer` 内置工具四入参：`sourcePath` / `targetPath`（必填，各自机器上的非空
  绝对路径）+ `sourceTarget` / `destTarget`（工作区代理身份，**有且只有一个为空**——
  不传、`null`、空串（含纯空白）都是「该端为空」的写法，空的那一端即发起会话所属
  工作区）。
- 该规则只写在一处：`core-rs/src/tools/transfer.rs` 的 `normalize_transfer_targets`，由
  `validate_input`（跳过执行）、`run_transfer`（执行前复查）与权限层（deny 不弹确认框）
  共用同一份文案；target 的非字符串形态由 `core-rs/src/tool_input.rs` 的 `StrOrNull`
  按形状错误拒绝。
- 「绝对路径」按**该端所在机器**的口径判：端点自报 `pathStyle`（本地磁盘端取宿主平台、
  SSH 端恒 POSIX、叠加视图端取发起工作区所在机器），判定与文案同住
  `src/host/workspaceTransfer.ts` 的 `transferPathIssue`——报错点明该端应有的写法
  （跨平台传输两端可以不同口径，只说「must be absolute」调用方无从改起）。
- Windows 端「绝对但无盘符」（`/tmp/a`、`\tmp\a`）的落点取决于宿主进程的当前盘，
  同一写法换一台机器就落到别的盘根，因此按错误拒绝并在文案里给出本次调用的真实落点，
  不静默写到某个盘根；落点按**该端**的口径解析给出（`path.win32.resolve`），不按运行
  宿主的平台；UNC 路径自带主机，不受此限。
- 权限判定为 ask（确认文案含源 → 目标路径），agentMode 加工如常；入参非法直接
  deny。`is_concurrency_safe` 恒为假（写类工具，不与相邻工具并行）。

### FR-002：两端解析守卫

- 执行经 `CoreRequest.crossWorkspaceTransferRequested` 由宿主完成（宿主是唯一握有
  两端事实的角色）：解析与守卫在 `resolveTransferEnds`（空端 = 来源、未命中 /
  歧义 / 同工作区 / 双非来源逐项报错）、执行在 `src/host/workspaceTransfer.ts`。
  守卫违反即工具错误，两端零写入。
- 身份未命中 / 歧义的文案**点名是哪一端**（`source` / `destination`）并给出工作区代理
  身份的匹配口径（与打开集合的身份逐字比较）：两端各自给身份，只说「target」无法判断
  该改 `sourceTarget` 还是 `destTarget`；大小写与分隔符写错时未命中与真未打开同形，
  需要把匹配规则一并写出。身份匹配规则本身住在
  [docs/features/cross-workspace-agent.md 第 2 节](cross-workspace-agent.md#fr-001工作区代理身份)，
  本处只写报错口径，不重述规则。
- 宿主按载荷自查，不复用 Core 的入参规则——请求来自独立进程，「至少一端是发起工作区」
  这条不变量在两侧各自成立（Core 靠 FR-001 的入参规则，宿主靠 `resolveTransferEnds`）。

### FR-003：传输语义

- 递归整棵子树逐项复制（含点文件、无排除规则）；同名文件覆盖、同名目录逐项合并、
  不删除目标端多余项；目标父目录自动创建；符号链接不跟随、不复制，计数进结果。
- 本地↔本地直接复制；涉 SSH 由宿主建传输专用连接（SFTP）；SSH↔SSH 宿主逐文件
  流式中继。逐文件「暂存名 + 改名」落盘——中止 / 失败无半写文件，已完成文件
  不回滚。类型冲突（目录 ↔ 文件）报错，已完成项保留。
- 一端是发起对话的工作区且该对话是 Overlay 对话时，**那一端**按该对话的叠加视图取放
  （见第 2.4 节），另一端仍是真实磁盘 / SFTP。判定与视图取放的事实都由发起方 Core 给出，
  宿主的搬运编排、守卫与卡片口径不变。

### FR-009：Overlay 对话的视图端

- `storage: isolated` 的对话调用 `Transfer` 时，属于该对话工作区的那一端按叠加视图取放：
  源端看到的是「磁盘 + 本对话改动」，目标端写入落在该对话的视图上层。另一端永远是真实
  工作区——叠加视图是对话私有的事实，工作区身份不指向任何对话的视图。
- 视图端路径必须落在该对话工作区内：叠加只覆盖工作区子树，工作区之外在视图里就是真实
  磁盘，因此越界路径按工具错误拒绝，不静默读磁盘（与 `Read` / `Write` 的越界语义同族）。
- 视图不可用（未建立且建立失败、代理缺失、平台不支持）时工具直接报错并点名原因，两端
  零写入；不退回真实磁盘——那会把「搬的是这个对话的文件」变成「搬的是磁盘」。
- 视图端的大文件按块搬运（`WORK_VIEW_IO_CHUNK`），内存占用与文件大小无关；中止 / 失败后
  视图里不留半写文件与 `.tuxedo-transfer-tmp` 暂存件。
- 工具结果与卡片里的两端身份仍是真实工作区路径，不出现视图内部路径（挂载点 / `upper/`）。

### FR-004：权限与角色绑定

- 确认框展示源 → 目标路径；`Transfer` 与 `Agent` 工具绑定——角色白名单不含
  `Agent` 的角色同样不含 `Transfer`（Explorer 两者皆无）。

### FR-005：宿主能力位与 Electron-only 工具清单

- 能力位 `hostEnvironmentProvided.crossWorkspaceTransfer` 同时约束工具暴露与执行：
  Electron 为 true，VS Code / TUI / PyCharm 为 false（旧宿主缺字段按 false）。位假时
  `Transfer` 不进入会话工具清单与系统提示词的 `## Tool Usage` / `## Tool Details`；
  直接调用报「current host does not support cross-workspace transfer」，零写入。
- 能力位按宿主进程固定；同一宿主内的工具清单稳定，不做会话中途动态增删
  （specs/068 FR-006）。

### FR-006：提示词双形态与 reminder

- `### Transfer` 段随会话类型在创建时一次确定——普通会话与本地子代理为简述
  （一句能力定位 + 同工作区改用 Bash 的替代路径，**不写「须先派发跨工作区子代理」这类
  时机前置条件**：工具是否可用只由宿主能力位决定，FR-005），跨工作区子代理为
  详细形态（完整用法 + 点名发起方身份，由 `SessionState.transfer_counterpart`
  驱动）；详细用法正文是单一公共变量（`transfer_usage_lines`），与发起方带
  `target` 派发成功后注入的 reminder 正文逐字同源。措辞不出现 `Agent.target`
  点记号与 `@` 补全等模型不可见的 UI 概念。

### FR-007：中止语义

- abort 的 UiEvent 必经宿主中转：转发前取消该会话进行中的传输，执行器以
  「transfer canceled」收尾，Core 侧按「工具被中止」收敛；零新增事件。

### FR-008：工具卡片

- `Transfer` 在消息区有一张只读卡片：两端身份、文件数与字节数、跳过的符号链接数、
  文件清单。事实只来自工具入参与结果文本——卡片不依赖会话内额外状态，历史会话重开后
  与传输当时一致。一端为空（FR-001 的三种写法同形）时该端身份回落结果文本的统计行，
  读不到统计行（运行中 / 失败态）才显示「当前工作区」；两端都是长路径时按中点截断，
  完整值进 `title`。
- 结果文本的统计行（`✓ Transferred …`）形态不变；其后追加路径明细行（最多 20 条，
  超出时末尾一行「还有 M 个文件」）。卡片按同一上限展示，超出的部分是展示决策，
  不改工具结果的生成口径。
- 跳过的符号链接数为 0 时整段不渲染；工具失败时卡片是失败态并显示错误原文，
  不猜测统计与清单。
- 结果文本被 4K 上限裁剪成 `<persisted-output>` 信封时，卡片展示信封里的预览，
  不额外请求完整输出。

## 行为规格

### 2.1 术语与事实来源

| 术语 | 含义 | owner |
| --- | --- | --- |
| 传输请求 | `CoreRequest.crossWorkspaceTransferRequested`（两端身份缺省用 `null`；`originInView` 与两个相对路径是 Core 判定的事实） | 发起方 Core（阻塞等宿主应答） |
| 传输执行器 | `src/host/workspaceTransfer.ts` 的端点抽象 + 递归引擎 + 会话取消注册表 | 宿主（`WebViewUI.requestCrossWorkspaceTransfer`） |
| target 入参规则 | `normalize_transfer_targets`：两端有且只有一个为空（不传 / `null` / 空串），空端即发起会话工作区 | 发起方 Core（`validate_input` / `run_transfer` / 权限层共用这一处） |
| 两端解析 | `resolveTransferEnds`（空端 = 来源、未命中 / 歧义 / 同工作区 / 双非来源守卫） | 宿主 `crossWorkspaceRouting.ts` |
| 通道选择 | `planTransferChannels`（`originInView` + 「该端是发起工作区」→ 视图端 / 磁盘端） | 宿主 `crossWorkspaceRouting.ts` |
| 视图端路径 | 相对发起会话工作区根的 POSIX 路径；越界即 `null`，宿主按错误拒绝 | 发起方 Core（`run_transfer` 的 `transfer_view_relative`） |
| 对端身份 | 跨工作区子代理的发起方身份（`SessionState.transfer_counterpart`） | 目标 Core（会话创建时一次写入） |

### 2.2 守卫矩阵（违反即工具错误，两端零写入）

- `sourcePath` / `targetPath` 缺失、空串、相对路径：入参错误 / 宿主报错。宿主按**该端**
  机器的口径报出应有的写法（`transferPathIssue`），Windows 端的无盘符绝对路径（`/tmp/a`）
  一并拒绝并给出本次的真实落点——它的落点取决于宿主进程当前盘，静默接受等于静默错位。
- `sourceTarget` / `destTarget` 不满足「有且只有一个为空」（两端都给身份，或都不给 /
  都给 `null` / 空串）：入参错误，宿主收不到请求。都不给时的文案写明「必须有一端点名
  另一个已打开工作区」，不要求调用方反推哪一端该留空。
- 两端解析后是同一工作区（含显式身份指向发起会话工作区）：提示同工作区复制用 Bash（cp / mv）。
- 载荷两端都不是发起会话所属工作区：至少一端必须是本对话的工作区（宿主侧不变量，
  Core 的入参规则已使它经由工具的请求不会长这样）。
- 身份未命中 / 歧义：错误点名是 `source` 还是 `destination` 端，并写明身份与打开集合
  逐字比较（大小写、分隔符、Windows 的盘符形态都影响命中）；远程端连接未就绪仍是
  `target workspace is not ready` 一族（该守卫只有传输用到，不涉两端歧义）。
- 源路径不存在：点名路径。类型冲突（目录 ↔ 文件）：报错，已完成项保留。
- 对话是 Overlay 归属而视图不可用：Core 在发请求前就报错，宿主收不到请求。
- 视图端的路径落在该对话工作区之外：Core 不给相对路径，宿主按越界错误拒绝。

### 2.3 事件成员

- `CoreRequest.crossWorkspaceTransferRequested`（发起方 Core → 宿主，等待期间切片
  轮询取消标记）：载荷在两个身份之外还带 `originInView`（本对话工作区那一端是否按叠加
  视图取放）与 `sourceRelative` / `targetRelative`（该端相对发起工作区根的 POSIX 路径，
  不属于本端时为 `null`），应答 `{ files, bytes, skippedSymlinks, sourceWorkspaceId,
  destWorkspaceId, paths } / { error }`（`paths` = 已搬运文件相对被传输子树根的路径，
  按搬运顺序、POSIX 分隔符，供工具卡片展示清单）；
- `UiRequest.workViewFileIoRequested`（宿主 → Core）：`sessionId` + `payload`，`payload` 是
  按 `op` 判别的联合——`stat` / `list` / `mkdirAll` / `rename` / `unlink` / `read` /
  `write`，路径是工作区相对串，读写成对带 `offset`，`write` 还带字节数组。
  视图端的一切字节都经它往返——宿主读不到 Core 的挂载命名空间。
- `hostEnvironmentProvided.crossWorkspaceTransfer`（能力位）。
- 中止零新增事件：abort 的 UiEvent 必经宿主中转（`WebviewMessageHandler` 在转发
  `abortRequested` 前调 `cancelTransfersForSession`），执行器以「transfer canceled」
  收尾，Core 侧取消标记已置位 → 映射为「工具被中止」的结果形态。

### 2.4 视图端的取放与失败语义

一端属于发起对话的工作区、且该对话的归属是 `isolated` 时，这一端的执行器端点是
`viewEndpoint`（`src/host/workspaceTransfer.ts`），它把端点方法的每个原语映射到
`UiRequest.workViewFileIoRequested`：

| 端点方法 | 请求 | 说明 |
| --- | --- | --- |
| `stat` | `stat` | `exists: false` 即「不存在」，不报错 |
| `readdir` | `list` | 只回名称与 `file` / `directory` |
| `mkdirp` | `mkdirAll` | 递归建目录 |
| `rename` | `rename` | 覆盖语义在代理侧实现（先删再改名） |
| `unlink` | `unlink` | 目标不存在算成功，供失败清理复用 |
| `readStream` | `read` | 每块 `WORK_VIEW_IO_CHUNK`，`eof` 决定收尾 |
| `writeStream` | `write` | 每块一次 `offset` 定位写（截断到写入末尾） |

- 视图端不自己判「哪一端是发起工作区」：`planTransferChannels` 用与守卫同一份
  `sameWorkspaceRef` 比较，`originInView` 由 Core 给出。
- 视图端的路径换算（真实路径 → 工作区相对）在 `viewEndpoint` 里一次完成：越界直接抛错，
  Core 侧还会再拒一次（两道都拒，错误在发起端就点名路径）。
- 失败恒为异常：`ok: false` 翻成 `Error`，执行器的收尾分支因此同样生效——中止 / 失败后
  视图里不留半写文件与 `.tuxedo-transfer-tmp` 暂存件。

## 3. 提示词与措辞

- 简述形态（普通会话 / 本地子代理，恒定）：

```text
### Transfer
## Transfer Tool

Moves files or directories (recursively) between the current workspace and another open workspace. For anything inside a single workspace, use Bash (cp / mv) instead.
```

- `### Agent` 段新增一条术语定义（唯一的既有段落改动）：

```text
- Dispatching with `target` set to another open workspace is a **cross-workspace ToolAgent**: the sub-agent runs in that workspace instead of the current one
```

- 详细形态（跨工作区子代理会话）= 边界句 + 公共用法正文（`transfer_usage_lines`，
  对端 = 发起方身份）；发起方 reminder（`run_agent` 带 `target` 成功派发后经
  `SuccessWithMessages` 注入的 isMeta silent 消息）= 开场句 + 同一公共正文
  （对端 = 本次目标身份）。两处消费不写第二份。
- 措辞约束：简述、详细、reminder 与工具入参描述不出现 `Agent.target` 点记号与
  `@` 补全等模型不可见的 UI 概念。

## 4. 边界与错误路径

- 传输中途 SSH 链路断开 / 目标端写失败：工具错误点名底层原因；逐文件原子性保证
  无半写文件（暂存名带 `.tuxedo-transfer-tmp` 后缀，rename 前失败即清理）。
- 传输进行中发起会话被中止：宿主取消传输，工具结果按「工具被中止」收尾；已完成
  文件保留、无半写文件。
- 非 Electron 宿主：工具不在会话清单与系统提示词中；直接调用报「当前宿主不支持」，
  两端零写入。
- 旧宿主缺 `crossWorkspaceTransfer` 字段按不支持处理（与 `crossWorkspaceAgent` 同款
  兼容口径，`core-rs/src/ui_event.rs` 的 `unwrap_or(false)`）。
- 远程端非 `ssh` scheme 或没有可用凭证（`WorkspaceEndpoint.auth` 为 `null`）：
  拒绝执行并报错。凭证种类不限——口令与私钥身份（`sshKey`）都能建传输连接
  （`authSourceFor` 翻成建链来源；specs/053 FR-007）。
- 宿主结果文本含文件数、字节数、跳过符号链接数与两端身份。
- Overlay 对话 + 视图尚未建立：首次需要时按需建立，成功则照常搬运。
- Overlay 对话 + 视图建立失败（代理缺失 / 挂载失败 / 平台不支持）：工具错误点名原因，
  两端零写入；不退回真实磁盘。
- 视图端路径越出该对话工作区：工具错误（与 `Write` / `Edit` 的越界同族），两端零写入。
- 视图端单文件远大于单块上限：按块搬运，内容逐字节一致、内存占用与文件大小无关。
- 视图端在搬运过程中会话被关闭：该次传输报错，已搬完的文件保留，暂存件清理。
- 目标是另一个对话的叠加视图：不可达——端按工作区身份寻址，视图是对话私有的事实。

## 5. 非目标

- VS Code / TUI / PyCharm 宿主的跨工作区传输。
- 断点续传、差量同步、镜像删除（`--delete` 语义）、排除规则、权限位 / 修改时间
  保留、符号链接本身的复制。
- 传输进度的流式上报。
- 会话中途动态注入 / 移除工具（实测击穿前缀缓存，specs/028 调研结论）。
- 把某个对话的叠加视图当作传输的另一端：端仍是工作区身份，视图是对话私有的事实。
- 跨工作区派发的会话继承发起方的叠加视图：目标工作区那份会话恒按 `workspace` 记账
  （[docs/core/conversation-work-view.md 第 2 节](../core/conversation-work-view.md#2-归属)）。

## 6. 对需求基线的影响

- [US-60](user-stories/desktop.md#us-60-跨工作区文件传输)（EP-9 多工作区）。
- e2e：`e2e/electron/crossWorkspaceTransfer.spec.ts`（US-60：本地↔本地递归传输、
  守卫零写入）；Overlay 口径见 `e2e/electron/overlayMountProxyRemote.spec.ts`（真实
  叠加挂载 + 真实 SSH 远端，specs/056）。

## 7. 追溯矩阵

| 需求 | 实现落点 | 测试落点 | 覆盖 |
| --- | --- | --- | --- |
| FR-001 | `core-rs/src/tools/transfer.rs` 的 `definitions` / `normalize_transfer_targets` / `validate_input` / `run_transfer`；`core-rs/src/tool_input.rs` 的 `transfer_fields`（`StrOrNull`）；`src/host/workspaceTransfer.ts` 的 `transferPathIssue` / `LOCAL_PATH_STYLE`（绝对路径按该端口径判） | `core-rs/src/tools_agent_transfer_tests.rs`（`transfer_input_validation_matrix`、`transfer_empty_target_forms_map_to_the_default_end`）；`src/test/workspaceTransfer.test.ts`（路径写法判定）；对照表 `core-rs/fixtures/toolSchema.json` | 自动 |
| FR-002 | `src/host/crossWorkspaceRouting.ts` 的 `resolveTransferEnds`；`src/host/WebViewUI.ts` 的 `requestCrossWorkspaceTransfer`；`core-rs/src/engine/subagent.rs` 的 `transfer_hook` | `src/test/crossWorkspaceTransfer.test.ts`、`src/test/standaloneTransfer.test.ts` | 自动 |
| FR-003 | `src/host/workspaceTransfer.ts`（递归 / 覆盖合并 / 暂存改名 / 符号链接 / 中继）；`src/host/standalone/sshClient.ts` 的 `transferEndpoint` | `src/test/workspaceTransfer.test.ts`、`e2e/electron/crossWorkspaceTransfer.spec.ts` | 自动 |
| FR-004 | `core-rs/src/permission.rs` 的 `base_check` `Transfer` 分支 | `core-rs/src/tools_agent_transfer_tests.rs`（角色绑定不变式） | 自动 |
| FR-005 | `src/shared/AssistantEventBus.ts`、三宿主发送点、`core-rs/src/config.rs`、`core-rs/src/engine/query_loop.rs`、`core-rs/src/prompt.rs` | `src/test/bootstrapWiring.test.ts`、`core-rs/src/tools_agent_transfer_tests.rs`、`core-rs/src/engine_turn_tests.rs`（`transfer_and_remote_bash_follow_host_capabilities`） | 自动 |
| FR-006 | `core-rs/src/prompt.rs` 的 `transfer_usage_lines` / `TRANSFER_BRIEF_DETAILS` / `transfer_reminder`；`core-rs/src/engine/state.rs` 的 `transfer_counterpart` | `core-rs/src/prompt_tests.rs`、`core-rs/src/tools_agent_transfer_tests.rs` | 自动 |
| FR-007 | `src/host/ui/webviewMessageHandler.ts` 的 abort 中转取消；`core-rs/src/engine/permission.rs` 的 `cancellable_request` | `src/test/workspaceTransfer.test.ts`、`core-rs/src/engine_tests.rs` | 自动 |
| FR-008 | `src/webview/transferCard.ts` 的 `buildTransferCardModel`；`src/webview/tools/Transfer.tsx`；`core-rs/src/tools/transfer.rs` 的 `format_transfer_paths` | `src/test/transferCard.test.ts`、`core-rs/src/tools_agent_transfer_tests.rs`、`e2e/electron/crossWorkspaceTransfer.spec.ts` | 自动 |
| FR-009 | `core-rs/src/tools/transfer.rs` 的 `run_transfer` / `transfer_view_relative`；`core-rs/src/ui_request.rs` 的 `workViewFileIoRequested`；`core-rs/src/work_view_linux.rs` 的 `view_*`；`src/host/crossWorkspaceRouting.ts` 的 `planTransferChannels`；`src/host/workspaceTransfer.ts` 的 `viewEndpoint` | `core-rs/src/tools_agent_transfer_tests.rs`（`transfer_view_*`）、`src/test/crossWorkspaceTransfer.test.ts`（通道选择）、`src/test/workspaceTransfer.test.ts`（`viewEndpoint*`）、`e2e/electron/overlayMountProxyRemote.spec.ts` | 自动 |
