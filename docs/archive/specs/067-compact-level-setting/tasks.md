# 任务分解：对话压缩强度档位（低 / 中 / 高）

执行顺序：先落共享契约与快照（T001–T003），再改 Core 换算与入口（T004–T006）与三份宿主快照
（T007–T008），接着宿主接线与面板（T010–T012）、fixture 与测试（T009、T013–T015、T019）、
文档（T016–T018），最后统一验证与归档（T020）。需求见 [spec.md](spec.md)，方案见 [plan.md](plan.md)。

## 任务清单

- [x] **T001**（FR-003）：新增 `src/shared/compactLevel.ts`（`COMPACT_LEVEL_VALUES` / `CompactLevel` / `isCompactLevel` / `DEFAULT_COMPACT_LEVEL = 'medium'`）；依赖：—；完成判据：`npm run check-types` 通过，文件被 `settingsSnapshot.ts` 引用
- [x] **T002**（FR-003）：`src/shared/settingsSnapshot.ts` 的 `SettingsSnapshot.llm` 加必选 `compactLevel`，`resolveSettingsSnapshot` 归一化（缺失 / 非字符串 / 非三档 → `medium`）；依赖：T001；完成判据：`npm run test:unit -- settingsSnapshot` 绿（缺失 / 非法 / 合法三态用例）
- [x] **T003**（FR-003）：`core-rs/src/settings.rs` 的 `LlmSettings` 加 `#[serde(rename = "compactLevel")] pub compact_level: String`（无 default）；`core-rs/src/config.rs` 新增 `compact_level()` 唯一读取入口（未就绪 / 非法回落 `Medium` 并注释）；`core-rs/src/test_support.rs` 与各测试快照字面量补 `compactLevel`；依赖：—；完成判据：`core-rs/src/settings_tests.rs`「缺 `compactLevel` 报错」「合法值透传」与 `config_tests.rs` 的 `compact_level()` 用例绿
- [x] **T004**（FR-001）：`core-rs/src/compact.rs` 新增 `CompactLevel`、`COMPACT_KEEP_FLOOR = 12`、`COMPACT_MIN_ARCHIVED = 8`、`keep_count`、`archived_count`（整数换算 `n * keep_numerator / 4`）；依赖：—；完成判据：`core-rs/src/compact_tests.rs` 换算表用例绿（100 → 75 / 50 / 25、20 高档 → 12、n ≤ 12 → n、边界半值）
- [x] **T005**（FR-001、FR-002）：`has_compactable_messages` 改为 `archived_count(level, n) >= 8`；`compact_conversation` / `compact_conversation_inner` 形参由 `max_messages_to_keep: usize` 换成 `level: CompactLevel`，内部用 `keep_count` 截断保留区（`sanitize_tool_pairing` 照旧）；依赖：T004；完成判据：`core-rs/src/compact_tests.rs` 的 `has_compactable_messages_parity` 按 fixture `level` 口径绿，`npm run test:core` 编译通过
- [x] **T006**（FR-002、FR-004）：`core-rs/src/engine/turn.rs` 删 `COMPACT_MAX_MESSAGES_TO_KEEP` 改为 `has_compactable_messages(&messages, config::compact_level())`；`compact_and_apply_messages` 入口取一次 `config::compact_level()` 往下传（压缩中改档位不影响本次）；依赖：T003、T005；完成判据：`core-rs/src/compact_engine_tests.rs` 的档位用例绿（改档位后下一次压缩生效、压缩中改档位不影响本次、多次压缩连乘），既有断言 31 条的用例按 medium 更新为 21 条
- [x] **T007**（FR-003）：`tui-rs/src/settings.rs` 的 `SettingsSnapshot` 加 `compact_level`（默认 `medium`、白名单解析，`snapshot_to_payload` 写 `compactLevel`）；依赖：T001；完成判据：`tui-rs/src/settings_tests.rs` 新增默认 / 透传 / 载荷用例绿
- [ ] **T008**（FR-003）：`pycharm-plugin` 的 `SettingsSnapshot.kt` 加 `compactLevel` 解析与产出（默认 `medium`）；`LlmConfigSave.kt` 保存 `llm.compactLevel` 并回传 `llmConfigSaved.compactLevel`；依赖：T001；完成判据：`SettingsAndLockTest.kt` 字段名单含 `compactLevel` 且默认值用例通过。**未勾选说明**：代码与测试已改，本机 JDK 21 / 构建要求 Java 25 toolchain，Gradle 无法本地实跑（`Cannot find a Java installation ... languageVersion=25`）
- [x] **T009**（FR-001、FR-002）：`core-rs/fixtures/compact.json` 的 `compactable` 用例改成 `level` 口径并补齐阈值（低 29 / 中 20 / 高 20 及其前一条、仅边界、边界前多后少）；依赖：T005；完成判据：`compact_tests.rs` 对照测试绿
- [x] **T010**（FR-003、FR-004）：宿主接线：`src/host/settingsRead.ts`（`LLMConfigPanelPayload.compactLevel` + `readLlmConfigPanelPayload`）、`src/host/llmConfigSave.ts`（白名单写 `cfg.llm.compactLevel`）、`src/host/webviewMessages.ts`（`showLLMConfig` / `saveLLMConfig` / `llmConfigSaved` 加 `compactLevel`）、`src/host/ui/webviewMessageHandler.ts`（日志 + `llmConfigSaved` 回传，`defaultsChanged` 不加该项）；依赖：T002；完成判据：`npm run check-types`、`npm run lint` 通过
- [x] **T011**（FR-005）：webview 载荷与面板状态：`src/webview/types.ts`、`configHandlers.ts`、`handlers/shared.ts`（必选校验）、`useLLMConfigPanel.ts`（`initialCompactLevel` / 状态 / 脏判定 / 只在改动时上送 / `llmConfigSaved` 同步）、`App.tsx` 传参；依赖：T010；完成判据：`npm run check-types` 通过，面板载荷缺 `compactLevel` 时不打开面板
- [x] **T012**（FR-005）：`LLMConfigPanel.tsx` 在「默认询问模式」之后、Web Search 之前加「压缩强度」三档 `SegmentControl`（无说明行 / 无数字）；i18n zh/en 新增 4 键；依赖：T011；完成判据：`npm run lint`、`npm run check-types` 通过，面板只呈现「压缩强度」与低 / 中 / 高三字
- [x] **T013**（FR-001、FR-002、FR-004、FR-006）：Rust 侧档位换算 / 连乘 / 判据边界 / 产物口径用例补全并更新既有 30 条断言；依赖：T006；完成判据：`npm run build:core:host` 后 `npm run test:core` 全绿
- [x] **T014**（FR-003）：`src/test/settingsSnapshot.test.ts` 的 `compactLevel` 归一化用例；依赖：T002；完成判据：`npm run test:unit -- settingsSnapshot` 绿
- [x] **T015**（FR-005）：`e2e/webview/settings.spec.ts` US-24 压缩强度用例（三档文案 / 默认中 / 只改该项上送 `compactLevel` / 未改动不上送 / 不弹应用确认框）；依赖：T012；完成判据：`npm run test:e2e:webview -- settings` 通过
- [x] **T016**（FR-001、FR-002、FR-004）：`docs/features/compaction.md` 修订 FR-001 / FR-003 / AC-2 / 边界与错误路径 / 追溯矩阵 / 对需求基线的影响；依赖：T006；完成判据：`npm run test:unit -- docs-lint` 绿
- [x] **T017**（FR-003）：`docs/architecture/core-ui-separation.md` 4.3 快照字段表新增 `llm.compactLevel` 行；`docs/hosts/tui.md` 5.4 补 `compactLevel`；依赖：T002、T007；完成判据：`npm run test:unit -- docs-lint` 的 17(a) 组通过
- [x] **T018**（FR-005）：`docs/features/user-stories/sessions-and-llm.md` US-24 修订（设置分区新增一行 + 全局即时生效 / 不弹确认框）；依赖：T012；完成判据：`npm run test:unit -- docs-lint` 绿
- [x] **T019**（FR-003）：Rust 快照字段契约用例（`settings_tests.rs` / `main_tests.rs` / `config_tests.rs` 快照字面量与「缺字段报错」）；依赖：T003；完成判据：`npm run test:core` 绿
- [x] **T020**（FR-006）：统一验证与收敛：`npm run check-types`、`npm run lint`、`npm run fmt:rust:check`、`npm run test:unit -- docs-lint`、`npm run test:core`；写收敛记录并把 spec 归档；依赖：全部；完成判据：上述命令全绿 + `specs/067-compact-level-setting/` 已移至 `docs/archive/specs/`（`npm run test:core` 全绿、e2e settings 30 通过）
