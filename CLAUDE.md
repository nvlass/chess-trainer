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
target/release/chess-trainer plans --moves "d4 d5 c4 e6 …" [--side black]   # candidate_plans, ~35 s
target/release/chess-trainer trade --fen … d3 c8   # trade_value; pawn-ending --fen …
target/release/chess-trainer claims --moves "…" --move Ng5 '[{"kind":"attack","target":"f7"}]'
target/release/chess-trainer serve            # http://127.0.0.1:8765/
target/release/chess-trainer bench --llm-model … --price-in 0.15 --price-out 0.60   # see bench/README.md
```

LLM config (`ask`), resolved in `LlmArgs::resolve` (main.rs) in this order:
flags/env (`--llm-url` / `$CHESS_TRAINER_LLM_URL`, `--llm-model` /
`$CHESS_TRAINER_LLM_MODEL`), then the settings file written by the web UI's
Settings dialog (`settings.rs`; per-user config dir, mode 600,
`$CHESS_TRAINER_CONFIG` overrides the path — use it in tests, never touch
the user's real file), then Fireworks; with nothing configured and no key, a
detected local server. Keys: the provider's env var (`$FIREWORKS_KEY`,
`$OPENROUTER_API_KEY`) beats a saved key; `$CHESS_TRAINER_LLM_KEY` only goes
with an explicit `--llm-url`. Hosted providers have fixed URLs so a saved
key never goes elsewhere; a saved local/custom key is dropped when its URL
changes; the page only ever sees a key's last 4 characters.
`--llm-max-tokens` / `$CHESS_TRAINER_LLM_MAX_TOKENS` (default: preset, else
4096, includes hidden reasoning). Fireworks key for development: `FIREWORKS_KEY`
in the git-ignored `.env`.
Cheap Fireworks model for testing: `accounts/fireworks/models/nemotron-lightning-3p5-30b-a3b`.

Engine lookup: `--engine`, `$CHESS_TRAINER_ENGINE`, `stockfish` on PATH,
then common install paths (`/opt/homebrew/bin`, `/usr/local/bin`, `/usr/games`).

## Layout

- `crates/trainer-core` — library
  - `notation.rs` SAN/UCI via cozy-chess (MIT). cozy-chess encodes castling as
    king-takes-rook internally; never leak that — always go through this module.
  - `pgn.rs` reader and writer: tags, comments, NAGs and variations as a
    tree (`Ply::variations` = alternatives to that ply, from its
    `fen_before`; `pre_comment` for a comment before a variation's first
    move). `write_game`: Seven Tag Roster first, `SetUp`/`FEN` for custom
    starts, `}` in comments replaced, wrapped at 80; round-trip tested.
  - `engine.rs` sync UCI client; `Score` is side-to-move POV; bound
    (`lowerbound`/`upperbound`) info lines are ignored. Play: `set_elo`
    (`UCI_LimitStrength` + `UCI_Elo`, 1320–3190 in SF 16–19) and
    `best_move` (`position fen … moves …` so repetitions count; reads
    `bestmove`, which with a strength limit is often not the PV's first move).
  - `game.rs` `outcome(start, moves)`: checkmate, stalemate, fifty moves,
    threefold repetition (`same_position` over the history), insufficient
    material; draws end the game without a claim.
  - `features.rs` static facts (no evaluation). `changes`: pins and loose
    pieces a move created or removed, each judged worse/better for the
    mover — the explain-mistake bundle sends these instead of raw
    before/after features (a model once blamed a move for ending a pin on
    its own knight).
  - `analysis.rs` `Analyzer`: judge_move, test_line, threats (null move),
    review_game; results cached by (FEN, limit, MultiPV). These are the
    LLM tools — keep outputs `Serialize` and self-explanatory: every score
    has a `*_text` twin naming the side, lines carry `material_*` balances
    and an `*_in_words` twin.
  - `drift.rs` rolling window: `find_windows` (pure) over one side's
    review losses (`side_losses`): 4–6 of the side's moves, total loss
    >= 75 cp, no marked move inside, game still open (|eval| <= 5);
    costliest window first, edges with <= 5 cp trimmed, non-overlapping.
    `summarize` = a move sequence as piece routes, regions, pawn moves;
    `Analyzer::drift_report` adds the engine line from the window's start
    (cut to as many of the side's moves), matches via `plan.rs`
    `find_in_line`, and the opponent's null-move threat. `review --explain`
    prints it; `/api/review` sends `window` events after the moves; coach
    `mode: "drift"` + `stretch: [first_ply, last_ply]` (`modes::drift_message`;
    `drift_report` re-judges the moves, cached); the page stores
    `stretch: {moves, loss}` on the first move, shades it on the graph, shows
    "Explain 6… Nbd7 – 9… Nb6" inside it, and writes/reads "Slow drift: …"
    in PGN comments like the review marks. Bench: mode `drift` with `moves`.
  - `purpose.rs` `move_purpose`: "what does this move prevent" in the chess
    sense. The opponent's ideas with a free move (null move before it,
    MultiPV 5, those worth >= 50 cp more than their best after it), and
    each after the move: not_possible (illegal, or the capture has nothing
    to take), now_loses (a mistake now), much_weaker / weaker, still_works.
    From a user report: the coach said 17.a3 "does not prevent Nb4" because
    Nb4 stayed legal, and looked at the position after a3 (a2 empty).
  - `profile.rs` `profile`: positional facts per side with literal
    definitions on each field (bad/good bishop by *fixed* own pawns on
    its colour vs the other, outposts, passive N/B, undeveloped up to move
    20, backward pawns, islands, wing majorities, candidate passers,
    rooks on open/half-open files / 7th, doubled rooks, opposite-coloured
    bishops); `facts` only says what differs or matters (bishop pair and
    development only when one side has the edge). LLM tool
    `position_profile`.
  - `plans.rs` `Analyzer::candidate_plans(board, side, limit)` (D4, D6):
    MultiPV 5 at `PLAN_LIMIT` (depth 20), lines within `WINDOW_CP` (50) of
    the best, each rebuilt 4 plies at a time to 12 (+ up to 4 while the
    last move was a capture or check, so an exchange is not cut in half);
    per line: goals = trades (like-for-like, then `exchange_text`) + profile
    facts gained/lost, moves of each side as piece + target square, eval
    eight plies in. `shared_goals` / `shared_moves` / opponent's = in 2+
    lines; each shared move gets `roles` (static: squares taken from enemy
    pieces + the moves ruled out in SAN, room made, later moves supported,
    lines up with enemy major pieces) where it first appears; named
    `patterns` per side (pawn break, minority attack, majority advance,
    manoeuvre by starting square) → `shared_patterns` with each line's
    route; ideas = lines grouped by goals ∪ moves (Jaccard >= 0.3). The
    other side gets a free move (null move; `NoFreeMove` in check). LLM
    tool `candidate_plans` (~35 s on one thread, not in any bundle);
    CLI `plans`. Coach mode `Mode::Plans(side)` (`modes::compose` runs it
    before the model, which then needs no tools): page button "Plans for
    White/Black" (side at the bottom of the board; status event with
    `slow: true` → seconds counter), study `plans [white|black]`, bench
    mode `plans white|black`.
  - `simplify.rs` (D7) positions with pieces taken off (`without`: drops
    castling rights of a removed rook, refuses an illegal result).
    `Analyzer::trade_value(board, piece, for_piece)`: eval at depth 20
    with both off vs now, for the giver; refused when `not_quiet` (check
    or a loose piece); `loose_without` names pieces loose only because the
    two are gone (a removed defender), and the verdict warns. `pawn_ending`:
    kings and pawns only, with White and with Black to move, depth 22
    (30 took two minutes with ten pawns). LLM tools `trade_value` (squares,
    "Bd3" accepted) and `pawn_ending`; CLI `trade`, `pawn-ending`.
  - `claims.rs` (D8) `Analyzer::check_claims(before, mv, claims)`: typed
    claims (`Claim`, serde tag `kind`) → `Truth` true/partly/false/unclear
    + evidence, plus the move's own verdict. attack/defend: attackers of
    the square before vs after (a moved piece followed; a removed defender
    = partly), and for attacks the null-move threat after the move;
    prevent: the opponent's move with a free move before vs after
    (`purpose::status`), "never a threat" (a mistake even then, or not
    `RELEVANT_CP` better than after the move) caps it at partly; trade:
    `trade_value` after the move, else before; plan: follow-ups found by
    `MoveKey` in any MultiPV-3 line within 50 cp (D4: not one PV);
    structure: `plans::state` keys before → after the move → along the
    engine line (8 plies) = true / partly / false, direction by goal
    (strengths appear for mine, weaknesses for theirs, else disappear).
    develop: a knight or bishop off its starting square = true (partly
    if it lands passive, `profile::PASSIVE_SQUARES`), castling = true, a
    pawn move giving a bishop still at home more squares = partly, else
    false (a piece moved again, queen/rook/king).
    Per-claim errors become `unclear`, never fail the call (the tool also
    reads claims one by one: a malformed one comes back `unreadable`).
  - `plan.rs` `check_plan`: matches plan moves to the engine line by
    `MoveKey` (piece + target square, or castling), so `Rd1` == `Rhd1`;
    verdicts engine_agrees / right_idea_wrong_order / playable_alternative /
    engine_disagrees.
  - `mistakes.rs` `classify` (pure; `Analyzer::classify_mistake` feeds it
    from `judge_move` + a null-move search): kinds allows_mate,
    misses_mate, loses_material (+ hangs_moved_piece), misses_material_win,
    ignores_threat / creates_problem, positional, worse_despite_material;
    `facts` are plain sentences naming sides and moves. Material counts
    only where a line has settled (`settled_len`: trailing captures that
    can be retaken are dropped; max 10 plies) and nets out equal trades
    worded by who comes out ahead ("Black gives a bishop and 2 pawns for a
    knight", "White wins a knight for a pawn", "White trades a bishop for a
    knight"). Shown by `review
    --explain`.
- `crates/trainer-llm` — LLM layer (sync, `ureq`).
  - `provider.rs` neutral `Message`/`ToolCall` types and the `Provider` trait.
  - `openai.rs` OpenAI-compatible backend (Fireworks, OpenRouter,
    llama-server); SSE accumulation, `<think>` stripping, Fireworks extras.
  - `tools.rs` tool schemas + dispatch over `Analyzer`/`features`. Every
    tool takes optional `after_moves` (SAN from the current position) so the
    model never writes FENs. Errors go back to the model as `{"error": …}`.
    `run_with` also gets the move that led to the position (serve, study
    on the game line, bench `last_move`): `move_purpose` without `move`
    examines it from the position before it.
  - `session.rs` conversation + tool loop: first turn non-streamed, turns
    after tool results streamed, rounds capped, rollback on error.
  - `modes.rs` the two coaching modes: `bundle()` pre-computes engine lines,
    the opponent's threat, free-move lines (null move) for the side not to
    move, and features; `message()` = context + mode instructions + bundle.
    Mode instructions go in the user turn (not the system prompt) so all
    modes share one conversation.
  - `bench.rs` benchmark cases and literal answer checks; a case's `lang`
    requires the answer in that language (`lang::written_in`).
  - `lang.rs` `Lang` (en, el): `apply` appends the answer-language
    instruction (with the Greek chess glossary) to a user turn — done by
    the callers (`serve`, `study`, `bench`), so `--llm-log` shows it. Tool
    output stays English; moves stay English SAN. Presets list the
    languages the bench passed in (`models.json` `languages`).
- `crates/trainer-cli` — `chess-trainer` binary (clap).
  - `settings.rs` providers (Fireworks, OpenRouter, local, custom), the
    settings file, `Endpoint` resolution, local server detection
    (`openai::list_models` on the default ports).
  - `stockfish.rs` `install-stockfish` and the page's download offer:
    latest official release via the GitHub API, one universal build per
    OS/arch (`pick_asset`), SHA-256 from the asset's `digest` (refuses
    without one), unpacked with the system `tar`, copied to
    `<data dir>/stockfish/stockfish[.exe]` (`$CHESS_TRAINER_DATA` overrides
    the data dir — use it in tests). The engine lookup tries it last.
  - `library.rs` the game library: PGN files under `<data dir>/library`
    (one game per file, sub-folders = folders), listed by scanning and
    parsing (no index file yet); ids are relative paths checked by
    `resolve` (no `..`, no absolute paths, no hidden folders, `.pgn` only);
    `save` overwrites only if the file's mtime matches what the page opened
    (else writes "<name> (copy).pgn"); `trash` moves to `.trash/`. Web:
    `/api/library` (entries + folders, empty ones included), `/open`,
    `/save` (body = export request), `/trash`, `/move` (rename/move a game;
    taken names get a number), `/folder` (create; rename/move, never
    merging into an existing folder; delete only when empty). The page
    saves pending changes before moving the open game and follows its id.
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
    and resulting FEN. `/api/review` streams `move` events (verdict, NAG
    ?! = $6 / ? = $2 / ?? = $4, `eval_white`, `review: {verdict, best}`, the
    better line as `/api/pgn`-shaped plies, 8 plies max) one engine lock per
    move; the page merges them into the tree (re-review replaces its own
    mark and NAG) and draws the eval graph.
    Play (header "Play", `S.play` in the page): `/api/play/reply` = the
    trainer's move from a second engine process (`App::opponent`, started
    on first use from the analyzer's engine path, `set_elo` per request,
    `PLAY_MOVE_MS`), so the analyzer keeps full strength;
    `/api/play/judge` = the player's last move as a review entry +
    `outcome`. The page sends both at once after each player move; on `?`
    / `??` it holds the reply and the review mark (it names the better
    move) and asks why; coach `mode: "why"` = the mistake bundle + the
    player's words (`modes::why_message`: check_claims first, then the
    facts); then "Take back" (the move stays as a variation; the next move
    there becomes the main line) or "Continue". Engine better lines are
    kept in `S.play.lines` and merged when the game ends (during it they
    would show moves to come). `body[data-play]` hides the engine panel,
    eval graph, review and explain buttons. Saved to the library folder
    "Games played" at the first move, autosaved after.
    Slow drift in play: `/api/play/judge` also returns `windows` (the
    player's moves re-judged, cache hits, `drift::find_windows`); the page
    pauses on a window overlapping none asked before (`S.play.asked`),
    marks the stretch on its first move, and asks what the player was
    doing: coach `mode: "why"` + `stretch` = `modes::drift_why_message`
    (note mode "why drift"); only Answer / Continue, no take back.
    Languages: the page's English text is the key into `web/i18n/el.js`
    (missing = English); the static page is captured once at start, dynamic
    text goes through `t()`. Text the code writes is kept as data (review
    marks, evals) and worded by the page; only PGN export writes the
    sentence, in the current language, and loading recognises it in any.
    Under the board, `#annot` shows the current move's review mark,
    slow-drift note, comment and coach answers; answers loaded back from a
    PGN comment ("Coach (model), asked "…": …", ", mistake: …") are split
    out by `coachNotesIn` (flattened to one paragraph by the export), and
    the move list keeps only the rest of the comment.
    The setting: `language` in the settings file, `/api/language`,
    `--lang` / `$CHESS_TRAINER_LANG`.
    Layouts: `layout` in the settings file (`settings::LAYOUTS`, first =
    default, not written), `/api/layout`, "Page layout" at the top of the
    Settings dialog (applies at once). "coach" (default, from a user's
    sketch: the explanation matters more than the lines): engine and moves
    under the board, coach beside it and sticky; narrow = board, coach,
    engine, moves. "classic": engine, moves, coach beside the board. The
    page moves the three panels (`applyLayout`); localStorage only avoids
    a jump on load. `web/vendor/cm-chessboard` is a vendored subset
    (see its VERSION); every served file is listed in `ASSETS`. `--json` prints the
  exact shape tools will return. `study` has `ask <text>`, `plan <idea>`,
  `explore [white|black] [text]`, `forget`.

