/**
 * 对话压缩强度档位（specs/067）：值名单 + 默认值唯一来源。
 *
 * 与 `settingsSnapshot.ts`（配置默认值唯一来源）分开放的原因与
 * `src/shared/llm/thinkingEffort.ts` 同款：webview 被守卫禁止 import 快照模块
 * （`src/test/webviewFacts.test.ts`），而档位取值域是设置面板与宿主共用的契约面，
 * 故独立成叶子模块；默认值仍只此一处（铁律 6）。
 *
 * **保留条数换算只在 Core**（`core-rs/src/compact.rs` 的 `keep_count`）：这里是
 * 「档位有哪些值 + 缺省是哪个」，不是行为规则；换算是 Core 的压缩事实，不在 UI
 * 侧留第二份实现。
 */

/** 压缩强度全部合法取值（与 `settings.json` 的 `llm.compactLevel` 一致） */
export const COMPACT_LEVEL_VALUES = ['low', 'medium', 'high'] as const;

/** 压缩强度档位（与 `settings.json` 的 `llm.compactLevel` 一致） */
export type CompactLevel = (typeof COMPACT_LEVEL_VALUES)[number];

/**
 * 缺省档位（`settings.json` 缺字段 / 取值非法时生效）：高（压缩 75%）。
 *
 * 默认值唯一来源：`src/shared/settingsSnapshot.ts` 的 `resolveSettingsSnapshot` 消费它；
 * TUI（`tui-rs/src/settings.rs`）与 PyCharm（`SettingsSnapshot.kt`）是既有跨语言镜像实现，
 * 由各自单测锁定同值；Core 不声明常量（`core-rs/src/config.rs` 只在快照未就绪的瞬时
 * 窗口回落该档）。
 */
export const DEFAULT_COMPACT_LEVEL: CompactLevel = 'high';

/** 取值是否为合法档位（规范化 / 白名单校验的唯一判定） */
export function isCompactLevel(value: unknown): value is CompactLevel {
  return value === 'low' || value === 'medium' || value === 'high';
}
