---
owner: pzlvv
last_reviewed: 2026-12-12
---

# 规格：Overlay 分支发布（publish）

本文描述 Overlay 对话的 **publish**：把叠加视图里已经提交的分支 HEAD 同步成真实仓库里的一个
**全新本地分支**。publish 不是 git commit——它不创建提交、不写工作树 / index、不切换当前分支、
不重置视图。发布后视图仍停在原分支，真实工作区也仍停在原分支。

publish 只检查一条一致性事实：真实仓库当前分支（base）与视图当前分支同名。两边 tip 的差异——
base 前进、落后、分叉——不由 publish 判断，也不自动 rebase / merge；由 base 分支上的对话 / 用户
自己合并并解冲突。

## 1. 定义与不变量

| 事实 | 发布前 | 发布后 |
| --- | --- | --- |
| 视图 HEAD | 视图当前分支的提交 | 不变 |
| 视图 refs / index / 工作树 | 不变 | 不变 |
| 真实仓库当前分支 / index / 工作树 | 不变 | 不变 |
| 真实仓库 refs | 目标分支不存在 | 只多一个 `refs/heads/<name>` |
| 真实仓库对象 | 不含视图新增提交 | 含视图提交（bundle 解包）与缺失的 LFS 对象；子模块仓库的对象不随发布同步 |

publish 与 git commit 是两个动作：需要发布的内容先在视图里 `git commit`；publish 没有提交信息
输入，也不跑 hooks / 签名。目标分支不会被 checkout，也不会推送远端。

## 2. 一致性判据

publish 只比较**符号引用名**：

- base 当前 HEAD 必须在分支上（detached 返回 `detached-head`）；
- 视图当前 HEAD 必须在分支上（detached 同样 `detached-head`）；
- 两边分支名必须相同（不同返回 `branch-mismatch`，原因点名两边分支）；
- 视图 HEAD 必须有提交（没有返回 `no-commits`）。

不比较 tip、祖先、基线、分叉或 ahead / behind。base 分支可以尚无提交（初始分支）：只要视图 HEAD
有提交且分支同名，publish 允许创建分支，目标分支指向视图 HEAD。

