/**
 * Electron preload - 通过 contextBridge 向 webview 暴露宿主 API
 *
 * 桥接策略：
 * 1. window.electronAPI.postMessage  -> ipcRenderer.send('webview-message')（webview -> main）
 * 2. ipcRenderer.on('webview-message') -> window.postMessage(msg, '*')（main -> webview）
 *    现有 webview 代码全部通过 window.addEventListener('message') 收消息，此桥接使其零改动
 * 3. 注入与 VS Code 扩展 HTML 注入一致的全局变量（logoUri / __hasWorkspace / __vscodeLocale / __systemLocale）
 */

import { contextBridge, ipcRenderer } from 'electron';
import { ELECTRON_HOST_INFO, hostInfoForConversationListOwner } from '../src/host/types.js';

// 收集启动参数（由 main 在创建窗口前通过 additionalArguments 传入）
const getStartArg = (key: string): string | undefined => {
  const prefix = `--${key}=`;
  const arg = process.argv.find((a) => a.startsWith(prefix));
  return arg ? arg.slice(prefix.length) : undefined;
};

const workspacePath = getStartArg('workspace') || '';
const vscodeLocale = getStartArg('locale') || 'en';
const systemLocale = getStartArg('systemLocale') || 'en';
const uiLanguage = getStartArg('uiLanguage') || 'auto';
const uiFontSize = getStartArg('uiFontSize') || 'medium';
// thinking 动画风格：这里**不补字面量兜底**——默认值只在宿主 `SettingsStore` 一处，主进程建视图
// 时一定会带 `--uiThinkingAnimation=`（其兜底引 DEFAULT_UI_THINKING_ANIMATION）。参数缺失说明
// 宿主接线断了，让 webview 侧的 readInitialUiThinkingAnimation() 当场抛错，而不是按猜测值渲染
// （AGENTS.md 第 4 节铁律 1）。
const uiThinkingAnimation = getStartArg('uiThinkingAnimation');
const sessionId = getStartArg('session') || '';
// 后台预热的「新对话」视图：页面照常加载，但跳过启动初始化（不生成 session、
// 不申请主题/模型等），等被切到前台时由宿主发 activatePrewarmedView 触发。
// 详见 electron/ChatViewManager.ts 的 spareKey。
const prewarm = getStartArg('prewarm') === '1';
// 对话列表渲染方：悬浮窗（原生侧栏隐藏）为 webview，完整模式（原生侧栏）为 host
const conversationListOwner = getStartArg('conversationListOwner') === 'webview' ? 'webview' : 'host';
// 首帧主题：由主进程按当前 nativeTheme 注入，webview 在 React 渲染前就选对背景色，
// 避免浅色主题下先闪一帧深色 loading（后续主题变化仍走 setTheme 消息）。
const initialTheme = getStartArg('theme') === 'light' ? 'light' : 'dark';
// Shiki 语法高亮按需加载：上次使用过的语言列表（逗号分隔），webview 启动后后台预热
const highlightLanguages = (getStartArg('highlightLanguages') || '')
  .split(',')
  .map((s) => s.trim())
  .filter((s) => s.length > 0);

// 暴露给 webview 的 API
contextBridge.exposeInMainWorld('electronAPI', {
  /** webview -> main：发送消息（与 VS Code acquireVsCodeApi().postMessage 形状一致） */
  postMessage: (message: unknown): void => {
    ipcRenderer.send('webview-message', message);
  },
  /** main -> webview：注册接收回调 */
  onMessage: (callback: (message: unknown) => void): void => {
    ipcRenderer.on('webview-message', (_event, message) => callback(message));
  },
  /** 获取当前工作区路径（用于 webview 启动时展示） */
  getWorkspacePath: (): string => workspacePath,
  /** 获取当前会话 ID（由侧栏点击传入，用于加载指定对话） */
  getSessionId: (): string => sessionId,
});

// 注入与 VS Code 扩展一致的全局变量（webviewEnv.ts / i18n 依赖）
contextBridge.exposeInMainWorld('__hasWorkspace', workspacePath.length > 0);
contextBridge.exposeInMainWorld('__vscodeLocale', vscodeLocale);
contextBridge.exposeInMainWorld('__systemLocale', systemLocale);
contextBridge.exposeInMainWorld('__uiLocale', uiLanguage);
contextBridge.exposeInMainWorld('__uiFontSize', uiFontSize);
// 未带启动参数时刻意暴露 undefined：webview 读它会抛「宿主未注入」，不静默用默认值
contextBridge.exposeInMainWorld('__uiThinkingAnimation', uiThinkingAnimation);
contextBridge.exposeInMainWorld('__highlightLanguages', highlightLanguages);
// 首帧主题（'dark' | 'light'）：供 webview 在 React 渲染前选对兜底背景色
contextBridge.exposeInMainWorld('__initialTheme', initialTheme);
// 空状态背景图的第一张；webview 只取它所在目录，再拼候选文件名（见 placeholderLogo.ts）
contextBridge.exposeInMainWorld('logoUri', './logo1.png');
contextBridge.exposeInMainWorld('__sessionId', sessionId);
// 是否为后台预热视图（见 ChatViewManager.spareKey）：webview 据此跳过启动初始化
contextBridge.exposeInMainWorld('__prewarm', prewarm);
// 宿主能力声明：多视图（每会话一个 webview），支持关闭 webview，打开会话走 openConversation。
// 完整模式下对话列表 / 新建对话由原生侧栏接管；悬浮窗模式下侧栏被隐藏，列表移到 webview 顶栏、
// 新建入口也在顶栏（运行期切换由 setConversationListOwner 消息补齐）。
// 视图模式不随悬浮窗变化，始终是 multi：切换会话照旧复用 / 另开视图，不原地重载。
contextBridge.exposeInMainWorld(
  '__hostInfo',
  hostInfoForConversationListOwner(ELECTRON_HOST_INFO, conversationListOwner),
);

// main -> webview 消息桥接：ipcRenderer 事件转发为 window message 事件
// 注意：必须在页面脚本执行前注册，webview 挂载时立即监听 window message
ipcRenderer.on('webview-message', (_event, message) => {
  window.postMessage(message, '*');
});
