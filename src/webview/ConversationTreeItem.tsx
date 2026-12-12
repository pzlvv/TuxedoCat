/**
 * ConversationTreeItem — recursively renders a conversation tree node.
 *
 * Extracted from App.tsx to reduce the main file's size. Accepts all
 * necessary callbacks as props to remain composable and testable.
 *
 * Circular reference protection: depth is capped at MAX_DEPTH.
 */

import React, { memo, useState, useRef, useCallback, useEffect, useLayoutEffect } from 'react';
import type { Colors } from './types';
import { postMessage } from './webviewEnv';
import { t, resolveTitle } from './i18n';
import { uiFontSizePx } from './fontSize';
import {
  positionFloatingMenu,
  type FloatingMenuPosition,
} from '../shared/floatingMenuPosition';

/* ------------------------------------------------------------------ */
/*  Props                                                              */
/* ------------------------------------------------------------------ */
export interface ConversationTreeItemProps {
  item: any;
  isActive: boolean;
  isRoot: boolean;
  isExpanded: boolean;
  /** 会话是否空闲（core 的 isIdle）；非 idle 时显示左侧流水灯 */
  isIdle: boolean;
  /** 会话是否正在等待用户输入（ask user / 权限确认）——流水灯显示黄色 */
  isWaitingForUser?: boolean;
  /** 未读完成的会话集合（「任务完成」绿色呼吸；sessionId → 推送到达时刻）。只挂顶层对话行，子会话（subagent）不亮。 */
  completionAttention?: Map<string, number>;
  getSessionIdleState: (sessionId: string) => boolean;
  /** 获取子会话是否正在等待用户输入 */
  getSessionWaitingState?: (sessionId: string) => boolean;
  onToggle: () => void;
  onSelect: () => void;
  onDelete: () => void;
  onSmartNaming?: (sessionId: string) => void;
  colors: Colors;
  formatRelativeTime: (ts: string | number) => string;
  children: any[];
  childMap: Map<string, any[]>;
  currentSessionId: string | null;
  expandedSubSessions: Record<string, boolean>;
  onToggleSub: (sessionId: string) => void;
  depth: number;
  /** Called when a child conversation is selected */
  onChildSelect?: (sessionId: string) => void;
  /** Called when a child conversation's delete button is clicked */
  onChildDelete?: (sessionId: string, title: string) => void;
  /** 正在智能命名的会话 ID 集合 */
  namingSessions?: Set<string>;
  /** 三点菜单里的「发布Overlay到分支...」：只对当前 Overlay 对话生效。 */
  onPublishOverlay?: (sessionId: string, x: number, y: number) => void;
}

const MAX_DEPTH = 20; // circular reference / stack overflow protection

/** 「任务完成」呼吸动画的时长（与 index.css 的 animation 周期一致）：到达后一个周期内带动画，之后常亮 */
const COMPLETION_BREATH_MS = 1600;

/** 对话项 ⋯ 菜单尺寸：与菜单内容（智能命名 + 发布）一致，用于贴边定位与越界翻转。 */
const ACTIONS_MENU_WIDTH = 210;
const ACTIONS_MENU_ESTIMATED_HEIGHT = 84;

function actionsMenuPosition(button: DOMRect, height: number): FloatingMenuPosition {
  return positionFloatingMenu(
    button,
    { width: ACTIONS_MENU_WIDTH, height },
    { width: window.innerWidth, height: window.innerHeight },
  );
}

/* ------------------------------------------------------------------ */
/*  Component                                                         */
/* ------------------------------------------------------------------ */
/**
 * 递归深度保护外壳：`depth` 超限（环形 parentSessionId）时整行不渲染。
 *
 * 这一层**不能有 hooks**：React 按调用顺序匹配 hooks，条件返回若落在 hooks 之前，
 * 同一个实例在 `depth` 变化前后调用的数量不同就会抛
 * 「Rendered more hooks than during the previous render」（webview 没有 error
 * boundary，整棵树会卸载）。实际渲染交给下面的 `ConversationTreeItemBody`。
 */
export const ConversationTreeItem = memo(function ConversationTreeItem(props: ConversationTreeItemProps) {
  if (props.depth > MAX_DEPTH) {
    return null;
  }
  return <ConversationTreeItemBody {...props} />;
});

