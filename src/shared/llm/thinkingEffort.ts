/**
 * 思考强度选项派生（specs/064）：值名单 + qwen 规则 + 顶档互转。
 *
 * 与 `settingsSnapshot.ts`（配置默认值唯一来源）分开放：webview 被守卫禁止
 * import 快照模块（`src/test/webviewFacts.test.ts`），而选项集派生是 UI 表现
 * 规则、不是配置默认值，故独立成叶子模块供 webview 与 TUI（Rust 侧同构实现）
 * 共享口径。名单只此一份：白名单校验、选项派生、顶档互转都从这里推导。
 */

/**
 * 思考强度全部合法取值（与 `settings.json` 的 `llm.thinking_effort` 一致）。
 */
export const THINKING_EFFORT_VALUES = ['off', 'low', 'high', 'max', 'xhigh'] as const;

/** 思考强度取值（与 `settings.json` 的 `llm.thinking_effort` 一致） */
export type ThinkingEffort = (typeof THINKING_EFFORT_VALUES)[number];

/**
 * 模型名是否命中 qwen：不区分大小写的子串匹配（specs/064 FR-001）。
 *
 * 只认模型名字符串这一个事实——不做模型家族 / API 协议嗅探（与「core 不做
 * 模型名匹配」同源的口径：规则收在 shared 纯函数，宿主只消费结果）。
 */
export function isQwenModelName(modelName: string | undefined): boolean {
  return (modelName ?? '').toLowerCase().includes('qwen');
}

/**
 * 由模型名派生思考强度选项集（specs/064 FR-001）：qwen 模型以 `xhigh` 取代
 * `max`，其余模型（含模型名未确定：`undefined` / 空串）维持含 `max` 的选项集。
 * webview 会话菜单、LLM 设置面板与 TUI 都从它取值。
 */
export function thinkingEffortOptionsForModel(modelName: string | undefined): readonly ThinkingEffort[] {
  return isQwenModelName(modelName)
    ? ['off', 'low', 'high', 'xhigh']
    : ['off', 'low', 'high', 'max'];
}

/**
 * 模型变更后的思考强度顶档互转（specs/064 FR-002）：当前值在新选项集内则
 * 原样返回；越界时 `max ↔ xhigh` 互转（两者都是顶档）。互转只改 UI 状态与
 * 后续下发值，不发送额外请求。
 */
export function remapThinkingEffortForModel(
  modelName: string | undefined,
  effort: ThinkingEffort,
): ThinkingEffort {
  const options = thinkingEffortOptionsForModel(modelName);
  if ((options as readonly string[]).includes(effort)) return effort;
  // 越界只发生在顶档：max 只在 qwen 选项集外、xhigh 只在非 qwen 选项集外
  if (effort === 'max') return 'xhigh';
  if (effort === 'xhigh') return 'max';
  return effort;
}