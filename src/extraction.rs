//! Modern extraction API for ripgrep-all adapters.
//!
//! This module provides a clean interface for adapters to produce structured
//! metadata alongside extracted text, replacing the old "Page X:" prefix approach.

use anyhow::Result;
use grep_metadata::VecMetaProvider;
use std::path::Path;

#[cfg(test)]
use grep_metadata::{MatchMetadata, MetaRegion, MetaValue, MetadataProvider};

#[cfg(test)]
mod test_helpers {
    use std::io::Cursor;
    use std::pin::Pin;
    use std::task::{Context, Poll};
    use tokio::io::AsyncRead;

    // Helper: wrap std::io::Cursor to implement AsyncRead
    pub(super) struct AsyncCursor<T>(pub Cursor<T>);

    impl<T: AsRef<[u8]> + Unpin> AsyncRead for AsyncCursor<T> {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            let amt = std::io::Read::read(&mut self.0, buf.initialize_unfilled())?;
            buf.advance(amt);
            Poll::Ready(Ok(()))
        }
    }
}

/// Output from an adapter extraction.
///
/// Contains the extracted text and associated metadata regions.
#[derive(Debug, Clone)]
pub struct ExtractionOutput {
    /// UTF-8 encoded extracted text
    pub text: Vec<u8>,

    /// Metadata regions (byte ranges with key-value metadata)
    pub metadata: VecMetaProvider,
}

impl ExtractionOutput {
    /// Create a new extraction output.
    pub fn new(text: Vec<u8>, metadata: VecMetaProvider) -> Self {
        Self { text, metadata }
    }

    /// Create extraction output without metadata.
    pub fn without_metadata(text: Vec<u8>) -> Self {
        Self {
            text,
            metadata: VecMetaProvider::new(vec![]),
        }
    }

    /// Get the text as a string slice (if valid UTF-8).
    pub fn text_str(&self) -> Option<&str> {
        std::str::from_utf8(&self.text).ok()
    }

    /// Get the number of metadata regions.
    pub fn region_count(&self) -> usize {
        self.metadata.region_count()
    }
}

use tokio::io::AsyncRead;

/// Modern adapter trait for file format extraction with structured metadata.
///
/// This is the **preferred API** for implementing new adapters. It replaces the deprecated
/// `FileAdapter` trait which used inefficient line-prefix metadata encoding.
///
/// # Design Philosophy
///
/// The `Adapter` trait is designed around three principles:
///
/// 1. **Structured metadata**: Metadata is represented as typed key-value pairs
///    (`MetaValue::Int`, `MetaValue::Str`) associated with byte ranges, not embedded
///    in text output. This enables efficient JSON serialization and hyperlink generation.
///
/// 2. **Zero-copy integration**: Metadata regions use byte offsets that align with
///    ripgrep's search results, eliminating the need for post-processing or reparsing.
///
/// 3. **Extensibility**: Adding new metadata types (e.g., timestamps, coordinates,
///    confidence scores) requires no changes to the output format or parsing logic.
///
/// # Metadata Capabilities
///
/// Metadata extracted by adapters enables powerful features:
///
/// ## JSON Output
///
/// Each search match includes associated metadata:
///
/// ```json
/// {
///   "path": "document.pdf",
///   "line": 42,
///   "match": "search term",
///   "metadata": {
///     "page": 3,
///     "confidence": 0.95
///   }
/// }
/// ```
///
/// ## OSC-8 Hyperlinks
///
/// Metadata can be used in hyperlink templates for clickable terminal output:
///
/// ```bash
/// rga --hyperlink-format='file://{path}#page={meta:page}:~:text={matchtext}' \
///     --color=always "search term" document.pdf
/// ```
///
/// This generates OSC-8 escape sequences that terminals can render as clickable links
/// to specific pages with text highlighting (Chrome Text Fragments).
///
/// ## Filtering and Aggregation
///
/// Metadata enables rich querying (future):
///
/// ```bash
/// rga --meta-filter='page >= 10 && page <= 20' "term" document.pdf
/// rga --group-by='meta:page' --count "term" *.pdf
/// ```
///
/// # Implementation Guide
///
/// See `src/adapters/pdf.rs` for a complete reference implementation. Key steps:
///
/// 1. Extract text content as `Vec<u8>` (UTF-8)
/// 2. Identify logical regions (pages, sections, emails, etc.)
/// 3. Create `MetaRegion` for each region with byte offsets
/// 4. Attach typed metadata (page numbers, timestamps, etc.)
/// 5. Return `ExtractionOutput` with text and metadata
///
/// # Example
///
/// ```rust,ignore
/// use grep_metadata::{MatchMetadata, MetaRegion, MetaValue, VecMetaProvider};
/// use crate::extraction::{Adapter, ExtractionOutput};
///
/// struct MyAdapter;
///
/// #[async_trait::async_trait]
/// impl Adapter for MyAdapter {
///     fn name(&self) -> &str { "my_format" }
///
///     fn can_handle(&self, path: &Path) -> bool {
///         path.extension().map_or(false, |e| e == "myext")
///     }
///
///     async fn extract(&self, mut reader: Box<dyn AsyncRead + Send + Unpin>)
///         -> Result<ExtractionOutput>
///     {
///         // 1. Extract text
///         let mut text = Vec::new();
///         reader.read_to_end(&mut text).await?;
///
///         // 2. Create metadata (example: mark first 100 bytes as "section 1")
///         let mut meta = MatchMetadata::new();
///         meta.insert("section", MetaValue::Int(1));
///         let region = MetaRegion::new(0, 100, meta);
///
///         // 3. Return structured output
///         Ok(ExtractionOutput::new(text, VecMetaProvider::new(vec![region])))
///     }
/// }
/// ```
///
/// # Performance Characteristics
///
/// - **No parsing overhead**: Metadata is created once during extraction, not parsed
///   from text prefixes on every match.
/// - **Efficient lookup**: `VecMetaProvider` uses binary search for O(log n) metadata
///   lookup by byte offset.
/// - **Memory efficient**: Metadata regions share immutable metadata maps when possible.
///
/// # Migration from FileAdapter
///
/// See the deprecation notice on `FileAdapter` trait in `src/adapters.rs` for a
/// detailed migration guide.
#[async_trait::async_trait]
pub trait Adapter: Send + Sync {
    /// Get adapter name (lowercase, alphanumeric, used for logging and selection).
    fn name(&self) -> &str;

