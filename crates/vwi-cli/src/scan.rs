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
            cascade.as_ref(),
        ));
    }

    for file in files {
        match fs::read_to_string(&file.path) {
            Ok(content) => {
                checked += 1;
                issues.extend(analyze_source(
                    &auditor,
                    &file.path.to_string_lossy(),
                    &content,
                    hints_active,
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

fn analyze_source(
    auditor: &Auditor,
    label: &str,
    content: &str,
    enable_context_hints: bool,
    cascade: Option<&CascadeRuntime>,
) -> Vec<IssueReport> {
    // Bỏ BOM UTF-8 khi phân tích (mô hình ngữ cảnh rất nhạy với ký tự đầu file),
    // nhưng cộng lại 3 byte vào offset xuất ra để khớp vị trí byte trong file gốc.
    let (content, byte_bias) = match content.strip_prefix('\u{feff}') {
        Some(stripped) => (stripped, '\u{feff}'.len_utf8()),
        None => (content, 0),
    };

    let mut issues = Vec::new();

    for finding in auditor.audit(content) {
        let Some(suggestion) = finding.suggestion.as_deref() else {
            continue;
        };
        if suggestion.is_empty() {
            continue;
        }

        let raw = if finding.matched_span.is_empty() {
            content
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

        let start = code_point_to_byte(content, finding.start);
        let end = code_point_to_byte(content, finding.end);
        if start >= end || end > content.len() {
            continue;
        }

        let (line, column) = byte_offset_to_line_col(content, start);
        let severity = match Severity::parse(&finding.severity) {
            Severity::Critical | Severity::Major => "error",
            _ => "advisory",
        };

        issues.push(IssueReport {
            file: label.to_string(),
            line,
            column,
            start: start + byte_bias,
            end: end + byte_bias,
            raw,
            suggestion: suggestion.to_string(),
            source: "symbolic".to_string(),
            severity: severity.to_string(),
        });
    }

    #[cfg(feature = "cascade")]
    if enable_context_hints && let Some(runtime) = cascade {
        for hint in analyze_context_hints(content, &issues, runtime) {
            issues.push(IssueReport {
                file: label.to_string(),
                start: hint.start + byte_bias,
                end: hint.end + byte_bias,
                ..hint
            });
        }
    }

    #[cfg(not(feature = "cascade"))]
    let _ = (enable_context_hints, cascade);

    issues
}

#[cfg(feature = "cascade")]
fn analyze_context_hints(
    content: &str,
    symbolic: &[IssueReport],
    runtime: &CascadeRuntime,
) -> Vec<IssueReport> {
    let Some(scorer) = runtime.scorer.as_ref() else {
        return Vec::new();
    };

    let mut issues = Vec::new();
    for chunk in split_text_chunks(content, MAX_CHUNK_BYTES) {
        let slice = &content[chunk.start..chunk.end];
        if slice.trim().is_empty() {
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
                || end > content.len()
                || !content.is_char_boundary(start)
                || !content.is_char_boundary(end)
            {
                continue;
            }
            if symbolic
                .iter()
                .any(|existing| existing.start < end && start < existing.end)
            {
                continue;
            }

            let raw = content[start..end].to_string();
            if raw == diagnostic.suggestion || diagnostic.suggestion.is_empty() {
                continue;
            }

            let (line, column) = byte_offset_to_line_col(content, start);
            issues.push(IssueReport {
                file: String::new(),
                line,
                column,
                start,
                end,
                raw,
                suggestion: diagnostic.suggestion,
                source: "context_hint".to_string(),
                severity: "advisory".to_string(),
            });
        }
    }

    issues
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
}
