//! `config` 的单元测试：配置目录、项目清单 workspace.meta.json、工作目录表、provider 解析。

use super::*;

// 快照的全局兜底限值（Host 侧 `FALLBACK_MODEL_PARAMS` 的同值）：Core 侧不再持有注册表，
// 未显式配置模型限值时一律走这里。
const DEFAULT_MAX_TOKENS: u32 = 128 * 1024;
const DEFAULT_THINKING_BUDGET: u32 = 192 * 1024;
use crate::test_support::Sandbox;
use serde_json::json;

#[test]
fn encode_uri_component_keeps_unreserved_and_escapes_rest() {
    assert_eq!(encode_uri_component("abcXYZ019"), "abcXYZ019");
    assert_eq!(encode_uri_component("-_.!~*'()"), "-_.!~*'()");
    assert_eq!(encode_uri_component(r"D:\git\demo"), "D%3A%5Cgit%5Cdemo");
    assert_eq!(encode_uri_component("a b"), "a%20b");
    assert_eq!(encode_uri_component("中文"), "%E4%B8%AD%E6%96%87");
}

#[test]
fn decode_project_dir_name_round_trips_percent_encoding() {
    assert_eq!(
        decode_project_dir_name("D%3A%5Cgit%5Cdemo").as_deref(),
        Some(r"D:\git\demo")
    );
    assert_eq!(
        decode_project_dir_name("%E4%B8%AD%E6%96%87").as_deref(),
        Some("中文")
    );
    assert_eq!(decode_project_dir_name("a%20b").as_deref(), Some("a b"));
    // 非法转义（`decodeURIComponent` 会抛错）：返回 None
    assert_eq!(decode_project_dir_name("bad%ZZ"), None);
    assert_eq!(decode_project_dir_name("trunc%2"), None);
}

#[test]
fn ensure_project_conversation_dir_writes_meta_once_and_backfills() {
    // Core 自己写项目清单
    // `workspace.meta.json`（每个目录一次，`ensuredProjectDirs` 缓存），宿主不参与写盘；
    // `ensureConfigDirs` 还会为已存在的目录补写一次。
    // 注：`Sandbox::new` 内部已持有 `serial()` 锁，这里不能再取（不可重入）。
    let sandbox = Sandbox::new("config-dir-ready");
    let project = sandbox.workspace.to_string_lossy().to_string();

    // 同一目录 ensure 两次，清单只写一次且内容正确
    let dir = ensure_project_conversation_dir(&project).unwrap();
    let again = ensure_project_conversation_dir(&project).unwrap();
    assert_eq!(dir, again);
    let meta_path = dir.join("workspace.meta.json");
    let meta: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&meta_path).unwrap()).unwrap();
    assert_eq!(meta["workspacePath"], project);
    assert!(!dir.join("settings.json").exists());

    // 目录名可反解成原始项目路径（项目清单的记录口径）
    let dir_name = dir.file_name().unwrap().to_string_lossy().to_string();
    assert_eq!(
        decode_project_dir_name(&dir_name).as_deref(),
        Some(project.as_str())
    );

    // 模拟「目录是旧版本留下的」：清掉缓存与清单后 backfill 应补写
    std::fs::remove_file(&meta_path).unwrap();
    *ANNOUNCED_PROJECT_DIRS.lock().unwrap() = None;
    ensure_config_dirs().unwrap();
    assert!(meta_path.exists(), "backfill 未补写项目清单");

    *ANNOUNCED_PROJECT_DIRS.lock().unwrap() = None;
}

#[test]
fn host_environment_round_trips() {
    let sandbox = Sandbox::new("config-host-env");
    let env = host_environment().expect("host env");
    assert_eq!(env.config_dir_name, sandbox.config_dir_name);
    assert!(!env.log_to_console);
    assert!(extension_path().is_ok());
}

#[test]
fn config_home_and_conversations_root_live_under_home() {
    let sandbox = Sandbox::new("config-home");
    assert_eq!(
        config_home().unwrap(),
        sandbox.home.join(&sandbox.config_dir_name)
    );
    assert_eq!(
        conversations_root().unwrap(),
        sandbox
            .home
            .join(&sandbox.config_dir_name)
            .join("conversations")
    );
    ensure_config_dirs().unwrap();
    assert!(conversations_root().unwrap().is_dir());
}

