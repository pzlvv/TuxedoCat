---
status: 已修
---

# 缺陷：手动压缩收尾后 thinking 帧动画在 idle 会话上长亮

会话已 idle（core 运行时事实 `queryRunning=false`、流水灯 / abort 按钮都已回空闲），
但主对话时间线上的 thinking 动画不熄灭，且显示的是 `thinking` 模式的帧动画
（不是压缩的涟漪文案动画）。实测触发场景：SSH 后台运行的会话，断开后重新打开连接，
再点击手动压缩——压缩动画播完后帧动画长亮，之后没有任何事件能把它熄灭
（直到下一次发消息走完一对 queryBegin / queryEnd）。

## 现状

熄灭与否由 `handleStreamCompressProgress`（`src/webview/hooks/handlers/streamHandlers.ts`）
的 complete / error 分支决定：`restoredActiveQuery = targetState.preCompressHasActiveQuery ?? false`，
再经 `shouldShowThinkingAfterCompact` 原样返回。`preCompressHasActiveQuery` 是 compress start
时对 webview 本地 `sessionStates.hasActiveQuery` 的快照——而这份本地事实**只**由
queryBegin / queryEnd / compressProgress / conversationLoaded 恢复驱动，从不与 core 的运行时
事实（`sessionRuntimeStates` 的 `queryRunning`，流水灯与 abort 按钮的唯一数据源）对账。
只要快照时刻的 `hasActiveQuery` 是陈旧的 `true`，收尾就会把 `showThinkingAnimation` 置回
`true`、`animationMode` 置回 `'thinking'`（帧动画），而 core 已 idle、不会再有 queryEnd 来熄灭。

陈旧 `true` 有两条已确认的代码链路：

