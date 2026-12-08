# Decisions and approaches

Why things are built the way they are: what was considered, what was
measured, what was chosen. Newest last. Hard rules and implementation
subtleties stay in `CLAUDE.md`; this file keeps the reasoning behind design
choices so they are not re-argued without new evidence.

Each entry: **Context** (the question), **Decision**, **Evidence** (with a
way to reproduce it), **Consequences**. Status is *accepted*, *superseded
by Dn* or *open*.

---

## D1. Positional knowledge: hand-written detectors, not a trained model

*2026-12-05, accepted.*

**Context.** For plans in human terms ("my knight is bad, trade it for
their good bishop; the trade leaves me a passed pawn") the coach needs an
abstract view of the position. Option: train a model to recognise
concepts.

**Decision.** Literal, unit-tested detectors in `trainer-core`
(`profile.rs`): good/bad bishop, outposts, passive pieces, development,
weak pawns, majorities, candidate passers, rook placement. Whether a
feature *matters* is the engine's call (probes like `trade_value`,
`pawn_ending`, see the 0.3.0 plan), never the detector's.

**Evidence.** No open labelled dataset for strategic concepts exists;
Lichess puzzle themes (CC0) cover tactics only. Detectors keep the "LLM
never calculates" rule checkable: every sentence traces to a definition.

**Consequences.** Revisit learned concept probes only if detectors fall
short on the bench. Stockfish's classical eval terms (removed in SF16) are a
list of ideas only: GPL, so we write our own from textbook definitions.
Space was left out: "squares behind own pawns" called the French Advance
equal, and no better definition is settled yet.

## D2. Positional facts go into the plan/explore bundles

*2026-12-05, accepted.*

**Context.** Adding `positional_facts` changes what every model sees.

**Decision.** Plan and explore bundles carry the profile's `facts`
(sentences only, not the structured data, to save tokens).

**Evidence.** bench/README.md "Positional facts in the bundle": same 13
cases before/after on deepseek-v4p1-flash and glm-5p3-flash, same pass
rate and cost; answers using positional ideas 2 → 8 of 13 on deepseek.

**Consequences.** The Greek glossary needs every new term (glm left
"outpost" in English until it had one).

## D3. Bench: a piece named by its square is not a move

*2026-12-05, accepted.*

**Context.** Answers like "with Rd1 already on the open file" failed as
"invented move Rd1".

**Decision.** A token `Xsq` counts as grounded when a piece of type X
stands on sq: no piece moves to its own square, so it can only name the
piece. Also (2026-12-06) when the tool output names that piece by square
("queen e7"): `candidate_plans` describes positions along a line.

**Evidence.** 3 false failures in the D2 runs (Qb3, Nd7, Rd1); test in
`bench.rs`.

## D4. The engine's first line is not a plan

*2026-12-05, accepted.*

**Context.** Step 2 of 0.3.0 was going to diff the profile at the start
and end of the engine's principal variation (PV) and call that "the plan".
Question: is the PV a plan at all, and to what depth can it be trusted?

**Reasoning.** An engine doesn't plan; the PV is a by-product of picking
the first move. Later plies are searched ever shallower, so the tail is a
guess. A plan should survive the opponent's other reasonable replies; one
line can't show that. In quiet positions several plans lie within a few
tenths of a pawn and the PV picks one by a hair.

