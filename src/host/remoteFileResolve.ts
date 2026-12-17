/**
 * src/host/remoteFileResolve.ts - openFile 路径的远程工作区解析（纯函数）
 *
 * 工具卡片链接的 `filePath` 是 core 读文件时那台机器上的路径：远程会话即使读工作区
 * **外**的文件（/etc/hosts、未打开的兄弟目录），路径也落在本会话所属机器上。
 * 机器归属由来源视图所属工作区决定（docs/architecture/contracts.md 第 1 节，
 * specs/defects/remote-open-file-outside-workspace.md）：
 *
 * 1. 来源视图工作区在远程（`endpoint` 非空）：机器就是它。只在**同一 endpoint** 的
 *    已打开工作区里按 `/` 前缀匹配（活动项优先）挑工作区根，未命中用来源视图工作区
 *    自身的 root——别的机器上同前缀的工作区 root 不参与
 *    （specs/defects/multi-ssh-read-link-resolves-wrong-workspace-host.md）；
 * 2. 来源视图工作区在本地：本地语义（返回 `null`），不被远程工作区 root 劫持；
 * 3. 无来源视图（`view` 为 `null`）：只在打开集合里按 `/` 前缀匹配（活动项优先）——
 *    无来源视图就无法判定机器归属，侧栏 `openLocalFile` 等本地调用点不能被误判成远程；
 * 4. 其余（Windows 路径 / 相对路径 / 非字符串）返回 `null`。
 *
 * 只依赖 `WorkspaceRef`，可在单测里直接使用。
 */

import { workspaceEndpointKey } from './workspaceRef.js';
import type { WorkspaceEndpoint, WorkspaceRef } from './workspaceRef.js';

/** 命中的远程工作区引用与其机器上的绝对路径 */
export interface RemoteFileResolution {
  /** 远程工作区引用（`endpoint` 已收窄为非空） */
  ref: WorkspaceRef & { endpoint: WorkspaceEndpoint };
  /** 那台机器上的 POSIX 绝对路径（原样透传，不做规范化） */
  abs: string;
}

/**
 * 远程绝对路径 → 工作区相对路径（'/' 分隔）；根自身与根外返回 `null`。
 *
 * 变更视图的取数只认工作区相对路径（`DiffSource` 的 `rel`），而卡片链接给的是那台机器
 * 上的绝对路径——换算与 `resolveRemoteFileWorkspace` 的前缀命中同一套语义（根尾斜杠先剥掉）。
 * 根外的路径（来源视图兜底命中的 `/etc/hosts` 之类）没有 git 上下文，返回 `null` 让调用方
 * 按「不给变更来源」处理。
 */
export function posixRelWithinRoot(root: string, abs: string): string | null {
  const base = root.replace(/\/+$/, '');
  if (base.length === 0 || abs === base) return null;
  const prefix = `${base}/`;
  if (!abs.startsWith(prefix)) return null;
  const rel = abs.slice(prefix.length);
  return rel.length > 0 ? rel : null;
}

/** 该 root 是否覆盖这个 POSIX 绝对路径（根自身命中，同名前缀目录不算） */
function coversPosixPath(root: string, abs: string): boolean {
  const base = root.replace(/\/+$/, '');
  return abs === base || abs.startsWith(`${base}/`);
}

/**
 * 把文件路径解析到一台远程机器上；解析不出（本地语义）返回 `null`。
 *
 * `refs`：打开集合，已按「活动项优先」排序；`viewRef`：来源视图所属工作区引用，
 * `undefined` 表示无来源视图（宿主主动调用 / 单视图宿主）。
 *
 * 机器归属只看 `viewRef`（见文件头第 1、2 条）：打开集合里别的机器的同前缀 root
 * 不能改机器——多 SSH 工作区下那会把来源视图的链接 SFTP 到另一台机器。
 */
export function resolveRemoteFileWorkspace(
  filePath: string,
  refs: readonly WorkspaceRef[],
  viewRef: WorkspaceRef | undefined,
): RemoteFileResolution | null {
  if (typeof filePath !== 'string' || !filePath.startsWith('/')) return null;
  if (viewRef) {
    const viewEndpoint = viewRef.endpoint;
    if (!viewEndpoint) return null;
    const machine = workspaceEndpointKey(viewRef);
    for (const ref of refs) {
      const endpoint = ref.endpoint;
      if (!endpoint) continue;
      if (workspaceEndpointKey(ref) !== machine) continue;
      if (!coversPosixPath(ref.path, filePath)) continue;
      return { ref: { ...ref, endpoint }, abs: filePath };
    }
    // 同机没有工作区覆盖该路径（工作区外文件）：仍按来源视图工作区那台机器读
    return { ref: { ...viewRef, endpoint: viewEndpoint }, abs: filePath };
  }
  for (const ref of refs) {
    const endpoint = ref.endpoint;
    if (!endpoint) continue;
    if (!coversPosixPath(ref.path, filePath)) continue;
    return { ref: { ...ref, endpoint }, abs: filePath };
  }
  return null;
}
