# 实施方案：自动获取后 context / output 立刻以可编辑数值呈现

技术路线见同目录 `spec.md`：把「限值解析」从保存链前移到自动获取的回包组装处，宿主在回包里
直接给出每个模型的解析限值（含探测派生对），面板把这对值写进模型草稿的显式值。合并链因此
只剩一条（弹层显式值 > 已有值 > 注册表 > 兜底），探测值不再占用独立优先级，`saveLLMConfig`
也不再需要 `modelContexts` 载荷。

## 技术方案

### 1. 共享纯函数：解析限值（`src/shared/utils/modelConfig.ts`）

新增一个纯函数，供宿主侧组装回包时使用：

```ts src=src/shared/utils/modelConfig.ts
export interface ModelLimitFacts {
  /** 不含本次探测的解析值：已有显式值 > 内置注册表 > 兜底 */
  context: number;
  output: number;
  /** 本次探测派生对；该模型本次没取到窗口时为 null */
  probed: { context: number; output: number } | null;
}

export function resolveModelLimitFacts(
  models: string[],
  existing: Record<string, ModelTokenLimits> | null | undefined,
  probeContexts: Record<string, number> | null | undefined,
): Record<string, ModelLimitFacts>;
```

- `context` / `output` 走 `getModelConfig(model, existing)`：注册表匹配 + 已有显式值覆盖，
  与快照解析同源（铁律 9「同一字段的默认值只有一处」）。
- `probed` 由 `probeContexts[model]` 与 `outputTokensFromContext` 派生；派生函数与比例常量
  仍只有一份，本次只是把调用点从保存链移到这里。
- 删除 `normalizeModelTokenLimits` 的 `probeContexts` 参数（合并链收敛），其余四级
  （弹层显式值 / 已有值 / 注册表 / 兜底）不变。

### 2. wire 载荷（`src/host/webviewMessages.ts`）

| 消息 | 改动 |
| --- | --- |
| `providerModelsFetched`（宿主 → 面板） | 新增 `modelLimits?: Record<string, ModelLimitFacts>` |
| `providerModelsResult`（宿主 → 面板） | 新增 `modelLimits?: Record<string, ModelLimitFacts>` |
| `detectProviderModelApiTypes`（面板 → 宿主） | 新增 `modelLimits?: Record<string, ModelLimitFacts>`，阶段二原样带回 |
| `saveLLMConfig` 的 provider 条目 | 删除 `modelContexts` |

阶段二不重新解析：面板把阶段一的映射随请求回传，宿主原样带回（与 specs/060 的「同一事实
只留面板一份」一致）。`SaveLlmConfigProvider.modelLimits` 语义不变（显式值），但面板改为
逐模型上送实际值——见第 4 点。

### 3. 宿主侧组装（`src/host/ui/webviewMessageHandler.ts`）

`handleFetchProviderModels` 在既有 `fetchModelsFromProvider` 之后调用
`resolveModelLimitFacts(models, 该 provider 的 modelConfigs, modelContexts)`：

- provider 的 `modelConfigs` 从 `getSettingsStore().getRawSettings()` 取（与
  `applyLlmConfigSave` 读同一份磁盘对象），按 `providerKeyFromBaseURL(baseURL)` 定位；
  取不到时按空对象处理（新服务商第一次获取模型）。
- 解析结果与 `modelContexts` 一起进 `providerModelsFetched`。
- `handleDetectProviderModelApiTypes` 把请求里的 `modelLimits` 原样带回
  `providerModelsResult`（不重算，避免与阶段一漂移）。

### 4. 面板（`src/webview/LLMConfigPanel.tsx`）

`ModelDraft` 的 `contextProbe` 字段删除，改为直接写 `contextText` / `outputText`：

- `mergeFetchedModels` 增加 `modelLimits` 入参，逐模型回填：
  - 勾选 context 且 `probed` 非 null → `contextText` / `outputText` 写探测值（覆盖已有）；
  - 否则仅在该字段为 `undefined`（尚无显式值）时写解析值，保留用户本次会话的编辑。
- `openModelSettings` 预填顺序简化为「草稿显式值 > 载荷解析值 > 空」，删除「载荷解析值钉住」
  的注释与 `origContextText` 比对逻辑——现在每次应用都写实际值。
- `applyModelSettings` 先校验两项都是非空正整数：不合法时**不关闭弹层**，在弹层内显示提示
  （新增 `modelSettings.error` 状态）。
- `buildProvidersPayload`：不再产出 `modelContexts`；`modelLimits` 逐模型上送草稿里的实际
  值（非空正整数才上送，其余不写，走宿主回落）。
- 输入框删除 `placeholder` 属性；标签文案去掉「清空回落内置解析值」。

### 5. 文案（`src/webview/i18n/zh.ts` / `en.ts`）

- `llmConfig.contextSize` / `outputSize`：去掉「清空回落内置解析值」。
- 新增 `llmConfig.invalidModelLimitInPopup`：弹层内的就地提示（带模型名与字段名）。

