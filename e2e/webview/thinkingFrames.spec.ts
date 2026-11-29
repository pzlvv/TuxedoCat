import { test, expect } from '@playwright/test';
import { openWebviewView } from '../helpers/webviewHarness';
import type { WebviewHandle } from '../helpers/webviewHarness';

/**
 * thinking 帧动画在真实 webview 里的表现（规格 docs/hosts/webview-ui.md 第 11 节）。
 *
 * 这条链上有四件事是**静态看代码看不出来**的，必须开真实构建产物：
 *   1. 素材与落位：rail 要正好穿过毛线球球心——偏移量全由 CSS 自定义属性算，
 *      属性名打错、sprite 尺寸与参数对不上，都只体现在画面上；
 *   2. 播放时序：正片走一遍后必须从循环起点接上（两条动画挂在同一条
 *      `background-position-x` 上，靠列表顺序交接），写错 fill-mode 会让整个循环被第 0 帧压住；
 *   3. 门控与素材配对：thinking 两个主题都上帧动画，且各自取自己那张 sprite
 *      （light 黑线 / dark 白线）——取错张不会报错，只会让线在深色底上看不见；
 *   4. 两套素材形状一致：球心常数 light/dark 共用一套，形状一旦分叉，其中一套的
 *      rail 会偏出球心。这条只能在浏览器里逐像素比 alpha 通道（见「两套 sprite 形状一致」那条用例）。
 *
 * 时序判定不把 `getComputedStyle` 的实时值当依据：opacity/position 由合成器驱动，主线程读到的
 * 值有抖动，会把「漏采一帧」误报成序列错误。这里把所有 CSS 动画的 currentTime 钉到时刻表上再读，
 * 结果确定可复现。注意正片动画 `iteration-count:1` + `fill:none`，跑完就会从
 * `document.getAnimations()` 里消失，所以引用要在它还没跑完时握住。
 */

const STEP_MS = 1000 / 24;
const TOTAL = 42;
const LOOP_START = 21;

let handle: WebviewHandle;

test.beforeEach(async ({ browser }) => {
  handle = await openWebviewView(browser, process.cwd().replace(/[\\/]e2e$/, ''));
});

test.afterEach(async () => {
  await handle.close();
});

/** 走一遍宿主握手，拿到本会话 id 并留下一条用户消息（让时间线非空） */
async function startTurnWithMessage(page: WebviewHandle['page'], host: WebviewHandle['host']): Promise<string> {
  const started = await host.waitForSent('startNewConversation');
  const sessionId = started.sessionId as string;
  await host.send({ type: 'addMessage', sessionId, role: 'user', content: '先留一条消息，让时间线不为空' });
  void page;
  return sessionId;
}

