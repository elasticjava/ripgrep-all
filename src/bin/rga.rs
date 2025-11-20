//! RGA - Library-based implementation with ripgrep compatibility
//!
//! This implementation uses:
//! - RgaConfig from config.rs for rga-specific args
//! - Ripgrep library directly (grep-searcher, grep-matcher) - no subprocess
//! - clap for ripgrep-compatible argument parsing

use anyhow::{Context, Result};
use clap::{Arg, ArgAction, Command};
use grep_regex::{RegexMatcher, RegexMatcherBuilder};
use ripgrep_all as rga;
use rga::adapters::*;
use rga::config::{RgaConfig, split_args};
use rga::engine::{MatchResult, RgaEngine};
use rga::extraction::Adapter;
use rga::hyperlink::{HyperlinkTemplate, generate_osc8};
use rga::matching::FastFileMatcher;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use structopt::StructOpt;
use schemars::schema_for;
use serde::{Serialize, Deserialize};

/// JSON output event types (compatible with ripgrep --json format)
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
#[serde(rename_all = "lowercase")]
enum JsonEvent {
    Begin(JsonBegin),
    Match(JsonMatch),
    End(JsonEnd),
}

#[derive(Debug, Serialize, Deserialize)]
struct JsonBegin {
    path: JsonPath,
}

