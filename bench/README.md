# Coach benchmark

`cases.json` holds positions with what a user might say ("I was thinking…")
and literal checks on the answer. Every expected fact was verified with
Stockfish before it went in.

```sh
set -a; source .env; set +a
chess-trainer bench --llm-model accounts/fireworks/models/gpt-oss-120b \
  --price-in 0.15 --price-out 0.60 --llm-max-tokens 4096 --out bench/results.jsonl
```

Each case runs in a fresh conversation. `--out` appends one JSON line per case
(answer, tool calls, checks, tokens, cost) for reading answers afterwards.
`--only <id-part>` runs a subset.

## Spending guard

Prices come from the model presets (`crates/trainer-llm/models.json`,
`chess-trainer models`), with cached input billed at its own price; give
`--price-in` / `--price-out` (USD per 1M tokens) for other models. The run stops once the estimated spend passes `--max-cost` (default
$0.25). A 7-case run is roughly 60k prompt + 15k completion tokens; reasoning
models use more completion tokens.

## Checks

A case passes when the answer:

- contains every `expect` substring and no `forbid` substring (case-insensitive);
- mentions no **ungrounded move**: a SAN move that is neither legal in the
  position nor present in anything the model was given (bundle, tool
  results, the user's words) — i.e. an invented move;
- uses no gendered pronouns for the sides;
- was not cut off at the token limit;
- came after calling every tool in the case's `tools` (e.g.
  `candidate_plans`), when the case lists any;
- for `verdicts`: some `check_claims` result has a claim of that `kind`
  whose text contains `about` with that verdict (`true|partly` allows
  either): the player's words became the right claim and the tool judged
  it so.

The checks are deliberately literal; read the answers in `--out` too.

## Prices (USD per 1M tokens, fetched 2026-11-30)

Fireworks (fireworks.ai/pricing, serverless standard):

| Model id (`accounts/fireworks/models/…`) | Input | Output |
|---|---|---|
| nemotron-lightning-3p5-30b-a3b | 0.05 | 0.20 |
| gpt-oss-120b | 0.15 | 0.60 |
| glm-5p3-flash | 0.15 | 0.50 |
| deepseek-v4p1-flash | 0.30 | 1.20 |
| minimax-m3 | 0.30 | 1.20 |
| nemotron-3-ultra-nvfp4 | 0.60 | 2.40 |
| glm-5p3 | 1.40 | 4.40 |
| qwen3p8-max | 2.00 | 6.00 |
| kimi-k3p1-pro | 2.00 | 10.00 |
| kimi-k3 | 3.00 | 15.00 |

Anthropic (platform.claude.com pricing; needs the Anthropic backend, not
yet built):

| Model | Input | Output |
|---|---|---|
| Claude Haiku 5.5 | 0.10 | 0.50 |
| Claude Sonnet 5.5 | 2.00 | 10.00 |
| Claude Opus 5.5 | 4.00 | 20.00 |

## Results

Raw runs (one JSON line per case, with the full answer) are in `results/`.

2026-11-30, Fireworks, `--llm-max-tokens 4096`
([results/2026-11-30-fireworks.jsonl](results/2026-11-30-fireworks.jsonl)):

| Model | Passed | Cost per run |
|---|---|---|
| deepseek-v4p1-flash | 7/7 | $0.022 |
| minimax-m3 | 7/7 | $0.022 |
| glm-5p3-flash | 7/7 | $0.009 |
| nemotron-lightning-3p5-30b-a3b | 7/7 | $0.006 |

The file also has two earlier `scholar-ask-threat` FAILs. Nemotron's was a false
positive (squares like "the knight on c6" were read as pawn moves; fixed).
GLM's was real: it invented "3...g6 4.Qxe5+ wins a pawn", where the knight on c6
recaptures. Both cases passed when re-run. `gpt-oss-120b` is listed by the API
but returned 404 (not deployed).

All models passed everything, so these 7 cases are too easy to tell models apart.

Harder cases (Greek gift that fails, Lucena, a plan for the side not to move,
a free-form question without a bundle), same day
([results/2026-11-30-fireworks-hard.jsonl](results/2026-11-30-fireworks-hard.jsonl)):

