# ADR-0023：thinking 帧动画恒播，不跟随 prefers-reduced-motion

- 状态：已采纳
- 日期：2026-11-30
- 规格：[docs/hosts/webview-ui.md 第 11 节](../hosts/webview-ui.md#11-消息区视图行为)「thinking 进行指示」行

## 背景（Context）

thinking 帧动画（`.thinking-frames`）上线时带了无障碍常规口径：`@media
(prefers-reduced-motion: reduce)` 下 `animation: none`，停在第 0 帧。

实际环境里这条规则误伤面很大：Chromium 把 Windows 的「动画效果」（SPI_GETCLIENTAREAANIMATION）
直接映射为 `prefers-reduced-motion`，而 VM / RDP 会话默认关这项设置——大量用户在这种环境
里开发，看到的 thinking 指示永远是一张静止的第 0 帧，表现为「动画坏了」。实测一台默认配置
的 Windows VM 该值为 false，指示确实不动。

## 决策（Decision）

thinking 帧动画**恒播**：删掉 `.thinking-frames` 的 `prefers-reduced-motion` 分支，
OS 减动效设置不再改变这个指示的画法。理由：

- 指示的状态语义不靠动效传达——`role="img"` + `aria-label` 已说明「正在进行」，动效是装饰；
- 动效本身是小幅 `background-position` 位移（200×33px 内的 sprite 换帧），不属大面积视差 /
  漂移类易致眩晕动效；
- 误伤（VM 用户看到静止帧）的实际发生率远高于真实需要减动效的场景。

静态守卫反向钉住这条决策：`src/test/thinkingFrames.test.ts` 断言 CSS 里**不得**再出现
`.thinking-frames` 的 reduced-motion 分支。

## 替代方案（被否决）与后果（Consequences）

- **继续跟随 prefers-reduced-motion**：无障碍默认值正确，但 Windows VM / RDP 这个大环境类
  默认关动画，产品在这些环境里看起来是坏的；「系统关动画」与「用户要求网页减动效」在
  Chromium 的映射里无法区分，没有更细的判据可用。
- **加一个设置项（如「减动效时仍播放」）**：可以覆盖两端，但为这一个指示加宿主事实 /
  注入点 / 面板项不成比例；若日后有真实诉求再按 L3 走设置项，届时本决策被取代。
- **JS 探测 matchMedia 后改样式**：绕开 CSS 的 media query 判定，形成「同一行为两个写入点」，
  与样式表规则打架，违反铁律。
- **代价**：系统里明确要求减少动态效果的用户（前庭敏感等）会在 thinking 指示上看到持续运动。
  缓解依据是该动效面积小、无视差，且状态信息不依赖它传达；其他大面积动效（若有）仍应跟随
  reduced-motion，本决策只覆盖 thinking 帧动画这一处。
