---
status: 已收敛
---

# 改动规格：thinking 动画风格可在设置面板选择

thinking 进行中的表现层现在有两种画法：帧动画（猫拨毛线球）与文字动画（涟漪圆点 + 轮换文案）。
本改动把「用哪一种」交给用户——在 webview 设置面板的「界面」分组里加一项二选一，默认帧动画，
两个主题都遵循这一项；面板内给出两种画法的真实预览。范围只到**画法的选择、持久化与预览**：
两种画法本身的动画、素材、几何与节拍都不在此改（帧动画的落位与素材口径见
[docs/hosts/webview-ui.md 第 11 节](../../../../docs/hosts/webview-ui.md#11-消息区视图行为)）。

## 影响基线

| 基线文档 | 章节 | 变更 | 说明 |
| --- | --- | --- | --- |
| [docs/hosts/webview-ui.md](../../../../docs/hosts/webview-ui.md) | [第 11 节 消息区视图行为](../../../../docs/hosts/webview-ui.md#11-消息区视图行为) | 修改 | thinking 进行指示的判据从「模式」变为「模式 + 用户选择的风格」；主题不再决定画法，只决定取哪一张 sprite |
| [docs/hosts/webview-facts.md](../../../../docs/hosts/webview-facts.md) | [第 6 节 设置面板](../../../../docs/hosts/webview-facts.md#6-设置面板)、[第 7 节 不允许的做法](../../../../docs/hosts/webview-facts.md#7-不允许的做法) | 修改 | 面板载荷新增一个必选字段；该字段同样禁止 webview 侧用 `??` / `||` 兜默认值 |
| [docs/architecture/core-ui-separation.md](../../../../docs/architecture/core-ui-separation.md) | [第 4.3 节 快照字段](../../../../docs/architecture/core-ui-separation.md#43-快照字段)、[第 4.6 节 写盘规则](../../../../docs/architecture/core-ui-separation.md#46-写盘规则) | 修改 | UI-only 字段多一项：不进 core 快照、Core 不感知；取值等于默认时不落盘 |
| [docs/architecture/contracts.md](../../../../docs/architecture/contracts.md) | [第 1 节 UIHost](../../../../docs/architecture/contracts.md#1-uihost对话-webview-的宿主能力) | 修改 | `settings.json` 的全局配置字段名单多一个顶层 UI-only 键 |
| [docs/hosts/host-info.md](../../../../docs/hosts/host-info.md) | [第 1 节 注入](../../../../docs/hosts/host-info.md#1-注入) | 修改 | 该事实走**启动期同步注入**（与 `__uiFontSize` 同一口径：首帧即正确，不留「未到达」窗口），三个宿主都要注入 |
| [docs/features/user-stories/sessions-and-llm.md](../../../../docs/features/user-stories/sessions-and-llm.md) | 新增 US-80 | 新增 | 「选择 thinking 动画风格」用户故事与验收标准 |
| [docs/features/user-stories.md](../../../../docs/features/user-stories.md) | [附录：US 与 e2e 场景用例映射](../../../../docs/features/user-stories.md#附录us-与-e2e-场景用例映射) | 修改 | `e2e/webview/settings.spec.ts` 一行加 US-80 |

## 用户场景与验收标准

- 场景 1：用户不喜欢 loading 时的猫动画，想换回原来的文字动画
  - **AC-1**（FR-001）：GIVEN 从未改过该设置（`settings.json` 里无该键）WHEN 打开设置 → 界面分组 THEN 该项显示选中「帧动画」
  - **AC-2**（FR-001）：GIVEN 面板打开且该项当前为「帧动画」WHEN 点「文字动画」后保存 THEN 宿主收到保存载荷且带该取值
  - **AC-3**（FR-002）：GIVEN 保存成功且宿主回传新值 WHEN 对话进入 thinking THEN 消息区显示涟漪圆点与轮换文案，不显示帧动画，无需重启或新开会话
  - **AC-4**（FR-002）：GIVEN thinking 正在显示且风格为「帧动画」WHEN 保存改为「文字动画」THEN 当前那一行就地变为文字动画，同一时刻不出现两种画法并存
  - **AC-5**（FR-003）：GIVEN 深色主题且风格为「帧动画」WHEN 进入 thinking THEN 显示帧动画并取深色素材（白线），主题不改变画法选择
- 场景 2：用户在面板里要先看清两种画法各是什么样
  - **AC-6**（FR-004）：GIVEN 设置面板已打开 WHEN 滚动到界面分组 THEN 该项下方并排给出两个预览：帧动画的 sprite 播放与涟漪圆点 + 轮换文案，两者各自标注风格名
  - **AC-7**（FR-004）：GIVEN 设置面板打开且两格预览都在播 WHEN 在选项上从「帧动画」改点「文字动画」（未保存）THEN 两格预览的内容与播放状态都不变，选中态只由选项控件的高亮表达
  - **AC-8**（FR-004）：GIVEN 深色主题 WHEN 打开面板 THEN 帧动画预览用深色素材，与消息区同一张图；切换到浅色主题后预览同步换
  - **AC-9**（FR-004）：GIVEN 界面分组的两格预览都在屏上 WHEN 读屏软件遍历该分组 THEN 预览不被播报成「正在思考」之类的状态，只有选项标签与说明文字进朗读顺序
- 场景 3：改动尚未保存时的语义
  - **AC-10**（FR-005）：GIVEN 只改了这一项且未保存 WHEN 点面板关闭 THEN 弹「有未保存改动」确认；选「放弃改动」后重开面板，该项仍是保存前的取值
  - **AC-11**（FR-005）：GIVEN 面板中该项取值与打开时一致 WHEN 只改别的项再保存 THEN 保存载荷不带该字段
- 场景 4：取值不合法与旧配置
  - **AC-12**（FR-006）：GIVEN 面板载荷里该字段缺失或取值在清单外 WHEN 触发打开设置 THEN 面板不打开，按协议错误处理，webview 不用任何猜测值渲染
  - **AC-13**（FR-006）：GIVEN `settings.json` 里该键的取值在清单外 WHEN 宿主读该事实 THEN 按默认「帧动画」处理，且不因该键把配置标成损坏
  - **AC-14**（FR-006）：GIVEN 保存时取值等于默认 WHEN 宿主写盘 THEN 该键从 `settings.json` 移除（默认值不落盘），Core 侧快照不变
- 场景 5：压缩中的表现不受该设置支配
  - **AC-15**（FR-007）：GIVEN 风格为「帧动画」WHEN 进入压缩（compacting）THEN 显示涟漪圆点与轮换文案，与改该设置前一致
  - **AC-16**（FR-007）：GIVEN 风格为「文字动画」WHEN 进入压缩 THEN 同样显示涟漪圆点与轮换文案

## 功能需求

### FR-001：设置项与取值

设置面板「界面」分组提供「Thinking 动画」一项，取值二选一：帧动画（默认）与文字动画。
两个主题共用这一项——主题不改变可选范围与默认值。取值为「帧动画」时，thinking 用帧动画画法；
取值为「文字动画」时用涟漪圆点 + 轮换文案画法。该项与「界面语言」「界面字号」同属一组，
走同一条保存链。

### FR-002：保存后即时生效，正在显示的 thinking 就地换画法

新值经宿主回传后立刻作用于表现层：不需要重启、不需要重开会话、不需要等新消息。
若切换发生在某次 thinking 正显示的过程中，那一行就地换成新画法——禁止出现帧动画与文字动画
并存的一刻，也禁止把正在进行的这次 thinking 打断或重挂（消息内容与流式状态不受影响）。

### FR-003：主题与画法分离

主题（浅色 / 深色）不再参与「用哪种画法」的判定，只参与「用哪一份素材」的选择：
取帧动画画法时，浅色用浅色素材、深色用深色素材。文字动画画法在两个主题下各用其现有配色。

### FR-004：面板内预览

界面分组该项下方给出两个预览，分别就是两种画法的实际渲染：帧动画预览与文字动画预览。

- 预览必须是同一份渲染实现被复用，不是复制一套近似画法——两种画法的素材、几何、文案来源与
  消息区一致（同一组件、同一份参数）。
- 两格都在播：预览就是两种画法的对照样本，内容不随草稿取值变化；选中态由选项控件的高亮
  表达，不靠暂停某一格来区分（组件不为预览新增「静止态」入参）。
- 预览跟随面板当前主题换素材；文字动画预览的字号跟随界面字号档位（与消息区同一口径）。
- 预览是装饰，不携带状态语义：读屏不得把它当成「正在进行」的提示（与消息区那处「帧动画要带
  状态标签」的口径区分开）。

### FR-005：草稿语义与界面分组其余项一致

改这一项计入面板的「有未保存改动」判定（与语言、字号同一套）；关闭面板时按既有的未保存确认
流程处理；取消即丢弃草稿；保存时只在取值相对打开时发生变化才把它放进上送载荷。

### FR-006：这是 UI-only 事实，默认值只有一处

该取值只有 webview 消费，不进 core 的配置快照，Core 不感知。约束：

- 默认值的唯一来源在宿主侧读取入口；webview 不持有默认值，也不用 `??` / `||` 兜底——没收到
  事实就是等待态，收到非法值就是协议错误。
- 面板载荷里该字段必选，缺失或取值清单外即不打开面板。
- 宿主读到清单外的值按默认处理，不把配置判成损坏，也不改写文件内容。
- 取值等于默认时不落盘（与「界面语言」「界面字号」同一条写盘规则）。
- 每个宿主都提供读取与保存：VS Code、Electron、PyCharm 的设置面板是同一份 webview，宿主侧
  必须给出该事实并落盘，否则面板按缺失处理打不开（不允许「某个宿主缺实现就静默降级」）。

### FR-007：压缩中（compacting）不受该设置影响

动画表达不了「在压缩」这件事，那句话得有字：无论风格取哪项，compacting 一律用涟漪圆点 +
轮换文案。这一条优先级高于用户选择，不随该设置变化。

## 边界与错误路径

- **载荷缺失 / 非法**：面板不打开，走既有协议错误路径（不猜值、不降级成默认后照常打开）。
- **`settings.json` 取值非法**：宿主读取入口回落默认并视为默认，不改写文件、不报配置损坏；
  下一次正常保存会按「等于默认即删键」处理。
- **保存未回传**：面板已提交但事实未到达时，消息区维持旧画法——表现层读的是宿主回传的事实，
  不读草稿值；不会出现「面板显示新值、消息区已切、回执未到」的第三种状态。
- **保存回执里的取值非法**：宿主不回传该字段（清单外的值不送回），webview 维持已在生效的画法——
  与「界面字号」同一口径，回执不是第二条写入默认值的通路。
- **启动期注入缺失或非法**：模块加载即抛错并点名 `window.__uiThinkingAnimation`，
  不猜默认值渲染（接线断了要当场发现，而不是画面上悄悄是另一种画法）。
- **正在 thinking 时切换**：就地换画法，不重挂该次 thinking 的其它节点，不改变时间线高度
  （帧动画隐藏/替换时行高不变更这条既有约束不得回归）。
- **主题在面板打开期间切换**：预览与消息区同时换素材，不重载面板。
- **`prefers-reduced-motion: reduce`**：预览与消息区一致——帧动画停在代表帧、文字动画不做
  逐字符动效，沿用既有 reduced-motion 规则，不为预览另设一套。
- **无消息的新对话空态**：空态那一处与时间线那一处遵循同一取值与同一判定，不允许一处帧动画
  一处文字动画。
- **多个会话同时打开**：这一项是全局 UI 事实，不按会话存——切会话不改画法。

## 非目标

- 按主题分别选择画法（浅色帧动画 / 深色文字动画这类组合）。
- 调节动画速度、帧率、尺寸或只播正片不循环。
- 给 compacting 提供风格选项（见 FR-007）。
- 在 Electron 的偏好窗口或 PyCharm 的原生设置页放这一项——入口只有 webview 设置面板；
  PyCharm 侧只做读取与落盘支持，不做宿主原生 UI。
- 改动两种画法的素材、几何与节拍本身（帧动画的素材口径见
  [docs/hosts/webview-ui.md 第 11 节](../../../../docs/hosts/webview-ui.md#11-消息区视图行为)）。
- 为「系统偏好减少动效」新增策略（沿用现状）。

## 对需求基线的影响

新增 US-80「选择 thinking 动画风格」，落在
`docs/features/user-stories/sessions-and-llm.md`，验收标准即本 spec 场景 1–5 的 AC；
e2e 覆盖登记为 `e2e/webview/settings.spec.ts`（保存与即时生效、草稿与未保存确认、非法载荷）
与 `e2e/webview/thinkingFrames.spec.ts`（两个主题各取对素材、风格切换就地生效、
compacting 不受支配、预览不进读屏状态），并在
[docs/features/user-stories.md 附录映射](../../../../docs/features/user-stories.md#附录us-与-e2e-场景用例映射)
的 `settings.spec.ts` 一行加 US-80。
US-24 的「界面设置随保存提交、宿主回传后即时生效」口径被本项复用，不改写它现有的验收标准。

## 追溯矩阵

| 需求 | 实现落点 | 测试落点 | 覆盖 |
| --- | --- | --- | --- |
| FR-001 | `LLMConfigPanel.tsx` 界面分组新块 + `thinkingUsesFrames(mode, style)` | `e2e/webview/settings.spec.ts`「US-80 thinking 动画风格随保存提交，宿主回传后即时生效」（AC-1 选中态、AC-2 上送） | 自动 |
| FR-002 | `thinkingAnimationStyle.ts` + `configHandlers` 应用 `llmConfigSaved` / `settingsDefaults` + `MessagesView.tsx` 两处渲染点与 `thinkingItem` 缓存键 | 同上（AC-3 保存后新 thinking 换画法）+ `e2e/webview/thinkingFrames.spec.ts`「风格切换打在正在显示的 thinking 上：就地换画法，行高与时间线高度都不跳」（AC-4） | 自动 |
| FR-003 | `ThinkingFrames.tsx` 的 `thinkingFramesUri(theme)` | `e2e/webview/thinkingFrames.spec.ts`「light / dark thinking：帧动画顶掉涟漪点与文案，取 light_sprite / dark_sprite，rail 正好穿过球心」两条 + `e2e/webview/settings.spec.ts`「US-80 预览两格是真渲染…」（AC-8 预览随主题） | 自动 |
| FR-004 | `LLMConfigPanel.tsx` 预览两格复用 `ThinkingFrames` / `ThinkingAnimation`（外层 `aria-hidden`）+ `styles/index.css` 的 `.thinking-preview*`（仅布局） | `e2e/webview/settings.spec.ts`「US-80 预览两格是真渲染：随主题换素材、都在播、不进读屏顺序」（AC-6 / AC-7 / AC-9） | 自动 |
| FR-005 | 面板 `isDirty` 计入该字段 + 仅变化时上送 + 取消丢弃草稿 | `e2e/webview/settings.spec.ts`「US-80 只改 thinking 动画风格：计入脏改动，放弃后重开仍是保存前的值」（AC-10）；AC-11 由「…随保存提交…」里两次保存的载荷对比覆盖（未改动不上送） | 自动 |
| FR-006 | `SettingsStore.readUiThinkingAnimation` + `DEFAULT_UI_THINKING_ANIMATION`（默认值唯一出处）、`llmConfigSave` 白名单与删键、`webviewMessages` 四处载荷、`thinkingAnimationStyle.ts` 的注入读取、`shared.ts` 的 `missingPanelFields` | `src/test/hostSettings.test.ts`（AC-13 读盘三态、AC-14 写入 / 默认删键 / 非法不写 / 非已知键不刷 warning）、`src/test/thinkingAnimationStyle.test.ts`（注入缺失与非法即抛错、合法首值、同值不通知）、`e2e/webview/settings.spec.ts`「US-80 面板载荷里风格取值非法：不打开面板，修正后照常打开」（AC-12）、`src/test/webviewFacts.test.ts`（禁止 webview 侧兜底字面量） | 自动 |
| FR-007 | `thinkingUsesFrames` 的 compacting 分支（优先于风格） | `e2e/webview/thinkingFrames.spec.ts`「compacting 维持文案：两个主题都不上帧动画」（AC-15 / AC-16）+ `src/test/thinkingFrames.test.ts` 真值表四行 | 自动 |

## 待澄清

无未决问题。

## 收敛记录

- 已满足：
  - AC-1 / AC-2 / AC-3 / AC-11 → `e2e/webview/settings.spec.ts`「US-80 thinking 动画风格随保存提交，
    宿主回传后即时生效」（选中态用背景色 + 反向确认另一格；两次保存的载荷对比出「未改动不上送」；
    生效走 fakeHost 的真实 `llmConfigSaved` 回执，不是手发一条）。
  - AC-4 → `e2e/webview/thinkingFrames.spec.ts`「风格切换打在正在显示的 thinking 上：就地换画法，
    行高与时间线高度都不跳」——回执到达时同一行从帧动画换成涟漪点 + 文案，`li` 高度与时间线总高不变。
  - AC-5 / AC-8 → 同文件「light / dark thinking：…取 light_sprite / dark_sprite，rail 正好穿过球心」两条。
  - AC-6 / AC-7 / AC-9 → `e2e/webview/settings.spec.ts`「US-80 预览两格是真渲染：随主题换素材、都在播、
    不进读屏顺序」（断言预览元素宽 = 消息区的 200px、`animation-name` 含两条动画、改草稿不改变预览、
    `.thinking-preview` 带 `aria-hidden="true"`）。
  - AC-10 → 「US-80 只改 thinking 动画风格：计入脏改动，放弃后重开仍是保存前的值」。
  - AC-12 → 「US-80 面板载荷里风格取值非法：不打开面板，修正后照常打开」（带正控制，排除环境未就绪）。
  - AC-13 / AC-14 → `src/test/hostSettings.test.ts`（写盘三态 + 非字符串不写 + 读盘三态 +
    新键不刷 `unknownTop` warning）。
  - AC-15 / AC-16 → `e2e/webview/thinkingFrames.spec.ts`「compacting 维持文案：两个主题都不上帧动画」
    + `src/test/thinkingFrames.test.ts` 真值表四行。
  - FR-006 的注入契约（缺失 / 非法即抛错、合法首值、同值 `set` 不通知）→
    新增 `src/test/thinkingAnimationStyle.test.ts`。
  - 验证结果：`check-types`（三份配置）+ `check-types:e2e` + `lint` + `test:unit` 144 通过 / 0 失败
    （2 条环境 skip）+ `test:e2e:webview` 181 通过 / 0 失败 + `package:pycharm` BUILD SUCCESSFUL。

- 偏差（均已闭环或已留痕）：
  - **FR-004 / AC-7 在实施中改写过**：原写「未选中那一格停在代表帧」。实现前发现
    `ThinkingAnimation` 的 `isVisible=false` 是**清空状态渲染空白**，不是静止帧——要静止态就得给共享
    组件新增入参与状态分支。与需求方裁决后定为「两格都在播，选中态只由选项控件高亮表达」，
    spec 正文与追溯矩阵已按此回写。
  - **注入方式与「影响基线」原写相反**：原那一行写「不走启动期同步注入」，实际走同步注入
    （`window.__uiThinkingAnimation`）。原因是异步下发会留下首帧窗口，而 thinking 指示的首次绘制
    可能正好落在窗口里；已回写那一行，理由记在 `plan.md` 的「被否决的替代方案」。
  - **实施期引入过一次真回归并修掉**：新增必选载荷字段后，`settings.spec.ts` 里**手工拼
    `showLLMConfig`** 的既有用例缺该字段 → 面板按协议错误不打开。类型检查抓不到（手拼对象是宽类型）。
    已补字段；口径记在这里：给面板载荷加必选字段时，手拼载荷的测试同样是生产方。
  - **FR-006 的「等于默认值不落盘」只在 TS 宿主成立**：PyCharm 的 `LlmConfigSave.kt` 走 merge 写入，
    没有删键通路，`uiLanguage` / `uiFontSize` 现状也同样显式落盘；读取侧（读到默认值 == 没有该键）
    行为一致，属磁盘形态漂移。已登记 `TODO.md`「PyCharm 宿主的『等于默认值删键』缺口」。
  - **两处防御分支没有专门测试**：宿主回传时清单外取值不回传、webview 应用时清单外取值不动——
    与 `uiFontSize` 同形的既有写法，本 spec 只在「边界与错误路径」写明，未编 AC，追溯矩阵也不主张覆盖。

- 未做：
  - PyCharm 宿主的**运行时**验证：本轮只做到 `package:pycharm` 编译通过；`npm run test:e2e:pycharm`
    需本机 PyCharm 与插件产物，未执行（口径见 `e2e/README.md`）。
