//! RGA Search Engine - integrates adapters with ripgrep library.
//!
//! This module provides the core search engine that:
//! 1. Selects appropriate adapter for a file
//! 2. Extracts text + metadata
//! 3. Searches using ripgrep with metadata support
//! 4. Returns matches with their associated metadata

use crate::extraction::{Adapter, ExtractionOutput};
use anyhow::{Context, Result};
use grep_matcher::Matcher;
use grep_searcher::{Searcher, Sink, SinkMatch, SinkMatchWithMeta, SinkWithMeta};
use std::path::Path;
use std::sync::Arc;

/// Match result with metadata.
#[derive(Debug, Clone)]
pub struct MatchResult {
    /// Absolute byte offset in the extracted text
    pub byte_offset: u64,

    /// Line number (1-based)
    pub line_number: u64,

    /// The matching line text
    pub line_text: String,

    /// Match start/end within the line (byte offsets)
    pub match_start: usize,
    pub match_end: usize,

    /// Lines before the match (for context display)
    pub context_before: Vec<String>,

    /// Lines after the match (for context display)
    pub context_after: Vec<String>,

    /// Metadata associated with this match (e.g., page number, chapter, etc.)
    pub metadata: Option<grep_metadata::MatchMetadata>,
}

/// RGA search engine.
pub struct RgaEngine {
    adapters: Vec<Arc<dyn Adapter>>,
}

impl RgaEngine {
    /// Create a new engine with the given adapters.
    pub fn new(adapters: Vec<Arc<dyn Adapter>>) -> Self {
        Self { adapters }
    }

    /// Select the appropriate adapter for a file.
    fn select_adapter(&self, path: &Path) -> Option<Arc<dyn Adapter>> {
        self.adapters
            .iter()
            .find(|a| a.can_handle(path))
            .cloned()
    }

    /// Extract text and metadata from a file.
    pub async fn extract(&self, path: &Path) -> Result<ExtractionOutput> {
        let adapter = self
            .select_adapter(path)
            .with_context(|| format!("No adapter found for: {}", path.display()))?;

        let file = tokio::fs::File::open(path).await?;
        let reader: Box<dyn tokio::io::AsyncRead + Send + Unpin> = Box::new(file);

        adapter.extract(reader).await
    }

