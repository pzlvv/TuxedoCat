/**
 * Overlay 分支发布（specs/065）的共享形状。
 *
 * 放在 shared 叶子层而不是 `AssistantEventBus.ts`：webview 的 wire 类型
 * （`src/host/webviewMessages.ts`）也要引用这两份形状，而 `AssistantEventBus.ts`
 * 会带出 Node 侧的会话类型链；从叶子模块引用才不会把 Node 类型带进 webview 的
 * `tsconfig.webview.json`（`"types": []`）。
 */

/** 发布失败 / 阻塞的稳定原因；界面按它取本地化文案。 */
export type WorkViewPublishReason =
  | 'not-a-git-workspace'
  | 'unsupported-git-layout'
  | 'lfs'
  | 'shallow-repository'
  | 'submodule'
  | 'detached-head'
  | 'branch-mismatch'
  | 'no-commits'
  | 'view-unavailable'
  | 'busy'
  | 'invalid-branch-name'
  | 'branch-exists'
  | 'ref-conflict'
  | 'object-transfer-failed'
  | 'ref-create-failed'
  | 'error';

/**
 * 发布状态（specs/065 FR-002）：`kind` 为 `ready` 时 `reason` 为 `null`；
 * `blocked` 时 `reason` / `message` 说明原因。事实字段不可得时用 `null`。
 *
 * 一致性判据只有一条：`baseBranch === viewBranch`。tip / 祖先 / 分叉不在状态里判断，
 * 由 base 分支上的对话自己合并、解冲突。
 */
export interface WorkViewPublishState {
  kind: 'ready' | 'blocked';
  reason: WorkViewPublishReason | null;
  message: string;
  baseBranch: string | null;
  baseCommit: string | null;
  viewBranch: string | null;
  viewCommit: string | null;
  suggestedBranch: string | null;
  uncommittedChanges: boolean;
}

/**
 * 发布结果（specs/065 FR-003 / FR-004）：成功必带新分支与 tip；失败必带 reason + message。
 * 目标分支必须全新，失败不会创建 / 移动任何 ref。
 */
export interface WorkViewPublishResult {
  ok: boolean;
  reason: WorkViewPublishReason | null;
  message: string;
  branch: string | null;
  commit: string | null;
}
