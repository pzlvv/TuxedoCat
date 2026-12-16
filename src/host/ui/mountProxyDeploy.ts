/**
 * src/host/ui/mountProxyDeploy.ts - Overlay 部署闸门（specs/051 FR-003 / FR-004 / FR-008）
 *
 * 两个入口（发消息 / 打开对话）共用同一份判据与同一套收尾：拦截 → 确认框 → 部署
 * （免密 / 凭据 / 手动命令三条通道）→ 重查能力 → 按原载荷继续。闸门状态机在
 * `src/host/mountProxyGate.ts`、安装编排在 `src/host/mountProxyInstall.ts`，这里只做
 * webview 消息与那两层的对接，以及「被拦动作怎么续」的收口。
 *
 * 宿主事实经 `MountProxyDeployDeps` 注入（窄端口）：日志、拒绝回执、受理回执，以及
 * 部署成功后继续打开对话的回调——本模块不认识 `WebviewMessageHandler`。
 */
import type { UIHost } from '../UIHost.js';
import type { SendMessagePayload, WebviewToHostMessage } from '../webviewMessages.js';
import { requestStorageCapabilities } from '../coreFacts.js';
// 编排与闸门都在 host 侧，webview 只渲染状态
import { MountProxyGate, type BlockedAction } from '../mountProxyGate.js';
import { auditLine, beginDeploy, deployWithCredential, type MountProxyTarget } from '../mountProxyInstall.js';
import { CORE_MOUNT_PROXY_DIR, CORE_MOUNT_PROXY_NAME } from '../../config/project.js';

/**
 * 一次用户消息提交的裁决（specs/059 FR-002）：三态互斥，分派点必须穷尽。
 *
 * - `send`：能力当下可用，或该会话不是 `isolated` 归属——受理。
 * - `needsDeploy`：`isolated` 归属且当下建不了视图、但装代理可能解决——弹确认框。
 * - `reject`：能力不可用且**不可部署**，说明入口本就不该渲染，属接线错误——
 *   带 Core 的 `reason` 拒绝，不静默放行（铁律 1「不过度 fallback」）。
 */
export type MountProxyVerdict =
  | { kind: 'send' }
  | { kind: 'needsDeploy' }
  | { kind: 'reject'; reason: string };

/** 拦下一次提交所需的三件事（载荷是按下发送时的快照，续跑时原样用） */
export interface BlockedSubmit {
  submitId: string;
  sessionId: string;
  payload: SendMessagePayload;
}

/** 宿主侧依赖（成员全必选） */
export interface MountProxyDeployDeps {
  host: UIHost;
  log: (...args: unknown[]) => void;
  /** 被拦提交的拒绝回执：按 submitId 作废那一次提交（reason 为空串表示用户取消） */
  rejectSubmit: (submitId: string, reason: string) => void;
  /**
   * 部署成功后受理被拦下的提交（specs/059 FR-004 / FR-005）：按 submitId 回
   * `userMessageAccepted`，webview 据此消费载体并按提交时快照上行 sendMessage。
   * 宿主不代发——否则同一次提交会重复上行，且 webview 的未决提交 / 输入区载体不结算。
   */
  acceptSubmit: (submitId: string, sessionId: string) => void;
  /** 部署成功后继续打开对话 */
  resumeLoadConversation: (sessionId: string) => Promise<void>;
}

/** 被拦下的待续动作归属的会话（能力重查按它路由到正确的 Core） */
function blockedSessionId(action: BlockedAction | null): string | undefined {
  if (!action) return undefined;
  return action.kind === 'message' ? action.payload.sessionId : action.sessionId;
}

export class MountProxyDeploy {
  private deps: MountProxyDeployDeps;
  private host: UIHost;

  /**
   * Overlay 部署闸门（specs/051 FR-003 / FR-004）。
   *
   * 懒建：只在第一次真的需要部署时构造（闸门要绑当前安装落点与目标主机）。
   * `null` 表示从未触发过部署。
   */
  private gate: MountProxyGate | null = null;

