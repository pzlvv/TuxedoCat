---
status: 已修
---

# 缺陷：内联（折叠）态输入区功能菜单宽度未冻结，切换模型时面板变宽并越出左缘

输入区「功能开关」菜单在 webview 宽度不足时把模型分组切成内联展开（折叠模式）。该形态下
一级面板是内容自适应的，而「当前模型」行没有吃「打开瞬间冻结」的宽度，于是展开期间选中一个
更长的模型名会把整个面板撑宽——面板宽度与左缘同时跳变，长名字场景下左缘被推出 webview、
菜单显示不全。飞出（非内联）态早已按该口径实现，两条路径的表现为何不一致。

## 现状

应有行为在本仓库里已经定义（不是新提的需求）：

- `src/webview/InputArea.tsx` 的宽度测量注释块第 3 条：「『当前模型』行：打开菜单时按当前模型
  实测一次并冻结，主菜单宽度取决于当前模型而不是最长的模型名；展开期间切换模型不重测，
  超长名字省略号截断 + 悬停滚动」。
- 同文件 `HoverScrollText` 的文档注释：「菜单宽度在打开瞬间按当前模型冻结……下次重新打开菜单
  会按新的当前模型重新冻结宽度，此时不再溢出」。
- `src/webview/styles/index.css` 悬停滚动一节的注释：「菜单宽度在打开时按『当前模型』冻结，
  展开期间选中更长的模型时名字会溢出」。

实现只覆盖了飞出态一条路径：

- 飞出（非内联）态：`modelGroupItem` 的「当前模型」行传 `width={currentModelWidth}`（打开瞬间由
  `currentModelMeasureRef` 实测并冻结的像素宽度），行宽固定 → 面板宽度不随选中项变化。
- 内联（折叠）态：`modelGroupInline` 的同一行传 `width={null}`，只有 `maxWidth: '100%'`。面板
  （`ul.agent-mode-menu`）宽度由一级内容的 max-content 决定，父级宽度待定时的百分比
  `max-width` 不构成上限，于是该行以完整文本宽度参与面板宽度计算；`modelRef` 一变，面板宽度
  跟着变。
- 内联展开的二 / 三级容器带 `contain: inline-size`，不参与面板宽度计算——宽度随选中项变化的
  来源只有这一行。
- 复现（360px 视口，当前模型 `glm`，列表里另有 `deepseek-flash-2025-extremely-long-model-name`）：
  打开菜单时面板 `width=140px / x=101`；内联展开模型分组 → provider → 选中长名字模型后
  面板 `width=312px / x=-71`（「当前模型」行 76px → 248px），面板越过 webview 左缘被裁。
  回归用例 `e2e/webview/inputMenu.spec.ts` 的「US-8 内联态（折叠模式）菜单宽度在打开期间冻结
  （切换模型不改宽度）」同样把它判红（修复前）。

## 期望

1. 内联（折叠）态展开期间切换模型，一级面板宽度不变——与飞出态同口径：打开瞬间按当时的当前
   模型冻结宽度，展开期间不重测（`|Δwidth| < 1px`）。
2. 展开期间选中比冻结宽度更长的模型名时，「当前模型」行以省略号截断并出现悬停滚动载体
   （`.hover-scroll-text.is-overflowing`），靠悬停滚动看全名，而不是把面板撑宽。
3. 重新打开菜单时按新的当前模型重测并冻结（飞出态既有语义，内联态一致）；即「每次打开菜单
   宽度固定」= 一次打开会话内宽度恒定。

## 不变量

- US-8 既有验收不变：菜单项顺序（设置 / Spin 设计 / 联网搜索 / MCP / 模型 / 询问模式 / 思考强度）、
  模型三级结构与选中标记、切换后宿主收到带 `provider` + `model` 的 `setModel`、窄视口内联判定
  （只有模型分组切内联，MCP 分组恒为飞出弹层）、内联态「模型」标题与其它一级项左对齐。
- 飞出态「当前模型」行的冻结宽度语义与悬停滚动表现不变（`e2e/webview/inputMenu.spec.ts` 既有的
  弹层几何 / 边框 / 滚动条用例）。
- 内联判定（`computeInlineMode`）使用的宽度口径不变：最长 provider 名 / 最长模型名的隐藏测量层、
  `PROVIDER_PANEL_CHROME` / `MODEL_PANEL_CHROME` / `MENU_NAME_WIDTH_FALLBACK` 常量。
- 内联展开的二 / 三级内容仍以 `contain: inline-size` 排除在面板宽度之外。
- 会话配置未就绪时菜单仍只显示等待项（不显示猜测值）。

## 回归测试