#[test]
fn project_conversation_dir_encodes_the_path() {
    let _sandbox = Sandbox::new("config-project-dir");
    let dir = project_conversation_dir(r"D:\repo\demo").unwrap();
    assert_eq!(dir.file_name().unwrap(), "D%3A%5Crepo%5Cdemo");
    assert!(dir.starts_with(conversations_root().unwrap()));
    let created = ensure_project_conversation_dir(r"D:\repo\demo").unwrap();
    assert!(created.is_dir());
}

#[cfg(windows)]
#[test]
fn project_conversation_dir_merges_separator_variants() {
    let _sandbox = Sandbox::new("config-project-dir-separators");
    // Windows 下同一目录的 \ 与 / 写法解析到同一份对话数据，不再裂成两个空间
    let backslash = project_conversation_dir(r"D:\parity-merge\demo").unwrap();
    std::fs::create_dir_all(&backslash).unwrap();
    let forward = project_conversation_dir("D:/parity-merge/demo").unwrap();
    assert_eq!(forward, backslash, "两种分隔符写法应解析到同一目录");
    assert_eq!(
        project_conversation_dir(r"D:\parity-merge\demo").unwrap(),
        backslash
    );
}

#[test]
fn project_conversation_dir_hashes_overlong_names() {
    let _sandbox = Sandbox::new("config-project-long");
    let long = format!("D:\\{}\\verylongsegment", "x".repeat(300));
    let dir = project_conversation_dir(&long).unwrap();
    let name = dir.file_name().unwrap().to_string_lossy().to_string();
    assert!(name.len() <= 255, "name too long: {}", name.len());
    // `<sha256 前 16 位 hex>_<末级目录编码前 32 字符>`
    let (hash, tail) = name.split_once('_').unwrap();
    assert_eq!(hash.len(), 16);
    assert!(hash.chars().all(|ch| ch.is_ascii_hexdigit()));
    assert_eq!(tail, "verylongsegment");
    // 同一路径稳定，不同路径不碰撞
    assert_eq!(project_conversation_dir(&long).unwrap(), dir);
    assert_ne!(project_conversation_dir(&format!("{long}2")).unwrap(), dir);
}

#[test]
fn project_root_requires_a_registered_session_workspace() {
    let sandbox = Sandbox::new("config-workspace");
    assert!(project_root("s1").is_err(), "no workspace configured yet");

    let workspace = sandbox.workspace.to_string_lossy().to_string();
    set_session_workspace("s1", Some(workspace.clone()));
    assert_eq!(project_root("s1").unwrap(), workspace);
    // 未登记会话不回退到任何全局目录
    assert!(project_root("s2").is_err());

    set_session_workspace("s1", None);
    assert!(session_workspace("s1").is_none());
    assert!(project_root("s1").is_err());
}

#[test]
fn test_default_workspace_is_a_fixture_fallback_only() {
    let sandbox = Sandbox::new("config-workspace-fixture");
    let workspace = sandbox.workspace.to_string_lossy().to_string();

    set_test_default_workspace(Some(workspace.clone()));
    assert_eq!(project_root("s1").unwrap(), workspace);

    // 显式登记优先于夹具默认
    set_session_workspace("s1", Some("D:/other".to_string()));
    assert_eq!(project_root("s1").unwrap(), "D:/other");
    // 其它会话仍取夹具默认
    assert_eq!(project_root("s2").unwrap(), workspace);

    // 清除登记后回到夹具默认
    set_session_workspace("s1", None);
    assert_eq!(project_root("s1").unwrap(), workspace);

    set_test_default_workspace(None);
    assert!(project_root("s1").is_err());
}

#[test]
fn empty_workspace_values_are_treated_as_absent() {
    let sandbox = Sandbox::new("config-workspace-empty");
    let workspace = sandbox.workspace.to_string_lossy().to_string();
    set_test_default_workspace(Some(String::new()));
    assert!(project_root("s1").is_err());

    set_session_workspace("s1", Some(workspace));
    assert!(session_workspace("s1").is_some());
    // 空串等价于清除登记；先清夹具默认才能观察到「无值」
    set_session_workspace("s1", Some(String::new()));
    set_test_default_workspace(None);
    assert!(session_workspace("s1").is_none());
    assert!(project_root("s1").is_err());
}

