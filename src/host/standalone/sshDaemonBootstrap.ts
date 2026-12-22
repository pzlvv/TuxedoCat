/**
 * 远端 Core 的 SSH 引导（`docs/core/core-remote.md` 第 2.8 节）。
 *
 * 目标环境只有 SSH 端口、daemon 端口映射不出来时，Host 经 SSH 完成：
 *
 * 1. **发现**：部署槽位由本机携带产物的**构建指纹**决定（`docs/core/standalone-core.md` 第 3.4 节）——远端部署目录 `~/.local/share/<core.deployPrefix>/<指纹>/`，
 *    状态文件 `~/<configDir>/run/core-daemon-<指纹>.json`。状态文件里的 daemon 探得通就是
 *    本版本（同一指纹）的 daemon 在跑，直接复用：不重启、不覆盖。
 *    多版本 Core 在同一台远端机器上各占一个槽位、各跑一个 daemon——不同版本
 *    的客户端同时接入同一台机器互不干扰；同版本的多个客户端并发接同一个
 *    daemon 由 daemon 侧的多连接支持（`docs/core/core-remote.md` 第 2.5 节）。
 * 2. **部署**：槽位里的 Core 可执行文件先自报构建指纹（`--version`）与本机比对——
 *    一致就不上传（不做产物哈希比对：指纹只由源码内容与编译器身份决定，同一版本不该
 *    因字节差异互相覆盖，新版本天然落在新槽位、旧 daemon 原样留给旧版本客户端）；
 *    缺失、指纹不符或读不出就用本机产物覆盖（客户端唯一暂存名 + rename 原子换名：
 *    对可能仍在执行的旧 inode 安全，两台机器的客户端并发部署同一槽位也互不交错损坏）。
 *    共享位缺自带 `ripgrep` / `fd` 时同样补传：工具与指纹无关，放产品目录根
 *    （`share/<core.deployPrefix>/<tool.dir>`）供全部槽位共享。
 * 3. **启动**：`start --idle-exit 30`（幂等：已在跑就复用；远端 `start` 自带按
 *    指纹的互斥锁，并发引导同指纹也只拉起一个 daemon），再读状态文件。
 *    daemon 恒绑回环、端口交给内核分配（`docs/core/core-remote.md` 第 2.2 节）：转发连接
 *    从远端本机发起，daemon 端口不出机器；多版本 Core 各占一个槽位、各跑一个 daemon，
 *    内核分配端口使端口冲突从构造上不可能发生。实际端口以按指纹的状态文件为准
 *    （本模块唯一事实来源）。
 *
 * 各分支都以「读到状态文件里的 endpoint」收尾；任何一步失败都直接报错，
 * 不回退到「先连上再说」（``docs/architecture/principles.md`）。
 *
 * 本模块是 host 层：不 import `vscode` / `electron`，可脱离宿主单测（见
 * `src/test/sshDaemonBootstrap.test.ts`）。
 */

import { randomBytes } from 'node:crypto';
import { existsSync } from 'node:fs';
import { CONFIG_DIR_NAME } from '../../config/project.js';
import {
  BUNDLED_TOOLS,
  bundledToolFileName,
  bundledToolPath,
  CORE_FINGERPRINT_FILE_NAME,
  coreBinaryFileName,
  coreDeployDirPath,
  coreDeployToolPath,
  readCoreFingerprint,
  resolveCoreBinary,
} from './coreBinary.js';
import { daemonLogFileName, daemonStateFileName, type DaemonStateFile } from './daemonProtocol.js';
import type { SshExecResult, SshFileInfo } from './sshClient.js';

/**
 * 引导流程用到的 SSH 能力（`SshClient` 的实现子集）。
 *
 * 单独抽出来是为了能注入假实现做单测：真跑一遍要一台开着 SSH 的机器。
 */
