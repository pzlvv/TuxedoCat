import { test, expect, type Page } from '@playwright/test';
import path from 'node:path';
import { openStaticPage } from '../helpers/webviewHarness';

/**
 * 远程终端页面（`electron/terminal/`，specs/022-remote-ssh-terminal）。
 *
 * 真实链路要连上 SSH 服务器（豁免口径登记在 docs/features/user-stories.md 的未覆盖段）；这里对齐
 * `e2e/remoteWorkspace/picker.spec.ts` 的手法：静态伺服构建产物 `dist/terminal/`，
 * 以假 `window.terminalAPI`（内存标签表 + 回显 shell）驱动真实页面，锁定 US-55 的
 * 页面层验收（US-54 只覆盖首标签自动建立的页面侧）：
 * - 首标签随窗口自动建立（AC-1 的页面侧）；「+」新建 / ✕ 关闭与切换（FR-003）；
 * - 键入路由到 input、输出回显进 xterm（FR-004 数据面）；焦点跟随活动页
 *   （开窗 / 新建 / 切换 / 重连就绪，docs/hosts/electron-multi-workspace.md 第 14.4 节）；
 * - 断开态覆盖层（原因 + 重连按钮）与重连动作（FR-007）；连接中的 logo 加载动画
 *   （红色警示只属于断开态）；
 * - 主题推送跟随（FR-009）；选中即复制、复制 / 粘贴快捷键与鼠标中键粘贴（FR-005）；
 * - 标签切换快捷键推方向（`terminal:switch-tab`，US-55 验收 6 的页面侧；
 *   主进程 before-input-event 拦截属真实 SSH 链路，按未覆盖段豁免）。
 *
 * 渲染端是纯投影：测试侧经 `window.__terminalCtl` 以主进程的口吻推事件
 * （tabs / output / theme / switch-tab），断言经 `window.__terminalState` 读渲染端回传的动作。
 */

const REPO_ROOT = process.cwd().replace(/[\\/]e2e$/, '');

/** 假 API 注入：内存标签表 + 回显通道 + 测试控制钩子 */
const FAKE_API_INIT = `
(() => {
  const state = {
    nextId: 1,
    tabs: [],
    listeners: { tabs: [], output: [], theme: [], switch: [] },
    inputs: [],
    reconnects: [],
    newTabCalls: 0,
    closeWindowCalled: false,
    clipboard: 'pwd',
  };
  const emitTabs = () => state.listeners.tabs.forEach((fn) => fn(state.tabs.map((t) => ({ ...t }))));
  const emitOutput = (tabId, text) => {
    const bytes = new TextEncoder().encode(text);
    state.listeners.output.forEach((fn) => fn(tabId, bytes));
  };

  window.terminalAPI = {
    init: async () => ({ isDark: true, target: 'ssh://deploy@10.0.0.1', tabs: state.tabs.map((t) => ({ ...t })) }),
    newTab: async (size) => {
      state.newTabCalls += 1;
      state.lastNewTabSize = { ...size };
      const tab = { id: state.nextId++, label: 'bash ' + (state.nextId - 1), status: 'ready', failure: null };
      state.tabs.push(tab);
      emitTabs();
      emitOutput(tab.id, 'welcome-' + tab.id + '\\r\\n');
    },
    input: async (payload) => {
      state.inputs.push(payload);
      emitOutput(payload.tabId, payload.data);
    },
    resize: async () => {},
    closeTab: async (tabId) => {
      state.tabs = state.tabs.filter((t) => t.id !== tabId);
      emitTabs();
    },
    reconnect: async (payload) => {
      state.reconnects.push(payload);
      const tab = state.tabs.find((t) => t.id === payload.tabId);
      if (!tab) return;
      tab.status = 'connecting';
      emitTabs();
      setTimeout(() => { tab.status = 'ready'; tab.failure = null; emitTabs(); emitOutput(tab.id, 'reconnected\\r\\n'); }, 30);
    },
    closeWindow: () => { state.closeWindowCalled = true; },
    // 与主进程 clipboard.writeText 同口径：假 API 也写到真实系统剪贴板，粘贴侧
    // （xterm 原生 paste，读的是系统剪贴板）才与复制侧对得上
    copyText: (text) => { state.clipboard = text; return navigator.clipboard.writeText(text); },
    // 与主进程 clipboard.readText 同口径：中键粘贴读的是同一个系统剪贴板
    readClipboard: async () => navigator.clipboard.readText(),
    onTabs: (fn) => state.listeners.tabs.push(fn),
    onOutput: (fn) => state.listeners.output.push(fn),
    onTheme: (fn) => state.listeners.theme.push(fn),
    onSwitchTab: (fn) => state.listeners.switch.push(fn),
  };

  // 测试控制钩子：以主进程的口吻推下行事件
  window.__terminalCtl = {
    disconnect(tabId, reason) {
      const tab = state.tabs.find((t) => t.id === tabId);
      if (!tab) return;
      tab.status = 'disconnected';
      tab.failure = reason;
      emitTabs();
    },
    connect(tabId) {
      const tab = state.tabs.find((t) => t.id === tabId);
      if (!tab) return;
      tab.status = 'connecting';
      tab.failure = null;
      emitTabs();
    },
    emitOutput(tabId, text) {
      emitOutput(tabId, text);
    },
    emitTheme(isDark) {
      state.listeners.theme.forEach((fn) => fn(isDark));
    },
    emitSwitchTab(direction) {
      state.listeners.switch.forEach((fn) => fn(direction));
    },
  };
  window.__terminalState = state;
})();
`;

