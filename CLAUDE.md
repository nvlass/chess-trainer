# CLAUDE.md

Local, bring-your-own-model chess trainer: Stockfish does the chess, an LLM
explains it. MIT-licensed Rust workspace. See README.md for user-facing docs.

## Hard rules

- **The LLM never calculates chess.** Every concrete fact (legal moves, evals,
  lines, loose pieces, pins) must come from `trainer-core`. LLM output may only
  interpret the user's intent and narrate tool results. New "smart" behaviour
  goes into tools, not prompts.
- **No GPL code or dependencies.** The project is MIT. Avoid python-chess,
  shakmaty, chessground, lichess piece sets under GPL, Staunty pieces
  (CC BY-NC-SA). Stockfish is used only as a separate process over UCI — never
  bundled or linked. Check the licence of every new crate
  (`cargo metadata --format-version 1 | jq -r '.packages[].license' | sort -u`).
- Keep it self-contained: one binary per OS; the future web UI is embedded in
  the binary, no build step for the page.

## Commands

```sh
cargo build --release
cargo test --release            # engine tests need Stockfish; they skip if absent
cargo clippy --all-targets -- -D warnings
cargo fmt
target/release/chess-trainer review examples/opera.pgn
target/release/chess-trainer study examples/opera.pgn
```

LLM config (`ask`): `--llm-url` / `$CHESS_TRAINER_LLM_URL` (default Fireworks),
`--llm-model` / `$CHESS_TRAINER_LLM_MODEL`, key from `$CHESS_TRAINER_LLM_KEY`,
or `$FIREWORKS_KEY` for Fireworks URLs (kept in the git-ignored `.env`).
Cheap Fireworks model for testing: `accounts/fireworks/models/nemotron-lightning-3p5-30b-a3b`.

Engine lookup: `--engine`, `$CHESS_TRAINER_ENGINE`, `stockfish` on PATH,
then common install paths (`/opt/homebrew/bin`, `/usr/local/bin`, `/usr/games`).

## Layout

- `crates/trainer-core` — library
  - `notation.rs` SAN/UCI via cozy-chess (MIT). cozy-chess encodes castling as
    king-takes-rook internally; never leak that — always go through this module.
  - `pgn.rs` tags, main line, comments, NAGs; variations parsed but skipped.
  - `engine.rs` sync UCI client; `Score` is side-to-move POV; bound
    (`lowerbound`/`upperbound`) info lines are ignored.
  - `features.rs` static facts (no evaluation).
  - `analysis.rs` `Analyzer`: judge_move, test_line, threats (null move),
    review_game; results cached by (FEN, limit, MultiPV). These are the
    future LLM tools — keep outputs `Serialize` and self-explanatory.
- `crates/trainer-llm` — LLM layer (sync, `ureq`).
  - `provider.rs` neutral `Message`/`ToolCall` types and the `Provider` trait.
  - `openai.rs` OpenAI-compatible backend (Fireworks, OpenRouter,
    llama-server); SSE accumulation, `<think>` stripping, Fireworks extras.
  - `tools.rs` tool schemas + dispatch over `Analyzer`/`features`. Every
    tool takes optional `after_moves` (SAN from the current position) so the
    model never writes FENs. Errors go back to the model as `{"error": …}`.
  - `session.rs` conversation + tool loop: first turn non-streamed, turns
    after tool results streamed, rounds capped, rollback on error.
- `crates/trainer-cli` — `chess-trainer` binary (clap). `--json` prints the
  exact shape tools will return. `study` has `ask <text>` / `forget`.

## Known subtleties

- Shallow parent searches can prune sacrifices (Opera game, 15...Nxd7 allows
  16.Qb8+!). `judge_move` evaluates the child position and re-searches the
  parent deeper when the engine's "best" move looks >100cp worse one ply later.
  Keep that behaviour; there is a regression test for it.
- Scores in tool output: say explicitly whose point of view (fields are named
  `eval_white`, `eval_after` = mover's POV, etc.). Don't make the LLM guess.

## Next steps (agreed direction)

1. **LLM layer** in a new module/crate: tool schemas over `analysis`/`features`,
   a tool-calling loop, conversation state per study session.
2. **Providers** behind one trait: Anthropic, and OpenAI-compatible (Fireworks,
   OpenRouter, llama.cpp `llama-server`). User supplies base URL, key, model.
   Fireworks notes: usage arrives in the final stream chunk; set
   `context_length_exceeded_behavior: "error"` (default silently truncates
   `max_tokens`); accumulate streamed tool calls by `index` and `id`; strip
   `reasoning_content` / `<think>`. Make tool-calling turns non-streaming,
   stream only the final explanation.
3. **Two modes**, each = system prompt + a pre-computed analysis bundle (top
   lines, threats for both sides, features) so few tool calls are needed
   (important for local models):
   - "check my plan": turn the user's idea into concrete moves, test them,
     compare with the engine; typical verdict "right idea, wrong move order".
   - "what's good here for White/Black": group candidates into *ideas*; for the
     side not to move, use the null-move view ("free tempo").
4. Maia via lc0 (human-likely moves at a rating) — optional engine.
5. Local web UI: axum + one static page using cm-chessboard (MIT), embedded.
6. A small benchmark of positions + "I was thinking…" notes, run per backend.

## Style

- Rust 2021, MSRV 1.85 (ureq 3, clap_lex), clippy clean with `-D warnings`.
- Errors: `thiserror` in the library, `anyhow` in binaries.
- Prefer small, literal, testable functions; every chess-logic change gets a
  test with a concrete FEN.
