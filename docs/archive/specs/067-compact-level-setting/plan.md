# 实施方案：对话压缩强度档位（低 / 中 / 高）

技术路线：新增一个共享的档位枚举 + 默认值（TS 侧唯一来源），把 `llm.compactLevel` 作为
必选字段加进配置快照（TS / TUI / PyCharm 三份快照实现同形产出，Core 侧 serde 必选），
Core 用纯函数把「档位 + 边界后消息数」换算成保留条数（整数运算，等价 `floor(n × (1 - r))`）
并据此判定可压缩与截断保留区；设置面板在「默认询问模式」下方加一行三段式选项，只在用户
改动时随保存上送。需求与验收见同目录 [spec.md](spec.md)。

## 技术方案

### 1. 档位与默认值（TS 共享叶子层）

新增 `src/shared/compactLevel.ts`：

- `COMPACT_LEVEL_VALUES = ['low', 'medium', 'high'] as const`，`type CompactLevel`；
- `DEFAULT_COMPACT_LEVEL: CompactLevel = 'medium'`（唯一默认值来源，铁律 6）；
- `isCompactLevel(value: unknown): value is CompactLevel`。

换算**不做进 TS**：保留条数只在 Core 计算（一份实现 + fixture 锁表，见下），避免两份算法漂移。

### 2. 配置快照契约

- `src/shared/settingsSnapshot.ts`：`SettingsSnapshot.llm` 新增必选 `compactLevel: CompactLevel`；
  `resolveSettingsSnapshot` 归一化为 `isCompactLevel(llm.compactLevel) ? llm.compactLevel : DEFAULT_COMPACT_LEVEL`
  （与 `webSearch` / `resolveThinkingEffort` 同口径：缺失 / 类型错 / 非法值落默认值）。
- `core-rs/src/settings.rs`：`LlmSettings` 新增
  `#[serde(rename = "compactLevel")] pub compact_level: String`，**无 `default` / 非 `Option`**
  —— 缺字段即整份快照反序列化失败，`coreReady` 不发（与 `modelLimitsFallback` 同型；AC-20）。
- `tui-rs/src/settings.rs`：`SettingsSnapshot` 新增 `compact_level: String`；`resolve_settings_snapshot`
  读 `llm.compactLevel`（白名单 `low` / `medium` / `high`，否则 `medium`）；`snapshot_to_payload`
  写 `"compactLevel"`。
- `pycharm-plugin/.../settings/SettingsSnapshot.kt`：`resolve()` 写 `"compactLevel"`，白名单回落 `medium`。
- `pycharm-plugin/.../llm/LlmConfigSave.kt`：保存时把 `message["compactLevel"]` 写入 `llm.compactLevel`，
  `llmConfigSaved` 回传落盘后的 `compactLevel`。
- `core-rs/src/test_support.rs`：`build_test_snapshot` 产出 `compactLevel`（`llm.compactLevel` 合法透传，
  否则 `medium`）；`core-rs` 测试里手写的快照字面量同步补字段。

### 3. Core 换算与判据（`core-rs/src/compact.rs`）

- `#[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum CompactLevel { Low, Medium, High }`；
  `CompactLevel::parse(&str) -> Option<Self>`（只认 `low` / `medium` / `high`）。
- 常量：`pub const COMPACT_KEEP_FLOOR: usize = 12;`、`pub const COMPACT_MIN_ARCHIVED: usize = 8;`
  （两处集中定义，为后续可配置预留扩展点；当前不从设置读）。
- 换算（整数运算，等价 `floor(n × (1 - r))`，r = 25% / 50% / 75%）：

  ```text
  keep_count(level, n)     = min(n, max(n * keep_numerator(level) / 4, 12))
  archived_count(level, n) = n - keep_count(level, n)
  ```

  `keep_numerator`：low 3 / medium 2 / high 1。`n` = `messages_after_compact_boundary(messages).len()`。
- `has_compactable_messages(messages, level) -> bool`：`archived_count(level, n) >= 8`
  （取代 `n > max_messages_to_keep` 的固定 30）。
