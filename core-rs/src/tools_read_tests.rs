//! Read 工具：文本 / 图片 / xlsx / base64
//!
//! 夹具（`context` / `text` / `decode_hex` 等）在 `tools_tests.rs`，这里只装用例。

use super::tests::*;
use super::*;
use crate::test_support::{minimal_png_bytes, Sandbox};
use serde_json::json;

#[test]
fn read_returns_images_as_base64() {
    let sandbox = Sandbox::new("tools-read-image");
    let bytes = minimal_png_bytes();
    let path = sandbox.workspace.join("pic.png");
    std::fs::write(&path, &bytes).unwrap();

    let outcome = execute(
        "Read",
        &json!({ "file_path": "pic.png" }),
        &context(&sandbox),
    );
    assert!(!outcome.is_error());
    // 图片以 image content block 返回（不是把 base64 拼成文本）
    assert_eq!(
        outcome.blocks(),
        Some(&json!([{
            "type": "image",
            "source": {
                "type": "base64",
                "media_type": "image/png",
                "data": base64_encode(&bytes),
            },
        }]))
    );
}

#[test]
fn read_recognises_every_supported_image_extension() {
    for (name, media_type) in [
        ("a.png", "image/png"),
        ("a.PNG", "image/png"),
        ("a.jpg", "image/jpeg"),
        ("a.jpeg", "image/jpeg"),
        ("a.gif", "image/gif"),
        ("a.webp", "image/webp"),
        ("a.bmp", "image/bmp"),
    ] {
        assert_eq!(
            is_image_extension(Path::new(name)),
            Some(media_type),
            "extension of {name}"
        );
    }
    assert_eq!(is_image_extension(Path::new("a.txt")), None);
    assert_eq!(is_image_extension(Path::new("noext")), None);
}

#[test]
fn read_rejects_image_content_that_does_not_match_its_extension() {
    // 内容是 JPEG，扩展名是 .png：不发非法 image block，直接报错。
    let sandbox = Sandbox::new("tools-read-image-mismatch");
    let bytes = decode_hex("ffd8ffe000104a46494600010100000100010000ffd9");
    std::fs::write(sandbox.workspace.join("bad.png"), &bytes).unwrap();
    let outcome = execute(
        "Read",
        &json!({ "file_path": "bad.png" }),
        &context(&sandbox),
    );
    assert_eq!(
        text(&outcome),
        "Invalid image file: bad.png. The content is not a valid image/png image (file signature does not match the format)."
    );
}

#[test]
fn read_rejects_truncated_images() {
    // PNG 块头声明 13 字节数据，文件在中途结束
    let sandbox = Sandbox::new("tools-read-image-truncated");
    let bytes = decode_hex("89504e470d0a1a0a0000000d4948445200000001");
    std::fs::write(sandbox.workspace.join("cut.png"), &bytes).unwrap();
    let outcome = execute(
        "Read",
        &json!({ "file_path": "cut.png" }),
        &context(&sandbox),
    );
    assert_eq!(
        text(&outcome),
        "Invalid image file: cut.png. The content is not a valid image/png image (declared length exceeds the actual file size)."
    );
}

#[test]
fn read_truncates_overlong_lines_and_huge_files() {
    let sandbox = Sandbox::new("tools-read-truncate");
    sandbox.write_file(
        "long.txt",
        &format!("{}\n", "x".repeat(READ_MAX_LINE_CHARS + 500)),
    );
    let outcome = execute(
        "Read",
        &json!({ "file_path": "long.txt" }),
        &context(&sandbox),
    );
    let rendered = text(&outcome);
    let marker = format!("... (line truncated to {READ_MAX_LINE_CHARS} chars)");
    let truncated = format!("{}{}", "x".repeat(READ_MAX_LINE_CHARS), marker);
    // 末尾空行也占一行
    assert_eq!(rendered, format!("1|{truncated}\n2|"));

    // 结果（行号前缀 + 正文 + footer）超过 10K code unit 时提前收尾，并给出
    // `Output capped.` 续读提示。每行 99 字符 + `N|` 前缀 + 换行约 103 个 code unit，
    // 约百行后越过 `READ_MAX_RESULT_CHARS`。
    let line = format!("{}\n", "a".repeat(99));
    sandbox.write_file("huge.txt", &line.repeat(3000));
    let huge = execute(
        "Read",
        &json!({ "file_path": "huge.txt", "limit": 2000 }),
        &context(&sandbox),
    );
    let rendered = text(&huge);
    assert!(
        rendered.contains("(Output capped. Showing lines 1-"),
        "缺少 Output capped footer: {}",
        &rendered[rendered.len().saturating_sub(120)..]
    );
    assert!(rendered.ends_with("to continue.)"), "footer 不完整");
    assert!(
        util::utf16_len(&rendered) <= READ_MAX_RESULT_CHARS,
        "结果应被 {READ_MAX_RESULT_CHARS} code unit 上限截住，实际 {}",
        util::utf16_len(&rendered)
    );
    // 截断落在整行边界：每一行都是完整的 99 个 `a`，没有半行
    let body = rendered.split("\n(").next().unwrap();
    for rendered_line in body.split('\n') {
        let text = rendered_line.split_once('|').expect("行号前缀").1;
        assert_eq!(text.len(), 99, "截断点不在整行边界：{rendered_line}");
    }
}

// ==================== Read：xlsx ====================

