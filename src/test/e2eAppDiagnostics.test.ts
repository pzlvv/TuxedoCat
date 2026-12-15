/**
 * 失败现场取证（`e2e/helpers/appDiagnostics.ts`）的口径。
 *
 * 为什么值得单测：这层只在**用例已经失败**时才执行——它自己出 bug 没有任何人会发现
 * （失败用例本来就在报错），而它承担两件不可错的事：
 * 1. **脱敏**：取证走 stdout，CI 日志是公开的（`e2e/README.md`「凭证不进 artifact」）；
 * 2. **有上限**：不限量打印会把 job 日志淹掉，真证据反而看不见。
 *
 * 只测纯函数：`PageTimeline` 要真实 CDP，归 e2e 车道自己验（`e2e/README.md`
 * 「[失败现场取证](../e2e/README.md#失败现场取证)」）。
 */

import * as assert from 'assert';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
import { CONFIG_DIR_NAME, LOG_FILE_NAME } from '../config/project';
import {
  describePageUrl,
  formatDiagnosticsReport,
  readAppLogExcerpt,
  redactSecrets,
  selectLifecycleLines,
  tailLines,
} from '../../e2e/helpers/appDiagnostics';
import { runCases } from './helpers/harness';

runCases('e2e 失败取证', [
  {
    name: 'describePageUrl：视图种类归一（时间线要短）',
    run: () => {
      assert.strictEqual(describePageUrl('file:///x/dist/webview/index.html'), 'webview');
      assert.strictEqual(describePageUrl('file:///x/dist/sidebar/index.html'), 'sidebar');
      assert.strictEqual(describePageUrl('file:///x/dist/titlebar/index.html'), 'titlebar');
      assert.strictEqual(describePageUrl('data:text/html;charset=utf-8,%3Chtml%3E'), 'data(占位页/消息框)');
      assert.strictEqual(describePageUrl('about:blank'), 'about:blank');
      const longUrl = `https://example.test/${'a'.repeat(200)}`;
      const described = describePageUrl(longUrl);
      assert.ok(described.length <= 80, `长 URL 必须截断，实际 ${described.length} 字符`);
      assert.ok(described.endsWith('...'));
    },
  },
  {
    name: 'selectLifecycleLines：只留生命周期行，丢消息流噪音',
    run: () => {
      const kept = selectLifecycleLines([
        '[workspace-tab] connection lost: ssh://h/p (read ECONNRESET)',
        '[chat-view] render-process-gone: reason=crashed exitCode=139',
        '[main] workspace unavailable: ssh://h/p (boom)',
        '[WebviewMessageHandler] Received from webview: submitMessage',
        'tool output line that has nothing to do with lifecycle',
      ]);
      assert.deepStrictEqual(kept, [
        '[workspace-tab] connection lost: ssh://h/p (read ECONNRESET)',
        '[chat-view] render-process-gone: reason=crashed exitCode=139',
        '[main] workspace unavailable: ssh://h/p (boom)',
      ]);
    },
  },
  {
    name: 'selectLifecycleLines：提交链路的落定行留证（区分「没到宿主」与「已进引擎」）',
    run: () => {
      const kept = selectLifecycleLines([
        '[WebviewMessageHandler] User message received for session s1 (queue path)',
        '[WebviewMessageHandler] Received from webview: submitMessage',
        '[WebviewMessageHandler] 丢弃一条已受理但没有可用视图的消息（session=s1）：需要部署挂载代理',
        '[INFO] [pid:1] [WebviewMessageHandler] 提交裁决失败（session=s1）：boom',
      ]);
      assert.deepStrictEqual(kept, [
        '[WebviewMessageHandler] User message received for session s1 (queue path)',
        '[WebviewMessageHandler] 丢弃一条已受理但没有可用视图的消息（session=s1）：需要部署挂载代理',
        '[INFO] [pid:1] [WebviewMessageHandler] 提交裁决失败（session=s1）：boom',
      ]);
    },
  },
  {
    name: 'tailLines：行数与字符数双上限，保留尾部',
    run: () => {
      const many = Array.from({ length: 500 }, (_, i) => `line-${i}`);
      const tail = tailLines(many);
      assert.strictEqual(tail.length, 160, '默认行数上限 160');
      assert.strictEqual(tail[tail.length - 1], 'line-499', '保留的是尾部');

      const long = Array.from({ length: 20 }, () => 'x'.repeat(4_000));
      const bounded = tailLines(long);
      const total = bounded.reduce((sum, line) => sum + line.length + 1, 0);
      assert.ok(total <= 32_000, `字符上限应生效，实际 ${total}`);
      assert.ok(bounded.length > 0, '截断后仍要有内容');
    },
  },
  {
    name: 'redactSecrets：明文与 URI 编码形态都替换成 ***',
    run: () => {
      const secret = 'p@ss word/1';
      const encoded = encodeURIComponent(secret);
      const text = `fill(${secret}) url=${encoded} other=keep`;
      const redacted = redactSecrets(text, [secret]);
      assert.ok(!redacted.includes(secret), '明文口令不得出现');
      assert.ok(!redacted.includes(encoded), 'URI 编码形态不得出现');
      assert.ok(redacted.includes('***'));
      assert.ok(redacted.includes('other=keep'), '无关文本不受影响');
    },
  },
  {
    name: 'readAppLogExcerpt：按 <home>/<configDir>/logs/<logFile> 读并过滤',
    run: () => {
      const homeDir = fs.mkdtempSync(path.join(os.tmpdir(), 'tc-diag-'));
      try {
        const logDir = path.join(homeDir, CONFIG_DIR_NAME, 'logs');
        fs.mkdirSync(logDir, { recursive: true });
        fs.writeFileSync(
          path.join(logDir, LOG_FILE_NAME),
          [
            '[INFO] [pid:1] [workspace-tab] connection ready: /w',
            '[INFO] [pid:1] [host] Received from webview: submitMessage',
            '[ERROR] [pid:1] [chat-view] render-process-gone: reason=oom exitCode=9',
          ].join('\n'),
        );
        const excerpt = readAppLogExcerpt(homeDir);
        assert.strictEqual(excerpt.totalLines, 3);
        assert.strictEqual(excerpt.lines.length, 2, '只留生命周期行');
        assert.ok(excerpt.lines[1].includes('render-process-gone'));
        // 目录不存在（应用没起来 / 已被清理）不抛错
        assert.deepStrictEqual(readAppLogExcerpt(path.join(homeDir, 'missing')).lines, []);
      } finally {
        fs.rmSync(homeDir, { recursive: true, force: true });
      }
    },
  },
  {
    name: 'formatDiagnosticsReport：各段齐全、上限生效、脱敏生效',
    run: () => {
      const secret = 'sudo-p@ss';
      const lines = formatDiagnosticsReport(
        {
          label: 'remoteSshExecution › 断连重连（failed）',
          connected: true,
          pages: ['about:blank', 'webview', 'titlebar'],
          homeDir: '/tmp/home',
          timeline: ['+1ms open webview', '+2ms close webview ws=ssh://h/p', '+3ms crash webview'],
          // 品牌字面量只在 src/config/project.json 与 package.json 里出现，路径由常量拼
          logFile: path.join('/tmp/home', CONFIG_DIR_NAME, 'logs', LOG_FILE_NAME),
          logTotalLines: 400,
          // 现场看的是尾部：真证据（崩溃原因）在最后，前面的噪音要被上限吃掉
          logLines: [
            ...Array.from({ length: 300 }, (_, i) => `[workspace-tab] line-${i}`),
            `[chat-view] render-process-gone: reason=crashed exitCode=139 password=${secret}`,
          ],
          outputTotalLines: 900,
          outputLines: ['[main] workspace unavailable: ssh://h/p (boom)'],
        },
        [secret],
      );
      const text = lines.join('\n');
      assert.ok(!text.includes(secret), '口令不得出现在取证输出里');
      assert.ok(text.includes('[e2e-diag] browser.connected=true pages=3'));
      assert.ok(text.includes('+3ms crash webview'), '时间线必须打出来');
      assert.ok(text.includes('render-process-gone'), '应用日志必须打出来');
      assert.ok(text.includes('workspace unavailable'), '应用输出必须打出来');
      // 300 行日志被截到上限：报告行数应远小于「全量 + 其它段」
      assert.ok(lines.length < 200, `报告行数应受上限约束，实际 ${lines.length}`);
    },
  },
]);
