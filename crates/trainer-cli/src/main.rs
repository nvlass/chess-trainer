mod coach_log;
mod library;
mod settings;
mod stockfish;
mod web;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use settings::{Endpoint, Settings};
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use trainer_core::analysis::{Analyzer, Verdict};
use trainer_core::engine::{Engine, Limit};
use trainer_core::{board_view, features, notation, pgn, Board, Color};
use trainer_llm::bench::Case as BenchCase;
use trainer_llm::lang::Lang;
use trainer_llm::modes::{self, Mode};
use trainer_llm::provider::{Prices, Provider};
use trainer_llm::{Event, OpenAiCompatible, OpenAiConfig, Session};

#[derive(Parser)]
#[command(
    name = "chess-trainer",
    version,
    about = "Stockfish-backed chess trainer with a bring-your-own-model LLM coach"
)]
struct Cli {
    /// Path to a UCI engine (default: $CHESS_TRAINER_ENGINE, then `stockfish` on PATH).
    #[arg(long, global = true)]
    engine: Option<PathBuf>,
    /// Search depth.
    #[arg(long, global = true, default_value_t = 18)]
    depth: u32,
    /// Search time per position in milliseconds (overrides --depth).
    #[arg(long, global = true)]
    movetime: Option<u64>,
    /// Print machine-readable JSON (the same shape the LLM tools will use).
    #[arg(long, global = true)]
    json: bool,
    /// ASCII pieces instead of Unicode.
    #[arg(long, global = true)]
    ascii: bool,
    /// Don't open the browser when starting the web UI (it still runs; open
    /// the printed address yourself).
    #[arg(
        long,
        global = true,
        env = "CHESS_TRAINER_NO_BROWSER",
        value_parser = clap::builder::BoolishValueParser::new()
    )]
    no_browser: bool,
    #[command(flatten)]
    llm: LlmArgs,
    /// Without a command: the web UI, opened in the browser.
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

/// OpenAI-compatible endpoint used by `ask` in `study`.
#[derive(clap::Args, Clone)]
struct LlmArgs {
    /// Base URL of an OpenAI-compatible API (without /chat/completions).
    /// Default: the provider chosen in Settings, else Fireworks.
    #[arg(long, global = true, env = "CHESS_TRAINER_LLM_URL")]
    llm_url: Option<String>,
    /// Model id, e.g. accounts/fireworks/models/<name>. Default: the first
    /// preset (see `chess-trainer models`) when using Fireworks.
    #[arg(long, global = true, env = "CHESS_TRAINER_LLM_MODEL")]
    llm_model: Option<String>,
    /// Max tokens per reply, including a reasoning model's hidden thinking.
    /// Default: the model preset's, else 4096.
    #[arg(long, global = true, env = "CHESS_TRAINER_LLM_MAX_TOKENS")]
    llm_max_tokens: Option<u32>,
    /// Tool-calling rounds per question before the model must answer.
    #[arg(
        long,
        global = true,
        env = "CHESS_TRAINER_LLM_MAX_TOOL_ROUNDS",
        default_value_t = 6
    )]
    llm_max_tool_rounds: usize,
    /// Tool calls per question before the model must answer. Limits end the
    /// tool phase, never the answer.
    #[arg(
        long,
        global = true,
        env = "CHESS_TRAINER_LLM_MAX_TOOL_CALLS",
        default_value_t = 30
    )]
    llm_max_tool_calls: usize,
    /// USD per 1M prompt tokens, for models without a preset.
    #[arg(long, global = true)]
    llm_price_in: Option<f64>,
    /// USD per 1M cached prompt tokens (default: --llm-price-in).
    #[arg(long, global = true)]
    llm_price_cached: Option<f64>,
    /// USD per 1M completion tokens, for models without a preset.
    #[arg(long, global = true)]
    llm_price_out: Option<f64>,
    /// Append every coach exchange (question, analysis sent, tool calls with
    /// results, answer, tokens) to this file as one JSON line.
    #[arg(long, global = true, env = "CHESS_TRAINER_LLM_LOG")]
    llm_log: Option<PathBuf>,
    /// Show tool calls and results while the coach works.
    #[arg(long, global = true)]
    llm_verbose: bool,
    /// Language of the coach's answers (and the web UI): en, el. Default:
    /// the one chosen in the web UI, else English.
    #[arg(long, global = true, env = "CHESS_TRAINER_LANG", value_parser = parse_lang)]
    lang: Option<Lang>,
    #[arg(skip)]
    resolved: std::sync::OnceLock<Endpoint>,
}

fn parse_lang(s: &str) -> Result<Lang, String> {
    Lang::parse(s).ok_or_else(|| {
        let codes: Vec<_> = Lang::ALL.iter().map(|l| l.code()).collect();
        format!("unknown language '{s}' (one of: {})", codes.join(", "))
    })
}

fn env_var(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|v| !v.is_empty())
}

impl LlmArgs {
    /// Flags and environment first, then the saved settings; with nothing
    /// configured at all, a local server (llama.cpp, Ollama, LM Studio) if
    /// one is running. Keys come from the environment or the settings file,
    /// never from a flag (shell history).
    fn resolve(&self, saved: &Settings) -> Endpoint {
        let mut ep = match &self.llm_url {
            Some(url) => {
                let provider = settings::kind_for_url(url);
                let mut ep = saved.endpoint(provider, &env_var);
                // A saved key and model belong to the saved URL.
                if ep.url.trim_end_matches('/') != url.trim_end_matches('/') {
                    ep.key = None;
                    ep.key_source = None;
                    ep.model = None;
                }
                ep.url = url.clone();
                if let Some(k) = env_var("CHESS_TRAINER_LLM_KEY") {
                    ep.key = Some(k);
                    ep.key_source = Some("CHESS_TRAINER_LLM_KEY".into());
                }
                ep
            }
            None => {
                let mut ep =
                    saved.endpoint(saved.provider.as_deref().unwrap_or("fireworks"), &env_var);
                if saved.provider.is_none() && ep.key.is_none() {
                    let found = settings::detect_local(std::time::Duration::from_millis(600));
                    if let Some(d) = found.into_iter().find(|d| !d.models.is_empty()) {
                        eprintln!(
                            "(no LLM provider configured: using the {} server at {})",
                            d.name, d.url
                        );
                        ep = Endpoint {
                            provider: "local".into(),
                            url: d.url,
                            model: d.models.into_iter().next(),
                            ..Endpoint::default()
                        };
                    }
                }
                ep
            }
        };
        if let Some(m) = &self.llm_model {
            ep.model = Some(m.clone());
        }
        if ep.model.is_none() && ep.provider == "fireworks" {
            ep.model = trainer_llm::models::presets().first().map(|p| p.id.clone());
        }
        ep
    }

