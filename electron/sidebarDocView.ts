/**
 * 文档视图的数据逻辑（specs/030 FR-003 / FR-004）。
 *
 * 解析与组装是纯函数；git 命令执行器抽成接口（本地实现 `localGitRunner` 在此，
 * 远程实现由 `electron/main.ts` 用 SSH exec 组装），可在单测里直接驱动
 * （`src/test/sidebarDocView.test.ts` 假 runner + `sidebarDocViewGit.test.ts` 真实
 * 临时 git 仓）。排序复用 `sidebarFiles.ts` 的唯一一份比较器。
 */

import { execFile } from 'child_process';
import * as fsp from 'fs/promises';
import * as path from 'path';
import { bytesLookBinary } from './fileOpen.js';
import { sortSidebarEntries } from './sidebarFiles.js';

/**
 * 变更条目的状态字母（specs/055 FR-001）。
 *
 * 只有三个值：`A` 新增（该路径在 HEAD 里没有版本）、`M` 修改（含已暂存）、`R` 重命名。
 * 已删除的条目不进清单，因此没有 `D`——清单列的是「工作区里现在有什么值得看」。
 */
type ChangeStatus = 'A' | 'M' | 'R';

/**
 * 文档视图条目：path 是工作区根相对路径（'/' 分隔）；行数仅 git 口径且非二进制条目有值
 * （记录口径 / 二进制条目为 null——git 不提供二进制文件的行数）。
 *
 * `status` / `oldPath` 是 git 事实（specs/055 FR-002）：记录口径没有这个事实，两者都是
 * `null`（不是可选成员，避免「字段缺省」与「没有状态」两种语义混在一处）。
 */
export interface DocEntry {
  path: string;
  plus: number | null;
  minus: number | null;
  status: ChangeStatus | null;
  /** 仅 `status === 'R'` 有值：重命名前的旧路径（工作区相对） */
  oldPath: string | null;
}

export type DocListResult =
  | { ok: true; mode: 'git' | 'record'; entries: DocEntry[] }
  | { ok: false; error: string };

/** git 子命令执行器（args 不含 `git` 与 `-C root`，由实现补齐）。spawn 失败 / 超时抛错 */
export interface GitCommandRunner {
  run(args: string[]): Promise<{ code: number; stdout: string; stderr: string }>;
  /**
   * 多条 git 命令**一次往返**执行，结果按入参顺序返回。
   *
   * 远程（SSH）工作区上每 `run` 一次就是一次网络往返：变更清单的三条事实
   * （HEAD / diff / 未跟踪）各自往返一次，条目一多这段固定开销就压在用户眼前
   * （`specs/defects/remote-change-list-n-plus-one-round-trips.md`）。本地实现逐条
   * spawn（本地无往返成本，且不经 shell）。
   *
   * 单条命令失败（非零退出 / 超时）**不**让整批抛错：退出码与 stderr 原样回给调用方，
   * 由它按既有判别值分流（例如无 HEAD 的仓 `rev-parse HEAD` 必然非零）。
   */
  runBatch(commands: string[][]): Promise<Array<{ code: number; stdout: string; stderr: string }>>;
  /** 读工作区内相对路径的文本内容；读不到返回 null */
  readFile(rel: string): Promise<string | null>;
  /**
   * 多条相对路径的行数，**一次往返**取回（未跟踪文件按全文计新增用）。
   *
   * 远程实现让内容留在远端机器上数行数，只回传"路径 → 行数"；逐文件 `readFile`
   * 会把整份文件内容经 SFTP 拉回宿主只为数行数。二进制条目的值为 `null`（没有行数
   * 事实，界面留空）；读不到的路径不进结果，调用方按 0 行处理（与 `readFile` 返回
   * `null` 同口径）。
   */
  lineCounts(rels: readonly string[]): Promise<Map<string, number | null>>;
  /** 存在性检查（记录口径过滤已删除用） */
  exists(rel: string): Promise<boolean>;
}

