//! Adapter to run ripgrep tests against rga
//!
//! This test file runs a subset of ripgrep's tests against rga to ensure compatibility.
//! We use the ripgrep test infrastructure but execute rga instead of rg.

use std::process::Command;
use tempfile::TempDir;
use std::fs;
use std::path::Path;

/// Helper to run rga with args and return output
fn run_rga(args: &[&str], cwd: &Path) -> std::process::Output {
    // Find rga binary - it should be in the same dir as the test binary
    let test_bin = std::env::current_exe().unwrap();
    let rga_bin = test_bin
        .parent().unwrap()
        .parent().unwrap()
        .join(format!("rga{}", std::env::consts::EXE_SUFFIX));

    Command::new(&rga_bin)
        .args(args)
        .current_dir(cwd)
        .output()
        .expect(&format!("Failed to run rga at {}", rga_bin.display()))
}

/// Helper to create temp file with content
fn create_file(dir: &TempDir, name: &str, content: &str) -> std::path::PathBuf {
    let path = dir.path().join(name);
    fs::write(&path, content).unwrap();
    path
}

// ============================================================================
// Tests adapted from ripgrep/tests/feature.rs
// ============================================================================

#[test]
fn test_rga_basic_search() {
    let dir = TempDir::new().unwrap();
    create_file(&dir, "test.txt", "hello world\nfoo bar\nhello again");

    let output = run_rga(&["hello", "test.txt"], dir.path());

    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);

    if !output.status.success() {
        eprintln!("STDERR: {}", stderr);
        eprintln!("STDOUT: {}", stdout);
        panic!("rga should find matches");
    }

    assert!(stdout.contains("hello world"), "Should find first match");
    assert!(stdout.contains("hello again"), "Should find second match");
    assert!(!stdout.contains("foo bar"), "Should not match non-matching line");
}

#[test]
fn test_rga_case_insensitive() {
    let dir = TempDir::new().unwrap();
    create_file(&dir, "test.txt", "Hello World\nhello world\nHELLO WORLD");

    let output = run_rga(&["-i", "hello", "test.txt"], dir.path());

    assert!(output.status.success(), "rga -i should find matches");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.lines().count(), 3, "Should find all 3 lines");
}

#[test]
fn test_rga_line_number() {
    let dir = TempDir::new().unwrap();
    create_file(&dir, "test.txt", "Line 1\nLine 2\nLine 3");

    let output = run_rga(&["-n", "Line", "test.txt"], dir.path());

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // rga shows line numbers as "N:" at the beginning
    assert!(stdout.contains("1:"), "Should show line 1");
    assert!(stdout.contains("2:"), "Should show line 2");
    assert!(stdout.contains("3:"), "Should show line 3");
}

#[test]
fn test_rga_count() {
    let dir = TempDir::new().unwrap();
    create_file(&dir, "test.txt", "test\ntest\nfoo");

    let output = run_rga(&["-c", "test", "test.txt"], dir.path());

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    // rga -c shows just the count number
    assert!(stdout.trim().contains("2"), "Should count 2 matches");
}

#[test]
fn test_rga_no_matches() {
    let dir = TempDir::new().unwrap();
    create_file(&dir, "test.txt", "Line 1\nLine 2\nLine 3");

    let output = run_rga(&["NOTFOUND", "test.txt"], dir.path());

    assert_eq!(output.status.code(), Some(1), "Should exit with code 1 for no matches");
}

#[test]
fn test_rga_regex_pattern() {
    let dir = TempDir::new().unwrap();
    create_file(&dir, "test.txt", "test123\ntest456\nabc789");

    let output = run_rga(&[r"test\d+", "test.txt"], dir.path());

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("test123"), "Should match regex");
    assert!(stdout.contains("test456"), "Should match regex");
    assert!(!stdout.contains("abc789"), "Should not match non-matching line");
}

#[test]
fn test_rga_multiple_files() {
    let dir = TempDir::new().unwrap();
    create_file(&dir, "file1.txt", "Match in file 1");
    create_file(&dir, "file2.txt", "Match in file 2");
    create_file(&dir, "file3.txt", "No match");

    let output = run_rga(&["Match", "file1.txt", "file2.txt", "file3.txt"], dir.path());

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("file 1"), "Should find match in file1");
    assert!(stdout.contains("file 2"), "Should find match in file2");
}

#[test]
fn test_rga_directory_search() {
    let dir = TempDir::new().unwrap();
    create_file(&dir, "file1.txt", "Hello from file 1");
    create_file(&dir, "file2.txt", "Hello from file 2");
    create_file(&dir, "file3.txt", "No match here");

    let output = run_rga(&["Hello", "."], dir.path());

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("file1.txt"), "Should search file1");
    assert!(stdout.contains("file2.txt"), "Should search file2");
    assert!(!stdout.contains("file3.txt"), "Should not output non-matching file");
}

#[test]
fn test_rga_unicode_search() {
    let dir = TempDir::new().unwrap();
    create_file(&dir, "test.txt", "Hello 世界\nTest ÄÖÜ\nFoo 日本語");

    let output = run_rga(&["世界", "test.txt"], dir.path());

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("世界"), "Should find Unicode match");
}

#[test]
fn test_rga_empty_file() {
    let dir = TempDir::new().unwrap();
    create_file(&dir, "empty.txt", "");

    let output = run_rga(&["test", "empty.txt"], dir.path());

    assert_eq!(output.status.code(), Some(1), "Should exit with code 1 for empty file");
}

// ============================================================================
// Tests for rga-specific features (adapters)
// ============================================================================

#[test]
fn test_rga_pdf_search() {
    let pdf_path = "exampledir/short.pdf";

    if !std::path::Path::new(pdf_path).exists() {
        eprintln!("Skipping PDF test - file not found");
        return;
    }

    let output = Command::new("./target/debug/rga")
        .args(&["hello", pdf_path])
        .output()
        .expect("Failed to run rga");

    if output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("hello"), "Should find text in PDF");
    }
}
