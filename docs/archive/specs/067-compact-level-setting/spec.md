---
status: 已收敛
---

# 改动规格：对话压缩强度档位（低 / 中 / 高）

设置页的「默认设置」分区新增一项「压缩强度」，三档（低 / 中 / 高，默认中）决定一次压缩把
边界之后多少条消息归档、保留多少条最近消息，取代当前写死的「固定保留 30 条」。压缩仍按
**消息条数**计：低档归档 25%、中档 50%、高档 75%，多次压缩按同一比例逐次连乘。档位是全局
设置项，Core 在每次压缩发生时读当前配置快照，改档位后对所有会话的下一次压缩立即生效
（不进会话 meta、不加输入区菜单、不弹「应用到当前对话」确认框）。

界面上只出现「压缩强度」与「低 / 中 / 高」三个字，不呈现比例、条数或图示。

## 影响基线

| 基线文档 | 章节 | 变更 | 说明 |
| --- | --- | --- | --- |
| [docs/features/compaction.md](../../docs/features/compaction.md) | [2. 功能需求 FR-001：触发与阈值](../../docs/features/compaction.md#fr-001触发与阈值) | 修改 | 压缩可行判据从「边界后条数 > 固定 30」改为按档位换算的「归档区条数 ≥ 8」 |
| [docs/features/compaction.md](../../docs/features/compaction.md) | [2. 功能需求 FR-003：压缩流程与落盘](../../docs/features/compaction.md#fr-003压缩流程与落盘) | 修改 | 第 2 步「保留最近 30 条」改为按档位换算 `kept = min(n, max(floor(n × (1 - r)), 12))` |
| [docs/features/compaction.md](../../docs/features/compaction.md) | [1. 用户场景与验收标准](../../docs/features/compaction.md#1-用户场景与验收标准) 的 AC-2 | 修改 | 判据改为按档位；新增档位换算与连乘的验收条目 |
| [docs/features/compaction.md](../../docs/features/compaction.md) | [4. 边界与错误路径](../../docs/features/compaction.md#4-边界与错误路径) | 修改 | 补「不可压缩时手动压缩无反应」「压缩期间改档位只影响下一次」等条目 |
| [docs/features/compaction.md](../../docs/features/compaction.md) | [7. 追溯矩阵](../../docs/features/compaction.md#7-追溯矩阵) | 修改 | FR-001 / FR-003 的实现落点补档位换算纯函数与配置读取入口 |
| [docs/architecture/core-ui-separation.md](../../docs/architecture/core-ui-separation.md) | [第 4.3 节 快照字段](../../docs/architecture/core-ui-separation.md#43-快照字段) | 修改 | 新增一行 `llm.compactLevel`（`docsLint` 第 17(a) 组对照 TS 接口与本表，必须同行更新） |
| [docs/hosts/tui.md](../../docs/hosts/tui.md) | [第 5.4 节 宿主自有事实（不问 core）](../../docs/hosts/tui.md#54-宿主自有事实不问-core) | 修改 | TUI 自己的快照实现同步产出 `compactLevel`（字段集合与 4.3 同集） |
| [docs/features/user-stories/sessions-and-llm.md](../../docs/features/user-stories/sessions-and-llm.md) | [US-24 默认设置、界面语言与界面字号](../../docs/features/user-stories/sessions-and-llm.md#us-24-默认设置界面语言与界面字号) | 修改 | 验收标准纳入「压缩强度」一行，并写明保存后立即对所有会话的下一次压缩生效、不弹应用确认框 |

## 用户场景与验收标准

- 场景 1：在设置页选压缩强度
  - **AC-1**（FR-005）：GIVEN 打开设置面板，WHEN 查看「默认设置」分区，THEN「压缩强度」一行位于「默认询问模式」之后、「启用联网搜索」之前，控件为三段式「低 / 中 / 高」，没有比例、条数或图示字样的说明
  - **AC-2**（FR-005）：GIVEN 首次打开（`settings.json` 未配置该项），WHEN 渲染该行，THEN「中」处于选中态
  - **AC-3**（FR-005）：GIVEN 只改压缩强度，WHEN 点保存，THEN 宿主收到保存载荷里的 `compactLevel`、写入 `settings.json` 的 `llm.compactLevel`，面板回传保存后的值并保持该档选中
  - **AC-4**（FR-005）：GIVEN 没有改动压缩强度，WHEN 保存，THEN 保存载荷不含 `compactLevel` 字段，磁盘上的既有取值不被改写
  - **AC-5**（FR-005）：GIVEN 把档位改到别的档再关闭面板并选择放弃，WHEN 重新打开，THEN 选中态仍是保存前落盘的档位
- 场景 2：档位换算单次压缩的保留区
  - **AC-6**（FR-001）：GIVEN 边界之后有 100 条消息，WHEN 分别以低 / 中 / 高档压缩，THEN 保留最近 75 / 50 / 25 条，归档 25 / 50 / 75 条，压缩后消息数组为 `[边界标记, 摘要, ...保留区]`
  - **AC-7**（FR-001）：GIVEN 边界之后有 n 条消息且比例值低于下限，WHEN 换算保留条数，THEN `kept = min(n, max(floor(n × (1 - r)), 12))`，即高档 n=20 时也保留 12 条、归档 8 条
  - **AC-8**（FR-001）：GIVEN 保留区截断会割裂工具调用，WHEN 完成截断，THEN 仍按既有规则补合成 `is_canceled` 的 `tool_result` 修复配对
- 场景 3：多次压缩逐次连乘
  - **AC-9**（FR-001）：GIVEN 中档下边界后有 100 条消息，WHEN 连续压缩，THEN 边界后的条数依次为 100 → 51 → 26 → 14（每次 = 保留条数 + 1 条摘要），到 14 条时归档区仅 2 条、不再压第四次
  - **AC-10**（FR-001）：GIVEN 高档下边界后有 100 条消息，WHEN 连续压缩，THEN 保留条数依次为 25 → 12（下限生效，不再收缩到个位数），到边界后 13 条时归档区仅 1 条、不再压第三次
  - **AC-11**（FR-001）：GIVEN 已压缩过一次，WHEN 再次压缩，THEN 第二次换算的 n 含上一次插入的摘要消息（边界之后全部消息），且沿用当前档位
- 场景 4：可压缩判据
  - **AC-12**（FR-002）：GIVEN 按当前档位换算出的归档区条数少于 8，WHEN 触发自动压缩判定或手动请求压缩，THEN 不做任何压缩、不调用摘要模型
  - **AC-13**（FR-002）：GIVEN 边界后消息数为低 29 / 中 20 / 高 20 条，WHEN 触发判定，THEN 视为可压缩（归档区恰好 8 条）；再少一条即不可压缩
  - **AC-14**（FR-002）：GIVEN 上下文占用达到自动压缩阈值而档位为任一档，WHEN 下一轮开始前判定自动压缩，THEN 触发条件与档位无关（仍按 token 阈值计算），档位只决定触发后保留多少条
- 场景 5：全局即时生效
  - **AC-15**（FR-004）：GIVEN 会话 A 已有压缩历史、当前档位为中，WHEN 在设置页改为高并保存后对会话 A 手动压缩，THEN 该次压缩按高档换算
  - **AC-16**（FR-004）：GIVEN 一次压缩正在进行（`compacting` 为真），WHEN 期间改档位，THEN 本次压缩沿用开始时的档位，下一次压缩使用新档位
  - **AC-17**（FR-004）：GIVEN 只改动压缩强度，WHEN 保存，THEN 不弹「应用到当前对话」确认框，也不改写会话 `meta.json` 中的任何档位字段
  - **AC-18**（FR-004）：GIVEN 改档位并保存，WHEN 查看输入区与会话菜单，THEN 没有压缩强度入口；进度条、用量文本与「准备压缩」表现不变
- 场景 6：配置项与快照契约
  - **AC-19**（FR-003）：GIVEN `settings.json` 的 `llm.compactLevel` 缺失、不是字符串或不在三档之内，WHEN 解析配置快照，THEN 该字段取 `medium`
  - **AC-20**（FR-003）：GIVEN 宿主下发的快照缺少 `llm.compactLevel`，WHEN Core 反序列化快照，THEN 整份快照判为无效、`coreReady` 不发出（不静默补默认值）
  - **AC-21**（FR-003）：GIVEN TUI 与 PyCharm 宿主各读一份同样内容的 `settings.json`，WHEN 各自产出快照载荷，THEN 两者都带 `compactLevel` 且取值与 TS 侧解析结果一致（含缺字段回落 `medium` 的情形）
  - **AC-22**（FR-003）：GIVEN 快照尚未下发（启动瞬时窗口），WHEN Core 需要档位，THEN 唯一回落点为 `medium`，仅在该窗口生效
- 场景 7：既有压缩产物与口径不变
  - **AC-23**（FR-006）：GIVEN 任一档位完成一次压缩，WHEN 检查结果，THEN 摘要消息仍带 `compactUserInputHistory`、已加载技能与运行中后台任务章节，归档按代次追加、展开逐层回放、`postCompactTokenCount` 重算与 `usage` 清空的既有行为不变
  - **AC-24**（FR-006）：GIVEN 压缩过程，WHEN 统计摘要模型调用，THEN 仍为一次（不因档位变化增加调用次数）

## 功能需求

### FR-001：档位与保留条数换算

三档与归档比例：`low` = 25%、`medium` = 50%、`high` = 75%；保留比例为 `1 - r`。

换算基数 `n` 取**上一次压缩边界之后**的消息条数（无边界时为会话全部消息；已压缩过的会话
包含上次插入的摘要消息，因此连续压缩按同一公式逐次连乘）：

- `kept = min(n, max(floor(n × (1 - r)), 12))` —— 保留区取最近 `kept` 条；
- 归档区 = 前 `n - kept` 条，交给摘要生成；
- 压缩后消息数组仍为 `[边界标记, 摘要消息..., ...保留区]`；
- 保留区按条数截断后的工具配对修复（补合成 `is_canceled` 的 `tool_result`）照旧；
- 档位只决定保留条数，不改摘要提示词、章节结构与单次摘要调用次数。

### FR-002：可压缩判据

- 可压缩当且仅当「归档区条数 ≥ 8」（即 `n - kept ≥ 8`），取代固定 30 条阈值；
- 手动压缩入口与自动压缩入口使用同一判据与同一换算；
- 不满足时不压缩、不调用摘要模型（手动请求沿用既有的「不做处理并记日志」）；
- 自动压缩的**触发阈值不变**：仍按上下文 token 计算
  （`contextWindow - min(50K, 0.3 × maxOutputTokens)`），与档位无关；档位只影响触发之后保留多少条；
- 按换算公式，可压缩的最小 `n` 为：低 29、中 20、高 20（归档区恰好 8 条）。

### FR-003：配置项与快照契约

- `settings.json` 键为 `llm.compactLevel`，取值 `low` / `medium` / `high`，默认 `medium`；
- 缺字段、类型不对或取值不在三档之内一律按 `medium` 规范化（与既有 `llm.userChoiceTimeoutSeconds` 同口径）；
- 快照契约 `SettingsSnapshot.llm.compactLevel` 是**必选**字段：TS 接口必选，Core 侧必选（缺字段即整份快照无效、`coreReady` 不发，不静默补默认值）；
- 三份快照实现同步产出该字段：TS（`src/shared/settingsSnapshot.ts`）、TUI（`tui-rs/src/settings.rs`）、PyCharm（`pycharm-plugin` 的 Kotlin 快照实现）；三处对同一 `settings.json` 的解析结果一致，各自单测锁定字段名单与回落值；Core 不声明默认值；
- Core 侧档位只有一个读取入口，在压缩发生时取当前快照；快照尚未下发的瞬时窗口回落 `medium`，该回落点唯一且必须注释理由（与既有超时读取同型）。

### FR-004：生效范围（全局即时）

- 档位是全局设置项：每次压缩发生时读取当前快照，改动对**所有会话的下一次压缩**生效；
- 不落会话 `meta.json`、不做每会话覆盖、输入区与会话菜单不新增入口；
- 保存面板时不弹「应用到当前对话」确认框（该确认框只覆盖有会话级副本的默认项）；
- 一次压缩内档位只取一次：压缩进行中改动档位不影响本次压缩；
- 已压缩内容不回溯重算，归档区与既有归档文件不改写；进度条、上下文用量与「准备压缩」表现不变。

### FR-005：设置界面

- 设置面板「默认设置」分区新增一行，位置在「默认询问模式」之后、「启用联网搜索」之前；
- 标签：中文「压缩强度」，英文「Compaction Level」（不带「默认」前缀）；
- 三段式选择：中文「低 / 中 / 高」，英文「Low / Medium / High」；
- 界面只呈现标签与三个档位字，不呈现归档 / 保留比例、条数、换算规则或图示，也不呈现带数字的说明行；
- 面板载荷携带当前档位（`compactLevel`），webview 不自行补默认值；未收到载荷即不打开面板（沿用既有口径）；
- 修改档位计入「有未保存改动」；放弃改动后重开为落盘取值；未改动时保存不上送该字段；
- 保存后宿主写盘并把保存后的取值回传给面板，选中态与落盘一致；
- 文案键进中英文 i18n 资源。

### FR-006：既有压缩产物与口径不变

- 压缩产物形态、摘要章节（用户输入历史 / 已加载技能 / 运行中后台任务）、归档代次追加、
  逐层展开、`postCompactTokenCount` 重算与 `usage` 清空、压缩后的消息整体替换事件，
  均保持现状，不因档位变化而变；
- 一次压缩仍只调用一次摘要模型。

## 边界与错误路径

- `settings.json` 的 `llm.compactLevel` 缺失 / 非字符串 / 非三档取值：解析为 `medium`，不报错。
- 快照缺 `llm.compactLevel`：Core 判整份快照无效（`coreReady` 不发），宿主侧快照实现有单测锁定，不允许漏发。
- 快照尚未下发的瞬时窗口：唯一回落点取 `medium`。
- `n ≤ 12`：`kept = n`、归档区为 0 → 不可压缩，不做任何处理。
- 归档区条数 1–7：不可压缩，手动请求不产生压缩产物、不改消息、不改归档；自动判定不触发。
- 不可压缩时的手动请求沿用现状：静默 no-op 并记日志，不新增 UI 提示，也不把用量条入口置灰。
- 压缩进行中改档位：本次压缩沿用开始时取到的档位；下一次压缩取新值。
- 无压缩边界（新会话）：`n` 取全部消息，按同一公式换算。
- 摘要消息插入后再次压缩：`n` 含上次摘要消息（每次压缩后的 `n` = 保留条数 + 摘要条数）。
- 工具配对被截断割裂：照旧向保留区补合成 `is_canceled` 的 `tool_result`。

## 非目标

- 不做会话级覆盖、不做输入区 / 会话菜单的档位切换（若将来要做，登记进 [TODO.md](../../TODO.md)）。
- 不改成按 token 计压缩比例（仍按消息条数）。
- 不改自动压缩的触发阈值、进度条与用量文本口径。
- 不给 TUI 与 PyCharm 宿主增加设置面板入口（两宿主仍产出该快照字段，可经 `settings.json` 修改）。
- 不改归档代次格式、展开交互与摘要提示词结构。
- 不把保留区下限（12）与最小归档量（8）暴露为可调设置项：两者集中定义在一处、换算走
  单一纯函数，为后续可配置留扩展点，当前不读设置项（后续若开放登记进 [TODO.md](../../TODO.md)）。

## 对需求基线的影响

- 修订 [docs/features/user-stories/sessions-and-llm.md](../../docs/features/user-stories/sessions-and-llm.md) 的
  [US-24](../../docs/features/user-stories/sessions-and-llm.md#us-24-默认设置界面语言与界面字号)：
  验收标准纳入「压缩强度」一行、默认中、保存生效范围（对所有会话的下一次压缩立即生效、
  不弹应用确认框、不进会话 meta）。
- 无新增 US；`e2e/webview/settings.spec.ts` 增加覆盖 US-24 压缩强度条目的场景用例
  （选中默认档、保存上送与回传、未改动不上送、不弹确认框）。

## 追溯矩阵

| 需求 | 实现落点 | 测试落点 | 覆盖 |
| --- | --- | --- | --- |
| FR-001 | `src/shared/compactLevel.ts`（档位值域与默认值）、`core-rs/src/compact.rs` 的 `keep_count` / `archived_count` / `CompactLevel` 与保留区截断 | `core-rs/src/compact_tests.rs` 的 `keep_count_table` / `repeated_keep_count_compounds`、`core-rs/src/compact_engine_tests.rs` 的 `compact_level_decides_how_many_recent_messages_are_kept` / `repeated_compact_*` | 自动 |
| FR-002 | `core-rs/src/compact.rs` 的 `has_compactable_messages` 与 `core-rs/src/engine/turn.rs` 手动入口改为同一判据 | `core-rs/src/compact_tests.rs` 的 `has_compactable_messages_parity`、`core-rs/src/compact_engine_tests.rs` 的 `manual_compact_is_a_noop_without_compactable_messages`、`auto_compact_triggers_when_the_context_exceeds_the_threshold` | 自动 |
| FR-003 | `src/shared/settingsSnapshot.ts`、`core-rs/src/settings.rs` 的 `LlmSettings`、`core-rs/src/config.rs` 的 `compact_level`、`tui-rs/src/settings.rs`、`pycharm-plugin` 的 `SettingsSnapshot.kt` / `LlmConfigSave.kt` | `src/test/settingsSnapshot.test.ts`、`src/test/hostSettings.test.ts`、`core-rs/src/settings_tests.rs`、`core-rs/src/config_tests.rs`、`tui-rs/src/settings_tests.rs` 的 `compact_level_parses_and_lands_in_payload`、`SettingsAndLockTest.kt` 的 `compactLevelPassesThroughWhenValid`、`src/test/docsLint.test.ts` 第 17(a) 组 | 自动 |
| FR-004 | `core-rs/src/config.rs` 的 `compact_level`（压缩发生时读取）、`core-rs/src/compact.rs` 的 `compact_and_apply_messages` 单次取值 | `core-rs/src/compact_engine_tests.rs` 的 `compact_level_change_applies_to_the_next_compaction`、`compact_level_is_read_once_per_compaction` | 自动 |
| FR-005 | `src/webview/LLMConfigPanel.tsx`、`src/webview/hooks/useLLMConfigPanel.ts`、`src/host/settingsRead.ts`、`src/host/llmConfigSave.ts`、`src/host/webviewMessages.ts`、`src/webview/i18n/zh.ts 与 src/webview/i18n/en.ts` | `e2e/webview/settings.spec.ts` 的 US-24 压缩强度用例、`src/test/hostSettings.test.ts` 的保存写入用例 | 自动 |
| FR-006 | 既有 `core-rs/src/compact.rs` 压缩流程（不改语义） | `core-rs/src/compact_engine_tests.rs` 既有章节 / 代次 / token 重算用例、`e2e/electron/skillReloadAfterCompact.spec.ts` | 自动 |

## 待澄清

无（评审已清零：不可压缩时按现状静默 no-op；下限 12 / 最小归档量 8 当前固定、预留扩展点）。

## 收敛记录

- 已满足：
  - FR-001（AC-6、AC-7、AC-8、AC-9、AC-10、AC-11、AC-27）：`core-rs/src/compact.rs` 的
    `CompactLevel` / `COMPACT_KEEP_FLOOR = 12` / `COMPACT_MIN_ARCHIVED = 8` / `keep_count` /
    `archived_count`（整数换算 `n * keep_numerator / 4`）；`core-rs/src/compact_tests.rs` 的
    `keep_count_table` / `repeated_keep_count_compounds`；`core-rs/src/compact_engine_tests.rs` 的
    `compact_level_decides_how_many_recent_messages_are_kept`；截断后 `sanitize_tool_pairing`
    仍由既有用例覆盖（AC-8）。
  - FR-002（AC-12、AC-13、AC-14）：`has_compactable_messages` 判 `archived_count >= 8`，手动
    （`engine/turn.rs` 的 `request_compact`）与自动（`compact_and_apply_messages`）共用同一判据；
    `compact_tests.rs` 的 `has_compactable_messages_parity`（fixture `compactable` 12 例，含低 28/29、
    中 19/20、高 19/20 边界）；`compact_engine_tests.rs` 的 `manual_compact_is_a_noop_without_compactable_messages`；
    自动阈值口径未动（`auto_compact_triggers_when_the_context_exceeds_the_threshold`）。
  - FR-003（AC-19、AC-20、AC-21、AC-22）：`src/shared/compactLevel.ts`（值域 + 默认 `medium`）、
    `src/shared/settingsSnapshot.ts`（必选字段 + 归一化）、`core-rs/src/settings.rs`（serde 必选，
    无 default）、`core-rs/src/config.rs` 的 `compact_level()` 唯一回落点、`tui-rs/src/settings.rs`、
    `pycharm-plugin` 的 `SettingsSnapshot.kt` / `LlmConfigSave.kt`；测试：`src/test/settingsSnapshot.test.ts`、
    `src/test/hostSettings.test.ts`、`core-rs/src/settings_tests.rs`（缺 `compactLevel` 报错 + 透传）、
    `core-rs/src/config_tests.rs` 的 `compact_level_reads_the_snapshot_and_falls_back_to_medium`、
    `tui-rs/src/settings_tests.rs` 的 `compact_level_parses_and_lands_in_payload`、
    `SettingsAndLockTest.kt`；docsLint 第 17(a) 组（`SettingsSnapshot` ↔ 4.3 表）绿。
  - FR-004（AC-15、AC-16、AC-17、AC-18）：`compact_and_apply_messages` 入口取一次
    `config::compact_level()` 往下传；`compact_engine_tests.rs` 的
    `compact_level_change_applies_to_the_next_compaction` / `compact_level_is_read_once_per_compaction`；
    保存路径不进 `defaultsChanged`（`src/host/ui/webviewMessageHandler.ts`），e2e 断言不弹
    「默认配置已修改」；无输入区 / 会话菜单入口。
  - FR-005（AC-1、AC-2、AC-3、AC-4、AC-5）：`LLMConfigPanel.tsx`（「默认询问模式」之后、Web Search
    之前一行三段式、无数字无说明）、`useLLMConfigPanel.ts`（初值 / 脏判定 / 只在改动时上送 /
    `llmConfigSaved` 同步）、`settingsRead.ts` / `llmConfigSave.ts` / `webviewMessages.ts` /
    `handlers/shared.ts` / `configHandlers.ts` / i18n zh-en；e2e `e2e/webview/settings.spec.ts` 的
    US-24 压缩强度用例（三档文案 / 默认中 / 未改不上送 / 改动上送 + 回传 + 不弹框 / 放弃回滚）。
  - FR-006（AC-23、AC-24）：压缩产物形态与摘要章节、归档代次、token 重算、usage 清空、
    单次摘要调用未改语义；既有引擎用例（章节 / 代次 / 技能 / token 重算）更新保留条数期望后全绿。
- 偏差（已闭环）：
  - 矩阵 FR-001 原写「`src/shared/compactLevel.ts` 新增换算纯函数」——实现时换算只在 Core
    （不造 TS 第二份算法），spec 追溯矩阵已改为「TS 只保留值域与默认值、换算在 `core-rs/src/compact.rs`」。
  - 计划里的裸章节引用（`AGENTS.md 第 N 节`、`tui.md 第 5.4 节`）在 docsLint 下报错，已改为
    相对链接 / 文字表述（文档侧，无行为偏差）。
  - PyCharm Kotlin 单测本机未实跑：`pycharm-plugin/build.gradle.kts` 要求 Java 25 toolchain，
    本机仅 JDK 21，`./gradlew test` 在 toolchain 解析阶段即失败；`SettingsSnapshot.kt` /
    `LlmConfigSave.kt` 与 `SettingsAndLockTest.kt` 已按同口径同步，待 CI 或装 JDK 25 的环境验证。
- 未做：无（T008 的 Gradle 实跑因本机 toolchain 缺失未验证，见上条；其余任务均已完成）。