    /// Search a file and return matches with metadata.
    ///
    /// # Arguments
    /// * `path` - File path to search
    /// * `matcher` - Regex matcher
    /// * `before_context` - Number of lines to show before each match
    /// * `after_context` - Number of lines to show after each match
    /// * `invert_match` - Invert match (show non-matching lines)
    ///
    /// # Note
    /// Context lines are implemented manually because `search_slice_with_metadata()`
    /// doesn't support the context() callbacks.
    pub async fn search<M: Matcher>(
        &self,
        path: &Path,
        matcher: M,
        before_context: usize,
        after_context: usize,
        invert_match: bool,
    ) -> Result<Vec<MatchResult>>
    where
        std::io::Error: From<<M as grep_matcher::Matcher>::Error>,
    {
        let extraction = self.extract(path).await?;

        // Simple sink that just captures matches (no context tracking needed)
        struct CaptureSink {
            matches: Vec<MatchResult>,
        }

        impl Sink for CaptureSink {
            type Error = std::io::Error;

            fn matched(
                &mut self,
                _searcher: &Searcher,
                _mat: &SinkMatch<'_>,
            ) -> Result<bool, Self::Error> {
                panic!("matched() should not be called");
            }
        }

        impl SinkWithMeta for CaptureSink {
            fn matched_with_meta(
                &mut self,
                _searcher: &Searcher,
                mat: &SinkMatchWithMeta<'_, '_>,
            ) -> Result<bool, Self::Error> {
                let byte_offset = mat.base.absolute_byte_offset();
                let line_number = mat.base.line_number().unwrap_or(1);
                let line_text = String::from_utf8_lossy(mat.base.bytes()).to_string();
                let metadata = mat.metadata.cloned();

                // Note: match_start/match_end will be filled later by re-applying the matcher
                self.matches.push(MatchResult {
                    byte_offset,
                    line_number,
                    line_text,
                    match_start: 0,  // Placeholder, will be updated below
                    match_end: 0,     // Placeholder, will be updated below
                    context_before: Vec::new(), // Will be filled below
                    context_after: Vec::new(),  // Will be filled below
                    metadata,
                });

                Ok(true)
            }
        }

        let mut sink = CaptureSink {
            matches: Vec::new(),
        };

        // Search without context (search_slice_with_metadata doesn't support it)
        let mut searcher = grep_searcher::SearcherBuilder::new()
            .invert_match(invert_match)
            .build();

        searcher.search_slice_with_metadata(
            &matcher,
            &extraction.text,
            Some(&extraction.metadata),
            &mut sink,
        )?;

        // Fill in match_start/match_end by re-applying the matcher to each line
        for match_result in &mut sink.matches {
            let line_bytes = match_result.line_text.as_bytes();
            if let Some(m) = matcher.find(line_bytes).ok().flatten() {
                match_result.match_start = m.start();
                match_result.match_end = m.end();
            } else {
                // Fallback: match the entire line
                match_result.match_start = 0;
                match_result.match_end = line_bytes.len();
            }
        }

        // Manually add context lines by parsing the extracted text
        if before_context > 0 || after_context > 0 {
            let text_str = String::from_utf8_lossy(&extraction.text);
            let all_lines: Vec<&str> = text_str.lines().collect();

            for match_result in &mut sink.matches {
                let match_line_idx = (match_result.line_number as usize).saturating_sub(1);

                // Add before-context lines
                if before_context > 0 && match_line_idx > 0 {
                    let start_idx = match_line_idx.saturating_sub(before_context);
                    for i in start_idx..match_line_idx {
                        if i < all_lines.len() {
                            match_result.context_before.push(all_lines[i].to_string());
                        }
                    }
                }

                // Add after-context lines
                if after_context > 0 && match_line_idx + 1 < all_lines.len() {
                    let end_idx = (match_line_idx + 1 + after_context).min(all_lines.len());
                    for i in (match_line_idx + 1)..end_idx {
                        match_result.context_after.push(all_lines[i].to_string());
                    }
                }
            }
        }

        Ok(sink.matches)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::plaintext::PlainTextAdapter;
    use grep_metadata::MetaValue;
    use std::io::Write;
    use tempfile::NamedTempFile;

    #[test]
    fn test_engine_select_adapter() {
        let adapters: Vec<Arc<dyn Adapter>> = vec![Arc::new(PlainTextAdapter::new())];
        let engine = RgaEngine::new(adapters);

        let txt_path = Path::new("test.txt");
        assert!(engine.select_adapter(txt_path).is_some());

        let pdf_path = Path::new("test.pdf");
        assert!(engine.select_adapter(pdf_path).is_none());
    }

    #[tokio::test]
    async fn test_engine_extract() -> Result<()> {
        let adapters: Vec<Arc<dyn Adapter>> = vec![Arc::new(PlainTextAdapter::new())];
        let engine = RgaEngine::new(adapters);

        // Create a temp file
        let mut temp_file = NamedTempFile::new()?;
        temp_file.write_all(b"Line 1\nLine 2\nLine 3")?;
        temp_file.flush()?;

        // Rename to .txt so adapter can handle it
        let temp_path = temp_file.path().with_extension("txt");
        std::fs::copy(temp_file.path(), &temp_path)?;

        let output = engine.extract(&temp_path).await?;

        assert_eq!(output.text_str().unwrap(), "Line 1\nLine 2\nLine 3\n");
        assert_eq!(output.region_count(), 3);

        // Cleanup
        std::fs::remove_file(&temp_path)?;

        Ok(())
    }

    #[tokio::test]
    async fn test_engine_search_simple() -> Result<()> {
        let adapters: Vec<Arc<dyn Adapter>> = vec![Arc::new(PlainTextAdapter::new())];
        let engine = RgaEngine::new(adapters);

        // Create a temp file
        let mut temp_file = NamedTempFile::new()?;
        temp_file.write_all(b"Hello world\nFoo bar\nHello again")?;
        temp_file.flush()?;

        let temp_path = temp_file.path().with_extension("txt");
        std::fs::copy(temp_file.path(), &temp_path)?;

        // Search for "Hello"
        let matcher = grep_regex::RegexMatcher::new("Hello")?;
        let matches = engine.search(&temp_path, matcher, 0, 0, false).await?;

        assert_eq!(matches.len(), 2);

        // First match: "Hello world"
        assert_eq!(matches[0].line_number, 1);
        assert!(matches[0].line_text.contains("Hello world"));
        assert_eq!(matches[0].metadata.as_ref().unwrap().get("line"), Some(&MetaValue::Int(1)));

        // Second match: "Hello again"
        assert_eq!(matches[1].line_number, 3);
        assert!(matches[1].line_text.contains("Hello again"));
        assert_eq!(matches[1].metadata.as_ref().unwrap().get("line"), Some(&MetaValue::Int(3)));

        // Cleanup
        std::fs::remove_file(&temp_path)?;

        Ok(())
    }

    #[tokio::test]
    async fn test_engine_search_no_matches() -> Result<()> {
        let adapters: Vec<Arc<dyn Adapter>> = vec![Arc::new(PlainTextAdapter::new())];
        let engine = RgaEngine::new(adapters);

        let mut temp_file = NamedTempFile::new()?;
        temp_file.write_all(b"Line 1\nLine 2\nLine 3")?;
        temp_file.flush()?;

        let temp_path = temp_file.path().with_extension("txt");
        std::fs::copy(temp_file.path(), &temp_path)?;

        // Search for pattern that doesn't exist
        let matcher = grep_regex::RegexMatcher::new("NOTFOUND")?;
        let matches = engine.search(&temp_path, matcher, 0, 0, false).await?;

        assert_eq!(matches.len(), 0);

        std::fs::remove_file(&temp_path)?;

        Ok(())
    }

    #[tokio::test]
    async fn test_engine_search_file_not_found() {
        let adapters: Vec<Arc<dyn Adapter>> = vec![Arc::new(PlainTextAdapter::new())];
        let engine = RgaEngine::new(adapters);

        let non_existent = Path::new("/tmp/this_file_does_not_exist_12345.txt");
        let matcher = grep_regex::RegexMatcher::new("test").unwrap();

        let result = engine.search(non_existent, matcher, 0, 0, false).await;
        assert!(result.is_err(), "Should fail for non-existent file");
    }

    #[tokio::test]
    async fn test_engine_search_no_adapter() {
        let adapters: Vec<Arc<dyn Adapter>> = vec![Arc::new(PlainTextAdapter::new())];
        let engine = RgaEngine::new(adapters);

        let unsupported = Path::new("/tmp/test.xyz");
        let matcher = grep_regex::RegexMatcher::new("test").unwrap();

        let result = engine.search(unsupported, matcher, 0, 0, false).await;
        assert!(result.is_err(), "Should fail when no adapter can handle file");
    }

    #[tokio::test]
    async fn test_engine_search_empty_file() -> Result<()> {
        let adapters: Vec<Arc<dyn Adapter>> = vec![Arc::new(PlainTextAdapter::new())];
        let engine = RgaEngine::new(adapters);

        let mut temp_file = NamedTempFile::new()?;
        temp_file.write_all(b"")?;
        temp_file.flush()?;

        let temp_path = temp_file.path().with_extension("txt");
        std::fs::copy(temp_file.path(), &temp_path)?;

        let matcher = grep_regex::RegexMatcher::new("test")?;
        let matches = engine.search(&temp_path, matcher, 0, 0, false).await?;

        assert_eq!(matches.len(), 0, "Empty file should have no matches");

        std::fs::remove_file(&temp_path)?;
        Ok(())
    }

    #[tokio::test]
    async fn test_engine_search_unicode() -> Result<()> {
        let adapters: Vec<Arc<dyn Adapter>> = vec![Arc::new(PlainTextAdapter::new())];
        let engine = RgaEngine::new(adapters);

        let mut temp_file = NamedTempFile::new()?;
        temp_file.write_all("Hello 世界\nFoo ÄÖÜ\nTest 日本語".as_bytes())?;
        temp_file.flush()?;

        let temp_path = temp_file.path().with_extension("txt");
        std::fs::copy(temp_file.path(), &temp_path)?;

        // Search for Unicode characters
        let matcher = grep_regex::RegexMatcher::new("世界")?;
        let matches = engine.search(&temp_path, matcher, 0, 0, false).await?;

        assert_eq!(matches.len(), 1, "Should find Unicode match");
        assert!(matches[0].line_text.contains("世界"));

        std::fs::remove_file(&temp_path)?;
        Ok(())
    }

    #[tokio::test]
    async fn test_engine_search_case_insensitive() -> Result<()> {
        let adapters: Vec<Arc<dyn Adapter>> = vec![Arc::new(PlainTextAdapter::new())];
        let engine = RgaEngine::new(adapters);

        let mut temp_file = NamedTempFile::new()?;
        temp_file.write_all(b"Hello World\nhello world\nHELLO WORLD")?;
        temp_file.flush()?;

        let temp_path = temp_file.path().with_extension("txt");
        std::fs::copy(temp_file.path(), &temp_path)?;

        // Case-insensitive search
        let matcher = grep_regex::RegexMatcherBuilder::new()
            .case_insensitive(true)
            .build("hello")?;
        let matches = engine.search(&temp_path, matcher, 0, 0, false).await?;

        assert_eq!(matches.len(), 3, "Should find all case variations");

        std::fs::remove_file(&temp_path)?;
        Ok(())
    }

    #[tokio::test]
    async fn test_engine_search_regex_pattern() -> Result<()> {
        let adapters: Vec<Arc<dyn Adapter>> = vec![Arc::new(PlainTextAdapter::new())];
        let engine = RgaEngine::new(adapters);

        let mut temp_file = NamedTempFile::new()?;
        temp_file.write_all(b"test123\ntest456\nabc789")?;
        temp_file.flush()?;

        let temp_path = temp_file.path().with_extension("txt");
        std::fs::copy(temp_file.path(), &temp_path)?;

        // Regex pattern to match "test" followed by digits
        let matcher = grep_regex::RegexMatcher::new(r"test\d+")?;
        let matches = engine.search(&temp_path, matcher, 0, 0, false).await?;

        assert_eq!(matches.len(), 2, "Should match regex pattern");
        assert!(matches[0].line_text.contains("test123"));
        assert!(matches[1].line_text.contains("test456"));

        std::fs::remove_file(&temp_path)?;
        Ok(())
    }

    #[test]
    fn test_engine_multiple_adapters_priority() {
        use crate::adapters::pdf::PdfAdapter;

        // PlainText adapter first (higher priority)
        let adapters: Vec<Arc<dyn Adapter>> = vec![
            Arc::new(PlainTextAdapter::new()),
            Arc::new(PdfAdapter::new()),
        ];
        let engine = RgaEngine::new(adapters);

        // .txt should use PlainText adapter
        let txt_adapter = engine.select_adapter(Path::new("test.txt"));
        assert!(txt_adapter.is_some());
        assert_eq!(txt_adapter.unwrap().name(), "plaintext");

        // .pdf should use PDF adapter
        let pdf_adapter = engine.select_adapter(Path::new("test.pdf"));
        assert!(pdf_adapter.is_some());
        assert_eq!(pdf_adapter.unwrap().name(), "pdf");
    }

    #[tokio::test]
    async fn test_engine_search_metadata_propagation() -> Result<()> {
        let adapters: Vec<Arc<dyn Adapter>> = vec![Arc::new(PlainTextAdapter::new())];
        let engine = RgaEngine::new(adapters);

        let mut temp_file = NamedTempFile::new()?;
        temp_file.write_all(b"Line 1\nLine 2 match\nLine 3\nLine 4 match")?;
        temp_file.flush()?;

        let temp_path = temp_file.path().with_extension("txt");
        std::fs::copy(temp_file.path(), &temp_path)?;

        let matcher = grep_regex::RegexMatcher::new("match")?;
        let matches = engine.search(&temp_path, matcher, 0, 0, false).await?;

        assert_eq!(matches.len(), 2);

        // Verify metadata is correctly propagated
        for m in &matches {
            assert!(m.metadata.is_some(), "Match should have metadata");
            let meta = m.metadata.as_ref().unwrap();
            assert!(meta.get("line").is_some(), "Should have line metadata");
        }

        // Verify line numbers match metadata
        assert_eq!(
            matches[0].line_number,
            matches[0]
                .metadata
                .as_ref()
                .unwrap()
                .get("line")
                .and_then(|v| if let MetaValue::Int(i) = v {
                    Some(*i as u64)
                } else {
                    None
                })
                .unwrap()
        );

        std::fs::remove_file(&temp_path)?;
        Ok(())
    }

    #[test]
    fn test_engine_no_adapters() {
        // Engine with no adapters
        let adapters: Vec<Arc<dyn Adapter>> = vec![];
        let engine = RgaEngine::new(adapters);

        // Should not find any adapter
        assert!(engine.select_adapter(Path::new("test.txt")).is_none());
        assert!(engine.select_adapter(Path::new("test.pdf")).is_none());
    }
}