export interface RemoteSsh {
  exec(command: string, timeoutMs?: number): Promise<SshExecResult>;
  homeDir(): Promise<string>;
  stat(target: string): Promise<SshFileInfo>;
  readText(target: string): Promise<string>;
  upload(localPath: string, remotePath: string, mode: number): Promise<void>;
  /** 打开一条到远端 `host:port` 的转发通道；只用于探测，拿到后立即 destroy */
  openTcpForward(host: string, port: number): Promise<{ destroy(): void }>;
}

/** 部署根（应用根，相对远端主目录）；实际落位是其下 `share/<core.deployPrefix>/…`，
 * 即 `~/.local/share/<产品名>/<指纹>/`（与本机安装器、tui-rs 产物定位同一口径） */
export const REMOTE_DEPLOY_ROOT = '.local';

/**
 * SSH 引导拉起的 daemon 的空闲退出秒数（`start --idle-exit`，`docs/core/core-remote.md` 第 2.5 节）。
 *
 * 客户端异常退出（crash / 断电 / 网络消失）后，该连接的 Core 随连接断开（EOF 或
 * 心跳超时）被 daemon 关闭，daemon 本体在**最后一条控制连接断开 30s**后自行退出——
 * 多客户端下其他客户端还连着就不退，最后一个走后才清场，远端不留常驻进程。
 * 30s 的宽限同时吸收网络闪断后的快速重连（复用在跑的 daemon，不用重新 start）；
 * 「拉起后无人接入」的孤儿 daemon 也由同一条规则兜底。
 */
const REMOTE_DAEMON_IDLE_EXIT_SECONDS = 30;

/** 引导完成后拿到的 daemon 接入信息（host 恒为远端回环） */
export interface RemoteDaemonEndpoint {
  /** 从远端 sshd 视角可达的主机 */
  host: string;
  port: number;
}

/** 引导参数 */
export interface RemoteBootstrapOptions {
  /** 应用 / 扩展根目录：本地 Core 产物的定位基准（`docs/core/standalone-core.md` 第 3.1 节） */
  extensionPath: string;
  log: (...args: unknown[]) => void;
}

/** 远端平台 / 架构（与 `core-rs` 的产物矩阵同口径） */
export interface RemoteTarget {
  platform: NodeJS.Platform;
  arch: string;
}

/**
 * 确保远端 daemon 在跑，返回可直接转发的 endpoint。
 *
 * 调用方随后用 `ssh.openTcpForward(host, port)` 拿到控制通道——daemon 端口全程不出 SSH。
 */
