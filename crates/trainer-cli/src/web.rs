//! `chess-trainer serve`: the local web UI. One page (`web/index.html`) and
//! the vendored cm-chessboard, all embedded in the binary. Bound to
//! 127.0.0.1; the Host check (DNS rebinding) and JSON-only bodies (CORS
//! preflight) keep other websites from driving the coach on the user's key.

use crate::LlmArgs;
use anyhow::Result;
use axum::extract::{Path, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc::UnboundedSender;
use tokio_stream::wrappers::UnboundedReceiverStream;
use tokio_stream::StreamExt;
use trainer_core::analysis::Analyzer;
use trainer_core::engine::color_name;
use trainer_core::{board_view, notation, pgn, Board};
use trainer_llm::modes::{self, Mode};
use trainer_llm::{Event, Session};

struct App {
    analyzer: Mutex<Analyzer>,
    coach: Mutex<Option<Session>>,
    llm: LlmArgs,
    engine_name: String,
    /// Model for the next question; switching keeps the conversation.
    model: Mutex<String>,
    /// Estimated spend since the server started (USD), and whether some
    /// exchange had no known price.
    spent: Mutex<(f64, bool)>,
}

type Shared = Arc<App>;

macro_rules! asset {
    ($p:literal) => {
        ($p, include_bytes!(concat!("../web/", $p)) as &[u8])
    };
}

const CM: &str = "vendor/cm-chessboard/";
static ASSETS: &[(&str, &[u8])] = &[
    asset!("index.html"),
    asset!("vendor/cm-chessboard/LICENSE"),
    asset!("vendor/cm-chessboard/src/Chessboard.js"),
    asset!("vendor/cm-chessboard/src/model/ChessboardState.js"),
    asset!("vendor/cm-chessboard/src/model/Position.js"),
    asset!("vendor/cm-chessboard/src/model/Extension.js"),
    asset!("vendor/cm-chessboard/src/view/ChessboardView.js"),
    asset!("vendor/cm-chessboard/src/view/VisualMoveInput.js"),
    asset!("vendor/cm-chessboard/src/view/PositionAnimationsQueue.js"),
    asset!("vendor/cm-chessboard/src/lib/Svg.js"),
    asset!("vendor/cm-chessboard/src/lib/Utils.js"),
    asset!("vendor/cm-chessboard/src/extensions/markers/Markers.js"),
    asset!("vendor/cm-chessboard/src/extensions/arrows/Arrows.js"),
    asset!("vendor/cm-chessboard/src/extensions/promotion-dialog/PromotionDialog.js"),
    asset!("vendor/cm-chessboard/assets/chessboard.css"),
    asset!("vendor/cm-chessboard/assets/pieces/standard.svg"),
    asset!("vendor/cm-chessboard/assets/extensions/markers/markers.css"),
    asset!("vendor/cm-chessboard/assets/extensions/markers/markers.svg"),
    asset!("vendor/cm-chessboard/assets/extensions/arrows/arrows.css"),
    asset!("vendor/cm-chessboard/assets/extensions/arrows/arrows.svg"),
    asset!("vendor/cm-chessboard/assets/extensions/promotion-dialog/promotion-dialog.css"),
];

fn content_type(path: &str) -> &'static str {
    match path.rsplit('.').next() {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        _ => "text/plain; charset=utf-8",
    }
}

fn serve_asset(path: &str) -> Response {
    match ASSETS.iter().find(|(p, _)| *p == path) {
        Some((p, body)) => ([(header::CONTENT_TYPE, content_type(p))], *body).into_response(),
        None => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

fn bad(e: impl std::fmt::Display) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({"error": e.to_string()})),
    )
        .into_response()
}

