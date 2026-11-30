//! `chess-trainer serve`: the local web UI. One page (`web/index.html`) and
//! the vendored cm-chessboard, all embedded in the binary. Bound to
//! 127.0.0.1; the Host check (DNS rebinding) and JSON-only bodies (CORS
//! preflight) keep other websites from driving the coach on the user's key.

use crate::settings::{self, Endpoint, PROVIDERS};
use crate::{env_var, LlmArgs};
use anyhow::Result;
use axum::extract::{Path, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc::UnboundedSender;
use tokio_stream::wrappers::UnboundedReceiverStream;
use tokio_stream::StreamExt;
use trainer_core::analysis::Analyzer;
use trainer_core::engine::color_name;
use trainer_core::engine::{Engine, Limit};
use trainer_core::{board_view, notation, pgn, Board};
use trainer_llm::modes::{self, Mode};
use trainer_llm::{Event, Session};

struct App {
    /// None until an engine is found or downloaded; never None again after.
    analyzer: Mutex<Option<Analyzer>>,
    limit: Limit,
    coach: Mutex<Option<Session>>,
    llm: LlmArgs,
    engine_name: Mutex<Option<String>>,
    install: Mutex<InstallState>,
    /// Provider and model for the next question; switching keeps the
    /// conversation. Lock order: `coach` before `ep`.
    ep: Mutex<Endpoint>,
    /// Number of the latest engine-panel request; a queued request that is
    /// no longer the latest is skipped instead of searched.
    analyse_gen: std::sync::atomic::AtomicU64,
    /// Estimated spend since the server started (USD), and whether some
    /// exchange had no known price.
    spent: Mutex<(f64, bool)>,
}

type Shared = Arc<App>;

#[derive(Serialize, Default, Clone)]
struct InstallState {
    running: bool,
    done: u64,
    total: u64,
    error: Option<String>,
    installed: Option<String>,
}

/// The engine, locked; only made after checking that there is one.
struct EngineGuard<'a>(std::sync::MutexGuard<'a, Option<Analyzer>>);

impl std::ops::Deref for EngineGuard<'_> {
    type Target = Analyzer;
    fn deref(&self) -> &Analyzer {
        self.0.as_ref().expect("engine checked before use")
    }
}

impl std::ops::DerefMut for EngineGuard<'_> {
    fn deref_mut(&mut self) -> &mut Analyzer {
        self.0.as_mut().expect("engine checked before use")
    }
}

const NO_ENGINE: &str = "no chess engine yet: download Stockfish from the engine panel";

impl App {
    fn has_engine(&self) -> bool {
        lock(&self.analyzer).is_some()
    }

    fn engine(&self) -> EngineGuard<'_> {
        EngineGuard(lock(&self.analyzer))
    }
}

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

pub fn serve(
    analyzer: Option<Analyzer>,
    limit: Limit,
    llm: LlmArgs,
    port: u16,
    open: bool,
) -> Result<()> {
    let url = format!("http://127.0.0.1:{port}/");
    let listener = match std::net::TcpListener::bind(("127.0.0.1", port)) {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            // Started twice (e.g. a second double-click): show the running one.
            if already_running(port) {
                println!("chess trainer is already running at {url}");
                if open {
                    open_browser(&url);
                }
                return Ok(());
            }
            anyhow::bail!("port {port} is in use by another program; try --port");
        }
        Err(e) => return Err(e.into()),
    };
    listener.set_nonblocking(true)?;
    let engine_name = analyzer.as_ref().map(|a| a.engine_name().to_string());
    let app = Arc::new(App {
        analyzer: Mutex::new(analyzer),
        limit,
        coach: Mutex::new(None),
        ep: Mutex::new(llm.active().clone()),
        analyse_gen: std::sync::atomic::AtomicU64::new(0),
        llm,
        engine_name: Mutex::new(engine_name),
        install: Mutex::new(InstallState::default()),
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
        .route("/api/models/update", post(update_models))
        .route("/api/settings", get(get_settings).post(save_settings))
        .route("/api/settings/test", post(test_settings))
        .route("/api/settings/detect", get(detect))
        .route("/api/engine/offer", get(engine_offer))
        .route("/api/engine/install", post(engine_install))
        .route("/api/engine/status", get(engine_status))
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
        let listener = tokio::net::TcpListener::from_std(listener)?;
        println!("chess trainer at {url}  (Ctrl-C to stop)");
        if open {
            open_browser(&url);
        }
        axum::serve(listener, router).await?;
        Ok(())
    })
}

/// Is our own server answering on this port?
fn already_running(port: u16) -> bool {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(2)))
        .build()
        .into();
    agent
        .get(&format!("http://127.0.0.1:{port}/api/info"))
        .call()
        .ok()
        .and_then(|mut r| r.body_mut().read_to_string().ok())
        .is_some_and(|t| t.contains("\"assets\""))
}

