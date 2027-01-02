//! 配置快照与存储测试：默认值补齐 / 规范化 / 模型身份校验 / mcp.json 解析 / 写入纪律。

use std::fs;

use serde_json::{json, Value};

use super::*;

fn snapshot_of(raw: Value) -> SettingsSnapshot {
    resolve_settings_snapshot(&raw)
}

#[test]
fn empty_settings_fall_back_to_defaults() {
    let snapshot = snapshot_of(json!({}));
    assert_eq!(snapshot.active_provider, "");
    assert!(snapshot.web_search);
    assert_eq!(snapshot.thinking_effort, "high");
    // 压缩强度档位（specs/067）：缺字段回落高档，与 TS `DEFAULT_COMPACT_LEVEL` 同值
    assert_eq!(snapshot.compact_level, "high");
    assert_eq!(snapshot.default_agent_mode, "risk");
    assert_eq!(snapshot.max_tokens, FALLBACK_MAX_OUTPUT_TOKENS);
    assert_eq!(
        snapshot.model_limits_fallback.context,
        FALLBACK_CONTEXT_WINDOW
    );
}

#[test]
fn registry_matches_exact_and_substring() {
    let raw = json!({ "llm": { "providers": { "deepseek": {
        "baseURL": "https://api.deepseek.com", "apiKey": "k",
        "models": ["deepseek-v4-pro", "unknown-model"]
    } } } });
    let snapshot = snapshot_of(raw);
    let provider = snapshot.providers.get("deepseek").unwrap();
    // 注册表命中（子串）：deepseek-v4-pro 的限值
    let pro = provider.model_limits.get("deepseek-v4-pro").unwrap();
    assert_eq!(pro.context, 1024.0 * 1024.0);
    assert_eq!(pro.output, 384.0 * 1024.0);
    // 未命中：兜底限值 + 默认协议
    let unknown = provider.model_limits.get("unknown-model").unwrap();
    assert_eq!(unknown.context, FALLBACK_CONTEXT_WINDOW);
    assert_eq!(unknown.api_type, ApiType::OpenAi);
    // 默认模型回落 models[0]
    assert_eq!(provider.default_model, "deepseek-v4-pro");
}

#[test]
fn user_overrides_win_over_registry() {
    let raw = json!({ "llm": { "providers": { "p": {
        "baseURL": "https://x", "models": ["m1"],
        "modelConfigs": { "m1": { "context": 123, "output": 45, "apiType": "Anthropic" } }
    } } } });
    let snapshot = snapshot_of(raw);
    let limits = snapshot.providers["p"].model_limits.get("m1").unwrap();
    assert_eq!(limits.context, 123.0);
    assert_eq!(limits.output, 45.0);
    assert_eq!(limits.api_type, ApiType::Anthropic);
}

#[test]
fn active_provider_requires_base_url() {
    let raw = json!({ "llm": { "activeProvider": "p", "providers": { "p": { "baseURL": "" } } } });
    assert_eq!(snapshot_of(raw).active_provider, "");

    let raw = json!({ "llm": { "activeProvider": "p", "providers": { "p": { "baseURL": "https://x", "models": ["m"], "defaultModel": "m" } } } });
    let snapshot = snapshot_of(raw);
    assert_eq!(snapshot.active_provider, "p");
    assert_eq!(snapshot.active_model_ref(), Some(("p".into(), "m".into())));
}

#[test]
fn whitelist_values_fall_back_to_defaults() {
    let raw = json!({ "llm": { "thinking_effort": "turbo" }, "defaultAgentMode": "yolo" });
    let snapshot = snapshot_of(raw);
    assert_eq!(snapshot.thinking_effort, "high");
    assert_eq!(snapshot.default_agent_mode, "risk");
}

