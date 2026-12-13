/**
 * 输入区左下角的「模式 / 模型 / 思考强度」下拉菜单（含二级飞出面板）。
 *
 * 菜单宽度在打开瞬间按当前模型冻结，展开期间选中更长的模型靠悬停滚动查看全名；
 * 分隔线口径由 `src/shared/menuSeparators.ts` 的 `assertMenuSeparators` 守护。
 */
import React, { useState, useCallback, memo, useRef, useMemo, useEffect, useLayoutEffect } from 'react';
import { ConfigProvider, Dropdown } from 'antd';
import { Icon } from '../Icon';
import type { Colors, ThinkingMode, AgentMode } from '../types';
import type { McpServerInfo, ProviderModels } from '../../shared/webviewTypes';
import type { ModelRef } from '../../shared/llm/modelRef';
import type { SessionCreator } from '../../shared/sessionCreator';
import { thinkingEffortOptionsForModel } from '../../shared/llm/thinkingEffort';
import { THINKING_EFFORT_LABEL_KEYS } from '../thinkingEffortLabels';
import { postMessage } from '../webviewEnv';
import { resolveSessionOptionsLocked } from '../inputAreaState';
import { SegmentControl, CheckboxGlyph } from './SegmentControl';
import { dropdownMenuTheme, menuPanelShellStyle } from './dropdownMenuTheme';
import { assertMenuSeparators } from '../../shared/menuSeparators.js';
import { t } from '../i18n';
import { useUiFontOffset, uiFontSizePx } from '../fontSize';

const AskModeSegmentControl = ({
  value,
  onChange,
  colors,
}: {
  value: AgentMode;
  onChange: (mode: AgentMode) => void;
  colors: Colors;
}) => (
  <SegmentControl
    value={value}
    onChange={onChange}
    colors={colors}
    segments={[
      { key: 'manual', label: t('inputArea.askModeAlways'), title: t('inputArea.askModeAlwaysTitle') },
      { key: 'risk', label: t('inputArea.askModeCritical'), title: t('inputArea.askModeCriticalTitle') },
      { key: 'auto', label: t('inputArea.askModeNever'), title: t('inputArea.askModeNeverTitle') },
    ]}
  />
);

const ThinkingSegmentControl = ({
  value,
  onChange,
  modelName,
  colors,
}: {
  value: ThinkingMode | undefined;
  onChange: (mode: ThinkingMode) => void;
  /** 当前模型名：选项集由它派生（qwen → xhigh 取代 max，specs/064 FR-001） */
  modelName?: string;
  colors: Colors;
}) => (
  <SegmentControl
    value={value}
    onChange={onChange}
    colors={colors}
    segments={thinkingEffortOptionsForModel(modelName).map((key) => ({
      key,
      label: t(THINKING_EFFORT_LABEL_KEYS[key]),
    }))}
  />
);


/**
 * 隐藏测量层的样式：移出视口 + visibility:hidden，既不可见也不参与布局，
 * 但仍会被浏览器正常排版，因此可以量到真实像素宽度。
 */
const HIDDEN_MEASURE_STYLE: React.CSSProperties = {
  position: 'fixed',
  left: -99999,
  top: 0,
  width: 'max-content',
  visibility: 'hidden',
  pointerEvents: 'none',
  whiteSpace: 'nowrap',
};

/** 循环滚动时首尾两份文本之间的间隔（px） */
const MARQUEE_GAP_PX = 28;

/**
 * provider 名 / 模型名的兜底估算宽度：只在「首次打开菜单、还没实测到名字宽度」
 * 时用于判断是否切内联（见 computeInlineMode）。正常路径用隐藏测量层的实测值。
 */
const MENU_NAME_WIDTH_FALLBACK = 120;

/** 选中圆点槽宽（provider / model 行共用，保证「点到文本」间距一致） */
const MENU_DOT_SLOT_PX = 12;
/** 圆点槽与文本之间的固定间距（provider / model 行共用） */
const MENU_DOT_GAP_PX = 8;
/** 选中圆点直径 */
const MENU_DOT_SIZE_PX = 7;

/**
 * 弹层宽度的固定附加部分（用于判断内联展开，见 computeInlineMode）。
 *
 * 实测口径（`e2e/webview/inputMenu.spec.ts` 锁定的几何）：
 * 弹层宽度 = 菜单项左右内边距 + `ul` 左右内边距 + 圆点槽 + 圆点间距 + （provider 行的）
 * 子菜单箭头。名字宽度由隐藏测量层给出，这里的常量只补这些固定部分。
 */
/** 菜单项左右内边距（antd `.ant-dropdown-menu-item` 的 `padding: 5px 12px`） */
const MENU_ITEM_PADDING_X = 24;
/** 弹层 `ul` 左右内边距（antd `.ant-dropdown-menu` 的 `padding: 4px`） */
const MENU_LIST_PADDING_X = 8;
/** 二级（provider）行右侧的子菜单箭头占位（含与文本的间距） */
const MENU_ARROW_SLOT_PX = 12;
/** provider 面板（二级）附加宽度：菜单项 + ul + 圆点槽 + 圆点间距 + 箭头 */
const PROVIDER_PANEL_CHROME = MENU_ITEM_PADDING_X + MENU_LIST_PADDING_X + MENU_DOT_SLOT_PX + MENU_DOT_GAP_PX + MENU_ARROW_SLOT_PX;
/** 模型面板（三级）附加宽度：菜单项 + ul + 圆点槽 + 圆点间距（无箭头） */
const MODEL_PANEL_CHROME = MENU_ITEM_PADDING_X + MENU_LIST_PADDING_X + MENU_DOT_SLOT_PX + MENU_DOT_GAP_PX;
/** 弹层与 webview 边缘之间保留的最小间距（antd 的溢出调整本身不留边距） */
const MENU_EDGE_MARGIN_PX = 0;
/**
 * 首次打开时主面板宽度还没实测到，按 0 处理（把「左翻放得下」算得更宽松，
 * 宁可先不内联，再由 layout effect 用实测宽度重新判定，见 ToggleMenu 的测量 effect）。
 */
const MENU_MAIN_PANEL_FALLBACK_WIDTH = 0;

/**
 * 层级背景色：**仅内联模式使用**（内联只发生在模型分组）；非内联（飞出弹层）模式
 * 只用圆点表示选中，不加底色。
 * - 一级（「模型」分组标题）：只有展开时才显示，青绿 rgba(20,184,166,0.22)；
 * - 二级（provider 行）：只要一级展开就一直显示，靛蓝 rgba(99,102,241,0.16)；
 * - 三级（具体模型行）：不加背景（仅圆点）。
 */
const MENU_EXPANDED_BG = 'rgba(20, 184, 166, 0.22)';
const MENU_SUBLEVEL_BG = 'rgba(99, 102, 241, 0.16)';

