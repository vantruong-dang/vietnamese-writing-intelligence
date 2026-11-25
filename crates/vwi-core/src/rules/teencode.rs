//! # TEENCODE / VIẾT TẮT MẠNG XÃ HỘI (ADVISORY)
//!
//! Người dùng thường dán comment Facebook/Voz vào. Các từ như `ko`, `dc`,
//! `mk`, `vs`, `j` không phải lỗi chính tả mà là cách viết thân mật.
//!
//! Nguyên tắc an toàn:
//! - **Luôn `Advisory`** → 0 điểm phạt, không bao giờ làm tụt điểm văn bản.
//! - Chỉ khớp **token độc lập** (word boundary), không khớp chuỗi con.
//! - Bỏ qua token viết hoa toàn bộ (K, R, VS, BT...) vì rất có thể là
//!   tên riêng/chữ viết tắt chuyên ngành, không phải teencode.

use crate::types::Finding;
use crate::unicode_utils::{is_word_boundary, normalize_nfc, CharOffsetMap};
use daachorse::{DoubleArrayAhoCorasick, DoubleArrayAhoCorasickBuilder, MatchKind};
use std::sync::LazyLock;

pub const TEENCODE_RULE_ID: &str = "TEENCODE_SHORTHAND";

/// (teencode, từ chuẩn)
static TEENCODE_MAP: &[(&str, &str)] = &[
    ("ko", "không"),
    ("hok", "không"),
    ("k", "không"),
    ("dc", "được"),
    ("đc", "được"),
    ("mk", "mình"),
    ("r", "rồi"),
    ("vs", "với"),
    ("j", "gì"),
    ("bt", "biết"),
    ("ns", "nói"),
    ("tl", "trả lời"),
];

static TEENCODE_TRIE: LazyLock<DoubleArrayAhoCorasick<usize>> = LazyLock::new(|| {
    let patterns: Vec<&str> = TEENCODE_MAP.iter().map(|(short, _)| *short).collect();
    // LeftmostLongest để "ko" thắng "k", tránh việc trie trả về "k" rồi
    // boundary check loại bỏ và làm mất luôn "ko".
    DoubleArrayAhoCorasickBuilder::new()
        .match_kind(MatchKind::LeftmostLongest)
        .build(&patterns)
        .expect("Không thể build Teencode Trie")
});

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn is_technical_operand(token: &str) -> bool {
    if token.is_empty() {
        return false;
    }
    let all_masked_x = token.chars().count() >= 2 && token.chars().all(|c| c == 'x');
    let has_tech_char = token
        .chars()
        .any(|c| c.is_ascii_digit() || c == '_' || c == '-');
    all_masked_x || has_tech_char
}

fn is_versus_or_technical_context(orig_chars: &[char], start: usize, end: usize) -> bool {
    // 1. Dấu chấm viết tắt chuẩn quốc tế ("vs.")
    if orig_chars.get(end) == Some(&'.') {
        return true;
    }

    let prev_non_ws = orig_chars[..start]
        .iter()
        .rev()
        .find(|c| !c.is_whitespace())
        .copied();
    let next_non_ws = orig_chars[end..]
        .iter()
        .find(|c| !c.is_whitespace())
        .copied();

    let is_closing_quote_or_delim = |c: char| {
        matches!(
            c,
            '"' | '\'' | '”' | '’' | '»' | ')' | ']' | '}' | '`'
        )
    };
    let is_opening_quote_or_delim = |c: char| {
        matches!(
            c,
            '"' | '\'' | '“' | '‘' | '«' | '(' | '[' | '{' | '`'
        )
    };

    // 2. Nằm giữa hai cụm được bao bởi ngoặc kép/đơn/ngoặc ("A" vs "B", [A] vs [B], `x` vs `y`)
    if prev_non_ws.is_some_and(is_closing_quote_or_delim)
        && next_non_ws.is_some_and(is_opening_quote_or_delim)
    {
        return true;
    }

    let is_token_char = |c: char| c.is_alphanumeric() || c == '_' || c == '-';
    let prev_token: String = orig_chars[..start]
        .iter()
        .rev()
        .skip_while(|c| c.is_whitespace())
        .take_while(|c| is_token_char(**c))
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let next_token: String = orig_chars[end..]
        .iter()
        .skip_while(|c| c.is_whitespace())
        .take_while(|c| is_token_char(**c))
        .collect();

    // 3. "A vs B" / "Hà Nội vs Sài Gòn" (đối đầu/đối chiếu viết hoa hai vế)
    let starts_upper = |word: &str| word.chars().next().is_some_and(|c| c.is_uppercase());
    if starts_upper(&prev_token) && starts_upper(&next_token) {
        return true;
    }

    // 4. Toán tử/định danh kỹ thuật hoặc span đã bị mặt nạ hóa (`check` vs `scan` -> xxxxx vs xxxxx)
    if is_technical_operand(&prev_token) && is_technical_operand(&next_token) {
        return true;
    }

    // 5. Đối chiếu ngắn trong ngoặc đơn: (cũ vs mới), (hoà vs hòa)
    let mut left_paren = None;
    for idx in (0..start).rev() {
        let c = orig_chars[idx];
        if c == '(' {
            left_paren = Some(idx);
            break;
        }
        if matches!(c, ')' | '\n' | '\r' | '.' | '!' | '?') {
            break;
        }
    }
    let mut right_paren = None;
    for (rel, &c) in orig_chars[end..].iter().enumerate() {
        if c == ')' {
            right_paren = Some(end + rel);
            break;
        }
        if matches!(c, '(' | '\n' | '\r' | '.' | '!' | '?') {
            break;
        }
    }
    if let (Some(lp), Some(rp)) = (left_paren, right_paren) {
        let left_len = start.saturating_sub(lp + 1);
        let right_len = rp.saturating_sub(end);
        if left_len <= 35 && right_len <= 35 {
            let left_str: String = orig_chars[lp + 1..start].iter().collect();
            let right_str: String = orig_chars[end..rp].iter().collect();
            let lw = left_str.split_whitespace().count();
            let rw = right_str.split_whitespace().count();
            if (1..=3).contains(&lw) && (1..=3).contains(&rw) {
                return true;
            }
        }
    }

    // 6. Dòng có dấu hiệu kỹ thuật/code đi kèm dấu ngoặc quanh "vs"
    let line_start = orig_chars[..start]
        .iter()
        .rposition(|c| *c == '\n')
        .map_or(0, |p| p + 1);
    let line_end = orig_chars[end..]
        .iter()
        .position(|c| *c == '\n')
        .map_or(orig_chars.len(), |p| end + p);
    let line_str: String = orig_chars[line_start..line_end].iter().collect();
    let has_technical_markers = [
        "->", "→", "=>", "::", "`", "/", "\\", ".tsv", ".rs", ".py", ".js",
    ]
    .iter()
    .any(|marker| line_str.contains(marker));
    if has_technical_markers
        && (prev_non_ws.is_some_and(is_closing_quote_or_delim)
            || next_non_ws.is_some_and(is_opening_quote_or_delim))
    {
        return true;
    }

    false
}

