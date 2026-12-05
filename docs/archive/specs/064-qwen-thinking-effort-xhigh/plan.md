# 实施方案：qwen 模型思考强度选项以 xhigh 取代 max

技术路线：把「qwen → xhigh 取代 max」这条产品规则收成 shared 层的**一份纯函数**
（选项派生 + 顶档互转），webview 与 TUI 两个宿主都从它取值；Core 保持透传不加
校验。webview 侧的互转收敛到 App.tsx 的一个 effect——`(modelRef.model,
thinkingMode)` 汇合时调纯函数，越界即改写，由既有的 `setThinkingMode` 下发
effect 自动补发，天然覆盖菜单切换 / 会话恢复 / 默认值填充 / Core 回显四条路径
（legacy 数据自愈）。指向同目录 `spec.md`。

## 技术方案

1. **shared 单一事实源**（新模块 `src/shared/llm/thinkingEffort.ts`；`settingsSnapshot.ts`
   re-export 保持既有 import 路径，且 webview 被守卫禁止 import 快照模块，派生规则
   必须独立成叶子模块）：
   - `ThinkingEffort` 扩为 `'off' | 'low' | 'high' | 'max' | 'xhigh'`；
     `resolveThinkingEffort` 白名单改用 `THINKING_EFFORT_VALUES`。
   - 新增纯函数：`isQwenModelName(modelName)`（不区分大小写子串匹配）、
     `thinkingEffortOptionsForModel(modelName)`（qwen → off/low/high/xhigh，
     其余与未确定 → off/low/high/max）、`remapThinkingEffortForModel(modelName,
     effort)`（在选项集内原样返回；越界做顶档互转 max↔xhigh）。
2. **契约 union 扩展**：所有手写 `'off' | 'low' | 'high' | 'max'` 联合补
   `'xhigh'`（`AssistantEventBus.ts` / `webviewMessages.ts` / `WebViewUI.ts` /
   `history/Conversation.ts` / `webview/types.ts` / `configHandlers.ts`）。
3. **webview**：
   - `App.tsx` 新增汇合 effect（见上）；`InputArea.tsx` 的
     `ThinkingSegmentControl` 增加 `modelName` 入参，segments 由纯函数派生
     （ToggleMenu 已持有 `modelRef`）。
   - `LLMConfigPanel.tsx`：默认思考强度 segments 由 `activeProvider.defaultModel`
     派生；`(defaultModel, thinkingEffort)` 汇合 effect 做同一互转。
   - `missingPanelFields` 白名单、`configHandlers.ts` 的 mode 标签函数补 xhigh；
     i18n 增 `inputArea.thinkingXhigh`（zh「超高」/ en「XHigh」）。
4. **tui-rs**：`settings.rs` 白名单补 `"xhigh"` 并提供 `thinking_effort_options`
   / `remap_thinking_effort` 纯函数；`app.rs` 思考菜单选项与 hint 由当前会话
   模型派生；`Menu::Models` 选中后对 `max`/`xhigh` 顶档互转并 `set_thinking_mode`
   同步 Core。
5. **core-rs**：透传语义不变；仅更新 `responses.rs` 值域注释。
6. **文档**：US-8 / US-24 验收标准、`docs/hosts/tui.md`、
   `docs/core/llm-request-payload.md` 值域说明。

## 受影响模块与契约

| 模块 / 文件 | 改动 | 契约影响 |
| --- | --- | --- |
| `src/shared/llm/thinkingEffort.ts` | 新增 | 值名单 `THINKING_EFFORT_VALUES` / `ThinkingEffort` / 三个纯函数 |
| `src/shared/settingsSnapshot.ts` | 修改 | `ThinkingEffort` 增 `'xhigh'`（经新模块）；白名单改用值名单 |
| `src/shared/AssistantEventBus.ts`、`src/shared/history/Conversation.ts` | 修改 | `sessionConfigChanged.change` / `thinkingEffortChanged.mode` / 快照 `thinkingEffort` 值域 |
| `src/host/webviewMessages.ts`、`src/host/WebViewUI.ts` | 修改 | wire union 值域 |
| `src/webview/types.ts`、`InputArea.tsx`、`LLMConfigPanel.tsx`、`App.tsx`、`hooks/handlers/*`、`i18n/*` | 修改 | 无（选项派生与互转） |
| `tui-rs/src/settings.rs`、`tui-rs/src/app.rs` | 修改 | 无（宿主侧选项派生） |
| `core-rs/src/responses.rs` | 修改（仅注释） | 无 |

## 宪章检查

- [x] 分层与依赖：纯函数在 `src/shared/`，不 import 宿主 API；无 `host.kind` 嗅探
      ——规则只认模型名字符串这一个事实。
- [x] 架构铁律：选项派生与互转只有一份纯函数（一份事实一个写入点）；Core 不加
      校验不过度 fallback；默认值仍单源（`settingsSnapshot.ts`）。
- [x] Core 行为与落盘格式同步义务：Core 无行为改动（透传），meta.json 的
      `thinkingMode` 字段值域自然扩展，无需表测试变更。
- [x] 文档同步义务：US-8 / US-24 / tui.md / llm-request-payload.md 随代码同提交。

## 被否决的替代方案

- **Core 侧按模型改写 effort**：违反「core 描述事实，UI 决定表现」，且跨 workspace
  继承链会二次改写——否决。
- **在 Rust 侧按模型下发选项集给宿主**：选项呈现是宿主 UI 关注点，Core 不该感知
  模型名语义——否决。
- **webview 各触点各自内联名单**：三份名单必然各自腐烂，违反「同一事实只写一处」
  ——否决。