/**
 * SSH 客户端封装（`docs/core/core-remote.md` 第 2 节）。
 *
 * 用 `ssh2` 这个纯 JS 库实现，**不依赖系统 OpenSSH**：目标环境只有 SSH 端口时，
 * 控制通道、远端引导（部署 / 启动）与远端目录选择全部走这一条 SSH 连接。
 *
 * 本模块是 host 层：不 import `vscode` / `electron`，两个宿主都能用。
 *
 * 主机密钥校验（TOFU）：首次连接把指纹记进 `~/<configDir>/known-hosts.json`，
 * 之后指纹不一致直接失败——不做「忽略校验」的静默降级（``docs/architecture/principles.md`）。
 * 指纹变更由宿主弹告警、用户比对确认后经 `recordKnownHostFingerprint` 重建信任，
 * 模块本身不提供「跳过校验」的连接方式。
 */

import * as fs from 'fs';
import * as os from 'os';
import * as path from 'path';
import { Client, utils, type ClientChannel, type SFTPWrapper, type FileEntryWithStats } from 'ssh2';
import { CONFIG_DIR_NAME } from '../../config/project.js';
import { SshConnectError, type SshAuthSource } from '../sshAuth.js';
import type { TransferEndpoint } from '../workspaceTransfer.js';

/** SSH 连接目标 */
export interface SshTarget {
  host: string;
  /** SSH 端口（默认 22） */
  port: number;
  user: string;
  /** 认证来源（口令 / 私钥文件 / ssh-agent），见 `../sshAuth.ts`（specs/053） */
  auth: SshAuthSource;
}

/**
 * 私钥文件的大小上限（字节）。
 *
 * 私钥都是几 KB 的文本；加上限只为挡住「某个巨大文件被命名为 id_rsa」时把内存读爆。
 */
const MAX_PRIVATE_KEY_BYTES = 256 * 1024;

/**
 * 远端目录项（SFTP readdir 的归类结果）。
 *
 * 类型已下沉到 `src/shared/DirectoryEntry.ts`：它同时出现在总线契约
 * （`WorkViewFilesResult`）里，而 `src/shared/` 不能 import `src/host/`。
 * 这里 re-export 保持既有 import 点不变。
 */
export type { DirectoryEntry } from '../../shared/DirectoryEntry.js';
import type { DirectoryEntry } from '../../shared/DirectoryEntry.js';

/** 一次远端命令的执行结果 */
export interface SshExecResult {
  /** 退出码；通道未给出退出码时为 null */
  code: number | null;
  stdout: string;
  stderr: string;
}

/** 远端路径的存在性与权限位 */
export interface SshFileInfo {
  exists: boolean;
  /** 字节数；不存在时为 0 */
  size: number;
  /** 权限位；不存在时为 0 */
  mode: number;
}

/** 建立 SSH 连接的超时（毫秒） */
const SSH_CONNECT_TIMEOUT_MS = 20_000;
/** 单条远端命令的超时（毫秒）：命令挂死时给出明确错误，不静默挂起 */
const SSH_EXEC_TIMEOUT_MS = 120_000;

/** 主机密钥指纹文件（与 `settings.json` 同目录） */
function knownHostsPath(): string {
  return path.join(os.homedir(), CONFIG_DIR_NAME, 'known-hosts.json');
}

/** 读主机密钥表；文件不存在时返回空表，内容损坏时报错（不静默丢弃已有记录） */
function readKnownHosts(file: string): Record<string, string> {
  let text: string;
  try {
    text = fs.readFileSync(file, 'utf8');
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return {};
    throw error;
  }
  const parsed: unknown = JSON.parse(text);
  if (parsed === null || typeof parsed !== 'object' || Array.isArray(parsed)) {
    throw new Error(`malformed known-hosts file: ${file}`);
  }
  const entries: Record<string, string> = {};
  for (const [key, value] of Object.entries(parsed as Record<string, unknown>)) {
    if (typeof value !== 'string') throw new Error(`malformed known-hosts file: ${file}`);
    entries[key] = value;
  }
  return entries;
}

/** 写主机密钥表（目录不存在时一并创建） */
function writeKnownHosts(file: string, entries: Record<string, string>): void {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, `${JSON.stringify(entries, null, 2)}\n`, 'utf8');
}

