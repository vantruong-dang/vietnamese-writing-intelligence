use unicode_normalization::UnicodeNormalization;

/// Chuẩn hóa chuỗi văn bản sang Unicode NFC.
pub fn normalize_nfc(text: &str) -> String {
    text.nfc().collect()
}

/// Cấu trúc hỗ trợ chuyển đổi $O(1)$ giữa UTF-8 byte offset và Unicode char offset.
pub struct CharOffsetMap {
    byte_to_char: Vec<usize>,
    total_chars: usize,
}

impl CharOffsetMap {
    pub fn new(text: &str) -> Self {
        let mut byte_to_char = Vec::with_capacity(text.len() + 1);
        let mut char_count: usize = 0;

        for (byte_idx, _) in text.char_indices() {
            while byte_to_char.len() < byte_idx {
                byte_to_char.push(char_count.saturating_sub(1));
            }
            byte_to_char.push(char_count);
            char_count += 1;
        }

        while byte_to_char.len() <= text.len() {
            byte_to_char.push(char_count);
        }

        Self {
            byte_to_char,
            total_chars: char_count,
        }
    }

    /// Trả về char offset tương ứng với byte offset.
    #[inline]
    pub fn byte_to_char(&self, byte_offset: usize) -> usize {
        if byte_offset >= self.byte_to_char.len() {
            self.total_chars
        } else {
            self.byte_to_char[byte_offset]
        }
    }

    /// Chuyển đổi tuple byte range `(start_byte, end_byte)` sang char range `(start_char, end_char)`.
    #[inline]
    pub fn convert_range(&self, start_byte: usize, end_byte: usize) -> (usize, usize) {
        (self.byte_to_char(start_byte), self.byte_to_char(end_byte))
    }

    /// Alias cho convert_range để đồng nhất phong cách gọi.
    #[inline]
    pub fn byte_range_to_char_range(&self, start_byte: usize, end_byte: usize) -> (usize, usize) {
        self.convert_range(start_byte, end_byte)
    }
}

/// Ánh xạ offset ký tự của chuỗi đã chuẩn hóa NFC về chuỗi gốc (có thể là NFD).
///
/// Tiếng Việt dựng sẵn (NFC) và tổ hợp (NFD) lệch số ký tự, nên finding sinh trên
/// bản NFC phải được quy đổi về vị trí trên văn bản gốc trước khi trả ra UI/CLI.
pub struct NfcOffsetMap {
    /// Với mỗi ký tự của chuỗi NFC, lưu char index tương ứng trên chuỗi gốc.
    nfc_char_to_orig_char: Vec<usize>,
    nfc_char_len: usize,
}

impl NfcOffsetMap {
    pub fn new(original: &str) -> Self {
        use unicode_normalization::char::is_combining_mark;

        let orig_chars: Vec<char> = original.chars().collect();
        let mut map = Vec::with_capacity(orig_chars.len() + 1);
        let mut i = 0;

        while i < orig_chars.len() {
            let cluster_start = i;
            i += 1;
            // Gom cụm base + các dấu tổ hợp đứng sau (NFD).
            while i < orig_chars.len() && is_combining_mark(orig_chars[i]) {
                i += 1;
            }

            let cluster: String = orig_chars[cluster_start..i].iter().collect();
            let nfc_cluster = normalize_nfc(&cluster);
            let nfc_len = nfc_cluster.chars().count().max(1);
            for offset in 0..nfc_len {
                // NFC thường nén cả cụm thành 1 ký tự; nếu còn nhiều ký tự thì
                // ánh xạ tuần tự để không dồn tất cả về đầu cụm.
                map.push((cluster_start + offset).min(i - 1));
            }
        }

        map.push(orig_chars.len());
        Self {
            nfc_char_len: map.len() - 1,
            nfc_char_to_orig_char: map,
        }
    }

    pub fn nfc_char_len(&self) -> usize {
        self.nfc_char_len
    }