**Evidence.** `crates/trainer-core/examples/pv_stability.rs`, Stockfish 19,
one thread, `ucinewgame` before every search. 34–35 positions from the 11
games in the user's library (plies 20/30/40/50, not in check, |eval| <= 3
pawns). For each: the PV at depth d, then a fresh depth-d search after
every PV ply (does it pick the PV's move?), and a *rebuilt* line made of
fresh searches only. "Goals" = profile facts and piece counts the line
gains or loses (pieces traded, passed pawns, outposts occupied, rooks on
open files, …); "recall" = share of the PV's goals that the rebuilt line
also reaches after the same number of plies; "keys" = the side's
piece-to-square moves in any order (`plan.rs` `MoveKey`).

| | depth 12 | depth 16 | depth 20 |
|---|---|---|---|
| Exact PV survives (median plies) | 3 | 2 | 5 |
| Fresh search agrees, plies 1–2 | 69–83% | 62–68% | 88–91% |
| Fresh search agrees, plies 10–15 | 12–67% | 61–68% | 47–74% |
| Goal recall at 4 / 8 / 12 / 16 plies | .79 / .60 / .62 / – | .86 / .55 / .56 / .50 | .97 / .68 / .67 / .58 |
| Key recall at 4 / 8 / 12 / 16 plies | .81 / .66 / .58 / – | .78 / .57 / .48 / .42 | .93 / .76 / .65 / .55 |
| Eval drift after 8 / 16 plies (median cp) | 29 / 26 | 12 / 23 | 10 / 12 |
| Time per search (rough, 3 runs sharing the CPU) | 0.06 s | 0.4 s | 1.5 s |

Read:
- At depth 20 the first ~4 plies are trustworthy: moves agree ~85–90%,
  97% of the goals are reached. Depths 12–16 are not: the PV changes after
  2–3 plies.
- Beyond 8 plies a third of the PV's goals don't happen in the rebuilt line,
  and by 16 plies almost half — at every depth. More depth helps the start
  of the line, not its tail.
- The eval along the PV stays within ~0.1–0.3 pawns: the tail is *a* good
  continuation, one of several, not *the* continuation.
- No goal type was reliable enough to trust from one line (per-type
  samples too small to rank; most survive 50–85% at 12 plies).

Caveats: 34 positions from 11 games, fixed plies, no quiet-position
filter; piece counts make goal recall look a little better (a trade on
move 3 is easy to match). Raw results not committed (the user's private
games); re-run the example on any PGN set.

*Master games (added the same day).* 336 positions from 92 World
Championship match games, 1972–2021 (23 matches, 4 games each; list and
rebuild script in `docs/data/`, see D5), depth 20, same method:

| depth 20 | user's games (35) | World Championship games (336) |
|---|---|---|
| Exact PV survives (median / mean plies) | 5 / – | 3 / 4.6 |
| Fresh search agrees, plies 1–4 | 85–91% | 71–79% |
| Fresh search agrees, plies 10–15 | 47–74% | 59–65% |
| Goal recall at 4 / 8 / 12 / 16 plies | .97 / .68 / .67 / .58 | .81 / .69 / .62 / .59 |
| Key recall at 4 / 8 / 12 / 16 plies | .93 / .76 / .65 / .55 | .84 / .69 / .60 / .54 |
| Eval drift after 4 / 8 / 12 / 16 plies (median cp) | – / 10 / – / 12 | 6 / 7 / 9 / 13 |

By game ply (masters): plies 20 / 30 / 40 / 50 give goal recall at 8
plies .66 / .67 / .70 / .73 and at 12 plies .61 / .58 / .68 / .62: no
phase is clearly more reliable, so one rule for the whole game.

Read: master positions are more balanced, with more moves of almost equal
value, so even the start of the line is less certain (a fifth of the
goals at 4 plies are reached another way). From 8 plies on both sets
agree: about two thirds of the goals at 8–12 plies, under 60% at 16, and
the eval barely moves (one good continuation among several). The
decision below holds; the masters make "rebuild from fresh searches and
look for what recurs" more necessary, not less. Results:
`docs/data/wch-pv-stability-d20.jsonl` (`--summary` reprints the tables).

**Decision.** A plan is what *recurs across several good lines*, each
rebuilt from fresh searches — never the tail of one PV.
- Probes that describe plans search at depth 20 (12–16 diverge after 2–3
  plies).
- A line is trusted 4 plies at a time: take 4 plies of the PV, search
  again from there, take 4 more; at most 12 plies. Nothing past 12 plies
  is stated as a goal. (4 plies: 81–97% of goals hold; 2-ply segments
  would double the cost for a gain not measured yet.)
- Candidates: MultiPV lines within ~0.5 pawn of the best. A goal reached
  by 2+ lines is part of a plan; a goal in one line only is a move-order
  detail. Each group of lines is one idea with its own eval.
- Wording: "the good lines share these goals", never "the best plan is".

**Consequences.** Cost: ~1.5 s per depth-20 search on one thread; 4–5
candidates × 3 segments ≈ 15 searches ≈ 20 s. Fine for "explain this" or
Q&A preparation in the background (status events like the review), too
slow to sit inside every coach answer; cache per position. More engine
threads would cut it but make results less reproducible (an opt-in
setting, not a default).

## D5. Public game collections: commit the recipe, not the PGN

*2026-12-05, accepted.*

**Context.** Measurements like D4 should be reproducible on well-known
games, not only on the user's private ones. The World Championship games
came from PGN Mentor's player files (pgnmentor.com), which are free to
download but carry no licence ("Copyright 64 Squares"); in the EU a
collection can also be protected as a database, whatever the games' own
status.

**Decision.** The repo holds what is needed to rebuild the set exactly,
and our own output, but not the PGN:
- `docs/data/select_wch.py`: download URLs in its docstring and the
  selection (World Championship events, 42+ plies, duplicates dropped,
  matches with 6+ games, 4 games spread over each match);
- `docs/data/wch-games.tsv`: the 92 selected games (event, round, date,
  players, result), so a different download can be checked against it;
- results such as `wch-pv-stability-d20.jsonl`: single positions (FEN)
  with engine lines, not game scores.

**Consequences.** Anyone re-running needs the download (6 zip files,
a few MB). A source with an explicit open licence (Lichess database,
CC0) can be committed directly when we need one; the user's own games
are never committed.

## D6. candidate_plans: what counts as a goal

*2026-12-05, accepted (first version; revisit with a bench).*

**Context.** Implementing D4 on a Queen's Gambit Declined exchange
position (after 10...Nf8) and a World Championship position at ply 40,
looking at the output by hand.

**Decision.**
- Goals are trades (like-for-like pairs first, then the net exchange
  worded by `exchange_text`) and profile facts gained or lost. Passive
  pieces are left out: keyed by square, every move of such a piece read as
  a goal and they filled every list.
- The side's moves count too, as piece + target square (`plan.rs`
  `MoveKey`). In the QGD the five good lines shared almost no positional
  goal but clearly shared moves: h3 and a rook to e1 in 4 of 5, and for
  Black ...a5, ...Ne4, ...g6, ...Ne6 (against White's b4 minority attack
  when Black was asked). The opponent's recurring replies are listed too.
