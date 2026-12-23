# ADR-0024：L3 只产出 spec.md，评审通过后直接实施

- 状态：已采纳
- 日期：2026-12-23
- 规格：`specs/README.md`（工作流与生命周期）、[AGENTS.md 第 5 节](../../AGENTS.md#5-工作流)（四档入口）

## 背景（Context）

[ADR-0020](0020-spec-only-review-gate.md) 把 `plan.md` 与 `tasks.md` 定为 `/implement`
一轮内的过程产物：plan 落技术方案与宪章检查，tasks 落任务分解与勾选进度。

实际执行里这两份产物的成本高于收益：

- **plan 与 spec 高度重复**：技术方案实际由 spec 的「影响基线」「非目标」与既有架构规格约束，
  实施时本来就要按宪章四义务（分层与依赖 / 铁律 / Core parity / 文档同步）自查一遍，写成
  独立文件后没有第二个读者。
- **tasks 的勾选维护成本不成比例**：任务拆分在动手时随代码调整，spec 的 FR / AC 与追溯矩阵
  已经覆盖「要做什么、怎么验证」，再写一份 T 编号清单只是把同一批条目誊写一遍。

## 决策（Decision）

L3 改动规格的目录里**只有 `spec.md`**（加归档后的冻结档案），不再产出 `plan.md` 与 `tasks.md`：

- `/spec` 起草 `spec.md`、产出即停等人评审（唯一评审面不变，见 ADR-0020）。
- `/implement` 在 spec 评审通过后**直接实施**：宪章四义务作为实施前的自查留在 skill 里
  （不成文入盘）；触到 Core 行为时 `src/core/` 与 `core-rs/` 两侧同步改，触到契约 / 事件
  词汇表时同步事件表与对应 `docs/<topic>.md`。
- 进度由 spec 的 frontmatter status（`实施中` / `已收敛`）与提交表达；收敛的三分类结论
  （已满足 / 偏差 / 未做）仍写进 `spec.md` 的「收敛记录」，未做项留在记录里并向用户报卡点。
- 配套改动：`specs/_templates/` 只保留 `spec.md` 与 `defect-report.md`；`commit-msg` 闸门的
  L3 分支只查 `spec.md`；docsLint 的 specs 结构组不再校验 plan / tasks 两个文件。
- 既有 `specs/<NNN>-<slug>/` 目录里已存在的 `plan.md` / `tasks.md` 原样保留（归档件冻结，
  代码注释与归档链接仍指向它们），新 spec 不再产出。

## 替代方案（被否决）与后果（Consequences）

- **保留 plan.md / tasks.md 但改为可选**：双轨（有的写有的不写）没有判据可校验，docsLint
  只能放弃这两个文件的结构约束，等于留着两份没人负责的格式。
- **连历史 plan.md / tasks.md 一并删除**：违反归档冻结原则，且 `docs/archive/specs/` 与代码
  注释里已有的链接会悬空。
- **代价**：实施过程在仓库里只有 spec status 一档粒度，长任务中途看不出做到哪一步。缓解
  手段是收敛记录逐条对 AC、偏差当场闭环，以及提交粒度本身承担进度信息；真正需要外化
  进度时写进对话或提交，不新增版本化产物。
