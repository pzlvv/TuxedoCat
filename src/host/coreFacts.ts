/**
 * 宿主侧的「core 事实」入口（见 docs/core/standalone-core-boundaries.md 第 2 节）。
 *
 * 宿主不直接读取 core 的磁盘数据：以下事实都在 Core 进程内，统一经同名
 * `UiRequest` 索取（对话列表 / 智能命名 / 余额 / 归档展开 / MCP 列表 / 空间统计 /
 * 落盘等待 / 会话加载 / 技能列表）。
 *
 * 配置类事实（界面语言 / 系统语言 / 高亮语言 / 默认值 / 模型身份 / 原始 settings）
 * **不在这里**：它们全部归宿主，直接经 `SettingsStore` 读宿主自己的文件与快照
 * （`docs/architecture/core-ui-separation.md` 第 4 节，`settingsRead.ts`），不问 Core。
 * 系统语言也是宿主自己探测——i18n 归宿主，Core 不感知语言。
 */

import { requireEventBus } from '../shared/AssistantEventBus.js';
import type {
  CompactArchiveDisplay,
  LoadedConversation,
  SkillListItem,
  SpinDesignReadResult,
  SpinDesignSaveResult,
  WatchWorkspaceFileResult,
} from '../shared/AssistantEventBus.js';
import type { SpinDesign } from '../shared/spin/Types.js';
import { getSystemLocale, setHostLocale, setHostUiLanguage } from './i18n.js';
import type { ConversationMetadata } from '../shared/history/Conversation.js';
import type { ConversationSearchResult } from '../shared/conversationSearch.js';
import type {
  StorageCapabilities,
  WorkViewChangesResult,
  WorkViewFileDiffResult,
  WorkViewFileIoPayload,
  WorkViewFileIoResult,
  WorkViewFilesResult,
  WorkViewPublishResult,
  WorkViewPublishState,
} from '../shared/AssistantEventBus.js';
import type { ConversationSpaceInfo } from '../shared/webviewTypes.js';
import type { McpServerInfo } from '../shared/webviewTypes.js';
import type { TodoEntry } from '../shared/types.js';
import { getSettingsStore, type UiLanguage, type UiFontSize, type UiThinkingAnimation } from './SettingsStore.js';

export type { UiLanguage, UiFontSize, UiThinkingAnimation };

/**
 * 同步读界面语言（webview 首帧注入用）。
 *
 * `uiLanguage` 是宿主自己的字段：读宿主自己的 `settings.json`（经 `SettingsStore`），
 * 不向 Core 索取。
 */
export function readUiLanguage(): UiLanguage {
  return getSettingsStore().readUiLanguage();
}

/**
 * 同步读界面字号（webview 首帧注入用）。
 *
 * 与 `uiLanguage` 同口径：只有 UI 消费、不进快照，读宿主自己的
 * `settings.json`（经 `SettingsStore`）。
 */
export function readUiFontSize(): UiFontSize {
  return getSettingsStore().readUiFontSize();
}

/**
 * 同步读 thinking 动画风格（webview 首帧注入用）。
 *
 * 与 `uiFontSize` 同口径：只有 UI 消费、不进快照，读宿主自己的 `settings.json`（经
 * `SettingsStore`）。走同步注入而不是异步下发，是因为 thinking 指示的首次绘制就可能落在
 * 「事实未到达」的窗口里——那时只能猜一个值或让指示缺席，两者都不做
 * （`specs/062-thinking-animation-style/plan.md` 的「被否决的替代方案」）。
 */
export function readUiThinkingAnimation(): UiThinkingAnimation {
  return getSettingsStore().readUiThinkingAnimation();
}

/**
 * 系统语言（`zh-CN` / `en-US` 之类）。
 *
 * 宿主自己探测（`getSystemLocale()`，Windows 走 PowerShell）：
 * i18n 归宿主，Core 不感知语言，因此没有「向 Core 要系统语言」这回事。
 * 结果在 `i18n` 内按进程缓存，只有首次调用真的探测。
 */
export function readSystemLocale(): string {
  return getSystemLocale();
}

/** 对话列表元数据（向 Core 请求） */
export async function loadConversationListForHost(
  workspacePath?: string,
): Promise<ConversationMetadata[]> {
  return requireEventBus().requestCore({ type: 'conversationListRequested', workspacePath });
}

