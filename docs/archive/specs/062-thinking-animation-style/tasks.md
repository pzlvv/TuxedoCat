# 任务分解：thinking 动画风格可在设置面板选择

> 前置：同目录 `plan.md`。执行顺序按依赖走：先把宿主侧事实与落盘打通（T001-T004），
> 再接 webview 消费与渲染（T005-T007），然后是预览与面板语义（T008-T010），
> 最后文档与验证收敛（T011-T014）。勾选状态即进度。

## 任务清单

- [x] **T001**（FR-006）：`src/host/SettingsStore.ts` 加 `UiThinkingAnimation` 类型、`DEFAULT_UI_THINKING_ANIMATION = 'frames'`、`readUiThinkingAnimation()`（清单外取值回落默认），`KNOWN_TOP_LEVEL_KEYS` 加 `uiThinkingAnimation`；`coreFacts.ts` 再导出；判据：`src/test/hostSettings.test.ts` 新增「读取三态（缺省 / 合法 / 非法）」用例，`npm run test:unit -- hostSettings` 绿
- [x] **T002**（FR-005、FR-006）：`src/host/llmConfigSave.ts` 的 `LlmConfigSavePayload` 加 `thinkingAnimation`，取值白名单 Set，写入分支照 `uiFontSize`——等于默认值 `frames` 时 `delete cfg.uiThinkingAnimation`；判据：`hostSettings.test.ts` 新增「写入 / 默认删键 / 非法不写」用例绿
- [x] **T003**（FR-001、FR-002、FR-006）：`src/host/webviewMessages.ts` 四处载荷加字段（`settingsDefaults` / `llmConfigSaved` / `showLLMConfig` / `saveLLMConfig`），`webviewMessageHandler.ts` 的保存解构 + 回传白名单 + `settingsDefaults` 两条回执 + 读取入口，`WebViewUI.ts` 面板载荷带 `thinkingAnimation`；判据：`npm run check-types` 绿（漏装配处编译报错）
- [x] **T004**（FR-006）：启动期同步注入——`src/extension.ts`、`electron/main.ts`（`readUiPreferences`）、`electron/preload.ts`、`electron/ChatViewManager.ts`（`--uiThinkingAnimation=` 参数），注入 `window.__uiThinkingAnimation`；判据：`npm run check-types` + `npm run check-types:e2e` 绿，且 webview 端注入缺失时按 T005 抛错路径有测试
- [x] **T005**（FR-001、FR-002、FR-006）：新建 `src/webview/thinkingAnimationStyle.ts`（与 `fontSize.ts` 同构：`readInitial` 抛错 + 模块级状态 + `get / set / subscribe` + `useUiThinkingAnimation`）；判据：`src/test/webviewFacts.test.ts` 的禁止兜底扫描加入该字段模式并绿，`npm run test:unit -- webview-facts`
- [x] **T006**（FR-001、FR-003、FR-007）：`thinkingUsesFrames(mode, style)` 判据改造 + `MessagesView.tsx` 两处渲染点接入、`thinkingItem` 缓存字段与 `useMemo` 依赖加风格值；判据：`src/test/thinkingFrames.test.ts` 真值表（含 `compacting` 两风格恒文字动画）绿，`npm run test:unit -- thinkingFrames`
- [x] **T007**（FR-001、FR-002）：`configHandlers` 应用 `settingsDefaults` / `llmConfigSaved` 的新值、`types.ts` 面板载荷必选字段、`shared.ts` 的 `missingPanelFields` 枚举校验、`App.tsx` 传入初值；判据：`e2e/webview/settings.spec.ts`「风格随保存提交并即时生效」用例绿
- [x] **T008**（FR-001、FR-002）：`LLMConfigPanel.tsx` 界面分组新增「Thinking 动画」二选一 + 草稿 state + 计入 `isDirty` + 仅变化时上送；判据：`settings.spec.ts` 的保存载荷断言 + US-26 同族「未保存确认 / 放弃改动」用例绿
- [x] **T009**（FR-004）：面板两格预览——`ThinkingFrames`（`centered`）与 `.thinking-animation-wrapper` + `ThinkingAnimation` 各自真渲染，外层 `aria-hidden="true"`，选中态由 `SegmentControl` 高亮；`styles/index.css` 加预览布局规则（不含素材数字）；判据：`e2e/webview/settings.spec.ts`「预览两格同源常播」+ 无障碍断言用例绿，`npm run test:unit -- thinkingFrames` 的 `--tf-*` 对账仍绿
- [x] **T010**（FR-001、FR-004）：i18n 新键（zh / en 同步：选项标签、两项名、说明、两项预览名）；判据：`npm run test:unit -- webview-i18n` 绿
- [x] **T011**（FR-006）：`e2e/helpers/fakeHost.ts` 注入初值 + `settingsDefaults` / `showLLMConfig` 载荷 + `saveLLMConfig` 回传该字段；判据：`npm run test:e2e:webview -- settings.spec` 全绿
- [x] **T012**（FR-006）：PyCharm 宿主侧——`SettingsStore.kt` 读取、`PanelController.kt` / `WebViewPanel.kt` 注入、`HostUi.kt` 两条载荷、`LlmConfigSave.kt` 保存映射；判据：`npm run package:pycharm` 构建通过
- [x] **T013**（FR-001～FR-007）：文档 delta 并入——[docs/hosts/webview-ui.md 第 11 节](../../../../docs/hosts/webview-ui.md#11-消息区视图行为)判据改写、[docs/hosts/webview-facts.md 第 6 节](../../../../docs/hosts/webview-facts.md#6-设置面板)与[第 7 节](../../../../docs/hosts/webview-facts.md#7-不允许的做法)、[docs/architecture/core-ui-separation.md 第 4.3 节](../../../../docs/architecture/core-ui-separation.md#43-快照字段)与[第 4.6 节](../../../../docs/architecture/core-ui-separation.md#46-写盘规则)、[docs/architecture/contracts.md 第 1 节](../../../../docs/architecture/contracts.md#1-uihost对话-webview-的宿主能力)字段名单、[docs/hosts/host-info.md 第 1 节](../../../../docs/hosts/host-info.md#1-注入)注入表、新增 US-80 与 [docs/features/user-stories.md 附录](../../../../docs/features/user-stories.md#附录us-与-e2e-场景用例映射)映射；判据：`npm run test:unit -- docs-lint` 绿
- [x] **T014**：全量验证与收敛——`npm run check-types` / `check-types:e2e` / `lint` / `test:unit` / `test:e2e:webview`，逐 AC 写收敛记录并按 spec 的「影响基线」并入 docs，最后 `git mv` 归档；判据：上述命令全绿 + `docs/archive/specs/062-thinking-animation-style/` 存在
