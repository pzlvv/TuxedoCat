import * as fs from 'fs';
import * as os from 'os';
import * as path from 'path';
import {
  cleanupHtmlTempFiles,
  htmlTempRoot,
  removeHtmlTempFile,
  sanitizeHtmlTempName,
  writeHtmlTempFile,
} from '../../electron/htmlTempFiles';
import { EXTENSION_NAME } from '../config/project';
import { createChecker, runTests } from './helpers/harness';

/**
 * 远程 / Overlay HTML 的临时落盘（specs/071 FR-003）。
 *
 * 覆盖点：文件名清洗（保留 basename 与中文 / 空格，替换 Windows 非法字符，空名兜底）、
 * 每次打开独立副本、字节原样落盘、单次回滚（浏览器拉起失败）、退出清理（含空根目录，
 * 根目录里还有其它副本时不误删）。根目录经 baseDir 注入，不碰真实系统临时根。
 *
 * 运行方式：npm run test:unit -- htmlTempFiles
 */

runTests('htmlTempFiles', async () => {
  const { check, finish } = createChecker();

  check('普通文件名原样保留', sanitizeHtmlTempName('index.html') === 'index.html');
  check('中文与空格保留', sanitizeHtmlTempName('报告 1.html') === '报告 1.html');
  check('Windows 非法字符替换为下划线', sanitizeHtmlTempName('a:b?c|d*e.html') === 'a_b_c_d_e.html');
  check('只取 basename（挡住路径分隔符）', sanitizeHtmlTempName('/tmp/x/page.html') === 'page.html');
  check('反斜杠路径同样只取 basename', sanitizeHtmlTempName('C:\\tmp\\page.html') === 'page.html');
  check(
    '空名 / 点号兜底 index.html',
    sanitizeHtmlTempName('') === 'index.html' && sanitizeHtmlTempName('..') === 'index.html',
  );

  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'tuxedo-htmltemp-'));
  try {
    check(
      '根目录使用产品身份目录名（不落字面量）',
      htmlTempRoot(base) === path.join(base, `${EXTENSION_NAME}-html-open`),
    );

    const bytes = Buffer.from('<!doctype html><p>报告 1</p>\n', 'utf8');
    const first = await writeHtmlTempFile('报告 1.html', bytes, base);
    const second = await writeHtmlTempFile('报告 1.html', bytes, base);
    check('落盘文件在注入的根目录下', first.startsWith(`${htmlTempRoot(base)}${path.sep}`));
    check('临时副本保留原 basename', path.basename(first) === '报告 1.html');
    check('临时副本字节原样落盘', fs.readFileSync(first).equals(bytes));
    check('每次打开生成独立的新文件', first !== second && fs.existsSync(second));

    removeHtmlTempFile(first);
    check('单次回滚删掉文件与所在子目录', !fs.existsSync(first) && !fs.existsSync(path.dirname(first)));
    check('单次回滚不影响另一副本', fs.existsSync(second));

    cleanupHtmlTempFiles();
    check('退出清理删掉未回滚的副本与子目录', !fs.existsSync(second) && !fs.existsSync(path.dirname(second)));
    check('退出清理后空根目录一并移除', !fs.existsSync(htmlTempRoot(base)));

    // 根目录里还有未登记的文件（并发运行的另一实例 / 外部残留）：只删本进程创建的，不删根
    const foreignDir = path.join(htmlTempRoot(base), 'foreign');
    fs.mkdirSync(foreignDir, { recursive: true });
    const foreign = path.join(foreignDir, 'other.html');
    fs.writeFileSync(foreign, 'foreign');
    const third = await writeHtmlTempFile('index.html', bytes, base);
    cleanupHtmlTempFiles();
    check('退出清理不误删其它实例的文件', !fs.existsSync(third) && fs.existsSync(foreign));
    check('根目录非空时保留根目录', fs.existsSync(htmlTempRoot(base)));
  } finally {
    // 兜底清理（断言失败时也不留残留）
    cleanupHtmlTempFiles();
    fs.rmSync(base, { recursive: true, force: true });
  }

  finish();
});
