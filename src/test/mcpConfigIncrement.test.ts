/**
 * 单测：`mcp.json` 的 `computer-use` 条目增量维护
 * （specs/072-computer-use/spec.md FR-014；写盘规则见
 * docs/architecture/core-ui-separation.md 第 4.6 节）。
 *
 * 覆盖：
 * - 纯合并规则：新建（`mcp` 包裹形态）、服务器映射定位（`mcp` / `mcpServers` / 根对象）、
 *   保留既有根键 / 条目 / 顺序、追加、托管形态刷新 `command[0]`、用户改写原样保留、
 *   条目形态（无 `url` / `headers` / `environment`）；
 * - 读写入口：内容未变不落盘（含仅空白差异）、解析失败 / 顶层非对象拒绝写并保留原文件、
 *   非 Windows 不写、跨进程锁拿不到时拒绝写、临时文件与锁清理；
 * - 宿主入口：`maintainComputerUseMcpForLocalCore` 解析本机 Core 后在读取 `mcp.json`
 *   之前写入用户配置目录（不碰 `settings.json` 的 `mcp.enabled`、不写 `meta.json`），
 *   解析不到 Core 时只记日志跳过。
 *
 * 运行方式：npm run test:unit -- mcpConfigIncrement
 */

import * as fs from 'fs';
import * as os from 'os';
import * as path from 'path';
import { CONFIG_DIR_NAME, CORE_RESOURCE_DIR } from '../config/project';
import {
  COMPUTER_USE_SERVER_NAME,
  COMPUTER_USE_SUBCOMMAND,
  isManagedComputerUseEntry,
  jsonValuesEqual,
  mergeComputerUseServer,
  syncComputerUseMcpEntry,
} from '../shared/mcp/increment';
import { parseMcpServerDefinitions } from '../shared/mcp/parse';
import { maintainComputerUseMcpForLocalCore } from '../host/computerUseMcp';
import { coreBinaryFileName, corePlatformDir } from '../host/standalone/coreBinary';
import { createChecker, runTests, type Checker } from './helpers/harness';

const CORE_PATH = path.resolve('C:/Program Files/Product/core.exe');

function tempDir(tag: string): string {
  return fs.mkdtempSync(path.join(os.tmpdir(), `tc-mcp-increment-${tag}-`));
}

function asObject(value: unknown): Record<string, unknown> {
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    throw new Error(`expected object, got ${String(value)}`);
  }
  return value as Record<string, unknown>;
}

