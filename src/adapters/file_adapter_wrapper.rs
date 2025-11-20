//! Wrapper to convert old FileAdapter trait to new Adapter trait.
//!
//! This allows using existing FileAdapter implementations (like decompress, mbox, etc.)
//! with the new async extraction API.
//!
//! **Limitation**: Only supports FileAdapters that output a single file.
//! Archive adapters (ZIP, TAR) that output multiple files are not supported.

use crate::adapted_iter::AdaptedFilesIterBox;
use crate::adapters::{AdaptInfo, FileAdapter};
use crate::extraction::{Adapter, ExtractionOutput};
use crate::matching::FileMatcher;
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
        // TODO: This is memory-intensive. Consider streaming approach.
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
            postprocess: false,
            config: crate::config::RgaConfig::default(),
        };

        // Call FileAdapter.adapt()
        let mut stream: AdaptedFilesIterBox = self
            .file_adapter
            .adapt(adapt_info, &self.detection_reason)
            .await
            .context("FileAdapter.adapt() failed")?;

        // Take the first (and hopefully only) file from the stream
        let first_file = stream
            .next()
            .await
            .ok_or_else(|| anyhow::anyhow!("FileAdapter produced no output"))??;

        // Read the extracted content
        let mut extracted_content = Vec::new();
        let mut reader = first_file.inp;

        tokio::io::copy(&mut reader, &mut extracted_content)
            .await
            .context("Failed to read extracted content")?;

        // Convert to string
        let text = String::from_utf8_lossy(&extracted_content).to_string();

        // Create metadata with adapter-specific information
        // Parse the line_prefix from first_file to extract metadata like page numbers, archive paths, etc.
        let mut regions = Vec::new();

        // Parse adapter-specific metadata from line_prefix
        // Format: "[adapter_info]" - e.g., "[page=1]", "[archive:path/to/file.txt]"
        // Generic approach: Accept any key-value pairs from adapters
        // Use Box::leak to convert owned strings to 'static lifetime for MatchMetadata keys
        use std::collections::HashMap;

        let mut parsed_meta: HashMap<&'static str, grep_metadata::MetaValue> = HashMap::new();

        if !first_file.line_prefix.is_empty() {
            let prefix = first_file.line_prefix.clone();
            // Parse metadata from line_prefix
            // Example: "[page=1,chapter=Introduction]" or "[archive:file.txt]"
            let meta_str = prefix.trim_start_matches('[').trim_end_matches(']');

            if meta_str != prefix.as_str() {
                // Successfully stripped brackets, parse the content
                for pair in meta_str.split(',') {
                    if let Some((key, value)) = pair.split_once('=') {
                        // Generic approach: leak the key string to get 'static lifetime
                        // This is acceptable for metadata keys (small, infrequent allocations)
                        let key_static: &'static str = Box::leak(key.trim().to_string().into_boxed_str());

                        // Try to parse as integer first, otherwise as string
                        if let Ok(int_val) = value.parse::<i64>() {
                            parsed_meta.insert(key_static, grep_metadata::MetaValue::Int(int_val));
                        } else {
                            parsed_meta.insert(key_static, grep_metadata::MetaValue::Str(value.trim().to_string().into()));
                        }
                    } else if pair.starts_with("archive:") {
                        // Archive path format: "archive:path/to/file"
                        let archive_path = pair.trim_start_matches("archive:").to_string();
                        let key_static: &'static str = Box::leak("archive_file".to_string().into_boxed_str());
                        parsed_meta.insert(key_static, grep_metadata::MetaValue::Str(archive_path.into()));
                    }
                }
            }
        }

        // Add line-level metadata similar to PlainTextAdapter
        // This ensures we have at least basic line numbers
        let mut current_offset = 0u64;
        for (line_num, line) in text.lines().enumerate() {
            let line_len = line.len() as u64 + 1; // +1 for newline
            let mut line_meta = grep_metadata::MatchMetadata::new();
            line_meta.insert("line", grep_metadata::MetaValue::Int((line_num + 1) as i64));

            // Inherit adapter metadata for each line
            for (key, value) in &parsed_meta {
                line_meta.insert(*key, value.clone());
            }

            let region = grep_metadata::MetaRegion::new(current_offset, line_len, line_meta);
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
