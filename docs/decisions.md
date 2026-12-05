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
piece.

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

**Decision.** A plan is what *recurs across several good lines*, each
rebuilt from fresh searches — never the tail of one PV.
- Probes that describe plans search at depth 20 (12–16 diverge after 2–3
  plies).
- A line is trusted 4 plies at a time: take 4 plies of the PV, search
  again from there, take 4 more; at most 12 plies. Nothing past 12 plies
  is stated as a goal.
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
