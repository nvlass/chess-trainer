# CLAUDE.md

Local, bring-your-own-model chess trainer: Stockfish does the chess, an LLM
explains it. MIT-licensed Rust workspace. See README.md for user-facing docs.

## Hard rules

- **The LLM never calculates chess.** Every concrete fact (legal moves, evals,
  lines, loose pieces, pins) must come from `trainer-core`. LLM output may only
  interpret the user's intent and narrate tool results. New "smart" behaviour
  goes into tools, not prompts.
- **Libraries with MIT-compatible licences preferred.** The project is MIT;
  prefer permissive dependencies (MIT, Apache-2.0, BSD, ISC, Zlib). Copyleft
  code (GPL/LGPL/AGPL: python-chess, shakmaty, chessground) would change the
  licence of the binary, so it needs a very good reason and a discussion
  first. Stockfish (GPL) is used only as a separate process over UCI — never
  bundled or linked. Check the licence of every new crate
  (`cargo metadata --format-version 1 | jq -r '.packages[].license' | sort -u`).
- **Artwork** may be CC BY or CC BY-SA with credit in `NOTICE` and the web
  UI's credits (the pieces are cm-chessboard's `standard.svg`, CC BY-SA 3.0).
  No non-commercial licences (Staunty pieces, CC BY-NC-SA).
- Keep it self-contained: one binary per OS; the web UI is embedded in the
  binary, no build step for the page.

## Commands

```sh
cargo build --release
cargo test --release            # engine tests need Stockfish; they skip if absent
cargo clippy --all-targets -- -D warnings
cargo fmt
target/release/chess-trainer review examples/opera.pgn
target/release/chess-trainer study examples/opera.pgn
target/release/chess-trainer serve            # http://127.0.0.1:8765/
target/release/chess-trainer bench --llm-model … --price-in 0.15 --price-out 0.60   # see bench/README.md
```

LLM config (`ask`): `--llm-url` / `$CHESS_TRAINER_LLM_URL` (default Fireworks),
`--llm-model` / `$CHESS_TRAINER_LLM_MODEL`, `--llm-max-tokens` /
`$CHESS_TRAINER_LLM_MAX_TOKENS` (default 4096, includes hidden reasoning), key from `$CHESS_TRAINER_LLM_KEY`,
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
    LLM tools — keep outputs `Serialize` and self-explanatory: every score
    has a `*_text` twin naming the side, lines carry `material_*` balances
    and an `*_in_words` twin.
  - `plan.rs` `check_plan`: matches plan moves to the engine line by
    `MoveKey` (piece + target square, or castling), so `Rd1` == `Rhd1`;
    verdicts engine_agrees / right_idea_wrong_order / playable_alternative /
    engine_disagrees.
- `crates/trainer-llm` — LLM layer (sync, `ureq`).
  - `provider.rs` neutral `Message`/`ToolCall` types and the `Provider` trait.
  - `openai.rs` OpenAI-compatible backend (Fireworks, OpenRouter,
    llama-server); SSE accumulation, `<think>` stripping, Fireworks extras.
  - `tools.rs` tool schemas + dispatch over `Analyzer`/`features`. Every
    tool takes optional `after_moves` (SAN from the current position) so the
    model never writes FENs. Errors go back to the model as `{"error": …}`.
  - `session.rs` conversation + tool loop: first turn non-streamed, turns
    after tool results streamed, rounds capped, rollback on error.
  - `modes.rs` the two coaching modes: `bundle()` pre-computes engine lines,
    the opponent's threat, free-move lines (null move) for the side not to
    move, and features; `message()` = context + mode instructions + bundle.
    Mode instructions go in the user turn (not the system prompt) so all
    modes share one conversation.
  - `bench.rs` benchmark cases and literal answer checks.
- `crates/trainer-cli` — `chess-trainer` binary (clap).
  - `coach_log.rs` `--llm-log FILE` / `$CHESS_TRAINER_LLM_LOG`: one JSON
    line per coach exchange (study and serve): message sent incl. bundle,
    tool calls with results, answer, tokens. Ask the user for this file when
    reviewing a reported answer. Groundwork for saved analyses (step 7).
  - `web.rs` + `web/index.html`: `serve` — axum on 127.0.0.1, sync engine and
    coach behind `spawn_blocking` (engine locked per tool call, so the engine
    panel works while the model writes); coach streams SSE events
    (`status`, `tool_call`, `tool_result`, `text`, `done`, `error`). Host
    header check + JSON-only bodies stop other sites from using the key.
    The page has no chess logic: `/api/legal` returns legal moves with SAN
    and resulting FEN. `web/vendor/cm-chessboard` is a vendored subset
    (see its VERSION); every served file is listed in `ASSETS`. `--json` prints the
  exact shape tools will return. `study` has `ask <text>`, `plan <idea>`,
  `explore [white|black] [text]`, `forget`.