  /**
   * 本次部署的目标（拦截时解析，见 `blockSubmit` / `blockOpenConversation`）。
   *
   * 缓存而不是每次重解析：确认框显示的主机名与实际安装的机器必须是同一台。
   */
  private target: MountProxyTarget | null = null;

  constructor(deps: MountProxyDeployDeps) {
    this.deps = deps;
    this.host = deps.host;
  }

  private log(...args: unknown[]): void {
    this.deps.log(...args);
  }

  /**
   * 判据（specs/051 FR-003 / specs/059 FR-002），两个入口共用同一份实现。
   *
   * 两道条件缺一不可：
   * 1. 该会话的归属是 `isolated`——**关键的收窄**：消息不携带归属时若只看能力，
   *    就会把每个普通会话的首条消息也拦下，那就成了「不勾 Overlay 也要装代理」；
   * 2. `isolatedWorkView === false && deployable === true`——能力当下不可用，但装代理
   *    可能解决它。
   *
   * 「不可部署」不再抛错：specs/059 之后这条判据有两个消费点（提交裁决要回执、已受理
   * 消息的静默复核要丢弃并记日志），抛错会让后者把一次丢弃变成一条未处理异常。
   * 调用方按 `kind` 各自决定表现形式。
   */
  async verdict(
    sessionId: string,
    storage: 'workspace' | 'isolated',
  ): Promise<MountProxyVerdict> {
    // 归属取自**消息本身**，不读跨消息状态：`setConversationStorage` 与消息上行
    // 是两条独立上行，先后取决于渲染时序，用顺序推归属会让闸门时灵时不灵。
    //
    // 能力按**会话**问：这是「该会话所属 Core 能不能建 Overlay 视图」的判断。落到活动
    // 连接会把别的标签页的能力当成本会话的（本地 Core 恒不可用 → 远端会话被误拦 /
    // 误判接线错误），见 `specs/defects/prewarm-view-capability-query-hits-wrong-core.md`。
    const capabilities = await requestStorageCapabilities({ sessionId });
    if (storage !== 'isolated') return { kind: 'send' };
    if (capabilities.isolatedWorkView) return { kind: 'send' };
    if (!capabilities.deployable) {
      // 两个入口（发消息 / 打开对话）共用这条判据，措辞保持中性不点名入口
      return {
        kind: 'reject',
        reason:
          `会话 ${sessionId} 是 isolated 归属，但 Core 报「不可用且不可部署」（${capabilities.reason}）：`
          + '这是接线错误——入口不应渲染（specs/051 FR-002）',
      };
    }
    return { kind: 'needsDeploy' };
  }

  /**
   * 本次提交是否该被部署闸门拦下（布尔视图，供「打开对话」入口使用）。
   *
   * 打开对话没有提交回执可发，`reject` 在这里仍然是抛错——那是接线错误，宿主侧必须
   * 冒泡成一条明确日志（铁律 1）。
   */
  private async shouldBlock(
    sessionId: string,
    storage: 'workspace' | 'isolated',
  ): Promise<boolean> {
    const verdict = await this.verdict(sessionId, storage);
    if (verdict.kind === 'reject') throw new Error(verdict.reason);
    return verdict.kind === 'needsDeploy';
  }

