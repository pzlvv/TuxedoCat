//! `prompt` 的单元测试：系统提示三层结构、AGENTS.md、上下文段、agent mode 解析。

use super::*;
use crate::test_support::Sandbox;
use crate::tools;
use serde_json::json;

fn sandbox(name: &str) -> Sandbox {
    let sandbox = Sandbox::new(name);
    crate::config::set_test_default_workspace(Some(
        sandbox.workspace.to_string_lossy().to_string(),
    ));
    sandbox
}

#[test]
fn system_prompt_has_principles_tools_and_environment() {
    let sandbox = sandbox("prompt-structure");
    let cwd = sandbox.workspace.to_string_lossy().to_string();
    let prompt =
        build_system_prompt(&cwd, &tools::definitions(), None).expect("PATH 已由 Sandbox 钉死");

    assert!(prompt.contains("## Core Principles"));
    assert!(prompt.contains("## Tool Usage"));
    assert!(prompt.contains("## Environment"));
    // 工具清单来自 tools::definitions()
    for tool in crate::tools::definitions() {
        let name = tool["name"].as_str().unwrap();
        assert!(prompt.contains(&format!("- **{name}**")), "缺少工具 {name}");
    }
    assert!(prompt.contains(&format!("- **Working Directory**: {cwd}")));
    // `{platform} ({osType} {osRelease})`
    assert!(prompt.contains(&format!("- **Operating System**: {} (", os_platform())));
    assert!(prompt.contains(os_type()));
    assert!(prompt.contains("- **Shell**: "));
    // 系统提示词不下发 git 信息（仓库 / 分支）
    assert!(!prompt.contains("- **Git Repository**"));
    // 环境段不包含 Permission Mode
    assert!(!prompt.contains("- **Permission Mode**:"));
    // 三段之间用空行分隔
    assert!(prompt.contains("\n\n## Tool Usage"));
}

#[test]
fn system_prompt_carries_tool_details_for_every_builtin_tool() {
    // `## Tool Usage` 之后必须紧跟
    // `## Tool Details`，并按 `getAllTools()` 的顺序逐工具渲染 `### <name>` + 详细用法。
    let sandbox = sandbox("prompt-tool-details");
    let cwd = sandbox.workspace.to_string_lossy().to_string();
    let prompt =
        build_system_prompt(&cwd, &tools::definitions(), None).expect("PATH 已由 Sandbox 钉死");

    assert!(
        prompt.contains("\n\n## Tool Details\n### Bash\n"),
        "got {prompt}"
    );
    let order = [
        "Bash",
        "Read",
        "Write",
        "Edit",
        "Grep",
        "Glob",
        "TodoWrite",
        "AskUserQuestion",
    ];
    let mut cursor = 0usize;
    for name in order {
        let needle = format!("### {name}\n");
        let index = prompt[cursor..]
            .find(&needle)
            .unwrap_or_else(|| panic!("缺少 {needle}"));
        cursor += index + needle.len();
    }
    // 逐字抽查带特殊字符（反引号 / 引号 / 井号 / 管道）的行，确认没有被转义或改写
    assert!(prompt.contains("**IMPORTANT**: Always use bash/POSIX syntax for commands"));
    assert!(prompt.contains("- Maximum file size for whole-file reads: 256.0 KB"));
    assert!(prompt.contains("- These limits apply even when `offset` and `limit` are provided"));
    assert!(prompt.contains("- `replace_all` (boolean, optional): Replace all occurrences"));
    assert!(prompt.contains(
        "- output_mode (optional): \"files_with_matches\" (default), \"content\", or \"count\""
    ));
    assert!(prompt.contains("- pattern (required): The glob pattern to match files against (e.g. \"**/*.js\", \"src/**/*.ts\")"));
    assert!(prompt.contains("1. **Complex multi-step tasks** - When a task requires 3 or more distinct steps or actions"));
    // Tool Details 是最后一个 `###` 段落之前的正文；尾部不能多出换行
    assert!(prompt.contains("When in doubt, use this tool."));
}

