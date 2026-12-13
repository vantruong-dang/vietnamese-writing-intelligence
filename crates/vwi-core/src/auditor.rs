use crate::report::AuditReport;
use crate::rules::*;
use crate::segmentation::split_sentences;
use crate::types::{Finding, Register, RuleStandard, Severity};
use crate::unicode_utils::{normalize_nfc, NfcOffsetMap};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// Cấu hình kiểm toán ngôn ngữ học (Auditor Configuration).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AuditorConfig {
    /// Danh sách các mã luật bị vô hiệu hóa (disabled).
    #[serde(default)]
    pub disabled_rules: HashSet<String>,
    /// Nhóm thể loại được kích hoạt (nếu None thì cho phép toàn bộ).
    #[serde(default)]
    pub enabled_categories: Option<HashSet<String>>,
    /// Ghi đè mức độ nghiêm trọng (pattern_id -> new severity, e.g. "warning", "critical", "minor", "suggestion").
    #[serde(default)]
    pub severity_overrides: HashMap<String, String>,
    /// Ngưỡng mức độ nghiêm trọng tối thiểu (nếu Some, bỏ qua các finding dưới ngưỡng này).
    #[serde(default)]
    pub min_severity: Option<Severity>,
    /// Ngữ vực của văn bản (Text Register). Mặc định là General.
    #[serde(default)]
    pub register: Register,
}

impl AuditorConfig {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_register(&mut self, register: Register) -> &mut Self {
        self.register = register;
        self
    }

    pub fn disable_rule(&mut self, rule_id: impl Into<String>) -> &mut Self {
        self.disabled_rules.insert(rule_id.into());
        self
    }

    pub fn enable_rule(&mut self, rule_id: &str) -> &mut Self {
        self.disabled_rules.remove(rule_id);
        self
    }

    pub fn set_enabled_categories(&mut self, categories: Vec<String>) -> &mut Self {
        self.enabled_categories = Some(categories.into_iter().collect());
        self
    }

    pub fn override_severity(
        &mut self,
        rule_id: impl Into<String>,
        severity: impl Into<String>,
    ) -> &mut Self {
        self.severity_overrides
            .insert(rule_id.into(), severity.into());
        self
    }

    pub fn set_min_severity(&mut self, min: Severity) -> &mut Self {
        self.min_severity = Some(min);
        self
    }

    #[inline]
    pub fn is_rule_enabled(&self, rule_id: &str, category: &str) -> bool {
        if self.disabled_rules.contains(rule_id) {
            return false;
        }
        if let Some(ref cats) = self.enabled_categories {
            if !cats.contains(category) {
                return false;
            }
        }
        true
    }
}

/// Động cơ kiểm toán ngôn ngữ học cấp cao (High-Level Auditor).
/// Hỗ trợ cấu hình bộ lọc luật, nhóm thể loại, ghi đè mức độ nghiêm trọng (Voice Profile),
/// và xử lý tài liệu lớn song song bằng Rayon đa luồng.
#[derive(Debug, Clone, Default)]
pub struct Auditor {
    pub config: AuditorConfig,
}

impl Auditor {
    pub fn new() -> Self {
        Self {
            config: AuditorConfig::default(),
        }
    }

    pub fn with_config(config: AuditorConfig) -> Self {
        Self { config }
    }

    pub fn config(&self) -> &AuditorConfig {
        &self.config
    }

    pub fn config_mut(&mut self) -> &mut AuditorConfig {
        &mut self.config
    }