  /**
   * 拦下一次提交并进入部署确认（FR-003 / FR-009），载荷快照原样留给 `continueBlockedAction`。
   *
   * 目标必须在**拦截时**就确定：确认框要显示目标主机名（四要素之一），而那时用户还
   * 没点「部署」。解析结果缓存在 `target` 上，后续确认 / 提交凭据复用同一
   * 个目标——中途重新解析会让「确认框显示 A 机、实际装到 B 机」。
   */
  async blockSubmit(blocked: BlockedSubmit): Promise<void> {
    const { submitId, sessionId, payload } = blocked;
    const target = await this.host.resolveMountProxyTarget(sessionId);
    if (!target) {
      // Core 说可部署、宿主却给不出目标：接线不一致，直接报错不静默降级（铁律 1）
      throw new Error(
        `会话 ${sessionId} 需要部署挂载代理，但宿主解析不出部署目标` +
          '（远端连接不可用，或会话工作区既非本地 Linux 也非 SSH）',
      );
    }
    this.target = target;
    const gate = this.ensureGate(target.host);
    // 载荷快照原样入闸（specs/059 FR-005）：部署成功后受理这次提交，webview 按它上行，
    // 不在受理时重新采集
    gate.block({ kind: 'message', submitId, payload });
    this.log(`[WebviewMessageHandler] 消息被部署闸门拦下（session=${sessionId}, host=${target.host ?? 'localhost'}）`);
  }

  /**
   * 取或建闸门。
   *
   * 确认框的目标主机名由调用方给（远端场景点名真实主机，FR-009「确认对话框必须点名
   * 主机名」）；本机为 `null`，界面按「不显示该行」处理。
   */
  private ensureGate(targetHost: string | null): MountProxyGate {
    if (this.gate) return this.gate;
    const gate = new MountProxyGate({
      installPath: CORE_MOUNT_PROXY_DIR + '/' + CORE_MOUNT_PROXY_NAME,
      targetHost,
      emit: (state) => this.host.broadcastToWebviews({ type: 'mountProxyDeployState', ...state }),
    });
    this.gate = gate;
    return gate;
  }

  /** 用户确认部署（FR-003 → FR-004 第 1 条：先试免密 `sudo -n`） */
  async confirmDeploy(): Promise<void> {
    const gate = this.gate;
    if (!gate) return;
    gate.confirmDeploy();
    const target = this.target;
    if (!target) {
      // 拦截时已解析并缓存；走到这里说明状态被清过（取消后又点了部署）——报错不猜
      gate.fail('部署目标已失效，请重新发送消息');
      return;
    }
    try {
      const outcome = await beginDeploy({ target });
      await this.applyDeployOutcome(gate, target, outcome);
    } catch (error) {
      gate.fail(error instanceof Error ? error.message : String(error));
    }
  }

  /** 用户提交一次凭据（FR-004 第 3 条：本方法任何日志都不引用 `msg.secret`） */
  async submitCredential(
    message: Extract<WebviewToHostMessage, { type: 'submitMountProxyCredential' }>,
  ): Promise<void> {
    // 本方法**不记录**消息内容（FR-004 第 3 条）。任何断言失败也不得把 secret 拼进错误。
    const gate = this.gate;
    if (!gate) return;
    const target = this.target;
    if (!target) {
      gate.fail('部署目标已失效，请重新发送消息');
      return;
    }
    gate.beginCredentialAttempt();
    try {
      const outcome = await deployWithCredential({ target }, message.method, message.secret);
      await this.applyDeployOutcome(gate, target, outcome);
    } catch (error) {
      // 异常文本可能含命令回显 → 经过一层剔除再进状态（防御性，与 install 层同口径）
      const detail = error instanceof Error ? error.message : String(error);
      gate.fail(detail.includes(message.secret) ? '认证失败' : detail);
    }
  }

  /** 把安装编排的结果翻成闸门状态（FR-004 / FR-008） */
  private async applyDeployOutcome(
    gate: MountProxyGate,
    target: MountProxyTarget,
    outcome: Awaited<ReturnType<typeof beginDeploy>>,
  ): Promise<void> {
    if (outcome.kind === 'installed') {
      // FR-012 审计行：主机名 / 落点 / sha256 / 安装者 uid。写进宿主日志，
      // 不含密码、不含代理内容的其它元数据。uid 取**目标机上**代理回显的真实安装者
      // （不是宿主进程 uid：远端部署时两者是不同账号，Windows 宿主更取不到）
      // ——`specs/defects/mount-proxy-audit-uid-from-host-process`。
      this.log(auditLine({
        targetHost: target.host,
        installPath: `${CORE_MOUNT_PROXY_DIR}/${CORE_MOUNT_PROXY_NAME}`,
        digest: outcome.digest,
        uid: outcome.installerUid,
      }));
      // FR-008：装完**不自己判 ready**，交给 Core 重查能力。按被拦消息的会话问：
      // 部署目标是该会话所属的 Core，重查的必须是同一台机器的能力。
      await this.finishDeployAndContinue(gate);
      return;
    }
    if (outcome.kind === 'needsCredential') {
      gate.requireCredential(outcome.manualCommand);
      return;
    }
    gate.fail(outcome.failure);
  }

