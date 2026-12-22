---
status: 已收敛
---

# 改动规格：Electron 侧栏标题过滤与异步内容搜索

Electron 侧栏搜索框从「仅按标题过滤」扩展为「输入按标题过滤，回车按消息内容搜索」：
内容搜索只检索用户与助手的正文文本块，排除 thinking、工具调用 / 结果与已压缩内容；
按对话更新时间从近到远异步逐个扫描，搜出一个对话就立即显示一个（不等待全部扫完），
每个对话最多显示 5 项。命中关键词红色高亮，点击内容命中打开对应对话并定位到该消息。
搜索框右侧提供清除按钮。

## 影响基线

| 基线文档 | 章节 | 变更 | 说明 |
| --- | --- | --- | --- |
| [docs/hosts/electron-multi-workspace.md](../../docs/hosts/electron-multi-workspace.md#9-侧栏) | 9. 侧栏 | 修改 | 搜索框行为：标题过滤 + 命中高亮、清除按钮、回车异步内容搜索（检索范围 / 排除项 / 从近到远增量显示 / 每对话 5 项上限）、点击命中跳转到对应消息；不新增模式提示行 |
| [docs/hosts/electron-multi-workspace.md](../../docs/hosts/electron-multi-workspace.md#13-验收要点) | 13. 验收要点 | 修改 | 侧栏搜索验收要点补充内容搜索与跳转 |
| [docs/hosts/electron-multi-workspace.md](../../docs/hosts/electron-multi-workspace.md#15-落点对照) | 15. 落点对照 | 修改 | 补充侧栏搜索与消息定位的落点 |
| [docs/hosts/host-matrix.md](../../docs/hosts/host-matrix.md#6-宿主固有差异有意保留) | 6. 宿主固有差异（有意保留） | 修改 | 「侧栏头部」行补充 Electron 专属的内容搜索、清除按钮与命中跳转 |
| [docs/architecture/events.md](../../docs/architecture/events.md#2-事件词汇表) | 2. 事件词汇表 | 修改 | UiRequest 汇总数量 22 → 23、事件总数 92 → 93（不新增 CoreEvent；逐会话请求由宿主完成） |
| [docs/architecture/core-ui-separation.md](../../docs/architecture/core-ui-separation.md#36-ui--core-的请求) | 3.6 UI → core 的请求 | 修改 | 请求表补充会话内容搜索请求 |
| [docs/core/standalone-core.md](../../docs/core/standalone-core.md#4-契约) | 4. 契约 | 修改 | UiRequest 名单与数量补会话内容搜索请求（22 → 23）及语义说明 |
| [docs/hosts/webview-ui.md](../../docs/hosts/webview-ui.md#11-消息区视图行为) | 11. 消息区视图行为 | 修改 | 新增宿主定位消息（滚动到消息并短暂提示）与内容搜索关键词红色高亮的行为 |
| [docs/features/user-stories/sessions-and-llm.md](../../docs/features/user-stories/sessions-and-llm.md#us-19-对话历史与切换) | US-19 对话历史与切换 | 修改 | 桌面端侧栏搜索验收补充标题命中高亮与清除按钮 |
| [docs/features/user-stories/sessions-and-llm.md](../../docs/features/user-stories/sessions-and-llm.md#ep-5-会话管理) | EP-5 会话管理 | 新增 | 新增 US-83：桌面端侧栏按内容搜索对话并跳转到对应消息 |
| [docs/features/user-stories.md](../../docs/features/user-stories.md#附录us-与-e2e-场景用例映射) | 附录：US 与 e2e 场景用例映射 | 修改 | 新增 US-83 与 `e2e/electron/sidebarSearch.spec.ts` 的映射行 |

## 用户场景与验收标准

- 场景 1：在侧栏搜索框输入关键词，按标题过滤并高亮，一键清除
  - **AC-1**（FR-001）：GIVEN 当前活动工作目录有多个对话 WHEN 在侧栏搜索框输入关键词 THEN 列表只保留标题包含该关键词（去首尾空白、大小写不敏感、按字面子串）的对话，标题中匹配部分红色高亮，底部显示 `N / M 个对话`；清空输入后恢复全部 `M` 个对话并显示 `M 个对话`。
  - **AC-2**（FR-001）：GIVEN 搜索框有输入 WHEN 点击输入框右侧的清除按钮 THEN 输入被清空、进行中的内容搜索被取消、列表恢复全部对话、输入框保持焦点；输入为空时清除按钮不显示。
  - **AC-3**（FR-001）：GIVEN 搜索框输入的关键词没有任何对话标题匹配 WHEN 停留在标题过滤状态 THEN 列表显示空态「没有匹配的对话标题」与「按 Enter 搜索消息内容」提示。
  - **AC-4**（FR-001）：GIVEN 正在显示内容搜索结果或扫描进行中 WHEN 修改输入框关键词 THEN 旧扫描立即取消，界面回到按新关键词过滤标题的列表。
- 场景 2：按 Enter 按消息内容搜索，范围只含正文文本
  - **AC-5**（FR-002）：GIVEN 搜索框有非空关键词 WHEN 按 Enter THEN 列表切换为当前活动工作目录对话的内容搜索结果，只命中用户与助手消息的正文文本块（大小写不敏感、按字面子串，中文与 ASCII 均可命中）。
  - **AC-6**（FR-002）：GIVEN 关键词只出现在 thinking、tool_use、tool_result、系统消息（含 compact_boundary）、已压缩摘要（isCompactSummary）或压缩归档（含对话区已展开的归档）中 WHEN 按 Enter 完成搜索 THEN 这些内容不产生任何命中项；全部未命中时显示空态「没有匹配的消息内容」与排除说明。
  - **AC-7**（FR-002）：GIVEN 搜索框为空或只有空白 WHEN 按 Enter THEN 不触发内容搜索、当前列表不变；输入法组字期间按 Enter 只用于上屏，不触发内容搜索。
  - **AC-8**（FR-002）：GIVEN 当前活动工作目录为远程（SSH）工作目录 WHEN 按 Enter 做内容搜索 THEN 与本地工作目录一样能命中该远程目录对话的正文，不依赖宿主本机磁盘路径。
  - **AC-9**（FR-002）：GIVEN 内容搜索中某个对话读取失败 WHEN 扫描继续 THEN 该对话不计命中、其余对话照常给出结果，完成后底部标明 `K 个对话读取失败`；整体搜索通道失败时显示「搜索消息内容失败」空态而不是 0 命中，再次按 Enter 可重试。
- 场景 3：对话很多时按时间从近到远异步扫描，搜出一个显示一个
  - **AC-10**（FR-003）：GIVEN 当前活动工作目录有大量对话且命中分布在不同的更新时间 WHEN 按 Enter THEN 扫描按对话 `updatedAt` 从近到远逐个进行，每个对话一旦判定有命中就立即追加到结果列表，不等待更旧对话扫描完成；结果分组顺序与 `updatedAt` 倒序一致。
  - **AC-11**（FR-003）：GIVEN 某个对话有超过 5 项正文命中 WHEN 该对话的结果分组出现 THEN 最多列出前 5 项，分组底部显示「仅显示前 5 项 · 共 N 项匹配」；同一正文文本块内出现多次关键词只占 1 项并标注出现次数；同一对话内命中按消息在会话中的先后顺序排列。
  - **AC-12**（FR-003）：GIVEN 内容搜索扫描进行中 WHEN 观察列表与底部 THEN 列表显示扫描中指示（命中出现后移到已出现结果之后，表示仍在搜索更早对话），底部显示已扫描数 / 总数、已找到对话数与命中项数；扫描完成后扫描指示消失，底部固定为 `X 个对话 · Y 项命中`。
  - **AC-13**（FR-003）：GIVEN 第一个命中分组已出现、扫描尚未结束 WHEN 点击该分组中的命中项 THEN 跳转立即执行，不等待扫描结束；后续分组的到达继续追加到列表。
- 场景 4：点击内容命中打开对话并定位到对应消息，关键词高亮
  - **AC-14**（FR-004）：GIVEN 内容搜索结果中有一条命中 WHEN 点击该命中 THEN 打开（或切换到）对应对话并滚动到该命中所在消息使其在消息区可见，消息短暂显示定位提示；该消息及其它正文文本块中的关键词红色高亮，thinking / 工具调用 / 工具结果 / 压缩摘要与归档块中的同一关键词不高亮。
  - **AC-15**（FR-004）：GIVEN 连续快速点击两个不同对话的命中、且第一个对话仍在加载 WHEN 两个加载先后返回 THEN 最终停留在最后一次点击的命中消息，不会被先返回的对话覆盖。
  - **AC-16**（FR-004）：GIVEN 目标命中所在对话已经打开 WHEN 点击该命中 THEN 在现有对话视图内直接滚动定位，不重复创建或重新打开对话视图。
  - **AC-17**（FR-004）：GIVEN 命中出现后、点击前目标消息因会话变化（回退 / 压缩 / 删除）已不存在 WHEN 点击该命中 THEN 打开该对话并提示「目标消息已不存在」，不滚动到其它位置冒充定位成功。
  - **AC-18**（FR-004）：GIVEN 内容搜索处于激活状态且某个对话已打开 WHEN 查看该对话 THEN 该对话正文文本块中全部关键词红色高亮；修改输入、清除搜索或切换工作目录退出内容搜索后，对话区高亮与定位提示消失。
- 场景 5：搜索状态、取消与只读不变量
  - **AC-19**（FR-005）：GIVEN 内容搜索正在扫描 WHEN 用户修改关键词、点击清除按钮或按 Esc THEN 扫描立即取消，已取消的扫描不再追加任何迟到结果、也不回写底部计数；列表按当前输入回到标题过滤或全量列表。
  - **AC-20**（FR-005）：GIVEN 内容搜索正在扫描或结果已显示 WHEN 切换活动工作目录 THEN 旧工作目录的扫描与结果全部丢弃，搜索框清空并退出内容搜索，对话区关键词高亮清除，列表显示新工作目录的对话。
  - **AC-21**（FR-005）：GIVEN 执行标题过滤、内容搜索或点击命中跳转 WHEN 对比操作前后的会话数据 THEN 对话标题、排序、消息内容与磁盘会话文件均无任何变化（搜索与定位只读）。

## 功能需求

### FR-001：标题过滤、命中高亮与清除按钮

- 侧栏头部保持「搜索框 + 新对话」：输入框内容变化时即时按标题过滤当前活动工作目录的对话列表（去首尾空白后作大小写不敏感的字面子串匹配），列表仍按 `updatedAt` 倒序；被过滤出的标题里匹配关键词的字符片段红色高亮。
- 底部计数保持既有口径：有查询词时显示 `N / M 个对话`，无查询词时显示 `M 个对话`。
- 标题无匹配时显示空态「没有匹配的对话标题」与「按 Enter 搜索消息内容」提示，不显示内容搜索错误。
- 搜索框右侧内嵌清除按钮：输入原始内容非空时可见；点击清空输入、取消进行中的内容搜索、退出内容搜索态并恢复完整列表，焦点回到搜索框；输入框为空时清除按钮不可见。
- 头部与列表之间不新增模式提示行 / 筛选标签：模式切换只体现在输入框状态、结果列表样式与底部计数。
- 输入框内容一旦编辑即处于标题过滤态；内容搜索态只能由回车触发。

### FR-002：回车触发内容搜索与检索范围

- 搜索框有非空关键词时按 Enter 进入内容搜索态（列表替换为内容结果）；关键词为空或全为空白时 Enter 不动作。输入法组字中的 Enter 只用于上屏，不触发搜索。
- 检索范围是当前活动工作目录下的全部会话（含子代理会话）的已落盘消息中的**用户与助手正文文本块**；命中判定为去空白后的大小写不敏感字面子串匹配（不按正则、不切词）。
- 以下内容一律不参与检索，也不产生命中项：
  - assistant 的 thinking 块；
  - tool_use 与 tool_result 块；
  - 系统消息（含 compact_boundary、api_error、local_command 等）；
  - 已压缩摘要消息（`isCompactSummary`）与压缩归档内容（即使对话区已展开压缩历史）；
  - 不展示的静默 / 元消息（`silent` / `isMeta`）与非正文消息（流式事件、附件、占位等）；
  - 正在流式生成、尚未落盘的消息。
- 内容搜索对本地工作目录与远程工作目录同口径生效：会话内容由 Core 按当前活动工作目录提供，宿主不直接读取会话文件。
- 标题仅出现在分组标题中：内容结果只列出正文有命中的对话；分组标题里若含关键词同样红色高亮。
- 内容搜索态下关键词未改变时再次按 Enter 不重复发起；上一次搜索整体失败后再次按 Enter 允许重试。

### FR-003：从近到远异步扫描与增量结果展示

- 内容搜索从当前活动工作目录的对话列表中按 `updatedAt` 从近到远（倒序）逐个扫描对话；不设对话数量上限，先扫描最近对话。
- 每个对话的命中判定独立异步完成；一旦某个对话有命中就立即把它的结果分组追加到列表，不等待其余对话；无命中的对话不产生分组。
- 结果分组按对话 `updatedAt` 倒序排列。每个分组包含：
  - 对话标题（命中词红色高亮）与命中项数；
  - 最多 5 项命中（第 1 项为点击跳转项）。每项对应一个命中正文文本块，展示角色（用户 / 助手）与关键词附近的上下文片段，片段内所有关键词出现处红色高亮；同一文本块出现多次关键词时只列 1 项并标注出现次数；
  - 命中超过 5 项时在分组底部显示「仅显示前 5 项 · 共 N 项匹配」，不列出第 6 项及以后。
- 同组命中按消息在会话中的先后顺序排列；展示片段用省略号标示被截断的前后文。
- 扫描进行中：列表显示扫描中指示（尚无命中时为等待提示；有命中后移到已有结果列表末尾，提示继续搜索更早对话）；底部显示扫描进度（已扫描数 / 总数、已找到对话数、命中项数）。扫描完成后移除扫描指示，底部固定显示 `X 个对话 · Y 项命中`（有读取失败时追加失败数量），不保留扫描态。
- 扫描进行中已经出现的结果立即可交互（可点击跳转）；后续结果继续到达追加。

### FR-004：点击命中跳转定位与对话区关键词高亮

- 点击内容命中的命中项：若对应对话未打开则打开该对话；对话消息就绪后滚动到命中所在消息并在消息区可见，给该消息一个短暂的定位提示（不改变消息内容）。
- 若对应对话已经打开，直接在现有视图内滚动定位，不重复创建 / 重新打开对话视图。
- 快速连续点击多个命中时以最后一次点击为准：会话加载乱序返回或前一次待处理定位不得覆盖后一次点击的结果。
- 命中出现后、点击前目标消息已不存在（会话回退 / 压缩 / 删除等）时，打开该对话并给出一次性提示「目标消息已不存在」，不滚动到其它位置冒充成功。
- 点击内容搜索结果的分组标题（对话行）只打开该对话，不触发命中定位。
- 内容搜索态激活时，已打开对话的正文文本块内所有关键词红色高亮；被排除块（thinking / 工具调用 / 工具结果 / 压缩摘要与归档）中的相同关键词不高亮、不能成为定位目标。
- 退出内容搜索态（修改输入、清除、Esc、切换工作目录）时清除对话区全部搜索高亮与定位提示。

### FR-005：搜索状态收敛与只读不变量

- 取消来源：修改输入、点击清除按钮、按 Esc、切换活动工作目录、开始新一次内容搜索；取消后旧扫描不得再追加结果、更新底部计数或高亮。
- 切换活动工作目录沿用既有清空搜索词的行为，并同时取消扫描、丢弃旧目录结果、清除对话区高亮。
- 搜索与定位是纯读操作：不修改任何会话的标题、排序、消息内容与磁盘文件，也不改变会话的运行时状态。
- 搜索状态只影响侧栏列表展示与对话区的定位 / 高亮表现，不写入 `meta.json`、会话 JSONL 或其它持久化存储。

## 边界与错误路径

- **空 / 空白关键词**：Enter 为 no-op，不进入内容搜索、不清空当前列表。
- **输入法组字**：组字中的 Enter 不触发搜索；Esc 在输入框有内容时清空搜索。
- **标题无匹配**：标题过滤态显示「没有匹配的对话标题」+「按 Enter 搜索消息内容」；此时按 Enter 仍可进入内容搜索。
- **内容搜索 0 命中**：扫描完成后显示「没有匹配的消息内容」与排除范围说明（已排除思考过程、工具调用与已压缩内容），底部为 `0 个对话 · 0 项命中`；扫描进行中不得提前显示 0 命中空态。
- **单对话读取失败**：跳过该对话继续扫描更旧对话，不中断整体搜索；完成后底部追加 `K 个对话读取失败`，不能把读取失败当作无命中。
- **整体搜索失败**（Core 不可用 / 连接中断 / 请求被拒）：中止扫描，丢弃未完成结果，列表显示「搜索消息内容失败」及原因提示；不得显示成 0 命中；标题过滤仍可用，修改关键词或再次按 Enter 可重试。
- **扫描中取消竞态**：修改输入、清除、Esc、切换工作目录后到达的旧会话结果与旧计数必须被丢弃（按每次搜索的代次 / 取消令牌判定）。
- **点击跳转竞态**：多次点击以最后一次为准；目标对话加载失败时保持当前视图不变并沿用宿主既有加载失败提示，不残留等待中的定位。
- **目标消息不存在**：见 FR-004，打开对话并一次性提示「目标消息已不存在」。
- **空对话 / 只有被排除内容**：该对话不产生命中分组（不显示空分组）。
- **超长会话 / 大量对话**：不对会话数量设上限；单对话最多渲染 5 项，命中片段单条截断展示；扫描逐对话让出事件循环，期间输入与已出现结果的点击保持可用。
- **再次按 Enter**：内容扫描进行中或已成功完成且关键词未变时不重复搜索；仅在整体失败态允许原词重试。

## 非目标

- 不新增侧栏顶部的模式提示行、筛选标签或独立搜索页（模式只由搜索框与结果列表体现）。
- 不提供跨工作目录的全局搜索：只搜当前活动工作目录的对话列表。
- 不搜索 thinking、tool_use、tool_result、压缩摘要与压缩归档，也不提供放开这些范围的开关。
- 不提供搜索历史、输入联想、正则 / 全词 / 大小写敏感选项，以及命中之间的上一处 / 下一处导航。
- 不建立持久化全文索引或缓存；每次回车按需从 Core 读取当前对话内容并扫描。
- 不改变消息内容、会话排序、会话存储格式；不做搜索结果的自定义排序（固定按对话时间从近到远）。
- 不覆盖 VS Code 单视图宿主（其对话列表在 webview 内，无此原生侧栏搜索框）。
- 正在流式生成、尚未落盘的消息不纳入本次搜索；不做搜索完成后的实时增量补搜。

## 对需求基线的影响

- 新增 US-83（EP-5 会话管理，桌面端）：用户希望在 Electron 侧栏搜索框按标题过滤对话，并回车按消息内容搜索（排除 thinking、工具调用与已压缩内容）、从近到远异步逐个显示且每个对话最多 5 项、命中关键词红色高亮、点击命中跳转到对应消息，以及搜索框右侧的清除按钮。e2e 用例落在新增的 `e2e/electron/sidebarSearch.spec.ts`（Electron 整应用），并在 [docs/features/user-stories.md](../../docs/features/user-stories.md) 的附录映射表中登记 US-83。
- 修改 US-19 第 5 条：桌面端侧栏搜索框补充标题命中红色高亮与右侧清除按钮的验收；既有 `e2e/electron/sessions.spec.ts` 的标题过滤用例可同步扩展或由 `e2e/electron/sidebarSearch.spec.ts` 覆盖。
- 不新增豁免：US-83 验收由 `e2e/electron/sidebarSearch.spec.ts`（标题过滤 / 内容搜索 / 排除 / 增量与上限 / 跳转定位 / 取消与只读）、Core 侧搜索口径单测与 `src/test/clientConnection.test.ts` 远程 `workspacePath` 路由用例覆盖；真实 SSH 远端的整链路验证沿用 `electron-ssh` 车道（本地无远端凭证时不跑）。

## 追溯矩阵

| 需求 | 实现落点 | 测试落点 | 覆盖 |
| --- | --- | --- | --- |
| FR-001 | `electron/sidebar/main.ts`、`electron/sidebar/index.html`、`electron/sidebar/styles.css` | `e2e/electron/sidebarSearch.spec.ts`（标题过滤 / 高亮 / 清除按钮 / Esc） | 自动 |
| FR-002 | Core `history::search_conversation_content` + `UiRequest.conversationContentSearchRequested`、`electron/sidebar/main.ts`、`electron/main.ts` | `core-rs/src/history_tests.rs` 与 `main_tests.rs`（thinking / tool_use / tool_result / 系统 / compact 摘要与归档排除、单读失败）、`e2e/electron/sidebarSearch.spec.ts`（触发 / 排除）、`clientConnection.test.ts`（本地 / 远程路由） | 自动 |
| FR-003 | `electron/sidebar/main.ts`（宿主逐会话扫描）、`electron/sidebar/searchView.ts`、`src/host/Client.ts` 路由 | `e2e/electron/sidebarSearch.spec.ts`（从近到远顺序 / 逐项出现 / 5 项上限 / 扫描进度 / 扫描中点击）、`src/test/sidebarSearch.test.ts`（上限说明 / 次数 / 排序渲染） | 自动 |
| FR-004 | `electron/sidebar/main.ts`、`electron/main.ts`、`src/host/webviewMessages.ts`（`locateMessage`）、`src/webview/MessagesView.tsx`、`src/webview/searchHighlight.tsx` | `e2e/electron/sidebarSearch.spec.ts`（跳转 / 定位 / 竞态最后一次为准 / 目标不存在 / 高亮生命周期）、`src/test/searchHighlight.test.ts`（rehype / uuid 载体） | 自动 |
| FR-005 | `electron/sidebar/main.ts`、`electron/main.ts` | `e2e/electron/sidebarSearch.spec.ts`（取消 / 切换工作目录 / 只读不变量） | 自动 |

## 待澄清

## 收敛记录

- 已满足：
  - FR-001 / AC-1～4：`electron/sidebar/main.ts`（标题过滤、清除按钮 / Esc、空态、输入回标题态）、`electron/sidebar/searchView.ts`（高亮 / 片段 / 空态纯函数）；`e2e/electron/sidebarSearch.spec.ts` 用例 1（标题过滤 / 红色高亮 / 清除按钮 / 空态 / Esc / 组字回车不触发 / 空词回车不动作）与用例 2 末段（改输入回标题过滤），`src/test/sidebarSearch.test.ts`。
  - FR-002 / AC-5～9：`core-rs/src/history.rs::search_conversation_content` + `ui_request.rs` 分支；`core-rs/src/history_tests.rs` 三条 `search_conversation_content_*`（大小写 / 字面 / 次数 / 5 项截断 + totalHits / thinking / tool_use / tool_result / 系统 / compact 摘要与归档排除 / 缺文件与非法入参）、`main_tests.rs`（请求应答与单会话读取失败 `ok:false`）；`e2e/electron/sidebarSearch.spec.ts` 用例 2（回车内容搜索、大小写、thinking 与 tool_use 诱饵 0 命中、0 命中空态）；`clientConnection.test.ts`（本地与远程 `workspacePath` 路由）。AC-9 整体通道失败空态与重试走代码路径复核（`enterContentSearch` catch 分支；Core 不可用单测不易构造）。
  - FR-003 / AC-10～13：`electron/sidebar/main.ts` 逐会话 `await searchConversationContent` 立即追加分组、`updatedAt` 倒序、进度 footer；`e2e/electron/sidebarSearch.spec.ts` 用例 2（e2e 慢搜索延迟钩子下 `搜索中` 中间态 + 分组渐次出现 + 扫描中点击 + 顺序 + 5 项截断 + 「仅显示前 5 项 · 共 6 项匹配」+ 进度 footer）；`src/test/sidebarSearch.test.ts`（溢出说明 / 出现次数 / active 渲染）与 Core 单测（次数 / 上限）。
  - FR-004 / AC-14～18：`electron/main.ts`（`locateMessage` 下发 / 已打开复用 / pending 覆盖）、`src/host/webviewMessages.ts`、`src/webview/MessagesView.tsx`（uuid 定位 + 实时 assistant `messageText` 兜底 + 定位动画 + 缺失回调）、`src/webview/searchHighlight.tsx` / `MessageItems.tsx`（Markdown rehype 与纯文本高亮；thinking / 工具 / 摘要不消费）、`src/webview/hooks/handlers/shared.ts`（`restoreMessagesFromConversation` 与 `toUiMessage` 的 `messageUuid`）；`e2e/electron/sidebarSearch.spec.ts` 用例 3（点击 assistant 命中定位、thinking 不高亮、清除搜索高亮消失、快速连点最后一次为准、目标节点不存在提示）、`src/test/searchHighlight.test.ts`。
  - FR-005 / AC-19～21：`electron/sidebar/main.ts` 代次取消与切换工作目录清空、`electron/main.ts` 清 pending 与高亮；`e2e/electron/sidebarSearch.spec.ts` 用例 4（扫描中改输入 / 清除 / 切工作目录无迟到结果）与用例 3（跳转前后会话 JSONL 字节快照相等）。
- 偏差：
  - 实时流式 assistant 消息落盘前没有 JSONL uuid（`data-node-id` 为空）：`locateMessage` 增加 `messageText`（命中正文块全文）兜底，webview 只在无身份时间线节点中按文本精确匹配；已在 `plan.md` 与 `docs/hosts/webview-ui.md` 记录。同时 `toUiMessage` 补透传 `messageUuid`（原实现漏传，导致实时用户消息/重放消息缺节点身份）。
  - 影响基线补 `docs/core/standalone-core.md` §4（UiRequest 名单 / 数量 22→23 与请求说明）与修正 `docs/architecture/events.md` 说明（仅 UiRequest 计数变化，无新增 CoreEvent）；文档已同步且 `docs-lint` 绿。
  - e2e 测试辅助 `e2e/helpers/electronApp.ts` 的 `waitForChatPage` 适配内容搜索结果态：识别 `.group` 与 `.group-head.active`，并有活动项时优先按活动项解析（属测试观测口径修正，无产品行为变化）。
  - 追溯矩阵原写「Core 增量结果事件」按实际实现改为单会话 `UiRequest` + 宿主逐会话扫描；远程 e2e 矩阵收敛为本地整应用 e2e + Core 单测 + 路由单测（真实 SSH 远端沿用 `electron-ssh` 车道）。
- 未做：无功能项未做。真实 SSH 远端整链路未在本地运行（需 `e2e/environments.json` 与 `electron-ssh` 车道）；远程路由与 Core 搜索口径分别由 `src/test/clientConnection.test.ts` 与 `core-rs/src/history_tests.rs` 锁定。
