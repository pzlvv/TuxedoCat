/**
 * 消息区的布局常量：滚动容器内边距、滚动手势阈值、抖动判定带、折叠高度。
 * 由自动滚动 hook、消息组件与 MessagesView 三处共用，同一份数值只写一遍。
 */

/**
 * 消息滚动容器（.messages-container）的上内边距：py-4 = 16px。
 * 浏览器把 position:sticky 约束在容器的内容盒顶部，因此 sticky top 需要减去这个值，
 * 置顶消息才会贴在容器顶边（并覆盖顶部内边距），而不是低 16px 留出一条缝。
 */
export const MESSAGES_CONTAINER_PADDING_TOP = 16;

/** 滚动手势分隔阈值（docs/hosts/webview-ui.md 第 11 节）：相邻向下滚轮输入间隔不超过
 * 该值归入同一次手势（典型滚轮连滚 / 触摸板惯性事件间隔 20–80ms），停顿超过即视为
 * 新手势——「一次滚动超过可视高度 1/3 才显示跳到底部按钮」以单次手势为判定单元。 */
export const WHEEL_GESTURE_GAP_MS = 150;

/**
 * 滚动位移抖动带（px）：小于该值的 scrollTop 变化按布局 / 亚像素取整抖动处理，不算用户
 * 滚动。用来把「用户真的向上滚了」与「内容收缩后浏览器把 scrollTop 夹回底部」分开——
 * 后者落点距离为 0，前者至少留下 1px 量级的可见位移
 * （specs/defects/tiny-up-scroll-yanked-back-to-bottom.md）。
 */
export const SCROLL_JITTER_PX = 0.5;

/** 用户消息折叠后的最大高度：原 180px 的 40% */
export const USER_MESSAGE_COLLAPSED_HEIGHT = 72;
/** 折叠渐隐遮罩高度：随折叠高度同比缩小（原 50px 的 40%） */
export const USER_MESSAGE_FADE_HEIGHT = 20;

/**
 * thinking 展开后内容区的最大高度（px）：约等于 3 个 Bash 输出框的高度量级。
 *
 * 只是量级参考，与 `Bash.tsx` 的 `OUTPUT_BOX_HEIGHT` 不联动——两者是各自独立的高度
 * 事实，改一边不需要动另一边。取值理由：思考过程长度不可控，不限高时单条 thinking
 * 就能把整段对话推出视口；限在这个量级既能看到成段的思路，又不至于喧宾夺主
 * （`docs/features/user-stories/dialog-core.md` 的 US-4）。
 */
export const THINKING_CONTENT_MAX_HEIGHT = 345;