## Known subtleties

- `Analyzer::analyse` sends `ucinewgame` (clears the hash) before every
  search, so a result depends only on (position, limit, MultiPV). Without
  it, what the engine searched before (engine panel, earlier questions)
  changed the review: a stretch was 1.12 pawns in one run and 0.81 in
  another. Costs ~13% on a review; Stockfish runs one thread by default.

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
5. **Local web UI** — first version done (`chess-trainer serve`; promotion
   picker; `--llm-log`; variations). Open: saved
   analyses (7).
6. **Benchmark** — first version done: `chess-trainer bench` runs
   `bench/cases.json` (FEN, mode, user words, `expect`/`forbid`) in fresh
   sessions; `trainer-llm/src/bench.rs` checks answers literally, incl.
   *ungrounded moves* (SAN neither legal now nor in anything the model was
   given). Prices required for remote APIs; `--max-cost` stops the run.
   Prices and usage in `bench/README.md`. Verify every expected fact with
   Stockfish before adding a case. Results are committed under
   `bench/results/<date>-<provider>.jsonl` with a summary in bench/README.md.
7. **Saved analyses** — PGN is the format, so other viewers (Lichess,
   En Croissant) show the analysis inline. Done (phase 1): the page keeps a
   move tree (tries become variations; "Delete move"), each coach answer is
   attached to its node (💬) and each engine-panel eval to its position;
   **Save PGN** posts the tree to `/api/pgn/export` (moves re-validated
   from UCI; comment = `[%eval x]` + original comment + "Coach (model),
   asked "…": answer" as plain text; `Annotator` tag) and downloads it.
   Loading it back restores variations and comments.
   Done (phase 2): the library (`library.rs`): Save into the data dir,
   autosave after each change while a game is in the library, Library
   dialog (folders, search, open, delete to `.trash`), copy on conflict.
   A file with several games opens read-only (Save stores the current game
   as a new one). Done (phase 3): "Review game" in the Moves panel (marks
   ?! ? ??, evals, "X was best." comments, engine lines at mistakes as
   variations, eval graph, cancel; saved with the game) — the "deep study"
   loop is library + review + coach + annotate. Done: folder management
   (rename/move games, new/rename/delete folders). Next: an index file if
   scanning gets slow; then (4) the raw material for re-runs: link each
   note to its `--llm-log` entry (bundle, tool calls, model, cost) by an id,
   and re-run a saved question with another model or depth to compare.
   Checked by the user (2026-12-01): Lichess study import and En
   Croissant both show the coach notes as plain-text comments (as
   intended). Whether either draws an eval graph from `%eval` was not
   reported.
8. **Model selector and coach cost control**. Rule: never
   cut an analysis halfway. Limits only ever end the *tool* phase; the answer
   itself always gets its full `max_tokens`. Agreed: record and show costs;
   no budgets that lower quality without the user choosing them.
   Done: presets in `trainer-llm/models.json` (`models.rs`, `chess-trainer
   models`; first = default model for Fireworks); UI model selector (switch
   keeps the conversation, `Session::set_provider`); cached and reasoning
   tokens parsed from `usage.*_details`; `Prices::cost` bills cached input at
   its own price; cost per answer + session total in the UI, in `study`, in
   `--llm-log` and in `bench` (preset prices by default); configurable
   `--llm-max-tool-rounds` (6) and `--llm-max-tool-calls` (30); identical
   repeated tool calls get "same as call N" instead of a re-run.
   Still open (measure first):
   - Where the tokens go: every tool round resends the whole conversation
     (20 calls in ~6 rounds ≈ 52k prompt tokens), and in `serve` the
     conversation keeps every earlier bundle and tool result. Fixes, in
     order: give `ask` a light bundle (engine lines + threats) so it needs
     fewer calls; compact tool JSON (drop repeated FENs, depth, long tails);
     drop old bundles/tool results from history once answered (keep the
     question and answer text).
   - Later, opt-in only: a per-question token budget (per model preset). When
     the tool phase passes it, the next round gets `tool_choice: none` plus
     "answer now with what you have" — same mechanism as `max_tool_rounds`
     (already in `session.rs`). The answer is never truncated by the budget.
   - Benchmark reports tool calls, tokens and cost per case; check the
     limits on it before changing defaults.
9. **Packaging** — "download, run, minimal setup" (after 7):
   - Done: release binaries via cargo-dist 0.34 (`dist-workspace.toml`,
     generated `.github/workflows/release.yml`; edit the toml and run `dist
     generate`, never the workflow by hand). Pushing a tag like `v0.1.0`
     (or `v0.1.0-rc1`, a prerelease) builds macOS arm64/x86_64, Linux
     x86_64/arm64 (glibc, ubuntu-22.04) and Windows x86_64, and creates a
     GitHub Release with archives (binary + LICENSE, NOTICE, README),
     checksums and shell/PowerShell installers. To release: bump
     `workspace.package.version` to exactly the tag's version (`0.1.0-rc1`
     for `v0.1.0-rc1`; dist refuses a mismatch — check with `dist plan
     --tag vX.Y.Z`), commit, `git tag vX.Y.Z && git push origin vX.Y.Z`.
     Internal path dependencies carry no `version =` (a prerelease would not
     satisfy it). GitHub's macOS runners are flaky (DNS errors, arm64
     capacity): use "Re-run failed jobs" in the Actions UI; the release is
     only created once every build succeeds. v0.1.0-rc1 released this way.
     Local check: `dist plan`, `dist build --artifacts=local --target
     aarch64-apple-darwin`.
   - Open: optionally a Homebrew tap (later Scoop/winget); built-in
     updater check against GitHub Releases.
   - Done: `chess-trainer` with no arguments = `serve --open` (a second
     start on a busy port reopens the running page); global `--no-browser` /
     `$CHESS_TRAINER_NO_BROWSER` keeps the server but skips opening it. Settings opens on first
     run (`needs_setup` in `/api/info`). `serve` starts without an engine and
     the engine panel offers the Stockfish download (`stockfish.rs`,
     `/api/engine/{offer,install,status}`); package-manager installs keep
     working via the lookup. Never ship Stockfish in our archive (GPL source
     obligations per release).
   - Done: model prices refresh without a release: `models.json` carries an
     `updated` date; `models::load` takes a catalog only if newer than the
     embedded one; fetched from `models::UPDATE_URL` (raw GitHub, main) into
     `<config dir>/models.json` by `models --update`, Settings "check for
     updates", or weekly at `serve` start (`$CHESS_TRAINER_NO_UPDATE_CHECK`).
     When prices change, edit `models.json` **and bump `updated`**.
   - Done: Settings dialog in the web UI (provider, URL, key, model, "test
     connection", "find local servers"), saved in the user config dir (mode
     600); a running local server is used when nothing is configured.
     Open: Anthropic once its backend exists; optionally the OS keychain via
     `keyring` (MIT/Apache) instead of a plain-text key.
   - Signing: macOS Gatekeeper needs a Developer ID + notarization ($99/yr);
     Windows SmartScreen wants a code-signing certificate. Start unsigned
     with clear instructions (or Homebrew), decide later.
