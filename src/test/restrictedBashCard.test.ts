/**
 * 被 `restricted` 闸门拦下的 Bash 卡片判定（`docs/hosts/webview-ui.md` 第 11 节
 * 「被 restricted 闸门拦下的 Bash 卡片」）。
 *
 * 守护两件事：
 * - 判据三条件（Bash / fail / 输出逐字等于闸门文案）缺一不可——少任何一条都会把
 *   正常卡片（打印了同款文案的成功命令、RemoteBash、仍在执行的调用）误隐藏；
 * - 文案字面量与 `core-rs/src/tools.rs` 的 `BASH_RESTRICTED_SLEEP_MESSAGE` 逐字相等：
 *   它是跨语言常量（TS 侧一份用于判据，Rust 侧一份是模型面文案），core 改了文案而
 *   webview 没跟上会在这里红，而不是静默退化成「被拦的卡片又渲染出来」。
 *
 * 运行方式：npm run test:unit -- restricted-bash-card
 */

import * as assert from 'assert';
import * as fs from 'fs';
import * as path from 'path';
import {
  BASH_RESTRICTED_SLEEP_MESSAGE,
  isRestrictedBlockedBash,
} from '../webview/restrictedBashCard';
import { createChecker, runTests } from './helpers/harness';

const REPO_ROOT = path.resolve(__dirname, '..', '..', '..');

/**
 * 取出 `core-rs/src/tools.rs` 里某个 `const <name>: &str = "…";` 的字符串值。
 *
 * 只实现这条消息用到的两种写法：行尾反斜杠续行（连同下一行前导空白一起丢弃）与
 * 常见单字符转义。找不到常量或遇到不认识的转义直接断言失败，不静默返回空串。
 */
function extractRustStrConst(source: string, name: string): string {
  const text = source.replace(/\r\n/g, '\n');
  const marker = `const ${name}: &str = "`;
  const start = text.indexOf(marker);
  assert.ok(start >= 0, `core-rs/src/tools.rs 里找不到常量 ${name}`);
  const escapes: Record<string, string> = {
    n: '\n',
    t: '\t',
    r: '\r',
    '"': '"',
    "'": "'",
    '\\': '\\',
  };
  let out = '';
  let i = start + marker.length;
  while (i < text.length) {
    const ch = text[i];
    if (ch === '"') return out;
    if (ch !== '\\') {
      out += ch;
      i += 1;
      continue;
    }
    const next = text[i + 1];
    if (next === '\n') {
      // Rust 续行：反斜杠 + 换行 + 后续前导空白全部丢弃
      i += 2;
      while (i < text.length && (text[i] === ' ' || text[i] === '\t')) i += 1;
      continue;
    }
    const mapped = escapes[next];
    assert.ok(mapped !== undefined, `未支持的 Rust 字符串转义：\\${next}`);
    out += mapped;
    i += 2;
  }
  assert.fail(`常量 ${name} 的字符串字面量没有收尾引号`);
}

async function run(): Promise<void> {
  const { check, finish } = createChecker();

  // ---------------- RT-1：与 core 闸门文案逐字一致 ----------------

  const toolsRs = fs.readFileSync(path.join(REPO_ROOT, 'core-rs', 'src', 'tools.rs'), 'utf8');
  const rustMessage = extractRustStrConst(toolsRs, 'BASH_RESTRICTED_SLEEP_MESSAGE');
  check(
    'RT-1 卡片判定文案与 core-rs/src/tools.rs 的 BASH_RESTRICTED_SLEEP_MESSAGE 逐字相等',
    rustMessage === BASH_RESTRICTED_SLEEP_MESSAGE,
  );

  // ---------------- RT-2：三条件齐备才隐藏 ----------------

  check(
    'RT-2 Bash + fail + 闸门文案 → 不渲染卡片',
    isRestrictedBlockedBash('Bash', 'fail', BASH_RESTRICTED_SLEEP_MESSAGE),
  );
  check(
    'RT-2 命令输出末尾多一个换行仍判命中（文案外只有空白）',
    isRestrictedBlockedBash('Bash', 'fail', `${BASH_RESTRICTED_SLEEP_MESSAGE}\n`),
  );

  // ---------------- RT-3：少任一条件都不隐藏 ----------------

  check(
    'RT-3 仍在执行（running）的 Bash 卡片照常渲染',
    !isRestrictedBlockedBash('Bash', 'running', BASH_RESTRICTED_SLEEP_MESSAGE),
  );
  check(
    'RT-3 成功的 Bash 命令打印了同款文案（cat 源文件）照常渲染',
    !isRestrictedBlockedBash('Bash', 'success', BASH_RESTRICTED_SLEEP_MESSAGE),
  );
  check(
    'RT-3 失败的 Bash 命令（别的失败文案）照常渲染',
    !isRestrictedBlockedBash('Bash', 'fail', 'bash: foo: command not found'),
  );
  check(
    'RT-3 RemoteBash 没有 restricted 入参、固定不受闸门约束：同文案也照常渲染',
    !isRestrictedBlockedBash('RemoteBash', 'fail', BASH_RESTRICTED_SLEEP_MESSAGE),
  );
  check(
    'RT-3 输出为空（状态尚未带内容）照常渲染',
    !isRestrictedBlockedBash('Bash', 'fail', undefined),
  );

  finish();
}

runTests('restrictedBashCard', run);