#[derive(Debug, Serialize, Deserialize)]
struct JsonPath {
    text: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct JsonMatch {
    path: JsonPath,
    lines: JsonLines,
    line_number: u64,
    absolute_offset: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    metadata: Option<HashMap<String, serde_json::Value>>,
}

#[derive(Debug, Serialize, Deserialize)]
struct JsonLines {
    text: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct JsonEnd {
    path: JsonPath,
}

/// Parsed ripgrep-compatible arguments
#[derive(Debug)]
struct RipgrepArgs {
    pattern: String,
    paths: Vec<String>,
    ignore_case: bool,
    line_number: bool,
    count: bool,
    before_context: usize,
    after_context: usize,
    color: ColorChoice,
    json: bool,
    quiet: bool,
    max_count: Option<usize>,
    files_with_matches: bool,  // -l
    invert_match: bool,         // -v
    word_regexp: bool,          // -w
    line_regexp: bool,          // -x
}

#[derive(Debug, Clone, Copy)]
enum ColorChoice {
    Auto,
    Always,
    Never,
}

/// Parse ripgrep-compatible arguments from OsStrings
fn parse_ripgrep_args(args: Vec<std::ffi::OsString>) -> Result<RipgrepArgs> {
    let app = Command::new("rga")
        .version(env!("CARGO_PKG_VERSION"))
        .about("ripgrep, but also search in PDFs, ZIPs, etc.")
        .arg(Arg::new("pattern")
            .help("Regular expression pattern to search for")
            .required(true)
            .index(1))
        .arg(Arg::new("paths")
            .help("Files or directories to search")
            .required(true)
            .action(ArgAction::Append)
            .index(2))
        .arg(Arg::new("ignore-case")
            .short('i')
            .long("ignore-case")
            .help("Case insensitive search")
            .action(ArgAction::SetTrue))
        .arg(Arg::new("line-number")
            .short('n')
            .long("line-number")
            .help("Show line numbers")
            .action(ArgAction::SetTrue))
        .arg(Arg::new("count")
            .short('c')
            .long("count")
            .help("Only show count of matches per file")
            .action(ArgAction::SetTrue))
        .arg(Arg::new("after-context")
            .short('A')
            .long("after-context")
            .value_name("NUM")
            .help("Show NUM lines after each match")
            .value_parser(clap::value_parser!(usize)))
        .arg(Arg::new("before-context")
            .short('B')
            .long("before-context")
            .value_name("NUM")
            .help("Show NUM lines before each match")
            .value_parser(clap::value_parser!(usize)))
        .arg(Arg::new("context")
            .short('C')
            .long("context")
            .value_name("NUM")
            .help("Show NUM lines before and after each match")
            .value_parser(clap::value_parser!(usize)))
        .arg(Arg::new("color")
            .long("color")
            .value_name("WHEN")
            .help("When to use colors (auto, always, never)")
            .value_parser(["auto", "always", "never"])
            .default_value("auto"))
        .arg(Arg::new("json")
            .long("json")
            .help("Output results in JSON format")
            .action(ArgAction::SetTrue))
        .arg(Arg::new("quiet")
            .short('q')
            .long("quiet")
            .help("Suppress normal output")
            .action(ArgAction::SetTrue))
        .arg(Arg::new("max-count")
            .short('m')
            .long("max-count")
            .value_name("NUM")
            .help("Stop after NUM matches per file")
            .value_parser(clap::value_parser!(usize)))
        .arg(Arg::new("files-with-matches")
            .short('l')
            .long("files-with-matches")
            .help("Only show names of files with matches")
            .action(ArgAction::SetTrue))
        .arg(Arg::new("invert-match")
            .short('v')
            .long("invert-match")
            .help("Invert matching (select non-matching lines)")
            .action(ArgAction::SetTrue))
        .arg(Arg::new("word-regexp")
            .short('w')
            .long("word-regexp")
            .help("Only match whole words")
            .action(ArgAction::SetTrue))
        .arg(Arg::new("line-regexp")
            .short('x')
            .long("line-regexp")
            .help("Only match whole lines")
            .action(ArgAction::SetTrue))
        .arg(Arg::new("no-color")
            .long("no-color")
            .help("Never use colors (same as --color never)")
            .action(ArgAction::SetTrue))
        .arg(Arg::new("debug")
            .long("debug")
            .help("Show debug messages")
            .action(ArgAction::SetTrue));

    let matches = app.try_get_matches_from(args)?;

    let pattern = matches.get_one::<String>("pattern")
        .ok_or_else(|| anyhow::anyhow!("Pattern required"))?
        .clone();

    let paths: Vec<String> = matches.get_many::<String>("paths")
        .ok_or_else(|| anyhow::anyhow!("At least one path required"))?
        .map(|s| s.clone())
        .collect();

    let color = if matches.get_flag("no-color") {
        ColorChoice::Never
    } else {
        match matches.get_one::<String>("color").map(|s| s.as_str()) {
            Some("always") => ColorChoice::Always,
            Some("never") => ColorChoice::Never,
            _ => ColorChoice::Auto,
        }
    };

    let context = matches.get_one::<usize>("context").copied();
    let before_context = context.or_else(|| matches.get_one::<usize>("before-context").copied()).unwrap_or(0);
    let after_context = context.or_else(|| matches.get_one::<usize>("after-context").copied()).unwrap_or(0);

    Ok(RipgrepArgs {
        pattern,
        paths,
        ignore_case: matches.get_flag("ignore-case"),
        line_number: matches.get_flag("line-number"),
        count: matches.get_flag("count"),
        before_context,
        after_context,
        color,
        json: matches.get_flag("json"),
        quiet: matches.get_flag("quiet"),
        max_count: matches.get_one::<usize>("max-count").copied(),
        files_with_matches: matches.get_flag("files-with-matches"),
        invert_match: matches.get_flag("invert-match"),
        word_regexp: matches.get_flag("word-regexp"),
        line_regexp: matches.get_flag("line-regexp"),
    })
}

fn list_adapters(_config: RgaConfig) -> Result<()> {
    println!("Adapters (New Async Engine):\n");

    println!(" - **pdf**");
    println!("     Extract text and metadata from PDF files");
    println!("     Extensions: .pdf\n");

    println!(" - **plaintext**");
    println!("     Process plain text files with line metadata");
    println!("     Extensions: .txt, .log, .md, .rst, .adoc, .yaml, .yml, .json, .toml, .ini, .cfg, .conf");
    println!("                .py, .js, .ts, .rs, .java, .c, .cpp, .h, .hpp");
    println!("                .sh, .bash, .zsh, .fish, .xml, .html, .css, .sql\n");

    println!("Note: All adapters (PDF, PlainText, ZIP, TAR, Mbox, etc.) are integrated with the new async engine.");
    println!("      Recursive adapters use FileAdapterWrapper with full multi-file and recursion support.");

    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    // Set debugging early
    if std::env::args().any(|e| e == "--debug") {
        unsafe { std::env::set_var("RUST_LOG", "debug") };
    }

    env_logger::init();

    // Split args into rga-specific and ripgrep passthrough args
    let (config, passthrough_args) = split_args(false)?;

    if config.print_config_schema {
        println!("{}", serde_json::to_string_pretty(&schema_for!(RgaConfig))?);
        return Ok(());
    }

    if config.list_adapters {
        return list_adapters(config);
    }

    if passthrough_args.is_empty() {
        RgaConfig::clap().print_help()?;
        println!();
        return Err(anyhow::anyhow!("No pattern or paths provided"));
    }

    // Parse ripgrep-compatible args
    // Prepend program name for clap
    let mut args_with_program = vec![std::ffi::OsString::from("rga")];
    args_with_program.extend(passthrough_args);
    let rg_args = parse_ripgrep_args(args_with_program)?;

    // Get all adapters (currently using hardcoded PDF + PlainText for new Adapter trait)
    // Full integration requires adapter wrapper from FileAdapter to Adapter
    let _old_adapters = get_adapters_filtered(config.custom_adapters.clone(), &config.adapters)?;

    // Use new Adapter trait implementations
    // Integrate adapters: native async + wrapped FileAdapters
    use rga::adapters::file_adapter_wrapper::FileAdapterWrapper;

    let mut adapters: Vec<Arc<dyn Adapter>> = vec![
        // Native async adapters (direct implementation)
        Arc::new(rga::adapters::pdf::PdfAdapter::new()),
        Arc::new(rga::adapters::plaintext::PlainTextAdapter::new()),
    ];

    // Wrap old FileAdapters with FileAdapterWrapper
    // Order matters: higher priority adapters first
    let (enabled_file_adapters, disabled_file_adapters) = rga::adapters::get_all_adapters(None);

    // Combine both enabled and disabled adapters (respect user config later)
    let all_file_adapters: Vec<Arc<dyn rga::adapters::FileAdapter>> = enabled_file_adapters
        .into_iter()
        .chain(disabled_file_adapters.into_iter())
        .collect();

    for file_adapter in all_file_adapters {
        let adapter_name = file_adapter.metadata().name.as_str();

        // Skip adapters we already have native implementations for
        if adapter_name == "pdf" || adapter_name == "plaintext" {
            continue;
        }

        // Wrap all FileAdapters (including recursive ones like ZIP, TAR, Mbox)
        // FileAdapterWrapper now handles multi-file streams and recursion via loop_adapt
        log::debug!("Wrapping FileAdapter '{}' (recurses={})", adapter_name, file_adapter.metadata().recurses);
        adapters.push(Arc::new(FileAdapterWrapper::new(file_adapter)));
    }

    let engine = RgaEngine::new(adapters);

    // Modify pattern for -w (word regexp) and -x (line regexp)
    let pattern = if rg_args.line_regexp {
        format!("^(?:{})$", rg_args.pattern)
    } else if rg_args.word_regexp {
        format!(r"\b(?:{})\b", rg_args.pattern)
    } else {
        rg_args.pattern.clone()
    };

    // Create matcher with flags
    let matcher = if rg_args.ignore_case {
        RegexMatcherBuilder::new()
            .case_insensitive(true)
            .build(&pattern)?
    } else {
        RegexMatcher::new(&pattern)?
    };

    // Parse hyperlink template
    let hyperlink_template = if let Some(format_str) = &config.hyperlink_format {
        Some(
            HyperlinkTemplate::parse(format_str)
                .map_err(|e| anyhow::anyhow!("Failed to parse hyperlink template: {}", e))?,
        )
    } else {
        None
    };

    // Search files
    let mut total_matches = 0;

    for path_str in &rg_args.paths {
        let path = Path::new(path_str);

        if !path.exists() {
            eprintln!("Warning: Path does not exist: {}", path.display());
            continue;
        }

        if path.is_file() {
            match search_file(&engine, &matcher, path, hyperlink_template.as_ref(), &config, &rg_args).await {
                Ok(count) => total_matches += count,
                Err(e) => {
                    log::warn!("Error searching {}: {}", path.display(), e);
                }
            }
        } else if path.is_dir() {
            match search_directory(&engine, &matcher, path, hyperlink_template.as_ref(), &config, &rg_args).await {
                Ok(count) => total_matches += count,
                Err(e) => {
                    log::warn!("Error searching directory {}: {}", path.display(), e);
                }
            }
        }
    }

    if total_matches == 0 {
        std::process::exit(1);
    }

    Ok(())
}

async fn search_file(
    engine: &RgaEngine,
    matcher: &grep_regex::RegexMatcher,
    path: &Path,
    hyperlink_template: Option<&HyperlinkTemplate>,
    _config: &RgaConfig,
    rg_args: &RipgrepArgs,
) -> Result<usize> {
    let matches = engine
        .search(path, matcher, rg_args.before_context, rg_args.after_context, rg_args.invert_match)
        .await
        .context("Search failed")?;

    // Handle files-with-matches mode (-l)
    if rg_args.files_with_matches {
        if !matches.is_empty() {
            println!("{}", path.display());
        }
        return Ok(matches.len());
    }

    // Handle count mode
    if rg_args.count {
        println!("{}:{}", path.display(), matches.len());
        return Ok(matches.len());
    }

    // Handle quiet mode
    if rg_args.quiet && !matches.is_empty() {
        return Ok(matches.len());
    }

    // JSON mode: output begin event
    if rg_args.json && !matches.is_empty() {
        let begin = JsonEvent::Begin(JsonBegin {
            path: JsonPath {
                text: path.display().to_string(),
            },
        });
        println!("{}", serde_json::to_string(&begin)?);
    }

    // Handle max-count
    let matches_to_show = if let Some(max) = rg_args.max_count {
        matches.iter().take(max).collect::<Vec<_>>()
    } else {
        matches.iter().collect::<Vec<_>>()
    };

    for m in matches_to_show {
        output_match(path, m, hyperlink_template, rg_args)?;
    }

    // JSON mode: output end event
    if rg_args.json && !matches.is_empty() {
        let end = JsonEvent::End(JsonEnd {
            path: JsonPath {
                text: path.display().to_string(),
            },
        });
        println!("{}", serde_json::to_string(&end)?);
    }

    Ok(matches.len())
}

/// Search directory iteratively (non-recursive) using a queue.
async fn search_directory(
    engine: &RgaEngine,
    matcher: &grep_regex::RegexMatcher,
    start_dir: &Path,
    hyperlink_template: Option<&HyperlinkTemplate>,
    config: &RgaConfig,
    rg_args: &RipgrepArgs,
) -> Result<usize> {
    let mut total = 0;
    let mut queue: VecDeque<PathBuf> = VecDeque::new();
    queue.push_back(start_dir.to_path_buf());

    while let Some(current_dir) = queue.pop_front() {
        let entries = match std::fs::read_dir(&current_dir) {
            Ok(entries) => entries,
            Err(e) => {
                log::warn!("Cannot read directory {}: {}", current_dir.display(), e);
                continue;
            }
        };

        for entry in entries {
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    log::warn!("Cannot read directory entry: {}", e);
                    continue;
                }
            };

            let path = entry.path();

            if path.is_file() {
                match search_file(engine, matcher, &path, hyperlink_template, config, rg_args).await {
                    Ok(count) => total += count,
                    Err(e) => {
                        log::debug!("Cannot search file {}: {}", path.display(), e);
                    }
                }
            } else if path.is_dir() {
                // Add subdirectory to queue for processing
                queue.push_back(path);
            }
        }
    }