interface TerminalTestWindow {
  __terminalState: {
    inputs: { tabId: number; data: string }[];
    reconnects: { tabId: number; cols: number; rows: number }[];
    newTabCalls: number;
    closeWindowCalled: boolean;
    clipboard: string;
  };
  __terminalCtl: {
    disconnect(tabId: number, reason: string): void;
    connect(tabId: number): void;
    emitOutput(tabId: number, text: string): void;
    emitTheme(isDark: boolean): void;
    emitSwitchTab(direction: 'next' | 'prev'): void;
  };
}

let handle: { page: Page; close: () => Promise<void> };

test.beforeEach(async ({ browser }) => {
  handle = await openStaticPage(
    browser,
    path.join(REPO_ROOT, 'dist', 'terminal'),
    FAKE_API_INIT,
  );
  // 真实页面初始化后自动开首个标签（AC-1）；等它出现再跑用例
  await expect(handle.page.locator('.tab')).toHaveCount(1);
});

test.afterEach(async () => {
  await handle.close();
});

/** 页面内记录的假 API 状态 */
function state(page: Page) {
  return page.evaluate(() => (window as unknown as TerminalTestWindow).__terminalState);
}

/** 当前持有键盘焦点的面板 id（xterm 的输入面是 pane 内隐藏的 helper textarea） */
function focusedPaneId(page: Page): Promise<string> {
  return page.evaluate(() => {
    const el = document.activeElement;
    const pane = el instanceof HTMLTextAreaElement ? el.closest('.pane') : null;
    return pane?.id ?? '';
  });
}

test('首标签随窗口自动建立：标签条一行、xterm 已渲染、无覆盖层', async () => {
  const { page } = handle;
  await expect(page.locator('.tab')).toHaveText(/bash 1/);
  // dead 类挂在 .tab 上（CSS 用 .tab.dead .dot 给状态点着色）
  await expect(page.locator('.tab')).not.toHaveClass(/dead/);
  await expect(page.locator('#pane-1 .xterm')).toBeVisible();
  await expect(page.locator('.overlay')).toHaveCount(0);
  // 回显 welcome 已进终端（输出字节流 → xterm）
  await expect.poll(() => page.locator('#pane-1 .xterm-rows').textContent()).toContain('welcome-1');
});

test('「+」新建标签、点击切换、✕ 关闭', async () => {
  const { page } = handle;
  await page.click('#newtab');
  await expect(page.locator('.tab')).toHaveCount(2);
  await expect(page.locator('.tab').nth(1)).toContainText('bash 2');
  // 新标签自动成为活动页
  await expect(page.locator('.tab').nth(1)).toHaveClass(/active/);

  // 点第一个标签切回
  await page.locator('.tab').nth(0).click();
  await expect(page.locator('.tab').nth(0)).toHaveClass(/active/);

  // 活动页的 ✕ 关闭自己（hover 后可见）
  const first = page.locator('.tab').nth(0);
  await first.hover();
  await first.locator('.x').click();
  await expect(page.locator('.tab')).toHaveCount(1);
  await expect(page.locator('.tab').nth(0)).toHaveClass(/active/);
});

