use std::cell::RefCell;

use unicode_normalization::UnicodeNormalization;
use vsm_v1_runtime::VsmModelOwned;
use wasm_bindgen::prelude::*;

use serde::{Deserialize, Serialize};
use vwi_core::auditor::Auditor;

#[cfg(feature = "cascade")]
use std::sync::OnceLock;

#[cfg(feature = "cascade")]
use vsm_runtime::VsmCascadeScorer;
#[cfg(feature = "cascade")]
use vwi_core::{
    BigramTable, CascadeConfig, NeuralContextScorer, Tier4Config, run_tier4_with_bigram,
};

#[cfg(feature = "cascade")]
static VSM_BYTES: &[u8] = include_bytes!("../../../neural/fixtures/vsm_96_4_curriculum_int8.vsm");
#[cfg(feature = "cascade")]
static VBG_BYTES: &[u8] = include_bytes!("../../../neural/fixtures/vi_bigram.vbg");

#[cfg(feature = "cascade")]
const MAX_CHUNK_BYTES: usize = 512;
/// Ngữ cảnh chồng lấn giữa hai chunk để bigram không bị đứt ở biên.
#[cfg(feature = "cascade")]
const CHUNK_OVERLAP_BYTES: usize = 96;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Diagnostic {
    pub start: usize,
    pub end: usize,
    pub raw: String,
    pub suggestion: String,
    pub source: String,
    pub severity: String,
}

#[cfg(feature = "cascade")]
#[derive(Debug, Clone, Copy)]
struct TextChunk {
    start: usize,
    end: usize,
}