/** 本地工作区的 git 执行器：spawn `git -C <root>`，不经 shell（args 数组直传，无注入面） */
export function localGitRunner(root: string): GitCommandRunner {
  const run = (args: string[]): Promise<{ code: number; stdout: string; stderr: string }> =>
    new Promise((resolve, reject) => {
      execFile(
        'git',
        ['-C', root, ...args],
        { windowsHide: true, maxBuffer: 16 * 1024 * 1024, timeout: 30_000 },
        (err, stdout, stderr) => {
          const exitCode = (err as null | { code?: number })?.code;
          if (err && typeof exitCode !== 'number') {
            reject(err instanceof Error ? err : new Error(String(err)));
            return;
          }
          resolve({ code: exitCode ?? 0, stdout: String(stdout), stderr: String(stderr) });
        },
      );
    });
  return {
    run,
    // 本地没有往返成本：逐条跑比拼一段 shell 更简单，也避免把参数交给 shell 解析。
    runBatch: async (commands) => {
      const results: Array<{ code: number; stdout: string; stderr: string }> = [];
      for (const args of commands) results.push(await run(args));
      return results;
    },
    readFile: async (rel) => {
      try {
        return await fsp.readFile(path.join(root, rel), 'utf8');
      } catch {
        return null;
      }
    },
    lineCounts: async (rels) => {
      const counts = new Map<string, number | null>();
      for (const rel of rels) {
        try {
          const bytes = await fsp.readFile(path.join(root, rel));
          counts.set(
            rel,
            await bytesLookBinary(bytes.subarray(0, 8192))
              ? null
              : countLines(bytes.toString('utf8')),
          );
        } catch {
          // 读不到＝不计数：调用方按 0 行处理（与 readFile 返回 null 同口径）
        }
      }
      return counts;
    },
    exists: async (rel) => {
      try {
        await fsp.stat(path.join(root, rel));
        return true;
      } catch {
        return false;
      }
    },
  };
}

/** git 探测：`yes`（在仓内）/ `no`（不在仓内，分流到记录口径）/ 失败（显式错误） */
export type GitProbe = 'yes' | 'no' | { error: string };

export async function probeGitWorkspace(runner: GitCommandRunner): Promise<GitProbe> {
  let out: { code: number; stdout: string; stderr: string };
  try {
    out = await runner.run(['rev-parse', '--is-inside-work-tree']);
  } catch (err) {
    return { error: `git 执行失败: ${err instanceof Error ? err.message : String(err)}` };
  }
  if (out.code === 0 && out.stdout.trim() === 'true') return 'yes';
  if (out.code !== 0 && /not a git repository/i.test(out.stderr)) return 'no';
  return { error: `git 探测失败（code ${out.code}）: ${out.stderr.trim()}` };
}

/**
 * 解开 git 的 C 风格引号路径（`core.quotepath` 的输出格式）。
 *
 * git 对含 `"` / `\` / 制表符 / 换行等字符的路径**总是**用双引号包裹并逐字符转义
 * （`"a\"b.md"`、`"tab\tname.md"`）；`-c core.quotepath=false` 只关掉非 ASCII 的
 * 八进制转义，关不掉这条规则。不解开的话，回查存在性必然失败，条目被当成已删除过滤掉
 * ——这类文件在文档视图里整条消失（specs/defects/sidebar-doc-view-quoted-git-paths.md）。
 *
 * 三位八进制 `\nnn` 是**原始字节**（git 对控制字符用它，非 ASCII 在 quotepath 打开时
 * 也是逐字节转义），因此连续的八进制转义要按 UTF-8 解码，不能逐个 `fromCharCode`
 * ——那样 `\303\274` 会变成两个 latin-1 字符而不是 `ü`。
 *
 * 未加引号的路径原样返回（含 `old => new` 这类重命名写法，由调用方后续归一）。
 *
 * **不 trim**：文件名允许首尾空格（` lead.md` / `trail.md `），git 对这类名字既不
 * 加引号也不转义——按行读到的原文就是文件名，trim 会把它们变成不存在的路径而整条丢
 * （specs/defects/sidebar-doc-view-quoted-git-paths.md）。行尾的 `\r` 由调用方按
 * 行切分时处理。
 */
export function unquoteGitPath(raw: string): string {
  const text = raw.endsWith('\r') ? raw.slice(0, -1) : raw;
  if (text.length < 2 || !text.startsWith('"') || !text.endsWith('"')) {
    return text;
  }
  const body = text.slice(1, -1);
  const pieces: string[] = [];
  /** 待解码的连续八进制字节（UTF-8 序列可能跨多个转义） */
  let bytes: number[] = [];
  const flushBytes = (): void => {
    if (bytes.length === 0) return;
    pieces.push(Buffer.from(bytes).toString('utf8'));
    bytes = [];
  };
  for (let i = 0; i < body.length; i += 1) {
    const ch = body[i];
    if (ch !== '\\') {
      flushBytes();
      pieces.push(ch);
      continue;
    }
    const next = body[i + 1];
    if (next === undefined) {
      flushBytes();
      pieces.push('\\');
      break;
    }
    i += 1;
    const octal = /^[0-7]{3}/.exec(body.slice(i));
    if (octal) {
      bytes.push(Number.parseInt(octal[0], 8));
      i += 2;
      continue;
    }
    flushBytes();
    switch (next) {
      case 'a': pieces.push('\x07'); break;
      case 'b': pieces.push('\b'); break;
      case 'f': pieces.push('\f'); break;
      case 'n': pieces.push('\n'); break;
      case 'r': pieces.push('\r'); break;
      case 't': pieces.push('\t'); break;
      case 'v': pieces.push('\v'); break;
      case '"': pieces.push('"'); break;
      case '\\': pieces.push('\\'); break;
      // 认不出的转义按字面保留（不吞字符）
      default: pieces.push(`\\${next}`);
    }
  }
  flushBytes();
  return pieces.join('');
}