function checkPureMerge(check: Checker['check']): void {
  // ---------- 文件不存在：mcp 包裹形态 + 条目形态 ----------

  const created = mergeComputerUseServer(undefined, CORE_PATH);
  check(
    '文件不存在：采用 {"mcp":{"computer-use":...}} 包裹形态',
    JSON.stringify(created) === JSON.stringify({
      mcp: {
        [COMPUTER_USE_SERVER_NAME]: {
          type: 'local',
          command: [CORE_PATH, COMPUTER_USE_SUBCOMMAND],
        },
      },
    }),
  );
  const createdEntry = asObject(asObject(created.mcp)[COMPUTER_USE_SERVER_NAME]);
  check(
    '新条目只有 type / command（无 url / headers / environment）',
    JSON.stringify(Object.keys(createdEntry)) === JSON.stringify(['type', 'command']),
  );
  check(
    '新条目 command = [Core 绝对路径, "mcp-computer-use"]',
    Array.isArray(createdEntry.command)
      && createdEntry.command.length === 2
      && createdEntry.command[0] === CORE_PATH
      && createdEntry.command[1] === COMPUTER_USE_SUBCOMMAND,
  );

  // ---------- 既有 mcp 映射：保留根键 / 条目 / 顺序，末尾追加 ----------

  const existingMcp = {
    'root-extra': { keep: true },
    mcp: {
      alpha: { type: 'remote', url: 'https://example.com/mcp' },
      beta: { type: 'local', command: ['npx', '-y', 'some-server'] },
    },
  };
  const mergedMcp = mergeComputerUseServer(existingMcp, CORE_PATH);
  check(
    'mcp 包裹：根键与顺序原样保留',
    JSON.stringify(Object.keys(mergedMcp)) === JSON.stringify(['root-extra', 'mcp']),
  );
  const mergedMcpMap = asObject(mergedMcp.mcp);
  check(
    'mcp 包裹：既有条目与顺序保留，computer-use 追加在末尾',
    JSON.stringify(Object.keys(mergedMcpMap)) === JSON.stringify(['alpha', 'beta', 'computer-use']),
  );
  check(
    'mcp 包裹：既有条目内容未被改动',
    jsonValuesEqual(mergedMcpMap.alpha, existingMcp.mcp.alpha)
      && jsonValuesEqual(mergedMcpMap.beta, existingMcp.mcp.beta),
  );

  // ---------- 其次 mcpServers 映射 ----------

  const existingServers = {
    mcpServers: {
      other: { type: 'local', command: ['x'] },
    },
    top: 1,
  };
  const mergedServers = mergeComputerUseServer(existingServers, CORE_PATH);
  check(
    'mcpServers 包裹：只改 mcpServers，不新建 mcp 键',
    JSON.stringify(Object.keys(mergedServers)) === JSON.stringify(['mcpServers', 'top'])
      && !Object.prototype.hasOwnProperty.call(mergedServers, 'mcp'),
  );
  check(
    'mcpServers 包裹：顺序保留且追加 computer-use',
    JSON.stringify(Object.keys(asObject(mergedServers.mcpServers)))
      === JSON.stringify(['other', 'computer-use']),
  );

  // ---------- 根对象即映射 ----------

  const existingRootMap = {
    other: { type: 'remote', url: 'https://example.com/mcp' },
  };
  const mergedRootMap = mergeComputerUseServer(existingRootMap, CORE_PATH);
  check(
    '根对象即映射：既有键保留并追加 computer-use',
    JSON.stringify(Object.keys(mergedRootMap)) === JSON.stringify(['other', 'computer-use']),
  );

  // ---------- mcp 非对象时按解析口径退化到 mcpServers / 根对象 ----------

  const brokenMcp = {
    mcp: 'not-an-object',
    mcpServers: { other: { type: 'local', command: ['x'] } },
  };
  const mergedBrokenMcp = mergeComputerUseServer(brokenMcp, CORE_PATH);
  check(
    'mcp 不是对象时退化到 mcpServers（与 parse.extractServerMap 同口径）',
    JSON.stringify(Object.keys(mergedBrokenMcp)) === JSON.stringify(['mcp', 'mcpServers'])
      && JSON.stringify(Object.keys(asObject(mergedBrokenMcp.mcpServers)))
        === JSON.stringify(['other', 'computer-use']),
  );

  // ---------- 托管形态：只刷新 command[0] ----------

  const oldCore = path.resolve('C:/old/core.exe');
  const managedExisting = {
    mcp: {
      'computer-use': {
        type: 'local',
        command: [oldCore, COMPUTER_USE_SUBCOMMAND],
      },
      tail: { type: 'remote', url: 'https://example.com/mcp' },
    },
  };
  const managedMerged = mergeComputerUseServer(managedExisting, CORE_PATH);
  const managedMap = asObject(managedMerged.mcp);
  check(
    '托管形态：条目位置与顺序不变，command[0] 刷新为当前 Core',
    JSON.stringify(Object.keys(managedMap)) === JSON.stringify(['computer-use', 'tail'])
      && jsonValuesEqual(managedMap['computer-use'], {
        type: 'local',
        command: [CORE_PATH, COMPUTER_USE_SUBCOMMAND],
      }),
  );
  check(
    '托管形态：command[0] 已是当前 Core 时合并结果语义相同',
    jsonValuesEqual(
      mergeComputerUseServer(
        { mcp: { 'computer-use': { type: 'local', command: [CORE_PATH, COMPUTER_USE_SUBCOMMAND] } } },
        CORE_PATH,
      ),
      { mcp: { 'computer-use': { type: 'local', command: [CORE_PATH, COMPUTER_USE_SUBCOMMAND] } } },
    ),
  );

  // ---------- 用户改写：原样保留，不覆盖 ----------

  const userModifiedEntries: Array<[string, unknown]> = [
    ['type 非 local', { type: 'remote', command: [oldCore, COMPUTER_USE_SUBCOMMAND] }],
    ['command[1] 不是 mcp-computer-use', { type: 'local', command: [oldCore, 'other-action'] }],
    ['command 长度不是 2', { type: 'local', command: [oldCore] }],
    ['含自定义 environment', {
      type: 'local',
      command: [oldCore, COMPUTER_USE_SUBCOMMAND],
      environment: { EXTRA: '1' },
    }],
    ['含 env 别名', {
      type: 'local',
      command: [oldCore, COMPUTER_USE_SUBCOMMAND],
      env: { EXTRA: '1' },
    }],
    ['含 url', {
      type: 'local',
      command: [oldCore, COMPUTER_USE_SUBCOMMAND],
      url: 'https://example.com/mcp',
    }],
    ['含 headers', {
      type: 'local',
      command: [oldCore, COMPUTER_USE_SUBCOMMAND],
      headers: { Authorization: 'Bearer token' },
    }],
    ['缺 type', { command: [oldCore, COMPUTER_USE_SUBCOMMAND] }],
    ['非对象值', 'user-string'],
  ];
  for (const [label, entry] of userModifiedEntries) {
    const existing = { mcp: { 'computer-use': entry, keep: { type: 'remote', url: 'u' } } };
    const merged = mergeComputerUseServer(existing, CORE_PATH);
    check(
      `用户改写原样保留（${label}）`,
      jsonValuesEqual(merged, existing),
    );
  }

  // ---------- 托管判定 ----------

  check(
    '托管判定：标准形态为真',
    isManagedComputerUseEntry({ type: 'local', command: [oldCore, COMPUTER_USE_SUBCOMMAND] }),
  );
  check(
    '托管判定：空 environment / headers 不算自定义',
    isManagedComputerUseEntry({
      type: 'local',
      command: [oldCore, COMPUTER_USE_SUBCOMMAND],
      environment: {},
      headers: {},
    }),
  );
}

