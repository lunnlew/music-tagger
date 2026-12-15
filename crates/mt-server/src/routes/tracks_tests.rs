//! 从 `tracks.rs` 拆出的内联测试模块 `tests`（#1036，纯搬迁，行为零变更）。

use super::fts_phrase;

/// 真实用户会搜的字符串：撇号、斜杠、连字符、点号、引号都不能把查询
/// 变成 FTS5 语法（NAS 全量只读测试 D1：这些都是 500）。
#[test]
fn fts_phrase_quotes_every_syntax_character() {
    for term in [
        "Don't Stop",
        "AC/DC",
        "Jay-Z",
        "R.E.M.",
        "a AND b",
        "100%",
        "\"quoted\"",
    ] {
        let q = fts_phrase(term);
        assert!(q.starts_with('"') && q.ends_with('"'), "{term} -> {q}");
        // 内部引号必须成对翻倍，否则短语提前闭合
        let inner = &q[1..q.len() - 1];
        assert_eq!(inner.matches("\"\"").count(), term.matches('"').count());
    }
    assert_eq!(fts_phrase("Don't Stop"), "\"Don't Stop\"");
    assert_eq!(fts_phrase("a\"b"), "\"a\"\"b\"");
}