/** 把 thinking 点亮（宿主侧口径：showThinkingAnimation 消息） */
async function setThinking(host: WebviewHandle['host'], sessionId: string, show: boolean): Promise<void> {
  await host.send({ type: 'showThinkingAnimation', sessionId, show });
}

  // 两个主题同一条几何判据：形状是同一套素材，只有线的颜色不同，所以落点算法共用
  for (const theme of ['light', 'dark'] as const) {
    test(`${theme} thinking：帧动画顶掉涟漪点与文案，取 ${theme}_sprite，rail 正好穿过球心`, async () => {
    const { page, host } = handle;
    const sessionId = await startTurnWithMessage(page, host);
      await host.send({ type: 'setTheme', theme });
    await setThinking(host, sessionId, true);

    const frames = page.locator('.msg-timeline-item .thinking-frames');
    await expect(frames).toHaveCount(1);
    // 顶掉的两样：涟漪圆点容器不再存在，文案节点留着但空着（它撑起行高，见 CSS 里的补偿算式）
    await expect(page.locator('.ripple-dot-container')).toHaveCount(0);
    await expect(page.locator('.msg-timeline-item .thinking-animation-wrapper')).toHaveCount(1);
    await expect(page.locator('.thinking-cursor-wrapper')).toHaveCount(0);
    // 状态点伪元素被 :has() 关掉，否则圆点会从球底下透出来
    expect(await frames.evaluate((el) => {
      const li = el.closest('.msg-timeline-item')!;
      return getComputedStyle(li, '::before').display;
    })).toBe('none');

    // sprite 真的加载到了（打错路径 / .vscodeignore 漏放行都会让画面空白而不报错）
    const notFound: string[] = [];
    page.on('response', (r) => { if (r.status() >= 400) notFound.push(`${r.status()} ${r.url()}`); });
    const loaded = await frames.evaluate(async (el) => {
      const raw = getComputedStyle(el).backgroundImage;
      const url = raw.startsWith('url(') ? raw.slice(4, -1).replaceAll('"', '') : '';
      let status = '没有 url';
      let natural: number[] = [0, 0];
      if (url) {
        try {
          const resp = await fetch(url);
          status = String(resp.status);
          const img = new Image();
          img.src = url;
          await img.decode();
          natural = [img.naturalWidth, img.naturalHeight];
        } catch (error) {
          status = `异常 ${String(error).slice(0, 60)}`;
        }
      }
      return { raw, url, status, natural };
    });
    // 三条分开报：URL 解析错、请求打空、解码尺寸不符，各自长得不一样
    expect(notFound, `e2e 里出现了 4xx/5xx：${notFound.join(' , ')}`).toEqual([]);
    expect(loaded.raw, `background-image 应解析到 ${theme}_sprite.png，实际 url=${loaded.url}`)
        .toContain(`${theme}_sprite.png`);
    expect(loaded.status, `sprite 请求状态（${loaded.url}）`).toBe('200');
    expect(loaded.natural, 'sprite 解码尺寸 = 帧数 × 单帧尺寸').toEqual([TOTAL * 300, 50]);

    // 几何：球心（元素内偏移 = --tf-ball / --tf-author-scale）落在 rail 中心
    const geo = await frames.evaluate((el) => {
      const li = el.closest('.msg-timeline-item')!;
      const cs = getComputedStyle(el);
      const rail = getComputedStyle(li, '::after');
      const scale = Number(cs.getPropertyValue('--tf-author-scale'));
      const ball = {
        x: parseFloat(cs.getPropertyValue('--tf-ball-x')) / scale,
        y: parseFloat(cs.getPropertyValue('--tf-ball-y')) / scale,
      };
      const fr = el.getBoundingClientRect();
      const lr = li.getBoundingClientRect();
      return {
        ballViewport: { x: fr.left + ball.x, y: fr.top + ball.y },
        // rail 中心：inset-inline-start + 线宽 / 2，相对 li
        railCenter: {
          x: lr.left + parseFloat(rail.insetInlineStart || rail.left) + parseFloat(rail.width) / 2,
          y: lr.top + 12.5,
        },
        shown: { w: fr.width, h: fr.height },
      };
    });
    expect(Math.abs(geo.ballViewport.x - geo.railCenter.x), `水平偏差 ${geo.ballViewport.x - geo.railCenter.x}`)
      .toBeLessThan(0.5);
    expect(Math.abs(geo.ballViewport.y - geo.railCenter.y), `垂直偏差 ${geo.ballViewport.y - geo.railCenter.y}`)
      .toBeLessThan(0.5);
    expect(Math.round(geo.shown.w)).toBe(200);
    });
  }

