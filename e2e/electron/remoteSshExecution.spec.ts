import { test, expect, type Page } from '@playwright/test';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { Client } from 'ssh2';
import { startMockLlm, lastUserText } from '../helpers/mockLlmServer';
import { launchApp, waitForMessageBox, clickMessageBoxButton, messageBoxText, closeAppAfterTest, mainEval } from '../helpers/electronApp';
import type { AppHandle } from '../helpers/electronApp';
import type { MockLlm, RecordedRequest } from '../helpers/mockLlmServer';
import type { SerializedWorkspaceRef } from '../../src/host/workspaceState';
import { CONFIG_DIR_NAME, CORE_BINARY_NAME, CORE_DEPLOY_PREFIX, EXTENSION_NAME, LOG_FILE_NAME } from '../../src/config/project';
import { coreProcessPattern, daemonProcessPattern, requireLocalCoreFingerprint } from '../helpers/remoteCoreProcess';

/** 远端部署目录 / 状态目录（产品身份唯一来源 `src/config/project.json`，用例里不落字面量） */
const REMOTE_DEPLOY_DIR = `~/.local/share/${CORE_DEPLOY_PREFIX}`;
const REMOTE_RUN_DIR = `~/${CONFIG_DIR_NAME}/run`;

/**
 * 本指纹的 Core / daemon 进程模式。
 *
 * 按**部署槽位的构建指纹**收敛而不是只按二进制名：远端是共享机器（CI 里自托管 runner
 * 与 SSH 远端同机），同机上可能并存多个槽位的 Core（`e2e/helpers/remoteCoreProcess.ts`
 * 记了后果——别人的 Core 被算成自己的残留、清场时误杀别人的 daemon）。
 */
function corePattern(): string {
  return coreProcessPattern(requireLocalCoreFingerprint());
}

function daemonPattern(): string {
  return daemonProcessPattern(requireLocalCoreFingerprint());
}

/**
 * 【临时用例】真实 SSH 远程工作区的工具执行链路（US-37/US-42 之外补的执行面）。
 *
 * 与 `remoteWorkspace.spec.ts`（连接表单 / 历史，假 SSH）不同：这里连**真实 SSH 服务器**，
 * 走完整链路——SSH 建链 → 远端 daemon 引导（上传 Core / ripgrep、`start --idle-exit 30`）
 * → `openWorkspace` → 远端 Core 就绪 → LLM 轮次里的 Bash / Write / Grep / Read 在
 * **远端机器**上执行。mock LLM 对外监听（远端 Core 从目标机器回连本机），断言三分：
 * UI 可见终轮、第二轮 LLM 上下文里的 tool_result、经 SSH/SFTP 直接在远端核实的副作用。
 *
 * 环境：从 `e2e/environments.json` 的 ssh 段读取（该文件不入库，从
 * `e2e/environments.example.json` 复制填写，见 e2e/README.md「测试环境配置」）。
 * 环境有效性判断分两层，**无效直接报错、不做任何修复**（不换凭证重试、不清远端状态）：
 * - 配置层（模块加载期）：文件缺失 / ssh 段形状非法 → 本文件用例在收集期即失败；
 * - 连通层（每个用例开头的 beforeEach）：SSH 可达且远端是 Linux → 无效该用例立即失败。
 * 前置：`npm run build:core:linux-x64`（远端是 Linux 时本机必须携带对应产物）。
 * 运行：
 *   npm run test:e2e:electron -- remoteSshExecution
 */

import { requireSshEnvironment } from '../helpers/testEnvironment';

const SSH = requireSshEnvironment();

// 单用例上限由 project 给（`electron-ssh` = 60s，见 `e2e/playwright.config.ts`），
// 只有确实要等长任务的三条在用例体内放宽——文件级放宽等于放弃这层闸门。

function sshConnect(): Client {
  const client = new Client();
  client.connect({ host: SSH.host, port: SSH.port, username: SSH.user, password: SSH.password, readyTimeout: 20_000 });
  return client;
}

/** 在远端执行一条命令（一次性连接，测试脚手架用） */
function sshExec(command: string, timeoutMs = 30_000): Promise<{ stdout: string; stderr: string; code: number | null }> {
  return new Promise((resolve, reject) => {
    const client = sshConnect();
    const fail = (error: Error): void => { client.end(); reject(error); };
    client.on('error', fail);
    client.on('ready', () => {
      client.exec(command, (err, stream) => {
        if (err) return fail(err);
        let stdout = '';
        let stderr = '';
        stream.on('data', (d: Buffer) => { stdout += d.toString('utf8'); });
        stream.stderr.on('data', (d: Buffer) => { stderr += d.toString('utf8'); });
        stream.on('close', (code: number | null) => {
          client.end();
          resolve({ stdout, stderr, code });
        });
      });
    });
    setTimeout(() => fail(new Error(`ssh exec 超时: ${command}`)), timeoutMs);
  });
}

/** 经 SFTP 读远端文件；不存在返回 null */
function sshReadFile(remotePath: string): Promise<string | null> {
  return new Promise((resolve, reject) => {
    const client = sshConnect();
    const fail = (error: Error): void => { client.end(); reject(error); };
    client.on('error', fail);
    client.on('ready', () => {
      client.sftp((err, sftp) => {
        if (err) return fail(err);
        sftp.readFile(remotePath, 'utf8', (readErr, data) => {
          client.end();
          if (readErr) {
            // sftp 状态码 2 = NO_SUCH_FILE（不存在按 null 返回，配合 expect.poll 重试）
            const code = (readErr as { code?: unknown }).code;
            if (String(code) === '2' || /No such file/i.test(String(readErr.message))) resolve(null);
            else reject(readErr);
          } else {
            resolve(String(data));
          }
        });
      });
    });
    setTimeout(() => fail(new Error(`sftp read 超时: ${remotePath}`)), 30_000);
  });
}

let remoteHome = '';
let remoteWs = '';
let remoteRef: SerializedWorkspaceRef;
let mockLlm: MockLlm | null = null;
let app: AppHandle | null = null;

test.beforeAll(async () => {
  // 远端工作区目录：本轮唯一，结束整目录清理
  const home = await sshExec('pwd');
  if (home.code !== 0) throw new Error(`远端 pwd 失败: ${home.stderr}`);
  remoteHome = home.stdout.trim();
  remoteWs = `${remoteHome}/tuxedo-e2e-ssh-${process.pid}`;
  await sshExec(`mkdir -p ${remoteWs}/notes && rm -rf ${remoteWs}/notes/*`);
  await sshExec(
    `printf 'e2e-remote-marker-42\\nremote grep target line\\n' > ${remoteWs}/notes/hello.txt`
      + ` && printf 'nothing to see here\\n' > ${remoteWs}/notes/other.txt`,
  );
  remoteRef = {
    scheme: 'ssh',
    path: remoteWs,
    endpoint: { host: SSH.host, port: SSH.port, user: SSH.user, auth: { kind: 'sshPassword', password: SSH.password } },
  };
});

test.beforeEach(async () => {
  // 环境有效性判断（每个用例开头）：SSH 可达且远端是携带产物支持的平台。
  // 无效直接报错——不换凭证重试、不清远端状态、不做任何修复；恢复环境是使用者的事
  //（检查 e2e/environments.json 或目标机器）。
  const probe = await sshExec('uname -sm');
  if (probe.code !== 0) {
    throw new Error(
      `SSH 测试环境无效（${SSH.user}@${SSH.host}:${SSH.port}）：uname 失败（exit=${probe.code}）：`
      + `${probe.stderr.trim() || 'no output'}。不做修复，请先恢复环境或修正 e2e/environments.json。`,
    );
  }
  const [system] = probe.stdout.trim().split(/\s+/);
  if (system !== 'Linux') {
    throw new Error(
      `SSH 测试环境无效：远端平台 "${system ?? 'unknown'}" 不被支持（本机携带的 Core 产物只覆盖 Linux）。`
      + '不做修复，请换 Linux 远端或在 e2e/environments.json 改指其它环境。',
    );
  }
});

test.afterAll(async () => {
  if (remoteWs) await sshExec(`rm -rf ${remoteWs}`).catch(() => undefined);
});

