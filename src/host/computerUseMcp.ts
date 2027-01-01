/**
 * 宿主准备本机 Core 产物后、读取 `mcp.json` 之前的 `computer-use` 条目维护
 * （specs/072-computer-use/spec.md FR-014；写盘规则见
 * `docs/architecture/core-ui-separation.md` 第 4.6 节）。
 *
 * 触发条件：本机平台是 Windows（x64 / ARM64），且能从 `extensionPath` 解析到本机 Core
 * 可执行文件；维护目标是用户配置目录 `~/<CONFIG_DIR_NAME>/mcp.json`（与 `SettingsStore`
 * 读的是同一份文件），`command[0]` 指向刚解析到的 Core 绝对路径。
 *
 * 失败只记日志、不中断宿主启动：解析 Core 失败 / 文件读不出 / 锁超时 / 写失败都由调用方
 * 拿到一行日志，原文件保留，下次启动重试。非 Windows 直接跳过（不碰任何文件）；
 * SSH 远端部署不走这里（本机宿主配置只归本机）。
 *
 * 默认未启用：本模块不触碰 `settings.json` 的 `mcp.enabled`，也不写会话 `meta.json`。
 */

import { join } from 'path';
import { resolveConfigDir } from '../config/configDir.js';
import { syncComputerUseMcpEntry, type SyncComputerUseMcpResult } from '../shared/mcp/increment.js';
import { resolveCoreBinary } from './standalone/coreBinary.js';

/**
 * 宿主启动期入口：解析本机 Core 产物并维护用户配置目录的 `mcp.json`。
 *
 * 必须在 `SettingsStore.loadSync()` 读取 `mcp.json` 之前调用，同一次启动即生效。
 * 返回值仅用于测试与调用方观察；生产调用方只看日志。
 */
export function maintainComputerUseMcpForLocalCore(
  extensionPath: string,
  log: (message: string) => void,
  platform: NodeJS.Platform = process.platform,
): SyncComputerUseMcpResult | null {
  if (platform !== 'win32') return null;
  let coreBinary: string;
  try {
    coreBinary = resolveCoreBinary(extensionPath, platform);
  } catch (error) {
    log(`[bootstrap] skip mcp.json maintenance: local Core binary not resolved (${String(error)})`);
    return null;
  }
  const mcpPath = join(resolveConfigDir(), 'mcp.json');
  let result: SyncComputerUseMcpResult;
  try {
    result = syncComputerUseMcpEntry({ mcpPath, coreBinary, platform });
  } catch (error) {
    log(`[bootstrap] mcp.json maintenance failed: ${String(error)} (${mcpPath}; original file kept)`);
    return { status: 'failed', error: String(error) };
  }
  if (result.status === 'failed') {
    log(`[bootstrap] mcp.json maintenance failed: ${result.error} (${mcpPath}; original file kept)`);
  } else if (result.status === 'created' || result.status === 'updated') {
    log(`[bootstrap] mcp.json ${result.status}: ${result.status === 'created' ? 'added' : 'refreshed'} computer-use -> ${coreBinary}`);
  }
  return result;
}