- **RT-1**：360px 视口打开菜单（内联判定命中），量得面板宽度；内联展开模型分组 → provider 手风琴 →
  点选一个明显更长的模型名，等 `setModel` 上行后再量面板宽度，断言 `|Δwidth| < 1px`
  （落点：`e2e/webview/inputMenu.spec.ts` 的「US-8 内联态（折叠模式）菜单宽度在打开期间冻结
  （切换模型不改宽度）」）。
- **RT-2**：同一路径上断言「当前模型」行带 `is-overflowing` 类——即长名字走省略号截断 + 悬停滚动
  而不是撑宽面板（落点：`e2e/webview/inputMenu.spec.ts` 的「US-8 内联态切换到的长模型名被省略号
  截断（悬停滚动载体出现）」）。
- **RT-3**：1280px 视口（飞出弹层）同一条断言 `|Δwidth| < 1px`，锁住飞出态既有语义，防止修复把两条
  路径改歪（落点：`e2e/webview/inputMenu.spec.ts` 的「US-8 飞出态菜单宽度在打开期间冻结
  （切换模型不改宽度）」；修复前即绿）。

## 验证记录

| 检查 | 命令 | 结果 | 备注 |
| --- | --- | --- | --- |
| RT-1 内联态宽度冻结（修复前） | `npx playwright test -c e2e/playwright.config.ts --project=webview-ui e2e/webview/inputMenu.spec.ts -g "内联态（折叠模式）菜单宽度在打开期间冻结"` | 红 | `切换模型前面板 140px、切换后 312.375px`（差值 172.375，判据 `< 1`）；面板左缘同时从 `x=101` 移到 `x=-71`，越出 360px 视口被裁 |
| RT-2 内联态长名字截断（修复前） | `npx playwright test -c e2e/playwright.config.ts --project=webview-ui e2e/webview/inputMenu.spec.ts -g "长模型名被省略号截断"` | 红 | 「当前模型」行的 class 为 `hover-scroll-text`（无 `is-overflowing`）：行宽跟着长名字走，名字完整铺开、没有截断，悬停滚动载体不出现 |
| RT-3 飞出态宽度冻结（修复前，既有语义） | `npx playwright test -c e2e/playwright.config.ts --project=webview-ui e2e/webview/inputMenu.spec.ts -g "飞出态菜单宽度在打开期间冻结"` | 绿 | 飞出态的「当前模型」行已吃 `currentModelWidth`，1280px 视口下切换模型面板宽度不变；本条用于防止修复把两条路径改歪 |
| 既有回归（输入区菜单 e2e 全量，修复前） | `npx playwright test -c e2e/playwright.config.ts --project=webview-ui e2e/webview/inputMenu.spec.ts` | 绿 | 18 条用例 16 passed，红的只有新增的 RT-1 / RT-2；既有用例（菜单项顺序、模型三级子菜单与弹层几何、内联判定、MCP、用量条、斜杠命令）一条未受影响 |
| RT-1 / RT-2（修复后） | 同 RT-1 / RT-2 命令 | 绿 | 内联态选中长模型后面板宽度与打开时一致（判据 `|Δ| < 1px` 通过，不再出现 140 → 312），面板左缘不被推出 webview；「当前模型」行 class 含 `is-overflowing`（省略号截断 + 悬停滚动生效） |
| RT-3 飞出态宽度冻结（修复后） | 同 RT-3 命令 | 绿 | 飞出态未被改动波及 |
| 既有回归（输入区菜单 e2e 全量） | `npx playwright test -c e2e/playwright.config.ts --project=webview-ui e2e/webview/inputMenu.spec.ts` | 绿 | 18 passed（菜单项顺序、模型三级子菜单与弹层几何 / 边框 / 滚动条、内联判定、MCP 飞出、选中项滚动居中、用量条、斜杠命令） |
| 既有回归（webview-ui 车道全量） | `npx playwright test -c e2e/playwright.config.ts --project=webview-ui` | 绿 | 187 条：186 passed，唯一一条红是 `overlayMountProxy.spec.ts:420` 在 `context.close()` 写 trace 时 ENOENT——与另一次并发跑的 playwright 进程共用 `test-results/` 撞了产物目录，单跑该文件 18 passed，与本次改动无关 |
| 类型 / lint | `npm run check-types:webview && npm run check-types:electron && npm run lint && npm run check-types:e2e` | 绿 | 根入口 `npm run check-types` 本机红在 `.gitignore` 掉的 `exp/` 草稿被根 tsconfig 的 `**/*` 卷进来（`TS6059 rootDir`），与本次改动无关，故分项目跑 |
| 文档 lint | `npm run test:unit -- docs-lint` | 绿 | 56 组全过（缺陷规格结构、US ↔ e2e 映射、章节引用）。同提交把该口径补进 `docs/features/user-stories/dialog-core.md` 的 US-8 验收第 8 条——此前只写在代码注释里，基线缺一条 |
