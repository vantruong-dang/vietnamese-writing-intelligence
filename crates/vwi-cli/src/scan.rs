//! Chế độ quét file/thư mục cho `vwi-cli` (alias `scan` / `lint`).
//!
//! - Mặc định chỉ quét các đuôi tài liệu/cấu hình an toàn khi duyệt thư mục.
//! - Bỏ qua các thư mục build/cache nặng (`.git`, `target`, `node_modules`, ...).
//! - `--context-hints` là opt-in; chỉ chạy cascade khi build kèm feature
//!   `cascade`, và luôn trả `severity = "advisory"`.
//! - Exit code: 0 = không có ERROR, 1 = có ERROR, 2 = lỗi tham số/I/O.

use serde::Serialize;
use std::collections::HashSet;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use vwi_core::types::{Register, Severity};
use vwi_core::{Auditor, AuditorConfig};

#[cfg(feature = "cascade")]
use vsm_runtime::VsmCascadeScorer;
#[cfg(feature = "cascade")]
use vwi_core::{
    BigramTable, CascadeConfig, NeuralContextScorer, Tier4Config, run_tier4_with_bigram,
};

#[cfg(feature = "cascade")]
const MAX_CHUNK_BYTES: usize = 512;

const DEFAULT_SKIP_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    "target",
    "node_modules",
    "dist",
    "build",
    "__pycache__",
    ".venv",
    "venv",
    ".pytest_cache",
    ".idea",
    ".vscode",
];

/// Khi quét thư mục mà không truyền `--ext`, chỉ đọc các định dạng tài liệu/cấu hình.
const DEFAULT_TEXT_EXTENSIONS: &[&str] = &[
    "md", "markdown", "txt", "rst", "adoc", "asciidoc", "tex", "html", "htm", "xml", "csv", "tsv",
    "json", "jsonl", "yaml", "yml", "toml", "ini", "cfg", "conf", "log", "sql",
];

