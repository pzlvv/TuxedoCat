#!/usr/bin/env node
/**
 * `zig cc` 链接器垫片（`scripts/build-core.mjs` 的 crossToolchainEnv 生成包装脚本调用）。
 *
 * 为什么需要它
 * ------------
 * cargo 的 `linker` 配置只接受一个可执行文件，而 zig 的 C 驱动必须以 `zig cc`
 * 子命令形式启动；更要紧的是 rustc 把 ASAN 运行库以 `-Wl,<绝对路径>` 传给链接器，
 * zig 的 cc 驱动只放行已知的链接器选项，裸文件路径会被判「unsupported linker arg」
 * （`cargo +nightly build --target x86_64-unknown-linux-gnu` + `-Zsanitizer=address`
 * 的实测行为）。这里把这类参数还原成位置参数：`--whole-archive` /
 * `--no-whole-archive` 仍是 `-Wl,` 选项，顺序不变，链接结果与 rustc 预期一致。
 *
 * 目标三元组经环境变量 `ZIG_CC_TARGET` 传入（如 `--target=x86_64-linux-gnu`）。
 *
 * macOS 交叉链接（`--target=aarch64-macos.11.0`）：非 macOS 宿主没有 Apple SDK，
 * `notify` 的 FSEvents 后端会引用 CoreFoundation / CoreServices 的符号。这里把
 * `scripts/darwin-frameworks/` 的最小框架桩目录加进搜索路径——桩只声明符号与真实框架的
 * install-name（运行期仍由 macOS 的 `/System/Library/Frameworks/...` 解析），不替代系统框架。
 */
import { spawnSync } from 'node:child_process';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

/** rustc 传给链接器的参数 */
const args = process.argv.slice(2);

/** 还原成位置参数的 `-Wl,<路径>`：值不以 `-` 开头即视为文件（运行库 / 目标文件） */
const rewritten = args.map((arg) => {
  if (!arg.startsWith('-Wl,')) return arg;
  const value = arg.slice('-Wl,'.length);
  return value.startsWith('-') ? arg : value;
});

const target = process.env.ZIG_CC_TARGET;
const extra = [];
if (target && target.includes('-macos')) {
  const stubRoot = join(dirname(fileURLToPath(import.meta.url)), 'darwin-frameworks');
  extra.push('-F', join(stubRoot, 'Frameworks'), '-L', join(stubRoot, 'lib'));
}

const result = spawnSync('zig', ['cc', ...(target ? [target] : []), ...extra, ...rewritten], {
  stdio: 'inherit',
});

if (result.error) {
  console.error(`[zig-cc-linker] 无法执行 zig：${result.error.message}`);
  process.exit(1);
}
process.exit(result.status ?? 1);
