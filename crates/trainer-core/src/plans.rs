//! "What are the plans here?" from several engine lines, not from one.
//!
//! The principal variation is not a plan (docs/decisions.md D4): at depth 20
//! its first ~4 plies mostly hold, a third of its goals are gone by 8–12
//! plies. So: the MultiPV lines within [`WINDOW_CP`] of the best, each
//! rebuilt [`SEGMENT`] plies at a time from fresh searches up to
//! [`MAX_PLIES`]; a line's *goals* are the positional facts and trades it
//! reaches. Goals reached by 2+ lines are a plan; goals of one line only
//! are move-order detail.

use std::collections::{BTreeMap, BTreeSet};

use crate::analysis::{AnalysisError, Analyzer};
use crate::drift::{self, PlanSummary};
use crate::engine::{Limit, Score};
use crate::features::{self, side_material};
use crate::mistakes::exchange_text;
use crate::notation;
use crate::plan::{move_key, MoveKey};
use crate::profile;
use cozy_chess::{
    get_between_rays, get_bishop_moves, get_king_moves, get_knight_moves, get_pawn_attacks,
    get_rook_moves, BitBoard, Board, Color, Move, Piece, Square,
};
use serde::Serialize;

/// D4: shallower searches change their line after 2–3 plies.
pub const PLAN_LIMIT: Limit = Limit::Depth(20);
/// MultiPV lines looked at.
const CANDIDATES: usize = 5;
/// A line is a candidate if it is at most this much worse than the best.
pub const WINDOW_CP: i32 = 50;
/// Plies trusted from one search before searching again.
pub const SEGMENT: usize = 4;
/// Nothing further out is stated as a goal.
pub const MAX_PLIES: usize = 12;
/// A line cut in the middle of an exchange or a series of checks would
/// report material that is about to come back: it goes on while the last
/// move was a capture or a check, at most this many plies further.
const SETTLE_PLIES: usize = 4;
/// Two lines are the same idea when this share of their goals and moves
/// is common (0.4 split a QGD's "h3, Re1, keep the bishop" lines apart).
const SAME_IDEA: f64 = 0.3;

#[derive(Debug, Clone, Serialize)]
pub struct CandidateLine {
    /// "14. Rd1" or "14... Rd8".
    pub first_move: String,
    /// The line's eval in the first search, White's view.
    pub eval_white: Score,
    pub eval_text: String,
    /// The last fresh search along the line (8 plies in), White's view: when
    /// the goals say "wins a knight" and this is still equal, the material
    /// is not the point.
    pub eval_late_white: Option<Score>,
    /// The rebuilt line: the first [`SEGMENT`] plies of this MultiPV line,
    /// then [`SEGMENT`] plies of a fresh search, and so on.
    pub line: String,
    /// The planning side's moves: piece routes, regions, pawn moves.
    pub side_moves: PlanSummary,
    pub opponent_moves: PlanSummary,
    /// What is different at the end of the line, as sentences.
    pub goals: Vec<String>,
    /// The planning side's moves as piece + target square ("a White rook
    /// goes to e1"), so `Rfe1` and `Rae1` count as the same move.
    pub side_plays: Vec<String>,
    pub opponent_plays: Vec<String>,
    /// Named patterns in the side's moves (see `patterns`): pawn breaks,
    /// minority attack, majority advance, manoeuvres.
    pub side_patterns: Vec<String>,
    pub opponent_patterns: Vec<String>,
    /// Pattern → how it is played in this line ("g5 → h4 → g3", "b2-b4").
    #[serde(skip)]
    pub pattern_details: BTreeMap<String, String>,
    #[serde(skip)]
    pub moves: Vec<Move>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SharedGoal {
    pub goal: String,
    /// First moves of the lines that reach it.
    pub lines: Vec<String>,
    /// For the side's moves: what the move does where it first appears in
    /// the first of these lines (squares taken, room made, later moves
    /// supported; see `roles`). None when none of these applies.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
}

/// Lines whose goals mostly overlap: one way of playing the position.
#[derive(Debug, Clone, Serialize)]
pub struct Idea {
    pub first_moves: Vec<String>,
    pub eval_text: String,
    /// Goals reached by 2+ of these lines (all goals if the idea has one line).
    pub goals: Vec<String>,
    /// The side's moves in 2+ of these lines (all if the idea has one line).
    pub moves: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CandidatePlans {
    /// The side whose plans these are.
    pub side: &'static str,
    /// True when that side is not to move: the lines start with a free
    /// move (the opponent passes once), as in "what would White do here".
    pub free_move: bool,
    pub depth: String,
    /// A forced mate makes plans moot: only the line is given.
    pub forced_mate: Option<String>,
    pub lines: Vec<CandidateLine>,
    /// Goals reached by 2 or more lines, most common first.
    pub shared_goals: Vec<SharedGoal>,
    /// The side's moves (piece + target square) found in 2+ lines.
    pub shared_moves: Vec<SharedGoal>,
    /// The opponent's replies found in 2+ lines.
    pub opponent_shared_moves: Vec<SharedGoal>,
    /// Named patterns found in 2+ lines; `purpose` holds how each line plays it.
    pub shared_patterns: Vec<SharedGoal>,
    pub opponent_shared_patterns: Vec<SharedGoal>,
    pub ideas: Vec<Idea>,
    /// Goals of a single line: move-order detail, not a plan.
    pub single_line_goals: Vec<SharedGoal>,
    pub facts: Vec<String>,
    /// Where the lines start (after the free move, if any).
    #[serde(skip)]
    pub start: Option<Board>,
}

impl Analyzer {
    /// Plans for `side` (the side to move, or the other side with a free
    /// move), searched at `limit` ([`PLAN_LIMIT`] in the product; tests use
    /// less). About 1 + 2 × candidates searches.
    pub fn candidate_plans(
        &mut self,
        board: &Board,
        side: Color,
        limit: Limit,
    ) -> Result<CandidatePlans, AnalysisError> {
        let saved = std::mem::replace(&mut self.limit, limit);
        let r = self.candidate_plans_inner(board, side, limit);
        self.limit = saved;
        let mut p = r?;
        if p.forced_mate.is_none() {
            Self::add_roles(&mut p);
            p.facts = facts(&p);
        }
        Ok(p)
    }