    /// Check if this adapter can handle the given file path.
    ///
    /// Typically checks file extension or MIME type. This is called during
    /// adapter selection to find the appropriate handler for each file.
    fn can_handle(&self, path: &Path) -> bool;

    /// Extract text and metadata from the input stream.
    ///
    /// # Returns
    ///
    /// - `Ok(ExtractionOutput)` with extracted text and metadata regions
    /// - `Err` if extraction fails (corrupt file, unsupported format, etc.)
    ///
    /// # Metadata Guidelines
    ///
    /// - Use byte offsets that align with the returned text
    /// - Prefer typed metadata (`MetaValue::Int`, `MetaValue::Str`) over strings
    /// - Use lowercase, underscore-separated keys (`page`, `timestamp`, `author`)
    /// - Include only metadata useful for searching or navigation
    async fn extract(&self, reader: Box<dyn AsyncRead + Send + Unpin>) -> Result<ExtractionOutput>;
}

#[cfg(test)]
mod tests {
    use super::*;

    // ========================================================================
    // TDD Tests: ExtractionOutput
    // ========================================================================

    #[test]
    fn test_extraction_output_without_metadata() {
        let text = b"Hello World".to_vec();
        let output = ExtractionOutput::without_metadata(text.clone());

        assert_eq!(output.text, text);
        assert_eq!(output.region_count(), 0);
        assert_eq!(output.text_str(), Some("Hello World"));
    }

    #[test]
    fn test_extraction_output_with_metadata() {
        let text = b"Page 1 content\nPage 2 content".to_vec();
        let text_len = text.len(); // 29 bytes

        // Create metadata for two pages
        let mut page1_meta = MatchMetadata::new();
        page1_meta.insert("page", MetaValue::Int(1));

        let mut page2_meta = MatchMetadata::new();
        page2_meta.insert("page", MetaValue::Int(2));

        let regions = vec![
            MetaRegion::new(0, 15, page1_meta),
            MetaRegion::new(15, text_len as u64, page2_meta),
        ];

        let provider = VecMetaProvider::new(regions);
        let output = ExtractionOutput::new(text, provider);

        assert_eq!(output.region_count(), 2);
        assert_eq!(output.text.len(), 29);
    }