#[test]
fn system_prompt_skips_optional_sections_when_absent() {
    let sandbox = sandbox("prompt-optional");
    let cwd = sandbox.workspace.to_string_lossy().to_string();
    let prompt =
        build_system_prompt(&cwd, &tools::definitions(), None).expect("PATH 已由 Sandbox 钉死");
    assert!(!prompt.contains("AGENTS.md"));
    assert!(!prompt.contains("## Current File"));
    assert!(!prompt.contains("## Current Selection"));
}

#[test]
fn agents_md_is_inlined_into_the_system_prompt() {
    let sandbox = sandbox("prompt-agents-md");
    sandbox.write_file("AGENTS.md", "  项目约定：只用单引号  \n");
    let cwd = sandbox.workspace.to_string_lossy().to_string();
    let prompt =
        build_system_prompt(&cwd, &tools::definitions(), None).expect("PATH 已由 Sandbox 钉死");
    // 原样追加，不加标题
    assert!(prompt.contains("项目约定：只用单引号"));
    assert!(!prompt.contains("## Project Instructions"));
    assert!(!prompt.contains("  \n"), "首尾空白应被裁剪");
}

#[test]
fn agents_md_is_ignored_when_blank_or_missing() {
    let sandbox = sandbox("prompt-agents-blank");
    let cwd = sandbox.workspace.to_string_lossy().to_string();
    assert!(read_agents_md(&cwd).is_none(), "文件不存在");

    sandbox.write_file("AGENTS.md", "   \n\n");
    assert!(read_agents_md(&cwd).is_none(), "只有空白");

    // cwd 为空时直接返回 null，绝不回退到
    // 进程工作目录下的相对 `AGENTS.md`。
    assert!(read_agents_md("").is_none(), "空 cwd");
}

#[test]
fn agents_md_is_not_truncated() {
    // AGENTS.md 原样注入，不做长度截断
    let sandbox = sandbox("prompt-agents-huge");
    sandbox.write_file("AGENTS.md", &"x".repeat(40 * 1024));
    let cwd = sandbox.workspace.to_string_lossy().to_string();
    let content = read_agents_md(&cwd).expect("agents md");
    assert_eq!(content.len(), 40 * 1024);
}

#[test]
fn system_prompt_never_renders_file_context_sections() {
    // preset 只声明「工具说明 / 环境 / AGENTS.md」三个区块，
    // 文件上下文由用户消息的 `[Current File: ...]` 前缀投递（见 Query.ts）。
    // 因此 meta.json 里带 currentFile / selectedLines 时也不应多出系统提示段。
    let sandbox = sandbox("prompt-file-context");
    let cwd = sandbox.workspace.to_string_lossy().to_string();
    let prompt =
        build_system_prompt(&cwd, &tools::definitions(), None).expect("PATH 已由 Sandbox 钉死");
    assert!(!prompt.contains("## Current File"), "got {prompt}");
    assert!(!prompt.contains("## Current Selection"), "got {prompt}");
    assert!(!prompt.contains("src/a.ts"), "got {prompt}");
}

#[test]
fn system_prompt_always_contains_the_full_sections() {
    let sandbox = sandbox("prompt-full-sections");
    let cwd = sandbox.workspace.to_string_lossy().to_string();
    let all = tools::definitions();

    // 提示词组装只剩一种形态：核心原则 + 工具说明 + 环境（+ AGENTS.md），
    // 工具清单不按任何开关裁剪。
    let prompt = build_system_prompt(&cwd, &all, None).expect("PATH 已由 Sandbox 钉死");
    assert!(prompt.starts_with("You are a helpful software engineer assistant."));
    assert!(prompt.contains("## Core Principles"));
    assert!(prompt.contains("## Tool Usage"));
    assert!(prompt.contains("## Environment"));
}

