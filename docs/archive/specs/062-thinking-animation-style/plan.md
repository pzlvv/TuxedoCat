# 实施方案：thinking 动画风格可在设置面板选择

> 由 /implement 在 spec 评审通过后产出。需求与验收以同目录 `spec.md` 为准，本文只写技术方案。

技术路线一句话：**照 `uiFontSize` 这条已经跑通的 UI-only 事实链，原样接一条 `uiThinkingAnimation`**——
默认值在宿主一处、启动期同步注入保证首帧正确、面板载荷给草稿、保存回执给变更、
`thinkingUsesFrames` 多接一个风格入参；预览复用 `ThinkingFrames` 与 `ThinkingAnimation`
两个既有组件，不在面板里重画。逐条约束见 `spec.md` 的 FR-001～FR-007。

## 技术方案

### 取值与命名

- `settings.json` 顶层键 `uiThinkingAnimation`，取值 `'frames' | 'text'`，默认 `frames`（默认值不落盘）。
- wire 字段名省 `ui` 前缀 → `thinkingAnimation`（与 `language` / `fontSize` 同口径）。
- webview 侧类型与宿主一致但**不 import host**：在新模块里声明同名联合（`fontSize.ts` 第 16 行就是这么做的）。

### 数据流

```
settings.json 的 uiThinkingAnimation
   ← SettingsStore.readUiThinkingAnimation()          默认值唯一来源（DEFAULT_UI_THINKING_ANIMATION）
   ← coreFacts.readUiThinkingAnimation()               宿主各入口从这里取
   ├─→ 启动期同步注入 window.__uiThinkingAnimation      首帧即正确（extension / electron preload / pycharm WebViewPanel）
   ├─→ showLLMConfig 载荷 thinkingAnimation             面板草稿初值（WebViewUI + Kotlin HostUi）
   ├─→ settingsDefaults 载荷 thinkingAnimation          异步补发（与 fontSize 同处）
   └─→ saveLLMConfig(上行) → llmConfigSave 写盘 → llmConfigSaved(下行)  保存即生效
```

