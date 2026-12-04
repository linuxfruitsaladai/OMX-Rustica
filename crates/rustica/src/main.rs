use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use rustica_core::agent::AnswerEvent;
use rustica_core::{AskRequest, Config, Engine, Mode, SourceKind};
use tokio::sync::mpsc;

mod server;

#[derive(Parser)]
#[command(
    name = "rustica",
    version,
    about = "A private, low-resource AI answer engine",
    disable_help_subcommand = true
)]
struct Cli {
    /// Path to config.toml (defaults to $RUSTICA_CONFIG or ./config.toml).
    #[arg(long, global = true)]
    config: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Start the web UI and API (also the first-run setup).
    Serve {
        #[arg(long)]
        host: Option<String>,
        #[arg(long)]
        port: Option<u16>,
        /// Do not try to open a browser during first-run setup.
        #[arg(long)]
        no_open: bool,
    },
    /// Re-run the friendly guided setup in your browser.
    Setup {
        #[arg(long)]
        host: Option<String>,
        #[arg(long)]
        port: Option<u16>,
        /// Do not try to open a browser.
        #[arg(long)]
        no_open: bool,
    },
    /// Ask a question from the terminal.
    Ask {
        question: String,
        #[arg(long)]
        mode: Option<String>,
        /// Print a single JSON object instead of streaming text.
        #[arg(long)]
        json: bool,
        /// Skip web research and answer from model knowledge.
        #[arg(long)]
        no_search: bool,
        /// Search source: web, academic or discussions (repeatable).
        #[arg(long = "source", value_name = "SOURCE")]
        sources: Vec<String>,
    },
    /// Write a commented config.toml.
    Init {
        #[arg(long)]
        path: Option<PathBuf>,
        #[arg(long)]
        force: bool,
    },
    /// Check configuration, SearXNG and the LLM provider.
    Doctor,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    init_tracing();
    let config_override = cli.config.clone();

    match cli.command.unwrap_or(Command::Serve {
        host: None,
        port: None,
        no_open: false,
    }) {
        Command::Init { path, force } => {
            let path = path.unwrap_or_else(Config::default_path);
            Config::save_example(&path, force)?;
            println!("wrote {}", path.display());
            println!("next: edit it, then run `rustica serve`");
            Ok(())
        }
        Command::Serve {
            host,
            port,
            no_open,
        } => serve_command(config_override, host, port, no_open, false),
        Command::Setup {
            host,
            port,
            no_open,
        } => serve_command(config_override, host, port, no_open, true),
        Command::Ask {
            question,
            mode,
            json,
            no_search,
            sources,
        } => {
            let config = Config::load(cli.config)?;
            if !config.is_ready() {
                bail!(
                    "Rustica is not set up yet. Run `rustica serve` and finish the browser setup first."
                );
            }
            let mut runtime = tokio::runtime::Builder::new_current_thread();
            runtime.enable_all();
            runtime
                .build()
                .context("building async runtime")?
                .block_on(ask_command(
                    config, question, mode, json, no_search, sources,
                ))
        }
        Command::Doctor => {
            let config = Config::load(cli.config)?;
            let mut runtime = tokio::runtime::Builder::new_current_thread();
            runtime.enable_all();
            runtime
                .build()
                .context("building async runtime")?
                .block_on(doctor(config))
        }
    }
}

fn serve_command(
    explicit_config: Option<PathBuf>,
    host: Option<String>,
    port: Option<u16>,
    no_open: bool,
    force_setup: bool,
) -> Result<()> {
    let config_path =
        Config::configured_path(explicit_config.clone()).or_else(|| Some(Config::default_path()));
    let mut config = Config::load(explicit_config)?;
    if let Some(host) = host {
        config.server.host = host;
    }
    if let Some(port) = port {
        config.server.port = port;
    }
    config.validate()?;
    let setup_required = force_setup || !config.is_ready();
    serve(config, config_path, setup_required, !no_open)
}