#[test]
fn agent_mode_prefers_session_context_then_metadata_then_settings() {
    let sandbox = sandbox("prompt-agent-mode");
    sandbox.write_settings(json!({ "defaultAgentMode": "auto" }));

    assert_eq!(agent_mode_of(&json!({})), "auto");
    assert_eq!(agent_mode_of(&json!({ "agentMode": "manual" })), "manual");
    assert_eq!(
        agent_mode_of(&json!({ "agentMode": "manual", "context": { "agentMode": "risk" } })),
        "risk",
        "会话上下文优先于顶层字段"
    );
    // 非字符串一律回落到默认值
    assert_eq!(agent_mode_of(&json!({ "agentMode": 7 })), "auto");
}

#[test]
fn windows_release_parsing_matches_node_os_release() {
    // 英文 `ver` 输出
    assert_eq!(
        parse_windows_release("Version 10.0.26200.9457"),
        "10.0.26200"
    );
    // 本地化（中文）输出：不能依赖 "Version" 字样
    assert_eq!(parse_windows_release("版本 10.0.26200.9457"), "10.0.26200");
    // 只有三段时原样返回
    assert_eq!(parse_windows_release("Version 6.3.9600"), "6.3.9600");
    // 解析不出来时原样 trim 返回
    assert_eq!(parse_windows_release("  unknown  "), "unknown");
}

// ==================== 系统提示词静态部分对照表 ====================

mod system_prompt_parity_tests {
    use super::*;

    /// 行为对照表（数据见 core-rs/fixtures/）。
    ///
    /// 断言「Rust `core_prompt` / `tool_usage_section` == 本表」。
    const FIXTURE: &str = include_str!("../fixtures/systemPrompt.json");

    /// 找首个不同的 UTF-16 code unit，返回带上下文的可读信息（整段提示词太长，不能直接打印）。
    fn describe_difference(expected: &str, actual: &str) -> String {
        let expected_units: Vec<u16> = expected.encode_utf16().collect();
        let actual_units: Vec<u16> = actual.encode_utf16().collect();
        let limit = expected_units.len().min(actual_units.len());
        let index = (0..limit)
            .find(|&i| expected_units[i] != actual_units[i])
            .unwrap_or(limit);
        let start = index.saturating_sub(60);
        let end = (index + 60).min(limit);
        let expected_slice: String = String::from_utf16_lossy(&expected_units[start..end]);
        let actual_slice: String = String::from_utf16_lossy(&actual_units[start..end]);
        format!(
            "首个差异在 UTF-16 下标 {index}（期望 {} / 实际 {} 个 code unit）\n  期望: {expected_slice:?}\n  实际: {actual_slice:?}",
            expected_units.len(),
            actual_units.len(),
        )
    }

    #[test]
    fn system_prompt_static_text_matches_the_shared_table() {
        let fixture: Value = serde_json::from_str(FIXTURE).expect("对照表必须是合法 JSON");

        let expected_core = fixture
            .get("corePrompt")
            .and_then(Value::as_str)
            .expect("对照表缺少 corePrompt");
        assert_eq!(
            core_prompt(),
            expected_core,
            "核心身份提示词与对照表不一致：\n{}",
            describe_difference(expected_core, core_prompt())
        );

        let expected_tool_usage = fixture
            .get("toolUsage")
            .and_then(Value::as_str)
            .expect("对照表缺少 toolUsage");
        let actual_tool_usage = tool_usage_section(&crate::tools::definitions(), None);
        assert_eq!(
            actual_tool_usage,
            expected_tool_usage,
            "工具说明与对照表不一致：\n{}",
            describe_difference(expected_tool_usage, &actual_tool_usage)
        );

        // Master 子代理的 `## Communication` 前缀段
        let expected_communication = fixture
            .get("subAgentCommunicationSection")
            .and_then(Value::as_str)
            .expect("对照表缺少 subAgentCommunicationSection");
        let actual_communication = sub_agent_communication_section("__CREATOR__");
        assert_eq!(
            actual_communication,
            expected_communication,
            "子代理 Communication 前缀与对照表不一致：\n{}",
            describe_difference(expected_communication, &actual_communication)
        );

        // 对照表记录的工具顺序必须与 `tools::definitions()` 一致（顺序会影响提示词前缀）
        let expected_tools: Vec<String> = fixture
            .get("tools")
            .and_then(Value::as_array)
            .expect("对照表缺少 tools")
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        let actual_tools: Vec<String> = crate::tools::definitions()
            .iter()
            .filter_map(|tool| tool.get("name").and_then(Value::as_str).map(str::to_string))
            .collect();
        assert_eq!(actual_tools, expected_tools, "内置工具顺序与对照表不一致");
    }
}