test.afterEach(async () => {
  if (app) {
    // 失败先取证再关应用（沙箱 home 随 close 删除，应用日志在里面）
    await closeAppAfterTest(app, test.info());
    app = null;
  }
  mockLlm?.close();
  mockLlm = null;
});

/** 启动应用并恢复预置的远程工作区；返回绑定该工作区的聊天视图 */
async function launchWithRemoteWorkspace(remotePath = remoteWs): Promise<Awaited<ReturnType<AppHandle['chatPage']>>> {
  const ref = remotePath === remoteWs ? remoteRef : { ...remoteRef, path: remotePath };
  mockLlm = await startMockLlm({ workspaceDir: remotePath, listenHost: '0.0.0.0', reverseTunnel: SSH });
  app = await launchApp({
    repoRoot: process.cwd().replace(/[\\/]e2e$/, ''),
    mockLlm,
    workspaceDir: remotePath,
    openWorkspaces: [ref],
    agentMode: 'auto',
    // 远端恢复（建链 → 引导 daemon → 起 Core → 会话树）在 CI 慢机上可能远超 45s；
    // 与下面 chatPage 的 180s 预算对齐（`specs/defects/
    // e2e-launchapp-inner-chatpage-wait-ignores-caller-timeout.md`）
    startupChatWaitMs: 180_000,
  });
  const chatPage = await app.chatPage({ workspaceIncludes: 'tuxedo-e2e-ssh' }, 180_000);
  await chatPage.waitForSelector('textarea.input-textarea', { timeout: 30_000 });
  return chatPage;
}

/** 取第二轮（工具结果回传后）请求里最后一条 tool 消息的内容 */
function lastToolResult(req: RecordedRequest | undefined): string {
  expect(req, '应发生第二次 LLM 请求（工具结果回传）').toBeTruthy();
  const toolMessage = [...(req?.body.messages ?? [])].reverse().find((m) => m.role === 'tool');
  expect(toolMessage, '第二轮上下文应包含 tool_result').toBeTruthy();
  return JSON.stringify(toolMessage?.content ?? '');
}

test('远程工作区启动恢复：SSH 建链 → daemon 引导 → Core 就绪可输入', async () => {
  const chatPage = await launchWithRemoteWorkspace();
  // 输入框可用即就绪；顺手发一条纯文本确认 LLM 往返（远端 Core → 本机 mock）
  mockLlm!.setHandler(() => ({ kind: 'text', text: 'PLAIN-ROUND-OK' }));
  await chatPage.fill('textarea.input-textarea', '远程链路握手');
  await chatPage.press('textarea.input-textarea', 'Enter');
  await expect(chatPage.getByText('PLAIN-ROUND-OK').first()).toBeVisible({ timeout: 60_000 });
  expect(mockLlm!.requests.length).toBe(1);
});

test('Bash 在远端执行：输出来自目标机器（uname=Linux、pwd=远端工作区）', async () => {
  const chatPage = await launchWithRemoteWorkspace();
  mockLlm!.setHandler((req) => {
    if (req.body.messages[req.body.messages.length - 1]?.role === 'tool') {
      return { kind: 'text', text: 'BASH-ROUND-DONE' };
    }
    const text = lastUserText(req.body.messages);
    if (text.includes('远端探针')) {
      return {
        kind: 'tool',
        name: 'Bash',
        args: { command: "printf 'hello-remote-ssh\\n'; uname -s; pwd", description: 'remote probe' },
      };
    }
    return { kind: 'text', text: 'OK' };
  });

  await chatPage.fill('textarea.input-textarea', '远端探针');
  await chatPage.press('textarea.input-textarea', 'Enter');
  await expect(chatPage.getByText('BASH-ROUND-DONE').first()).toBeVisible({ timeout: 45_000 });

  const result = lastToolResult(mockLlm!.requests[1]);
  // 宿主是 Windows：uname 输出 Linux、pwd 是远端路径，才能证明命令真的在远端执行
  expect(result).toContain('hello-remote-ssh');
  expect(result).toContain('Linux');
  expect(result).toContain(remoteWs);
});

test('US-82 RemoteBash：本地会话把命令发给远端 SSH 工作区执行并回传', async () => {
  // 同时打开本地与 SSH 远端工作区：建链 + 引导远端 Core 的启动预算超出 60s 档
  test.setTimeout(120_000);
  const localWs = fs.mkdtempSync(path.join(os.tmpdir(), 'e2e-remote-bash-local-'));
  try {
    // 会话与 LLM 往返都在本地 Core：mock 只要本机可达。不能用 reverseTunnel——它把
    // settings 里的 baseURL 换成远端 SSH 机器的回环转发端口，本地 Core 连不上，首发请求
    // 直接报 LLM API Error（实测 `error sending request for url (http://127.0.0.1:<隧道端口>/...)`）。
    // 目标 SSH 工作区在这一轮只执行命令（RemoteBash 请求），不调 LLM。
    mockLlm = await startMockLlm({ workspaceDir: localWs });
    app = await launchApp({
      repoRoot: process.cwd().replace(/[\\/]e2e$/, ''),
      mockLlm,
      workspaceDir: localWs,
      openWorkspaces: [localWs, remoteRef],
      activeWorkspace: localWs,
      agentMode: 'auto',
      startupChatWaitMs: 180_000,
    });
    const chatPage = await app.chatPage({ workspaceIncludes: path.basename(localWs) }, 180_000);
    await chatPage.waitForSelector('textarea.input-textarea', { timeout: 30_000 });

    // 目标 SSH 工作区必须先从「建链中」落定为可用再发送：本机会话的聊天视图在本地 Core
    // 就绪后立刻可输入，不会等副标签页的 SSH 建链；提前发送会让 RemoteBash 撞上
    // 「target workspace is not ready」——那是 specs/068 AC-5 的应有报错，不是本用例的
    // 执行路径（实测 CI 上撞过一次：用户消息 50.059 到达，连接 50.471 才 ready）。
    // 判据取主进程日志的连接就绪行：标签页的 .ws-tab-loading 只在 connecting 时存在，
    // 消失同时覆盖「可用 / 不可用」，且首帧状态推送可能与标签页渲染竞态。
    const appLogText = (): string => {
      try {
        return fs.readFileSync(path.join(app!.homeDir, CONFIG_DIR_NAME, 'logs', LOG_FILE_NAME), 'utf8');
      } catch {
        return '';
      }
    };
    await expect
      .poll(
        () => /connection ready: ssh:\/\/[^\n]*tuxedo-e2e-ssh/.test(appLogText()),
        { timeout: 90_000, intervals: [500, 1_000] },
      )
      .toBe(true);

    mockLlm.setHandler((req) => {
      if (req.body.messages[req.body.messages.length - 1]?.role === 'tool') {
        return { kind: 'text', text: 'REMOTE-SSH-BASH-DONE' };
      }
      const text = lastUserText(req.body.messages);
      if (text.includes('远端 RemoteBash')) {
        return {
          kind: 'tool',
          name: 'RemoteBash',
          args: {
            command: "printf 'from-ssh-target\\n'; pwd",
            description: 'remote ssh bash probe',
            target: `${SSH.host}:${remoteWs}`,
          },
        };
      }
      return { kind: 'text', text: 'OK' };
    });

    await chatPage.fill('textarea.input-textarea', '远端 RemoteBash 探针');
    await chatPage.press('textarea.input-textarea', 'Enter');
    await expect(chatPage.getByText('REMOTE-SSH-BASH-DONE').first()).toBeVisible({ timeout: 60_000 });

    const result = lastToolResult(mockLlm.requests[1]);
    expect(result).toContain('from-ssh-target');
    expect(result).toContain(remoteWs);
  } finally {
    fs.rmSync(localWs, { recursive: true, force: true });
  }
});

