//! Plain text adapter with line-based metadata.
//!
//! This is a simple adapter that processes plain text files and adds
//! metadata for each line (line number). Serves as a proof-of-concept
//! for the new extraction API.

use crate::extraction::{Adapter, ExtractionOutput};
use anyhow::Result;
use grep_metadata::{MatchMetadata, MetaRegion, MetaValue, VecMetaProvider};
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

/// Plain text adapter that adds line number metadata.
pub struct PlainTextAdapter;

impl PlainTextAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl Adapter for PlainTextAdapter {
    fn name(&self) -> &str {
        "plaintext"
    }

    fn can_handle(&self, path: &Path) -> bool {
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| {
                e.eq_ignore_ascii_case("txt")
                    || e.eq_ignore_ascii_case("log")
                    || e.eq_ignore_ascii_case("md")
                    || e.eq_ignore_ascii_case("rst")
                    || e.eq_ignore_ascii_case("adoc")
            })
            .unwrap_or(false)
    }

    fn extract(&self, reader: Box<dyn Read + Send>) -> Result<ExtractionOutput> {
        let buf_reader = BufReader::new(reader);
        let mut text = Vec::new();
        let mut regions = Vec::new();
        let mut offset: u64 = 0;
        let mut line_num: i64 = 1;

        for line_result in buf_reader.lines() {
            let line = line_result?;
            let line_bytes = line.as_bytes();
            let line_len = line_bytes.len();

            // Add line to text (with newline)
            text.extend_from_slice(line_bytes);
            text.push(b'\n');

            // Create metadata for this line
            let mut meta = MatchMetadata::new();
            meta.insert("line", MetaValue::Int(line_num));

            // Create region for this line (including newline)
            let start = offset;
            let end = offset + line_len as u64 + 1; // +1 for newline
            regions.push(MetaRegion::new(start, end, meta));

            offset = end;
            line_num += 1;
        }

        Ok(ExtractionOutput::new(text, VecMetaProvider::new(regions)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use grep_metadata::MetadataProvider;
    use std::io::Cursor;

    #[test]
    fn test_plaintext_can_handle() {
        let adapter = PlainTextAdapter::new();

        assert!(adapter.can_handle(Path::new("test.txt")));
        assert!(adapter.can_handle(Path::new("test.log")));
        assert!(adapter.can_handle(Path::new("test.md")));
        assert!(adapter.can_handle(Path::new("README.rst")));
        assert!(!adapter.can_handle(Path::new("test.pdf")));
        assert!(!adapter.can_handle(Path::new("test.zip")));
    }

    #[test]
    fn test_plaintext_extract_simple() {
        let adapter = PlainTextAdapter::new();
        let input = "Line 1\nLine 2\nLine 3";
        let reader: Box<dyn Read + Send> = Box::new(Cursor::new(input));

        let output = adapter.extract(reader).unwrap();

        // Check text is preserved
        assert_eq!(output.text_str().unwrap(), "Line 1\nLine 2\nLine 3\n");

        // Check we have 3 regions (one per line)
        assert_eq!(output.region_count(), 3);

        // Check line 1 metadata
        let meta1 = output.metadata.metadata_for_offset(0).unwrap();
        assert_eq!(meta1.get("line"), Some(&MetaValue::Int(1)));

        // Check line 2 metadata (starts at byte 7: "Line 1\n")
        let meta2 = output.metadata.metadata_for_offset(7).unwrap();
        assert_eq!(meta2.get("line"), Some(&MetaValue::Int(2)));

        // Check line 3 metadata (starts at byte 14: "Line 1\nLine 2\n")
        let meta3 = output.metadata.metadata_for_offset(14).unwrap();
        assert_eq!(meta3.get("line"), Some(&MetaValue::Int(3)));
    }

    #[test]
    fn test_plaintext_extract_empty() {
        let adapter = PlainTextAdapter::new();
        let reader: Box<dyn Read + Send> = Box::new(Cursor::new(""));

        let output = adapter.extract(reader).unwrap();

        assert_eq!(output.text.len(), 0);
        assert_eq!(output.region_count(), 0);
    }

    #[test]
    fn test_plaintext_extract_single_line() {
        let adapter = PlainTextAdapter::new();
        let input = "Single line";
        let reader: Box<dyn Read + Send> = Box::new(Cursor::new(input));

        let output = adapter.extract(reader).unwrap();

        assert_eq!(output.text_str().unwrap(), "Single line\n");
        assert_eq!(output.region_count(), 1);

        let meta = output.metadata.metadata_for_offset(0).unwrap();
        assert_eq!(meta.get("line"), Some(&MetaValue::Int(1)));
    }

    #[test]
    fn test_plaintext_extract_with_empty_lines() {
        let adapter = PlainTextAdapter::new();
        let input = "Line 1\n\nLine 3";
        let reader: Box<dyn Read + Send> = Box::new(Cursor::new(input));

        let output = adapter.extract(reader).unwrap();

        assert_eq!(output.text_str().unwrap(), "Line 1\n\nLine 3\n");
        assert_eq!(output.region_count(), 3);

        // Line 2 is empty but still has metadata
        let meta2 = output.metadata.metadata_for_offset(7).unwrap(); // After "Line 1\n"
        assert_eq!(meta2.get("line"), Some(&MetaValue::Int(2)));
    }

    #[test]
    fn test_plaintext_extract_unicode() {
        let adapter = PlainTextAdapter::new();
        let input = "Hello 世界\nÄÖÜ test\n日本語";
        let reader: Box<dyn Read + Send> = Box::new(Cursor::new(input));

        let output = adapter.extract(reader).unwrap();

        // Verify Unicode is preserved
        assert!(output.text_str().unwrap().contains("世界"));
        assert!(output.text_str().unwrap().contains("ÄÖÜ"));
        assert!(output.text_str().unwrap().contains("日本語"));

        // Should have 3 lines
        assert_eq!(output.region_count(), 3);

        // Verify line metadata is correct
        let meta1 = output.metadata.metadata_for_offset(0).unwrap();
        assert_eq!(meta1.get("line"), Some(&MetaValue::Int(1)));
    }

    #[test]
    fn test_plaintext_extract_windows_line_endings() {
        let adapter = PlainTextAdapter::new();
        let input = "Line 1\r\nLine 2\r\nLine 3";
        let reader: Box<dyn Read + Send> = Box::new(Cursor::new(input));

        let output = adapter.extract(reader).unwrap();

        // Should normalize to Unix line endings
        assert_eq!(output.text_str().unwrap(), "Line 1\nLine 2\nLine 3\n");
        assert_eq!(output.region_count(), 3);
    }

    #[test]
    fn test_plaintext_extract_mixed_line_endings() {
        let adapter = PlainTextAdapter::new();
        let input = "Line 1\nLine 2\r\nLine 3\rLine 4";
        let reader: Box<dyn Read + Send> = Box::new(Cursor::new(input));

        let output = adapter.extract(reader).unwrap();

        // Should handle mixed line endings
        assert!(output.region_count() >= 3, "Should have at least 3 lines");
    }

    #[test]
    fn test_plaintext_can_handle_case_insensitive() {
        let adapter = PlainTextAdapter::new();

        // Case variations
        assert!(adapter.can_handle(Path::new("test.TXT")));
        assert!(adapter.can_handle(Path::new("test.Log")));
        assert!(adapter.can_handle(Path::new("test.MD")));
        assert!(adapter.can_handle(Path::new("test.Rst")));
        assert!(adapter.can_handle(Path::new("test.ADOC")));
    }

    #[test]
    fn test_plaintext_can_handle_no_extension() {
        let adapter = PlainTextAdapter::new();

        // Files without extension should not be handled
        assert!(!adapter.can_handle(Path::new("README")));
        assert!(!adapter.can_handle(Path::new("Makefile")));
        assert!(!adapter.can_handle(Path::new(".gitignore")));
    }

    #[test]
    fn test_plaintext_extract_very_long_line() {
        let adapter = PlainTextAdapter::new();
        // Create a line with 10000 characters
        let long_line = "a".repeat(10000);
        let reader: Box<dyn Read + Send> = Box::new(Cursor::new(long_line.clone()));

        let output = adapter.extract(reader).unwrap();

        // Should handle long lines without issues
        assert_eq!(output.region_count(), 1);
        assert!(output.text.len() >= 10000);

        let meta = output.metadata.metadata_for_offset(0).unwrap();
        assert_eq!(meta.get("line"), Some(&MetaValue::Int(1)));
    }

    #[test]
    fn test_plaintext_extract_many_lines() {
        let adapter = PlainTextAdapter::new();
        // Create 1000 lines
        let lines: Vec<String> = (1..=1000).map(|i| format!("Line {}", i)).collect();
        let input = lines.join("\n");
        let reader: Box<dyn Read + Send> = Box::new(Cursor::new(input));

        let output = adapter.extract(reader).unwrap();

        // Should have 1000 regions
        assert_eq!(output.region_count(), 1000);

        // Verify first and last line metadata
        let meta_first = output.metadata.metadata_for_offset(0).unwrap();
        assert_eq!(meta_first.get("line"), Some(&MetaValue::Int(1)));

        let meta_last = output
            .metadata
            .metadata_for_offset(output.text.len() as u64 - 1)
            .unwrap();
        assert_eq!(meta_last.get("line"), Some(&MetaValue::Int(1000)));
    }

    #[test]
    fn test_plaintext_extract_trailing_newlines() {
        let adapter = PlainTextAdapter::new();
        let input = "Line 1\nLine 2\n\n\n";
        let reader: Box<dyn Read + Send> = Box::new(Cursor::new(input));

        let output = adapter.extract(reader).unwrap();

        // Should preserve trailing newlines as empty lines
        assert_eq!(output.region_count(), 4); // Line 1, Line 2, empty, empty

        let text = output.text_str().unwrap();
        assert!(text.ends_with("\n\n\n"));
    }

    #[test]
    fn test_plaintext_metadata_coverage() {
        let adapter = PlainTextAdapter::new();
        let input = "Line 1\nLine 2\nLine 3";
        let reader: Box<dyn Read + Send> = Box::new(Cursor::new(input));

        let output = adapter.extract(reader).unwrap();

        // Every byte should have metadata
        for offset in 0..output.text.len() as u64 {
            let meta = output.metadata.metadata_for_offset(offset);
            assert!(
                meta.is_some(),
                "Should have metadata at offset {}",
                offset
            );
        }
    }
}