    fn add_roles(p: &mut CandidatePlans) {
        let Some(start) = p.start.clone() else {
            return;
        };
        for g in p.shared_moves.iter_mut() {
            let Some(line) = g
                .lines
                .first()
                .and_then(|f| p.lines.iter().find(|l| &l.first_move == f))
            else {
                continue;
            };
            let Some(i) = find_play(&start, &line.moves, &g.goal) else {
                continue;
            };
            let r = roles(&start, &line.moves, i);
            if r.is_empty() {
                continue;
            }
            let before = after(&start, &line.moves[..i]);
            g.purpose = Some(format!(
                "{} (in the {} line) {}",
                notation::format_line(&before, &line.moves[i..=i]),
                line.first_move,
                join(&r)
            ));
        }
    }

    fn candidate_plans_inner(
        &mut self,
        board: &Board,
        side: Color,
        limit: Limit,
    ) -> Result<CandidatePlans, AnalysisError> {
        let free_move = board.side_to_move() != side;
        let start = if free_move {
            board.null_move().ok_or(AnalysisError::NoFreeMove)?
        } else {
            board.clone()
        };
        if notation::legal_moves(&start).is_empty() {
            return Err(AnalysisError::GameOver);
        }
        let depth = match limit {
            Limit::Depth(d) => format!("depth {d}"),
            Limit::MoveTimeMs(t) => format!("{t} ms per search"),
            Limit::Nodes(n) => format!("{n} nodes per search"),
        };
        let root = self.analyse(&start, CANDIDATES)?;
        let Some(best) = root.best().map(|l| l.score) else {
            return Err(AnalysisError::GameOver);
        };
        let mut out = CandidatePlans {
            side: notation::side_name(side),
            free_move,
            depth,
            forced_mate: None,
            lines: Vec::new(),
            shared_goals: Vec::new(),
            shared_moves: Vec::new(),
            opponent_shared_moves: Vec::new(),
            shared_patterns: Vec::new(),
            opponent_shared_patterns: Vec::new(),
            ideas: Vec::new(),
            single_line_goals: Vec::new(),
            facts: Vec::new(),
            start: Some(start.clone()),
        };
        if let Score::Mate(n) = best {
            if n > 0 {
                let l = &root.lines[0];
                let text = format!(
                    "{} mates in {n}: {}",
                    notation::side_name(side),
                    notation::format_line(&start, &l.moves)
                );
                out.facts.push(format!("{text}. No plan is needed."));
                out.forced_mate = Some(text);
                return Ok(out);
            }
        }
        let candidates: Vec<_> = root
            .lines
            .iter()
            .filter(|l| best.as_cp() - l.score.as_cp() <= WINDOW_CP && !l.moves.is_empty())
            .collect();
        let start_state = state(&start);
        let mut goal_sets = Vec::new();
        for l in candidates {
            let (moves, eval_late_white) = self.rebuild(&start, &l.moves)?;
            let end = after(&start, &moves);
            let goals = goals(&start, &start_state, &end, side);
            let eval_white = l.score.white_pov(side);
            out.lines.push(CandidateLine {
                first_move: notation::format_line(&start, &moves[..1]),
                eval_white,
                eval_text: eval_white.describe_white(),
                eval_late_white,
                line: notation::format_line(&start, &moves),
                side_moves: drift::summarize(&start, &moves, side),
                opponent_moves: drift::summarize(&start, &moves, !side),
                goals: goals.clone(),
                side_plays: plays(&start, &moves, side),
                opponent_plays: plays(&start, &moves, !side),
                side_patterns: Vec::new(),
                opponent_patterns: Vec::new(),
                pattern_details: BTreeMap::new(),
                moves: moves.clone(),
            });
            goal_sets.push(goals);
        }
        for l in &mut out.lines {
            for (who, list) in [
                (side, &mut l.side_patterns),
                (!side, &mut l.opponent_patterns),
            ] {
                for (name, how) in patterns(&start, &l.moves, who) {
                    list.push(name.clone());
                    l.pattern_details.insert(name, how);
                }
            }
        }
        let pat = |f: fn(&CandidateLine) -> &Vec<String>| -> Vec<Vec<String>> {
            out.lines.iter().map(|l| f(l).clone()).collect()
        };
        let (side_pats, opp_pats) = (pat(|l| &l.side_patterns), pat(|l| &l.opponent_patterns));
        let side_sets: Vec<Vec<String>> = out
            .lines
            .iter()
            .map(|l| {
                l.side_plays
                    .iter()
                    .chain(&l.side_patterns)
                    .cloned()
                    .collect()
            })
            .collect();
        let opp_sets: Vec<Vec<String>> =
            out.lines.iter().map(|l| l.opponent_plays.clone()).collect();
        // Lines are grouped by what they reach and how they get there.
        let both: Vec<Vec<String>> = goal_sets
            .iter()
            .zip(&side_sets)
            .map(|(g, m)| g.iter().chain(m).cloned().collect())
            .collect();

        let firsts: Vec<String> = out.lines.iter().map(|l| l.first_move.clone()).collect();
        let (shared, single) = recurring(&goal_sets, &firsts);
        out.shared_goals = shared;
        out.single_line_goals = single;
        out.shared_moves = recurring(&side_sets, &firsts).0;
        out.opponent_shared_moves = recurring(&opp_sets, &firsts).0;
        let details = |shared: Vec<SharedGoal>, lines: &[CandidateLine]| -> Vec<SharedGoal> {
            shared
                .into_iter()
                .map(|mut g| {
                    let how: Vec<String> = lines
                        .iter()
                        .filter(|l| g.lines.contains(&l.first_move))
                        .filter_map(|l| {
                            l.pattern_details
                                .get(&g.goal)
                                .map(|h| format!("{h} after {}", l.first_move))
                        })
                        .collect();
                    g.purpose = Some(how.join(", "));
                    g
                })
                .collect()
        };
        out.shared_patterns = details(recurring(&side_pats, &firsts).0, &out.lines);
        out.opponent_shared_patterns = details(recurring(&opp_pats, &firsts).0, &out.lines);
        out.ideas = group(&both)
            .into_iter()
            .map(|members| {
                let evals: Vec<Score> = members.iter().map(|&i| out.lines[i].eval_white).collect();
                let sets: Vec<Vec<String>> =
                    members.iter().map(|&i| goal_sets[i].clone()).collect();
                let names: Vec<String> = members.iter().map(|&i| firsts[i].clone()).collect();
                let msets: Vec<Vec<String>> =
                    members.iter().map(|&i| side_sets[i].clone()).collect();
                let common = |sets: &[Vec<String>]| -> Vec<String> {
                    if sets.len() == 1 {
                        sets[0].clone()
                    } else {
                        recurring(sets, &names)
                            .0
                            .into_iter()
                            .map(|g| g.goal)
                            .collect()
                    }
                };
                Idea {
                    eval_text: eval_range(&evals),
                    goals: common(&sets),
                    moves: common(&msets),
                    first_moves: names.clone(),
                }
            })
            .collect();
        Ok(out)
    }