/** 重命名路径形态归一到新名：`old => new` 取 new；目录重命名 `a/{o => n}b` 取 `a/nb` */
export function normalizeRenamedPath(raw: string): string | null {
  return splitRenamedPath(raw)?.newPath ?? null;
}

/**
 * 重命名路径形态拆成前后两侧：`old => new` / `a/{o => n}b` 各给完整的前后路径。
 *
 * 单侧路径也认（返回 `oldPath: null`）：`--numstat` 把「带改动的重命名」写成单侧新名
 * 的场合与 `--name-status` 对齐时用得到。空串拒绝（`null`）。
 */
export function splitRenamedPath(raw: string): { oldPath: string | null; newPath: string } | null {
  const cleaned = unquoteGitPath(raw);
  const brace = /^(.*?)\{(.*?) => (.*?)\}(.*)$/.exec(cleaned);
  if (brace) {
    const [, prefix = '', before = '', after = '', suffix = ''] = brace;
    const newPath = `${prefix}${after}${suffix}`;
    return newPath.length > 0 ? { oldPath: `${prefix}${before}${suffix}`, newPath } : null;
  }
  const whole = /^(.*) => (.*)$/.exec(cleaned);
  if (whole) {
    const [, before = '', after = ''] = whole;
    return after.length > 0 ? { oldPath: before, newPath: after } : null;
  }
  return cleaned.length > 0 ? { oldPath: null, newPath: cleaned } : null;
}

/**
 * `git diff --numstat -M` 的一行（状态还没判，由 `collectGitEntries` 与 `--name-status` 合并）。
 *
 * `parseNumstat` 不再自己剔除 `0/0`：`-M` 下纯重命名与仅位置变更都呈现为 `0 0`，
 * 而纯重命名要作为 `R` 行显示（specs/055 FR-003）——「该不该丢」取决于 name-status 给
 * 的是不是 `R`，只看 numstat 分不出来。
 */
export interface NumstatEntry {
  path: string;
  /** 二进制条目为 `null`：git 的 `--numstat` 对二进制输出 `-`，没有行数事实 */
  plus: number | null;
  minus: number | null;
  /** 重命名行的旧路径（numstat 的 `old => new` 形态自带）；非重命名行为 `null` */
  oldPath: string | null;
}

/**
 * 解析 `git diff --numstat -M` 输出（制表符分隔 `add<TAB>del<TAB>path`）。
 *
 * 二进制行（`-`）不跳过：条目仍要进变更清单，只是行数为 `null`（界面留空）。
 */
export function parseNumstat(text: string): NumstatEntry[] {
  const entries: NumstatEntry[] = [];
  for (const line of text.split('\n')) {
    // 只跳空行：路径可以首尾是空格，不能整行 trim
    if (line.length === 0) continue;
    const parts = line.split('\t');
    if (parts.length < 3) continue;
    const [addText, delText, ...restPath] = parts;
    const rawPath = restPath.join('\t');
    const binary = addText === '-' || delText === '-';
    let plus: number | null = null;
    let minus: number | null = null;
    if (!binary) {
      plus = Number(addText);
      minus = Number(delText);
      if (!Number.isFinite(plus) || !Number.isFinite(minus)) continue;
    }
    const split = splitRenamedPath(rawPath);
    if (split === null) continue;
    entries.push({ path: split.newPath, plus, minus, oldPath: split.oldPath });
  }
  return entries;
}

/**
 * `git diff --name-status -z -M` 的一条（specs/055 FR-002 的状态事实）。
 *
 * 输出形态：`<状态>\0<新路径>\0`，重命名 / 复制两条路径：`R<score>\0<旧路径>\0<新路径>\0`。
 * 只认 `A` / `M` / `R`：`D` 由 `--diff-filter=d` 事先剔掉，`C`（复制）与其它状态不出现在
 * 这份清单里（复制按「新增」处理更贴近用户认知，故把 `C` 归 `A`）。
 */
export interface NameStatusEntry {
  path: string;
  status: ChangeStatus;
  oldPath: string | null;
}

/** 解析 `git diff --name-status -z` 输出 */
export function parseNameStatus(text: string): NameStatusEntry[] {
  const entries: NameStatusEntry[] = [];
  const parts = text.split('\0');
  let index = 0;
  while (index < parts.length) {
    const rawStatus = (parts[index] ?? '').replace(/\r$/, '');
    index += 1;
    if (rawStatus.length === 0) continue;
    const letter = rawStatus[0];
    if (letter === 'R' || letter === 'C') {
      const oldPath = parts[index] ?? '';
      const newPath = parts[index + 1] ?? '';
      index += 2;
      if (newPath.length === 0) continue;
      entries.push({
        path: newPath,
        status: letter === 'C' ? 'A' : 'R',
        oldPath: oldPath.length > 0 ? oldPath : null,
      });
      continue;
    }
    const path = parts[index] ?? '';
    index += 1;
    if (path.length === 0) continue;
    if (letter === 'A') entries.push({ path, status: 'A', oldPath: null });
    else if (letter === 'M' || letter === 'T') entries.push({ path, status: 'M', oldPath: null });
    // 其它状态（`D` / `U` 等）不进清单：清单只列「现在有什么值得看」
  }
  return entries;
}


