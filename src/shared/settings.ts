/**
 * 配置快照的 TS 侧状态：Rust Core 配置闸门（`core-rs/src/settings.rs`）的镜像，
 * **只服务测试总线**——生产 Core 是 Rust 进程，快照的读写都在 core-rs
 * （见 `docs/architecture/core-ui-separation.md` 第 11 节）。
 *
 * `createTestBus()`（`src/test/helpers/testBus.ts`）用 `hasSettingsSnapshot()` 复现
 * 「就绪前拒绝其它 `UiEvent`」的规则（`docs/architecture/core-ui-separation.md` 第 7 节）；
 * 测试用例用 `applySettingsSnapshot()` 把快照置为已到达。
 */

import type { SettingsSnapshot } from './settingsSnapshot.js';

let snapshot: SettingsSnapshot | null = null;

/**
 * 把配置快照置为已到达（唯一写入入口）。
 *
 * 重复调用视为「重新同步」：整体替换而不是合并——快照是完整的，没有增量语义。
 */
export function applySettingsSnapshot(next: SettingsSnapshot): void {
  snapshot = next;
}

/** 快照是否已到达（就绪判据的一部分，见 `docs/architecture/core-ui-separation.md` 第 7 节） */
export function hasSettingsSnapshot(): boolean {
  return snapshot !== null;
}

