//! Confusion-Pair Collocation: bắt cặp 2 âm tiết gần đồng âm nhưng tần suất
//! trong corpus sạch chênh lệch áp đảo (``sữa nhà`` -> ``sửa nhà``).
//!
//! Bảng nhị phân sinh bởi ``research/vsm/build_collocation_confusion.py``,
//! kèm guard ngữ cảnh trái/phải để không bắt oan câu hợp lệ
//! (``uống sữa nhà làm``).

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::types::Finding;

pub const COLLOCATION_CONFUSION_RULE_ID: &str = "COLLOCATION_CONFUSION";

const TABLE: &[u8] = include_bytes!("../../assets/collocation_confusion.bin");

struct Entry {
    wrong: (&'static str, &'static str),
    right: (&'static str, &'static str),
    left_guards: Vec<(&'static str, &'static str)>,
    right_guards: Vec<(&'static str, &'static str)>,
}

static INDEX: OnceLock<HashMap<u64, Entry>> = OnceLock::new();

#[derive(Clone, Copy)]
struct TokenSpan<'a> {
    text: &'a str,
    char_start: usize,
    char_end: usize,
    byte_start: usize,
    byte_end: usize,
}

fn hash_pair(left: &str, right: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in left.bytes().chain([0xff]).chain(right.bytes()) {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn u32_at(data: &'static [u8], cursor: &mut usize) -> usize {
    let value = u32::from_le_bytes([
        data[*cursor],
        data[*cursor + 1],
        data[*cursor + 2],
        data[*cursor + 3],
    ]) as usize;
    *cursor += 4;
    value
}

fn read_str(data: &'static [u8], cursor: &mut usize) -> &'static str {
    let len = u16::from_le_bytes([data[*cursor], data[*cursor + 1]]) as usize;
    *cursor += 2;
    let text =
        std::str::from_utf8(&data[*cursor..*cursor + len]).expect("collocation table: UTF-8");
    *cursor += len;
    text
}

fn build_index() -> HashMap<u64, Entry> {
    assert_eq!(&TABLE[..4], b"CPC1", "collocation table: magic");
    let mut cursor = 4usize;
    let count = u32_at(TABLE, &mut cursor);
    let mut index = HashMap::with_capacity(count);
    for _ in 0..count {
        let wrong = (read_str(TABLE, &mut cursor), read_str(TABLE, &mut cursor));
        let right = (read_str(TABLE, &mut cursor), read_str(TABLE, &mut cursor));
        let n_left = u32_at(TABLE, &mut cursor);
        let mut left_guards = Vec::with_capacity(n_left);
        for _ in 0..n_left {
            left_guards.push((read_str(TABLE, &mut cursor), read_str(TABLE, &mut cursor)));
        }
        let n_right = u32_at(TABLE, &mut cursor);
        let mut right_guards = Vec::with_capacity(n_right);
        for _ in 0..n_right {
            right_guards.push((read_str(TABLE, &mut cursor), read_str(TABLE, &mut cursor)));
        }
        index.insert(
            hash_pair(wrong.0, wrong.1),
            Entry {
                wrong,
                right,
                left_guards,
                right_guards,
            },
        );
    }
    index
}

fn index() -> &'static HashMap<u64, Entry> {
    INDEX.get_or_init(build_index)
}

fn tokens_with_spans(text: &str) -> Vec<TokenSpan<'_>> {
    let mut tokens = Vec::new();
    let mut char_index = 0usize;
    let mut start_byte = 0usize;
    let mut start_char = 0usize;
    for (byte_index, ch) in text.char_indices() {
        if ch.is_whitespace() {
            if start_byte < byte_index {
                tokens.push(TokenSpan {
                    text: &text[start_byte..byte_index],
                    char_start: start_char,
                    char_end: char_index,
                    byte_start: start_byte,
                    byte_end: byte_index,
                });
            }
            start_byte = byte_index + ch.len_utf8();
            start_char = char_index + 1;
        }
        char_index += 1;
    }
    if start_byte < text.len() {
        tokens.push(TokenSpan {
            text: &text[start_byte..],
            char_start: start_char,
            char_end: char_index,
            byte_start: start_byte,
            byte_end: text.len(),
        });
    }
    tokens
}

fn match_case(original: &str, replacement: &str) -> String {
    if original
        .chars()
        .next()
        .map(|ch| ch.is_uppercase())
        .unwrap_or(false)
    {
        let mut chars = replacement.chars();
        match chars.next() {
            Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
            None => String::new(),
        }
    } else {
        replacement.to_string()
    }
}

pub fn evaluate_collocation_confusion(text: &str) -> Vec<Finding> {
    let tokens = tokens_with_spans(text);
    if tokens.len() < 2 {
        return Vec::new();
    }
    let lowered: Vec<String> = tokens
        .iter()
        .map(|token| token.text.to_lowercase())
        .collect();
    let index = index();
    let mut findings = Vec::new();

    for i in 0..tokens.len() - 1 {
        let left = &tokens[i];
        let right = &tokens[i + 1];
        if !left.text.chars().all(char::is_alphabetic)
            || !right.text.chars().all(char::is_alphabetic)
        {
            continue;
        }
        let gap = &text[left.byte_end..right.byte_start];
        if gap.contains('\n') || gap.contains('\r') {
            continue;
        }

        let key = hash_pair(&lowered[i], &lowered[i + 1]);
        let Some(entry) = index.get(&key) else {
            continue;
        };
        if entry.wrong != (lowered[i].as_str(), lowered[i + 1].as_str()) {
            continue;
        }
        if i > 0
            && entry.left_guards.iter().any(|(first, second)| {
                *first == lowered[i - 1].as_str() && *second == lowered[i].as_str()
            })
        {
            continue;
        }
        if i + 2 < tokens.len()
            && entry.right_guards.iter().any(|(first, second)| {
                *first == lowered[i + 1].as_str() && *second == lowered[i + 2].as_str()
            })
        {
            continue;
        }

        let replacement = format!(
            "{} {}",
            match_case(left.text, entry.right.0),
            match_case(right.text, entry.right.1)
        );
        let matched = &text[left.byte_start..right.byte_end];
        findings.push(
            Finding::new(
                COLLOCATION_CONFUSION_RULE_ID,
                "spelling",
                "major",
                left.char_start,
                right.char_end,
                0.98,
                format!(
                    "Cụm '{} {}' gần như chắc chắn là '{} {}' (tần suất corpus chênh lệch áp đảo).",
                    left.text, right.text, entry.right.0, entry.right.1
                ),
                "dictionary",
                matched.to_string(),
            )
            .with_fix(left.char_start, right.char_end, replacement),
        );
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(text: &str) -> Vec<String> {
        evaluate_collocation_confusion(text)
            .into_iter()
            .map(|finding| finding.pattern_id)
            .collect()
    }

    #[test]
    fn catches_classic_pairs() {
        for text in [
            "Anh ấy đang sữa nhà",
            "Bão đảm chất lượng sản phẩm",
            "Tài liệu này rất hữu ít",
            "Gia đình tôi đi nghĩ mát",
            "Họ đang sữ lý sự cố",
        ] {
            assert_eq!(
                ids(text),
                vec![COLLOCATION_CONFUSION_RULE_ID.to_string()],
                "{text}"
            );
        }
    }

    #[test]
    fn boundary_guards() {
        for text in ["uống sữa nhà làm", "cơn bão đảm bảo không vào đất liền"] {
            assert!(ids(text).is_empty(), "{text}");
        }
    }
}