/** 解析 `git ls-files` 输出：每行一个路径（C 风格引号按 git 的转义还原）。
 *
 * 只跳**空行**：文件名可以首尾是空格，不能 trim（见 `unquoteGitPath`）。 */
export function parseLsFiles(text: string): string[] {
  return text
    .split('\n')
    .map((line) => (line.endsWith('\r') ? line.slice(0, -1) : line))
    .filter((line) => line.length > 0)
    .map((line) => unquoteGitPath(line));
}

/** 计行（git 口径）：末尾换行不另计一行；空文件 0 行 */
export function countLines(text: string): number {
  if (text === '') return 0;
  return text.endsWith('\n') ? text.split('\n').length - 1 : text.split('\n').length;
}

/**
 * 所有只读取数共用的 git 前缀参数（本地 / 远程同一份）。
 *
 * - `--no-optional-locks` 与 `core.untrackedCache=false` / `core.fsmonitor=false`：
 *   取数时 git 在 stat 信息陈旧的情况下会重写 `.git/index`，而变更视图自己正挂着
 *   `.git` 哨兵（`electron/sidebarDocWatch.ts`），写一次就触发一轮全量重扫。这三个开关
 *   关掉 git 的自动索引维护。
 * - `core.quotepath=false`：非 ASCII 路径不解成八进制转义（含引号的路径仍走 C 风格
 *   引号，由 `unquoteGitPath` 还原）。
 */
export const GIT_COMMON_ARGS: readonly string[] = [
  '--no-optional-locks',
  '-c', 'core.quotepath=false',
  '-c', 'core.untrackedCache=false',
  '-c', 'core.fsmonitor=false',
];

/** 剥掉 `GIT_COMMON_ARGS` 前缀后的其余参数（子命令 + 它自己的参数） */
export function gitTail(args: readonly string[]): string[] {
  const matches = GIT_COMMON_ARGS.every((token, index) => args[index] === token);
  return matches ? args.slice(GIT_COMMON_ARGS.length) : [...args];
}

/**
 * 变更清单取数的五条 git 事实，按**固定顺序**拼进一次性批处理。
 *
 * 顺序即契约：`collectGitEntries` 按序号取值。集中在这里而不是散在调用点，是因为
 * 「一次往返」的收益全靠这几条同批发出，任何一条单独 `run` 就退回旧形态
 * （`specs/defects/remote-change-list-n-plus-one-round-trips.md`）。
 */
function buildChangeCommands(scope: ChangeScope): string[][] {
  const pathspec = pathspecFor(scope);
  return [
    // 0：有没有 HEAD（无 HEAD 的新仓走索引全文计新增）
    [...GIT_COMMON_ARGS, 'rev-parse', '--verify', '-q', 'HEAD'],
    // 1：与 HEAD 的差异。`--diff-filter=d` 让 git 自己剔掉删除（此前是取数后逐条 stat），
    //    `--relative` 保证工作区是仓库子目录时输出的仍是工作区相对路径——否则这些路径
    //    回查不到、整条消失（`specs/defects/remote-change-list-n-plus-one-round-trips.md`）。
    [
      ...GIT_COMMON_ARGS,
      'diff', '--numstat', '-M', '--relative', '--diff-filter=d', 'HEAD', '--', ...pathspec,
    ],
    // 2：索引内容（只有无 HEAD 的新仓用得上，按全文计新增）
    [...GIT_COMMON_ARGS, 'ls-files', '--', ...pathspec],
    // 3：未跟踪文件（遵循 .gitignore）；行数由 `lineCounts` 另一次批量取回
    [...GIT_COMMON_ARGS, 'ls-files', '--others', '--exclude-standard', '--', ...pathspec],
    // 4：状态事实（specs/055 FR-002）：`A` / `M` / `R` 与重命名的旧路径。行数分不出这三态，
    //    所以与 numstat 同一批取回——批处理仍是**一次**往返，远程往返次数不变。
    [
      ...GIT_COMMON_ARGS,
      'diff', '--name-status', '-z', '-M', '--relative', '--diff-filter=d', 'HEAD', '--', ...pathspec,
    ],
  ];
}

/** 批处理输出里每条命令的段标记（`parseGitBatchOutput` 与脚本共用的唯一定义处） */
const BATCH_MARK = '__GIT_BATCH_';