test('Write 写进远端工作区：SFTP 直读核实内容', async () => {
  const chatPage = await launchWithRemoteWorkspace();
  const target = `${remoteWs}/e2e-write.txt`;
  mockLlm!.setHandler((req) => {
    if (req.body.messages[req.body.messages.length - 1]?.role === 'tool') {
      return { kind: 'text', text: 'WRITE-ROUND-DONE' };
    }
    const text = lastUserText(req.body.messages);
    if (text.includes('写远端文件')) {
      return {
        kind: 'tool',
        name: 'Write',
        args: { file_path: target, content: '# e2e 远程写入\nwritten-over-ssh\n' },
      };
    }
    return { kind: 'text', text: 'OK' };
  });

  await chatPage.fill('textarea.input-textarea', '写远端文件');
  await chatPage.press('textarea.input-textarea', 'Enter');
  await expect(chatPage.getByText('WRITE-ROUND-DONE').first()).toBeVisible({ timeout: 45_000 });

  const result = lastToolResult(mockLlm!.requests[1]);
  expect(result, `Write 的 tool_result 不应是错误：${result}`).not.toContain('error');

  // 经 SSH 直接核实文件真的落在远端机器上
  await expect
    .poll(() => sshReadFile(target), { timeout: 15_000 })
    .toContain('written-over-ssh');
});

test('Grep 用自带 ripgrep 在远端搜索：命中 seed 文件', async () => {
  const chatPage = await launchWithRemoteWorkspace();
  mockLlm!.setHandler((req) => {
    if (req.body.messages[req.body.messages.length - 1]?.role === 'tool') {
      return { kind: 'text', text: 'GREP-ROUND-DONE' };
    }
    const text = lastUserText(req.body.messages);
    if (text.includes('远端搜索')) {
      return {
        kind: 'tool',
        name: 'Grep',
        args: { pattern: 'e2e-remote-marker-42', path: remoteWs, output_mode: 'content' },
      };
    }
    return { kind: 'text', text: 'OK' };
  });

  await chatPage.fill('textarea.input-textarea', '远端搜索');
  await chatPage.press('textarea.input-textarea', 'Enter');
  await expect(chatPage.getByText('GREP-ROUND-DONE').first()).toBeVisible({ timeout: 45_000 });

  const result = lastToolResult(mockLlm!.requests[1]);
  expect(result).toContain('hello.txt');
  expect(result).toContain('e2e-remote-marker-42');
});

test('Read 读远端文件：内容来自目标机器', async () => {
  const chatPage = await launchWithRemoteWorkspace();
  mockLlm!.setHandler((req) => {
    if (req.body.messages[req.body.messages.length - 1]?.role === 'tool') {
      return { kind: 'text', text: 'READ-ROUND-DONE' };
    }
    const text = lastUserText(req.body.messages);
    if (text.includes('读远端文件')) {
      return {
        kind: 'tool',
        name: 'Read',
        args: { file_path: `${remoteWs}/notes/hello.txt` },
      };
    }
    return { kind: 'text', text: 'OK' };
  });

  await chatPage.fill('textarea.input-textarea', '读远端文件');
  await chatPage.press('textarea.input-textarea', 'Enter');
  await expect(chatPage.getByText('READ-ROUND-DONE').first()).toBeVisible({ timeout: 45_000 });

  const result = lastToolResult(mockLlm!.requests[1]);
  expect(result).toContain('remote grep target line');
});

/**
 * specs/defects/remote-card-link-no-diff.md（RT-1）+ specs/066 FR-005。
 *
 * 远程工作区里点工具卡片链接沿用同一套来源判定（specs/066 FR-001）：Read 链接优先
 * 全文、Edit 链接在非新增文件上落变更档并定位编辑段（两侧原文经 SSH 取回）。
 * `remoteGitFile` 缺位时 Change 按钮会 disabled——本次同时锁住「远程有 git 上下文」。
 *
 * 判据：Read 链接打开即全文档且「变更」按钮可用；再点 Edit 卡片链接后查看器落
 * `.monaco-diff-editor`、定位到编辑行（修改侧可见第 90 行标记）且无选区。
 */
test('US-38 specs/066 远程工作区：Read 卡片链接落全文，Edit 卡片链接落变更档并定位', async () => {
  // 远端建仓 + 建链 + 开窗：与本轮其他 SSH 用例同一档预算
  test.setTimeout(180_000);
  const repo = `${remoteWs}/cardrepo`;
  await sshExec(
    `rm -rf ${repo} && mkdir -p ${repo} && cd ${repo}`
      + ' && git init -q && git config user.email e2e@example.com && git config user.name e2e'
      + ' && seq -w 1 120 | sed "s/^/line-/" > linked.txt'
      + ' && git add -A && git commit -qm base'
      + " && sed -i '90s/.*/line-090-old/' linked.txt",
  );
  const chatPage = await launchWithRemoteWorkspace(repo);

  // 两步：Read（满足读后守卫）→ Edit 第 90 行
  mockLlm!.setHandler((req) => {
    const last = req.body.messages[req.body.messages.length - 1];
    if (last?.role === 'tool') {
      const toolCount = req.body.messages.filter((m) => m.role === 'tool').length;
      if (toolCount === 1) {
        return {
          kind: 'tool', name: 'Edit',
          args: { file_path: `${repo}/linked.txt`, old_string: 'line-090-old', new_string: 'line-090-edited' },
        };
      }
      return { kind: 'text', text: 'CARD-LINK-DONE' };
    }
    return { kind: 'tool', name: 'Read', args: { file_path: `${repo}/linked.txt` } };
  });
  await chatPage.fill('textarea.input-textarea', '读并改一下远端文件');
  await chatPage.press('textarea.input-textarea', 'Enter');
  await expect(chatPage.getByText('CARD-LINK-DONE').first()).toBeVisible({ timeout: 60_000 });

  // 卡片路径链接按 title 精确定位（聊天页里 `.hover:underline` 有多处）；
  // DOM 顺序是 Read 卡片在前、Edit 卡片在后
  const pathLinks = chatPage.locator('button[title*="linked.txt"]');
  await expect(pathLinks).toHaveCount(2, { timeout: 30_000 });

  // 同一时刻只允许一个查看器窗口（新开顶替）；旧窗口销毁与页面列表更新不同步，
  // 因此按「当前存活页面满足判据」轮询，而不是取第一张匹配 URL 的页面
  const waitForViewer = async (predicate: (page: Page) => Promise<boolean>): Promise<Page> => {
    let matched: Page | undefined;
    await expect.poll(async () => {
      for (const page of app?.context.pages() ?? []) {
        if (page.isClosed() || !page.url().includes('monaco/index.html')) continue;
        try {
          if (await predicate(page)) {
            matched = page;
            return true;
          }
        } catch {
          /* 页面正在销毁：下一轮再试 */
        }
      }
      return false;
    }, { timeout: 60_000 }).toBe(true);
    if (!matched) throw new Error('waitForViewer: 谓词为真但没有记录到页面');
    return matched;
  };

  // Read 链接：全文档；远程 git 上下文仍在 → 「变更」按钮可用
  await pathLinks.first().click();
  const fullPage = await waitForViewer(async (page) => {
    const full = page.locator('#editor-titlebar .mode-toggle[data-mode="full"]');
    return (await full.count()) > 0 && (await full.getAttribute('aria-pressed')) === 'true';
  });
  await expect(fullPage.locator('.monaco-diff-editor')).toHaveCount(0);
  await expect(fullPage.locator('#editor-titlebar .mode-toggle[data-mode="changes"]')).toBeEnabled();

  // Edit 链接：非新增 → 变更档，且修改侧视口定位到编辑段（第 90 行可见、第 1 行不可见），无选区
  await pathLinks.last().click();
  const diffPage = await waitForViewer(async (page) => {
    const diff = page.locator('.monaco-diff-editor .editor.modified .view-lines');
    return (await diff.count()) > 0 && (await diff.innerText()).includes('line-090-edited');
  });
  await expect(diffPage.locator('#editor-titlebar .mode-toggle[data-mode="changes"]'))
    .toHaveAttribute('aria-pressed', 'true');
  await expect(diffPage.locator('.monaco-diff-editor .editor.modified .view-lines'))
    .not.toContainText('line-001');
  await expect(diffPage.locator('.monaco-diff-editor .selected-text')).toHaveCount(0);
});

// ==================== 冷启动 / 生命周期 ====================

/**
 * 远端还活着的**本指纹** Core 进程（daemon 与 workspace Core 都算）。
 *
 * 两道收敛：`pgrep -u` 按 SSH 用户自己的 uid（裸 `pgrep -af` 是全机口径，会把**别的用户**
 * 正在用的 Core 算成「本车道残留」），模式里的部署槽位指纹再收一次（同一 uid 下并存的
 * 多个构建各占一个槽位——远端是共享机器，`e2e/helpers/remoteCoreProcess.ts` 记了后果）。
 * 车道只对自己部署的进程负责。
 */