视图或磁盘工作树里未提交的改动不参与判据、不进入分支、也不阻塞发布；弹框提示「只同步已提交
HEAD，未提交改动（含 ignored）留在原地」。发布不写视图的 HEAD / refs / index / 工作树，也不新增
视图元数据；视图的持久化沿用既有 [Overlay 视图生命周期](conversation-work-view.md#6-生命周期)。

## 3. 目标分支

目标分支名由用户在弹框中指定并确认。Core 校验：

- 符合 git ref 命名规则（`git check-ref-format --branch`）；
- 在真实仓库中不存在；
- 不与已有 `refs/heads/` 形成前缀冲突。

存在 / 冲突 / 非法返回 `branch-exists` / `ref-conflict` / `invalid-branch-name`，不创建、不移动
任何 ref。创建是原子的：`git update-ref --stdin` 的 `create` 要求目标 ref 不存在，并发创建同名
分支时至多一个成功，另一个得到 `branch-exists`。没有快进、force、覆盖、重命名或删除已有分支的
路径。

界面预填的建议名由 Core 按真实仓库 ref 计算（`overlay/<会话短名>`，冲突时追加序号），必须是当前
不存在且无前缀冲突的名字。上一次发布的分支名不作为预填值——它已经存在，publish 不记录「上次
发布的分支」。

## 4. 执行

1. 视图里 `git bundle create <git-scratch>/publish-<id>.bundle <view-ref> --not <base-tip>`；
   base tip 不在视图对象库里时生成完整 bundle（真实仓库已有公共历史，解包会去重）。
2. 真实仓库里 `git bundle unbundle <bundle>`：只写对象，不创建 / 移动任何 ref。
3. 把视图 `.git/lfs/objects` 里存在、真实仓库缺失的 LFS 对象按 OID 目录复制过去；
   没有 LFS 对象时是空操作。
4. `git update-ref --stdin` 的 `create refs/heads/<name> <view-head>` 原子创建目标分支。
5. 校验目标 ref 指向视图 HEAD，清理 bundle。

bundle 只打包超级项目的提交、树与 blob；树里的 gitlink（mode `160000` 的子模块指针）随提交
原样进入目标分支。子模块是独立仓库，它的对象、refs 与工作树不参与发布。

对象传输与 ref 创建分离：传输失败发生在 ref 创建之前，目标 ref 不存在（对象可能残留，无害）；
原子创建失败时目标 ref 不存在或保持原值。bundle 写在视图外的 `git-scratch`，不进 upper。

## 5. 入口与两种宿主

publish 入口只有对话项右上角的 **⋯ 悬浮菜单** 一处；Electron 原生侧栏与 webview 对话列表同一形态。
该菜单只收编「智能命名」并新增「发布Overlay到分支...」；重命名 / 删除 / 关闭仍留在原来的
按钮位置。`workspace` 对话的 ⋯ 菜单里发布项置灰（hint 说明非 Overlay）；子代理行不提供 ⋯
菜单，只有关闭。不提供会话区域或对话列表的右键发布入口；既有局部右键菜单（如消息时间线
状态点的回退菜单）照常只处理自身命中范围：

- 发布项只有一条，不在菜单正文里铺 branch / commit 或原因；
- Electron 原生侧栏查询未打开对话的状态时，宿主先登记会话工作区并让 Core 从磁盘后台装载
  会话（不创建聊天视图）；点击发布时在侧栏内直接显示分支名弹框并调用 Core，不打开 / 切换
  聊天视图，因此未加载的对话也能发布；
- 发布项打开时经 `UiRequest.workViewPublishStateRequested` 取最新状态；请求未回时显示检查中并置灰；
- ready 可点击，打开分支名弹框；
- blocked 置灰，鼠标悬停的 hint（`title`）显示原因，不打开弹框；
- 菜单在外部点击 / Esc / 窗口尺寸变化 / 失焦时关闭。

弹框展示 base / 视图两支的 branch + commit、未提交改动的警告，以及「tip 差异由 base 对话合并 /
解冲突」的说明。确认后经 `UiRequest.workViewPublishRequested` 发布；成功显示新分支名与复制入口，
失败在弹框内显示原因并保持打开，方便改名重试。

Electron 原生侧栏的弹框经 `sidebar:work-view-publish` IPC 直接转成 Core 的
`UiRequest.workViewPublishRequested`，不经过聊天 webview；Electron 多视图与 VS Code 单视图
仍呈现 webview 版的 ⋯ 悬浮菜单 / 弹框，webview 消息 `requestWorkViewPublishState` /
`publishWorkViewBranch` 经共享 `WebviewMessageHandler` 翻译成同一组 `UiRequest`，结果分别以
`setWorkViewPublishState` / `setWorkViewPublishResult` 推回来源会话。宿主不计算 git 事实，
也不缓存状态。远端 Core 的发布在 Core 所在机器执行，宿主只渲染结果。

## 6. 支持边界

| 情形 | 预期 |
| --- | --- |
| 非 git 工作区 | blocked `not-a-git-workspace`；无发布出口 |
| 工作区本身是 worktree / 子模块（`.git` 是文件）或 bare | blocked `unsupported-git-layout` |
| 超级项目使用 Git LFS | 允许；bundle 解包后补齐真实仓库缺失的 LFS 对象（子模块的 LFS 对象不在同步范围） |
| shallow 仓库 | blocked `shallow-repository` |
| 工作区包含子模块（`.gitmodules` / gitlink） | 允许；只同步超级项目分支，子模块仓库与其对象不参与 |
| base / 视图 HEAD detached | blocked `detached-head` |
| base 与视图当前分支不同名 | blocked `branch-mismatch` |
| 视图 HEAD 没有提交 | blocked `no-commits` |
| 视图 / 代理不可用 | blocked `view-unavailable` |
| owner、子代理、后台 Bash、在途 Transfer 忙 | blocked `busy`；空闲后重试 |
| 视图有未提交改动 | 允许；只同步 HEAD；改动留在视图 |
| base 与视图 tip 不同 | 允许；冲突由 base 对话处理 |

发布期间视图级互斥生效：新的工具执行、视图文件 IO / Transfer 在 `publishing` 时直接失败；
视图关闭 / 删除延后到发布结束，不出现半读视图或半建分支。

## 7. 失败路径

| 情形 | 预期 |
| --- | --- |
| 目标分支已存在 | `branch-exists`；不创建 / 不移动 / 不覆盖 ref |
| 分支名非法 | `invalid-branch-name`；不创建 ref |
| 与已有 ref 前缀冲突 | `ref-conflict`；不创建 ref |
| 并发创建同名分支 | 原子 `create` 只有一个成功；另一个 `branch-exists` |
| 对象传输失败 | 无目标 ref；视图与磁盘不变 |
| 对象写入失败 | 无目标 ref；对象可能部分残留 |
| ref 原子创建失败 | 无目标 ref；对象残留无害 |
| 发布期间 webview 关闭 | Core 继续完成或失败；分支状态留日志 |
| Core 在发布中途崩溃 | 目标 ref 要么不存在，要么指向视图 HEAD |
| Core 重启 | 分支留在磁盘；视图 HEAD / upper 保留；可再次发布 |

## 8. 与 Overlay 视图的关系

publish 不改变 Overlay 视图的形态、归属或生命周期；视图仍在原分支，下一次 publish 从同一视图
继续。删除 / 重置视图不删除已发布的分支；分支直接在真实仓库里用 git 查看、merge 或丢弃。

与 [第 8 节「与分支历史的区别」](conversation-work-view.md#8-与分支历史的区别) 的口径一致：
publish 只做「已提交分支 → 新磁盘分支」的同步，不做 git commit 历史、回滚、分支更新或跨对话合并。
base 与视图 tip 的差异、以及发布分支合回 base 时的冲突，由 base 分支上的对话 / 用户自己用 git
处理。
