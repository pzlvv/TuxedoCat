---
status: 已收敛
---

# 改动规格：自动获取后 context / output 立刻以可编辑数值呈现

设置面板的「自动获取」把模型列表拉回来后，每个模型的 context / output 限值必须马上就是
可见、可编辑的数值：本次探测到的窗口与按注册表匹配出来的解析值都算数，二者落到同一处——
模型「设置」弹层里的两个输入框。这两个输入框去掉 placeholder，且不允许为空。

为了做到「探测值与匹配值落到同一处」，本改动收敛限值的合并链：探测值不再单独占一层
优先级，而是在自动获取的回包到达时**写进弹层显式值**（与用户手填同一个字段），保存时按
普通显式值落盘。宿主在回包里给出每个模型的解析限值（含探测派生对），面板只负责显示与
回填，不做任何模型名匹配或限值推导。

## 影响基线

| 基线文档 | 章节 | 变更 | 说明 |
| --- | --- | --- | --- |
| [docs/architecture/core-ui-separation.md](../../docs/architecture/core-ui-separation.md) | [第 4.3 节 快照字段](../../docs/architecture/core-ui-separation.md#43-快照字段) | 修改 | context / output 的合并优先级链收敛为「弹层显式值 > 已有值 > 注册表 > 兜底」；探测值经显式值落盘，删除独立的探测优先级一级 |
| [docs/architecture/host-ui-modules.md](../../docs/architecture/host-ui-modules.md) | [第 3 节 WebviewMessageHandler](../../docs/architecture/host-ui-modules.md#3-webviewmessagehandler) | 修改 | 自动获取的两个回包增加「模型名 → 解析限值」映射（含探测派生对）；`saveLLMConfig` 的 provider 条目不再带 `modelContexts` |
| [docs/architecture/contracts.md](../../docs/architecture/contracts.md) | [第 5 节 宿主侧入口：动作翻译为 UiEvent](../../docs/architecture/contracts.md#5-宿主侧入口动作翻译为-uievent) | 修改 | 「无副作用查询」条目里两条自动获取消息的回包形态改为携带解析限值 |
| [docs/hosts/webview-facts.md](../../docs/hosts/webview-facts.md) | [第 6 节 设置面板](../../docs/hosts/webview-facts.md#6-设置面板) | 修改 | 面板显示的限值是宿主解析后的值，面板只回填与校验，不推导；自动获取后立刻可见可编辑 |
| [docs/features/user-stories/sessions-and-llm.md](../../docs/features/user-stories/sessions-and-llm.md) | [US-23 管理服务商与模型](../../docs/features/user-stories/sessions-and-llm.md#us-23-管理服务商与模型) | 修改 | 验收标准 3 与 5 改写：自动获取后限值立刻显示在弹层里；弹层两项必填、不允许清空 |

`docs/archive/specs/060-auto-fetch-model-context/` 是冻结档案，不改写；本次对它的
FR-004 与 AC-11 / AC-12 的覆盖语义做等价重述（结果值不变，落盘路径从「探测优先级」
改为「显式值」），差异记在下面的「边界与错误路径」。

## 用户场景与验收标准

- 场景 1：自动获取后立刻看到可编辑的限值
  - **AC-1**（FR-001）：GIVEN 服务商在模型列表响应里返回了某模型的上下文窗口 WHEN 用户点「自动获取」并确定 THEN 打开该模型的「设置」弹层，context 与 output 两个输入框分别显示本次探测到的窗口与按窗口派生出的输出上限，两个值都可直接编辑
  - **AC-2**（FR-001）：GIVEN 服务商没有返回某模型的上下文窗口、而该模型名命中内置注册表 WHEN 用户点「自动获取」并确定 THEN 打开该模型的「设置」弹层，两个输入框显示注册表匹配出的解析值，不是空框
  - **AC-3**（FR-001）：GIVEN 该模型在 `settings.json` 里已有显式 context / output WHEN 用户点「自动获取」、服务商未返回窗口 THEN 弹层显示的是既有的显式值
  - **AC-4**（FR-001）：GIVEN 用户在本次面板会话里先把某模型的 context 改成 `200000`、该模型本次没有探测候选 WHEN 用户接着点「自动获取」THEN 该模型的 context 仍是 `200000`，不被磁盘上的解析值覆盖
  - **AC-5**（FR-001）：GIVEN 用户在本次面板会话里先把某模型的 context 改成 `200000`、该模型本次有探测候选 WHEN 用户点「自动获取」并在确认框里勾选 context 项 THEN 弹层的 context 变为探测值（探测命中覆盖本次会话的显式值）
- 场景 2：编辑结果随保存生效
  - **AC-6**（FR-002）：GIVEN 自动获取后弹层显示探测值 `73728` WHEN 用户把它改成 `65536` 并应用、再保存 THEN 落盘的 `modelConfigs[model].context` 为 `65536`
  - **AC-7**（FR-002）：GIVEN 自动获取后弹层显示探测值 `73728`、output 显示派生值 `11059` WHEN 用户不做任何编辑、直接应用并保存 THEN 落盘的是 `73728` / `11059`（与自动获取后立刻保存一致）
  - **AC-8**（FR-002）：GIVEN 某模型本次没有探测候选、弹层显示注册表解析值 WHEN 用户不改动直接应用并保存 THEN 落盘值与既有「按注册表补齐」的结果逐字节一致
- 场景 3：输入框不带 placeholder、不允许为空
  - **AC-9**（FR-003）：GIVEN 打开任意模型的「设置」弹层 WHEN 输入框为空 THEN 输入框内不显示任何 placeholder 文本（`placeholder` 属性为空）
  - **AC-10**（FR-003）：GIVEN 弹层里把 context 清空 WHEN 点「应用」THEN 弹层不关闭，就地提示该模型的限值不能为空
  - **AC-11**（FR-003）：GIVEN 草稿里某模型已显式化出非正整数的限值（如回包异常写入了 `0`）WHEN 用户点「保存」THEN 保存被拦下并给出模型级提示，不发出 `saveLLMConfig`
  - **AC-12**（FR-003）：GIVEN 弹层里两项都是非空正整数 WHEN 点「应用」THEN 弹层关闭，值写回模型行草稿
- 场景 4：合并链只有一条
  - **AC-13**（FR-004）：GIVEN 自动获取带回探测候选 `73728` WHEN 保存 THEN 面板发出的 provider 条目里该模型出现在 `modelLimits` 中（值为探测值与其派生 output），且不再出现 `modelContexts` 字段
  - **AC-14**（FR-004）：GIVEN 用户取消勾选「尝试获取 context 大小」 WHEN 确定并保存 THEN 该模型保存的是不含探测的解析值，`modelConfigs[model].context` 不被本次窗口覆盖
  - **AC-15**（FR-005）：GIVEN 同一份带回窗口的模型列表响应 WHEN 分别在 TS 宿主与 PyCharm 宿主的面板里点「自动获取」THEN 回包字段名一致；PyCharm 侧本次不产出解析限值映射，面板对自动获取的模型按空值呈现（见「非目标」）

## 功能需求

### FR-001：自动获取回包携带解析限值，面板立刻回填为显式值

自动获取的两个回包（阶段一 `providerModelsFetched`、阶段二 `providerModelsResult`）各带一份
「模型名 → 解析限值」映射，逐模型给出：

- `context` / `output`：该模型**不含本次探测**的解析值，按「`settings.json` 已有显式值 >
  内置注册表匹配 > 全局兜底」解析；
- `probed`：本次探测派生的限值对（`context` = 服务商返回的窗口，`output` =
  `outputTokensFromContext(context)`），该模型本次没取到窗口时为 `null`。

面板收到回包后，把解析结果写进模型草稿的**显式值**（即弹层里的两个输入框），规则：

- 勾选 context 项且该模型 `probed` 非 `null`：写入 `probed` 对，覆盖草稿里已有的显式值
  （探测命中优先于本次会话的手填值）；
- 其余情况：仅当草稿里该字段**尚无显式值**时写入解析值；用户本次会话已编辑过的值不被磁盘
  解析值覆盖。

写入发生在合并模型列表的同一步，因此回包到达后弹层立刻显示可编辑的数值，不需要用户先点开
某个动作。未勾选 context 项时（跳过、或取消勾选）不写 `probed`，只按上一条的解析值回填。

### FR-002：弹层里的值就是将要落盘的显式值

弹层预填顺序：模型草稿已有的显式值 > 面板载荷里该模型的解析值 > 空。用户在弹层里改过的值
写回模型行草稿，保存时作为该模型的显式 context / output 上送；不做任何二次推导，也不再与
探测值比较。

弹层显示的值与自动获取后立刻保存的结果一致：用户不改就保存，落盘值等于弹层里看到的值。

### FR-003：两项必填、无 placeholder

弹层里 context 与 output 两个输入框不带 placeholder（`placeholder` 属性为空串），标签不再
声明「清空回落内置解析值」这一语义。

两项的合法取值是**非空的正整数**：

- 「应用」是写入模型行草稿的唯一入口，点它时逐项校验：为空或非正整数时不关闭弹层，就地给出
  该模型的提示；
- 点「保存」时同样校验草稿里已显式化的值：命中即拦下保存并给出模型级提示，不发出
  `saveLLMConfig`。这道闸门兜的是回包异常等非用户输入路径，正常交互下应用阶段已拦下；
- 「取消」与点遮罩仍是丢弃弹层草稿（specs/013 AC-8 语义不变），不把弹层里的空值写回。

未被用户显式化过的模型（没开过弹层、也没被自动获取回填）不参与这条校验，保存时仍按
「已有值 > 注册表 > 兜底」补齐。

### FR-004：合并链只有一层显式值

`modelConfigs` 的 context / output 合并优先级收敛为：**弹层显式值 > 已有值 > 内置注册表 >
全局兜底**。

- 自动获取的探测值不占独立优先级：它在回包到达时写进弹层显式值，此后与用户手填的值等价，
  保存路径只有一条；
- `saveLLMConfig` 的 provider 条目不再携带「本次探测的上下文窗口」映射；探测结果只经
  `modelLimits` 落盘；
- 「清空即回落注册表」不再是可达语义：输入框不允许为空，面板不再发出 `null` 限值。

派生函数 `outputTokensFromContext` 与比例常量 `PROBE_OUTPUT_RATIO` 仍只有一份，调用点从
保存链移到自动获取回包的组装处。

### FR-005：宿主实现各自独立

解析限值由各宿主的模型拉取实现产出：TS 宿主（VSCode / Electron 共用
`WebviewMessageHandler`）用共享的注册表与快照解析函数计算；PyCharm 宿主（Kotlin
`ProviderProbe`）本次不产出该映射，面板对自动获取的模型按空值呈现，用户需自行填写。

面板只消费回包里的映射，不感知宿主如何解析，也不在 webview 内做模型名匹配或限值推导
（[docs/hosts/webview-facts.md 第 7 节](../../docs/hosts/webview-facts.md#7-不允许的做法)）。

## 边界与错误路径

- **回包缺解析限值映射**：按「没有可回填的值」处理，草稿保持原状；弹层为空时由 FR-003 的
  必填校验拦下，不静默补一个猜测值。
- **映射里出现列表外的模型名**：忽略，不写进任何草稿。
- **解析值非正整数**（宿主侧异常输入）：该模型不写入显式值，走空值路径。
- **探测窗口极小**（如 `3`）：派生 output 下限为 1，两项都是正整数，可直接保存。
- **同一模型既有显式值、本次探测命中、用户取消勾选 context 项**：保留既有显式值，不被覆盖
  （specs/060 AC-17 的等价语义）。
- **用户在同一面板会话里改了值又点自动获取**：无探测候选时保留用户改动（AC-4）；有候选且
  勾选时以探测值为准（AC-5）。
- **阶段二只回带部分模型**：阶段一已回填的值不清空，阶段二按同一份映射重放（同值幂等）。
- **手动新增的模型**（输入框里新打的模型名，从未被宿主解析过）：弹层为空，用户必须填写
  才能应用与保存。
- **取消弹层**：三项（多模态 / context / output）都不写回草稿，与现状一致。
- **Core 侧**：无变更。落盘仍是正整数，快照解析与 `ModelLimits` 契约不变。

## 非目标

- PyCharm 宿主 `ProviderProbe` 产出解析限值映射：本次只覆盖 TS 宿主，Kotlin 侧保持现状，
  缺口登记进 [TODO.md](../../TODO.md)。
- 在模型行内（不经弹层）直接展示 context / output：本次仍只在「设置」弹层里呈现。
- 「清空即回落注册表」这一交互的保留或替代：输入框改为必填后该语义不再可达，不另做按钮。
- 内置注册表条目本身的增删与数值调整。
- 自动获取之外的入口（手动新增模型）做宿主侧解析回填。

## 对需求基线的影响

修改 US-23 的两条验收标准：

- 验收标准 3 补「自动获取后每个模型的 context / output 立刻在「设置」弹层里以可编辑数值呈现
  （探测值与注册表匹配值同一处），探测命中覆盖本次会话的手填值」；
- 验收标准 5 改写为「弹层两项为非空正整数，输入框不带 placeholder，清空即拦下应用与保存」，
  删掉「清空即移除显式值」的表述。

无新增 US：行为变化落在既有 US-23 的验收标准内，用例仍登记在
`e2e/webview/settings.spec.ts`（附录映射不变）。

## 追溯矩阵

| 需求 | 实现落点 | 测试落点 | 覆盖 |
| --- | --- | --- | --- |
| FR-001 | `WebviewMessageHandler` 的 `handleFetchProviderModels` / `handleDetectProviderModelApiTypes` 回包 + `LLMConfigPanel` 的 `mergeFetchedModels` | `e2e/webview/settings.spec.ts`「自动获取后弹层立刻显示探测值与注册表解析值」；`src/test/hostSettings.test.ts` 解析值用例 | 自动 |
| FR-002 | `LLMConfigPanel` 的 `openModelSettings` / `applyModelSettings` / `buildProvidersPayload` | `e2e/webview/settings.spec.ts`「弹层改值后保存为显式值」 | 自动 |
| FR-003 | `LLMConfigPanel` 的弹层输入框与 `parseLimitText`；`src/webview/i18n/zh.ts` / `en.ts` 文案 | `e2e/webview/settings.spec.ts`「placeholder 为空」「清空拦下应用」「清空拦下保存」 | 自动 |
| FR-004 | `src/shared/utils/modelConfig.ts` 的 `normalizeModelTokenLimits`；`src/host/llmConfigSave.ts`；`src/host/webviewMessages.ts` 载荷 | `src/test/hostSettings.test.ts` 合并链与探测落盘用例 | 自动 |
| FR-005 | 各宿主既有模型拉取实现（TS 侧改动面见 FR-001） | — | 无自动覆盖 + PyCharm 侧按「非目标」保持现状，面板空值路径由 FR-003 校验兜住 |

## 待澄清

```text
```

## 收敛记录

- 已满足：
  - FR-001 / AC-1 / AC-2 / AC-3 → 宿主侧 `resolveModelLimitFacts`
    （`src/shared/utils/modelConfig.ts`）+ `WebviewMessageHandler.handleFetchProviderModels`
    的 `storedModelConfigsOf`；面板 `mergeFetchedModels` 按 `LimitFillPolicy` 回填显式值。
    证据：`e2e/webview/settings.spec.ts`「自动获取：两个勾选项默认勾选，探测值立刻显示在弹层
    并可编辑」（73728 / 11059）与「自动获取：没有探测候选时弹层显示注册表解析值」
    （1024000 / 128000）；`src/test/hostSettings.test.ts` 的
    「FR-001 注册表命中的模型取注册表解析值 / 已有显式值优先于注册表 / 探测派生对按窗口
    0.15 派生 / 非法的探测值按没取到处理 / 没有探测时 probed 为 null」。
  - FR-001 / AC-4 / AC-5 → `mergeFetchedModels` 的 `keep` 与 `apply` 策略：阶段二重放
    `keep`（不动用户已改的值）、阶段一与勾选确认 `apply`（探测值覆盖）。
    证据：`e2e/webview/settings.spec.ts` 的自动获取用例（阶段二回包后弹层仍是探测值）。
  - FR-002 / AC-6 / AC-7 / AC-8 → `applyModelSettings` 无条件写回草稿、
    `buildProvidersPayload` 逐模型上送显式值；`applyLlmConfigSave` 只接受正整数。
    证据：`e2e/webview/settings.spec.ts`「模型设置弹层：预填解析值，改值保存进 modelLimits」
    与自动获取用例（65536 / 9000 落盘）；`src/test/hostSettings.test.ts`
    「AC-6 / AC-7 / AC-13 / AC-14 / AC-15 / AC-16」与「AC-8 空显式值落盘与不传限值逐字节一致」。
  - FR-003 / AC-9 / AC-10 / AC-11 / AC-12 → 弹层输入框去掉 `placeholder`，
    `applyModelSettings` 就地拦空并保留弹层，`findInvalidLimitModel` 作为保存期第二道闸门。
    证据：`e2e/webview/settings.spec.ts`「输入框不带 placeholder」「清空被就地拦下，取消丢弃
    草稿」「非法限值在应用阶段被拦下」。
  - FR-004 / AC-13 / AC-14 → `normalizeModelTokenLimits` 删除 `probeContexts` 参数，
    `SaveLlmConfigProvider` 删除 `modelContexts`，探测结果只经 `modelLimits` 落盘。
    证据：上面两条自动获取用例都断言 `saved.providers[0].modelContexts` 为 `undefined`；
    `rg 'modelContexts' src/ e2e/` 只剩回包与面板置灰判据，无保存载荷。
  - FR-005 / AC-15 → 面板只消费回包映射（`sanitizeModelLimitFacts` 校验形态、不做解析），
    TS 宿主用共享纯函数产出；PyCharm 侧按非目标保持现状。
- 偏差：
  - AC-11 在实施前改写为「草稿里已显式化出非正整数时保存被拦下」。原表述
    「弹层里清空 → 取消 → 保存被拦」与「取消丢弃弹层草稿」（specs/013 AC-8）自相矛盾：
    取消后草稿里根本没有空值。改写经评审确认，FR-003 的正文同步说明「取消仍是丢弃草稿」。
  - 实现期把 `mergeFetchedModels` 的回填规则从布尔开关改为三态 `LimitFillPolicy`
    （`apply` / `revert` / `keep`）。原因：阶段一按默认勾选写入探测值后，用户在确认框里
    取消勾选时必须能撤回，而「只填空位」的单条规则表达不了这件事。行为与 FR-001 一致，
    不涉及验收标准。
  - `e2e/helpers/fakeHost.ts` 的 `buildModelLimits` 需要「已保存值」才能模拟真实宿主的
    「已有显式值 > 注册表」解析；该状态由 `requestLLMConfig` 回包时写入
    `state.settingsModelConfigs`，属测试脚手架，产品行为零改动。
- 未做：
  - PyCharm 宿主 `ProviderProbe` 产出限值事实映射（spec 已列为非目标）。面板对自动获取的
    模型按空值呈现，由 FR-003 的必填校验兜住；缺口登记进 TODO.md。
