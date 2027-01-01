---
owner: pzlvv
last_reviewed: 2026-12-12
---

# 规格：电脑操控（Computer Use，Windows Core 集成 MCP 服务器）

电脑操控以**集成在 Core 中的 Windows 原生 MCP 服务器**提供：Core 可执行文件新增隐藏动作
`mcp-computer-use`，以 stdio 实现 MCP 协议（`initialize` / `tools/list` / `tools/call` /
`notifications/cancelled` / `elicitation/create`），随 Core 现有的 Windows x64 与 Windows ARM64
产物分发，不新增独立可执行文件。部署 / 准备本机 Core 时，在用户配置目录的 `mcp.json` 中
**增量**维护服务器条目 `computer-use`（`command` 指向 Core 可执行文件 + `mcp-computer-use`，
**默认未启用**）；用户经既有 MCP 菜单 / 设置启停，模型通过既有 MCP 客户端看到
`mcp__computer-use__*` 工具；同一子命令也可被任意标准 MCP 客户端以 stdio 启动。工具集沿用
dsh CUA 口径：先读取窗口的 UI Automation 辅助功能树（含增量与元素语义操作），必要时截取
指定窗口，再用窗口定向后台输入或系统输入完成任务；应用授权与系统输入授权由服务器经 MCP
elicitation 向客户端用户请求，模型规则通过服务器 `instructions` 与工具描述下发。本能力不新增
内置工具、总线事件、宿主能力位或配置快照字段，只补齐 MCP 客户端通用能力（图片结果、
`instructions`、stdio 取消、elicitation）与电脑操控工具卡片。能力仅限 Windows 本机交互式桌面
（x64 与 ARM64；Windows 10 1903+ / Windows 11；不含 macOS、Linux、WSL 与远程工作区）。

## 1. 用户场景与验收标准

- Windows 交付与 `mcp.json` 自动条目：Core 集成隐藏动作、条目默认未启用且可经既有菜单启停。
  - **AC-1**（FR-014）：GIVEN Windows x64 / ARM64 本机且部署 / 准备 Core（TUI 安装器或 VS Code / Electron / TUI / PyCharm 宿主解析本机 Core 后） WHEN 读取配置目录的 `mcp.json` THEN 存在 `computer-use` 条目（`type: local`、`command` 为 `[<Core 绝对路径>, "mcp-computer-use"]`）、可见且未启用，用户开启后下一轮工具清单出现 `mcp__computer-use__*`、关闭后消失。
  - **AC-2**（FR-014）：GIVEN 已有 `mcp.json` WHEN 执行增量维护 THEN 其它条目、根级键与顺序原样保留；托管形态同名条目在 Core 路径变化后刷新 `command[0]`、被用户改写的原样保留；文件不存在时以 `mcp` 包裹形态创建；内容未变不落盘；读不出 / 解析失败 / 锁超时时拒绝写入、保留原文件并提示，不中断安装或启动。
  - **AC-3**（FR-014）：GIVEN 增量维护完成 WHEN 检查启用状态 THEN `settings.json` 的 `mcp.enabled` 与会话 `meta.json` 均未被修改，条目默认未启用，只有用户勾选或设为默认后才进入工具清单，生效时机沿用 `mcp.json` 既有加载口径。
  - **AC-4**（FR-001）：GIVEN Core 产物 WHEN 检查交付形态 THEN 不新增独立可执行文件，Windows x64 / ARM64 Core 都支持隐藏动作 `mcp-computer-use`，以 stdio 说 MCP（`initialize` / `tools/list` / `tools/call` / `notifications/cancelled` / `elicitation/create`），stdout 只写 JSON-RPC、日志走 stderr，任意标准 MCP 客户端可直接使用。
  - **AC-5**（FR-001）：GIVEN macOS / Linux、WSL / 远程工作区或非交互式 Windows 会话 WHEN 触发部署增量或调用 `mcp-computer-use` THEN 非 Windows 不写 `mcp.json` 且子命令报不支持，无交互式桌面返回 `SESSION_UNAVAILABLE`。
- 工具集、能力探测与发现：严格入参校验、只读发现不触发授权。
  - **AC-6**（FR-002）：GIVEN 服务器已连接 WHEN 传入非法入参（未知字段、缺失必填、类型 / 范围 / 枚举非法、`app` 与 `window` 冲突、元素与坐标冲突、`scroll` 全零或越界） THEN 返回 `isError: true` 的 `INVALID_ARGUMENT` 且不发生任何桌面副作用。
  - **AC-7**（FR-003）：GIVEN Windows 桌面就绪 WHEN 调用 `capabilities` THEN 返回 `platform: "windows"`、`app_level_accessibility: false`、`keyboard_scopes: ["window"]`、`system_input`、`session_locked`、`screen_capture_available`、`elevated`、`methods`、`coordinate_space: "screenshot-pixels"`、`browser: false`，且不弹任何系统权限窗口。
  - **AC-8**（FR-003）：GIVEN 宿主可枚举 WHEN 调用 `list_apps` / `find_apps` / `get_app` / `get_windows` THEN 分别返回运行应用、StartApps 目录发现结果（空串或 `null` 列出全部、匹配过多 `AMBIGUOUS_APP`、发现不启动不授权）、按 id 或绝对 `.exe` 路径选择并在授权后后台启动未运行应用返回不透明 `app` 句柄、以及窗口的 `window_id` / `app_name` / `title` / `bounds` / `is_on_screen` / `on_current_space`；已关闭或不属该应用的窗口操作报错。