/** 单引号转义：`'` → `'\''`（参数原样到达 git，不被 shell 展开或拆开） */
function shQuote(value: string): string {
  return `'${value.replace(/'/g, `'\\''`)}'`;
}

/**
 * 给一条 git 子命令补上工作目录：`-C <root>`。
 *
 * 逐条 `run` 与批量 `runBatch` 的**唯一**工作目录来源。两份各自拼接时漏掉一处就会
 * 在远端登录目录跑 git（`fatal: not a git repository`），而本地实现因为 spawn 带
 * `-C` 不会暴露——缺陷只在远程可见
 * （`specs/defects/remote-git-batch-drops-worktree-cwd.md`）。
 */
function withWorktreeCwd(root: string, args: readonly string[]): string[] {
  return ['-C', root, ...args];
}

/** 远端单条 git 命令的 shell 片段（`git -C <root> <args…>`，参数逐个单引号转义） */
export function buildRemoteGitCommand(root: string, args: readonly string[]): string {
  return `git ${withWorktreeCwd(root, args).map(shQuote).join(' ')}`;
}

/**
 * 远端批量 git 命令的批处理脚本：每条命令都经 `withWorktreeCwd` 补 `-C <root>`。
 *
 * 与 `buildRemoteGitCommand` 同一份工作目录拼接——批处理少一次 `-C` 就是「远程变更
 * 清单整条失败」这个级别的事故（见 `withWorktreeCwd` 注释）。
 */
export function buildRemoteGitBatchScript(root: string, commands: readonly string[][]): string {
  return buildGitBatchScript(commands.map((args) => withWorktreeCwd(root, args)));
}

/**
 * 远端批量计行的脚本正文（`lineCounts` 的远端实现用）。
 *
 * 前 8KB 含 NUL 字节判为二进制，输出 `-`（与宿主 `bytesLookBinary` 的 NUL 判据同向）：
 * 二进制条目没有行数事实，界面留空。其余文件 `grep -a -c ''` 与宿主 `countLines` 同口径：
 * 末行无换行不另计、空文件 0 行、CRLF 按行。读不到的路径按 0 行（与 `readFile` 返回 null
 * 同口径）。
 */
const LINE_COUNT_SCRIPT = [
  'cd "$1" || exit 1',
  'shift',
  'for rel in "$@"; do',
  '  if [ -f "$rel" ]; then',
  '    size=$(dd if="$rel" bs=8192 count=1 2>/dev/null | wc -c | tr -d \' \')',
  '    stripped=$(dd if="$rel" bs=8192 count=1 2>/dev/null | tr -d \'\\000\' | wc -c | tr -d \' \')',
  '    if [ "$stripped" -lt "$size" ]; then',
  '      printf \'%s\\t%s\\n\' \'-\' "$rel"',
  '      continue',
  '    fi',
  '    n=$(grep -a -c \'\' -- "$rel" 2>/dev/null); [ -z "$n" ] && n=0',
  '  else',
  '    n=0',
  '  fi',
  '  printf \'%s\\t%s\\n\' "$n" "$rel"',
  'done',
].join('\n');

/**
 * 远端批量计行的完整 shell 命令：`sh -c <脚本> sh <root> <rels…>`。
 *
 * `sh -c` 之后的**第一个**参数是脚本的 `$0`，必须显式占位（这里给 `sh`）：少了它，
 * 工作区根会被吃成 `$0`，脚本里 `cd "$1"` 就跳到第一个相对路径上——任何带未跟踪文件
 * 的远程取数都以「远端计行失败」告终
 * （`specs/defects/remote-line-counts-shifts-cwd-into-first-path.md`）。
 * 相对路径逐个单引号转义后位置传参（不经 shell 展开）。
 */
export function buildRemoteLineCountsCommand(root: string, rels: readonly string[]): string {
  return `sh -c ${shQuote(LINE_COUNT_SCRIPT)} ${shQuote('sh')} ${shQuote(root)}`
    + (rels.length > 0 ? ` ${rels.map(shQuote).join(' ')}` : '');
}

/**
 * 把 N 条 git 命令拼成一段 POSIX sh 脚本，供远程一次 exec 执行。
 *
 * 每条命令的输出按标记分段：`BEGIN_i` → stdout → `CODE_i<退出码>` → `ERR_i` → stderr
 * → `ERREND_i`。分开标 stdout / stderr 的边界，是因为命令可能只写其中一个（无 HEAD 的
 * `rev-parse` 只有退出码、没有 stderr），靠"行数"推断边界必然错位。
 *
 * 参数逐个单引号转义（`'` → `'\''`）：pathspec 里的 `*.md` 必须原样到达 git，不能被
 * shell 展开。单条命令的退出码用 `$?` 单独记录——`set -e` 会让首个非零退出直接中断，
 * 那正是「无 HEAD 的新仓」这条正常路径。
 *
 * 脚本整体退出码恒为 0：判定交给每条命令自己的 `CODE_i` 段，与逐条 `run` 的语义一致。
 */
export function buildGitBatchScript(commands: readonly string[][]): string {
  const lines: string[] = [];
  commands.forEach((args, index) => {
    lines.push(`printf '%s\\n' "${BATCH_MARK}BEGIN_${index}__"`);
    lines.push(`git ${args.map(shQuote).join(' ')} 2>"$tmpdir/err${index}"`);
    lines.push(`printf '%s%s\\n' "${BATCH_MARK}CODE_${index}__" "$?"`);
    lines.push(`printf '%s\\n' "${BATCH_MARK}ERR_${index}__"`);
    lines.push(`cat "$tmpdir/err${index}"`);
    // 不额外补前导换行：stderr 自带尾换行时边界就落在 ERREND 之前，空 stderr 时
    // ERREND 紧接 ERR 标志行——两种情况都不产生伪造的空行。
    lines.push(`printf '%s\\n' "${BATCH_MARK}ERREND_${index}__"`);
  });
  // 临时目录只用来暂存各条命令的 stderr：stdout 必须直接进管道，否则大输出会被
  // 「先攒全量再打印」拖成内存与延迟双高。
  return [
    'tmpdir=$(mktemp -d) || exit 1',
    'trap \'rm -rf "$tmpdir"\' EXIT',
    ...lines,
  ].join('\n');
}

/** 一条批处理命令的结果（与逐条 `run` 的回包同形） */
export interface GitBatchReply {
  code: number;
  stdout: string;
  stderr: string;
}

/**
 * 还原 `buildGitBatchScript` 的输出：按标记切出每条命令的 `code` / `stdout` / `stderr`。
 *
 * 每个段在输出里的形态固定为（`printf '%s\n'` 只补一个换行）：
 *
 * ```
 * __GIT_BATCH_BEGIN_i__
 * <stdout 原文>
 * __GIT_BATCH_CODE_i__<退出码>
 * __GIT_BATCH_ERR_i__
 * <stderr 原文>
 * __GIT_BATCH_ERREND_i__
 * ```
 *
 * 段数对不上就抛错——错位还原会把 A 命令的输出当成 B 命令的，界面表现为「变更清单
 * 莫名空/莫名多」，比直接报错难查得多。
 */
export function parseGitBatchOutput(stdout: string, commandCount: number): GitBatchReply[] {
  const markerOf = (kind: string, index: number): string => `${BATCH_MARK}${kind}_${index}__`;
  /**
   * 标志行**之后**的位置（跳过标志自身与它的尾换行）。
   *
   * 不把前导 `\n` 写进标记里找：每个标志行都由 `printf '%s\n'` 单独打印，末尾必然
   * 跟着一个换行；用「裸标记 + 消费尾换行」一套规则，第一段（输出开头、无前导换行）
   * 与后续段（前面是上一段的尾换行）才一致。
   */
  const afterMarker = (kind: string, index: number): number => {
    const at = stdout.indexOf(markerOf(kind, index));
    if (at < 0) return -1;
    const end = at + markerOf(kind, index).length;
    return stdout[end] === '\n' ? end + 1 : end;
  };
  const replies: GitBatchReply[] = [];
  for (let index = 0; index < commandCount; index += 1) {
    const bodyStart = afterMarker('BEGIN', index);
    const codeAt = stdout.indexOf(markerOf('CODE', index));
    const errMarkerAt = stdout.indexOf(markerOf('ERR', index));
    const errBodyStart = afterMarker('ERR', index);
    const errEndAt = stdout.indexOf(markerOf('ERREND', index));
    if (bodyStart < 0 || codeAt < 0 || errMarkerAt < 0 || errBodyStart < 0 || errEndAt < 0
      || !(bodyStart <= codeAt && codeAt < errMarkerAt && errBodyStart <= errEndAt)) {
      throw new Error(`git 批处理输出缺第 ${index} 段（期望 ${commandCount} 段）`);
    }
    // stdout 正文：BEGIN 标志行之后到 CODE 标志行之前。CODE 标志行由一个 `\n` 起头，
    // 它属于**分隔**而不是 git 的输出（git 自己的尾换行已经在内容里），因此只剥这一个。
    const bodyEnd = codeAt > 0 && stdout[codeAt - 1] === '\n' ? codeAt - 1 : codeAt;
    const body = bodyEnd > bodyStart ? `${stdout.slice(bodyStart, bodyEnd)}\n` : '';
    const exitEnd = (() => {
      const lineEnd = stdout.indexOf('\n', codeAt);
      return lineEnd < 0 ? stdout.length : lineEnd;
    })();
    const exitText = stdout.slice(codeAt + markerOf('CODE', index).length, exitEnd);
    // stderr 正文：ERR 标志行之后到 ERREND 标志行之前（同样只剥分隔用的那一个换行）
    const errEnd = errEndAt > 0 && stdout[errEndAt - 1] === '\n' ? errEndAt - 1 : errEndAt;
    const stderr = errEnd > errBodyStart ? `${stdout.slice(errBodyStart, errEnd)}\n` : '';
    replies.push({
      code: Number.parseInt(exitText.trim(), 10),
      stdout: body,
      stderr,
    });
  }
  return replies;
}

/**
 * 变更清单的取数范围（specs/041 FR-002）：`doc` 只看 Markdown（文档视图的既有口径），
 * `all` 不限定类型（「全部变更」视图）。两者的差别只有 pathspec，解析与过滤完全同一份。
 */
export type ChangeScope = 'doc' | 'all';

/**
 * pathspec 的**唯一定义处**（specs/041 FR-002「不复制第二份解析」）。
 *
 * git 的 `--` 之后为空表示「全匹配」，因此 `all` 返回空数组而不是省略 `--`——
 * 三个调用点都保留 `--`，把「限定范围」这件事收在这一个函数里。
 */
export function pathspecFor(scope: ChangeScope): string[] {
  return scope === 'doc' ? ['*.md', '*.markdown'] : [];
}

/**
 * git 口径取数：与 HEAD 比较（含已暂存与未暂存）+ 未跟踪全文计行。
 *
 * 只读与往返：五条 git 事实（HEAD / numstat / 索引 / 未跟踪 / name-status）合成**一次**
 * `runBatch`，未跟踪文件的行数由**一次** `lineCounts` 取回，已删除由 git 的
 * `--diff-filter=d` 自己剔掉——于是远程工作区上这次取数的网络往返与条目数无关（此前是
 * 每个条目一次 SFTP）。见 `specs/defects/remote-change-list-n-plus-one-round-trips.md`。
 *
 * 状态合并（specs/055 FR-002）：numstat 只给行数，`A` / `M` / `R` 与重命名的旧路径来自
 * name-status，两者按**新路径**对齐。纯重命名（numstat `0 0`）在 name-status 里是 `R`，
 * 因此保留成 `R` 行；二进制条目（numstat `-`）保留为行数 `null` 的条目（界面留空行数），
 * 状态同样来自 name-status；`0 0` 且不是 `R`（仅文件模式变更）仍不出现。
 */
export async function collectGitEntries(
  runner: GitCommandRunner,
  scope: ChangeScope = 'doc',
): Promise<DocListResult> {
  const pathspec = pathspecFor(scope);
  const commands = buildChangeCommands(scope);
  let replies: Array<{ code: number; stdout: string; stderr: string }>;
  try {
    replies = await runner.runBatch(commands);
  } catch (err) {
    return { ok: false, error: `git 执行失败: ${err instanceof Error ? err.message : String(err)}` };
  }
  if (replies.length !== commands.length) {
    return { ok: false, error: `git 批处理回包缺段（期望 ${commands.length} 段，收到 ${replies.length} 段）` };
  }
  const [head, numstat, indexed, untracked, nameStatus] = replies as [
    { code: number; stdout: string; stderr: string },
    { code: number; stdout: string; stderr: string },
    { code: number; stdout: string; stderr: string },
    { code: number; stdout: string; stderr: string },
    { code: number; stdout: string; stderr: string },
  ];
  // 无 HEAD 的新仓：索引里的全部按新增计全文行数（相对空树）
  const hasHead = head.code === 0;

  const map = new Map<string, DocEntry>();
  /** 需要靠批量计行补行数的路径（未跟踪 + 无 HEAD 时的已暂存） */
  const pendingLineCounts: string[] = [];
  if (hasHead) {
    if (numstat.code !== 0) {
      return { ok: false, error: `git diff 失败: ${numstat.stderr.trim()}` };
    }
    if (nameStatus.code !== 0) {
      return { ok: false, error: `git diff --name-status 失败: ${nameStatus.stderr.trim()}` };
    }
    const statusByPath = new Map(parseNameStatus(nameStatus.stdout).map((e) => [e.path, e]));
    for (const entry of parseNumstat(numstat.stdout)) {
      // 两条事实同一批、同一 pathspec、同一 `-M` 取回，条目集必然一致。缺状态说明
      // 输出解析出现了真正的分歧——如实报错，不按行数猜一个字母（铁律：不过度 fallback，
      // 也不从派生数据反推事实）。
      const status = statusByPath.get(entry.path);
      if (status === undefined) {
        return { ok: false, error: `git 状态事实缺条目：${entry.path}` };
      }
      // 仅文件模式变更（numstat `0 0`、name-status `M`）：既不是内容改动也不是重命名，不列。
      // 二进制条目是 `null`（不是 0），因此照常进清单
      if (entry.plus === 0 && entry.minus === 0 && status.status !== 'R') continue;
      map.set(entry.path, {
        path: entry.path,
        plus: entry.plus,
        minus: entry.minus,
        status: status.status,
        oldPath: status.status === 'R' ? (status.oldPath ?? entry.oldPath) : null,
      });
    }
  } else {
    if (indexed.code !== 0) {
      return { ok: false, error: `git ls-files 失败: ${indexed.stderr.trim()}` };
    }
    for (const rel of parseLsFiles(indexed.stdout)) {
      map.set(rel, { path: rel, plus: 0, minus: 0, status: 'A', oldPath: null });
      pendingLineCounts.push(rel);
    }
  }

  if (untracked.code !== 0) {
    return { ok: false, error: `git ls-files --others 失败: ${untracked.stderr.trim()}` };
  }
  for (const rel of parseLsFiles(untracked.stdout)) {
    if (map.has(rel)) continue;
    map.set(rel, { path: rel, plus: 0, minus: 0, status: 'A', oldPath: null });
    pendingLineCounts.push(rel);
  }

  // 未跟踪 / 无 HEAD 的条目按**全文行数**计新增：内容留在目标机器上数，一次取回全部行数。
  // 二进制条目（值为 `null`）没有行数事实，行数为 null（界面留空）。
  if (pendingLineCounts.length > 0) {
    const counts = await runner.lineCounts(pendingLineCounts);
    for (const rel of pendingLineCounts) {
      const entry = map.get(rel);
      if (!entry) continue;
      if (!counts.has(rel)) {
        map.set(rel, { ...entry, plus: 0 });
        continue;
      }
      const lines = counts.get(rel) ?? null;
      map.set(rel, lines === null
        ? { ...entry, plus: null, minus: null }
        : { ...entry, plus: lines });
    }
  }

  const entries = [...map.values()];
  entries.sort((a, b) => a.path.localeCompare(b.path));
  return { ok: true, mode: 'git', entries };
}

/** 记录口径取数：`modifiedDocs` 里的现存文件（不显示行数，没有状态事实），已删除的过滤 */
export async function collectRecordEntries(
  paths: readonly string[],
  exists: (rel: string) => Promise<boolean>,
): Promise<DocEntry[]> {
  const entries: DocEntry[] = [];
  for (const rel of paths) {
    if (await exists(rel)) entries.push({ path: rel, plus: null, minus: null, status: null, oldPath: null });
  }
  entries.sort((a, b) => a.path.localeCompare(b.path));
  return entries;
}

/** 文档视图的渲染行（主进程铺平：目录在前、层级深度已算好，渲染层直接映射） */
export interface DocRow {
  name: string;
  /** 相对路径（'/' 分隔） */
  rel: string;
  kind: 'directory' | 'file';
  depth: number;
  /** 仅文件且 git 口径有值 */
  plus: number | null;
  minus: number | null;
  /** 状态字母（specs/055 FR-001）：仅 git 口径的文件行有值，目录 / 记录口径为 null */
  status: ChangeStatus | null;
  /** 重命名前的旧路径（仅 `status === 'R'`） */
  oldPath: string | null;
}

/**
 * 扁平条目 → 渲染行：只保留命中文档的路径分支，**全部层级默认展开**（行序即完整
 * 展开序）；目录在前、同类按名称排序（复用 `sortSidebarEntries` 唯一一份比较器）。
 */
export function buildDocRows(entries: readonly DocEntry[]): DocRow[] {
  const dirsByPath = new Map<string, Set<string>>();
  const filesByPath = new Map<string, Array<{ name: string; entry: DocEntry }>>();
  for (const entry of entries) {
    const parts = entry.path.split('/');
    const name = parts.pop();
    if (name === undefined || name.length === 0) continue;
    let dir = '';
    for (const part of parts) {
      const parent = dir;
      dir = dir === '' ? part : `${dir}/${part}`;
      if (!dirsByPath.has(parent)) dirsByPath.set(parent, new Set());
      dirsByPath.get(parent)!.add(part);
    }
    if (!filesByPath.has(dir)) filesByPath.set(dir, []);
    filesByPath.get(dir)!.push({ name, entry });
  }

  const rows: DocRow[] = [];
  const walk = (dir: string, depth: number): void => {
    const childDirs = [...(dirsByPath.get(dir) ?? [])];
    const childFiles = filesByPath.get(dir) ?? [];
    const sorted = sortSidebarEntries([
      ...childDirs.map((name) => ({ name, kind: 'directory' as const, mtimeMs: null })),
      ...childFiles.map((file) => ({ name: file.name, kind: 'file' as const, mtimeMs: null })),
    ]);
    for (const item of sorted) {
      const rel = dir === '' ? item.name : `${dir}/${item.name}`;
      const file = item.kind === 'file' ? childFiles.find((f) => f.name === item.name) : undefined;
      rows.push({
        name: item.name,
        rel,
        kind: item.kind,
        depth,
        plus: file?.entry.plus ?? null,
        minus: file?.entry.minus ?? null,
        status: file?.entry.status ?? null,
        oldPath: file?.entry.oldPath ?? null,
      });
      if (item.kind === 'directory') walk(rel, depth + 1);
    }
  };
  walk('', 0);
  return rows;
}