#[test]
fn normalize_workspace_trims_trailing_separators() {
    assert_eq!(normalize_workspace(r"D:\repo\"), r"D:\repo");
    assert_eq!(normalize_workspace("D:/repo//"), "D:/repo");
    assert_eq!(normalize_workspace("D:/repo"), "D:/repo");
    // 只有分隔符时保持原样，避免归一化成空串
    assert_eq!(normalize_workspace("   "), "   ");
    assert_eq!(normalize_workspace(""), "");
}

fn provider_settings() -> Value {
    json!({
        "llm": {
            "maxTokens": 2048,
            "activeProvider": "main",
            "providers": {
                "main": {
                    "baseURL": "https://api.example.com/v1/",
                    "apiKey": "sk-main",
                    "defaultModel": "model-a",
                    "modelConfigs": {
                        "model-a": { "apiType": "Anthropic", "output": 1024 }
                    }
                },
                "backup": {
                    "baseURL": "https://backup.example.com",
                    "apiKey": "sk-backup",
                    "models": ["model-b"]
                }
            }
        }
    })
}

#[test]
fn resolve_provider_uses_active_provider_and_model_config() {
    let sandbox = Sandbox::new("config-provider-active");
    sandbox.write_settings(provider_settings());
    let provider = resolve_provider(None, None).unwrap();
    assert_eq!(provider.base_url, "https://api.example.com/v1");
    assert_eq!(provider.api_key, "sk-main");
    assert_eq!(provider.model, "model-a");
    assert_eq!(provider.api_type, "Anthropic");
    assert_eq!(provider.max_tokens, 1024);
    assert_eq!(provider.thinking_budget_tokens, DEFAULT_THINKING_BUDGET);
    assert_eq!(provider.thinking_effort, "high");
    assert!(provider.web_search);
}

#[test]
fn resolve_provider_honours_overrides_and_falls_back_to_models_list() {
    let sandbox = Sandbox::new("config-provider-override");
    sandbox.write_settings(provider_settings());

    let provider = resolve_provider(Some("backup"), Some("model-b")).unwrap();
    assert_eq!(provider.base_url, "https://backup.example.com");
    assert_eq!(provider.model, "model-b");
    // 没有 modelConfigs → apiType 默认 OpenAI，maxTokens 取 llm.maxTokens
    assert_eq!(provider.api_type, "OpenAI");
    assert_eq!(provider.max_tokens, 2048);

    // model_override 是空白时回落到 provider 的 models[0]
    let provider = resolve_provider(Some("backup"), Some("   ")).unwrap();
    assert_eq!(provider.model, "model-b");

    // JS 空白口径（对齐 `modelRef.ts` 的 `model.trim()`）：U+FEFF 视为空白 → 回落；
    // U+0085 不视为空白 → 原样作为模型名。
    let provider = resolve_provider(Some("backup"), Some("\u{FEFF}")).unwrap();
    assert_eq!(provider.model, "model-b");
    let provider = resolve_provider(Some("backup"), Some("\u{0085}")).unwrap();
    assert_eq!(provider.model, "\u{0085}");

    // provider_override 是空串时回落 activeProvider
    let provider = resolve_provider(Some(""), None).unwrap();
    assert_eq!(provider.model, "model-a");
}

#[test]
fn resolve_provider_carries_the_multimodal_flag() {
    // 显式关闭：modelConfigs.multimodal = false 透传到 ProviderConfig
    // （specs/012-multimodal-model-filter）
    // 两个沙箱各自独立作用域：Sandbox 持有串行锁，遮蔽写法会在第二个
    // Sandbox::new 里对同一把非重入锁二次加锁，同线程死锁。
    {
        let sandbox = Sandbox::new("config-provider-multimodal-off");
        let mut settings = provider_settings();
        settings["llm"]["providers"]["main"]["modelConfigs"]["model-a"]["multimodal"] =
            json!(false);
        sandbox.write_settings(settings);
        let provider = resolve_provider(None, None).unwrap();
        assert!(!provider.multimodal);
    }

    // 未配置：默认开启（model-b 无 modelConfigs，走兜底）
    {
        let sandbox = Sandbox::new("config-provider-multimodal-default");
        sandbox.write_settings(provider_settings());
        let provider = resolve_provider(Some("backup"), Some("model-b")).unwrap();
        assert!(provider.multimodal);
    }
}

#[test]
fn resolve_provider_reports_missing_configuration() {
    let sandbox = Sandbox::new("config-provider-missing");
    // 「没有可用 provider」与「provider 没有 apiKey」落到同一条文案：
    // `getConfig` 在没有有效 activeProvider 时回退到空 apiKey 的兜底配置，
    // 最终抛的都是「API Key 未配置」（逐字对齐 `llm/config.ts`）。
    let api_key_message = format!(
        "API Key 未配置，无法调用 LLM。\n请在「设置 → LLM 配置」中填写 API Key，\n或编辑 ~/{}/settings.json 中对应 provider 的 apiKey 字段。",
        sandbox.config_dir_name
    );
    sandbox.write_settings(json!({}));
    assert_eq!(resolve_provider(None, None).unwrap_err(), api_key_message);

    sandbox.write_settings(json!({ "llm": { "activeProvider": "ghost" } }));
    assert_eq!(resolve_provider(None, None).unwrap_err(), api_key_message);

    // activeProvider 指向的 provider 缺 baseURL：视作「没有有效 provider」
    sandbox.write_settings(json!({ "llm": { "activeProvider": "p", "providers": { "p": {} } } }));
    assert_eq!(resolve_provider(None, None).unwrap_err(), api_key_message);

    // 会话显式指定 provider 时走 `getConfigForProvider`，那条路径不做回退、直接报错
    assert_eq!(
        resolve_provider(Some("p"), None).unwrap_err(),
        "provider \"p\" 不存在或未配置 baseURL"
    );
    assert_eq!(
        resolve_provider(Some("ghost"), None).unwrap_err(),
        "provider \"ghost\" 不存在或未配置 baseURL"
    );

    // provider 有 baseURL 但没配模型：`model` 允许为空串（由服务端报错），
    // 这里同样不单独报「没有模型」，最终仍落到 API Key 文案（apiKey 未配置）。
    sandbox.write_settings(json!({ "llm": { "activeProvider": "p",
        "providers": { "p": { "baseURL": "https://x" } } } }));
    assert_eq!(resolve_provider(None, None).unwrap_err(), api_key_message);

    sandbox.write_settings(json!({ "llm": { "activeProvider": "p",
        "providers": { "p": { "baseURL": "https://x", "defaultModel": "m" } } } }));
    assert_eq!(resolve_provider(None, None).unwrap_err(), api_key_message);
}

/// provider 有 baseURL 与 apiKey、但没有任何模型来源时，模型解析为空串且**不**报错
/// （对齐 `getConfig`：`llm.model || provider.defaultModel || provider.models[0] || ''`）。
#[test]
fn resolve_provider_allows_an_empty_model() {
    let sandbox = Sandbox::new("config-provider-empty-model");
    sandbox.write_settings(json!({ "llm": { "activeProvider": "p",
        "providers": { "p": { "baseURL": "https://x", "apiKey": "sk" } } } }));
    let provider = resolve_provider(None, None).unwrap();
    assert_eq!(provider.model, "");
    assert_eq!(provider.base_url, "https://x");
    assert_eq!(provider.api_key, "sk");
    assert_eq!(provider.api_type, "OpenAI");
}

/// `llm.model`（顶层遗留字段）优先于 provider 的默认模型，但只在没有会话级
/// provider 覆盖时生效（对齐 `getDefaultConfig` 与 `getConfigForProvider` 的分叉）。
#[test]
fn resolve_provider_prefers_the_legacy_top_level_model() {
    let sandbox = Sandbox::new("config-provider-legacy-model");
    sandbox.write_settings(json!({ "llm": {
        "model": "legacy-model",
        "activeProvider": "p",
        "providers": { "p": {
            "baseURL": "https://x",
            "apiKey": "sk",
            "defaultModel": "provider-default",
            "models": ["m1"]
        } }
    } }));
    assert_eq!(resolve_provider(None, None).unwrap().model, "legacy-model");
    // 会话级 provider 覆盖时忽略 llm.model，用 provider 的默认模型
    assert_eq!(
        resolve_provider(Some("p"), None).unwrap().model,
        "provider-default"
    );
    // 会话级 model 覆盖仍然最高优先级
    assert_eq!(
        resolve_provider(Some("p"), Some("session-model"))
            .unwrap()
            .model,
        "session-model"
    );
}

#[test]
fn resolve_provider_defaults_max_tokens_and_thinking_flags() {
    let sandbox = Sandbox::new("config-provider-defaults");
    sandbox.write_settings(json!({
        "llm": {
            "activeProvider": "p",
            "thinking_budget_tokens": 512,
            "thinking_effort": "off",
            "webSearch": false,
            "providers": { "p": {
                "baseURL": "https://x", "apiKey": "k", "defaultModel": "m"
            } }
        }
    }));
    let provider = resolve_provider(None, None).unwrap();
    assert_eq!(provider.max_tokens, DEFAULT_MAX_TOKENS);
    // settings 里的 `thinking_budget_tokens` 只进日志：请求体的预算恒取模型注册表的
    // 192K（对齐 `RealApi` 的 `thinkingTokenBudget ?? getModelConfig(...).thinking_token_budget`，
    // 而 Query 从不传 `thinkingTokenBudget`）。
    assert_eq!(provider.thinking_budget_tokens, DEFAULT_THINKING_BUDGET);
    assert_eq!(provider.thinking_effort, "off");
    assert!(!provider.web_search);
}

#[test]
fn config_accessors_fail_before_host_environment_arrives() {
    // 这里要验证「宿主环境尚未下发」的分支，因此不能借用沙箱
    let _guard = crate::test_support::serial();
    let previous = host_environment();
    *HOST_ENV.lock().unwrap() = None;

    assert!(config_home().is_err());
    assert!(extension_path().is_err());
    assert!(conversations_root().is_err());
    assert_eq!(default_agent_mode(), "risk");
    assert!(ensure_config_dirs().is_err());
    assert!(project_conversation_dir("D:/repo").is_err());

    if let Some(previous) = previous {
        set_host_environment(previous);
    }
}

#[test]
fn home_dir_prefers_userprofile_then_home() {
    let _guard = crate::test_support::serial();
    let previous_profile = std::env::var("USERPROFILE").ok();
    let previous_home = std::env::var("HOME").ok();

    std::env::set_var("USERPROFILE", r"C:\Users\primary");
    assert_eq!(home_dir().unwrap(), PathBuf::from(r"C:\Users\primary"));

    std::env::set_var("USERPROFILE", "");
    std::env::set_var("HOME", "/home/secondary");
    assert_eq!(home_dir().unwrap(), PathBuf::from("/home/secondary"));

    std::env::remove_var("USERPROFILE");
    std::env::remove_var("HOME");
    assert!(home_dir().unwrap_err().contains("home directory"));

    match previous_profile {
        Some(value) => std::env::set_var("USERPROFILE", value),
        None => std::env::remove_var("USERPROFILE"),
    }
    match previous_home {
        Some(value) => std::env::set_var("HOME", value),
        None => std::env::remove_var("HOME"),
    }
}

#[test]
fn write_workspace_meta_is_idempotent_and_readable() {
    let sandbox = Sandbox::new("config-project-settings");
    let project = sandbox.workspace.to_string_lossy().to_string();
    let dir = project_conversation_dir(&project).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("workspace.meta.json");

    write_workspace_meta(&dir, &project).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.starts_with("{\n  \"workspacePath\""), "got {text}");
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap(),
        json!({ "workspacePath": project })
    );

    // 幂等：workspacePath 未变化时不重写（紧凑格式原样保留）
    std::fs::write(&path, "{\"workspacePath\":\"x\"}").unwrap();
    write_workspace_meta(&dir, "x").unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "{\"workspacePath\":\"x\"}"
    );

    // 反查
    assert_eq!(workspace_meta_workspace_path(&dir).as_deref(), Some("x"));
    assert_eq!(
        workspace_meta_workspace_path(std::path::Path::new("no-such-dir")),
        None
    );

    // 文件内容不是对象（数组）时按空对象重建
    std::fs::write(&path, "[1,2]").unwrap();
    write_workspace_meta(&dir, "y").unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&std::fs::read_to_string(&path).unwrap()).unwrap(),
        json!({ "workspacePath": "y" })
    );
}