    /// `--lang`, else the language saved by the web UI, else English.
    fn lang(&self) -> Lang {
        self.lang
            .or_else(|| settings::load().language)
            .unwrap_or_default()
    }

    /// Resolved once per run.
    fn active(&self) -> &Endpoint {
        self.resolved
            .get_or_init(|| self.resolve(&settings::load()))
    }

    fn model(&self) -> Result<String> {
        self.active().model.clone().ok_or_else(|| {
            anyhow::anyhow!(
                "no model chosen: pick one in Settings (chess-trainer serve), or set --llm-model"
            )
        })
    }

    /// Flags first; local servers are free; then the model's preset.
    fn prices_for(&self, ep: &Endpoint, model: &str) -> Option<Prices> {
        match (self.llm_price_in, self.llm_price_out) {
            (Some(input), Some(output)) => Some(Prices {
                input,
                cached_input: self.llm_price_cached,
                output,
            }),
            _ if ep.provider == "local" => Some(Prices::default()),
            _ => trainer_llm::models::preset(model).map(|p| p.prices),
        }
    }

    /// Prices of the active endpoint and model.
    fn prices(&self) -> Option<Prices> {
        let m = self.model().ok()?;
        self.prices_for(self.active(), &m)
    }

    fn provider_for(&self, ep: &Endpoint, model: &str) -> Result<Box<dyn Provider>> {
        let kind = settings::kind(&ep.provider);
        let label = kind.map_or("this provider", |k| k.label);
        if ep.url.is_empty() {
            bail!("no URL for {label}: set it in Settings (chess-trainer serve) or with --llm-url");
        }
        if ep.key.is_none() && kind.is_some_and(|k| k.needs_key) {
            let var = kind
                .and_then(|k| k.key_env)
                .unwrap_or("CHESS_TRAINER_LLM_KEY");
            bail!("no API key for {label}: add it in Settings (chess-trainer serve), or set {var}");
        }
        let mut cfg = OpenAiConfig::new(&ep.url, ep.key.clone(), model);
        cfg.max_tokens = self
            .llm_max_tokens
            .or_else(|| trainer_llm::models::preset(model).map(|p| p.max_tokens))
            .unwrap_or(4096);
        Ok(Box::new(OpenAiCompatible::new(cfg)))
    }

    fn session_for(&self, ep: &Endpoint, model: &str) -> Result<Session> {
        let mut s = Session::new(self.provider_for(ep, model)?, trainer_llm::tools::specs());
        s.max_tool_rounds = self.llm_max_tool_rounds;
        s.max_tool_calls = self.llm_max_tool_calls;
        Ok(s)
    }

    fn session(&self) -> Result<Session> {
        self.session_for(self.active(), &self.model()?)
    }
}

#[derive(Subcommand)]
enum Cmd {
    /// Engine lines for a position.
    Analyse {
        #[arg(long, default_value = "startpos")]
        fen: String,
        #[arg(long, default_value_t = 3)]
        multipv: usize,
    },
    /// Static facts: loose pieces, pins, pawn structure, king safety.
    Features {
        #[arg(long, default_value = "startpos")]
        fen: String,
    },
    /// Plans from several engine lines: what the good lines have in common
    /// (docs/decisions.md D4). About 20 seconds at depth 20.
    Plans {
        #[arg(long, default_value = "startpos")]
        fen: String,
        /// Moves (SAN) to play from the FEN first.
        #[arg(long)]
        moves: Option<String>,
        /// white or black (default: the side to move; the other side gets a free move).
        #[arg(long)]
        side: Option<String>,
        #[arg(long = "plan-depth", default_value_t = 20)]
        plan_depth: u32,
    },
    /// What trading one piece for another is worth: the eval with both off
    /// the board against now (quiet positions only).
    Trade {
        #[arg(long, default_value = "startpos")]
        fen: String,
        /// Moves (SAN) to play from the FEN first.
        #[arg(long)]
        moves: Option<String>,
        /// Square of the piece given, e.g. d2.
        piece: String,
        /// Square of the piece taken for it, e.g. e7.
        for_piece: String,
    },
    /// Check what a move was meant to do, claim by claim (JSON list, e.g.
    /// '[{"kind":"attack","target":"f7"},{"kind":"prevent","opponent_move":"Bg4"}]').
    Claims {
        #[arg(long, default_value = "startpos")]
        fen: String,
        /// Moves (SAN) to play from the FEN first.
        #[arg(long)]
        moves: Option<String>,
        /// The move the claims are about, from that position.
        #[arg(long = "move")]
        mv: String,
        claims: String,
    },
    /// The pawn ending: kings and pawns only, with each side to move.
    PawnEnding {
        #[arg(long, default_value = "startpos")]
        fen: String,
        /// Moves (SAN) to play from the FEN first.
        #[arg(long)]
        moves: Option<String>,
    },
    /// Judge every move of a game.
    Review {
        pgn: PathBuf,
        /// Which game in the file (1-based).
        #[arg(long, default_value_t = 1)]
        game: usize,
        /// Also say what kind of mistake each ? and ?? was (the facts the
        /// coach would explain).
        #[arg(long)]
        explain: bool,
    },
    /// Step through a game interactively and ask questions about positions.
    Study {
        pgn: Option<PathBuf>,
        #[arg(long, default_value_t = 1)]
        game: usize,
        /// Start from a FEN instead of a game.
        #[arg(long)]
        fen: Option<String>,
    },
    /// Local web UI: board, engine lines and the coach in the browser.
    Serve {
        /// Port on 127.0.0.1.
        #[arg(long, default_value_t = 8765)]
        port: u16,
        /// Open the page in the default browser.
        #[arg(long)]
        open: bool,
    },
    /// Download the official Stockfish build for this computer into the
    /// per-user data directory (checksum-verified).
    InstallStockfish,
    /// List the model presets with their prices.
    Models {
        /// Fetch the latest model list and prices from the repository first.
        #[arg(long)]
        update: bool,
    },
    /// Run benchmark cases against the configured model and check the answers.
    Bench {
        #[arg(default_value = "bench/cases.json")]
        cases: PathBuf,
        /// Only cases whose id contains this.
        #[arg(long)]
        only: Option<String>,
        /// Append one JSON line per case (answer, tool calls, checks, cost).
        #[arg(long)]
        out: Option<PathBuf>,
        /// USD per 1M prompt tokens; default the model preset's price.
        #[arg(long)]
        price_in: Option<f64>,
        /// USD per 1M completion tokens; default the model preset's price.
        #[arg(long)]
        price_out: Option<f64>,
        /// Stop once the estimated spend passes this many USD.
        #[arg(long, default_value_t = 0.25)]
        max_cost: f64,
    },
}