test('浅色 thinking：正片走一遍后从循环起点无限接上，任一时刻只停在一帧', async () => {
  const { page, host } = handle;
  const sessionId = await startTurnWithMessage(page, host);
  await host.send({ type: 'setTheme', theme: 'light' });
  await setThinking(host, sessionId, true);

  const frames = page.locator('.msg-timeline-item .thinking-frames');
  await expect(frames).toHaveCount(1);

  const probe = await page.evaluate(({ total, loopStart, step }) => {
    const el = document.querySelector('.msg-timeline-item .thinking-frames')!;
    // 握住引用：正片动画跑完会掉出 getAnimations()，之后再钉时刻就找不到它
    const anims = el.getAnimations();
    // 帧宽取元素自己已求值的宽度。**不能**读 --tf-frame-w 的 getPropertyValue：自定义属性
    // 返回的是未求值的 token 流（字面量 "calc(300px / 1.5)"），parseFloat 得 NaN。
    const frameW = el.getBoundingClientRect().width;
    const lead = parseFloat(getComputedStyle(el).getPropertyValue('--tf-lead'));
    const frameAt = (t: number) => {
      for (const a of anims) a.currentTime = t;
      return Math.round(-parseFloat(getComputedStyle(el).backgroundPositionX) / frameW);
    };
    // 只探每帧的 1/4、1/2、3/4 处：换帧那一瞬两条 keyframe 之间有舍入交叉，
    // 恰好压在边界上会同时读到两帧，那是边界歧义不是缺陷
    const marks: number[] = [];
    for (let i = 0; i < total; i++) for (const k of [0.25, 0.5, 0.75]) marks.push(lead + i * step + k * step);
    for (let m = 0; m < 2; m++) {
      for (let i = 0; i < total - loopStart; i++) {
        for (const k of [0.25, 0.5, 0.75]) marks.push(lead + total * step + m * (total - loopStart) * step + i * step + k * step);
      }
    }
    const seen = marks.map((t) => ({ t, frame: frameAt(t) }));
    return {
      animCount: anims.length,
      lead,
      frameW,
      seen,
      diag: {
        animName: getComputedStyle(el).animationName,
        timing: getComputedStyle(el).animationTimingFunction,
        duration: getComputedStyle(el).animationDuration,
        delay: getComputedStyle(el).animationDelay,
        fill: getComputedStyle(el).animationFillMode,
        raw: getComputedStyle(el).backgroundPositionX,
        bgSize: getComputedStyle(el).backgroundSize,
      },
    };
  }, { total: TOTAL, loopStart: LOOP_START, step: STEP_MS });

  expect(probe.animCount, '一个元素挂两条动画（正片 + 循环）').toBe(2);

  const wrong = probe.seen.filter((s, i) => {
    const perFrame = 3;
    const n = Math.floor(i / perFrame);
    const want = n < TOTAL ? n : LOOP_START + ((n - TOTAL) % (TOTAL - LOOP_START));
    return s.frame !== want;
  });
  expect(
    wrong.slice(0, 5),
    `帧序列错位（共 ${wrong.length} 处，前 5 处：${wrong.map((w) => `t=${w.t.toFixed(0)}→${w.frame}`).join(' ')})`
    + ` | 诊断 ${JSON.stringify(probe.diag)}`,
  ).toEqual([]);
  // 循环段确实回到起点，而不是重放整片
  const loopFrames = probe.seen.slice(TOTAL * 3, TOTAL * 3 + (TOTAL - LOOP_START) * 3).map((s) => s.frame);
  expect(loopFrames.filter((f) => f < LOOP_START), '循环段不应回到正片段').toEqual([]);
});

test('compacting 维持文案：两个主题都不上帧动画', async () => {
  const { page, host } = handle;
  const sessionId = await startTurnWithMessage(page, host);
  // 动画表达不了「在压缩」这件事，那句话得有字——主题不改变这条
  for (const theme of ['light', 'dark'] as const) {
    await host.send({ type: 'setTheme', theme });
    await setThinking(host, sessionId, true);
    await host.send({ type: 'compressProgress', sessionId, status: 'start' });
    await expect(page.locator('.thinking-frames')).toHaveCount(0);
    await expect(page.locator('.ripple-dot-container')).toHaveCount(1);
    await expect(page.locator('.thinking-cursor-wrapper')).toHaveCount(1);
  }
});

test('light 与 dark 两套 sprite 形状一致（球心常数共用一套的前提）', async () => {
  const { page, host } = handle;
  const sessionId = await startTurnWithMessage(page, host);
  // 取两个主题各自**实际解析到的**地址，不在测试里重拼路径
  const urls: Record<string, string> = {};
  for (const theme of ['light', 'dark'] as const) {
    await host.send({ type: 'setTheme', theme });
    await setThinking(host, sessionId, true);
    const frames = page.locator('.msg-timeline-item .thinking-frames');
    await expect(frames, `${theme} 主题下帧动画应在位`).toHaveCount(1);
    urls[theme] = await frames.evaluate((el) => {
      const raw = getComputedStyle(el).backgroundImage;
      return raw.startsWith('url(') ? raw.slice(4, -1).replaceAll('"', '') : raw;
    });
  }
  expect(urls.light, '两个主题必须取到不同的图（取错张只会让线看不见，不报错）').not.toBe(urls.dark);

  const cmp = await page.evaluate(async ([a, b]) => {
    const read = async (url: string) => {
      const img = new Image();
      img.src = url;
      await img.decode();
      const c = document.createElement('canvas');
      c.width = img.naturalWidth;
      c.height = img.naturalHeight;
      const ctx = c.getContext('2d', { willReadFrequently: true })!;
      ctx.drawImage(img, 0, 0);
      return ctx.getImageData(0, 0, c.width, c.height).data;
    };
    const A = await read(a);
    const B = await read(b);
    if (A.length !== B.length) return { sameSize: false as const, alphaDiff: -1, rgbDiff: -1, opaque: -1 };
    let alphaDiff = 0;
    let rgbDiff = 0;
    let opaque = 0;
    for (let i = 0; i < A.length; i += 4) {
      if (A[i + 3] !== B[i + 3]) alphaDiff++;
      if (A[i + 3] > 10) {
        opaque++;
        if (Math.abs(A[i] - B[i]) > 40 || Math.abs(A[i + 1] - B[i + 1]) > 40 || Math.abs(A[i + 2] - B[i + 2]) > 40) {
          rgbDiff++;
        }
      }
    }
    return { sameSize: true as const, alphaDiff, rgbDiff, opaque };
  }, [urls.light, urls.dark]);

  expect(cmp.sameSize, '两套 sprite 尺寸必须一致').toBe(true);
  // 这一条钉住 thinkingFramesParams.ts 里 ballX / ballY 共用一套的合法性：
  // 形状一旦分叉，其中一套的 rail 会偏出球心而不报错
  expect(cmp.alphaDiff, `alpha 通道不同的像素数（形状分叉了？）=${cmp.alphaDiff}`).toBe(0);
  // 只许线的颜色不同：改动量要存在（不是同图改名），且只能是一根笔画的量级。
  // 实测占比 5.2%（线约 2px × 130px，不透明像素每帧约 4.4k）；整张重画或反色会一下
  // 子跳到几十个百分点，所以界放在 10%——留得下重新起线，容不下换画法。
  expect(cmp.rgbDiff, `两套 sprite 没有可见差异 = 素材是同一张改个名（${cmp.rgbDiff}）`).toBeGreaterThan(0);
  expect(cmp.rgbDiff / cmp.opaque, `可见差异占比 ${(cmp.rgbDiff / cmp.opaque).toFixed(4)}（只该是那根线，界 0.10）`)
    .toBeLessThan(0.10);
});

