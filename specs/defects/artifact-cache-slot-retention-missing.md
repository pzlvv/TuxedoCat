---
status: 已修
---

# 缺陷：产物缓存槽位只增不删，写满自托管 runner 的根盘并让 e2e-ssh 车道停摆

`all` 的 `e2e-ssh` 车道在自托管 runner 上用 `scripts/download-artifact-parallel.mjs` 取
`e2e-artifacts`，并按 `run-<runId>-<attempt>-<name>` 把产物落在
`runner.workspace/.e2e-artifacts-cache` 供同 run 的后三个 job 复用。槽位从不回收：整点定时的
`all` 每小时一轮，每轮往这块持久目录里多压一份约 76MB 的产物，直到把根盘写满。盘满之后那个
job 的 Worker 在 setup 阶段就崩在 `No space left on device`、从未向服务端上报完成，Listener
带着「job 仍在跑」的会话一直以 `status=Busy` 轮询 broker——此后任何 job 都领不到，整条 ssh
车道无限期排队。

## 现状

- run `49439147711`（#295，`workflow_dispatch` on `main`）的四个 `e2e-ssh` job 自
  2026-12-15T01:35:17Z 起停在 `queued`，`runner_name` 为空、`steps` 为空——从未被 runner 领走；
  同 run 的 `prepare` / `smoke` / `e2e-electron` / `e2e-ui` / `e2e-tui` 全绿。
- GitHub API 上 runner `ubuntu-e2e` 仍报 online 且 busy=false；机器上
  `systemctl status actions.runner.<owner>-<product-name>.ubuntu-e2e.service` 为 active (running)，
  `Runner.Listener` 进程活着、没有任何 `Runner.Worker` 子进程——孤立的 Busy 会话。
- `_diag/Runner_*.log` 里的 broker 轮询 URL 直接带着 `&status=Busy`：

  ```
  20:45:06Z ERR GitHubActionsService] GET request to
    https://broker.actions.githubusercontent.com/message?sessionId=...&status=Busy&...
    failed. HttpRequestException: Connection refused (127.0.0.1:7890)
  ```

- 机器现场：根文件系统 39G 用掉 37G（剩 172M，100%）。头号占用是
  `/home/ubuntu/actions-runner/_work/<product-name>/.e2e-artifacts-cache`——**9.3G、125 个
  `run-*` 槽位**（9.3G / 125 ≈ 76MB 一份），远超它在 as-built 设计里的用途（同 run 四个 job
  之间传递一份产物）。
- 磁盘写满后的连锁事故（前一晚的 run 现场）：
  - 12-14T11:16:23Z / 11:42:25Z 两个 job 直接崩在
    `System.IO.IOException: No space left on device : '/home/ubuntu/actions-runner/_diag/Worker_*.log'`；
  - 12-14T12:08:05Z 的 job 还带着警告
    `You are running out of disk space. ... Free space left: 27 MB`；
  - 12-14T12:08:11Z 起的那个 job 在 `Set up job` 写 `_diag/pages/*.log` 时崩掉、日志被截断、
    从未上报完成，撞满 18 分钟 job 上限后被强杀（annotation：`The job has exceeded the maximum
    execution time of 18m0s`）。Listener 在 11:45:59Z 也因同一个磁盘满崩过一次（被
    `Restart=always` 拉起后重连），此后一直卡在 Busy 会话。
  - 排队态不吃 `timeout-minutes`，所以 #295 的四个 job 会一直挂着而不是报错。
- 源码位置：`scripts/download-artifact-parallel.mjs`。开场只清了**暂存目录**——
  `pruneStale(stagingRoot)` 按 1 小时 TTL 删 `<cache>/.staging/job-*`；而
  `run-<runId>-<attempt>-<name>` 槽位只在同 run 命中时被读、从不被删，也没有任何容量或时长上限。
  脚本自己的注释已经写明这条不变量（「缓存目录是 runner 上的持久路径……不会让盘被慢慢吃满」），
  实现只覆盖了 `.staging` 一半。
- 触发条件与产物大小、并发、网络无关：只要同一台自托管 runner 持续跑多轮 `all`（每小时一次），
  槽位数就随轮数线性增长。125 个槽位约对应这台机器上的历史累计轮次。
- 以 `run-` 为前缀的旧口径槽位（`run-e2e-artifacts`）同样从不回收。

## 期望