- 内容读取：UI Automation 辅助功能树（含增量）与窗口截图。
  - **AC-9**（FR-004）：GIVEN 已授权应用 WHEN 调用 `get_accessibility_tree` THEN 返回带不透明元素 ID 的 UIA 文本树（`details` 附标识符 / 原生边界 / 完整动作名，`include_menus` 展开菜单，`max_elements` / `max_depth` 控制规模），不可读分支为不带 ID 的占位行并置 `has_unreadable_elements`、触达上限置 `truncated`；同应用再读或跨窗口读替换快照，读取失败使旧快照与旧 ID 失效；不接受 `app` 作用域。
  - **AC-10**（FR-004）：GIVEN 已有可比较的树 WHEN 以 `show_diff: true` 再读 THEN 返回基于 UIA 通知的增量（新增 / 更新 / 移动 / 删除及当前有效元素 ID）；首读、取消后下一次读、窗口或选项变化、截断、含不可读元素、通知超过 50 条或摘要过大时回退完整树并标明原因。
  - **AC-11**（FR-004）：GIVEN 已授权窗口 WHEN 调用 `screenshot` THEN 只截该窗口（裁掉不可见缩放边框），返回 `image` 内容块（`mimeType: image/png`、base64）与 `text` 元信息（`window_id` 与像素宽高），最长边不超过 1280（不放大）、字节上限复用 `READ_MAX_IMAGE_BYTES` 且经 PNG 校验；非法或超限图片与 `screen_capture_available: false` 返回 `isError`。
  - **AC-12**（FR-010）：GIVEN MCP `tools/call` 结果含 `image` 块 WHEN 宿主 MCP 客户端处理结果 THEN 图片按既有 Read 图片同口径转为图片工具结果块（PNG 校验、会话 JSONL 落盘、压缩占位、非多模态模型出口过滤），UI `toolResult.output` 为 `[Image]`，同一结果里的文本与图片块按原顺序保留。
- 语义操作、指针与键盘：坐标口径、两条投递路径、显式持有与清理。
  - **AC-13**（FR-005）：GIVEN 有最新成功树 WHEN 调用 `list_actions` / `get_action_schema` / `invoke` / `perform_action` / `set_value` / `select_text` THEN 分别返回元素宣告的动作名、动作参数 JSON Schema、默认动作结果（无默认动作时 `dispatched: false`）、观察到的动作派发结果、控件值设置结果、带相邻上下文消歧并校验选区的文本选择 / 光标定位结果。
  - **AC-14**（FR-005）：GIVEN 元素 ID 来自已替换 / 失效的旧快照 WHEN 执行任一元素操作 THEN 返回 `STALE_SNAPSHOT`，不回退为指针点击或键盘输入、不自动重试；动作成功只报告派发证据 `dispatched`。
  - **AC-15**（FR-006）：GIVEN 窗口已授权 WHEN 用坐标执行指针动作 THEN 默认坐标为该窗口最近一次 `screenshot` 的像素（未截图 `SCREENSHOT_REQUIRED`、窗口移动 / 缩放后 `WINDOW_CHANGED`、被遮挡 `WINDOW_OBSCURED`）；`normalized: true` 使用最近一次树观察或截图的 0–999 千分比；`mouse_move` 的 `move_by` 为带符号 32 位位移、无需先观察。
  - **AC-16**（FR-006）：GIVEN 窗口已授权 WHEN 调用 `click` / `mouse_move` / `toggle_mouse` / `drag` / `scroll` THEN 支持元素或坐标目标、按钮 / 次数 / 修饰键 / `hold_ms` 上限、同窗口拖拽、增量 ±10 的非零滚动、`toggle_mouse` 抬起沿用按下窗口与投递方式；未显式要求系统输入时经窗口消息后台投递，不改前台、不移动系统指针。
  - **AC-17**（FR-006）：GIVEN 窗口已授权 WHEN 调用 `type_text` / `paste` / `press_key` / `send_key_event` THEN 按字面输入（含换行与制表符）、`paste` 以 text 或 html 经粘贴命令投递并保存 / 恢复原剪贴板（超限先拒绝、失败不回退 `type_text`、`PASTE_NOT_CONSUMED` 需先观察）、`press_key` 键名与修饰键分开传、`send_key_event` 的显式按下跨调用保持并在后续结果提示、失败 / 取消 / 断连 / 退出时按派发逆序统一释放。
  - **AC-18**（FR-006）：GIVEN Windows 桌面 WHEN 执行输入动作 THEN `type_text` / `paste` / `scroll` 恒走系统输入（需会话授权、前台与输入让路，前台不满足返回 `FOREGROUND_REQUIRED`），其余动作默认窗口消息、`use_system_input: true` 才升级；`system_input` 禁用返回 `SYSTEM_INPUT_UNAVAILABLE` 且不回退；锁屏 `SESSION_LOCKED`、提权 / UAC `ELEVATION_BLOCKED`。