test('帧内容不被消息容器裁切（横条左端探出容器，靠素材自身左侧空白兜住）', async () => {
  const { page, host } = handle;
  const sessionId = await startTurnWithMessage(page, host);
  await host.send({ type: 'setTheme', theme: 'light' });
  await setThinking(host, sessionId, true);
  const frames = page.locator('.msg-timeline-item .thinking-frames');
  await expect(frames).toHaveCount(1);

  const probe = await page.evaluate(async () => {
    const el = document.querySelector('.msg-timeline-item .thinking-frames')!;
    const clip = document.querySelector('.messages-container')!;
    const cs = getComputedStyle(el);
    const scale = Number(cs.getPropertyValue('--tf-author-scale'));
    const total = Number(cs.getPropertyValue('--tf-total'));
    const srcW = parseFloat(cs.getPropertyValue('--tf-src-w'));
    const srcH = parseFloat(cs.getPropertyValue('--tf-src-h'));
    const url = cs.backgroundImage.slice(4, -1).replaceAll('"', '');
    const img = new Image();
    img.src = url;
    await img.decode();
    const c = document.createElement('canvas');
    c.width = img.naturalWidth;
    c.height = img.naturalHeight;
    const ctx = c.getContext('2d', { willReadFrequently: true })!;
    ctx.drawImage(img, 0, 0);
    const d = ctx.getImageData(0, 0, c.width, c.height).data;
    // 裁切边 = 容器 padding box 左沿（overflow-y:auto 会让 overflow-x 也变成非 visible，
    // 于是左端超出 padding box 的内容直接被裁，不是「被内边距兜住」）
    const clipLeft = clip.clientLeft + 0;
    const elLeft = el.getBoundingClientRect().left - clip.getBoundingClientRect().left;
    let minCol = Number.POSITIVE_INFINITY;
    for (let col = 0; col < total; col++) {
      for (let x = 0; x < srcW; x++) {
        let opaque = false;
        for (let y = 0; y < srcH && !opaque; y++) {
          const k = ((y * c.width + col * srcW + x) * 4) + 3;
          if (d[k] > 10) opaque = true;
        }
        if (opaque) {
          if (x < minCol) minCol = x;
          break;
        }
      }
    }
    return {
      clipLeft,
      elLeft,
      scale,
      minCol: Number.isFinite(minCol) ? minCol : -1,
      contentLeft: elLeft + minCol / scale,
    };
  });
  // 每帧最左不透明列换算到「相对容器左沿」的坐标，必须不越过裁切边（padding box 左沿）
  expect(
    probe.contentLeft,
    `最左画面内容在容器左沿 ${probe.contentLeft.toFixed(2)}px 处，裁切边 ${probe.clipLeft.toFixed(2)}px`
    + `（元素盒子左端 ${probe.elLeft.toFixed(2)}px，素材最左不透明列 ${probe.minCol}）——越过裁切边就是画面被切掉`,
  ).toBeGreaterThanOrEqual(probe.clipLeft);
});