10. **Explaining mistakes and plans** (target: v0.1.0, the first
    non-rc release). Same rule as everywhere: every chess fact comes from
    a tool, the model only narrates.
    - (1) Done: `mistakes.rs` (see Layout), `review --explain`. Seen on
      the Opera game, Légal's mate and the Blackburne–Shilling trap. Known
      limit: when the decisive thing is an attack beyond 10 plies (5.Nxf7
      in Blackburne–Shilling) the facts can only say
      worse_despite_material; the threat *after* the move (null move after
      the reply) would name it — add when (2) shows it is needed. Still to
      do: bench cases per kind.
    - (2) Done: `modes::mistake_bundle` / `mistake_message` (facts +
      features before/after), coach `mode: "mistake"` explains the last
      move of the path; page button "Explain 15… Nxd7??" on ?! ? ?? moves,
      answer saved as a note. Live check (glm-5p3-flash, Opera 15…Nxd7??
      and 9…b5?): grounded, no tool calls, ~$0.001 each. Bench: 7
      `mistake <SAN>` cases (one per kind), 27/28 on four cheap models
      (bench/README.md). Not yet in `study`. Original spec — "Explain this mistake" on a marked move: a coach mode whose
      bundle is the judgement + label (+ features before/after); the
      answer becomes a note on that move. Default marks: ? and ?? (?! is
      often too small to explain honestly).
    - (3) Rolling window — "the plan here seems inaccurate". Single-move
      verdicts miss drift: several "good" moves losing 20–40 cp each can
      add up to a lost advantage with no mark at all. From the review's
      per-move evals, slide a window over one side's moves (e.g. 4–6 of
      their moves) and flag windows whose *cumulative* loss passes a
      threshold (or whose eval trend swings sides) while no single move is
      marked. For a flagged window, compute in code: the side's played
      moves as a plan (pieces moved, target squares, region
      king/queen-side/centre, pawn breaks, what they attack) vs the
      engine's line from the window start, matched with `plan.rs`
      `MoveKey` (engine_agrees / right_idea_wrong_order /
      playable_alternative / engine_disagrees); the opponent's plan in the
      same window (their moves + null-move threats); eval at start/end.
      The model then explains "you were pursuing X, the engine wanted Y,
      because Z (from the facts)". Show flagged windows as a bracket on
      the eval graph and a note on the window's first move.
    - (4) "Explain all" for a reviewed game: cost estimate first, confirm,
      progress + cancel like the review; optional "key moments" summary
      built only from the saved explanations.
    Released v0.1.0 (2026-12-01) with library, review, folders, (1) and
    (2); the arm64 macOS build needed "Re-run failed jobs" again.

