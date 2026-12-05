---
status: 已收敛
---

# 改动规格：qwen 模型思考强度选项以 xhigh 取代 max

当模型名包含 `qwen`（不区分大小写的子串匹配）时，思考强度（thinking effort）
的可选项以 `xhigh` 取代 `max`：选项集为 off / low / high / xhigh；其余模型维持
off / low / high / max。值域在契约（`ThinkingEffort` / `ThinkingMode` / wire
union）与宿主（webview 会话菜单、LLM 设置面板默认值、TUI）同步扩展；Core 对
effort 值保持透传，不新增校验。评审由用户显式豁免（2026-06，会话内口头确认
「SPEC 不再评审，直接完成」），本规格按最终形态收敛。

## 影响基线

| 基线文档 | 章节 | 变更 | 说明 |
| --- | --- | --- | --- |
| [docs/features/user-stories/dialog-core.md](../../../../docs/features/user-stories/dialog-core.md) | US-8 功能开关菜单 | 修改 | AC4 思考强度选项由固定四档改为随模型名派生 |
| [docs/features/user-stories/sessions-and-llm.md](../../../../docs/features/user-stories/sessions-and-llm.md) | US-24 默认设置、界面语言与界面字号 | 修改 | 默认思考强度选项随默认模型名派生 |
| [docs/hosts/tui.md](../../../../docs/hosts/tui.md) | 会话配置菜单相关章节 | 修改 | TUI 思考菜单选项派生规则与顶档互转 |
| [docs/core/llm-request-payload.md](../../../../docs/core/llm-request-payload.md) | 思考强度下发 | 修改 | `reasoning.effort` 值域补 `xhigh`（透传语义不变） |

## 用户场景与验收标准

- 场景 1：qwen 会话的思考强度菜单
  - **AC-1**（FR-001）：GIVEN 当前会话模型名含 `qwen`（任意大小写，如 `Qwen3-Max`）WHEN 打开输入区功能菜单展开思考强度 THEN 分段控件显示 关 / 低 / 高 / 超高 四档，且不含「最高（max）」
  - **AC-2**（FR-001）：GIVEN 当前会话模型名不含 `qwen`（含模型名未确定：`undefined` 或空串）WHEN 打开思考强度 THEN 分段控件显示 关 / 低 / 高 / 最高，不含「超高（xhigh）」
- 场景 2：切换模型时的顶档互转
  - **AC-3**（FR-002）：GIVEN 会话思考强度为 `max` WHEN 切换到模型名含 `qwen` 的模型 THEN 思考强度就地变为 `xhigh`，不发送额外请求，后续消息随带 `xhigh`
  - **AC-4**（FR-002）：GIVEN 会话思考强度为 `xhigh` WHEN 切换到模型名不含 `qwen` 的模型 THEN 思考强度就地变为 `max`
- 场景 3：设置面板默认值
  - **AC-5**（FR-001、FR-002）：GIVEN LLM 设置面板默认思考强度为 `max` WHEN 把该 provider 的默认模型改为含 `qwen` 的名字 THEN 选项集变为含「超高」、当前值变为 `xhigh`；改回非 qwen 默认模型则反向还原
- 场景 4：值域扩展与透传
  - **AC-6**（FR-003）：GIVEN `settings.json` 的 `llm.thinking_effort` 为 `xhigh` WHEN 宿主读取快照 THEN 规范化结果保留 `xhigh`（不回落默认值）
  - **AC-7**（FR-003）：GIVEN 会话思考强度为 `xhigh` WHEN 发起 LLM 请求 THEN `reasoning.effort` / `reasoning_effort` 字段原样携带 `xhigh`（`off→none` 映射不变）
- 场景 5：TUI 宿主
  - **AC-8**（FR-004）：GIVEN TUI 会话模型名含 `qwen` WHEN 打开思考菜单 THEN 选项为 off / low / high / xhigh；切换模型时 `max`/`xhigh` 顶档互转；`settings.json` 默认值 `xhigh` 不被白名单过滤掉

## 功能需求

### FR-001：思考强度选项集由模型名派生

模型名（`ModelRef.model`；设置面板取当前激活 provider 的默认模型）按不区分
大小写的子串匹配包含 `qwen` 时，思考强度选项集为 `off / low / high / xhigh`；
否则为 `off / low / high / max`。模型名未确定（`undefined` 或空串）按非 qwen
选项集处理。派生规则只有一份纯函数实现（shared 层），webview 会话菜单、LLM
设置面板与 TUI 均从它取值，不各自复制名单。xhigh 的界面标签走 i18n（zh：
超高；en：XHigh）。