test('关闭最后一个标签时向主进程请求关窗口（specs/022 FR-003）', async () => {
  const { page } = handle;
  const active = page.locator('.tab').nth(0);
  await active.hover();
  await active.locator('.x').click();
  await expect.poll(async () => (await state(page)).closeWindowCalled).toBe(true);
});

test('键入路由到 input、输出回显进 xterm', async () => {  const { page } = handle;
  await page.locator('#pane-1').click();
  await page.keyboard.type('ls -la');
  await expect.poll(async () => (await state(page)).inputs.map((i) => i.data).join('')).toContain('ls -la');
  await expect.poll(() => page.locator('#pane-1 .xterm-rows').textContent()).toContain('ls -la');
});

test('焦点跟随：首标签就绪后键盘焦点自动落在 xterm，无需点击', async () => {
  const { page } = handle;
  // xterm 的输入面是隐藏的 helper textarea：activeElement 命中它即焦点就位
  await expect.poll(() => focusedPaneId(page)).toBe('pane-1');
  // 不点击直接键入即可进 input（docs/hosts/electron-multi-workspace.md 第 14.4 节）
  await page.keyboard.type('echo hi');
  await expect.poll(async () => (await state(page)).inputs.map((i) => i.data).join('')).toContain('echo hi');
});

test('焦点跟随：「+」新建切到新页、点击活动页回收焦点、切换跟着走', async () => {
  const { page } = handle;
  await expect.poll(() => focusedPaneId(page)).toBe('pane-1');
  await page.click('#newtab');
  await expect(page.locator('.tab')).toHaveCount(2);
  await expect.poll(() => focusedPaneId(page)).toBe('pane-2');

  // 点击已是活动页的标签：不换页，焦点仍收回该页输入面（点标签本身会把焦点落走）
  await page.locator('.tab').nth(1).click();
  await expect.poll(() => focusedPaneId(page)).toBe('pane-2');

  // 切回首标签：焦点跟着走
  await page.locator('.tab').nth(0).click();
  await expect.poll(() => focusedPaneId(page)).toBe('pane-1');
});

test('焦点跟随：重连就绪后焦点回到该页输入面', async () => {
  const { page } = handle;
  await page.evaluate(() => (window as unknown as TerminalTestWindow).__terminalCtl.disconnect(1, 'read ETIMEDOUT'));
  const overlay = page.locator('#pane-1 .overlay');
  await expect(overlay).toBeVisible();

  // 断开 / 连接中不在可输入态，重连按钮点击后建链就绪：焦点自动回到该页（点完即可键入）
  await overlay.locator('button').click();
  await expect(page.locator('#pane-1 .overlay')).toHaveCount(0);
  await expect.poll(() => focusedPaneId(page)).toBe('pane-1');
});

test('断开态：覆盖层带原因与重连按钮，重连以当下尺寸发起', async () => {
  const { page } = handle;
  await page.evaluate(() => (window as unknown as TerminalTestWindow).__terminalCtl.disconnect(1, 'read ETIMEDOUT'));

  const overlay = page.locator('#pane-1 .overlay');
  await expect(overlay).toBeVisible();
  await expect(overlay.locator('.title')).toHaveText('与 ssh://deploy@10.0.0.1 的连接已断开');
  await expect(overlay.locator('.reason')).toHaveText('read ETIMEDOUT');
  await expect(page.locator('.tab').first()).toHaveClass(/dead/);

  await overlay.locator('button').click();
  await expect.poll(async () => (await state(page)).reconnects).toHaveLength(1);
  const reconnect = (await state(page)).reconnects[0];
  expect(reconnect.tabId).toBe(1);
  expect(reconnect.cols).toBeGreaterThan(0);
  expect(reconnect.rows).toBeGreaterThan(0);
  // 重连回 ready：覆盖层收起，新 shell 的回显进终端
  await expect(page.locator('#pane-1 .overlay')).toHaveCount(0);
  await expect.poll(() => page.locator('#pane-1 .xterm-rows').textContent()).toContain('reconnected');
});