function remoteCoreProcesses(): Promise<Array<{ pid: string; cmd: string }>> {
  return sshExec(`pgrep -u "$(id -u)" -af '${corePattern()}' || true`).then(({ stdout }) =>
    stdout.trim().split('\n').filter((line) => line.length > 0).map((line) => {
      const space = line.indexOf(' ');
      return { pid: line.slice(0, space), cmd: line.slice(space + 1) };
    }),
  );
}

/** 轮询远端直到条件满足（每 2s 一次 SSH 连接） */
async function pollRemote(
  probe: () => Promise<boolean>,
  timeoutMs: number,
  label: string,
): Promise<void> {
  const startedAt = Date.now();
  for (;;) {
    if (await probe()) return;
    if (Date.now() - startedAt > timeoutMs) {
      const procs = await remoteCoreProcesses();
      throw new Error(`等待远端条件超时（${label}）。远端残留进程：${JSON.stringify(procs)}`);
    }
    await new Promise((r) => setTimeout(r, 2_000));
  }
}

/** 本机携带产物的指纹（与远端部署槽位同名） */
function localFingerprint(): string {
  return requireLocalCoreFingerprint();
}

test('冷部署：槽位与共享 ripgrep 全部缺失时首次连接完成部署并可用', async () => {
  // 这一轮要把 36.5MB 的 Core 整份传到远端（跨公网），实测整轮 48.6s
  test.setTimeout(180_000);
  const fingerprint = localFingerprint();
  // 清场：杀残留 daemon / 删本指纹槽位与共享 ripgrep / 删状态文件——模拟「第一次连这台机器」
  // pkill 模式带 []：不匹配执行这条命令的远端 shell 自身（否则 pkill 杀掉自己的父 shell，清场半途而废）
  await sshExec(`pkill -u "$(id -u)" -f '${corePattern()}' || true`);
  // 等进程真的退出而不是等固定时长（e2e/README.md 已知坑 11）：半死的 daemon 会在冷部署
  // 之后抢走新状态文件，本用例要的恰恰是「一台什么都没跑的机器」
  await pollRemote(
    async () => (await remoteCoreProcesses()).length === 0,
    15_000,
    '冷部署清场：残留 Core / daemon 全部退出',
  ).catch(() => undefined);
  await sshExec(
    `rm -rf ${REMOTE_DEPLOY_DIR}/${fingerprint} ${REMOTE_DEPLOY_DIR}/ripgrep`
      + ` ${REMOTE_RUN_DIR}/core-daemon-${fingerprint}.json`,
  );

  const chatPage = await launchWithRemoteWorkspace();
  // 冷部署后照旧就绪（deploy 走 chatPage 180s 预算）
  mockLlm!.setHandler((req) => {
    if (req.body.messages[req.body.messages.length - 1]?.role === 'tool') {
      return { kind: 'text', text: 'COLD-DEPLOY-DONE' };
    }
    return {
      kind: 'tool',
      name: 'Bash',
      args: { command: "printf 'cold-deploy-ok\\n'; uname -s", description: 'cold deploy probe' },
    };
  });
  await chatPage.fill('textarea.input-textarea', '冷部署探针');
  await chatPage.press('textarea.input-textarea', 'Enter');
  await expect(chatPage.getByText('COLD-DEPLOY-DONE').first()).toBeVisible({ timeout: 120_000 });
  const result = lastToolResult(mockLlm!.requests[1]);
  expect(result).toContain('cold-deploy-ok');
  expect(result).toContain('Linux');

  // 部署副作用：槽位与共享 ripgrep 都回来了
  const state = await sshExec(
    `ls ${REMOTE_DEPLOY_DIR}/${fingerprint}/${CORE_BINARY_NAME} ${REMOTE_DEPLOY_DIR}/ripgrep/rg`,
  );
  expect(state.code, `冷部署应落产物: ${state.stderr}`).toBe(0);
});

test('客户端强杀后远端清理：workspace Core 秒级退出、daemon 30s 空闲退出且清状态文件', async () => {
  // 要等 daemon 走完 30s 空闲退出倒计时再断言进程消失：实测整轮 58.2s，贴着 60s 档，
  // 慢机必然超时——给 120s。
  test.setTimeout(120_000);
  const fingerprint = localFingerprint();
  const chatPage = await launchWithRemoteWorkspace();
  await chatPage.waitForSelector('textarea.input-textarea', { timeout: 30_000 });
  // 此刻远端应有 workspace Core 在跑（连接持有）
  const during = await remoteCoreProcesses();
  expect(during.some((p) => p.cmd.includes(' start-daemon')), 'daemon 应在跑').toBeTruthy();

  // 强杀宿主（taskkill /F）：远端只能靠 EOF / 心跳超时发现
  await app!.close();
  app = null;
  mockLlm!.close();
  mockLlm = null;

  // workspace Core（stdio）应在 EOF 后立即被关（这里给 25s 上限）
  await pollRemote(
    async () => !(await remoteCoreProcesses()).some((p) => p.cmd.includes(' stdio')),
    25_000,
    'workspace Core 退出',
  );
  // daemon 应在最后一条连接断开 30s 后自行退出并清掉状态文件（给 60s 上限）
  await pollRemote(
    async () => (await remoteCoreProcesses()).length === 0,
    60_000,
    'daemon idle-exit',
  );
  const stateFile = await sshExec(`ls ${REMOTE_RUN_DIR}/core-daemon-${fingerprint}.json 2>/dev/null; true`);
  expect(stateFile.stdout.trim(), 'daemon 退出应清掉状态文件').toBe('');
});

test('陈旧状态文件：daemon 被强杀后按「没有 daemon」重新引导', async () => {
  const fingerprint = localFingerprint();
  await sshExec(`pkill -u "$(id -u)" -f '${corePattern()}' || true; sleep 1`);
  // 手工拉起 daemon 再 kill -9：留下指向死端口的状态文件
  const started = await sshExec(
    `${REMOTE_DEPLOY_DIR}/${fingerprint}/${CORE_BINARY_NAME} start --idle-exit 30 >/dev/null 2>&1; true`,
    60_000,
  );
  expect(started.code ?? 0, `手工 start 失败: ${started.stderr}`).toBe(0);
  await sshExec(`pkill -u "$(id -u)" -9 -f '${daemonPattern()}' || true; sleep 1`);

  const chatPage = await launchWithRemoteWorkspace();
  mockLlm!.setHandler((req) => {
    if (req.body.messages[req.body.messages.length - 1]?.role === 'tool') {
      return { kind: 'text', text: 'STALE-STATE-DONE' };
    }
    return {
      kind: 'tool',
      name: 'Bash',
      args: { command: "printf 'stale-state-ok\\n'", description: 'stale state probe' },
    };
  });
  await chatPage.fill('textarea.input-textarea', '陈旧状态探针');
  await chatPage.press('textarea.input-textarea', 'Enter');
  await expect(chatPage.getByText('STALE-STATE-DONE').first()).toBeVisible({ timeout: 45_000 });
  const result = lastToolResult(mockLlm!.requests[1]);
  expect(result).toContain('stale-state-ok');
});