- `compact_conversation(...)` / `compact_conversation_inner(...)`：形参 `max_messages_to_keep: usize`
  换成 `level: CompactLevel`；内部 `let keep = keep_count(level, messages_for_compact.len());`
  `keep_from = len.saturating_sub(keep)`；截断后的 `sanitize_tool_pairing` 照旧。
- `compact_and_apply_messages`：**入口读一次** `config::compact_level()` 并往下传（压缩进行中改档位
  不影响本次，AC-16）。
- `config::compact_level()`：读 `settings_snapshot()` → `CompactLevel::parse`；快照未就绪或字符串
  不认时回落 `CompactLevel::Medium`（唯一回落点，注释说明只在瞬时窗口 / 手改文件的非法值生效）。

### 4. Core 入口接线

- `core-rs/src/engine/turn.rs`：删 `COMPACT_MAX_MESSAGES_TO_KEEP` 常量；手动压缩判据改为
  `compact::has_compactable_messages(&messages, config::compact_level())`。
- 自动压缩路径（`engine/query_loop.rs` → `compact_and_apply_messages`）不改调用形态；
  `should_auto_compact`（token 阈值）不动。

### 5. 宿主与设置面板

- `src/host/settingsRead.ts`：`LLMConfigPanelPayload` 新增必选 `compactLevel: CompactLevel`；
  `readLlmConfigPanelPayload` 填 `llm.compactLevel`。
- `src/host/llmConfigSave.ts`：`LlmConfigSavePayload` 新增 `compactLevel?: unknown`；白名单
  `COMPACT_LEVEL_VALUES`；`payload.compactLevel` 合法且与当前不同 → `cfg.llm.compactLevel = value`。
- `src/host/webviewMessages.ts`：`showLLMConfig` / `saveLLMConfig` / `llmConfigSaved` 各加
  `compactLevel?: CompactLevel`。
- `src/host/ui/webviewMessageHandler.ts`：保存日志补 `compactLevel`；`llmConfigSaved` 回传
  `compactLevel: payload.compactLevel`（落盘后重读的事实）；`defaultsChanged` 不加该项
  （不进「应用到当前对话」确认框，AC-17）。
- `src/webview/types.ts`：`LlmConfigPanelPayload` 新增必选 `compactLevel: CompactLevel`。
- `src/webview/hooks/handlers/configHandlers.ts`：`handleConfigShowLLMConfig` 组装 `compactLevel`；
  `missingPanelFields`（`handlers/shared.ts`）必选字段清单加 `compactLevel` 并校验枚举值。
- `src/webview/hooks/useLLMConfigPanel.ts`：`LLMConfigPanelProps` 新增 `initialCompactLevel: CompactLevel`；
  新增 `compactLevel` / `setCompactLevel` 状态；脏判定加一项；保存载荷只在
  `compactLevel !== initialCompactLevel` 时带 `compactLevel`；`llmConfigSaved` 监听里用回传值同步状态。
- `src/webview/LLMConfigPanel.tsx`：在「默认询问模式」`<div>` 之后、Web Search 之前插入一行
  （`SegmentControl` 三段，label 用 i18n，不渲染说明行与任何数字）。
- `src/webview/i18n/zh.ts 与 src/webview/i18n/en.ts`：`llmConfig.compactLevelLabel` / `compactLevelLow` /
  `compactLevelMedium` / `compactLevelHigh`（en: `Compaction Level` / `Low` / `Medium` / `High`）。

### 6. 测试与 fixture

- `core-rs/fixtures/compact.json`：`compactable` 用例由 `keep`（数值）改为 `level`（档位字符串），
  补齐三档阈值（低 29 / 中 20 / 高 20 与其前一条）与边界（仅边界、边界前多后少）。
- `core-rs/src/compact_tests.rs`：`has_compactable_messages_parity` 按 `level` 读取；新增
  `keep_count_table`（100 → 75/50/25、20 高档 → 12、n ≤ 12 → n、floor 半值）与 `archived_count` 断言。
- `core-rs/src/compact_engine_tests.rs`：既有断言 30 保留 / 31 条整批替换的用例按默认档 medium
  更新（40 条 → 保留 20 → 21 条）；新增「改档位后下一次压缩按新档位」「压缩进行中改档位不影响本次」
  「多次压缩逐次连乘」用例（经 `sandbox.write_settings` / 重推快照换档位）。