  /**
   * 部署就位后的统一收尾（FR-008）：重查能力 → 成功则按原载荷继续，失败则回落闸门。
   *
   * 两条部署通道（免密 / 凭据、手动命令轮询）共用这一处，判据只有一份。重查本身也会失败
   * （Connection 已关、Core 应答出错）：那时**同时**要收两件事——闸门进失败态给用户看，
   * 以及给被拦的提交回一条拒绝回执，否则 webview 的未决提交永远挂起、输入区一直只读
   * （`specs/defects/submit-verdict-lost-on-gate-error.md`）。回执与闸门失败用同一份原因。
   */
  private async finishDeployAndContinue(gate: MountProxyGate): Promise<void> {
    let capabilities: Awaited<ReturnType<typeof requestStorageCapabilities>>;
    try {
      capabilities = await requestStorageCapabilities({
        sessionId: blockedSessionId(gate.peekBlocked()),
      });
    } catch (error) {
      const reason = error instanceof Error ? error.message : String(error);
      this.log(`[WebviewMessageHandler] 部署后重查能力失败：${reason}`);
      gate.fail(reason);
      this.rejectBlockedSubmit(gate, reason);
      return;
    }
    if (!capabilities.isolatedWorkView) {
      const reason = capabilities.reason.length > 0 ? capabilities.reason : '安装完成，但能力仍不可用';
      gate.fail(reason);
      this.rejectBlockedSubmit(gate, reason);
      return;
    }
    gate.succeed();
    await this.continueBlockedAction(gate.takeBlocked());
  }

  /**
   * 给闸门里被拦的**消息类**提交回一条拒绝回执。
   *
   * 只处理 `kind === 'message'`：打开对话的入口没有提交回执可发（`specs/059` 的边界节），
   * 闸门的失败态已经足够让它停在原位置。回执按 `submitId` 作废那一次提交，载体从未被
   * 消费，因此 webview 侧什么都不用回填。
   */
  private rejectBlockedSubmit(gate: MountProxyGate, reason: string): void {
    const blocked = gate.peekBlocked();
    if (blocked && blocked.kind === 'message') {
      this.deps.rejectSubmit(blocked.submitId, reason);
    }
  }

  /**
   * 部署成功后继续被拦下的动作（FR-008「用户不需要重发」）。
   *
   * 两个入口（发消息 / 打开对话）共用这一处：成功后要做什么由 `kind` 决定，两条部署通道
   * （免密与凭据、手动命令轮询）都走到这里。分开实现会让两条通道的行为各自漂移。
   *
   * 发消息入口回受理回执（specs/059 FR-004 / FR-005）：webview 消费载体（清输入框 /
   * 挂起项、结算会话 id 与归属、写列表与历史）后按 `pending.wire` 快照上行一次
   * `sendMessage`；宿主不代发，否则同一次提交会重复上行、webview 的未决提交也永不结算。
   */
  private async continueBlockedAction(action: BlockedAction | null): Promise<void> {
    if (!action) return;
    if (action.kind === 'message') {
      this.deps.acceptSubmit(action.submitId, action.payload.sessionId);
      return;
    }
    // 打开对话：继续走原加载流程。此时闸门会重查能力，必然已就绪（FR-002）
    await this.deps.resumeLoadConversation(action.sessionId);
  }

