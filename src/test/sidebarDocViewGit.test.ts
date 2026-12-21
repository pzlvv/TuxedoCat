import { execFile } from 'child_process';
import * as fs from 'fs';
import * as os from 'os';
import * as path from 'path';
import { promisify } from 'util';
import {
  collectGitEntries,
  collectRecordEntries,
  localGitRunner,
  probeGitWorkspace,
} from '../../electron/sidebarDocView';
import { createChecker, runTests } from './helpers/harness';

/**
 * 文档视图 git 口径的真实仓库端到端（`localGitRunner` + `collectGitEntries`）：
 * 修改 / 纯重命名保留为 R / 未跟踪计行 / 二进制行数留空 / 删除过滤 / .gitignore /
 * 无 HEAD 新仓 / 探测分流。环境无 git 时整组跳过（产品本身硬依赖 git，此分支只是护栏）。
 *
 * 运行方式：npm run test:all -- sidebarDocViewGit
 */

const exec = promisify(execFile);

async function git(cwd: string, ...args: string[]): Promise<void> {
  await exec('git', ['-C', cwd, ...args], { windowsHide: true });
}

function writeLines(file: string, lines: string[]): void {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, lines.join('\n') + '\n');
}

async function gitAvailable(): Promise<boolean> {
  try {
    await exec('git', ['--version'], { windowsHide: true });
    return true;
  } catch {
    return false;
  }
}

