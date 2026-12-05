/**
 * 工具相关的共享类型：权限结果与进度数据。
 *
 * 只保留跨模块消费的两个类型（`PermissionResult` / `ToolProgressData`，
 * 消费方见 `AssistantEventBus` / `WebViewUI` / `queryActivity` / `toolHandler`）。
 */

/**
 * 展示用的改动内容（Edit / Write 的权限结果携带）。
 *
 * 只用于 UI 展示（工具卡片 diff、宿主 diff）与 `_meta` 落盘，**不参与权限决策**：
 * core 在 auto / risk 模式下把 `ask` 自动放行为 `allow` 时，这些字段会原样保留，
 * 因此「有没有授权流程」不影响用户看到改动（docs/architecture/host-ui-modules.md 第 2 节）。
 */
interface PermissionDiffPayload {
  beforeContent?: string | null;
  afterContent?: string;
  contextBefore?: string[];
  contextAfter?: string[];
  startLine?: number;
  endLine?: number;
  lineEndings?: string;
}

/** 工具权限结果 */
export type PermissionResult =
  | ({ behavior: 'allow'; updatedInput?: Record<string, unknown> } & PermissionDiffPayload)
  | { behavior: 'deny'; message?: string; shouldTerminate?: boolean } // 添加 shouldTerminate 标志
  | ({
      behavior: 'ask';
      message?: string;
      choices?: Array<{ label: string; description?: string }>;
      updatedInput?: Record<string, unknown>;
      // 内容预览相关
      showPreview?: boolean;
      previewContent?: string;
      previewTitle?: string;
    } & PermissionDiffPayload)

/**
 * 工具进度数据基类
 */
export interface ToolProgressData {
  type: string
  [key: string]: unknown
}