/** 主机密钥不匹配：携带记录与观测两份指纹，宿主据此弹「指纹已变更」告警供用户确认 */
export class SshHostKeyError extends Error {
  constructor(
    readonly host: string,
    readonly port: number,
    /** known-hosts.json 里记录的旧指纹 */
    readonly expectedFingerprint: string,
    /** 本次连接观测到的新指纹（用户确认后经 `recordKnownHostFingerprint` 重建信任） */
    readonly observedFingerprint: string,
  ) {
    super(
      `SSH host key for ${host}:${port} does not match the fingerprint `
      + 'recorded in known-hosts.json.',
    );
    this.name = 'SshHostKeyError';
  }
}

/**
 * 重建对一台主机的信任：把确认过的新指纹写回 known-hosts.json。
 *
 * 用户在宿主的告警框里比对过新旧指纹并确认后调用；
 * 模块外不提供删除条目的口子——信任的建立只能走 TOFU 首连或这里。
 */
export function recordKnownHostFingerprint(host: string, port: number, fingerprint: string): void {
  const file = knownHostsPath();
  const entries = readKnownHosts(file);
  entries[`${host}:${port}`] = fingerprint;
  writeKnownHosts(file, entries);
}

/** SSH 连接已断开：后续操作直接报错，不排队等待 */
class SshDisconnectedError extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'SshDisconnectedError';
  }
}

/** ssh2 的 SFTP 错误码是 SFTP 状态码（2 = NO_SUCH_FILE），类型上只声明了 string */
function isSftpNoSuchFile(error: Error): boolean {
  const code: unknown = (error as { code?: unknown }).code;
  return code === 2 || code === '2' || code === 'ENOENT' || /no such file/i.test(error.message);
}

/**
 * 一条 SSH 连接上的操作集合。
 *
 * 连接建立后 exec / sftp / 端口转发共用同一个 `ssh2.Client`；一个 endpoint 一个实例。
 */
export class SshClient {
  private client: Client | null = null;
  private sftpSession: SFTPWrapper | null = null;
  private connected = false;
  /** 主机密钥不匹配的结论（`hostVerifier` 只能返回布尔，结论记在这里供报错用） */
  private hostKeyMismatch: SshHostKeyError | null = null;

  constructor(
    private readonly target: SshTarget,
    private readonly log: (...args: unknown[]) => void,
  ) {}

  /** 建立连接；已连接时幂等 */
  async connect(): Promise<void> {
    if (this.connected) return;
    if (this.client) throw new SshDisconnectedError('SSH client is connecting or closed.');
    const { host, port, user } = this.target;
    // 认证材料只在「建链这一刻」准备：凭证对象里只有来源描述，私钥正文不常驻（specs/053 FR-007）
    let authOptions: { password: string } | { agent: string } | { privateKey: Buffer };
    try {
      authOptions = this.authOptions();
    } catch (error) {
      // 来源准备失败同属建链阶段：认证链据此跳过这份来源（FR-003）
      throw new SshConnectError(
        { host, port, user },
        error instanceof Error ? error : new Error(String(error)),
      );
    }
    const client = new Client();
    this.client = client;
    /**
     * 失败原因统一带上目标：ssh2 的原文（如「认证方式全部失败」）看不出连的是谁。
     *
     * 建链阶段之外没有别的失败会走这里；主机密钥变更原样抛出（`SshHostKeyError`
     * 有自己的新旧指纹，宿主据此弹比对告警），不包进 `SshConnectError`。
     */
    const describe = (error: Error): Error => this.hostKeyMismatch
      ?? new SshConnectError({ host, port, user }, error);
    await new Promise<void>((resolve, reject) => {
      let settled = false;
      const finish = (error: Error | null): void => {
        if (settled) return;
        settled = true;
        if (error) reject(error);
        else resolve();
      };
      client
        .on('ready', () => {
          this.connected = true;
          finish(null);
        })
        .on('error', (error: Error) => {
          if (settled) {
            // 已就绪后的错误：连接随后会 close，这里只留诊断
            this.log(`[ssh] error: ${error.message}`);
            return;
          }
          finish(describe(error));
        })
        .on('close', () => {
          this.connected = false;
          this.sftpSession = null;
          this.client = null;
          // 连接已在 ready 之前结束：等待者不能永远挂着
          finish(describe(new SshDisconnectedError('connection closed.')));
        })
        .connect({
          host,
          port,
          username: this.target.user,
          readyTimeout: SSH_CONNECT_TIMEOUT_MS,
          // 空闲时探活：容器网络丢包时链路不会假死
          keepaliveInterval: 15_000,
          keepaliveCountMax: 3,
          hostHash: 'sha256',
          hostVerifier: (fingerprint: string) => this.verifyHostKey(fingerprint),
          ...authOptions,
        });
    });
  }