fn serve(
    config: Config,
    config_path: Option<PathBuf>,
    setup_required: bool,
    auto_open: bool,
) -> Result<()> {
    let workers = config.server.workers.max(1);
    let mut runtime = tokio::runtime::Builder::new_multi_thread();
    runtime.worker_threads(workers).enable_all();
    runtime
        .build()
        .context("building async runtime")?
        .block_on(server::run(config, config_path, setup_required, auto_open))
}

async fn ask_command(
    config: Config,
    question: String,
    mode: Option<String>,
    json: bool,
    no_search: bool,
    sources: Vec<String>,
) -> Result<()> {
    let engine = Engine::new(config)?;
    let mut request = AskRequest::new(question);
    request.skip_search = Some(no_search);
    if let Some(mode) = mode {
        request.mode = Some(mode.parse::<Mode>()?);
    }
    request.sources = parse_sources(&sources)?;

    if json {
        let answer = engine.answer(request).await?;
        println!("{}", serde_json::to_string_pretty(&answer)?);
        return Ok(());
    }

    let (tx, mut rx) = mpsc::channel(64);
    let runner = engine.clone();
    let task = tokio::spawn(async move { runner.answer_stream(request, tx).await });

    let mut printed_sources = false;
    while let Some(event) = rx.recv().await {
        match event {
            AnswerEvent::Status(message) => {
                eprintln!("· {message}");
            }
            AnswerEvent::Token(token) => {
                use std::io::Write;
                print!("{token}");
                std::io::stdout().flush().ok();
            }
            AnswerEvent::Sources(sources) => {
                printed_sources = true;
                eprintln!("\n\nsources:");
                for source in &sources {
                    eprintln!("  - {} — {}", source.title, source.url);
                }
                eprintln!();
            }
            AnswerEvent::Widgets(widgets) => {
                for widget in &widgets {
                    eprintln!("· widget: {}", widget.summary());
                }
            }
            AnswerEvent::Media(media) => {
                for item in &media {
                    eprintln!("· media: {} — {}", item.title, item.url);
                }
            }
            AnswerEvent::Done(_) => {}
            AnswerEvent::Error(message) => eprintln!("error: {message}"),
        }
    }
    task.await.context("answer task panicked")??;
    if printed_sources {
        println!();
    }
    Ok(())
}

async fn doctor(config: Config) -> Result<()> {
    let engine = Engine::new(config.clone())?;
    println!(
        "rustica {} — configuration looks valid",
        env!("CARGO_PKG_VERSION")
    );
    println!(
        "  LLM:       {} @ {}",
        config.llm.model, config.llm.base_url
    );
    println!(
        "  key:       {}",
        if config.llm.api_key.is_empty() {
            "none (ok for local servers)"
        } else {
            "set"
        }
    );
    println!(
        "  embeddings: {}",
        if config.embedding.enabled {
            format!("{} @ {}", config.embedding.model, config.embedding.base_url)
        } else {
            "disabled (keyword ranking)".to_string()
        }
    );
    println!("  SearXNG:   {}", config.search.searxng_url);

    print!("checking SearXNG... ");
    match engine.search_probe("rustica doctor").await {
        Ok(count) => println!("ok ({count} results)"),
        Err(err) => println!("FAILED: {err:#}"),
    }

    print!("checking LLM... ");
    match engine.llm_probe().await {
        Ok(reply) => println!(
            "ok ({})",
            rustica_core::text::truncate_chars(reply.trim(), 60)
        ),
        Err(err) => println!("FAILED: {err:#}"),
    }
    Ok(())
}

fn parse_sources(raw: &[String]) -> Result<Vec<SourceKind>> {
    let mut out = Vec::new();
    for value in raw {
        match value.to_ascii_lowercase().as_str() {
            "web" | "general" => out.push(SourceKind::Web),
            "academic" | "papers" => out.push(SourceKind::Academic),
            "discussions" | "social" => out.push(SourceKind::Discussions),
            other => bail!("unknown source '{other}' (expected web, academic or discussions)"),
        }
    }
    Ok(out)
}

fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("rustica=info,rustica_core=info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .compact()
        .init();
}