fn parse_fen(s: &str) -> Result<Board> {
    if s == "startpos" {
        return Ok(Board::default());
    }
    s.parse::<Board>()
        .map_err(|e| anyhow::anyhow!("bad FEN '{s}': {e:?}"))
}

fn limit(cli: &Cli) -> Limit {
    match cli.movetime {
        Some(t) => Limit::MoveTimeMs(t),
        None => Limit::Depth(cli.depth),
    }
}

/// `--engine`, `$CHESS_TRAINER_ENGINE`, PATH, common install paths, then a
/// Stockfish downloaded by `install-stockfish` (or the web UI).
fn engine_path(cli: &Cli) -> Option<PathBuf> {
    cli.engine
        .clone()
        .or_else(trainer_core::engine::locate_engine)
        .or_else(stockfish::installed)
}

fn analyzer(cli: &Cli) -> Result<Analyzer> {
    let Some(path) = engine_path(cli) else {
        bail!(
            "no chess engine found. Install Stockfish (brew install stockfish, apt install \
             stockfish, or https://stockfishchess.org/download/), or run \
             `chess-trainer install-stockfish`, or pass --engine PATH"
        );
    };
    let engine =
        Engine::start(&path).with_context(|| format!("starting the engine {}", path.display()))?;
    Ok(Analyzer::new(engine, limit(cli)))
}

fn load_game(path: &PathBuf, n: usize) -> Result<pgn::Game> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let mut games = pgn::parse_games(&text)?;
    if n == 0 || n > games.len() {
        bail!("game {n} requested, file has {}", games.len());
    }
    Ok(games.swap_remove(n - 1))
}

