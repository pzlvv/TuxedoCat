# 任务分解：qwen 模型思考强度选项以 xhigh 取代 max

执行顺序：shared 纯函数 → 契约 union → webview → TUI → 文档 → 全量验证。
指向 `spec.md` / `plan.md`。

## 任务清单

- [x] **T001**（FR-001、FR-003）：`settingsSnapshot.ts` 扩 `ThinkingEffort`
  值域与白名单，新增 `isQwenModelName` / `thinkingEffortOptionsForModel` /
  `remapThinkingEffortForModel` 纯函数；依赖：—；完成判据：
  `src/test/settingsSnapshot.test.ts` 新增用例绿。
- [x] **T002**（FR-003）：TS 侧所有手写 effort union 补 `'xhigh'`
  （`AssistantEventBus.ts` / `history/Conversation.ts` / `webviewMessages.ts` /
  `WebViewUI.ts` / `webview/types.ts` / `configHandlers.ts`）；依赖：T001；
  完成判据：`npm run check-types` 绿。
- [x] **T003**（FR-001、FR-002）：webview 落地——`App.tsx` 汇合 effect、
  `InputArea.tsx` 选项派生、`LLMConfigPanel.tsx` 选项派生与互转、
  `missingPanelFields` / mode 标签 / i18n；依赖：T001、T002；完成判据：
  `npm run lint` 绿 + 手工路径核对。
- [x] **T004**（FR-004）：TUI 落地——`settings.rs` 白名单与纯函数、
  `app.rs` 菜单选项 / hint 派生与模型切换互转；依赖：T001（规则同构）；
  完成判据：`cargo test -p tui-rs` 绿、`npm run fmt:rust:check` 绿。
- [x] **T005**（FR-003）：`core-rs/src/responses.rs` 值域注释更新；依赖：—；
  完成判据：`npm run test:core` 绿。
- [x] **T006**（文档同步）：US-8 / US-24 / `docs/hosts/tui.md` /
  `docs/core/llm-request-payload.md`；依赖：T003、T004；完成判据：
  `npm run test:unit -- docs-lint` 绿。
- [x] **T007**（AC-1 ~ AC-8）：e2e 覆盖——`e2e/webview/inputMenu.spec.ts`
  增 qwen 模型用例（选项集 + 顶档互转）；依赖：T003；完成判据：
  `npm run test:e2e:webview`（或所在车道）绿。
- [x] **T008**（收尾）：`npm run check-types && npm run lint && npm run test:unit`
  全绿；依赖：全部；完成判据：命令退出码 0。