pub fn evaluate_teencode(raw_text: &str) -> Vec<Finding> {
    let normalized = normalize_nfc(raw_text);
    let lower_text = normalized.to_lowercase();
    let char_map = CharOffsetMap::new(&normalized);
    let orig_chars: Vec<char> = normalized.chars().collect();
    let mut findings = Vec::new();

    for m in TEENCODE_TRIE.leftmost_find_iter(&lower_text) {
        if !is_word_boundary(&lower_text, m.start(), m.end()) {
            continue;
        }

        let (start, end) = char_map.byte_range_to_char_range(m.start(), m.end());
        if end > orig_chars.len() || start >= end {
            continue;
        }
        let original: String = orig_chars[start..end].iter().collect();

        // "K", "R", "VS", "BT" viết hoa toàn bộ: coi là tên riêng/chữ viết tắt.
        if original.chars().count() <= 2 && original.chars().all(|c| c.is_uppercase()) {
            continue;
        }

        let (short, standard) = TEENCODE_MAP[m.value()];
        if short.eq_ignore_ascii_case("vs")
            && is_versus_or_technical_context(&orig_chars, start, end)
        {
            continue;
        }
        let replacement = if original.chars().next().is_some_and(|c| c.is_uppercase()) {
            capitalize_first(standard)
        } else {
            standard.to_string()
        };

        findings.push(
            Finding::new(
                TEENCODE_RULE_ID,
                "teencode",
                "advisory",
                start,
                end,
                0.9,
                format!(
                    "'{}' là cách viết tắt thân mật; trong văn bản trang trọng nên dùng '{}'.",
                    original, replacement
                ),
                "register",
                original,
            )
            .with_fix(start, end, replacement)
            .with_stage("aho-corasick"),
        );
    }

    findings
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spans(text: &str) -> Vec<String> {
        evaluate_teencode(text)
            .into_iter()
            .map(|f| f.matched_span)
            .collect()
    }

    #[test]
    fn test_detects_common_teencode() {
        assert_eq!(spans("Mk ko bt j ca"), vec!["Mk", "ko", "bt", "j"]);
        assert_eq!(spans("dc roi"), vec!["dc"]);
    }

    #[test]
    fn test_always_advisory() {
        for f in evaluate_teencode("mk ko dc") {
            assert_eq!(f.severity, "advisory");
        }
    }

    #[test]
    fn test_does_not_flag_inside_words_or_uppercase_acronyms() {
        assert!(spans("komkom").is_empty());
        assert!(spans("VS BT K R").is_empty());
        // Báo thể thao "A vs B" không phải teencode.
        assert!(spans("Hà Nội vs Sài Gòn").is_empty());
        // Từ tiếng Việt bình thường không bị bắt.
        assert!(spans("không được với mình rồi gì biết").is_empty());
    }

    #[test]
    fn test_does_not_flag_versus_in_quotes_or_technical_comparisons() {
        let non_teencode_cases = [
            "\"Sao chép theo dãy\" vs \"Mảng\"",
            "Boundary/Boundaries (\"Biên\" vs \"Đường bao\") -> unify to \"Đường bao\"",
            "'A' vs 'B'",
            "“Biên” vs “Đường bao”",
            "`check` vs `scan`",
            "hoà vs. hòa",
            "(cũ vs mới)",
            "v0.3.2 vs v0.4.0",
        ];

        for text in non_teencode_cases {
            assert!(
                spans(text).is_empty(),
                "Không được bắt 'vs' trong ngữ cảnh so sánh/kỹ thuật: {text:?}"
            );
            let report = crate::Auditor::default().audit_document(text);
            assert!(
                !report
                    .findings
                    .iter()
                    .any(|f| f.pattern_id == TEENCODE_RULE_ID),
                "Auditor không được gắn TEENCODE_SHORTHAND cho: {text:?}"
            );
        }
    }

    #[test]
    fn test_still_flags_conversational_vietnamese_vs() {
        assert_eq!(spans("Hôm nay đi làm vs tụi nó nha"), vec!["vs"]);
        assert_eq!(spans("Hôm nay mk vs ny đi chơi"), vec!["mk", "vs"]);
    }
}
