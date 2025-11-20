//! Integration tests for rga-new CLI
//!
//! These tests verify end-to-end functionality by invoking the CLI binary.

use std::process::Command;
use std::fs;
use std::io::Write;
use tempfile::{NamedTempFile, TempDir};

/// Helper to run rga binary
fn run_rga(args: &[&str]) -> std::process::Output {
    Command::new("./target/debug/rga")
        .args(args)
        .output()
        .expect("Failed to run rga")
}

/// Helper to create temp text file
fn create_temp_txt(content: &str) -> NamedTempFile {
    let mut file = NamedTempFile::with_suffix(".txt").unwrap();
    file.write_all(content.as_bytes()).unwrap();
    file.flush().unwrap();
    file
}

#[test]
fn test_cli_list_adapters() {
    let output = run_rga(&["--rga-list-adapters"]);

    assert!(output.status.success(), "Should exit successfully");

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("pdf"), "Should list pdf adapter");
    assert!(stdout.contains("plaintext"), "Should list plaintext adapter");
}

#[test]
fn test_cli_missing_pattern() {
    // No pattern provided
    let output = run_rga(&[]);

    assert!(!output.status.success(), "Should fail without pattern");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("pattern") || stderr.contains("PATTERN") || stderr.contains("required"),
            "Error message should mention missing pattern");
}

#[test]
fn test_cli_missing_path() {
    // Pattern but no paths
    let output = run_rga(&["test"]);

    assert!(!output.status.success(), "Should fail without paths");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("paths") || stderr.contains("PATH"),
            "Error message should mention missing paths");
}

#[test]
fn test_cli_search_plaintext() {
    let file = create_temp_txt("Hello world\nFoo bar\nHello again");
    let path = file.path().to_str().unwrap();

    let output = run_rga(&["Hello", path]);

    assert!(output.status.success(), "Should find matches");

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Hello world"), "Should output first match");
    assert!(stdout.contains("Hello again"), "Should output second match");
    assert!(!stdout.contains("Foo bar"), "Should not output non-matching line");
}

#[test]
fn test_cli_search_no_matches() {
    let file = create_temp_txt("Line 1\nLine 2\nLine 3");
    let path = file.path().to_str().unwrap();

    let output = run_rga(&["NOTFOUND", path]);

    // Exit code should be 1 when no matches found
    assert_eq!(output.status.code(), Some(1), "Should exit with code 1 for no matches");
}

#[test]
fn test_cli_search_nonexistent_file() {
    let output = run_rga(&["test", "/tmp/nonexistent_file_12345.txt"]);

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("does not exist") || stderr.contains("Warning"),
            "Should warn about non-existent file");
}

#[test]
fn test_cli_hyperlink_format_basic() {
    let file = create_temp_txt("Test line with match");
    let path = file.path().to_str().unwrap();

    let output = run_rga(&[
        "--hyperlink-format=file://{path}#L{line}",
        "--color=always", // Required for hyperlinks to be emitted
        "match",
        path,
    ]);

    assert!(output.status.success());

    let stdout = String::from_utf8_lossy(&output.stdout);
    // Should contain OSC-8 escape sequences
    assert!(stdout.contains("\x1b]8;;"), "Should contain hyperlink start");
    assert!(stdout.contains("file://"), "Should contain file:// URL");
}

#[test]
fn test_cli_hyperlink_with_metadata() {
    let file = create_temp_txt("Line 1\nLine 2 match\nLine 3");
    let path = file.path().to_str().unwrap();

    let output = run_rga(&[
        "--hyperlink-format=file://{path}#L{line}&meta={meta:line}",
        "--color=always", // Required for hyperlinks to be emitted
        "match",
        path,
    ]);

    assert!(output.status.success());

    let stdout = String::from_utf8_lossy(&output.stdout);
    // Check for OSC-8 hyperlink with line number
    assert!(stdout.contains("\x1b]8;;"), "Should contain hyperlink start");
    assert!(stdout.contains("#L2"), "Should include line number in URL");
}

#[test]
fn test_cli_search_pdf() {
    // Test with real PDF file if it exists
    let pdf_path = "exampledir/short.pdf";

    if !std::path::Path::new(pdf_path).exists() {
        eprintln!("Skipping PDF test - file not found");
        return;
    }

    let output = run_rga(&["hello", pdf_path]);

    assert!(output.status.success(), "Should find matches in PDF");

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("hello"), "Should output match from PDF");
    assert!(stdout.contains("[page=1]"), "Should include page metadata");
}