/// File sinh tự động/lock file: bỏ qua để tránh quét hàng trăm nghìn dòng vô nghĩa.
const DEFAULT_SKIP_FILES: &[&str] = &[
    "package-lock.json",
    "pnpm-lock.yaml",
    "yarn.lock",
    "Cargo.lock",
    "go.sum",
    "poetry.lock",
    "Pipfile.lock",
    "composer.lock",
    "Gemfile.lock",
];

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueReport {
    pub file: String,
    pub line: usize,
    pub column: usize,
    /// Offset byte UTF-8 trong file/nguồn.
    pub start: usize,
    /// Offset byte UTF-8 trong file/nguồn.
    pub end: usize,
    pub raw: String,
    pub suggestion: String,
    /// `"symbolic"` hoặc `"context_hint"`.
    pub source: String,
    /// `"error"` (Major/Critical) hoặc `"advisory"`.
    pub severity: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanSummary {
    pub files_checked: usize,
    pub error_count: usize,
    pub advisory_count: usize,
    pub context_hints_enabled: bool,
    pub issues: Vec<IssueReport>,
}

pub struct ScanRequest {
    pub paths: Vec<PathBuf>,
    pub file: Option<PathBuf>,
    pub text: Option<String>,
    pub stdin: bool,
    pub context_hints: bool,
    pub line_by_line: bool,
    pub ignore_terms: Vec<String>,
    pub ignore_terms_file: Option<PathBuf>,
    pub json: bool,
    pub extensions: Vec<String>,
    pub register: Register,
    pub major_only: bool,
}

struct ScanFile {
    path: PathBuf,
    explicit: bool,
}

#[cfg(feature = "cascade")]
struct CascadeRuntime {
    scorer: Option<VsmCascadeScorer>,
    bigram: Option<BigramTable<'static>>,
}

/// Placeholder để chữ ký hàm thống nhất khi build không có feature `cascade`.
#[cfg(not(feature = "cascade"))]
struct CascadeRuntime;

#[cfg(feature = "cascade")]
impl CascadeRuntime {
    fn load() -> Self {
        let scorer = VsmCascadeScorer::new(VSM_BYTES).ok();
        if scorer.is_none() {
            eprintln!("Cảnh báo: không tải được mô hình VSM; bỏ qua gợi ý ngữ cảnh.");
        }
        Self {
            scorer,
            bigram: BigramTable::from_bytes(VBG_BYTES),
        }
    }
}

#[cfg(feature = "cascade")]
static VSM_BYTES: &[u8] = include_bytes!("../../../neural/fixtures/vsm_96_4_curriculum_int8.vsm");
#[cfg(feature = "cascade")]
static VBG_BYTES: &[u8] = include_bytes!("../../../neural/fixtures/vi_bigram.vbg");

pub fn run(request: ScanRequest) -> Result<i32, String> {
    let hints_requested = request.context_hints;
    let hints_active = hints_requested && cfg!(feature = "cascade");
    if hints_requested && !cfg!(feature = "cascade") {
        eprintln!("Cảnh báo: bản build không có feature `cascade`; bỏ qua gợi ý ngữ cảnh.");
    }

    let stdin_from_paths = request.paths.iter().any(|path| path.as_os_str() == "-");
    let read_stdin =
        request.stdin || stdin_from_paths || request.file.as_deref() == Some(Path::new("-"));
    let inline_text = request.text.as_deref().unwrap_or_default();
    let has_file = request
        .file
        .as_deref()
        .is_some_and(|path| path.as_os_str() != "-");
    let has_path = request.paths.iter().any(|path| path.as_os_str() != "-");
    if !read_stdin && inline_text.is_empty() && !has_file && !has_path {
        return Err("Cần cung cấp ít nhất một file/thư mục, --text hoặc --stdin.".to_string());
    }

    let mut ignore_terms = normalize_terms(&request.ignore_terms);
    if let Some(path) = request.ignore_terms_file.as_deref() {
        let content = fs::read_to_string(path).map_err(|error| {
            format!(
                "Không đọc được file ignore-terms {}: {error}",
                path.display()
            )
        })?;
        let content = content.strip_prefix('\u{feff}').unwrap_or(&content);
        for line in content.lines() {
            let term = line.trim();
            if term.is_empty() || term.starts_with('#') {
                continue;
            }
            ignore_terms.insert(term.to_lowercase());
        }
    }

    let mut config = AuditorConfig::default();
    config.set_register(request.register);
    if request.major_only {
        config.set_min_severity(Severity::Major);
    }
    let auditor = Auditor::with_config(config);

    let extensions = normalize_extensions(&request.extensions);
    let mut files = Vec::new();
    let mut visited_dirs = HashSet::new();
    let mut seen_files = HashSet::new();

    if let Some(file) = request.file.as_deref()
        && file.as_os_str() != "-"
    {
        collect_path(file, true, &extensions, &mut files, &mut visited_dirs)?;
    }
    for path in request.paths.iter().filter(|path| path.as_os_str() != "-") {
        collect_path(path, true, &extensions, &mut files, &mut visited_dirs)?;
    }
    files.retain(|file| seen_files.insert(file.path.clone()));

    let mut issues = Vec::new();
    let mut checked = 0usize;

    #[cfg(feature = "cascade")]
    let cascade = if hints_active {
        Some(CascadeRuntime::load())
    } else {
        None
    };
    #[cfg(not(feature = "cascade"))]
    let cascade: Option<CascadeRuntime> = None;

    if read_stdin {
        let mut buffer = String::new();
        io::stdin()
            .read_to_string(&mut buffer)
            .map_err(|error| format!("Không đọc được stdin: {error}"))?;
        checked += 1;
        issues.extend(analyze_source(
            &auditor,
            "<stdin>",
            &buffer,
            hints_active,
            request.line_by_line,
            request.major_only,
            &ignore_terms,
            cascade.as_ref(),
        ));
    }

    if let Some(text) = request.text.as_deref()
        && !text.is_empty()
    {
        checked += 1;
        issues.extend(analyze_source(
            &auditor,
            "<text>",
            text,
            hints_active,
            request.line_by_line,
            request.major_only,
            &ignore_terms,
            cascade.as_ref(),
        ));
    }

    for file in files {
        match fs::read_to_string(&file.path) {
            Ok(content) => {
                checked += 1;
                let line_by_line = request.line_by_line || is_tabular_path(&file.path);
                issues.extend(analyze_source(
                    &auditor,
                    &file.path.to_string_lossy(),
                    &content,
                    hints_active,
                    line_by_line,
                    request.major_only,
                    &ignore_terms,
                    cascade.as_ref(),
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                if file.explicit {
                    return Err(format!(
                        "File không phải UTF-8 hợp lệ: {}",
                        file.path.display()
                    ));
                }
                eprintln!(
                    "Cảnh báo: bỏ qua file không phải UTF-8: {}",
                    file.path.display()
                );
            }
            Err(error) => {
                if file.explicit {
                    return Err(format!(
                        "Không đọc được file {}: {error}",
                        file.path.display()
                    ));
                }
                eprintln!(
                    "Cảnh báo: không đọc được file {}: {error}",
                    file.path.display()
                );
            }
        }
    }

    issues.sort_by(|left, right| {
        left.file
            .cmp(&right.file)
            .then_with(|| left.start.cmp(&right.start))
            .then_with(|| left.end.cmp(&right.end))
    });
    issues.dedup_by(|left, right| {
        left.file == right.file
            && left.start == right.start
            && left.end == right.end
            && left.raw == right.raw
            && left.suggestion == right.suggestion
            && left.source == right.source
    });

    let error_count = issues
        .iter()
        .filter(|issue| issue.severity == "error")
        .count();
    let advisory_count = issues
        .iter()
        .filter(|issue| issue.severity == "advisory")
        .count();
    let summary = ScanSummary {
        files_checked: checked,
        error_count,
        advisory_count,
        context_hints_enabled: hints_active,
        issues,
    };

    match request.json {
        true => {
            let serialized = serde_json::to_string_pretty(&summary)
                .map_err(|error| format!("Lỗi tuần tự hóa JSON: {error}"))?;
            println!("{serialized}");
        }
        false => print_text_report(&summary),
    }

    Ok(if error_count > 0 { 1 } else { 0 })
}

fn normalize_extensions(raw: &[String]) -> HashSet<String> {
    let source: Vec<String> = if raw.is_empty() {
        DEFAULT_TEXT_EXTENSIONS
            .iter()
            .map(|extension| (*extension).to_string())
            .collect()
    } else {
        raw.to_vec()
    };

    source
        .into_iter()
        .map(|extension| {
            extension
                .trim()
                .trim_start_matches('.')
                .to_ascii_lowercase()
        })
        .filter(|extension| !extension.is_empty())
        .collect()
}

/// File bảng/danh sách: mỗi dòng là một bản ghi độc lập (tránh ghép từ qua dòng).
fn is_tabular_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "tsv" | "csv" | "psv"
            )
        })
}

fn should_include_file(path: &Path, extensions: &HashSet<String>) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    if DEFAULT_SKIP_FILES
        .iter()
        .any(|skip| name.eq_ignore_ascii_case(skip))
    {
        return false;
    }
    let lower_name = name.to_ascii_lowercase();
    if lower_name.ends_with(".min.js")
        || lower_name.ends_with(".min.css")
        || lower_name.ends_with(".map")
    {
        return false;
    }

    path.extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extensions.contains(&extension.to_ascii_lowercase()))
        .unwrap_or(false)
}