#[test]
fn resolve_model_ref_chain() {
    let snapshot = snapshot_of(json!({ "llm": { "activeProvider": "a", "providers": {
        "a": { "baseURL": "https://a", "models": ["m-a"], "defaultModel": "m-a" },
        "b": { "baseURL": "https://b", "models": ["m-b"], "defaultModel": "m-b" },
    } } }));
    // 未记录 provider → active 默认
    assert_eq!(
        resolve_model_ref(&snapshot, "", ""),
        Some(("a".into(), "m-a".into()))
    );
    // 合法身份原样返回
    assert_eq!(
        resolve_model_ref(&snapshot, "b", "m-b"),
        Some(("b".into(), "m-b".into()))
    );
    // provider 已移除 → active 默认
    assert_eq!(
        resolve_model_ref(&snapshot, "gone", "m"),
        Some(("a".into(), "m-a".into()))
    );
    // provider 在、模型不在列表 → 该 provider 的默认模型
    assert_eq!(
        resolve_model_ref(&snapshot, "b", "gone"),
        Some(("b".into(), "m-b".into()))
    );
}

#[test]
fn mcp_json_parsing() {
    let raw = json!({ "mcpServers": {
        "local": { "command": "npx", "args": ["-y", "x"] },
        "remote": { "url": "https://mcp.example.com", "headers": { "Authorization": "Bearer t" } },
        "broken": "not-an-object"
    } });
    let servers = parse_mcp_server_definitions(Some(&raw));
    assert_eq!(servers.len(), 2);
    let local = servers
        .iter()
        .find(|server| server.name == "local")
        .unwrap();
    assert_eq!(local.kind, "local");
    assert_eq!(local.command, vec!["npx".to_string()]);
    let remote = servers
        .iter()
        .find(|server| server.name == "remote")
        .unwrap();
    assert_eq!(remote.kind, "remote");
    assert_eq!(
        remote.headers.get("Authorization").map(String::as_str),
        Some("Bearer t")
    );
}

#[test]
fn snapshot_payload_round_shape() {
    let snapshot = snapshot_of(
        json!({ "llm": { "activeProvider": "p", "providers": { "p": {
        "baseURL": "https://x", "apiKey": "k", "models": ["m"]
    } } } }),
    );
    let payload = snapshot_to_payload(&snapshot);
    assert_eq!(payload["llm"]["activeProvider"], "p");
    assert_eq!(payload["llm"]["providers"]["p"]["defaultModel"], "m");
    assert_eq!(
        payload["llm"]["providers"]["p"]["modelLimits"]["m"]["apiType"],
        "OpenAI"
    );
    assert_eq!(payload["defaultAgentMode"], "risk");
    // 顶层字段名单锁死（specs/049 FR-011 / AC-22）：`defaultPromptMode` 已随提示词模式删除，
    // 快照载荷不得再出现——它必须与 Core 的 `SettingsSnapshot` 必选字段同集，
    // 多一个少一个都会让某一侧反序列化失败。
    let mut top_keys: Vec<&str> = payload
        .as_object()
        .expect("payload 是对象")
        .keys()
        .map(String::as_str)
        .collect();
    top_keys.sort_unstable();
    assert_eq!(top_keys, ["defaultAgentMode", "llm", "mcp"]);
    // 令牌数出线必须是整数（core 按 u64 收）：f64 直接序列化会写出 `131072.0`，
    // core 解析整个 settings 时拒收 → Core 永不 ready。as_u64 对浮点返回 None，据此锁死。
    assert_eq!(payload["llm"]["maxTokens"].as_u64(), Some(131072));
    assert_eq!(
        payload["llm"]["modelLimitsFallback"]["context"].as_u64(),
        Some(1048576)
    );
    assert_eq!(
        payload["llm"]["providers"]["p"]["modelLimits"]["m"]["context"].as_u64(),
        Some(1048576)
    );
    assert_eq!(
        payload["llm"]["providers"]["p"]["modelLimits"]["m"]["output"].as_u64(),
        Some(131072)
    );
    assert_eq!(
        payload["llm"]["providers"]["p"]["modelLimits"]["m"]["thinkingTokenBudget"].as_u64(),
        Some(196608)
    );
}