/// The web UI. It starts without an engine too: the page then offers to
/// download Stockfish.
fn serve(cli: &Cli, port: u16, open: bool) -> Result<()> {
    let open = open && !cli.no_browser;
    let analyzer = match analyzer(cli) {
        Ok(a) => Some(a),
        Err(e) => {
            eprintln!("{e:#}\n(the web page offers to download Stockfish)");
            None
        }
    };
    if settings::models_check_due() {
        std::thread::spawn(|| match settings::update_models() {
            Ok((date, true)) => println!("model prices updated (as of {date})"),
            Ok(_) => {}
            Err(e) => eprintln!("(could not check for new model prices: {e:#})"),
        });
    }
    web::serve(analyzer, limit(cli), cli.llm.clone(), port, open)
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    settings::load_cached_models();
    let Some(cmd) = &cli.cmd else {
        return serve(&cli, 8765, true);
    };
    match cmd {
        Cmd::Analyse { fen, multipv } => {
            let board = parse_fen(fen)?;
            let mut a = analyzer(&cli)?;
            let res = a.analyse(&board, *multipv)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else {
                print!("{}", board_view::render(&board, false, !cli.ascii));
                println!("{} to move — {}", res.side_to_move, a.engine_name());
                for l in &res.lines {
                    println!(
                        "  {:>7}  d{:<2}  {}",
                        l.score.white_pov(board.side_to_move()).display(),
                        l.depth,
                        l.san
                    );
                }
            }
        }
        Cmd::Plans {
            fen,
            moves,
            side,
            plan_depth,
        } => {
            let mut board = parse_fen(fen)?;
            if let Some(m) = moves {
                board = notation::parse_line(&board, m)?.1;
            }
            let side = match side.as_deref() {
                None => board.side_to_move(),
                Some("white") => Color::White,
                Some("black") => Color::Black,
                Some(o) => bail!("--side must be white or black, not {o}"),
            };
            let mut a = analyzer(&cli)?;
            let p = a.candidate_plans(&board, side, Limit::Depth(*plan_depth))?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&p)?);
            } else {
                print!("{}", board_view::render(&board, false, !cli.ascii));
                for l in &p.lines {
                    println!("  {}  {}", l.eval_white.display(), l.line);
                    for g in &l.goals {
                        println!("      {g}");
                    }
                }
                println!();
                for f in &p.facts {
                    println!("- {f}");
                }
            }
        }
        Cmd::Trade {
            fen,
            moves,
            piece,
            for_piece,
        } => {
            let mut board = parse_fen(fen)?;
            if let Some(m) = moves {
                board = notation::parse_line(&board, m)?.1;
            }
            let sq = |s: &str| {
                s.trim()
                    .parse::<cozy_chess::Square>()
                    .map_err(|_| anyhow::anyhow!("not a square: {s}"))
            };
            let mut a = analyzer(&cli)?;
            let t = a.trade_value(&board, sq(piece)?, sq(for_piece)?)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&t)?);
            } else {
                print!("{}", board_view::render(&board, false, !cli.ascii));
                println!("{}\n({})", t.verdict_text, t.material_text);
            }
        }
        Cmd::Claims {
            fen,
            moves,
            mv,
            claims,
        } => {
            let mut board = parse_fen(fen)?;
            if let Some(m) = moves {
                board = notation::parse_line(&board, m)?.1;
            }
            let m = notation::parse_move(&board, mv)?;
            let claims: Vec<trainer_core::claims::Claim> =
                serde_json::from_str(claims).context("claims must be a JSON list")?;
            let mut a = analyzer(&cli)?;
            let c = a.check_claims(&board, m, &claims)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&c)?);
            } else {
                print!("{}", board_view::render(&board, false, !cli.ascii));
                println!(
                    "{} is {:?} (best {}; {} after it)",
                    c.played, c.move_verdict, c.best, c.eval_white_after_text
                );
                for r in &c.claims {
                    println!("- {}: {:?}. {}", r.claim, r.verdict, r.evidence);
                }
            }
        }
        Cmd::PawnEnding { fen, moves } => {
            let mut board = parse_fen(fen)?;
            if let Some(m) = moves {
                board = notation::parse_line(&board, m)?.1;
            }
            let mut a = analyzer(&cli)?;
            let p = a.pawn_ending(&board)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&p)?);
            } else {
                print!("{}", board_view::render(&board, false, !cli.ascii));
                println!("{}", p.verdict_text);
            }
        }
        Cmd::Features { fen } => {
            let board = parse_fen(fen)?;
            let f = features::features(&board);
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&f)?);
            } else {
                print!("{}", board_view::render(&board, false, !cli.ascii));
                print_features(&f);
            }
        }
        Cmd::Review { pgn, game, explain } => {
            let g = load_game(pgn, *game)?;
            let mut a = analyzer(&cli)?;
            eprintln!("{}", g.title());
            let review = a.review_game(&g, |i, n| eprint!("\ranalysing {i}/{n}"))?;
            eprintln!();
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&review)?);
            } else {
                for e in &review {
                    let j = &e.judgement;
                    let flag = j.verdict.symbol();
                    let note = if matches!(j.verdict, Verdict::Best | Verdict::Good) {
                        String::new()
                    } else {
                        {
                            let cost = if matches!(j.eval_after, trainer_core::engine::Score::Mate(n) if n < 0)
                            {
                                "allows mate".to_string()
                            } else {
                                format!("-{}cp", j.loss_cp)
                            };
                            format!(
                                "  ({}, {cost}; best was {} {})",
                                j.verdict_str(),
                                j.best,
                                j.best_eval.white_pov_str(j.mover)
                            )
                        }
                    };
                    println!(
                        "{:>6} {:<8} {:>7}{}",
                        e.move_number,
                        format!("{}{}", j.played, flag),
                        j.eval_after.white_pov_str(j.mover),
                        note
                    );
                }
            }
            if *explain {
                let mut board = g.start.clone();
                for (e, ply) in review.iter().zip(&g.plies) {
                    if matches!(e.judgement.verdict, Verdict::Mistake | Verdict::Blunder) {
                        let (_, m) = a.classify_mistake(&board, ply.mv)?;
                        if cli.json {
                            println!("{}", serde_json::to_string_pretty(&m)?);
                        } else {
                            println!("\n{} {:?}", m.played, m.kinds);
                            for f in &m.facts {
                                println!("  - {f}");
                            }
                        }
                    }
                    board.play(ply.mv);
                }
                let plies: Vec<_> = g.plies.iter().map(|p| p.mv).collect();
                for side in [cozy_chess::Color::White, cozy_chess::Color::Black] {
                    let windows = trainer_core::drift::find_windows(
                        &trainer_core::drift::side_losses(&review, side),
                    );
                    for w in &windows {
                        let r = a.drift_report(&g.start, &plies, w.first_ply, w.last_ply)?;
                        if cli.json {
                            println!("{}", serde_json::to_string_pretty(&r)?);
                            continue;
                        }
                        println!(
                            "\nDrift: {} ({} moves, -{}cp)",
                            r.played_moves, w.moves, w.loss_cp
                        );
                        println!("  - {}", r.loss_text);
                        println!("  - From {} to {}.", r.eval_start_text, r.eval_end_text);
                        let p = &r.played_plan;
                        println!("  - Played: {}; {}.", p.pieces.join(", "), p.regions);
                        let e = &r.engine_plan;
                        println!(
                            "  - Engine: {} — {}; {}.",
                            r.engine_line,
                            e.pieces.join(", "),
                            e.regions
                        );
                        println!("  - {}", r.comparison_text);
                        if let Some(t) = &r.opponent_threat_at_start {
                            println!(
                                "  - Opponent's threat at the start (if {} passed): {}",
                                r.side, t.threat_line
                            );
                        }
                    }
                }
            }
        }
        Cmd::Study { pgn, game, fen } => {
            let game = match (pgn, fen) {
                (Some(p), _) => Some(load_game(p, *game)?),
                (None, _) => None,
            };
            let start = match (&game, fen) {
                (Some(g), _) => g.start.clone(),
                (None, Some(f)) => parse_fen(f)?,
                (None, None) => Board::default(),
            };
            let mut a = analyzer(&cli)?;
            study(&mut a, game, start, !cli.ascii, &cli.llm)?;
        }
        Cmd::Models { update } => {
            if *update {
                let (date, changed) = settings::update_models()?;
                println!(
                    "{} (prices as of {date})",
                    if changed {
                        "updated"
                    } else {
                        "already up to date"
                    }
                );
            }
            for m in trainer_llm::models::presets() {
                let p = m.prices;
                println!(
                    "{:<28} ${:>5.2} in  ${:>5.3} cached  ${:>6.2} out  max {:>5}  {}",
                    m.label,
                    p.input,
                    p.cached_input.unwrap_or(p.input),
                    p.output,
                    m.max_tokens,
                    m.note
                );
                println!("    {}", m.id);
            }
            println!(
                "(USD per 1M tokens, as of {}; the first is the default for Fireworks; \
                 `models --update` fetches the latest)",
                trainer_llm::models::current().updated
            );
        }
        Cmd::Serve { port, open } => serve(&cli, *port, *open)?,
        Cmd::InstallStockfish => {
            let (_, offer) = stockfish::offer()?;
            println!(
                "downloading {} ({}, {:.0} MB) from {}",
                offer.version,
                offer.file,
                offer.size as f64 / 1e6,
                offer.url
            );
            let last = std::cell::Cell::new(0u64);
            let path = stockfish::install(&|done, total| {
                let pct = (done * 100).checked_div(total).unwrap_or(0);
                if pct >= last.get() + 10 {
                    last.set(pct);
                    eprint!("{pct}% ");
                }
            })?;
            eprintln!();
            println!("installed and verified: {}", path.display());
        }
        Cmd::Bench {
            cases,
            only,
            out,
            price_in,
            price_out,
            max_cost,
        } => {
            let model = cli.llm.model()?;
            let prices = match (price_in, price_out) {
                (Some(i), Some(o)) => Prices {
                    input: *i,
                    cached_input: None,
                    output: *o,
                },
                _ => match cli.llm.prices_for(cli.llm.active(), &model) {
                    Some(p) => p,
                    None if settings::is_local(&cli.llm.active().url) => Prices::default(),
                    None => bail!(
                        "no preset prices for {model}: give --price-in and --price-out (USD \
                         per 1M tokens) so --max-cost can guard spending; see bench/README.md"
                    ),
                },
            };
            let mut a = analyzer(&cli)?;
            bench(
                &mut a,
                &cli.llm,
                cases,
                only.as_deref(),
                out.as_deref(),
                prices,
                *max_cost,
            )?;
        }
    }
    Ok(())
}