/// `## Tool Details` 的 WebSearch / WebFetch 段跟随注入清单：两工具不在清单里
/// （联网搜索关闭）时对应段不出现在提示词，其余工具说明与 Tool Usage bullet 原样
/// （specs/defects/web-search-off-still-usable）。
#[test]
fn tool_usage_details_follow_the_injected_tool_list() {
    let full = crate::tools::definitions();
    let without_web: Vec<Value> = full
        .iter()
        .filter(|tool| {
            !matches!(
                tool.get("name").and_then(Value::as_str),
                Some("WebSearch") | Some("WebFetch")
            )
        })
        .cloned()
        .collect();

    let with = tool_usage_section(&full, None);
    let without = tool_usage_section(&without_web, None);

    assert!(
        with.contains("## WebSearch Tool"),
        "全量清单应含 WebSearch 段"
    );
    assert!(
        with.contains("## WebFetch Tool"),
        "全量清单应含 WebFetch 段"
    );
    assert!(
        !without.contains("## WebSearch Tool"),
        "剔除后不应再含 WebSearch 段"
    );
    assert!(
        !without.contains("## WebFetch Tool"),
        "剔除后不应再含 WebFetch 段"
    );
    // 其余工具说明与清单 bullet 不受影响
    assert!(
        without.contains("## Skill Tool") && without.contains("### Bash"),
        "其余工具说明应原样保留"
    );
    assert!(without.contains("**Bash**"), "其余工具 bullet 应原样保留");
    assert!(
        !without.contains("**WebSearch**"),
        "Tool Usage 清单 bullet 应同步消失"
    );
    assert!(
        with.contains("**WebSearch**"),
        "全量清单应有 WebSearch bullet"
    );
}

/// Agent 角色表列出全部合法角色（specs/020 FR-001）：提示词正文与
/// `tools::SUB_AGENT_ROLES` 同步——注册表加了角色而提示词漏改时在这里红。
/// Explorer 的角色说明点名的工具必须与白名单一致（`docs/features/todo-list.md` FR-005）：
/// 白名单加了工具而说明漏改时，模型会以为自己没有那个工具。
/// `Reply` 是生命周期设施（回投），不在角色说明里点名。
#[test]
fn explorer_role_description_matches_allowlist() {
    let allow = crate::tools::sub_agent_role_tools("Explorer").expect("Explorer 应有白名单");
    let line = TOOL_DETAILS_BEFORE_TRANSFER
        .lines()
        .find(|line| line.starts_with("- \"Explorer\":"))
        .expect("角色表缺少 Explorer 条目");
    for tool in allow {
        if *tool == "Reply" {
            continue;
        }
        assert!(line.contains(tool), "Explorer 角色说明缺少 {tool}: {line}");
    }
}

#[test]
fn agent_role_table_lists_all_registered_roles() {
    for role in crate::tools::SUB_AGENT_ROLES {
        assert!(
            TOOL_DETAILS_BEFORE_TRANSFER.contains(&format!("\"{role}\":").as_str()),
            "Agent 角色表缺少 {role} 条目"
        );
    }
}

