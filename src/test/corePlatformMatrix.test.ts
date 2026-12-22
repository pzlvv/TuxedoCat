/**
 * Core 平台矩阵一致性（见 docs/core/standalone-core.md 第 3.1 节）。
 *
 * 矩阵里的每个组合有三处登记，任何一处漏项都会让某个平台静默不可用：
 * 1. `scripts/build-core.mjs` 的 `TARGETS`（构建目标三元组 + 产物目录）；
 * 2. `src/host/standalone/coreBinary.ts` 的 `corePlatformDir()`（运行时定位）；
 * 3. `resources/<core.resourceDir>/<dir>/`（产物落位）。
 *
 * 本文件断言三处两两一致，并把「交叉编译目标尚未产出产物」（新克隆的仓库还没构建过）
 * 显式化为一条**允许为空**的检查（不产出不是错误，但目录命名与三元组必须已经对得上）。
 *
 * 运行方式：npm run test:all -- core-platform-matrix
 */

import * as fs from 'fs';
import * as path from 'path';
import {
  BUNDLED_TOOLS,
  CORE_FINGERPRINT_FILE_NAME,
  bundledFdFileName,
  bundledFdPath,
  bundledRipgrepFileName,
  bundledRipgrepPath,
  bundledToolFileName,
  bundledToolPath,
  coreBinaryCandidates,
  coreBinaryFileName,
  coreDeployFdPath,
  coreDeployRipgrepPath,
  coreDeployToolPath,
  corePlatformDir,
} from '../host/standalone/coreBinary';
import { CORE_BINARY_NAME, CORE_RESOURCE_DIR } from '../config/project';
import { createChecker, runTests } from './helpers/harness';

/** 仓库根（读各 crate 的 Cargo.toml 用） */
const REPO_ROOT = path.resolve(__dirname, '..', '..', '..');

/** `build-core.mjs` 里一条目标登记 */
interface TargetEntry {
  platform: string;
  arch: string;
  triple: string;
  dir: string;
  ext: string;
}

/** 从构建脚本里解析出 TARGETS（脚本是数据驱动的，正则足够稳） */
function parseTargets(): TargetEntry[] {
  const scriptPath = path.join(repoRoot(), 'scripts', 'build-core.mjs');
  const source = fs.readFileSync(scriptPath, 'utf8');
  const entries: TargetEntry[] = [];
  const re =
    /platform:\s*'([^']+)',\s*arch:\s*'([^']+)',\s*triple:\s*'([^']+)',\s*dir:\s*'([^']+)',\s*ext:\s*'([^']*)'/g;
  let match: RegExpExecArray | null;
  while ((match = re.exec(source)) !== null) {
    entries.push({
      platform: match[1],
      arch: match[2],
      triple: match[3],
      dir: match[4],
      ext: match[5],
    });
  }
  return entries;
}

/** 从构建脚本里解析出打包要携带的产物目录（`PACKAGE_DIRS`，与 verify-core-artifacts 同源） */
function parsePackageDirs(): string[] {
  const scriptPath = path.join(repoRoot(), 'scripts', 'build-core.mjs');
  const source = fs.readFileSync(scriptPath, 'utf8');
  const list = /export const PACKAGE_DIRS = \[([^\]]*)\]/.exec(source);
  if (!list) return [];
  return [...list[1].matchAll(/'([^']+)'/g)].map((item) => item[1]);
}

/** 仓库根目录（编译产物在 out/src/test/） */
function repoRoot(): string {
  return path.resolve(__dirname, '../../..');
}

/** 平台 / 架构 → 期望的目标三元组 */
const EXPECTED: ReadonlyArray<{ platform: string; arch: string; triple: string }> = [
  { platform: 'win32', arch: 'x64', triple: 'x86_64-pc-windows-msvc' },
  { platform: 'win32', arch: 'arm64', triple: 'aarch64-pc-windows-msvc' },
  // Linux 一律 musl（静态，不依赖目标机器的 glibc），见 docs/core/standalone-core.md 第 3.3 节
  { platform: 'linux', arch: 'x64', triple: 'x86_64-unknown-linux-musl' },
  { platform: 'linux', arch: 'arm64', triple: 'aarch64-unknown-linux-musl' },
  // macOS 只产出 arm64（Apple Silicon）
  { platform: 'darwin', arch: 'arm64', triple: 'aarch64-apple-darwin' },
];