test('manual 权限模式：远程 Bash 弹确认、允许后在远端执行', async () => {
  mockLlm = await startMockLlm({ workspaceDir: remoteWs, listenHost: '0.0.0.0', reverseTunnel: SSH });
  app = await launchApp({
    repoRoot: process.cwd().replace(/[\\/]e2e$/, ''),
    mockLlm,
    workspaceDir: remoteWs,
    openWorkspaces: [remoteRef],
    agentMode: 'manual',
    // 与下面 chatPage 的 120s 预算对齐（`specs/defects/
    // e2e-launchapp-inner-chatpage-wait-ignores-caller-timeout.md`）
    startupChatWaitMs: 120_000,
  });
  const chatPage = await app.chatPage({ workspaceIncludes: 'tuxedo-e2e-ssh' }, 120_000);
  await chatPage.waitForSelector('textarea.input-textarea', { timeout: 30_000 });

  mockLlm.setHandler((req) => {
    if (req.body.messages[req.body.messages.length - 1]?.role === 'tool') {
      return { kind: 'text', text: 'MANUAL-PERM-DONE' };
    }
    return {
      kind: 'tool',
      name: 'Bash',
      // sleep 不在只读白名单（core-rs/src/permission.rs 的 READONLY_COMMANDS）：
      // manual 模式必须弹确认；printf/uname/pwd 这类只读命令按设计自动放行，测不出 ask 路径。
      // 缺省为真的 restricted 闸门会直接拒绝含 sleep 的命令（docs/features/background-bash.md
      // FR-005），永远等不到确认框；本条要的是确认框，所以显式关掉它。
      args: { command: "printf 'manual-perm-ok\\n'; sleep 2; uname -s", description: 'manual perm probe', restricted: false },
    };
  });
  await chatPage.fill('textarea.input-textarea', '手动确认探针');
  await chatPage.press('textarea.input-textarea', 'Enter');

  const overlay = chatPage.locator('.user-choice-overlay');
  await expect(overlay).toBeVisible({ timeout: 60_000 });
  await overlay.getByRole('button', { name: /允许/ }).first().click();

  await expect(chatPage.getByText('MANUAL-PERM-DONE').first()).toBeVisible({ timeout: 45_000 });
  const result = lastToolResult(mockLlm.requests[1]);
  expect(result).toContain('manual-perm-ok');
  expect(result).toContain('Linux');
});

test('US-42 远程（SSH）文件浏览：树来自远端、悬停显示修改时间、删除经 SFTP 落到远端', async () => {
  await launchWithRemoteWorkspace();
  const sb = await app!.sidebarPage();
  await sb.locator('#filesHeader').click();

  // 根层来自远端 SFTP 读盘：notes 目录在
  const notesDir = sb.locator('#filesTree .file-row[data-path="notes"]');
  await expect(notesDir).toBeVisible({ timeout: 45_000 });
  await notesDir.click();

  // 懒加载下一层：远端文件行
  const hello = sb.locator('#filesTree .file-row[data-path="notes/hello.txt"]');
  await expect(hello).toBeVisible({ timeout: 60_000 });

  // US-62 远程口径：悬停提示带修改时间（同一绝对时刻的同一呈现）
  await expect(hello).toHaveAttribute('title', /修改时间：\d{4}\/\d{2}\/\d{2} \d{2}:\d{2}/);

  // 远端新建文件 → 刷新按钮重新读远端，新条目出现
  const addedPath = `${remoteWs}/notes/added-later.txt`;
  await sshExec(`printf 'added later\n' > ${addedPath}`);
  await sb.locator('#filesRefresh').click();
  const added = sb.locator('#filesTree .file-row[data-path="notes/added-later.txt"]');
  await expect(added).toBeVisible({ timeout: 60_000 });

  // 右键删除：确认框 → 远端真删（SFTP 直读核实），树自动刷新后条目消失
  await added.click({ button: 'right' });
  await sb.locator('[data-menu="delete"]').click();
  const box = await waitForMessageBox(app!);
  const call = await messageBoxText(box);
  // 远端没有回收站：确认按钮是「永久删除」，与本地「移入回收站」区分
  expect(call.buttons).toEqual(['永久删除', '取消']);
  await clickMessageBoxButton(box, 0);
  await expect(added).toHaveCount(0, { timeout: 60_000 });
  expect(await sshReadFile(addedPath)).toBeNull();
  // 同目录的既有文件不受影响
  expect(await sshReadFile(`${remoteWs}/notes/hello.txt`)).toContain('e2e-remote-marker-42');
});

/**
 * specs/071 FR-003：远程 HTML 文件视图双击 → 远端字节落本机临时副本 → file:// 交系统浏览器。
 * 相对资源加载不到是已记录的限制（spec 边界 / 非目标）；这里验证浏览器拿到的是本机副本、
 * 内容与远端一致、文件名保留 basename。
 */
test('US-42 specs/071 远程 HTML 文件视图双击：落本机临时副本交系统浏览器', async () => {
  test.setTimeout(180_000);
  await sshExec(`printf '<!doctype html><p>remote-html-071</p>\\n' > ${remoteWs}/notes/report.html`);
  await launchWithRemoteWorkspace();
  const sb = await app!.sidebarPage();
  await sb.locator('#filesHeader').click();
  const notesDir = sb.locator('#filesTree .file-row[data-path="notes"]');
  await expect(notesDir).toBeVisible({ timeout: 45_000 });
  await notesDir.click();
  const row = sb.locator('#filesTree .file-row[data-path="notes/report.html"]');
  await expect(row).toBeVisible({ timeout: 60_000 });

  // stub 系统浏览器拉起：验证调用链路与传入的 file:// 地址，不真的开浏览器
  const injected = await mainEval<string>(app!, `(function(){try{
    const e = process.mainModule ? process.mainModule.require('electron') : require('electron');
    globalThis.__openExternalCalls = [];
    e.shell.openExternal = async (u) => { globalThis.__openExternalCalls.push(String(u)); };
    return 'ok';
  } catch (err) { return 'ERR ' + err.message; }})()`);
  if (injected !== 'ok') throw new Error(`openExternal 注入失败：${injected}`);

  const readCalls = async (): Promise<string[]> => JSON.parse(
    await mainEval<string>(app!, 'JSON.stringify(globalThis.__openExternalCalls)'),
  ) as string[];

  await row.dblclick();
  await expect.poll(async () => (await readCalls()).length, { timeout: 60_000 }).toBe(1);
  const [url] = await readCalls();
  expect(url.startsWith('file://')).toBe(true);
  const opened = fileURLToPath(url);
  expect(path.basename(opened)).toBe('report.html');
  expect(path.dirname(opened)).toContain(`${EXTENSION_NAME}-html-open`);
  expect(fs.readFileSync(opened, 'utf8')).toContain('remote-html-071');
});

/**
 * specs/defects/remote-monaco-diff-reads-local-disk.md（RT-1）。
 *
 * 远程（SSH）工作区里双击一个相对 HEAD 有改动的文本文件 → 点「变更」必须出现左右对比。
 * 现状是错误态「无法读取变更，请重试」：变更档的两侧原文由查看器窗口向主进程索取，
 * 主进程那条应答（`ElectronUIHost.registerDiffResponder`）固定按本地磁盘取数——
 * `git -C <远端路径>` 与 `fs.readFile(<远端路径>)` 在宿主上都不可能成功，于是应答
 * 恒为 error。两侧原文只存在于远端机器上，这是本条用例能在真机上先红的原因。
 */
test('US-38 specs/040 FR-004 远程文本窗口：双击改动文件后点「变更」显示左右对比', async () => {
  // 远端建仓 + 一处已跟踪改动。用例体放宽到 180s：本项目档是 60s，而这一条除了
  // 「建链 → 开窗」还要算上远端冷部署（首次连接上传 Core / ripgrep，远超 60s 档）
  test.setTimeout(180_000);
  const repo = `${remoteWs}/diffrepo`;
  await sshExec(
    `rm -rf ${repo} && mkdir -p ${repo} && cd ${repo}`
      + ' && git init -q && git config user.email e2e@example.com && git config user.name e2e'
      + " && printf 'l1\\nl2\\n' > changed.txt && git add -A && git commit -qm base"
      + " && printf 'l1\\nl2\\nl3\\n' > changed.txt",
  );
  await launchWithRemoteWorkspace(repo);
  const sb = await app!.sidebarPage();
  await sb.locator('#filesHeader').click();

  // 文件树双击 → 文本查看器（来源 `tree` 恒落全文）
  const row = sb.locator('#filesTree .file-row[data-path="changed.txt"]');
  await expect(row).toBeVisible({ timeout: 60_000 });
  await row.dblclick();

  const page = await app!.waitForPage('monaco/index.html', 60_000);
  const changes = page.locator('#editor-titlebar .mode-toggle[data-mode="changes"]');
  // 变更按钮可点：非 git 远程工作区在这里是置灰的，本用例的仓在 git 里
  await expect(changes).toBeEnabled({ timeout: 30_000 });
  await changes.click();

  // 判定：落到左右对比（`.monaco-diff-editor`），而不是错误态。
  // 错误态与空态共用 `#empty-state`，文案是「无法读取变更，请重试」（specs/040 AC-2）
  await expect(page.locator('.monaco-diff-editor')).toBeVisible({ timeout: 60_000 });
  await expect(page.locator('#empty-state')).toBeHidden();
  await expect(changes).toHaveAttribute('aria-pressed', 'true');
});