#[test]
fn ensure_project_conversation_dir_writes_the_manifest() {
    // 项目清单由 Core 写（`docs/architecture/core-ui-separation.md` 第 4.1 节）
    let sandbox = Sandbox::new("config-dir-manifest");
    let project = sandbox.workspace.to_string_lossy().to_string();
    let dir = ensure_project_conversation_dir(&project).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(
            &std::fs::read_to_string(dir.join("workspace.meta.json")).unwrap()
        )
        .unwrap(),
        json!({ "workspacePath": project })
    );
}

// ==================== md 修改记录（specs/030 FR-004） ====================

fn read_modified_docs(dir: &std::path::Path) -> Vec<String> {
    let meta: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("workspace.meta.json")).unwrap())
            .unwrap();
    meta["modifiedDocs"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn record_md_modification_unions_and_is_idempotent() {
    let sandbox = Sandbox::new("config-md-record");
    let project = sandbox.workspace.to_string_lossy().to_string();
    let dir = ensure_project_conversation_dir(&project).unwrap();

    let a = sandbox.workspace.join("notes/a.md");
    std::fs::create_dir_all(a.parent().unwrap()).unwrap();
    std::fs::write(&a, "hello").unwrap();
    record_md_modification(&project, &a);
    let b = sandbox.workspace.join("b.md");
    std::fs::write(&b, "b").unwrap();
    record_md_modification(&project, &b);
    record_md_modification(&project, &a); // 重复登记幂等（无新增不落盘）

    assert_eq!(
        read_modified_docs(&dir),
        vec!["b.md".to_string(), "notes/a.md".to_string()]
    );
    let meta: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("workspace.meta.json")).unwrap())
            .unwrap();
    assert_eq!(meta["workspacePath"], project, "workspacePath 字段不动");
    assert!(
        !dir.join("workspace.meta.json.lock").exists(),
        "锁文件用完即摘"
    );
}