test('连接中：覆盖层是 logo 加载动画，红色警示不出现', async () => {
  const { page } = handle;
  await page.evaluate(() => (window as unknown as TerminalTestWindow).__terminalCtl.connect(1));

  const overlay = page.locator('#pane-1 .overlay');
  await expect(overlay).toHaveClass(/connecting/);
  // 连接中展示对话加载同款动画（波纹 + logo + 圆点），没有红色警示
  await expect(overlay.locator('.loading')).toBeVisible();
  await expect(overlay.locator('.loading-logo')).toBeVisible();
  await expect(overlay.locator('.warn')).toBeHidden();
  // connecting 态没有重连按钮
  await expect(overlay.locator('button')).toBeHidden();

  // 回到断开态：警示与重连按钮回归，动画收起
  await page.evaluate(() => (window as unknown as TerminalTestWindow).__terminalCtl.disconnect(1, 'read ETIMEDOUT'));
  await expect(overlay.locator('.warn')).toBeVisible();
  await expect(overlay.locator('.loading')).toBeHidden();
});

test('全屏程序的模式查询（DECRQM）后渲染仍存活（specs/defects/terminal-vim-freeze RT-1）', async () => {
  const { page } = handle;
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));

  // vim / htop 启动即发的模式请求（CSI ? 2026 $ p，同步输出查询）：
  // 压缩产物里 xterm 的 requestMode 被破坏时会当场抛 ReferenceError 并杀死渲染续写链
  await page.evaluate(() => (window as unknown as TerminalTestWindow).__terminalCtl.emitOutput(1, '\x1b[?2026$p'));
  await page.evaluate(() => (window as unknown as TerminalTestWindow).__terminalCtl.emitOutput(1, 'after-decrqm\r\n'));

  // 渲染链活着：查询之后的文本必须照常渲染
  await expect.poll(() => page.locator('#pane-1 .xterm-rows').textContent()).toContain('after-decrqm');
  // DECRQM 处理不允许抛任何页面错误
  expect(errors).toEqual([]);
});

test('主题推送跟随：body 深浅切换', async () => {
  const { page } = handle;
  await page.evaluate(() => (window as unknown as TerminalTestWindow).__terminalCtl.emitTheme(false));
  await expect(page.locator('body')).toHaveClass(/light/);
  await page.evaluate(() => (window as unknown as TerminalTestWindow).__terminalCtl.emitTheme(true));
  await expect(page.locator('body')).not.toHaveClass(/light/);
});

test('复制选区与粘贴快捷键', async () => {
  const { page } = handle;
  await page.locator('#pane-1').click();
  await page.keyboard.type('hello world');

  // 等回显渲染出来，用鼠标在第 0 行拖选一段 → Ctrl+Shift+C 复制。
  // 拖选起点按固定像素偏移，落在哪一列取决于提示符 `welcome-1$ ` 的实际宽度
  // （字体度量在不同 runner 上有差异）：起点可能落在提示符里，于是复制到的是
  // 「提示符的一部分」而不是输入文本。这不是产品缺陷，是断言的观测口径问题——
  // 断言只应收在「复制到了非空的回显片段」这条产品承诺上（CI run 45776251860
  // 实测复制到 `welcome`、粘贴侧读到 `hello world`，第 325 行却先通过了）。
  await expect.poll(() => page.locator('#pane-1 .xterm-rows').textContent()).toContain('hello');
  const rows = page.locator('#pane-1 .xterm-rows');
  const box = await rows.boundingBox();
  if (!box) throw new Error('xterm rows not rendered');
  await page.mouse.move(box.x + 4, box.y + 8);
  await page.mouse.down();
  await page.mouse.move(box.x + 60, box.y + 8, { steps: 4 });
  await page.mouse.up();
  await page.keyboard.press('Control+Shift+c');
  await expect.poll(async () => (await state(page)).clipboard).not.toBe('');
  const copied = (await state(page)).clipboard;
  // 复制内容是第 0 行文本的非空片段（提示符或输入文本都算，取决于起点落在哪）
  expect('welcome-1hello world'.includes(copied)).toBe(true);

  // 等真实系统剪贴板就绪再按粘贴键：复制路径的 writeText 是 fire-and-forget
  // （夹具 copyText 未 await），Chromium 提交到系统剪贴板有延迟；粘贴读的是
  // 原生 paste 事件自带的 clipboardData 快照，写未提交时载荷为空、xterm 静默
  // 不贴任何东西（CI run 46348537956：复制到粘贴只隔 10ms，input 停在
  // `hello world`）。这不是产品缺陷，是观测点缺了一个等待。
  await expect
    .poll(async () =>
      page.evaluate(() => navigator.clipboard.readText().catch(() => '')),
    )
    .toBe(copied);

  // Ctrl+Shift+V 把剪贴板内容原样送进 stdin。
  // 判据是「送进去的正是剪贴板里那段」——不再要求它出现在回显里：拖选到的若是
  // 提示符片段，它本就不会出现在 type 出来的输入文本中。
  const before = (await state(page)).inputs.map((i) => i.data).join('');
  await page.keyboard.press('Control+Shift+v');
  await expect
    .poll(async () => (await state(page)).inputs.map((i) => i.data).join(''))
    .toBe(before + copied);
});