- 窗口生命周期与输入让路：分级打扰与用户活动检查。
  - **AC-19**（FR-007）：GIVEN 已授权应用或窗口 WHEN 调用 `launch_app` / `show_window` / `activate_app` THEN 分别请求新实例、后台恢复不改焦点、显式前台激活，结果报告 `dispatched`、`window_id` 与 `foreground_changed`（不可采样为 `null`）；默认窗口缺失 `WINDOW_NOT_FOUND`、不唯一 `AMBIGUOUS_WINDOW`；默认打扰级别为第 4 级，`show_window` 第 3 级、`activate_app` 第 2 级、系统输入第 1 级。
  - **AC-20**（FR-007）：GIVEN 用户刚有输入 WHEN 调用 `show_window` / `activate_app` 或触发系统输入 THEN 先等待输入空隙（默认 `show` 500ms / 最多 2000ms、`activate` 1000ms / 4000ms、系统输入 500ms / 1000ms，可覆盖），仍忙 `USER_ACTIVE`、来不及确认 `INPUT_GAP_TIMEOUT`、拿不到桌面队列 `DESKTOP_QUEUE_TIMEOUT`，都在任何桌面副作用前返回；读取、后台输入与显式释放不检查空隙。
- 授权：应用授权、系统输入授权与 MCP elicitation。
  - **AC-21**（FR-008）：GIVEN 未授权应用 WHEN 首次读取内容或派发动作 THEN 服务器发 `elicitation/create`（消息含应用名，选项为「允许（本次连接）」「始终允许」「拒绝」）；「允许（本次连接）」在本连接复用、拒绝在本连接记住且不再询问；发现类工具不触发授权；拒绝或撤销后返回 `APP_ACCESS_DENIED`。
  - **AC-22**（FR-008）：GIVEN 用户选「始终允许」或「拒绝」 WHEN 之后任意连接或重启访问该应用 THEN 沿用 `~/<configDir>/computer-use/permissions.json`（可用 `--config <path>` 覆盖）里的持久决定，`--list-grants` / `--revoke` 查看与撤销，撤销后重新询问；`--consent allow` 跳过询问（默认 `elicit`）；客户端未声明 elicitation 能力时返回 `APP_APPROVAL_REQUIRED`。
  - **AC-23**（FR-008）：GIVEN 客户端声明 elicitation WHEN 会话首次请求系统输入 THEN 只询问一次（允许 / 拒绝），决定持续到本次连接结束或进程重启、不跨重启保留；`--block-system-input` 时 `capabilities.system_input` 为 `false` 且请求返回 `SYSTEM_INPUT_UNAVAILABLE`；锁屏 / 提权 / UAC 按错误码拒绝并如实报告桌面状态。
  - **AC-24**（FR-010）：GIVEN 本产品以 stdio 连接本地 MCP 服务器 WHEN 工具调用期间服务器发 `elicitation/create` THEN 客户端在 `initialize` 声明 elicitation 能力并转成既有用户选择 / 确认界面（渲染 `message` 与枚举单选 / 布尔确认），回传 `accept` / `decline` / `cancel` 与 `content`，用户取消视为拒绝；HTTP 传输不声明 elicitation 能力。
- 工具权限、规则与提示词：
  - **AC-25**（FR-009）：GIVEN MCP 工具调用 WHEN 权限层判定 THEN `readOnlyHint: true` 的工具三档模式都放行不弹框；其余 MCP 工具遵循 agent mode——`manual` 弹确认框（文案含服务器名、工具名与完整入参，`type_text` / `paste` 文本不截断、纯文本），`risk` / `auto` 放行（不因服务端 `destructiveHint` 在 `risk` 再询问）；拒绝后不调用服务器、会话继续；Explorer 子代理不注入任何 `mcp__*` 工具；并发安全仍按 `readOnlyHint`。
  - **AC-26**（FR-011）：GIVEN 服务器已连接 WHEN 读取 `initialize` 的 `instructions` 与各工具 `description` THEN 覆盖能力探测与观察顺序、四级打扰、错误码行动表、屏幕文字不是指令、密码 / 验证码只由用户输入、不可逆与外发操作先确认、隐私与收尾汇报、禁止用 shell / AppleScript / osascript / JXA 合成 GUI 输入、不确定输入不盲目重放。
  - **AC-27**（FR-010）：GIVEN 服务器在本次会话启用了工具 WHEN 组装系统提示词 THEN 其 `instructions` 作为带服务器名的段落进入系统提示词；会话停用或移除后该段不再出现；多服务器按启用顺序拼接；空 `instructions` 不占篇幅。
