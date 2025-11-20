//! Hyperlink support for terminal output with OSC-8 sequences.
//!
//! This module provides functionality to parse hyperlink format templates
//! and substitute variables like {path}, {page}, {matchtext} from rg output.

use regex::Regex;
use std::collections::HashMap;

/// A parsed hyperlink template with placeholders.
#[derive(Debug, Clone)]
pub struct HyperlinkTemplate {
    parts: Vec<Part>,
}

#[derive(Debug, Clone, PartialEq)]
enum Part {
    Literal(String),
    Placeholder(String),
}

impl HyperlinkTemplate {
    /// Parse a template string like "file://{path}#page={meta:page}".
    ///
    /// Supports placeholders:
    /// - {path} - file path
    /// - {line} - line number
    /// - {matchtext} - matched text (URL-encoded)
    /// - {meta:KEY} - metadata field (e.g., {meta:page})
    pub fn parse(template: &str) -> Result<Self, String> {
        // Match {identifier} or {meta:identifier}
        let re = Regex::new(r"\{([a-zA-Z_][a-zA-Z0-9_]*(?::[a-zA-Z_][a-zA-Z0-9_]*)?)\}").unwrap();
        let mut parts = Vec::new();
        let mut last_end = 0;

        for cap in re.captures_iter(template) {
            let match_obj = cap.get(0).unwrap();
            let match_start = match_obj.start();
            let match_end = match_obj.end();

            // Add literal before placeholder
            if match_start > last_end {
                parts.push(Part::Literal(template[last_end..match_start].to_string()));
            }

            // Add placeholder
            let var_name = cap.get(1).unwrap().as_str().to_string();
            parts.push(Part::Placeholder(var_name));

            last_end = match_end;
        }

        // Add remaining literal
        if last_end < template.len() {
            parts.push(Part::Literal(template[last_end..].to_string()));
        }

        Ok(HyperlinkTemplate { parts })
    }

    /// Substitute variables in the template.
    ///
    /// URL-encodes {matchtext} placeholder automatically.
    pub fn substitute(&self, vars: &HashMap<&str, &str>) -> Result<String, String> {
        let mut result = String::new();

        for part in &self.parts {
            match part {
                Part::Literal(s) => result.push_str(s),
                Part::Placeholder(name) => {
                    let value = vars
                        .get(name.as_str())
                        .ok_or_else(|| format!("Missing variable: {}", name))?;

                    // URL-encode matchtext
                    if name == "matchtext" {
                        result.push_str(&url_encode(value));
                    } else {
                        result.push_str(value);
                    }
                }
            }
        }

        Ok(result)
    }

    /// Substitute variables with metadata support.
    ///
    /// Extracts metadata from grep_metadata and builds a variables HashMap.
    pub fn substitute_with_metadata(
        &self,
        path: &str,
        matchtext: &str,
        line_number: u64,
        metadata: Option<&grep_metadata::MatchMetadata>,
    ) -> Result<String, String> {
        use std::borrow::Cow;

        let line_str = line_number.to_string();
        let mut vars: HashMap<String, Cow<str>> = HashMap::new();

        vars.insert("path".to_string(), Cow::Borrowed(path));
        vars.insert("matchtext".to_string(), Cow::Borrowed(matchtext));
        vars.insert("line".to_string(), Cow::Borrowed(&line_str));

        // Extract metadata fields with "meta:" prefix
        if let Some(meta) = metadata {
            for (key, value) in meta.iter() {
                // Insert both with and without "meta:" prefix for flexibility
                let key_str = key.as_ref().to_string();
                let value_str = value.to_string();

                // With meta: prefix (e.g., "meta:page")
                vars.insert(format!("meta:{}", key_str), Cow::Owned(value_str.clone()));

                // Without prefix for backward compatibility (e.g., "page")
                vars.insert(key_str, Cow::Owned(value_str));
            }
        }

        // Convert to HashMap<&str, &str> for substitute
        let str_vars: HashMap<&str, &str> = vars
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_ref()))
            .collect();

        self.substitute(&str_vars)
    }

    /// Return list of placeholder names found in template.
    pub fn placeholders(&self) -> Vec<&str> {
        self.parts
            .iter()
            .filter_map(|p| match p {
                Part::Placeholder(name) => Some(name.as_str()),
                _ => None,
            })
            .collect()
    }
}

/// Extract page number from "Page X: " prefix in rg output line.
pub fn extract_page_number(line: &str) -> Option<u32> {
    // Match "Page <number>:" (case-sensitive, may have ANSI codes before/after)
    let re = Regex::new(r"Page (\d+):").unwrap();
    re.captures(line)
        .and_then(|cap| cap.get(1))
        .and_then(|m| m.as_str().parse().ok())
}

/// Extract match text from ANSI-highlighted portion of line.
///
/// Looks for text between ANSI color codes (typically bold/red for matches).
pub fn extract_match_text(line: &str) -> Option<String> {
    // Pattern: \x1b[...m TEXT \x1b[0m (or other reset codes)
    // We want the first highlighted text span
    let re = Regex::new(r"\x1b\[[0-9;]*m([^\x1b]+)\x1b\[0m").unwrap();
    re.captures(line)
        .and_then(|cap| cap.get(1))
        .map(|m| m.as_str().trim().to_string())
}

/// Generate OSC-8 hyperlink escape sequence.
///
/// Format: \x1b]8;;URL\x1b\\TEXT\x1b]8;;\x1b\\
pub fn generate_osc8(url: &str, text: &str) -> String {
    format!("\x1b]8;;{}\x1b\\{}\x1b]8;;\x1b\\", url, text)
}