    #[test]
    fn test_extraction_output_metadata_lookup() {
        let text = b"AAABBBCCC".to_vec();

        let mut meta_a = MatchMetadata::new();
        meta_a.insert("section", MetaValue::Str("A".into()));

        let mut meta_b = MatchMetadata::new();
        meta_b.insert("section", MetaValue::Str("B".into()));

        let mut meta_c = MatchMetadata::new();
        meta_c.insert("section", MetaValue::Str("C".into()));

        let regions = vec![
            MetaRegion::new(0, 3, meta_a),
            MetaRegion::new(3, 6, meta_b),
            MetaRegion::new(6, 9, meta_c),
        ];

        let provider = VecMetaProvider::new(regions);
        let output = ExtractionOutput::new(text, provider);

        // Check metadata lookup works
        let meta_at_0 = output.metadata.metadata_for_offset(0);
        assert!(meta_at_0.is_some());
        assert_eq!(
            meta_at_0.unwrap().get("section"),
            Some(&MetaValue::Str("A".into()))
        );

        let meta_at_4 = output.metadata.metadata_for_offset(4);
        assert!(meta_at_4.is_some());
        assert_eq!(
            meta_at_4.unwrap().get("section"),
            Some(&MetaValue::Str("B".into()))
        );
    }

    #[test]
    fn test_extraction_output_invalid_utf8() {
        let invalid_utf8 = vec![0xFF, 0xFE, 0xFD];
        let output = ExtractionOutput::without_metadata(invalid_utf8);

        assert!(output.text_str().is_none());
        assert_eq!(output.text.len(), 3);
    }

    // ========================================================================
    // TDD Tests: Mock Adapter
    // ========================================================================

    struct MockAdapter {
        name: String,
        extension: String,
    }

    #[async_trait::async_trait]
    impl Adapter for MockAdapter {
        fn name(&self) -> &str {
            &self.name
        }

        fn can_handle(&self, path: &Path) -> bool {
            path.extension()
                .and_then(|e| e.to_str())
                .map(|e| e == self.extension)
                .unwrap_or(false)
        }

        async fn extract(&self, mut reader: Box<dyn AsyncRead + Send + Unpin>) -> Result<ExtractionOutput> {
            use tokio::io::AsyncReadExt;

            let mut text = Vec::new();
            reader.read_to_end(&mut text).await?;

            // Simple mock: add metadata for every 10 bytes
            let mut regions = Vec::new();
            let mut offset = 0;
            let mut chunk_num = 1;

            while offset < text.len() as u64 {
                let end = std::cmp::min(offset + 10, text.len() as u64);
                let mut meta = MatchMetadata::new();
                meta.insert("chunk", MetaValue::Int(chunk_num));

                regions.push(MetaRegion::new(offset, end, meta));
                offset = end;
                chunk_num += 1;
            }

            Ok(ExtractionOutput::new(text, VecMetaProvider::new(regions)))
        }
    }

    #[test]
    fn test_mock_adapter_can_handle() {
        let adapter = MockAdapter {
            name: "mock".to_string(),
            extension: "txt".to_string(),
        };

        assert!(adapter.can_handle(Path::new("test.txt")));
        assert!(!adapter.can_handle(Path::new("test.pdf")));
        assert!(!adapter.can_handle(Path::new("no_extension")));
    }

    #[tokio::test]
    async fn test_mock_adapter_extract() {
        use test_helpers::AsyncCursor;
        use std::io::Cursor;

        let adapter = MockAdapter {
            name: "mock".to_string(),
            extension: "txt".to_string(),
        };

        let data = b"1234567890ABCDEFGHIJ".to_vec();
        let reader: Box<dyn AsyncRead + Send + Unpin> = Box::new(AsyncCursor(Cursor::new(data.clone())));

        let output = adapter.extract(reader).await.unwrap();

        assert_eq!(output.text, data);
        assert_eq!(output.region_count(), 2); // 10 + 10 bytes = 2 chunks

        // Verify first chunk metadata
        let meta0 = output.metadata.metadata_for_offset(0);
        assert!(meta0.is_some());
        assert_eq!(meta0.unwrap().get("chunk"), Some(&MetaValue::Int(1)));

        // Verify second chunk metadata
        let meta10 = output.metadata.metadata_for_offset(10);
        assert!(meta10.is_some());
        assert_eq!(meta10.unwrap().get("chunk"), Some(&MetaValue::Int(2)));
    }
}