test('风格切换打在正在显示的 thinking 上：就地换画法，行高与时间线高度都不跳', async () => {
  const { page, host } = handle;
  const sessionId = await startTurnWithMessage(page, host);
  await host.send({ type: 'setTheme', theme: 'light' });
  await setThinking(host, sessionId, true);

  const measure = async () => page.evaluate(() => {
    const li = document.querySelector('.msg-timeline-item:has(.thinking-frames), .msg-timeline-item:has(.ripple-dot-container)')!;
    const ol = document.querySelector('.msg-timeline')!;
    return {
      li: Math.round(li.getBoundingClientRect().height * 100) / 100,
      scroll: ol.scrollHeight,
      frames: document.querySelectorAll('.msg-timeline-item .thinking-frames').length,
      ripple: document.querySelectorAll('.ripple-dot-container').length,
      text: document.querySelectorAll('.thinking-cursor-wrapper').length,
    };
  });

  const before = await measure();
  expect(before.frames, '起点是帧动画画法').toBe(1);
  expect(before.ripple).toBe(0);

  // 保存回执到达：同一行就地换成文字动画。禁止两种画法并存，也禁止这次 thinking 被重挂。
  await host.send({
    type: 'llmConfigSaved',
    thinkingAnimation: 'text',
    defaultsChanged: { activeProvider: false, thinkingEffort: false, agentMode: false, webSearch: false },
  });
  await expect.poll(async () => (await measure()).frames, '帧动画应随回传消失').toBe(0);
  const after = await measure();
  expect(after.ripple, '涟漪圆点接管这一行').toBe(1);
  expect(after.text, '轮换文案节点在位').toBe(1);
  // 两种画法的行高必须一致（帧动画那处的 36px 补偿算式与涟漪点同源），否则切换会顶动时间线
  expect(after.li, '切换画法不改行高').toBe(before.li);
  expect(after.scroll, '切换画法不改时间线总高').toBe(before.scroll);
});

test('隐藏 thinking 只停绘制：行高与时间线高度都不变', async () => {
  const { page, host } = handle;
  const sessionId = await startTurnWithMessage(page, host);
  await host.send({ type: 'setTheme', theme: 'light' });
  await setThinking(host, sessionId, true);
  await expect(page.locator('.msg-timeline-item .thinking-frames')).toHaveCount(1);

  const measure = async () => page.evaluate(() => {
    const li = document.querySelector('.msg-timeline-item:has(.thinking-frames)')!;
    const ol = document.querySelector('.msg-timeline')!;
    return {
      li: Math.round(li.getBoundingClientRect().height * 100) / 100,
      scroll: ol.scrollHeight,
      visibility: getComputedStyle(li.querySelector('.thinking-frames')!).visibility,
    };
  });

  const shown = await measure();
  expect(shown.visibility).toBe('visible');
  // 历史上这里差 4.5px 就表现为「页面回滚一点点」：可见态与隐藏态必须等高
  expect(shown.li, '可见态行高按 min-height 36px 落定').toBe(36);

  await setThinking(host, sessionId, false);
  await expect.poll(async () => (await measure()).visibility).toBe('hidden');
  const hidden = await measure();
  expect(hidden.li, '隐藏态与可见态等高（补偿算式的分母是占位 wrapper，不是动画块）').toBe(shown.li);
  expect(hidden.scroll, '时间线总高不变 → 贴底时不会被夹小 scrollTop').toBe(shown.scroll);
});

// 空态是第二个渲染点，素材地址在那里要单独验一次：两处只有一处接对不会报错
for (const theme of ['light', 'dark'] as const) {
  test(`新对话空态（无消息）：${theme} 用居中帧动画顶掉轮换文案，取 ${theme}_sprite`, async () => {
    const { page, host } = handle;
    const started = await host.waitForSent('startNewConversation');
    const sessionId = started.sessionId as string;
    await host.send({ type: 'setTheme', theme });
    await setThinking(host, sessionId, true);

    const centered = page.locator('.empty-state-stack .thinking-frames--centered');
    await expect(centered).toHaveCount(1);
    await expect(page.locator('.empty-state-stack .thinking-animation-wrapper')).toHaveCount(0);
    await expect(page.locator('.placeholder-logo--empty')).toHaveCount(0);
    // 在流内居中（时间线那一处才是绝对定位）
    expect(await centered.evaluate((el) => getComputedStyle(el).position)).toBe('static');
    const raw = await centered.evaluate((el) => getComputedStyle(el).backgroundImage);
    expect(raw, `空态取错 sprite：${raw}`).toContain(`${theme}_sprite.png`);
  });
}
