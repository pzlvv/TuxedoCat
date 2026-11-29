---
status: 已修
---

# 缺陷：输入区功能菜单「询问模式」上方渲染两条相邻分隔线

输入区「功能开关」菜单（`ul.agent-mode-menu`）在「询问模式」上方画出**两条**相邻的
1px 分隔线，视觉上像是两组之间空了一格。菜单的分组意图是每组之间一条线，重复线既
不表达分组，又让「模型」与「询问模式」之间出现明显的大间距，用户反复报告「询问模式
上面还是有两条分割线」。

## 现状

- `src/webview/InputArea.tsx` 的 `menuItems` 在 `modelGroupItem` 之后连续摆放
  `makeDivider('divider-4')` 与 `makeDivider('divider-5')`，两条都是无条件、中间没有
  任何条目的相邻项（自首次提交起即如此，不是条件渲染的分支）。
- `makeDivider` 的 label 是一个 `height: 1px` 的 div（`margin: 2px 12px`），两个相邻
  条目各画一条线，中间还夹着 antd 菜单项的上下内边距，于是看起来是两条分离的线。
- 菜单分隔线的结构不变量已在仓库里定义（[`src/shared/menuSeparators.ts`](../../src/shared/menuSeparators.ts)：
  首条不能是分隔线、末条不能是分隔线、**相邻两条不能都是分隔线**），但该守护只接在
  Electron 主进程的菜单装配点（原生菜单 / 自绘标题栏菜单 / 托盘 / 加号菜单 / 标签页
  右键菜单）；webview 的功能菜单由 antd `Dropdown` 的 `items` 自建，没有过同一份体检。
- 复现路径：输入区点「功能开关」→ 菜单中「模型」与「询问模式」之间可见上下两条
  1px 分隔线（`e2e/webview/inputMenu.spec.ts` 的 webview-ui 车道可复现）。

## 期望

- 一级功能菜单不出现相邻分隔线；「询问模式」上方只有一条分隔线。
- 其余分组的分隔线数量不变（设置 / Spin 设计 / 联网搜索 / MCP / 模型 / 询问模式 /
  思考强度各自之间仍各有一条线）。

## 不变量

- 一级菜单项顺序（US-8 验收第 1 条）：设置、Spin 设计、联网搜索、MCP、模型、询问模式、
  思考强度。
- 模型三级子菜单、MCP 子菜单、窄视口内联态与二 / 三级弹层的翻边 / 边框 / 滚动条口径
  不受影响。
- 会话配置未就绪时仍只显示加载项（不展示任何配置项与分隔线）。
- 菜单项高度、宽度测量与内联判定的几何口径不变。

## 回归测试

- **RT-1**：功能菜单打开后，`ul.agent-mode-menu` 的直接子项里不存在相邻两条分隔线行
  （分隔线行按「label 内首个子 div 的计算高度为 1px」识别）；「询问模式」上方恰好一条
  （落点：`e2e/webview/inputMenu.spec.ts` 的「US-8 功能菜单不出现相邻分隔线」）。

## 验证记录

| 检查 | 命令 | 结果 | 备注 |
| --- | --- | --- | --- |
| 回归用例（修复前） | `npx playwright test -c e2e/playwright.config.ts --project=webview-ui e2e/webview/inputMenu.spec.ts -g "不出现相邻分隔线"` | 红 | `相邻分隔线出现在第 11 条`：一级菜单 14 行中第 10、11 条都是分隔线，相邻位置正好在「询问模式」上方（模型分组之后） |
| 回归用例（修复后） | 同上 | 绿 | 一级菜单 13 行，分隔线各不相邻；「询问模式」上方只剩 `divider-4` 一条 |
| 既有回归（输入区菜单 e2e 全量） | `npx playwright test -c e2e/playwright.config.ts --project=webview-ui e2e/webview/inputMenu.spec.ts` | 绿 | 15 用例全过（菜单项顺序、模型三级子菜单与弹层形态、MCP、询问模式 / 思考强度、用量条、斜杠命令） |
| 守护单测 | `npm run test:unit -- menuSeparators` | 绿 | 24 项检查全过，含新增「`separator: true` 自绘分隔线计入重复线」与「antd `children` 递归 + key 定位」 |
| 类型 / lint | `npm run check-types && npm run lint` | 绿 | 三份 tsconfig + `eslint src` |
| 守护生效验证 | 临时把 `makeDivider('divider-5')` 加回后重跑上面的 RT-1 命令 | 红 | 打开菜单即抛 `菜单分隔线违规：输入区功能菜单：第 10、11 条是相邻分隔线（重复线）`，菜单不渲染；恢复后复跑 15 用例全绿 |
| 文档 lint | `npm run test:unit -- docs-lint` | 绿 | 章节引用与缺陷规格结构校验通过 |
