use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const DIRTY: &str = "Bộ Giáo Dục Và Đào Tạo đã gửi công văn dduowjc phê duyệt.";
const CLEAN: &str = "Đây là một câu văn hoàn toàn bình thường, diễn đạt tự nhiên và chuẩn mực.";
const ADVISORY_ONLY: &str = "Bộ Giáo Dục Và Đào Tạo đã gửi công văn phê duyệt.";

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_vwi")
}

struct TempProject {
    root: PathBuf,
}

impl TempProject {
    fn new(label: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("vwi_scan_{label}_{}_{nanos}", std::process::id()));
        fs::create_dir_all(&root).expect("create temp project");
        Self { root }
    }

    fn file(&self, relative: &str, content: &str) -> PathBuf {
        let path = self.root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(&path, content).expect("write fixture");
        path
    }

    fn bytes(&self, relative: &str, content: &[u8]) -> PathBuf {
        let path = self.root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(&path, content).expect("write fixture");
        path
    }

    fn path(&self) -> &Path {
        &self.root
    }
}

impl Drop for TempProject {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn run(args: &[&str]) -> std::process::Output {
    Command::new(bin())
        .args(args)
        .output()
        .expect("run vwi-cli")
}

fn run_stdin(args: &[&str], input: &str) -> std::process::Output {
    let mut child = Command::new(bin())
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn vwi-cli");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write stdin");
    child.wait_with_output().expect("wait vwi-cli")
}

fn json(output: &std::process::Output) -> Value {
    serde_json::from_slice(&output.stdout).expect("stdout phải là JSON hợp lệ")
}

#[test]
fn scan_directory_json_finds_errors_and_skips_ignored_dirs() {
    let project = TempProject::new("dir_json");
    project.file("docs/dirty.md", DIRTY);
    project.file("docs/clean.md", CLEAN);
    project.file("node_modules/ignored.md", DIRTY);

    let output = run(&[
        "scan",
        project.path().to_str().unwrap(),
        "--ext",
        "md",
        "--format",
        "json",
    ]);
    assert_eq!(output.status.code(), Some(1));

    let value = json(&output);
    assert_eq!(value["filesChecked"], 2);
    assert!(value["errorCount"].as_u64().unwrap() >= 1);
    let issues = value["issues"].as_array().unwrap();
    assert!(issues.iter().any(|issue| issue["raw"] == "dduowjc"));
    assert!(
        issues
            .iter()
            .all(|issue| !issue["file"].as_str().unwrap().contains("node_modules"))
    );
}

#[test]
fn scan_directory_text_prints_file_line_column() {
    let project = TempProject::new("dir_text");
    project.file("docs/dirty.md", DIRTY);

    let output = run(&["scan", project.path().to_str().unwrap(), "--ext", "md"]);
    assert_eq!(output.status.code(), Some(1));

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("docs\\dirty.md:1:") || stdout.contains("docs/dirty.md:1:"));
    assert!(stdout.contains("[ERROR]"));
    assert!(stdout.contains("dduowjc"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("ERROR:"));
}