pub fn serve(analyzer: Analyzer, llm: LlmArgs, port: u16) -> Result<()> {
    let engine_name = analyzer.engine_name().to_string();
    let app = Arc::new(App {
        analyzer: Mutex::new(analyzer),
        coach: Mutex::new(None),
        model: Mutex::new(llm.model().unwrap_or_default()),
        llm,
        engine_name,
        spent: Mutex::new((0.0, false)),
    });
    let router = Router::new()
        .route("/", get(|| async { serve_asset("index.html") }))
        .route("/api/info", get(info))
        .route("/api/pgn", post(load_pgn))
        .route("/api/legal", post(legal))
        .route("/api/analyse", post(analyse))
        .route("/api/coach", post(coach))
        .route("/api/forget", post(forget))
        .route("/api/models", get(models))
        .route("/api/model", post(set_model))
        .route(
            "/{*path}",
            get(|Path(p): Path<String>| async move { serve_asset(&p) }),
        )
        .with_state(app)
        .layer(middleware::from_fn_with_state(port, host_check));
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(async move {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
        println!("chess trainer at http://127.0.0.1:{port}/  (Ctrl-C to stop)");
        axum::serve(listener, router).await?;
        Ok(())
    })
}

async fn host_check(State(port): State<u16>, req: Request, next: Next) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");
    if host == format!("127.0.0.1:{port}") || host == format!("localhost:{port}") {
        next.run(req).await
    } else {
        (StatusCode::FORBIDDEN, "unexpected Host header").into_response()
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

async fn info(State(app): State<Shared>) -> Json<Value> {
    let (spent, unpriced) = *lock(&app.spent);
    Json(json!({
        "engine": app.engine_name,
        "model": *lock(&app.model),
        "url": app.llm.llm_url,
        "assets": CM,
        "spent_usd": spent,
        "spent_incomplete": unpriced,
    }))
}

/// Presets with prices, the current model, and the per-question limits.
async fn models(State(app): State<Shared>) -> Json<Value> {
    let current = lock(&app.model).clone();
    Json(json!({
        "current": current,
        "current_prices": app.llm.prices_for(&current),
        "presets": trainer_llm::models::presets(),
        "max_tool_rounds": app.llm.llm_max_tool_rounds,
        "max_tool_calls": app.llm.llm_max_tool_calls,
    }))
}

#[derive(Deserialize)]
struct ModelReq {
    model: String,
}

async fn set_model(State(app): State<Shared>, Json(r): Json<ModelReq>) -> Response {
    let model = r.model.trim().to_string();
    if model.is_empty() {
        return bad("empty model id");
    }
    tokio::task::spawn_blocking(move || {
        // Waits for a running answer to finish, then swaps the provider.
        if let Some(s) = lock(&app.coach).as_mut() {
            s.set_provider(app.llm.provider_for(&model).map_err(|e| e.to_string())?);
        }
        *lock(&app.model) = model.clone();
        Ok::<_, String>(json!({"model": model, "prices": app.llm.prices_for(&model)}))
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|r| r)
    .map_or_else(bad, |v| Json(v).into_response())
}

#[derive(Deserialize)]
struct PgnReq {
    pgn: String,
}

async fn load_pgn(Json(r): Json<PgnReq>) -> Response {
    let games = match pgn::parse_games(&r.pgn) {
        Ok(g) => g,
        Err(e) => return bad(e),
    };
    let games: Vec<Value> = games
        .iter()
        .map(|g| {
            let mut b = g.start.clone();
            let plies: Vec<Value> = g
                .plies
                .iter()
                .map(|p| {
                    b.play(p.mv);
                    json!({"san": p.san, "uci": p.uci, "fen_after": b.to_string(), "comment": p.comment})
                })
                .collect();
            json!({"title": g.title(), "start_fen": g.start.to_string(), "result": g.result, "plies": plies})
        })
        .collect();
    Json(json!({ "games": games })).into_response()
}

fn parse_fen(fen: &str) -> Result<Board, String> {
    fen.parse::<Board>()
        .map_err(|e| format!("bad FEN '{fen}': {e:?}"))
}

#[derive(Deserialize)]
struct FenReq {
    fen: String,
    #[serde(default)]
    lines: Option<usize>,
}

/// Legal moves with their SAN and resulting FEN, so the page needs no chess logic.
async fn legal(Json(r): Json<FenReq>) -> Response {
    let board = match parse_fen(&r.fen) {
        Ok(b) => b,
        Err(e) => return bad(e),
    };
    let moves: Vec<Value> = notation::legal_moves(&board)
        .into_iter()
        .map(|mv| {
            let uci = notation::uci(&board, mv);
            let mut after = board.clone();
            after.play(mv);
            json!({
                "uci": uci, "from": &uci[0..2], "to": &uci[2..4],
                "san": notation::san(&board, mv), "fen_after": after.to_string(),
            })
        })
        .collect();
    let status = match board.status() {
        cozy_chess::GameStatus::Won => Some("checkmate"),
        cozy_chess::GameStatus::Drawn => Some("draw"),
        cozy_chess::GameStatus::Ongoing => None,
    };
    Json(json!({
        "fen": board.to_string(),
        "side_to_move": color_name(board.side_to_move()),
        "status": status,
        "moves": moves,
    }))
    .into_response()
}

async fn analyse(State(app): State<Shared>, Json(r): Json<FenReq>) -> Response {
    let board = match parse_fen(&r.fen) {
        Ok(b) => b,
        Err(e) => return bad(e),
    };
    let res = tokio::task::spawn_blocking(move || {
        let mut a = app.analyzer.lock().unwrap_or_else(|p| p.into_inner());
        let lines = trainer_llm::tools::engine_lines(&mut a, &board, r.lines.unwrap_or(3))?;
        // First moves in UCI, for arrows on the board.
        let firsts: Vec<String> = a
            .analyse(&board, r.lines.unwrap_or(3).clamp(1, 5))
            .map_err(|e| e.to_string())?
            .lines
            .iter()
            .map(|l| {
                l.moves
                    .first()
                    .map(|&m| notation::uci(&board, m))
                    .unwrap_or_default()
            })
            .collect();
        let mut v = serde_json::to_value(&lines).map_err(|e| e.to_string())?;
        for (line, uci) in v["lines"].as_array_mut().into_iter().flatten().zip(firsts) {
            line["first_uci"] = json!(uci);
        }
        Ok::<_, String>(v)
    })
    .await;
    match res {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => bad(e),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
struct CoachReq {
    start_fen: String,
    /// UCI moves from `start_fen` to the current position.
    #[serde(default)]
    moves: Vec<String>,
    /// How many of `moves` are the game's; the rest the user tried.
    #[serde(default)]
    game_moves: Option<usize>,
    #[serde(default)]
    title: Option<String>,
    /// `ask`, `plan`, `explore`.
    mode: String,
    /// For explore: `white` / `black`; default the side to move.
    #[serde(default)]
    side: Option<String>,
    #[serde(default)]
    text: String,
}

fn context(r: &CoachReq, start: &Board, moves: &[cozy_chess::Move], board: &Board) -> String {
    let mut out = String::new();
    if let Some(t) = r.title.as_deref().filter(|t| !t.is_empty()) {
        out.push_str(&format!("Game: {t}\n"));
    }
    let g = r.game_moves.unwrap_or(moves.len()).min(moves.len());
    if g > 0 {
        out.push_str(&format!(
            "Moves so far: {}\n",
            notation::format_line(start, &moves[..g])
        ));
    }
    if g < moves.len() {
        let mut b = start.clone();
        for &m in &moves[..g] {
            b.play(m);
        }
        out.push_str(&format!(
            "The user then left the game line and played: {}\n",
            notation::format_line(&b, &moves[g..])
        ));
    }
    out.push_str(&format!(
        "Current position (FEN): {board}\n{} to move.\n{}",
        color_name(board.side_to_move()),
        board_view::render(board, false, false)
    ));
    out
}

fn send(tx: &UnboundedSender<SseEvent>, name: &str, data: Value) {
    let _ = tx.send(SseEvent::default().event(name).data(data.to_string()));
}

/// Streams the coach's work as server-sent events: `status`, `tool_call`,
/// `tool_result`, `text`, then `done` or `error`.
async fn coach(State(app): State<Shared>, Json(r): Json<CoachReq>) -> Response {
    let start = match parse_fen(&r.start_fen) {
        Ok(b) => b,
        Err(e) => return bad(e),
    };
    let mut board = start.clone();
    let mut moves = Vec::new();
    for u in &r.moves {
        match notation::parse_uci(&board, u) {
            Ok(m) => {
                moves.push(m);
                board.play(m);
            }
            Err(e) => return bad(e),
        }
    }
    let mode = match r.mode.as_str() {
        "ask" => None,
        "plan" => Some(Mode::CheckPlan),
        "explore" => Some(Mode::Explore(match r.side.as_deref() {
            Some("white") => cozy_chess::Color::White,
            Some("black") => cozy_chess::Color::Black,
            _ => board.side_to_move(),
        })),
        m => return bad(format!("unknown mode '{m}'")),
    };
    if mode.is_none() && r.text.trim().is_empty() {
        return bad("ask needs a question");
    }
    let ctx = context(&r, &start, &moves, &board);
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::task::spawn_blocking(move || {
        if let Err(e) = run_coach(&app, &tx, &board, &ctx, mode, &r.text) {
            send(&tx, "error", json!({ "message": e }));
        }
    });
    let stream = UnboundedReceiverStream::new(rx).map(Ok::<_, Infallible>);
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

fn run_coach(
    app: &App,
    tx: &UnboundedSender<SseEvent>,
    board: &Board,
    ctx: &str,
    mode: Option<Mode>,
    text: &str,
) -> Result<(), String> {
    let mut coach = lock(&app.coach);
    let model = lock(&app.model).clone();
    if model.is_empty() {
        return Err("choose a model first".into());
    }
    if coach.is_none() {
        *coach = Some(app.llm.session_for(&model).map_err(|e| e.to_string())?);
    }
    let s = coach.as_mut().expect("just set");
    // The engine is locked per use, not for the whole answer, so the engine
    // panel keeps working while the model writes.
    let engine = || app.analyzer.lock().unwrap_or_else(|p| p.into_inner());
    let msg = match mode {
        None => format!("{ctx}\nQuestion: {text}"),
        Some(m) => {
            send(tx, "status", json!({"message": "analysing the position…"}));
            let b = modes::bundle(&mut engine(), board, m)?;
            modes::message(ctx, m, board, &b, text)
        }
    };
    let before = s.usage;
    let mut rec = crate::coach_log::Recorder::new(
        "serve",
        &crate::coach_log::mode_label(mode),
        board.to_string(),
        text,
        &msg,
    );
    let result = s.ask(
        msg,
        &mut |name, args| trainer_llm::tools::run(&mut engine(), board, name, args),
        &mut |e| {
            rec.event(&e);
            match e {
                Event::ToolCall { name, arguments } => send(
                    tx,
                    "tool_call",
                    json!({"name": name, "arguments": arguments}),
                ),
                Event::ToolResult { name, result } => {
                    send(tx, "tool_result", json!({"name": name, "result": result}))
                }
                Event::Text(t) => send(tx, "text", json!({ "text": t })),
            }
        },
    );
    let prices = app.llm.prices_for(&model);
    let u = s.usage.since(before);
    let cost = prices.map(|p| p.cost(u));
    let (spent, unpriced) = {
        let mut sp = lock(&app.spent);
        match cost {
            Some(c) => sp.0 += c,
            None => sp.1 = true,
        }
        *sp
    };
    if let Some(path) = &app.llm.llm_log {
        if let Err(e) = rec.finish(path, s, before, prices, &result) {
            eprintln!("could not write the coach log: {e:#}");
        }
    }
    let answer = result.map_err(|e| e.to_string())?;
    send(
        tx,
        "done",
        json!({
            "empty": answer.trim().is_empty(),
            "finish_reason": s.last_finish_reason,
            "prompt_tokens": u.prompt_tokens,
            "completion_tokens": u.completion_tokens,
            "cached_prompt_tokens": u.cached_prompt_tokens,
            "reasoning_tokens": u.reasoning_tokens,
            "cost_usd": cost,
            "spent_usd": spent,
            "spent_incomplete": unpriced,
            "truncated": s.last_finish_reason.as_deref() == Some("length"),
            "model": model,
        }),
    );
    Ok(())
}

async fn forget(State(app): State<Shared>, Json(_): Json<Value>) -> Json<Value> {
    if let Some(s) = app.coach.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
        s.forget();
    }
    Json(json!({"ok": true}))
}
