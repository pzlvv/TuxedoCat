---
status: 已收敛
---

# 改动规格：Overlay 分支发布（publish）

本文定义 Overlay 对话的 **publish**：把叠加视图里**已经提交**的分支 HEAD 同步成真实仓库里的一个
**全新本地分支**。publish 不是 git commit——它不创建提交、不写工作树 / index、不切换分支、不重置
视图。发布后视图仍停在原分支，真实工作区也仍停在原分支；下一次 publish 从同一视图继续。

发布只要求一个一致性事实：**真实仓库当前分支（base）与视图当前分支同名**。两边 tip 的差异——
base 前进、落后、分叉——不由 publish 判断，也不自动 rebase / merge；由 base 分支上的对话 / 用户
自己合并并解冲突。

入口在共享 webview 的会话头部，右键弹出 webview 内的菜单；Electron 多视图与 VS Code 单视图使用
同一套实现，不做宿主原生菜单。

## 目录

- [影响基线](#影响基线)
- [用户场景与验收标准](#用户场景与验收标准)
- [功能需求](#功能需求)
- [边界与错误路径](#边界与错误路径)
- [非目标](#非目标)
- [对需求基线的影响](#对需求基线的影响)
- [追溯矩阵](#追溯矩阵)
- [收敛记录](#收敛记录)

## 影响基线

| 基线文档 | 章节 | 变更 | 说明 |
| --- | --- | --- | --- |
| [docs/core/conversation-work-view.md](../../../../docs/core/conversation-work-view.md) | [第 7 节 失败路径](../../../../docs/core/conversation-work-view.md#7-失败路径) | 修改 | 发布阻塞与失败原因指向新文档 |
| [docs/core/conversation-work-view.md](../../../../docs/core/conversation-work-view.md) | [第 8 节 与分支历史的区别](../../../../docs/core/conversation-work-view.md#8-与分支历史的区别) | 修改 | 明确 publish 只把已提交分支同步成新磁盘分支；分支同名即可，tip 差异由 base 对话解冲突 |
| [docs/core/overlay-publish.md](../../../../docs/core/overlay-publish.md) | — | 新增 | publish 的定义、分支同名判据、目标分支、UI、失败路径与不变量 |
| [docs/README.md](../../../../docs/README.md) | Core 与进程地图 | 修改 | 登记新文档 |
| [docs/core/standalone-core.md](../../../../docs/core/standalone-core.md) | [第 4 节 契约](../../../../docs/core/standalone-core.md#4-契约) | 修改 | `UiRequest` 数量与名单新增两个 publish 请求 |
| [docs/core/standalone-core-boundaries.md](../../../../docs/core/standalone-core-boundaries.md) | [第 2 节 宿主侧的 Core 事实读取](../../../../docs/core/standalone-core-boundaries.md#2-宿主侧的-core-事实读取) | 修改 | 新增 publish 状态 / 发布两行 |
| [docs/architecture/events.md](../../../../docs/architecture/events.md) | [第 2 节 事件词汇表](../../../../docs/architecture/events.md#2-事件词汇表) | 修改 | `UiRequest` 数量与总事件数重算 |
| [docs/architecture/host-ui-modules.md](../../../../docs/architecture/host-ui-modules.md) | [第 3 节 WebviewMessageHandler](../../../../docs/architecture/host-ui-modules.md#3-webviewmessagehandler) | 修改 | webview 消息类型数量与分发分区新增两个处理器 |
| [docs/hosts/host-info.md](../../../../docs/hosts/host-info.md) | [第 3 节 消费点](../../../../docs/hosts/host-info.md#3-消费点) | 修改 | `App.tsx` 顶栏新增 Overlay publish 入口与右键菜单 |
| [docs/features/user-stories/dialog-core.md](../../../../docs/features/user-stories/dialog-core.md) | — | 新增 | 新增 US-81 |
| [docs/features/user-stories.md](../../../../docs/features/user-stories.md) | 目录 / [附录：US 与 e2e 场景用例映射](../../../../docs/features/user-stories.md#附录us-与-e2e-场景用例映射) | 修改 | 索引范围与 US-81 的 e2e 映射 |

## 用户场景与验收标准

- 场景 1：入口与状态
  - **AC-1**（FR-005）：GIVEN 一个 `isolated` 的顶层对话 WHEN 对话加载完成 THEN 会话头部出现 publish 按钮，`workspace` 对话与本地子代理对话不出现。
  - **AC-2**（FR-005）：GIVEN publish 按钮 WHEN 用户右键 THEN webview 内弹出菜单并显示最新状态；ready 显示「Publish to branch…」，blocked 显示原因且发布项禁用。
  - **AC-3**（FR-005）：GIVEN Electron 多视图与 VS Code 单视图 WHEN 用户右键 publish 按钮 THEN 两种宿主呈现同一套菜单与弹框，宿主原生菜单不参与。
  - **AC-4**（FR-010）：GIVEN 以本地子代理会话 id 发起状态 / 发布请求 WHEN Core 处理 THEN 解析到视图所有者，返回与所有者会话 id 相同的结果；子代理界面仍不显示入口。
- 场景 2：一致性判据
  - **AC-5**（FR-002）：GIVEN base 当前分支与视图当前分支同名 WHEN 读取状态 THEN 返回 ready，并给出 base / 视图两支的 branch + commit（base 无提交时为 null）与一个当前不存在的建议分支名。
  - **AC-6**（FR-002）：GIVEN base 当前分支与视图当前分支不同名 WHEN 读取状态 THEN 返回 blocked `branch-mismatch`，原因点名两边分支；不自动切换分支，不创建分支。
  - **AC-7**（FR-002）：GIVEN base 当前分支与视图当前分支同名 WHEN base 的 tip 与视图 HEAD 不同（前进 / 落后 / 分叉）THEN 状态仍为 ready；发布只创建独立分支，不回退、不 merge、不 rebase，冲突由 base 对话处理。
  - **AC-8**（FR-002）：GIVEN base 或视图当前 HEAD 不在分支上 WHEN 读取状态 THEN 返回 blocked `detached-head`；不创建分支。
  - **AC-9**（FR-002）：GIVEN 视图 HEAD 还没有任何提交 WHEN 读取状态 THEN 返回 blocked `no-commits`；不创建分支。
  - **AC-10**（FR-002）：GIVEN 视图有未提交改动（含 ignored）WHEN publish 成功 THEN 分支内容只来自视图 HEAD，未提交改动不进入分支且仍留在视图；弹框已提前警告。
  - **AC-11**（FR-002）：GIVEN 磁盘工作树有未提交改动 WHEN publish 成功 THEN 分支不包含磁盘未提交改动，磁盘工作树与 index 不变。
- 场景 3：发布成功
  - **AC-12**（FR-004）：GIVEN ready 状态 WHEN 用户输入一个合法的、不存在的分支名并确认 THEN 真实仓库出现该分支，tip 等于视图 HEAD；视图分支 / HEAD / index / 工作树不变，磁盘当前分支 / index / 工作树不变。
  - **AC-13**（FR-004）：GIVEN publish 成功 WHEN 检查目标分支历史 THEN 历史等于视图已提交历史，没有新增提交、没有新提交信息、没有 hooks / 签名动作。
  - **AC-14**（FR-003）：GIVEN 目标分支已存在 WHEN 确认发布 THEN 返回 `branch-exists`，不创建、不移动、不覆盖任何 ref；弹框保持打开供改名。
  - **AC-15**（FR-003）：GIVEN 目标分支名非法或与已有 ref 前缀冲突 WHEN 确认发布 THEN 返回 `invalid-branch-name` / `ref-conflict`，不创建 ref。
  - **AC-16**（FR-003）：GIVEN 两个请求并发创建同名新分支 WHEN 两者都尝试原子创建 THEN 至多一个成功，另一个返回 `branch-exists`；仓库里恰好一个该分支。
  - **AC-17**（FR-008）：GIVEN publish 成功 WHEN 用户再次打开菜单 THEN 视图仍在原分支，状态仍按同名判据给出 ready 与新的、当前不存在的建议名；用同名再次发布会返回 `branch-exists`。
- 场景 4：互斥与失败
  - **AC-18**（FR-006）：GIVEN 视图的所有者或本地子代理正在执行 / 有后台 Bash / 有在途 Transfer WHEN 打开菜单或确认发布 THEN 返回 blocked `busy`，不创建分支；全部空闲后可重试。
  - **AC-19**（FR-006）：GIVEN 状态检查完成后 base 或视图发生变化 WHEN 用户确认发布 THEN 发布重新检查并返回 blocked，不基于过期状态创建分支。
  - **AC-20**（FR-007）：GIVEN 非 git 工作区、`.git` 文件（worktree / submodule）、bare、shallow、LFS 或子模块 WHEN 读取状态 THEN 返回对应的 blocked reason，不创建分支。
  - **AC-21**（FR-004）：GIVEN 对象传输或 ref 原子创建失败 WHEN 发布 THEN 目标 ref 不存在（未被创建 / 移动），视图与磁盘工作树 / index / 当前分支不变，错误在弹框内可见。
  - **AC-22**（FR-006）：GIVEN publish 正在执行 WHEN 用户删除或重置该视图 THEN 删除 / 重置与发布串行，不出现半读视图或半建分支。
  - **AC-23**（FR-009）：GIVEN 发布成功后 Core 重启 WHEN 重新打开同一对话 THEN 视图仍在原分支、HEAD / upper 保留；publish 没有额外写视图，下一次发布仍可用。
  - **AC-24**（FR-004）：GIVEN 远端 Core WHEN 发布成功 THEN 分支建在 Core 所在机器的真实仓库，宿主只显示结果，不参与 git 事实计算。
  - **AC-25**（FR-001）：GIVEN 视图里已有提交 WHEN publish 成功 THEN 发布过程没有创建 commit、没有写入视图或磁盘的工作树 / index / 当前分支，视图仍停在原分支。

## 功能需求

### FR-001：publish 是已提交分支的同步

publish 把 Overlay 视图当前分支的 HEAD 提交同步为真实仓库里的一个全新本地分支。publish 不创建
commit、不修改视图或真实仓库的工作树 / index / 当前分支、不 reset、不 checkout。发布后视图仍在
原分支，磁盘仍在原分支；同一条对话可以继续产生提交并再次 publish。

「publish」与 git commit 是两个动作：需要发布的内容必须先在视图里 `git commit`；publish 本身
没有提交信息输入。

### FR-002：base 与视图当前分支同名即可发布

publish 只检查一个一致性事实：真实仓库当前分支（base）与视图当前分支同名。判断依据是两边
`HEAD` 的符号引用名；任一侧不在分支上（detached）返回 `detached-head`，名字不同返回
`branch-mismatch`，原因点名两边分支。

- 不比较 tip、祖先、基线、分叉或 ahead / behind；base 前进、落后、与视图分叉都不阻塞发布。
- base 分支可以尚无提交（初始分支）：只要视图 HEAD 有提交且分支同名，允许发布；视图 HEAD 没有
  提交返回 `no-commits`。
- 视图或磁盘工作树里未提交的改动不参与判据、不进入分支、也不阻塞发布；弹框必须提示「只同步已
  提交 HEAD，未提交改动（含 ignored）留在原地」。
- 发布不做 rebase / merge / cherry-pick / 冲突解决；base 与视图 tip 的差异、以及发布分支合回
  base 时的冲突，由 base 分支上的对话 / 用户自己用 git 处理。

### FR-003：目标分支必须新建

目标分支名由用户在弹框中指定并确认。Core 校验：

- 符合 git ref 命名规则；
- 在真实仓库中不存在；
- 不与已有 `refs/heads/` 形成前缀冲突。

存在 / 冲突 / 非法一律报错，**不提供快进、覆盖、force、重命名或删除已有分支的路径**。创建是一个
原子的「ref 必须不存在」操作：并发创建同名分支时至多一个成功，另一个得到 `branch-exists`；创建
失败不创建、不移动任何 ref。目标分支是普通本地分支，不自动 checkout，不推送远端。

界面预填的建议名由 Core 按真实仓库 ref 计算，必须是当前不存在且无前缀冲突的名字。因为目标必须
新建，界面上一次发布过的分支名不能作为预填值。

### FR-004：同步内容与不变量

publish 成功后：

- 目标分支 tip 等于视图 HEAD 提交；
- 目标分支历史等于视图已提交历史（含视图内已有的提交与合并），不新增 commit；
- 真实仓库只增加对象与一个 `refs/heads/<name>`；当前分支、index、工作树不变；
- 视图的分支、HEAD、index、工作树不变；
- 视图 / 磁盘里未提交的改动（含 ignored 文件）不在分支里，也不被删除；
- 目标分支不被 checkout，不触发 hooks / 签名。

对象传输与 ref 创建分离：任何传输失败都发生在 ref 创建之前；ref 创建是一次原子操作，失败时目标
ref 不存在（对象可能残留，无害）；创建成功后校验 ref 指向视图 HEAD。发布成功后真实仓库的
`git status` 与当前分支不受影响。

### FR-005：入口与两种宿主

publish 入口是共享 webview 会话头部的按钮，只在 `isolated` 的顶层对话显示；`workspace` 对话与
本地子代理对话不显示。左键不打开菜单、不触发发布，按钮 tooltip 说明按右键操作。右键按钮弹出
webview 内自绘菜单（不走宿主原生菜单）：

- 菜单打开时向 Core 请求最新状态；请求未回时显示检查中；
- ready 显示「Publish to branch…」，点击打开分支名弹框；
- blocked 显示原因，发布项禁用，不打开弹框；
- 菜单在外部点击 / Esc / 窗口尺寸变化 / 失焦时关闭，与既有 webview 菜单同一口径。

弹框展示 base / 视图两支的 branch + commit、未提交改动的警告、以及「tip 差异由 base 对话合并 /
解冲突」的说明，另有分支名输入。确认后显示进行中状态；成功显示新分支名与复制入口；失败在弹框内
显示对应错误并保持打开，方便改名重试。

Electron 多视图与 VS Code 单视图必须呈现同一套按钮 / 菜单 / 弹框；webview 消息
`requestWorkViewPublishState` / `publishWorkViewBranch` 经共享 `WebviewMessageHandler` 翻译成
`UiRequest.workViewPublishStateRequested` / `workViewPublishRequested`，结果分别回
`setWorkViewPublishState` / `setWorkViewPublishResult`。宿主不计算 git 事实，也不缓存状态；宿主
（含远端 Core 宿主）只负责把状态 / 结果转发给来源 webview。

### FR-006：互斥与视图稳定

发布要求共享该视图的所有会话空闲：所有者在运行轮次、本地子代理在运行、前台 / 后台 Bash 在跑、
视图端 Transfer 在途时都返回 `busy`，不创建分支。

状态检查与发布执行期间持有视图级的发布互斥：新的工具执行、视图文件 IO / Transfer、视图重置 /
删除与发布串行；不出现「读一半 upper 被删」或「检查后 HEAD 被改」。用户确认发布后再次校验
base / 视图当前分支与视图 HEAD；状态变化则 blocked，不基于过期状态创建分支。

publish 没有取消动作：确认后要么创建分支，要么失败；webview 在发布途中关闭不中止 Core 侧操作，
结果记日志。视图删除 / 重置在发布结束后执行。

### FR-007：git 支持边界

只处理**正常的 `.git` 目录**仓库：非 git 工作区、`.git` 是文件（worktree / submodule）、bare、
shallow、使用 Git LFS、或包含子模块的工作区一律返回稳定 blocked reason，不创建分支。

非 git 的 Overlay 对话仍可继续做文件隔离，只是没有 publish 出口。判断在 Core 所在机器的真实工作区
上完成，与宿主平台无关。

### FR-008：发布后的状态与下一次 publish

成功后视图不切换、不重置，仍停在原分支；目标分支留在真实仓库。下一次状态重新计算：

- base 与视图当前分支仍同名 → ready，给出一个新的、当前不存在的建议名；
- 用户输入同名 → `branch-exists`；
- base / 视图分支不同名、任一 detached 或视图 HEAD 无提交 → 对应 blocked。

已发布过的视图 HEAD 仍可发布到**另一个**新分支名；publish 不限制同一 tip 只发布一次。删除 / 重置
视图不删除已发布的分支。publish 不记录「上次发布的分支」，因为目标必须新建、分支直接在真实仓库
里用 git 查看。

### FR-009：发布不改变视图生命周期

publish 不写视图的 HEAD、refs、index、工作树或 upper，不新增视图元数据；视图的持久化沿用既有
Overlay 视图生命周期。发布成功后关闭 / 重开对话或 Core 重启，视图仍在原分支，下一次 publish
仍可用；视图重置 / 删除时按既有规则回收 upper，不影响已发布的分支。

### FR-010：会话路由与所有者

状态与发布请求按 `sessionId` 路由到该会话所属 Core；Core 按既有 Overlay 视图所有者规则解析本地
子代理（父链上溯），以子代理 id 请求返回所有者的视图结果。界面只在所有者对话显示入口；子代理
对话不显示。

请求属于慢请求：状态读取可能按需建立视图 / 拉起代理，发布要读写 Core 所在机器的真实 git 仓库；
两者不阻塞 Core 帧循环。远端 Core 的发布在 Core 所在机器执行，宿主只渲染结果。

## 边界与错误路径

| 情形 | 预期 |
| --- | --- |
| 非 git 工作区 | 状态 blocked `not-a-git-workspace`；无发布入口；不建分支 |
| `.git` 是文件 / bare / 不支持的仓库形态 | blocked `unsupported-git-layout`；不建分支 |
| 工作区使用 Git LFS | blocked `lfs`；不建分支 |
| shallow 仓库 | blocked `shallow-repository`；不建分支 |
| 工作区有子模块 | blocked `submodule`；不建分支 |
| base 当前 HEAD 不在分支上 | blocked `detached-head`；不建分支 |
| 视图当前 HEAD 不在分支上 | blocked `detached-head`；不建分支 |
| base 与视图当前分支不同名 | blocked `branch-mismatch`；原因点名两边分支；不建分支 |
| 视图 HEAD 没有任何提交 | blocked `no-commits`；不建分支 |
| base 分支尚无提交、视图 HEAD 有提交且分支同名 | 允许；目标分支指向视图 HEAD |
| base 与视图 tip 不同（前进 / 落后 / 分叉） | 允许；publish 不做祖先校验；冲突由 base 对话处理 |
| 视图 HEAD 与 base tip 相同（没有新提交） | 允许；目标分支指向视图 HEAD |
| 视图有未提交改动（含 ignored） | 允许发布；只同步 HEAD；弹框警告；改动留在视图 |
| 磁盘工作树 dirty | 允许发布；不进入分支；弹框提示 |
| owner / 子代理 / 后台 Bash / Transfer 忙 | blocked `busy`；不建分支；空闲后重试 |
| 视图 / 代理不可用 | blocked `view-unavailable`；不建分支 |
| 分支名为空 / 非法 | `invalid-branch-name`；不建 ref |
| 目标分支已存在 | `branch-exists`；不创建 / 不移动 / 不覆盖 ref |
| 目标分支与已有 ref 前缀冲突 | `ref-conflict`；不建 ref |
| 并发创建同名分支 | 原子 create 只有一个成功；另一个 `branch-exists` |
| 对象传输失败 | 无目标 ref；视图与磁盘不变；错误可见 |
| 对象写入失败 | 无目标 ref；对象可能部分残留；错误可见 |
| ref 原子创建失败 | 无目标 ref；对象残留无害；错误可见 |
| 发布期间 webview 关闭 | Core 继续完成或失败；分支状态留日志；视图不变 |
| 发布期间删除 / 重置视图 | 与发布串行；发布结束后再删；不出现半读视图 |
| Core 在发布中途崩溃 | 目标 ref 要么不存在，要么指向视图 HEAD；对象残留无害 |
| Core 重启 | 分支留在磁盘；视图 HEAD / upper 保留；可再次发布 |
| 远端 Core | 分支建在 Core 所在机器；宿主只显示结果 |
| 子代理会话 id | 按所有者解析；子代理界面无入口 |

## 非目标

- **不做 git commit**：不创建提交、不收提交信息、不跑 hooks / 签名；要发布的内容先由用户在视图里提交。
- **不校验 base tip / 祖先 / 分叉**：base 与视图 tip 的差异、以及合回 base 时的冲突，由 base
  分支上的对话 / 用户自己用 git 合并并解冲突。
- **不写工作树 / index / 当前分支**：视图与磁盘两侧都不写、不切换、不 checkout。
- **不 reset 视图**：发布后视图保持原分支；重置是独立动作。
- **不更新已有分支**：没有快进、force、覆盖、重命名或删除；目标必须是新分支。
- **不自动 rebase / merge / cherry-pick / 解冲突**。
- **不支持 LFS / worktree / submodule / shallow / bare**：这些情况直接 blocked。
- **不支持非 git 工作区**：Overlay 仍可用，但没有 publish 出口。
- **不推送远端**：只在 Core 所在机器的真实仓库创建本地分支。
- **不做发布历史 / 回滚 / 分支列表 UI**：不记录上次发布的分支，分支直接在仓库里用 git 查看。
- **不做发布后的自动切换**：磁盘保持当前分支，目标分支留在仓库里由用户审查 / 合并。
- **不做跨对话 / 跨工作区合并**。
- **不做 TUI / 宿主原生菜单入口**：入口在共享 webview；Electron 多视图与 VS Code 单视图必测，
  其它共享 webview 宿主沿用同一消息协议。

## 对需求基线的影响

新增 US-81（写入 `docs/features/user-stories/dialog-core.md`，紧跟 US-79）：

> 作为用户，我希望在 base 与 Overlay 视图处于同一分支时，把视图里已经提交的分支发布成真实仓库
> 里的一个新分支，这样我可以在不动当前工作树和当前分支的情况下，用 git 审查、合并或丢弃它，
> 并且继续在原 Overlay 视图里迭代；分支差异和冲突由 base 对话处理。

e2e 登记：

- `e2e/webview/overlayPublish.spec.ts` 覆盖 US-81 的 webview 侧：入口显隐（isolated 顶层 /
  workspace / 子代理）、右键菜单、ready / blocked（含 `branch-mismatch`）、弹框、分支名校验、
  `branch-exists` 内联错误、成功结果；同一用例分别以单视图 / 多视图 `hostInfo` 跑一遍。
- Core 侧发布逻辑（base / 视图分支同名判据、tip 不同仍允许、bundle / 解包、原子 ref 创建、视图 /
  磁盘不变）由 `core-rs/src/work_view_publish_tests.rs` 用真实临时 git 仓库锁定；真实 overlay 上的
  视图 HEAD / bundle 路径由 `core-rs/src/work_view_tests.rs` 的 overlay 用例锁定。
- 整链路（真实 Overlay 挂载 + 真实 git 仓库 + 两种宿主）需要本机 mount proxy 与可写仓库，CI
  e2e 车道不提供；按既有 Overlay e2e 豁免口径登记，由上述 core-rs 用例覆盖语义。
- 索引：`docs/features/user-stories.md` 的 dialog-core 分册范围补 US-81，附录映射表补上面的用例行。

## 追溯矩阵

| 需求 | 实现落点 | 测试落点 | 覆盖 |
| --- | --- | --- | --- |
| FR-001 | `core-rs/src/work_view_publish.rs`、`UiRequest.workViewPublishRequested` | `core-rs/src/work_view_publish_tests.rs`（发布后视图 / 磁盘不变） | 自动 |
| FR-002 | base / 视图当前分支同名判据 | `core-rs/src/work_view_publish_tests.rs`（match / mismatch / detached / no-commits / tip 不同） | 自动 |
| FR-003 | `git check-ref-format` + 原子 ref 创建 | `core-rs/src/work_view_publish_tests.rs`（exists / conflict / 并发） | 自动 |
| FR-004 | `git bundle` / `git bundle unbundle` + ref 校验 | `core-rs/src/work_view_publish_tests.rs`、`core-rs/src/work_view_tests.rs` | 自动 |
| FR-005 | webview 顶栏按钮 / 右键菜单 / 弹框 + `requestWorkViewPublishState` / `publishWorkViewBranch` | `e2e/webview/overlayPublish.spec.ts`、`src/test/overlayPublishHost.test.ts` | 自动 |
| FR-006 | 视图级发布互斥 + 重新校验 | `core-rs/src/work_view_tests.rs`（publishing / active_ops / release 延后）+ `main.rs` 的 `publish_busy` 组合既有 `is_session_idle` / 后台 Bash 判据 | 自动 |
| FR-007 | git 形态 / LFS / shallow / submodule 判据 | `core-rs/src/work_view_publish_tests.rs` | 自动 |
| FR-008 | 发布后视图不变 + 新建议名 + 同名拒绝 | `core-rs/src/work_view_publish_tests.rs`、`e2e/webview/overlayPublish.spec.ts` | 自动 |
| FR-009 | 视图生命周期不变（不新增记录） | `core-rs/src/work_view_tests.rs`（视图 HEAD / upper 持久化） | 自动 |
| FR-010 | 所有者解析 + 慢请求注册 + 宿主路由 | `core-rs/src/work_view_tests.rs`、`src/test/overlayPublishHost.test.ts` | 自动 |

## 待澄清

（无——只要求 base 与视图当前分支同名、tip / 祖先 / 分叉由 base 对话处理、目标分支必须新建 +
原子 create、视图发布后不变、Electron 多视图与 VS Code 单视图共用 webview 入口，均已确认。）

## 收敛记录

- **已满足**
  - FR-001（AC-25）：publish 只做 bundle + 原子 ref create，不创建 commit、不写视图 / 磁盘的工作树 /
    index / 当前分支；`work_view_publish_tests::publish_creates_new_branch_and_leaves_both_worktrees_untouched`
    断言两侧 HEAD、当前分支、工作树与 index 不变，`work_view_publish_tests` 其余用例断言目标分支 tip
    等于视图 HEAD。
  - FR-002（AC-5 ~ AC-11）：`work_view_publish::state` 只比较 base / 视图当前分支；ready /
    `branch-mismatch` / `detached-head` / `no-commits` / 分歧 tip 由
    `work_view_publish_tests` 的 `state_*` 用例覆盖；未提交改动不阻塞、不进入分支。
  - FR-003（AC-14 ~ AC-16）：`DiskGit::validate_target` + `update-ref --stdin create` 原子创建；
    `publish_rejects_invalid_existing_and_prefix_conflicting_names` 与
    `atomic_create_ref_rejects_existing_ref_without_moving_it` 覆盖 exists / invalid / prefix
    conflict；并发同名由原子 `create` 的语义保证（同一命令失败侧）。
  - FR-004（AC-12 / AC-13 / AC-21 / AC-24）：`publish` 用状态检查时捕获的视图 HEAD 生成 bundle，
    生成前后校验分支 tip；传输 / ref 创建失败不移动目标 ref；目标分支历史等于视图已提交历史。
    `work_view_publish_tests` 与 `work_view_tests::work_view_publish_syncs_committed_branch_to_disk`
    覆盖；远端 Core 走同一份 Core 代码。
  - FR-005（AC-1 ~ AC-3）：`e2e/webview/overlayPublish.spec.ts` 5 条通过（单视图成功 / blocked /
    branch-exists / 入口显隐 / 多视图浮窗）；`e2e/helpers/fakeHost.ts` 按真实 wire 应答；
    `src/test/overlayPublishHost.test.ts` 6 条通过（wire → UiRequest、按会话回包、错误兜底）。
  - FR-006（AC-18 / AC-19 / AC-22）：`main.rs` 的 `publish_busy` 组合 `is_session_idle`（含本地
    子代理）、后台 Bash、`publishing`、`active_ops`；`work_view_tests::work_view_publish_guards_and_deferred_release`
    覆盖在途 IO 拒绝发布、发布中拒绝新 IO、release 延后到发布结束；`bundle_create` 校验确认后
    视图 HEAD 未变化。
  - FR-007（AC-20）：`DiskGit::repo_shape` 覆盖 non-git / `.git` 文件 / bare / shallow / LFS /
    submodule；`repo_shape_blocks_non_git_worktree_and_lfs_and_submodule` 通过。
  - FR-008（AC-17）：发布后视图仍在原分支；同名再次发布返回 `branch-exists`；同一 tip 可发布到
    另一个新分支名；`work_view_publish_tests` 与 e2e 覆盖。
  - FR-009（AC-23）：publish 不新增视图元数据、不写视图 HEAD / refs / index / 工作树；
    `work_view_tests` 的发布用例断言视图 HEAD 不变，跨 Core 重启的视图持久化沿用既有 upper 生命周期。
  - FR-010（AC-4）：`overlay_owner` 解析子代理 → 所有者；`overlayPublishHost.test.ts` 覆盖按会话
    回包；状态 / 发布请求都进 `is_slow_ui_request`。
  - 验证：`npm run check-types` / `lint` / `compile-tests` / `check-types:e2e` /
    `fmt:rust:check` / `test:unit -- docs-lint` 全绿；`overlay-publish-host` 6 条、
    `overlayPublish` E2E 5 条、`cargo test work_view_publish` 10 条全绿；`npm run test:core`
    退出码 0；`npm run build:core:linux-x64` 与 Linux 测试代码 `cargo check` 通过。
- **偏差**：真实 overlay + git 的整链路需要 mount proxy 与可写仓库，CI e2e 车道不提供；按 spec 的
  既有 overlay 豁免口径由 `work_view_publish_tests`（临时真实 git 仓库）与 `work_view_tests`
  （真实 overlay 用例，可用时运行、不可用时跳过）锁定；UI 侧由 Playwright E2E 覆盖。
- **未做**：无。