/// RT-1（specs/defects/tui-snapshot-missing-multimodal）：快照载荷必须带 `multimodal`。
///
/// core-rs 的 `ModelLimits.multimodal` 是必选字段（无 `#[serde(default)]`），缺一个就
/// 整份快照拒收、Core 永不 ready——TUI 因此挂在就绪握手。字段名对照列表同时锁住
/// 「条目字段集合与 TS 快照一致」，新增字段漏改会在这里红。
#[test]
fn snapshot_payload_carries_multimodal() {
    let raw = json!({ "llm": { "activeProvider": "p", "providers": { "p": {
        "baseURL": "https://x", "apiKey": "k", "models": ["on", "off", "bad"],
        "modelConfigs": {
            "off": { "multimodal": false },
            "bad": { "multimodal": "yes" },
            "ctx-only": { "context": 1234 }
        }
    } } } });
    let snapshot = snapshot_of(raw);
    let payload = snapshot_to_payload(&snapshot);

    // 字段名单对照（与 `src/shared/settingsSnapshot.ts` 的 `ModelLimits` 逐项一致）
    let fallback = payload["llm"]["modelLimitsFallback"].as_object().unwrap();
    let mut fallback_keys: Vec<&str> = fallback.keys().map(String::as_str).collect();
    fallback_keys.sort_unstable();
    assert_eq!(
        fallback_keys,
        [
            "apiType",
            "context",
            "multimodal",
            "output",
            "thinkingTokenBudget"
        ]
    );

    // 未配置的模型按默认开启解析
    let limits = |model: &str| payload["llm"]["providers"]["p"]["modelLimits"][model].clone();
    assert_eq!(limits("on")["multimodal"].as_bool(), Some(true));
    // 显式 false 生效（Core 据此在请求出口过滤全部图片）
    assert_eq!(limits("off")["multimodal"].as_bool(), Some(false));
    // 非布尔的覆盖被丢弃，回落默认开启
    assert_eq!(limits("bad")["multimodal"].as_bool(), Some(true));
    // 只覆盖 context 的条目不因缺少 multimodal 而漏字段
    assert_eq!(limits("ctx-only")["multimodal"].as_bool(), Some(true));
    // 兜底限值的多模态为默认开启
    assert_eq!(
        payload["llm"]["modelLimitsFallback"]["multimodal"].as_bool(),
        Some(true)
    );
    // 每个 modelLimits 条目都必须带齐五个字段（缺一项 core 就拒收）
    for (model, entry) in payload["llm"]["providers"]["p"]["modelLimits"]
        .as_object()
        .unwrap()
    {
        let mut keys: Vec<&str> = entry
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "apiType",
                "context",
                "multimodal",
                "output",
                "thinkingTokenBudget"
            ],
            "modelLimits.{model} 字段名单不齐"
        );
    }
}