/**
 * specs/defects/sidebar-file-tree-stale-after-ssh-reconnect.md（RT-3）。
 *
 * 侧栏文件池与 Core 传输层是**两条独立的 SSH 连接**：远端不可用时两条都失败，Core 那侧
 * 重连后重建，侧栏那条在首连失败时已被移出缓存，不会自己再连。本用例用一个可切换的
 * TCP 代理制造「先连不上、后恢复」：代理初始直接掐断连接（等价远端没起来），随后转发到
 * 真实 sshd。恢复并点「重新连接」转绿后，**不点错误行、不点刷新按钮**，树必须自己重读出
 * 条目——现状下它停在「读取失败，点击重试」。
 */
test('US-42 远程重连就绪后侧栏文件树自动重读（不再停在读取失败）', async () => {
  // 起本地 TCP 代理造「先断后通」+ 等重连就绪后树自动重读：实测整轮 46.5s（贴近 60s 档）
  test.setTimeout(180_000);
  /** 转发开关：false = 掐断（远端不可用），true = 正常连到真实 sshd */
  let forwarding = false;
  /** 活的客户端 socket：收尾时先销毁，否则 proxy.close() 在仍有连接时永不回调 */
  const sockets = new Set<net.Socket>();
  const proxy = net.createServer((socket) => {
    sockets.add(socket);
    socket.on('close', () => sockets.delete(socket));
    socket.on('error', () => undefined);
    if (!forwarding) {
      socket.destroy();
      return;
    }
    // 转发到**环境文件里的真实 sshd**（host 可能是远端机），不是本机回环。
    //
    // 早期实现写的是 `net.connect(SSH.port, '127.0.0.1')`：把远端端口当本机 sshd 端口用。
    // 本机没跑 sshd 时（绝大多数开发机）这一步恒 ECONNREFUSED，表现为 `reconnect failed
    // … Connection lost before handshake`——与重连逻辑无关，是脚手架接错了地址。
    const upstream = net.connect(SSH.port, SSH.host);
    sockets.add(upstream);
    upstream.on('close', () => sockets.delete(upstream));
    upstream.on('error', () => socket.destroy());
    socket.pipe(upstream);
    upstream.pipe(socket);
  });
  const proxyPort = await new Promise<number>((resolve, reject) => {
    proxy.listen(0, '127.0.0.1', () => {
      resolve((proxy.address() as net.AddressInfo).port);
    });
    proxy.on('error', reject);
  });
  // 代理是本机自环：endpoint 指向 127.0.0.1 + 代理端口，凭证沿用环境文件
  const proxiedRef: SerializedWorkspaceRef = {
    scheme: 'ssh',
    path: remoteWs,
    endpoint: {
      host: '127.0.0.1',
      port: proxyPort,
      user: SSH.user,
      auth: { kind: 'sshPassword', password: SSH.password },
    },
  };

  /** 读沙箱里的应用日志（诊断用：`[workspace-tab]` / `[sidebar-files]` 行）；宿未起时返回空串 */
  const appLog = (): string => {
    try {
      return fs.readFileSync(path.join(app!.homeDir, CONFIG_DIR_NAME, 'logs', LOG_FILE_NAME), 'utf8');
    } catch {
      return '';
    }
  };

  try {
    // 另开一个本地工作区：`launchApp` 要等一个 webview 聊天视图出现，而活动项落在
    // 不可用的远程工作区时聊天区是占位页（data:text/html），没有聊天视图可等
    const localDir = await fs.promises.mkdtemp(path.join(os.tmpdir(), 'e2e-ws-ready-'));
    mockLlm = await startMockLlm({ workspaceDir: remoteWs, listenHost: '0.0.0.0', reverseTunnel: SSH });
    app = await launchApp({
      repoRoot: process.cwd().replace(/[\\/]e2e$/, ''),
      mockLlm,
      workspaceDir: localDir,
      openWorkspaces: [localDir, proxiedRef],
      activeWorkspace: proxiedRef,
      agentMode: 'auto',
      // 保留沙箱 home：失败要读它的日志定位（成功路径在 finally 里清）
      keepHomeOnClose: true,
    });

    // 1) 不可用落定：标签页红点 + 占位页「重新连接」
    const titlebar = await app.titlebarPage();
    const tab = titlebar.locator('#workspaceTabs [role="tab"]').filter({ hasText: 'tuxedo-e2e-ssh' });
    await expect(tab.locator('.ws-tab-dot')).toBeVisible({ timeout: 60_000 });

    // 2) 在侧栏页装一个失效信号记录器：本用例断言的就是「主进程在就绪时推了 tree 失效」，
    //    不依赖文件分区的显隐（那个由启动期那次工作区广播决定，与本次修复无关）
    const sb = await app.sidebarPage();
    await sb.evaluate(() => {
      const log: Array<{ workspaceId: string; reasons: string[] }> = [];
      (window as unknown as { __invalidateLog: typeof log }).__invalidateLog = log;
      (window as unknown as {
        sidebarAPI: { onFilesInvalidated: (cb: (p: { workspaceId: string; reasons: string[] }) => void) => void };
      }).sidebarAPI.onFilesInvalidated((payload) => { log.push(payload); });
    });

    // 3) 远端恢复（代理开始转发）→ 点「重新连接」→ 等日志里的 connection ready
    forwarding = true;
    const placeholder = await app.waitForPage('data:text/html', 120_000);
    await expect(placeholder.locator('#reconnectBtn')).toBeVisible({ timeout: 120_000 });
    await placeholder.locator('#reconnectBtn').click();
    // 判据取主进程日志（标签页的 .ws-tab-loading 只因 connecting 消失，可用 / 不可用都成立）
    await expect
      .poll(() => /connection ready: ssh:\/\/[^\n]*tuxedo-e2e-ssh/.test(appLog()), { timeout: 120_000, intervals: [1_000] })
      .toBe(true);

    // 4) 就绪即推一次 tree 失效（用户不必去点「读取失败，点击重试」）
    await expect
      .poll(async () => {
        const log = await sb.evaluate(() => (window as unknown as {
          __invalidateLog: Array<{ workspaceId: string; reasons: string[] }>;
        }).__invalidateLog);
        return log.filter((p) => p.reasons.includes('tree') && p.workspaceId.includes('tuxedo-e2e-ssh')).length;
      }, { timeout: 120_000, intervals: [500, 1_000] })
      .toBeGreaterThan(0);
    const records = await sb.evaluate(() => (window as unknown as {
      __invalidateLog: Array<{ workspaceId: string; reasons: string[] }>;
    }).__invalidateLog);
    console.log(`[诊断] 失效推送记录: ${JSON.stringify(records)}`);
    await fs.promises.rm(localDir, { recursive: true, force: true }).catch(() => undefined);
  } catch (err) {
    // 失败时把诊断行打出来（沙箱 home 保留了日志，另可人工翻）
    const log = appLog();
    console.log('[诊断] workspace-tab 日志：\n' + log.split('\n').filter((l) => l.includes('[workspace-tab]')).slice(-25).join('\n'));
    console.log('[诊断] sidebar-files 日志：\n' + log.split('\n').filter((l) => l.includes('[sidebar-files]')).slice(-15).join('\n'));
    console.log(`[诊断] 沙箱 home（含日志）：${app?.homeDir ?? '<未创建>'}`);
    throw err;
  } finally {
    // 先销毁残留连接再关监听：proxy.close() 只等已建立的连接自然结束，转发中的
    // SSH 会话不会自己断，直接关会永不回调（用例通过后在收尾处挂死）
    for (const socket of sockets) socket.destroy();
    sockets.clear();
    await new Promise<void>((resolve) => proxy.close(() => resolve()));
  }
});