export async function ensureRemoteDaemon(
  ssh: RemoteSsh,
  options: RemoteBootstrapOptions,
): Promise<RemoteDaemonEndpoint> {
  const home = await ssh.homeDir();

  // 平台先行：版本判定与产物落位都按远端平台挑本机携带的对应产物
  const target = await detectRemoteTarget(ssh);
  const localBinary = resolveCoreBinary(options.extensionPath, target.platform, target.arch);
  const fingerprint = readCoreFingerprint(options.extensionPath, target.platform, target.arch);
  const remoteBinary = posixJoin(
    home,
    REMOTE_DEPLOY_ROOT,
    coreDeployDirPath(fingerprint),
    coreBinaryFileName(target.platform),
  );
  // 状态文件在配置目录的 run/ 子目录（daemon 的运行期事实，与 core-rs 的
  // `daemon_state_path` 同口径）；daemon 落盘时自建目录，这里只读
  const statePath = posixJoin(home, CONFIG_DIR_NAME, 'run', daemonStateFileName(fingerprint));

  // 1. 该指纹的 daemon 在跑 → 直接复用。状态文件本身按指纹命名，探得通的一定是
  //    本版本的 daemon，无需再做任何版本比对。
  const running = await probeRunningDaemon(ssh, statePath, options.log);

  // 2. 产物齐全且属于本指纹：槽位里的可执行文件自报指纹与本地比对，一致才复用
  //    「在跑」不等于产物齐全——指纹目录被外部清掉时进程仍在跑（inode 未释放），
  //    不在这里补，daemon 一死这份产物就彻底没了。指纹被污染时覆盖重传
  //    （`specs/defects/remote-slot-binary-fingerprint-unverified.md`）。
  if (await ensureRemoteBinary(ssh, localBinary, remoteBinary, fingerprint, options.log)) {
    options.log(`[ssh] deployed ${remoteBinary} (${target.platform}-${target.arch})`);
  }
  await ensureRemoteBundledTools(ssh, options, localBinary, home, target);

  // 3. 在跑的 daemon 原样返回；否则 start（幂等：已在跑就只打印就绪信息）。启动前
  //    不结束别的 daemon：daemon 恒绑回环、端口交给内核分配，多版本 daemon 并存时
  //    互不抢固定端口，实际端口随状态文件读回；`--idle-exit` 让 daemon 在最后一条
  //    连接断开后自行退出（客户端 crash 不留常驻进程，`docs/core/core-remote.md` 第 2.5 节）。
  if (running) return running;

  const started = await ssh.exec(
    `${shellQuote(remoteBinary)} start --idle-exit ${REMOTE_DAEMON_IDLE_EXIT_SECONDS}`,
  );
  if (started.code !== 0) {
    throw new Error(
      `remote "${remoteBinary} start" failed (exit ${started.code ?? 'null'}): `
      + `${(started.stderr || started.stdout).trim() || 'no output'}`,
    );
  }

  // 4. 状态文件是唯一事实来源：daemon 实际监听的端口在这里
  const state = await readDaemonState(ssh, statePath);
  if (!state) {
    throw new Error(
      `remote daemon started but ${statePath} is missing or malformed; `
      + `see the remote ~/${CONFIG_DIR_NAME}/logs/${daemonLogFileName(fingerprint)} for details.`,
    );
  }
  return state;
}

/**
 * 确保远端指纹槽位里有**本指纹的**可执行文件，并让槽位自带一份 `fingerprint` 文件。
 *
 * 判据不是「文件存在」而是「这个文件自报的指纹等于本地指纹」（`remoteBinaryFingerprint`
 * 问 `<远端可执行文件> --version`）：文件系统不保证槽位内容来自该指纹的构建——
 * 历史手工 `cargo build` 的产物（指纹烧成占位值 `manual-build`）一旦落进槽位，daemon
 * 就按它自己的指纹写状态文件 `core-daemon-manual-build.json`，而宿主按本地指纹读
 * `core-daemon-<本地指纹>.json`，永远读不到，每次重连都走同一条死路且无自愈路径
 * （`specs/defects/remote-slot-binary-fingerprint-unverified.md`）。
 *
 * 指纹一致就不上传——不同构建机 / 不同客户端的同版本产物互不覆盖，不做字节比对。
 * 指纹不符（含探测失败：不可执行 / 输出认不出指纹）就用本地产物覆盖。
 * 上传走「客户端唯一暂存名 + `mv` 原子换名」：目标可能正被一个在跑的 daemon 执行
 * （它的指纹槽位被清过、状态文件丢失时我们无从得知它在跑），对执行中的文件直接覆盖写
 * 是 `ETXTBSY`（SFTP 层报 `Failure`）；`mv` 是 rename，只换目录项，运行中的进程继续用
 * 旧 inode。
 *
 * 返回是否发生了上传（调用方据此打部署日志）。
 */