#[test]
fn record_md_modification_skips_non_md_and_outside_root() {
    let sandbox = Sandbox::new("config-md-skip");
    let project = sandbox.workspace.to_string_lossy().to_string();
    let dir = ensure_project_conversation_dir(&project).unwrap();

    let txt = sandbox.workspace.join("a.txt");
    std::fs::write(&txt, "x").unwrap();
    record_md_modification(&project, &txt);
    let markdown_ext = sandbox.workspace.join("b.markdown");
    std::fs::write(&markdown_ext, "x").unwrap();
    record_md_modification(&project, &markdown_ext);
    let outside = sandbox.root.join("outside.md");
    std::fs::write(&outside, "x").unwrap();
    record_md_modification(&project, &outside);

    assert_eq!(read_modified_docs(&dir), vec!["b.markdown".to_string()]);
}

#[test]
fn record_md_modification_skips_git_workspace() {
    let sandbox = Sandbox::new("config-md-git");
    let repo = sandbox.workspace.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let mut init = std::process::Command::new("git");
    init.arg("init").current_dir(&repo);
    crate::util::hide_console(&mut init);
    if !init
        .output()
        .map(|out| out.status.success())
        .unwrap_or(false)
    {
        return; // 环境无 git：本用例无从构造真实 git 仓，跳过
    }
    let doc = repo.join("a.md");
    std::fs::write(&doc, "x").unwrap();
    let project = repo.to_string_lossy().to_string();
    record_md_modification(&project, &doc);
    let dir = project_conversation_dir(&project).unwrap();
    assert!(
        !dir.join("workspace.meta.json").exists() || read_modified_docs(&dir).is_empty(),
        "git 仓不记录"
    );
}