/** 桩住 Menu.buildFromTemplate：记录弹出的菜单（点击条目用），popup 不真弹 */
async function stubTabMenus(): Promise<void> {
  const result = await app!.evaluateInMain(`(function(){try{
    const e = process.mainModule ? process.mainModule.require('electron') : require('electron');
    if (!globalThis.__origBuildFromTemplate) {
      globalThis.__origBuildFromTemplate = e.Menu.buildFromTemplate.bind(e.Menu);
    }
    globalThis.__menus = [];
    e.Menu.buildFromTemplate = function(template){
      const menu = globalThis.__origBuildFromTemplate(template);
      menu.popup = function(){
        globalThis.__menus.push({
          items: template.map(function(t){ return { label: t.label === undefined ? null : t.label, enabled: t.enabled !== false }; }),
          clicks: template.map(function(t){ return typeof t.click === 'function' ? t.click : null; }),
        });
      };
      return menu;
    };
    return 'ok';
  } catch (err) { return 'ERR ' + err.message; }})()`);
  const value = (result as { result?: { result?: { value?: string } } })?.result?.result?.value;
  if (value !== 'ok') throw new Error(`菜单桩注入失败：${value}`);
}

async function clickLastMenuItem(index: number): Promise<void> {
  const result = await app!.evaluateInMain(`(function(){try{
    const m = globalThis.__menus[globalThis.__menus.length - 1];
    const fn = m && m.clicks[${index}];
    if (typeof fn !== 'function') return 'no-click';
    fn();
    return 'ok';
  } catch (err) { return 'ERR ' + err.message; }})()`);
  const value = (result as { result?: { result?: { value?: string } } })?.result?.result?.value;
  if (value !== 'ok') throw new Error(`菜单条目 ${index} 点击失败：${value}`);
}

/** 打开当前（远程）工作区标签页的终端窗口，返回其页面 */
async function openRemoteTerminal(): Promise<import('@playwright/test').Page> {
  await stubTabMenus();
  const titlebar = await app!.titlebarPage();
  const tab = titlebar.locator('#workspaceTabs [role="tab"]').first();
  await expect(tab).toBeVisible({ timeout: 90_000 });
  await tab.click({ button: 'right' });
  await expect.poll(async () => {
    const raw = await app!.evaluateInMain('(function(){return String(globalThis.__menus.length);})()');
    return Number((raw as { result?: { result?: { value?: string } } })?.result?.result?.value ?? 0);
  }, { timeout: 15_000 }).toBe(1);
  // 条目顺序：关闭 / 关闭所有空闲会话 / 关闭其它所有工作区 / 分隔线 / 复制工作区路径 / 打开终端
  await clickLastMenuItem(5);
  return app!.waitForPage('/terminal/', 60_000);
}

test('US-54 真实 SSH 终端：右键打开终端连上远端 shell、标题含 ssh://、退出后窗口关闭', async () => {
  await launchWithRemoteWorkspace();
  const termPage = await openRemoteTerminal();

  // 首标签自动建立并连上远端 shell
  await expect(termPage.locator('.tab')).toHaveCount(1, { timeout: 45_000 });
  await expect(termPage.locator('#pane-1 .xterm')).toBeVisible({ timeout: 60_000 });

  // 窗口标题 = ssh://user@host + 远端工作区路径
  const expectedTitle = `ssh://${SSH.user}@${SSH.host}${remoteWs}`;
  await expect.poll(async () => {
    const raw = await app!.evaluateInMain(`(function(){try{
      const e = process.mainModule ? process.mainModule.require('electron') : require('electron');
      const w = e.BrowserWindow.getAllWindows().find(function(win){
        try { return !win.isDestroyed() && win.webContents.getURL().indexOf('/terminal/') >= 0; } catch (err) { return false; }
      });
      return w ? w.getTitle() : 'no-window';
    } catch (err) { return 'ERR ' + err.message; }})()`);
    return (raw as { result?: { result?: { value?: string } } })?.result?.result?.value;
  }, { timeout: 30_000 }).toBe(expectedTitle);

  // 命令真的在远端执行：uname 输出 Linux
  await termPage.locator('.xterm-helper-textarea').click();
  await termPage.keyboard.type('uname -s');
  await termPage.keyboard.press('Enter');
  await expect.poll(() => termPage.locator('#pane-1 .xterm-rows').textContent(), { timeout: 60_000 })
    .toContain('Linux');

  // 远端 shell 退出 → 最后一个标签自动关闭 → 终端窗口随之销毁（AC-1 / AC-4）
  await termPage.keyboard.type('exit');
  await termPage.keyboard.press('Enter');
  await expect.poll(async () => {
    const raw = await app!.evaluateInMain(`(function(){try{
      const e = process.mainModule ? process.mainModule.require('electron') : require('electron');
      return String(e.BrowserWindow.getAllWindows().filter(function(win){
        try { return !win.isDestroyed() && win.webContents.getURL().indexOf('/terminal/') >= 0; } catch (err) { return false; }
      }).length);
    } catch (err) { return 'ERR ' + err.message; }})()`);
    return (raw as { result?: { result?: { value?: string } } })?.result?.result?.value;
  }, { timeout: 60_000 }).toBe('0');
});

test('US-63 远程文档视图：远端 git 口径列出变更 md 与增删行数，远端 commit 后哨兵自动刷新', async () => {
  // 远端建仓：一次基线提交，然后制造「未暂存改动 + 未跟踪新文档 + 非 md 改动」
  const repo = `${remoteWs}/docrepo`;
  await sshExec(`rm -rf ${repo} && mkdir -p ${repo} && cd ${repo}`
    + ' && git init -q && git config user.email e2e@example.com && git config user.name e2e'
    + " && printf '# A\nline1\nline2\n' > a.md && printf '# B\n' > b.md"
    + " && printf 'plain\n' > notes.txt && git add . && git commit -qm init");
  await sshExec(`cd ${repo}`
    + " && printf '# A\nline1\nline2\nnew1\nnew2\n' > a.md"
    + " && printf '# C\n' > c.md"
    + " && printf 'changed\n' > notes.txt");

  await launchWithRemoteWorkspace(repo);
  const sb = await app!.sidebarPage();
  await sb.locator('#filesHeader').click();
  await expect(sb.locator('#filesTree .file-row[data-path="a.md"]')).toBeVisible({ timeout: 45_000 });

  // 切到文档视图：git 判定与行数统计在远端执行（ssh exec），记录经 SFTP 读
  await sb.locator('#filesModeSwitch .files-mode-seg[data-mode="doc"]').click();
  const aRow = sb.locator('#filesTree .file-row[data-path="a.md"]');
  await expect(aRow).toBeVisible({ timeout: 60_000 });
  await expect(aRow.locator('.doc-plus')).toHaveText('+2');
  await expect(aRow.locator('.doc-minus')).toHaveText('-0');
  // 未跟踪新文档按全文计新增；非 md 不列
  const cRow = sb.locator('#filesTree .file-row[data-path="c.md"]');
  await expect(cRow).toBeVisible({ timeout: 30_000 });
  await expect(cRow.locator('.doc-plus')).toHaveText('+1');
  await expect(sb.locator('#filesTree .file-row[data-path="notes.txt"]')).toHaveCount(0);

  // 远端哨兵：在会话外 commit（不经 UI、不点刷新）后文档视图自动重取，变更集清空
  //（specs/030 FR-003 / US-63 验收 4：远端复用 specs/018 的 watch 通道，目录目标由
  // core 的 FileWatchRegistry 支持）。
  await sshExec(`cd ${repo} && git add -A && git commit -qm all-done`);
  await expect(sb.locator('#filesTree .file-row[data-path="a.md"]')).toHaveCount(0, { timeout: 60_000 });
  await expect(sb.getByText('没有变更的 Markdown 文档')).toBeVisible({ timeout: 30_000 });

  await sshExec(`rm -rf ${repo}`).catch(() => undefined);
});

// ==================== SSH 断连 → 标红 → 重连后发送对话无反应（RT 落点） ====================
// SIGSTOP 远端 daemon 制造链路沉默（Host 沉默判死 ≤10s 内 fatal）→ 标红 → SIGCONT
// 复活 daemon 并点「重新连接」→ 断言孤儿视图清零、恢复后立即与就绪后的发送都正常
// 往返。specs/defects/workspace-unavailable-teardown-strands-orphan-views（RT-1 / RT-2）
// 与 specs/defects/ssh-reconnect-send-dropped-before-connection-ready（RT-1）共用本用例。