fn collect_path(
    path: &Path,
    explicit: bool,
    extensions: &HashSet<String>,
    out: &mut Vec<ScanFile>,
    visited_dirs: &mut HashSet<PathBuf>,
) -> Result<(), String> {
    let metadata = fs::metadata(path).map_err(|error| {
        format!(
            "Đường dẫn không tồn tại hoặc không đọc được: {} ({error})",
            path.display()
        )
    })?;

    if metadata.is_file() {
        // File được chỉ định tường minh luôn được quét, kể cả khác --ext.
        out.push(ScanFile {
            path: path.to_path_buf(),
            explicit,
        });
        return Ok(());
    }

    if metadata.is_dir() {
        collect_dir(path, extensions, out, visited_dirs);
    }

    Ok(())
}

fn collect_dir(
    dir: &Path,
    extensions: &HashSet<String>,
    out: &mut Vec<ScanFile>,
    visited_dirs: &mut HashSet<PathBuf>,
) {
    if let Some(name) = dir.file_name().and_then(|name| name.to_str())
        && DEFAULT_SKIP_DIRS.contains(&name)
    {
        return;
    }

    let canonical = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    if !visited_dirs.insert(canonical) {
        return;
    }

    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            eprintln!(
                "Cảnh báo: không đọc được thư mục {}: {error}",
                dir.display()
            );
            return;
        }
    };

    let mut children: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .collect();
    children.sort();

    for child in children {
        let Ok(metadata) = fs::symlink_metadata(&child) else {
            continue;
        };
        // Bỏ qua symlink để tránh vòng lặp khi quét cây thư mục.
        if metadata.file_type().is_symlink() {
            continue;
        }
        if metadata.is_dir() {
            collect_dir(&child, extensions, out, visited_dirs);
        } else if metadata.is_file() && should_include_file(&child, extensions) {
            out.push(ScanFile {
                path: child,
                explicit: false,
            });
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct AnalysisUnit<'a> {
    base_offset: usize,
    slice: &'a str,
}

/// Tách văn bản thành đơn vị phân tích độc lập, giữ nguyên byte offset gốc:
/// - `line_by_line`: mỗi dòng (bỏ `\n`/`\r` cuối dòng).
/// - mặc định: mỗi đoạn, cắt tại run >= 2 newline (`\n\n`, `\r\n\r\n`) để
///   không ghép từ cuối đoạn trước với đầu đoạn sau.
fn build_analysis_units(text: &str, line_by_line: bool) -> Vec<AnalysisUnit<'_>> {
    let mut units = Vec::new();
    if text.is_empty() {
        return units;
    }

    if line_by_line {
        let mut base_offset = 0usize;
        for raw_line in text.split_inclusive('\n') {
            let line = raw_line.strip_suffix('\n').unwrap_or(raw_line);
            let line = line.strip_suffix('\r').unwrap_or(line);
            if !line.trim().is_empty() {
                units.push(AnalysisUnit {
                    base_offset,
                    slice: line,
                });
            }
            base_offset += raw_line.len();
        }
        return units;
    }

    let bytes = text.as_bytes();
    let mut unit_start = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'\n' {
            let mut end = index + 1;
            let mut newlines = 1usize;
            while end < bytes.len() {
                match bytes[end] {
                    b'\r' => end += 1,
                    b'\n' => {
                        newlines += 1;
                        end += 1;
                    }
                    _ => break,
                }
            }
            if newlines >= 2 {
                if index > unit_start && !text[unit_start..index].trim().is_empty() {
                    units.push(AnalysisUnit {
                        base_offset: unit_start,
                        slice: &text[unit_start..index],
                    });
                }
                unit_start = end;
                index = end;
                continue;
            }
        }
        index += 1;
    }

    if unit_start < text.len() && !text[unit_start..].trim().is_empty() {
        units.push(AnalysisUnit {
            base_offset: unit_start,
            slice: &text[unit_start..],
        });
    }

    units
}

fn find_byte(bytes: &[u8], start: usize, needle: u8) -> Option<usize> {
    bytes
        .iter()
        .enumerate()
        .skip(start)
        .find(|(_, byte)| **byte == needle)
        .map(|(index, _)| index)
}

/// Vị trí byte của placeholder: `{...}`, `<...>`, `%s`, `%1$s`, `$1`, `${...}`.
fn placeholder_ranges(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut ranges = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'{' => {
                if let Some(end) = find_byte(bytes, index + 1, b'}')
                    && !bytes[index + 1..end].contains(&b'\n')
                {
                    ranges.push((index, end + 1));
                    index = end + 1;
                    continue;
                }
            }
            b'<' => {
                if let Some(end) = find_byte(bytes, index + 1, b'>')
                    && end > index + 1
                    && end - index <= 120
                    && !bytes[index + 1..end].contains(&b'\n')
                {
                    ranges.push((index, end + 1));
                    index = end + 1;
                    continue;
                }
            }
            b'%' => {
                let mut end = index + 1;
                while end < bytes.len() && (bytes[end].is_ascii_digit() || bytes[end] == b'$') {
                    end += 1;
                }
                if end < bytes.len() && (bytes[end].is_ascii_alphabetic() || bytes[end] == b'%') {
                    ranges.push((index, end + 1));
                    index = end + 1;
                    continue;
                }
            }
            b'$' if index + 1 < bytes.len() => {
                if bytes[index + 1] == b'{' {
                    if let Some(end) = find_byte(bytes, index + 2, b'}') {
                        ranges.push((index, end + 1));
                        index = end + 1;
                        continue;
                    }
                } else if bytes[index + 1].is_ascii_digit() {
                    let mut end = index + 1;
                    while end < bytes.len() && bytes[end].is_ascii_digit() {
                        end += 1;
                    }
                    if end - (index + 1) <= 2 {
                        ranges.push((index, end));
                        index = end;
                        continue;
                    }
                } else if bytes[index + 1].is_ascii_alphabetic() || bytes[index + 1] == b'_' {
                    let mut end = index + 1;
                    while end < bytes.len()
                        && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_')
                    {
                        end += 1;
                    }
                    ranges.push((index, end));
                    index = end;
                    continue;
                }
            }
            _ => {}
        }
        index += 1;
    }
    ranges
}

