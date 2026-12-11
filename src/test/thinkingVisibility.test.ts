/**
 * 收尾时 thinking 是否熄灭的纯判定（docs/hosts/webview-ui.md 第 6 节）。
 *
 * 一次查询由多个 LLM 轮次组成，轮次之间夹着工具批次与压缩；这两处收尾写在各自的
 * handler 里，如果各自「无条件熄灭」，工具卡片风车熄灭之后到下一轮 `aiBegin` 之间
 * 就会出现没有任何进行中指示的窗口。判定抽成纯函数后可以直接单测。
 *
 * 运行方式：npm run test:unit -- thinkingVisibility
 */

import { shouldShowThinkingAfterCompact, shouldShowThinkingForWorkMode } from '../webview/thinkingVisibility';
import { createChecker, runTests } from './helpers/harness';

runTests('thinkingVisibility', () => {
  const { check, finish } = createChecker();

  // ── RT-1：自动压缩收尾（压缩前查询仍在进行）后保持点亮 ──
  check(
    '自动压缩收尾（压缩前有活跃查询、查询仍在跑）→ 保持 thinking'
      + `（实际：${shouldShowThinkingAfterCompact(true, true)}）`,
    shouldShowThinkingAfterCompact(true, true) === true,
  );
  check(
    '自动压缩收尾（运行时快照未到达）→ 不否决，维持快照判据'
      + `（实际：${shouldShowThinkingAfterCompact(true, undefined)}）`,
    shouldShowThinkingAfterCompact(true, undefined) === true,
  );

  // ── RT-2：手动压缩（压缩前没有活跃查询）收尾后必须熄灭 ──
  check(
    '手动压缩收尾（压缩前无活跃查询）→ 熄灭 thinking'
      + `（实际：${shouldShowThinkingAfterCompact(false, false)}）`,
    shouldShowThinkingAfterCompact(false, false) === false,
  );

  // ── RT-3：运行时事实一票否决（快照陈旧、core 已 idle）──
  // specs/defects/thinking-stays-lit-after-compact-when-idle.md
  check(
    '快照说有活跃查询但运行时 queryRunning=false → 否决，熄灭 thinking'
      + `（实际：${shouldShowThinkingAfterCompact(true, false)}）`,
    shouldShowThinkingAfterCompact(true, false) === false,
  );
  check(
    '快照无活跃查询且运行时 queryRunning=true → 仍熄灭（否决只单向）'
      + `（实际：${shouldShowThinkingAfterCompact(false, true)}）`,
    shouldShowThinkingAfterCompact(false, true) === false,
  );

  // ── spin 主对话：消费循环被 SpinLoop 占用但父对话不发起 LLM 轮次（US-39），
  // thinking 是误报，恒为假；普通会话照常显示 ──
  check(
    'spin 主对话 → 不显示 thinking（实际：' + `${shouldShowThinkingForWorkMode(true, 'spin')}）`,
    shouldShowThinkingForWorkMode(true, 'spin') === false,
  );
  check(
    '普通会话 → 照常显示 thinking（实际：'
      + `${shouldShowThinkingForWorkMode(true, 'normal')} / ${shouldShowThinkingForWorkMode(false, 'normal')}）`,
    shouldShowThinkingForWorkMode(true, 'normal') === true
      && shouldShowThinkingForWorkMode(false, 'normal') === false,
  );

  finish();
});