  /**
   * 认证来源 → ssh2 的 connect 选项（`docs/core/core-remote.md` 第 2.8 节，specs/053）。
   *
   * 三种来源的准备失败都由调用方包成 `SshConnectError` 抛出，认证链据此判为「认证不成立」
   * 并推进到下一个来源（FR-003）：这里不做「跳过」的决定——跳过属于认证链。
   *
   * 私钥先用 `utils.parseKey` 预检：加密私钥在没有 passphrase 时以明确错误暴露，
   * 而不是等握手阶段报一句看不出原因的认证失败。
   */
  private authOptions(): { password: string } | { agent: string } | { privateKey: Buffer } {
    const auth = this.target.auth;
    if (auth.kind === 'password') return { password: auth.password };
    if (auth.kind === 'agent') {
      const socket = process.env.SSH_AUTH_SOCK;
      if (typeof socket !== 'string' || socket.length === 0) {
        throw new Error('ssh-agent is not available (SSH_AUTH_SOCK is not set).');
      }
      return { agent: socket };
    }
    let key: Buffer;
    try {
      const stat = fs.statSync(auth.keyPath);
      if (stat.size > MAX_PRIVATE_KEY_BYTES) {
        throw new Error(`file is larger than ${MAX_PRIVATE_KEY_BYTES} bytes`);
      }
      key = fs.readFileSync(auth.keyPath);
    } catch (error) {
      const reason = error instanceof Error ? error.message : String(error);
      throw new Error(`private key ${auth.keyPath} is not readable: ${reason}`);
    }
    const parsed = utils.parseKey(key);
    if (parsed instanceof Error) {
      throw new Error(`private key ${auth.keyPath} cannot be parsed: ${parsed.message}`);
    }
    return { privateKey: key };
  }

