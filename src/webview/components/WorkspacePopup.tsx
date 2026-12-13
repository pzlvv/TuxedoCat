/** Workspace Mention Popup（specs/023 FR-007）：输入区 `@` 提及的工作区候选浮层。 */
import { memo, useEffect, useRef } from 'react';
import type { Colors } from '../types';
import type { WorkspaceMentionItem } from '../mentionState';
import { uiFontSizePx } from '../fontSize';

export const WorkspacePopup = memo(({
  filtered,
  selectedIndex,
  onSelect,
  colors,
  isDark,
}: {
  filtered: WorkspaceMentionItem[];
  selectedIndex: number;
  onSelect: (index: number) => void;
  colors: Colors;
  isDark: boolean;
}) => {
  const itemRefs = useRef<(HTMLDivElement | null)[]>([]);

  useEffect(() => {
    if (selectedIndex >= 0 && selectedIndex < itemRefs.current.length) {
      itemRefs.current[selectedIndex]?.scrollIntoView({ block: 'nearest' });
    }
  }, [selectedIndex]);

  if (filtered.length === 0) return null;

  return (
    <div
      className="absolute bottom-full left-0 right-0 mb-1 rounded-lg border overflow-hidden shadow-lg"
      style={{
        backgroundColor: colors.bgSecondary,
        borderColor: colors.border,
        zIndex: 100,
        maxHeight: '240px',
        overflowY: 'auto',
      }}
    >
      {filtered.map((workspace, i) => (
        <div
          key={`${workspace.id}-${i}`}
          ref={(el) => { itemRefs.current[i] = el; }}
          className="flex items-center gap-2 px-3 py-2 cursor-pointer ui-fs-13 transition-colors"
          style={{
            backgroundColor: i === selectedIndex ? (isDark ? 'rgba(99,102,241,0.15)' : 'rgba(99,102,241,0.08)') : 'transparent',
            color: colors.textPrimary,
          }}
          onMouseDown={(e) => { e.preventDefault(); onSelect(i); }}
        >
          <span style={{ fontWeight: 600, flexShrink: 0 }}>{workspace.displayName}</span>
          <span
            style={{
              color: colors.textSystem,
              fontSize: uiFontSizePx(12),
              overflow: 'hidden',
              textOverflow: 'ellipsis',
              whiteSpace: 'nowrap',
            }}
            title={workspace.id}
          >
            {workspace.id}
          </span>
        </div>
      ))}
    </div>
  );
});