- 缓存目录里的 `run-*` 槽位按 mtime 过期回收，与 `.staging` 的清理同口径：
  1. 开场（命中路径与下载路径都执行）删除 mtime 早于保留时限（2 小时）的 `run-*` 槽位；
  2. 保留时限内的槽位不删——同 run 的后三个 job、以及并发/相邻 run 正在用的槽位都靠它；
  3. 当前 run 的槽位（键为本次 `run-<runId>-<attempt>-<name>`）无论 mtime 多旧都不删，
     它正被本次 job 读取或刚刚写入；
  4. 清理只认 `run-*` 槽位：`.staging/` 由既有 TTL 清理负责，不受影响；
  5. 清理失败不阻断下载（拿不到 mtime / 删不掉就跳过），与 `pruneStale` 同一口径。
- 与现状的差异逐条：
  1. 新增 `run-*` 槽位的过期回收（现状为零回收）；
  2. 清理位点从「只在下载分支之前」扩到「命中分支也清」（两者都在开场）；
  3. 缓存驻留量有界：任一时刻留在盘上的槽位数只与保留时限内的 run 数成正比（按每小时一轮
     估算为个位数份、数百 MB 量级），不再随历史轮数线性增长。
- 不参与本次修复：`.staging` 的 TTL 清理行为、槽位键规则、复用判据、跨文件系统 rename 的
  同盘暂存口径。

## 不变量

- 槽位键仍含 run id + attempt：换 run（或同 run 重跑）不命中旧产物。
- 复用判据仍是「`dist` / `dist-electron` / `resources/core` 三个必备目录齐全」，不完整槽位不复用。
- 暂存目录仍建在 `ARTIFACT_CACHE_DIR` 之内（`rename` 同盘），`.staging/job-*` 仍在成功与失败
  两条路径上清干净，1 小时 TTL 的残骸清理不变。
- 缓存命中路径不触网（不下载、不列举 artifact）。
- 不设 `ARTIFACT_CACHE_DIR` 时行为不变：直接解压到 `ARTIFACT_DEST`，不经过 `rename` 与清理。

## 回归测试

- **RT-8**：开场清掉过期的 `run-*` 槽位，同时保留「保留时限内的别的 run 槽位」「当前 run 的
  槽位」「`.staging/job-*`」三样（落点：`src/test/artifactCache.test.ts` 的
  `artifactCache` / 用例「过期 run 槽位被回收，区间内的槽位与暂存目录不动」）。
- **RT-9**：当前 run 的槽位即使 mtime 已过期也仍被复用且不被删（守卫：回收不能误伤本次 job
  要读的那份）（落点：`src/test/artifactCache.test.ts` / 用例「当前 run 的过期槽位仍命中且不被回收」）。
- **RT-10**：下载路径（没有可用槽位、真落盘一份新槽位）同样回收过期槽位，且新槽位落在盘上
  （落点：`src/test/artifactCache.test.ts` / 用例「下载路径同样回收过期槽位并落下本次槽位」）。

## 验证记录

| 检查 | 命令 | 结果 | 备注 |
| --- | --- | --- | --- |
| 回归用例（修复前） | `npm run test:unit -- artifactCache` | 红 | 26 通过 / 2 失败：`FAIL 过期 run 槽位被回收`（RT-8，命中路径开场未清 `run-980001-1-e2e-artifacts`）、`FAIL 下载路径同样回收过期槽位`（RT-10，下载路径也未清 `run-980003-1-e2e-artifacts`）；RT-9 的三条守卫（当前 run 的过期槽位仍命中 / 不被回收 / 内容搬到 dest）修复前即为绿 |
| 既有回归（修复前） | `npm run test:unit -- artifactCache` | 绿 | 同一条命令里 RT-1～RT-7 的 26 条既有断言修复前全通过，红只落在新增的 RT-8 / RT-10 |
| 回归用例（修复后） | `npm run test:unit -- artifactCache` | 绿 | 28 通过 / 0 失败：RT-8 的「过期 run 槽位被回收」与 RT-10 的「下载路径同样回收过期槽位」转绿，RT-9 的三条守卫仍绿 |
| 既有回归（修复后） | `npm run test:unit -- artifactCache e2eCiLane docs-lint` | 绿 | artifactCache 28/0、e2eCiLane 45/0（含 RT-15 钉住 ssh job 仍走并行分片脚本）、docsLint 与 docsLintLocalOnlyPaths 全通过 |
| 类型与静态检查 | `npm run check-types` / `npm run lint` | 绿 | 两条命令退出码均为 0 |
| 全量单测 | `npm run test:unit` | 绿 | 151 通过 / 0 失败 / 2 跳过（`sidebarFiles`、`sidebarDocViewGit` 走环境前置 skip 分支）；首轮曾红在 `brandLiteral`——本文件开头两处 runner 服务名 / 工作区路径写进了品牌字面量，已按 `docs/hosts/product-identity.md` 的占位口径改掉 |