/**
 * 菜单项的选中圆点：槽宽固定，选中与否都占位，行高与文本位置不抖动。
 * provider / model 两处共用同一组件，避免「点到文本」间距不一致。
 */
const SelectionDot = memo(({ selected, color }: { selected: boolean; color: string }) => (
  <span
    style={{
      width: MENU_DOT_SLOT_PX,
      flexShrink: 0,
      display: 'flex',
      alignItems: 'center',
      justifyContent: 'center',
    }}
  >
    {selected && (
      <span
        style={{
          display: 'block',
          width: MENU_DOT_SIZE_PX,
          height: MENU_DOT_SIZE_PX,
          borderRadius: '50%',
          backgroundColor: color,
        }}
      />
    )}
  </span>
));

/**
 * 固定宽度的「当前模型」文本：prefix 固定不滚动，模型名可悬停滚动。
 *
 * - prefix（如 "当前: "）位置固定，不参与滚动；
 * - 模型名默认用省略号截断；
 * - 仅当模型名超出冻结宽度时，鼠标悬停才单向循环滚动，移开即恢复截断。
 *
 * 菜单宽度在打开瞬间按当前模型冻结（见 ToggleMenu 的测量逻辑；内联态与飞出态共用这一份
 * 冻结宽度），展开期间选中更长的模型时这里会溢出，靠悬停滚动查看全名，菜单宽度保持不变；
 * 下次重新打开菜单会按新的当前模型重新冻结宽度，此时不再溢出、也就不需要滚动。
 */