    /// Kiểm toán một đoạn văn bản đơn lẻ, tự động áp dụng cấu hình kích hoạt/vô hiệu hóa và ghi đè severity.
    ///
    /// Văn bản được chuẩn hóa NFC trước khi phân tích. Nếu đầu vào là NFD, mọi
    /// offset (`start`/`end`, `matched_span`, `fix`) được quy đổi ngược về chuỗi
    /// gốc để không lệch vị trí khi bôi đen/sửa nhanh.
    pub fn audit(&self, text: &str) -> Vec<Finding> {
        let normalized = normalize_nfc(text);
        if normalized == text {
            return self.audit_nfc(text);
        }

        let map = NfcOffsetMap::new(text);
        let mut findings = self.audit_nfc(&normalized);
        for finding in &mut findings {
            map.remap_finding(finding, text);
        }

        let original_len = text.chars().count();
        findings.retain(|f| f.start < f.end && f.end <= original_len);
        findings.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| a.end.cmp(&b.end)));
        findings
    }

    fn audit_nfc(&self, text: &str) -> Vec<Finding> {
        let mut findings = Vec::new();

        // ── TẦNG MẶT NẠ BẢO VỆ TOÀN CỤC BẢO TOÀN TỌA ĐỘ (SPACE-PRESERVING SHIELD) ──
        // Che chắn triệt để mã code, inline code, URLs, CLI flags, tên tệp, bảng Markdown
        // bằng khoảng trắng có cùng độ dài ký tự để bảo toàn tuyệt đối tọa độ ký tự (Offsets).
        let masked_text = crate::rules::masking::create_masked_text_for_audit(text);

        // ── NGUYÊN LÝ 1: PIPELINE TÁCH RANH GIỚI CÂU (SENTENCE-BOUNDED SCOPE) ──
        // Các luật cú pháp, ngữ pháp chức năng chỉ hoạt động trên 1 câu duy nhất.
        // Tuyệt đối không thể xảy ra hiện tượng quét tràn ngữ cảnh (Context Bleeding).
        let sentences = split_sentences(&masked_text);

        for sent in &sentences {
            let s_text = sent.text;
            let offset = sent.start_char;
            let mut sent_findings = Vec::new();

            // 1. Nhóm bị động nhân tạo & thụ hưởng dư thừa
            if self.config.is_rule_enabled(ARTIFICIAL_PASSIVE_RULE_ID, "syntax") {
                sent_findings.extend(evaluate_artificial_passive_fast(s_text));
            }
            if self.config.is_rule_enabled(REDUNDANT_BENEFICIARY_RULE_ID, "syntax") {
                sent_findings.extend(evaluate_redundant_beneficiary_passive(s_text));
            }

            // 2. Nhóm cấu trúc Khung đề - Chủ đề
            if self.config.is_rule_enabled(CRIPPLED_TOPIC_RULE_ID, "syntax") {
                sent_findings.extend(evaluate_crippled_prepositional_topic(s_text));
            }
            if self.config.is_rule_enabled(PREP_CONJ_RULE_ID, "syntax") {
                sent_findings.extend(evaluate_preposition_conjunction_conflict(s_text));
            }

            // 4. Nhóm dịch ngữ & danh từ hóa & chủ ngữ giả
            if self.config.is_rule_enabled(NOMINALIZATION_HEAVY_RULE_ID, "translationese") {
                sent_findings.extend(evaluate_nominalization_heavy(s_text));
            }
            if self.config.is_rule_enabled(TEMPORAL_FRAMING_RULE_ID, "translationese") {
                sent_findings.extend(evaluate_temporal_framing(s_text));
            }
            if self.config.is_rule_enabled(TRANSLATIONESE_SOLEIL_RULE_ID, "translationese") {
                sent_findings.extend(evaluate_translationese_soleil(s_text));
            }
            if self.config.is_rule_enabled(DUMMY_IT_RULE_ID, "translationese")
                || self.config.is_rule_enabled(ADJECTIVAL_SUFFIX_FAKE_RULE_ID, "translationese")
            {
                let dummy_findings = evaluate_dummy_it_translationese(s_text);
                sent_findings.extend(
                    dummy_findings
                        .into_iter()
                        .filter(|f| self.config.is_rule_enabled(&f.pattern_id, &f.category)),
                );
            }

            // 5. Nhóm liên từ nhượng bộ, xung đột kép & thời thể
            if self.config.is_rule_enabled(FACTUAL_CONCESSIVE_RULE_ID, "syntax") {
                sent_findings.extend(evaluate_factual_concessive_misuse(s_text));
            }
            if self.config.is_rule_enabled(HYPOTHETICAL_CONCESSIVE_RULE_ID, "syntax") {
                sent_findings.extend(evaluate_hypothetical_concessive_misuse(s_text));
            }
            if self.config.is_rule_enabled(CONCESSIVE_INVERSION_RULE_ID, "syntax") {
                sent_findings.extend(evaluate_concessive_inversion(s_text));
            }
            if self.config.is_rule_enabled(ASPECT_MECHANICS_RULE_ID, "aspect") {
                sent_findings.extend(evaluate_aspect_mechanics(s_text));
            }

            // 6. Nhóm cú pháp đối ngẫu & trần thuật
            if self.config.is_rule_enabled(SYNTAX_REPORTING_RULE_ID, "syntax") {
                sent_findings.extend(evaluate_syntax_reporting(s_text));
            }
            if self.config.is_rule_enabled(SYNTAX_REDUNDANT_REPORTING_LA_RULE_ID, "syntax") {
                sent_findings.extend(evaluate_redundant_reporting_la(s_text));
            }
            if self.config.is_rule_enabled(SYNTAX_REDUNDANT_CONJ_PAIRS_RULE_ID, "syntax") {
                sent_findings.extend(evaluate_redundant_conjunction_pairs(s_text));
            }
            if self.config.is_rule_enabled(SYNTAX_HE_NEN_MISUSE_RULE_ID, "syntax") {
                sent_findings.extend(evaluate_he_nen(s_text));
            }
            if self.config.is_rule_enabled(SYNTAX_MISSING_THI_AFTER_NEU_RULE_ID, "syntax") {
                sent_findings.extend(evaluate_missing_thi_after_neu(s_text));
            }
            if self.config.is_rule_enabled(SYNTAX_MISSING_BAY_NHIEU_RULE_ID, "syntax") {
                sent_findings.extend(evaluate_missing_bay_nhieu(s_text));
            }
            if self.config.is_rule_enabled(SYNTAX_REDUNDANT_CAUSE_RULE_ID, "syntax") {
                sent_findings.extend(evaluate_redundant_cause(s_text));
            }
            if self.config.is_rule_enabled(WRONG_BANG_RULE_ID, "translationese") {
                sent_findings.extend(evaluate_wrong_bang(s_text));
            }
            if self.config.is_rule_enabled(SYNTAX_PARALLEL_RULE_ID, "syntax") {
                sent_findings.extend(evaluate_syntax_parallel(s_text));
            }
            if self.config.is_rule_enabled(SYNTAX_CLICHE_RULE_ID, "cliche") {
                sent_findings.extend(evaluate_syntax_cliche(s_text));
            }
            if self
                .config
                .is_rule_enabled(PAST_FUTURE_CONFLICT_RULE_ID, "syntax")
            {
                sent_findings.extend(evaluate_past_future_conflict(s_text));
            }

            // 6b. Cảm biến cấu trúc câu bằng POS (Advisory — không trừ điểm)
            if self.config.is_rule_enabled(SUBJECT_VERB_GAP_RULE_ID, "syntax") {
                sent_findings.extend(evaluate_subject_verb_gap(s_text));
            }
            if self
                .config
                .is_rule_enabled(LIST_STRUCTURE_MISMATCH_RULE_ID, "syntax")
            {
                sent_findings.extend(evaluate_list_structure_mismatch(s_text));
            }
            if self
                .config
                .is_rule_enabled(CLASSIFIER_MISMATCH_RULE_ID, "syntax")
            {
                sent_findings.extend(evaluate_classifier_mismatch(s_text));
            }
            if self
                .config
                .is_rule_enabled(ADVERB_PLACEMENT_RULE_ID, "syntax")
            {
                sent_findings.extend(evaluate_adverb_placement(s_text));
            }

            // 7. Nhóm từ vựng lai căng
            if self.config.is_rule_enabled(SUPERLATIVE_CHI_IT_RULE_ID, "lexical") {
                sent_findings.extend(evaluate_superlative_misuse(s_text));
            }
            if self.config.is_rule_enabled(SUYT_NUA_THI_RULE_ID, "lexical") {
                sent_findings.extend(evaluate_suyt_nua_thi(s_text));
            }

            // Tịnh tiến tọa độ ký tự từ câu về văn bản gốc
            for mut f in sent_findings {
                f.start += offset;
                f.end += offset;
                if let Some(fix) = &mut f.fix {
                    fix.start += offset;
                    fix.end += offset;
                }
                findings.push(f);
            }
        }

        // 3. Nhóm trùng ngữ logic (chạy trên toàn văn bản)
        if self.config.is_rule_enabled(LOGICAL_PLEONASM_RULE_ID, "pleonasm") {
            findings.extend(evaluate_logical_pleonasm(&masked_text));
        }
        if self.config.is_rule_enabled(EXCESSIVE_SU_RULE_ID, "pleonasm") {
            findings.extend(evaluate_excessive_su(&masked_text));
        }

        // 4b. Nhóm thành ngữ / cụm từ dịch ngô nghê (toàn văn bản)
        if self.config.is_rule_enabled(TRANSLATIONESE_CLICHES_RULE_ID, "translationese") {
            findings.extend(evaluate_translationese_cliches(&masked_text));
        }

        // 8. Nhóm công thức & sáo ngữ AI (Humanizer)
        if self.config.is_rule_enabled(AI_OPENING_RULE_ID, "humanizer") {
            findings.extend(evaluate_ai_opening_cliche(&masked_text));
        }
        if self.config.is_rule_enabled(AI_SUMMARY_RULE_ID, "humanizer") {
            findings.extend(evaluate_ai_summary_tail(&masked_text));
        }
        if self.config.is_rule_enabled(FORMULAIC_METAPHOR_RULE_ID, "humanizer") {
            findings.extend(evaluate_formulaic_metaphor(&masked_text));
        }
        if self.config.is_rule_enabled(AI_DISCOVERED_CLICHE_RULE_ID, "humanizer") {
            findings.extend(evaluate_discovered_ai_cliches(&masked_text));
        }
        if self.config.is_rule_enabled(AI_FILLER_WORDS_RULE_ID, "humanizer") {
            findings.extend(evaluate_ai_filler_words(&masked_text));
        }

        // 9. Nhóm sáo ngữ hành chính & đệm từ rỗng (Aho-Corasick)
        if self.config.is_rule_enabled(BUREAUCRATIC_VERB_PADDING_RULE_ID, "bureaucracy")
            || self.config.is_rule_enabled(REDUNDANT_CONNECTORS_RULE_ID, "bureaucracy")
            || self.config.is_rule_enabled(VAGUE_INTENSIFIER_RULE_ID, "bureaucracy")
        {
            let bureau_findings = evaluate_bureaucratic_rules(&masked_text);
            findings.extend(
                bureau_findings
                    .into_iter()
                    .filter(|f| self.config.is_rule_enabled(&f.pattern_id, &f.category)),
            );
        }

        // 10. Cảm biến ngữ âm & tiết tấu định lượng (Prosodic Advisory Sensor)
        if self.config.is_rule_enabled(PROSODIC_EXCESSIVE_TRAC_RULE_ID, "prosody") {
            findings.extend(evaluate_prosody(&masked_text, self.config.register));
        }

        // 11. Nhóm quy chuẩn chính tả, dấu câu & dính phím Telex (Nghị định 30/2020/NĐ-CP)
        if self
            .config
            .enabled_categories
            .as_ref()
            .map_or(true, |cats| cats.contains("orthography"))
        {
            let orth_findings =
                evaluate_orthography_with_register(&masked_text, self.config.register);
            findings.extend(
                orth_findings
                    .into_iter()
                    .filter(|f| self.config.is_rule_enabled(&f.pattern_id, &f.category)),
            );
        }

        // 12. Quy chuẩn thể thức hành chính (Nghị định 30) — chỉ trong ngữ vực
        // hành chính, tránh bắt oan văn xuôi/báo chí.
        if self.config.register == Register::Administrative
            && self
                .config
                .enabled_categories
                .as_ref()
                .map_or(true, |cats| cats.contains("admin_format"))
        {
            let admin_findings = evaluate_admin_format(text);
            findings.extend(
                admin_findings
                    .into_iter()
                    .filter(|f| self.config.is_rule_enabled(&f.pattern_id, &f.category)),
            );
        }

        // 13. Lỗi real-word / ngữ cảnh
        if self.config.is_rule_enabled(REAL_WORD_RULE_ID, "real_word") {
            let real_word_findings = evaluate_real_word_errors(&masked_text);
            findings.extend(
                real_word_findings
                    .into_iter()
                    .filter(|f| self.config.is_rule_enabled(&f.pattern_id, &f.category)),
            );
        }

        // 13b. Confusion-pair collocation (sữa nhà -> sửa nhà, ...)
        if self
            .config
            .is_rule_enabled(COLLOCATION_CONFUSION_RULE_ID, "spelling")
        {
            findings.extend(evaluate_collocation_confusion(&masked_text));
        }

        // 13a. Ngữ cảnh, lặp từ, sai giọng (Advisory)
        let confusion_checks: [(bool, Vec<Finding>); 3] = [
            (
                self.config
                    .is_rule_enabled(CONTEXT_CONFUSION_RULE_ID, "syntax"),
                evaluate_context_confusions(&masked_text),
            ),
            (
                self.config
                    .is_rule_enabled(DUPLICATE_WORD_RULE_ID, "syntax"),
                evaluate_duplicate_function_words(&masked_text),
            ),
            (
                self.config
                    .is_rule_enabled(VOICE_MISMATCH_RULE_ID, "syntax"),
                evaluate_voice_mismatch(&masked_text),
            ),
        ];
        for (enabled, group) in confusion_checks {
            if enabled {
                findings.extend(
                    group
                        .into_iter()
                        .filter(|f| self.config.is_rule_enabled(&f.pattern_id, &f.category)),
                );
            }
        }

        // 13b. Sửa lỗi âm tiết OOV bằng từ điển + bigram LM (Advisory)
        if self
            .config
            .is_rule_enabled(SPELLCHECK_RULE_ID, "orthography")
        {
            findings.extend(
                evaluate_spellcheck(&masked_text)
                    .into_iter()
                    .filter(|f| self.config.is_rule_enabled(&f.pattern_id, &f.category)),
            );
        }

        // 13b-bis. Từ điển lỗi chính tả phổ biến (binary search trên cửa sổ 2–3 từ).
        // Chạy sau spellcheck để có thể thay thế gợi ý OOV (advisory) bằng
        // finding major có sẵn bản sửa chính xác. Nếu trùng span với một rule
        // khác có severity cao hơn/ngang, giữ finding cũ để không đổi hành vi.
        if self
            .config
            .is_rule_enabled(COMMON_MISSPELLING_RULE_ID, "orthography")
        {
            let candidates = evaluate_common_misspellings(&masked_text)
                .into_iter()
                .filter(|f| self.config.is_rule_enabled(&f.pattern_id, &f.category));
            for candidate in candidates {
                match findings
                    .iter_mut()
                    .find(|f| f.start == candidate.start && f.end == candidate.end)
                {
                    Some(existing) => {
                        if Severity::parse(&candidate.severity)
                            > Severity::parse(&existing.severity)
                        {
                            *existing = candidate;
                        }
                    }
                    None => findings.push(candidate),
                }
            }
        }

        // 13c. Context spellchecker bằng bigram (chỉ advisory, feature opt-in)
        #[cfg(feature = "context-lm")]
        if self.config.register != Register::Administrative
            && self
                .config
                .is_rule_enabled(CONTEXT_SPELLCHECK_RULE_ID, "spellcheck")
        {
            findings.extend(
                evaluate_context_spellcheck(&masked_text)
                    .into_iter()
                    .filter(|f| self.config.is_rule_enabled(&f.pattern_id, &f.category)),
            );
        }

        // 14. Teencode / viết tắt mạng xã hội (Advisory — không trừ điểm)
        if self.config.is_rule_enabled(TEENCODE_RULE_ID, "teencode") {
            findings.extend(
                evaluate_teencode(&masked_text)
                    .into_iter()
                    .filter(|f| self.config.is_rule_enabled(&f.pattern_id, &f.category)),
            );
        }

        // Khôi phục matched_span văn bản nguyên bản từ text gốc (thay vì khoảng trắng từ masked_text)
        let orig_chars: Vec<char> = text.chars().collect();
        for f in &mut findings {
            if f.start < f.end && f.end <= orig_chars.len() {
                f.matched_span = orig_chars[f.start..f.end].iter().collect();
            }
        }

        // Áp dụng ghi đè severity nếu có
        if !self.config.severity_overrides.is_empty() {
            for f in &mut findings {
                if let Some(new_sev) = self.config.severity_overrides.get(&f.pattern_id) {
                    f.severity = new_sev.clone();
                }
            }
        }

        // Lọc theo min_severity nếu có
        if let Some(min_sev) = self.config.min_severity {
            findings.retain(|f| Severity::parse(&f.severity) >= min_sev);
        }

        // Sắp xếp các phát hiện theo thứ tự xuất hiện trong văn bản
        findings.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| a.end.cmp(&b.end)));

        // Gắn nhãn nguồn chuẩn cho UI/CLI (NĐ 30, QĐ 1989, VN-locale...).
        for finding in &mut findings {
            if finding.standard.is_none() {
                finding.standard = RuleStandard::classify(&finding.pattern_id);
            }
        }

        // Gộp registry tên cơ quan: hai tầng có thể cùng báo một span.
        findings.dedup_by(|later, earlier| {
            later.start == earlier.start
                && later.end == earlier.end
                && matches!(
                    (earlier.pattern_id.as_str(), later.pattern_id.as_str()),
                    (
                        "DECREE30_AGENCY_CAPITALIZATION",
                        "R10_AGENCY_NAME_CAPITALIZATION"
                    ) | (
                        "R10_AGENCY_NAME_CAPITALIZATION",
                        "DECREE30_AGENCY_CAPITALIZATION"
                    )
                )
        });

        findings
    }

    /// Kiểm toán danh sách nhiều tài liệu/đoạn văn bản song song trên đa nhân CPU thông qua Rayon.
    pub fn audit_batch(&self, texts: &[&str]) -> Vec<Vec<Finding>> {
        texts.par_iter().map(|text| self.audit(text)).collect()
    }

    /// Kiểm toán toàn diện văn bản, tự động tách từ bằng Viterbi để đếm word count và sinh AuditReport hoàn chỉnh.
    pub fn audit_document(&self, text: &str) -> AuditReport {
        #[cfg(not(target_arch = "wasm32"))]
        let start_time = std::time::Instant::now();
        let tokens = crate::segmentation::viterbi_segmenter::tokenize_viterbi(text);
        let word_count = tokens.len();
        let findings = self.audit(text);
        #[cfg(not(target_arch = "wasm32"))]
        let elapsed = start_time.elapsed().as_secs_f64() * 1000.0;
        #[cfg(target_arch = "wasm32")]
        let elapsed = 0.0;
        AuditReport::calculate(text, findings, word_count, elapsed)
    }

    /// Kiểm toán toàn diện danh sách nhiều tài liệu song song trên đa nhân CPU thông qua Rayon.
    pub fn audit_document_batch(&self, texts: &[&str]) -> Vec<AuditReport> {
        texts.par_iter().map(|text| self.audit_document(text)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_auditor_default() {
        let auditor = Auditor::new();
        let text = "Trong tình hình hiện nay đòi hỏi giải pháp tối ưu nhất được triển khai bởi nhóm.";
        let findings = auditor.audit(text);

        assert!(findings.len() >= 3);
        let ids: Vec<&str> = findings.iter().map(|f| f.pattern_id.as_str()).collect();
        assert!(ids.contains(&"CRIPPLED_PREPOSITIONAL_TOPIC"));
        assert!(ids.contains(&"LOGICAL_PLEONASM"));
        assert!(ids.contains(&"ARTIFICIAL_PASSIVE_BE_BY"));
    }

    #[test]
    fn test_auditor_disabled_rule() {
        let mut config = AuditorConfig::new();
        config.disable_rule("ARTIFICIAL_PASSIVE_BE_BY");
        let auditor = Auditor::with_config(config);

        let text = "Dự án được triển khai bởi nhóm.";
        let findings = auditor.audit(text);
        let ids: Vec<&str> = findings.iter().map(|f| f.pattern_id.as_str()).collect();
        assert!(!ids.contains(&"ARTIFICIAL_PASSIVE_BE_BY"));
    }

    #[test]
    fn test_auditor_category_filter() {
        let mut config = AuditorConfig::new();
        config.set_enabled_categories(vec!["bureaucracy".to_string()]);
        let auditor = Auditor::with_config(config);

        let text = "Nó là rất quan trọng để tiến hành thực hiện phương án này được duyệt bởi sếp.";
        let findings = auditor.audit(text);

        // Chỉ cho phép bureaucracy, các lỗi syntax/translationese sẽ bị lọc bỏ
        for f in &findings {
            assert_eq!(f.category, "bureaucracy");
        }
        let ids: Vec<&str> = findings.iter().map(|f| f.pattern_id.as_str()).collect();
        assert!(ids.contains(&"BUREAUCRATIC_VERB_PADDING"));
        assert!(!ids.contains(&"DUMMY_IT_TRANSLATIONESE"));
        assert!(!ids.contains(&"ARTIFICIAL_PASSIVE_BE_BY"));
    }

    #[test]
    fn test_auditor_severity_override() {
        let mut config = AuditorConfig::new();
        config.override_severity("BUREAUCRATIC_VERB_PADDING", "critical");
        let auditor = Auditor::with_config(config);

        let text = "Chúng tôi tiến hành thực hiện kế hoạch.";
        let findings = auditor.audit(text);
        let finding = findings
            .iter()
            .find(|f| f.pattern_id == "BUREAUCRATIC_VERB_PADDING")
            .unwrap();
        assert_eq!(finding.severity, "critical");
    }

    #[test]
    fn test_auditor_audit_batch_rayon() {
        let auditor = Auditor::new();
        let docs = vec![
            "Trong tình hình hiện nay đòi hỏi giải pháp tối ưu nhất.",
            "Dự án được triển khai bởi ban giám đốc.",
            "Chúng tôi tiến hành thực hiện công tác kiểm tra.",
        ];

        let batch_findings = auditor.audit_batch(&docs);
        assert_eq!(batch_findings.len(), 3);
        assert!(!batch_findings[0].is_empty());
        assert!(!batch_findings[1].is_empty());
        assert!(!batch_findings[2].is_empty());
    }

    #[test]
    fn test_auditor_document_report() {
        let auditor = Auditor::new();
        let text = "Không thể phủ nhận rằng trong tình hình hiện nay đòi hỏi giải pháp tối ưu nhất được triển khai bởi nhóm.";
        let report = auditor.audit_document(text);

        assert!(report.word_count > 10);
        assert!(!report.findings.is_empty());
        assert!(report.score < 90.0);
        assert!(report.execution_time_ms >= 0.0);
        let md = report.to_markdown();
        assert!(md.contains("# BÁO CÁO KIỂM TOÁN VĂN BẢN"));
        let json = report.to_json();
        assert!(json.contains("\"score\":"));
    }

    #[test]
    fn test_auditor_min_severity() {
        let mut config = AuditorConfig::new();
        config.set_min_severity(Severity::Major);
        let auditor = Auditor::with_config(config);

        // Văn bản có cả Minor (tối ưu nhất) và Major (bị động nhân tạo, khung đề)
        let text = "Giải pháp tối ưu nhất được triển khai bởi nhóm.";
        let findings = auditor.audit(text);

        for f in &findings {
            let sev = Severity::parse(&f.severity);
            assert!(sev >= Severity::Major);
        }
    }

    #[test]
    fn test_auditor_common_misspelling_end_to_end() {
        let auditor = Auditor::new();
        let text = "Chúng ta cần sử lý hồ sơ và bổ xung tài liệu trước khi chỉnh chu báo cáo.";
        let findings = auditor.audit(text);

        let misspellings: Vec<_> = findings
            .iter()
            .filter(|f| f.pattern_id == COMMON_MISSPELLING_RULE_ID)
            .collect();
        assert_eq!(
            misspellings.len(),
            3,
            "Phải bắt đủ 3 lỗi chính tả phổ biến: {findings:?}"
        );

        let suggestions: Vec<_> = misspellings
            .iter()
            .map(|f| f.suggestion.clone().unwrap_or_default())
            .collect();
        assert!(suggestions.contains(&"xử lý".to_string()));
        assert!(suggestions.contains(&"bổ sung".to_string()));
        assert!(suggestions.contains(&"chỉn chu".to_string()));

        for f in misspellings {
            assert_eq!(f.severity, "major");
            assert_eq!(f.category, "orthography");
        }
    }

    #[test]
    fn test_auditor_common_misspelling_no_prefix_false_positive() {
        let auditor = Auditor::new();
        let findings = auditor.audit("Bác trai và bác gái mới từ quê ra thăm gia đình tôi.");
        assert!(
            findings
                .iter()
                .all(|f| f.pattern_id != COMMON_MISSPELLING_RULE_ID),
            "Bắt oan 'thăm gia' trong 'thăm gia đình': {findings:?}"
        );
    }

    #[test]
    fn test_auditor_common_misspelling_preserves_case_and_no_duplicate_span() {
        let auditor = Auditor::new();
        let findings = auditor.audit("Sử lý và BỔ XUNG hồ sơ.");

        let spans: Vec<_> = findings
            .iter()
            .filter(|f| f.pattern_id == COMMON_MISSPELLING_RULE_ID)
            .map(|f| (f.matched_span.clone(), f.suggestion.clone().unwrap_or_default()))
            .collect();
        assert!(spans.contains(&("Sử lý".to_string(), "Xử lý".to_string())));
        assert!(spans.contains(&("BỔ XUNG".to_string(), "BỔ SUNG".to_string())));

        // Không rule nào khác được chiếm cùng span.
        for f in findings.iter().filter(|f| f.pattern_id == COMMON_MISSPELLING_RULE_ID) {
            let overlapping = findings
                .iter()
                .filter(|other| other.pattern_id != COMMON_MISSPELLING_RULE_ID)
                .any(|other| other.start == f.start && other.end == f.end);
            assert!(!overlapping, "Trùng span với rule khác: {f:?}");
        }
    }
}