async function ensureRemoteBinary(
  ssh: RemoteSsh,
  localBinary: string,
  remoteBinary: string,
  fingerprint: string,
  log: (...args: unknown[]) => void,
): Promise<boolean> {
  const existing = await remoteBinaryFingerprint(ssh, remoteBinary);
  if (existing === fingerprint) {
    // 槽位内容正确；fingerprint 文件可能因旧版本部署缺失，补一份（幂等，不重传二进制）
    await writeRemoteFingerprint(ssh, remoteBinary, fingerprint);
    return false;
  }
  if (existing !== null) {
    // 污染槽位：把两侧指纹写进日志，故障现场不必再去远端 grep
    log(`[ssh] slot binary reports fingerprint ${existing}, expected ${fingerprint}; redeploying`);
  }
  await ssh.exec(`mkdir -p ${shellQuote(posixDirname(remoteBinary))}`);
  await uploadAtomically(ssh, localBinary, remoteBinary);
  await writeRemoteFingerprint(ssh, remoteBinary, fingerprint);

  // 覆盖后再问一次：仍对不上说明产物落错位置或被外部替换，直接报错而不是
  // 让 daemon 用错误指纹起（那会把故障推迟成一次无从解释的「连不上」）
  const deployed = await remoteBinaryFingerprint(ssh, remoteBinary);
  if (deployed !== fingerprint) {
    throw new Error(
      `deployed Core binary ${remoteBinary} reports fingerprint `
        + `${deployed ?? '<unreadable>'} but the local product is ${fingerprint}; `
        + 'the slot holds a foreign binary that could not be replaced.',
    );
  }
  return true;
}

/**
 * 问远端槽位里的可执行文件自己的构建指纹（`--version` 的 `(fingerprint <值>)` 段）。
 *
 * 二进制带得动这个事实（`core-rs/src/cli.rs::version` 的编译期常量），因此宿主不必
 * 依赖槽位里的旁挂文件，也不必下载整份产物做哈希。认不出就返回 `null`：调用方按
 * 「不可复用」处理，不猜。
 */
async function remoteBinaryFingerprint(
  ssh: RemoteSsh,
  remoteBinary: string,
): Promise<string | null> {
  if (!(await ssh.stat(remoteBinary)).exists) return null;
  let result: SshExecResult;
  try {
    result = await ssh.exec(`${shellQuote(remoteBinary)} --version`);
  } catch {
    // 不可执行 / 传输中断：同样归入「不可复用」，由调用方重传
    return null;
  }
  if (result.code !== 0) return null;
  const match = /\(fingerprint ([^)]+)\)/.exec(result.stdout);
  return match ? match[1].trim() : null;
}

/**
 * 在槽位的可执行文件同级落一份 `fingerprint` 文件（部署布局的一份自读凭据，
 * `docs/core/standalone-core.md` 第 3.1 节）。
 *
 * 内容未变就不落盘：远端文件与本地指纹比对留给二进制自证，这里只补「文件缺失或内容陈旧」
 * 两种情形，避免每次引导都写远端磁盘。
 *
 * 这份文件是给人看的旁挂凭据，**不参与**复用判定（判定只认二进制自报的指纹）：
 * 读不出就当缺失、重写失败也不抛错——否则一个只影响可读性的文件会把整次引导拖垮。
 */
async function writeRemoteFingerprint(
  ssh: RemoteSsh,
  remoteBinary: string,
  fingerprint: string,
): Promise<void> {
  const target = posixJoin(posixDirname(remoteBinary), CORE_FINGERPRINT_FILE_NAME);
  let current: string | null = null;
  try {
    current = (await ssh.stat(target)).exists ? await ssh.readText(target) : null;
  } catch {
    // 读不出按「内容陈旧」处理，下面重写
    current = null;
  }
  if (current?.trim() === fingerprint) return;
  await ssh.exec(`echo ${shellQuote(fingerprint)} > ${shellQuote(target)}`).catch(() => undefined);
}

/**
 * 原子上传一个可执行文件：先传客户端唯一的暂存名，再 `mv` 原子换名到最终路径。
 *
 * 暂存名带 pid + 随机数后缀：两台机器的客户端同时首次部署同一台服务器（同指纹
 * 槽位）时，固定暂存名会让两条上传流写同一个文件、交错损坏，`mv` 上去的就成了
 * 坏产物。各写各的暂存、原子换名，谁先谁后落地的都是完整文件。
 *
 * 目标可能正被执行（daemon 二进制由远端 systemd/init 拉起、ripgrep 由 Core 的
 * Grep/Glob 每次 spawn——它的部署槽位被外部清过、`stat` 判定不存在时我们无从
 * 得知有人在用），对执行中的文件直接覆盖写是 `ETXTBSY`（SFTP 层报 `Failure`）；
 * `mv` 是 rename，只换目录项，运行中的进程继续用旧 inode。两处部署共用这一份。
 */
