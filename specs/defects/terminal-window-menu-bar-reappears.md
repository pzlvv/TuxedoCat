---
status: 已修
---

# 缺陷：终端窗口菜单栏在应用菜单重建后重新出现

远程（SSH）终端窗口应始终无菜单栏（US-54、[docs/hosts/electron-multi-workspace.md 第 14 节](../../docs/hosts/electron-multi-workspace.md#14-远程终端)），实际只在开窗那一刻无菜单：主进程之后任何一次重建应用菜单（打开 / 关闭 / 切换工作区、改界面语言、改快捷键）都会把菜单重新挂到终端窗口上，菜单栏出现在窗口顶部并占据布局，Alt 也随之被菜单消费。

## 现状

- `electron/terminalWindow.ts` 建窗时设 `autoHideMenuBar: false`，随后非 macOS 执行 `win.setMenu(null)`，开窗瞬间 `win.isMenuBarVisible()` 为 `false`。
- Electron 在 Windows / Linux 的 `Menu.setApplicationMenu(menu)` 会把菜单设置到**所有已存在**的 `BrowserWindow` 上（不只是新建窗口），覆盖窗口级的 `setMenu(null)`。`electron/main.ts` 的 `setupMenu()` 每次调用都执行 `Menu.setApplicationMenu(...)`，调用点包括 `activateWorkspace`、`teardownWorkspace`、`writeShortcutValue`、宿主语言变更订阅与启动初始化。
- 因此终端窗口的生命周期内只要发生过任一次 `setupMenu()`，窗口就重新获得应用菜单；`autoHideMenuBar: false` 让它持续显示。
- 复现（本地 `electron-app` 车道，不依赖真实 SSH）：预置本地工作区 + 远程工作区（黑洞端口 + 口令凭证）→ 右键远程标签「打开终端」→ 此时终端窗口无菜单栏 → 右键本地标签「关闭」（`teardownWorkspace` 末尾调 `setupMenu()`）→ 终端窗口 `isMenuBarVisible()` 变为 `true`，菜单栏出现。
- 同一机制也作用于「打开远程工作区」对话框（`electron/main.ts` 的 `openRemoteWorkspaceDialog` 同样 `autoHideMenuBar: false` + `setMenu(null)`），其既有 e2e 只断言开窗时刻的菜单状态。

## 期望

- 终端窗口在打开期间始终无菜单栏：开窗时不可见，且在主进程每次重建应用菜单（`Menu.setApplicationMenu`）之后仍不可见（Alt 不呼出菜单），`autoHideMenuBar` 保持 `false`。
- macOS 不受影响：系统菜单栏是应用级菜单（平台约定），窗口级不调用 `setMenu`。

## 不变量

- 终端窗口的 `autoHideMenuBar: false` 设置、单例 / 关工作区联动关闭 / 应用退出统一销毁的生命周期语义不变。
- 主窗口的自绘标题栏菜单（`titlebarMenuView`）、原生 accelerator 的 `before-input-event` 兜底、macOS 系统菜单分区不变。
- 终端窗口的标签切换快捷键（主进程 `before-input-event` 拦截）与终端页面渲染、主题、字号、标签行为不变。
- 其它窗口（偏好设置、查看器、自绘消息框）的菜单口径不变；打开远程工作区对话框的既有行为（开窗时刻无菜单栏）不变。

## 回归测试

- **RT-1**：本地工作区 + 黑洞端口远程工作区，右键远程标签「打开终端」，断言主进程侧终端窗口 `{ autoHideMenuBar: false, isMenuBarVisible: false }`；再右键本地标签「关闭」（触发 `teardownWorkspace → setupMenu`），断言终端窗口仍是 `{ autoHideMenuBar: false, isMenuBarVisible: false }`（落点：`e2e/electron/terminalWindow.spec.ts` 的「终端窗口无菜单栏：应用菜单重建后仍不出现」）。

## 验证记录

| 检查 | 命令 | 结果 | 备注 |
| --- | --- | --- | --- |
| 回归用例（修复前） | `npx playwright test -c e2e/playwright.config.ts --project=electron-app terminalWindow` | 红 | 开窗后首次断言通过（`visible: false`）；关闭本地工作区触发 `setupMenu` 后第二次断言收到 `{ autoHide: false, visible: true }`，期望 `{ autoHide: false, visible: false }`（17.1s 失败） |
| 回归用例（修复后） | 同上 | 绿 | 2.2s 通过：开窗时与关闭本地工作区（`setupMenu` 重建应用菜单）后终端窗口均为 `{ autoHide: false, visible: false }` |
| 既有回归 | `npx playwright test -c e2e/playwright.config.ts --project=electron-app remoteWorkspace tabContextMenu` | 绿 | 10 条全过（含打开远程工作区对话框的无菜单栏断言与标签页右键菜单动作） |
| 既有回归 | `npx playwright test -c e2e/playwright.config.ts --project=terminal-ui` | 绿 | 18 条终端页面用例全过（标签 / 断开态 / 焦点 / 粘贴 / 快捷键） |
| 真实 SSH 终端 | `npx playwright test -c e2e/playwright.config.ts --project=electron-ssh remoteSshExecution -g "US-54 真实 SSH 终端"` | 绿 | 4.4s 通过：开窗连远端 shell / 标题 / 退出关窗不受影响 |
| 类型与 lint | `npm run check-types && npm run lint && npm run check-types:e2e` | 绿 | — |
| docs-lint | `npm run test:unit -- docs-lint` | 绿 | docsLint 49 / 0、docsLintLocalOnlyPaths 7 / 0 全过 |