- `core-rs/src/settings_tests.rs` / `main_tests.rs` / `config_tests.rs`：快照字面量补 `compactLevel`；
  新增「缺 `compactLevel` → `apply_from_host_environment` 报错」「`compact_level()` 读快照与回落 medium」。
- `tui-rs/src/settings_tests.rs`：默认 `medium`、合法值透传、`snapshot_to_payload` 带字段。
- `pycharm-plugin/.../SettingsAndLockTest.kt`：字段名单加 `compactLevel` + 默认 `medium` 用例。
- `src/test/settingsSnapshot.test.ts`：`compactLevel` 缺失 / 非字符串 / 非三档 → `medium`；合法值透传。
- `e2e/webview/settings.spec.ts`：US-24 新用例（三档文案、默认中、只改该项保存上送 `compactLevel`、
  未改动不上送、不弹「应用到当前对话」确认框）。

### 7. 文档 delta（并入 as-built）

- `docs/features/compaction.md`：FR-001 判据、FR-003 第 2 步、AC-2、第 4 节边界、FR-001/FR-003
  追溯矩阵行、第 6 节需求基线（加 US-24）。
- [docs/architecture/core-ui-separation.md 第 4.3 节快照字段](../../docs/architecture/core-ui-separation.md#43-快照字段)表新增 `llm.compactLevel` 行
  （docsLint 第 17(a) 组对照 `SettingsSnapshot` 接口，缺行即红）。
- [docs/hosts/tui.md 第 5.4 节](../../docs/hosts/tui.md#54-宿主自有事实不问-core)（`settings.rs` 快照载荷补 `compactLevel`）。
- `docs/features/user-stories/sessions-and-llm.md` US-24（设置分区新增一行 + 全局即时生效 / 不弹确认框）。

## 受影响模块与契约

| 模块 / 文件 | 改动 | 契约影响 |
| --- | --- | --- |
| `src/shared/compactLevel.ts` | 新增 | `CompactLevel` 取值域与 `DEFAULT_COMPACT_LEVEL` 唯一来源 |
| `src/shared/settingsSnapshot.ts` | 修改 | `SettingsSnapshot.llm` 新增必选 `compactLevel` |
| `core-rs/src/settings.rs` | 修改 | `LlmSettings.compact_level`（serde `compactLevel`，必选） |
| `core-rs/src/compact.rs` | 修改 | 新增 `CompactLevel` / `keep_count` / `archived_count`；`has_compactable_messages` 判据换档位；`compact_conversation` 形参换档位 |
| `core-rs/src/config.rs` | 修改 | 新增 `compact_level()` 唯一读取入口 |
| `core-rs/src/engine/turn.rs` | 修改 | 删 `COMPACT_MAX_MESSAGES_TO_KEEP`，手动判据按档位 |
| `core-rs/src/test_support.rs` | 修改 | 测试快照补 `compactLevel` |
| `tui-rs/src/settings.rs` | 修改 | `SettingsSnapshot.compact_level` + 快照载荷 `compactLevel` |
| `pycharm-plugin/.../settings/SettingsSnapshot.kt` | 修改 | 快照载荷 `compactLevel` |
| `pycharm-plugin/.../llm/LlmConfigSave.kt` | 修改 | 保存 `llm.compactLevel` + `llmConfigSaved.compactLevel` 回传 |
| `src/host/settingsRead.ts` | 修改 | `LLMConfigPanelPayload.compactLevel` 必选 |
| `src/host/llmConfigSave.ts` | 修改 | 保存载荷 `compactLevel` 白名单落盘 |
| `src/host/webviewMessages.ts` | 修改 | `showLLMConfig` / `saveLLMConfig` / `llmConfigSaved` 加 `compactLevel` |
| `src/host/ui/webviewMessageHandler.ts` | 修改 | 保存日志 + `llmConfigSaved` 回传 `compactLevel` |
| `src/webview/types.ts` | 修改 | `LlmConfigPanelPayload.compactLevel` 必选 |
| `src/webview/hooks/handlers/shared.ts`、`configHandlers.ts` | 修改 | 面板载荷必选校验 + 组装 |
| `src/webview/hooks/useLLMConfigPanel.ts` | 修改 | 面板 props / 状态 / 脏判定 / 保存载荷 / 回传同步 |
| `src/webview/LLMConfigPanel.tsx` | 修改 | 「默认询问模式」下方新增「压缩强度」行 |
| `src/webview/i18n/zh.ts 与 src/webview/i18n/en.ts` | 修改 | 新增 4 个文案键 |
| `e2e/webview/settings.spec.ts`、`src/test/settingsSnapshot.test.ts`、`core-rs/fixtures/compact.json`、各测试文件 | 修改 | 覆盖 FR-001…FR-006 |

## 宪章检查

- [x] 分层与依赖（AGENTS.md 的分层与依赖约定）：`src/shared/compactLevel.ts` 只被 `shared` / `host` /
      `webview` 引用（叶子层无反向依赖）；`src/host/` 不引宿主 API（只比枚举字符串）；
      Core 侧改动全在 `core-rs/`，不与 TS 共享实现；无 `host.kind === ...` 嗅探。
- [x] 架构铁律（AGENTS.md 的架构铁律）：不过度 fallback——默认值只在 `resolveSettingsSnapshot`
      一处落地，Core 唯一回落点是「快照未就绪」瞬时窗口并注释理由；契约成员全必选
      （TS 接口 / 面板载荷 / 面板 props / Rust `LlmSettings` 都无 optional）；一份事实一个
      写入点（`llm.compactLevel` 只由设置面板保存路径写）；默认值单源（`DEFAULT_COMPACT_LEVEL`，
      TUI/Kotlin 为既有镜像实现由单测锁值）；webview 不持默认值（面板初值全来自载荷）。
- [x] Core 行为与落盘格式同步义务（AGENTS.md 的工作流分档）：改的是 Core 压缩保留条数与判据，
      落盘 JSONL / 归档格式不变；`src/core/` 无镜像实现；Rust 侧纯函数加了 fixture 对照测试，
      `test_support` 与各测试快照字面量同步补字段；`docs/features/compaction.md` 与
      `docs/architecture/core-ui-separation.md` 4.3 同步修订。
- [x] 文档同步义务（AGENTS.md 的文档要求）：`docs/architecture/core-ui-separation.md` 4.3 快照字段表
      新增一行（docsLint 17(a) 对照 `SettingsSnapshot`）；`docs/features/compaction.md` FR-001 / FR-003 /
      AC-2 / 边界 / 追溯矩阵；`docs/hosts/tui.md` 5.4；`docs/features/user-stories/sessions-and-llm.md`
      US-24；落地后跑 `npm run test:unit -- docs-lint` 必须绿。

## 被否决的替代方案

1. **档位做会话级默认（落 `meta.json` + 输入区菜单可切）**：与既有 `webSearch` / `thinkingEffort`
   同口径但改动面大一截（会话 meta 字段、事件、菜单项、`llmConfigSaved` 确认框逻辑）；评审已定
   全局即时生效，不做会话级副本。
2. **保留固定 30 条，只按档位改「是否压缩」的阈值**：不满足「越低保留越多最近消息」的比例语义。
3. **Rust 侧用浮点 `(n as f64 * (1.0 - r)).floor()`**：`0.75` 等浮点表示在边界条数上可能差一；
   整数式 `n * keep_numerator / 4` 与 `floor(n × (1 - r))` 精确等价且无误差。
4. **Core 侧 `compact_level: Option<String>` + `#[serde(default)]`**（向后兼容缺字段的旧快照）：
   违反「契约成员全必选」，且漏发字段的宿主会被静默当成默认档位工作；改为必选并让三份快照
   实现同步产出（既有 `modelLimitsFallback` 同款先例）。
5. **把保留条数换算同时做进 TS `shared` 与 Rust 两侧**：两份算法易漂移，且 UI 不消费换算结果；
   TS 只保留枚举与默认值，换算在 Core 一处 + fixture 锁表。
6. **判据写成 `n > keep_count + 8`**：与 `archived_count >= 8` 等价，但把「归档区至少 8 条」
   的意图藏进间接算式；直接用 `archived_count >= COMPACT_MIN_ARCHIVED`。