trait JudgementExt {
    fn verdict_str(&self) -> &'static str;
}
impl JudgementExt for trainer_core::analysis::MoveJudgement {
    fn verdict_str(&self) -> &'static str {
        match self.verdict {
            Verdict::Best => "best",
            Verdict::Good => "good",
            Verdict::Inaccuracy => "inaccuracy",
            Verdict::Mistake => "mistake",
            Verdict::Blunder => "blunder",
        }
    }
}

trait ScoreExt {
    fn white_pov_str(&self, mover: &str) -> String;
}
impl ScoreExt for trainer_core::engine::Score {
    fn white_pov_str(&self, mover: &str) -> String {
        let c = if mover == "white" {
            cozy_chess::Color::White
        } else {
            cozy_chess::Color::Black
        };
        self.white_pov(c).display()
    }
}

fn print_features(f: &features::Features) {
    println!(
        "{} to move{}",
        f.side_to_move,
        if f.in_check {
            format!(", in check from {}", f.checkers.join(", "))
        } else {
            String::new()
        }
    );
    println!(
        "material: White {} / Black {} (balance {:+})",
        f.material.white.points, f.material.black.points, f.material.balance
    );
    for l in &f.loose_pieces {
        println!(
            "loose: {} {} ({}) attacked by {} defended by [{}]",
            l.color,
            l.piece,
            l.reason,
            l.attackers.join(", "),
            l.defenders.join(", ")
        );
    }
    for p in &f.pins {
        println!(
            "pin: {} {} pinned by {} to {}{}",
            p.color,
            p.pinned,
            p.pinned_by,
            p.against,
            if p.absolute { "" } else { " (relative)" }
        );
    }
    let chars = |v: &Vec<char>| v.iter().collect::<String>();
    println!(
        "open files: [{}]  half-open for White: [{}]  for Black: [{}]",
        chars(&f.files.open),
        chars(&f.files.half_open_for_white),
        chars(&f.files.half_open_for_black)
    );
    for (name, p) in [("White", &f.pawns_white), ("Black", &f.pawns_black)] {
        println!(
            "{name} pawns: passed [{}] isolated [{}] doubled files [{}]",
            p.passed.join(" "),
            p.isolated.join(" "),
            chars(&p.doubled_files)
        );
    }
    for (name, k) in [("White", &f.king_white), ("Black", &f.king_black)] {
        println!(
            "{name} king {}: pawn shield {}, attacks on king zone {}, open files near king [{}]",
            k.square,
            k.pawn_shield,
            k.zone_attacks,
            chars(&k.open_files_near_king)
        );
    }
}

const HELP: &str = "\
commands:
  n / next, p / prev, g <ply>   move through the game (ply 0 = start)
  b / board, flip               show the board (flip orientation)
  best [k]                      engine's top k lines (default 3)
  judge <move>                  how good is <move> here?
  try <moves...>                play a line from here and evaluate it
  threats                       what does the opponent threaten if we pass?
  features                      loose pieces, pins, pawns, king safety
  play <move>                   play a move on the board (leaves the game line)
  ask <question>                ask the coach in plain words (needs an LLM endpoint)
  plan <idea>                   coach: check my plan (right idea? right move order?)
  explore [white|black] [text]  coach: what's good here for a side (default: side to move)
  plans [white|black] [text]    coach: the plans the good engine lines share (~35 s)
  forget                        clear the coach's conversation
  fen                           print the FEN
  q / quit";