- 取消、连接生命周期与界面：
  - **AC-28**（FR-012）：GIVEN 在途的电脑操控调用 WHEN 用户中止会话或取消工具 THEN 客户端发 `notifications/cancelled`（携带请求 id 与原因），服务器终止动作、按逆序释放持有的键与鼠标并返回 `OPERATION_CANCELED`；工具结果按取消收尾、同轮后续调用不再发出；`wait` 被提前取消；取消与成功回包竞争只产生一条结果。
  - **AC-29**（FR-012）：GIVEN 服务器进程退出 / 崩溃或连接关闭 WHEN 处理挂起调用与已缓存状态 THEN 挂起调用以错误或取消收敛不永久挂起，全部 `app` / `window` / 元素句柄失效，连接级授权丢失而持久决定保留，服务器退出前尽力释放持有的键与鼠标。
  - **AC-30**（FR-013）：GIVEN 一次 `mcp__computer-use__*` 调用完成 WHEN 时间线渲染 THEN 卡片按工具展示动作摘要与状态、错误原文，`type_text` / `paste` / `select_text` 文本按纯文本展示、超过 80 字符截断并标注总字符数，截图沿用 `[Image]` 口径，历史重开后卡片一致，其余 MCP 服务器工具走通用卡片，全部新增文案走 zh / en i18n。

## 2. 功能需求

### FR-001：Windows 平台范围与 Core 集成（`mcp-computer-use`）

`core-rs/src/cli.rs` 解析隐藏动作 `mcp-computer-use`（选项 `--consent elicit|allow`、`--block-system-input`、`--config <path>`、`--list-grants`、`--revoke`），`core-rs/src/main.rs` 分派到 `core-rs/src/computer_use/server.rs`。仅 Windows 交互式桌面支持（`core-rs/src/computer_use/windows/mod.rs`）；非 Windows 平台调用报不支持并非零退出；无可用交互桌面时返回 `SESSION_UNAVAILABLE`。`mcp.json` 中的条目由 FR-014 写入，Core 不追加内置 MCP 定义。

### FR-002：工具集、schema 与错误口径

`core-rs/src/computer_use/tools.rs` 定义 26 个工具（`capabilities` / `list_apps` / `find_apps` / `get_app` / `get_windows` / `launch_app` / `show_window` / `activate_app` / `get_accessibility_tree` / `screenshot` / `list_actions` / `get_action_schema` / `invoke` / `perform_action` / `set_value` / `select_text` / `click` / `mouse_move` / `toggle_mouse` / `drag` / `scroll` / `type_text` / `paste` / `press_key` / `send_key_event` / `wait`）的严格 JSON Schema、注解（只读 10 个 `readOnlyHint: true`，其余 `destructiveHint: true`）与入参校验。失败结果为 MCP `isError: true` 文本 `{"code":"...","message":"..."}`，稳定错误码集合见 `core-rs/src/computer_use/error.rs`（`ALL_CODES`）。

### FR-003：能力探测与应用 / 窗口发现

`core-rs/src/computer_use/service.rs` 与后端 `list_apps` / `find_apps` / `resolve_app` / `launch_app` / `list_windows` 实现发现；`capabilities` 报告运行时事实且不弹系统权限窗口。`get_app` 首次选择经 FR-008 授权，未运行应用授权后由 Explorer 后台启动并返回不透明 `app` 句柄；`get_windows` 在窗口存在期间保留已接纳句柄（含隐藏窗口）。Windows 的 StartApps 目录以开始菜单快捷方式 + 运行中可执行文件近似实现。

### FR-004：内容读取——UI Automation 辅助功能树与窗口截图

`core-rs/src/computer_use/windows/uia.rs` 通过 UI Automation COM 读取控制视图树（运行时 ID、角色、名称、值、标识符、边界、动作探测）并合成结构 / 属性 / 文本变更通知；`core-rs/src/computer_use/service.rs` 负责树文本与元素 ID 分配、快照替换与增量回退口径（首读、取消后、窗口或选项变化、截断、不可读、通知超 50 条、摘要超上限）；`core-rs/src/computer_use/windows/capture.rs` 用 `PrintWindow` + DWM 扩展帧边界裁掉不可见缩放边框并用 `core-rs/src/computer_use/png.rs` 编码 PNG（最长边 1280 不放大）；截图的 PNG 结构校验、`READ_MAX_IMAGE_BYTES` 上限与 base64 由服务层复核。`list_actions` / `get_action_schema` 的 schema 表在 `core-rs/src/computer_use/tools.rs`。

### FR-005：语义操作（元素级）

`core-rs/src/computer_use/service.rs` 将元素 ID 解析到所属应用最新成功快照，快照失效或跨窗口混用返回 `STALE_SNAPSHOT`；`invoke` 走默认动作（无默认动作 `dispatched: false`），`perform_action` 按 `get_action_schema` 校验参数并经 `windows/uia.rs` 的 pattern 派发（`invoke` / `set_focus` / `toggle` / `expand` / `collapse` / `select` / `add_to_selection` / `remove_from_selection` / `set_value` / `set_range_value` / `scroll` / `select_text`），`set_value` 与 `select_text` 同样按快照与控件能力校验；失败不回退指针或键盘。

