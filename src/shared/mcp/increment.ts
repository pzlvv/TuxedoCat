/**
 * `mcp.json` 的 `computer-use` 条目增量维护（specs/072-computer-use/spec.md FR-014；
 * 写盘规则见 `docs/architecture/core-ui-separation.md` 第 4.6 节）。
 *
 * `computer-use` 是普通 `mcp.json` 条目，不新增内置定义、不修改 `settings.json`
 * （`mcp.enabled` 保持原样，条目**默认未启用**），也不写任何会话 `meta.json`。
 *
 * 触发入口：
 * - 安装器（`installer-rs`）在 Windows 安装 / 升级 Core 后写其前缀对应的 `mcp.json`；
 * - 宿主（VS Code / Electron 共享启动骨架、TUI、PyCharm 插件）在解析本机 Core 产物
 *   之后、配置存储读取 `mcp.json` 之前维护用户配置目录的 `mcp.json`。
 *
 * 规则对照表（三语言同一口径；`installer-rs` / `tui-rs` / `pycharm-plugin` 逐条对齐）：
 *
 * | 情形 | 结果 |
 * | --- | --- |
 * | 文件不存在 | 创建 `{ "mcp": { "computer-use": { "type": "local", "command": [...] } } }` |
 * | 服务器映射定位 | 优先 `mcp` 对象，其次 `mcpServers` 对象，否则根对象即映射 |
 * | 服务器映射里没有同名条目 | 追加到映射末尾；既有键、条目与顺序原样保留 |
 * | 同名条目是产品托管形态 | 只刷新 `command[0]` 为当前 Core 可执行文件绝对路径 |
 * | 同名条目已被用户改写 | 原样保留，不覆盖 |
 * | 解析后 JSON 值与磁盘语义相同（含仅空白差异） | 不写盘 |
 * | 读不出 / 解析失败 / 锁超时 / 写入失败 | 拒绝写并保留原文件，由调用方报告、不中断安装或启动 |
 * | 非 Windows（含 WSL / SSH 远端部署） | 不写 `mcp.json` |
 *
 * 产品托管形态的判据（缺一不可）：`type === "local"`、无 `url` / `headers`、无自定义
 * `environment`、`command` 为长度 2 的字符串数组且 `command[1] === "mcp-computer-use"`。
 *
 * 写盘安全沿用共享文件写安全铁律：跨进程锁（`src/shared/utils/fileLock.ts` 的同步锁，
 * 因为 `bootstrapCore` 的启动阶段是同步的）+ 读不出拒绝写 + 原子落盘（同目录临时文件 +
 * rename，Windows 占用做有限次指数退避重试）+ 内容未变不落盘。
 */

import * as fs from 'fs';
import * as path from 'path';
import { acquireLockSync, releaseLockSync } from '../utils/fileLock.js';
import { extractServerMap, isPlainObject } from './parse.js';

/** 产品托管的 MCP 服务器名（`mcp.json` 服务器映射的 key） */
export const COMPUTER_USE_SERVER_NAME = 'computer-use';

/** Core 隐藏动作：以 stdio 提供电脑操控 MCP 服务（specs/072-computer-use/spec.md FR-001） */
export const COMPUTER_USE_SUBCOMMAND = 'mcp-computer-use';

/** rename 瞬时失败的重试参数（与 `src/shared/utils/fileLock.ts` 的异步路径同口径） */
const RENAME_MAX_ATTEMPTS = 10;
const RENAME_RETRY_BASE_MS = 5;
const RENAME_RETRY_MAX_MS = 100;

/** rename 退避用的同步休眠（启动阶段不能异步化） */
function sleepSync(ms: number): void {
  try {
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
  } catch {
    const end = Date.now() + ms;
    while (Date.now() < end) {
      /* 退化方案：忙等 */
    }
  }
}

/**
 * 同步原子写入：先写同目录临时文件再 `rename` 覆盖目标。
 *
 * 直接 `writeFileSync` 会先截断目标再写入，并发读者会看到空文件或半截内容；
 * `rename` 在同一文件系统内原子。Windows 上覆盖已有文件可能被杀毒软件 / 索引器
 * 瞬时占用（`EPERM` / `EACCES`），做有限次退避重试；重试用尽清掉临时文件后原样抛出。
 */
function writeFileAtomicSync(filePath: string, data: string, tmpPath: string): void {
  fs.writeFileSync(tmpPath, data, 'utf8');
  let delay = RENAME_RETRY_BASE_MS;
  for (let attempt = 1; ; attempt += 1) {
    try {
      fs.renameSync(tmpPath, filePath);
      return;
    } catch (err) {
      const code = (err as NodeJS.ErrnoException)?.code;
      const transient = code === 'EPERM' || code === 'EACCES';
      if (!transient || attempt >= RENAME_MAX_ATTEMPTS) {
        try {
          fs.unlinkSync(tmpPath);
        } catch {
          // 清理临时文件失败不掩盖原始错误
        }
        throw err;
      }
      sleepSync(delay);
      delay = Math.min(delay * 2, RENAME_RETRY_MAX_MS);
    }
  }
}

