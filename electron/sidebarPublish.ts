/**
 * 侧栏「发布 Overlay 到分支」的宿主侧编排（`docs/core/overlay-publish.md` 第 5 节）。
 *
 * 这条路径**不打开聊天视图**：会话由 Core 按需从磁盘装载元数据，分支名弹框在侧栏内
 * 展示。把参数校验、装载失败与 Core 发布结果收在一个纯函数里，Electron IPC 只负责
 * 注入 `ensureSessionLoaded` / `publish` 两个依赖；单测据此锁定「不打开对话」的边界。
 */

import type {
  WorkViewPublishReason,
  WorkViewPublishResult,
} from '../src/shared/workViewPublish.js';

export function publishFailure(
  reason: WorkViewPublishReason,
  message: string,
): WorkViewPublishResult {
  return { ok: false, reason, message, branch: null, commit: null };
}

export interface SidebarPublishDeps {
  /** 登记会话工作区并让 Core 后台装载会话；工作区不可用时返回 false。 */
  ensureSessionLoaded: (sessionId: string, project: unknown) => boolean;
  /** 直接转发 Core 的 `UiRequest.workViewPublishRequested`。 */
  publish: (sessionId: string, branch: string) => Promise<WorkViewPublishResult>;
}

/**
 * 侧栏分支名弹框的确认动作。
 *
 * 入参来自 IPC，先做防御性校验；会话装载失败时返回可渲染的 `error`，
 * 而不是让 Core 抛 `No Connection can serve ...`。发布请求抛错时同样收敛成 `error`，
 * 保证侧栏弹框始终能显示原因并允许改名重试。
 */
export async function publishFromSidebar(
  sessionId: unknown,
  project: unknown,
  branch: unknown,
  deps: SidebarPublishDeps,
): Promise<WorkViewPublishResult> {
  if (typeof sessionId !== 'string' || !sessionId) {
    return publishFailure('error', '无效的会话。');
  }
  if (typeof branch !== 'string' || branch.trim().length === 0) {
    return publishFailure('invalid-branch-name', '分支名不能为空。');
  }
  if (!deps.ensureSessionLoaded(sessionId, project)) {
    // 这是宿主侧「工作区没开 / 连接不可用」，不是 Core 的视图不可用；用 error 让
    // 侧栏弹框直接显示具体原因，而不是被 reason 文案盖掉。
    return publishFailure('error', '会话所属工作区未打开或未连接，请先打开该工作区。');
  }
  try {
    return await deps.publish(sessionId, branch.trim());
  } catch (error) {
    return publishFailure(
      'error',
      error instanceof Error ? error.message : String(error),
    );
  }
}