/// RT-4（`specs/063` FR-003）：`Reply` 的提示词承诺与真实投递能力一致——回投创建者、
/// 本工作区与跨工作区的子代理都可投递；运行中的跨工作区子代理同样能经 `Reply` 收到
/// 追加消息（宿主 link 表路由）。核心原则与 `Agent` 工具说明两处都不得残留「收不到」
/// 的收窄句。
#[test]
fn reply_promise_matches_delivery_capability() {
    let usage = tool_usage_section(&tools::definitions(), None);
    assert!(
        core_prompt().contains("including sub-agents dispatched to another workspace"),
        "核心原则应声明可对运行中的跨工作区子代理追加消息"
    );
    assert!(
        usage.contains("including one dispatched to another workspace"),
        "Agent 工具说明应声明可对运行中的跨工作区子代理追加消息"
    );
    for (label, text) in [
        ("核心原则", core_prompt()),
        ("Agent 工具说明", usage.as_str()),
    ] {
        assert!(
            text.contains("targetSessionId"),
            "{label} 应给出追加投递的动作（targetSessionId 指向子代理会话 id）"
        );
        assert!(
            !text.contains("cannot receive"),
            "{label} 不得残留「子代理收不到追加消息」的收窄句"
        );
        assert!(
            !text.contains("dispatch prompt"),
            "{label} 不得残留「要求须在派发时写全」的可行动作"
        );
    }
    // `Reply` 工具说明覆盖追加投递（本地或跨工作区）
    assert!(
        usage.contains("additional instructions to a running sub-agent (local or cross-workspace)"),
        "Reply 工具说明应覆盖追加投递"
    );
    // specs/063 之前的旧承诺措辞不得残留
    assert!(
        !core_prompt().contains("When the sub-agent provides feedback"),
        "核心原则残留改造前的旧承诺措辞"
    );
    assert!(
        !usage.contains("If you have additional requests for the sub-agent"),
        "Agent 工具说明残留改造前的旧承诺措辞"
    );
}

// ==================== Transfer 简详双形态（specs/028 FR-006）====================

// ==================== RemoteBash 段与条件拼接（specs/068 FR-007）====================

/// `### RemoteBash` 段与工具清单同步：全量清单含该段且位于 Transfer 与 AskUserQuestion
/// 之间；去掉 RemoteBash 后段与 Tool Usage bullet 一起消失；去掉 Transfer + RemoteBash
/// 后两段都不出现（非 Electron 宿主的提示词形态）。
#[test]
fn remote_bash_details_follow_tool_presence() {
    let full = crate::tools::definitions();
    let full_usage = tool_usage_section(&full, None);
    let transfer = full_usage.find("### Transfer").expect("Transfer 段");
    let remote = full_usage.find("### RemoteBash").expect("RemoteBash 段");
    let ask = full_usage
        .find("### AskUserQuestion")
        .expect("AskUserQuestion 段");
    assert!(
        transfer < remote && remote < ask,
        "RemoteBash 段应位于 Transfer 与 AskUserQuestion 之间"
    );
    let section = &full_usage[remote..ask];
    assert!(section.contains("## RemoteBash Tool"));
    assert!(section.contains("`target`"));
    assert!(section.contains("another open workspace"));
    assert!(section.contains("restricted-mode gate does not apply"));
    assert!(
        section.contains("moved to the background") && section.contains("do not poll with sleep"),
        "应说明前台长命令可能自动转后台、完成后通知且不要轮询：{section}"
    );
    assert!(
        !section.contains("run_in_background"),
        "不列出 run_in_background 入参"
    );
    assert!(
        !section.contains("`restricted` (boolean"),
        "不列出 restricted 入参"
    );

    let without_remote: Vec<Value> = full
        .iter()
        .filter(|tool| tool.get("name").and_then(Value::as_str) != Some("RemoteBash"))
        .cloned()
        .collect();
    let without_remote_usage = tool_usage_section(&without_remote, None);
    assert!(!without_remote_usage.contains("### RemoteBash"));
    assert!(!without_remote_usage.contains("**RemoteBash**"));
    assert!(
        without_remote_usage.contains("### Transfer"),
        "Transfer 独立于 RemoteBash"
    );

    let without_both: Vec<Value> = full
        .iter()
        .filter(|tool| {
            !matches!(
                tool.get("name").and_then(Value::as_str),
                Some("Transfer") | Some("RemoteBash")
            )
        })
        .cloned()
        .collect();
    let without_both_usage = tool_usage_section(&without_both, None);
    assert!(!without_both_usage.contains("### Transfer"));
    assert!(!without_both_usage.contains("### RemoteBash"));
    assert!(!without_both_usage.contains("**Transfer**"));
    assert!(!without_both_usage.contains("**RemoteBash**"));
    assert!(without_both_usage.contains("### Agent"));
}

