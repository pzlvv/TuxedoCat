# 任务分解：自动获取后 context / output 立刻以可编辑数值呈现

执行顺序：共享解析函数 → wire 载荷 → 宿主组装 → 面板回填与校验 → 文案 → 测试 → 文档同步 →
全量验证 → 归档。技术路线见同目录 `plan.md`，验收口径见 `spec.md`。

## 任务清单

- [x] **T001**（FR-004）：`src/shared/utils/modelConfig.ts` 新增 `ModelLimitFacts` 与
      `resolveModelLimitFacts`（解析值 + 探测派生对），删除 `normalizeModelTokenLimits` 的
      `probeContexts` 参数与对应一级合并；依赖：—；完成判据：`npm run check-types` 通过，
      `src/test/hostSettings.test.ts` 的合并链用例改判后全绿
- [x] **T002**（FR-001、FR-004）：`src/host/webviewMessages.ts` 三条消息新增 `modelLimits`、
      `SaveLlmConfigProvider` 删 `modelContexts`；`src/host/llmConfigSave.ts` 删除
      `modelContexts` 解析与传参；依赖：T001；完成判据：`npm run check-types` 通过，保存侧无
      `modelContexts` 残留
- [x] **T003**（FR-001）：`src/host/ui/webviewMessageHandler.ts` 的 `handleFetchProviderModels`
      按 provider 的 `modelConfigs` 组装解析限值并进回包；`handleDetectProviderModelApiTypes`
      原样带回；依赖：T002；完成判据：`src/test/hostSettings.test.ts` 的
      `resolveModelLimitFacts` 用例通过
- [x] **T004**（FR-001、FR-002）：`src/webview/LLMConfigPanel.tsx` 的 `ModelDraft` 删除
      `contextProbe`，`mergeFetchedModels` 按 `modelLimits` 回填显式值（`LimitFillPolicy`
      三态）；`openModelSettings` 预填简化为「草稿显式值 > 载荷解析值 > 空」；
      依赖：T003；完成判据：e2e 自动获取用例读到 73728 / 11059
- [x] **T005**（FR-002、FR-004）：`buildProvidersPayload` 去掉 `modelContexts`、逐模型上送
      显式限值；`applyModelSettings` 与 `findInvalidLimitModel` 改按「非空正整数」校验；
      依赖：T004；完成判据：e2e「弹层改值后保存为显式值」读到改后的值
- [x] **T006**（FR-003）：弹层两个输入框删除 `placeholder`，标签去掉「清空回落内置解析值」，
      新增弹层内就地提示（`modelSettings.error` + i18n key）；依赖：T005；完成判据：
      e2e「输入框不带 placeholder」「清空被就地拦下」两条用例通过
- [x] **T007**（FR-005）：`e2e/helpers/fakeHost.ts` 的 `fetchProviderModels` /
      `detectProviderModelApiTypes` 回包带 `modelLimits` 并支持用例改写；依赖：T003；
      完成判据：e2e 用例可读到回带映射
- [x] **T008**（FR-001–FR-004）：`e2e/webview/settings.spec.ts` 三条既有弹层用例改用文本框
      定位，新增「输入框不带 placeholder」「自动获取后弹层立刻显示探测值与注册表解析值」
      「取消勾选后用解析值覆盖探测回填」；依赖：T006、T007；完成判据：
      `npx playwright test -c e2e/playwright.config.ts --project=webview-ui e2e/webview/settings.spec.ts`
      25 passed / 0 failed
- [x] **T009**（FR-001–FR-004）：`src/test/hostSettings.test.ts` 合并链断言改判 + 新增解析口径
      用例（注册表命中 / 已有显式值优先 / 探测派生对 / 无候选为 null）；依赖：T001；
      完成判据：`npm run test:unit -- hostSettings` 113 通过
- [x] **T010**（FR-001–FR-004）：同步 as-built 基线：合并优先级链、两阶段说明与
      `saveLLMConfig` 条目、无副作用查询行、面板载荷节、US-23 验收标准 3 / 5；
      依赖：T001–T009；完成判据：`npm run test:unit -- docs-lint` 全绿
- [x] **T011**（FR-001–FR-005）：收敛记录 + 归档：spec 的收敛记录按三分类填写，status 改
      「已收敛」，`git mv specs/061-model-limit-editable-values docs/archive/specs/`；
      依赖：T010；完成判据：`npm run check-types`、`npm run lint`、`npm run test:unit` 全绿，
      docs-lint 在归档后再绿一次