fn study(
    a: &mut Analyzer,
    game: Option<pgn::Game>,
    start: Board,
    unicode: bool,
    llm: &LlmArgs,
) -> Result<()> {
    let mut coach: Option<Session> = None;
    let mut ply = 0usize;
    let mut flip = false;
    let mut off_line: Option<Board> = None;
    if let Some(g) = &game {
        println!("{}  ({} plies)", g.title(), g.plies.len());
    }
    println!("engine: {}   type 'help' for commands", a.engine_name());

    let current = |ply: usize, off: &Option<Board>| -> Board {
        if let Some(b) = off {
            return b.clone();
        }
        match &game {
            Some(g) => g.board_at(ply),
            None => start.clone(),
        }
    };

    let show = |ply: usize, off: &Option<Board>, flip: bool| {
        let b = current(ply, off);
        print!("{}", board_view::render(&b, flip, unicode));
        if off.is_none() {
            if let Some(g) = &game {
                if ply > 0 {
                    let p = &g.plies[ply - 1];
                    let before: Board = p.fen_before.parse().unwrap();
                    let n = before.fullmove_number();
                    let dots = if before.side_to_move() == cozy_chess::Color::White {
                        "."
                    } else {
                        "..."
                    };
                    print!("after {n}{dots} {}", p.san);
                    if let Some(c) = &p.comment {
                        print!("   {{{c}}}");
                    }
                    println!();
                } else {
                    println!("start position");
                }
            }
        } else {
            println!("(off the game line)");
        }
        println!(
            "{} to move",
            trainer_core::engine::color_name(b.side_to_move())
        );
    };

    show(ply, &off_line, flip);
    let stdin = io::stdin();
    let mut quit = false;
    while !quit {
        print!("> ");
        io::stdout().flush()?;
        let mut line = String::new();
        if stdin.lock().read_line(&mut line)? == 0 {
            break;
        }
        let line = line.trim();
        let (cmd, rest) = line.split_once(' ').unwrap_or((line, ""));
        let rest = rest.trim();
        let board = current(ply, &off_line);
        let max = game.as_ref().map_or(0, |g| g.plies.len());
        let res: Result<()> = (|| {
            match cmd {
                "" => {}
                "help" | "h" | "?" => println!("{HELP}"),
                "q" | "quit" | "exit" => quit = true,
                "n" | "next" => {
                    if off_line.is_some() {
                        off_line = None;
                    } else if ply < max {
                        ply += 1;
                    }
                    show(ply, &off_line, flip);
                }
                "p" | "prev" => {
                    off_line = None;
                    ply = ply.saturating_sub(1);
                    show(ply, &off_line, flip);
                }
                "g" | "goto" => {
                    off_line = None;
                    ply = rest.parse::<usize>().context("goto <ply>")?.min(max);
                    show(ply, &off_line, flip);
                }
                "b" | "board" => show(ply, &off_line, flip),
                "flip" => {
                    flip = !flip;
                    show(ply, &off_line, flip);
                }
                "fen" => println!("{board}"),
                "best" => {
                    let k = if rest.is_empty() {
                        3
                    } else {
                        rest.parse().context("best [k]")?
                    };
                    let res = a.analyse(&board, k)?;
                    for l in &res.lines {
                        println!(
                            "  {:>7}  d{:<2}  {}",
                            l.score.white_pov(board.side_to_move()).display(),
                            l.depth,
                            l.san
                        );
                    }
                }
                "judge" => {
                    let mv = notation::parse_move(&board, rest)?;
                    let j = a.judge_move(&board, mv)?;
                    println!(
                        "{} → {} ({} cp lost) — eval after: {}",
                        j.played,
                        j.verdict_str(),
                        j.loss_cp,
                        j.eval_after.white_pov_str(j.mover)
                    );
                    println!("  expected continuation: {}", j.continuation);
                    if j.loss_cp > 0 {
                        println!(
                            "  engine prefers {} ({}): {}",
                            j.best,
                            j.best_eval.white_pov_str(j.mover),
                            j.best_line
                        );
                    }
                }
                "try" => {
                    let t = a.test_line(&board, rest)?;
                    println!("line: {}", t.line);
                    println!(
                        "  eval before: {}  (engine's line: {})",
                        t.start_eval_white.display(),
                        t.start_best_line
                    );
                    println!(
                        "  eval after:  {}  ({} to move; engine continues {})",
                        t.eval_white.display(),
                        t.side_to_move,
                        t.continuation
                    );
                    if let Some(w) = &t.warning {
                        println!("  warning: {w}");
                    }
                }
                "threats" => match a.threats(&board)? {
                    Some(t) => println!(
                        "if {} passes: {} (eval {} vs {} now)",
                        t.passing_side,
                        t.threat_line,
                        t.eval_white_after_pass.display(),
                        t.eval_white_now.display()
                    ),
                    None => println!("in check — cannot pass"),
                },
                "features" => print_features(&features::features(&board)),
                "ask" | "plan" | "explore" | "plans" => {
                    let (mode, text) = match cmd {
                        "plan" => (Some(Mode::CheckPlan), rest),
                        "explore" => {
                            let (side, text) = explore_side(rest, board.side_to_move());
                            (Some(Mode::Explore(side)), text)
                        }
                        "plans" => {
                            let (side, text) = explore_side(rest, board.side_to_move());
                            (Some(Mode::Plans(side)), text)
                        }
                        _ => (None, rest),
                    };
                    if text.is_empty() && matches!(mode, None | Some(Mode::CheckPlan)) {
                        bail!("{cmd} <text>");
                    }
                    if coach.is_none() {
                        let s = llm.session()?;
                        println!("(coach: {})", s.provider_name());
                        coach = Some(s);
                    }
                    let s = coach.as_mut().unwrap();
                    let context = position_context(&game, ply, off_line.is_some(), &board);
                    let msg = match mode {
                        None => format!("{context}\nQuestion: {text}"),
                        Some(m) => {
                            eprintln!("(analysing…)");
                            modes::compose(a, &context, m, &board, text)
                                .map_err(anyhow::Error::msg)?
                        }
                    };
                    let msg = llm.lang().apply(msg);
                    let rec = coach_log::Recorder::new(
                        "study",
                        &coach_log::mode_label(mode),
                        board.to_string(),
                        text,
                        &msg,
                    );
                    let last = match (&game, &off_line) {
                        (Some(g), None) if ply > 0 => {
                            Some((g.board_at(ply - 1), g.plies[ply - 1].mv))
                        }
                        _ => None,
                    };
                    let last = last.as_ref().map(|(b, m)| (b, *m));
                    ask(s, a, &board, last, msg, llm, rec)?;
                }
                "forget" => {
                    if let Some(s) = coach.as_mut() {
                        s.forget();
                    }
                    println!("coach conversation cleared");
                }
                "play" => {
                    let mv = notation::parse_move(&board, rest)?;
                    let mut b = board.clone();
                    b.play(mv);
                    off_line = Some(b);
                    show(ply, &off_line, flip);
                }
                other => println!("unknown command '{other}' — type 'help'"),
            }
            Ok(())
        })();
        if let Err(e) = res {
            println!("error: {e}");
        }
    }
    Ok(())
}

