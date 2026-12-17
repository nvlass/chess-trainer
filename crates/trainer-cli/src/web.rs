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
use trainer_core::analysis::{Analyzer, Verdict};
use trainer_core::engine::color_name;
use trainer_core::engine::{Engine, Limit};
use trainer_core::{board_view, drift, notation, pgn, Board};
use trainer_llm::lang::Lang;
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
    /// Interface and answer language: `--lang`, else the saved setting.
    lang: Mutex<Lang>,
    /// The trainer's side in play: a second engine process with a strength
    /// limit, so the analyzer keeps full strength; started on first use.
    opponent: Mutex<Option<(Engine, Option<u32>)>>,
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
    asset!("i18n/el.js"),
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
        lang: Mutex::new(llm.lang()),
        analyse_gen: std::sync::atomic::AtomicU64::new(0),
        llm,
        engine_name: Mutex::new(engine_name),
        install: Mutex::new(InstallState::default()),
        spent: Mutex::new((0.0, false)),
        opponent: Mutex::new(None),
    });
    let router = Router::new()
        .route("/", get(|| async { serve_asset("index.html") }))
        .route("/api/info", get(info))
        .route("/api/pgn", post(load_pgn))
        .route("/api/pgn/export", post(export_pgn))
        .route("/api/library", get(library_list))
        .route("/api/library/open", post(library_open))
        .route("/api/library/save", post(library_save))
        .route("/api/library/trash", post(library_trash))
        .route("/api/library/move", post(library_move))
        .route("/api/library/folder", post(library_folder))
        .route("/api/legal", post(legal))
        .route("/api/analyse", post(analyse))
        .route("/api/coach", post(coach))
        .route("/api/explain/estimate", post(explain_estimate))
        .route("/api/review", post(review))
        .route("/api/play/reply", post(play_reply))
        .route("/api/play/judge", post(play_judge))
        .route("/api/forget", post(forget))
        .route("/api/models", get(models))
        .route("/api/model", post(set_model))
        .route("/api/models/update", post(update_models))
        .route("/api/settings", get(get_settings).post(save_settings))
        .route("/api/language", post(set_language))
        .route("/api/layout", post(set_layout))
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
        "os": std::env::consts::OS,
        "spent_usd": spent,
        "spent_incomplete": unpriced,
        "language": *lock(&app.lang),
        "languages": Lang::ALL,
        "layout": settings::load().layout.unwrap_or_else(|| settings::LAYOUTS[0].into()),
    }))
}

#[derive(Deserialize)]
struct LayoutReq {
    layout: String,
}

/// The page layout chosen in Settings; applied by the page at once.
async fn set_layout(Json(r): Json<LayoutReq>) -> Response {
    blocking_json(move || {
        if !settings::LAYOUTS.contains(&r.layout.as_str()) {
            return Err(format!("unknown layout '{}'", r.layout));
        }
        let mut saved = settings::load();
        saved.layout = Some(r.layout.clone()).filter(|l| l != settings::LAYOUTS[0]);
        settings::save(&saved).map_err(|e| format!("{e:#}"))?;
        Ok(json!({"layout": r.layout}))
    })
    .await
}

#[derive(Deserialize)]
struct LanguageReq {
    language: Lang,
}