**Plan for 0.2.0** (in order; README's Roadmap mirrors it):
0. **Languages: Greek** — done (2026-12-01; goes into 0.2.0-rc1). One
   setting changes the interface and the narration; the user's glossary
   is in `lang.rs`. Still open: a Greek player checks the UI strings
   (`web/i18n/el.js`, e.g. "Σοβαρό λάθος" for blunder) and a few answers;
   coach-note prefixes in exported PGN ("Coach (model), asked …") and
   server error texts not in `el.js` stay English.
1. Bench cases per mistake kind for `review --explain` facts (1), and
   `mistake` mode in `study`.
2. Done (first version, `drift.rs`): Rolling window (3) in `trainer-core`: pure window detection over the
   review's per-move evals (test with a concrete game), then the plan
   comparison via `plan.rs`; `review --explain` prints flagged windows.
3. Done: Window coach mode + page: bracket on the eval graph, "Explain this
   stretch" button, answer saved as a note on the window's first move;
   bench cases.
4. Done: "Explain all" (4): every ? / ?? and stretch without an
   explanation (a note, or a loaded comment "Coach (…), mistake:" /
   "drift:"), in game order; `/api/explain/estimate` = items ×
   `modes::EXPLANATION_TOKENS` (4000 + 1800, just above the bench's
   largest averages) at preset prices, shown as "at most"; confirm, then
   one coach request each with `fresh: true` (a dropped session: nothing
   resent, the user's conversation untouched; costs still go into the
   session total); progress + cancel. Measured: ~$0.001 per item on
   deepseek. Known limit: cancel stops the page, but the answer in flight
   still finishes on the server (billed, not saved). Done: "Key moments":
   the page collects the main line's saved explanations (notes, or loaded
   "Coach (…), mistake/drift: …" comments) with the saved evals around
   each; coach `mode: "summary"` (`modes::summary_message`) words the
   evals on the server, runs fresh with `max_tool_rounds = 0` (no tools),
   and the answer is a note on the root (the PGN's opening comment). It
   repeats whatever was saved, mistakes included. Bench mode `summary`
   with `items`.
5. Token reductions from (8) if the bench shows "explain all" is costly.
Released v0.2.0 (2026-12-01; rc1–rc6 first). Items 1 and 5 and the
Greek check moved to later.

Design decisions, with the evidence behind them, are in
`docs/decisions.md` (D1, D2, …): add an entry when a choice is made on
measurements or after weighing alternatives, and don't re-argue an
accepted one without new evidence.

**Plan for 0.3.0** (agreed 2026-12-05, in order; README's Roadmap mirrors it).
Theme: plans in human terms, then checking the user's own reasoning. No
trained model: hand-written detectors with literal definitions, verified by
the engine where it matters; revisit learned concept probes only if these
fall short (Lichess puzzle themes, CC0, can validate tactic detectors).
1. **`position_profile`** (`profile.rs`, no engine): positional facts per
   side, each a sentence plus data, each definition unit-tested with a FEN:
   good/bad bishop (own pawns on its colour, fixed ones counted, its
   mobility), outposts/holes (enemy half, defended by an own pawn, no enemy
   pawn can ever attack it) and pieces on them, bad pieces (low safe
   mobility), backward pawns, pawn islands, wing majorities (= candidate
   passed pawn), space, rooks on open files / 7th, bishop pair,
   development. Stockfish's classical eval terms (removed in SF16) are a
   list of ideas only: GPL, write our own from textbook definitions.
   First version done (`profile.rs`, tool `position_profile`; plan and
   explore bundles carry `positional_facts`, bench in bench/README.md:
   same pass rate and cost, used in 8/13 answers instead of 2 on
   deepseek). Greek glossary got the positional terms (φυλάκιο, κακός
   αξιωματικός, …): for the Greek player's check too. Not yet: space (no
   definition that worked: "squares behind own pawns" called the French
   Advance equal), the web UI.
2. **Plans from the engine, not from one line** (`docs/decisions.md` D4:
   the PV is not a plan; at depth 20 its first ~4 plies mostly hold —
   97% of goals on the user's games, 81% on 336 World Championship
   positions — and a third of its goals are gone by 8–12 plies, at every
   depth and in every phase; D5: public game sets are committed as a
   rebuild recipe, not as PGN). `candidate_plans`:
   MultiPV lines within ~0.5 pawn of the best, at depth 20; each line
   rebuilt 4 plies at a time (4 plies of the PV, fresh search, 4 more; at
   most 12 plies); each described by the profile diff + `drift::summarize`
   routes; goals reached by 2+ lines = a plan, one-line goals = move-order
   detail; one idea per group with its eval. Wording: "the good lines
   share…", never "the best plan is". ~15 depth-20 searches (~20 s on one
   thread): run in the background with status events, cache per position.
   First version done (`plans.rs`, tool + CLI `plans`; D6): ~35 s, the
   MultiPV-5 root search is the costly part. Not yet: background run with
   status events in `serve`, Q&A use. A "Plans for …" button (coach
   mode `plans`) runs it without a question. Known gap: the same
   manoeuvre by different squares (Bg5–h4–g3 vs Bg5–f4–h2, both "keep the
   bishop") counts as different moves — fixed by `patterns`
   (manoeuvres by starting square). Each shared move says what it does
   (`roles`).
   Done (`simplify.rs`, D7): `trade_value(piece, piece)` = eval with both
   removed vs now (quiet positions only: refuse with checks or loose
   pieces); `pawn_ending` = kings and pawns only, evaluated with each side
   to move. These make "trade my bad knight", "simplify into a passer"
   checkable. Not yet: in `check_claims` (step 3). Optional probe: the
   ideal setup = 2–3 free moves in a row (null move); breaks in check and
   zugzwang, experimental.
3. **`check_claims`**: the shared core of "why did you play this?" and
   Q&A. The model only turns the user's words into typed claims
   (`attack`, `prevent`, `trade`, `plan`, `structure`); each goes to a tool
   (attacks along the line, `move_purpose`, `trade_value`, `check_plan` /
   `test_line`, profile diff) and comes back true / false / partly with
   evidence; the model words the critique from the verdicts. Bench: user
   text in, expected verdicts out. First version done (`claims.rs`, D8;
   tool `check_claims`, CLI `claims`, bench `verdicts`): deepseek 4/4,
   glm 2/4 (runaway reasoning, skipped tool). Not yet: a page button
   ("Why I played it", comes with play mode, step 4).
4. **Play with the trainer** + **UI layouts** (done: the "coach" layout as
   default, "classic" in Settings; play: first version done, see web.rs
   in Layout — the play view is `body[data-play]`, not a separate layout.
   Done since: pause on slow drift, the `develop` claim. Not yet: `why`
   in `study` and the bench; Elo below 1320 needs Maia, step 6): Stockfish `UCI_LimitStrength`
   / `UCI_Elo` (or `Skill Level`) first; on a ? / ?? or a closed drift
   window the game pauses and the coach asks "why did you play this, what
   are you trying to achieve?"; the answer goes through `check_claims`;
   the game is saved to the library with the exchanges. Play needs its own
   layout (big board, chat beside), hence the layout work here.
5. **Q&A training**, stored as a companion file next to the game's PGN (not
   in the PGN comments). Two forms: (a) the coach asks "what is a good plan
   here?", the user answers in words, the answer goes through
   `check_claims`; (b) the coach offers three plans — best, average, bad —
   from `candidate_plans` over MultiPV candidates / null-move ideas, grouped by
   plan and graded by eval loss, never invented by the model; the user
   picks one and explains why. Positions: review marks and drift windows.

   **Idea (user, 2026-12-17, not scheduled yet): "Who is better?"** — a
   positional-judgement drill, a third Q&A form. Positions from the
   library or a PGN file/database the user supplies (Lichess dumps are
   CC0); the engine picks them, the user answers White / Black / equal
   (maybe also slight / clear / winning) and optionally why; the coach
   explains from tools and says plainly when the user was wrong.
   The interesting case: material equal or nearly (±1 pawn) but eval
   ±3…±5, *not* from a tactic. Also, smaller sets: down material but
   better (compensation), up material but worse; and controls near 0.00
   so "equal" is a real answer.
   Selection, all in code: middlegame (ply range + non-pawn material);
   quiet (`simplify::not_quiet`: no check, no loose piece); eval stable
   across depths (e.g. 12 vs 20, same bucket); "not from captures" =
   material along the PV settles within ±1 pawn over ~10 plies
   (`mistakes.rs` `settled_len` logic), so the edge is positional. Built
   in the background with progress like the review; stored as a set file
   in the data dir with the source game and the precomputed facts.
   Explanation bundle: eval (with words), `position_profile` facts for
   both sides, `candidate_plans` (precompute: ~35 s each), threats, and
   the PV's material in words to show nothing is won by force. The user's
   "why" goes through `check_claims`. Bench mode with expected sides.
   Open: answer buckets; how many positions per game; score/history.