#[test]
fn read_xlsx_formats_rows_like_spec() {
    let sandbox = Sandbox::new("tools-read-xlsx");
    write_minimal_xlsx(
        &sandbox.workspace.join("a.xlsx"),
        "People",
        &[
            vec![
                XlsxCell::Text("Name"),
                XlsxCell::Text("Age"),
                XlsxCell::Text("Score"),
            ],
            vec![
                XlsxCell::Text("Alice"),
                XlsxCell::Number(30.0),
                XlsxCell::Number(95.5),
            ],
            // 空行被过滤
            vec![],
            vec![
                XlsxCell::Text("Bob"),
                XlsxCell::Number(25.0),
                XlsxCell::Number(88.0),
            ],
        ],
    );
    let outcome = execute(
        "Read",
        &json!({ "file_path": "a.xlsx" }),
        &context(&sandbox),
    );
    assert!(!outcome.is_error(), "got {}", text(&outcome));
    assert_eq!(
        text(&outcome),
        "1|Row 1: Name  | Age | Score\n2|Row 2: Alice | 30  | 95.5 \n3|Row 3: Bob   | 25  | 88   "
    );
}

#[test]
fn read_xlsx_reports_a_missing_sheet() {
    let sandbox = Sandbox::new("tools-read-xlsx-sheet");
    write_minimal_xlsx(
        &sandbox.workspace.join("a.xlsx"),
        "People",
        &[vec![XlsxCell::Text("x")]],
    );
    let outcome = execute(
        "Read",
        &json!({ "file_path": "a.xlsx", "sheet": "Missing" }),
        &context(&sandbox),
    );
    assert_eq!(
        text(&outcome),
        "1|Sheet \"Missing\" not found. Available sheets: People"
    );
}

#[test]
fn read_xlsx_respects_offset_and_limit() {
    let sandbox = Sandbox::new("tools-read-xlsx-window");
    write_minimal_xlsx(
        &sandbox.workspace.join("a.xlsx"),
        "People",
        &[
            vec![
                XlsxCell::Text("Name"),
                XlsxCell::Text("Age"),
                XlsxCell::Text("Score"),
            ],
            vec![
                XlsxCell::Text("Alice"),
                XlsxCell::Number(30.0),
                XlsxCell::Number(95.5),
            ],
            vec![
                XlsxCell::Text("Bob"),
                XlsxCell::Number(25.0),
                XlsxCell::Number(88.0),
            ],
        ],
    );
    let outcome = execute(
        "Read",
        &json!({ "file_path": "a.xlsx", "offset": 2, "limit": 1 }),
        &context(&sandbox),
    );
    // 列宽按**窗口内**的行计算
    assert_eq!(
        text(&outcome),
        "2|Row 2: Alice | 30 | 95.5\n(Showing lines 2-2 of 3. Use offset=3 to continue.)"
    );
}

#[test]
fn read_xlsx_renders_booleans_like_javascript() {
    let sandbox = Sandbox::new("tools-read-xlsx-bool");
    write_minimal_xlsx(
        &sandbox.workspace.join("a.xlsx"),
        "Flags",
        &[vec![XlsxCell::Bool(true), XlsxCell::Bool(false)]],
    );
    let outcome = execute(
        "Read",
        &json!({ "file_path": "a.xlsx" }),
        &context(&sandbox),
    );
    assert_eq!(text(&outcome), "1|Row 1: true | false");
}

#[test]
fn read_xlsx_keeps_iso_dates_as_text() {
    // 有意保留的差异：SheetJS 读 `t="d"` 单元格时会带约 43 秒的系统性偏移，
    // 原样输出单元格里的 ISO 文本。
    let sandbox = Sandbox::new("tools-read-xlsx-iso");
    write_minimal_xlsx(
        &sandbox.workspace.join("a.xlsx"),
        "S",
        &[vec![XlsxCell::Iso("2024-01-02T03:04:05Z")]],
    );
    let outcome = execute(
        "Read",
        &json!({ "file_path": "a.xlsx" }),
        &context(&sandbox),
    );
    assert_eq!(text(&outcome), "1|Row 1: 2024-01-02T03:04:05Z");
}

#[test]
fn xlsx_cells_and_columns_match_javascript_semantics() {
    // 数字格式化走 ECMAScript 口径
    assert_eq!(js_number_string(30.0), "30");
    assert_eq!(js_number_string(95.5), "95.5");
    assert_eq!(js_number_string(1e21), "1e+21");
    assert_eq!(js_number_string(1e-7), "1e-7");
    assert_eq!(js_number_string(f64::NAN), "NaN");
    // String(cell ?? '')
    assert_eq!(js_cell_string(&json!(true)), "true");
    assert_eq!(js_cell_string(&json!(false)), "false");
    assert_eq!(js_cell_string(&json!(95.5)), "95.5");
    assert_eq!(js_cell_string(&Value::String(String::new())), "");

    // 空行过滤 + 尾部空列裁剪
    let data = vec![
        vec![json!("a"), json!("")],
        vec![json!("b"), json!("")],
        vec![json!(""), json!("")],
    ];
    assert_eq!(
        format_xlsx_data(&data, None, None),
        "1|Row 1: a\n2|Row 2: b"
    );
}

#[test]
fn base64_encode_matches_rfc4648() {
    assert_eq!(base64_encode(b""), "");
    assert_eq!(base64_encode(b"f"), "Zg==");
    assert_eq!(base64_encode(b"fo"), "Zm8=");
    assert_eq!(base64_encode(b"foo"), "Zm9v");
    assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
    assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
    assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    assert_eq!(base64_encode(&[0xff, 0xfe, 0xfd]), "//79");
    assert_eq!(base64_encode(&[0x00, 0x00, 0x00]), "AAAA");
}

// ==================== Write ====================
