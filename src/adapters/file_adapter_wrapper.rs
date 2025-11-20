//! Wrapper to convert old FileAdapter trait to new Adapter trait.
//!
//! This allows using existing FileAdapter implementations (like decompress, mbox, etc.)
//! with the new async extraction API.
//!
//! **Multi-file support**: Handles FileAdapters that output multiple files (ZIP, TAR, Mbox).
//! Uses the existing loop_adapt logic from preproc.rs to handle recursive extraction.

use crate::adapted_iter::AdaptedFilesIterBox;
use crate::adapters::{AdaptInfo, FileAdapter};
use crate::extraction::{Adapter, ExtractionOutput};
use crate::matching::FileMatcher;
use crate::preproc::loop_adapt;
use crate::recurse::concat_read_streams;
use anyhow::{Context, Result};
use grep_metadata::VecMetaProvider;
use std::path::Path;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio_stream::StreamExt;

/// Wrapper that converts FileAdapter to Adapter.
///
/// This wrapper allows old FileAdapter implementations to work with the new
/// extraction API. It only supports adapters that output a single file.
pub struct FileAdapterWrapper {
    file_adapter: Arc<dyn FileAdapter>,
    /// Temporary: Use FastFileMatcher as detection reason
    /// TODO: Make this configurable based on actual detection
    detection_reason: FileMatcher,
}

impl FileAdapterWrapper {
    pub fn new(file_adapter: Arc<dyn FileAdapter>) -> Self {
        // For now, we use a dummy FastFileMatcher with empty extension
        // In a complete implementation, this should come from actual file detection
        let detection_reason = FileMatcher::Fast(crate::matching::FastFileMatcher::FileExtension(String::new()));

        Self {
            file_adapter,
            detection_reason,
        }
    }

    /// Get the wrapped FileAdapter name
    pub fn adapter_name(&self) -> &str {
        &self.file_adapter.metadata().name
    }
}

#[async_trait::async_trait]
impl Adapter for FileAdapterWrapper {
    fn name(&self) -> &str {
        &self.file_adapter.metadata().name
    }

    fn can_handle(&self, path: &Path) -> bool {
        // Check if any of the FileAdapter's fast matchers match this path
        let matchers = &self.file_adapter.metadata().fast_matchers;

        // Simple file extension matching
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            for matcher in matchers {
                if let crate::matching::FastFileMatcher::FileExtension(pattern) = matcher {
                    if ext.eq_ignore_ascii_case(pattern) {
                        return true;
                    }
                }
            }
        }
        false
    }

    async fn extract(
        &self,
        mut reader: Box<dyn AsyncRead + Send + Unpin>,
    ) -> Result<ExtractionOutput> {
        // Read the entire input into memory
        let mut buffer = Vec::new();
        reader
            .read_to_end(&mut buffer)
            .await
            .context("Failed to read input stream")?;

        // Create a temporary file for FileAdapter
        // FileAdapter expects file paths, so we need to write to disk
        let temp_file = tempfile::NamedTempFile::new()
            .context("Failed to create temporary file")?;
        let temp_path = temp_file.path().to_path_buf();

        tokio::fs::write(&temp_path, &buffer)
            .await
            .context("Failed to write to temporary file")?;

        // Create AdaptInfo for the FileAdapter
        let file = tokio::fs::File::open(&temp_path)
            .await
            .context("Failed to open temporary file")?;

        let adapt_info = AdaptInfo {
            filepath_hint: temp_path.clone(),
            is_real_file: true,
            archive_recursion_depth: 0,
            inp: Box::pin(file),
            line_prefix: String::new(),
            postprocess: true, // Enable postprocessing for proper formatting
            config: crate::config::RgaConfig::default(),
        };

        // Use loop_adapt for full recursive extraction
        // This handles:
        // - Multiple files in archives (ZIP, TAR, Mbox)
        // - Recursive extraction (ZIP containing PDF, TAR containing ZIP, etc.)
        // - Proper adapter selection for each file
        let adapted_stream = loop_adapt(
            self.file_adapter.as_ref(),
            self.detection_reason.clone(),
            adapt_info,
        )
        .await
        .context("loop_adapt failed")?;

        // Concatenate all extracted streams into one
        // This merges all files from the archive into a single stream
        let mut concatenated = concat_read_streams(adapted_stream);

        // Read all extracted content
        let mut extracted_content = Vec::new();
        concatenated
            .read_to_end(&mut extracted_content)
            .await
            .context("Failed to read concatenated streams")?;

        // Convert to string
        let text = String::from_utf8_lossy(&extracted_content).to_string();

        // Parse metadata from line prefixes in the output
        // The old FileAdapter prefixes lines with contextual information like:
        // "archive.zip: inner.pdf: Page 1: actual content"
        // We need to extract ALL metadata from this prefix hierarchy
        let mut regions = Vec::new();
        let mut current_offset = 0u64;

        for (line_num, line) in text.lines().enumerate() {
            let line_len = line.len() as u64 + 1; // +1 for newline
            let mut line_meta = grep_metadata::MatchMetadata::new();
            line_meta.insert("line", grep_metadata::MetaValue::Int((line_num + 1) as i64));

            // Parse ALL colon-separated prefix parts
            // Format examples:
            // - "archive.zip: inner.pdf: Page 1: content" → archive_file, page
            // - "test.tar: file.txt: content" → archive_file
            // - "Page 5: content" → page
            let parts: Vec<&str> = line.split(':').collect();

            // First part is typically the archive file path
            if parts.len() > 1 && !parts[0].is_empty() {
                let archive_file_key: &'static str = Box::leak("archive_file".to_string().into_boxed_str());
                line_meta.insert(
                    archive_file_key,
                    grep_metadata::MetaValue::Str(parts[0].trim().to_string().into()),
                );
            }

            // Look for "Page N" patterns in ALL parts (not just first)
            for part in &parts {
                let part_trim = part.trim();
                if let Some(page_str) = part_trim.strip_prefix("Page ") {
                    if let Ok(page_num) = page_str.trim().parse::<i64>() {
                        let page_key: &'static str = Box::leak("page".to_string().into_boxed_str());
                        line_meta.insert(page_key, grep_metadata::MetaValue::Int(page_num));
                        break; // Only take first Page number found
                    }
                }
            }

            let region = grep_metadata::MetaRegion::new(current_offset, current_offset + line_len, line_meta);
            regions.push(region);
            current_offset += line_len;
        }

        let metadata = VecMetaProvider::new(regions);

        // Clean up temp file
        drop(temp_file);

        Ok(ExtractionOutput {
            text: text.into_bytes(),
            metadata,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // TODO: Add tests once we have a simple FileAdapter to test with
    // For now, we can't test without actual FileAdapter implementations
}