fn open_browser(url: &str) {
    let r = if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(url).spawn()
    } else if cfg!(windows) {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn()
    } else {
        std::process::Command::new("xdg-open").arg(url).spawn()
    };
    if r.is_err() {
        println!("open {url} in your browser");
    }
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
    let ep = lock(&app.ep).clone();
    Json(json!({
        "engine": *lock(&app.engine_name),
        "needs_setup": ep.model.is_none()
            || (ep.key.is_none() && settings::kind(&ep.provider).is_some_and(|k| k.needs_key)),
        "provider": ep.provider,
        "model": ep.model,
        "assets": CM,
        "spent_usd": spent,
        "spent_incomplete": unpriced,
    }))
}

async fn blocking_json<F>(f: F) -> Response
where
    F: FnOnce() -> Result<Value, String> + Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r)
        .map_or_else(bad, |v| Json(v).into_response())
}

/// Models to choose from: the presets (with prices) for Fireworks, else
/// what the provider's `/models` lists. Plus the per-question limits.
async fn models(State(app): State<Shared>) -> Response {
    blocking_json(move || {
        let ep = lock(&app.ep).clone();
        let current = ep.model.clone().unwrap_or_default();
        let (presets, available) = if ep.provider == "fireworks" {
            (trainer_llm::models::presets(), Vec::new())
        } else {
            let mut list = trainer_llm::openai::list_models(
                &ep.url,
                ep.key.as_deref(),
                std::time::Duration::from_secs(3),
            )
            .unwrap_or_default();
            list.truncate(500);
            (Vec::new(), list)
        };
        Ok(json!({
            "provider": ep.provider,
            "provider_label": settings::kind(&ep.provider).map(|k| k.label),
            "current": current,
            "current_prices": app.llm.prices_for(&ep, &current),
            "presets": presets,
            "catalog_updated": trainer_llm::models::current().updated,
            "available": available,
            "max_tool_rounds": app.llm.llm_max_tool_rounds,
            "max_tool_calls": app.llm.llm_max_tool_calls,
        }))
    })
    .await
}

#[derive(Deserialize)]
struct ModelReq {
    model: String,
}

/// Swap the coach's provider (or drop the session if the new one cannot be
/// built, e.g. no key), then make `ep` current. Waits for a running answer.
fn apply(app: &App, ep: Endpoint) -> Option<String> {
    let mut coach = lock(&app.coach);
    let warning = match &ep.model {
        Some(m) => match app.llm.provider_for(&ep, m) {
            Ok(p) => {
                if let Some(s) = coach.as_mut() {
                    s.set_provider(p);
                }
                None
            }
            Err(e) => {
                *coach = None;
                Some(e.to_string())
            }
        },
        None => Some("no model chosen yet".into()),
    };
    *lock(&app.ep) = ep;
    warning
}

async fn set_model(State(app): State<Shared>, Json(r): Json<ModelReq>) -> Response {
    let model = r.model.trim().to_string();
    if model.is_empty() {
        return bad("empty model id");
    }
    blocking_json(move || {
        let mut ep = lock(&app.ep).clone();
        ep.model = Some(model.clone());
        if let Some(w) = apply(&app, ep.clone()) {
            return Err(w);
        }
        // Remember the choice when it is the provider saved in Settings.
        let mut saved = settings::load();
        if saved.provider.as_deref() == Some(ep.provider.as_str()) {
            saved
                .providers
                .entry(ep.provider.clone())
                .or_default()
                .model = Some(model.clone());
            let _ = settings::save(&saved);
        }
        Ok(json!({"model": model, "prices": app.llm.prices_for(&ep, &model)}))
    })
    .await
}

/// Every provider with its saved URL and model, and whether a key is set
/// (only its last characters, never the key itself, go to the page).
async fn get_settings(State(app): State<Shared>) -> Json<Value> {
    let saved = settings::load();
    let ep = lock(&app.ep).clone();
    let providers: Vec<Value> = PROVIDERS
        .iter()
        .map(|k| {
            let e = saved.endpoint(k.id, &env_var);
            json!({
                "id": k.id,
                "label": k.label,
                "default_url": k.default_url,
                "url_editable": k.url_editable,
                "needs_key": k.needs_key,
                "key_env": k.key_env,
                "url": e.url,
                "model": e.model,
                "key": {
                    "set": e.key.is_some(),
                    "hint": e.key.as_deref().map(settings::key_hint),
                    "source": e.key_source,
                },
            })
        })
        .collect();
    Json(json!({
        "active": ep.provider,
        "active_url": ep.url,
        "active_model": ep.model,
        "providers": providers,
        "path": settings::path(),
        "from_flags": app.llm.llm_url.is_some(),
    }))
}

#[derive(Deserialize)]
struct SettingsReq {
    provider: String,
    #[serde(default)]
    url: Option<String>,
    /// A new key; absent or empty keeps the saved one.
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    clear_key: bool,
    #[serde(default)]
    model: Option<String>,
}

fn nonempty(s: Option<String>) -> Option<String> {
    s.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

/// The URL for a request: only local/custom providers take one from the page.
fn request_url(k: &settings::ProviderKind, url: Option<String>) -> Result<String, String> {
    if !k.url_editable {
        return Ok(k.default_url.to_string());
    }
    let url = nonempty(url).unwrap_or_default();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err("the URL must start with http:// or https://".into());
    }
    Ok(url.trim_end_matches('/').to_string())
}

