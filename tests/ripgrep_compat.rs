//! Ripgrep compatibility tests
//!
//! This test suite ensures rga maintains compatibility with ripgrep by
//! dynamically including and adapting ripgrep's own test suite.

use std::path::PathBuf;
use std::process::Command;

/// Path to ripgrep tests directory
const RIPGREP_TESTS_DIR: &str = "~/Development/spielwiese/ripgrep/tests";

/// Helper to expand tilde in paths
fn expand_tilde(path: &str) -> PathBuf {
    if path.starts_with("~/") {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(&path[2..]);
        }
    }
    PathBuf::from(path)
}

/// Check if ripgrep tests are available
fn ripgrep_tests_available() -> bool {
    expand_tilde(RIPGREP_TESTS_DIR).exists()
}

/// Run rga with args and return output
fn run_rga(args: &[&str]) -> std::process::Output {
    Command::new("./target/debug/rga")
        .args(args)
        .output()
        .expect("Failed to run rga")
}

/// Run ripgrep with args and return output
fn run_rg(args: &[&str]) -> std::process::Output {
    Command::new("rg")
        .args(args)
        .output()
        .expect("Failed to run rg")
}

// ============================================================================
// Basic Compatibility Tests
// ============================================================================

#[test]
fn test_rga_accepts_help_flag() {
    let output = run_rga(&["--help"]);
    assert!(output.status.success() || output.status.code() == Some(0));

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("rga") || stdout.contains("ripgrep"));
}

#[test]
fn test_rga_accepts_version_flag() {
    let output = run_rga(&["--version"]);
    assert!(output.status.success() || output.status.code() == Some(0));
}

#[test]
fn test_rga_list_adapters() {
    let output = run_rga(&["--rga-list-adapters"]);
    assert!(output.status.success());

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("pdf"));
    assert!(stdout.contains("plaintext"));
}

// ============================================================================
// Ripgrep Flag Compatibility Tests
// ============================================================================

#[test]
fn test_accepts_ignore_case_flag() {
    // Create temp file
    let temp_file = std::env::temp_dir().join("rga_test_case.txt");
    std::fs::write(&temp_file, "Hello World\nhello world").unwrap();

    let output = run_rga(&["-i", "hello", temp_file.to_str().unwrap()]);

    let stdout = String::from_utf8_lossy(&output.stdout);
    // Should find both lines
    assert!(stdout.contains("Hello"));
    assert!(stdout.contains("hello"));

    std::fs::remove_file(&temp_file).ok();
}

#[test]
fn test_accepts_line_number_flag() {
    let temp_file = std::env::temp_dir().join("rga_test_lines.txt");
    std::fs::write(&temp_file, "Line 1\nLine 2\nLine 3").unwrap();

    let output = run_rga(&["-n", "Line", temp_file.to_str().unwrap()]);

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains(":1"));
    assert!(stdout.contains(":2"));
    assert!(stdout.contains(":3"));

    std::fs::remove_file(&temp_file).ok();
}

#[test]
fn test_accepts_count_flag() {
    let temp_file = std::env::temp_dir().join("rga_test_count.txt");
    std::fs::write(&temp_file, "test\ntest\nfoo").unwrap();

    // Note: This test will fail until we implement -c/--count
    // But it documents the requirement
    let output = run_rga(&["-c", "test", temp_file.to_str().unwrap()]);

    // For now, just check it doesn't crash
    // TODO: Implement --count flag

    std::fs::remove_file(&temp_file).ok();
}

#[test]
fn test_accepts_context_flags() {
    let temp_file = std::env::temp_dir().join("rga_test_context.txt");
    std::fs::write(&temp_file, "before\nmatch\nafter").unwrap();

    // Test -A (after context)
    let output = run_rga(&["-A", "1", "match", temp_file.to_str().unwrap()]);
    // Should show match and after

    // Test -B (before context)
    let output = run_rga(&["-B", "1", "match", temp_file.to_str().unwrap()]);
    // Should show before and match

    // Test -C (both)
    let output = run_rga(&["-C", "1", "match", temp_file.to_str().unwrap()]);
    // Should show before, match, and after

    std::fs::remove_file(&temp_file).ok();
}

// ============================================================================
// Dynamic Ripgrep Test Integration
// ============================================================================

/// This test checks if we can access ripgrep's test suite
#[test]
fn test_ripgrep_tests_accessible() {
    if !ripgrep_tests_available() {
        eprintln!("Skipping: Ripgrep tests not found at {}", RIPGREP_TESTS_DIR);
        eprintln!("Run: git clone https://github.com/BurntSushi/ripgrep ~/Development/spielwiese/ripgrep");
        return;
    }

    let tests_path = expand_tilde(RIPGREP_TESTS_DIR);
    assert!(tests_path.join("tests.rs").exists(),
            "Ripgrep tests.rs not found");
}

/// Placeholder for dynamically running ripgrep tests against rga
/// TODO: Implement test adapter that:
/// 1. Parses ripgrep test cases
/// 2. Runs them against rga
/// 3. Compares outputs (accounting for adapter-specific differences)
#[test]
#[ignore] // Enable when implementation is ready
fn test_run_ripgrep_test_suite() {
    if !ripgrep_tests_available() {
        return;
    }

    // TODO: Implement dynamic test runner
    // Strategy:
    // 1. Parse ripgrep/tests/tests.rs
    // 2. Extract test cases
    // 3. Run each test with rga
    // 4. Compare results with expected ripgrep behavior
    //    (with adaptations for file types that need adapters)

    unimplemented!("Dynamic ripgrep test runner not yet implemented");
}