  /** 在远端执行一条命令；退出码非 0 由调用方判断（本方法不抛错） */
  async exec(command: string, timeoutMs = SSH_EXEC_TIMEOUT_MS): Promise<SshExecResult> {
    const client = this.requireClient();
    return new Promise<SshExecResult>((resolve, reject) => {
      let settled = false;
      const timer = setTimeout(() => {
        if (settled) return;
        settled = true;
        reject(new Error(`SSH command timed out after ${timeoutMs}ms: ${command}`));
      }, timeoutMs);
      timer.unref();
      const finish = (result: SshExecResult): void => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        resolve(result);
      };
      client.exec(command, (error: Error | undefined, channel: ClientChannel) => {
        if (error) {
          if (settled) return;
          settled = true;
          clearTimeout(timer);
          // ssh2 的通道打开失败只有一句「Failure」：不带命令名，日志里完全无法定位
          reject(new Error(`SSH exec failed (${command}): ${error.message}`));
          return;
        }
        let stdout = '';
        let stderr = '';
        channel.setEncoding('utf8');
        channel.stderr.setEncoding('utf8');
        channel.on('data', (chunk: string) => {
          stdout += chunk;
        });
        channel.stderr.on('data', (chunk: string) => {
          stderr += chunk;
        });
        channel.on('close', (code: number | null) => finish({ code: code ?? null, stdout, stderr }));
        channel.on('error', (channelError: Error) => {
          if (settled) return;
          settled = true;
          clearTimeout(timer);
          reject(new Error(`SSH exec failed (${command}): ${channelError.message}`));
        });
      });
    });
  }

  /**
   * 在远端执行一条命令，并把 `stdin` 写进它的标准输入（写完立即关闭）。
   *
   * 与 `exec` 分开而不是给它加可选参数：**凭据与代理字节只走这条通道**
   * （specs/051 FR-004 第 3 条「只写一行进提权子进程的标准输入，随后立即关闭」、
   * FR-005 第 1 条「内容经管道、不经路径」）。可选参数会让调用点随手退回 `exec`，
   * 而那条路径没有 stdin，密码与字节就只能进 argv——正是要禁掉的形态。
   */
  async execWithStdin(
    command: string,
    stdin: Uint8Array,
    timeoutMs = SSH_EXEC_TIMEOUT_MS,
  ): Promise<SshExecResult> {
    const client = this.requireClient();
    return new Promise<SshExecResult>((resolve, reject) => {
      let settled = false;
      const timer = setTimeout(() => {
        if (settled) return;
        settled = true;
        reject(new Error(`SSH command timed out after ${timeoutMs}ms: ${command}`));
      }, timeoutMs);
      timer.unref();
      const finish = (result: SshExecResult): void => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        resolve(result);
      };
      client.exec(command, (error: Error | undefined, channel: ClientChannel) => {
        if (error) {
          if (settled) return;
          settled = true;
          clearTimeout(timer);
          reject(new Error(`SSH exec failed (${command}): ${error.message}`));
          return;
        }
        let stdout = '';
        let stderr = '';
        channel.setEncoding('utf8');
        channel.stderr.setEncoding('utf8');
        channel.on('data', (chunk: string) => {
          stdout += chunk;
        });
        channel.stderr.on('data', (chunk: string) => {
          stderr += chunk;
        });
        channel.on('close', (code: number | null) => finish({ code: code ?? null, stdout, stderr }));
        channel.on('error', (channelError: Error) => {
          if (settled) return;
          settled = true;
          clearTimeout(timer);
          reject(new Error(`SSH exec failed (${command}): ${channelError.message}`));
        });
        // 写完立刻结束：留多余输入会让 `sudo -S` 拿它当自己的重试（FR-004 第 3 条）
        channel.end(Buffer.from(stdin));
      });
    });
  }


  /** 远端主目录（SFTP 会话的起始目录就是它） */
  async homeDir(): Promise<string> {
    const sftp = await this.requireSftp();
    return new Promise<string>((resolve, reject) => {
      sftp.realpath('.', (error, absPath) => {
        if (error) reject(new Error(`SFTP realpath failed: ${error.message}`));
        else resolve(absPath);
      });
    });
  }

  /**
   * 远端路径的类型（跟随符号链接）。
   *
   * 返回 `null` 表示目标不存在（与 `stat` 的 `exists: false` 同一判定口径）；
   * 侧栏文件浏览器据此归类条目、删除前区分 unlink 与递归删目录。
   */
  private async statKind(target: string): Promise<'file' | 'directory' | null> {
    const sftp = await this.requireSftp();
    return new Promise<'file' | 'directory' | null>((resolve, reject) => {
      sftp.stat(target, (error, stats) => {
        if (error) {
          if (isSftpNoSuchFile(error)) {
            resolve(null);
            return;
          }
          reject(new Error(`SFTP stat failed (${target}): ${error.message}`));
          return;
        }
        resolve(stats.isDirectory() ? 'directory' : 'file');
      });
    });
  }

  /**
   * 列出远端目录内容（文件与目录都含；符号链接按目标归类，断链跳过）。
   *
   * 排序不在这一层做：调用方（Electron 侧栏）与本地目录列表共用同一份
   * 「目录优先 + 名称排序」的比较器，避免两套排序规则漂移。
   */
  async listDirectory(target: string): Promise<DirectoryEntry[]> {
    const sftp = await this.requireSftp();
    const list = await new Promise<FileEntryWithStats[]>((resolve, reject) => {
      sftp.readdir(target, (error, entries) => {
        if (error) reject(new Error(`SFTP readdir failed (${target}): ${error.message}`));
        else resolve(entries);
      });
    });
    const entries: DirectoryEntry[] = [];
    for (const entry of list) {
      // mtime 一律取 readdir attrs（秒 → 毫秒）；符号链接取链接自身的时间
      const mtimeMs = entry.attrs.mtime * 1000;
      if (entry.attrs.isSymbolicLink()) {
        const kind = await this.statKind(`${target.replace(/\/+$/, '')}/${entry.filename}`);
        if (kind) entries.push({ name: entry.filename, kind, mtimeMs });
        continue;
      }
      entries.push({
        name: entry.filename,
        kind: entry.attrs.isDirectory() ? 'directory' : 'file',
        mtimeMs,
      });
    }
    return entries;
  }

  /**
   * 删除远端路径：文件直接 unlink，目录**连同内容递归删除**。
   *
   * 远端没有回收站等价物，调用方必须先经确认框（侧栏删除的确认文案要标明
   * 「无法撤销」）。逐项递归是刻意的：SFTP 没有 rm -r，非空目录只能先清内容再 rmdir。
   */
  async removePath(target: string): Promise<void> {
    const kind = await this.statKind(target);
    if (kind === null) throw new Error(`remote path does not exist: ${target}`);
    if (kind === 'file') {
      await this.unlinkPath(target);
      return;
    }
    const children = await this.listDirectory(target);
    const base = target.replace(/\/+$/, '');
    for (const child of children) {
      await this.removePath(`${base}/${child.name}`);
    }
    await this.rmdirPath(target);
  }

  private unlinkPath(target: string): Promise<void> {
    return this.requireSftp().then((sftp) => new Promise<void>((resolve, reject) => {
      sftp.unlink(target, (error) => {
        if (error) reject(new Error(`SFTP unlink failed (${target}): ${error.message}`));
        else resolve();
      });
    }));
  }

  private rmdirPath(target: string): Promise<void> {
    return this.requireSftp().then((sftp) => new Promise<void>((resolve, reject) => {
      sftp.rmdir(target, (error) => {
        if (error) reject(new Error(`SFTP rmdir failed (${target}): ${error.message}`));
        else resolve();
      });
    }));
  }

  /** 远端路径信息；不存在返回 `exists: false`（其它错误照常抛出） */
  async stat(target: string): Promise<SshFileInfo> {
    const sftp = await this.requireSftp();
    return new Promise<SshFileInfo>((resolve, reject) => {
      sftp.stat(target, (error, stats) => {
        if (error) {
          // ssh2 的 SFTP 错误码是 SFTP 状态码（2 = NO_SUCH_FILE），类型上只声明了 string
          const code: unknown = (error as { code?: unknown }).code;
          if (code === 2 || code === '2' || code === 'ENOENT' || /no such file/i.test(error.message)) {
            resolve({ exists: false, size: 0, mode: 0 });
            return;
          }
          reject(error);
          return;
        }
        resolve({ exists: true, size: stats.size, mode: stats.mode });
      });
    });
  }

  /** 读一个远端文本文件（内容缺失由调用方按 `stat` 判断） */
  async readText(target: string): Promise<string> {
    const sftp = await this.requireSftp();
    return new Promise<string>((resolve, reject) => {
      sftp.readFile(target, { encoding: 'utf8' }, (error, data) => {
        if (error) reject(new Error(`SFTP read failed (${target}): ${error.message}`));
        else resolve(String(data));
      });
    });
  }

  /** 读一个远端文件的完整字节（图片预览 / 二进制下载临时目录用；大文件调用方自担） */
  async readFileBuffer(target: string): Promise<Buffer> {
    const sftp = await this.requireSftp();
    return new Promise<Buffer>((resolve, reject) => {
      // 不带 encoding 时 ssh2 回 Buffer（@types 把回调参数标成 handle，实际就是文件内容）
      sftp.readFile(target, (error: Error | undefined, data: Buffer) => {
        if (error) reject(new Error(`SFTP read failed (${target}): ${error.message}`));
        else resolve(data);
      });
    });
  }

  /** 只读远端文件前 maxBytes 字节（未知扩展名先嗅探再决定怎么打开，避免整文件下载） */
  async readFileHead(target: string, maxBytes: number): Promise<Buffer> {
    const sftp = await this.requireSftp();
    return new Promise<Buffer>((resolve, reject) => {
      sftp.open(target, 'r', (openError, handle) => {
        if (openError) {
          reject(new Error(`SFTP open failed (${target}): ${openError.message}`));
          return;
        }
        const buffer = Buffer.alloc(Math.max(1, maxBytes));
        sftp.read(handle, buffer, 0, buffer.length, 0, (readError, bytesRead) => {
          // close 无论成败都要走：句柄泄漏远端不会自动回收
          sftp.close(handle, () => {
            if (readError) reject(new Error(`SFTP read failed (${target}): ${readError.message}`));
            else resolve(buffer.subarray(0, bytesRead ?? 0));
          });
        });
      });
    });
  }

  /** 上传一个本地文件到远端，并按 `mode` 设定权限位 */
  async upload(localPath: string, remotePath: string, mode: number): Promise<void> {
    const sftp = await this.requireSftp();
    return new Promise<void>((resolve, reject) => {
      sftp.fastPut(localPath, remotePath, { mode }, (error) => {
        // 目标正被执行（ETXTBSY）、权限不足等都折叠成 SFTP 的「Failure」：
        // 带上两端路径才定位得了
        if (error) {
          reject(new Error(`SFTP upload ${localPath} -> ${remotePath} failed: ${error.message}`));
        } else resolve();
      });
    });
  }

  /**
   * 在远端打开一条带 PTY 的交互式 shell 通道（docs/hosts/electron-multi-workspace.md 第 14 节），起始工作目录为 `cwd`。
   *
   * 不用 shell 请求而用 exec + PTY 跑 `cd '<cwd>' && exec $SHELL`：shell 请求不支持
   * 起始目录，连接后补发 `cd` 会污染命令历史；cd 在外层 sh 执行，`exec` 让登录 shell
   * 顶替它成为 PTY 前台进程——历史里不留痕。`$SHELL` 未设时退到 `/bin/sh`。
   * `cols` / `rows` 是 PTY 初值（发起时刻的窗口尺寸），后续尺寸变化由调用方经
   * `ClientChannel.setWindow` 跟进。通道保持字节流：不设 encoding，UTF-8 由
   * 渲染端终端仿真器增量解码，宿主不按行重组。
   * 调用方按 ssh2 的事件区分两种结束（docs/hosts/electron-multi-workspace.md 第 14.3 / 14.6 节）：`exit`
   * （远端 shell 进程退出 → 标签自动关闭）与不带 `exit` 先行的 `close`
   * （连接层断开 → 标签转断开态）。
   */
  async openShell(options: { cols: number; rows: number; cwd: string }): Promise<ClientChannel> {
    const client = this.requireClient();
    const command = `cd '${options.cwd.replace(/'/g, `'\\''`)}' && exec "\${SHELL:-/bin/sh}" -l`;
    return new Promise<ClientChannel>((resolve, reject) => {
      client.exec(
        command,
        { pty: { term: 'xterm-256color', cols: options.cols, rows: options.rows } },
        (error: Error | undefined, channel: ClientChannel) => {
          // ssh2 的通道打开失败只有一句「Failure」：带上目标才定位得了
          if (error) reject(new Error(`SSH shell request failed (${this.target.host}): ${error.message}`));
          else resolve(channel);
        },
      );
    });
  }

  /**
   * 打开一条 `direct-tcpip` 通道（等价于 `ssh -W host:port`）。
   *
   * 目标地址由**远端 sshd** 解析：传回环地址即「远端本机上的端口」。目标端口没人
   * 听（如 daemon 已死）时 sshd 拒绝开通道，ssh2 只报一句「Failure」——带上目标。
   */
  async openTcpForward(host: string, port: number): Promise<ClientChannel> {
    const client = this.requireClient();
    return new Promise<ClientChannel>((resolve, reject) => {
      client.forwardOut('127.0.0.1', 0, host, port, (error, channel) => {
        if (error) {
          reject(new Error(`SSH port forward to ${host}:${port} failed: ${error.message}`));
        } else resolve(channel);
      });
    });
  }

  /** 关闭连接（幂等）：断开后所有通道一起结束 */
  dispose(): void {
    const client = this.client;
    this.client = null;
    this.connected = false;
    this.sftpSession = null;
    if (client) client.end();
  }

  /** 主机密钥比对：首次记录（TOFU），之后不一致即失败 */
  private verifyHostKey(fingerprint: string): boolean {
    const { host, port } = this.target;
    const file = knownHostsPath();
    const entries = readKnownHosts(file);
    const key = `${host}:${port}`;
    const known = entries[key];
    if (known === undefined) {
      entries[key] = fingerprint;
      writeKnownHosts(file, entries);
      this.log(`[ssh] recorded host key for ${key}`);
      return true;
    }
    if (known !== fingerprint) {
      this.hostKeyMismatch = new SshHostKeyError(host, port, known, fingerprint);
      return false;
    }
    return true;
  }

  private requireClient(): Client {
    const client = this.client;
    if (!client || !this.connected) {
      throw new SshDisconnectedError(`SSH connection to ${this.target.host} is not established.`);
    }
    return client;
  }

  private async requireSftp(): Promise<SFTPWrapper> {
    const client = this.requireClient();
    if (this.sftpSession) return this.sftpSession;
    const session = await new Promise<SFTPWrapper>((resolve, reject) => {
      client.sftp((error, sftp) => {
        if (error) reject(new Error(`SFTP subsystem open failed: ${error.message}`));
        else resolve(sftp);
      });
    });
    session.on('close', () => {
      if (this.sftpSession === session) this.sftpSession = null;
    });
    this.sftpSession = session;
    return session;
  }

  /**
   * 跨工作区传输的远端端点（specs/028 FR-003）：把 SFTP 会话包成
   * `workspaceTransfer.ts` 的 `TransferEndpoint` 最小面。lstat 语义（符号链接
   * 单列）；rename 带覆盖回退（部分服务端对已存在目标报错）；流式读写走
   * ssh2 的 SFTP 流，与本地端同一 `pipeline` 背压搬运。
   */
  async transferEndpoint(): Promise<TransferEndpoint> {
    const sftp = await this.requireSftp();
    const isNoSuchFile = (error: Error): boolean => {
      const code: unknown = (error as { code?: unknown }).code;
      return code === 2 || code === '2' || code === 'ENOENT' || /no such file/i.test(error.message);
    };
    const renameOnce = (from: string, to: string): Promise<void> =>
      new Promise<void>((resolve, reject) => {
        sftp.rename(from, to, (error) => {
          if (error) reject(new Error(`SFTP rename failed (${from} -> ${to}): ${error.message}`));
          else resolve();
        });
      });
    return {
      isAbsolutePath: (p) => p.startsWith('/'),
      // 与上面的 `isAbsolutePath` 同一口径：SFTP 端的绝对路径是 `/` 开头的 POSIX 形态
      pathStyle: 'posix',
      stat: (p) =>
        new Promise((resolve, reject) => {
          sftp.lstat(p, (error, stats) => {
            if (error) {
              if (isNoSuchFile(error)) resolve(null);
              else reject(new Error(`SFTP lstat failed (${p}): ${error.message}`));
              return;
            }
            resolve({
              kind: stats.isDirectory() ? 'directory' : 'file',
              symlink: stats.isSymbolicLink(),
              size: stats.size,
            });
          });
        }),
      readdir: (p) =>
        new Promise((resolve, reject) => {
          sftp.readdir(p, (error, entries) => {
            if (error) {
              reject(new Error(`SFTP readdir failed (${p}): ${error.message}`));
              return;
            }
            resolve(
              entries.map((entry) => ({
                name: entry.filename,
                kind: entry.attrs.isSymbolicLink()
                  ? ('symlink' as const)
                  : entry.attrs.isDirectory()
                    ? ('directory' as const)
                    : ('file' as const),
              })),
            );
          });
        }),
      mkdirp: async (p) => {
        // SFTP 没有 recursive mkdir：按分隔符逐级建，已存在视为成功
        const parts = p.split('/').filter((part) => part.length > 0);
        let current = p.startsWith('/') ? '' : '.';
        for (const part of parts) {
          current = current === '' ? `/${part}` : `${current}/${part}`;
          await new Promise<void>((resolve, reject) => {
            sftp.mkdir(current, (error) => {
              if (!error) {
                resolve();
                return;
              }
              // 已存在（EEXIST 或部分服务端的通用 Failure）：lstat 判定后放行
              sftp.lstat(current, (statError) => {
                if (!statError) resolve();
                else reject(new Error(`SFTP mkdir failed (${current}): ${error.message}`));
              });
            });
          });
        }
      },
      rename: async (from, to) => {
        try {
          await renameOnce(from, to);
        } catch {
          // 覆盖语义：先 unlink 目标再试一次
          await new Promise<void>((resolve) => {
            sftp.unlink(to, () => resolve());
          });
          await renameOnce(from, to);
        }
      },
      unlink: (p) =>
        new Promise<void>((resolve, reject) => {
          sftp.unlink(p, (error) => {
            if (error) reject(new Error(`SFTP unlink failed (${p}): ${error.message}`));
            else resolve();
          });
        }),
      readStream: (p) => sftp.createReadStream(p),
      writeStream: (p) => sftp.createWriteStream(p),
      join: (dir, name) => (dir.endsWith('/') ? `${dir}${name}` : `${dir}/${name}`),
      dirname: (p) => {
        const trimmed = p.replace(/\/+$/, '');
        const index = trimmed.lastIndexOf('/');
        if (index < 0) return '.';
        if (index === 0) return '/';
        return trimmed.slice(0, index);
      },
    };
  }
}
