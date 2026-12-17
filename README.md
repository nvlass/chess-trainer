# chess-trainer

A local, bring-your-own-model chess trainer. Walk through your games, stop at
a position, say what you were thinking — and get an answer grounded in
Stockfish, explained in words.

> **Status:** v0.2.0. A local web UI with a game library, engine review of
> whole games (`?!` `?` `??`, slow drift, eval graph), the LLM coach (ask,
> check my plan, what's good here, explain this mistake or stretch, explain
> all, key moments) with OpenAI-compatible backends, English or Greek, and
> PGN in and out. The terminal commands (`review`, `study`) do much the
> same. See [Roadmap](#roadmap).

## Design rule

**The LLM never calculates chess.** Every concrete fact — legal moves,
evaluations, lines, what is loose or pinned — comes from code: move
generation from [`cozy-chess`](https://crates.io/crates/cozy-chess), evaluation
from a UCI engine (Stockfish), static facts from `trainer-core::features`. The
LLM's job is to turn your intent ("I wanted to open the f-file") into testable
moves, call these tools, and narrate the results.

## Coaching modes

1. **Check my plan** — you state an idea; it is turned into concrete moves and
   tested (`judge`, `try`, refutations) and compared with the engine's best.
   Typical verdict: "the idea is right, the move order is wrong".
2. **What's good here?** — exploration for White or Black: top lines, threats
   for both sides, structural features, grouped into *ideas* rather than a list
   of moves. Asking about the side not to move uses a null move ("what would
   White do with a free tempo?").

3. **Explain this mistake** — on a move the review marked `?!` `?` or `??`:
   code first classifies the mistake (allows or misses a mate, loses
   material, misses a material win, ignores a threat, positional) with the
   lines that show it; the model explains those facts.

4. **Explain this stretch** — the review also finds *slow drift*: 4–6
   moves of one side that each lost little (none is marked) but together
   gave away at least ¾ of a pawn. Code compares those moves, as a plan
   (piece routes, pawn moves), with the engine's line from the same
   position; the model explains the difference.

Each mode sends a pre-computed analysis bundle with the question, so the model
needs only a few tool calls (often none) — which matters for local models.

## Install

Prebuilt binaries for macOS (Apple Silicon and Intel), Linux (x86_64 and
arm64) and Windows are attached to each
[GitHub release](https://github.com/nvlass/chess-trainer/releases), with
one-line installers:

```sh
# macOS / Linux
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/nvlass/chess-trainer/releases/latest/download/chess-trainer-installer.sh | sh
# Windows (PowerShell)
powershell -ExecutionPolicy Bypass -c "irm https://github.com/nvlass/chess-trainer/releases/latest/download/chess-trainer-installer.ps1 | iex"
```

The binaries are not signed yet. If macOS refuses to open a binary
downloaded with a browser, right-click it and choose Open (or use the
installer above); Windows may show a SmartScreen warning ("More info" → "Run
anyway").

Then run `chess-trainer` with no arguments: it starts the web UI and opens
it in your browser (running it again just reopens the page). With
`--no-browser` (or `CHESS_TRAINER_NO_BROWSER=1`) it only starts the server
and prints the address to open later. Stockfish is
not included; if none is installed, the page offers to download the
official build for your computer from Stockfish's GitHub releases (about
80 MB, checked against its published SHA-256, kept in your user data
folder). `chess-trainer install-stockfish` does the same from the terminal.
The coach's Settings open on first run so you can choose a provider.

## Requirements

- Rust 1.85+ (only to build from source)
- A UCI engine, normally [Stockfish](https://stockfishchess.org/download/)
  (`brew install stockfish`, `apt install stockfish`, or the official binary).
  Found via `--engine`, `$CHESS_TRAINER_ENGINE`, `stockfish` on `PATH`, or
  common install locations.

## Usage

```sh
cargo build --release
B=target/release/chess-trainer

# Engine lines for a position
$B analyse --fen "r1bqkb1r/pppp1ppp/2n2n2/4p2Q/2B1P3/8/PPPP1PPP/RNB1K1NR w KQkq - 4 4"

# Static facts (add --json for the shape the LLM tools will consume)
$B features --fen "r2qkb1r/ppp2ppp/2np1n2/1B2p1B1/4P3/2N2N2/PPPP1PPP/R2QK2R b KQkq - 0 1"

# Judge every move of a game (--explain: what kind of mistake each ? and ?? was)
$B review examples/opera.pgn
$B review --explain examples/opera.pgn

# Plans: what the engine's good lines have in common (about 35 s)
$B plans --moves "d4 d5 c4 e6 Nc3 Nf6 cxd5 exd5 Bg5 Be7 e3 c6 Bd3 Nbd7 Qc2 O-O Nf3 Re8 O-O Nf8"
$B plans --side black --fen "…"   # the side not to move gets a free move

# Is a trade good? (both pieces off the board vs now; quiet positions only)
$B trade --fen "r1bqrnk1/pp2bppp/2p2n2/3p2B1/3P4/2NBPN2/PPQ2PPP/R4RK1 w - - 8 11" d3 c8
# Would the pawn ending win? (kings and pawns only, each side to move; ~15 s)
$B pawn-ending --fen "2r5/p2k1pp1/7p/8/8/1P3P2/P4KPP/2R5 w - - 0 1"

# Step through a game interactively
$B study examples/opera.pgn
```

In `study`: `n`/`p`/`g <ply>` to move, `best [k]`, `judge <move>`,
`try <moves...>`, `threats`, `features`, `play <move>`, `flip`, `help`, and
`ask <question>`, `plan <idea>`, `explore [white|black]` and `forget` for the
LLM coach.

### The coach (`ask`)

Any OpenAI-compatible endpoint works: Fireworks, OpenRouter, or a local
llama.cpp `llama-server`, Ollama or LM Studio. The model calls the engine and
feature tools; it is told never to state a chess fact that did not come from
a tool.

**Setting it up.** The easiest way is the web UI's **Settings** (top right
of `chess-trainer serve`): pick the provider, paste the API key, choose the
model, and press *Test connection*. *Find local servers* looks for
llama.cpp (port 8080), Ollama (11434) and LM Studio (1234). With nothing
configured and no key, a running local server is used automatically. The
settings are saved per user (macOS: `~/Library/Application
Support/chess-trainer/settings.json`, Linux: `~/.config/chess-trainer/`,
Windows: `%APPDATA%\chess-trainer\`; override with
`$CHESS_TRAINER_CONFIG`), readable only by you; `study` and `bench` use them
too. The key is stored in plain text in that file.

Flags and environment variables take precedence over the saved settings:

```sh
export CHESS_TRAINER_LLM_URL=https://api.fireworks.ai/inference/v1
export CHESS_TRAINER_LLM_MODEL=accounts/fireworks/models/<model>
export FIREWORKS_KEY=...     # OPENROUTER_API_KEY for OpenRouter;
                             # CHESS_TRAINER_LLM_KEY goes with CHESS_TRAINER_LLM_URL
$B study examples/opera.pgn
> g 24
> ask I want to give up a rook on d7 to open the d-file. Does that work?
> plan take the knight on f6 first, then sacrifice the rook on d7
> explore black
```

- `plan <idea>` — **check my plan**: the idea is turned into moves and run
  through `check_plan`, which compares them with the engine's own line and
  tells "right idea, wrong move order" apart from a wrong idea.
- `explore [white|black]` — **what's good here**: candidate moves grouped into
  ideas. For the side *not* to move it uses a null move ("what would Black do
  with a free move?") and then says what the side to move will actually do.

Both modes send a pre-computed analysis (engine lines, threats, features) with
the question, so the model needs few or no tool calls.

### Web UI

```sh
$B serve          # then open http://127.0.0.1:8765/  (or: $B with no arguments)
```

Load a PGN or set a FEN, step through the game (arrow keys), drag pieces to
try your own moves — they become variations, shown in parentheses in the
move list (the engine follows; "Back to main line" returns, "Delete move"
prunes a try) — and use the coach panel: **Ask**, **Check my plan**,
**What's good for White / Black?**, **Plans for White / Black**. The coach sits beside the board and
the engine lines and moves under it; Settings → **Page layout** switches
back to the classic arrangement (engine, moves and coach beside the
board). **Plans for …** (for the side at the bottom of the board; flip it
for the other side), or a question like "what is the plan here?", has the
coach compare several engine lines (half a minute, with a counter): the moves and named plans
they share ("a minority attack on the queenside in 3 of 5 lines", "the
bishop g5 retreats"), what each shared move does ("h3 takes g4 away from
the knight f6 and bishop c8"), and the opponent's recurring replies.

**Review game** (in the Moves panel) has the engine judge every move of
the main line, like `chess-trainer review` does in the terminal: it marks
inaccuracies, mistakes and blunders (`?!` `?` `??`), adds the evaluation
after every move, writes "Mistake. Nf6 was best." and adds the engine's
better line as a variation you can step into or ask the coach about. An
evaluation graph above the moves shows how the game went (click it to jump);
the review runs in the background, can be cancelled, and running it again
replaces its own marks instead of adding more. Stretches of slow drift are
shaded on the graph and noted on their first move ("Slow drift: 4 moves up
to 9… Nb6 lost 0.77 pawns in total."); inside one, **Explain 6… Nbd7 – 9…
Nb6** asks the coach about it. Everything is saved with the game.

Everything attached to the current move — the review's mark, a slow-drift
note, the PGN comment and every coach answer (with model and question) — is
shown in full under the board; moves with coach answers carry 💬, also
after a saved game is reopened. At the start of the game it shows the game's
own comment and the Key moments summary.

**Explain** appears in the coach panel on a move marked `?!` `?` or `??`.
The engine and code first work out what kind of mistake it was — allows or
misses a mate, loses material (and whether the moved piece is the one
taken), misses a win of material, ignores a threat that was already there,
or a positional / longer-term difference — with the lines that show it;
the coach then explains those facts and the better move. The answer is
saved on the move (💬).

**Explain all** (in the Moves panel, after a review) explains every `?` and
`??` and every stretch of slow drift that has no explanation yet, one after
another. It first names them and shows the most it can cost with the
current model (from the model's prices); each answer runs in a fresh
conversation, so earlier answers are not resent, and is saved on its move.
It shows progress and can be cancelled. With a cheap model, an explanation
costs about $0.001.

**Key moments** then sums the game up from the explanations saved so far:
the moments that mattered, in order, with the evaluations around them, and
which one decided the game. It adds nothing new (no tools, no new moves),
so it is only as good as the saved explanations; it is saved at the start
of the game.

**Play** (in the header) starts a game against the engine: your colour,
its strength (about 1320–3190 Elo, Stockfish's `UCI_Elo`; it cannot play
weaker), from the start or from the position on the board. The engine
panel and the eval graph are hidden while you play. After each of your
moves the engine judges it; on a `?` or `??` the game stops and the coach
asks why you played it. Answer in your own words: each idea you name
("attack b7", "stop ...Nb4", "trade my bad bishop") is checked against the
engine, and the coach tells you what held, what did not, and what was
better. Then take the move back (it stays as a variation, with the answer)
or continue. When several of your moves in a row each lose a little and
together give away a lot (slow drift), the game stops too and the coach
asks what you were trying to do over those moves, then compares your
answer with what the moves did and what the engine wanted.
The game is saved in the library under "Games played"; when
it ends, the engine's better lines are added as variations, and *Review
game* marks the rest.

**Library.** *Save* keeps the game in your library — a folder of PGN files
in your user data folder (macOS: `~/Library/Application
Support/chess-trainer/library/`; sub-folders are folders in the library,
and PGN files you copy in show up too). After the first save, every change
(a new move or variation, a deletion, a coach answer) saves itself. *Library*
lists your games by folder with a search box; open one to keep studying it,
rename it or move it to another folder, or delete it (moved to the library's
`.trash` folder). *New folder* creates folders (`Openings/Sicilian` for a
sub-folder); folders can be renamed or moved with everything in them, and
deleted once empty. If a game changed on
disk since you opened it, your version is saved as a copy instead of
overwriting it.

**Download PGN** gives you the game with your variations, the engine evaluation
of every position you looked at (as `[%eval …]`, White's point of view, the
form Lichess and other viewers read) and each coach answer as a comment on
the move where you asked (💬 in the move list). Loading that file again
brings the variations and comments back.
Tool calls show as chips you can click to see the raw facts the model got.
The server listens on 127.0.0.1 only and the page and board are embedded in
the binary. The same `--llm-*` options and environment variables apply.

**Models and costs.** `chess-trainer models` lists the presets with their
prices (USD per 1M tokens); without `--llm-model`, Fireworks uses the first
(DeepSeek V4.1 Flash). In the web UI, pick the model in the coach panel —
switching keeps the conversation — and every answer shows its tokens
(cached and hidden "thinking" tokens included) and estimated cost, with a
running session total. For a model without a preset, give
`--llm-price-in` / `--llm-price-out` (and `--llm-price-cached`).
`--llm-max-tool-rounds` (default 6) and `--llm-max-tool-calls` (default 30)
end the model's tool phase; the answer itself is never cut short by them.

Prices change, so the model list is refreshed from this repository
(`crates/trainer-llm/models.json`): automatically when the web UI starts
(at most weekly; set `CHESS_TRAINER_NO_UPDATE_CHECK=1` to turn it off), with
*check for updates* in Settings, or `chess-trainer models --update`. The
fetched copy is kept next to the settings file and used when it is newer
than the built-in one.

`--llm-log logs/coach.jsonl` (or `$CHESS_TRAINER_LLM_LOG`) appends every coach
exchange as one JSON line: your question, the full message sent (with the
pre-computed analysis), each tool call with its result, the answer and token
counts. Useful for checking an answer afterwards. `logs/` is git-ignored.

Answers are capped at `--llm-max-tokens` (default 4096,
`$CHESS_TRAINER_LLM_MAX_TOKENS`); reasoning models spend part of it on hidden
thinking, so raise it if answers are cut off.

For a local `llama-server`, use `--llm-url http://localhost:8080/v1` (no key
needed for `http://`). `--llm-verbose` shows tool results.

**Language.** The selector at the top right switches the page and the
coach's answers between English and Greek (Ελληνικά); the choice is saved
with the settings and used by `study` too (`--lang el` or
`CHESS_TRAINER_LANG=el` for one run). Moves stay in standard notation
(Nf6, O-O). Review marks follow the language: "Λάθος. Καλύτερο ήταν το
Nf6." in Greek, and a saved game shows them in whichever language is
chosen. Coach answers keep the language they were written in. The model
list marks the models whose Greek answers passed the benchmark (GLM 5.3
Flash, DeepSeek V4.1 Flash, MiniMax M3); the smallest one writes poor
Greek.

Global options: `--depth N` (default 18), `--movetime MS`, `--json`, `--ascii`.

## Layout

```
crates/
  trainer-core/     library
    notation.rs     SAN/UCI parsing and formatting (lenient: !?, 0-0, e.p.)
    pgn.rs          PGN reader and writer: tags, comments, NAGs, variations
    engine.rs       synchronous UCI client, MultiPV, score handling
    features.rs     loose pieces, pins (absolute/relative), files, pawn structure, king safety
    analysis.rs     judge a move, test a line, threats (null move), review a game; cached
    plan.rs         compare a plan's moves with the engine line
    mistakes.rs     classify a mistake from engine lines and material
    board_view.rs   text board for terminals and prompts
  trainer-llm/      LLM layer: provider trait, OpenAI-compatible backend, tools,
                    tool loop, coaching modes, model presets, benchmark
  trainer-cli/      `chess-trainer` binary: CLI, web UI (`web/`), settings,
                    library, Stockfish download, coach log
examples/opera.pgn  Morphy – Duke Karl / Count Isouard, Paris 1858
```

Engine tests (`crates/trainer-core/tests/engine.rs`) run against a real engine
and skip themselves when none is installed.

## Roadmap

Done:

- [x] LLM layer: tool schemas over `analysis`/`features`, tool-calling loop
- [x] Providers: OpenAI-compatible (Fireworks, OpenRouter,
      llama.cpp `llama-server`, Ollama, LM Studio), Settings dialog, local
      server detection
- [x] Modes: "check my plan" and "what's good here", with pre-computed bundles
- [x] Local web UI: `chess-trainer serve` — `axum` server + one static page
      with [cm-chessboard](https://github.com/shaack/cm-chessboard) (MIT),
      embedded in the binary
- [x] A small benchmark: positions + "I was thinking…" notes, run per backend
      (`chess-trainer bench`, see [bench/README.md](bench/README.md))
- [x] Model presets with prices, cost per answer and per session
- [x] PGN variations and export; saved analyses: game library with
      autosave and folders, coach answers and evals kept as PGN comments
- [x] Review game: `?!` `?` `??`, evals, better lines, eval graph
- [x] Explain this mistake: classified in code, narrated by the coach
- [x] Release binaries per OS from CI, installers, Stockfish download on
      first run (v0.1.0)

Done in 0.2.0:

- [x] Languages: Greek for the interface and the coach's answers (one
      setting; moves stay in standard notation)
- [x] Plan drift: flag stretches of several moves whose combined loss is
      large although no single move is marked, compare the moves played with
      the engine's plan, and explain the difference ("you were pursuing X,
      the engine wanted Y, because Z")
- [x] Explain all: explain every marked move of a reviewed game, with a cost
      estimate first, progress and cancel; "key moments" summary
- [x] Annotations under the board: the current move's marks and coach
      answers in full

Next (0.3.0):

- [x] Positional overview: good and bad bishops, outposts, weak pawns,
      pawn majorities, active rooks, computed in code (space: not yet)
- [x] Plans in human terms (first version): what the engine's good lines
      have in common
      ("they trade the dark-squared bishops and get a passed c-pawn") —
      not the tail of one line, which a deeper look often changes (see
      [docs/decisions.md](docs/decisions.md) D4); whether a trade helps
      ("trading the bishop d3 for the bishop c8 costs White 0.37 pawns")
      and how the pawn ending looks (with each side to move)
- [x] Checking your reasoning (first version, in Ask): what you say you
      wanted ("attack f7", "stop ...Nb4", "trade my bad bishop", "then
      Rd1") is checked claim by claim: true, partly or false, with the
      reason ("...Bb4 is a blunder after a3, but it was never a threat")
- [x] Play against the trainer at a chosen strength; after a mistake the
      coach asks what you were trying to do and judges the answer (first
      version: stops on `?`, `??` and slow drift)
- [x] Coach beside the board as the default layout, the old one in
      Settings
- [ ] A layout for playing
- [ ] Q&A training, saved next to the game: the coach asks "what is a good
      plan here?" and you answer, or it offers three plans (from the
      engine: one best, one average, one bad) and you pick one and say why;
      the engine and the coach then criticise your answer
- [ ] "Who is better?": positions from your games or a PGN database with
      (nearly) equal material but a clear edge for one side that no
      tactic explains; you say who is better, the coach explains why from
      the engine and the positional facts
- [ ] Opening book, kept as a separate file you can rebuild: opening names
      (ECO) for games and positions, and "left book at move N" in the
      review, built from Lichess's public-domain data

Later:

- [ ] Fewer tokens per question: lighter bundle for `ask`, compact tool
      output, drop old analysis from the conversation history
- [ ] Re-run a saved question with another model or depth to compare
- [ ] Anthropic provider (the trait is ready)
- [ ] Maia (via lc0) for human-likely moves at a given rating
- [ ] Homebrew tap, update check, signed binaries

## Licensing

Code: MIT. Dependencies are permissively licensed (MIT-compatible licences
preferred). Stockfish (GPLv3) is **not** bundled or linked: it runs as a
separate process and is spoken to over the UCI protocol. The popular GPL chess
libraries (python-chess, shakmaty, chessground) are avoided.

The web UI embeds [cm-chessboard](https://github.com/shaack/cm-chessboard)
(MIT). Its chess piece artwork is **CC BY-SA 3.0** (Cburnett and Rfc1394 via
Wikimedia Commons, modified by shaack); see [NOTICE](NOTICE).