/// URL-encode a string (spaces become %20, etc.)
///
/// Simple implementation for basic URL encoding.
fn url_encode(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '-' | '_' | '.' | '~' => c.to_string(),
            ' ' => "%20".to_string(),
            _ => format!("%{:02X}", c as u32),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_template_parsing_basic() {
        let template = "file://{path}#page={page}";
        let parsed = HyperlinkTemplate::parse(template).unwrap();
        assert_eq!(parsed.placeholders(), vec!["path", "page"]);
    }

    #[test]
    fn test_template_parsing_no_placeholders() {
        let template = "file:///static/path";
        let parsed = HyperlinkTemplate::parse(template).unwrap();
        assert!(parsed.placeholders().is_empty());
    }

    #[test]
    fn test_template_parsing_multiple_same_placeholder() {
        let template = "{path}-{path}";
        let parsed = HyperlinkTemplate::parse(template).unwrap();
        assert_eq!(parsed.placeholders(), vec!["path", "path"]);
    }

    #[test]
    fn test_template_substitution_all_vars() {
        let template =
            HyperlinkTemplate::parse("file://{path}#page={page}:~:text={matchtext}").unwrap();

        let vars = HashMap::from([
            ("path", "/home/user/test.pdf"),
            ("page", "9"),
            ("matchtext", "temperature"),
        ]);

        let result = template.substitute(&vars).unwrap();
        assert_eq!(
            result,
            "file:///home/user/test.pdf#page=9:~:text=temperature"
        );
    }

    #[test]
    fn test_url_encoding_matchtext() {
        let template = HyperlinkTemplate::parse("file://{path}#{matchtext}").unwrap();
        let vars = HashMap::from([("path", "/test.pdf"), ("matchtext", "hello world")]);

        let result = template.substitute(&vars).unwrap();
        assert_eq!(result, "file:///test.pdf#hello%20world");
    }

    #[test]
    fn test_url_encoding_special_chars() {
        let template = HyperlinkTemplate::parse("#{matchtext}").unwrap();
        let vars = HashMap::from([("matchtext", "Temperatur- und Blutsauerstoffmessung")]);

        let result = template.substitute(&vars).unwrap();
        // German umlauts and spaces should be encoded
        assert!(result.contains("%20")); // space
        assert!(result.contains("Temperatur")); // keeping non-special latin chars
    }

    #[test]
    fn test_substitution_missing_variable_error() {
        let template = HyperlinkTemplate::parse("file://{path}#{missing}").unwrap();
        let vars = HashMap::from([("path", "/test.pdf")]);

        let result = template.substitute(&vars);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("missing"));
    }

    #[test]
    fn test_page_extraction_from_line() {
        let line = "Page 42: some text with match";
        let page = extract_page_number(line).unwrap();
        assert_eq!(page, 42);
    }

    #[test]
    fn test_page_extraction_single_digit() {
        let line = "Page 5: text";
        let page = extract_page_number(line).unwrap();
        assert_eq!(page, 5);
    }

    #[test]
    fn test_page_extraction_large_number() {
        let line = "Page 1234: text";
        let page = extract_page_number(line).unwrap();
        assert_eq!(page, 1234);
    }

    #[test]
    fn test_page_extraction_no_prefix() {
        let line = "some text without page prefix";
        let page = extract_page_number(line);
        assert_eq!(page, None);
    }

    #[test]
    fn test_page_extraction_case_sensitive() {
        let line = "page 42: text"; // lowercase
        let page = extract_page_number(line);
        assert_eq!(page, None); // Should be None (case-sensitive)
    }

    #[test]
    fn test_ansi_color_in_page_line() {
        // rg might output: "\x1b[35mPage 5:\x1b[0m text"
        let line = "\x1b[35mPage 5:\x1b[0m text";
        let page = extract_page_number(line);
        assert_eq!(page, Some(5)); // Should still extract through ANSI
    }

    #[test]
    fn test_match_text_extraction_with_ansi() {
        // Typical rg output: "Page 5: some \x1b[1;31mmatch\x1b[0m text"
        let input = "Page 5: some \x1b[1;31mmatch\x1b[0m text";
        let matchtext = extract_match_text(input).unwrap();
        assert_eq!(matchtext, "match"); // ANSI stripped
    }

    #[test]
    fn test_match_text_extraction_multiple_matches() {
        // Multiple highlighted spans - should get first one
        let input = "Page 5: \x1b[1;31mfirst\x1b[0m and \x1b[1;31msecond\x1b[0m";
        let matchtext = extract_match_text(input).unwrap();
        assert_eq!(matchtext, "first");
    }

    #[test]
    fn test_match_text_extraction_no_ansi() {
        let input = "Page 5: no highlighted text";
        let matchtext = extract_match_text(input);
        assert_eq!(matchtext, None);
    }

    #[test]
    fn test_generate_osc8_basic() {
        let url = "file:///test.pdf#page=9";
        let text = "Page 9: match";
        let result = generate_osc8(url, text);

        // Should be: \x1b]8;;URL\x1b\\TEXT\x1b]8;;\x1b\\
        assert!(result.starts_with("\x1b]8;;"));
        assert!(result.contains("file:///test.pdf#page=9"));
        assert!(result.contains("Page 9: match"));
        assert!(result.ends_with("\x1b]8;;\x1b\\"));
    }

    #[test]
    fn test_generate_osc8_preserves_text() {
        let url = "http://example.com";
        let text = "Original \x1b[31mcolored\x1b[0m text";
        let result = generate_osc8(url, text);

        // Should preserve original text including ANSI codes
        assert!(result.contains("Original \x1b[31mcolored\x1b[0m text"));
    }
}