/// What the coach is told about where we are, besides the question.
fn position_context(game: &Option<pgn::Game>, ply: usize, off_line: bool, board: &Board) -> String {
    let mut out = String::new();
    if let Some(g) = game {
        out.push_str(&format!("Game: {}\n", g.title()));
        if ply > 0 {
            let start = &g.start;
            let moves: Vec<_> = g.plies[..ply].iter().map(|p| p.mv).collect();
            out.push_str(&format!(
                "Moves so far: {}\n",
                notation::format_line(start, &moves)
            ));
        }
        if off_line {
            out.push_str("(The user has since played other moves on the board; the position below is current.)\n");
        }
    }
    out.push_str(&format!(
        "Current position (FEN): {board}\n{} to move.\n{}",
        trainer_core::engine::color_name(board.side_to_move()),
        board_view::render(board, false, false)
    ));
    out
}

/// `explore`, `explore black`, `explore w what about the queen?`
fn explore_side(rest: &str, side_to_move: cozy_chess::Color) -> (cozy_chess::Color, &str) {
    let (first, tail) = rest.split_once(' ').unwrap_or((rest, ""));
    match first.to_ascii_lowercase().as_str() {
        "white" | "w" => (cozy_chess::Color::White, tail.trim()),
        "black" | "b" => (cozy_chess::Color::Black, tail.trim()),
        _ => (side_to_move, rest),
    }
}

fn bench(
    a: &mut Analyzer,
    llm: &LlmArgs,
    path: &std::path::Path,
    only: Option<&str>,
    out: Option<&std::path::Path>,
    prices: Prices,
    max_cost: f64,
) -> Result<()> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let cases: Vec<BenchCase> =
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    let mut out = match out {
        Some(p) => Some(
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(p)
                .with_context(|| format!("opening {}", p.display()))?,
        ),
        None => None,
    };
    let model = llm.model()?;
    let (mut spent, mut passed, mut run) = (0.0, 0, 0);
    for case in cases
        .iter()
        .filter(|c| only.is_none_or(|o| c.id.contains(o)))
    {
        if spent > max_cost {
            println!("stopping: estimated spend ${spent:.4} passed --max-cost ${max_cost}");
            break;
        }
        let before = parse_fen(&case.fen)?;
        let (cmd, rest) = case.mode.split_once(' ').unwrap_or((&case.mode, ""));
        // "mistake <SAN>": the move is played and the coach explains it from
        // the position after it, as the web page does.
        let mistake = if cmd == "mistake" {
            Some(
                notation::parse_san(&before, rest.trim())
                    .with_context(|| format!("case {}: move '{rest}'", case.id))?,
            )
        } else {
            None
        };
        // `last_move`: the case's position is after it, and questions about
        // "the move just played" go to the position before it.
        let last = match (&case.last_move, mistake) {
            (_, Some(mv)) => Some(mv),
            (Some(san), None) => Some(
                notation::parse_san(&before, san)
                    .with_context(|| format!("case {}: last_move '{san}'", case.id))?,
            ),
            (None, None) => None,
        };
        let mut board = before.clone();
        if let Some(mv) = last {
            board.play(mv);
        }
        // "drift": the case's `moves` are the stretch, played from `fen`.
        let stretch = if cmd == "drift" {
            let line = case
                .moves
                .as_deref()
                .with_context(|| format!("case {}: drift needs `moves`", case.id))?;
            let (mvs, end) = notation::parse_line(&before, line)
                .map_err(|e| anyhow::anyhow!("case {}: moves: {e}", case.id))?;
            board = end;
            Some(mvs)
        } else {
            None
        };
        let mode = match cmd {
            "ask" | "mistake" | "drift" | "summary" => None,
            "plan" => Some(Mode::CheckPlan),
            "explore" => Some(Mode::Explore(explore_side(rest, board.side_to_move()).0)),
            "plans" => Some(Mode::Plans(explore_side(rest, board.side_to_move()).0)),
            m => bail!("case {}: unknown mode '{m}'", case.id),
        };
        let mut context = position_context(&None, 0, false, &board);
        if let (Some(mv), None) = (last, mistake) {
            context = format!(
                "Last move: {}\n{context}",
                notation::format_line(&before, &[mv])
            );
        }
        if !case.context.is_empty() {
            context = format!("Position: {}\n{context}", case.context);
        }
        if let Some(mvs) = &stretch {
            context = format!("Moves: {}\n{context}", notation::format_line(&before, mvs));
        }
        let msg = match (mode, mistake) {
            _ if cmd == "summary" => modes::summary_message(&context, &case.items),
            _ if stretch.is_some() => {
                let mvs = stretch.as_ref().expect("checked");
                let last_ply = mvs.len() - (mvs.len() + 1) % 2;
                let r = a
                    .drift_report(&before, mvs, 1, last_ply)
                    .map_err(|e| anyhow::anyhow!("case {}: {e}", case.id))?;
                modes::drift_message(&context, &r, &case.text)
            }
            (_, Some(mv)) => {
                let b = modes::mistake_bundle(a, &before, mv).map_err(anyhow::Error::msg)?;
                modes::mistake_message(&context, &b, &case.text)
            }
            (None, None) => format!("{context}\nQuestion: {}", case.text),
            (Some(m), None) => {
                modes::compose(a, &context, m, &board, &case.text).map_err(anyhow::Error::msg)?
            }
        };
        let mut s = llm.session()?;
        if cmd == "summary" {
            s.max_tool_rounds = 0;
        }
        // The language instruction's examples are not grounding.
        let mut grounding = msg.clone();
        let lang = case.lang.or(llm.lang).unwrap_or_default();
        let msg = lang.apply(msg);
        let mut tool_calls = Vec::new();
        let mut claim_results: Vec<String> = Vec::new();
        let started = std::time::Instant::now();
        let result = s.ask(
            msg,
            &mut |name, args| {
                trainer_llm::tools::run_with(a, &board, last.map(|m| (&before, m)), name, args)
            },
            &mut |e| match e {
                Event::ToolCall { name, arguments } => {
                    tool_calls.push(serde_json::json!({"name": name, "arguments": arguments}));
                }
                Event::ToolResult { name, result } => {
                    if name == "check_claims" {
                        claim_results.push(result.to_string());
                    }
                    grounding.push('\n');
                    grounding.push_str(result);
                }
                Event::Text(_) => {}
            },
        );
        let seconds = started.elapsed().as_secs_f64();
        let u = s.usage;
        let cost = prices.cost(u);
        spent += cost;
        run += 1;
        let (answer, error) = match result {
            Ok(t) => (t, None),
            Err(e) => (String::new(), Some(e.to_string())),
        };
        let truncated = s.last_finish_reason.as_deref() == Some("length");
        let mut checks = trainer_llm::bench::check(case, &board, &answer, &grounding, truncated);
        let called: Vec<&str> = tool_calls
            .iter()
            .filter_map(|c| c["name"].as_str())
            .collect();
        checks.require_tools(case, &called);
        let results: Vec<&str> = claim_results.iter().map(String::as_str).collect();
        checks.require_verdicts(case, &results);
        let ok = error.is_none() && checks.pass();
        passed += ok as usize;
        println!(
            "{} {:<28} {:>2} tools {:>6}+{:<5} tok ${:.4} {:>5.1}s{}",
            if ok { "PASS" } else { "FAIL" },
            case.id,
            tool_calls.len(),
            u.prompt_tokens,
            u.completion_tokens,
            cost,
            seconds,
            bench_problems(&checks, error.as_deref())
        );
        if let Some(f) = out.as_mut() {
            let line = serde_json::json!({
                "id": case.id, "model": model, "url": llm.active().url, "mode": case.mode,
                "pass": ok, "checks": checks, "error": error, "answer": answer,
                "tool_calls": tool_calls, "prompt_tokens": u.prompt_tokens,
                "completion_tokens": u.completion_tokens,
                "cached_prompt_tokens": u.cached_prompt_tokens,
                "reasoning_tokens": u.reasoning_tokens, "cost_usd": cost, "seconds": seconds,
            });
            writeln!(f, "{line}")?;
        }
        if error.is_some() {
            println!("stopping at the first provider error");
            break;
        }
    }
    println!("{passed}/{run} passed, estimated ${spent:.4} ({model})");
    Ok(())
}