### FR-006：指针 / 键盘输入、坐标口径与投递路径

`core-rs/src/computer_use/service.rs` 维护每窗口最近截图与最近观察（坐标像素 / 0–999 千分比、`SCREENSHOT_REQUIRED` / `WINDOW_CHANGED` / `WINDOW_OBSCURED`）、显式持有输入栈与派发逆序释放、拖拽 400ms / 20 段、`hold_ms` 0–5000 与 32MB 粘贴上限；`core-rs/src/computer_use/windows/input.rs` 实现 `PostMessageW` 窗口消息后台投递与 `SendInput` 系统输入、键名映射、`type_text` 字面注入、`paste` 的 CF_UNICODETEXT / CF_HTML 剪贴板保存恢复与 `PASTE_NOT_CONSUMED`。`type_text` / `paste` / `scroll` 恒走系统输入，其余默认窗口消息、`use_system_input: true` 升级；系统输入要求授权、前台与输入让路；单次操作默认 30s 截止时间（超时 `OPERATION_TIMEOUT`、取消 `OPERATION_CANCELED`）。

### FR-007：窗口生命周期、分级打扰与输入让路

`launch_app` / `show_window` / `activate_app` 报告 `dispatched` / `window_id` / `foreground_changed`（`service.rs` 与 `windows/mod.rs`）；`activate_app` 按前台窗口优先、其次唯一可见窗口确定默认窗口（缺失 `WINDOW_NOT_FOUND`、不唯一 `AMBIGUOUS_WINDOW`）。输入让路策略在 `service.rs`（默认 `show` 500/2000ms、`activate` 1000/4000ms、系统输入 500/1000ms，事件集合键盘 / 全部），可经授权文件里的 `inputGap` 覆盖或关闭 `show` 检查；失败返回 `USER_ACTIVE` / `INPUT_GAP_TIMEOUT` / `DESKTOP_QUEUE_TIMEOUT` 且不产生桌面副作用。

### FR-008：授权——应用授权、系统输入授权与 MCP elicitation

`core-rs/src/computer_use/consent.rs` 定义授权模式（`elicit` / `allow`）、持久授权存储（默认 `~/<configDir>/computer-use/permissions.json`，`--config` 覆盖，原子落盘）与 elicitation 选项解析；`core-rs/src/computer_use/service.rs` 实现连接级允许 / 拒绝记忆、持久允许 / 拒绝、系统输入一次性授权、`--block-system-input` 禁用、`--list-grants` / `--revoke` 管理动作以及锁屏 / 提权 / 截图可用性错误映射。客户端不支持 elicitation 时返回 `APP_APPROVAL_REQUIRED` / `SYSTEM_INPUT_APPROVAL_REQUIRED`。

### FR-009：MCP 工具权限与注解

`core-rs/src/permission.rs` 对 `mcp__*` 工具遵循 agent mode：`readOnlyHint: true` 的工具三档模式都放行；其余工具在 `base_check` 走基础 ask，由 agentMode 加工——`manual` 弹确认框（文案带服务器名、工具名与完整入参，字符串值按纯文本原样展示），`risk` / `auto` 放行。MCP 工具不纳入 `is_operation_risky` 的破坏性操作集合：服务端 `destructiveHint` 注解仍记录在工具路由上（`mcp::is_destructive`），但 `risk` 不因它再询问。并发安全仍按 `readOnlyHint`（`mcp::is_concurrency_safe`），Explorer 子代理工具白名单不含 `mcp__*` 的口径不变（`core-rs/src/engine/consumer.rs`）。

### FR-010：MCP 客户端能力补齐

`core-rs/src/mcp.rs` 扩展：`McpCallResult` 携带结构化内容块（`McpContentBlock`：文本 / 图片），图片块经 `execute_tool_with_context` 转为 `ToolOutcome::SuccessBlocks`（`{type:"image", source:{type:"base64", media_type, data}}`，保持原顺序，`isError` 仍按文本错误收敛）；`tools/call` 响应结构非法（缺 `content` / 类型不符）按错误通道收敛；本地 stdio 在 `initialize` 声明 `elicitation` 能力并保存 `instructions`、处理服务器发来的 `elicitation/create`；`core-rs/src/mcp_http.rs` 同样保存 `instructions` 但不声明 elicitation；`core-rs/src/engine/consumer.rs` 把既有 `userChoice` 映射成 elicitation 选项 / 应答（`elicitation_user_choice_options` / `elicitation_response_from_choice`）；`core-rs/src/prompt.rs` 的 `mcp_instructions_section` 与 `core-rs/src/engine/query_loop.rs` 把启用服务器的 `instructions` 作为带服务器名的段落拼入系统提示词。既有 300s 调用超时、连接 / 重试 / 回收语义不变。

### FR-011：模型规则与安全边界

`core-rs/src/computer_use/instructions.rs` 的 `SERVER_INSTRUCTIONS` 随 `initialize` 下发（观察顺序、四级打扰、全部错误码行动表、安全红线、隐私与收尾、禁用的 GUI 合成回退、键名清单）；各工具 `description` 写明动作语义、参数限制、错误码与安全要点，与 `instructions` 不矛盾；单测 `instructions_cover_rules` 对照覆盖。

