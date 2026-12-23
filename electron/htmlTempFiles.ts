/**
 * 远程（SSH）/ Overlay HTML 的临时落盘（specs/071 FR-003）。
 *
 * 不 import electron：根目录可由调用方注入（默认系统临时目录 + 产品身份目录），单测直接驱动。
 * 生命周期（specs/071 FR-003）：工作区关闭不删（浏览器里已打开的页面仍可刷新）；应用
 * `will-quit` 调 `cleanupHtmlTempFiles` 同步删除本次运行创建的全部副本；崩溃 / 强杀残留
 * 交给系统临时目录机制回收——启动时不扫全目录，避免误删并发运行的另一实例正在用的副本。
 */

import * as crypto from 'crypto';
import * as fs from 'fs';
import * as os from 'os';
import * as path from 'path';
import { EXTENSION_NAME } from '../src/config/project.js';

/** 本进程创建的全部临时 HTML 文件（退出清理与单次回滚共用这份登记） */
const createdFiles = new Set<string>();
/** 本进程创建的唯一子目录（每个副本一个，退出一并删除） */
const createdDirs = new Set<string>();
/** 本进程用过的根目录（退出去掉空根，非空时不删） */
const createdRoots = new Set<string>();

/** 应用专属临时根目录：产品身份取自工程配置，不落字面量（docs/hosts/product-identity.md） */
export function htmlTempRoot(baseDir: string = os.tmpdir()): string {
  return path.join(baseDir, `${EXTENSION_NAME}-html-open`);
}

/**
 * 原名 → 可落本机磁盘的文件名：保留 basename 与扩展名，只替换 Windows 非法字符与控制字符。
 *
 * 远端 POSIX 文件名可能含 `:` `?` 等在 Windows 上不合法的字符；同时挡住 `..` / `.` 这类
 * 无文件名的结果（兜底 `index.html`）。
 */
export function sanitizeHtmlTempName(fileName: string): string {
  const base = path.posix.basename(fileName.replace(/\\/g, '/'));
  const cleaned = Array.from(base)
    .map((ch) => (ch.charCodeAt(0) < 0x20 || /[<>:"|?*]/.test(ch) ? '_' : ch))
    .join('')
    .replace(/[. ]+$/g, '');
  if (cleaned === '' || cleaned === '.' || cleaned === '..') return 'index.html';
  return cleaned;
}

/**
 * 把一份 HTML 内容落成本机临时副本，回本机绝对路径（specs/071 FR-003）。
 *
 * 每次调用新建唯一子目录与独立文件——不复用此前打开的副本，浏览器拿到的永远是这次打开的
 * 内容；根目录 / 子目录按仅当前用户可访问（`0700`）、文件 `0600` 落盘。
 */
export async function writeHtmlTempFile(
  fileName: string,
  bytes: Buffer,
  baseDir: string = os.tmpdir(),
): Promise<string> {
  const root = htmlTempRoot(baseDir);
  await fs.promises.mkdir(root, { recursive: true, mode: 0o700 });
  createdRoots.add(root);
  const dir = path.join(root, `${Date.now().toString(36)}-${crypto.randomUUID()}`);
  await fs.promises.mkdir(dir, { mode: 0o700 });
  createdDirs.add(dir);
  const file = path.join(dir, sanitizeHtmlTempName(fileName));
  try {
    await fs.promises.writeFile(file, bytes, { mode: 0o600 });
  } catch (err) {
    // 写失败不留半个副本：清掉刚建的子目录后原样上抛给失败提示通道
    createdDirs.delete(dir);
    await fs.promises.rm(dir, { recursive: true, force: true }).catch(() => undefined);
    throw err;
  }
  createdFiles.add(file);
  return file;
}

/** 单次回滚（浏览器拉起失败，specs/071 FR-004）：立刻删掉刚写的副本，不留到退出 */
export function removeHtmlTempFile(filePath: string): void {
  createdFiles.delete(filePath);
  const dir = path.dirname(filePath);
  try {
    fs.rmSync(filePath, { force: true });
  } catch {
    // 回滚路径不抛错：原调用方已有失败提示，残留由退出清理兜底
  }
  if (createdDirs.delete(dir)) {
    try {
      fs.rmSync(dir, { recursive: true, force: true });
    } catch {
      // 同上
    }
  }
}

/** 应用退出清理：删除本进程创建的全部副本、子目录与空根目录（退出路径不抛错） */
export function cleanupHtmlTempFiles(): void {
  for (const file of createdFiles) {
    try {
      fs.rmSync(file, { force: true });
    } catch {
      // 退出路径不抛错；删不掉的残留交给系统临时目录机制
    }
  }
  createdFiles.clear();
  for (const dir of createdDirs) {
    try {
      fs.rmSync(dir, { recursive: true, force: true });
    } catch {
      // 同上
    }
  }
  createdDirs.clear();
  for (const root of createdRoots) {
    try {
      fs.rmdirSync(root);
    } catch {
      // 根目录非空（其它实例 / 未登记的残留）：保持现状
    }
  }
  createdRoots.clear();
}