/**
 * 智能命名：读会话消息 + 调 LLM + 解析标题。
 *
 * 只生成标题，不落盘、不广播——改名仍由宿主发 `UiEvent.conversationRenamed` 完成。
 */
export async function requestSmartNaming(sessionId: string): Promise<string> {
  const { title } = await requireEventBus().requestCore({ type: 'smartNamingRequested', sessionId });
  return title;
}

/**
 * DeepSeek 账户余额（未配置 api.deepseek.com provider 或查询失败时为 null）。
 *
 * `sessionId` 只用于多 Connection 路由：余额按该 Connection 的配置快照查询；
 * 缺省时由 Client 落到当前 Connection。
 */
export async function requestBalance(
  sessionId?: string,
): Promise<{
  totalBalance: number;
  currency: string;
  isUnlimited: boolean;
  fetchedAt: number;
} | null> {
  return requireEventBus().requestCore({ type: 'balanceRequested', sessionId });
}

/**
 * 压缩归档的完整展开序列（各代按代次升序 + 当前保留区）与每代起始下标。
 *
 * 没有归档时返回 `null`。展开到第几层是 UI 的决定，这里只给完整事实。
 */
export async function requestCompactArchive(
  sessionId: string,
): Promise<CompactArchiveDisplay | null> {
  return requireEventBus().requestCore({ type: 'compactArchiveRequested', sessionId });
}

/**
 * MCP 面板列表：服务器定义（core 的配置快照）+ 该会话生效的启用状态 + 运行时状态。
 *
 * 这些事实在 Core 进程内，经 `UiRequest.mcpServersRequested` 索取
 * （宿主不触碰 MCPHost / McpManager）。
 */
export async function requestMcpServers(sessionId: string | undefined): Promise<McpServerInfo[]> {
  return requireEventBus().requestCore({ type: 'mcpServersRequested', sessionId });
}

/**
 * 本 Core 的文件存储能力（`UiRequest.storageCapabilitiesRequested`，specs/045 FR-001）。
 *
 * 界面据此决定是否渲染「Overlay 对话」入口；不满足时 `reason` 写明缺哪项前提，
 * 由 Core 判断——宿主平台回答不了这个问题。
 *
 * **必须点名问哪个 Core**：能力和「代理装在哪台机器」一样是逐 Core 的事实。多工作区
 * 宿主里不携带路由载荷就会落到活动连接（`Client.connectionForRequest`），后台预热视图
 * 因此拿到另一个 Core 的答案——本地 Windows Core 恒 `deployable: false`，勾选框不出现
 * （`specs/defects/prewarm-view-capability-query-hits-wrong-core.md`）。
 *
 * 两个路由载荷各有适用面，同给时 `sessionId` 优先（会话归属比视图更具体）：
 * - `sessionId`：部署闸门读该会话所属 Core 的能力；
 * - `workspacePath`：webview 按来源视图所属工作区问（预热视图还没有会话）。
 */
export async function requestStorageCapabilities(
  route: { sessionId?: string | null; workspacePath?: string | null },
): Promise<StorageCapabilities> {
  return requireEventBus().requestCore({
    type: 'storageCapabilitiesRequested',
    sessionId: route.sessionId ?? null,
    workspacePath: route.workspacePath ?? null,
  });
}

/**
 * 列 Overlay 对话的叠加视图目录（`UiRequest.workViewFilesRequested`，specs/046 FR-002）。
 *
 * 视图挂在 Core 私有的挂载命名空间里，宿主进程读挂载点是空目录——侧栏的文件资源管理器
 * 因此只能经这里取。`dir` 是 '/' 分隔的相对路径，`''` 表示视图根。
 */
export async function requestWorkViewFiles(
  sessionId: string,
  dir: string,
): Promise<WorkViewFilesResult> {
  return requireEventBus().requestCore({ type: 'workViewFilesRequested', sessionId, dir });
}

/**
 * 列 Overlay 对话视图里相对 HEAD 的改动（`UiRequest.workViewChangesRequested`，specs/047 FR-001）。
 *
 * 与目录列举同一理由必须经 Core：磁盘上的 git 看不到只落在私有上层目录里的改动。
 * `scope` 与侧栏的 `ChangeScope` 同一判别值。
 */