  /**
   * 用户选择「显示命令自己执行」（FR-004 第 2 条的零密码通道）。
   *
   * 只把命令推给界面、然后轮询落点是否就位：密码全程不经过宿主进程（AC-12），也天然
   * 兼容 `doas` / `pkexec` / 各种 sudo 时间戳策略。
   */
  async showManualCommand(): Promise<void> {
    const gate = this.gate;
    if (!gate) return;
    const target = this.target;
    if (!target) {
      gate.fail('部署目标已失效，请重新发送消息');
      return;
    }
    gate.showManualCommand(target.manualCommand());
    // 轮询就位：用户在终端跑完后，宿主自己发现并接着重发被拦消息（FR-008）
    const poll = async (): Promise<void> => {
      if (this.gate !== gate) return; // 期间被取消 / 换了一轮部署
      if (await target.isInstalled()) {
        // 与 applyDeployOutcome 同一收尾：重查能力 → 成功则继续、失败则闸门 + 拒绝回执
        await this.finishDeployAndContinue(gate);
        return;
      }
      // 每 2 秒看一眼；用户在别的终端里跑命令，宿主没有完成事件可订阅
      setTimeout(() => void poll(), 2_000);
    };
    void poll();
  }

  /**
   * 打开已有对话是否要先过部署闸门（specs/052 FR-001）。
   *
   * 与 `shouldBlock` 同一组判据（`isolated` + 不可用 + 可部署），只是归属来源
   * 不同：`sendMessage` 自带 `storage`，打开对话读宿主的 Core 投影。判据表达式仍只有
   * `shouldBlock` 一处——这里只补「非 Overlay 不查能力」这一层收窄。
   */
  async shouldBlockOpenConversation(sessionId: string): Promise<boolean> {
    const storage = this.host.sessionStorageOf(sessionId);
    // 非 Overlay 对话不查能力：既省一次往返，也保证普通对话的打开路径与改动前一致
    if (storage !== 'isolated') return false;
    return this.shouldBlock(sessionId, storage);
  }

  /**
   * 拦下「打开对话」并进入部署确认（specs/052 FR-001 / FR-002）。
   *
   * 目标在拦截时就解析：确认框要显示主机名，中途重新解析会出现「确认框显示 A 机、实际
   * 装到 B 机」（与既有入口同一理由）。
   */
  async blockOpenConversation(sessionId: string): Promise<void> {
    const target = await this.host.resolveMountProxyTarget(sessionId);
    if (!target) {
      // Core 说可部署、宿主却给不出目标：接线不一致，直接报错不静默降级（铁律 1）
      throw new Error(
        `会话 ${sessionId} 是 Overlay 对话且需要部署挂载代理，但宿主解析不出部署目标`
          + '（远端连接不可用，或会话工作区既非本地 Linux 也非 SSH）',
      );
    }
    this.target = target;
    const gate = this.ensureGate(target.host);
    gate.block({ kind: 'openConversation', sessionId });
    this.log(
      `[WebviewMessageHandler] 打开对话被部署闸门拦下（session=${sessionId}, `
        + `host=${target.host ?? 'localhost'}）`,
    );
  }

  /**
   * 用户取消部署（FR-003：本次提交整体作废）。
   *
   * 载体从未被消费（specs/059 FR-001）：输入框内容、勾选态、光标、列表与历史都还在
   * 发送前的样子，因此取消**什么都不需要写回**，只把这次提交按 `submitId` 回执作废。
   *
   * 「打开对话」入口没有提交标识可回执，只清闸门状态：界面停在原位置
   * （specs/052 FR-003「失败的打开动作无副作用」）。
   */
  async cancel(): Promise<void> {
    const gate = this.gate;
    if (!gate) return;
    const blocked = gate.peekBlocked();
    gate.cancel();
    this.gate = null;
    if (blocked && blocked.kind === 'message') {
      this.deps.rejectSubmit(blocked.submitId, '');
    }
  }
}