1. **断线丢 queryEnd（用户实测场景）**：SSH 后台运行的查询在断线期间收尾，`queryEnd` 帧丢失。
   宿主 `SessionUiState.queryActiveCounts` 只靠 queryBegin / queryEnd 自维护
   （[docs/hosts/webview-ui.md 第 7 节](../../docs/hosts/webview-ui.md#7-查询计数querybegin--queryend-去重)，
   「没有对应 begin 的 end 打日志后忽略」），丢帧后计数
   卡在 >0；重新打开会话时 `conversationLoaded.hasActiveQuery`
   （`src/host/ui/webviewMessageHandler.ts` 读 `isQueryActive`）把陈旧 `true` 恢复进 webview。
   此时点手动压缩：start 快照 `preCompressHasActiveQuery=true` → complete 恢复点亮。
2. **queryEnd 与压缩事件交错（同进程竞态）**：消费循环退出时先置 `running=false`
   （`core-rs/src/engine/consumer.rs` 队列排空 / 取消分支），随后才做 `flush_session_mcp_to_meta`
   （文件 IO）→ `emit_runtime` → `queryEnd`。这个窗口内 `request_compact` 的立即执行路径
   （复核分支）判定前台空闲、在**请求线程**上接手压缩：`compactBegin` 先于 `queryEnd` 进
   webview（快照到 `hasActiveQuery=true`），压缩的 LLM 调用耗时秒级，`queryEnd` 必然落在
   `compactBegin` 与 `compactEnd` 之间——complete 恢复 `true` 后长亮。

两条链路的终点相同：complete / error 分支把「压缩前有活跃查询」的快照当成仍然成立的事实。

## 期望

[docs/hosts/webview-ui.md 第 6 节](../../docs/hosts/webview-ui.md#6-活动阶段谁在什么时候写)：
「手动压缩压缩前没有活跃查询，收尾必须熄灭」。
core 已 idle 时不存在活跃查询，收尾必须熄灭。具体判据修正为两条（都在 webview 侧，
core 与事件词汇表零改动）：

1. **运行时事实有一票否决**：compress complete / error 收尾时，若该会话的运行时快照存在且
   `queryRunning === false`，则「压缩前有活跃查询」不再成立——`showThinkingAnimation` 与
   `hasActiveQuery` 一律恢复为 `false`。快照缺失（事实未到达不猜值，
   [docs/architecture/principles.md 第 10 节](../../docs/architecture/principles.md#10-webview-不持有事实的默认值)）
   不否决，维持现行判据。
   纯函数落点仍是 `shouldShowThinkingAfterCompact`（`src/webview/thinkingVisibility.ts`），
   增加 `queryRunning: boolean | undefined` 入参；渲染口与 handler 不另写 `if`。
2. **压缩期间收到 queryEnd 即作废快照**：`handleStreamQueryEnd` 对目标会话收尾时，若
   `preCompressHasActiveQuery` 已置位（压缩进行中），将其置为 `false`——查询在压缩期间
   已结束，压缩收尾无处交还。消费循环内的压缩（自动压缩 / 轮次边界接手的手动压缩）不可能
   收到交错的 queryEnd（循环同步阻塞在压缩里），本条只影响请求线程立即执行的交错窗口。

`targetState`（会话快照）与全局 setter 两条写入路径同一判据，切走再切回不复活。

## 不变量

- 自动压缩（查询进行中，`queryRunning=true`）收尾**保持点亮**：压缩完成到下一轮 `aiBegin`
  之间不得出现无过程指示的窗口（thinkingVisibility.ts 头注释的原始动机）。
- 手动压缩且压缩前确实无活跃查询：收尾熄灭（现行行为，保持）。
- compress start 的点亮行为不变（`compacting` 涟漪动画照常）。
- spin 主对话抑制（`shouldShowThinkingForWorkMode`）不变。
- 宿主 `SessionUiState` 计数与 `conversationLoaded.hasActiveQuery` 的恢复逻辑不在本缺陷内改
  （断线丢帧导致的「重开即误亮」是同族的独立缺口，见验证记录备注）。
- wire 契约、事件词汇表、core 侧零改动。

## 回归测试

落点：`src/test/compactThinkingExtinguish.test.ts`（直接驱动真实 handler，mock ctx / props）。

- **RT-1**：陈旧 `hasActiveQuery=true`（模拟断线后恢复）+ 运行时快照 `queryRunning=false`，
  compress start → complete：最后一次 `setShowThinkingAnimation` 必须为 `false`，
  会话快照 `showThinkingAnimation=false`、`hasActiveQuery=false`。
- **RT-2**：queryBegin → compress start → **queryEnd** → compress complete（无运行时快照，
  隔离判据 2）：最后一次 `setShowThinkingAnimation` 必须为 `false`。
- **RT-3**（对照，修复前后都绿）：queryBegin → compress start → complete，运行时快照
  `queryRunning=true`：收尾保持点亮（最后一次 `setShowThinkingAnimation` 为 `true`）。
- **RT-4**（对照，修复前后都绿）：压缩前确实无活跃查询（`hasActiveQuery=false`）+ 快照
  `queryRunning=false`：start → complete 收尾熄灭。

## 验证记录

| 检查 | 命令 | 结果 | 备注 |
| --- | --- | --- | --- |
| 回归用例（修复前） | `npm run test:unit -- compactThinkingExtinguish` | 红 | RT-1 FAIL：最后一次 setShowThinkingAnimation=true（期望 false）；RT-2 FAIL：同（5 失败 / 2 通过，对照 RT-3 / RT-4 绿） |
| 回归用例（修复后） | `npm run test:unit -- compactThinkingExtinguish` | 绿 | 7 通过 / 0 失败 |
| 既有回归 | `npm run test:unit -- thinkingVisibility` | 绿 | 纯函数扩参后同步既有用例并补否决判据两条（7 通过） |
| 全量单测 | `npm run test:unit` | 绿 | 144 通过 / 0 失败 / 2 跳过（sidebarFiles、sidebarDocViewGit：环境前置不满足） |
| 类型与 lint | `npm run check-types && npm run lint` | 绿 | 测试编译需要 webview 的全局 Window 声明：`tsconfig.test.json` 的 `files` 补 `src/webview/declarations.d.ts`（测试基建，非产品改动） |
| 文档同步 | `npm run test:unit -- docsLint` | 绿 | [docs/hosts/webview-ui.md 第 6 节](../../docs/hosts/webview-ui.md#6-活动阶段谁在什么时候写)判据描述同步 |
| 复现路径（SSH 断线重连 + 手动压缩） | — | not-run | 需真实 SSH 远端与断线时机，本地未复跑；以 RT-1 的 handler 级序列等价覆盖 |

备注：断线丢 queryEnd 还会让「重开会话即误亮 thinking」（`conversationLoaded.hasActiveQuery`
恢复陈旧 `true`），不经压缩也存在；该缺口在宿主 `SessionUiState` 计数与运行时事实的对账上，
超出本缺陷的收尾判据范围，另行记录。
