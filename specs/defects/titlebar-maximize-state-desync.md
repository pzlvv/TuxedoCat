---
status: 已修
---

# 缺陷：标题栏最大化/还原图标与窗口实际状态脱同步，双击切换两次

自绘标题栏的「最大化 / 还原」按钮是窗口实际最大化状态的单向投影，但这条投影没有
对账：一条推送丢失，图标就永久错；同一处还叠着一个双击缺陷——页面自绘的双击处理
器与 Windows 原生 caption 双击双触发，一次双击把最大化切换了两次。应有行为由
US-31 定义（`docs/features/user-stories/desktop.md`：最小化/最大化(还原)/关闭可用、
双击最大化），缺的是实现侧的对账与单一触发。

## 现状

- 投影只由单向推送驱动：`electron/main.ts` 的 `pushTitlebarWindowState` 仅在
  `maximize` / `unmaximize` / `enter-full-screen` / `leave-full-screen` 四个事件上
  fire-and-forget 地重推 `isMaximized()`，无任何对账；初始值取自 `titlebar:get-state`
  快照，之后不再回读。
- 该事件族在 Windows 上不可靠（electron #27851 / #35223 / #19934），且 snap 排列、
  显示器变更、托盘 hide/show 往返、最小化还原天然不发 maximize 族事件——一条推送
  丢失，图标就永久错（实测：窗口已还原、图标仍为「还原」）。
- 标题栏空白区是 `-webkit-app-region: drag`（`electron/titlebar/styles.css`）：
  Windows 原生把拖拽区当 caption 处理，双击原生切换最大化，而 `electron/titlebar/main.ts`
  的自绘 `dblclick → toggleMaximize` 处理器同时触发——一次双击切换两次（窗口闪动、
  双击看似无效），也放大了丢事件竞态的暴露面。
- OS 级复现路径（snap / 托盘往返）无法在测试里确定性复现：机制用打桩验证
  （假窗口模拟「事实事件丢失、状态已变」），应用内效果由用户跟踪。

## 期望

- 图标投影自愈：事实事件之外，`resize` / `restore` / `show` / `hide` / `focus` 对账
  信号也重读 `isMaximized()` 并重推——snap / 托盘往返 / 最小化还原后，图标收敛到
  窗口的实际状态，丢一条推送不再永久错。
- 双击标题栏空白区恰好切换一次最大化：Windows 交原生 caption 处理、Linux 交窗口
  管理器（拖拽区按 caption 命中测试）、macOS 沿用系统行为；页面不再自绘切换。

## 不变量

- IPC 契约不变：`titlebar:window-state` 通道名与载荷（`{ maximized: boolean }`）
  不变，渲染层 `onWindowState` 订阅与 `applyWindowState` 不变。
- 初始状态仍来自 `titlebar:get-state` 快照；最大化按钮的点击路径
  （`titlebar:toggle-maximize`）不变。
- 推送幂等（重复推同一值无副作用）；对账信号只读状态、不改状态。
- 标题栏其他推送（mode-state / workspaces / activity / completion）与菜单行为不变。

## 回归测试

落点：`src/test/titlebarWindowStateSync.test.ts`。机制用打桩驱动（OS 级事件丢失无法
确定性复现，假窗口模拟「状态已变但事实事件丢失」正是缺陷的机制形态）；接线在
import `electron` 的文件里、不在测试编译范围，用源码静态断言（删掉接线即缺陷形态）。

- **RT-1**：四个事实事件按当时 `isMaximized()` 值依次推送（用例
  「RT-1 事实事件按当时 isMaximized() 值依次推送」）
- **RT-2**：事实事件丢失后，`resize` / `restore` / `show` / `hide` / `focus` 每个对账
  信号都重推当前值；事实事件清单仍是原有四个（用例
  「RT-2 对账信号 …… 重推当前 isMaximized()」五条与两条清单断言）
- **RT-3**：窗口已销毁不推送，与旧接线的存活判断同款（用例
  「RT-3 窗口已销毁时不推送」）
- **RT-4**：detach 之后不再推送（用例「RT-4 detach 之后不再推送」）
- **RT-5**：`electron/main.ts` 经 `attachTitlebarWindowStateSync` 接线并经
  `titlebar:window-state` 推送，旧的内联单事件监听消失（四条用例）
- **RT-6**：`electron/titlebar/main.ts` 不再注册 `dblclick` 处理器，最大化按钮点击
  路径保留（两条用例）

## 验证记录

| 检查 | 命令 | 结果 | 备注 |
| --- | --- | --- | --- |
| 回归用例（修复前） | `npm run test:unit -- titlebarwindowstate` | 红 | `TS2307: Cannot find module '../../electron/titlebarWindowStateSync'`——机制模块尚不存在；接线断言因编译失败未执行 |
| 回归用例（修复后） | `npm run test:unit -- titlebarwindowstate` | 绿 | 16 项断言全过（RT-1 ~ RT-6） |
| 既有回归（全量单测） | `npm run test:unit` | 绿 | 含 docs-lint；2 段 skip（sidebarFiles / sidebarDocViewGit）是 Core 产物前置不满足，与本改动无关 |
| 类型与 lint | `npm run check-types && npm run lint` | 绿 | 三份 tsc 配置 + eslint 全过 |
| 应用内复现路径（snap / 托盘往返 / 最小化还原后图标自愈；双击恰好切换一次） | — | 部分验证 | 机制已由打桩验证；OS 级事件丢失无法在测试里确定性复现，应用内效果由用户跟踪 |
| e2e electron 车道 | `npm run test:e2e:electron` | not-run | 本机 Core 产物未构建（playwright 配置加载期即报错）；且该车道跑在 Linux，双击双触发是 Windows 侧现象，e2e 锁不住 |