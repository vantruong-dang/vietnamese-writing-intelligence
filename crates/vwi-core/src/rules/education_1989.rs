//! # QUYẾT ĐỊNH 1989/QĐ-BGDĐT — CHỈ ĐIỀU 8–11
//!
//! Phạm vi có chủ đích: **không** import Điều 4.2 (viện dẫn Thông tư
//! 01/2011/TT-BNV đã bị bãi bỏ bởi Thông tư 01/2020/TT-BNV và bị Nghị định
//! 30/2020/NĐ-CP thay thế ở phạm vi văn bản hành chính).
//!
//! - Điều 8: dấu thanh đặt trên âm chính (`hoà`, `thuỷ`, `khoẻ`).
//! - Điều 9: `i` ngắn sau phụ âm đầu (`kỉ niệm`, `tỉ lệ`, `mĩ thuật`).
//! - Điều 11: hàng nghìn phân cách bằng khoảng trắng (`1 000 000`).

use crate::types::{Finding, RuleStandard};
use crate::unicode_utils::normalize_nfc;
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

pub const EDU1989_TONE_PLACEMENT_RULE_ID: &str = "EDU1989_TONE_PLACEMENT";
pub const EDU1989_I_Y_SHORT_RULE_ID: &str = "EDU1989_I_Y_SHORT";
pub const EDU1989_NUMBER_SPACING_RULE_ID: &str = "EDU1989_NUMBER_SPACING";
pub const EDU1989_DATE_SEPARATOR_RULE_ID: &str = "EDU1989_DATE_SEPARATOR";

/// Dạng "dấu trên âm đầu" (không theo Điều 8) -> dạng "dấu trên âm chính".
const TONE_PAIRS: &[(&str, &str)] = &[
    ("hòa", "hoà"),
    ("tòa", "toà"),
    ("thủy", "thuỷ"),
    ("khỏe", "khoẻ"),
    ("hòe", "hoè"),
    ("họa", "hoạ"),
    ("xóa", "xoá"),
    ("ngọa", "ngoạ"),
    ("thỏa", "thoả"),
    ("thúy", "thuý"),
    ("hủy", "huỷ"),
    ("lũy", "luỹ"),
    ("khóa", "khoá"),
    ("lóa", "loá"),
    ("chóa", "choá"),
    ("tóa", "toá"),
    ("dọa", "doạ"),
    ("ngụy", "nguỵ"),
    ("tùy", "tuỳ"),
    ("thùy", "thuỳ"),
    ("ủy", "uỷ"),
];

/// Dạng `y` dài -> dạng `i` ngắn theo Điều 9 (chỉ dùng từ thông dụng, tránh tên riêng).
const I_Y_PAIRS: &[(&str, &str)] = &[
    ("kỹ thuật", "kĩ thuật"),
    ("mỹ thuật", "mĩ thuật"),
    ("tỷ lệ", "tỉ lệ"),
    ("kỷ niệm", "kỉ niệm"),
    ("lý luận", "lí luận"),
    ("bác sỹ", "bác sĩ"),
    ("mỹ phẩm", "mĩ phẩm"),
    ("thẩm mỹ", "thẩm mĩ"),
    ("hoàn mỹ", "hoàn mĩ"),
    ("tỷ số", "tỉ số"),
    ("kỹ năng", "kĩ năng"),
    ("kỹ xảo", "kĩ xảo"),
    ("mỹ quan", "mĩ quan"),
    ("kỷ luật", "kỉ luật"),
    ("kỷ nguyên", "kỉ nguyên"),
    ("lý thuyết", "lí thuyết"),
    ("vật lý", "vật lí"),
    ("địa lý", "địa lí"),
    ("quản lý", "quản lí"),
    ("xử lý", "xử lí"),
    ("mỹ mãn", "mĩ mãn"),
    ("tỷ phú", "tỉ phú"),
];

static TONE_RE: LazyLock<Regex> = LazyLock::new(|| {
    let forms: Vec<&str> = TONE_PAIRS.iter().map(|(bad, _)| *bad).collect();
    Regex::new(&format!(r"(?i)\b({})\b", forms.join("|"))).expect("Regex dấu thanh QĐ 1989")
});

static I_Y_RE: LazyLock<Regex> = LazyLock::new(|| {
    let forms: Vec<&str> = I_Y_PAIRS.iter().map(|(bad, _)| *bad).collect();
    Regex::new(&format!(r"(?i)\b({})\b", forms.join("|"))).expect("Regex i/y QĐ 1989")
});

// Chỉ bắt nhóm có ít nhất 2 dấu chấm phân cách để tránh nhầm số phiên bản / số đo.
static THOUSANDS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b\d{1,3}(?:\.\d{3}){2,}\b").expect("Regex hàng nghìn"));