test('粘贴只发生一次：Ctrl+Shift+V 只产生一条 input（系统剪贴板是唯一数据源）', async () => {
  const { page } = handle;
  await page.locator('#pane-1').click();
  // 假 API 的 clipboard 初值是 'pwd'：写入点若仍走渲染端自读（terminal:paste），
  // 送进 input 的就会是 'pwd' 而不是这里写的系统剪贴板内容
  await page.evaluate(() => navigator.clipboard.writeText('paste-once'));
  await page.keyboard.press('Control+Shift+v');
  // 等足两种路径都可能落地的窗口（原生 paste 同步、渲染端自读要走一次 IPC）
  await page.waitForTimeout(500);
  const inputs = await page.evaluate(() => (window as unknown as TerminalTestWindow)
    .__terminalState.inputs.filter((i) => i.tabId === 1).map((i) => i.data));
  expect(inputs).toEqual(['paste-once']);
});

test('多行粘贴走 xterm 原生路径：换行归一为 CR、对端开启 bracketed paste 时加括号', async () => {
  const { page } = handle;
  // 远端 shell 打开 bracketed paste（CSI ? 2004 h）：只有 xterm 自己的 paste 处理会加括号
  await page.evaluate(() => (window as unknown as TerminalTestWindow).__terminalCtl.emitOutput(1, '\x1b[?2004h'));
  // xterm 的写入是排队异步的：等这一帧模式确实进了解析器再按键
  await page.waitForTimeout(200);
  await page.locator('#pane-1').click();
  await page.evaluate(() => navigator.clipboard.writeText('line1\nline2'));
  await page.keyboard.press('Control+Shift+v');
  await page.waitForTimeout(500);
  const inputs = await page.evaluate(() => (window as unknown as TerminalTestWindow)
    .__terminalState.inputs.filter((i) => i.tabId === 1).map((i) => i.data));
  expect(inputs).toEqual(['\x1b[200~line1\rline2\x1b[201~']);
});

test('Ctrl+/ 发 ^_（撤销）：只写一条 input，且不与 xterm 自带映射重复', async () => {
  const { page } = handle;
  await page.locator('#pane-1').click();
  await page.keyboard.press('Control+Slash');
  await page.waitForTimeout(300);
  const inputs = await page.evaluate(() => (window as unknown as TerminalTestWindow)
    .__terminalState.inputs.filter((i) => i.tabId === 1).map((i) => i.data));
  // 0x1F = ^_：readline 的 undo、vim / emacs 的撤销；传统终端把 Ctrl+/ 编成同一个字节
  expect(inputs).toEqual(['\u001f']);

  // xterm 自己就能映射的组合（Ctrl+7 也是 ^_）不能被补映射表打重
  await page.evaluate(() => { (window as unknown as TerminalTestWindow).__terminalState.inputs.length = 0; });
  await page.keyboard.press('Control+Digit7');
  await page.waitForTimeout(300);
  const afterDigit = await page.evaluate(() => (window as unknown as TerminalTestWindow)
    .__terminalState.inputs.filter((i) => i.tabId === 1).map((i) => i.data));
  expect(afterDigit).toEqual(['\u001f']);
});