6. Maia via lc0 (separate GPL process; check the Maia weights' licence
   before offering a download), then the opening book.

Before releasing 0.3.0: evaluate every "first version" above
(`position_profile`, `candidate_plans`, `trade_value` / `pawn_ending`,
`check_claims`) on the bench and on real games (the user's library, a few
master games), and update them where the results show gaps.

Opening book design (step 6):
- **Opening book** — a separate resource in the data dir, not embedded;
  CLI commands rebuild it (and the page may offer the download like
  Stockfish's). Two parts, one lookup by position (first four FEN fields,
  so transpositions match):
  (1) names: lichess-org/chess-openings (CC0, ~400 KB TSV `eco name pgn`),
  each line played through `pgn.rs`/`notation.rs` (cozy-chess) → position
  → ECO + name. Shown in the library, game header and engine panel; in the
  coach bundle so the model never guesses an opening's name.
  (2) book moves: built from the Lichess game database (CC0; monthly
  `.pgn.zst` dumps, tens of GB): games with both players above a rating,
  first N plies, positions seen at least M times, with move counts. Write
  it as a Polyglot `.bin` (public format, fixed Zobrist table; 16-byte
  entries key/move/weight/learn) so other tools read it and users can
  point at their own book. Needs a streaming main-line PGN reader
  (`parse_games` holds everything in memory) and zstd: the system `zstd`
  like `tar` for Stockfish, or the `zstd` crate (check the licence).
  Used by the review: moves still in book are not marked, and "left book
  at 9… Nb6" is a fact for the coach.

## Style

- Rust 2021, MSRV 1.85 (ureq 3, clap_lex), clippy clean with `-D warnings`.
- Errors: `thiserror` in the library, `anyhow` in binaries.
- Prefer small, literal, testable functions; every chess-logic change gets a
  test with a concrete FEN.
