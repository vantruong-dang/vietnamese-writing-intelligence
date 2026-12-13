//! Tách âm tiết + shape flags, khớp `syllable_features.py` từng ID.

use std::collections::HashMap;

use unicode_normalization::UnicodeNormalization;

pub const RIME_MAX: usize = 11;
pub const N_SHAPE_FLAGS: usize = 8;

const VOWELS: &str = "aăâeêioôơuưy";
const SEPARATORS: &str = "._-/:\\@#$%`";
const VIETNAMESE_LETTERS: &str = concat!(
    "aăâbcdđeêghiklmnoôơpqrstuưvxy",
    "àáảãạằắẳẵặầấẩẫậèéẻẽẹềếểễệìíỉĩịòóỏõọồốổỗộờớởỡợ",
    "ùúủũụừứửữựỳýỷỹỵ",
);

#[derive(Clone, Copy, Debug, Default)]
pub struct TokenFeatures {
    pub token_id: usize,
    pub onset_id: usize,
    pub tone: u8,
    pub rime: [u32; RIME_MAX],
    pub shape: [f32; N_SHAPE_FLAGS],
}

pub struct FeatureScratch {
    nfd: String,
    base: String,
    nfc: String,
    lower: String,
    rime: String,
}

impl FeatureScratch {
    pub fn new() -> Self {
        Self {
            nfd: String::with_capacity(256),
            base: String::with_capacity(256),
            nfc: String::with_capacity(256),
            lower: String::with_capacity(256),
            rime: String::with_capacity(64),
        }
    }
}

impl Default for FeatureScratch {
    fn default() -> Self {
        Self::new()
    }
}

fn strip_tone_into(token: &str, scratch: &mut FeatureScratch) -> u8 {
    let FeatureScratch {
        nfd,
        base,
        nfc,
        lower,
        ..
    } = scratch;
    nfd.clear();
    nfd.extend(token.nfd());

    base.clear();
    let mut tone = 0u8;
    for ch in nfd.chars() {
        let mark = match ch {
            '\u{0300}' => 1,
            '\u{0301}' => 2,
            '\u{0303}' => 3,
            '\u{0309}' => 4,
            '\u{0323}' => 5,
            _ => 0,
        };
        if mark != 0 {
            if tone == 0 {
                tone = mark;
            }
        } else {
            base.push(ch);
        }
    }

    nfc.clear();
    nfc.extend(base.nfc());
    lower.clear();
    for ch in nfc.chars() {
        for lc in ch.to_lowercase() {
            lower.push(lc);
        }
    }
    tone
}

fn shape_flags(token: &str) -> [f32; N_SHAPE_FLAGS] {
    let letters: Vec<char> = token.chars().filter(|ch| ch.is_alphabetic()).collect();
    let has_upper = token.chars().any(|ch| ch.is_uppercase());
    let has_lower = token.chars().any(|ch| ch.is_lowercase());
    let non_vietnamese = token.chars().any(|ch| {
        ch.is_alphabetic() && !VIETNAMESE_LETTERS.contains(ch.to_lowercase().next().unwrap_or(ch))
    });
    [
        token.chars().any(|ch| ch.is_numeric()) as u8 as f32,
        token.chars().any(|ch| SEPARATORS.contains(ch)) as u8 as f32,
        (letters.len() > 1 && letters.iter().all(|ch| ch.is_uppercase())) as u8 as f32,
        token
            .chars()
            .next()
            .map(|ch| ch.is_uppercase())
            .unwrap_or(false) as u8 as f32,
        (has_upper && has_lower && letters.len() > 1) as u8 as f32,
        non_vietnamese as u8 as f32,
        token.chars().count().min(15) as f32 / 15.0,
        (!token.is_ascii()) as u8 as f32,
    ]
}

pub fn extract(
    token: &str,
    vocab: &HashMap<String, usize>,
    onsets: &[String],
    rimes: &[String],
    scratch: &mut FeatureScratch,
) -> TokenFeatures {
    let tone = strip_tone_into(token, scratch);
    let mut out = TokenFeatures {
        token_id: vocab.get(token).copied().unwrap_or(1),
        tone,
        ..Default::default()
    };

    let FeatureScratch { lower, rime, .. } = scratch;
    let mut onset_text = "";
    for candidate in onsets {
        if lower.starts_with(candidate.as_str()) {
            onset_text = candidate.as_str();
            break;
        }
    }
    let rest = &lower[onset_text.len()..];
    let gi_exception = onset_text == "gi"
        && (rest.is_empty()
            || !rest
                .chars()
                .next()
                .map(|ch| VOWELS.contains(ch))
                .unwrap_or(false));

    rime.clear();
    if gi_exception {
        out.onset_id = onsets.iter().position(|item| item == "g").unwrap_or(0);
        rime.push('i');
        rime.push_str(rest);
    } else {
        out.onset_id = onsets
            .iter()
            .position(|item| item == onset_text)
            .unwrap_or(0);
        rime.push_str(rest);
    }

    for (idx, ch) in rime.chars().take(RIME_MAX).enumerate() {
        out.rime[idx] = rimes
            .iter()
            .position(|entry| entry.chars().eq(std::iter::once(ch)))
            .map(|id| id as u32)
            .unwrap_or(1);
    }
    out.shape = shape_flags(token);
    out
}