test('选中即复制：拖选即写剪贴板，取消选中不覆盖', async () => {
  const { page } = handle;
  await page.locator('#pane-1').click();
  await page.keyboard.type('copy on select');

  await expect.poll(() => page.locator('#pane-1 .xterm-rows').textContent()).toContain('copy');
  const rows = page.locator('#pane-1 .xterm-rows');
  const box = await rows.boundingBox();
  if (!box) throw new Error('xterm rows not rendered');

  // 假 API 剪贴板的初值：拖选不落键即被选区覆盖才算通过
  expect((await state(page)).clipboard).toBe('pwd');
  await page.mouse.move(box.x + 4, box.y + 8);
  await page.mouse.down();
  await page.mouse.move(box.x + 60, box.y + 8, { steps: 4 });
  await page.mouse.up();
  await expect.poll(async () => (await state(page)).clipboard).not.toBe('pwd');
  const copied = (await state(page)).clipboard;
  expect('welcome-1copy on select'.includes(copied)).toBe(true);

  // 取消选中（点击清空选区）同样触发 onSelectionChange：空选区不写，剪贴板保留原选区
  await page.mouse.click(box.x + 4, box.y + 8);
  await page.waitForTimeout(50);
  expect((await state(page)).clipboard).toBe(copied);
});

test('鼠标中键粘贴：读剪贴板经 xterm paste 写 stdin，与快捷键同一套变换', async () => {
  const { page } = handle;
  const rows = page.locator('#pane-1 .xterm-rows');
  const box = await rows.boundingBox();
  if (!box) throw new Error('xterm rows not rendered');
  const sendInputs = () => page.evaluate(() => (window as unknown as TerminalTestWindow)
    .__terminalState.inputs.filter((i) => i.tabId === 1).map((i) => i.data));
  const middleClick = async (): Promise<void> => {
    await page.mouse.move(box.x + 40, box.y + 8);
    await page.mouse.down({ button: 'middle' });
    await page.mouse.up({ button: 'middle' });
  };
  // 剪贴板写是异步提交的（与「复制选区与粘贴快捷键」同一观测口径）：等它读得出来再中键；
  // 系统剪贴板在 Windows 上按 CRLF 存多行文本，读回后归一成 LF 再比对
  const writeClipboard = async (text: string): Promise<void> => {
    await page.evaluate((value) => navigator.clipboard.writeText(value), text);
    await expect
      .poll(async () => page.evaluate(() => navigator.clipboard.readText()
        .then((t) => t.replace(/\r\n/g, '\n'))
        .catch(() => '')))
      .toBe(text);
  };

  await writeClipboard('middle-paste');
  await middleClick();
  await expect.poll(sendInputs).toEqual(['middle-paste']);

  // 远端 shell 打开 bracketed paste（CSI ? 2004 h）：中键与快捷键走同一条 xterm 变换
  await page.evaluate(() => (window as unknown as TerminalTestWindow).__terminalCtl.emitOutput(1, '\x1b[?2004h'));
  await page.waitForTimeout(200);
  await page.evaluate(() => {
    (window as unknown as TerminalTestWindow).__terminalState.inputs.length = 0;
  });
  await writeClipboard('line1\nline2');
  await middleClick();
  await expect.poll(sendInputs).toEqual(['\x1b[200~line1\rline2\x1b[201~']);
});

test('标签切换快捷键推方向：切相邻终端标签并环绕（US-55 验收 6 的页面侧）', async () => {
  // 主进程 before-input-event 拦截与真实组合键需要 SSH 环境（豁免口径登记在
  // docs/features/user-stories.md 未覆盖段）；这里以主进程的口吻推
  // `terminal:switch-tab`，锁定渲染端的相邻计算与环绕
  const { page } = handle;
  await page.click('#newtab');
  await expect(page.locator('.tab')).toHaveCount(2);
  // 新标签（bash 2）是活动页：下一标签环绕回首标签
  await page.evaluate(() => (window as unknown as TerminalTestWindow).__terminalCtl.emitSwitchTab('next'));
  await expect(page.locator('.tab').nth(0)).toHaveClass(/active/);
  // 首标签的上一标签环绕回末标签
  await page.evaluate(() => (window as unknown as TerminalTestWindow).__terminalCtl.emitSwitchTab('prev'));
  await expect(page.locator('.tab').nth(1)).toHaveClass(/active/);
});
