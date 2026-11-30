/**
 * abort 按钮三态推导单测（`docs/features/abort-button.md` FR-001 / FR-004）。
 *
 * 根事实 → 颜色 / 可点性的唯一实现是 `src/host/abortButtonState.ts` 的纯函数，
 * webview 与测试共用它，不在组件里另写一遍 `if`。
 *
 * 运行方式：npm run test:all -- abort-button-state
 */

import * as assert from 'assert';
import { abortHoverTipEnabled, resolveAbortButtonState, type AbortButtonFacts } from '../host/abortButtonState';
import { createChecker, runTests } from './helpers/harness';

function facts(overrides: Partial<AbortButtonFacts> = {}): AbortButtonFacts {
  return {
    queryRunning: false,
    compacting: false,
    backgroundRunning: false,
    subAgentRunning: false,
    workMode: 'normal',
    ...overrides,
  };
}

async function run(): Promise<void> {
  const { check, finish } = createChecker();

  assert.equal(resolveAbortButtonState(facts()), 'none', '全空 → 灰色');
  check('全空 → none（灰）', true);

  assert.equal(resolveAbortButtonState(facts({ queryRunning: true })), 'query', '查询在跑 → 红色');
  assert.equal(resolveAbortButtonState(facts({ compacting: true })), 'query', '压缩中 → 红色');
  check('前台有工作 → query（红）', true);

  assert.equal(
    resolveAbortButtonState(facts({ backgroundRunning: true })),
    'background',
    '只剩后台任务 → 黄色',
  );
  assert.equal(
    resolveAbortButtonState(facts({ subAgentRunning: true })),
    'background',
    '只剩子代理 → 黄色',
  );
  assert.equal(
    resolveAbortButtonState(facts({ backgroundRunning: true, subAgentRunning: true })),
    'background',
    '后台任务 + 子代理 → 黄色',
  );
  check('前台空闲但有后台 / 子代理 → background（黄）', true);

  // 前台优先：即使还有后台任务 / 子代理，只要前台在跑就是红色
  assert.equal(
    resolveAbortButtonState(
      facts({ queryRunning: true, backgroundRunning: true, subAgentRunning: true }),
    ),
    'query',
    '前台在跑优先于后台',
  );
  check('前台优先于后台', true);

  // spin 模式没有 query engine：父会话的消费循环被 SpinLoop 占用，快照里的
  // queryRunning 为真，但跑的不是 query engine——归黄色档，只用于中止 spin 的子代理；
  // 循环结束 / 恢复态全空闲回灰（spin 单向，workMode 不退出）
  assert.equal(
    resolveAbortButtonState(facts({ workMode: 'spin', queryRunning: true })),
    'background',
    'SpinLoop 占用消费循环 → 黄色（queryRunning 不表达「中止查询」）',
  );
  assert.equal(
    resolveAbortButtonState(facts({ workMode: 'spin', compacting: true })),
    'background',
    'spin 且压缩中 → 黄色',
  );
  assert.equal(
    resolveAbortButtonState(facts({ workMode: 'spin', backgroundRunning: true, subAgentRunning: true })),
    'background',
    'spin 且有后台 / 子代理 → 黄色',
  );
  assert.equal(
    resolveAbortButtonState(facts({ workMode: 'spin' })),
    'none',
    '循环结束 / 恢复态全空闲 → 灰色（docs/features/abort-button.md FR-001）',
  );
  check('spin 模式：SpinLoop 在跑 → background（黄），全空闲 → none（灰）', true);

  // spin 的子对话不支持 abort（docs/features/abort-button.md FR-002 / FR-003）：
  // 父会话为 spin 即恒灰，前台在跑也不例外；普通子对话与 parentWorkMode 未到达不受影响
  assert.equal(
    resolveAbortButtonState(facts({ queryRunning: true, parentWorkMode: 'spin' })),
    'none',
    'spin 子对话前台在跑也置灰',
  );
  assert.equal(
    resolveAbortButtonState(facts({ subAgentRunning: true, parentWorkMode: 'spin' })),
    'none',
    'spin 子对话只剩后台 / 子代理同样置灰',
  );
  assert.equal(
    resolveAbortButtonState(facts({ queryRunning: true, parentWorkMode: 'normal' })),
    'query',
    '普通子对话不受 parentWorkMode 影响',
  );
  assert.equal(
    resolveAbortButtonState(facts({ queryRunning: true })),
    'query',
    'parentWorkMode 未到达（非子对话 / 列表未刷新）不抑制',
  );
  check('spin 子对话 → none（灰，parentWorkMode = spin）', true);

  // 悬停明细浮层的启用判定（FR-004）：可点（红 / 黄）+ 有明细
  assert.equal(abortHoverTipEnabled('query', true), true, '红色态有后台明细 → 出浮层');
  assert.equal(abortHoverTipEnabled('background', true), true, '黄色态有明细 → 出浮层');
  assert.equal(abortHoverTipEnabled('query', false), false, '红色态无明细 → 不出浮层（保留 title）');
  assert.equal(abortHoverTipEnabled('background', false), false, '黄色态无明细 → 不出浮层');
  assert.equal(abortHoverTipEnabled('none', true), false, '灰态不可点 → 不出浮层');
  assert.equal(abortHoverTipEnabled('none', false), false, '灰态无明细 → 不出浮层');
  check('悬停明细浮层启用：可点（红 / 黄）且有明细', true);

  finish();
}

runTests('abortButtonState', run);
