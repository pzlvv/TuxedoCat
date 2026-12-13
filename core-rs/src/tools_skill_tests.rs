//! Skill 工具：frontmatter 校验与执行
//!
//! 夹具（`context` / `text` / `decode_hex` 等）在 `tools_tests.rs`，这里只装用例。

use super::tests::*;
use super::*;
use crate::test_support::Sandbox;
use serde_json::json;

#[test]
fn validate_input_rejects_disable_model_invocation() {
    let sandbox = Sandbox::new("tools-skill-disable-model");
    crate::skills::reset_registries();
    write_workspace_skill(
        &sandbox,
        "deploy",
        "description: Deploy
disable-model-invocation: true",
    );
    let cwd = sandbox.workspace.to_string_lossy().to_string();

    assert_eq!(
        validate_input("Skill", &json!({ "skill": "deploy" }), &cwd),
        Some(
            "Skill 'deploy' cannot be invoked by the model (disable-model-invocation: true)"
                .to_string()
        ),
        "模型侧调用被拒"
    );
    // 技能本身仍可解析：用户 `/name` 走注入路径，不经本函数
    assert!(crate::skills::find_skill("deploy", &cwd).is_some());

    crate::skills::reset_registries();
}

#[test]
fn run_skill_executes_disable_model_invocation_skill() {
    let sandbox = Sandbox::new("tools-skill-inject-disable-model");
    crate::skills::reset_registries();
    write_workspace_skill(
        &sandbox,
        "deploy",
        "description: Deploy
disable-model-invocation: true",
    );
    let ctx = context(&sandbox);

    // 执行层**不**看模型侧开关：用户 `/name` 的注入路径与模型调用共用本函数，
    // 限制只在校验入口生效（`inject_skill_tool_use` 不调 `validate_input`）。
    let outcome = execute("Skill", &json!({ "skill": "deploy" }), &ctx);
    assert!(!outcome.is_error(), "执行不应因模型侧开关失败");
    assert!(
        text(&outcome).contains("has been loaded"),
        "实际: {}",
        text(&outcome)
    );
    let injected = outcome.new_messages();
    assert_eq!(injected.len(), 1, "技能正文以 isMeta 消息注入");
    assert_eq!(injected[0]["isMeta"], json!(true));
    // `skillName` 标记：压缩时据此判断「这个技能的正文是否仍在保留区」。
    // 没有它就只能比对内容，而内容随文件改动立刻失效（`docs/features/compaction.md` FR-007）。
    assert_eq!(injected[0]["skillName"], json!("deploy"));

    crate::skills::reset_registries();
}

// ==================== md 修改登记（specs/030 FR-004） ====================

#[test]
fn write_and_edit_record_modified_md_docs() {
    let sandbox = Sandbox::new("tools-md-record");
    let ctx = context(&sandbox);
    let project = sandbox.workspace.to_string_lossy().to_string();
    let dir = crate::config::ensure_project_conversation_dir(&project).unwrap();
    let meta_path = dir.join("workspace.meta.json");

    // Write 新建 md / 覆盖既有 md 都登记
    assert!(!execute(
        "Write",
        &json!({ "file_path": "a.md", "content": "hello" }),
        &ctx
    )
    .is_error());
    sandbox.write_file("b.md", "old");
    sandbox.seed_read("s-tools", "b.md");
    assert!(!execute(
        "Write",
        &json!({ "file_path": "b.md", "content": "new" }),
        &ctx
    )
    .is_error());
    // Edit 修改 md 也登记
    assert!(!execute(
        "Edit",
        &json!({ "file_path": "a.md", "old_string": "hello", "new_string": "hi" }),
        &ctx
    )
    .is_error());
    // 非 md 不登记
    assert!(!execute(
        "Write",
        &json!({ "file_path": "c.txt", "content": "x" }),
        &ctx
    )
    .is_error());

    let meta: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&meta_path).unwrap()).unwrap();
    assert_eq!(
        meta["modifiedDocs"],
        serde_json::json!(["a.md", "b.md"]),
        "只登记 md 且按字典序稳定输出"
    );
    assert_eq!(meta["workspacePath"], json!(project));
}

// ==================== detach 闸门（specs/034-bash-detach-field） ====================