function checkFileSync(check: Checker['check']): void {
  // ---------- 新建 + 与既有解析器对接 ----------

  const createDir = tempDir('create');
  const createPath = path.join(createDir, 'mcp.json');
  const settingsPath = path.join(createDir, 'settings.json');
  fs.writeFileSync(settingsPath, '{\n  "mcp": { "enabled": ["other"] }\n}\n', 'utf8');
  const settingsBefore = fs.readFileSync(settingsPath, 'utf8');
  const createResult = syncComputerUseMcpEntry({
    mcpPath: createPath,
    coreBinary: CORE_PATH,
    platform: 'win32',
  });
  check('文件不存在：status = created', createResult.status === 'created');
  const createText = fs.readFileSync(createPath, 'utf8');
  check('新建文件是 2 空格缩进 + 尾换行', createText.endsWith('\n') && createText.includes('\n  "mcp"'));
  const parsedDefs = parseMcpServerDefinitions(JSON.parse(createText));
  const computerUseDef = parsedDefs.find((def) => def.name === COMPUTER_USE_SERVER_NAME);
  check(
    '既有解析器读到 computer-use：type local、command 指向 Core、无 url / headers / environment',
    computerUseDef !== undefined
      && computerUseDef.type === 'local'
      && computerUseDef.command.length === 2
      && computerUseDef.command[0] === CORE_PATH
      && computerUseDef.command[1] === COMPUTER_USE_SUBCOMMAND
      && computerUseDef.url === ''
      && Object.keys(computerUseDef.headers).length === 0
      && Object.keys(computerUseDef.environment).length === 0,
  );
  check('临时文件与锁已清理', !fs.existsSync(`${createPath}.tmp`) && !fs.existsSync(`${createPath}.lock`));
  check('没有改写 settings.json 的 mcp.enabled', fs.readFileSync(settingsPath, 'utf8') === settingsBefore);
  check('没有写会话 meta.json', !fs.existsSync(path.join(createDir, 'meta.json')));

  // ---------- 内容未变不落盘（含仅空白差异） ----------

  const oldMtime = new Date('2020-01-01T00:00:00Z');
  fs.utimesSync(createPath, oldMtime, oldMtime);
  const mtimeBefore = fs.statSync(createPath).mtimeMs;
  const repeatResult = syncComputerUseMcpEntry({
    mcpPath: createPath,
    coreBinary: CORE_PATH,
    platform: 'win32',
  });
  check('再次维护：status = unchanged', repeatResult.status === 'unchanged');
  check('内容未变：不重写磁盘（mtime 未变）', fs.statSync(createPath).mtimeMs === mtimeBefore);

  const compactPath = path.join(createDir, 'compact-mcp.json');
  const compactText = JSON.stringify({
    mcp: {
      'computer-use': { type: 'local', command: [CORE_PATH, COMPUTER_USE_SUBCOMMAND] },
    },
  });
  fs.writeFileSync(compactPath, compactText, 'utf8');
  fs.utimesSync(compactPath, oldMtime, oldMtime);
  const compactMtime = fs.statSync(compactPath).mtimeMs;
  const compactResult = syncComputerUseMcpEntry({
    mcpPath: compactPath,
    coreBinary: CORE_PATH,
    platform: 'win32',
  });
  check(
    '仅空白差异视为未变：status = unchanged 且原文本未被重排',
    compactResult.status === 'unchanged'
      && fs.readFileSync(compactPath, 'utf8') === compactText
      && fs.statSync(compactPath).mtimeMs === compactMtime,
  );

  // ---------- 保留既有键 / 条目 / 顺序 ----------

  const preserveDir = tempDir('preserve');
  const preservePath = path.join(preserveDir, 'mcp.json');
  fs.writeFileSync(
    preservePath,
    JSON.stringify({
      zeta: 'keep',
      mcp: {
        alpha: { type: 'remote', url: 'https://example.com/mcp' },
        beta: { type: 'local', command: ['npx', '-y', 'server'] },
      },
    }, null, 2) + '\n',
    'utf8',
  );
  const preserveResult = syncComputerUseMcpEntry({
    mcpPath: preservePath,
    coreBinary: CORE_PATH,
    platform: 'win32',
  });
  check('既有文件追加：status = updated', preserveResult.status === 'updated');
  const preserved = asObject(JSON.parse(fs.readFileSync(preservePath, 'utf8')));
  const preservedMcp = asObject(preserved.mcp);
  check(
    '磁盘结果保留根键与条目顺序',
    JSON.stringify(Object.keys(preserved)) === JSON.stringify(['zeta', 'mcp'])
      && JSON.stringify(Object.keys(preservedMcp)) === JSON.stringify(['alpha', 'beta', 'computer-use']),
  );
  check(
    '磁盘结果保留既有条目内容',
    jsonValuesEqual(preservedMcp.alpha, { type: 'remote', url: 'https://example.com/mcp' })
      && jsonValuesEqual(preservedMcp.beta, { type: 'local', command: ['npx', '-y', 'server'] }),
  );

  // ---------- 托管刷新（磁盘） ----------

  const refreshDir = tempDir('refresh');
  const refreshPath = path.join(refreshDir, 'mcp.json');
  const oldCorePath = path.resolve('D:/old-install/core.exe');
  fs.writeFileSync(
    refreshPath,
    JSON.stringify({
      mcp: {
        'computer-use': { type: 'local', command: [oldCorePath, COMPUTER_USE_SUBCOMMAND] },
        tail: { type: 'local', command: ['keep'] },
      },
    }, null, 2) + '\n',
    'utf8',
  );
  const refreshResult = syncComputerUseMcpEntry({
    mcpPath: refreshPath,
    coreBinary: CORE_PATH,
    platform: 'win32',
  });
  check('托管刷新：status = updated', refreshResult.status === 'updated');
  const refreshed = asObject(asObject(JSON.parse(fs.readFileSync(refreshPath, 'utf8'))).mcp);
  check(
    '托管刷新：只刷新 command[0]，其余条目与顺序不变',
    JSON.stringify(Object.keys(refreshed)) === JSON.stringify(['computer-use', 'tail'])
      && jsonValuesEqual(refreshed['computer-use'], {
        type: 'local',
        command: [CORE_PATH, COMPUTER_USE_SUBCOMMAND],
      })
      && jsonValuesEqual(refreshed.tail, { type: 'local', command: ['keep'] }),
  );

  // ---------- 用户改写（磁盘）：原样保留、字节不变 ----------

  const userDir = tempDir('user');
  const userPath = path.join(userDir, 'mcp.json');
  const userText = JSON.stringify({
    mcp: {
      'computer-use': {
        type: 'local',
        command: [oldCorePath, COMPUTER_USE_SUBCOMMAND],
        environment: { CUSTOM: '1' },
      },
    },
  }, null, 2) + '\n';
  fs.writeFileSync(userPath, userText, 'utf8');
  const userResult = syncComputerUseMcpEntry({
    mcpPath: userPath,
    coreBinary: CORE_PATH,
    platform: 'win32',
  });
  check(
    '用户改写：status = unchanged 且磁盘字节不变',
    userResult.status === 'unchanged' && fs.readFileSync(userPath, 'utf8') === userText,
  );

  // ---------- 读不出 / 解析失败：拒绝写、原文件保留 ----------

  const brokenDir = tempDir('broken');
  const brokenPath = path.join(brokenDir, 'mcp.json');
  fs.writeFileSync(brokenPath, '{broken', 'utf8');
  const brokenResult = syncComputerUseMcpEntry({
    mcpPath: brokenPath,
    coreBinary: CORE_PATH,
    platform: 'win32',
  });
  check(
    '解析失败：status = failed 且错误说明拒绝覆盖',
    brokenResult.status === 'failed' && brokenResult.error.includes('拒绝覆盖'),
  );
  check('解析失败：原文件字节保留', fs.readFileSync(brokenPath, 'utf8') === '{broken');
  check(
    '解析失败：不残留临时文件与锁',
    !fs.existsSync(`${brokenPath}.tmp`) && !fs.existsSync(`${brokenPath}.lock`),
  );

  const arrayDir = tempDir('array');
  const arrayPath = path.join(arrayDir, 'mcp.json');
  fs.writeFileSync(arrayPath, '[1, 2, 3]', 'utf8');
  const arrayResult = syncComputerUseMcpEntry({
    mcpPath: arrayPath,
    coreBinary: CORE_PATH,
    platform: 'win32',
  });
  check(
    '顶层不是对象：拒绝写并保留原文件',
    arrayResult.status === 'failed' && fs.readFileSync(arrayPath, 'utf8') === '[1, 2, 3]',
  );

  // ---------- 锁：拿不到锁拒绝写 ----------

  const lockDir = tempDir('lock');
  const lockMcpPath = path.join(lockDir, 'mcp.json');
  const originalText = '{\n  "mcp": {}\n}\n';
  fs.writeFileSync(lockMcpPath, originalText, 'utf8');
  fs.writeFileSync(`${lockMcpPath}.lock`, `${process.pid} ${Date.now()}`, 'utf8');
  const lockResult = syncComputerUseMcpEntry({
    mcpPath: lockMcpPath,
    coreBinary: CORE_PATH,
    platform: 'win32',
  });
  check(
    '锁未释放：status = failed（failed to acquire file lock）且原文件保留',
    lockResult.status === 'failed'
      && lockResult.error.includes('failed to acquire file lock')
      && fs.readFileSync(lockMcpPath, 'utf8') === originalText,
  );
  fs.unlinkSync(`${lockMcpPath}.lock`);

  // ---------- 非 Windows：不写任何文件 ----------

  const nonWinDir = tempDir('nonwin');
  const nonWinPath = path.join(nonWinDir, 'mcp.json');
  const nonWinResult = syncComputerUseMcpEntry({
    mcpPath: nonWinPath,
    coreBinary: CORE_PATH,
    platform: 'linux',
  });
  check(
    '非 Windows：status = skipped-non-windows 且不创建文件',
    nonWinResult.status === 'skipped-non-windows' && !fs.existsSync(nonWinPath),
  );
  fs.writeFileSync(nonWinPath, originalText, 'utf8');
  const nonWinExistingResult = syncComputerUseMcpEntry({
    mcpPath: nonWinPath,
    coreBinary: CORE_PATH,
    platform: 'darwin',
  });
  check(
    '非 Windows：既有文件原样保留',
    nonWinExistingResult.status === 'skipped-non-windows'
      && fs.readFileSync(nonWinPath, 'utf8') === originalText,
  );
}