/// `### Transfer` 简述形态位于 `Reply` 与 `AskUserQuestion` 之间、不展开参数表，
/// 且**不含时机限制**（工具随能力位进入清单即可用，不要求先派发跨工作区子代理）；
/// `### Agent` 段定义 cross-workspace ToolAgent 术语（术语本身保留）。
#[test]
fn transfer_brief_details_position_and_agent_term() {
    let usage = tool_usage_section(&tools::definitions(), None);
    let reply = usage.find("### Reply").expect("Reply 段");
    let transfer = usage.find("### Transfer").expect("Transfer 段");
    let ask = usage
        .find("### AskUserQuestion")
        .expect("AskUserQuestion 段");
    assert!(
        reply < transfer && transfer < ask,
        "Transfer 段应位于 Reply 与 AskUserQuestion 之间"
    );
    let section = &usage[transfer..ask];
    assert!(
        section.contains("between the current workspace and another open workspace"),
        "简述应给出能力定位与对端范围：{section}"
    );
    assert!(
        section.contains("For anything inside a single workspace, use Bash (cp / mv)"),
        "简述应给出同工作区的替代路径：{section}"
    );
    assert!(
        !section.contains("ToolAgent"),
        "简述不得再声明「仅在跨工作子代理之后」这类时机前置条件：{section}"
    );
    assert!(
        !section.contains("sourcePath"),
        "简述段不应展开参数表：{section}"
    );
    assert!(
        usage.contains("**cross-workspace ToolAgent**"),
        "Agent 段应定义术语（供 reminder 引用）"
    );
}

/// 详细形态点名发起方身份；与 reminder 正文逐字同源（公共变量，不写第二份）。
#[test]
fn transfer_detailed_form_and_reminder_share_usage_lines() {
    let usage = tool_usage_section(&tools::definitions(), Some("HOST:/origin"));
    let transfer = usage.find("### Transfer").expect("Transfer 段");
    let ask = usage
        .find("### AskUserQuestion")
        .expect("AskUserQuestion 段");
    let section = &usage[transfer..ask];
    assert!(
        section.contains("creator workspace `HOST:/origin`"),
        "详细形态应点名发起方身份：{section}"
    );
    let lines = transfer_usage_lines("HOST:/origin");
    assert!(section.contains(&lines), "详细形态应含公共用法正文");

    let reminder = transfer_reminder("HOST:/target");
    assert!(reminder.starts_with("<Reminder>"));
    assert!(reminder.trim_end().ends_with("</Reminder>"));
    assert!(reminder.contains("\"HOST:/target\""));
    assert!(
        reminder.contains(&transfer_usage_lines("HOST:/target")),
        "reminder 正文应与详细形态同源"
    );
}

/// 措辞约束：简述 / 详细 / reminder 不出现 `Agent.target` 点记号与 `@` 记号。
#[test]
fn transfer_texts_avoid_invisible_notation() {
    let brief = tool_usage_section(&tools::definitions(), None);
    let transfer_at = brief.find("### Transfer").unwrap();
    let ask = brief.find("### AskUserQuestion").unwrap();
    let brief_section = &brief[transfer_at..ask];
    for text in [
        brief_section.to_string(),
        transfer_detailed_details("HOST:/o"),
        transfer_reminder("HOST:/t"),
    ] {
        assert!(
            !text.contains("Agent.target"),
            "不应出现 Agent.target 点记号：{text}"
        );
        assert!(!text.contains('@'), "不应出现 @ 记号：{text}");
    }
}

/// 本地子代理（无跨工作区对端）保持简述形态：提示词不含详细形态的点名句。
#[test]
fn local_sub_agent_prompt_keeps_brief_form() {
    let prompt = format!(
        "{}

{}",
        sub_agent_communication_section("s-1"),
        tool_usage_section(&tools::definitions(), None)
    );
    assert!(prompt.contains("### Transfer\n## Transfer Tool\n\nMoves files or directories (recursively) between the current workspace"));
    assert!(!prompt.contains("creator workspace"));
}