test('SSH 断连标红重连：孤儿视图清零、恢复后发送正常往返', async () => {
  // 链路沉默判定（≤10s）+ 重连 + 三段往返：实测整轮 108s
  test.setTimeout(240_000);
  // 三工作区（远程活动 + 两个本地）：远程死亡标红时其余两个 Connection 仍在
  // （Client 无「唯一连接」退路），旧会话释放路由必抛——孤儿视图滞留 + 恢复后
  // 旧会话的每次发送都持续抛「No Connection owns session」，对应真实用户
  // 「必须关闭对话重新打开」的形态（specs/defects/ 两份缺陷规格共用本场景）
  const fs = await import('node:fs');
  const os = await import('node:os');
  const pathMod = await import('node:path');
  const localDirA = await fs.promises.mkdtemp(pathMod.join(os.tmpdir(), 'e2e-ws-local-a-'));
  const localDirB = await fs.promises.mkdtemp(pathMod.join(os.tmpdir(), 'e2e-ws-local-b-'));
  // 清场：杀残留 daemon / 删状态文件——上一轮用例的 daemon 可能还在空闲退出倒计时里，
  // 复用半死的 daemon 会让本轮建链挂起（对齐冷部署用例的清场做法）
  await sshExec(`pkill -u "$(id -u)" -f '${corePattern()}' || true; sleep 1`);
  const fingerprint = localFingerprint();
  await sshExec(`rm -f ${REMOTE_RUN_DIR}/core-daemon-${fingerprint}.json`);
  mockLlm = await startMockLlm({ workspaceDir: remoteWs, listenHost: '0.0.0.0', reverseTunnel: SSH });
  app = await launchApp({
    repoRoot: process.cwd().replace(/[\\/]e2e$/, ''),
    mockLlm,
    workspaceDir: remoteWs,
    openWorkspaces: [remoteRef, localDirA, localDirB],
    agentMode: 'auto',
    // 与下面 chatPage 的 180s 预算对齐（`specs/defects/
    // e2e-launchapp-inner-chatpage-wait-ignores-caller-timeout.md`）
    startupChatWaitMs: 180_000,
  });
  const chatPage = await app.chatPage({ workspaceIncludes: 'tuxedo-e2e-ssh' }, 180_000);
  await chatPage.waitForSelector('textarea.input-textarea', { timeout: 30_000 });

  // 1) 链路健康基线：一轮纯文本往返
  mockLlm!.setHandler(() => ({ kind: 'text', text: 'LINK-OK' }));
  await chatPage.fill('textarea.input-textarea', '链路握手');
  await chatPage.press('textarea.input-textarea', 'Enter');
  await expect(chatPage.getByText('LINK-OK').first()).toBeVisible({ timeout: 90_000 });

  // 2) 长轮次：远端 Bash sleep 保持查询进行中（贴近真实断连场景：查询中链路死亡）
  mockLlm!.setHandler((req) => {
    if (req.body.messages[req.body.messages.length - 1]?.role === 'tool') {
      return { kind: 'text', text: 'LONG-ROUND-DONE' };
    }
    return {
      kind: 'tool',
      name: 'Bash',
      args: { command: 'sleep 45', description: 'keep-round-busy', restricted: false },
    };
  });
  await chatPage.fill('textarea.input-textarea', '长查询探针');
  await chatPage.press('textarea.input-textarea', 'Enter');
  // 第二个 LLM 请求（tool_result 回传前）已发出 = 查询在途
  await expect
    .poll(() => mockLlm!.requests.length, { timeout: 30_000, intervals: [500, 1_000] })
    .toBeGreaterThan(1);

  // 3) SIGSTOP 远端 daemon → Host 沉默判死（≤10s）→ 远程标签标红
  await sshExec(`pkill -u "$(id -u)" -STOP -f '${daemonPattern()}' || true`);
  const titlebar0 = await app!.titlebarPage();
  const remoteTab0 = titlebar0.locator('#workspaceTabs [role="tab"]').filter({ hasText: 'tuxedo-e2e-ssh' });
  await expect(remoteTab0.locator('.ws-tab-dot')).toBeVisible({ timeout: 60_000 });

  // 4) SIGCONT 复活 daemon（避免 30s 空闲退出）；点红标签激活 → 占位页「重新连接」
  await sshExec(`pkill -u "$(id -u)" -CONT -f '${daemonPattern()}' || true`);
  await remoteTab0.click();
  const placeholder = await app!.waitForPage('data:text/html', 60_000);
  await expect(placeholder.locator('#reconnectBtn')).toBeVisible({ timeout: 30_000 });
  await placeholder.locator('#reconnectBtn').click();

  // 5) 等真实用户的恢复时点：建链中黄点（呼吸点）收掉 = 聊天区同批恢复可交互
  //（Playwright 能隔着占位页对被遮挡视图输入，必须显式等恢复，不能复用旧的聊天页对象）
  const titlebar = await app!.titlebarPage();
  const remoteTab = titlebar.locator('#workspaceTabs [role="tab"]').filter({ hasText: 'tuxedo-e2e-ssh' });
  await expect(remoteTab).toBeVisible({ timeout: 60_000 });
  await expect(remoteTab.locator('.ws-tab-loading')).toHaveCount(0, { timeout: 120_000 });

  // 6) 现状（缺陷）下孤儿视图被复用：旧对话内容还在、恢复后立即发送（真实用户的第一反应）
  const restored = await app!.chatPage({ workspaceIncludes: 'tuxedo-e2e-ssh' }, 60_000);
  await restored.waitForSelector('textarea.input-textarea', { timeout: 60_000 });
  const oldContentVisible = await restored
    .getByText('LINK-OK')
    .first()
    .isVisible()
    .catch(() => false);
  console.log(`[复现] 重连后旧对话内容可见（孤儿视图被复用）: ${oldContentVisible}`);
  console.log(`[复现] 重连前 LLM 请求数: ${mockLlm!.requests.length}`);

  // 7) 发送 #1（紧接恢复）：现状（孤儿 + 无唯一连接退路）预期路由抛错丢弃（无响应）
  mockLlm!.setHandler(() => ({ kind: 'text', text: 'RECONNECT-OK-1' }));
  await restored.fill('textarea.input-textarea', '重连后握手1');
  await restored.press('textarea.input-textarea', 'Enter');
  const earlyOutcome = await restored
    .getByText('RECONNECT-OK-1')
    .first()
    .waitFor({ state: 'visible', timeout: 30_000 })
    .then(() => '响应到达')
    .catch(() => '无响应（死信）');
  console.log(`[复现] 紧接发送的结果: ${earlyOutcome}，LLM 请求数: ${mockLlm!.requests.length}`);

  // 8) 发送 #2（20s 后，Connection 必已就绪）：现状预期仍无响应（持续死信，
  // 对应「必须关开对话」）；修复后两次都正常往返
  await new Promise((r) => setTimeout(r, 20_000));
  mockLlm!.setHandler(() => ({ kind: 'text', text: 'RECONNECT-OK-2' }));
  await restored.fill('textarea.input-textarea', '重连后握手2');
  await restored.press('textarea.input-textarea', 'Enter');
  const lateOutcome = await restored
    .getByText('RECONNECT-OK-2')
    .first()
    .waitFor({ state: 'visible', timeout: 60_000 })
    .then(() => '响应到达')
    .catch(() => '无响应（死信）');
  console.log(`[复现] 就绪后发送的结果: ${lateOutcome}，LLM 请求数: ${mockLlm!.requests.length}`);

  // 正式断言（RT）：现状红（孤儿复活旧对话 + 持续死信）；修复后绿
  expect(oldContentVisible, '重连后不得复活旧对话视图（孤儿清理，orphan-views RT-1）').toBe(false);
  expect(earlyOutcome, '恢复后立即发送的对话必须正常往返（reconnect RT-1）').toBe('响应到达');
  expect(lateOutcome, '就绪后发送的对话必须正常往返（reconnect RT-1）').toBe('响应到达');
  await fs.promises.rm(localDirA, { recursive: true, force: true }).catch(() => undefined);
  await fs.promises.rm(localDirB, { recursive: true, force: true }).catch(() => undefined);
});