#[test]
fn record_md_modification_rejects_corrupt_meta() {
    let sandbox = Sandbox::new("config-md-corrupt");
    let project = sandbox.workspace.to_string_lossy().to_string();
    let dir = ensure_project_conversation_dir(&project).unwrap();
    let meta_path = dir.join("workspace.meta.json");
    std::fs::write(&meta_path, "{ not json").unwrap();

    let a = sandbox.workspace.join("a.md");
    std::fs::write(&a, "x").unwrap();
    record_md_modification(&project, &a);

    assert_eq!(
        std::fs::read_to_string(&meta_path).unwrap(),
        "{ not json",
        "解析失败拒绝写入，不覆盖原文件"
    );
    assert!(
        !dir.join("workspace.meta.json.lock").exists(),
        "错误路径同样摘锁"
    );
}

/// specs/050 FR-006 / AC-14：回复超时取自快照；缺省 1800 秒。
#[test]
fn user_choice_timeout_reads_the_snapshot_and_falls_back_to_1800() {
    let sandbox = Sandbox::new("config-user-choice-timeout");
    sandbox.write_llm_settings("http://127.0.0.1:1", "risk");
    crate::settings::apply_from_host_environment(&json!({
        "settings": {
            "llm": {
                "activeProvider": "fake",
                "webSearch": true,
                "thinkingEffort": "high",
                "compactLevel": "medium",
                "model": "",
                "maxTokens": 4096,
                "enableUsageStats": true,
                "modelLimitsFallback": {
                    "context": 1000,
                    "output": 100,
                    "apiType": "OpenAI",
                    "thinkingTokenBudget": 10,
                    "multimodal": false,
                },
                "providers": {},
                "userChoiceTimeoutSeconds": 45,
            },
            "mcp": { "enabled": [] },
            "defaultAgentMode": "risk",
        },
        "mcpServers": [],
    }))
    .expect("host environment");
    assert_eq!(
        user_choice_timeout(),
        Duration::from_secs(45),
        "读快照里的秒数"
    );

    // 字段缺失（旧快照）：回落 1800，不 panic、不把等待变成 0
    crate::settings::apply_from_host_environment(&json!({
        "settings": {
            "llm": {
                "activeProvider": "fake",
                "webSearch": true,
                "thinkingEffort": "high",
                "compactLevel": "medium",
                "model": "",
                "maxTokens": 4096,
                "enableUsageStats": true,
                "modelLimitsFallback": {
                    "context": 1000,
                    "output": 100,
                    "apiType": "OpenAI",
                    "thinkingTokenBudget": 10,
                    "multimodal": false,
                },
                "providers": {},
            },
            "mcp": { "enabled": [] },
            "defaultAgentMode": "risk",
        },
        "mcpServers": [],
    }))
    .expect("host environment without the timeout field");
    assert_eq!(
        user_choice_timeout(),
        Duration::from_secs(1800),
        "缺省回落 1800"
    );

    crate::settings::reset_settings_snapshot();
}

