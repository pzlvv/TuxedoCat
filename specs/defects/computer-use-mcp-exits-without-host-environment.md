---
status: 已修
---

# 缺陷：安装版 `mcp-computer-use` 子进程因缺少宿主环境立即退出

电脑操控的 MCP 服务器作为独立子进程（`<core.exe> mcp-computer-use`）启动时，收不到宿主的
`hostEnvironmentProvided`；但授权文件默认路径经由要求宿主环境的 `config::config_home()` 解析，
且普通 MCP 模式在启动期无条件打开授权文件，导致子进程立刻退出（exit code 1），MCP 菜单里
`computer-use` 启动失败（`MCP server "computer-use" 进程已退出`）。

## 现状

- 安装版启动后本机日志出现 `[computer-use] host environment is not provided yet` 与
  `MCP server "computer-use" 进程已退出`（`~\\.tuxedo-cat\\logs\\tuxedo-cat.log`，`exit code 1`）。
- 根因两处：
  - `GrantStore::default_path()`（`core-rs/src/computer_use/consent.rs`）走
    `config::config_home()`，而该函数要求 `hostEnvironmentProvided` 已到达；
  - `run_with`（`core-rs/src/computer_use/mod.rs`）无条件先执行 `run_grants_action`，普通 MCP
    模式也会打开授权文件。

## 期望

- 独立子进程没有宿主环境时，默认授权文件仍按同一口径解析：`~/<configDir>/computer-use/permissions.json`
  （目录名取编译期默认值 `DEFAULT_CONFIG_DIR_NAME`，与 `project.json` 同源；宿主环境已注入时
  优先用它）。
- 普通 MCP 模式启动不打开 / 不创建授权文件；只有 `--list-grants` / `--revoke` 打开授权文件。
- 独立子进程能完成 `initialize` / `tools/list` / `tools/call` 握手并经正常 EOF 以 0 退出。

## 不变量

- 授权文件路径与文件格式不变（`~/<configDir>/computer-use/permissions.json` 或 `--config` 覆盖）。
- `--list-grants` / `--revoke` 行为与输出不变。
- 连接级 / 持久应用授权与系统输入授权语义不变（spec 072 FR-008）。
- 进程内（宿主或单测）仍优先使用宿主下发的 `configDirName`。

## 回归测试

- **RT-1**：清除宿主环境后，普通 MCP 模式的 `run_grants_action` 返回 `None`，且
  `GrantStore::default_path()` 解析为 `$HOME/<DEFAULT_CONFIG_DIR_NAME>/computer-use/permissions.json`
  （落点：`core-rs/src/computer_use_tests.rs` 的 `default_grant_store_resolves_without_host_environment`）

## 验证记录

| 检查 | 命令 | 结果 | 备注 |
| --- | --- | --- | --- |
| 回归用例（修复前） | `cd core-rs && cargo test --offline default_grant_store_resolves_without_host_environment` | 红 | 修复前 `run_grants_action` 在无宿主环境返回 `Err("host environment is not provided yet")`；安装版日志同时复现 exit code 1 |
| 回归用例（修复后） | `cd core-rs && cargo test --offline default_grant_store_resolves_without_host_environment` | 绿 | 通过 |
| 既有回归 | `cd core-rs && cargo test --offline computer_use_tests` | 绿 | 28 通过 / 0 失败 |
| 真实子进程握手 | `resources/core/x64-win32/tuxedo-cat-core.exe mcp-computer-use`（干净 HOME，无宿主环境） | 绿 | `initialize` / `tools/list` / `tools/call capabilities` 正常应答，EOF 后 exit 0 |
