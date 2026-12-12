import React from 'react';
import { t } from './i18n';
import type { Colors } from './types';
import type {
  WorkViewPublishResult,
  WorkViewPublishState,
} from '../shared/workViewPublish';
import { postMessage } from './webviewEnv';

/**
 * Overlay 分支发布入口（specs/065 FR-005）。
 *
 * 入口只负责「用户动作 → webview 消息」与「Core 事实 → 菜单 / 弹框」：
 * - 右键按钮：清掉上一次状态后向宿主索取最新状态；
 * - 菜单 ready 才打开分支名弹框；blocked 只显示原因，发布项禁用；
 * - 发布结果（成功 / 失败）由宿主推回，本组件不计算 git 事实。
 *
 * 按钮只在 `isolated` 顶层对话显示（App 侧判据），子代理会话没有入口。
 */
interface OverlayPublishProps {
  sessionId: string;
  colors: Colors;
  state: WorkViewPublishState | null;
  result: WorkViewPublishResult | null;
  /** 重新检查前清掉旧状态 / 旧结果，避免菜单把上一次的 blocked 当成当前事实。 */
  onReset: () => void;
}

interface MenuPosition {
  x: number;
  y: number;
}

function shortCommit(commit: string | null): string {
  if (!commit) return t('overlayPublish.noCommit');
  return commit.slice(0, 8);
}

function describeReason(
  reason: string | null,
  message: string,
): string {
  if (reason) {
    const key = `overlayPublish.reason.${reason}`;
    const text = t(key);
    if (text !== key) return text;
  }
  return message.length > 0 ? message : t('overlayPublish.reason.error');
}

const MENU_WIDTH = 280;
const MENU_HEIGHT = 170;

