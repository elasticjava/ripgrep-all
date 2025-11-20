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
use std::path::Path;
use std::sync::Arc;
use structopt::StructOpt;
use schemars::schema_for;

/// Parsed ripgrep-compatible arguments
#[derive(Debug)]
struct RipgrepArgs {
    pattern: String,
    paths: Vec<String>,
    ignore_case: bool,
    line_number: bool,
    count: bool,
    #[allow(dead_code)] // TODO: Implement context lines display
    before_context: usize,
    #[allow(dead_code)] // TODO: Implement context lines display
    after_context: usize,
    color: ColorChoice,
    #[allow(dead_code)] // TODO: Implement JSON output format
    json: bool,
    quiet: bool,
    max_count: Option<usize>,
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
            .value_parser(clap::value_parser!(usize)));

    let matches = app.try_get_matches_from(args)?;

    let pattern = matches.get_one::<String>("pattern")
        .ok_or_else(|| anyhow::anyhow!("Pattern required"))?
        .clone();

    let paths: Vec<String> = matches.get_many::<String>("paths")
        .ok_or_else(|| anyhow::anyhow!("At least one path required"))?
        .map(|s| s.clone())
        .collect();

    let color = match matches.get_one::<String>("color").map(|s| s.as_str()) {
        Some("always") => ColorChoice::Always,
        Some("never") => ColorChoice::Never,
        _ => ColorChoice::Auto,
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
    })
}

fn list_adapters(config: RgaConfig) -> Result<()> {
    let (enabled_adapters, disabled_adapters) = get_all_adapters(config.custom_adapters);

    println!("Adapters:\n");
    let print = |adapter: Arc<dyn FileAdapter>| {
        let meta = adapter.metadata();
        let matchers = meta
            .fast_matchers
            .iter()
            .map(|m| match m {
                FastFileMatcher::FileExtension(ext) => format!(".{ext}"),
            })
            .collect::<Vec<_>>()
            .join(", ");

        print!(
            " - **{name}**\n     {desc}  \n     Extensions: {matchers}  \n",
            name = meta.name,
            desc = meta.description.replace('\n', "\n     "),
            matchers = matchers,
        );
        println!();
    };

    for adapter in enabled_adapters {
        print(adapter)
    }

    println!(
        "The following adapters are disabled by default, and can be enabled using '--rga-adapters=+foo,bar':\n"
    );

    for adapter in disabled_adapters {
        print(adapter)
    }

    Ok(())
}

fn main() -> Result<()> {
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
        return Ok(());
    }

    // Parse ripgrep-compatible args
    // Prepend program name for clap
    let mut args_with_program = vec![std::ffi::OsString::from("rga")];
    args_with_program.extend(passthrough_args);
    let rg_args = parse_ripgrep_args(args_with_program)?;

    // Get adapters
    let _adapters = get_adapters_filtered(config.custom_adapters.clone(), &config.adapters)?;

    // Convert old FileAdapter to new Adapter trait
    // TODO: Use filtered adapters instead of hardcoded list
    let new_adapters: Vec<Arc<dyn Adapter>> = vec![
        Arc::new(rga::adapters::pdf::PdfAdapter::new()),
        Arc::new(rga::adapters::plaintext::PlainTextAdapter::new()),
    ];

    let engine = RgaEngine::new(new_adapters);

    // Create matcher with flags
    let matcher = if rg_args.ignore_case {
        RegexMatcherBuilder::new()
            .case_insensitive(true)
            .build(&rg_args.pattern)?
    } else {
        RegexMatcher::new(&rg_args.pattern)?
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
            match search_file(&engine, &matcher, path, hyperlink_template.as_ref(), &config, &rg_args) {
                Ok(count) => total_matches += count,
                Err(e) => {
                    log::warn!("Error searching {}: {}", path.display(), e);
                }
            }
        } else if path.is_dir() {
            match search_directory(&engine, &matcher, path, hyperlink_template.as_ref(), &config, &rg_args) {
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

fn search_file(
    engine: &RgaEngine,
    matcher: &grep_regex::RegexMatcher,
    path: &Path,
    hyperlink_template: Option<&HyperlinkTemplate>,
    _config: &RgaConfig,
    rg_args: &RipgrepArgs,
) -> Result<usize> {
    let matches = engine.search(path, matcher).context("Search failed")?;

    // Handle count mode
    if rg_args.count {
        println!("{}:{}", path.display(), matches.len());
        return Ok(matches.len());
    }

    // Handle quiet mode
    if rg_args.quiet && !matches.is_empty() {
        return Ok(matches.len());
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

    Ok(matches.len())
}

fn search_directory(
    engine: &RgaEngine,
    matcher: &grep_regex::RegexMatcher,
    dir: &Path,
    hyperlink_template: Option<&HyperlinkTemplate>,
    config: &RgaConfig,
    rg_args: &RipgrepArgs,
) -> Result<usize> {
    let mut total = 0;

    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();

        if path.is_file() {
            match search_file(engine, matcher, &path, hyperlink_template, config, rg_args) {
                Ok(count) => total += count,
                Err(_) => {
                    // Silently skip files that can't be searched
                }
            }
        } else if path.is_dir() {
            total += search_directory(engine, matcher, &path, hyperlink_template, config, rg_args)?;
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
    let matchtext = "";

    // Check color setting (--no-color disables hyperlinks too)
    let use_color = matches!(rg_args.color, ColorChoice::Always)
        || (matches!(rg_args.color, ColorChoice::Auto) && atty::is(atty::Stream::Stdout));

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

    Ok(())
}