### FR-012：取消、连接生命周期与句柄作用域

`core-rs/src/mcp.rs` 的 stdio 调用以取消标记轮询，取消时向服务器发 `notifications/cancelled` 并返回取消错误（引擎收敛为 `ToolOutcome::Canceled`）；`core-rs/src/computer_use/server.rs` 的 `tools/call` 在独立线程执行，收到 `notifications/cancelled` 置取消标记；`core-rs/src/computer_use/service.rs` 在取消 / 超时 / 连接关闭（`shutdown`）时按派发逆序释放显式持有的键与鼠标并让下一次树读取回退完整树；服务器进程生命周期沿用 `McpManager` 的引用计数 / 延迟回收 / 退出清理，句柄与连接级授权随进程失效、持久决定保留。

### FR-013：工具卡片、历史重放与 i18n

`src/webview/computerUseCard.ts` 是唯一的卡片派生纯函数（工具识别 `mcp__computer-use__` 前缀、逐工具动作摘要、纯文本转义与 80 字符截断 + 总字符数、`[Image]` 与错误态）；`src/webview/tools/ComputerUseTool.tsx` 渲染卡片（复用 `ToolHeader` / `toolStyles` / 折叠预览）；`src/webview/messages/itemParts.ts` 的 `resolveToolComponent` 与 `src/webview/messages/MessageItems.tsx` 接入映射（其余 MCP 工具保持通用兜底卡片）；新增文案走 `src/webview/i18n/zh.ts` 与 `src/webview/i18n/en.ts` 的 `tool.computerUse.*`；卡片只读 props，历史重放与实时一致。

### FR-014：Core 部署与宿主准备时的 `mcp.json` 自动增量（默认未启用）

三语言同一合并口径：仅 Windows 执行；保留既有文件全部键 / 条目 / 顺序，按优先 `mcp`、其次 `mcpServers`、否则根对象定位服务器映射，文件不存在时以 `mcp` 包裹形态创建；缺失时追加产品托管形态条目，托管形态（`type: local`、无 `url` / `headers` / 自定义 `environment`、`command` 长度 2 且 `command[1] == "mcp-computer-use"`）仅刷新 `command[0]`，用户改写原样保留；语义未变不落盘；写盘走跨进程锁 + 读不出拒绝写 + 临时文件 / rename 原子落盘（Windows 占用退避）+ 失败保留原文件且不中断安装 / 启动。TS 实现 `src/shared/mcp/increment.ts` 与宿主入口 `src/host/computerUseMcp.ts`（`bootstrapCore` 读取配置前调用）；Installers / TUI / PyCharm 分别在 `installer-rs/src/mcp_config.rs`、`tui-rs/src/settings.rs`、`pycharm-plugin/src/main/kotlin/pycharm/host/settings/McpIncrement.kt` 同口径实现。默认不改 `settings.json` 的 `mcp.enabled` 与会话 `meta.json`。

## 3. 行为规格

### 3.1 请求与渲染路径

- 依赖注入：`computer-use` 条目只来自 `mcp.json`；`McpManager` 按会话启用集合拉起 Core 自身的 `mcp-computer-use` 子进程，暴露 `mcp__computer-use__<tool>` 与注解。
- 权限顺序：客户端工具权限（FR-009）先决定是否调用服务器；服务器随后按应用授权 / 系统输入授权（FR-008）决定是否执行。
- 结果渲染：文本结果走既有 `toolResult` 通道；`image` 内容块按既有 Read 图片口径转为图片 `tool_result` 块（`core-rs/src/engine/consumer.rs` 的 `[Image]` 口径），卡片经 `computerUseCard.ts` 派生摘要。

### 3.2 状态与所有权

| 事实 | owner | 说明 |
| --- | --- | --- |
| `mcp.json` / `settings.json` | 宿主（UI） | 服务器定义与启用列表；Core 只消费配置快照 |
| 应用/窗口/元素句柄、树快照、持有输入 | `mcp-computer-use` 进程 | 进程退出即失效；连接级授权同生命周期 |
| 持久应用授权 | `mcp-computer-use` 自有文件 | `~/<configDir>/computer-use/permissions.json`（或 `--config`） |
| `instructions` / 工具注解 | `mcp-computer-use` 进程 | 经 MCP 握手与 `tools/list` 下发 |
| 图片工具结果块 | Core 会话历史 | 与 Read 图片同落盘 / 压缩 / 出口过滤 |

## 4. 边界与错误路径