/** 字符串字段是否非空（`undefined` / `null` 不算；非字符串值视为自定义字段） */
function hasNonEmptyString(value: unknown): boolean {
  if (value === undefined || value === null) return false;
  if (typeof value === 'string') return value.trim() !== '';
  return true;
}

/** 映射 / 数组字段是否有自定义内容（`undefined` / `null` / 空容器不算） */
function hasNonEmptyContainer(value: unknown): boolean {
  if (value === undefined || value === null) return false;
  if (Array.isArray(value)) return value.length > 0;
  if (isPlainObject(value)) return Object.keys(value).length > 0;
  return true;
}

/** 产品生成的新条目（不含 `url` / `headers` / `environment`） */
export function createComputerUseEntry(coreBinary: string): {
  type: 'local';
  command: [string, string];
} {
  return {
    type: 'local',
    command: [coreBinary, COMPUTER_USE_SUBCOMMAND],
  };
}

/**
 * 同名条目是否为产品托管形态（specs/072-computer-use/spec.md FR-014）。
 *
 * 判据：`type === "local"`、无 `url` / `headers`、无自定义 `environment`（兼容 `env` 别名）、
 * `command` 为长度 2 的字符串数组且 `command[1] === "mcp-computer-use"`。
 * 不符合（用户改写）时调用方必须原样保留该条目。
 */
export function isManagedComputerUseEntry(entry: unknown): boolean {
  if (!isPlainObject(entry)) return false;
  if (entry.type !== 'local') return false;
  if (hasNonEmptyString(entry.url) || hasNonEmptyString(entry.endpoint) || hasNonEmptyString(entry.serverUrl)) {
    return false;
  }
  if (hasNonEmptyContainer(entry.headers)) return false;
  if (hasNonEmptyContainer(entry.environment) || hasNonEmptyContainer(entry.env)) return false;
  const command = entry.command;
  if (!Array.isArray(command) || command.length !== 2) return false;
  return (
    typeof command[0] === 'string'
    && typeof command[1] === 'string'
    && command[1] === COMPUTER_USE_SUBCOMMAND
  );
}

/**
 * 合并规则（纯函数，不改入参）：把 `computer-use` 条目并入既有 `mcp.json` 根对象。
 *
 * - `existingRoot === undefined`（文件不存在）：新建 `{ "mcp": { "computer-use": ... } }`；
 * - 其余情况：按既有解析口径定位服务器映射（`parse.ts` 的 `extractServerMap`），
 *   保留全部既有键、服务器条目与顺序；缺席追加、托管形态只刷新 `command[0]`、
 *   用户改写原样保留。
 */
export function mergeComputerUseServer(
  existingRoot: Record<string, unknown> | undefined,
  coreBinary: string,
): Record<string, unknown> {
  if (existingRoot === undefined) {
    return {
      mcp: {
        [COMPUTER_USE_SERVER_NAME]: createComputerUseEntry(coreBinary),
      },
    };
  }
  // 与 extractServerMap 完全同序：优先 mcp 对象，其次 mcpServers 对象，否则根对象。
  // 这里还要知道命中的包裹键，才能把新映射放回原位置（保持根键序）。
  const mcpWrapper = isPlainObject(existingRoot.mcp) ? existingRoot.mcp : undefined;
  const serversWrapper = mcpWrapper === undefined && isPlainObject(existingRoot.mcpServers)
    ? existingRoot.mcpServers
    : undefined;
  const serverMap = mcpWrapper ?? serversWrapper ?? extractServerMap(existingRoot);
  const hasCurrent = Object.prototype.hasOwnProperty.call(serverMap, COMPUTER_USE_SERVER_NAME);
  let nextServerMap: Record<string, unknown>;
  if (!hasCurrent) {
    nextServerMap = {
      ...serverMap,
      [COMPUTER_USE_SERVER_NAME]: createComputerUseEntry(coreBinary),
    };
  } else if (isManagedComputerUseEntry(serverMap[COMPUTER_USE_SERVER_NAME])) {
    const managed = serverMap[COMPUTER_USE_SERVER_NAME] as Record<string, unknown>;
    const command = managed.command as [string, string];
    nextServerMap = {
      ...serverMap,
      [COMPUTER_USE_SERVER_NAME]: {
        ...managed,
        command: [coreBinary, command[1]],
      },
    };
  } else {
    // 用户改写：原样保留
    nextServerMap = { ...serverMap };
  }
  if (mcpWrapper !== undefined) {
    return { ...existingRoot, mcp: nextServerMap };
  }
  if (serversWrapper !== undefined) {
    return { ...existingRoot, mcpServers: nextServerMap };
  }
  return nextServerMap;
}