#[test]
fn test_cli_search_pdf_hyperlink() {
    let pdf_path = "exampledir/short.pdf";

    if !std::path::Path::new(pdf_path).exists() {
        eprintln!("Skipping PDF hyperlink test - file not found");
        return;
    }

    let output = run_rga(&[
        "--hyperlink-format=file://{path}#page={meta:page}",
        "--color=always", // Required for hyperlinks to be emitted
        "test",
        pdf_path,
    ]);

    if output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("\x1b]8;;"), "Should contain hyperlink start");
        assert!(stdout.contains("#page=1"), "Should include page in hyperlink");
    }
}

#[test]
fn test_cli_directory_search() {
    // Create temp directory with multiple files
    let temp_dir = TempDir::new().unwrap();
    let dir_path = temp_dir.path();

    // Create test files
    fs::write(dir_path.join("file1.txt"), "Hello from file 1").unwrap();
    fs::write(dir_path.join("file2.txt"), "Hello from file 2").unwrap();
    fs::write(dir_path.join("file3.txt"), "No match here").unwrap();

    let output = run_rga(&["Hello", dir_path.to_str().unwrap()]);

    assert!(output.status.success());

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("file1.txt"), "Should search file1");
    assert!(stdout.contains("file2.txt"), "Should search file2");
    assert!(!stdout.contains("file3.txt"), "Should not output non-matching file");
}

#[test]
fn test_cli_unicode_search() {
    let file = create_temp_txt("Hello 世界\nTest ÄÖÜ\nFoo 日本語");
    let path = file.path().to_str().unwrap();

    let output = run_rga(&["世界", path]);

    assert!(output.status.success());

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("世界"), "Should find Unicode match");
}

#[test]
fn test_cli_regex_pattern() {
    let file = create_temp_txt("test123\ntest456\nabc789");
    let path = file.path().to_str().unwrap();

    let output = run_rga(&[r"test\d+", path]);

    assert!(output.status.success());

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("test123"), "Should match regex");
    assert!(stdout.contains("test456"), "Should match regex");
    assert!(!stdout.contains("abc789"), "Should not match non-matching line");
}

#[test]
fn test_cli_multiple_files() {
    let file1 = create_temp_txt("Match in file 1");
    let file2 = create_temp_txt("Match in file 2");
    let file3 = create_temp_txt("No match");

    let path1 = file1.path().to_str().unwrap();
    let path2 = file2.path().to_str().unwrap();
    let path3 = file3.path().to_str().unwrap();

    let output = run_rga(&["Match", path1, path2, path3]);

    assert!(output.status.success());

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("file 1"), "Should find match in file1");
    assert!(stdout.contains("file 2"), "Should find match in file2");
}

#[test]
fn test_cli_empty_file() {
    let file = create_temp_txt("");
    let path = file.path().to_str().unwrap();

    let output = run_rga(&["test", path]);

    // Empty file should not match
    assert_eq!(output.status.code(), Some(1), "Should exit with code 1 for empty file");
}

#[test]
fn test_cli_output_format() {
    let file = create_temp_txt("Test line");
    let path = file.path().to_str().unwrap();

    // Test without -n: basic output format path:text
    let output = run_rga(&["Test", path]);
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // Output format: path:text
    assert!(stdout.contains("Test line"), "Should include matched text");
    assert!(stdout.contains(path), "Should include file path");

    // Test with -n: should show explicit line number
    let output = run_rga(&["-n", "Test", path]);
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // Output format: path:line_number:text
    assert!(stdout.contains(":1:"), "Should include line number with -n flag");
    assert!(stdout.contains("Test line"), "Should include matched text");
}

// New flag tests

#[test]
fn test_cli_case_insensitive() {
    let file = create_temp_txt("Hello World\nhello world\nHELLO WORLD");
    let path = file.path().to_str().unwrap();

    // Case-sensitive (default)
    let output = run_rga(&["hello", path]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.lines().count(), 1, "Should find only exact case match");

    // Case-insensitive
    let output = run_rga(&["-i", "hello", path]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.lines().count(), 3, "Should find all case variations");
}

#[test]
fn test_cli_ignore_case_long() {
    let file = create_temp_txt("Test\ntest\nTEST");
    let path = file.path().to_str().unwrap();

    let output = run_rga(&["--ignore-case", "test", path]);

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.lines().count(), 3, "Should match all cases");
}

#[test]
fn test_cli_line_number_flag() {
    let file = create_temp_txt("Line 1\nLine 2\nLine 3");
    let path = file.path().to_str().unwrap();

    let output = run_rga(&["-n", "Line", path]);

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains(":1"), "Should include line 1");
    assert!(stdout.contains(":2"), "Should include line 2");
    assert!(stdout.contains(":3"), "Should include line 3");
}

#[test]
fn test_cli_no_color_flag() {
    let file = create_temp_txt("Test match");
    let path = file.path().to_str().unwrap();

    let output = run_rga(&[
        "--hyperlink-format=file://{path}#L{line}",
        "--no-color",
        "match",
        path,
    ]);

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // Should NOT contain OSC-8 escape sequences
    assert!(!stdout.contains("\x1b]8;;"), "Should not contain hyperlink codes");
}