/// 提示词里不再有 `never use the Bash tool with` 式禁令（specs/044 FR-006）。
///
/// 代码里没有任何拦截，写成禁令只会让模型在需要管道组合时无所适从——工具优先与
/// Bash `rg` / `fd` 是分工而非对立。
#[test]
fn tool_details_do_not_ban_bash_rg() {
    let details = tool_usage_section(&crate::tools::definitions(), None);
    assert!(
        !details.contains("never use the Bash tool with"),
        "提示词不应再有禁令式措辞"
    );
    // 分工的两侧都要写明：单个搜索用工具、需要组合时用 Bash
    assert!(
        details.contains("Prefer this tool for a single search"),
        "缺少工具优先措辞"
    );
    assert!(
        details.contains("use Bash `rg`"),
        "Grep 段缺少 Bash rg 的适用场景"
    );
    assert!(
        details.contains("use Bash `fd`"),
        "Glob 段缺少 Bash fd 的适用场景"
    );
}

/// 提示词写明「单个搜索优先用 `Grep` / `Glob` 工具，需要组合时才用 Bash 的 `rg` / `fd`」
/// （`docs/features/user-stories/tools.md` 的 US-77）。
///
/// 这条块必须出现在 Bash 段的 `rg` / `fd` 规则之前：先给工具，再给退路。
#[test]
fn tool_details_prefer_grep_and_glob_tools() {
    let details = tool_usage_section(&crate::tools::definitions(), None);
    assert!(
        details.contains("**Prefer the Grep and Glob tools**"),
        "缺少 Grep / Glob 工具优先块"
    );
    assert!(
        details.contains("`Grep` (file contents) or `Glob` (file names)"),
        "缺少 Grep / Glob 工具代替 Bash rg / fd 的规则"
    );
    assert!(
        details.contains("only when the result feeds another command"),
        "缺少需要组合时才用 Bash rg / fd 的例外"
    );
    let tools_at = details
        .find("**Prefer the Grep and Glob tools**")
        .unwrap_or(0);
    let ripgrep_at = details.find("**Prefer ripgrep and fd**").unwrap_or(0);
    assert!(
        tools_at < ripgrep_at,
        "工具优先块应写在 Bash rg / fd 规则之前"
    );
}

/// 提示词只写使用规则，不写实现事实（specs/044 AC-18）。
#[test]
fn tool_details_describe_rules_not_mechanism() {
    let details = tool_usage_section(&crate::tools::definitions(), None);
    for banned in [
        "ship with",
        "bundled",
        "first on this shell",
        "this shell's PATH",
    ] {
        assert!(
            !details.contains(banned),
            "提示词不应出现实现细节「{banned}」"
        );
    }
    // 正例：规则本身在
    assert!(
        details.contains("**Prefer ripgrep and fd**"),
        "缺少内置工具优先规则"
    );
    assert!(
        details.contains("use `rg` instead of `grep`"),
        "缺少 rg 代替 grep 的规则"
    );
    assert!(
        details.contains("`fd` instead of `find`"),
        "缺少 fd 代替 find 的规则"
    );
}

/// 提示词写明「优先用 `Read` 代替 `cat` / `sed` 看文件内容」
/// （`docs/features/user-stories/tools.md` 的 US-78）。
///
/// 闸门只拦「`cd` + `sed` 读文件」，`cat` 是只读命令、还有 `cat > f <<EOF` 这类写形态，
/// 不放进闸门；看内容的入口靠这条提示词规则。
#[test]
fn tool_details_prefer_read_over_cat_and_sed() {
    let details = tool_usage_section(&crate::tools::definitions(), None);
    assert!(
        details.contains("**Prefer the Read tool**"),
        "缺少 Read 优先规则"
    );
    assert!(
        details.contains("use `Read` instead of `cat` / `sed`"),
        "缺少 cat / sed 改用 Read 的规则"
    );
    // 管道 / 重定向场景照常放行：规则只在「看内容」时成立
    assert!(
        details.contains("only when the content must flow into another command"),
        "缺少 cat / sed 仍适用的例外"
    );
}