async fn save_settings(State(app): State<Shared>, Json(r): Json<SettingsReq>) -> Response {
    blocking_json(move || {
        let k = settings::kind(&r.provider).ok_or("unknown provider")?;
        let url = request_url(k, r.url)?;
        let mut saved = settings::load();
        let entry = saved.providers.entry(k.id.to_string()).or_default();
        if entry.url.as_deref().is_some_and(|u| u != url) && k.url_editable {
            // A key saved for another URL must not follow the new one.
            entry.key = None;
        }
        if k.url_editable {
            entry.url = Some(url);
        }
        if r.clear_key {
            entry.key = None;
        } else if let Some(key) = nonempty(r.key) {
            entry.key = Some(key);
        }
        entry.model = nonempty(r.model);
        saved.provider = Some(k.id.to_string());
        let path = settings::save(&saved).map_err(|e| format!("{e:#}"))?;
        let ep = saved.endpoint(k.id, &env_var);
        let warning = apply(&app, ep);
        Ok(json!({"saved": path, "warning": warning}))
    })
    .await
}

/// `GET /models` with the given (or saved) key: checks URL and key.
async fn test_settings(Json(r): Json<SettingsReq>) -> Response {
    blocking_json(move || {
        let k = settings::kind(&r.provider).ok_or("unknown provider")?;
        let url = request_url(k, r.url)?;
        let saved = settings::load().endpoint(k.id, &env_var);
        let key = nonempty(r.key).or(if saved.url == url { saved.key } else { None });
        if key.is_none() && k.needs_key {
            return Err(format!("enter an API key for {}", k.label));
        }
        let models =
            trainer_llm::openai::list_models(&url, key.as_deref(), std::time::Duration::from_secs(10))
                .map_err(|e| e.to_string())?;
        Ok(json!({"count": models.len(), "models": models.into_iter().take(500).collect::<Vec<_>>()}))
    })
    .await
}

async fn update_models(Json(_): Json<Value>) -> Response {
    blocking_json(|| {
        let (date, changed) = settings::update_models().map_err(|e| format!("{e:#}"))?;
        Ok(json!({"updated": date, "changed": changed}))
    })
    .await
}

/// What `install` would download for this computer (asks GitHub).
async fn engine_offer() -> Response {
    blocking_json(|| {
        let (_, offer) = crate::stockfish::offer().map_err(|e| format!("{e:#}"))?;
        serde_json::to_value(offer).map_err(|e| e.to_string())
    })
    .await
}

/// Starts the download in the background; the page polls `/api/engine/status`.
async fn engine_install(State(app): State<Shared>, Json(_): Json<Value>) -> Response {
    {
        let mut st = lock(&app.install);
        if st.running {
            return Json(json!({"started": false})).into_response();
        }
        *st = InstallState {
            running: true,
            ..InstallState::default()
        };
    }
    std::thread::spawn(move || {
        let result = crate::stockfish::install(&|done, total| {
            let mut st = lock(&app.install);
            st.done = done;
            st.total = total;
        })
        .and_then(|path| {
            let engine = Engine::start(&path)?;
            let name = engine.name.clone();
            *lock(&app.analyzer) = Some(Analyzer::new(engine, app.limit));
            *lock(&app.engine_name) = Some(name.clone());
            Ok(format!("{name} at {}", path.display()))
        });
        let mut st = lock(&app.install);
        st.running = false;
        match result {
            Ok(s) => st.installed = Some(s),
            Err(e) => st.error = Some(format!("{e:#}")),
        }
    });
    Json(json!({"started": true})).into_response()
}

async fn engine_status(State(app): State<Shared>) -> Json<InstallState> {
    Json(lock(&app.install).clone())
}

async fn detect() -> Response {
    blocking_json(|| {
        Ok(json!({"servers": settings::detect_local(std::time::Duration::from_millis(800))}))
    })
    .await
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
    use std::sync::atomic::Ordering;
    let mine = app.analyse_gen.fetch_add(1, Ordering::SeqCst) + 1;
    let res = tokio::task::spawn_blocking(move || {
        if !app.has_engine() {
            return Err(NO_ENGINE.to_string());
        }
        let mut a = app.engine();
        // Stepping fast through a game queues requests behind the engine;
        // only the newest is worth a search.
        if app.analyse_gen.load(Ordering::SeqCst) != mine {
            return Ok(json!({"skipped": true}));
        }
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
    let ep = lock(&app.ep).clone();
    let Some(model) = ep.model.clone() else {
        return Err(
            "no model chosen: open Settings (top right) to pick a provider and model".into(),
        );
    };
    if coach.is_none() {
        *coach = Some(
            app.llm
                .session_for(&ep, &model)
                .map_err(|e| e.to_string())?,
        );
    }
    let s = coach.as_mut().expect("just set");
    // The engine is locked per use, not for the whole answer, so the engine
    // panel keeps working while the model writes.
    if !app.has_engine() {
        return Err(NO_ENGINE.into());
    }
    let engine = || app.engine();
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
    let prices = app.llm.prices_for(&ep, &model);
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