### 6. 测试

- `src/test/hostSettings.test.ts`：合并链去掉探测一级后的 8 条既有断言改判；新增
  `resolveModelLimitFacts` 的解析口径用例（注册表命中 / 已有显式值优先 / 探测派生对 /
  无候选为 null）。
- `e2e/webview/settings.spec.ts`：三条弹层用例改用标签定位（不再依赖 placeholder），
  新增「自动获取后弹层立刻显示探测值与注册表解析值」「清空拦下应用」「回包异常值拦下保存」。
- `e2e/helpers/fakeHost.ts`：`fetchProviderModels` / `detectProviderModelApiTypes` 回包带
  `modelLimits`，由用例按需改写。

## 受影响模块与契约

| 模块 / 文件 | 改动 | 契约影响 |
| --- | --- | --- |
| `src/shared/utils/modelConfig.ts` | 新增 `resolveModelLimitFacts` / `ModelLimitFacts`；`normalizeModelTokenLimits` 删除 `probeContexts` 参数 | 无（共享纯函数） |
| `src/host/webviewMessages.ts` | 三条消息新增 `modelLimits`；`SaveLlmConfigProvider` 删 `modelContexts` | wire 载荷成员：增 `modelLimits`，删 `modelContexts` |
| `src/host/ui/webviewMessageHandler.ts` | 阶段一组装解析限值；阶段二原样带回 | 无 |
| `src/host/llmConfigSave.ts` | 删除 `modelContexts` 解析与传参 | 无 |
| `src/webview/LLMConfigPanel.tsx` | 回填显式值、弹层校验、去 placeholder、保存载荷 | 无（消费侧） |
| `src/webview/i18n/zh.ts` / `en.ts` | 两条标签改写 + 一条新提示 | 无 |
| `e2e/helpers/fakeHost.ts` | 回包带 `modelLimits` | 无（测试脚手架） |
| `e2e/webview/settings.spec.ts` | 定位方式改写 + 三条新用例 | 无 |
| `src/test/hostSettings.test.ts` | 合并链断言改判 + 新函数用例 | 无 |

不涉及 `src/shared/history/`、Core 落盘格式与 `UiEvent` / `CoreEvent` 词汇表。

## 宪章检查

- [x] **分层与依赖**（[AGENTS.md 第 1 节](../../AGENTS.md#1-分层与依赖评审必查)）：解析函数放
      `src/shared/utils/`（叶子层），宿主与 webview 都可 import；面板不新增宿主 API 依赖，
      不做 `host.kind` 嗅探。改动不触 `src/host/` 对 `vscode` / `electron` 的边界。
- [x] **架构铁律**（[AGENTS.md 第 4 节](../../AGENTS.md#4-架构铁律docsarchitectureprinciplesmddocsarchitectureprinciplesmd)）：
      不新增可选语义——`ModelLimitFacts.probed` 用 `null` 表达「本次没取到」，不用缺省；
      解析只此一处（`resolveModelLimitFacts` 调 `getModelConfig`），派生只有
      `outputTokensFromContext` 一份；面板不持有注册表默认值，只显示宿主给的值（铁律 7）。
- [x] **Core 行为与落盘格式同步义务**（[AGENTS.md 第 5 节](../../AGENTS.md#5-工作流)）：不涉及。
      落盘仍是正整数 `modelConfigs.context` / `.output`，`ModelLimits` 契约与 Core 侧解析
      零改动，无需 `core-rs/` 对照表更新。
- [x] **文档同步义务**（[AGENTS.md 第 0 节](../../AGENTS.md#0-文档要求)）：合并优先级链、两阶段
      说明与 `saveLLMConfig` 条目、无副作用查询行、面板载荷节、US-23 验收标准 3 / 5，
      同批改齐并跑 `npm run test:unit -- docs-lint`。

## 被否决的替代方案

1. **保留探测优先级、只把弹层预填成探测值**：弹层显示探测值但保存链仍让探测值压过弹层显式
   值，用户改完保存不生效——「可编辑」是假象。否决。
2. **在面板里做限值解析**（webview 持有注册表 / 自己做模型名匹配）：违反
   [docs/hosts/webview-facts.md 第 7 节](../../docs/hosts/webview-facts.md#7-不允许的做法)第 4 条
   「不在 webview 里做模型名匹配、限值推导」。否决。
3. **回包只给探测值、注册表解析值仍由面板现取载荷**：自动获取新出现的模型在面板载荷里没有
   条目，拿不到解析值，AC-2 无法满足。否决。
4. **保留 `modelContexts` 载荷、面板同时上送显式值与探测值**：两条写入路径并存，宿主仍需
   决定谁赢，正是本次要收敛的东西。否决。
5. **输入框保持可清空、清空即回落注册表**：与「不允许为空」的需求直接冲突；且清空后弹层显示
   空串、实际生效值是注册表值，界面与实际不一致。否决。