async function uploadAtomically(ssh: RemoteSsh, localPath: string, remotePath: string): Promise<void> {
  const staging = `${remotePath}.${process.pid}-${randomBytes(4).toString('hex')}.new`;
  try {
    await ssh.upload(localPath, staging, 0o755);
    await ssh.exec(`mv -f ${shellQuote(staging)} ${shellQuote(remotePath)}`);
  } catch (error) {
    // 部署失败时清掉自己的暂存，不在远端槽位留半截产物（尽力而为：清不掉也不
    // 掩盖原始错误——连接本身已经断了的话，残留文件无害）
    await ssh.exec(`rm -f ${shellQuote(staging)}`).catch(() => undefined);
    throw error;
  }
}

/**
 * 确保远端有全部内置工具（产品目录根的共享位，全部指纹槽位共用）。
 *
 * 远端机器不一定装过 `rg` / `fd`，而 Grep / Glob 与工具 shell 的 PATH 前置都要用它们：
 * 缺了它，远端只能 `spawn rg ENOENT`、模型在工具 shell 里跑的 `fd` 也不存在。两份工具都
 * 与指纹无关（行为不随 Core 版本变），放 `share/<core.deployPrefix>/<tool.dir>/`——与 Core
 * 侧「自己所在槽位的上一级目录里找 `<tool.dir>`」的定位口径配对
 * （core-rs/src/bundled_tools.rs 的 `tool_candidates`）。**缺了才传**；本机产物里没有这份
 * 工具属于构建不完整，直接报错（``docs/architecture/principles.md`）。
 */
async function ensureRemoteBundledTools(
  ssh: RemoteSsh,
  options: RemoteBootstrapOptions,
  localBinary: string,
  home: string,
  target: RemoteTarget,
): Promise<void> {
  for (const tool of BUNDLED_TOOLS) {
    const remote = posixJoin(
      home,
      REMOTE_DEPLOY_ROOT,
      coreDeployToolPath(tool.dir),
      bundledToolFileName(tool.dir, target.platform),
    );
    if ((await ssh.stat(remote)).exists) continue;

    const local = bundledToolPath(localBinary, tool.dir, target.platform);
    if (!existsSync(local)) {
      throw new Error(
        `bundled tool "${tool.stem}" is missing from the local Core product: ${local}; `
          + 'run "npm run build:core" first.',
      );
    }
    await ssh.exec(`mkdir -p ${shellQuote(posixDirname(remote))}`);
    // 工具与 daemon 二进制同样可能正被执行（Grep/Glob 每次 spawn、工具 shell 直接调用）：走原子上传
    await uploadAtomically(ssh, local, remote);
    options.log(`[ssh] deployed ${remote} (${target.platform}-${target.arch})`);
  }
}

/** 读远端状态文件；缺失 / 内容不合法 / endpoint 解析不出都返回 null（由调用方决定怎么办） */
async function readDaemonState(
  ssh: RemoteSsh,
  statePath: string,
): Promise<RemoteDaemonEndpoint | null> {
  const info = await ssh.stat(statePath);
  if (!info.exists) return null;
  let parsed: unknown;
  try {
    parsed = JSON.parse(await ssh.readText(statePath));
  } catch {
    return null;
  }
  if (parsed === null || typeof parsed !== 'object') return null;
  const state = parsed as Partial<DaemonStateFile>;
  if (typeof state.endpoint !== 'string') return null;
  const target = splitEndpoint(state.endpoint);
  if (!target) return null;
  return { host: target.host, port: target.port };
}

/**
 * 探测状态文件里的 daemon 是否还在跑。
 *
 * 连不上按「没有 daemon」处理——与 core 自己的 `start`（`ExistingDaemon::None`）同口径
 * （`docs/core/core-remote.md` 第 2.3 节）。
 */