    /// Quy đổi char offset trên chuỗi NFC sang char offset trên chuỗi gốc.
    pub fn to_original(&self, nfc_char: usize) -> usize {
        match self.nfc_char_to_orig_char.get(nfc_char) {
            Some(&offset) => offset,
            None => *self.nfc_char_to_orig_char.last().unwrap_or(&nfc_char),
        }
    }

    /// Quy đổi toàn bộ finding (start/end, matched_span, fix) về văn bản gốc.
    pub fn remap_finding(&self, finding: &mut crate::types::Finding, original: &str) {
        let orig_chars: Vec<char> = original.chars().collect();
        let len = orig_chars.len();

        finding.start = self.to_original(finding.start).min(len);
        finding.end = self.to_original(finding.end).min(len);
        if finding.start > finding.end {
            std::mem::swap(&mut finding.start, &mut finding.end);
        }
        if finding.end <= len {
            finding.matched_span = orig_chars[finding.start..finding.end].iter().collect();
        }

        if let Some(fix) = &mut finding.fix {
            fix.start = self.to_original(fix.start).min(len);
            fix.end = self.to_original(fix.end).min(len);
            if fix.start > fix.end {
                std::mem::swap(&mut fix.start, &mut fix.end);
            }
        }
    }
}

/// Kiểm tra xem một span [start_byte..end_byte] trong text có nằm ở ranh giới từ (word boundary) hay không.
#[inline]
pub fn is_word_boundary(text: &str, start_byte: usize, end_byte: usize) -> bool {
    let bytes = text.as_bytes();
    if start_byte > 0 {
        if let Some(prev_char) = text[..start_byte].chars().next_back() {
            if prev_char.is_alphanumeric() || prev_char == '_' || prev_char == '-' {
                return false;
            }
        }
    }
    if end_byte < bytes.len() {
        if let Some(next_char) = text[end_byte..].chars().next() {
            if next_char.is_alphanumeric() || next_char == '_' || next_char == '-' {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_char_offset_mapping_vietnamese() {
        let text = "Trí tuệ nhân tạo";
        let mapper = CharOffsetMap::new(text);

        // "Trí " -> 'í' là 2 bytes trong UTF-8
        // Byte: T(0), r(1), í(2,3), ' '(4) -> char 3 (khoảng trắng)
        assert_eq!(mapper.byte_to_char(0), 0);
        assert_eq!(mapper.byte_to_char(4), 3);
        assert_eq!(mapper.byte_to_char(5), 4); // 't'

        // Ký tự cuối cùng:
        assert_eq!(mapper.byte_to_char(text.len()), 16);
    }

    #[test]
    fn test_nfc_offset_map_remaps_nfd_span_to_original() {
        use crate::types::Finding;
        use unicode_normalization::UnicodeNormalization;

        let nfc = "Bộ Giáo Dục Và Đào Tạo ban hành.";
        let nfd: String = nfc.nfd().collect();
        assert_ne!(nfd.chars().count(), nfc.chars().count());

        let start = nfc.find("Giáo").unwrap();
        let end = start + "Giáo Dục".len();
        let start_char = nfc[..start].chars().count();
        let end_char = nfc[..end].chars().count();

        let map = NfcOffsetMap::new(&nfd);
        assert_eq!(map.nfc_char_len(), nfc.chars().count());

        let mut finding = Finding::new(
            "TEST", "test", "minor", start_char, end_char, 1.0, "", "", "",
        )
        .with_fix(start_char, end_char, "Giáo dục");

        map.remap_finding(&mut finding, &nfd);
        let orig_chars: Vec<char> = nfd.chars().collect();
        let span: String = orig_chars[finding.start..finding.end].iter().collect();
        assert_eq!(span, finding.matched_span);
        // Span trên bản gốc là NFD; sau khi chuẩn hóa phải trùng đúng cụm NFC.
        assert_eq!(normalize_nfc(&span), "Giáo Dục");
        assert_eq!(finding.fix.as_ref().unwrap().start, finding.start);
        assert_eq!(finding.fix.as_ref().unwrap().end, finding.end);
    }
}
