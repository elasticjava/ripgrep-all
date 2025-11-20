//! PDF adapter using pdf-extract crate.
//!
//! Extracts text from PDF files and adds page number metadata for each page.

use crate::extraction::{Adapter, ExtractionOutput};
use anyhow::{Context, Result};
use grep_metadata::{MatchMetadata, MetaRegion, MetaValue, VecMetaProvider};
use pdf_extract::extract_text_from_mem;
use std::panic;
use std::path::Path;
use tokio::io::{AsyncRead, AsyncReadExt};

/// PDF adapter that extracts text and adds page metadata.
pub struct PdfAdapter;

impl PdfAdapter {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait::async_trait]
impl Adapter for PdfAdapter {
    fn name(&self) -> &str {
        "pdf"
    }

    fn can_handle(&self, path: &Path) -> bool {
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("pdf"))
            .unwrap_or(false)
    }

    async fn extract(&self, mut reader: Box<dyn AsyncRead + Send + Unpin>) -> Result<ExtractionOutput> {
        // Read entire PDF into memory
        let mut pdf_data = Vec::new();
        reader
            .read_to_end(&mut pdf_data)
            .await
            .context("Failed to read PDF data")?;

        // Extract text (pdf-extract provides all text, not page-by-page)
        // Use catch_unwind to handle panics from pdf-extract library
        let full_text = panic::catch_unwind(|| extract_text_from_mem(&pdf_data))
            .map_err(|e| {
                // Extract panic message if available
                let panic_msg = if let Some(s) = e.downcast_ref::<&str>() {
                    s.to_string()
                } else if let Some(s) = e.downcast_ref::<String>() {
                    s.clone()
                } else {
                    "Unknown panic".to_string()
                };
                anyhow::anyhow!("PDF extraction panicked: {}. This PDF may use unsupported features. Try using a different PDF reader or converter.", panic_msg)
            })?
            .context("Failed to extract text from PDF")?;

        // For now, create a single region for the entire document
        // TODO: Future enhancement - parse page breaks from PDF structure
        let mut text_bytes = full_text.into_bytes();
        let total_len = text_bytes.len() as u64;

        // Split by form feed characters (if present) to detect pages
        let regions = if text_bytes.contains(&0x0C) {
            // PDF contains page breaks
            let mut regions = Vec::new();
            let mut page_num: i64 = 1;
            let mut current_page_start = 0;

            for (i, &byte) in text_bytes.iter().enumerate() {
                if byte == 0x0C {
                    // Form feed - end of page
                    let page_end = i as u64;

                    if page_end > current_page_start {
                        let mut meta = MatchMetadata::new();
                        meta.insert("page", MetaValue::Int(page_num));

                        regions.push(MetaRegion::new(current_page_start, page_end, meta));
                    }

                    page_num += 1;
                    current_page_start = page_end + 1; // Skip form feed
                }
            }

            // Add final page
            if current_page_start < total_len {
                let mut meta = MatchMetadata::new();
                meta.insert("page", MetaValue::Int(page_num));
                regions.push(MetaRegion::new(current_page_start, total_len, meta));
            }

            // Remove form feed characters
            text_bytes.retain(|&b| b != 0x0C);

            regions
        } else {
            // No page breaks detected, treat as single page
            let mut meta = MatchMetadata::new();
            meta.insert("page", MetaValue::Int(1));
            vec![MetaRegion::new(0, total_len, meta)]
        };

        Ok(ExtractionOutput::new(text_bytes, VecMetaProvider::new(regions)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use grep_metadata::MetadataProvider;
    use std::io::Cursor;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    // Helper: wrap std::io::Cursor to implement AsyncRead
    struct AsyncCursor<T>(Cursor<T>);

    impl<T: AsRef<[u8]> + Unpin> tokio::io::AsyncRead for AsyncCursor<T> {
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

    #[test]
    fn test_pdf_can_handle() {
        let adapter = PdfAdapter::new();

        assert!(adapter.can_handle(Path::new("test.pdf")));
        assert!(adapter.can_handle(Path::new("test.PDF")));
        assert!(!adapter.can_handle(Path::new("test.txt")));
        assert!(!adapter.can_handle(Path::new("test.docx")));
    }

    #[test]
    fn test_pdf_name() {
        let adapter = PdfAdapter::new();
        assert_eq!(adapter.name(), "pdf");
    }

    // Note: Testing actual PDF extraction requires real PDF files
    // For unit tests, we would need to mock the pdf-extract library
    // or provide test fixtures. For now, we verify the API contract.

    #[tokio::test]
    async fn test_pdf_extract_with_empty_data() {
        let adapter = PdfAdapter::new();
        let reader: Box<dyn AsyncRead + Send + Unpin> = Box::new(AsyncCursor(Cursor::new(vec![])));

        let result = adapter.extract(reader).await;

        // Empty data should fail
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_pdf_extract_with_invalid_data() {
        let adapter = PdfAdapter::new();
        let reader: Box<dyn AsyncRead + Send + Unpin> = Box::new(AsyncCursor(Cursor::new(b"Not a PDF")));

        let result = adapter.extract(reader).await;

        // Invalid PDF should fail
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_pdf_extract_real_pdf() {
        // Test with actual PDF file
        let adapter = PdfAdapter::new();
        let pdf_path = Path::new("exampledir/short.pdf");

        if !pdf_path.exists() {
            // Skip if test file doesn't exist
            return;
        }

        let file = tokio::fs::File::open(pdf_path).await.unwrap();
        let reader: Box<dyn AsyncRead + Send + Unpin> = Box::new(file);

        let result = adapter.extract(reader).await;
        assert!(result.is_ok(), "Should extract real PDF successfully");

        let output = result.unwrap();
        let text = String::from_utf8_lossy(&output.text);

        // Verify extracted text contains expected content
        assert!(text.contains("hello world"), "Should extract 'hello world'");
        assert!(text.contains("test"), "Should extract 'test'");

        // Verify metadata regions exist
        let meta_at_start = output.metadata.metadata_for_offset(0);
        assert!(meta_at_start.is_some(), "Should have metadata at start");

        // Verify page metadata
        if let Some(meta) = meta_at_start {
            assert!(meta.get("page").is_some(), "Should have page metadata");
        }
    }

    #[tokio::test]
    async fn test_pdf_single_page_no_form_feeds() {
        // Test PDF extraction when there are no form feed characters
        let adapter = PdfAdapter::new();

        // Create a simple test: extract text without form feeds
        // This tests the single-page code path
        let pdf_path = Path::new("exampledir/short.pdf");

        if !pdf_path.exists() {
            return;
        }

        let file = tokio::fs::File::open(pdf_path).await.unwrap();
        let reader: Box<dyn AsyncRead + Send + Unpin> = Box::new(file);

        let result = adapter.extract(reader).await;
        assert!(result.is_ok());

        let output = result.unwrap();

        // Check that all content is in page 1
        let meta_at_start = output.metadata.metadata_for_offset(0).unwrap();
        let meta_at_end = output
            .metadata
            .metadata_for_offset(output.text.len() as u64 - 1)
            .unwrap();

        assert_eq!(
            meta_at_start.get("page"),
            meta_at_end.get("page"),
            "Should all be on same page"
        );
    }

    #[test]
    fn test_pdf_can_handle_no_extension() {
        let adapter = PdfAdapter::new();
        assert!(
            !adapter.can_handle(Path::new("README")),
            "Should not handle files without extension"
        );
    }

    #[test]
    fn test_pdf_can_handle_wrong_case() {
        let adapter = PdfAdapter::new();
        // Case-insensitive check
        assert!(adapter.can_handle(Path::new("test.PdF")));
        assert!(adapter.can_handle(Path::new("test.pDf")));
    }

    #[tokio::test]
    async fn test_pdf_extract_with_unicode() {
        // This test verifies that Unicode in PDFs is handled correctly
        let pdf_path = Path::new("exampledir/short.pdf");

        if !pdf_path.exists() {
            return;
        }

        let adapter = PdfAdapter::new();
        let file = tokio::fs::File::open(pdf_path).await.unwrap();
        let reader: Box<dyn AsyncRead + Send + Unpin> = Box::new(file);

        let result = adapter.extract(reader).await;
        assert!(result.is_ok());

        let output = result.unwrap();
        // Verify that the text is valid UTF-8
        assert!(
            String::from_utf8(output.text.clone()).is_ok(),
            "Extracted text should be valid UTF-8"
        );
    }

    #[tokio::test]
    async fn test_pdf_metadata_provider_coverage() {
        // Test that metadata is available throughout the document
        let pdf_path = Path::new("exampledir/short.pdf");

        if !pdf_path.exists() {
            return;
        }

        let adapter = PdfAdapter::new();
        let file = tokio::fs::File::open(pdf_path).await.unwrap();
        let reader: Box<dyn AsyncRead + Send + Unpin> = Box::new(file);

        let result = adapter.extract(reader).await.unwrap();

        // Test metadata at various offsets
        for offset in [0, 10, 50, 100] {
            if offset < result.text.len() as u64 {
                let meta = result.metadata.metadata_for_offset(offset);
                assert!(
                    meta.is_some(),
                    "Should have metadata at offset {}",
                    offset
                );
            }
        }
    }
}