runTests('sidebarDocViewGit', async () => {
  const { check, finish, markSkipped } = createChecker();
  if (!(await gitAvailable())) {
    markSkipped('环境无 git：真实仓库用例未验证');
    finish();
    return;
  }

  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'sidebar-docview-git-'));
  try {
    // —— 仓一：常规变更（修改 / 纯重命名 / 删除 / 未跟踪 / 忽略）——
    await git(root, 'init', '-q');
    await git(root, 'config', 'user.email', 't@t');
    await git(root, 'config', 'user.name', 't');
    writeLines(path.join(root, 'docs/a.md'), ['a1', 'a2', 'a3']);
    writeLines(path.join(root, 'b.md'), ['b1', 'b2']);
    writeLines(path.join(root, 'gone/d.md'), ['d1']);
    writeLines(path.join(root, 'keep.txt'), ['x']);
    writeLines(path.join(root, '.gitignore'), ['ignored.md']);
    await git(root, 'add', '-A');
    await git(root, 'commit', '-q', '-m', 'base');

    writeLines(path.join(root, 'docs/a.md'), ['a1', 'a3', 'n1', 'n2']); // -1 / +2
    await git(root, 'mv', 'b.md', 'c.md'); // 纯重命名：保留为 R 行（specs/055 FR-003）
    fs.rmSync(path.join(root, 'gone/d.md')); // 删除：过滤
    writeLines(path.join(root, 'new.md'), ['x', 'y', 'z']); // 未跟踪：+3/-0
    writeLines(path.join(root, 'ignored.md'), ['i']); // 被忽略：不出现

    const runner = localGitRunner(root);
    const probe = await probeGitWorkspace(runner);
    const result = await collectGitEntries(runner);
    const listed = result.ok
      ? result.entries.map((e) => `${e.path} +${e.plus}/-${e.minus} ${e.status}${e.oldPath ? `<${e.oldPath}` : ''}`)
      : [];
    check('真实仓：修改 / 未跟踪 / 纯重命名的状态与行数，删除与忽略不出现',
      probe === 'yes'
      && result.ok === true
      && listed.join('|') === 'c.md +0/-0 R<b.md|docs/a.md +2/-1 M|new.md +3/-0 A');

    // 二进制（git --numstat 给 `-`）：保留为 M / R 行，行数为 null（界面留空）
    const pngBytes = (tag: number): Buffer => Buffer.from([
      0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, tag,
    ]);
    fs.writeFileSync(path.join(root, 'logo.png'), pngBytes(1));
    fs.writeFileSync(path.join(root, 'icon.png'), pngBytes(2));
    await git(root, 'add', 'logo.png', 'icon.png');
    await git(root, 'commit', '-q', '-m', 'add binary fixtures');
    fs.writeFileSync(path.join(root, 'logo.png'), pngBytes(3)); // 修改
    await git(root, 'mv', 'icon.png', 'icon2.png'); // 纯重命名
    fs.writeFileSync(path.join(root, 'untracked.png'), pngBytes(4)); // 未跟踪
    const binaryResult = await collectGitEntries(runner, 'all');
    const logo = binaryResult.ok
      ? binaryResult.entries.find((e) => e.path === 'logo.png')
      : undefined;
    const icon = binaryResult.ok
      ? binaryResult.entries.find((e) => e.path === 'icon2.png')
      : undefined;
    const untracked = binaryResult.ok
      ? binaryResult.entries.find((e) => e.path === 'untracked.png')
      : undefined;
    check('真实仓：二进制修改 / 重命名保留为 M / R 行，行数为 null',
      logo?.status === 'M' && logo.plus === null && logo.minus === null
      && icon?.status === 'R' && icon.oldPath === 'icon.png'
      && icon.plus === null && icon.minus === null);
    check('真实仓：未跟踪二进制保留为 A 行，行数为 null',
      untracked?.status === 'A' && untracked.plus === null && untracked.minus === null);

    // 已暂存的新文件（HEAD 里没有该路径）状态是 A，不是 M（specs/055 AC-2）
    writeLines(path.join(root, 'staged-new.md'), ['s1', 's2']);
    await git(root, 'add', 'staged-new.md');
    const stagedResult = await collectGitEntries(runner);
    const stagedEntry = stagedResult.ok
      ? stagedResult.entries.find((e) => e.path === 'staged-new.md')
      : undefined;
    check('真实仓：已暂存的新文件状态为 A（HEAD 里没有该路径）',
      stagedEntry?.status === 'A' && stagedEntry.plus === 2 && stagedEntry.minus === 0);

    // 跨类型重命名在 doc scope 下只看到新一侧 → A（specs/055 边界第 1 条）
    await git(root, 'reset', '-q');
    await git(root, 'mv', 'keep.txt', 'moved.md');
    const crossType = await collectGitEntries(runner, 'doc');
    const movedEntry = crossType.ok
      ? crossType.entries.find((e) => e.path === 'moved.md')
      : undefined;
    check('真实仓：跨类型重命名在 doc scope 下呈现为 A',
      movedEntry?.status === 'A');

    const record = await collectRecordEntries(
      ['docs/a.md', 'gone/d.md', 'c.md'],
      runner.exists,
    );
    check('记录口径：现存条目保留（无行数），已删除过滤',
      record.map((e) => `${e.path}:${e.plus}`).join('|') === 'c.md:null|docs/a.md:null');

    // —— 仓一（续）：文件名需要 git 的 C 风格引号转义（引号 / 制表符）——
    // `core.quotepath=false` 只关掉非 ASCII 的八进制转义；含 `"`、`\`、制表符、换行的
    // 路径仍然被双引号包裹并逐字符转义。未反转义时回查存在性必然失败，条目整条消失。
    //
    // 只在文件系统真的允许这些名字的平台上造这种文件：Windows 的 `CreateFile` 不接受
    // `"` 与控制字符（实测 ENOENT），造不出来就测不到「git 输出的引号被反转义」这一环。
    // 反转义本身是纯函数，`src/test/sidebarDocView.test.ts` 的 `unquoteGitPath` 用例
    // 已在所有平台锁定（`"\\303\\274n.md"` / `"ctl\\001x.md"` / 未知转义按字面保留）。
    const allowsControlCharsInNames = process.platform !== 'win32';
    if (allowsControlCharsInNames) {
      const quotedName = 'quo"te.md';
      const tabName = 'tab\tname.md';
      writeLines(path.join(root, quotedName), ['q1', 'q2']);
      writeLines(path.join(root, tabName), ['t1']);
      const quotedResult = await collectGitEntries(runner);
      const quotedListed = quotedResult.ok ? quotedResult.entries.map((e) => `${e.path} +${e.plus}/-${e.minus}`) : [];
      check('真实仓：含引号 / 制表符的文件名同样列出（C 风格引号被反转义）',
        quotedListed.includes(`${quotedName} +2/-0`) && quotedListed.includes(`${tabName} +1/-0`));
    } else {
      markSkipped('当前平台的文件系统不允许文件名含 `"` / 控制字符（Windows），该分支由 unquoteGitPath 纯函数用例覆盖');
    }

    // —— 仓二：无 HEAD 新仓（已暂存按全文计）——
    const unborn = fs.mkdtempSync(path.join(os.tmpdir(), 'sidebar-docview-unborn-'));
    try {
      await git(unborn, 'init', '-q');
      await git(unborn, 'config', 'user.email', 't@t');
      await git(unborn, 'config', 'user.name', 't');
      writeLines(path.join(unborn, 'staged.md'), ['s1', 's2', 's3', 's4', 's5']);
      writeLines(path.join(unborn, 'u.md'), ['u1', 'u2']);
      await git(unborn, 'add', 'staged.md');
      const unbornResult = await collectGitEntries(localGitRunner(unborn));
      const unbornListed = unbornResult.ok
        ? unbornResult.entries.map((e) => `${e.path} +${e.plus}/-${e.minus}`)
        : [];
      check('无 HEAD 新仓：已暂存与未跟踪都按全文行数计',
        unbornListed.join('|') === 'staged.md +5/-0|u.md +2/-0');
    } finally {
      fs.rmSync(unborn, { recursive: true, force: true });
    }

    // —— 仓三：工作区是仓库子目录（改动行必须是工作区相对路径）——
    // 缺陷 `specs/defects/remote-change-list-n-plus-one-round-trips.md`：git 默认输出
    // 仓库根相对路径，而存在性过滤按工作区根解析——`sub/x.md` 被当成不存在整条丢掉，
    // 用户只看到未跟踪文件。修复后 diff 带 `--relative`，两条口径都输出工作区相对。
    const subRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'sidebar-docview-sub-'));
    try {
      await git(subRoot, 'init', '-q');
      await git(subRoot, 'config', 'user.email', 't@t');
      await git(subRoot, 'config', 'user.name', 't');
      writeLines(path.join(subRoot, 'sub/x.md'), ['a1']);
      await git(subRoot, 'add', '-A');
      await git(subRoot, 'commit', '-q', '-m', 'base');
      writeLines(path.join(subRoot, 'sub/x.md'), ['a1', 'a2', 'a3']);
      writeLines(path.join(subRoot, 'sub/new.md'), ['n1']);

      const subResult = await collectGitEntries(localGitRunner(path.join(subRoot, 'sub')), 'all');
      const subListed = subResult.ok
        ? subResult.entries.map((e) => `${e.path} +${e.plus}/-${e.minus}`)
        : [];
      check('子目录工作区：改动行的路径是工作区相对',
        subResult.ok === true && subListed.join('|') === 'new.md +1/-0|x.md +2/-0');
    } finally {
      fs.rmSync(subRoot, { recursive: true, force: true });
    }

    // —— 非 git 目录：探测分流到记录口径 ——
    const plain = fs.mkdtempSync(path.join(os.tmpdir(), 'sidebar-docview-plain-'));
    try {
      const plainProbe = await probeGitWorkspace(localGitRunner(plain));
      check('非 git 目录探测为 no（分流记录口径）', plainProbe === 'no');
    } finally {
      fs.rmSync(plain, { recursive: true, force: true });
    }
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }

  finish();
});