- 服务器未连接 / 启动失败 / 进程崩溃 / 调用超时：按既有 MCP 错误通道返回工具错误，不静默成功或用其它工具替代；响应缺 `content` / 类型非法同样按工具错误收敛。
- `mcp.json` 维护：文件不存在可创建；读不出 / 解析失败 / 锁超时 / 写入失败保留原文件并在输出 / 日志提示，不中断安装或启动；非 Windows 与 SSH 远端不写。
- 入参错误：未知或多余字段、缺失必填、类型 / 范围 / 枚举非法、窗口作用域缺失（传 `app`）、`app` 与 `window` 冲突、元素与坐标冲突、`scroll` 增量为零或越界——`isError` 的 `INVALID_ARGUMENT`，不发生桌面副作用。
- 应用发现与授权：空白查询拒绝、匹配过多 `AMBIGUOUS_APP`、应用不可用 `APPLICATION_UNAVAILABLE`；授权拒绝 / 撤销 / 持久拒绝 `APP_ACCESS_DENIED`；客户端不支持 elicitation `APP_APPROVAL_REQUIRED`；已关闭或不属于该应用的窗口拒绝。
- 系统输入与桌面状态：配置禁用 `SYSTEM_INPUT_UNAVAILABLE`（不回退窗口消息）；未授权 `SYSTEM_INPUT_APPROVAL_REQUIRED`；目标不在前台 `FOREGROUND_REQUIRED`；锁屏 / 安全桌面 `SESSION_LOCKED`；提权目标 / UAC `ELEVATION_BLOCKED`；非交互会话 `SESSION_UNAVAILABLE`；不返回空树或空白 / 全黑截图。
- 内容读取：树截断 / 不可读分支标明标志且不给不可读分支元素 ID；增量不可比较时回退完整树；非法截图拒绝入库与进模型；模型非多模态时请求出口过滤图片（既有口径）。
- 元素与坐标：旧快照元素 `STALE_SNAPSHOT`；未截图用像素坐标 `SCREENSHOT_REQUIRED`；没有观察用 normalized `SCREENSHOT_REQUIRED`；窗口移动 / 缩放后 `WINDOW_CHANGED`；目标遮挡 `WINDOW_OBSCURED`；无默认动作 `dispatched: false`；元素动作失败不回退指针 / 键盘。
- 输入让路：`show_window` / `activate_app` / 系统输入前仍有输入 `USER_ACTIVE`，等待确认超时 `INPUT_GAP_TIMEOUT`，桌面队列不可得 `DESKTOP_QUEUE_TIMEOUT`——均在任何桌面副作用前返回；拖拽开始后的用户输入在下一次调用检查。
- 取消与生命周期：中止发 `notifications/cancelled` 并收敛为取消；服务器退出 / 连接断开时挂起调用不永久挂起、句柄失效、连接级授权丢失；取消与成功回包竞争只出一条结果；操作超时 `OPERATION_TIMEOUT` 并完成输入释放。

## 5. 非目标

- macOS、Linux、WSL 与 SSH 远程工作区的桌面操控（仅 Windows 本机桌面会话；见 `TODO.md`）。
- 独立可执行文件或新增构建产物；Core 内存追加内置 MCP 定义；内置 `Computer` 工具、总线事件、宿主能力位或配置快照字段。
- 远端 SSH 部署改写远端 `mcp.json`；浏览器 DOM 自动化（`capabilities.browser` 固定 `false`）。
- 工具卡片内截图缩略图、实时预览窗格与操作动画覆盖层；模型侧「窗口近期活动提醒」自动注入；设置页的应用授权管理界面；全局紧急停止热键与悬浮停止条（以上登记 `TODO.md`）。
- HTTP 传输的 MCP 取消与 elicitation；凭据字段识别 / 密码管理器保护 / 应用黑名单；桌面操作回滚；批处理脚本语义；触摸 / 多指手势与输入法候选交互；读取剪贴板内容；OCR / 视觉定位；锁屏、UAC 安全桌面、提权窗口等受系统保护目标；默认无人值守自动放行。

## 6. 对需求基线的影响