async function probeRunningDaemon(
  ssh: RemoteSsh,
  statePath: string,
  log: (...args: unknown[]) => void,
): Promise<RemoteDaemonEndpoint | null> {
  const state = await readDaemonState(ssh, statePath);
  if (!state) {
    // 状态文件缺失 / 损坏不等于没有 daemon（文件可能被外部清掉而进程还在跑）：
    // 这里只记录事实，由调用方决定「按没有处理」之后的路径（start 的端口重试会
    // 兜住）。不打这行，故障现场就一条 ssh 日志都没有。
    log('[ssh] daemon state file missing or unreadable; treating as no daemon');
    return null;
  }
  try {
    const channel = await ssh.openTcpForward(state.host, state.port);
    // 只探测：转发通道由建链方重新开一条，这里立刻放掉
    channel.destroy();
    log(`[ssh] reusing running daemon at ${state.host}:${state.port}`);
    return state;
  } catch {
    log(`[ssh] state file points at ${state.host}:${state.port} but it is not reachable`);
    return null;
  }
}

/** 远端平台 / 架构：`uname -sm`，认不出就报错，不猜 */
export async function detectRemoteTarget(ssh: RemoteSsh): Promise<RemoteTarget> {
  const result = await ssh.exec('uname -sm');
  if (result.code !== 0) {
    throw new Error(`remote "uname -sm" failed: ${result.stderr.trim() || 'no output'}`);
  }
  const [system, machine] = result.stdout.trim().split(/\s+/);
  const platform =
    system === 'Linux' ? 'linux' : system === 'Darwin' ? 'darwin' : null;
  if (!platform) {
    throw new Error(
      `remote platform "${system ?? 'unknown'}" is not supported by the bundled Core; `
      + 'deploy the Core on the target machine manually.',
    );
  }
  const arch = machine === 'x86_64' || machine === 'amd64'
    ? 'x64'
    : machine === 'aarch64' || machine === 'arm64'
      ? 'arm64'
      : null;
  if (!arch) {
    throw new Error(
      `remote architecture "${machine ?? 'unknown'}" is not supported by the bundled Core.`,
    );
  }
  // macOS 只随包 arm64（Apple Silicon）产物；Intel Mac 明确拒绝而不是猜目录
  if (platform === 'darwin' && arch !== 'arm64') {
    throw new Error(
      `remote platform "${system} ${machine}" is not supported by the bundled Core; `
      + 'only arm64 macOS is bundled.',
    );
  }
  return { platform, arch };
}

/**
 * 拆 `IP:端口`。状态文件里的 endpoint 恒为回环 IPv4（daemon 只绑回环）。
 *
 * 端口按最后一个 `:` 取；主机为空或端口非法都返回 null（调用方按状态文件损坏处理）。
 */
export function splitEndpoint(endpoint: string): { host: string; port: number } | null {
  const trimmed = endpoint.trim();
  const colon = trimmed.lastIndexOf(':');
  if (colon <= 0) return null;
  const host = trimmed.slice(0, colon);
  const portText = trimmed.slice(colon + 1);
  if (host.length === 0 || !/^\d+$/.test(portText)) return null;
  const port = Number(portText);
  if (port <= 0 || port > 65535) return null;
  return { host, port };
}

/** POSIX 路径拼接：远端是 Linux / macOS，分隔符恒为 `/` */
function posixJoin(...parts: readonly string[]): string {
  return parts
    .filter((part) => part.length > 0)
    .join('/')
    .replace(/\/{2,}/g, '/');
}

/** 取路径的父目录（POSIX） */
function posixDirname(target: string): string {
  const index = target.lastIndexOf('/');
  return index <= 0 ? '/' : target.slice(0, index);
}

/** 单引号包裹：远端命令里的路径来自我们自己的拼接，仍然显式引用避免空格 / 元字符 */
function shellQuote(value: string): string {
  return `'${value.replace(/'/g, "'\\''")}'`;
}