export const OverlayPublish: React.FC<OverlayPublishProps> = ({
  sessionId,
  colors,
  state,
  result,
  onReset,
}) => {
  const [menu, setMenu] = React.useState<MenuPosition | null>(null);
  const [dialogOpen, setDialogOpen] = React.useState(false);
  const [branch, setBranch] = React.useState('');
  const [submitting, setSubmitting] = React.useState(false);
  const [error, setError] = React.useState<string | null>(null);
  const [copied, setCopied] = React.useState(false);
  const menuRef = React.useRef<HTMLDivElement | null>(null);

  // 菜单外点 / Esc / 窗口尺寸变化 / 失焦关闭（与既有 rewind 菜单同一口径）。
  React.useEffect(() => {
    if (!menu) return;
    const onMouseDown = (event: MouseEvent) => {
      if (menuRef.current?.contains(event.target as Node)) return;
      setMenu(null);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') setMenu(null);
    };
    const close = () => setMenu(null);
    document.addEventListener('mousedown', onMouseDown);
    document.addEventListener('keydown', onKeyDown);
    window.addEventListener('resize', close);
    window.addEventListener('blur', close);
    return () => {
      document.removeEventListener('mousedown', onMouseDown);
      document.removeEventListener('keydown', onKeyDown);
      window.removeEventListener('resize', close);
      window.removeEventListener('blur', close);
    };
  }, [menu]);

  // 发布结果到达：成功停 loading，失败把原因留在弹框里供改名重试。
  React.useEffect(() => {
    if (!result) return;
    setSubmitting(false);
    if (result.ok) {
      setError(null);
      setCopied(false);
    } else {
      setError(describeReason(result.reason, result.message));
    }
  }, [result]);

  const openMenu = (event: React.MouseEvent<HTMLButtonElement>): void => {
    event.preventDefault();
    event.stopPropagation();
    // 清旧状态：菜单先显示「检查中」，不让上一次的 blocked 冒充当前事实。
    onReset();
    setError(null);
    setSubmitting(false);
    setDialogOpen(false);
    const x = Math.max(4, Math.min(event.clientX, window.innerWidth - MENU_WIDTH - 4));
    const y = Math.max(4, Math.min(event.clientY, window.innerHeight - MENU_HEIGHT - 4));
    setMenu({ x, y });
    postMessage({ type: 'requestWorkViewPublishState', sessionId });
  };

  const openDialog = (): void => {
    if (!state || state.kind !== 'ready') return;
    setMenu(null);
    setError(null);
    setSubmitting(false);
    setBranch(state.suggestedBranch ?? '');
    setDialogOpen(true);
  };

  const closeDialog = (): void => {
    setDialogOpen(false);
    setSubmitting(false);
    setError(null);
    setCopied(false);
    onReset();
  };

  const confirm = (): void => {
    const name = branch.trim();
    if (name.length === 0 || submitting) return;
    setSubmitting(true);
    setError(null);
    postMessage({ type: 'publishWorkViewBranch', sessionId, branch: name });
  };

  const copyBranch = (): void => {
    if (!result?.branch) return;
    void navigator.clipboard?.writeText(result.branch).then(() => setCopied(true)).catch(() => {});
  };

  const ready = state?.kind === 'ready';
  const stateLoading = state === null;
  const resultReady = result?.ok === true;
  const buttonStyle: React.CSSProperties = {
    width: 24,
    height: 24,
    border: 'none',
    background: 'transparent',
    color: colors.textSystem,
    cursor: 'pointer',
    display: 'flex',
    alignItems: 'center',
    justifyContent: 'center',
    borderRadius: 4,
    flexShrink: 0,
  };
  const menuButtonStyle = (enabled: boolean): React.CSSProperties => ({
    display: 'block',
    width: '100%',
    padding: '8px 12px',
    textAlign: 'left',
    background: 'transparent',
    border: 'none',
    color: colors.textPrimary,
    cursor: enabled ? 'pointer' : 'default',
    opacity: enabled ? 1 : 0.55,
    fontSize: 12,
  });
  const primaryButtonStyle: React.CSSProperties = {
    padding: '6px 14px',
    borderRadius: 6,
    border: 'none',
    background: colors.harness,
    color: '#ffffff',
    cursor: 'pointer',
    fontSize: 12,
  };
  const secondaryButtonStyle: React.CSSProperties = {
    padding: '6px 14px',
    borderRadius: 6,
    border: `1px solid ${colors.border}`,
    background: 'transparent',
    color: colors.textPrimary,
    cursor: 'pointer',
    fontSize: 12,
  };

  return (
    <>
      <button
        type="button"
        data-overlay-publish-button
        aria-label={t('overlayPublish.button')}
        title={t('overlayPublish.buttonTooltip')}
        onContextMenu={openMenu}
        onClick={(event) => event.preventDefault()}
        style={buttonStyle}
      >
        <svg width="14" height="14" viewBox="0 0 16 16" fill="none" aria-hidden="true">
          <path
            d="M4.5 2.5a1.5 1.5 0 1 0 0 3 1.5 1.5 0 0 0 0-3Zm0 3v5m0 0a1.5 1.5 0 1 0 0 3 1.5 1.5 0 0 0 0-3Zm7-4a1.5 1.5 0 1 0 0 3 1.5 1.5 0 0 0 0-3Zm0 3v1c0 1.1-.9 2-2 2h-1"
            stroke="currentColor"
            strokeWidth="1.3"
            strokeLinecap="round"
          />
        </svg>
      </button>
      {menu ? (
        <div
          ref={menuRef}
          data-overlay-publish-menu
          style={{
            position: 'fixed',
            left: menu.x,
            top: menu.y,
            zIndex: 10000,
            width: MENU_WIDTH,
            padding: '4px 0',
            borderRadius: 6,
            fontSize: 12,
            backgroundColor: colors.bgSecondary,
            color: colors.textPrimary,
            border: `1px solid ${colors.border}`,
            boxShadow: '0 4px 16px rgba(0, 0, 0, 0.3)',
          }}
          onMouseDown={(event) => event.stopPropagation()}
        >
          <div style={{ padding: '6px 12px 4px', color: colors.textSystem, fontSize: 11 }}>
            {stateLoading
              ? t('overlayPublish.menuChecking')
              : state?.kind === 'blocked'
                ? describeReason(state.reason, state.message)
                : `${state?.baseBranch ?? '—'} → ${state?.viewBranch ?? '—'}`}
          </div>
          <button
            type="button"
            data-overlay-publish-action="publish"
            disabled={!ready}
            onClick={openDialog}
            style={menuButtonStyle(ready)}
          >
            {ready ? t('overlayPublish.menuReady') : t('overlayPublish.menuBlocked')}
          </button>
        </div>
      ) : null}
      {dialogOpen && state ? (
        <div
          data-overlay-publish-dialog
          style={{
            position: 'fixed',
            inset: 0,
            zIndex: 10001,
            backgroundColor: 'rgba(0, 0, 0, 0.45)',
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <div
            style={{
              width: 460,
              maxWidth: 'calc(100vw - 32px)',
              borderRadius: 10,
              border: `1px solid ${colors.border}`,
              backgroundColor: colors.bgSecondary,
              color: colors.textPrimary,
              padding: 18,
              boxShadow: '0 8px 32px rgba(0, 0, 0, 0.4)',
            }}
          >
            <div style={{ fontSize: 14, fontWeight: 600, marginBottom: 10 }}>
              {t('overlayPublish.dialogTitle')}
            </div>
            <div style={{ fontSize: 12, lineHeight: 1.8, color: colors.textSecondary }}>
              <div>
                {t('overlayPublish.base')}: {state.baseBranch ?? '—'} @ {shortCommit(state.baseCommit)}
              </div>
              <div>
                {t('overlayPublish.view')}: {state.viewBranch ?? '—'} @ {shortCommit(state.viewCommit)}
              </div>
            </div>
            <div style={{ marginTop: 10, fontSize: 11, lineHeight: 1.6, color: colors.textSystem }}>
              {t('overlayPublish.note')}
            </div>
            {state.uncommittedChanges ? (
              <div style={{ marginTop: 8, fontSize: 11, lineHeight: 1.6, color: colors.timelineStatusRunning }}>
                {t('overlayPublish.uncommittedWarning')}
              </div>
            ) : null}
            {resultReady ? (
              <div
                data-overlay-publish-success
                style={{ marginTop: 14, fontSize: 12, lineHeight: 1.8, color: colors.success }}
              >
                <div>{t('overlayPublish.success', { branch: result?.branch ?? '' })}</div>
                <div style={{ fontSize: 11, color: colors.textSystem }}>{shortCommit(result?.commit ?? null)}</div>
              </div>
            ) : (
              <>
                <label style={{ display: 'block', marginTop: 14, fontSize: 12 }}>
                  {t('overlayPublish.branchLabel')}
                </label>
                <input
                  data-overlay-publish-branch
                  value={branch}
                  onChange={(event) => setBranch(event.target.value)}
                  placeholder={t('overlayPublish.branchPlaceholder')}
                  disabled={submitting}
                  autoFocus
                  style={{
                    marginTop: 4,
                    width: '100%',
                    boxSizing: 'border-box',
                    padding: '6px 8px',
                    borderRadius: 6,
                    border: `1px solid ${colors.border}`,
                    backgroundColor: colors.bg,
                    color: colors.textPrimary,
                    fontSize: 12,
                  }}
                  onKeyDown={(event) => {
                    if (event.key === 'Enter') confirm();
                  }}
                />
              </>
            )}
            {submitting ? (
              <div style={{ marginTop: 10, fontSize: 11, color: colors.textSystem }}>
                {t('overlayPublish.publishing')}
              </div>
            ) : null}
            {error ? (
              <div
                data-overlay-publish-error
                style={{ marginTop: 10, fontSize: 11, lineHeight: 1.6, color: colors.error }}
              >
                {error}
              </div>
            ) : null}
            <div style={{ marginTop: 16, display: 'flex', justifyContent: 'flex-end', gap: 8 }}>
              {resultReady ? (
                <>
                  <button type="button" onClick={copyBranch} style={secondaryButtonStyle}>
                    {copied ? t('overlayPublish.copied') : t('overlayPublish.copy')}
                  </button>
                  <button type="button" onClick={closeDialog} style={primaryButtonStyle}>
                    {t('overlayPublish.close')}
                  </button>
                </>
              ) : (
                <>
                  <button
                    type="button"
                    disabled={submitting}
                    onClick={closeDialog}
                    style={secondaryButtonStyle}
                  >
                    {t('overlayPublish.cancel')}
                  </button>
                  <button
                    type="button"
                    data-overlay-publish-confirm
                    disabled={submitting || branch.trim().length === 0}
                    onClick={confirm}
                    style={{
                      ...primaryButtonStyle,
                      opacity: submitting || branch.trim().length === 0 ? 0.5 : 1,
                      cursor: submitting || branch.trim().length === 0 ? 'default' : 'pointer',
                    }}
                  >
                    {t('overlayPublish.confirm')}
                  </button>
                </>
              )}
            </div>
          </div>
        </div>
      ) : null}
    </>
  );
};