| Model | Passed (of 5) | Cost |
|---|---|---|
| deepseek-v4p1-flash | 5 | $0.024 |
| glm-5p3-flash | 5 | $0.010 |
| nemotron-lightning-3p5-30b-a3b | 4 | $0.003 |
| minimax-m3 | 3 | $0.015 |

All failures were real. On `opera13-plan-not-to-move`, two models treated
Black's ...Qb4 as if Black were to move and skipped White's 13.Rxd7 (one also
said Black is down material; Black is a point up). On `greek-gift-explore`,
minimax brought in moves that are nowhere in the analysis and used "his".
Every model rejected the unsound Greek gift.

User-reported position (`fxe5-recapture-ask`): before the fix, a model reported
"+6" for the user's plan. That came from `test_line` on 16.fxe5 Nxe5 17.Nxe5,
where Black's recapture loses a piece. `test_line` now warns about bad moves
in a tested line. After the fix ([results/2026-11-30-fireworks-fxe5.jsonl](results/2026-11-30-fireworks-fxe5.jsonl)):
deepseek-v4p1-flash passed with a correct answer (Black plays 16...a5; Rab1
belongs after a3 and Bd4), but used 20 tool calls and 52k prompt tokens
($0.025). nemotron-lightning ran out of tokens without an answer.

Cost note: results up to the fxe5 case were estimated without prompt caching
(every prompt token at the full input price). Fireworks caches repeated
prompt prefixes (e.g. 5,858 of 9,441 tokens on a follow-up, billed at $0.006
instead of $0.30 per 1M for DeepSeek), so those costs are upper bounds. Runs
from now on record `cached_prompt_tokens` and use the cached price.

### Explaining mistakes