/// specs/067 FR-003 / AC-15：压缩强度档位取自快照 `llm.compactLevel`；快照未就绪与
/// 白名单外的字符串都只回落高档（默认档，唯一回落点在 `compact_level()`）。
#[test]
fn compact_level_reads_the_snapshot_and_falls_back_to_high() {
    use crate::compact::CompactLevel;

    let sandbox = Sandbox::new("config-compact-level");
    sandbox.write_llm_settings("http://127.0.0.1:1", "risk");
    for (raw, expected) in [
        ("low", CompactLevel::Low),
        ("medium", CompactLevel::Medium),
        ("high", CompactLevel::High),
    ] {
        sandbox.write_settings(json!({
            "llm": {
                "activeProvider": "fake",
                "providers": {
                    "fake": {
                        "baseURL": "http://127.0.0.1:1",
                        "apiKey": "test-key",
                        "models": ["fake-model"],
                        "defaultModel": "fake-model",
                    }
                },
                "compactLevel": raw,
            }
        }));
        assert_eq!(compact_level(), expected, "档位 {raw} 应透传");
    }

    // 白名单外的字符串（手改配置 / 旧宿主）：Core 侧回落高档，不 panic
    crate::settings::apply_from_host_environment(&json!({
        "settings": {
            "llm": {
                "activeProvider": "fake",
                "webSearch": true,
                "thinkingEffort": "high",
                "compactLevel": "extreme",
                "model": "",
                "maxTokens": 4096,
                "enableUsageStats": true,
                "modelLimitsFallback": {
                    "context": 1000,
                    "output": 100,
                    "apiType": "OpenAI",
                    "thinkingTokenBudget": 10,
                    "multimodal": false,
                },
                "providers": {},
            },
            "mcp": { "enabled": [] },
            "defaultAgentMode": "risk",
        },
        "mcpServers": [],
    }))
    .expect("host environment with an unknown level");
    assert_eq!(compact_level(), CompactLevel::High, "非法取值回落高档");

    // 快照未就绪（hostEnvironmentProvided 尚未到达）：同一回落点
    crate::settings::reset_settings_snapshot();
    assert_eq!(compact_level(), CompactLevel::High, "未就绪回落高档");
}