- Ideas: lines grouped by goals ∪ moves at Jaccard >= 0.3 (0.4 split the
  "h3, Re1, keep the bishop" lines apart; 0.3 gives h3/Rab1 and
  Rae1/a3 = "trade on e7, Ne5", which is the chess).
- A line is not cut inside an exchange or a series of checks: it goes on
  up to 4 plies past 12 while the last move was a capture or check (one
  line ended "16. e4 Nxe4" = "White loses a pawn").
- Each line carries the eval of its last fresh search: one line "won a
  knight for a pawn" and was still +0.01, so the material was not the
  point.

- Each shared move says what it does, statically (`roles`): squares
  taken from enemy pieces with the moves ruled out, room made for a later
  move, later moves supported, enemy major pieces lined up with. Tried
  first: `move_purpose` on the 3 most common moves. In the QGD it found
  nothing to prevent for h3, Re1, a3 (Black's free-move ideas were all
  within 0.3 pawns) and added ~25 s. Without a reason in the facts, a
  model wrote its own ("a3 stops ...Nb4/...Bb4"); with the roles all four
  bench answers used the tool's ("h3 takes g4 from the f6 knight and c8
  bishop").

- Named plans (`patterns`), literal: pawn break, minority attack (one
  push to the 4th rank on the wing where the side has fewer pawns),
  majority advance (two or more pawns of the bigger wing: a single ...a5 in
  the QGD is against b4, not an advance), manoeuvre (a piece moved twice
  or more, still on the board, not back on its square, named by its
  starting square, so different routes of "the bishop g5 retreats" match).
  Counted across lines like the moves.