    Ok(total)
}

fn output_match(
    path: &Path,
    m: &MatchResult,
    hyperlink_template: Option<&HyperlinkTemplate>,
    rg_args: &RipgrepArgs,
) -> Result<()> {
    let path_str = path.display().to_string();

    // JSON mode: output match as JSON event
    if rg_args.json {
        // Convert grep_metadata::MatchMetadata to HashMap<String, serde_json::Value>
        let metadata_map = m.metadata.as_ref().map(|meta| {
            let mut map = HashMap::new();
            for (key, value) in meta.iter() {
                use grep_metadata::MetaValue;
                let json_value = match value {
                    MetaValue::Int(i) => serde_json::Value::Number((*i).into()),
                    MetaValue::Str(s) => serde_json::Value::String(s.to_string()),
                    MetaValue::Float(f) => {
                        serde_json::Number::from_f64(*f)
                            .map(serde_json::Value::Number)
                            .unwrap_or(serde_json::Value::Null)
                    }
                    MetaValue::Bool(b) => serde_json::Value::Bool(*b),
                };
                map.insert(key.as_ref().to_string(), json_value);
            }
            map
        });

        let json_match = JsonEvent::Match(JsonMatch {
            path: JsonPath {
                text: path_str.clone(),
            },
            lines: JsonLines {
                // Ensure text ends with newline (ripgrep format)
                text: if m.line_text.ends_with('\n') {
                    m.line_text.clone()
                } else {
                    format!("{}\n", m.line_text)
                },
            },
            line_number: m.line_number,
            absolute_offset: m.byte_offset,
            metadata: metadata_map,
        });

        println!("{}", serde_json::to_string(&json_match)?);
        return Ok(());
    }

    // Text mode (original implementation)
    // Extract the matched text from the line using match_start/match_end
    let matchtext = if m.match_start < m.line_text.len() && m.match_end <= m.line_text.len() {
        &m.line_text[m.match_start..m.match_end]
    } else {
        ""
    };

    // Check color setting (--no-color disables hyperlinks too)
    let use_color = matches!(rg_args.color, ColorChoice::Always)
        || (matches!(rg_args.color, ColorChoice::Auto) && atty::is(atty::Stream::Stdout));

    // Output before-context lines
    if !m.context_before.is_empty() {
        for (i, ctx_line) in m.context_before.iter().enumerate() {
            let ctx_line_num = m.line_number.saturating_sub((m.context_before.len() - i) as u64);
            if rg_args.line_number {
                println!("{}-{}:{}", path_str, ctx_line_num, ctx_line.trim_end());
            } else {
                println!("{}-{}", path_str, ctx_line.trim_end());
            }
        }
    }

    // Output match line
    if use_color && hyperlink_template.is_some() {
        let template = hyperlink_template.unwrap();
        let url = template
            .substitute_with_metadata(
                &path_str,
                matchtext,
                m.line_number,
                m.metadata.as_ref(),
            )
            .map_err(|e| anyhow::anyhow!("Failed to generate hyperlink: {}", e))?;

        let hyperlink = generate_osc8(&url, &m.line_text);
        println!("{}", hyperlink);
    } else {
        // Standard output with metadata (only show useful metadata, not redundant line numbers)
        let metadata_info = if let Some(ref meta) = m.metadata {
            let mut info = Vec::new();
            for (key, value) in meta.iter() {
                // Skip line number metadata (redundant with -n flag)
                if key.as_ref() != "line" {
                    info.push(format!("{}={}", key.as_ref(), value));
                }
            }
            if info.is_empty() {
                String::new()
            } else {
                format!(" [{}]", info.join(", "))
            }
        } else {
            String::new()
        };

        // Show line number if requested
        let line_info = if rg_args.line_number {
            format!(":{}", m.line_number)
        } else {
            String::new()
        };

        println!(
            "{}{}{}:{}",
            path_str,
            line_info,
            metadata_info,
            m.line_text.trim_end()
        );
    }

    // Output after-context lines
    if !m.context_after.is_empty() {
        for (i, ctx_line) in m.context_after.iter().enumerate() {
            let ctx_line_num = m.line_number + (i as u64) + 1;
            if rg_args.line_number {
                println!("{}-{}:{}", path_str, ctx_line_num, ctx_line.trim_end());
            } else {
                println!("{}-{}", path_str, ctx_line.trim_end());
            }
        }
    }

    Ok(())
}
