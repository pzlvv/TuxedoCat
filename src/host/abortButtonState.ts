/**
 * abort 按钮三态的推导（`docs/features/abort-button.md` FR-001）。
 *
 * core 只描述运行时根事实（`SessionRuntimeState`，``docs/core/session-runtime.md`）；颜色与可点性属于表现，
 * 由这里的纯函数从根事实推导（``docs/architecture/principles.md` 第 6 / 8 节）。webview 与测试共用这一份实现，
 * 不在组件里另写一遍 `if`。
 */

/** abort 按钮状态：红（前台查询运行中）/ 黄（spin 模式或只剩后台与子代理）/ 灰（空闲） */
export type AbortButtonState = 'query' | 'background' | 'none';

/** 工作模式（core `SessionState.work_mode` 的事实；spin = `/spin` 执行或恢复出的 spin 态） */
export type WorkMode = 'normal' | 'spin';

/**
 * 推导所需的根事实。`SessionRuntimeState` 结构上满足前四项——这里刻意不 import core 类型，
 * 让本模块零依赖（与 `host/types.ts` 同风格）；`workMode` 单独注入（runtime 快照
 * 不携带工作模式，specs/016 FR-004）；`parentWorkMode` 由 webview 从对话列表元数据取
 * 当前会话父会话的工作模式注入（本地子对话才有，非子对话 / 未知为 undefined，
 * `docs/features/abort-button.md` FR-003）。
 */
export interface AbortButtonFacts {
  queryRunning: boolean;
  compacting: boolean;
  backgroundRunning: boolean;
  subAgentRunning: boolean;
  workMode: WorkMode;
  parentWorkMode?: WorkMode;
}

/**
 * 由根事实推导按钮状态：
 * - 父会话为 spin 的子对话 → `none`（灰，不可点）。spin 子对话的生命周期由 SpinLoop
 *   拥有（`docs/features/abort-button.md` FR-002）：单独中止它只会触发 SpinLoop 的
 *   无 `Reply` 重试、再起一个新子对话，等效于 abort 失效；要停它只能 abort 整个 spin。
 *   spin 单向，父会话的 `workMode` 停在 spin，因此该置灰不随运行状态变化——spin 结束后
 *   子对话只剩历史（空闲时本来就该灰）。core 侧对这类 abort 一并 no-op 兜底；
 * - spin 模式 → 有 SpinLoop 占用消费循环（`queryRunning`，跑的不是 query engine）或
 *   仍有后台 Bash 任务 / 非 idle 子代理 → `background`（黄）；全部空闲（循环已结束 /
 *   恢复态 spin）→ `none`（灰，等价于「点击不做任何事」）。spin 单向：`workMode` 不退出；
 * - 前台有工作（查询 / 压缩）→ `query`（红）；
 * - 前台空闲但仍有后台 Bash 任务或非 idle 子代理 → `background`（黄）；
 * - 都为空 → `none`（灰，不可点）。
 */
export function resolveAbortButtonState(facts: AbortButtonFacts): AbortButtonState {
  if (facts.parentWorkMode === 'spin') return 'none';
  if (facts.workMode === 'spin') {
    if (facts.queryRunning || facts.compacting || facts.backgroundRunning || facts.subAgentRunning) {
      return 'background';
    }
    return 'none';
  }
  if (facts.queryRunning || facts.compacting) return 'query';
  if (facts.backgroundRunning || facts.subAgentRunning) return 'background';
  return 'none';
}

/**
 * abort 按钮的悬停明细浮层是否启用（`docs/features/abort-button.md` FR-004）：
 * 按钮可点（红 / 黄）且有明细可列。
 *
 * 前台在跑（红）时后台任务与子代理可能同时在跑，明细照常展示——中止前先看清
 * 「点了红色会留下什么」。灰态（不可点）与两组明细皆空（恢复态 spin、前台没有
 * 后台明细）不弹浮层，按钮保留 native `title`；浮层取代 native title，两者不并存。
 * 判据只有这一份实现，webview 与测试共用（`docs/architecture/principles.md` 第 8 节）。
 */
export function abortHoverTipEnabled(state: AbortButtonState, hasDetail: boolean): boolean {
  return state !== 'none' && hasDetail;
}