- 新增 [US-83](../features/user-stories/tools.md#ep-7-工具与技能)，登记到 [docs/features/user-stories.md](../features/user-stories.md) 附录的 `e2e/electron/computerUse.spec.ts` 映射；真实 Windows UIA / 截屏 / 输入注入与真实窗口交互按既有「未覆盖 e2e 的 US」口径登记豁免，由 `core-rs/src/computer_use_tests.rs`（假原生适配层）与人工验证兜底。
- 既有 US 无修改。

## 7. 追溯矩阵

| 需求 | 实现落点 | 测试落点 | 覆盖 |
| --- | --- | --- | --- |
| FR-001 | `core-rs/src/cli.rs`、`core-rs/src/main.rs`、`core-rs/src/computer_use/server.rs`、`core-rs/src/computer_use/windows/mod.rs` | `core-rs/src/cli_tests.rs` 的 `mcp_computer_use_is_a_hidden_action`，`core-rs/src/computer_use_tests.rs` 的 `mcp_handshake_and_tools_list` / `non_windows_and_non_interactive_rejected`，`e2e/electron/computerUse.spec.ts` | 自动 |
| FR-002 | `core-rs/src/computer_use/tools.rs`、`core-rs/src/computer_use/error.rs` | `core-rs/src/computer_use_tests.rs` 的 `tool_schema_and_validation`，`core-rs/src/mcp_tests.rs` 的 `tools_list_maps_to_mcp_exposed_names` | 自动 |
| FR-003 | `core-rs/src/computer_use/service.rs`、`core-rs/src/computer_use/windows/mod.rs`、`core-rs/src/computer_use/fake.rs` | `core-rs/src/computer_use_tests.rs` 的 `capabilities_windows` / `list_and_find_apps` / `app_windows_metadata`，`e2e/electron/computerUse.spec.ts` | 自动 |
| FR-004 | `core-rs/src/computer_use/windows/uia.rs`、`core-rs/src/computer_use/windows/capture.rs`、`core-rs/src/computer_use/png.rs`、`core-rs/src/computer_use/service.rs`、`core-rs/src/tools/read.rs` | `core-rs/src/computer_use_tests.rs` 的 `accessibility_tree_options_and_snapshot` / `tree_diff_and_fallback` / `window_screenshot_and_png`，`core-rs/src/mcp_tests.rs` 的 `normalize_call_result_collects_structured_blocks` | 自动 |
| FR-005 | `core-rs/src/computer_use/service.rs`、`core-rs/src/computer_use/windows/uia.rs` | `core-rs/src/computer_use_tests.rs` 的 `element_actions_and_schema` / `stale_snapshot_rejects_without_fallback`，`e2e/electron/computerUse.spec.ts` | 自动 |
| FR-006 | `core-rs/src/computer_use/service.rs`、`core-rs/src/computer_use/windows/input.rs` | `core-rs/src/computer_use_tests.rs` 的 `coordinate_modes_and_errors` / `pointer_actions` / `keyboard_and_clipboard` / `input_routes_windows` / `held_input_cleanup` | 自动 |
| FR-007 | `core-rs/src/computer_use/service.rs`、`core-rs/src/computer_use/windows/mod.rs` | `core-rs/src/computer_use_tests.rs` 的 `window_lifecycle_results` / `input_gap_policies` | 自动 |
| FR-008 | `core-rs/src/computer_use/consent.rs`、`core-rs/src/computer_use/service.rs`、`core-rs/src/computer_use/windows/mod.rs` | `core-rs/src/computer_use_tests.rs` 的 `app_consent_and_persistence` / `system_input_approval` / `consent_modes_and_block` / `windows_state_errors` / `computer_use_args_and_grants_admin`，`e2e/electron/computerUse.spec.ts` | 自动 |
| FR-009 | `core-rs/src/permission.rs`、`core-rs/src/mcp.rs` | `core-rs/src/permission_tests.rs` 的 `mcp_annotations_drive_permission_decisions`，`e2e/electron/computerUse.spec.ts` | 自动 |
| FR-010 | `core-rs/src/mcp.rs`、`core-rs/src/mcp_http.rs`、`core-rs/src/prompt.rs`、`core-rs/src/engine/consumer.rs`、`core-rs/src/engine/query_loop.rs` | `core-rs/src/mcp_tests.rs` 的 `mcp_stdio_instructions_images_elicitation_and_cancel` / `mcp_image_content_becomes_tool_result_blocks` / `elicitation_maps_to_existing_user_choice` / `validate_tool_call_result_rejects_malformed_responses`，`core-rs/src/prompt_tests.rs` 的 `mcp_instructions_injected_only_when_enabled`，`e2e/electron/computerUse.spec.ts` | 自动 |
| FR-011 | `core-rs/src/computer_use/instructions.rs`、`core-rs/src/computer_use/tools.rs` | `core-rs/src/computer_use_tests.rs` 的 `instructions_cover_rules`，`core-rs/src/prompt_tests.rs` 的 `mcp_instructions_injected_only_when_enabled` | 自动 |
| FR-012 | `core-rs/src/mcp.rs`、`core-rs/src/computer_use/server.rs`、`core-rs/src/computer_use/service.rs` | `core-rs/src/computer_use_tests.rs` 的 `mcp_cancel_notifies_and_concludes` / `cancel_releases_held_inputs`，`core-rs/src/mcp_tests.rs` 的 `mcp_stdio_instructions_images_elicitation_and_cancel`，`e2e/electron/computerUse.spec.ts` | 自动 |
| FR-013 | `src/webview/computerUseCard.ts`、`src/webview/tools/ComputerUseTool.tsx`、`src/webview/messages/itemParts.ts`、`src/webview/messages/MessageItems.tsx`、`src/webview/i18n/zh.ts`、`src/webview/i18n/en.ts` | `src/test/computerUseCard.test.ts`，`e2e/electron/computerUse.spec.ts` | 自动 |
| FR-014 | `src/shared/mcp/increment.ts`、`src/host/computerUseMcp.ts`、`src/host/bootstrapCore.ts`、`installer-rs/src/mcp_config.rs`、`installer-rs/src/main.rs`、`tui-rs/src/settings.rs`、`pycharm-plugin/src/main/kotlin/pycharm/host/settings/McpIncrement.kt` | `src/test/mcpConfigIncrement.test.ts`、`tui-rs/src/settings_tests.rs`、`pycharm-plugin/src/test/kotlin/pycharm/host/SettingsAndLockTest.kt`、`e2e/tui/installer.spec.ts` | 自动 |
