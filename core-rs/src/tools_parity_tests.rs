//! 与 TS 实现的对照（parity）：schema / edit 结果 / 工具结果上限 / 二进制与图片判定 / 输入校验
//!
//! 夹具（`context` / `text` / `decode_hex` 等）在 `tools_tests.rs`，这里只装用例。

use super::tests::*;
use super::*;
use crate::test_support::{repo_root, ripgrep_available, Sandbox};
use serde_json::json;

mod schema_parity_tests {
    use super::*;
    use std::collections::HashSet;

    /// 行为对照表（数据见 core-rs/fixtures/）。
    ///
    /// TS 侧测试断言「本表 == `toolToLlmFormat` 的真实输出」；
    /// 这里断言「Rust 的 `definitions()` == 本表」，只有 `divergences` 列出的
    /// 已知缺口（尚未迁入的参数、TS zod 转换的既有偏差）豁免。
    const FIXTURE: &str = include_str!("../fixtures/toolSchema.json");

    /// 已知缺口集合：`"<Tool>.<property>"`。缺口项不参与类型 / 必填比对，
    /// 且允许 Rust 侧缺失（未迁入的参数）。
    fn divergence_keys(fixture: &Value) -> HashSet<String> {
        fixture
            .get("divergences")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(|item| {
                        let tool = item.get("tool")?.as_str()?;
                        let property = item.get("property")?.as_str()?;
                        Some(format!("{tool}.{property}"))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn strings(value: Option<&Value>) -> Vec<String> {
        value
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn matches_the_shared_tool_schema_table() {
        let fixture: Value = serde_json::from_str(FIXTURE).expect("对照表必须是合法 JSON");
        let gaps = divergence_keys(&fixture);
        let definitions = definitions();
        let cases = fixture
            .get("tools")
            .and_then(Value::as_array)
            .expect("对照表缺少 tools");
        assert!(!cases.is_empty(), "对照表不能为空");
        assert_eq!(
            definitions.len(),
            cases.len(),
            "工具数量不一致：Rust {} / 对照表 {}",
            definitions.len(),
            cases.len()
        );

        let mut failures: Vec<String> = Vec::new();
        for case in cases {
            let name = case.get("name").and_then(Value::as_str).unwrap_or("");
            let Some(definition) = definitions
                .iter()
                .find(|item| item.get("name").and_then(Value::as_str) == Some(name))
            else {
                failures.push(format!("{name}: Rust 侧缺少该工具"));
                continue;
            };
            if definition.get("description") != case.get("description") {
                failures.push(format!("{name}: description 不一致"));
            }

            let schema = definition.get("input_schema").expect("input_schema");
            let expected_required: Vec<String> = strings(case.get("required"))
                .into_iter()
                .filter(|key| !gaps.contains(&format!("{name}.{key}")))
                .collect();
            let actual_required = strings(schema.get("required"));
            if actual_required != expected_required {
                failures.push(format!(
                    "{name}: required 不一致 expected={expected_required:?} actual={actual_required:?}"
                ));
            }

            let expected_properties = case
                .get("properties")
                .and_then(Value::as_object)
                .expect("properties");
            let actual_properties = schema
                .get("properties")
                .and_then(Value::as_object)
                .expect("properties");

            for (key, expected) in expected_properties {
                let gap = gaps.contains(&format!("{name}.{key}"));
                match actual_properties.get(key) {
                    None => {
                        if !gap {
                            failures.push(format!("{name}.{key}: Rust 侧缺少该参数"));
                        }
                    }
                    Some(actual) => {
                        if gap {
                            continue;
                        }
                        if actual.get("type") != expected.get("type") {
                            failures.push(format!(
                                "{name}.{key}: type 不一致 expected={} actual={}",
                                expected.get("type").unwrap_or(&Value::Null),
                                actual.get("type").unwrap_or(&Value::Null)
                            ));
                        }
                        if actual.get("description") != expected.get("description") {
                            failures.push(format!("{name}.{key}: description 不一致"));
                        }
                        if let Some(enum_values) = expected.get("enum") {
                            if actual.get("enum") != Some(enum_values) {
                                failures.push(format!("{name}.{key}: enum 不一致"));
                            }
                        }
                        // 缺省值也是模型可见契约的一部分：`default` 声明与运行期读取口径漂移时，
                        // 模型看到的默认行为会和实际拦截行为对不上。
                        if actual.get("default") != expected.get("default") {
                            failures.push(format!(
                                "{name}.{key}: default 不一致 expected={} actual={}",
                                expected.get("default").unwrap_or(&Value::Null),
                                actual.get("default").unwrap_or(&Value::Null)
                            ));
                        }
                    }
                }
            }
            for key in actual_properties.keys() {
                if !expected_properties.contains_key(key) {
                    failures.push(format!("{name}.{key}: Rust 侧多出该参数"));
                }
            }
        }

        assert!(
            failures.is_empty(),
            "工具定义与对照表不一致：\n{}",
            failures.join("\n")
        );
    }
}

// ==================== Edit 结果对照表 ====================

mod edit_result_parity_tests {
    use super::*;

    /// 行为对照表（数据见 core-rs/fixtures/）。
    ///
    /// TS 侧测试断言「本表 == `EditTool` 的真实输出（`mapToolResultToToolResultBlockParam`）」；
    /// 这里断言「Rust 的 `run_edit` == 本表」。重点是 `(+N, -M)` 必须按 diff 口径计算
    /// （diff 最短编辑脚本口径），而不是「old/new 行数 × 替换次数」。
    const FIXTURE: &str = include_str!("../fixtures/editResult.json");

    #[test]
    fn matches_the_shared_edit_result_table() {
        let fixture: Value = serde_json::from_str(FIXTURE).expect("对照表必须是合法 JSON");
        let cases = fixture
            .get("cases")
            .and_then(Value::as_array)
            .expect("对照表缺少 cases");
        assert!(!cases.is_empty(), "对照表不能为空");

        let sandbox = Sandbox::new("tools-edit-parity");
        let ctx = context(&sandbox);
        let mut failures: Vec<String> = Vec::new();

        let workspace = sandbox.workspace.to_string_lossy().to_string();
        for case in cases {
            let name = case
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("<unnamed>");
            let content = case.get("content").and_then(Value::as_str).unwrap_or("");
            let relative = case.get("file").and_then(Value::as_str).unwrap_or("a.txt");
            let missing = case
                .get("missing")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if !missing {
                sandbox.write_file(relative, content);
                // 对照表只锁工具输出，不关心读取前置（specs/038）：先 seed 一次，
                // 让每个场景从「模型已读过」的状态开始
                sandbox.seed_read("s-tools", relative);
            }
            let mut input = case.get("args").cloned().unwrap_or(json!({}));
            input["file_path"] = json!(relative);
            let outcome = execute("Edit", &input, &ctx);
            // 对照表用 `__CWD__` 占位；错误文案里的绝对路径与分隔符统一归一化
            let actual = text(&outcome)
                .replace(&workspace, "__CWD__")
                .replace('\\', "/");
            let expected = case
                .get("expected")
                .and_then(Value::as_str)
                .or_else(|| case.get("error").and_then(Value::as_str))
                .unwrap_or("<missing expectation>");
            if actual != expected {
                failures.push(format!(
                    "{name}: 输出与对照表不一致\n  期望: {expected:?}\n  实际: {actual:?}"
                ));
                continue;
            }
            // startLine / endLine 也要一致（UI 跳转用）
            if let Some(expected_start) = case.get("expectedStartLine").and_then(Value::as_u64) {
                let extra = outcome.extra();
                let actual_start = extra
                    .as_ref()
                    .and_then(|map| map.get("startLine"))
                    .and_then(Value::as_u64);
                let actual_end = extra
                    .as_ref()
                    .and_then(|map| map.get("endLine"))
                    .and_then(Value::as_u64);
                let expected_end = case.get("expectedEndLine").and_then(Value::as_u64);
                if actual_start != Some(expected_start) || actual_end != expected_end {
                    failures.push(format!(
                        "{name}: startLine/endLine 不一致（期望 {expected_start:?}-{expected_end:?}，实际 {actual_start:?}-{actual_end:?}）"
                    ));
                }
            }
        }

        assert!(
            failures.is_empty(),
            "Edit 结果与对照表不一致：\n{}",
            failures.join("\n")
        );
    }
}

// ==================== 工具结果对照表 ====================

mod tool_result_parity_tests {
    use super::*;

    /// 行为对照表（数据见 core-rs/fixtures/）。
    ///
    /// 断言「Rust 的
    /// `tools::execute` == 本表」。覆盖入参边界（空串视为缺参、Read 的 `path` 回退）、
    /// Read 的窗口 / 行数 / 字节 / 大小上限，与关键成功路径的 tool_result 文本。
    const FIXTURE: &str = include_str!("../fixtures/toolResult.json");

    /// `files` 的值可以是字符串，也可以是 `{ repeat, count, eol, trailingEol }` 生成器
    /// （与 `scripts/gen-tool-result-parity.mjs` 的 `fileContent` 同一规则）：
    /// 大文件不必写进对照表。
    fn fixture_file_content(value: &Value) -> String {
        if let Some(text) = value.as_str() {
            return text.to_string();
        }
        let repeat = value.get("repeat").and_then(Value::as_str).unwrap_or("");
        let count = value.get("count").and_then(Value::as_u64).unwrap_or(0);
        let eol = value.get("eol").and_then(Value::as_str).unwrap_or("\n");
        let trailing_eol = value
            .get("trailingEol")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let mut out = String::new();
        for index in 0..count {
            out.push_str(repeat);
            if index + 1 < count || trailing_eol {
                out.push_str(eol);
            }
        }
        out
    }

    #[test]
    fn matches_the_shared_tool_result_table() {
        let fixture: Value = serde_json::from_str(FIXTURE).expect("对照表必须是合法 JSON");
        let cases = fixture
            .get("cases")
            .and_then(Value::as_array)
            .expect("对照表缺少 cases");
        assert!(!cases.is_empty(), "对照表不能为空");

        let has_ripgrep = ripgrep_available();
        let mut failures: Vec<String> = Vec::new();
        let mut skipped = 0usize;

        for case in cases {
            let name = case
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("<unnamed>");
            let tool = case.get("tool").and_then(Value::as_str).unwrap_or("");
            if !has_ripgrep && (tool == "Grep" || tool == "Glob") {
                skipped += 1;
                continue;
            }

            // 每个用例一个干净的沙箱：写入的临时文件不跨用例污染。
            let sandbox = Sandbox::new("tools-result-parity");
            sandbox.point_extension_at_repo();
            if let Some(files) = case.get("files").and_then(Value::as_object) {
                for (relative, content) in files {
                    sandbox.write_file(relative, &fixture_file_content(content));
                }
            }
            // 二进制夹具（xlsx 等）：按仓库相对路径拷进沙箱
            if let Some(binaries) = case.get("binaryFiles").and_then(Value::as_object) {
                for (relative, source) in binaries {
                    let source = source.as_str().unwrap_or_default();
                    let target = sandbox.workspace.join(relative);
                    if let Some(parent) = target.parent() {
                        std::fs::create_dir_all(parent).expect("create binary parent");
                    }
                    std::fs::copy(repo_root().join(source), &target).expect("copy binary fixture");
                }
            }
            let input = case.get("input").cloned().unwrap_or(json!({}));
            // 对照表只锁工具输出，不关心读取前置（specs/038）：用例显式声明读过哪个
            // 文件，就按声明 seed；没声明的（新建 / 从未读）保持守卫的真实行为。
            if let Some(reads) = case.get("seedReads").and_then(Value::as_array) {
                for relative in reads.iter().filter_map(Value::as_str) {
                    sandbox.seed_read("s-tools", relative);
                }
            }
            let outcome = execute(tool, &input, &context(&sandbox));
            let actual = text(&outcome).to_string();
            let expected = case
                .get("expected")
                .and_then(Value::as_str)
                .or_else(|| case.get("expectedError").and_then(Value::as_str))
                .unwrap_or("<missing expectation>");
            if actual != expected {
                failures.push(format!(
                    "{name}: 输出与对照表不一致\n  期望: {expected:?}\n  实际: {actual:?}"
                ));
            }
        }

        if skipped > 0 {
            eprintln!("skip {skipped} 条 Grep / Glob 用例（缺少 ripgrep 产物）");
        }
        assert!(
            failures.is_empty(),
            "工具结果与对照表不一致：\n{}",
            failures.join("\n")
        );
    }
}

mod binary_detection_parity_tests {
    use super::*;

    /// 行为对照表（数据见 core-rs/fixtures/）。
    ///
    /// TS 侧测试断言「本表 == `isbinaryfile` 的真实结果」；这里断言
    /// 「Rust 的 `is_binary_content` == 本表」。
    const FIXTURE: &str = include_str!("../fixtures/binaryDetection.json");

    #[test]
    fn matches_the_shared_binary_detection_table() {
        let fixture: Value = serde_json::from_str(FIXTURE).expect("对照表必须是合法 JSON");
        let cases = fixture
            .get("cases")
            .and_then(Value::as_array)
            .expect("对照表缺少 cases");
        assert!(!cases.is_empty(), "对照表不能为空");
        let mut failures: Vec<String> = Vec::new();
        for case in cases {
            let name = case
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("<unnamed>");
            let hex = case.get("hex").and_then(Value::as_str).unwrap_or("");
            let expected = case
                .get("expected")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let bytes = decode_hex(hex);
            let actual = is_binary_content(&bytes);
            if actual != expected {
                failures.push(format!(
                    "{name}: 期望 binary={expected}，实际 binary={actual}（{} 字节）",
                    bytes.len()
                ));
            }
        }
        assert!(
            failures.is_empty(),
            "二进制判定与对照表不一致：\n{}",
            failures.join("\n")
        );
    }
}

// ==================== Read 图片合法性校验对照表 ====================

mod image_validation_parity_tests {
    use super::*;

    /// 行为对照表（数据见 core-rs/fixtures/）。
    ///
    /// TS 侧测试断言「本表 == `validateImageBytes` 的真实结果」；这里断言
    /// 「Rust 的 `image_validation_failure` == 本表」。
    const FIXTURE: &str = include_str!("../fixtures/imageValidation.json");

    #[test]
    fn matches_the_shared_image_validation_table() {
        let fixture: Value = serde_json::from_str(FIXTURE).expect("对照表必须是合法 JSON");
        let cases = fixture
            .get("cases")
            .and_then(Value::as_array)
            .expect("对照表缺少 cases");
        assert!(!cases.is_empty(), "对照表不能为空");
        let mut failures: Vec<String> = Vec::new();
        for case in cases {
            let name = case
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("<unnamed>");
            let media_type = case.get("mediaType").and_then(Value::as_str).unwrap_or("");
            let hex = case.get("hex").and_then(Value::as_str).unwrap_or("");
            // expected 为 null 表示通过
            let expected = case.get("expected").and_then(Value::as_str);
            let bytes = decode_hex(hex);
            let actual = image_validation_failure(&bytes, media_type);
            if actual != expected {
                failures.push(format!(
                    "{name}: 期望 {expected:?}，实际 {actual:?}（{} 字节）",
                    bytes.len()
                ));
            }
        }
        assert!(
            failures.is_empty(),
            "图片合法性校验与对照表不一致：\n{}",
            failures.join("\n")
        );
    }
}

mod png_text_chunk_strip_parity_tests {
    use super::*;

    /// 行为对照表（数据见 core-rs/fixtures/）。
    ///
    /// TS 侧测试断言「本表 == `stripPngTextChunks` 的真实结果」；这里断言
    /// 「Rust 的 `strip_png_text_chunks` == 本表」。
    const FIXTURE: &str = include_str!("../fixtures/pngTextChunkStrip.json");

    #[test]
    fn matches_the_shared_png_text_chunk_strip_table() {
        let fixture: Value = serde_json::from_str(FIXTURE).expect("对照表必须是合法 JSON");
        let cases = fixture
            .get("cases")
            .and_then(Value::as_array)
            .expect("对照表缺少 cases");
        assert!(!cases.is_empty(), "对照表不能为空");
        let mut failures: Vec<String> = Vec::new();
        for case in cases {
            let name = case
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("<unnamed>");
            let hex = case.get("hex").and_then(Value::as_str).unwrap_or("");
            let expected = decode_hex(
                case.get("expectedHex")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
            );
            match strip_png_text_chunks(&decode_hex(hex)) {
                Ok(payload) if payload == expected => {}
                Ok(payload) => failures.push(format!(
                    "{name}: 剥离结果不符（{} 字节，期望 {} 字节）",
                    payload.len(),
                    expected.len()
                )),
                Err(reason) => failures.push(format!("{name}: 剥离失败（{reason}）")),
            }
        }
        assert!(
            failures.is_empty(),
            "PNG 文本块剥离与对照表不一致：\n{}",
            failures.join("\n")
        );
    }

    #[test]
    fn read_strips_png_text_chunks_from_the_image_block() {
        // 工具端到端：Read 发出的 image block 载荷是剥离后的字节，磁盘文件不动
        let sandbox = Sandbox::new("tools-read-png-text-chunk");
        let fixture: Value = serde_json::from_str(FIXTURE).expect("对照表必须是合法 JSON");
        let case = fixture["cases"]
            .as_array()
            .and_then(|cases| cases.iter().find(|case| case["name"] == "png-text-chunk"))
            .expect("对照表缺少 png-text-chunk");
        let input = decode_hex(case["hex"].as_str().expect("hex"));
        let expected = decode_hex(case["expectedHex"].as_str().expect("expectedHex"));
        assert_ne!(input, expected, "用例本身应含可剥离的文本块");

        std::fs::write(sandbox.workspace.join("shot.png"), &input).unwrap();
        let outcome = execute(
            "Read",
            &json!({ "file_path": "shot.png" }),
            &context(&sandbox),
        );
        assert_eq!(
            outcome.blocks(),
            Some(&json!([{
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": "image/png",
                    "data": base64_encode(&expected),
                },
            }]))
        );
        // 磁盘文件不被改写
        assert_eq!(
            std::fs::read(sandbox.workspace.join("shot.png")).unwrap(),
            input
        );
    }

    #[test]
    fn read_keeps_non_png_payloads_untouched() {
        // 非 PNG 图片（JPEG / GIF / WebP / BMP）的载荷逐字节原样：样本取自
        // `imageValidation.json`（valid 用例），与校验测试同一份字节来源。
        const IMAGE_FIXTURE: &str = include_str!("../fixtures/imageValidation.json");
        let sandbox = Sandbox::new("tools-read-non-png-payload");
        let fixture: Value = serde_json::from_str(IMAGE_FIXTURE).expect("对照表必须是合法 JSON");
        let cases = fixture
            .get("cases")
            .and_then(Value::as_array)
            .expect("对照表缺少 cases");
        for (name, file_name, media_type) in [
            ("jpeg-valid", "photo.jpg", "image/jpeg"),
            ("gif-valid", "anim.gif", "image/gif"),
            ("webp-valid", "shot.webp", "image/webp"),
            ("bmp-valid", "old.bmp", "image/bmp"),
        ] {
            let case = cases
                .iter()
                .find(|case| case["name"] == name)
                .expect("对照表缺少样本");
            let bytes = decode_hex(case["hex"].as_str().expect("hex"));
            std::fs::write(sandbox.workspace.join(file_name), &bytes).unwrap();
            let outcome = execute(
                "Read",
                &json!({ "file_path": file_name }),
                &context(&sandbox),
            );
            assert_eq!(
                outcome.blocks(),
                Some(&json!([{
                    "type": "image",
                    "source": {
                        "type": "base64",
                        "media_type": media_type,
                        "data": base64_encode(&bytes),
                    },
                }])),
                "{name} 的载荷被改写"
            );
        }
    }
}

#[test]
fn read_treats_text_content_with_an_image_extension_as_text() {
    // 图片分支在 `isbinaryfile` 之内——扩展名像图片但内容是文本时按文本读。
    let sandbox = Sandbox::new("tools-read-image-ext-text");
    sandbox.write_file("notes.png", "just text\nsecond line\n");
    let outcome = execute(
        "Read",
        &json!({ "file_path": "notes.png" }),
        &context(&sandbox),
    );
    assert!(!outcome.is_error(), "got {}", text(&outcome));
    assert!(outcome.blocks().is_none(), "不应返回 image block");
    assert_eq!(text(&outcome), "1|just text\n2|second line\n3|");
}

#[test]
fn read_reports_binary_files_that_are_not_images() {
    let sandbox = Sandbox::new("tools-read-binary");
    let bytes: Vec<u8> = vec![0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09];
    std::fs::write(sandbox.workspace.join("blob.bin"), &bytes).unwrap();
    let outcome = execute(
        "Read",
        &json!({ "file_path": "blob.bin" }),
        &context(&sandbox),
    );
    assert_eq!(
        text(&outcome),
        "Cannot read binary file: blob.bin. This tool only supports text and common image files."
    );
}

#[test]
fn read_keeps_the_image_size_guard_inside_the_binary_branch() {
    // 图片大小上限（15MB）只在内容确实是二进制时生效；文本内容不触发该上限。
    let sandbox = Sandbox::new("tools-read-image-size");
    let mut bytes: Vec<u8> = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    bytes.resize((READ_MAX_IMAGE_BYTES + 1) as usize, 0x01);
    std::fs::write(sandbox.workspace.join("huge.png"), &bytes).unwrap();
    let outcome = execute(
        "Read",
        &json!({ "file_path": "huge.png" }),
        &context(&sandbox),
    );
    assert!(
        text(&outcome).starts_with("Image file too large to read: huge.png"),
        "got {}",
        text(&outcome)
    );
}

// ==================== JS 口径对等（toFixed / UTF-16） ====================

#[test]
fn format_file_size_matches_javascript_to_fixed() {
    // JS `(1280/1024).toFixed(1) === "1.3"`；Rust 的 `{:.1}` 会给 "1.2"（四舍六入五成双）。
    assert_eq!(format_file_size(1280), "1.3 KB");
    assert_eq!(format_file_size(2304), "2.3 KB");
    assert_eq!(format_file_size(3328), "3.3 KB");
    assert_eq!(format_file_size(262400), "256.3 KB");
    // 非平局值保持四舍五入
    assert_eq!(format_file_size(1536), "1.5 KB");
    assert_eq!(format_file_size(1024), "1.0 KB");
    assert_eq!(format_file_size(1023), "1023 B");
    assert_eq!(format_file_size(1024 * 1024), "1.0 MB");
    assert_eq!(format_file_size(1024 * 1024 + 256 * 1024), "1.3 MB");
}

#[test]
fn validate_input_rejects_empty_and_overlong_bash_commands() {
    // Bash 入参校验文案
    assert_eq!(
        validate_input(
            "Bash",
            &json!({ "command": "", "description": "test command" }),
            "."
        )
        .as_deref(),
        Some("Command cannot be empty")
    );
    assert_eq!(
        validate_input(
            "Bash",
            &json!({ "command": "   ", "description": "test command" }),
            "."
        )
        .as_deref(),
        Some("Command cannot be empty")
    );
    assert_eq!(
        validate_input("Bash", &json!({ "command": "a".repeat(10_001) }), ".").as_deref(),
        Some("Command is too long (max 10000 characters)")
    );
    // 10000 是允许的上界
    assert!(validate_input("Bash", &json!({ "command": "a".repeat(10_000) }), ".").is_none());
    assert!(validate_input(
        "Bash",
        &json!({ "command": "echo hi", "description": "test command" }),
        "."
    )
    .is_none());
    // 缺 command 不在这里判（交给权限层的 deny）
    assert!(validate_input("Bash", &json!({}), ".").is_none());
    // 其它工具没有 validateInput
    assert!(validate_input("Read", &json!({}), ".").is_none());
}

#[test]
fn clamp_output_counts_utf16_code_units() {
    // 每个 emoji 是 2 个 UTF-16 code unit（JS `.length` 口径）。
    let emoji = "😀".repeat(10); // 10 字符 / 20 code unit
    let clamped = util::clamp_output(&emoji, 4, 4);
    // 头部 4 code unit = 2 个 emoji，尾部同样；省略 20 - 8 = 12
    assert_eq!(clamped, "😀😀\n... (12 chars omitted) ...\n😀😀");
}

#[test]
fn cap_tool_result_uses_utf16_length_threshold() {
    let sandbox = Sandbox::new("tools-cap-utf16");
    let project = sandbox.workspace.to_string_lossy().to_string();
    // 2000 个 emoji = 4000 code unit ≤ 4096 → 原样返回
    let short = "😀".repeat(2000);
    assert_eq!(cap_tool_result(&short, "s1", &project, "Bash"), short);
    // 2100 个 emoji = 4200 code unit > 4096 → 落盘并返回预览消息
    let long = "😀".repeat(2100);
    let capped = cap_tool_result(&long, "s1", &project, "Bash");
    assert!(
        capped.starts_with("<persisted-output>"),
        "got {}",
        &capped[..40.min(capped.len())]
    );
    assert!(capped.contains("chars omitted"));
}

#[test]
fn cap_tool_result_does_not_persist_read_results() {
    // Read 的结果窗口本身就是完整的：超过 4K 也原样返回，不落盘（续读靠 footer 的 offset）。
    let sandbox = Sandbox::new("tools-cap-read");
    let project = sandbox.workspace.to_string_lossy().to_string();
    let text = "1|".to_string() + &"a".repeat(MAX_RESULT_SIZE_CHARS);
    assert!(util::utf16_len(&text) > MAX_RESULT_SIZE_CHARS);
    assert_eq!(cap_tool_result(&text, "s1", &project, "Read"), text);
    assert!(
        !config::project_conversation_dir(&project)
            .map(|dir| dir.join("tool-results").is_dir())
            .unwrap_or(false),
        "Read 不应创建 tool-results 目录"
    );
}

// ==================== 入参 schema 校验对等（Zod safeParse） ====================

/// 两侧共用 `core-rs/fixtures/toolInputValidation.json`：
/// TS 侧 `toolInputValidationParity.test.ts` 用真实 Zod schema 产出对照表，
/// 这里用 `tool_input::parse_input` 断言结果（错误文案 + 规范化数据）逐条一致。
#[test]
fn tool_input_validation_parity_tests() {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/toolInputValidation.json");
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("读取 {} 失败: {err}", path.display()));
    let fixture: Value = serde_json::from_str(&raw).expect("对照表不是合法 JSON");
    let cases = fixture["cases"].as_array().expect("cases 不是数组");
    assert!(!cases.is_empty(), "对照表为空");

    for case in cases {
        let name = case["name"].as_str().unwrap_or("");
        let tool = case["tool"].as_str().unwrap_or("");
        let input = &case["input"];
        let result = crate::tool_input::parse_input(tool, input);
        match case["error"].as_str() {
            Some(expected) => {
                let actual = result
                    .err()
                    .unwrap_or_else(|| panic!("{name}（{tool}）：期望校验失败，实际通过"));
                assert_eq!(
                    actual, expected,
                    "{name}（{tool}）：错误文案不一致\n实际:\n{actual}\n期望:\n{expected}"
                );
            }
            None => {
                let actual = result.unwrap_or_else(|err| {
                    panic!("{name}（{tool}）：期望校验通过，实际失败:\n{err}")
                });
                assert_eq!(
                    &actual, &case["parsed"],
                    "{name}（{tool}）：规范化数据不一致"
                );
            }
        }
    }
}

// ==================== JS 语义对照表 ====================

mod js_parity_tests {
    use super::*;

    /// 行为对照表数据在 `core-rs/fixtures/js.json`：
    /// 这里断言「Rust 的 `format_file_size` / `clamp_output` / `validate_input`
    /// == 本表」。任一侧偏离都会失败。
    const FIXTURE: &str = include_str!("../fixtures/js.json");

    #[test]
    fn matches_the_shared_js_semantics_table() {
        let fixture: Value = serde_json::from_str(FIXTURE).expect("对照表必须是合法 JSON");

        // ---- formatFileSize：`toFixed(1)` 的四舍五入口径 ----
        let file_sizes = fixture["fileSizes"].as_array().expect("缺少 fileSizes");
        assert!(!file_sizes.is_empty(), "fileSizes 不能为空");
        for case in file_sizes {
            let bytes = case["bytes"].as_u64().expect("bytes 必须是整数");
            let expected = case["expected"].as_str().expect("expected 必须是字符串");
            assert_eq!(
                format_file_size(bytes),
                expected,
                "formatFileSize({bytes}) 与对照表不一致"
            );
        }

        // ---- generateHeadTailPreview / capResultContent：UTF-16 code unit 口径 ----
        let clamps = fixture["clamps"].as_array().expect("缺少 clamps");
        assert!(!clamps.is_empty(), "clamps 不能为空");
        for case in clamps {
            let name = case["name"].as_str().unwrap_or("<unnamed>");
            let text = case["text"].as_str().expect("text 必须是字符串");
            let head = case["head"].as_u64().expect("head") as usize;
            let tail = case["tail"].as_u64().expect("tail") as usize;
            let expected = case["expected"].as_str().expect("expected 必须是字符串");
            let expected_has_more = case["hasMore"].as_bool().expect("hasMore 必须是布尔");
            assert_eq!(
                crate::util::clamp_output(text, head, tail),
                expected,
                "{name}：前 {head} + 后 {tail} 预览与对照表不一致"
            );
            assert_eq!(
                crate::util::utf16_len(text) > head + tail,
                expected_has_more,
                "{name}：hasMore 判定与对照表不一致"
            );
        }

        // ---- Bash validateInput：非空 + 长度上限 ----
        let bash_cases = fixture["bashValidation"]
            .as_array()
            .expect("缺少 bashValidation");
        assert!(!bash_cases.is_empty(), "bashValidation 不能为空");
        for case in bash_cases {
            let name = case["name"].as_str().unwrap_or("<unnamed>");
            let command = case["command"].as_str().expect("command 必须是字符串");
            let expected = case["expected"].as_str().map(str::to_string);
            assert_eq!(
                validate_input("Bash", &json!({ "command": command }), "."),
                expected,
                "{name}：Bash validateInput 与对照表不一致"
            );
        }
    }
}

#[test]
fn bash_validate_input_uses_js_whitespace() {
    // U+0085 不是 JS 空白 → 命令合法；U+FEFF 是 JS 空白 → 空命令
    assert_eq!(
        validate_input(
            "Bash",
            &json!({ "command": "\u{85}", "description": "test command" }),
            "."
        ),
        None
    );
    assert_eq!(
        validate_input(
            "Bash",
            &json!({ "command": "\u{feff}", "description": "test command" }),
            "."
        ),
        Some("Command cannot be empty".to_string())
    );
}

/// ripgrep 失败时的文案按 Node `execFile` 错误口径：
/// `Command failed: <rg> <args...>\n<stderr>`（参数顺序、`--`/`--color` 都不能多）。
#[test]
fn grep_failure_matches_node_exec_file_message() {
    if !ripgrep_available() {
        return;
    }
    let sandbox = Sandbox::new("tools-grep-error-message");
    sandbox.point_extension_at_repo();
    let outcome = execute("Grep", &json!({ "pattern": "[" }), &context(&sandbox));
    let actual = text(&outcome);
    let search = sandbox.workspace.to_string_lossy().to_string();
    // 不绑定 rg 的绝对路径（`ripgrep_path()` 读全局宿主环境，测试并发下可能被改写），
    // 只锁 Node `execFile` 的格式、参数顺序与搜索根位置。
    assert!(actual.starts_with("Command failed: "), "got {actual}");
    assert!(
        actual.contains(&format!(
            " --hidden --glob !.git --glob !.svn --glob !.hg --glob !.bzr --glob !.jj --glob !.sl --max-columns 500 -l [ {search}\n"
        )),
        "got {actual}"
    );
    assert!(actual.contains("regex parse error"), "got {actual}");
}