webview 内部：新模块 `src/webview/thinkingAnimationStyle.ts` 与 `fontSize.ts` 同构——模块级状态 +
`get / set / subscribe`，React 侧走 `useSyncExternalStore` 的 hook。首值从 `window.__uiThinkingAnimation`
读，缺失或非法**直接抛错**（不猜默认值，[AGENTS.md 第 4 节](../../../../AGENTS.md#4-架构铁律docsarchitectureprinciplesmddocsarchitectureprinciplesmd)铁律 1 / 7）。

### 判据与渲染

`thinkingUsesFrames(mode)` 扩成 `thinkingUsesFrames(mode, style)`：

- `mode === 'compacting'` → 恒为文字动画（优先级高于用户选择，FR-007）。
- 否则 `style === 'frames'`。

主题从判据里**不加回来**：`MessagesView.tsx` 两处渲染点仍把 `isDark` 传给 `ThinkingFrames` 选素材（FR-003）。
`thinkingItem` 的缓存与 `useMemo` 依赖要加上新风格值——否则改了风格不重绘（这是「改了不生效」类缺陷的温床）。

### 预览

面板「界面」分组内新增一块两格预览，**都用真组件**：

- 帧动画格：`<ThinkingFrames placement="centered" hidden={false} isDark={isDark} />`（`centered` 是流内
  `flex: none`，在面板里不会绝对定位乱飞；`--tf-*` 由组件投影，CSS 不重复素材数字）。
- 文字动画格：沿用消息区那层 `.thinking-animation-wrapper`（同一份 CSS），内挂
  `<ThinkingAnimation isVisible isDark mode="thinking" />`，字号用 `uiFontSizePx(13)`（与消息区同一口径，FR-004）。
- 无障碍：预览块整体 `aria-hidden="true"`——`aria-hidden` 挂在祖先会把整棵子树移出朗读顺序，
  于是 `ThinkingFrames` 那句 `role="img" + aria-label="正在思考"` 不会在面板里谎报状态（AC-9），
  而**不需要**给组件加「预览专用」入参。选项标签与说明文字在预览块之外，照常可被朗读。
- 两格都在播，不做暂停态（AC-7）：不给 `ThinkingAnimation` 加静止入参——它的 `isVisible=false`
  语义是清空状态渲染空白，不是静止帧，硬做静止态要给它加一条新分支并改两处调用点，收益不抵代价。

### 面板接线

草稿态、脏判定、按需上送、非法值拦截全部对齐字号那套：props 必选入参 → `useState` 草稿 →
计入 `isDirty` → 只在 `thinkingAnimation !== initialThinkingAnimation` 时放进 `saveLLMConfig` →
`llmConfigSaved` 回传后 `setUiThinkingAnimation()` 生效（不弹「应用到当前对话」，因为 UI-only 项
不进 `defaultsChanged`）。

## 受影响模块与契约

| 模块 / 文件 | 改动 | 契约影响 |
| --- | --- | --- |
| `src/host/SettingsStore.ts` | 新增 `UiThinkingAnimation` 类型、`DEFAULT_UI_THINKING_ANIMATION`、`readUiThinkingAnimation()`；`KNOWN_TOP_LEVEL_KEYS` 加 `uiThinkingAnimation` | 无对外契约成员变化 |
| `src/host/coreFacts.ts` | 再导出 `readUiThinkingAnimation()` | — |
| `src/host/llmConfigSave.ts` | `LlmConfigSavePayload` 加 `thinkingAnimation`；取值白名单 Set；写入分支（等于默认则 `delete`） | — |
| `src/host/webviewMessages.ts` | 四处载荷加字段：`settingsDefaults` / `llmConfigSaved` / `showLLMConfig` / `saveLLMConfig` | wire 消息字段新增（不改成员数） |
| `src/host/ui/webviewMessageHandler.ts` | 保存解构 + 回传白名单 + `settingsDefaults` 两条回执 + 读取入口 | 同上 |
| `src/host/WebViewUI.ts` | `showLLMConfig` 载荷加 `thinkingAnimation` | 同上 |
| `src/extension.ts` / `electron/main.ts` / `electron/preload.ts` / `electron/ChatViewManager.ts` | 同步注入 `window.__uiThinkingAnimation`（与 `__uiFontSize` 同处） | 启动参数 `--uiThinkingAnimation=` |
| `pycharm-plugin/.../settings/SettingsStore.kt` | `readUiThinkingAnimation()`（默认 `frames`） | — |
| `pycharm-plugin/.../PanelController.kt` / `webview/WebViewPanel.kt` | 注入链加一项（`LocaleState` + `window.__uiThinkingAnimation`） | — |
| `pycharm-plugin/.../ui/HostUi.kt` | `settingsDefaults`（:574 同处）与 `showLLMConfig`（:596 同处）各加 `thinkingAnimation` | 同上 |
| `pycharm-plugin/.../llm/LlmConfigSave.kt` | `fontSize` 映射同处加 `thinkingAnimation → uiThinkingAnimation` | — |
| `src/webview/thinkingAnimationStyle.ts` | 新增模块（读注入值、`get / set / subscribe`、`useUiThinkingAnimation`） | — |
| `src/webview/thinkingFramesParams.ts` | `thinkingUsesFrames(mode, style)` | — |
| `src/webview/MessagesView.tsx` | 两处渲染点接风格值；`thinkingItem` 缓存与依赖加风格值 | — |
| `src/webview/LLMConfigPanel.tsx` | 入参 / 草稿 / 脏判定 / 上送 / 界面分组新块 + 两格预览 | — |
| `src/webview/types.ts` | `LlmConfigPanelPayload` 加必选字段 | — |
| `src/webview/hooks/handlers/shared.ts` | `missingPanelFields` 加枚举校验 | — |
| `src/webview/hooks/handlers/configHandlers.ts` | `settingsDefaults` / `llmConfigSaved` 应用新值；面板载荷组装带上 | — |
| `src/webview/App.tsx` | 面板挂载多传一条初值 | — |
| `src/webview/styles/index.css` | 预览块布局与选中态高亮（不写任何素材数字） | — |
| `src/webview/i18n/zh.ts` / `en.ts` | 选项标签、两项名、说明、预览标签键 | — |
| `e2e/helpers/fakeHost.ts` | 注入、两条载荷、保存回传 | — |

## 宪章检查

- [x] **分层与依赖（[AGENTS.md 第 1 节](../../../../AGENTS.md#1-分层与依赖评审必查)）**：改动只在 `src/host/`（宿主侧读取与写盘）、`src/webview/`（表现层）
      与各宿主实现文件里；`src/shared/` 不动（本事实不进 core 快照，也不属于总线契约）；
      webview 不 import `host/`（新模块自带同名联合，照 `fontSize.ts` 的做法）；不新增 `host.kind === '...'` 嗅探。
- [x] **架构铁律（[AGENTS.md 第 4 节](../../../../AGENTS.md#4-架构铁律docsarchitectureprinciplesmddocsarchitectureprinciplesmd)）**：默认值一处（宿主 `DEFAULT_UI_THINKING_ANIMATION`）；webview 读不到即抛错，
      不 `?? 'frames'` 兜底；写入点唯一（`llmConfigSave` 经 `updateSettingsJson`）；`compacting` 优先于用户选择
      写在判据一处，不散到渲染点；契约成员不变（新字段是 wire 载荷字段，非 `AssistantEventBus` 成员，
      不受「可选成员冻结」约束，且 `showLLMConfig` 侧由运行时 `missingPanelFields` 强制必选）。
- [x] **Core 行为与落盘格式同步义务（[AGENTS.md 第 5 节](../../../../AGENTS.md#5-工作流)）**：**不涉及**——本改动不碰 core-rs 行为、
      不碰会话落盘格式；`uiThinkingAnimation` 不进 `SettingsSnapshot`，Core 不读它（parity 对照表与
      `core-rs/src/history_tests.rs` 均无关）。
- [x] **文档同步义务（[AGENTS.md 第 0 节](../../../../AGENTS.md#0-文档要求)）**：随实施同一轮改
      [docs/hosts/webview-ui.md 第 11 节](../../../../docs/hosts/webview-ui.md#11-消息区视图行为)、
      [docs/hosts/webview-facts.md 第 6 节](../../../../docs/hosts/webview-facts.md#6-设置面板)与
      [第 7 节](../../../../docs/hosts/webview-facts.md#7-不允许的做法)、
      [docs/architecture/core-ui-separation.md 第 4.3 节](../../../../docs/architecture/core-ui-separation.md#43-快照字段)与
      [第 4.6 节](../../../../docs/architecture/core-ui-separation.md#46-写盘规则)、
      [docs/architecture/contracts.md 第 1 节](../../../../docs/architecture/contracts.md#1-uihost对话-webview-的宿主能力)、
      [docs/hosts/host-info.md 第 1 节](../../../../docs/hosts/host-info.md#1-注入)、
      `docs/features/user-stories/sessions-and-llm.md`（新增 US-80）与
      [docs/features/user-stories.md 附录](../../../../docs/features/user-stories.md#附录us-与-e2e-场景用例映射)；验证走 `npm run test:unit -- docs-lint`。

## 被否决的替代方案

- **异步下发、不走启动期同步注入**（只靠 `settingsDefaults`）：留一个「事实未到达」窗口，
  而 thinking 指示的第一次绘制可能正好落在窗口里——按铁律 7 只能是等待态或猜值，两者都难看。
  `__initialTheme` / `__uiFontSize` 解决的是同一类「首帧即正确」问题，这里跟着走。
- **把风格值进 `SettingsSnapshot` / 让 Core 感知**：Core 不消费 UI 表现层事实；进了快照就要动
  parity 对照表与 `resolveSettingsSnapshot`，为一个纯界面选择付落盘格式的变更成本。
- **用 CSS 变量投影风格（像 `--ui-font-offset` 那样）**：风格决定的是「渲染哪个组件」，不是样式数值；
  用 CSS 变量就得在样式表里做显隐分支，把画法选择散进 CSS。改用 `useSyncExternalStore`。
- **预览另画一份静态示意**：违背 FR-004 的同源要求，且是第二份画法——文案、素材、几何改一处漏一处。
- **给 `ThinkingAnimation` 加 `paused` 入参**（实现「未选中格停在静止帧」）：该组件的
  `isVisible=false` 是清空语义，静止态要新增状态分支并改两处调用点；用户已裁决两格都播，
  这条收益不存在。原 AC-7 的回写见 `spec.md`。
- **一个字段同时管主题维度（浅色帧 / 深色文字这类组合）**：把「风格」和「主题」揉成一个枚举会让
  取值组合爆炸，且 FR-003 明确主题只选素材。列入非目标。
