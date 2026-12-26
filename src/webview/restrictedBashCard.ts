/**
 * 被 `restricted` 闸门拦下的 Bash 卡片（`docs/hosts/webview-ui.md` 第 11 节
 * 「被 restricted 闸门拦下的 Bash 卡片」）。
 *
 * 拦下是 core 在权限层的 deny：命令没执行，工具结果就是那段模型面失败文案
 * （`core-rs/src/tools.rs` 的 `BASH_RESTRICTED_SLEEP_MESSAGE`，逐字锁定、不插值，
 * `docs/features/background-bash.md` 第 2 节 FR-005）。模型读到文案就换写法重试，
 * 卡片上的命令与输出面板对用户只是噪音，因此整张卡片不渲染正文——时间线的失败
 * 状态点（红点）已经说明这次调用没成。
 *
 * 判据是「输出与 core 的闸门文案逐字相等」：`toolResult` 载荷不带拦截原因，这段文案
 * 是这条事实在 webview 侧唯一的载体（与 `autoMessageCard.ts` 解析 core 通知文案同款）。
 * 跨语言字面量由 `src/test/restrictedBashCard.test.ts` 对着 Rust 常量锁死——core 改文案
 * 而这里没跟上会红，不会静默退化成「又渲染出来」。
 */

/** `core-rs/src/tools.rs` 的 `BASH_RESTRICTED_SLEEP_MESSAGE`（两行，中间一个换行） */
export const BASH_RESTRICTED_SLEEP_MESSAGE =
  'Bash: do not use `sleep` to poll for results — '
  + 'poll on a condition (e.g. until the output exists) or simply stop and wait: '
  + 'you are notified when the background task completes and the turn continues.\n'
  + '- If you are certain this is a false positive, re-run the same command with restricted: false.';

/**
 * 这张工具卡片是否「被 `restricted` 闸门拦下的 Bash 调用」。
 *
 * 三个条件缺一不可：
 * - 工具是 `Bash`：`RemoteBash` 没有 `restricted` 入参、固定不受本闸门约束
 *   （`docs/features/cross-workspace-remote-bash.md`）；
 * - 状态是 `fail`：命令真的没执行——正常输出里恰好打印了同款文案（例如 `cat` 了这个
 *   源文件）不算；
 * - 输出与该文案逐字相等：被拦的调用没有 stdout / stderr，结果只有这段文案。
 */
export function isRestrictedBlockedBash(
  toolName: string,
  status: string | undefined,
  output: string | undefined,
): boolean {
  return toolName === 'Bash'
    && status === 'fail'
    && (output || '').trim() === BASH_RESTRICTED_SLEEP_MESSAGE;
}
