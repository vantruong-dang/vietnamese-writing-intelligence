//! Hồi quy cho 3 chế độ: `general`, `admin_nd30`, `edu_1989`.
//!
//! Mục tiêu: khóa chặt ranh giới ngữ vực, ngoại lệ Phụ lục II NĐ 30, và hợp đồng
//! offset NFC ↔ văn bản gốc (NFD).

use unicode_normalization::UnicodeNormalization;
use vwi_core::types::{Register, RuleStandard};
use vwi_core::{Auditor, Finding};

fn audit(text: &str, register: Register) -> Vec<Finding> {
    let mut auditor = Auditor::default();
    auditor.config_mut().set_register(register);
    auditor.audit(text)
}

fn ids(findings: &[Finding]) -> Vec<&str> {
    findings.iter().map(|f| f.pattern_id.as_str()).collect()
}

#[test]
fn general_does_not_fire_nd30_rules() {
    let text = "Bộ Giáo Dục Và Đào Tạo ban hành. Văn bản dùng hòa bình nhưng lại ghi hoà nhạc.";
    let findings = audit(text, Register::General);

    assert!(
        !ids(&findings).iter().any(|id| id.starts_with("DECREE30_")),
        "general không được chạy rule NĐ 30: {:?}",
        ids(&findings)
    );
    assert!(
        findings
            .iter()
            .any(|f| f.pattern_id == "ORTHOGRAPHY_TONE_INCONSISTENCY"),
        "general vẫn phải bắt nhất quán dấu thanh: {:?}",
        ids(&findings)
    );
}

#[test]
fn admin_nd30_enforces_appendix_ii_and_preserves_exceptions() {
    // Các tên phải giữ nguyên hoa/thường theo III.1.a/b/c.
    let text = "Đoàn làm việc tại tỉnh Bình Dương, phường Bến Nghé, Quận 1, \
                Phường Điện Biên Phủ, Thành phố Hồ Chí Minh và Thủ đô Hà Nội.";
    let findings = audit(text, Register::Administrative);

    assert!(
        !ids(&findings).contains(&"DECREE30_ADMIN_UNIT_LOWERCASE"),
        "Không được hạ chữ thường các trường hợp chuẩn/ngoại lệ: {:?}",
        findings
            .iter()
            .filter(|f| f.pattern_id == "DECREE30_ADMIN_UNIT_LOWERCASE")
            .map(|f| f.matched_span.as_str())
            .collect::<Vec<_>>()
    );

    // Viết hoa danh từ chung trước địa danh thuần túy giữa câu phải bị bắt.
    let wrong = "Đoàn làm việc tại Tỉnh Bình Dương.";
    assert!(
        ids(&audit(wrong, Register::Administrative)).contains(&"DECREE30_ADMIN_UNIT_LOWERCASE"),
        "Phải bắt 'Tỉnh ' giữa câu"
    );
}

#[test]
fn admin_nd30_nhan_dan_context_and_semicolon() {
    let text =
        "Ủy ban nhân dân tỉnh báo cáo lên Nhân dân. Căn cứ quy định; xét đề nghị: triển khai ngay.";
    let findings = audit(text, Register::Administrative);

    // Không được biến "nhân dân" trong tên cơ quan thành "Nhân dân".
    assert!(
        !findings
            .iter()
            .any(|f| f.pattern_id == "R4_SPECIAL_NOUN_CAPITALIZATION"
                && f.matched_span == "nhân dân"),
        "Không được viết hoa 'nhân dân' trong tên cơ quan: {:?}",
        findings
            .iter()
            .map(|f| (f.pattern_id.as_str(), f.matched_span.as_str()))
            .collect::<Vec<_>>()
    );

    // Không ép viết hoa sau ';' hoặc ':'.
    assert!(
        !findings
            .iter()
            .any(|f| f.pattern_id == "SENTENCE_CAPITALIZATION"),
        "Không được báo viết hoa sau ';' / ':': {:?}",
        ids(&findings)
    );
}

#[test]
fn nfd_and_nfc_inputs_produce_aligned_spans() {
    let nfc_text = "Bộ Giáo Dục Và Đào Tạo ban hành ngày 5 tháng 3 năm 2020.";
    let nfd_text: String = nfc_text.nfd().collect();
    assert_ne!(
        nfc_text.chars().count(),
        nfd_text.chars().count(),
        "Ca test phải thực sự lệch số ký tự NFC/NFD"
    );

    let nfc_findings = audit(nfc_text, Register::Administrative);
    let nfd_findings = audit(&nfd_text, Register::Administrative);
    assert_eq!(nfc_findings.len(), nfd_findings.len());

    let nfd_chars: Vec<char> = nfd_text.chars().collect();
    for finding in &nfd_findings {
        assert!(
            finding.start < finding.end && finding.end <= nfd_chars.len(),
            "Span vượt biên: {:?}",
            finding
        );
        let span: String = nfd_chars[finding.start..finding.end].iter().collect();
        assert_eq!(span, finding.matched_span, "matched_span phải khớp bản gốc");
        assert!(
            !span.starts_with('\u{300}') && !span.starts_with('\u{301}'),
            "Không được cắt span bắt đầu bằng dấu tổ hợp: {span:?}"
        );
        if let Some(fix) = &finding.fix {
            assert!(fix.start < fix.end && fix.end <= nfd_chars.len());
        }
    }

    // Nội dung đã chuẩn hóa phải trùng nhau giữa hai đầu vào.
    let nfc_spans: Vec<String> = nfc_findings
        .iter()
        .map(|f| f.matched_span.clone())
        .collect();
    let nfd_spans: Vec<String> = nfd_findings
        .iter()
        .map(|f| vwi_core::normalize_nfc(&f.matched_span))
        .collect();
    assert_eq!(nfc_spans, nfd_spans);
}