fn normalize_terms(raw: &[String]) -> HashSet<String> {
    raw.iter()
        .map(|term| term.trim().to_lowercase())
        .filter(|term| !term.is_empty())
        .collect()
}

fn find_term_ranges(text: &str, terms: &HashSet<String>) -> Vec<(usize, usize)> {
    if terms.is_empty() {
        return Vec::new();
    }

    let haystack = text.to_ascii_lowercase();
    let haystack_bytes = haystack.as_bytes();
    let mut ranges = Vec::new();
    for term in terms {
        let needle = term.as_bytes();
        if needle.is_empty() || needle.len() > haystack_bytes.len() {
            continue;
        }
        let mut index = 0usize;
        while index + needle.len() <= haystack_bytes.len() {
            if haystack_bytes[index..index + needle.len()].eq_ignore_ascii_case(needle) {
                ranges.push((index, index + needle.len()));
                index += needle.len();
            } else {
                index += 1;
            }
        }
    }
    ranges
}

fn overlaps_any(start: usize, end: usize, ranges: &[(usize, usize)]) -> bool {
    ranges
        .iter()
        .any(|(range_start, range_end)| start < *range_end && *range_start < end)
}

fn is_placeholder_token(token: &str) -> bool {
    let token = token.trim();
    if token.is_empty() {
        return false;
    }
    (token.starts_with('{') && token.ends_with('}'))
        || (token.starts_with('<') && token.ends_with('>'))
        || (token.starts_with('%') && token.len() >= 2)
        || (token.starts_with('$') && token.len() >= 2)
}

fn prefix_is_placeholder_only(
    unit: &str,
    start: usize,
    placeholder_ranges: &[(usize, usize)],
) -> bool {
    let line_start = unit[..start]
        .rfind('\n')
        .map(|index| index + 1)
        .unwrap_or(0);
    if start <= line_start {
        return false;
    }

    let mut bytes = unit.as_bytes()[line_start..start].to_vec();
    for &(range_start, range_end) in placeholder_ranges {
        let from = range_start.max(line_start);
        let to = range_end.min(start);
        if from < to {
            for byte in &mut bytes[from - line_start..to - line_start] {
                *byte = b' ';
            }
        }
    }
    String::from_utf8_lossy(&bytes).trim().is_empty()
}

#[allow(clippy::too_many_arguments)]
fn should_suppress_issue(
    unit: &str,
    start: usize,
    end: usize,
    raw: &str,
    rule_id: &str,
    placeholder_ranges: &[(usize, usize)],
    term_ranges: &[(usize, usize)],
    ignore_terms: &HashSet<String>,
) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || is_placeholder_token(trimmed) {
        return true;
    }
    if overlaps_any(start, end, placeholder_ranges) || overlaps_any(start, end, term_ranges) {
        return true;
    }
    if ignore_terms.contains(&trimmed.to_lowercase()) {
        return true;
    }
    // `{command}`/`%s` ở đầu dòng không phải chữ đầu câu thật.
    if rule_id == "SENTENCE_CAPITALIZATION"
        && prefix_is_placeholder_only(unit, start, placeholder_ranges)
    {
        return true;
    }
    false
}

/// Fast-path `< 1ms`: bỏ qua chuỗi chỉ gồm dấu ngoặc/ký hiệu/số trước khi chạm tới
/// Viterbi segmenter, Auditor hay neural cascade.
#[inline]
pub(crate) fn has_valid_word_candidate(slice: &str) -> bool {
    slice.chars().any(char::is_alphabetic)
}