## Known subtleties

- Shallow parent searches can prune sacrifices (Opera game, 15...Nxd7 allows
  16.Qb8+!). `judge_move` evaluates the child position and re-searches the
  parent deeper when the engine's "best" move looks >100cp worse one ply later.
  Keep that behaviour; there is a regression test for it.
- `Score` serialises as `{"pawns": X}` / `{"mate_in": N}` and `*_text` says
  "(+8.04 pawns)": small models given centipawns or a bare "+8.04" reported
  "8.04 cp". Keep units in names and text.
- `test_line` plays the moves it is given *for both sides*; a user's line
  often contains an opponent reply the engine would never play, and the end
  eval then says nothing about the plan (real report: "+6" after 16.fxe5
  Nxe5 17.Nxe5, where Black's recapture loses a piece and 16...a5 is equal).
  `move_checks` judges every move and `warning` names the first mistake.
  Ambiguous SAN (`Rb1` with two rooks) is reported with the options, not as
  "illegal" — models drop the idea when told it is illegal.
- `strip_move_number` only strips digits followed by a dot (`0-0` survived
  as `-0` before); covered by a test.
- Scores in tool output: say explicitly whose point of view (fields are named
  `eval_white`, `eval_after` = mover's POV, etc.). Don't make the LLM guess.

## Next steps (agreed direction)

Done: **1. LLM layer** (`trainer-llm`: tools, tool loop, conversation per
study session) and **2. Providers** — OpenAI-compatible only so far; the
Anthropic backend still to do behind the same `Provider` trait. Fireworks
notes, all implemented in `openai.rs`: usage arrives in the final stream
chunk; set `context_length_exceeded_behavior: "error"` (default silently
truncates `max_tokens`); accumulate streamed tool calls by `index` and `id`;
strip `reasoning_content` / `<think>`. Tool-calling turns non-streaming,
stream only the final explanation.

3. **Two modes** — first version done (`plan`, `explore`; `modes.rs`,
   `plan.rs`). Lines carry `*_in_words` twins (`notation::line_in_words`,
   first 8 plies: "13. Rxd7: White rook d1 takes knight on d7"); this cured
   capture misreadings. Each move also lists what it newly attacks
   ("now attacks queen b3", discovered attacks included, "(undefended)"
   marked, omitted on mate); this cured invented attacks. Open: the cheap
   model still misattributes facts to the wrong move of a line, invents
   material outcomes ("wins the exchange" after a queen trade) and ignores
   the pronoun rule; tune on the benchmark (step 6). Original spec: each = system prompt + a pre-computed analysis bundle (top
   lines, threats for both sides, features) so few tool calls are needed
   (important for local models):
   - "check my plan": turn the user's idea into concrete moves, test them,
     compare with the engine; typical verdict "right idea, wrong move order".
   - "what's good here for White/Black": group candidates into *ideas*; for the
     side not to move, use the null-move view ("free tempo").
4. Maia via lc0 (human-likely moves at a rating) — optional engine.
5. **Local web UI** — first version done (`chess-trainer serve`). Open:
   PGN variations, saving analyses (7).
6. **Benchmark** — first version done: `chess-trainer bench` runs
   `bench/cases.json` (FEN, mode, user words, `expect`/`forbid`) in fresh
   sessions; `trainer-llm/src/bench.rs` checks answers literally, incl.
   *ungrounded moves* (SAN neither legal now nor in anything the model was
   given). Prices required for remote APIs; `--max-cost` stops the run.
   Prices and usage in `bench/README.md`. Verify every expected fact with
   Stockfish before adding a case. Results are committed under
   `bench/results/<date>-<provider>.jsonl` with a summary in bench/README.md.
7. Saved analyses (late step, after the web UI): store each question with its
   position, analysis bundle, tool calls and answer; review / revisit them,
   and re-run a saved question with a different model or engine depth to
   compare. Bundles must stay `Serialize` (and become `Deserialize`) for this.

## Style

- Rust 2021, MSRV 1.85 (ureq 3, clap_lex), clippy clean with `-D warnings`.
- Errors: `thiserror` in the library, `anyhow` in binaries.
- Prefer small, literal, testable functions; every chess-logic change gets a
  test with a concrete FEN.