const HoverScrollText = memo(({
  prefix,
  text,
  width,
  style,
}: {
  prefix: string;
  text: string;
  width?: number | null;
  style?: React.CSSProperties;
}) => {
  const ellipsisRef = useRef<HTMLSpanElement>(null);
  const [overflow, setOverflow] = useState(0);
  const [contentWidth, setContentWidth] = useState(0);

  // 省略号截断时 scrollWidth 仍是完整文本宽度，用它判断是否被截断
  useLayoutEffect(() => {
    const el = ellipsisRef.current;
    if (!el) return;
    const full = el.scrollWidth;
    const visible = el.clientWidth;
    setContentWidth(full);
    setOverflow(full > visible + 1 ? full - visible : 0);
  }, [text, width, prefix]);

  // 单向循环滚动：内部放两份文本（各带一份间隔），滚动「一份文本 + 间隔」后无缝衔接。
  // 速度约 30px/s，短名字给一个最短时长，避免滚动过快。
  const duration = overflow > 0 ? Math.max(1.5, (contentWidth + MARQUEE_GAP_PX) / 30) : 0;

  return (
    <span
      // is-overflowing：只有真正被截断时才允许悬停隐藏截断文本，
      // 否则名字能完整显示时悬停会变成空白
      className={`hover-scroll-text${overflow > 0 ? ' is-overflowing' : ''}`}
      style={{
        display: 'inline-flex',
        alignItems: 'center',
        width: width ?? undefined,
        overflow: 'hidden',
        whiteSpace: 'nowrap',
        ...style,
      }}
    >
      {/* 固定不滚动的前缀；whiteSpace:pre 保留文案自带的尾随空格，避免与模型名粘连 */}
      <span style={{ flexShrink: 0, whiteSpace: 'pre' }}>{prefix}</span>
      <span
        style={{
          position: 'relative',
          flex: '1 1 0',
          minWidth: 0,
          overflow: 'hidden',
          whiteSpace: 'nowrap',
        }}
      >
        {/* 默认：省略号截断 */}
        <span
          ref={ellipsisRef}
          className="hover-scroll-text__ellipsis"
          style={{ display: 'block', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}
        >
          {text}
        </span>
        {/* 悬停：单向循环滚动（复制一份文本实现无缝衔接） */}
        {overflow > 0 && (
          <span
            className="hover-scroll-text__marquee"
            aria-hidden="true"
            style={{ position: 'absolute', inset: 0, overflow: 'hidden' }}
          >
            <span
              className="hover-scroll-text__marquee-inner"
              style={{ animation: `tuxedo-marquee-loop ${duration}s linear infinite` }}
            >
              {/* 两份文本各带右侧间隔（padding 计入盒子宽度，保证 -50% 的位移精确）：
                  位移 -50%（一份文本 + 间隔）后无缝衔接，首尾之间始终留出间隔，不会粘连 */}
              <span className="hover-scroll-text__copy" style={{ paddingRight: MARQUEE_GAP_PX }}>{text}</span>
              <span className="hover-scroll-text__copy" aria-hidden="true" style={{ paddingRight: MARQUEE_GAP_PX }}>{text}</span>
            </span>
          </span>
        )}
      </span>
    </span>
  );
});

export const ToggleMenu = memo(({
  agentMode,
  onAgentModeChange,
  modelRef,
  onModelChange,
  providerModels,
  thinkingMode,
  onThinkingModeChange,
  webSearch,
  onWebSearchChange,
  onOpenSettings,
  mcpServers,
  onMcpToggle,
  subAgentRole,
  creator,
  colors,
  isDark,
}: {
  /** 会话关联的询问模式；undefined = 尚未从宿主获取到（菜单显示等待项） */
  agentMode?: AgentMode;
  onAgentModeChange: (mode: AgentMode) => void;
  /** 当前选择的模型身份（provider + model）；undefined = 尚未选择 */
  modelRef?: ModelRef;
  /** 选择某个 provider 下的模型：整体上报模型身份 */
  onModelChange: (ref: ModelRef) => void;
  /** undefined = 尚未收到宿主应答；空数组 = 宿主答了「没有配置模型」 */
  providerModels?: ProviderModels[];
  thinkingMode?: ThinkingMode;
  onThinkingModeChange: (mode: ThinkingMode) => void;
  /** undefined = 尚未从宿主获取到 */
  webSearch?: boolean;
  onWebSearchChange: (webSearch: boolean) => void;
  onOpenSettings: () => void;
  mcpServers?: McpServerInfo[];
  onMcpToggle?: (name: string, enabled: boolean) => void;
  /** 当前会话的子代理角色（meta.json 的 role 事实）；非 Master 本地子代理锁定三项选项（specs/020 FR-005） */
  subAgentRole?: string | null;
  /** 会话创建者（specs/025 FR-002）：跨工作区派发的对话（workspaceId 非空）不锁定选项 */
  creator?: SessionCreator | null;
  colors: Colors;
  isDark: boolean;
}) => {
  // 菜单项字号随界面字号档位缩放：antd 的 fontSize 是 JS token，必须订阅档位变化重渲染。
  const fontOffset = useUiFontOffset();
  // Dropdown / 二级菜单的展开状态改为受控：Ant 在 submenu 子项被点击后会自动收起弹层，
  // 受控后才能把「勾选 MCP」这一次收起请求忽略掉（见 suppressCloseUntilRef）。
  const [menuOpen, setMenuOpen] = useState(false);
  const [submenuOpenKeys, setSubmenuOpenKeys] = useState<string[]>([]);
  /** 在该时间戳之前到达的「收起/关闭」请求会被忽略，用于让勾选 MCP 后菜单保持展开 */
  const suppressCloseUntilRef = useRef(0);

  // specs/020 FR-005（specs/025 FR-005 收窄）：非 Master 的本地子代理会话锁定两项
  // 选项——core 侧已固定不联网 / 无 MCP，UI 不提供入口；跨工作区派发的对话继承创建者
  // 配置、不按角色固定，两项锁定不适用。判定在 inputAreaState 纯函数里。
  const sessionOptionsLocked = resolveSessionOptionsLocked({ subAgentRole, creator });

  /**
   * webview 过窄时（不足以并排放下二级 + 三级弹出菜单）改用「内联展开」：
   * 子菜单直接在菜单面板内展开，而不是向右/左飞出。
   *
   * 只有模型分组切内联（三级级联最宽、最容易被裁）；MCP 分组恒为飞出弹层，
   * 不随宽度切换结构。
   *
   * 该决定在「点击弹出菜单」的那一刻做出并冻结（见 onOpenChange），
   * 展开期间窗口缩放不重算，避免菜单结构抖动。
   */
  const [inlineMode, setInlineMode] = useState(false);
  /** 内联模式下模型分组是否展开（手风琴内只有它一个一级分组） */
  const [inlineModelOpen, setInlineModelOpen] = useState(false);
  /** 内联模式下当前展开的 provider（手风琴：同时只允许一个） */
  const [inlineProvider, setInlineProvider] = useState<string | null>(null);

  /**
   * 关闭整个菜单：主菜单与二级菜单一起收起。
   *
   * rc-menu 的二级菜单弹层（MCP / 模型）是独立挂载的浮层，且移动端没有 mouseleave
   * 这类「移出即收起」的交互，只关主菜单容易留下悬空的子菜单浮层。
   * 因此所有关闭路径统一走这里。
   */
  const closeMenu = useCallback(() => {
    setMenuOpen(false);
    setSubmenuOpenKeys([]);
    setInlineModelOpen(false);
    setInlineProvider(null);
  }, []);

  // 兜底：只要主菜单处于关闭状态，就确保二级菜单展开状态被清空。
  // 覆盖 onOpenChange 之外的关闭路径（点击外部、再次点按钮、程序化关闭等），
  // 避免子菜单浮层残留（移动端尤其明显）。
  useEffect(() => {
    if (menuOpen) return;
    // 只在确有展开项时更新，避免空数组触发无意义的重渲染
    setSubmenuOpenKeys((keys) => (keys.length > 0 ? [] : keys));
    setInlineModelOpen((open) => (open ? false : open));
    setInlineProvider((p) => (p === null ? p : null));
  }, [menuOpen]);

  // 宽度测量（三套，用隐藏层实测像素宽度，而不是按字符数估算 ——
  // 比例字体下字符数与实际宽度不成正比）：
  //
  // 1) 模型列表：按「最长模型名」（600 粗体，覆盖选中态）测量，让所有模型名都能
  //    完整显示（列表项不滚动、不截断），且切换选中项不会改变该列表宽度。
  // 2) provider 列表（二级菜单）：按「最长 provider 名」（600 粗体，覆盖选中态）测量，
  //    选中态只用背景色表达、不再改字重/字色，菜单宽度不随选中的 provider 变化。
  // 3) 「当前模型」行：打开菜单时按当前模型实测一次并冻结，主菜单宽度取决于当前模型
  //    而不是最长的模型名；展开期间切换模型不重测，超长名字省略号截断 + 悬停滚动。
  //    内联（折叠）态与飞出态吃同一份冻结宽度——一级面板是内容自适应的，少掉这一份
  //    就会被选中项的模型名撑宽（specs/defects/webview-input-menu-inline-width-not-frozen）。
  // 4) 打开菜单时用 provider 名（2）的测量值判断并排放下「主面板 + 二级弹出菜单」
  //    所需的宽度，放不下才切到内联展开（见 inlineMode；三级不计入，见 computeInlineMode）。
  //
  // 主面板宽度不写死：由内容（一级菜单项 / 当前模型行）自然撑开，与上一版本一致。
  // 内联展开时二级 / 三级内容用 contain: inline-size 排除在宽度计算之外，
  // 保证展开后宽度不随二 / 三级内容变化。
  const modelNameMeasureRef = useRef<HTMLDivElement>(null);
  const providerNameMeasureRef = useRef<HTMLDivElement>(null);
  const currentModelMeasureRef = useRef<HTMLSpanElement>(null);
  /** 菜单触发按钮：主面板右缘与它对齐（placement=topRight），用它算右侧剩余空间 */
  const menuTriggerRef = useRef<HTMLButtonElement>(null);
  /** 主面板根节点：实测内容自适应后的面板宽度，供二级弹层左翻落位使用 */
  const menuPanelRef = useRef<HTMLDivElement>(null);
  /** 上一次实际渲染出的主面板宽度（内容自适应），null 表示还没量到 */
  const mainPanelWidthRef = useRef<number | null>(null);
  const [modelNameWidth, setModelNameWidth] = useState<number | null>(null);
  const [providerNameWidth, setProviderNameWidth] = useState<number | null>(null);
  const [currentModelWidth, setCurrentModelWidth] = useState<number | null>(null);

  // 全部 provider 的模型名扁平列表：用于测量最长模型名宽度（隐藏测量层）。
  // 菜单按 provider 分组展示，但宽度需覆盖所有分组里的模型名。
  // 尚未收到宿主应答时按空列表测量（菜单此时显示等待项）。
  const allModels = useMemo(
    () => (providerModels ?? []).flatMap((p) => p.models),
    [providerModels],
  );

  // 全部 provider 名：用于测量最长 provider 名宽度（隐藏测量层）。
  // provider 项选中时会加粗（600），用最粗字重量测，保证选中/未选中宽度一致。
  const allProviderNames = useMemo(
    () => (providerModels ?? []).map((p) => p.key),
    [providerModels],
  );

  useLayoutEffect(() => {
    const container = modelNameMeasureRef.current;
    if (!container) return;
    let max = 0;
    for (const child of Array.from(container.children)) {
      max = Math.max(max, (child as HTMLElement).getBoundingClientRect().width);
    }
    setModelNameWidth(max > 0 ? Math.ceil(max) : null);
  }, [allModels]);

  useLayoutEffect(() => {
    const container = providerNameMeasureRef.current;
    if (!container) return;
    let max = 0;
    for (const child of Array.from(container.children)) {
      max = Math.max(max, (child as HTMLElement).getBoundingClientRect().width);
    }
    setProviderNameWidth(max > 0 ? Math.ceil(max) : null);
  }, [allProviderNames]);

  useLayoutEffect(() => {
    // 只在打开菜单的那一刻测量并冻结；open 变为 true 后切换模型不会触发重测
    if (!menuOpen) return;
    const el = currentModelMeasureRef.current;
    const w = el ? el.getBoundingClientRect().width : 0;
    setCurrentModelWidth(w > 0 ? Math.ceil(w) : null);
  }, [menuOpen]);

  /**
   * 非内联（飞出弹层）模式下，模型列表展开时把当前选中的模型滚动到列表中间。
   *
   * 模型可能很多（如 opencode 有几十个），列表限高滚动（见 .model-list-submenu），
   * 选中项若落在可视区外，用户展开列表后看不到自己当前用的是哪个。
   *
   * 弹层是异步挂载的（portal + 动画），首帧可能还拿不到可见节点，用 rAF 重试几次；
   * 只有列表真正可见（clientHeight > 0）时才滚动——命中的可能是上一次展开后
   * 收起的旧弹层（rc-menu 保留 DOM 只加 hidden 类）。
   */
  useEffect(() => {
    if (!menuOpen || inlineMode) return;
    let raf = 0;
    let tries = 0;
    const scrollSelectedIntoCenter = (): boolean => {
      const label = document.querySelector<HTMLElement>('.model-list-submenu [data-selected-model="true"]');
      if (!label) return false;
      const list = label.closest('.ant-dropdown-menu') as HTMLElement | null;
      const item = label.closest('li') as HTMLElement | null;
      if (!list || !item || list.clientHeight === 0) return false;
      const listRect = list.getBoundingClientRect();
      const itemRect = item.getBoundingClientRect();
      // 当前滚动位置 + 选中项相对可视区顶部的偏移 - 居中所需偏移
      const centered =
        list.scrollTop + (itemRect.top - listRect.top) - (list.clientHeight - itemRect.height) / 2;
      const max = list.scrollHeight - list.clientHeight;
      list.scrollTop = Math.max(0, Math.min(centered, max));
      return true;
    };
    const run = () => {
      if (scrollSelectedIntoCenter()) return;
      if (tries++ < 12) raf = requestAnimationFrame(run);
    };
    raf = requestAnimationFrame(run);
    return () => cancelAnimationFrame(raf);
  }, [menuOpen, inlineMode, submenuOpenKeys]);

  /**
   * 打开菜单时判断是否切内联展开。
   *
   * 菜单按 `placement=topRight` 与触发按钮右缘对齐；二 / 三级弹层优先向右级联，
   * 右侧放不下时 antd 会把**该层**翻到父级左侧（不是把整条级联一起左移）。
   * 注意：只有左翻后的可见面积更大时它才会翻——**两侧都放不下时它会留在右侧并被
   * webview 右缘裁掉**（用户看到的「显示不全」）。所以「右边放不下」不是内联的理由，
   * 但也只有「左翻后落在 webview 内」才不内联；两侧都放不下时必须内联。
   *
   * 逐层模拟实际落位（与 `e2e/webview/inputMenu.spec.ts` 的几何断言一致）：
   * - provider 面板：右侧放得下 → 左缘 = 按钮右缘；否则翻到主面板左侧；
   * - 模型面板：provider 面板右侧放得下 → 左缘 = provider 面板右缘；否则翻到它左侧。
   * 两层左缘都 >= 0 才不内联；任一层左缘 < 0 说明该层两侧都放不下、会被裁掉。
   *
   * 名字宽度用隐藏测量层的实测值（最长 provider 名 / 最长模型名）；主面板宽度用实测值，
   * 首次打开先按 0 估（倾向不内联），由测量 effect 用实测宽度在绘制前重新判定。
   */
  const computeInlineMode = useCallback(() => {
    const viewportWidth = typeof window !== 'undefined' ? window.innerWidth : MENU_MAIN_PANEL_FALLBACK_WIDTH;
    const anchorRight = menuTriggerRef.current?.getBoundingClientRect().right ?? viewportWidth;
    const mainPanel = mainPanelWidthRef.current ?? MENU_MAIN_PANEL_FALLBACK_WIDTH;
    const providerPanel = (providerNameWidth ?? MENU_NAME_WIDTH_FALLBACK) + PROVIDER_PANEL_CHROME;
    const modelPanel = (modelNameWidth ?? MENU_NAME_WIDTH_FALLBACK) + MODEL_PANEL_CHROME;
    const rightLimit = viewportWidth - MENU_EDGE_MARGIN_PX;
    // provider 面板：右侧放得下就向右级联，否则翻到主面板左侧
    const providerLeft = anchorRight + providerPanel <= rightLimit
      ? anchorRight
      : anchorRight - mainPanel - providerPanel;
    // 模型面板：provider 面板右侧放得下就向右，否则翻到 provider 面板左侧
    const providerRight = providerLeft + providerPanel;
    const modelLeft = providerRight + modelPanel <= rightLimit ? providerRight : providerLeft - modelPanel;
    return Math.min(providerLeft, modelLeft) < MENU_EDGE_MARGIN_PX;
  }, [providerNameWidth, modelNameWidth]);

  // 菜单渲染出来后实测主面板宽度（内容自适应），存起来供下次判断二级弹层左翻落位。
  // 首次打开 computeInlineMode 用的是兜底估算值，可能判错：这里用实测宽度在**绘制前**
  // 重新判定一次，需要内联就补切（layout effect 内 setState 会在浏览器绘制前重渲染，
  // 用户看不到中间态）。内联态的面板宽度与非内联不同，所以只在非内联时测量。
  // 弹层是异步挂载的（portal），首帧拿不到节点时用 rAF 重试。
  useLayoutEffect(() => {
    if (!menuOpen || inlineMode) return;
    let raf = 0;
    let tries = 0;
    const measure = () => {
      const el = menuPanelRef.current;
      if (el) {
        const w = el.getBoundingClientRect().width;
        if (w > 0) {
          mainPanelWidthRef.current = Math.ceil(w);
          if (computeInlineMode()) setInlineMode(true);
        }
        return;
      }
      if (tries++ < 10) raf = requestAnimationFrame(measure);
    };
    measure();
    return () => cancelAnimationFrame(raf);
  }, [menuOpen, inlineMode, computeInlineMode]);

  // 构建菜单项（每项之间用分割线隔开）。`separator` 标记是共享守护的识别依据——antd
  // 菜单项没有原生分隔线类型，分隔线是自绘 label（src/shared/menuSeparators.ts）。
  const makeDivider = (key: string) => ({
    key,
    separator: true,
    label: (
      <div
        style={{
          height: '1px',
          backgroundColor: colors.border,
          opacity: 0.3,
          margin: '2px 12px',
        }}
      />
    ),
    disabled: true,
  });

  /**
   * provider 级菜单项标签：当前使用的 provider 显示选中圆点。
   *
   * 选中态只用背景色表达，**不再改字体颜色 / 字重**；圆点槽 + 圆点间距与模型项
   * 共用同一套常量与 `SelectionDot`，保证「点到文本」间距完全一致。
   * 名字放不下时与模型名一样悬停滚动。
   */
  const renderProviderLabel = (
    p: ProviderModels,
    opts?: { inline?: boolean; expanded?: boolean; onToggle?: (e: React.MouseEvent) => void },
  ) => {
    const selected = modelRef?.provider === p.key;
    const inline = opts?.inline === true;
    return (
      <span
        className={inline ? 'hover-scroll-scope' : undefined}
        onClick={inline ? opts?.onToggle : undefined}
        style={{
          fontSize: uiFontSizePx(12),
          display: 'flex',
          alignItems: 'center',
          // 二级：内联模式下只要一级展开就一直有底色（选中与否都显示），
          // 选中态由左侧圆点表达，不再改字体颜色 / 字重。
          color: colors.textPrimary,
          userSelect: 'none',
          cursor: inline ? 'pointer' : undefined,
          backgroundColor: inline ? MENU_SUBLEVEL_BG : undefined,
          borderRadius: inline ? '4px' : undefined,
          padding: inline ? '4px 6px' : undefined,
        }}
      >
        <SelectionDot selected={selected} color={colors.harness} />
        <HoverScrollText
          prefix=""
          text={p.key}
          width={inline ? null : (providerNameWidth ?? undefined)}
          style={{
            marginLeft: MENU_DOT_GAP_PX,
            flex: inline ? '1 1 0' : undefined,
            minWidth: inline ? 0 : undefined,
          }}
        />
        {inline && (
          <Icon
            name={opts?.expanded ? 'chevron-down' : 'chevron-right'}
            size={14}
            style={{ marginLeft: 4, flexShrink: 0, color: colors.textSystem }}
          />
        )}
      </span>
    );
  };

  /** 模型级菜单项标签：选中态同样只用背景色表达，圆点槽 / 间距与 provider 项共用。 */
  const renderModelLabel = (
    p: ProviderModels,
    m: string,
    opts?: { inline?: boolean },
  ) => {
    const selected = modelRef?.model === m && modelRef?.provider === p.key;
    const inline = opts?.inline === true;
    return (
      <span
        // 非内联模式：给选中模型打标记，模型列表弹出时据此把选中项滚动到列表中间
        // （见 scrollSelectedModelIntoCenter）。内联模式没有飞出弹层，标记不起作用。
        data-selected-model={!inline && selected ? 'true' : undefined}
        className={inline ? 'hover-scroll-scope' : undefined}
        style={{
          fontSize: uiFontSizePx(12),
          display: 'flex',
          alignItems: 'center',
          // 选中态只改字体颜色之外的表现（三级模型行不加背景，仅圆点）
          color: colors.textPrimary,
          userSelect: 'none',
          borderRadius: inline ? '4px' : undefined,
          padding: inline ? '4px 6px' : undefined,
        }}
      >
        <SelectionDot selected={selected} color={colors.harness} />
        <HoverScrollText
          prefix=""
          text={m}
          width={inline ? null : (modelNameWidth ?? undefined)}
          style={{
            marginLeft: MENU_DOT_GAP_PX,
            flex: inline ? '1 1 0' : undefined,
            minWidth: inline ? 0 : undefined,
          }}
        />
      </span>
    );
  };

  // 菜单最上面：设置按钮（点击进入 API Key 配置页）
  const settingsItem = {
    key: 'settings',
    label: (
      <div
        style={{
          display: 'flex',
          alignItems: 'center',
          cursor: 'pointer',
        }}
      >
        <span style={{ width: '14px', flexShrink: 0 }} />
        <span style={{ color: colors.textPrimary, userSelect: 'none', fontSize: uiFontSizePx(12), marginLeft: '12px' }}>
          {t('inputArea.settings')}
        </span>
      </div>
    ),
    onClick: () => {
      closeMenu();
      onOpenSettings();
    },
    disabled: false,
  };

  // 联网搜索开关（会话关联，位于 Spin 设计之后、模型上方；settings.json 中的 llm.webSearch 只是新对话默认值）
  // 非 Master 的本地子代理会话置灰（specs/020 FR-005：core 固定不联网，UI 不提供入口）。
  const webSearchDisabled = sessionOptionsLocked;
  // webSearch 未到达时为 undefined：checkbox 按未勾选渲染，且菜单整体处于等待态
  // （agentMode 未到达时只显示等待项，见 menuItems）。
  const webSearchChecked = !!webSearch && !webSearchDisabled;
  const webSearchItem = {
    key: 'webSearch',
    label: (
      <div
        onClick={(e) => {
          // 阻止冒泡到 MenuItem，避免 Dropdown 因点击该项而关闭。
          e.stopPropagation();
          if (webSearchDisabled) return;
          onWebSearchChange(!webSearch);
        }}
        style={{
          display: 'flex',
          alignItems: 'center',
          cursor: webSearchDisabled ? 'default' : 'pointer',
          opacity: webSearchDisabled ? 0.45 : 1,
          padding: '5px 12px',
        }}
        title={webSearchDisabled
          ? t('inputArea.subagentOptionsLockedHint')
          : t('inputArea.webSearchHint')}
      >
        <span style={{ width: '14px', flexShrink: 0, textAlign: 'center' }}>
          <CheckboxGlyph checked={webSearchChecked} colors={colors} />
        </span>
        {/* 勾选只改变 checkbox 自身，文字颜色保持不变，避免整行变色 */}
        <span style={{ color: colors.textPrimary, userSelect: 'none', fontSize: uiFontSizePx(12), marginLeft: '12px' }}>
          {t('inputArea.webSearch')}
        </span>
      </div>
    ),
    // 注意：这里禁用 MenuItem 的点击关闭行为，点击事件由 label 内部的 div 自行处理。
    disabled: true,
  };

  /**
   * 等待项：事实尚未从宿主到达时的统一表现（`docs/hosts/webview-facts.md` 第 4 节）。
   * 转圈 + 文案，不显示任何猜测值。
   */
  const waitingRow = (text: string) => (
    <div style={{ display: 'flex', alignItems: 'center', gap: 6, padding: '5px 12px', color: colors.textSystem }}>
      <span
        className="animate-spin"
        style={{
          width: 10,
          height: 10,
          borderRadius: '50%',
          border: '2px solid transparent',
          borderTopColor: colors.harness,
          borderRightColor: colors.harness,
          display: 'inline-block',
          flexShrink: 0,
        }}
      />
      <span style={{ fontSize: uiFontSizePx(12) }}>{text}</span>
    </div>
  );

  const loadingMenuItem = {
    key: 'menuLoading',
    disabled: true,
    label: waitingRow(t('inputArea.askModeLoading')),
  };

  // MCP 服务器子菜单：checkbox 形式列出 mcp.json 中声明的全部服务器。
  // 勾选状态写入 settings.json 的 mcp.enabled，未勾选即 disable（默认全部 disable）。
  //
  // Ant 的 submenu 在子项被点击后会收起弹层，导致勾选一个就要重新展开。
  // 这里把 Dropdown / Menu 的展开状态改为受控，并在勾选瞬间打一个 suppress 时间窗
  // （见 suppressCloseUntilRef），把紧随其后的「收起二级菜单 / 关闭 Dropdown」请求忽略掉。
  /** MCP 服务器行（飞出弹层）：名字超长用省略号截断 */
  const renderMcpChildLabel = (server: McpServerInfo) => {
    // 启用后的运行时状态：连接中 / 工具数 / 连接失败
    const statusText = !server.enabled
      ? ''
      : server.error
        ? t('inputArea.mcpError')
        : server.running
          ? t('inputArea.mcpToolCount', { count: String(server.toolCount ?? 0) })
          : t('inputArea.mcpConnecting');
    // 本地显示启动命令，远程显示端点地址，都没有时退回传输类型
    const target = server.command.length > 0
      ? server.command.join(' ')
      : (server.url || server.type);
    const tooltip = server.error
      ? `${server.name}: ${server.error}`
      : target;

    return (
      <div
        onClick={(e) => {
          // 阻止冒泡到 MenuItem，避免菜单因点击该项而关闭（可连续勾选多个）
          e.stopPropagation();
          // 非 Master 子代理会话锁定（specs/020 FR-005）：点击不产生任何变更、不上报
          if (sessionOptionsLocked) return;
          // 让紧随其后的「收起二级菜单 / 关闭 Dropdown」请求被忽略
          suppressCloseUntilRef.current = Date.now() + 300;
          onMcpToggle?.(server.name, !server.enabled);
        }}
        style={{
          display: 'flex',
          alignItems: 'center',
          cursor: sessionOptionsLocked ? 'default' : 'pointer',
          // 垂直内边距收紧，抵消第二行小字带来的高度
          padding: '3px 0',
          minWidth: 0,
          opacity: sessionOptionsLocked ? 0.45 : 1,
        }}
        title={sessionOptionsLocked ? t('inputArea.subagentOptionsLockedHint') : tooltip}
      >
        <span style={{ width: '14px', flexShrink: 0, textAlign: 'center' }}>
          <CheckboxGlyph checked={server.enabled} colors={colors} />
        </span>
        {/* 名称 + 状态两行：状态字号更小，整体行高与其它菜单项保持一致 */}
        <span
          style={{
            display: 'flex',
            flexDirection: 'column',
            marginLeft: '12px',
            lineHeight: 1.15,
            userSelect: 'none',
            minWidth: 0,
          }}
        >
          <span
            style={{
              fontSize: uiFontSizePx(12),
              color: server.enabled ? colors.harness : colors.textPrimary,
              maxWidth: '220px',
              overflow: 'hidden',
              textOverflow: 'ellipsis',
              whiteSpace: 'nowrap',
            }}
          >
            {server.name}
          </span>
          {statusText && (
            <span style={{ fontSize: uiFontSizePx(10), color: server.error ? '#ef4444' : colors.textSystem }}>
              {statusText}
            </span>
          )}
        </span>
      </div>
    );
  };

  /** MCP 为空时的占位行 */
  const renderMcpEmptyLabel = () => (
    <div style={{ padding: '3px 0', fontSize: uiFontSizePx(12), color: colors.textSystem }}>
      {t('inputArea.mcpEmpty')}
    </div>
  );

  // MCP 子菜单项（飞出弹层；窄 webview 下也不切内联，见 inlineMode 注释）
  const mcpChildren = mcpServers && mcpServers.length > 0
    ? mcpServers.map((server) => ({
        key: `mcp:${server.name}`,
        label: renderMcpChildLabel(server),
        // 禁用 MenuItem 自身点击，交互完全交给 label 内部 div 处理
        disabled: true,
      }))
    : [{
        key: 'mcpEmpty',
        label: renderMcpEmptyLabel(),
        disabled: true,
      }];

  /** 内联展开时右侧的展开箭头（收起 = chevron-right，展开 = chevron-down） */
  const inlineChevron = (open: boolean) => (
    <Icon
      name={open ? 'chevron-down' : 'chevron-right'}
      size={14}
      style={{ marginLeft: 4, flexShrink: 0, color: colors.textSystem }}
    />
  );

  /** 内联模式：模型分组（provider 手风琴展开，展开的 provider 内再列出模型） */
  const modelGroupInline = {
    key: 'modelGroup',
    label: (
      <div style={{ display: 'flex', flexDirection: 'column' }}>
        <div
          // 只在标题行触发「当前模型」长名字滚动，避免悬停子项时联动所有滚动
          className="hover-scroll-scope"
          onClick={(e) => {
            e.stopPropagation();
            setInlineModelOpen((open) => !open);
            setInlineProvider(null);
          }}
          style={{
            display: 'flex',
            alignItems: 'center',
            cursor: 'pointer',
            // 一级（内联）：只有展开时才显示青绿底色，与是否已选模型无关。
            // 水平内边距与其它菜单项的文本缩进一致（12px）：其它行的文字都从
            // 「12px 缩进」起步，这里若用小内边距，「模型」两个字会整体偏左。
            backgroundColor: inlineModelOpen ? MENU_EXPANDED_BG : undefined,
            borderRadius: '4px',
            padding: '4px 12px',
          }}
        >
          <span style={{ width: '14px', flexShrink: 0 }} />
          <span
            style={{
              display: 'flex',
              flexDirection: 'column',
              gap: '4px',
              lineHeight: 1.35,
              userSelect: 'none',
              minWidth: 0,
              flex: '1 1 0',
            }}
          >
            <span style={{ fontSize: uiFontSizePx(12), color: colors.textPrimary, marginLeft: '12px' }}>
              {t('inputArea.model')}
            </span>
            {modelRef?.model && (
              // 与飞出态共用打开瞬间冻结的那份宽度：内联态的一级面板同样是内容自适应的，
              // 这一行不吃冻结值就会被选中项的模型名撑宽——切换模型整个面板变宽、左缘被
              // 推出 webview。放不下的长名字走省略号截断 + 悬停滚动（index.css 的
              // .hover-scroll-text 规则）；`maxWidth: 100%` 只在其它一级项更宽时让它跟着收。
              <HoverScrollText
                prefix={t('inputArea.modelCurrent')}
                text={modelRef.model}
                width={currentModelWidth}
                style={{ display: 'flex', fontSize: uiFontSizePx(10), color: colors.textSystem, maxWidth: '100%' }}
              />
            )}
          </span>
          {inlineChevron(inlineModelOpen)}
        </div>
        {inlineModelOpen && (
          <div style={{ display: 'flex', flexDirection: 'column', paddingLeft: '14px', marginTop: 2, minWidth: 0, overflow: 'hidden', contain: 'inline-size' }}>
            {providerModels === undefined ? waitingRow(t('inputArea.modelLoading')) : providerModels.length > 0 ? providerModels.map((p) => (
              <div key={p.key} style={{ display: 'flex', flexDirection: 'column', minWidth: 0 }}>
                <div
                  style={{ minWidth: 0 }}
                  onClick={(e) => {
                    e.stopPropagation();
                    setInlineProvider((cur) => (cur === p.key ? null : p.key));
                  }}
                >
                  {renderProviderLabel(p, { inline: true, expanded: inlineProvider === p.key })}
                </div>
                {inlineProvider === p.key && (
                  <div style={{ display: 'flex', flexDirection: 'column', paddingLeft: '16px', minWidth: 0, overflow: 'hidden', contain: 'inline-size' }}>
                    {p.models.length > 0 ? p.models.map((m) => (
                      <div
                        key={m}
                        style={{ minWidth: 0 }}
                        onClick={(e) => {
                          e.stopPropagation();
                          // 选择模型后保持菜单展开（与勾选 MCP 的行为一致）
                          suppressCloseUntilRef.current = Date.now() + 300;
                          onModelChange({ provider: p.key, model: m });
                        }}
                      >
                        {renderModelLabel(p, m, { inline: true })}
                      </div>
                    )) : (
                      <span style={{ fontSize: uiFontSizePx(12), color: colors.textSystem, padding: '4px 6px' }}>
                        {t('inputArea.modelEmpty')}
                      </span>
                    )}
                  </div>
                )}
              </div>
            )) : (
              <span style={{ fontSize: uiFontSizePx(12), color: colors.textSystem, padding: '4px 6px' }}>
                {t('inputArea.modelEmpty')}
              </span>
            )}
          </div>
        )}
      </div>
    ),
    disabled: true,
  };

  /** 弹出（非内联）模式：provider → 模型 两级子菜单 */
  const providerSubmenuItems = providerModels === undefined
    // 尚未收到宿主应答：显示等待项，而不是「（无模型）」
    ? [{ key: 'modelsLoading', disabled: true, label: waitingRow(t('inputArea.modelLoading')) }]
    : providerModels.length > 0
    ? providerModels.map((p) => ({
        key: `provider:${p.key}`,
        // hover-scroll-scope 挂在 li 上：整行悬停都能触发长名字滚动。
        // 非内联模式不加选中底色（只用圆点），故这里不再挂 menu-item-selected-* 类。
        className: 'hover-scroll-scope',
        label: renderProviderLabel(p),
        type: 'submenu' as const,
        // provider 下的模型可能很多，复用同一套限高滚动样式
        popupClassName: 'model-list-submenu',
        children: p.models.length > 0
          ? p.models.map((m) => ({
              key: `${p.key}::${m}`,
              // 具体模型（三级）选中不加背景，仅由圆点表示
              className: 'hover-scroll-scope',
              label: renderModelLabel(p, m),
              onClick: (e: any) => {
                e.domEvent.stopPropagation();
                // 选择模型后保持菜单与各级子菜单都展开，与勾选 MCP 的行为一致
                suppressCloseUntilRef.current = Date.now() + 300;
                onModelChange({ provider: p.key, model: m });
              },
            }))
          : [{
              key: `${p.key}::__empty`,
              label: (
                <span style={{ fontSize: uiFontSizePx(12), color: colors.textSystem }}>
                  {t('inputArea.modelEmpty')}
                </span>
              ),
              disabled: true,
            }],
      }))
    : [{
        key: 'modelEmpty',
        label: (
          <span style={{ fontSize: uiFontSizePx(12), color: colors.textSystem }}>
            {t('inputArea.modelEmpty')}
          </span>
        ),
        disabled: true,
      }];

  // MCP 分组：恒为飞出弹层（不随 webview 宽度切内联，见 inlineMode 注释）
  const mcpGroupItem = {
    key: 'mcpGroup',
    label: (
      <div
        style={{
          display: 'flex',
          alignItems: 'center',
          // 非 Master 子代理会话置灰（specs/020 FR-005）：core 固定无 MCP，子项同样锁定
          opacity: sessionOptionsLocked ? 0.45 : 1,
        }}
        title={sessionOptionsLocked ? t('inputArea.subagentOptionsLockedHint') : undefined}
      >
        <span style={{ width: '14px', flexShrink: 0 }} />
        <span style={{ fontSize: uiFontSizePx(12), color: colors.textPrimary, userSelect: 'none', marginLeft: '12px' }}>{t('inputArea.mcp')}</span>
      </div>
    ),
    type: 'submenu' as const,
    children: mcpChildren,
  };

  // 模型分组：窄 webview 用内联展开，宽 webview 用弹出子菜单（只有它切内联）
  const modelGroupItem = inlineMode
    ? modelGroupInline
    : {
        key: 'modelGroup',
        // hover-scroll-scope 挂在子菜单的 li 上（Ant 会把 item 的 className 应用到整行），
        // 这样鼠标放在「模型」这一整行任意位置都能触发当前模型名的滚动，而不只是名字上。
        // 非内联模式不加一级底色（选中/展开都不加），故这里不再挂 menu-item-selected-* 类。
        className: 'hover-scroll-scope',
        // 子菜单弹层容器的 class（rc-menu 把 popupClassName 加到弹层根节点上）。
        // 模型列表可能很长（如 opencode 有 37 个），需要限制高度并滚动，见 index.css
        popupClassName: 'model-list-submenu',
        label: (
          <div style={{ display: 'flex', alignItems: 'center' }}>
            <span style={{ width: '14px', flexShrink: 0 }} />
            {/* 「模型」+ 当前模型两行：当前模型字号更小、且单独往前移（不跟随「模型」的缩进）。
                缩进放在第一行而非容器上，第二行才能单独左移。 */}
            <span
              style={{
                display: 'flex',
                flexDirection: 'column',
                gap: '4px',
                lineHeight: 1.35,
                userSelect: 'none',
                minWidth: 0,
              }}
            >
              <span style={{ fontSize: uiFontSizePx(12), color: colors.textPrimary, marginLeft: '12px' }}>{t('inputArea.model')}</span>
              {modelRef?.model && (
                // 宽度为打开菜单时冻结的「当前: + 当前模型」宽度（与上一版本一致）；
                // 展开期间选中更长的模型时这里会溢出，靠悬停单向循环滚动查看全名，
                // 下次重新打开菜单再按新的当前模型重测。
                // 文案自带尾随空格（"当前: "），作为 prefix 单独渲染，避免与模型名粘连。
                <HoverScrollText
                  prefix={t('inputArea.modelCurrent')}
                  text={modelRef.model}
                  width={currentModelWidth}
                  style={{ fontSize: uiFontSizePx(10), color: colors.textSystem }}
                />
              )}
            </span>
          </div>
        ),
        type: 'submenu' as const,
        children: providerSubmenuItems,
      };

  // agentMode 未到达：整个菜单只显示等待项，不展示任何配置选项（不猜默认值）
  const menuItems = agentMode !== undefined ? [
    settingsItem,
    makeDivider('divider-1'),
    {
      key: 'spinDesign',
      label: (
        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            cursor: 'pointer',
          }}
        >
          {/* checkbox 占位符，保持文字对齐 */}
          <span style={{ width: '14px', flexShrink: 0 }} />
          <span style={{ color: colors.textPrimary, userSelect: 'none', fontSize: uiFontSizePx(12), marginLeft: '12px' }}>
            {t('inputArea.spinDesign')}
          </span>
        </div>
      ),
      onClick: () => {
        closeMenu();
        postMessage({ type: 'openSpinDesign' });
      },
      disabled: false,
    },
    makeDivider('divider-2'),
    webSearchItem,
    makeDivider('divider-3'),
    // MCP：位于「模型」上方，二级菜单内以 checkbox 列出所有 MCP（恒为飞出弹层）
    mcpGroupItem,
    makeDivider('divider-3b'),
    modelGroupItem,
    makeDivider('divider-4'),
    // 询问模式：位于 Thinking Effort 上方
    {
      key: 'askMode',
      label: (
        <div style={{ display: 'flex', flexDirection: 'column', gap: '6px', padding: '5px 12px' }}>
          <div style={{ display: 'flex', alignItems: 'center' }}>
            {/* checkbox 占位符，保持文字对齐 */}
            <span style={{ width: '14px', flexShrink: 0 }} />
            <span style={{ fontSize: uiFontSizePx(12), color: colors.textPrimary, userSelect: 'none', fontWeight: 500, marginLeft: '12px' }}>
              {t('inputArea.askMode')}
            </span>
          </div>
          <AskModeSegmentControl
            value={agentMode}
            onChange={onAgentModeChange}
            colors={colors}
          />
        </div>
      ),
      disabled: true,
    },
    makeDivider('divider-6'),
    // 注意: Thinking Effort 永远保持在菜单最后一项
    {
      key: 'thinkingEffort',
      label: (
        <div style={{ display: 'flex', flexDirection: 'column', gap: '6px', padding: '5px 12px' }}>
          <div style={{ display: 'flex', alignItems: 'center' }}>
            {/* checkbox 占位符，保持文字对齐 */}
            <span style={{ width: '14px', flexShrink: 0 }} />
            <span style={{ fontSize: uiFontSizePx(12), color: colors.textPrimary, userSelect: 'none', fontWeight: 500, marginLeft: '12px' }}>
              {t('inputArea.thinkingEffort')}
            </span>
          </div>
          <ThinkingSegmentControl
            value={thinkingMode}
            onChange={onThinkingModeChange}
            modelName={modelRef?.model}
            colors={colors}
          />
        </div>
      ),
      disabled: true,
    },
  ] : [loadingMenuItem];
  // 分隔线守护：装配点在渲染前体检「头线 / 尾线 / 重复线」，违例即抛错、不静默补删
  // （口径与 Electron 菜单同一份，见 src/shared/menuSeparators.ts）。
  assertMenuSeparators(menuItems, '输入区功能菜单');

  return (
    <ConfigProvider theme={dropdownMenuTheme(colors, isDark, 12 + fontOffset)}>
    <Dropdown
      menu={{
        items: menuItems,
        className: 'agent-mode-menu',
        openKeys: submenuOpenKeys,
        // 子菜单（MCP / 模型）悬停展开延迟：rc-menu 默认 0.1s，压到 0.01s 让二 / 三级跟手；
        // 浮层动画时长由 Main.tsx 的全局 motionDurationMid 控制
        subMenuOpenDelay: 0.01,
        onOpenChange: (keys) => {
          // 勾选 MCP 触发的自动收起：忽略，保持二级菜单展开
          if (Date.now() < suppressCloseUntilRef.current) return;
          setSubmenuOpenKeys(keys as string[]);
        },
      }}
      trigger={['click']}
      placement="topRight"
      open={menuOpen}
      // 关闭时彻底销毁弹层 DOM，避免二级菜单浮层残留（移动端点击外部关闭时尤其明显）
      destroyOnHidden
      onOpenChange={(next) => {
        // 勾选 MCP / 选择模型触发的自动关闭：忽略，保持整个菜单展开
        if (!next && Date.now() < suppressCloseUntilRef.current) return;
        if (next) {
          // 在「点击弹出菜单」的这一刻决定内联还是飞出，展开期间不再重算
          setInlineMode(computeInlineMode());
          setMenuOpen(true);
        } else {
          // 主菜单关闭时一并收起二级菜单，否则子菜单浮层会残留
          closeMenu();
        }
      }}
      dropdownRender={(menu) => (
        <div
          ref={menuPanelRef}
          className="agent-mode-menu"
          style={menuPanelShellStyle(colors)}
        >
          {menu}
        </div>
      )}
    >
      <button
        ref={menuTriggerRef}
        className="w-7 h-7 rounded-lg flex items-center justify-center hover:brightness-110 transition-colors"
        style={{
          backgroundColor: 'transparent',
          color: colors.textSystem,
          border: `1px solid ${colors.border}`,
        }}
        title={t('inputArea.toggleMenu')}
      >
        <Icon name="menu" size={14} />
      </button>
    </Dropdown>
    {/* 隐藏测量层，必须始终挂载（不能放进 dropdownRender，否则菜单未展开时量不到）：
        - 第一层渲染全部模型名（与列表项同样的 400 字重与字号），量出最长模型名的宽度，
          供模型列表项与内联判定使用；
        - 第二层渲染全部 provider 名（同样 400 字重），量出最长 provider 名的宽度；
        - 第三层只渲染当前模型，菜单打开时读取并冻结，供「当前:」行使用，
          使菜单宽度取决于当前模型而不是最长的模型名。
        字重必须与真实列表项一致（选中态用圆点表达、不加粗），否则宽度被高估，
        内联判定会偏保守。 */}
    <div ref={modelNameMeasureRef} aria-hidden="true" style={HIDDEN_MEASURE_STYLE}>
      {allModels.map((m, i) => (
        <span key={`${i}::${m}`} style={{ display: 'inline-block', fontSize: uiFontSizePx(12), fontWeight: 400 }}>{m}</span>
      ))}
    </div>
    <div ref={providerNameMeasureRef} aria-hidden="true" style={HIDDEN_MEASURE_STYLE}>
      {allProviderNames.map((name, i) => (
        <span key={`${i}::${name}`} style={{ display: 'inline-block', fontSize: uiFontSizePx(12), fontWeight: 400 }}>{name}</span>
      ))}
    </div>
    <div aria-hidden="true" style={HIDDEN_MEASURE_STYLE}>
      <span ref={currentModelMeasureRef} style={{ display: 'inline-block', fontSize: uiFontSizePx(10) }}>
        {t('inputArea.modelCurrent')}{modelRef?.model ?? ''}
      </span>
    </div>
    </ConfigProvider>
  );
});