#[test]
fn store_load_write_and_guards() {
    let dir = std::env::temp_dir().join(format!("tui-rs-settings-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let mut store = SettingsStore::with_dir(dir.clone());

    // 未配置：空快照
    let snapshot = store.load();
    assert_eq!(snapshot.active_provider, "");

    // 写入（update_settings 走读-改-写）
    let snapshot = store
        .update_settings(|cfg| {
            *cfg = json!({ "llm": { "activeProvider": "p", "providers": { "p": {
                "baseURL": "https://x", "apiKey": "k", "models": ["m"], "defaultModel": "m"
            } } }, "uiLanguage": "zh" });
        })
        .unwrap();
    assert_eq!(snapshot.active_provider, "p");

    // 写入保留未知字段（读-改-写不丢）且保留键序
    store
        .update_settings(|cfg| {
            let object = cfg.as_object_mut().unwrap();
            object.insert("theme".into(), Value::String("dark".into()));
        })
        .unwrap();
    let text = fs::read_to_string(dir.join("settings.json")).unwrap();
    assert!(text.contains("\"theme\""));
    assert!(text.starts_with("{\n  \"llm\"")); // preserve_order：键序不乱

    // 读不出来的文件：拒绝写入（不能拿 {} 覆盖用户配置）
    fs::write(dir.join("settings.json"), "{broken").unwrap();
    let error = store
        .update_settings(|cfg| {
            *cfg = json!({});
        })
        .unwrap_err();
    assert!(error.contains("拒绝覆盖"));

    // 磁盘内容未变 → refresh_from_disk 返回 None（不重推快照）
    fs::write(
        dir.join("settings.json"),
        "{\n  \"llm\": {\n    \"activeProvider\": \"p\"\n  }\n}\n",
    )
    .unwrap();
    store.load();
    assert!(store.refresh_from_disk().is_none());

    let _ = fs::remove_dir_all(&dir);
}

/// RT-1（specs/defects/tui-refresh-from-disk-keeps-stale-snapshot）：
/// `refresh_from_disk` 报告变化后，`snapshot()` 必须读到编辑后的内容。
#[test]
fn refresh_from_disk_replaces_stored_snapshot() {
    let dir = std::env::temp_dir().join(format!("tui-rs-refresh-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let mut store = SettingsStore::with_dir(dir.clone());

    let snapshot = store.load();
    assert_eq!(snapshot.active_provider, "");
    assert_eq!(
        store.read_context_limit(None, None),
        FALLBACK_CONTEXT_WINDOW
    );

    // 用户手工编辑 settings.json：配上 provider p 并设为活跃
    fs::write(
        dir.join("settings.json"),
        json!({ "llm": { "activeProvider": "p", "providers": { "p": {
            "baseURL": "https://x", "apiKey": "k", "models": ["m"], "defaultModel": "m"
        } } } })
        .to_string(),
    )
    .unwrap();

    let refreshed = store.refresh_from_disk().expect("内容变了，应报告新快照");
    assert_eq!(refreshed.active_provider, "p");
    // 返回的新快照必须同时成为 store 的当前快照：否则后续读取全拿编辑前的值
    assert_eq!(store.snapshot().active_provider, "p");
    assert_eq!(
        store.snapshot().active_model_ref(),
        Some(("p".to_string(), "m".to_string()))
    );

    // 配置被清空：快照跟着回落（不能留着上一位 provider）
    fs::write(dir.join("settings.json"), "{\n}\n").unwrap();
    assert!(store.refresh_from_disk().is_some());
    assert_eq!(store.snapshot().active_provider, "");

    // 读不出来：保持现有快照，不当作配置被清空
    fs::write(dir.join("settings.json"), "{broken").unwrap();
    assert!(store.refresh_from_disk().is_none());
    assert_eq!(store.snapshot().active_provider, "");

    let _ = fs::remove_dir_all(&dir);
}

// ── specs/064：qwen 模型思考强度选项以 xhigh 取代 max ──

#[test]
fn snapshot_accepts_xhigh_thinking_effort() {
    let snapshot = snapshot_of(json!({ "llm": { "thinking_effort": "xhigh" } }));
    assert_eq!(snapshot.thinking_effort, "xhigh");
}

#[test]
fn thinking_effort_options_follow_qwen_model_name() {
    // qwen 命中：xhigh 取代 max（大小写不敏感）
    assert_eq!(
        thinking_effort_options(Some("Qwen3-Max")),
        ["off", "low", "high", "xhigh"]
    );
    assert_eq!(
        thinking_effort_options(Some("qwen-max")),
        ["off", "low", "high", "xhigh"]
    );
    // 非 qwen 与模型名未确定：维持含 max 的选项集
    assert_eq!(
        thinking_effort_options(Some("gpt-4o")),
        ["off", "low", "high", "max"]
    );
    assert_eq!(thinking_effort_options(None), ["off", "low", "high", "max"]);
}

#[test]
fn remap_thinking_effort_swaps_top_tier_on_model_change() {
    // 切到 qwen：max → xhigh；切离 qwen：xhigh → max
    assert_eq!(remap_thinking_effort(Some("qwen3"), "max"), "xhigh");
    assert_eq!(remap_thinking_effort(Some("gpt-4o"), "xhigh"), "max");
    // 选项集内的值原样返回
    assert_eq!(remap_thinking_effort(Some("qwen3"), "high"), "high");
    assert_eq!(remap_thinking_effort(Some("gpt-4o"), "max"), "max");
    assert_eq!(remap_thinking_effort(Some("qwen3"), "xhigh"), "xhigh");
}

/// 压缩强度档位（specs/067 FR-003）：`llm.compactLevel` 合法值透传、非法回落中档，
/// 快照载荷带 `compactLevel` 且 `llm` 键集合与 Core 的 `LlmSettings` 必选字段同集。
#[test]
fn compact_level_parses_and_lands_in_payload() {
    for level in ["low", "medium", "high"] {
        let snapshot = snapshot_of(json!({ "llm": { "compactLevel": level } }));
        assert_eq!(snapshot.compact_level, level);
        let payload = snapshot_to_payload(&snapshot);
        assert_eq!(payload["llm"]["compactLevel"], level);
    }
    for raw in [json!(null), json!("extreme"), json!(1)] {
        let snapshot = snapshot_of(json!({ "llm": { "compactLevel": raw } }));
        assert_eq!(snapshot.compact_level, "high", "非法取值 {raw} 回落高档");
    }

    // `llm` 段字段名单对照（与 `core-rs/src/settings.rs` 的 `LlmSettings` 必选字段同集）：
    // 新增必选字段漏产在这里红
    let payload = snapshot_to_payload(&snapshot_of(json!({})));
    let mut llm_keys: Vec<&str> = payload["llm"]
        .as_object()
        .expect("llm 段是对象")
        .keys()
        .map(String::as_str)
        .collect();
    llm_keys.sort_unstable();
    assert_eq!(
        llm_keys,
        [
            "activeProvider",
            "compactLevel",
            "enableUsageStats",
            "maxTokens",
            "model",
            "modelLimitsFallback",
            "providers",
            "thinkingEffort",
            "webSearch",
        ]
    );
}

// ── specs/072 FR-014：mcp.json 的 computer-use 条目增量维护（三语言同一口径） ──

fn mcp_temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "tui-rs-mcp-increment-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn object_keys(value: &Value) -> Vec<&str> {
    value
        .as_object()
        .unwrap_or_else(|| panic!("expected object: {value}"))
        .keys()
        .map(String::as_str)
        .collect()
}

#[test]
fn mcp_computer_use_entry_created_when_missing() {
    let dir = mcp_temp_dir("create");
    let mcp_path = dir.join("mcp.json");
    let core = dir.join("bin").join("core.exe");
    let core_text = core.to_string_lossy().to_string();
    let outcome = sync_computer_use_mcp(&mcp_path, &core, true).unwrap();
    assert_eq!(outcome, McpEntrySyncOutcome::Created);
    let text = fs::read_to_string(&mcp_path).unwrap();
    assert!(text.ends_with('\n'));
    let raw: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(object_keys(&raw), ["mcp"]);
    let entry = &raw["mcp"][COMPUTER_USE_SERVER_NAME];
    assert_eq!(
        object_keys(entry),
        ["type", "command"],
        "新条目只有 type / command"
    );
    assert_eq!(entry["type"], json!("local"));
    let command = entry["command"].as_array().unwrap();
    assert_eq!(command.len(), 2);
    assert_eq!(command[0].as_str(), Some(core_text.as_str()));
    assert_eq!(command[1].as_str(), Some(COMPUTER_USE_SUBCOMMAND));
    // 与既有解析器对接：mcp_servers() 读得到该条目，且默认未启用相关文件未被写
    let mut store = SettingsStore::with_dir(dir.clone());
    store.load();
    let server = store
        .mcp_servers()
        .iter()
        .find(|server| server.name == COMPUTER_USE_SERVER_NAME)
        .expect("computer-use 条目应被既有解析器读到");
    assert_eq!(server.kind, "local");
    assert_eq!(
        server.command,
        vec![core_text.clone(), COMPUTER_USE_SUBCOMMAND.to_string()]
    );
    assert!(server.url.is_empty());
    assert!(server.headers.is_empty());
    assert!(server.environment.is_empty());
    assert!(
        !dir.join("settings.json").exists(),
        "不该改写 settings.json"
    );
    assert!(!dir.join("meta.json").exists(), "不该写会话 meta.json");
    assert!(!dir.join("mcp.json.lock").exists());
    assert!(!dir.join("mcp.json.tmp").exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mcp_computer_use_entry_preserves_existing_keys_entries_and_order() {
    let dir = mcp_temp_dir("preserve");
    let mcp_path = dir.join("mcp.json");
    fs::write(
        &mcp_path,
        "{\n  \"zeta\": \"keep\",\n  \"mcp\": {\n    \"alpha\": {\"type\": \"remote\", \"url\": \"https://x\"},\n    \"beta\": {\"type\": \"local\", \"command\": [\"npx\", \"-y\", \"server\"]}\n  }\n}\n",
    )
    .unwrap();
    let core = dir.join("core.exe");
    let outcome = sync_computer_use_mcp(&mcp_path, &core, true).unwrap();
    assert_eq!(outcome, McpEntrySyncOutcome::Updated);
    let raw: Value = serde_json::from_str(&fs::read_to_string(&mcp_path).unwrap()).unwrap();
    assert_eq!(object_keys(&raw), ["zeta", "mcp"]);
    let server_map = &raw["mcp"];
    assert_eq!(
        object_keys(server_map),
        ["alpha", "beta", COMPUTER_USE_SERVER_NAME]
    );
    assert_eq!(
        server_map["alpha"],
        json!({"type": "remote", "url": "https://x"})
    );
    assert_eq!(
        server_map["beta"],
        json!({"type": "local", "command": ["npx", "-y", "server"]})
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mcp_computer_use_entry_locates_server_map_like_parser() {
    // 其次 mcpServers
    let servers_root = json!({
        "mcpServers": { "other": { "type": "local", "command": ["x"] } },
        "top": 1
    });
    let merged = merge_computer_use_entry(Some(&servers_root), "C:/core.exe").unwrap();
    assert_eq!(object_keys(&merged), ["mcpServers", "top"], "不新建 mcp 键");
    assert_eq!(
        object_keys(&merged["mcpServers"]),
        ["other", COMPUTER_USE_SERVER_NAME]
    );
    // 否则根对象即映射
    let root_map = json!({ "other": { "type": "remote", "url": "u" } });
    let merged = merge_computer_use_entry(Some(&root_map), "C:/core.exe").unwrap();
    assert_eq!(object_keys(&merged), ["other", COMPUTER_USE_SERVER_NAME]);
    // mcp 不是对象时退化到 mcpServers（与 parse_mcp_server_definitions 同序）
    let broken_mcp = json!({
        "mcp": "bad",
        "mcpServers": { "other": { "type": "local", "command": ["x"] } }
    });
    let merged = merge_computer_use_entry(Some(&broken_mcp), "C:/core.exe").unwrap();
    assert_eq!(merged["mcp"], json!("bad"));
    assert!(merged["mcpServers"][COMPUTER_USE_SERVER_NAME].is_object());
}

#[test]
fn mcp_computer_use_entry_refreshes_managed_entry() {
    let dir = mcp_temp_dir("refresh");
    let mcp_path = dir.join("mcp.json");
    fs::write(
        &mcp_path,
        "{\n  \"mcp\": {\n    \"computer-use\": {\n      \"type\": \"local\",\n      \"command\": [\"D:/old/core.exe\", \"mcp-computer-use\"]\n    },\n    \"tail\": {\"type\": \"local\", \"command\": [\"keep\"]}\n  }\n}\n",
    )
    .unwrap();
    let core = dir.join("new-core.exe");
    let core_text = core.to_string_lossy().to_string();
    let outcome = sync_computer_use_mcp(&mcp_path, &core, true).unwrap();
    assert_eq!(outcome, McpEntrySyncOutcome::Updated);
    let raw: Value = serde_json::from_str(&fs::read_to_string(&mcp_path).unwrap()).unwrap();
    let server_map = &raw["mcp"];
    assert_eq!(
        object_keys(server_map),
        [COMPUTER_USE_SERVER_NAME, "tail"],
        "条目位置与顺序不变"
    );
    let entry = &server_map[COMPUTER_USE_SERVER_NAME];
    let command = entry["command"].as_array().unwrap();
    assert_eq!(command[0].as_str(), Some(core_text.as_str()));
    assert_eq!(command[1].as_str(), Some(COMPUTER_USE_SUBCOMMAND));
    assert_eq!(
        server_map["tail"],
        json!({"type": "local", "command": ["keep"]})
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mcp_computer_use_entry_preserves_user_modified() {
    let dir = mcp_temp_dir("user");
    let mcp_path = dir.join("mcp.json");
    let user_text = "{\n  \"mcp\": {\n    \"computer-use\": {\n      \"type\": \"local\",\n      \"command\": [\"D:/old/core.exe\", \"mcp-computer-use\"],\n      \"environment\": {\"CUSTOM\": \"1\"}\n    }\n  }\n}\n";
    fs::write(&mcp_path, user_text).unwrap();
    let core = dir.join("core.exe");
    let outcome = sync_computer_use_mcp(&mcp_path, &core, true).unwrap();
    assert_eq!(outcome, McpEntrySyncOutcome::Unchanged);
    assert_eq!(fs::read_to_string(&mcp_path).unwrap(), user_text);

    for entry in [
        json!({"type": "remote", "url": "https://x"}),
        json!({"type": "local", "command": ["old", "other-action"]}),
        json!({"type": "local", "command": ["old"]}),
        json!({"type": "local", "command": ["old", "mcp-computer-use"], "headers": {"A": "B"}}),
        json!({"type": "local", "command": ["old", "mcp-computer-use"], "env": {"A": "B"}}),
        json!({"command": ["old", "mcp-computer-use"]}),
        json!("not-an-object"),
    ] {
        let existing = json!({ "mcp": { COMPUTER_USE_SERVER_NAME: entry.clone() } });
        let merged = merge_computer_use_entry(Some(&existing), "C:/core.exe").unwrap();
        assert_eq!(merged, existing, "用户改写不得被覆盖：{entry}");
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mcp_computer_use_entry_skips_write_when_semantically_unchanged() {
    let dir = mcp_temp_dir("unchanged");
    let mcp_path = dir.join("mcp.json");
    let core = dir.join("core.exe");
    let core_text = core.to_string_lossy().to_string();
    // 压缩单行（与写盘 pretty 格式不同）：仅空白差异视为未变，不重排、不落盘
    let compact = format!(
        "{{\"mcp\":{{\"computer-use\":{{\"type\":\"local\",\"command\":[\"{}\",\"mcp-computer-use\"]}}}}}}",
        serde_json::to_string(&core_text).unwrap().trim_matches('"')
    );
    fs::write(&mcp_path, &compact).unwrap();
    let outcome = sync_computer_use_mcp(&mcp_path, &core, true).unwrap();
    assert_eq!(outcome, McpEntrySyncOutcome::Unchanged);
    assert_eq!(fs::read_to_string(&mcp_path).unwrap(), compact);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mcp_computer_use_entry_refuses_invalid_file_and_keeps_original() {
    let dir = mcp_temp_dir("invalid");
    let mcp_path = dir.join("mcp.json");
    let core = dir.join("core.exe");
    fs::write(&mcp_path, "{broken").unwrap();
    let error = sync_computer_use_mcp(&mcp_path, &core, true).unwrap_err();
    assert!(error.contains("拒绝覆盖"), "错误应说明拒绝覆盖：{error}");
    assert_eq!(fs::read_to_string(&mcp_path).unwrap(), "{broken");
    assert!(!dir.join("mcp.json.lock").exists());
    assert!(!dir.join("mcp.json.tmp").exists());

    fs::write(&mcp_path, "[1, 2, 3]").unwrap();
    let error = sync_computer_use_mcp(&mcp_path, &core, true).unwrap_err();
    assert!(
        error.contains("顶层不是对象"),
        "错误应说明顶层非对象：{error}"
    );
    assert_eq!(fs::read_to_string(&mcp_path).unwrap(), "[1, 2, 3]");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mcp_computer_use_entry_skips_on_non_windows() {
    let dir = mcp_temp_dir("nonwin");
    let mcp_path = dir.join("mcp.json");
    let core = dir.join("core.exe");
    let outcome = sync_computer_use_mcp(&mcp_path, &core, false).unwrap();
    assert_eq!(outcome, McpEntrySyncOutcome::SkippedNonWindows);
    assert!(!mcp_path.exists(), "非 Windows 不写 mcp.json");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn store_maintains_computer_use_before_load() {
    let dir = mcp_temp_dir("store");
    let core = dir.join("core.exe");
    let mut store = SettingsStore::with_dir(dir.clone());
    let outcome = store.maintain_computer_use_mcp(&core).unwrap();
    if cfg!(windows) {
        assert_eq!(outcome, McpEntrySyncOutcome::Created);
    } else {
        assert_eq!(outcome, McpEntrySyncOutcome::SkippedNonWindows);
    }
    store.load();
    if cfg!(windows) {
        let server = store
            .mcp_servers()
            .iter()
            .find(|server| server.name == COMPUTER_USE_SERVER_NAME)
            .expect("同一次 load 应读到刚写入的 computer-use 条目");
        assert_eq!(server.command[0], core.to_string_lossy().to_string());
    }
    let _ = fs::remove_dir_all(&dir);
}
