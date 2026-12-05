use super::*;

/// `core-rs/fixtures/coreTextKeys.json` 是键集合的对照表：这里校验常量与它一致。
/// webview 词典（`src/webview/i18n/`）按键字符串取翻译。
const FIXTURE: &str = include_str!("../fixtures/coreTextKeys.json");

#[test]
fn core_text_keys_match_the_shared_fixture() {
    let expected: Vec<String> = serde_json::from_str(FIXTURE).expect("parse coreTextKeys.json");
    let actual: Vec<String> = CORE_TEXT_KEYS.iter().map(|key| key.to_string()).collect();
    assert_eq!(actual, expected);
}

#[test]
fn core_text_keys_are_distinct() {
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for key in CORE_TEXT_KEYS {
        assert!(seen.insert(key), "duplicate core text key: {key}");
    }
}