    /// [`SEGMENT`] plies of `pv`, then of a fresh search from there, up to
    /// [`MAX_PLIES`]; then up to [`SETTLE_PLIES`] more from the last search
    /// while the last move was a capture or a check.
    fn rebuild(
        &mut self,
        start: &Board,
        pv: &[Move],
    ) -> Result<(Vec<Move>, Option<Score>), AnalysisError> {
        let mut line: Vec<Move> = pv.iter().take(SEGMENT).copied().collect();
        let mut b = after(start, &line);
        let mut rest: Vec<Move> = pv.iter().skip(SEGMENT).copied().collect();
        let mut late = None;
        while line.len() < MAX_PLIES && !notation::legal_moves(&b).is_empty() {
            let a = self.analyse(&b, 1)?;
            let Some(next) = a.best() else { break };
            let take = SEGMENT.min(MAX_PLIES - line.len());
            if next.moves.is_empty() {
                break;
            }
            rest = next.moves.iter().skip(take).copied().collect();
            late = Some(next.score.white_pov(b.side_to_move()));
            for &m in next.moves.iter().take(take) {
                b.play(m);
                line.push(m);
            }
        }
        let mut prev = after(start, &line[..line.len().saturating_sub(1)]);
        for m in rest.into_iter().take(SETTLE_PLIES) {
            let Some(&last) = line.last() else { break };
            let unsettled = prev
                .color_on(last.to)
                .is_some_and(|c| c != prev.side_to_move())
                || (prev.piece_on(last.from) == Some(cozy_chess::Piece::Pawn)
                    && last.from.file() != last.to.file())
                || !b.checkers().is_empty();
            if !unsettled || !b.is_legal(m) {
                break;
            }
            prev = b.clone();
            b.play(m);
            line.push(m);
        }
        Ok((line, late))
    }
}

/// A move as piece + target square: "a White rook goes to e1 (Re1)".
fn play_phrase(b: &Board, m: Move) -> String {
    let s = notation::side_name(b.side_to_move());
    let san = notation::san(b, m);
    let takes = san.contains('x');
    match move_key(&san) {
        Some(MoveKey::Castle { long }) => {
            format!(
                "{s} castles {}",
                if long { "queenside" } else { "kingside" }
            )
        }
        Some(MoveKey::To { piece: 'P', to }) if takes => format!("a {s} pawn takes on {to}"),
        Some(MoveKey::To { piece: 'P', to }) => format!("{s} plays {to}"),
        // The short form too ("Re1" for Rfe1 or Rae1): models write it
        // anyway, and then it is grounded.
        Some(MoveKey::To { piece, to }) => format!(
            "a {s} {} {} {to} ({piece}{}{to})",
            piece_word(&piece.to_string()),
            if takes { "takes on" } else { "goes to" },
            if takes { "x" } else { "" }
        ),
        None => san,
    }
}

/// `who`'s moves in a line as [`play_phrase`]s, each once, in order.
fn plays(start: &Board, moves: &[Move], who: Color) -> Vec<String> {
    let mut b = start.clone();
    let mut out: Vec<String> = Vec::new();
    for &m in moves {
        if b.side_to_move() == who {
            let text = play_phrase(&b, m);
            if !out.contains(&text) {
                out.push(text);
            }
        }
        b.play(m);
    }
    out
}

/// Index of the first move in a line whose [`play_phrase`] is `phrase`.
fn find_play(start: &Board, moves: &[Move], phrase: &str) -> Option<usize> {
    let mut b = start.clone();
    for (i, &m) in moves.iter().enumerate() {
        if play_phrase(&b, m) == phrase {
            return Some(i);
        }
        b.play(m);
    }
    None
}

/// Squares a piece of `side` on `sq` attacks.
fn attacks_from(b: &Board, sq: Square, piece: Piece, side: Color) -> BitBoard {
    let occ = b.occupied();
    match piece {
        Piece::Pawn => get_pawn_attacks(sq, side),
        Piece::Knight => get_knight_moves(sq),
        Piece::Bishop => get_bishop_moves(sq, occ),
        Piece::Rook => get_rook_moves(sq, occ),
        Piece::Queen => get_bishop_moves(sq, occ) | get_rook_moves(sq, occ),
        Piece::King => get_king_moves(sq),
    }
}

/// What move `idx` of a line does, in literal terms (no engine):
/// - takes squares: empty squares it newly covers that an enemy knight,
///   bishop, rook or queen could have moved to;
/// - makes room: a later own move lands on or passes the square it left;
/// - supports: a later own move goes to a square this piece then defends;
/// - lines up: a rook, bishop or queen now on the same file, rank or
///   diagonal as an enemy queen, rook or king (pieces in between allowed).
///
/// Captures get no "takes squares": the capture is the point, and it is
/// reported as a trade.
///
/// From the QGD bench: "what does it prevent" (free-move ideas) found
/// nothing for h3, Re1, a3, since no Black idea was worth even 0.3 pawns;
/// the point of such moves is squares and preparation.
fn roles(start: &Board, moves: &[Move], idx: usize) -> Vec<String> {
    let before = after(start, &moves[..idx]);
    let mv = moves[idx];
    let side = before.side_to_move();
    let Some(piece) = before.piece_on(mv.from) else {
        return Vec::new();
    };
    if piece == Piece::King && before.color_on(mv.to) == Some(side) {
        return Vec::new(); // castling
    }
    let mut now = before.clone();
    now.play(mv);
    let mut out = Vec::new();

    let capture = before.color_on(mv.to) == Some(!side);
    let mut taken: Vec<String> = Vec::new();
    let mut taken_squares: Vec<String> = Vec::new();
    // The moves it rules out, in SAN: models write "no ...Bg4" anyway.
    let mut ruled_out: Vec<String> = Vec::new();
    if let Some(passed) = before.null_move().filter(|_| !capture) {
        let moved = now.piece_on(mv.to).unwrap_or(piece);
        for sq in attacks_from(&now, mv.to, moved, side) {
            if now.piece_on(sq).is_some()
                || !features::attackers(&before, sq, side, before.occupied()).is_empty()
            {
                continue;
            }
            let who: Vec<String> = notation::legal_moves(&passed)
                .into_iter()
                .filter(|m| m.to == sq)
                .filter_map(|m| {
                    let p = passed.piece_on(m.from)?;
                    if matches!(p, Piece::Pawn | Piece::King) {
                        return None;
                    }
                    let san = format!("...{}", notation::san(&passed, m));
                    if !ruled_out.contains(&san) {
                        ruled_out.push(san);
                    }
                    Some(format!("{} {}", notation::piece_name(p), m.from))
                })
                .collect();
            if !who.is_empty() {
                taken_squares.push(sq.to_string());
                for w in who {
                    if !taken.contains(&w) {
                        taken.push(w);
                    }
                }
            }
        }
    }
    if !taken.is_empty() {
        out.push(format!(
            "takes {} away from the {} {} (no {})",
            join(&taken_squares),
            notation::side_name(!side),
            join(&taken),
            ruled_out.join(", ")
        ));
    }

    let moved = now.piece_on(mv.to).unwrap_or(piece);
    let empty = BitBoard::EMPTY;
    let rays = match moved {
        Piece::Rook => get_rook_moves(mv.to, empty),
        Piece::Bishop => get_bishop_moves(mv.to, empty),
        Piece::Queen => get_rook_moves(mv.to, empty) | get_bishop_moves(mv.to, empty),
        _ => empty,
    };
    let targets = rays
        & (now.colored_pieces(!side, Piece::Queen)
            | now.colored_pieces(!side, Piece::Rook)
            | now.colored_pieces(!side, Piece::King));
    let faced: Vec<String> = targets
        .into_iter()
        .filter(|&t| {
            // Before the move it was not already lined up from mv.from.
            !(get_between_rays(mv.from, t).has(mv.to) || get_between_rays(mv.to, t).has(mv.from))
        })
        .filter_map(|t| {
            let p = now.piece_on(t)?;
            let line = if t.file() == mv.to.file() {
                format!("the {}-file", t.file())
            } else if t.rank() == mv.to.rank() {
                "the same rank".to_string()
            } else {
                "the same diagonal".to_string()
            };
            Some(format!(
                "the {} {} {t} on {line}",
                notation::side_name(!side),
                notation::piece_name(p)
            ))
        })
        .collect();
    if !faced.is_empty() {
        out.push(format!("lines up with {}", join(&faced)));
    }

    // Later own moves in the same line.
    let mut b = now.clone();
    let mut at = Some(mv.to);
    let mut room = None;
    let mut supports = Vec::new();
    for &m in &moves[idx + 1..] {
        let mover = b.side_to_move();
        let numbered = notation::format_line(&b, &[m]);
        let mut next = b.clone();
        next.play(m);
        if mover == side && Some(m.from) != at {
            let slider = matches!(
                b.piece_on(m.from),
                Some(Piece::Bishop | Piece::Rook | Piece::Queen)
            );
            if room.is_none()
                && (m.to == mv.from || (slider && get_between_rays(m.from, m.to).has(mv.from)))
            {
                room = Some(numbered.clone());
            }
            if let Some(sq) = at {
                if supports.len() < 2
                    && next.color_on(sq) == Some(side)
                    && features::attackers(&next, m.to, side, next.occupied()).has(sq)
                {
                    supports.push(numbered);
                }
            }
        }
        if mover == side && Some(m.from) == at {
            at = Some(m.to);
        } else if mover != side && Some(m.to) == at {
            at = None; // taken
        }
        b = next;
    }
    if let Some(r) = room {
        out.push(format!("makes room for {r}"));
    }
    if !supports.is_empty() {
        out.push(format!("supports {}", join(&supports)));
    }
    out
}

/// Rank from `c`'s side, 0 = its back rank.
fn rel_rank(sq: Square, c: Color) -> usize {
    let r = sq.rank() as usize;
    if c == Color::White {
        r
    } else {
        7 - r
    }
}

/// Pawns of `c` on files a–d (`queenside`) or e–h.
fn wing_pawns(b: &Board, c: Color, queenside: bool) -> usize {
    b.colored_pieces(c, Piece::Pawn)
        .into_iter()
        .filter(|s| ((s.file() as usize) < 4) == queenside)
        .count()
}

/// Named patterns in `who`'s moves of a line, each with how it is played
/// here. Literal definitions:
/// - pawn break: a pawn push (not a capture) after which the pawn attacks
///   an enemy pawn;
/// - minority attack: a pawn on files a–c or f–h pushed to its 4th rank or
///   further, on a wing (a–d / e–h, as in the profile's majorities) where
///   its side has fewer pawns than the opponent;
/// - majority advance: the same where its side has more pawns, by two or
///   more different pawns (one ...a5 in the QGD is against b4, not an
///   advance of Black's majority);
/// - manoeuvre: a knight, bishop, rook or queen moved twice or more and
///   still on the board at the end, named by its starting square, so
///   Bg5–h4–g3 and Bg5–f4–h2 are the same "bishop g5 retreats".
fn patterns(start: &Board, moves: &[Move], who: Color) -> Vec<(String, String)> {
    let s = notation::side_name(who);
    let mut out: Vec<(String, String)> = Vec::new();
    let mut add = |name: String, how: String| match out.iter_mut().find(|(n, _)| *n == name) {
        Some((_, h)) => {
            h.push_str(", ");
            h.push_str(&how);
        }
        None => out.push((name, how)),
    };
    // Majority pushes per wing (kingside, queenside): (file, push).
    let mut majority: [Vec<(cozy_chess::File, String)>; 2] = [Vec::new(), Vec::new()];
    // (piece, start square, route) for pieces that moved.
    let mut routes: Vec<(Piece, Square, Vec<Square>)> = Vec::new();
    let mut b = start.clone();
    for &m in moves {
        let mover = b.side_to_move();
        let piece = b.piece_on(m.from);
        let capture = b.color_on(m.to) == Some(!mover);
        let castle = piece == Some(Piece::King) && b.color_on(m.to) == Some(mover);
        if mover == who && piece == Some(Piece::Pawn) && m.from.file() == m.to.file() {
            let mut next = b.clone();
            next.play(m);
            let push = format!("{}-{}", m.from, m.to);
            let hits = get_pawn_attacks(m.to, who) & next.colored_pieces(!who, Piece::Pawn);
            if !hits.is_empty() {
                let on: Vec<String> = hits.into_iter().map(|q| q.to_string()).collect();
                add(
                    format!("{s}'s pawn break {push}"),
                    format!("{push} (then attacks {})", join(&on)),
                );
            }
            let file = m.to.file() as usize;
            if rel_rank(m.to, who) >= 3 && !(3..=4).contains(&file) {
                let queenside = file < 4;
                let wing = if queenside { "queenside" } else { "kingside" };
                let (mine, theirs) = (
                    wing_pawns(&b, who, queenside),
                    wing_pawns(&b, !who, queenside),
                );
                if mine < theirs {
                    add(format!("a {s} minority attack on the {wing}"), push.clone());
                } else if mine > theirs {
                    majority[queenside as usize].push((m.from.file(), push.clone()));
                }
            }
        }
        if mover == who && !castle {
            if let Some(p) = piece.filter(|p| !matches!(p, Piece::Pawn | Piece::King)) {
                match routes
                    .iter_mut()
                    .find(|(_, _, r)| r.last() == Some(&m.from))
                {
                    Some((_, _, r)) => r.push(m.to),
                    None => routes.push((p, m.from, vec![m.from, m.to])),
                }
            }
        }
        if mover != who && capture {
            routes.retain(|(_, _, r)| r.last() != Some(&m.to));
        }
        b.play(m);
    }
    for (queenside, pushes) in majority.iter().enumerate().rev() {
        let mut files: Vec<usize> = pushes.iter().map(|(f, _)| *f as usize).collect();
        files.sort_unstable();
        files.dedup();
        if files.len() >= 2 {
            let wing = if queenside == 1 {
                "queenside"
            } else {
                "kingside"
            };
            let how: Vec<String> = pushes.iter().map(|(_, p)| p.clone()).collect();
            add(
                format!("{s} advances the {wing} pawn majority"),
                how.join(", "),
            );
        }
    }
    for (p, from, route) in routes {
        if route.len() < 3 {
            continue;
        }
        let end = *route.last().expect("non-empty");
        if end == from {
            continue; // back where it started: no manoeuvre
        }
        let verb = match rel_rank(end, who).cmp(&rel_rank(from, who)) {
            std::cmp::Ordering::Less => "retreats",
            std::cmp::Ordering::Greater => "advances",
            std::cmp::Ordering::Equal => "is rerouted",
        };
        let path: Vec<String> = route.iter().map(|q| q.to_string()).collect();
        add(
            format!("the {s} {} {from} {verb}", notation::piece_name(p)),
            path.join(" → "),
        );
    }
    out
}

fn after(b: &Board, moves: &[Move]) -> Board {
    let mut b = b.clone();
    for &m in moves {
        b.play(m);
    }
    b
}

/// A positional fact that can appear or disappear along a line, with the
/// sentence for each.
pub(crate) struct Token {
    pub(crate) gained: String,
    pub(crate) lost: String,
}

fn token(gained: String, lost: String) -> Token {
    Token { gained, lost }
}

/// Positional state by key. Material is compared separately ([`trades`]).
/// Passive pieces are left out: keyed by square, every move of such a piece
/// read as a goal, and they swamped the real ones.
pub(crate) fn state(b: &Board) -> BTreeMap<String, Token> {
    let p = profile::profile(b);
    let f = features::features(b);
    let mut t = BTreeMap::new();
    for (c, sp, pawns) in [
        (Color::White, &p.white, &f.pawns_white),
        (Color::Black, &p.black, &f.pawns_black),
    ] {
        let s = notation::side_name(c);
        for sq in &pawns.passed {
            let file = &sq[..1];
            t.insert(
                format!("{s} passed {file}"),
                token(
                    format!("{s} gets a passed pawn on the {file}-file"),
                    format!("{s}'s passed pawn on the {file}-file is gone"),
                ),
            );
        }
        for sq in &pawns.isolated {
            let file = &sq[..1];
            t.insert(
                format!("{s} isolated {file}"),
                token(
                    format!("{s} is left with an isolated pawn on the {file}-file"),
                    format!("{s} no longer has an isolated pawn on the {file}-file"),
                ),
            );
        }
        for w in &sp.backward_pawns {
            t.insert(
                format!("{s} backward {}", w.square),
                token(
                    format!("{s} is left with a backward pawn on {}", w.square),
                    format!("{s}'s backward pawn on {} is gone", w.square),
                ),
            );
        }
        for m in &sp.majorities {
            t.insert(
                format!("{s} majority {}", m.wing),
                token(
                    format!("{s} gets a {} pawn majority", m.wing),
                    format!("{s}'s {} pawn majority is gone", m.wing),
                ),
            );
        }
        for o in &sp.outposts {
            let Some(piece) = &o.occupied_by else {
                continue;
            };
            let name = piece_word(piece);
            t.insert(
                format!("{s} {name} outpost {}", o.square),
                token(
                    format!("a {s} {name} reaches the outpost {}", o.square),
                    format!("the {s} {name} is no longer on the outpost {}", o.square),
                ),
            );
        }
        for bi in &sp.bishops {
            if bi.verdict == "bad" {
                t.insert(
                    format!("{s} bad {}", bi.squares),
                    token(
                        format!("{s}'s {}-squared bishop becomes bad", bi.squares),
                        format!("{s}'s {}-squared bishop is no longer bad", bi.squares),
                    ),
                );
            }
        }
        for r in &sp.rooks {
            let file = &r.piece[1..2];
            if r.open_file {
                t.insert(
                    format!("{s} rook open {file}"),
                    token(
                        format!("a {s} rook takes the open {file}-file"),
                        format!("{s} has no rook on the open {file}-file any more"),
                    ),
                );
            }
            if r.seventh_rank {
                t.insert(
                    format!("{s} rook 7th"),
                    token(
                        format!("a {s} rook reaches the 7th rank"),
                        format!("{s}'s rook leaves the 7th rank"),
                    ),
                );
            }
        }
        for file in &sp.doubled_rooks {
            t.insert(
                format!("{s} doubled {file}"),
                token(
                    format!("{s} doubles rooks on the {file}-file"),
                    format!("{s}'s rooks are no longer doubled on the {file}-file"),
                ),
            );
        }
    }
    if p.opposite_coloured_bishops {
        t.insert(
            "opposite bishops".into(),
            token(
                "only opposite-coloured bishops are left".into(),
                "the bishops are no longer of opposite colours".into(),
            ),
        );
    }
    t
}

/// "Nd5" → "knight".
fn piece_word(piece: &str) -> &'static str {
    match piece.chars().next() {
        Some('N') => "knight",
        Some('B') => "bishop",
        Some('R') => "rook",
        Some('Q') => "queen",
        Some('K') => "king",
        _ => "pawn",
    }
}

/// Like-for-like trades ("the queens are traded", "a pair of rooks is
/// traded"), then whatever is left over, worded for `side`.
fn trades(start: &Board, end: &Board, side: Color) -> Vec<String> {
    let lost = |c: Color| {
        let (a, b) = (side_material(start, c), side_material(end, c));
        [
            a.queens.saturating_sub(b.queens),
            a.rooks.saturating_sub(b.rooks),
            a.bishops.saturating_sub(b.bishops),
            a.knights.saturating_sub(b.knights),
            a.pawns.saturating_sub(b.pawns),
        ]
    };
    let (w, b) = (lost(Color::White), lost(Color::Black));
    let mut out = Vec::new();
    for (k, name) in ["queen", "rook", "bishop", "knight", "pawn"]
        .iter()
        .enumerate()
    {
        match w[k].min(b[k]) {
            0 => {}
            1 if k == 0 => out.push("the queens are traded".to_string()),
            1 => out.push(format!("a pair of {name}s is traded")),
            n => out.push(format!("{n} pairs of {name}s are traded")),
        }
    }
    let rest = exchange_text(start, end, side);
    if rest != "equal trades only" {
        out.push(rest);
    }
    out
}

/// What is different at the end of a line: trades first, then positional
/// facts gained and lost.
fn goals(
    start: &Board,
    start_state: &BTreeMap<String, Token>,
    end: &Board,
    side: Color,
) -> Vec<String> {
    let end_state = state(end);
    let mut out = trades(start, end, side);
    for (k, t) in &end_state {
        if !start_state.contains_key(k) {
            out.push(t.gained.clone());
        }
    }
    for (k, t) in start_state {
        if !end_state.contains_key(k) {
            out.push(t.lost.clone());
        }
    }
    out
}

/// Goals reached by 2+ sets (most common first) and those of one set only.
fn recurring(sets: &[Vec<String>], names: &[String]) -> (Vec<SharedGoal>, Vec<SharedGoal>) {
    let mut by_goal: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut order: Vec<&str> = Vec::new();
    for (set, name) in sets.iter().zip(names) {
        for g in set {
            let e = by_goal.entry(g).or_default();
            if e.is_empty() {
                order.push(g);
            }
            if !e.contains(name) {
                e.push(name.clone());
            }
        }
    }
    let mut all: Vec<SharedGoal> = order
        .into_iter()
        .map(|g| SharedGoal {
            goal: g.to_string(),
            lines: by_goal[g].clone(),
            purpose: None,
        })
        .collect();
    // Stable: equally common goals keep the order of the first line.
    all.sort_by_key(|g| std::cmp::Reverse(g.lines.len()));
    all.into_iter().partition(|g| g.lines.len() >= 2)
}

fn jaccard(a: &[String], b: &[String]) -> f64 {
    let (a, b): (BTreeSet<&String>, BTreeSet<&String>) = (a.iter().collect(), b.iter().collect());
    let u = a.union(&b).count();
    if u == 0 {
        return 1.0;
    }
    a.intersection(&b).count() as f64 / u as f64
}

/// Greedy grouping in eval order: a line joins the first idea whose first
/// line shares at least [`SAME_IDEA`] of its goals.
fn group(sets: &[Vec<String>]) -> Vec<Vec<usize>> {
    let mut ideas: Vec<Vec<usize>> = Vec::new();
    for i in 0..sets.len() {
        match ideas
            .iter_mut()
            .find(|idea| jaccard(&sets[idea[0]], &sets[i]) >= SAME_IDEA)
        {
            Some(idea) => idea.push(i),
            None => ideas.push(vec![i]),
        }
    }
    ideas
}

fn eval_range(evals: &[Score]) -> String {
    let min = evals.iter().min_by_key(|s| s.as_cp()).copied();
    let max = evals.iter().max_by_key(|s| s.as_cp()).copied();
    match (min, max) {
        (Some(a), Some(b)) if a == b => a.describe_white(),
        (Some(a), Some(b)) => format!("{} to {} pawns (White's view)", a.display(), b.display()),
        _ => String::new(),
    }
}

fn join(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

fn facts(p: &CandidatePlans) -> Vec<String> {
    let mut out = Vec::new();
    let n = p.lines.len();
    let free = if p.free_move {
        format!(" if {} had a free move", p.side)
    } else {
        String::new()
    };
    let list: Vec<String> = p
        .lines
        .iter()
        .map(|l| match l.eval_late_white {
            Some(late) => format!(
                "{} ({}, {} eight plies later)",
                l.first_move,
                l.eval_white.display(),
                late.display()
            ),
            None => format!("{} ({})", l.first_move, l.eval_white.display()),
        })
        .collect();
    out.push(format!(
        "{n} good line{} for {}{free} (within {:.1} pawns of the engine's first choice, {}, each followed for up to {MAX_PLIES} plies with a fresh search every {SEGMENT}; evals in pawns, White's view): {}.",
        if n == 1 { "" } else { "s" },
        p.side,
        WINDOW_CP as f64 / 100.0,
        p.depth,
        list.join(", ")
    ));
    if n == 1 {
        let l = &p.lines[0];
        let goals = if l.goals.is_empty() {
            "it reaches nothing the profile names".to_string()
        } else {
            join(&l.goals)
        };
        out.push(format!(
            "Only one line is close to the best, so nothing in it is confirmed by another line. Its moves: {}; its goals: {goals}.",
            join(&l.side_plays)
        ));
        return out;
    }
    if p.shared_goals.is_empty() {
        out.push("The good lines reach no common positional goal within 12 plies.".into());
    } else {
        let shared: Vec<String> = p
            .shared_goals
            .iter()
            .map(|g| format!("{} ({} of {n} lines)", g.goal, g.lines.len()))
            .collect();
        out.push(format!(
            "The good lines share these goals: {}.",
            join(&shared)
        ));
    }
    let counted = |v: &[SharedGoal]| -> Vec<String> {
        v.iter()
            .map(|g| format!("{} ({} of {n})", g.goal, g.lines.len()))
            .collect()
    };
    if !p.shared_moves.is_empty() {
        out.push(format!(
            "Moves {} makes in several good lines: {}.",
            p.side,
            join(&counted(&p.shared_moves))
        ));
    }
    let why: Vec<String> = p
        .shared_moves
        .iter()
        .filter_map(|g| g.purpose.clone())
        .collect();
    if !why.is_empty() {
        out.push(format!(
            "What these moves do (where each first appears; nothing else is known about why): {}.",
            why.join("; ")
        ));
    }
    let with_how = |v: &[SharedGoal]| -> Vec<String> {
        v.iter()
            .map(|g| {
                format!(
                    "{} ({} of {n}: {})",
                    g.goal,
                    g.lines.len(),
                    g.purpose.clone().unwrap_or_default()
                )
            })
            .collect()
    };
    if !p.shared_patterns.is_empty() {
        out.push(format!(
            "Plans with a name in several good lines: {}.",
            join(&with_how(&p.shared_patterns))
        ));
    }
    if !p.opponent_shared_patterns.is_empty() {
        out.push(format!(
            "The opponent's named plans in several lines: {}.",
            join(&with_how(&p.opponent_shared_patterns))
        ));
    }
    if !p.opponent_shared_moves.is_empty() {
        out.push(format!(
            "The opponent's replies in several lines: {}.",
            join(&counted(&p.opponent_shared_moves))
        ));
    }
    if p.ideas.len() > 1 {
        for (i, idea) in p.ideas.iter().enumerate() {
            let mut parts = Vec::new();
            if !idea.moves.is_empty() {
                parts.push(format!("moves: {}", join(&idea.moves)));
            }
            if !idea.goals.is_empty() {
                parts.push(format!("goals: {}", join(&idea.goals)));
            }
            if parts.is_empty() {
                parts.push("nothing in common beyond the evaluation".into());
            }
            let only = if idea.first_moves.len() == 1 {
                " only"
            } else {
                ""
            };
            out.push(format!(
                "Idea {} ({}{only}; {}): {}.",
                i + 1,
                idea.first_moves.join(", "),
                idea.eval_text,
                parts.join("; ")
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(fen: &str) -> Board {
        fen.parse().unwrap()
    }

    fn after_san(board: &Board, san: &str) -> Board {
        notation::parse_line(board, san).unwrap().1
    }

    #[test]
    fn a_queen_trade_and_an_open_file_are_goals() {
        // White: Qd1 Rf1; Black: Qd8. 1. Qxd8+ Kxd8 trades queens; Rd1+
        // puts the rook on the open d-file.
        let start = b("3qk3/pp3ppp/8/8/8/8/PP3PPP/3Q1RK1 w - - 0 1");
        let end = after_san(&start, "Qxd8+ Kxd8 Rd1+ Ke7");
        let g = goals(&start, &state(&start), &end, Color::White);
        assert!(g.contains(&"the queens are traded".to_string()), "{g:?}");
        assert!(
            g.contains(&"a White rook takes the open d-file".to_string()),
            "{g:?}"
        );
        assert!(
            !g.iter().any(|x| x.contains("wins") || x.contains("loses")),
            "{g:?}"
        );
    }

    #[test]
    fn a_bishop_for_knight_trade_is_worded_as_such() {
        let start = b("4k3/8/2n5/8/B7/8/8/4K3 w - - 0 1");
        let end = after_san(&start, "Bxc6+ Kd8");
        // White's bishop took the knight but nothing took the bishop back.
        assert_eq!(trades(&start, &end, Color::White), ["White wins a knight"]);
        let end = b("4k3/8/8/8/8/8/8/4K3 w - - 0 1");
        assert_eq!(
            trades(&start, &end, Color::White),
            ["White trades a bishop for a knight"]
        );
    }

    #[test]
    fn goals_in_two_lines_are_shared_and_the_rest_detail() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let sets = vec![s(&["A", "B"]), s(&["A", "C"]), s(&["D"])];
        let names = s(&["1. e4", "1. d4", "1. c4"]);
        let (shared, single) = recurring(&sets, &names);
        assert_eq!(shared.len(), 1);
        assert_eq!(shared[0].goal, "A");
        assert_eq!(shared[0].lines, s(&["1. e4", "1. d4"]));
        assert_eq!(
            single.iter().map(|g| g.goal.as_str()).collect::<Vec<_>>(),
            ["B", "C", "D"]
        );
        let sets = vec![s(&["A", "B", "E"]), s(&["A", "C", "F"]), s(&["D"])];
        // 1 of 5 in common: below SAME_IDEA, three ideas.
        assert_eq!(group(&sets), vec![vec![0], vec![1], vec![2]]);
        let sets = vec![s(&["A", "B"]), s(&["A", "B", "C"]), s(&["D"])];
        assert_eq!(group(&sets), vec![vec![0, 1], vec![2]]);
    }

    #[test]
    fn what_a_quiet_move_does() {
        // QGD Exchange after 10...Nf8.
        let start = b("r1bqrnk1/pp2bppp/2p2n2/3p2B1/3P4/2NBPN2/PPQ2PPP/R4RK1 w - - 8 11");
        let line = |san: &str| notation::parse_line(&start, san).unwrap().0;
        assert_eq!(
            roles(&start, &line("h3"), 0),
            ["takes g4 away from the Black knight f6 and bishop c8 (no ...Ng4, ...Bg4)"]
        );
        assert_eq!(
            roles(&start, &line("Rfe1"), 0),
            ["lines up with the Black rook e8 on the e-file"]
        );
        // 11. h3 a5 12. Bf4 Ne4 13. Bh2: h3 made room for the bishop.
        let r = roles(&start, &line("h3 a5 Bf4 Ne4 Bh2"), 0);
        assert!(r.contains(&"makes room for 13. Bh2".to_string()), "{r:?}");
        // A capture is a trade, not "takes squares away".
        assert!(roles(&start, &line("Bxf6"), 0)
            .iter()
            .all(|x| !x.starts_with("takes")));
    }

    #[test]
    fn breaks_minority_attack_and_a_manoeuvre() {
        let start = b("r1bqrnk1/pp2bppp/2p2n2/3p2B1/3P4/2NBPN2/PPQ2PPP/R4RK1 w - - 8 11");
        let moves = notation::parse_line(&start, "h3 a5 Bf4 Ne4 Bh2 g6 a3 Nd6 b4")
            .unwrap()
            .0;
        let p = patterns(&start, &moves, Color::White);
        let names: Vec<&str> = p.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            [
                "White's pawn break b2-b4",
                "a White minority attack on the queenside",
                "the White bishop g5 retreats"
            ]
        );
        assert_eq!(p[0].1, "b2-b4 (then attacks a5)");
        assert_eq!(p[2].1, "g5 → f4 → h2");
        // Black: the knight f6 went e4 → d6, still on the board.
        let p = patterns(&start, &moves, Color::Black);
        assert_eq!(
            p,
            [(
                "the Black knight f6 is rerouted".to_string(),
                "f6 → e4 → d6".to_string()
            )]
        );
    }

    #[test]
    fn a_bad_bishop_that_is_freed_or_traded() {
        // French Advance: Black's c8 bishop is bad.
        let start = after_san(&Board::default(), "e4 e6 d4 d5 e5 c5 c3 Nc6 Nf3 Bd7");
        let st = state(&start);
        assert!(
            st.contains_key("Black bad light"),
            "{:?}",
            st.keys().collect::<Vec<_>>()
        );
    }
}