#[cfg(feature = "cascade")]
#[inline]
fn safe_utf8_floor(text: &str, minimum: usize, limit: usize) -> usize {
    let clamped = limit.min(text.len());
    if clamped <= minimum {
        return minimum.min(text.len());
    }
    let mut index = clamped;
    while index > minimum && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

#[cfg(feature = "cascade")]
fn split_text_chunks(text: &str, max_bytes: usize) -> Vec<TextChunk> {
    let mut chunks = Vec::new();
    if text.is_empty() {
        return chunks;
    }
    let capacity = max_bytes.max(16);
    let mut chunk_start = 0usize;
    let mut last_punctuation: Option<usize> = None;
    for (index, character) in text.char_indices() {
        let end = index + character.len_utf8();
        if end - chunk_start > capacity {
            let cut = match last_punctuation {
                Some(position) if position > chunk_start => position,
                _ => safe_utf8_floor(text, chunk_start + 1, chunk_start + capacity),
            };
            if cut > chunk_start {
                chunks.push(TextChunk {
                    start: chunk_start,
                    end: cut,
                });
                chunk_start = next_chunk_start(text, chunk_start, cut);
                last_punctuation = None;
            }
        }
        if matches!(character, '.' | '!' | '?' | '\n' | '\r') && end > chunk_start {
            last_punctuation = Some(end);
            if end - chunk_start >= 64 {
                chunks.push(TextChunk {
                    start: chunk_start,
                    end,
                });
                chunk_start = next_chunk_start(text, chunk_start, end);
                last_punctuation = None;
            }
        }
    }
    while chunk_start < text.len() {
        let next_end = if text.len() - chunk_start <= capacity {
            text.len()
        } else {
            safe_utf8_floor(text, chunk_start + 1, chunk_start + capacity)
        };
        if next_end <= chunk_start {
            break;
        }
        chunks.push(TextChunk {
            start: chunk_start,
            end: next_end,
        });
        if next_end >= text.len() {
            break;
        }
        chunk_start = next_chunk_start(text, chunk_start, next_end);
    }
    chunks
}

/// Lùi lại `CHUNK_OVERLAP_BYTES` sau điểm cắt nhưng vẫn bảo đảm tiến về phía trước
/// và nằm trên ranh giới ký tự UTF-8.
#[cfg(feature = "cascade")]
#[inline]
fn next_chunk_start(text: &str, previous_start: usize, cut: usize) -> usize {
    let mut candidate = cut
        .saturating_sub(CHUNK_OVERLAP_BYTES)
        .max(previous_start + 1);
    while candidate < text.len() && !text.is_char_boundary(candidate) {
        candidate += 1;
    }
    candidate
}

#[cfg(feature = "cascade")]
fn spans_overlap(left_start: usize, left_end: usize, right_start: usize, right_end: usize) -> bool {
    left_start < right_end && right_start < left_end
}

#[cfg(feature = "cascade")]
fn merge_without_overlap(symbolic: Vec<Diagnostic>, context: Vec<Diagnostic>) -> Vec<Diagnostic> {
    let mut merged = symbolic;
    for hint in context {
        if hint.start >= hint.end || hint.raw == hint.suggestion {
            continue;
        }
        let overlaps = merged
            .iter()
            .any(|existing| spans_overlap(existing.start, existing.end, hint.start, hint.end));
        if !overlaps {
            merged.push(hint);
        }
    }
    merged.sort_by(|left, right| {
        left.start
            .cmp(&right.start)
            .then_with(|| left.end.cmp(&right.end))
    });
    merged
}

fn char_to_byte(text: &str, char_index: usize) -> usize {
    text.char_indices()
        .nth(char_index)
        .map(|(byte, _)| byte)
        .unwrap_or(text.len())
}

const VI_VOWELS: &str = "aăâeêioôơuưy";
const QUALITY_VOWELS: &str = "ăâêôơư";
const ONSETS: &[&str] = &[
    "ngh", "ng", "nh", "ch", "tr", "th", "ph", "kh", "gi", "qu", "gh", "b", "c", "d", "đ", "g",
    "h", "k", "l", "m", "n", "p", "q", "r", "s", "t", "v", "x", "",
];

fn remove_tone(token: &str) -> (String, u8) {
    let mut tone = 0u8;
    let mut base = String::new();
    for ch in token.nfd() {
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
    (base.nfc().collect(), tone)
}

fn with_tone(base: &str, tone: u8) -> String {
    if tone == 0 {
        return base.nfc().collect();
    }
    let mark = match tone {
        1 => '\u{0300}',
        2 => '\u{0301}',
        3 => '\u{0303}',
        4 => '\u{0309}',
        5 => '\u{0323}',
        _ => return base.to_string(),
    };
    let chars: Vec<char> = base.nfc().collect();
    if chars.is_empty() {
        return mark.to_string();
    }
    let vowels: Vec<usize> = chars
        .iter()
        .enumerate()
        .filter(|(_, ch)| VI_VOWELS.contains(**ch))
        .map(|(index, _)| index)
        .collect();
    let index = if vowels.is_empty() {
        chars.len() - 1
    } else if let Some(&marked) = vowels
        .iter()
        .rev()
        .find(|&&idx| QUALITY_VOWELS.contains(chars[idx]))
    {
        marked
    } else {
        let has_coda = chars[vowels[vowels.len() - 1] + 1..]
            .iter()
            .any(|ch| !VI_VOWELS.contains(*ch));
        if has_coda {
            vowels[vowels.len() - 1]
        } else if vowels.len() >= 3 {
            vowels[vowels.len() / 2]
        } else {
            vowels[0]
        }
    };

    let mut decomposed: Vec<char> = chars[index].to_string().nfd().collect();
    decomposed.push(mark);
    let replacement: String = decomposed.into_iter().collect::<String>().nfc().collect();

    let mut out = String::new();
    out.extend(chars[..index].iter());
    out.push_str(&replacement);
    out.extend(chars[index + 1..].iter());
    out.nfc().collect()
}

fn split_onset(base: &str) -> (&str, &str) {
    let onset = ONSETS
        .iter()
        .copied()
        .find(|candidate| base.starts_with(candidate))
        .unwrap_or("");
    let rest = &base[onset.len()..];
    if onset == "gi"
        && (rest.is_empty()
            || !rest
                .chars()
                .next()
                .map(|c| VI_VOWELS.contains(c))
                .unwrap_or(false))
    {
        ("g", &base[1..])
    } else {
        (onset, rest)
    }
}

fn candidate_variants(token: &str) -> Vec<String> {
    let mut out = vec![token.to_string()];
    let (base, tone) = remove_tone(token);
    if base != token {
        out.push(base.clone());
    }
    for candidate_tone in 0..=5 {
        let candidate = with_tone(&base, candidate_tone);
        if candidate != token {
            out.push(candidate);
        }
    }
    let chars: Vec<char> = token.chars().collect();
    if chars.len() > 2 {
        out.push(chars[..chars.len() - 1].iter().collect());
        let mut duplicated = chars.clone();
        duplicated.push(*chars.last().unwrap());
        out.push(duplicated.into_iter().collect());
    }
    let (onset, rime) = split_onset(&base);
    for group in [
        &["s", "x"][..],
        &["ch", "tr"][..],
        &["l", "n"][..],
        &["r", "d", "gi", "đ"][..],
        &["c", "k", "q"][..],
    ] {
        if group.contains(&onset) {
            for other in group {
                if *other != onset {
                    out.push(with_tone(&format!("{other}{rime}"), tone));
                }
            }
        }
    }
    // Giữ token gốc ở index 0 để `best == 0` nghĩa là "không có gợi ý tốt hơn".
    let original = token.to_string();
    let mut rest: Vec<String> = out.into_iter().filter(|value| *value != original).collect();
    rest.sort();
    rest.dedup();
    let mut result = vec![original];
    result.extend(rest);
    result
}

#[cfg(feature = "cascade")]
static BIGRAM: OnceLock<Option<BigramTable<'static>>> = OnceLock::new();

#[wasm_bindgen]
pub struct WasmAuditor {
    inner: Auditor,
    vsm: RefCell<Option<VsmModelOwned>>,
    #[cfg(feature = "cascade")]
    cascade: RefCell<Option<VsmCascadeScorer>>,
}

#[wasm_bindgen]
impl WasmAuditor {
    #[wasm_bindgen(constructor)]
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self {
            inner: Auditor::default(),
            vsm: RefCell::new(None),
            #[cfg(feature = "cascade")]
            cascade: RefCell::new(None),
        }
    }

    /// Diagnostics cho extension: symbolic luôn chạy; context hints chỉ khi opt-in.
    #[wasm_bindgen]
    pub fn check_text(&self, text: &str, enable_context_hints: bool) -> String {
        let symbolic = self.symbolic_diagnostics(text);
        let final_diagnostics = if enable_context_hints {
            #[cfg(feature = "cascade")]
            {
                merge_without_overlap(symbolic, self.context_hints(text))
            }
            #[cfg(not(feature = "cascade"))]
            {
                symbolic
            }
        } else {
            symbolic
        };
        serde_json::to_string(&final_diagnostics).unwrap_or_else(|_| "[]".to_string())
    }

    /// Nạp `model.vsm` một lần khi người dùng bật Gợi ý ngữ cảnh.
    #[wasm_bindgen]
    pub fn load_vsm_model(&self, bytes: &[u8]) -> bool {
        let loaded = VsmModelOwned::new(bytes.to_vec()).ok();
        let ok = loaded.is_some();
        *self.vsm.borrow_mut() = loaded;
        ok
    }

    /// Giải phóng model khi tắt toggle (0 MB RAM cho model).
    #[wasm_bindgen]
    pub fn unload_vsm_model(&self) {
        *self.vsm.borrow_mut() = None;
    }

    /// Gợi ý ngữ cảnh bằng VSM v1; trả JSON `Diagnostic` với byte offset.
    #[wasm_bindgen]
    #[allow(clippy::needless_range_loop)] // i đồng thời index masked/original/spans/logits
    pub fn check_text_vsm(&self, text: &str, tau: f32) -> String {
        let mut slot = self.vsm.borrow_mut();
        let Some(model) = slot.as_mut() else {
            return "[]".to_string();
        };
        let masked = vwi_core::rules::masking::create_masked_text_for_audit(text);
        let original_tokens: Vec<&str> = text.split_whitespace().collect();
        let masked_tokens: Vec<&str> = masked.split_whitespace().collect();
        if original_tokens.is_empty() || original_tokens.len() != masked_tokens.len() {
            return "[]".to_string();
        }

        let mut spans = Vec::with_capacity(original_tokens.len());
        let mut cursor = 0usize;
        for token in &original_tokens {
            let start = text[cursor..]
                .find(token)
                .map(|index| index + cursor)
                .unwrap_or(cursor);
            let end = start + token.len();
            spans.push((start, end));
            cursor = end;
        }

        let Ok(t_len) = model.forward(&masked_tokens) else {
            return "[]".to_string();
        };
        let mut diagnostics = Vec::new();
        for i in 0..t_len {
            if masked_tokens[i].chars().all(|ch| ch == 'x') {
                continue;
            }
            let logits = &model.logits()[i * 3..(i + 1) * 3];
            let max = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let denom: f32 = logits.iter().map(|value| (value - max).exp()).sum();
            let p_typo = (logits[1] - max).exp() / denom;
            if p_typo <= tau {
                continue;
            }

            let original = original_tokens[i];
            let candidates = candidate_variants(original);
            if candidates.len() < 2 {
                continue;
            }
            let candidate_refs: Vec<&str> = candidates.iter().map(String::as_str).collect();
            let mut scores = vec![0.0f32; candidate_refs.len()];
            let hidden = model.hidden(i).to_vec();
            model.score_candidates(&hidden, &candidate_refs, &mut scores);
            let best = scores
                .iter()
                .enumerate()
                .max_by(|left, right| left.1.total_cmp(right.1))
                .map(|(index, _)| index)
                .unwrap_or(0);
            if best == 0 {
                continue;
            }
            let (start, end) = spans[i];
            diagnostics.push(Diagnostic {
                start,
                end,
                raw: original.to_string(),
                suggestion: candidates[best].clone(),
                source: "context_hint".to_string(),
                severity: "advisory".to_string(),
            });
        }
        serde_json::to_string(&diagnostics).unwrap_or_else(|_| "[]".to_string())
    }

    /// Debug: p_typo và Top-3 ứng viên cho từng token (không qua masking).
    #[wasm_bindgen]
    #[allow(clippy::needless_range_loop)] // i đồng thời index logits và tokens
    pub fn debug_token_scores(&self, text: &str) -> String {
        let mut slot = self.vsm.borrow_mut();
        let Some(model) = slot.as_mut() else {
            return "[]".to_string();
        };
        let tokens: Vec<&str> = text.split_whitespace().collect();
        let Ok(t_len) = model.forward(&tokens) else {
            return "[]".to_string();
        };
        let mut output = Vec::with_capacity(t_len);
        for i in 0..t_len {
            let logits = &model.logits()[i * 3..(i + 1) * 3];
            let max = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let denom: f32 = logits.iter().map(|value| (value - max).exp()).sum();
            let p_typo = (logits[1] - max).exp() / denom;

            let candidates = candidate_variants(tokens[i]);
            let candidate_refs: Vec<&str> = candidates.iter().map(String::as_str).collect();
            let mut scores = vec![0.0f32; candidate_refs.len()];
            let hidden = model.hidden(i).to_vec();
            model.score_candidates(&hidden, &candidate_refs, &mut scores);
            let mut ranked: Vec<(usize, f32)> = scores.iter().copied().enumerate().collect();
            ranked.sort_by(|left, right| right.1.total_cmp(&left.1));
            let top3: Vec<serde_json::Value> = ranked
                .iter()
                .take(3)
                .map(|(index, score)| {
                    serde_json::json!({
                        "token": candidates[*index],
                        "score": score,
                    })
                })
                .collect();
            output.push(serde_json::json!({
                "token": tokens[i],
                "p_typo": p_typo,
                "candidates": top3,
            }));
        }
        serde_json::to_string(&output).unwrap_or_else(|_| "[]".to_string())
    }

    fn symbolic_diagnostics(&self, text: &str) -> Vec<Diagnostic> {
        self.inner
            .audit(text)
            .into_iter()
            .filter_map(|finding| {
                let start = char_to_byte(text, finding.start);
                let end = char_to_byte(text, finding.end);
                if start >= end || end > text.len() {
                    return None;
                }
                let suggestion = finding.suggestion?;
                if suggestion.is_empty() {
                    return None;
                }
                Some(Diagnostic {
                    start,
                    end,
                    raw: finding.matched_span,
                    suggestion,
                    source: "symbolic".to_string(),
                    severity: if finding.severity == "advisory" || finding.severity == "minor" {
                        "advisory".to_string()
                    } else {
                        "error".to_string()
                    },
                })
            })
            .collect()
    }

    #[cfg(feature = "cascade")]
    fn context_hints(&self, text: &str) -> Vec<Diagnostic> {
        let bigram = BIGRAM
            .get_or_init(|| BigramTable::from_bytes(VBG_BYTES))
            .as_ref();
        let mut cascade = self.cascade.borrow_mut();
        if cascade.is_none() {
            *cascade = VsmCascadeScorer::new(VSM_BYTES).ok();
        }
        let Some(scorer) = cascade.as_ref() else {
            return Vec::new();
        };
        let config = CascadeConfig::default();
        let tier4 = Tier4Config::default();
        let mut output = Vec::new();
        for chunk in split_text_chunks(text, MAX_CHUNK_BYTES) {
            let slice = &text[chunk.start..chunk.end];
            if slice.trim().is_empty() || !slice.chars().any(char::is_alphabetic) {
                continue;
            }
            let locked = vec![false; slice.len()];
            let mut hints = Vec::new();
            scorer.score_unmasked_regions(slice, &locked, &mut hints);
            let mut external = Vec::new();
            for hint in &hints {
                let mut candidates = Vec::new();
                scorer.decode_top_candidates(hint.start, hint.end, 1, &mut candidates);
                for candidate in candidates {
                    external.push((hint.start, hint.end, candidate));
                }
            }
            let found =
                run_tier4_with_bigram(slice, &hints, &locked, config, &external, bigram, &tier4);
            for diagnostic in found {
                let start = chunk.start + diagnostic.start;
                let end = chunk.start + diagnostic.end;
                if start >= end
                    || end > text.len()
                    || !text.is_char_boundary(start)
                    || !text.is_char_boundary(end)
                {
                    continue;
                }
                output.push(Diagnostic {
                    start,
                    end,
                    raw: diagnostic.original,
                    suggestion: diagnostic.suggestion,
                    source: "context_hint".to_string(),
                    severity: "advisory".to_string(),
                });
            }
        }

        // Vùng chồng lấn có thể sinh cùng một hint ở hai chunk: khử trùng theo span + gợi ý.
        output.sort_by(|a, b| {
            a.start
                .cmp(&b.start)
                .then_with(|| a.end.cmp(&b.end))
                .then_with(|| a.suggestion.cmp(&b.suggestion))
        });
        output
            .dedup_by(|a, b| a.start == b.start && a.end == b.end && a.suggestion == b.suggestion);
        output
    }

    /// Kiểm toán/soát lỗi văn bản và trả về JSON Report (Điểm số, danh sách lỗi, tọa độ span, gợi ý sửa)
    /// `register`: Tùy chọn ngữ vực ("general", "literary", "administrative", "technical", "journalism")
    #[wasm_bindgen]
    pub fn audit(&self, text: &str, register: Option<String>) -> String {
        let mut auditor = self.inner.clone();
        if let Some(reg_str) = register {
            auditor
                .config_mut()
                .set_register(vwi_core::types::Register::parse(&reg_str));
        }
        let report = auditor.audit_document(text);
        report.to_json()
    }

    /// Tách từ tiếng Việt kèm nhãn từ loại UPOS
    #[wasm_bindgen]
    pub fn tokenize(&self, text: &str) -> String {
        let tokens = vwi_core::segmentation::viterbi_segmenter::tokenize_viterbi(text);
        serde_json::to_string(&tokens).unwrap_or_else(|_| "[]".to_string())
    }
}