#[test]
fn admin_findings_are_labelled_with_nd30_standard() {
    let findings = audit("Hà Nội, ngày 5 tháng 3 năm 2020", Register::Administrative);
    let date = findings
        .iter()
        .find(|f| f.pattern_id == "R1_DATE_PADDING")
        .expect("Phải có finding đệm ngày");
    assert_eq!(date.standard, Some(RuleStandard::Nd30_2020));
}

#[test]
fn edu_1989_covers_articles_8_to_11_and_skips_quotes() {
    let compliant = "Hoà nhạc, thuỷ thủ, khoẻ mạnh; tỉ lệ, kĩ thuật, mĩ thuật.";
    assert!(
        !ids(&audit(compliant, Register::Education))
            .iter()
            .any(|id| id.starts_with("EDU1989_")),
        "Dạng đúng QĐ 1989 không được báo"
    );

    let wrong = "Hòa nhạc, thủy thủ, khỏe mạnh; tỷ lệ, kỹ thuật, mỹ thuật.";
    let findings = audit(wrong, Register::Education);
    let edu_ids: Vec<&str> = ids(&findings)
        .into_iter()
        .filter(|id| id.starts_with("EDU1989_"))
        .collect();
    for expected in [
        "EDU1989_TONE_PLACEMENT",
        "EDU1989_I_Y_SHORT",
        "EDU1989_NUMBER_SPACING",
    ] {
        if expected == "EDU1989_NUMBER_SPACING" {
            continue;
        }
        assert!(edu_ids.contains(&expected), "Thiếu {expected}: {edu_ids:?}");
    }
    assert!(
        findings
            .iter()
            .filter(|f| f.pattern_id.starts_with("EDU1989_"))
            .all(|f| f.standard == Some(RuleStandard::Edu1989))
    );

    // Trích dẫn nguyên văn không bị ép chuẩn.
    let quoted = "Trích nguyên văn: \"kỷ niệm\" và 'tỷ lệ'.";
    assert!(
        !ids(&audit(quoted, Register::Education))
            .iter()
            .any(|id| id.starts_with("EDU1989_")),
        "Không được ép chuẩn trong trích dẫn"
    );

    let money = audit(
        "Số tiền 1.000.000 đồng, phiên bản v1.2.3.",
        Register::Education,
    );
    assert!(
        money
            .iter()
            .any(|f| f.pattern_id == "EDU1989_NUMBER_SPACING")
    );
}

#[test]
fn edu_1989_uses_nd30_capitalization_base_but_not_admin_document_rules() {
    let text = "Bộ Giáo Dục Và Đào Tạo ban hành ngày 5 tháng 3 năm 2020. Số: 12/KH-UBND.";
    let findings = audit(text, Register::Education);
    let ids = ids(&findings);

    assert!(
        ids.contains(&"DECREE30_AGENCY_CAPITALIZATION")
            || ids.contains(&"R10_AGENCY_NAME_CAPITALIZATION"),
        "edu_1989 phải dùng nền viết hoa NĐ 30 cho tên cơ quan: {ids:?}"
    );
    assert!(
        ids.contains(&"R1_DATE_PADDING"),
        "edu_1989 phải dùng nền NĐ 30 cho ngày tháng: {ids:?}"
    );
    assert!(
        !ids.contains(&"R8_DOC_NUMBER_FORMAT"),
        "edu_1989 không được kéo rule số ký hiệu hành chính: {ids:?}"
    );
}

#[test]
fn edu_1989_does_not_inherit_tt01_capitalization() {
    // Điều 4.2 QĐ 1989 viện dẫn TT01/2011 đã bị bãi bỏ; edu_1989 không được
    // áp lại chuẩn viết hoa cũ (Thứ Hai, Tháng Năm, sau dấu ';').
    let text = "Họp vào thứ Hai, tháng Năm; xét đề nghị: triển khai.";
    let findings = audit(text, Register::Education);
    assert!(
        !findings.iter().any(|f| matches!(
            f.pattern_id.as_str(),
            "SENTENCE_CAPITALIZATION" | "R1_DATE_PADDING" | "R2_WEEKDAY"
        )),
        "edu_1989 không được kéo chuẩn viết hoa TT01/2011: {:?}",
        ids(&findings)
    );
}