async function run(): Promise<void> {
  const { check, finish } = createChecker();

  const targets = parseTargets();

  // ---------- 构建脚本：五个组合都在，三元组与目录都对 ----------
  check(`build-core.mjs 登记了 5 个目标（实际 ${targets.length}）`, targets.length === 5);
  for (const expected of EXPECTED) {
    const entry = targets.find(
      (item) => item.platform === expected.platform && item.arch === expected.arch,
    );
    const label = `${expected.platform}/${expected.arch}`;
    check(`${label} 有构建目标`, entry !== undefined);
    if (!entry) continue;
    check(`${label} 的目标三元组是 ${expected.triple}`, entry.triple === expected.triple);
    check(`${label} 的产物目录是 ${expected.arch}-${expected.platform}`, entry.dir === `${expected.arch}-${expected.platform}`);
    check(
      `${label} 的可执行名后缀正确`,
      entry.ext === (expected.platform === 'win32' ? '.exe' : ''),
    );
  }

  // ---------- 打包要携带的平台必须在矩阵内 ----------
  // 这份列表是构建与校验共用的唯一来源（verify-core-artifacts.mjs 直接 import 它），
  // 这里只断言它没写到矩阵外、且覆盖实际产出的五个平台。
  const packageDirs = parsePackageDirs();
  check(`build-core.mjs 登记了打包要携带的平台（实际 ${packageDirs.length}）`, packageDirs.length > 0);
  for (const dir of packageDirs) {
    check(`打包平台 ${dir} 在平台矩阵内`, targets.some((entry) => entry.dir === dir));
  }
  check(
    '打包平台含 Windows x64 / arm64、Linux x64 / arm64 与 macOS arm64',
    packageDirs.includes('x64-win32') &&
      packageDirs.includes('arm64-win32') &&
      packageDirs.includes('x64-linux') &&
      packageDirs.includes('arm64-linux') &&
      packageDirs.includes('arm64-darwin'),
  );

  // ---------- 运行时定位：与构建脚本同一份口径 ----------
  for (const expected of EXPECTED) {
    const label = `${expected.platform}/${expected.arch}`;
    const dir = corePlatformDir(expected.platform as NodeJS.Platform, expected.arch);
    check(`${label} 运行时能解析出产物目录`, dir === `${expected.arch}-${expected.platform}`);
    const name = coreBinaryFileName(expected.platform as NodeJS.Platform);
    check(
      `${label} 的可执行文件名是 ${expected.platform === 'win32' ? CORE_BINARY_NAME + '.exe' : CORE_BINARY_NAME}`,
      name === (expected.platform === 'win32' ? `${CORE_BINARY_NAME}.exe` : CORE_BINARY_NAME),
    );
    const candidates = coreBinaryCandidates('/ext', expected.platform as NodeJS.Platform, expected.arch);
    check(`${label} 有 dist / 开发期两条候选路径`, candidates.length === 2);
    check(
      `${label} 优先 dist/resources`,
      candidates[0] ===
        path.join('/ext', 'dist', 'resources', CORE_RESOURCE_DIR, `${expected.arch}-${expected.platform}`, name),
    );
    check(
      `${label} 其次 resources`,
      candidates[1] ===
        path.join('/ext', 'resources', CORE_RESOURCE_DIR, `${expected.arch}-${expected.platform}`, name),
    );
    // Core 自带的内置工具与可执行文件同级：`<产物目录>/<tool>/<exe>`
    const productDir = path.join('/ext', 'resources', CORE_RESOURCE_DIR, `${expected.arch}-${expected.platform}`);
    const platform = expected.platform as NodeJS.Platform;
    check(
      `${label} 自带 ripgrep 落在 <产物目录>/ripgrep/ 下`,
      bundledRipgrepPath(path.join(productDir, name), platform) ===
        path.join(productDir, 'ripgrep', bundledRipgrepFileName(platform)),
    );
    check(
      `${label} 自带 fd 落在 <产物目录>/fd/ 下`,
      bundledFdPath(path.join(productDir, name), platform) ===
        path.join(productDir, 'fd', bundledFdFileName(platform)),
    );
    // 登记表驱动：两件工具各自路径都能从登记表算出（不是第二份列表）
    for (const tool of BUNDLED_TOOLS) {
      check(
        `${label} 登记表里的 ${tool.dir} 路径可派生`,
        bundledToolPath(path.join(productDir, name), tool.dir, platform) ===
          path.join(productDir, tool.dir, bundledToolFileName(tool.dir, platform)),
      );
    }
  }

  // ---------- 内置工具登记表：TS 侧与 Rust 侧同源（目录名 / 可执行名） ----------
  {
    check('登记表登记了 ripgrep 与 fd', BUNDLED_TOOLS.length === 2);
    check(
      '登记表顺序是 ripgrep → fd（与 Core 侧 PATH 前置顺序一致）',
      BUNDLED_TOOLS[0]?.dir === 'ripgrep' && BUNDLED_TOOLS[1]?.dir === 'fd',
    );
    // 与 core-rs/src/bundled_tools.rs 的 BUNDLED_TOOLS 逐项对照（目录名 + 可执行名）
    const rustSource = fs.readFileSync(path.join(repoRoot(), 'core-rs', 'src', 'bundled_tools.rs'), 'utf8');
    for (const tool of BUNDLED_TOOLS) {
      check(
        `Rust 侧登记了 ${tool.dir}/${tool.stem}`,
        rustSource.includes(`dir: "${tool.dir}"`) && rustSource.includes(`stem: "${tool.stem}"`),
      );
    }
    // 共享位路径同样由登记表派生
    check('共享位 ripgrep 路径由登记表派生', coreDeployRipgrepPath() === coreDeployToolPath('ripgrep'));
    check('共享位 fd 路径由登记表派生', coreDeployFdPath() === coreDeployToolPath('fd'));
  }

  // ---------- 分发链上的工具清单都由登记表派生（specs/044 AC-13 / AC-14） ----------
  // 两个脚本各有一个「按工具逐个处理」的清单：copy-assets 清掉构建源目录、verify-core-artifacts
  // 逐份校验产物。写成第二份手抄列表就会漏掉新登记的工具，所以断言它们从 BUNDLED_TOOLS 派生。
  {
    const copyAssets = fs.readFileSync(path.join(repoRoot(), 'scripts', 'copy-assets.mjs'), 'utf8');
    check(
      'copy-assets 的清理清单由 BUNDLED_TOOLS 派生（不手抄目录名）',
      copyAssets.includes('BUNDLED_TOOLS') && copyAssets.includes('staleToolDirs'),
    );

    const verifier = fs.readFileSync(path.join(repoRoot(), 'scripts', 'verify-core-artifacts.mjs'), 'utf8');
    check(
      'verify-core-artifacts 的每目标工具清单由 BUNDLED_TOOLS 派生',
      verifier.includes('BUNDLED_TOOLS'),
    );
    // AC-13：缺产物时报错并给出该目标的重建命令（不是静默跳过）
    check(
      'verify-core-artifacts 缺内置工具时点明工具并给出重建命令',
      verifier.includes('missingBuiltTool') && verifier.includes('core.rebuild'),
    );
  }

  // ---------- Electron 打包：asar 内路径必须派生 app.asar.unpacked 变体并优先 ----------
  // spawn 不能从 asar 里启动可执行文件（fs 补丁不覆盖 child_process.spawn），
  // 所以打包后（extensionPath 以 app.asar 结尾）每条候选都要有解包目录副本且排在前面。
  {
    const asarRoot = path.join('/', 'programs', 'app', 'resources', 'app.asar');
    const candidates = coreBinaryCandidates(asarRoot, 'win32', 'x64');
    const coreDir = 'x64-win32';
    const exe = `${CORE_BINARY_NAME}.exe`;
    const rel = (...segments: string[]): string =>
      path.join(asarRoot, ...segments, CORE_RESOURCE_DIR, coreDir, exe);
    // 解包副本 = 同一条候选路径把 app.asar 改写为 app.asar.unpacked
    const unpacked = (candidate: string): string =>
      candidate.replace(/app\.asar(?=$|[\\/])/, 'app.asar.unpacked');
    check('asar 根目录下候选路径有 4 条（dist/resources 各派生解包 + 原路径）', candidates.length === 4);
    check(
      '优先 app.asar.unpacked 下的 dist/resources 产物',
      candidates[0] === unpacked(rel('dist', 'resources')),
    );
    check(
      '其次 asar 内 dist/resources（存在但 spawn 不了）',
      candidates[1] === rel('dist', 'resources'),
    );
    check(
      '再次 app.asar.unpacked 下的 resources 产物',
      candidates[2] === unpacked(rel('resources')),
    );
    check(
      '最后 asar 内 resources',
      candidates[3] === rel('resources'),
    );
  }

  // ---------- 矩阵之外的组合必须被拒绝，而不是猜一个目录 ----------
  check('darwin/x64 不在矩阵内', corePlatformDir('darwin' as NodeJS.Platform, 'x64') === null);
  check('win32/ia32 不在矩阵内', corePlatformDir('win32', 'ia32') === null);
  check(
    '矩阵外的平台没有候选路径',
    coreBinaryCandidates('/ext', 'darwin' as NodeJS.Platform, 'x64').length === 0,
  );

  // ---------- 产物落位目录 ----------
  // 宿主平台 / 架构那一份必须在：开发机上没建产物就起不了 Core，standalone 系列会静默
  // skip。其余三个也属于打包要携带的平台（`npm run build:core` 默认会一起编，见
  // docs/core/standalone-core.md 第 3.3 节），但交叉编译需要 zig，没装 / 新克隆的仓库 /
  // CI 只建了自己那份时允许为空。「允许为空」不等于允许半成品：目录在就必须有产物。
  // 「打包要带的产物齐不齐」由 scripts/verify-core-artifacts.mjs 把关。
  const hostTarget = targets.find(
    (entry) => entry.platform === process.platform && entry.arch === process.arch,
  );
  const alwaysBuilt = new Set(hostTarget ? [hostTarget.dir] : []);
  for (const entry of targets) {
    const dir = path.join(repoRoot(), 'resources', CORE_RESOURCE_DIR, entry.dir);
    const binary = path.join(dir, `${CORE_BINARY_NAME}${entry.ext}`);
    // Core 自带的内置工具：与可执行文件同级（`bundled_tools.rs::tool_candidates` 的定位基准）
    const tools = BUNDLED_TOOLS.map((tool) =>
      bundledToolPath(binary, tool.dir, entry.platform as NodeJS.Platform));
    // 构建指纹：与可执行文件同级（`build-core.mjs` 落位，docs/core/standalone-core.md 第 3.4 节）
    const fingerprint = path.join(dir, CORE_FINGERPRINT_FILE_NAME);
    if (alwaysBuilt.has(entry.dir)) {
      check(`${entry.dir} 已产出 ${CORE_BINARY_NAME}${entry.ext}`, fs.existsSync(binary));
      for (const tool of tools) {
        check(`${entry.dir} 已产出内置工具 ${path.basename(tool)}`, fs.existsSync(tool));
      }
      check(`${entry.dir} 已产出构建指纹`, fs.existsSync(fingerprint));
      // pdb 只在 Windows（MSVC）产物有（行号表在 pdb 里）；缺失即部署缺陷
      // specs/defects/core-pdb-not-deployed.md 的 RT-1，Linux 宿主不检查
      if (entry.platform === 'win32') {
        check(`${entry.dir} 已产出调试符号（pdb）`, fs.existsSync(path.join(dir, `${CORE_BINARY_NAME}.pdb`)));
      }
    } else {
      // 交叉编译目标：目录不存在是预期状态（还没构建），这里只断言「没有半成品」
      // （有目录就必须有产物）
      const hasDir = fs.existsSync(dir);
      check(
        `${entry.dir}（按需构建）没有半成品产物`,
        !hasDir
          || (fs.existsSync(binary) && tools.every((tool) => fs.existsSync(tool)) && fs.existsSync(fingerprint)),
      );
    }
  }

  // ---------- 调试信息段的取舍（docs/core/standalone-core.md 第 3.1 节） ----------
  //
  // release 产物保留符号表（panic 钩子的调用栈要能解析出函数名）、删除 `.debug_*`
  // （运行时不用，却占过 76% 体积，且是被 SFTP 整份上传到远端的那份字节）。
  // 判据写成三条，防的是「为了崩溃诊断顺手改回 strip=true / debug=2」：
  //   1. 两个 crate 的 release profile 都声明 `strip = "debuginfo"`；
  //   2. 都不声明 `strip = true`（那会连符号表一起删，栈退化成裸地址）；
  //   3. 已构建的 Linux 产物实测 `.debug_*` 为 0 且 `.symtab` 非空。
  const releaseProfiles = ['core-rs', 'mount-proxy-rs'].map((crate) => {
    const manifest = fs.readFileSync(path.join(REPO_ROOT, crate, 'Cargo.toml'), 'utf8');
    const match = /\[profile\.release\]([\s\S]*?)(?=\n\[|$)/.exec(manifest);
    return { crate, block: match ? match[1] : '' };
  });
  // 匹配的是**行首的配置项**（去掉注释行）：注释里会提到 `strip = true` 这个反例，
  // 光按子串搜会把解释性文字当成真的配置。
  const activeLines = (block: string): string =>
    block.split(/\r?\n/).filter((line) => !/^\s*#/.test(line)).join('\n');
  check(
    '两个 crate 的 release profile 都声明 strip = "debuginfo"',
    releaseProfiles.every(({ block }) => /^\s*strip\s*=\s*"debuginfo"\s*$/m.test(activeLines(block))),
  );
  check(
    '两个 crate 的 release profile 都没有 strip = true（会连符号表一起删）',
    releaseProfiles.every(({ block }) => !/^\s*strip\s*=\s*true\s*$/m.test(activeLines(block))),
  );
  // asan 必须反向覆写：它要 `.debug_*` 做报告符号化
  const asanProfile = /\[profile\.asan\]([\s\S]*?)(?=\n\[|$)/.exec(
    fs.readFileSync(path.join(REPO_ROOT, 'core-rs', 'Cargo.toml'), 'utf8'),
  );
  check(
    'core-rs 的 asan profile 覆写 strip = "none"（ASAN 报告要 .debug_*）',
    asanProfile !== null && /strip\s*=\s*"none"/.test(asanProfile[1]),
  );

  // 已构建的产物实测：`.debug_*` 为 0 且 `.symtab` 非空。
  //
  // 上面三条读的是 Cargo.toml 的声明，拦不住「声明对了但构建走的是另一条路」
  // （比如某个 profile 名漂移、或产物是从旧 target 目录拷过来的）。这里直接解 ELF
  // 段头——只在已构建该目标时检查，没构建就跳过（与文件存在性断言同一口径）。
  const readElfSections = (file: string): Map<string, number> | null => {
    let buf: Buffer;
    try {
      buf = fs.readFileSync(file);
    } catch {
      return null;
    }
    // 只处理 64 位小端 ELF（本仓库的 Linux 目标都是）
    if (buf.length < 64 || buf[0] !== 0x7f || buf[1] !== 0x45 || buf[2] !== 0x4c || buf[3] !== 0x46) {
      return null;
    }
    if (buf[4] !== 2 || buf[5] !== 1) return null;
    const shoff = Number(buf.readBigUInt64LE(0x28));
    const shentsize = buf.readUInt16LE(0x3a);
    const shnum = buf.readUInt16LE(0x3c);
    const shstrndx = buf.readUInt16LE(0x3e);
    const strOff = Number(buf.readBigUInt64LE(shoff + shstrndx * shentsize + 0x18));
    const sections = new Map<string, number>();
    for (let i = 0; i < shnum; i += 1) {
      const entry = shoff + i * shentsize;
      const nameOff = buf.readUInt32LE(entry);
      let name = '';
      for (let p = strOff + nameOff; buf[p] !== 0; p += 1) name += String.fromCharCode(buf[p]);
      sections.set(name, Number(buf.readBigUInt64LE(entry + 0x20)));
    }
    return sections;
  };
  for (const entry of targets.filter((t) => t.platform === 'linux')) {
    const dir = path.join(REPO_ROOT, 'resources', CORE_RESOURCE_DIR, entry.dir);
    const sections = readElfSections(path.join(dir, `${CORE_BINARY_NAME}${entry.ext}`));
    if (sections === null) continue;
    // `.debug_gdb_scripts` 是链接器写进去的 GDB 脚本指针（x64-linux 实测 34 字节），
    // 不含任何符号 / 行号 / 类型数据，也不是体积项；判据只查真正承载调试信息的段。
    const DEBUG_PAYLOAD_SECTIONS = [
      '.debug_info', '.debug_abbrev', '.debug_str', '.debug_line', '.debug_line_str',
      '.debug_loc', '.debug_ranges', '.debug_rnglists', '.debug_loclists',
      '.debug_aranges', '.debug_addr', '.debug_frame', '.debug_types',
    ];
    const presentDebug = DEBUG_PAYLOAD_SECTIONS
      .filter((name) => (sections.get(name) ?? 0) > 0)
      .map((name) => `${name}=${sections.get(name)}`);
    const symbolBytes = (sections.get('.symtab') ?? 0) + (sections.get('.strtab') ?? 0);
    check(
      `${entry.dir} 产物不含调试信息段（残留：${presentDebug.join('、') || '无'}）`,
      presentDebug.length === 0,
    );
    check(
      `${entry.dir} 产物保留符号表（.symtab + .strtab = ${Math.round(symbolBytes / 1024)}KB）`,
      symbolBytes > 0,
    );
  }

  finish();
}

runTests('core-platform-matrix', run);