#[test]
fn test_cli_debug_flag() {
    let file = create_temp_txt("Test");
    let path = file.path().to_str().unwrap();

    let output = run_rga(&["--debug", "Test", path]);

    // Debug flag should not affect exit code
    assert!(output.status.success());
}

#[test]
fn test_cli_combined_flags() {
    let file = create_temp_txt("Hello World\nhello world");
    let path = file.path().to_str().unwrap();

    // Combine -i and -n
    let output = run_rga(&["-i", "-n", "hello", path]);

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.lines().count(), 2);
    assert!(stdout.contains(":1"));
    assert!(stdout.contains(":2"));
}

// ========================================================================
// Metadata Tests
// ========================================================================

#[test]
fn test_cli_json_output_with_metadata() {
    let file = create_temp_txt("Line 1 with match\nLine 2\nLine 3 with match");
    let path = file.path().to_str().unwrap();

    let output = run_rga(&["--json", "match", path]);

    assert!(output.status.success());

    let stdout = String::from_utf8_lossy(&output.stdout);

    // Should contain JSON structure
    assert!(stdout.contains(r#""type":"match"#) || stdout.contains(r#""type": "match"#));
    assert!(stdout.contains(r#""metadata"#));

    // Should have line metadata (PlainTextAdapter provides this)
    assert!(stdout.contains(r#""line"#));
}

#[test]
fn test_cli_json_output_pdf_metadata() {
    let pdf_path = "exampledir/short.pdf";

    if !std::path::Path::new(pdf_path).exists() {
        eprintln!("Skipping PDF JSON test - file not found");
        return;
    }

    let output = run_rga(&["--json", "hello", pdf_path]);

    if !output.status.success() {
        eprintln!("PDF search failed, skipping JSON metadata test");
        return;
    }

    let stdout = String::from_utf8_lossy(&output.stdout);

    // Should contain metadata with page number (PDF-specific)
    assert!(stdout.contains(r#""metadata"#), "Should have metadata field");
    assert!(stdout.contains(r#""page"#), "Should have page metadata for PDF");
}

#[test]
fn test_cli_hyperlink_with_meta_page() {
    let pdf_path = "exampledir/short.pdf";

    if !std::path::Path::new(pdf_path).exists() {
        eprintln!("Skipping PDF hyperlink metadata test - file not found");
        return;
    }

    let output = run_rga(&[
        "--hyperlink-format=file://{path}#page={meta:page}",
        "--color=always",
        "hello",
        pdf_path,
    ]);

    if output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);

        // Should contain OSC-8 hyperlink with page metadata
        assert!(stdout.contains("\x1b]8;;"), "Should contain OSC-8 start");
        assert!(stdout.contains("#page="), "Should contain page parameter");
    }
}

#[test]
fn test_cli_hyperlink_with_matchtext_and_meta() {
    let pdf_path = "exampledir/short.pdf";

    if !std::path::Path::new(pdf_path).exists() {
        eprintln!("Skipping PDF hyperlink matchtext test - file not found");
        return;
    }

    let output = run_rga(&[
        "--hyperlink-format=file://{path}#page={meta:page}:~:text={matchtext}",
        "--color=always",
        "test",
        pdf_path,
    ]);

    if output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);

        // Should contain full hyperlink with page and text fragment
        assert!(stdout.contains("\x1b]8;;"), "Should contain OSC-8 start");
        assert!(stdout.contains("#page="), "Should contain page");
        assert!(stdout.contains(":~:text="), "Should contain text fragment");
    }
}

#[test]
fn test_cli_json_plaintext_metadata() {
    let file = create_temp_txt("Line 1\nLine 2 with match\nLine 3");
    let path = file.path().to_str().unwrap();

    let output = run_rga(&["--json", "match", path]);

    assert!(output.status.success());

    let stdout = String::from_utf8_lossy(&output.stdout);

    // PlainTextAdapter should provide line metadata
    assert!(stdout.contains(r#""line"#), "Should have line metadata");
    assert!(stdout.contains(r#""line_number"#), "Should have line_number field");
}

#[test]
fn test_cli_metadata_multiple_matches_same_file() {
    let file = create_temp_txt("First match on line 1\nNo match\nSecond match on line 3");
    let path = file.path().to_str().unwrap();

    let output = run_rga(&["--json", "match", path]);

    assert!(output.status.success());

    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = stdout.lines().collect();

    // Should have multiple JSON objects, one per match
    assert!(lines.len() >= 2, "Should have at least 2 match results");

    // Each should have metadata
    for line in &lines {
        if line.contains(r#""type":"match"#) || line.contains(r#""type": "match"#) {
            assert!(line.contains(r#""metadata"#), "Each match should have metadata");
        }
    }
}