export async function requestWorkViewChanges(
  sessionId: string,
  scope: 'doc' | 'all',
): Promise<WorkViewChangesResult> {
  return requireEventBus().requestCore({ type: 'workViewChangesRequested', sessionId, scope });
}

/**
 * 取 Overlay 对话里某个文件的两侧原文（`UiRequest.workViewFileDiffRequested`，specs/047 FR-004）。
 *
 * 宿主读不到视图里的 `.git`，因此「内容 + HEAD 版本」只能由 Core 一起给出。
 */
export async function requestWorkViewFileDiff(
  sessionId: string,
  path: string,
): Promise<WorkViewFileDiffResult> {
  return requireEventBus().requestCore({ type: 'workViewFileDiffRequested', sessionId, path });
}

/**
 * Overlay 对话视图里的文件 IO（`UiRequest.workViewFileIoRequested`，specs/056 FR-002 / FR-003）。
 *
 * 跨工作区传输的一端可能是叠加视图，而视图挂在 Core 私有的挂载命名空间里——宿主读挂载点
 * 得到空目录，因此字节只能经这里转交 Core。`path` 是工作区相对的 `'/'` 分隔路径。
 */
export async function requestWorkViewFileIo(
  sessionId: string,
  payload: WorkViewFileIoPayload,
): Promise<WorkViewFileIoResult> {
  return requireEventBus().requestCore({ type: 'workViewFileIoRequested', sessionId, payload });
}

/**
 * Overlay 对话的发布状态（`UiRequest.workViewPublishStateRequested`，specs/065 FR-002）。
 *
 * 只要求 base 当前分支与视图当前分支同名；tip / 祖先 / 分叉由 base 对话自己合并。
 */
export async function requestWorkViewPublishState(
  sessionId: string,
): Promise<WorkViewPublishState> {
  return requireEventBus().requestCore({ type: 'workViewPublishStateRequested', sessionId });
}

/**
 * 把 Overlay 视图已提交的 HEAD 发布成真实仓库里的一个全新分支
 * （`UiRequest.workViewPublishRequested`，specs/065 FR-003 / FR-004）。
 */
export async function requestWorkViewPublish(
  sessionId: string,
  branch: string,
): Promise<WorkViewPublishResult> {
  return requireEventBus().requestCore({ type: 'workViewPublishRequested', sessionId, branch });
}

/**
 * 对话空间统计（各空间的字节数 / 文件数 / 会话数）。
 *
 * 统计对象在 Core 的数据目录内，宿主经 `UiRequest` 索取。
 */
export async function requestConversationSpaces(): Promise<ConversationSpaceInfo[]> {
  return requireEventBus().requestCore({ type: 'conversationSpacesRequested' });
}

/**
 * 等待某会话的挂起持久化完成（宿主切走会话前的收尾）。
 *
 * 引擎在 Core 进程内，经 `UiRequest.flushSessionRequested` 让 Core 自己等待落盘完成。
 */
export async function requestFlushSession(sessionId: string): Promise<void> {
  await requireEventBus().requestCore({ type: 'flushSessionRequested', sessionId });
}

/**
 * 加载会话内容与派生事实（宿主渲染对话 / 工具元数据 / 模型身份用）。
 *
 * 会话内容与派生事实都在 Core 进程内，经 `UiRequest.conversationLoadRequested`
 * 一次取齐（宿主不直接读 core 磁盘）。
 */
export async function loadConversationForHost(sessionId: string): Promise<LoadedConversation> {
  return requireEventBus().requestCore({ type: 'conversationLoadRequested', sessionId });
}

/**
 * 单会话正文内容搜索（specs/070 FR-002 / FR-003）。
 *
 * Electron 侧栏按对话 `updatedAt` 倒序逐个会话调用；`workspacePath` 让 Client 把请求
 * 路由到会话所属 Connection（远程工作目录由远端 Core 读它自己的会话文件）。
 * 成功带前若干项命中与命中总项数；业务失败（单会话读取失败）回 `{ ok: false, error }`。
 */
export async function requestConversationContentSearch(params: {
  sessionId: string;
  workspacePath: string;
  query: string;
}): Promise<ConversationSearchResult> {
  return requireEventBus().requestCore({
    type: 'conversationContentSearchRequested',
    sessionId: params.sessionId,
    workspacePath: params.workspacePath,
    query: params.query,
  });
}