#[test]
fn scan_clean_document_exits_zero() {
    let project = TempProject::new("clean");
    project.file("docs/clean.md", CLEAN);

    let output = run(&[
        "scan",
        project.path().to_str().unwrap(),
        "--ext",
        "md",
        "--format",
        "json",
    ]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(json(&output)["errorCount"], 0);
}

#[test]
fn scan_advisory_only_exits_zero() {
    let output = run(&[
        "scan",
        "--text",
        ADVISORY_ONLY,
        "--format",
        "json",
        "--register",
        "administrative",
    ]);
    assert_eq!(output.status.code(), Some(0));

    let value = json(&output);
    assert_eq!(value["errorCount"], 0);
    assert!(value["advisoryCount"].as_u64().unwrap() >= 1);
}

#[test]
fn scan_ext_filter_only_reads_requested_extension() {
    let project = TempProject::new("ext_filter");
    project.file("docs/a.md", DIRTY);
    project.file("docs/b.txt", DIRTY);

    let output = run(&[
        "scan",
        project.path().to_str().unwrap(),
        "--ext",
        "txt",
        "--format",
        "json",
    ]);
    let value = json(&output);
    assert_eq!(value["filesChecked"], 1);
    assert!(
        value["issues"]
            .as_array()
            .unwrap()
            .iter()
            .all(|issue| issue["file"].as_str().unwrap().ends_with("b.txt"))
    );
}

#[test]
fn scan_default_extensions_do_not_read_code_files() {
    let project = TempProject::new("default_ext");
    project.file("docs/a.md", DIRTY);
    project.file("src/main.rs", DIRTY);

    let output = run(&["scan", project.path().to_str().unwrap(), "--format", "json"]);
    let value = json(&output);
    assert_eq!(value["filesChecked"], 1);
    assert!(
        value["issues"]
            .as_array()
            .unwrap()
            .iter()
            .all(|issue| issue["file"].as_str().unwrap().ends_with("a.md"))
    );
}

#[test]
fn scan_stdin_reads_utf8_bytes() {
    let output = run_stdin(&["scan", "--stdin", "--format", "json"], DIRTY);
    assert_eq!(output.status.code(), Some(1));

    let value = json(&output);
    assert_eq!(value["filesChecked"], 1);
    assert_eq!(value["issues"][0]["file"], "<stdin>");
}

#[test]
fn scan_missing_path_exits_two() {
    let project = TempProject::new("missing");
    let missing = project.path().join("khong-ton-tai.md");
    let output = run(&["scan", missing.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("Đường dẫn không tồn tại"));
}

#[test]
fn scan_directory_skips_invalid_utf8_files() {
    let project = TempProject::new("binary");
    project.bytes("notes/binary.txt", &[0xff, 0xfe, 0x00, 0x41]);
    project.file("notes/clean.txt", CLEAN);

    let output = run(&[
        "scan",
        project.path().to_str().unwrap(),
        "--ext",
        "txt",
        "--format",
        "json",
    ]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(json(&output)["filesChecked"], 1);
    assert!(String::from_utf8_lossy(&output.stderr).contains("không phải UTF-8"));
}

#[test]
fn legacy_check_json_report_is_unchanged() {
    let output = run(&["check", "--text", CLEAN, "--format", "json"]);
    assert_eq!(output.status.code(), Some(0));

    let value = json(&output);
    assert!(value.get("score").is_some());
    assert!(value.get("findings").is_some());
    assert!(value.get("filesChecked").is_none());
}

#[cfg(feature = "cascade")]
#[test]
fn scan_context_hints_are_advisory_and_keep_exit_zero() {
    // Câu VSEC có lỗi thật "thõa" nhưng không có lỗi symbolic.
    let text = "Hoạt động học tập và các hoạt động khác của các học sinh trung học cơ sở đòi hỏi và thúc đẩy các em có thái độ tích cực và độc lập hơn, tạo điều kiện cho các em thõa mãn nhu cầu giao tiếp của mình.";
    let output = run(&[
        "scan",
        "--text",
        text,
        "--context-hints",
        "--format",
        "json",
    ]);
    assert_eq!(output.status.code(), Some(0));

    let value = json(&output);
    assert_eq!(value["contextHintsEnabled"], true);
    assert_eq!(value["errorCount"], 0);
    let issues = value["issues"].as_array().unwrap();
    assert!(issues.iter().any(|issue| {
        issue["source"] == "context_hint"
            && issue["severity"] == "advisory"
            && issue["raw"] == "thõa"
            && issue["suggestion"] == "thỏa"
    }));
}

#[cfg(feature = "cascade")]
#[test]
fn scan_bom_offsets_are_shifted_by_three_bytes() {
    let text = "Từ dó ta đi xét 2 trường hợp sau :";
    let project = TempProject::new("bom");
    let without_bom = project.file("without.md", text);
    let with_bom = project.file("with.md", &format!("\u{feff}{text}"));

    let scan = |path: &Path| {
        let output = run(&[
            "scan",
            path.to_str().unwrap(),
            "--context-hints",
            "--format",
            "json",
        ]);
        json(&output)
    };

    let no_bom = scan(&without_bom);
    let bom = scan(&with_bom);
    let hint_start = |value: &Value| {
        value["issues"]
            .as_array()
            .unwrap()
            .iter()
            .find(|issue| issue["source"] == "context_hint" && issue["raw"] == "dó")
            .expect("phải có hint dó")["start"]
            .as_u64()
            .unwrap()
    };

    assert_eq!(hint_start(&bom), hint_start(&no_bom) + 3);
}

#[test]
fn scan_paragraph_break_does_not_join_words() {
    let project = TempProject::new("paragraph");
    project.file("note.txt", "Chung\n\nTâm hình học");

    let output = run(&["scan", project.path().to_str().unwrap(), "--format", "json"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(json(&output)["issues"].as_array().unwrap().len(), 0);
}

#[test]
fn scan_line_by_line_does_not_join_lines() {
    let project = TempProject::new("line_by_line");
    project.file("note.txt", "Chung\nTâm hình học");

    let output = run(&[
        "scan",
        project.path().to_str().unwrap(),
        "--line-by-line",
        "--format",
        "json",
    ]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(json(&output)["issues"].as_array().unwrap().len(), 0);
}

#[test]
fn scan_tsv_uses_line_mode_by_default() {
    let project = TempProject::new("tsv");
    project.file("table.tsv", "Chung\tgiải thích\nTâm hình học\tgiải thích");

    let output = run(&["scan", project.path().to_str().unwrap(), "--format", "json"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(json(&output)["issues"].as_array().unwrap().len(), 0);
}

#[test]
fn scan_line_by_line_keeps_line_numbers() {
    let project = TempProject::new("line_numbers");
    project.file("note.txt", &format!("{CLEAN}\n{DIRTY}"));

    let output = run(&[
        "scan",
        project.path().to_str().unwrap(),
        "--line-by-line",
        "--format",
        "json",
    ]);
    assert_eq!(output.status.code(), Some(1));

    let value = json(&output);
    let issue = value["issues"]
        .as_array()
        .unwrap()
        .iter()
        .find(|issue| issue["raw"] == "dduowjc")
        .expect("phải có lỗi dduowjc");
    assert_eq!(issue["line"], 2);
}

#[test]
fn scan_placeholders_are_ignored() {
    let project = TempProject::new("placeholders");
    project.file(
        "note.txt",
        "{command} là lệnh.\n{alias} là bí danh.\n%s là placeholder.\n$1 là tham số.\n<tag> là thẻ.",
    );

    let output = run(&["scan", project.path().to_str().unwrap(), "--format", "json"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(json(&output)["issues"].as_array().unwrap().len(), 0);
}

#[test]
fn scan_ignore_terms_suppresses_technical_term() {
    let project = TempProject::new("ignore_terms");
    let terms = project.file("terms.txt", "# CAD\nlayer\n");

    let without = run(&["scan", "--text", "layer là một lớp.", "--format", "json"]);
    assert!(without.status.success());
    assert!(!json(&without)["issues"].as_array().unwrap().is_empty());

    let with_term = run(&[
        "scan",
        "--text",
        "layer là một lớp.",
        "--ignore-terms",
        "layer",
        "--format",
        "json",
    ]);
    assert_eq!(with_term.status.code(), Some(0));
    assert_eq!(json(&with_term)["issues"].as_array().unwrap().len(), 0);

    let with_file = run(&[
        "scan",
        "--text",
        "layer là một lớp.",
        "--ignore-terms-file",
        terms.to_str().unwrap(),
        "--format",
        "json",
    ]);
    assert_eq!(with_file.status.code(), Some(0));
    assert_eq!(json(&with_file)["issues"].as_array().unwrap().len(), 0);
}

#[test]
fn scan_missing_ignore_terms_file_exits_two() {
    let project = TempProject::new("missing_terms");
    let missing = project.path().join("missing.txt");

    let output = run(&[
        "scan",
        "--text",
        "layer là một lớp.",
        "--ignore-terms-file",
        missing.to_str().unwrap(),
    ]);
    assert_eq!(output.status.code(), Some(2));
}

#[cfg(feature = "cascade")]
#[test]
fn scan_line_by_line_keeps_context_hints() {
    let output = run(&[
        "scan",
        "--text",
        "Từ dó ta đi xét 2 trường hợp sau :",
        "--line-by-line",
        "--context-hints",
        "--format",
        "json",
    ]);

    let value = json(&output);
    assert!(value["issues"].as_array().unwrap().iter().any(|issue| {
        issue["source"] == "context_hint" && issue["severity"] == "advisory" && issue["raw"] == "dó"
    }));
}

#[test]
fn check_leading_whitespace_and_short_symbols_do_not_hang() {
    for input in ["   [   ", " [", "\t(", "  Từ dó"] {
        let output = run(&["check", "-t", input, "-f", "json"]);
        assert!(
            matches!(output.status.code(), Some(0) | Some(1)),
            "Unexpected exit for {input:?}: {:?}",
            output.status
        );
    }
}

#[test]
fn scan_tsv_short_symbols_and_leading_whitespace() {
    let project = TempProject::new("tsv_short_symbols");
    project.file(
        "cadcraft.tsv",
        "[\n]\n(\n)\n...\n   [   \n\t(\n[]\n()\nNhà trường tạo điều kiện cho các em thỏa mãn nhu cầu học tập.",
    );

    let output = run(&["scan", project.path().to_str().unwrap(), "--format", "json"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(json(&output)["issues"].as_array().unwrap().len(), 0);
}

#[cfg(feature = "cascade")]
#[test]
fn scan_tsv_short_symbols_with_context_hints() {
    let project = TempProject::new("tsv_short_symbols_hints");
    project.file(
        "cadcraft.tsv",
        "[\n]\n(\n)\n...\n   [   \n\t(\n[]\n()\nNhà trường tạo điều kiện cho các em thỏa mãn nhu cầu học tập.",
    );

    let output = run(&[
        "scan",
        project.path().to_str().unwrap(),
        "--context-hints",
        "--format",
        "json",
    ]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(json(&output)["issues"].as_array().unwrap().len(), 0);
}

#[test]
fn scan_tsv_detects_cross_line_tone_and_iy_consistency_as_advisory() {
    let project = TempProject::new("tsv_consistency");
    let tsv_path = project.file(
        "cadcraft_vi.tsv",
        "K1\tBản vẽ hòa hợp với mặt bằng.\nK2\tKiểm tra kỹ thuật và thẩm mỹ, tùy chỉnh lớp.\nK3\tTuỳ chọn tỉ lệ và thẩm mĩ bản vẽ.\n",
    );

    let output = run(&["scan", tsv_path.to_str().unwrap(), "--format", "json"]);
    assert_eq!(output.status.code(), Some(0));

    let value = json(&output);
    assert_eq!(value["errorCount"], 0);
    assert_eq!(value["advisoryCount"], 3);
    let issues = value["issues"].as_array().unwrap();
    let pairs: Vec<(&str, &str)> = issues
        .iter()
        .map(|i| {
            assert_eq!(i["source"], "consistency");
            assert_eq!(i["severity"], "advisory");
            assert_eq!(i["line"], 3);
            (i["raw"].as_str().unwrap(), i["suggestion"].as_str().unwrap())
        })
        .collect();
    assert_eq!(pairs, vec![("Tuỳ", "Tùy"), ("tỉ", "tỷ"), ("mĩ", "mỹ")]);
}