### FR-002：模型变更时的顶档互转

模型身份变化（会话菜单切换模型、设置面板改默认模型、会话恢复 / 新对话默认值
填充时模型与思考强度一并确定）后，若当前生效的思考强度值不在新选项集内，则做
顶档互转：`max → xhigh`（切到 qwen）、`xhigh → max`（切离 qwen）。互转只更新
UI 状态与后续随消息下发的值，不发送额外请求、不弹确认。Core 回显的
`sessionConfigChanged` 携带越界值（历史落盘的 legacy 数据）时同样经该互转
自愈；在选项集内的值一律不改写。

### FR-003：值域与契约扩展

`ThinkingEffort`（`src/shared/settingsSnapshot.ts`）、webview `ThinkingMode`、
`UiEvent` / `UiRequest` / wire 消息中所有 `'off' | 'low' | 'high' | 'max'` 联合
类型扩为含 `'xhigh'`；`resolveThinkingEffort` 白名单接受 `xhigh`。Core 对
effort 值保持透传：不新增白名单校验，`reasoning.effort`（Responses）与
`reasoning_effort`（Chat Completions）原样携带，仅 `off → none` 映射不变。

### FR-004：TUI 宿主同步

TUI 思考菜单选项按当前会话模型名派生（同一规则），菜单 hint 随选项集更新；
TUI 内切换模型时对 `max`/`xhigh` 做顶档互转并同步 Core；TUI 快照解析的
effort 白名单接受 `xhigh`。

## 边界与错误路径

- qwen 匹配为子串语义：`qwencoder-xxx` 同样命中；全大写或混合大小写写法
  （如 Qwen3-Max）不区分大小写命中。不做模型家族 / 协议嗅探（与宿主嗅探禁令
  同源的理由：只认名字字符串这一个事实）。
- 模型名未确定时按非 qwen 选项集（与「webview 不持有事实默认值」不冲突：选项
  集不是事实值，且会话未就绪时菜单本就显示等待态）。
- 白名单外的 effort 值（历史脏数据）：TS 快照规范化回落到默认值 `high`（既有
  行为）；Core 透传不校验，服务端拒绝时走既有 LLM 错误路径，不静默降级。
- 跨 workspace agent 继承链中的 `thinkingEffort` 原样透传（含 `xhigh`），目标
  侧不做互转——目标模型是否支持该值由服务端裁决。

## 非目标

- PyCharm 插件宿主不改（其快照与 UI 各自独立；后续需要时另立 spec）。
- 不做「按 provider / API 协议」的选项派生，只按模型名字符串。
- Core 不新增 effort 校验或按模型改写请求值。
- 不改 TUI 之外的其他宿主（installer 等不涉及）。

## 对需求基线的影响

无新增 US：改动落在既有 US-8（功能开关菜单）与 US-24（默认设置）的验收标准
内，属于选项派生规则的修订。e2e 覆盖：扩展 `e2e/webview/inputMenu.spec.ts`
增加 qwen 模型用例（选项集与顶档互转的可观察行为）。

## 追溯矩阵

| 需求 | 实现落点 | 测试落点 | 覆盖 |
| --- | --- | --- | --- |
| FR-001 | `src/shared/llm/thinkingEffort.ts` 派生纯函数；`src/webview/InputArea.tsx`、`src/webview/LLMConfigPanel.tsx`；i18n `inputArea.thinkingXhigh` | `src/test/settingsSnapshot.test.ts`、`e2e/webview/inputMenu.spec.ts` | 自动 |
| FR-002 | webview 模型切换 / 恢复 / 默认值填充位点调用同一纯函数 | `src/test/settingsSnapshot.test.ts`、`e2e/webview/inputMenu.spec.ts` | 自动 |
| FR-003 | `src/shared/llm/thinkingEffort.ts` 值名单 / `ThinkingEffort` / `ThinkingMode` / wire union / `resolveThinkingEffort` | `src/test/settingsSnapshot.test.ts` | 自动 |
| FR-004 | `tui-rs/src/app.rs`、`tui-rs/src/settings.rs` | `tui-rs/src/settings_tests.rs` 及 app 既有测试口径 | 自动 |

## 待澄清

（无——匹配口径、顶档互转、off 去留、宿主范围均已由用户在起草前确认。）

## 收敛记录

- 已满足：FR-001 ~ FR-004 全部落地，见各 FR 的追溯矩阵「实现落点 / 测试落点」。
- 偏差：无。
- 未做：无。