/**
 * 会话当前的 Todo 清单（`docs/features/todo-list.md` FR-002）。
 *
 * 事实由 Core 持有：表里有就直接给，没有就按会话文件里最后一条成功的 `TodoWrite`
 * 重建。变更时另有 `CoreEvent.todosChanged` 推送——webview 两条路径落到同一个状态。
 */
export async function requestSessionTodos(sessionId: string): Promise<TodoEntry[]> {
  return requireEventBus().requestCore({ type: 'sessionTodosRequested', sessionId });
}

/**
 * 斜杠命令与技能列表（内置命令 + 内置技能 + 会话工作目录下的技能）。
 *
 * Core 侧持有这份数据（含项目技能目录），经 `UiRequest.skillsRequested` 取回。
 */
export async function requestSkills(sessionId: string | undefined): Promise<SkillListItem[]> {
  const { skills } = await requireEventBus().requestCore({ type: 'skillsRequested', sessionId });
  return skills;
}

/**
 * Spin 设计器数据（`spin.json` 内容 + 技能清单）。
 *
 * `sessionId` 决定 Core 所在机器上的会话工作目录；`data: null` 表示没有设计文件，
 * 读取 / 解析失败由 `status: 'error'` 表达。设计器不直接读宿主本地磁盘
 * （`docs/core/standalone-core-boundaries.md` 第 2 节）。
 */
export async function requestSpinDesign(sessionId: string): Promise<SpinDesignReadResult> {
  return requireEventBus().requestCore({ type: 'spinDesignRequested', sessionId });
}

/**
 * 保存 Spin 设计：Core 在会话工作目录所在机器落盘，与 SpinLoop 的 meta 更新串行。
 */
export async function saveSpinDesign(
  sessionId: string,
  data: SpinDesign,
): Promise<SpinDesignSaveResult> {
  return requireEventBus().requestCore({ type: 'spinDesignSaveRequested', sessionId, data });
}

/**
 * 注册远程工作区文件监听（specs/018 FR-002 / FR-003）。
 *
 * 失败（路径越界 / 权限 / 监听上限 / Core 不可用）转成 `{ ok: false, error }`：
 * 宿主据此在查看器标题上显示「自动刷新不可用」，不静默当作已监听。
 */
export async function watchWorkspaceFile(request: {
  watchId: string;
  workspacePath: string;
  path: string;
}): Promise<WatchWorkspaceFileResult> {
  try {
    await requireEventBus().requestCore({ type: 'watchWorkspaceFileRequested', ...request });
    return { ok: true };
  } catch (err) {
    return { ok: false, error: err instanceof Error ? err.message : String(err) };
  }
}

/** 注销远程工作区文件监听；`workspacePath` 只用于按工作区路由（Core 侧幂等）。 */
export async function unwatchWorkspaceFile(request: {
  watchId: string;
  workspacePath: string;
}): Promise<void> {
  await requireEventBus().requestCore({ type: 'unwatchWorkspaceFileRequested', ...request });
}

/**
 * 把语言收敛结果灌回宿主进程内的 i18n 模块。
 *
 * 宿主侧的原生 UI（Electron 菜单 / 托盘、Spin 设计器页面）用的是同一套 `tt()`；
 * 界面语言来自宿主自己的 `settings.json`，宿主 locale 由宿主启动时传入。
 * 由共享骨架 `bootstrapCore` 在启动接线内同步调用（不依赖 Connection 就绪事件）；
 * Electron 还会在创建托盘 / 菜单之前提前调用一次。收敛结果只依赖宿主自己的配置，
 * 重跑幂等。
 */
export function primeHostLocale(hostLocale?: string): void {
  if (hostLocale === undefined) return;
  // 顺序不能反：先记录宿主 locale（`auto` 的兜底），再按 `uiLanguage` 收敛。
  // `setHostLocale` 内部按「宿主 locale 或系统语言是中文就用中文」重算，
  // 放在 `setHostUiLanguage` 之后会把显式选择的 en 覆盖回 zh。
  setHostLocale(hostLocale);
  setHostUiLanguage(getSettingsStore().readUiLanguage());
}