const ConversationTreeItemBody = function ConversationTreeItemBody({
  item,
  isActive,
  isRoot,
  isExpanded,
  isIdle,
  isWaitingForUser,
  completionAttention,
  getSessionIdleState,
  getSessionWaitingState,
  onToggle,
  onSelect,
  onDelete,
  onSmartNaming,
  colors,
  formatRelativeTime,
  children,
  childMap,
  currentSessionId,
  expandedSubSessions,
  onToggleSub,
  depth,
  onChildSelect,
  onChildDelete,
  namingSessions,
  onPublishOverlay,
}: ConversationTreeItemProps) {
  // 重命名状态
  const [isRenaming, setIsRenaming] = useState(false);
  const [renameValue, setRenameValue] = useState('');
  const renameInputRef = useRef<HTMLInputElement>(null);
  const [actionsOpen, setActionsOpen] = useState(false);
  const [actionsMenuPos, setActionsMenuPos] = useState<FloatingMenuPosition | null>(null);
  const actionsRef = useRef<HTMLDivElement>(null);
  const actionsMenuRef = useRef<HTMLDivElement>(null);
  const moreButtonRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    if (!actionsOpen) return;
    const onMouseDown = (event: MouseEvent): void => {
      const target = event.target as Node;
      if (actionsRef.current?.contains(target) || actionsMenuRef.current?.contains(target)) return;
      setActionsOpen(false);
    };
    const onKeyDown = (event: KeyboardEvent): void => {
      if (event.key === 'Escape') setActionsOpen(false);
    };
    // 菜单是 fixed 视口坐标：列表 / 页面滚动或窗口缩放后按钮位置已变，直接收起，
    // 不把菜单留在旧位置。
    const closeOnViewportChange = (): void => setActionsOpen(false);
    document.addEventListener('mousedown', onMouseDown);
    document.addEventListener('keydown', onKeyDown);
    document.addEventListener('scroll', closeOnViewportChange, true);
    window.addEventListener('resize', closeOnViewportChange);
    return () => {
      document.removeEventListener('mousedown', onMouseDown);
      document.removeEventListener('keydown', onKeyDown);
      document.removeEventListener('scroll', closeOnViewportChange, true);
      window.removeEventListener('resize', closeOnViewportChange);
    };
  }, [actionsOpen]);

  // 菜单挂载后按真实高度再校一次位置（首次点击用估算高度先摆到按钮下方）。
  useLayoutEffect(() => {
    if (!actionsOpen) return;
    const button = moreButtonRef.current;
    const menu = actionsMenuRef.current;
    if (!button || !menu) return;
    setActionsMenuPos(actionsMenuPosition(
      button.getBoundingClientRect(),
      menu.getBoundingClientRect().height,
    ));
  }, [actionsOpen]);

  const toggleActions = (): void => {
    if (actionsOpen) {
      setActionsOpen(false);
      return;
    }
    const button = moreButtonRef.current;
    if (!button) return;
    setActionsMenuPos(actionsMenuPosition(
      button.getBoundingClientRect(),
      ACTIONS_MENU_ESTIMATED_HEIGHT,
    ));
    setActionsOpen(true);
  };

  // 当开始重命名时聚焦输入框
  useEffect(() => {
    if (isRenaming && renameInputRef.current) {
      renameInputRef.current.focus();
      renameInputRef.current.select();
    }
  }, [isRenaming]);

  const handleStartRename = useCallback((e: React.MouseEvent) => {
    e.stopPropagation();
    setRenameValue(item.title || '');
    setIsRenaming(true);
  }, [item.title]);

  const handleRenameSubmit = useCallback(() => {
    const newTitle = renameValue.trim();
    if (newTitle && newTitle !== item.title) {
      postMessage({
        type: 'renameConversation',
        sessionId: item.sessionId,
        title: newTitle,
      });
    }
    setIsRenaming(false);
  }, [renameValue, item.sessionId, item.title]);

  const handleRenameKeyDown = useCallback((e: React.KeyboardEvent) => {
    if (e.key === 'Enter') {
      e.preventDefault();
      handleRenameSubmit();
    } else if (e.key === 'Escape') {
      setIsRenaming(false);
    }
  }, [handleRenameSubmit]);

  const isNaming = namingSessions?.has(item.sessionId) ?? false;
  const publishHint = item.storage !== 'isolated'
    ? t('conversationTree.publishNotOverlay')
    : !isIdle
      ? t('conversationTree.publishRunning')
      : !isActive
        ? t('conversationTree.publishSwitchFirst')
        : null;
  const publishEnabled = publishHint === null && onPublishOverlay !== undefined;
  // 空标题显示为本地化的"未命名"
  const displayTitle = resolveTitle(item.title);

  return (
    <div className="mb-1 last:mb-0 group">
      <div
        className="p-2 rounded hover:bg-opacity-80 transition-colors cursor-pointer"
        style={{
          borderBottom: `1px solid ${colors.border}`,
          backgroundColor: isActive ? (colors.harness + '26') : 'transparent',
          position: 'relative',
        }}
        data-session-id={item.sessionId}
        onClick={isRenaming ? undefined : onSelect}
      >
        {!isIdle ? (
          <div className={isWaitingForUser ? 'running-bar running-bar--waiting' : 'running-bar'} />
        ) : (() => {
          // 未读完成（「任务完成」绿色呼吸）：会话在用户看不到时完成后挂上，
          // 呼吸一次后保持常亮，直到该对话成为当前对话（主进程清除并重推）。
          // 当前对话不亮——正在看的就是「已读」；子会话（subagent）行不亮——
          // 子会话的完成属于对话整体，由父会话的灯表达。
          const completionAt = completionAttention?.get(item.sessionId);
          if (completionAt === undefined || isActive || !isRoot) return null;
          const breath = Date.now() - completionAt < COMPLETION_BREATH_MS;
          return <div className={`running-bar running-bar--completed${breath ? ' running-bar--completed-breath' : ''}`} />;
        })()}
        <div className="flex items-center justify-between gap-2">
          <div className="flex-1 min-w-0 flex items-center gap-1">
            {/* 展开/折叠按钮（仅在有关联子对话时显示） */}
            {children.length > 0 ? (
              <button
                onClick={(e) => {
                  e.stopPropagation();
                  onToggle();
                }}
                className="w-4 h-4 shrink-0 flex items-center justify-center rounded hover:bg-white/10 transition-colors"
                style={{ color: colors.textSystem }}
              >
                <svg
                  width="8"
                  height="8"
                  viewBox="0 0 8 8"
                  fill="none"
                  style={{ transform: isExpanded ? 'rotate(90deg)' : 'rotate(0deg)', transition: 'transform 0.15s' }}
                >
                  <path d="M2 0L6 4L2 8" stroke="currentColor" strokeWidth="1.2" strokeLinecap="round" strokeLinejoin="round"/>
                </svg>
              </button>
            ) : (
              <div className="w-4 shrink-0" />
            )}
            {/* 操作按钮组（hover 时显示）：重命名 / ⋯ / 删除。
                ⋯ 菜单只收编智能命名，并新增发布 Overlay 项。 */}
            {isRoot && (
              <div
                ref={actionsRef}
                className="shrink-0 absolute right-2 top-1/2 -translate-y-1/2 z-10"
              >
                <div
                  data-conversation-actions
                  className={actionsOpen ? 'grid grid-cols-2 gap-0.5' : 'hidden group-hover:grid grid-cols-2 gap-0.5'}
                >
                  <button
                    onClick={(event) => {
                      setActionsOpen(false);
                      handleStartRename(event);
                    }}
                    className="w-5 h-5 flex items-center justify-center rounded hover:bg-white/10 transition-colors"
                    style={{ color: colors.textSystem }}
                    title={t('conversationTree.rename')}
                  >
                    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                      <path d="M11 4H4a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-7" />
                      <path d="M18.5 2.5a2.121 2.121 0 0 1 3 3L12 15l-4 1 1-4 9.5-9.5z" />
                    </svg>
                  </button>
                  <button
                    ref={moreButtonRef}
                    data-conversation-actions-toggle
                    onClick={(event) => {
                      event.stopPropagation();
                      toggleActions();
                    }}
                    className="w-5 h-5 flex items-center justify-center rounded hover:bg-white/10 transition-colors"
                    style={{ color: colors.textSystem }}
                    title={t('conversationTree.more')}
                  >
                    <svg width="14" height="14" viewBox="0 0 24 24" fill="currentColor">
                      <circle cx="5" cy="12" r="1.7" />
                      <circle cx="12" cy="12" r="1.7" />
                      <circle cx="19" cy="12" r="1.7" />
                    </svg>
                  </button>
                  <button
                    onClick={(e) => {
                      e.stopPropagation();
                      setActionsOpen(false);
                      onDelete();
                    }}
                    className="w-5 h-5 flex items-center justify-center rounded hover:bg-red-500/20 hover:text-red-400 transition-colors"
                    style={{ color: colors.textSystem }}
                    title={t('conversationTree.deleteConversation')}
                  >
                    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                      <path d="M3 6h18" />
                      <path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6" />
                      <path d="M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2" />
                      <line x1="10" y1="11" x2="10" y2="17" />
                      <line x1="14" y1="11" x2="14" y2="17" />
                    </svg>
                  </button>
                </div>
              </div>
            )}
            {isRoot && actionsOpen && actionsMenuPos ? (
              <div
                ref={actionsMenuRef}
                data-conversation-actions-menu
                onClick={(event) => event.stopPropagation()}
                onMouseDown={(event) => event.stopPropagation()}
                className="py-1 rounded-md border"
                style={{
                  position: 'fixed',
                  left: actionsMenuPos.left,
                  top: actionsMenuPos.top,
                  zIndex: 10000,
                  width: ACTIONS_MENU_WIDTH,
                  backgroundColor: colors.bgSecondary,
                  borderColor: colors.border,
                  boxShadow: '0 4px 16px rgba(0, 0, 0, 0.35)',
                }}
              >
                <button
                  type="button"
                  disabled={isNaming}
                  onClick={() => {
                    setActionsOpen(false);
                    onSmartNaming?.(item.sessionId);
                  }}
                  className="w-full flex items-center gap-2 px-3 py-2 text-left ui-fs-12 disabled:opacity-50"
                  style={{ color: colors.textPrimary, background: 'transparent', border: 'none' }}
                >
                  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" style={{ color: colors.textSystem }}>
                    <path d="M12 3l1.9 5.8a2 2 0 0 0 1.3 1.3L21 12l-5.8 1.9a2 2 0 0 0-1.3 1.3L12 21l-1.9-5.8a2 2 0 0 0-1.3-1.3L3 12l5.8-1.9a2 2 0 0 0 1.3-1.3L12 3z" />
                    <path d="M5 3v4" /><path d="M19 17v4" /><path d="M3 5h4" /><path d="M17 19h4" />
                  </svg>
                  <span>{isNaming ? t('conversationTree.namingInProgress') : t('conversationTree.smartNaming')}</span>
                </button>
                <span title={publishHint ?? undefined} style={{ display: 'block' }}>
                  <button
                    type="button"
                    disabled={!publishEnabled}
                    onClick={() => {
                      if (!publishEnabled) return;
                      setActionsOpen(false);
                      const rect = moreButtonRef.current?.getBoundingClientRect();
                      onPublishOverlay?.(item.sessionId, rect?.right ?? 0, (rect?.bottom ?? 0) + 4);
                    }}
                    className="w-full flex items-center gap-2 px-3 py-2 text-left ui-fs-12 disabled:opacity-50"
                    style={{ color: colors.textPrimary, background: 'transparent', border: 'none' }}
                  >
                    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" style={{ color: colors.textSystem }}>
                      <path d="M12 2 2 7l10 5 10-5-10-5z" />
                      <path d="M2 17l10 5 10-5" />
                      <path d="M2 12l10 5 10-5" />
                      <path d="M18 8v8" />
                      <path d="M14.5 12.5 18 16l3.5-3.5" />
                    </svg>
                    <span>{t('conversationTree.publishOverlay')}</span>
                  </button>
                </span>
              </div>
            ) : null}
            <div className="flex-1 min-w-0">
              <div className="flex items-start gap-2">
                <div className="flex-1 min-w-0">
                  <div className="flex items-start gap-1">
                    {!isRoot && (
                      <span className="ui-fs-10 px-1 rounded mt-px shrink-0" style={{ color: colors.textSystem, backgroundColor: colors.bgSecondary }}>
                        sub
                      </span>
                    )}
                    {/* Overlay 对话标记（specs/045 FR-001）：与原生侧栏的 isolated-tag 同一语义，
                        单视图 / 浮窗的对话列表也要能区分「改动只留在对话里」与直接改磁盘。 */}
                    {item.storage === 'isolated' ? (
                      <span
                        data-overlay-badge
                        className="shrink-0 mt-px inline-flex items-center"
                        title={t('conversationTree.overlayBadge')}
                        style={{ color: colors.timelineStatusSuccess }}
                      >
                        <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                          <path d="M12 2 2 7l10 5 10-5-10-5z" />
                          <path d="M2 17l10 5 10-5" />
                          <path d="M2 12l10 5 10-5" />
                        </svg>
                      </span>
                    ) : null}
                    <div className="flex-1 min-w-0">
                      {/* 命名中状态 */}
                      {isNaming ? (
                        <div className="flex items-center gap-1">
                          <span className="ui-fs-13 font-medium" style={{ color: colors.textPrimary, fontWeight: isActive ? 600 : 500 }}>
                            {displayTitle}
                          </span>
                          <span className="ui-fs-11 italic" style={{ color: colors.harness }}>{t('conversationTree.namingInProgress')}</span>
                        </div>
                      ) : !isRenaming ? (
                        <div
                          className="ui-fs-13 font-medium min-w-0"
                          style={{
                            color: colors.textPrimary,
                            fontWeight: isActive ? 600 : 500,
                            display: '-webkit-box',
                            WebkitLineClamp: 2,
                            WebkitBoxOrient: 'vertical',
                            overflow: 'hidden',
                          }}
                          title={displayTitle}
                        >
                          {displayTitle}
                        </div>
                      ) : (
                        <input
                          ref={renameInputRef}
                          type="text"
                          value={renameValue}
                          onChange={(e) => setRenameValue(e.target.value)}
                          onKeyDown={handleRenameKeyDown}
                          onBlur={handleRenameSubmit}
                          onClick={(e) => e.stopPropagation()}
                          style={{
                            width: '100%',
                            backgroundColor: colors.bgSecondary,
                            color: colors.textPrimary,
                            border: `1px solid ${colors.harness}`,
                            borderRadius: '4px',
                            padding: '2px 6px',
                            fontSize: uiFontSizePx(13),
                            outline: 'none',
                          }}
                        />
                      )}
                    </div>
                  </div>
                </div>
                <div
                  data-conversation-meta
                  className={`flex flex-col items-end shrink-0 gap-0.5 ui-fs-11 ${isRoot ? 'group-hover:invisible' : ''}`}
                  style={{
                    color: colors.textSystem,
                    // 菜单打开期间鼠标可以离开行：按钮组由 actionsOpen 保持显示，
                    // 时间 / 消息数也必须在同一状态里隐藏，不能等 group-hover 复位后
                    // 再叠在菜单或按钮组下面。
                    visibility: isRoot && actionsOpen ? 'hidden' : undefined,
                  }}
                >
                  <span>{formatRelativeTime(item.updatedAt ?? item.createdAt)}</span>
                  <span>{t('conversationTree.messageCount', { count: item.messageCount })}</span>
                </div>
              </div>
            </div>
          </div>
        </div>
      </div>
      {/* 子对话列表 — 使用稳定的回调引用 */}
      {children.length > 0 && isExpanded && (
        <div className="ml-3 mt-0.5">
          {children.map((child: any) => (
            <ConversationTreeItem
              key={child.sessionId}
              item={child}
              isActive={child.sessionId === currentSessionId}
              isRoot={false}
              isExpanded={expandedSubSessions[child.sessionId] === true}
              isIdle={getSessionIdleState(child.sessionId)}
              isWaitingForUser={getSessionWaitingState?.(child.sessionId) ?? false}
              completionAttention={completionAttention}
              getSessionIdleState={getSessionIdleState}
              getSessionWaitingState={getSessionWaitingState}
              onToggle={() => onToggleSub(child.sessionId)}
              onSelect={() => {
                // 由上层 onChildSelect 统一处理加载状态与导航
                onChildSelect?.(child.sessionId);
              }}
              onDelete={() => {
                onChildDelete?.(child.sessionId, child.title);
              }}
              onSmartNaming={onSmartNaming}
              colors={colors}
              formatRelativeTime={formatRelativeTime}
              children={childMap.get(child.sessionId) || []}
              childMap={childMap}
              currentSessionId={currentSessionId}
              expandedSubSessions={expandedSubSessions}
              onToggleSub={onToggleSub}
              depth={depth + 1}
              onChildSelect={onChildSelect}
              onChildDelete={onChildDelete}
              namingSessions={namingSessions}
            />
          ))}
        </div>
      )}
    </div>
  );
};