/**
 * 解析后的 JSON 值语义相等（仅用于「内容未变不落盘」判定）。
 *
 * 只比较值：对象键序与空白差异都不影响结果（磁盘上仅换行 / 缩进不同视为未变）。
 */
export function jsonValuesEqual(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (Array.isArray(a) || Array.isArray(b)) {
    if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length) return false;
    return a.every((item, index) => jsonValuesEqual(item, b[index]));
  }
  if (isPlainObject(a) && isPlainObject(b)) {
    const aKeys = Object.keys(a);
    const bKeys = Object.keys(b);
    if (aKeys.length !== bKeys.length) return false;
    return aKeys.every(
      (key) => Object.prototype.hasOwnProperty.call(b, key) && jsonValuesEqual(a[key], b[key]),
    );
  }
  return false;
}

/** 读盘结果三态：不存在 / 读到对象 / 读不出来（读不出来绝不能当空配置） */
type McpFileRead =
  | { status: 'missing' }
  | { status: 'ok'; value: Record<string, unknown> }
  | { status: 'invalid'; error: string };

function readMcpConfigFile(mcpPath: string): McpFileRead {
  let text: string;
  try {
    text = fs.readFileSync(mcpPath, 'utf8');
  } catch (err) {
    if ((err as NodeJS.ErrnoException)?.code === 'ENOENT') return { status: 'missing' };
    return { status: 'invalid', error: `读取 ${mcpPath} 失败：${String(err)}` };
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch (err) {
    return { status: 'invalid', error: `${mcpPath} 解析失败：${String(err)}` };
  }
  if (!isPlainObject(parsed)) {
    return { status: 'invalid', error: `${mcpPath} 顶层不是对象` };
  }
  return { status: 'ok', value: parsed };
}

export interface SyncComputerUseMcpOptions {
  /** `mcp.json` 路径（宿主配置目录下的 `mcp.json`，或安装器前缀下的 `mcp.json`） */
  mcpPath: string;
  /** 本机 Core 可执行文件路径（写入 `command[0]`；相对路径按当前工作目录绝对化） */
  coreBinary: string;
  /** 平台：只有 `win32` 执行写入，其余返回 `skipped-non-windows`（测试注入） */
  platform: NodeJS.Platform;
}

/** 增量维护结果（判别联合：失败带原因，其余状态不带） */
export type SyncComputerUseMcpResult =
  | { status: 'skipped-non-windows' }
  | { status: 'created' }
  | { status: 'updated' }
  | { status: 'unchanged' }
  | { status: 'failed'; error: string };

/**
 * 对 `mcp.json` 执行一次「锁内读-改-写」的增量维护。
 *
 * - 非 Windows 直接返回 `skipped-non-windows`，不创建目录、不碰文件；
 * - 读不出 / 解析失败 / 顶层非对象：返回 `failed`，**原文件原样保留**；
 * - 解析后 JSON 值与合并结果语义相同：返回 `unchanged`，不写盘；
 * - 其余：原子落盘并返回 `created` / `updated`；
 * - 任何异常收成 `failed`（调用方记录日志、不中断安装或启动）。
 */
export function syncComputerUseMcpEntry(options: SyncComputerUseMcpOptions): SyncComputerUseMcpResult {
  const { mcpPath, platform } = options;
  if (platform !== 'win32') return { status: 'skipped-non-windows' };
  const coreBinary = path.resolve(options.coreBinary);
  const lockPath = `${mcpPath}.lock`;
  const tmpPath = `${mcpPath}.tmp`;
  try {
    fs.mkdirSync(path.dirname(mcpPath), { recursive: true });
  } catch (err) {
    return { status: 'failed', error: `创建配置目录失败：${String(err)}` };
  }
  // 跨进程锁：拿不到就放弃写入（绝不能无锁覆盖其它进程的修改）
  if (!acquireLockSync(lockPath)) {
    return { status: 'failed', error: `failed to acquire file lock: ${lockPath}` };
  }
  try {
    const read = readMcpConfigFile(mcpPath);
    if (read.status === 'invalid') {
      return {
        status: 'failed',
        error: `拒绝覆盖 mcp.json：${read.error}（文件存在但读不出来，按空配置写入会丢失用户配置）`,
      };
    }
    const existing = read.status === 'ok' ? read.value : undefined;
    const merged = mergeComputerUseServer(existing, coreBinary);
    if (existing !== undefined && jsonValuesEqual(existing, merged)) {
      // 内容未变不落盘：比较解析后的 JSON 值（仅空白差异也视为未变）
      return { status: 'unchanged' };
    }
    const text = `${JSON.stringify(merged, null, 2)}\n`;
    writeFileAtomicSync(mcpPath, text, tmpPath);
    return { status: existing === undefined ? 'created' : 'updated' };
  } catch (err) {
    return { status: 'failed', error: String(err) };
  } finally {
    releaseLockSync(lockPath);
  }
}