Seven `mistake <move>` cases (the FEN is the position before the move; the
coach explains it from the facts of `mistakes.rs`), one per kind: allowed
mate (Scholar's), hung queen, missed queen win, missed back-rank mate,
ignored threat (Légal), positional (Opera 6...Nf6) and the
Blackburne–Shilling 5.Nxf7. Each was checked with `review --explain` twice
before it went in. Same day
([results/2026-11-30-fireworks-mistakes.jsonl](results/2026-11-30-fireworks-mistakes.jsonl)):

| Model | Passed (of 7) | Cost |
|---|---|---|
| glm-5p3-flash | 7 | $0.008 |
| deepseek-v4p1-flash | 7 | $0.012 |
| minimax-m3 | 7 | $0.011 |
| nemotron-lightning-3p5-30b-a3b | 6 | $0.004 |

No model called a tool: the facts were enough. Nemotron's one failure was
the checker's: it wrote "O‑O" with a Unicode hyphen (now normalised). Read
the answers too — the literal checks miss some errors: Nemotron called
Black's queen on g5 a White weakness in the Blackburne–Shilling case, and
GLM garbled a line in the positional case ("10. Bh5 11. O-O" where the
facts had other moves).

### Greek answers

Six cases with `"lang": "el"` (ids `el-…`): Greek copies of two plan cases,
an ask, an explore and two explain-mistake cases, the user's words in
Greek. Besides the usual checks, the answer must be written in Greek: more
Greek than Latin letters (moves are Latin) and no letters from a third
script. Same day
([results/2026-12-01-fireworks-greek.jsonl](results/2026-12-01-fireworks-greek.jsonl)):

| Model | Passed (of 6) | Cost |
|---|---|---|
| glm-5p3-flash | 6 | $0.009 |
| deepseek-v4p1-flash | 6 | $0.011 |
| minimax-m3 | 6 | $0.015 |
| nemotron-lightning-3p5-30b-a3b | 3 | $0.004 |

Read, not just checked: GLM, DeepSeek and MiniMax write natural Greek with
the glossary's terms ("παίρνει τη βασίλισσα", "απόλυτο κάρφωμα") and
sometimes gloss "σοβαρό λάθος (blunder)". Nemotron's Greek is broken: Hebrew
and Arabic words mixed in, "σπόρους" (seeds) for points, English tool text
quoted as is. The first three got `"languages": ["el"]` in `models.json`;
the page warns for any other model. An earlier run (same cases) showed
DeepSeek quoting "White mates in 1" verbatim, so the instruction now says
to put the English `*_text` fields into Greek.

### Explaining mistakes: judged changes (user report)

A reported answer for Gukesh–Sindarov, WCh 2026 game 6, 21.Qe2 (case
`mistake-wch26-g6-qe2`) blamed the move for ending a pin of White's own
knight (Bd5 against Qf3), repeated our fact "White gives a pawn for a
knight" (literally right, but White *wins* a knight for a pawn) and invented
an "f3–h3 diagonal". Fixes: material is worded by who comes out ahead; the
bundle sends `changes` (pins and loose pieces gained or lost, each judged
for the mover) instead of raw features, with "only a worse change can be
the reason"; a no-geometry rule in the system prompt. All explain cases
then passed on deepseek-v4p1-flash and glm-5p3-flash (18/18 plus the new
case on both, [results/2026-12-01-fireworks-mistakes-changes.jsonl](results/2026-12-01-fireworks-mistakes-changes.jsonl)),
with about 15% fewer prompt tokens.

### What a move prevents (user report)

Asked "what purpose does a3 serve — is it meant to prevent Nb4, which could
then take on a2?" (Gukesh–Sindarov, WCh 2026 game 6, after 17.a3; case
`purpose-wch26-g6-a3`), the coach answered "a3 does not prevent Nb4, it is
still a legal move" and checked what Nb4 attacks *after* a3, where a2 is
empty. The user was right: with a free move Black plays 17...Nb4 18.Bd2
Nxa2+ (-2.31, Stockfish d22), and after 17.a3, 17...Nb4 18.axb4 wins the
knight. The tools only looked forward from the current position, so the
model could not see the position before the move. Fix: the `move_purpose`
tool (the opponent's ideas with a free move and what the move does to each)
and a prompt rule that "X prevents Y" means Y no longer works, not that it
is illegal. The case passed on deepseek-v4p1-flash, glm-5p3-flash and
minimax-m3 (all three: "a3 makes Nb4 lose a piece; Bxa2 is gone"). Full run on deepseek-v4p1-flash with the new tool and rule: 27/28
([results/2026-12-01-fireworks-move-purpose.jsonl](results/2026-12-01-fireworks-move-purpose.jsonl));
the one miss, `greek-gift-plan` (no "Bxg5"), failed the same way in two
earlier deepseek runs.

### Explaining a stretch (rolling window)

Mode `drift` with `moves`: the coach explains a stretch of one side's moves
from the `drift.rs` report (the side's plan as piece routes and pawn moves,
the engine's line and plan from the same position, which played moves it
shares, the opponent's threat at the start). Two cases from a club game
(Black 6...Nbd7–9...Nb6, found by the review; White 18.Rfb1–21.Nc3, given
explicitly). The engine's first move there depends on depth, so the cases
check the stretch's own plan; the grounding check catches invented moves.
deepseek-v4p1-flash, glm-5p3-flash and minimax-m3: 6/6, about $0.001 per
answer, no tool calls
([results/2026-12-01-fireworks-drift.jsonl](results/2026-12-01-fireworks-drift.jsonl)).
The cases forbid nothing: "blunder" and then "was a blunder" both failed
correct answers ("the accumulation, not one blunder"; "No single move was a
blunder").

The engine's hash is now cleared before every search (reproducible
results, see CLAUDE.md). Full run on deepseek-v4p1-flash after that change:
28/30 ([results/2026-12-01-fireworks-clear-hash.jsonl](results/2026-12-01-fireworks-clear-hash.jsonl));
the misses were the drift `forbid` above and "his" in
`mistake-opera-positional`, which deepseek also wrote in an earlier run.

### Key moments

Mode `summary` with `items` (saved explanations with worded evals): the
coach sums the game up from them, with no tools. Case `summary-wch26-g6`
(three explanations from Gukesh–Sindarov game 6; the swing is 23.Qg4??):
deepseek-v4p1-flash, glm-5p3-flash and minimax-m3 3/3, no invented moves,
$0.0006–0.0014
([results/2026-12-01-fireworks-summary.jsonl](results/2026-12-01-fireworks-summary.jsonl)).


### Positional facts in the bundle (0.3.0)

The plan and explore bundles now carry `positional_facts` from
`profile.rs` (bad/good bishops, outposts, passive pieces, development,
weak pawns, majorities, rooks). Same 13 plan/explore cases (incl. Greek)
before and after, 2026-12-05
([before](results/2026-12-05-fireworks-profile-before.jsonl),
[after](results/2026-12-05-fireworks-profile-after.jsonl)):

| Model | Passed before | Passed after | Cost before | Cost after | Answers using positional facts |
|---|---|---|---|---|---|
| deepseek-v4p1-flash | 13 | 12 → 13* | $0.031 | $0.030 | 2 → 8 |
| glm-5p3-flash | 12 → 13* | 11 → 12* | $0.021 | $0.021 | 4 → 5 |

\* With the checker fix below. Three failures (one before, two after) were
the checker's: the model named a piece by its square ("Nd7 is passive",
"with Rd1 already there", "attacks the Qb3") and the checker took it for an
invented move. A token like `Rd1` now counts as grounded when a rook stands
on d1. The remaining glm failure after is "she" for the queen
(`scholar-plan-nf6`), unrelated to the profile. Cost unchanged.

Read, not just checked: the facts were used where they fit ("the d5 outpost
and the queenside majority are long-term trumps, but they are not needed
now" next to 16.Qb8+), with two loose uses: glm called a 1-vs-0
development gap "a piece down in development", and deepseek concluded from
"Bc8 has 0 squares" that the pressure belongs on the dark squares, which
is its own inference. In Greek, glm first left "outpost" and "d-file" in
English; with the new glossary terms both models passed 6/6
([greek](results/2026-12-05-fireworks-profile-greek.jsonl)) and used
φυλάκιο, ανοιχτή στήλη, υποψήφιο ελεύθερο πιόνι.

### Plans from several engine lines (0.3.0 step 2)

Two `ask` cases on a Queen's Gambit Declined Exchange position (after
10...Nf8) that must call `candidate_plans` (new `tools` field: the case
fails if the model did not call it). White's plan: the good lines share h3
and a rook to e1 (4 of 5). Black's plan: White's recurring replies are the
minority attack (b4, Rc1, a3) and Ne5. 2026-12-06
([results](results/2026-12-06-fireworks-plans.jsonl)):

| Model | Passed | Cost (2 cases) | Tool calls | Time |
|---|---|---|---|---|
| deepseek-v4p1-flash | 1/2 | $0.016 | 7, 16 | 65 s each |
| glm-5p3-flash | 2/2 | $0.004 | 2, 3 | 46 s each |

The first run failed 3 of 4 on moves the models shortened from the tool's
words: "a White rook goes to c1" became `Rc1`, which was in nothing they
were given. Each move now carries its short form ("a White rook goes to e1
(Re1)"). The remaining failure is the model's own chess: deepseek wrote
"a3 stops ...Nb4/...Bb4", a reason no tool gave. Both models used the
"good lines share" wording, gave the shared moves with their counts, and
named the opponent's plan from `opponent_shared_moves`. Most of the time
is the tool (~35 s at depth 20); deepseek also called up to 16 other tools
(test_line on its own ideas).

Then (same day) each shared move got **what it does**, from `plans.rs`
`roles` (static, no engine): squares it takes away from enemy pieces,
with the moves it rules out ("h3 takes g4 away from the Black knight f6
and bishop c8 (no ...Ng4, ...Bg4)"), the room it makes for a later move,
later moves it supports, enemy major pieces it lines up with. Asking
`move_purpose` ("what does it prevent") first found nothing for h3, Re1,
a3 here (no Black idea was worth even 0.3 pawns) and added ~25 s; the
static roles cost nothing. The checker also grounds a piece named by its
square anywhere in the tool output ("queen e7" → `Qe7`), not only in the
current position (D3).
([results](results/2026-12-06-fireworks-plans-roles.jsonl)):

| Model | Passed | Cost (2 cases) | Tool calls |
|---|---|---|---|
| deepseek-v4p1-flash | 2/2 | $0.010 | 5, 7 |
| glm-5p3-flash | 1/2 → 2/2* | $0.005 | 2, 3 |

\* The failure was `Qe7` for the queen on e7 in the tool's own words; a
rerun with the checker fix passed. All four answers gave h3's reason from
the tool ("takes g4 from the f6 knight and c8 bishop") instead of their
own, and deepseek stopped testing its own ideas with `test_line` (7
calls instead of 16).

Then **named plans** (`plans.rs` `patterns`, literal): pawn breaks (a
push after which the pawn attacks an enemy pawn), minority attack (a wing
pawn pushed to its 4th rank where its side has fewer pawns), majority
advance (two or more pawns of the bigger wing pushed), manoeuvres (a piece
moved twice or more and still on the board, named by its starting square:
Bg5–h4–g3 and Bg5–f4–h2 are both "the White bishop g5 retreats"). The
QGD now reads "the White bishop g5 retreats (3 of 5)" and, for Black, "a
White minority attack on the queenside (3 of 5: b2-b4 …)". The black case
also expects "minority". 4/4
([results](results/2026-12-06-fireworks-plans-patterns.jsonl)): deepseek
$0.016, glm $0.006; both name the minority attack and the bishop retreat
with its two routes.

Then a **coach mode** of its own (the page's "Plans for White / Black"
button; `modes::compose` runs `candidate_plans` first and sends the result
as the analysis): cases `qgd11-plansmode-white` / `-black`, mode `plans
white|black`, no question, the same expect/forbid as the `ask` cases.
2026-12-07, 4/4 with no tool calls
([results](results/2026-12-07-fireworks-plans-mode.jsonl)): deepseek
$0.006, glm $0.003 for both cases, about half the cost of `ask`. The
times in the run leave out the ~35 s of engine work, which comes before
the model starts. Both answers for Black start with the free-move warning.

### Trades and pawn endings (0.3.0 step 2, D7)

Two `ask` cases that must call the new tools: `qgd11-trade-light-bishops`
(should White trade Bd3 for Black's light-squared bishop? `trade_value`
says -0.37 for White: no) and `rook-ending-trade-into-pawn-ending` (a pawn
up, Rxc8 Kxc8 or keep the rooks? `pawn_ending` is winning either side to
move; the engine's best is the trade, +5.17 vs +3.60 for Rc4). 2026-12-07,
4/4 ([results](results/2026-12-07-fireworks-trades.jsonl)): deepseek
$0.0096 (9 and 4 tool calls), glm $0.0028 (2 and 3). Both explain the
bishop verdict from the profile (Bc8 hemmed in by its own pawns, Bd3
active). Seen in earlier runs: glm adding its own king-and-pawn ideas
("Black's king is cut off") next to the tool's verdict. The first version
of the rook case was broken (Black's king could not recapture on c8, so
Rxc8+ just won a rook); deepseek said so and failed the expectation, which
was the case's fault. At depth 30 `pawn_ending` took two minutes; now 22.

### Checking the player's reasoning (0.3.0 step 3)

`check_claims` (D8): four `ask` cases where the player explains the move
just played (`last_move`) and the model must call the tool; each case
also lists the verdicts the claims must get. Two Knights 4.Ng5 "to attack
f7 and stop ...Nxe4" (both true); QGD 11.Bxf6 "to win d5, and bishop for
knight is a good trade" (attack d5 partly: a defender gone, d5 still held;
trade false, -0.55); 11.a3 "to stop ...Bb4" (partly: ...Bb4 becomes a
blunder but was never a threat); 11.Rab1 "for b4 and b5" (partly: the good
lines play b4, not b5). 2026-12-07
([results](results/2026-12-07-fireworks-claims.jsonl)):

| Model | Passed | Cost (4 cases) | Tool calls |
|---|---|---|---|
| deepseek-v4p1-flash | 4/4 | $0.014 | 2, 10, 5, 2 |
| glm-5p3-flash | 2/4 | $0.012 | 2, 2, 2, 3 |

glm's failures change between runs: on Bxf6 it ran its hidden reasoning
to the token limit (twice in three runs; it passed once), on Rab1 it once
answered from other tools without `check_claims`. In an earlier run it
also gave the trade as "f6 for f6" (the tool now reads that as the piece
that went to f6) and added "a3 supports b4 later", its own idea, which the
checker flagged. deepseek once named the wrong piece in the trade (d3) and
called the tool again with g5 after reading the result.
