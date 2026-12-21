/**
 * 远端（SSH）工作区的 git 执行器：`GitCommandRunner` 的远程实现。
 *
 * 与 `electron/sidebarDocView.ts` 的 `localGitRunner` 是同一个接口的两份实现：
 * 工作目录一律经 `buildRemoteGitCommand` / `buildRemoteGitBatchScript` 补 `-C <root>`
 * （拼接口径的唯一来源），单条命令走一次 SSH exec，批量命令合成一次往返。
 *
 * 两份调用方共用本模块，而不是各写一套：
 * - `electron/main.ts` 的变更清单取数（`sidebar:files-doc-list` 等）；
 * - `electron/ElectronUIHost.ts` 查看器变更档的远端取数（原始侧 `git show HEAD:<rel>`）。
 *
 * 刻意不 import electron：单测可直接驱动（`src/test/gitFileContent.test.ts` 用同一套
 * `GitCommandRunner` 假实现覆盖远端分支）。
 */

import type { SshClient } from '../src/host/standalone/sshClient.js';
import {
  buildRemoteGitBatchScript,
  buildRemoteGitCommand,
  buildRemoteLineCountsCommand,
  parseGitBatchOutput,
  type GitCommandRunner,
} from './sidebarDocView.js';

/**
 * 远端取数的 e2e 计数落点（`specs/defects/remote-change-list-n-plus-one-round-trips.md`
 * 的 e2e 判据：往返次数与条目数解耦）。
 *
 * 产品路径上传 `null`——计数只是测试钩子，由 `electron/main.ts` 在置了对应环境变量时
 * 提供同一个对象（用例从主进程读回来断言增量）。
 */
export interface RemoteGitOpCounts {
  run: number;
  runBatch: number;
  lineCounts: number;
  readFile: number;
  exists: number;
}

/** POSIX 路径拼接（远端路径不经宿主 `path.join`，Windows 下会变形） */
function posixJoin(a: string, b: string): string {
  return `${a.replace(/\/+$/, '')}/${b}`;
}

/**
 * 组装远端 git 执行器。
 *
 * `counts` 为 `null` 时不计数（产品默认路径）；非 null 时按原语种类累加，
 * 供 e2e 在两次取数之间做差。
 */
export function createRemoteGitRunner(
  client: SshClient,
  root: string,
  counts: RemoteGitOpCounts | null,
): GitCommandRunner {
  return {
    run: async (args) => {
      if (counts) counts.run += 1;
      const out = await client.exec(buildRemoteGitCommand(root, args));
      if (out.code === null) throw new Error('远端 git 命令超时或未给出退出码');
      return { code: out.code, stdout: out.stdout, stderr: out.stderr };
    },
    // 多条命令一次 exec：每条之间往返一次就是几百毫秒固定开销，而变更清单一次就要
    // 三条事实（specs/defects/remote-change-list-n-plus-one-round-trips.md）。
    // 脚本由纯函数生成（`buildRemoteGitBatchScript`），输出按标记还原，单条命令非零
    // 退出不影响其它段；每条命令都带 `-C <root>`（与逐条 `run` 同一份拼接，
    // specs/defects/remote-git-batch-drops-worktree-cwd.md）。
    runBatch: async (commands) => {
      if (commands.length === 0) return [];
      if (counts) counts.runBatch += 1;
      const out = await client.exec(buildRemoteGitBatchScript(root, commands));
      if (out.code === null) throw new Error('远端 git 批处理超时或未给出退出码');
      return parseGitBatchOutput(out.stdout, commands.length);
    },
    readFile: async (rel) => {
      if (counts) counts.readFile += 1;
      try {
        return (await client.readFileBuffer(posixJoin(root, rel))).toString('utf8');
      } catch {
        return null;
      }
    },
    // 行数留在远端数：逐文件 readFile 会把整份文件经 SFTP 拉回宿主只为数行数。
    // 脚本与 `sh -c` 的 `$0` 占位由 `buildRemoteLineCountsCommand` 唯一一份给出
    //（`specs/defects/remote-line-counts-shifts-cwd-into-first-path.md`）。
    lineCounts: async (rels) => {
      const lineCounts = new Map<string, number | null>();
      if (rels.length === 0) return lineCounts;
      if (counts) counts.lineCounts += 1;
      const out = await client.exec(buildRemoteLineCountsCommand(root, rels));
      if (out.code !== 0) {
        throw new Error(`远端计行失败: ${out.stderr.trim() || `退出码 ${out.code}`}`);
      }
      for (const line of out.stdout.split('\n')) {
        if (line.length === 0) continue;
        const tab = line.indexOf('\t');
        if (tab <= 0) continue;
        const token = line.slice(0, tab);
        const rel = line.slice(tab + 1);
        // `-` = 二进制（脚本的 NUL 嗅探），没有行数事实
        if (token === '-') {
          lineCounts.set(rel, null);
          continue;
        }
        const value = Number.parseInt(token, 10);
        if (!Number.isFinite(value)) continue;
        lineCounts.set(rel, value);
      }
      return lineCounts;
    },
    exists: async (rel) => {
      if (counts) counts.exists += 1;
      try {
        return (await client.stat(posixJoin(root, rel))).exists;
      } catch {
        return false;
      }
    },
  };
}