**Evidence.** By hand on two positions only; `tests/engine.rs`
`candidate_plans_rebuild_lines_and_find_shared_goals` checks the
structure, not the chess. A bench case is the next check.

**Consequences.** ~35 s per position on one thread (MultiPV 5 at depth 20
is most of it): fine for Q&A preparation in the background, too slow for
a live answer. Manoeuvres that reach different squares for the same
purpose are not matched yet.

## D7. Trades and pawn endings: take the pieces off the board

*2026-12-07, accepted (first version).*

**Context.** "Trade my bad bishop" and "simplify into the pawn ending"
are claims about a position the game has not reached. Playing the trade
out needs a concrete sequence (often none exists yet); asking the model
is calculating.

**Decision.** Measure the pieces, not the route: take them off the board
(`simplify::without`), keep everything else (same side to move), and
compare engine evals.
- `trade_value`: both pieces off, depth 20 for both evals (the same limit,
  so the difference is the trade's). Under 0.25 pawns = "makes little
  difference". Refused when the position is not quiet (check, or any loose
  piece): there the tactics decide and a trade's value means nothing.
  Removing a piece can leave another one loose (a French Advance: Be2
  defended b5, so "Be2 for Bd7" read -1.63, mostly the pawn); such pieces
  are listed in `loose_without` and the verdict says part of the
  difference may be that. Refusing instead would rule out most real
  trades, which do involve defenders.
- `pawn_ending`: every piece except kings and pawns off, evaluated with
  White and with Black to move, because the move often decides (K+P with
  the opposition: 0.00 vs +6.96). Depth 22: depth 30 took two minutes
  with ten pawns on one thread for the same verdicts.

**Evidence.** QGD after 10...Nf8: Bg5 for Be7 -0.08 (little difference),
Bd3 for Bc8 -0.37 (bad for White: the good bishop for the bad one, the
textbook verdict). Bench: two `ask` cases that must call the tools, 4/4 on
deepseek and glm (bench/README.md).

**Consequences.** Both are hypothetical and say so (`definition`). A
recapture lands on another square in a real exchange, which this ignores;
the engine's lines are the check for that.

## D8. check_claims: the model types the claims, the code judges them

*2026-12-07, accepted (first version).*

**Context.** "Why did you play this?" answers mix several ideas ("to
attack f7 and stop ...Nxe4"). Letting the model judge them is
calculating; a free-text "explain my reasoning" tool would hide which idea
failed.

**Decision.** The model only turns the words into typed claims (attack,
defend, prevent, trade, plan, structure); each kind has a literal check
and comes back true / partly / false / unclear with evidence, next to the
move's own verdict (a claim can hold while the move is a mistake).
- "Partly" is where the teaching is: an attack that only removes a
  defender (Bxf6 against d5), a prevented move that was never a threat
  (a3 against ...Bb4: a blunder after a3, but +0.50 with a free move vs
  +0.33 after a3), follow-ups found for some moves only.
- A threat is what `move_purpose` calls one: worth `RELEVANT_CP` (0.5
  pawns) more to the opponent with a free move than after the move.
  Without that, every "prevent" claim that made a move illegal or bad came
  back true, threat or not.
- Follow-up moves are looked for in every engine line within 0.5 pawns
  (MultiPV 3), not one PV (D4): with the PV alone, "h3 then Rfe1" in the
  QGD came back false at depth 18; the third good line plays it.
- Structure goals reuse `plans::state` (the D6 goal tokens), checked after
  the move and then along the engine's line (8 plies) = partly.

**Evidence.** CLI checks on the Two Knights (4.Ng5) and the QGD exchange
position (h3, a3, Rab1, Bxf6), an engine test, four bench cases with
expected verdicts: deepseek 4/4, glm 2/4 (bench/README.md).

**Consequences.** Claims outside the six kinds ("to confuse him", "to keep
the tension") get no check; the model must say so instead of judging them.
MoveKey matching counts Rae1 for "Rfe1" (same piece, same square), and the
evidence shows which move matched.