fn bench_problems(c: &trainer_llm::bench::Checks, error: Option<&str>) -> String {
    let mut p = Vec::new();
    if let Some(e) = error {
        p.push(format!("error: {e}"));
    }
    if !c.missing.is_empty() {
        p.push(format!("missing {:?}", c.missing));
    }
    if !c.forbidden.is_empty() {
        p.push(format!("forbidden {:?}", c.forbidden));
    }
    if !c.ungrounded_moves.is_empty() {
        p.push(format!("invented moves {:?}", c.ungrounded_moves));
    }
    if !c.pronouns.is_empty() {
        p.push(format!("pronouns {:?}", c.pronouns));
    }
    if !c.missing_tools.is_empty() {
        p.push(format!("did not call {:?}", c.missing_tools));
    }
    if !c.missing_verdicts.is_empty() {
        p.push(format!("verdicts not given {:?}", c.missing_verdicts));
    }
    if c.truncated {
        p.push("cut off".into());
    }
    if c.wrong_language {
        p.push("not in the case's language".into());
    }
    if p.is_empty() {
        String::new()
    } else {
        format!("  — {}", p.join("; "))
    }
}

fn ask(
    s: &mut Session,
    a: &mut Analyzer,
    board: &Board,
    last: Option<(&Board, cozy_chess::Move)>,
    msg: String,
    llm: &LlmArgs,
    mut rec: coach_log::Recorder,
) -> Result<()> {
    let verbose = llm.llm_verbose;
    let mut started = false;
    let before = s.usage;
    let result = s.ask(
        msg,
        &mut |name, args| trainer_llm::tools::run_with(a, board, last, name, args),
        &mut |e| {
            rec.event(&e);
            match e {
                Event::ToolCall { name, arguments } => {
                    println!("  · {name} {arguments}");
                }
                Event::ToolResult { result, .. } => {
                    if verbose {
                        println!("    → {result}");
                    }
                }
                Event::Text(t) => {
                    if !started {
                        println!();
                        started = true;
                    }
                    print!("{t}");
                    let _ = io::stdout().flush();
                }
            }
        },
    );
    if let Some(path) = &llm.llm_log {
        let prices = llm.prices();
        if let Err(e) = rec.finish(path, s, before, prices, &result) {
            eprintln!("(could not write the coach log: {e:#})");
        }
    }
    let answer = result?;
    println!();
    if answer.trim().is_empty() {
        println!(
            "  (the model returned no answer text, finish reason: {}; try again or another model)",
            s.last_finish_reason.as_deref().unwrap_or("none")
        );
    }
    if s.last_finish_reason.as_deref() == Some("length") {
        println!("  (answer cut off at the token limit; raise --llm-max-tokens)");
    }
    let u = s.usage.since(before);
    if u.prompt_tokens > 0 {
        let prices = llm.prices();
        println!("  ({})", coach_log::usage_text(u, prices));
    }
    Ok(())
}