static DATE_DASH_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b\d{1,2}-\d{1,2}-\d{4}\b").expect("Regex ngày gạch nối"));
static DATE_SLASH_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b\d{1,2}/\d{1,2}/\d{4}\b").expect("Regex ngày gạch xiên"));

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn preserve_case(original: &str, replacement: &str) -> String {
    if original.chars().next().is_some_and(|c| c.is_uppercase()) {
        capitalize_first(replacement)
    } else {
        replacement.to_string()
    }
}

/// Đang nằm trong cặp ngoặc kép trên cùng dòng? Dùng để bỏ qua trích dẫn nguyên văn.
fn is_quoted(chars: &[char], pos: usize) -> bool {
    let line_start = chars[..pos]
        .iter()
        .rposition(|c| *c == '\n')
        .map_or(0, |p| p + 1);
    let mut straight = 0usize;
    let mut single = 0usize;
    let mut curly = 0usize;
    for c in &chars[line_start..pos] {
        match c {
            '"' => straight += 1,
            '\'' => single += 1,
            '“' => curly += 1,
            '”' => curly = curly.saturating_sub(1),
            _ => {}
        }
    }
    straight % 2 == 1 || single % 2 == 1 || curly > 0
}

pub fn evaluate_education_1989(raw_text: &str) -> Vec<Finding> {
    let text = normalize_nfc(raw_text);
    let chars: Vec<char> = text.chars().collect();
    let mask = crate::rules::orthography::OrthographyChecker::compute_masking_shield(&chars);
    let mut findings = Vec::new();
    let mut seen: HashSet<(usize, usize)> = HashSet::new();

    // ── Điều 8: dấu thanh trên âm chính ──────────────────────────────────
    for cap in TONE_RE.captures_iter(&text) {
        let m = cap.get(1).unwrap();
        let start = text[..m.start()].chars().count();
        let end = text[..m.end()].chars().count();
        if mask.get(start).copied().unwrap_or(false) || is_quoted(&chars, start) {
            continue;
        }
        let original = m.as_str();
        let lower = original.to_lowercase();
        let Some(&(_, good)) = TONE_PAIRS.iter().find(|(bad, _)| *bad == lower) else {
            continue;
        };
        if !seen.insert((start, end)) {
            continue;
        }
        findings.push(
            Finding::new(
                EDU1989_TONE_PLACEMENT_RULE_ID,
                "orthography",
                "minor",
                start,
                end,
                0.93,
                "Theo QĐ 1989/QĐ-BGDĐT (Điều 8), dấu thanh đặt trên âm chính: 'hoà', 'thuỷ', 'khoẻ'.",
                "education-1989",
                original,
            )
            .with_fix(start, end, preserve_case(original, good))
            .with_standard(RuleStandard::Edu1989),
        );
    }

    // ── Điều 9: i ngắn sau phụ âm đầu ────────────────────────────────────
    for cap in I_Y_RE.captures_iter(&text) {
        let m = cap.get(1).unwrap();
        let start = text[..m.start()].chars().count();
        let end = text[..m.end()].chars().count();
        if mask.get(start).copied().unwrap_or(false) || is_quoted(&chars, start) {
            continue;
        }
        let original = m.as_str();
        // Bảng chỉ chứa từ thông dụng; "Mỹ Linh" không khớp vì không có cụm "mỹ"
        // đứng một mình. Tên riêng được bảo vệ bằng việc không đưa vào bảng.
        let lower = original.to_lowercase();
        let Some(&(_, good)) = I_Y_PAIRS.iter().find(|(bad, _)| *bad == lower) else {
            continue;
        };
        if !seen.insert((start, end)) {
            continue;
        }
        findings.push(
            Finding::new(
                EDU1989_I_Y_SHORT_RULE_ID,
                "orthography",
                "minor",
                start,
                end,
                0.92,
                "Theo QĐ 1989/QĐ-BGDĐT (Điều 9), viết 'i' ngắn sau phụ âm đầu: 'kỉ niệm', 'tỉ lệ'.",
                "education-1989",
                original,
            )
            .with_fix(start, end, preserve_case(original, good))
            .with_standard(RuleStandard::Edu1989),
        );
    }

    // ── Điều 11: hàng nghìn phân cách bằng khoảng trắng ──────────────────
    for m in THOUSANDS_RE.find_iter(&text) {
        let start = text[..m.start()].chars().count();
        let end = text[..m.end()].chars().count();
        if mask.get(start).copied().unwrap_or(false) {
            continue;
        }
        // Bỏ qua số phiên bản/đường dẫn dạng 1.2.3 hoặc 1.000.000.0.
        let prev = text[..m.start()].chars().next_back();
        if matches!(prev, Some('v' | 'V' | '/' | ':' | '-' | '_')) {
            continue;
        }
        let next = text[m.end()..].chars().next();
        if next.is_some_and(|c| c == '.' || c.is_ascii_digit()) {
            continue;
        }
        if !seen.insert((start, end)) {
            continue;
        }
        let original = m.as_str();
        let replacement = original.replace('.', " ");
        findings.push(
            Finding::new(
                EDU1989_NUMBER_SPACING_RULE_ID,
                "orthography",
                "minor",
                start,
                end,
                0.9,
                "Theo QĐ 1989/QĐ-BGDĐT (Điều 11), phân cách hàng nghìn bằng khoảng trắng: '1 000 000'.",
                "education-1989",
                original,
            )
            .with_fix(start, end, replacement)
            .with_standard(RuleStandard::Edu1989),
        );
    }

    // ── Điều 10: thống nhất một kiểu phân cách ngày tháng ────────────────
    let dashed: Vec<_> = DATE_DASH_RE.find_iter(&text).collect();
    let slashed: Vec<_> = DATE_SLASH_RE.find_iter(&text).collect();
    if !dashed.is_empty() && !slashed.is_empty() {
        let minority = if dashed.len() <= slashed.len() {
            &dashed
        } else {
            &slashed
        };
        for m in minority {
            let start = text[..m.start()].chars().count();
            let end = text[..m.end()].chars().count();
            if !seen.insert((start, end)) {
                continue;
            }
            findings.push(
                Finding::new(
                    EDU1989_DATE_SEPARATOR_RULE_ID,
                    "orthography",
                    "minor",
                    start,
                    end,
                    0.86,
                    "Theo QĐ 1989/QĐ-BGDĐT (Điều 10), mỗi bài phải dùng thống nhất một kiểu phân cách ngày tháng ('-' hoặc '/').",
                    "education-1989",
                    m.as_str(),
                )
                .with_note(
                    "Tài liệu đang trộn lẫn kiểu ngày '20-11-2017' và '20/11/2017'; hãy chọn một kiểu cho toàn bài.",
                )
                .with_standard(RuleStandard::Edu1989),
            );
        }
    }

    findings.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| a.end.cmp(&b.end)));
    findings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_first_vowel_tone_placement() {
        let findings = evaluate_education_1989("Chương trình hòa nhạc và thủy thủ.");
        let spans: Vec<&str> = findings.iter().map(|f| f.matched_span.as_str()).collect();
        assert!(spans.contains(&"hòa"));
        assert!(spans.contains(&"thủy"));
        assert!(
            findings
                .iter()
                .any(|f| f.pattern_id == EDU1989_TONE_PLACEMENT_RULE_ID
                    && f.suggestion.as_deref() == Some("hoà"))
        );
    }

    #[test]
    fn flags_long_y_in_common_words_only() {
        let findings = evaluate_education_1989("Kỹ thuật và tỷ lệ, nhưng Mỹ Linh là tên riêng.");
        let spans: Vec<&str> = findings.iter().map(|f| f.matched_span.as_str()).collect();
        assert!(spans.contains(&"Kỹ thuật"));
        assert!(spans.contains(&"tỷ lệ"));
        assert!(!spans.contains(&"Mỹ"));
    }

    #[test]
    fn ignores_quoted_original_text() {
        let findings = evaluate_education_1989("Trích nguyên văn: \"kỷ niệm\" và 'tỷ lệ'.");
        assert!(
            findings.is_empty(),
            "Trích dẫn nguyên văn không bị ép: {findings:?}"
        );
    }

    #[test]
    fn flags_dot_thousands_but_not_version() {
        let findings = evaluate_education_1989("Số tiền 1.000.000 đồng, phiên bản v1.2.3.");
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].pattern_id, EDU1989_NUMBER_SPACING_RULE_ID);
        assert_eq!(findings[0].suggestion.as_deref(), Some("1 000 000"));
    }

    #[test]
    fn flags_mixed_date_separators_only_when_both_styles_appear() {
        let mixed = evaluate_education_1989("Ngày 20-11-2017 và ngày 21/11/2017.");
        assert!(mixed
            .iter()
            .any(|f| f.pattern_id == EDU1989_DATE_SEPARATOR_RULE_ID));

        let consistent = evaluate_education_1989("Ngày 20-11-2017 và ngày 21-11-2017.");
        assert!(!consistent
            .iter()
            .any(|f| f.pattern_id == EDU1989_DATE_SEPARATOR_RULE_ID));
    }
}