/// The page's language selector: used for the next answer and saved.
async fn set_language(State(app): State<Shared>, Json(r): Json<LanguageReq>) -> Response {
    blocking_json(move || {
        *lock(&app.lang) = r.language;
        let mut saved = settings::load();
        saved.language = Some(r.language).filter(|l| *l != Lang::En);
        settings::save(&saved).map_err(|e| format!("{e:#}"))?;
        Ok(json!({"language": r.language}))
    })
    .await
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
        let mut v = serde_json::to_value(offer).map_err(|e| e.to_string())?;
        v["last_error"] = json!(crate::stockfish::last_error());
        Ok(v)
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

/// A move-tree node for the page: the move with the position after it.
fn node_json(board: &Board, p: &pgn::Ply) -> Value {
    let mut after = board.clone();
    after.play(p.mv);
    let variations: Vec<Value> = p
        .variations
        .iter()
        .map(|v| line_json(board.clone(), v))
        .collect();
    json!({
        "san": p.san, "uci": p.uci, "fen_after": after.to_string(),
        "comment": p.comment, "pre_comment": p.pre_comment, "nags": p.nags,
        "variations": variations,
    })
}

fn line_json(mut board: Board, line: &[pgn::Ply]) -> Value {
    Value::Array(
        line.iter()
            .map(|p| {
                let n = node_json(&board, p);
                board.play(p.mv);
                n
            })
            .collect(),
    )
}

fn games_json(games: &[pgn::Game]) -> Vec<Value> {
    games
        .iter()
        .map(|g| {
            json!({
                "title": g.title(), "start_fen": g.start.to_string(), "result": g.result,
                "headers": g.headers, "initial_comment": g.initial_comment,
                "plies": line_json(g.start.clone(), &g.plies),
            })
        })
        .collect()
}

async fn load_pgn(Json(r): Json<PgnReq>) -> Response {
    match pgn::parse_games(&r.pgn) {
        Ok(g) => Json(json!({ "games": games_json(&g) })).into_response(),
        Err(e) => bad(e),
    }
}

/// A coach exchange attached to a move, written into its comment.
#[derive(Deserialize)]
struct NoteReq {
    #[serde(default)]
    model: String,
    #[serde(default)]
    mode: String,
    #[serde(default)]
    question: String,
    answer: String,
}

#[derive(Deserialize)]
struct NodeReq {
    uci: String,
    #[serde(default)]
    comment: Option<String>,
    #[serde(default)]
    pre_comment: Option<String>,
    #[serde(default)]
    nags: Vec<u16>,
    /// White's point of view, as the engine panel shows it.
    #[serde(default)]
    eval_white: Option<Value>,
    #[serde(default)]
    notes: Vec<NoteReq>,
    #[serde(default)]
    variations: Vec<Vec<NodeReq>>,
}

#[derive(Deserialize)]
struct ExportReq {
    start_fen: String,
    #[serde(default)]
    headers: Vec<(String, String)>,
    #[serde(default)]
    result: Option<String>,
    #[serde(default)]
    initial_comment: Option<String>,
    /// Coach answers asked at the start position.
    #[serde(default)]
    initial_notes: Vec<NoteReq>,
    plies: Vec<NodeReq>,
}

/// Drops `[%eval …]` commands, replaced by a fresh one.
fn without_eval(c: &str) -> String {
    let mut out = String::new();
    let mut rest = c;
    while let Some(i) = rest.find("[%eval") {
        out.push_str(&rest[..i]);
        rest = rest[i..].find(']').map_or("", |j| &rest[i + j + 1..]);
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The first `[%eval …]` in a comment, as written.
fn eval_in(c: &str) -> Option<String> {
    let i = c.find("[%eval")?;
    let j = c[i..].find(']')?;
    Some(c[i..=i + j].to_string())
}

/// `[%eval 0.31]` / `[%eval #-3]`, White's point of view.
fn eval_command(e: &Value) -> Option<String> {
    if let Some(m) = e.get("mate_in").and_then(Value::as_i64) {
        return Some(format!("[%eval #{m}]"));
    }
    e.get("pawns")
        .and_then(Value::as_f64)
        .map(|p| format!("[%eval {p:.2}]"))
}

/// Coach answers are Markdown; PGN viewers show plain text.
fn plain(md: &str) -> String {
    md.lines()
        .map(|l| {
            let l = l.trim_start_matches('#').trim();
            l.replace("**", "").replace("__", "").replace('`', "")
        })
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn note_text(n: &NoteReq) -> String {
    let model = n.model.rsplit('/').next().unwrap_or(&n.model);
    let who = if model.is_empty() {
        "Coach".to_string()
    } else {
        format!("Coach ({model})")
    };
    let asked = match (n.mode.as_str(), n.question.trim()) {
        ("" | "ask", "") => String::new(),
        ("" | "ask", q) => format!(", asked \"{}\"", plain(q)),
        (m, "") => format!(", {m}"),
        (m, q) => format!(", {m}: \"{}\"", plain(q)),
    };
    format!("{who}{asked}: {}", plain(&n.answer))
}

fn build_line(mut board: Board, nodes: &[NodeReq]) -> Result<Vec<pgn::Ply>, String> {
    let mut out = Vec::new();
    for n in nodes {
        let mv = notation::parse_move(&board, &n.uci)
            .map_err(|e| format!("move {} in {}: {e}", n.uci, board))?;
        let mut p = pgn::Ply::new(&board, mv);
        let mut parts: Vec<String> = Vec::new();
        // The eval goes first: a fresh one from the engine panel, else one
        // the comment already had (loaded games keep it in the text).
        let eval = n
            .eval_white
            .as_ref()
            .and_then(eval_command)
            .or_else(|| n.comment.as_deref().and_then(eval_in));
        let comment = n.comment.as_deref().map(without_eval);
        parts.extend(eval);
        parts.extend(comment.filter(|c| !c.is_empty()));
        parts.extend(n.notes.iter().map(note_text));
        p.comment = (!parts.is_empty()).then(|| parts.join(" "));
        p.pre_comment = n.pre_comment.clone().filter(|c| !c.trim().is_empty());
        p.nags = n.nags.clone();
        p.variations = n
            .variations
            .iter()
            .map(|v| build_line(board.clone(), v))
            .collect::<Result<_, _>>()?;
        board.play(mv);
        out.push(p);
    }
    Ok(out)
}

/// The page's move tree (with coach notes and evals) as PGN text.
fn export_text(r: ExportReq) -> Result<String, String> {
    let start = parse_fen(&r.start_fen)?;
    let plies = build_line(start.clone(), &r.plies)?;
    let mut headers: Vec<(String, String)> = r
        .headers
        .into_iter()
        .filter(|(k, _)| !k.eq_ignore_ascii_case("Annotator"))
        .collect();
    headers.push((
        "Annotator".into(),
        "chess-trainer (Stockfish + LLM coach)".into(),
    ));
    let initial: Vec<String> = r
        .initial_comment
        .into_iter()
        .filter(|c| !c.trim().is_empty())
        .chain(r.initial_notes.iter().map(note_text))
        .collect();
    let g = pgn::Game {
        headers,
        start,
        plies,
        result: r.result,
        initial_comment: (!initial.is_empty()).then(|| initial.join(" ")),
    };
    Ok(pgn::write_game(&g))
}

async fn export_pgn(Json(r): Json<ExportReq>) -> Response {
    match export_text(r) {
        Ok(t) => Json(json!({"pgn": t})).into_response(),
        Err(e) => bad(e),
    }
}

fn library_root() -> Result<std::path::PathBuf, String> {
    crate::library::root().ok_or_else(|| "no data directory for the library".to_string())
}

async fn library_list() -> Response {
    blocking_json(|| {
        let root = library_root()?;
        Ok(json!({
            "root": root,
            "entries": crate::library::list(&root),
            "folders": crate::library::folders(&root),
        }))
    })
    .await
}

#[derive(Deserialize)]
struct LibIdReq {
    id: String,
}

async fn library_open(Json(r): Json<LibIdReq>) -> Response {
    blocking_json(move || {
        let root = library_root()?;
        let (text, modified) = crate::library::read(&root, &r.id).map_err(|e| format!("{e:#}"))?;
        let games = pgn::parse_games(&text).map_err(|e| e.to_string())?;
        Ok(json!({"id": r.id, "modified": modified, "games": games_json(&games)}))
    })
    .await
}

#[derive(Deserialize)]
struct LibSaveReq {
    /// The library game being edited; absent for a new one.
    #[serde(default)]
    id: Option<String>,
    /// `modified` from when it was opened or last saved.
    #[serde(default)]
    modified: Option<u64>,
    /// For a new file: its name and folder.
    #[serde(default)]
    title: String,
    #[serde(default)]
    folder: String,
    game: ExportReq,
}

async fn library_save(Json(r): Json<LibSaveReq>) -> Response {
    blocking_json(move || {
        let root = library_root()?;
        let text = export_text(r.game)?;
        let s = crate::library::save(
            &root,
            r.id.as_deref(),
            r.modified,
            &r.title,
            &r.folder,
            &text,
        )
        .map_err(|e| format!("{e:#}"))?;
        Ok(json!({"id": s.id, "modified": s.modified, "copied": s.copied}))
    })
    .await
}

#[derive(Deserialize)]
struct LibMoveReq {
    id: String,
    name: String,
    #[serde(default)]
    folder: String,
}

async fn library_move(Json(r): Json<LibMoveReq>) -> Response {
    blocking_json(move || {
        let root = library_root()?;
        let id = crate::library::move_game(&root, &r.id, &r.name, &r.folder)
            .map_err(|e| format!("{e:#}"))?;
        Ok(json!({"id": id}))
    })
    .await
}

#[derive(Deserialize)]
struct LibFolderReq {
    /// `create`, `rename`, `delete`.
    action: String,
    folder: String,
    #[serde(default)]
    to: String,
}

async fn library_folder(Json(r): Json<LibFolderReq>) -> Response {
    blocking_json(move || {
        let root = library_root()?;
        let res = match r.action.as_str() {
            "create" => crate::library::create_folder(&root, &r.folder),
            "rename" => crate::library::rename_folder(&root, &r.folder, &r.to),
            "delete" => crate::library::delete_folder(&root, &r.folder).map(|_| String::new()),
            a => return Err(format!("unknown folder action '{a}'")),
        };
        let folder = res.map_err(|e| format!("{e:#}"))?;
        Ok(json!({"folder": folder}))
    })
    .await
}

async fn library_trash(Json(r): Json<LibIdReq>) -> Response {
    blocking_json(move || {
        let root = library_root()?;
        crate::library::trash(&root, &r.id).map_err(|e| format!("{e:#}"))?;
        Ok(json!({"ok": true}))
    })
    .await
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
    /// `ask`, `plan`, `explore`, `plans`, `mistake`, `why`, `drift`, `summary`.
    mode: String,
    /// For explore and plans: `white` / `black`; default the side to move.
    #[serde(default)]
    side: Option<String>,
    #[serde(default)]
    text: String,
    /// For `drift`: the stretch's first and last ply (1-based, in `moves`).
    #[serde(default)]
    stretch: Option<[usize; 2]>,
    /// Answer in a new conversation that is then dropped ("Explain all"):
    /// earlier answers are not resent, and the user's conversation is kept.
    #[serde(default)]
    fresh: bool,
    /// For `summary`: the saved explanations, in game order.
    #[serde(default)]
    summary: Vec<SummaryReq>,
}

#[derive(Deserialize)]
struct SummaryReq {
    moment: String,
    kind: String,
    /// Saved engine evals (White's view), shaped like `Score`.
    #[serde(default)]
    eval_before: Option<Value>,
    #[serde(default)]
    eval_after: Option<Value>,
    explanation: String,
}

/// `{"pawns": x}` / `{"mate_in": n}` (White's view) in words.
fn eval_words(v: &Option<Value>) -> Option<String> {
    let v = v.as_ref()?;
    let score = if let Some(p) = v.get("pawns").and_then(Value::as_f64) {
        trainer_core::engine::Score::Cp((p * 100.0).round() as i32)
    } else {
        trainer_core::engine::Score::Mate(v.get("mate_in")?.as_i64()? as i32)
    };
    Some(score.describe_white())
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

#[derive(Deserialize)]
struct ReviewReq {
    start_fen: String,
    /// The main line, UCI.
    moves: Vec<String>,
}

/// NAG for a verdict: ?! = 6, ? = 2, ?? = 4.
fn verdict_nag(v: Verdict) -> Option<u16> {
    match v {
        Verdict::Inaccuracy => Some(6),
        Verdict::Mistake => Some(2),
        Verdict::Blunder => Some(4),
        Verdict::Best | Verdict::Good => None,
    }
}

const REVIEW_LINE_PLIES: usize = 8;

/// One reviewed move for the page: verdict, NAG, eval after it (White's
/// view), `review` (verdict + better move, which the page words in its
/// language: "Mistake. Nf6 was best."), and the engine's better line as
/// plies shaped like `/api/pgn` (only when the move was an inaccuracy or worse).
fn review_entry(board: &Board, ply: usize, j: &trainer_core::analysis::MoveJudgement) -> Value {
    let mover = board.side_to_move();
    let nag = verdict_nag(j.verdict);
    let (review, line) = match nag {
        Some(_) if !j.best.is_empty() && j.best != j.played => {
            let mut b = board.clone();
            let plies: Vec<pgn::Ply> = j
                .best_line_moves
                .iter()
                .take(REVIEW_LINE_PLIES)
                .map(|&m| {
                    let p = pgn::Ply::new(&b, m);
                    b.play(m);
                    p
                })
                .collect();
            (
                json!({"verdict": j.verdict, "best": j.best}),
                line_json(board.clone(), &plies),
            )
        }
        _ => (json!(null), json!([])),
    };
    json!({
        "ply": ply, "played": j.played, "verdict": j.verdict, "nag": nag,
        "loss_pawns": j.loss_cp as f64 / 100.0,
        "eval_white": j.eval_after.white_pov(mover),
        "best": j.best, "review": review, "line": line,
    })
}

#[derive(Deserialize)]
struct PlayReq {
    start_fen: String,
    /// The game so far, UCI.
    moves: Vec<String>,
    /// The trainer's strength; none = full strength.
    #[serde(default)]
    elo: Option<u32>,
}

/// Thinking time per trainer move: `UCI_Elo` is calibrated at longer time
/// controls, so this mostly makes it a little weaker still.
const PLAY_MOVE_MS: u64 = 700;

fn game_path(
    start_fen: &str,
    uci: &[String],
) -> Result<(Board, Vec<cozy_chess::Move>, Board), String> {
    let start = parse_fen(start_fen)?;
    let mut b = start.clone();
    let mut moves = Vec::new();
    for u in uci {
        let m = notation::parse_uci(&b, u).map_err(|e| e.to_string())?;
        moves.push(m);
        b.play(m);
    }
    Ok((start, moves, b))
}

/// The trainer's move: `{uci, san, fen_after, outcome}` (outcome after the
/// move, null while the game goes on), or `{outcome}` if the game is over.
async fn play_reply(State(app): State<Shared>, Json(r): Json<PlayReq>) -> Response {
    let (start, moves, board) = match game_path(&r.start_fen, &r.moves) {
        Ok(p) => p,
        Err(e) => return bad(e),
    };
    if let Some(o) = trainer_core::game::outcome(&start, &moves) {
        return Json(json!({ "outcome": o })).into_response();
    }
    let Some(path) = lock(&app.analyzer)
        .as_ref()
        .map(|a| a.engine_path().to_path_buf())
    else {
        return bad(NO_ENGINE);
    };
    let res = tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let mut slot = lock(&app.opponent);
        if slot.is_none() {
            *slot = Some((Engine::start(&path).map_err(|e| e.to_string())?, None));
        }
        let (engine, elo) = slot.as_mut().expect("just set");
        if *elo != r.elo {
            engine.set_elo(r.elo).map_err(|e| e.to_string())?;
            *elo = r.elo;
        }
        let mv = engine
            .best_move(&start, &moves, Limit::MoveTimeMs(PLAY_MOVE_MS))
            .map_err(|e| e.to_string())?;
        let mut after = board.clone();
        after.play(mv);
        let mut all = moves;
        all.push(mv);
        Ok(json!({
            "uci": notation::uci(&board, mv), "san": notation::san(&board, mv),
            "fen_after": after.to_string(),
            "outcome": trainer_core::game::outcome(&start, &all),
        }))
    })
    .await;
    match res {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => bad(e),
        Err(e) => bad(e),
    }
}

/// The player's last move judged like a review entry (`review_entry`), plus
/// `outcome` and `windows`: the player's slow-drift stretches so far
/// (`drift::find_windows` over all their moves; the earlier judgements come
/// from the analyzer's cache). The page pauses on `?` / `??` and on a new
/// stretch.
async fn play_judge(State(app): State<Shared>, Json(r): Json<PlayReq>) -> Response {
    let (start, moves, _) = match game_path(&r.start_fen, &r.moves) {
        Ok(p) => p,
        Err(e) => return bad(e),
    };
    let Some(&mv) = moves.last() else {
        return bad("no move to judge");
    };
    if !app.has_engine() {
        return bad(NO_ENGINE);
    }
    let res = tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let mut before = start.clone();
        for &m in &moves[..moves.len() - 1] {
            before.play(m);
        }
        let outcome = trainer_core::game::outcome(&start, &moves);
        let mut e = match app.engine().judge_move(&before, mv) {
            Ok(j) => review_entry(&before, moves.len(), &j),
            Err(trainer_core::analysis::AnalysisError::GameOver) if outcome.is_some() => {
                json!({"ply": moves.len(), "played": notation::san(&before, mv), "nag": null})
            }
            Err(e) => return Err(e.to_string()),
        };
        e["outcome"] = json!(outcome);
        let side = before.side_to_move();
        let mut entries = Vec::new();
        let mut b = start.clone();
        for (i, &m) in moves.iter().enumerate() {
            if b.side_to_move() == side {
                if let Ok(j) = app.engine().judge_move(&b, m) {
                    entries.push(trainer_core::analysis::GameReviewEntry {
                        ply: i + 1,
                        move_number: String::new(),
                        judgement: j,
                    });
                }
            }
            b.play(m);
        }
        e["windows"] = drift::find_windows(&drift::side_losses(&entries, side))
            .iter()
            .map(|w| {
                json!({"first_ply": w.first_ply, "last_ply": w.last_ply, "moves": w.moves,
                       "loss_pawns": w.loss_cp as f64 / 100.0})
            })
            .collect();
        Ok(e)
    })
    .await;
    match res {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => bad(e),
        Err(e) => bad(e),
    }
}

/// Judges every main-line move, streamed as server-sent events: `move` per
/// ply, then `done` (or `error`). The engine is locked one move at a time,
/// so the engine panel and the coach keep working; closing the request
/// stops the review.
async fn review(State(app): State<Shared>, Json(r): Json<ReviewReq>) -> Response {
    let start = match parse_fen(&r.start_fen) {
        Ok(b) => b,
        Err(e) => return bad(e),
    };
    let mut moves = Vec::new();
    let mut b = start.clone();
    for u in &r.moves {
        match notation::parse_uci(&b, u) {
            Ok(m) => {
                moves.push(m);
                b.play(m);
            }
            Err(e) => return bad(e),
        }
    }
    if !app.has_engine() {
        return bad(NO_ENGINE);
    }
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::task::spawn_blocking(move || {
        let total = moves.len();
        let mut board = start;
        let mut entries = Vec::new();
        for (i, &mv) in moves.iter().enumerate() {
            if tx.is_closed() {
                return;
            }
            let j = app.engine().judge_move(&board, mv);
            match j {
                Ok(j) => {
                    let mut e = review_entry(&board, i + 1, &j);
                    e["total"] = json!(total);
                    send(&tx, "move", e);
                    entries.push(trainer_core::analysis::GameReviewEntry {
                        ply: i + 1,
                        move_number: String::new(),
                        judgement: j,
                    });
                }
                Err(trainer_core::analysis::AnalysisError::GameOver) => {}
                Err(e) => {
                    send(&tx, "error", json!({"message": e.to_string()}));
                    return;
                }
            }
            board.play(mv);
        }
        // Stretches where one side's small losses add up (drift.rs).
        for side in [cozy_chess::Color::White, cozy_chess::Color::Black] {
            for w in drift::find_windows(&drift::side_losses(&entries, side)) {
                send(
                    &tx,
                    "window",
                    json!({"first_ply": w.first_ply, "last_ply": w.last_ply, "moves": w.moves,
                           "loss_pawns": w.loss_cp as f64 / 100.0, "side": color_name(side)}),
                );
            }
        }
        send(&tx, "done", json!({"total": total}));
    });
    let stream = UnboundedReceiverStream::new(rx).map(Ok::<_, Infallible>);
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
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
    // The last move of the path, from the position before it: "explain this
    // move", and the move_purpose tool's default.
    let last = moves.last().map(|&mv| {
        let mut before = start.clone();
        for &m in &moves[..moves.len() - 1] {
            before.play(m);
        }
        (before, mv)
    });
    let why = r.mode == "why";
    // "why" with a stretch: the player's reasons for a slow drift (play).
    let explain = r.mode == "mistake" || (why && r.stretch.is_none());
    if why && r.text.trim().is_empty() {
        return bad("why needs the player's answer");
    }
    let summary = if r.mode == "summary" {
        if r.summary.is_empty() {
            return bad("summary needs saved explanations: use Explain or Explain all first");
        }
        Some(
            r.summary
                .iter()
                .map(|i| modes::SummaryItem {
                    moment: i.moment.clone(),
                    kind: i.kind.clone(),
                    eval_before_text: eval_words(&i.eval_before),
                    eval_after_text: eval_words(&i.eval_after),
                    explanation: i.explanation.clone(),
                })
                .collect::<Vec<_>>(),
        )
    } else {
        None
    };
    let stretch = if r.mode == "drift" || (why && r.stretch.is_some()) {
        match r.stretch {
            Some([a, b]) if a >= 1 && b >= a && b <= moves.len() && (b - a) % 2 == 0 => {
                Some((start.clone(), moves.clone(), a, b))
            }
            _ => return bad("drift needs `stretch`: the first and last ply of one side's moves"),
        }
    } else {
        None
    };
    if explain && last.is_none() {
        return bad("explain needs a move: step to the move first");
    }
    let mode = match r.mode.as_str() {
        "ask" | "mistake" | "why" | "drift" | "summary" => None,
        "plan" => Some(Mode::CheckPlan),
        "explore" => Some(Mode::Explore(match r.side.as_deref() {
            Some("white") => cozy_chess::Color::White,
            Some("black") => cozy_chess::Color::Black,
            _ => board.side_to_move(),
        })),
        "plans" => Some(Mode::Plans(match r.side.as_deref() {
            Some("white") => cozy_chess::Color::White,
            Some("black") => cozy_chess::Color::Black,
            _ => board.side_to_move(),
        })),
        m => return bad(format!("unknown mode '{m}'")),
    };
    if mode.is_none()
        && !explain
        && stretch.is_none()
        && summary.is_none()
        && r.text.trim().is_empty()
    {
        return bad("ask needs a question");
    }
    let ctx = context(&r, &start, &moves, &board);
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::task::spawn_blocking(move || {
        let job = Job {
            last,
            mode,
            explain,
            why,
            stretch,
            // The summary never carries the conversation and calls no tools.
            fresh: r.fresh || summary.is_some(),
            summary,
        };
        if let Err(e) = run_coach(&app, &tx, &board, &ctx, job, &r.text) {
            send(&tx, "error", json!({ "message": e }));
        }
    });
    let stream = UnboundedReceiverStream::new(rx).map(Ok::<_, Infallible>);
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

/// Start position, the path's moves, first and last ply of the stretch.
type Stretch = (Board, Vec<cozy_chess::Move>, usize, usize);

/// What a coach request asks for, besides the question text.
struct Job {
    /// The move that led to the position, from the position before it.
    last: Option<(Board, cozy_chess::Move)>,
    mode: Option<Mode>,
    /// "Explain this move" (the last move).
    explain: bool,
    /// With `explain`: the player's reasons for it, checked (play mode).
    why: bool,
    stretch: Option<Stretch>,
    fresh: bool,
    summary: Option<Vec<modes::SummaryItem>>,
}

fn run_coach(
    app: &App,
    tx: &UnboundedSender<SseEvent>,
    board: &Board,
    ctx: &str,
    job: Job,
    text: &str,
) -> Result<(), String> {
    let Job {
        last,
        mode,
        explain,
        why,
        stretch,
        fresh,
        summary,
    } = job;
    // "Explain this move" is about the last move of the path.
    let mistake = if explain { last.clone() } else { None };
    let ep = lock(&app.ep).clone();
    let Some(model) = ep.model.clone() else {
        return Err(
            "no model chosen: open Settings (top right) to pick a provider and model".into(),
        );
    };
    let new_session = || app.llm.session_for(&ep, &model).map_err(|e| e.to_string());
    let mut coach = (!fresh).then(|| lock(&app.coach));
    let mut temp = None;
    let s: &mut Session = match coach.as_mut() {
        None => {
            let s = temp.insert(new_session()?);
            if summary.is_some() {
                s.max_tool_rounds = 0;
            }
            s
        }
        Some(c) => {
            if c.is_none() {
                **c = Some(new_session()?);
            }
            c.as_mut().expect("just set")
        }
    };
    // The engine is locked per use, not for the whole answer, so the engine
    // panel keeps working while the model writes.
    if !app.has_engine() {
        return Err(NO_ENGINE.into());
    }
    let engine = || app.engine();
    let msg = match (mode, &mistake) {
        _ if summary.is_some() => modes::summary_message(ctx, summary.as_deref().expect("checked")),
        _ if stretch.is_some() => {
            let (start, moves, a, b) = stretch.as_ref().expect("checked");
            send(
                tx,
                "status",
                json!({"message": "comparing the stretch with the engine…"}),
            );
            let r = engine()
                .drift_report(start, moves, *a, *b)
                .map_err(|e| e.to_string())?;
            if why {
                modes::drift_why_message(ctx, &r, text)
            } else {
                modes::drift_message(ctx, &r, text)
            }
        }
        (_, Some((before, mv))) => {
            send(tx, "status", json!({"message": "classifying the move…"}));
            let b = modes::mistake_bundle(&mut engine(), before, *mv)?;
            if why {
                modes::why_message(ctx, &b, text)
            } else {
                modes::mistake_message(ctx, &b, text)
            }
        }
        (None, None) => format!("{ctx}\nQuestion: {text}"),
        (Some(m), None) => {
            let status = match m {
                // `slow`: the page shows a seconds counter.
                Mode::Plans(_) => {
                    json!({"message": "comparing several engine lines (about 30 seconds)", "slow": true})
                }
                _ => json!({"message": "analysing the position…"}),
            };
            send(tx, "status", status);
            modes::compose(&mut engine(), ctx, m, board, text)?
        }
    };
    let msg = lock(&app.lang).apply(msg);
    let before = s.usage;
    let mut rec = crate::coach_log::Recorder::new(
        "serve",
        &if why {
            "why".to_string()
        } else if mistake.is_some() {
            "mistake".to_string()
        } else if stretch.is_some() {
            "drift".to_string()
        } else if summary.is_some() {
            "summary".to_string()
        } else {
            crate::coach_log::mode_label(mode)
        },
        board.to_string(),
        text,
        &msg,
    );
    let result = s.ask(
        msg,
        &mut |name, args| {
            let last = last.as_ref().map(|(b, m)| (b, *m));
            trainer_llm::tools::run_with(&mut engine(), board, last, name, args)
        },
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

#[derive(Deserialize)]
struct EstimateReq {
    items: usize,
}

/// "Explain all": what `items` explanations cost at most with the current
/// model (each in a fresh conversation), from its preset prices.
async fn explain_estimate(State(app): State<Shared>, Json(r): Json<EstimateReq>) -> Json<Value> {
    let ep = lock(&app.ep).clone();
    let model = ep.model.clone().unwrap_or_default();
    let per = modes::EXPLANATION_TOKENS;
    let per_item = app.llm.prices_for(&ep, &model).map(|p| p.cost(per));
    Json(json!({
        "model": model,
        "items": r.items,
        "prompt_tokens": per.prompt_tokens * r.items as u64,
        "completion_tokens": per.completion_tokens * r.items as u64,
        "per_item_usd": per_item,
        "total_usd": per_item.map(|c| c * r.items as f64),
    }))
}

async fn forget(State(app): State<Shared>, Json(_): Json<Value>) -> Json<Value> {
    if let Some(s) = app.coach.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
        s.forget();
    }
    Json(json!({"ok": true}))
}

#[cfg(test)]
mod export_tests {
    use super::*;

    #[test]
    fn review_marks_a_blunder_with_nag_comment_and_better_line() {
        let Some(path) = trainer_core::engine::locate_engine() else {
            eprintln!("no UCI engine found; skipping");
            return;
        };
        let mut a = Analyzer::new(Engine::start(&path).unwrap(), Limit::Depth(12));
        // 1.e4 e5 2.Qh5 Nc6 3.Bc4: 3...Nf6?? allows 4.Qxf7#.
        let board =
            parse_fen("r1bqkbnr/pppp1ppp/2n5/4p2Q/2B1P3/8/PPPP1PPP/RNB1K1NR b KQkq - 3 3").unwrap();
        let mv = notation::parse_uci(&board, "g8f6").unwrap();
        let j = a.judge_move(&board, mv).unwrap();
        let e = review_entry(&board, 6, &j);
        assert_eq!(e["nag"], json!(4), "{e}");
        assert_eq!(
            e["eval_white"],
            json!({"mate_in": 1}),
            "White's view: White mates"
        );
        assert_eq!(e["review"], json!({"verdict": "blunder", "best": j.best}));
        let line = e["line"].as_array().unwrap();
        assert_eq!(line[0]["san"], json!(j.best));
        assert!(line.len() <= REVIEW_LINE_PLIES && line[0]["fen_after"].is_string());

        // A good move gets no mark, comment or line.
        let good = notation::parse_uci(&board, "g7g6").unwrap();
        let e = review_entry(&board, 6, &a.judge_move(&board, good).unwrap());
        assert_eq!(
            (e["nag"].clone(), e["review"].clone(), e["line"].clone()),
            (json!(null), json!(null), json!([]))
        );
    }

    #[test]
    fn evals_use_whites_point_of_view_in_lichess_form() {
        assert_eq!(
            eval_command(&json!({"pawns": 0.314})).as_deref(),
            Some("[%eval 0.31]")
        );
        assert_eq!(
            eval_command(&json!({"pawns": -1.5})).as_deref(),
            Some("[%eval -1.50]")
        );
        assert_eq!(
            eval_command(&json!({"mate_in": -3})).as_deref(),
            Some("[%eval #-3]")
        );
        assert_eq!(eval_command(&json!({})), None);
    }

    #[test]
    fn markdown_answers_become_one_plain_paragraph() {
        assert_eq!(
            plain("### Plan\n**1. d4** is best.\n\n- `Nf3` next"),
            "Plan 1. d4 is best. - Nf3 next"
        );
    }

    #[test]
    fn the_page_tree_exports_with_notes_evals_and_variations() {
        let req: ExportReq = serde_json::from_value(json!({
            "start_fen": "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1",
            "headers": [["White", "Me"]],
            "plies": [
                {"uci": "e2e4", "eval_white": {"pawns": 0.31},
                 "notes": [{"model": "accounts/fireworks/models/glm-5p3-flash", "mode": "ask",
                            "question": "Why e4?", "answer": "It **frees** the bishop."}],
                 "variations": [[{"uci": "d2d4"}, {"uci": "d7d5"}]]},
                {"uci": "e7e5", "comment": "Symmetric."}
            ]
        }))
        .unwrap();
        let start: Board = req.start_fen.parse().unwrap();
        let plies = build_line(start.clone(), &req.plies).unwrap();
        let g = pgn::Game {
            headers: req.headers,
            start,
            plies,
            result: None,
            initial_comment: None,
        };
        let text = pgn::write_game(&g);
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            flat.contains(
                "1. e4 {[%eval 0.31] Coach (glm-5p3-flash), asked \"Why e4?\": It frees the bishop.}"
            ),
            "{text}"
        );
        assert!(flat.contains("(1. d4 d5) 1... e5 {Symmetric.} *"), "{text}");
        let back = pgn::parse_game(&text).unwrap();
        assert_eq!(back.plies[0].variations[0][1].san, "d5");
    }

    #[test]
    fn a_fresh_eval_replaces_one_already_in_the_comment() {
        assert_eq!(
            without_eval("[%eval 0.20] Good move. [%clk 0:01:00]"),
            "Good move. [%clk 0:01:00]"
        );
        let nodes: Vec<NodeReq> = serde_json::from_value(json!([
            {"uci": "e2e4", "comment": "[%eval 0.20] Old.", "eval_white": {"pawns": 0.35}}
        ]))
        .unwrap();
        let p = build_line(Board::default(), &nodes).unwrap();
        assert_eq!(p[0].comment.as_deref(), Some("[%eval 0.35] Old."));
        // A loaded eval stays, and comes first even after a review sentence.
        let nodes: Vec<NodeReq> = serde_json::from_value(json!([
            {"uci": "e2e4", "comment": "Inaccuracy. d4 was best. [%eval -0.05]"}
        ]))
        .unwrap();
        let p = build_line(Board::default(), &nodes).unwrap();
        assert_eq!(
            p[0].comment.as_deref(),
            Some("[%eval -0.05] Inaccuracy. d4 was best.")
        );
    }

    #[test]
    fn illegal_moves_from_the_page_are_refused() {
        let start = Board::default();
        let nodes: Vec<NodeReq> = serde_json::from_value(json!([{"uci": "e2e5"}])).unwrap();
        assert!(build_line(start, &nodes).is_err());
    }
}