function checkHostEntry(check: Checker['check']): void {
  const previousProfile = process.env.USERPROFILE;
  const previousHome = process.env.HOME;
  const restore = (): void => {
    if (previousProfile === undefined) delete process.env.USERPROFILE;
    else process.env.USERPROFILE = previousProfile;
    if (previousHome === undefined) delete process.env.HOME;
    else process.env.HOME = previousHome;
  };
  try {
    // ---------- 能解析到本机 Core：读取 mcp.json 之前写入用户配置目录 ----------

    const home = tempDir('host-home');
    process.env.USERPROFILE = home;
    process.env.HOME = home;
    const extensionPath = tempDir('host-ext');
    const platformDir = corePlatformDir('win32', process.arch);
    if (platformDir !== null) {
      const coreDir = path.join(extensionPath, 'resources', CORE_RESOURCE_DIR, platformDir);
      fs.mkdirSync(coreDir, { recursive: true });
      const fakeCore = path.join(coreDir, coreBinaryFileName('win32'));
      fs.writeFileSync(fakeCore, 'stub', 'utf8');

      const logs: string[] = [];
      const result = maintainComputerUseMcpForLocalCore(
        extensionPath,
        (message) => logs.push(message),
        'win32',
      );
      const expectedMcpPath = path.join(home, CONFIG_DIR_NAME, 'mcp.json');
      check(
        '宿主入口：Windows 上新解析的 Core 写入用户配置目录的 mcp.json',
        result !== null && result.status === 'created' && fs.existsSync(expectedMcpPath),
      );
      const hostMcp = asObject(JSON.parse(fs.readFileSync(expectedMcpPath, 'utf8')));
      const hostEntry = asObject(asObject(hostMcp.mcp)[COMPUTER_USE_SERVER_NAME]);
      check(
        '宿主入口：command[0] 指向解析到的本机 Core 绝对路径',
        jsonValuesEqual(hostEntry, {
          type: 'local',
          command: [fakeCore, COMPUTER_USE_SUBCOMMAND],
        }),
      );
      check(
        '宿主入口：不创建 settings.json / meta.json（默认未启用）',
        !fs.existsSync(path.join(home, CONFIG_DIR_NAME, 'settings.json'))
          && !fs.existsSync(path.join(home, CONFIG_DIR_NAME, 'meta.json')),
      );
      check('宿主入口：成功时记一行日志', logs.length === 1);
    }

    // ---------- 解析不到本机 Core：只记日志、不写 ----------

    const missingHome = tempDir('host-missing-home');
    process.env.USERPROFILE = missingHome;
    process.env.HOME = missingHome;
    const emptyExt = tempDir('host-empty-ext');
    const missingLogs: string[] = [];
    const missingResult = maintainComputerUseMcpForLocalCore(
      emptyExt,
      (message) => missingLogs.push(message),
      'win32',
    );
    check(
      '宿主入口：找不到 Core 时跳过且不创建 mcp.json',
      missingResult === null
        && !fs.existsSync(path.join(missingHome, CONFIG_DIR_NAME, 'mcp.json'))
        && missingLogs.some((line) => line.includes('skip mcp.json maintenance')),
    );

    // ---------- 非 Windows：不写 ----------

    const nonWinHome = tempDir('host-nonwin-home');
    process.env.USERPROFILE = nonWinHome;
    process.env.HOME = nonWinHome;
    const nonWinLogs: string[] = [];
    const nonWinResult = maintainComputerUseMcpForLocalCore(
      extensionPath,
      (message) => nonWinLogs.push(message),
      'linux',
    );
    check(
      '宿主入口：非 Windows 不写 mcp.json',
      nonWinResult === null
        && !fs.existsSync(path.join(nonWinHome, CONFIG_DIR_NAME, 'mcp.json')),
    );
  } finally {
    restore();
  }
}

function run(): void {
  const { check, finish } = createChecker();
  checkPureMerge(check);
  checkFileSync(check);
  checkHostEntry(check);
  finish();
}

runTests('mcpConfigIncrement', run);