#[allow(clippy::too_many_arguments)]
fn analyze_source(
    auditor: &Auditor,
    label: &str,
    raw_content: &str,
    enable_context_hints: bool,
    line_by_line: bool,
    major_only: bool,
    ignore_terms: &HashSet<String>,
    cascade: Option<&CascadeRuntime>,
) -> Vec<IssueReport> {
    // Bỏ BOM UTF-8 khi phân tích (mô hình ngữ cảnh rất nhạy với ký tự đầu file),
    // nhưng cộng lại 3 byte vào offset xuất ra để khớp vị trí byte trong file gốc.
    let (content, byte_bias) = match raw_content.strip_prefix('\u{feff}') {
        Some(stripped) => (stripped, '\u{feff}'.len_utf8()),
        None => (raw_content, 0),
    };

    let units = build_analysis_units(content, line_by_line);
    let mut issues = Vec::new();

    for unit in &units {
        if !has_valid_word_candidate(unit.slice) {
            continue;
        }
        let placeholders = placeholder_ranges(unit.slice);
        let term_ranges = find_term_ranges(unit.slice, ignore_terms);

        for finding in auditor.audit(unit.slice) {
            let Some(suggestion) = finding.suggestion.as_deref() else {
                continue;
            };
            if suggestion.is_empty() {
                continue;
            }

            let raw = if finding.matched_span.is_empty() {
                unit.slice
                    .chars()
                    .skip(finding.start)
                    .take(finding.end.saturating_sub(finding.start))
                    .collect::<String>()
            } else {
                finding.matched_span.clone()
            };
            if raw == suggestion {
                continue;
            }

            let start = code_point_to_byte(unit.slice, finding.start);
            let end = code_point_to_byte(unit.slice, finding.end);
            if start >= end || end > unit.slice.len() {
                continue;
            }
            if should_suppress_issue(
                unit.slice,
                start,
                end,
                &raw,
                &finding.pattern_id,
                &placeholders,
                &term_ranges,
                ignore_terms,
            ) {
                continue;
            }

            let (line, column) = byte_offset_to_line_col(content, unit.base_offset + start);
            let severity = match Severity::parse(&finding.severity) {
                Severity::Critical | Severity::Major => "error",
                _ => "advisory",
            };

            issues.push(IssueReport {
                file: label.to_string(),
                line,
                column,
                start: byte_bias + unit.base_offset + start,
                end: byte_bias + unit.base_offset + end,
                raw,
                suggestion: suggestion.to_string(),
                source: "symbolic".to_string(),
                severity: severity.to_string(),
            });
        }
    }

    #[cfg(feature = "cascade")]
    if enable_context_hints && let Some(runtime) = cascade {
        for unit in &units {
            if !has_valid_word_candidate(unit.slice) {
                continue;
            }
            let placeholders = placeholder_ranges(unit.slice);
            let term_ranges = find_term_ranges(unit.slice, ignore_terms);
            for (local_start, local_end, raw, suggestion) in analyze_context_hints(
                unit.slice,
                runtime,
                &placeholders,
                &term_ranges,
                ignore_terms,
            ) {
                let global_start = byte_bias + unit.base_offset + local_start;
                let global_end = byte_bias + unit.base_offset + local_end;
                if issues
                    .iter()
                    .any(|existing| existing.start < global_end && global_start < existing.end)
                {
                    continue;
                }

                let (line, column) =
                    byte_offset_to_line_col(content, unit.base_offset + local_start);
                issues.push(IssueReport {
                    file: label.to_string(),
                    line,
                    column,
                    start: global_start,
                    end: global_end,
                    raw,
                    suggestion,
                    source: "context_hint".to_string(),
                    severity: "advisory".to_string(),
                });
            }
        }
    }

    #[cfg(not(feature = "cascade"))]
    let _ = (enable_context_hints, cascade);

    if !major_only {
        append_style_consistency_issues(
            &units,
            byte_bias,
            content,
            label,
            ignore_terms,
            &mut issues,
        );
    }

    issues
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum StyleFamily {
    TonePlacement,
    IySpelling,
}

#[derive(Debug, Clone)]
struct StyleOccurrence {
    unit_idx: usize,
    rel_start: usize,
    rel_end: usize,
    raw: String,
    suggestion: String,
    family: StyleFamily,
    variant_key: &'static str,
}

const TONE_STYLE_PAIRS: &[(&str, &str)] = &[
    // -oa-
    ("hoà", "hòa"),
    ("hoá", "hóa"),
    ("hoả", "hỏa"),
    ("hoã", "hõa"),
    ("hoạ", "họa"),
    ("toà", "tòa"),
    ("toá", "tóa"),
    ("toả", "tỏa"),
    ("toã", "tõa"),
    ("toạ", "tọa"),
    ("xoà", "xòa"),
    ("xoá", "xóa"),
    ("xoả", "xỏa"),
    ("xoã", "xõa"),
    ("xoạ", "xọa"),
    ("loà", "lòa"),
    ("loá", "lóa"),
    ("loả", "lỏa"),
    ("loã", "lõa"),
    ("loạ", "lọa"),
    ("oà", "òa"),
    ("oá", "óa"),
    ("oả", "ỏa"),
    ("oã", "õa"),
    ("oạ", "ọa"),
    ("khoá", "khóa"),
    ("khoả", "khỏa"),
    ("thoả", "thỏa"),
    ("choá", "chóa"),
    ("ngoạ", "ngọa"),
    ("doạ", "dọa"),
    ("soá", "sóa"),
    ("đoạ", "đọa"),
    ("nhoà", "nhòa"),
    // -oe-
    ("nhoè", "nhòe"),
    ("hoè", "hòe"),
    ("khoẻ", "khỏe"),
    ("khoé", "khóe"),
    ("toé", "tóe"),
    ("loè", "lòe"),
    ("choè", "chòe"),
    // -uy- (không gồm quỳ/quý/quỷ/quỹ/quỵ vì qu là phụ âm kép)
    ("tuỳ", "tùy"),
    ("tuý", "túy"),
    ("tuỷ", "tủy"),
    ("tuỹ", "tũy"),
    ("tuỵ", "tụy"),
    ("thuỳ", "thùy"),
    ("thuý", "thúy"),
    ("thuỷ", "thủy"),
    ("thuỹ", "thũy"),
    ("thuỵ", "thụy"),
    ("huỷ", "hủy"),
    ("luỹ", "lũy"),
    ("nguỵ", "ngụy"),
    ("uỷ", "ủy"),
    ("uý", "úy"),
    ("xuỳ", "xùy"),
    ("xuý", "xúy"),
    ("khuỵ", "khụy"),
    ("ruỷ", "rủy"),
];

const IY_STYLE_PAIRS: &[(&str, &str)] = &[("tỉ", "tỷ"), ("kĩ", "kỹ"), ("mĩ", "mỹ")];

fn classify_style_word(word_lower: &str) -> Option<(StyleFamily, &'static str, &'static str)> {
    for &(old_form, new_form) in TONE_STYLE_PAIRS {
        if word_lower == old_form {
            return Some((StyleFamily::TonePlacement, "old", new_form));
        }
        if word_lower == new_form {
            return Some((StyleFamily::TonePlacement, "new", old_form));
        }
    }
    for &(i_form, y_form) in IY_STYLE_PAIRS {
        if word_lower == i_form {
            return Some((StyleFamily::IySpelling, "i", y_form));
        }
        if word_lower == y_form {
            return Some((StyleFamily::IySpelling, "y", i_form));
        }
    }
    None
}

fn preserve_case_like(original: &str, target_lower: &str) -> String {
    let mut alpha = original.chars().filter(|c| c.is_alphabetic());
    let has_alpha = alpha.next().is_some();
    if has_alpha
        && original
            .chars()
            .filter(|c| c.is_alphabetic())
            .all(|c| c.is_uppercase())
    {
        return target_lower.to_uppercase();
    }
    if original.chars().next().is_some_and(|c| c.is_uppercase()) {
        let mut target_chars = target_lower.chars();
        if let Some(first) = target_chars.next() {
            let mut out: String = first.to_uppercase().collect();
            out.push_str(target_chars.as_str());
            return out;
        }
    }
    target_lower.to_string()
}

fn push_if_styled(
    unit_idx: usize,
    unit_slice: &str,
    start: usize,
    end: usize,
    out: &mut Vec<StyleOccurrence>,
) {
    if start >= end || end > unit_slice.len() {
        return;
    }
    let raw = &unit_slice[start..end];
    let lower = vwi_core::normalize_nfc(raw).to_lowercase();
    if let Some((family, variant_key, counterpart_lower)) = classify_style_word(&lower) {
        out.push(StyleOccurrence {
            unit_idx,
            rel_start: start,
            rel_end: end,
            raw: raw.to_string(),
            suggestion: preserve_case_like(raw, counterpart_lower),
            family,
            variant_key,
        });
    }
}

fn collect_style_occurrences(unit_idx: usize, unit_slice: &str) -> Vec<StyleOccurrence> {
    let mut found = Vec::new();
    let mut word_start: Option<usize> = None;

    for (idx, ch) in unit_slice.char_indices() {
        let is_word_char = ch.is_alphabetic() || matches!(ch, '\u{0300}'..='\u{036F}');
        if is_word_char {
            if word_start.is_none() {
                word_start = Some(idx);
            }
        } else if let Some(start) = word_start.take() {
            push_if_styled(unit_idx, unit_slice, start, idx, &mut found);
        }
    }

    if let Some(start) = word_start.take() {
        push_if_styled(unit_idx, unit_slice, start, unit_slice.len(), &mut found);
    }

    found
}

fn append_style_consistency_issues(
    units: &[AnalysisUnit<'_>],
    byte_bias: usize,
    content: &str,
    label: &str,
    ignore_terms: &HashSet<String>,
    existing_issues: &mut Vec<IssueReport>,
) {
    use std::collections::HashMap;

    let mut kept_occurrences: Vec<StyleOccurrence> = Vec::new();
    let mut counts: HashMap<(StyleFamily, &'static str), usize> = HashMap::new();
    let mut family_variants: HashMap<StyleFamily, HashSet<&'static str>> = HashMap::new();

    for (unit_idx, unit) in units.iter().enumerate() {
        if !has_valid_word_candidate(unit.slice) {
            continue;
        }
        let occs = collect_style_occurrences(unit_idx, unit.slice);
        if occs.is_empty() {
            continue;
        }
        let placeholders = placeholder_ranges(unit.slice);
        let term_ranges = find_term_ranges(unit.slice, ignore_terms);

        for occ in occs {
            if should_suppress_issue(
                unit.slice,
                occ.rel_start,
                occ.rel_end,
                &occ.raw,
                "STYLE_CONSISTENCY",
                &placeholders,
                &term_ranges,
                ignore_terms,
            ) {
                continue;
            }
            *counts.entry((occ.family, occ.variant_key)).or_insert(0) += 1;
            family_variants
                .entry(occ.family)
                .or_default()
                .insert(occ.variant_key);
            kept_occurrences.push(occ);
        }
    }

    if kept_occurrences.is_empty() {
        return;
    }

    let mut dominant: HashMap<StyleFamily, &'static str> = HashMap::new();
    for (family, variants) in &family_variants {
        if variants.len() < 2 {
            continue;
        }
        let (first_key, second_key) = match family {
            StyleFamily::TonePlacement => ("new", "old"),
            StyleFamily::IySpelling => ("y", "i"),
        };
        let first_count = counts.get(&(*family, first_key)).copied().unwrap_or(0);
        let second_count = counts.get(&(*family, second_key)).copied().unwrap_or(0);
        let winner = if second_count > first_count {
            second_key
        } else {
            first_key
        };
        dominant.insert(*family, winner);
    }

    if dominant.is_empty() {
        return;
    }

    for occ in kept_occurrences {
        let Some(&winner) = dominant.get(&occ.family) else {
            continue;
        };
        if occ.variant_key == winner {
            continue;
        }

        let unit = &units[occ.unit_idx];
        let global_start = byte_bias + unit.base_offset + occ.rel_start;
        let global_end = byte_bias + unit.base_offset + occ.rel_end;
        if existing_issues
            .iter()
            .any(|existing| existing.start < global_end && global_start < existing.end)
        {
            continue;
        }

        let (line, column) = byte_offset_to_line_col(content, unit.base_offset + occ.rel_start);
        existing_issues.push(IssueReport {
            file: label.to_string(),
            line,
            column,
            start: global_start,
            end: global_end,
            raw: occ.raw,
            suggestion: occ.suggestion,
            source: "consistency".to_string(),
            severity: "advisory".to_string(),
        });
    }
}

#[cfg(feature = "cascade")]
fn analyze_context_hints(
    unit: &str,
    runtime: &CascadeRuntime,
    placeholder_ranges: &[(usize, usize)],
    term_ranges: &[(usize, usize)],
    ignore_terms: &HashSet<String>,
) -> Vec<(usize, usize, String, String)> {
    let Some(scorer) = runtime.scorer.as_ref() else {
        return Vec::new();
    };

    let mut output = Vec::new();
    for chunk in split_text_chunks(unit, MAX_CHUNK_BYTES) {
        let slice = &unit[chunk.start..chunk.end];
        if slice.trim().is_empty() || !slice.chars().any(char::is_alphabetic) {
            continue;
        }

        let locked = vec![false; slice.len()];
        let mut hints = Vec::new();
        scorer.score_unmasked_regions(slice, &locked, &mut hints);
        if hints.is_empty() {
            continue;
        }

        let mut external = Vec::new();
        for hint in &hints {
            let mut candidates = Vec::new();
            scorer.decode_top_candidates(hint.start, hint.end, 1, &mut candidates);
            for candidate in candidates {
                external.push((hint.start, hint.end, candidate));
            }
        }

        let found = run_tier4_with_bigram(
            slice,
            &hints,
            &locked,
            CascadeConfig::default(),
            &external,
            runtime.bigram.as_ref(),
            &Tier4Config::default(),
        );

        for diagnostic in found {
            let start = chunk.start + diagnostic.start;
            let end = chunk.start + diagnostic.end;
            if start >= end
                || end > unit.len()
                || !unit.is_char_boundary(start)
                || !unit.is_char_boundary(end)
            {
                continue;
            }

            let raw = unit[start..end].to_string();
            if raw == diagnostic.suggestion || diagnostic.suggestion.is_empty() {
                continue;
            }
            if should_suppress_issue(
                unit,
                start,
                end,
                &raw,
                "",
                placeholder_ranges,
                term_ranges,
                ignore_terms,
            ) {
                continue;
            }

            output.push((start, end, raw, diagnostic.suggestion));
        }
    }

    output
}

fn code_point_to_byte(text: &str, code_point_index: usize) -> usize {
    text.char_indices()
        .nth(code_point_index)
        .map(|(byte_index, _)| byte_index)
        .unwrap_or(text.len())
}

fn floor_char_boundary(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn byte_offset_to_line_col(text: &str, byte_offset: usize) -> (usize, usize) {
    let clamped = floor_char_boundary(text, byte_offset);
    let mut line = 1usize;
    let mut column = 1usize;
    for (index, character) in text.char_indices() {
        if index >= clamped {
            break;
        }
        if character == '\n' {
            line += 1;
            column = 1;
        } else {
            column += 1;
        }
    }
    (line, column)
}

#[cfg(feature = "cascade")]
#[derive(Debug, Clone, Copy)]
struct TextChunk {
    start: usize,
    end: usize,
}

#[cfg(feature = "cascade")]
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
    let mut last_punctuation = None;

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
                chunk_start = cut;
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
                chunk_start = end;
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
        chunk_start = next_end;
    }

    chunks
}

fn print_text_report(summary: &ScanSummary) {
    for issue in &summary.issues {
        let tag = if issue.severity == "advisory" {
            "ADVISORY"
        } else {
            "ERROR"
        };
        println!(
            "{}:{}:{}: [{}] \"{}\" -> \"{}\"",
            issue.file, issue.line, issue.column, tag, issue.raw, issue.suggestion
        );
    }
    eprintln!(
        "Đã kiểm tra {} nguồn | ERROR: {} | ADVISORY: {}",
        summary.files_checked, summary.error_count, summary.advisory_count
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "cascade")]
    #[test]
    fn split_text_chunks_respects_utf8_boundaries() {
        let text = "Câu tiếng Việt có dấu 😀. ".repeat(80);
        let chunks = split_text_chunks(&text, MAX_CHUNK_BYTES);
        assert!(chunks.len() > 1);
        assert_eq!(
            chunks
                .iter()
                .map(|chunk| &text[chunk.start..chunk.end])
                .collect::<String>(),
            text
        );
        for chunk in &chunks {
            assert!(chunk.end - chunk.start <= MAX_CHUNK_BYTES);
            assert!(text.is_char_boundary(chunk.start));
            assert!(text.is_char_boundary(chunk.end));
        }
    }

    #[test]
    fn line_and_column_are_one_based() {
        let text = "Dòng một\nDòng hai có lỗi.";
        let offset = text.find("lỗi").unwrap();
        assert_eq!(byte_offset_to_line_col(text, offset), (2, 13));
    }

    #[test]
    fn code_point_to_byte_handles_multibyte() {
        let text = "a😀ắb";
        assert_eq!(code_point_to_byte(text, 0), 0);
        assert_eq!(code_point_to_byte(text, 1), 1);
        assert_eq!(code_point_to_byte(text, 2), 5);
        assert_eq!(code_point_to_byte(text, 3), 8);
        assert_eq!(code_point_to_byte(text, 4), 9);
    }

    #[test]
    fn default_extensions_are_lowercase_without_dot() {
        let extensions = normalize_extensions(&[".MD".to_string(), "Txt".to_string()]);
        assert!(extensions.contains("md"));
        assert!(extensions.contains("txt"));
    }

    #[test]
    fn analysis_units_split_paragraphs_but_not_single_newlines() {
        let units = build_analysis_units("A\nB\n\nC\r\n\r\nD", false);
        let slices: Vec<&str> = units.iter().map(|unit| unit.slice).collect();
        assert_eq!(slices, vec!["A\nB", "C\r", "D"]);
    }

    #[test]
    fn analysis_units_line_mode_preserves_base_offsets() {
        let text = "A\nB\r\n\nC";
        let units = build_analysis_units(text, true);
        let slices: Vec<&str> = units.iter().map(|unit| unit.slice).collect();
        assert_eq!(slices, vec!["A", "B", "C"]);
        assert_eq!(units[0].base_offset, 0);
        assert_eq!(units[1].base_offset, 2);
        assert_eq!(units[2].base_offset, 6);
    }

    #[test]
    fn placeholder_ranges_cover_common_forms() {
        let text = "{command} %s $1 ${name} <tag> 50%";
        let slices: Vec<&str> = placeholder_ranges(text)
            .iter()
            .map(|(start, end)| &text[*start..*end])
            .collect();
        assert_eq!(slices, vec!["{command}", "%s", "$1", "${name}", "<tag>"]);
    }

    #[test]
    fn term_ranges_match_ascii_case_insensitively() {
        let terms: HashSet<String> = ["layer", "block"]
            .iter()
            .map(|term| (*term).to_string())
            .collect();
        let text = "Layer và BLOCK";
        let mut ranges = find_term_ranges(text, &terms);
        ranges.sort();
        assert_eq!(ranges.len(), 2);
        assert_eq!(&text[ranges[0].0..ranges[0].1], "Layer");
        assert_eq!(&text[ranges[1].0..ranges[1].1], "BLOCK");
    }

    #[test]
    fn placeholder_prefix_is_detected() {
        let text = "{command} là lệnh.";
        let ranges = placeholder_ranges(text);
        let start = text.find("là").unwrap();
        assert!(prefix_is_placeholder_only(text, start, &ranges));
    }

    fn make_units_for_test<'a>(text: &'a str, line_by_line: bool) -> (usize, &'a str, Vec<AnalysisUnit<'a>>) {
        match text.strip_prefix('\u{feff}') {
            Some(stripped) => ('\u{feff}'.len_utf8(), stripped, build_analysis_units(stripped, line_by_line)),
            None => (0, text, build_analysis_units(text, line_by_line)),
        }
    }

    #[test]
    fn fast_path_short_symbols_under_1ms() {
        let samples = [
            "[",
            "]",
            "(",
            ")",
            "...",
            "---",
            "   [   ",
            "\t( )",
            "12345 / 67890",
            "\u{FEFF} [ ] ",
        ];

        for sample in samples {
            let start_t = std::time::Instant::now();
            let has_candidate = has_valid_word_candidate(sample);
            let elapsed = start_t.elapsed();

            assert!(!has_candidate, "Expected fast-path skip for {sample:?}");
            assert!(
                elapsed.as_micros() < 1_000,
                "Fast-path for {sample:?} took {elapsed:?} (>= 1ms)"
            );
        }
    }

    #[test]
    fn consistency_detects_mixed_tone_and_iy_in_same_sentence() {
        let content = "Hoà nhập cộng đồng nhưng vẫn giữ tinh thần hòa bình và tỉ mỉ, kỹ lưỡng.";
        let (byte_bias, body, units) = make_units_for_test(content, true);
        let ignore = HashSet::new();
        let mut issues = Vec::new();

        append_style_consistency_issues(&units, byte_bias, body, "sample.tsv", &ignore, &mut issues);

        let raws: Vec<&str> = issues.iter().map(|i| i.raw.as_str()).collect();
        assert!(raws.contains(&"Hoà"), "Expected 'Hoà' flagged, got {raws:?}");
        assert!(raws.contains(&"tỉ"), "Expected 'tỉ' flagged, got {raws:?}");
        for item in &issues {
            assert_eq!(item.source, "consistency");
            assert_eq!(item.severity, "advisory");
            assert_eq!(item.line, 1);
            assert_eq!(&content[item.start..item.end], item.raw);
        }
    }

    #[test]
    fn consistency_detects_cross_line_drift_for_tone_and_iy_pairs() {
        let content = "\
Bản vẽ hòa hợp với mặt bằng tổng thể.\n\
Kiểm tra kỹ thuật và thẩm mỹ công trình, tùy chỉnh lớp.\n\
Tuỳ chọn tỉ lệ và thẩm mĩ bản vẽ.\n";

        let (byte_bias, body, units) = make_units_for_test(content, true);
        let ignore = HashSet::new();
        let mut issues = Vec::new();

        append_style_consistency_issues(
            &units,
            byte_bias,
            body,
            "cadcraft_vi.tsv",
            &ignore,
            &mut issues,
        );

        let line3_issues: Vec<&IssueReport> = issues.iter().filter(|i| i.line == 3).collect();
        let line3_raws: Vec<&str> = line3_issues.iter().map(|i| i.raw.as_str()).collect();
        assert_eq!(line3_raws, vec!["Tuỳ", "tỉ", "mĩ"]);
        assert_eq!(line3_issues[0].suggestion, "Tùy");
        assert_eq!(line3_issues[1].suggestion, "tỷ");
        assert_eq!(line3_issues[2].suggestion, "mỹ");
        for item in line3_issues {
            assert_eq!(item.source, "consistency");
            assert_eq!(item.severity, "advisory");
            assert_eq!(&content[item.start..item.end], item.raw);
        }
    }

    #[test]
    fn consistency_allows_uniform_old_or_i_style_without_findings() {
        let content = "Hoà nhập và tuỳ chỉnh.\nTỉ mỉ, kĩ lưỡng và thẩm mĩ.\n";
        let (byte_bias, body, units) = make_units_for_test(content, true);
        let ignore = HashSet::new();
        let mut issues = Vec::new();

        append_style_consistency_issues(&units, byte_bias, body, "uniform.tsv", &ignore, &mut issues);
        assert!(issues.is_empty(), "Uniform style must not be flagged: {issues:?}");
    }

    #[test]
    fn consistency_respects_ignore_terms_and_preserves_case() {
        let content = "\u{feff}Hòa nhập kỹ thuật và thẩm mỹ.\nHoà và TỈ và MĨ.\n";
        let (byte_bias, body, units) = make_units_for_test(content, true);
        let mut ignore = HashSet::new();
        ignore.insert("hoà".to_string());
        let mut issues = Vec::new();

        append_style_consistency_issues(&units, byte_bias, body, "terms.tsv", &ignore, &mut issues);

        assert!(!issues.iter().any(|i| i.raw == "Hoà"));
        let ti_issue = issues.iter().find(|i| i.raw == "TỈ").expect("Must flag TỈ");
        assert_eq!(ti_issue.suggestion, "TỶ");
        assert_eq!(&content[ti_issue.start..ti_issue.end], "TỈ");
        let mi_issue = issues.iter().find(|i| i.raw == "MĨ").expect("Must flag MĨ");
        assert_eq!(mi_issue.suggestion, "MỸ");
        assert_eq!(&content[mi_issue.start..mi_issue.end], "MĨ");
    }
}