/// `fd` 的三条易踩规则写进提示词（specs/044 FR-006）。
///
/// 三条都指向「看似正常的输出」：把搜索根当 pattern、pattern 里带路径分隔符、把空输出
/// 当成文件不存在。
#[test]
fn tool_details_warn_about_fd_silent_pitfalls() {
    let details = tool_usage_section(&crate::tools::definitions(), None);
    assert!(
        details.contains("The first argument is the pattern, not a path"),
        "缺少「第一个参数是 pattern 不是路径」的规则"
    );
    assert!(
        details.contains("`fd -e ts . src`, not `fd -e ts src`"),
        "缺少用占位 pattern 指定搜索根的示例"
    );
    assert!(
        details.contains("No `/` inside the pattern"),
        "缺少「pattern 不带 `/`」的规则"
    );
    assert!(
        details.contains("Empty output is not absence"),
        "缺少「空输出不等于文件不存在」的规则"
    );
    for ignored in ["`.gitignore`", "`-I`", "`-H`"] {
        assert!(
            details.contains(ignored),
            "空输出那条缺少忽略来源「{ignored}」"
        );
    }
}

// ==================== specs/072 FR-010 / FR-011：MCP instructions 注入 ====================

#[test]
fn mcp_instructions_injected_only_when_enabled() {
    let sandbox = sandbox("prompt-mcp-instructions");
    let cwd = sandbox.workspace.to_string_lossy().to_string();

    // 没有启用服务器：不出现该段
    let base = build_system_prompt(&cwd, &tools::definitions(), None).expect("prompt");
    assert!(!base.contains("MCP Server Instructions"));

    let instructions = vec![
        ("cu".to_string(), "RULE ONE".to_string()),
        ("empty".to_string(), "   ".to_string()),
        ("other".to_string(), "RULE TWO".to_string()),
    ];

    // 只有工具进入会话清单的服务器才拼入
    let session_tools = vec![
        json!({ "name": "mcp__cu__click", "description": "x" }),
        json!({ "name": "Read", "description": "y" }),
    ];
    let filtered = crate::mcp::instructions_for_tools(&instructions, &session_tools);
    assert_eq!(filtered, vec![("cu".to_string(), "RULE ONE".to_string())]);
    let prompt =
        build_system_prompt_with_mcp(&cwd, &session_tools, None, &filtered).expect("prompt");
    assert!(prompt.contains("## MCP Server Instructions: cu\nRULE ONE"));
    assert!(!prompt.contains("RULE TWO"), "未启用的服务器不应出现");
    assert!(!prompt.contains("MCP Server Instructions: empty"));

    // 多个启用服务器按启用顺序拼接，各自带服务器名
    let multi_tools = vec![
        json!({ "name": "mcp__cu__click", "description": "x" }),
        json!({ "name": "mcp__other__run", "description": "y" }),
    ];
    let multi = crate::mcp::instructions_for_tools(&instructions, &multi_tools);
    assert_eq!(multi.len(), 2);
    let prompt = build_system_prompt_with_mcp(&cwd, &multi_tools, None, &multi).expect("prompt");
    let cu_pos = prompt
        .find("## MCP Server Instructions: cu")
        .expect("cu section");
    let other_pos = prompt
        .find("## MCP Server Instructions: other")
        .expect("other section");
    assert!(cu_pos < other_pos, "按启用顺序拼接");
    assert!(prompt.contains("RULE ONE"));
    assert!(prompt.contains("RULE TWO"));

    // 会话停用后（工具清单里没有该服务器工具）该段不再出现
    let disabled_prompt =
        build_system_prompt_with_mcp(&cwd, &tools::definitions(), None, &[]).expect("prompt");
    assert!(!disabled_prompt.contains("MCP Server Instructions"));

    // 空 instructions 不占篇幅
    assert!(mcp_instructions_section(&[("empty".to_string(), "  ".to_string())]).is_empty());
}
