//! Plan drift: stretches where one side's moves each cost a little — none
//! bad enough to be marked — but together give a lot away. Single-move
//! verdicts miss these; the review's per-move losses show them.

use crate::analysis::{AnalysisError, Analyzer, GameReviewEntry, ThreatReport, Verdict};
use crate::engine::{color_name, Score};
use crate::notation;
use crate::plan::{find_in_line, PlanMoveInLine};
use cozy_chess::{Board, Color, Move, Piece};
use serde::Serialize;

/// A window is 4–6 of one side's own moves.
pub const MIN_MOVES: usize = 4;
pub const MAX_MOVES: usize = 6;
/// Total loss of a window, in centipawns, to be reported. Measured with a
/// clear hash per search (reproducible): a club game's 4-move drift came to
/// 77 cp, a world-championship game had no window even at 60.
pub const THRESHOLD_CP: i32 = 75;
/// Beyond this (mover's view, before the move) the game is decided and
/// small losses mean nothing.
pub const OPEN_EVAL_CP: i32 = 500;
/// Moves at the edges of a window that lost at most this are trimmed off.
const EDGE_CP: i32 = 5;

/// One move of one side, as the review judged it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MoveLoss {
    /// 1-based ply in the game.
    pub ply: usize,
    pub loss_cp: i32,
    /// Marked ?! ? or ??: explained on its own, so windows stop there.
    pub marked: bool,
    /// Mover's view before the move; None for a forced mate.
    pub eval_before_cp: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Window {
    pub first_ply: usize,
    pub last_ply: usize,
    /// The side's own moves in the window.
    pub moves: usize,
    pub loss_cp: i32,
}

/// One side's moves from a review, in game order.
pub fn side_losses(entries: &[GameReviewEntry], side: Color) -> Vec<MoveLoss> {
    let name = color_name(side);
    entries
        .iter()
        .filter(|e| e.judgement.mover == name)
        .map(|e| MoveLoss {
            ply: e.ply,
            loss_cp: e.judgement.loss_cp,
            marked: !matches!(e.judgement.verdict, Verdict::Best | Verdict::Good),
            eval_before_cp: match e.judgement.best_eval {
                Score::Cp(c) => Some(c),
                Score::Mate(_) => None,
            },
        })
        .collect()
}

/// Windows of one side's moves (`moves` in game order) whose losses add up
/// to `THRESHOLD_CP` with no marked move inside and the game still open.
/// Non-overlapping; the costliest first within each stretch.
pub fn find_windows(moves: &[MoveLoss]) -> Vec<Window> {
    let open =
        |m: &MoveLoss| !m.marked && m.eval_before_cp.is_some_and(|e| e.abs() <= OPEN_EVAL_CP);
    let mut out = Vec::new();
    for run in moves.split(|m| !open(m)) {
        search(run, &mut out);
    }
    out.sort_by_key(|w| w.first_ply);
    out
}

fn search(run: &[MoveLoss], out: &mut Vec<Window>) {
    if run.len() < MIN_MOVES {
        return;
    }
    let sum = |s: usize, l: usize| run[s..s + l].iter().map(|m| m.loss_cp).sum::<i32>();
    // The costliest window; among equal ones the shortest.
    let mut best: Option<(i32, usize, usize)> = None;
    for len in MIN_MOVES..=MAX_MOVES.min(run.len()) {
        for start in 0..=run.len() - len {
            let total = sum(start, len);
            if best.is_none_or(|(b, _, _)| total > b) {
                best = Some((total, start, len));
            }
        }
    }
    let Some((total, mut start, mut len)) = best else {
        return;
    };
    if total < THRESHOLD_CP {
        return;
    }
    while len > MIN_MOVES && run[start].loss_cp <= EDGE_CP {
        start += 1;
        len -= 1;
    }
    while len > MIN_MOVES && run[start + len - 1].loss_cp <= EDGE_CP {
        len -= 1;
    }
    out.push(Window {
        first_ply: run[start].ply,
        last_ply: run[start + len - 1].ply,
        moves: len,
        loss_cp: sum(start, len),
    });
    search(&run[..start], out);
    search(&run[start + len..], out);
}

/// What a sequence of one side's moves did, in plain facts.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PlanSummary {
    /// Each piece's route: "knight b8 → d7 → b6".
    pub pieces: Vec<String>,
    /// Where the moves went, by target square: "queenside 2, centre 1,
    /// kingside 1" (files a–c, d–e, f–h; castling by its side).
    pub regions: String,
    /// Pawn moves, with the enemy pawns they then attack or take.
    pub pawn_moves: Vec<String>,
}

/// `moves` alternate starting with `side`; only `side`'s are summarised.
pub fn summarize(board: &Board, moves: &[Move], side: Color) -> PlanSummary {
    let mut b = board.clone();
    let mut routes: Vec<(Piece, Vec<String>)> = Vec::new();
    let (mut q, mut c, mut k) = (0, 0, 0);
    let mut pawn_moves = Vec::new();
    for &mv in moves {
        if b.side_to_move() != side {
            b.play(mv);
            continue;
        }
        let piece = b.piece_on(mv.from).expect("a legal move has a piece");
        let castle = piece == Piece::King && b.color_on(mv.to) == Some(side);
        let file = if castle {
            if mv.to.file() > mv.from.file() {
                'h'
            } else {
                'a'
            }
        } else {
            mv.to.file().to_string().chars().next().unwrap_or('d')
        };
        match file {
            'a'..='c' => q += 1,
            'd' | 'e' => c += 1,
            _ => k += 1,
        }
        let san = notation::san(&b, mv);
        let captured = b.color_on(mv.to) == Some(!side)
            || (piece == Piece::Pawn && mv.from.file() != mv.to.file());
        b.play(mv);
        if castle {
            routes.push((Piece::King, vec![san]));
            continue;
        }
        let to = mv.to.to_string();
        match routes
            .iter_mut()
            .find(|(p, r)| *p == piece && r.last() == Some(&mv.from.to_string()))
        {
            Some((_, r)) => r.push(to.clone()),
            None => routes.push((piece, vec![mv.from.to_string(), to.clone()])),
        }
        if piece == Piece::Pawn {
            let attacked: Vec<String> = (cozy_chess::get_pawn_attacks(mv.to, side)
                & b.colored_pieces(!side, Piece::Pawn))
            .into_iter()
            .map(|s| s.to_string())
            .collect();
            let mut text = format!("{}-{to}", mv.from);
            if captured {
                text.push_str(" (a capture)");
            }
            if !attacked.is_empty() {
                text.push_str(&format!(
                    " (then attacks the pawn on {})",
                    attacked.join(" and ")
                ));
            }
            pawn_moves.push(text);
        }
    }
    let pieces = routes
        .into_iter()
        .map(|(p, r)| {
            if r.len() == 1 {
                r[0].clone()
            } else {
                format!("{} {}", notation::piece_name(p), r.join(" → "))
            }
        })
        .collect();
    PlanSummary {
        pieces,
        regions: format!("queenside {q}, centre {c}, kingside {k}"),
        pawn_moves,
    }
}

/// A flagged window with the facts for explaining it: what the side played,
/// what the engine wanted from the same position, and what the opponent
/// was threatening when it began.
#[derive(Debug, Clone, Serialize)]
pub struct DriftReport {
    pub side: &'static str,
    pub window: Window,
    /// The side's moves, numbered: "6... Nbd7 7... Re8 8... c5 9... Nb6".
    pub played_moves: String,
    /// Both sides' moves from the start of the window to its last move.
    pub played_line: String,
    pub played_line_in_words: Vec<String>,
    pub played_plan: PlanSummary,
    pub loss_text: String,
    /// Moves of the stretch that were marked ?! or worse on their own
    /// (empty for a window the review found).
    pub marked_moves: Vec<String>,
    pub eval_start_text: String,
    pub eval_end_text: String,
    /// The engine's line from the window's first position.
    pub engine_line: String,
    pub engine_line_in_words: Vec<String>,
    pub engine_plan: PlanSummary,
    /// Played moves that also occur among the side's moves in the engine
    /// line (same piece to the same square).
    pub played_moves_in_engine_line: Vec<PlanMoveInLine>,
    pub comparison_text: String,
    /// What the opponent would do if the side passed at the window's start.
    pub opponent_threat_at_start: Option<ThreatReport>,
}

fn numbered_side_moves(board: &Board, moves: &[Move], side: Color) -> Vec<String> {
    let mut b = board.clone();
    let mut out = Vec::new();
    for &mv in moves {
        if b.side_to_move() == side {
            out.push(notation::format_line(&b, &[mv]));
        }
        b.play(mv);
    }
    out
}

/// Every ply in words (not capped like `line_in_words`).
fn all_in_words(board: &Board, moves: &[Move]) -> Vec<String> {
    let mut b = board.clone();
    let mut out = Vec::new();
    for &mv in moves {
        out.extend(notation::line_in_words(&b, &[mv]));
        b.play(mv);
    }
    out
}

impl Analyzer {
    /// The facts for the stretch from ply `first_ply` to `last_ply` (1-based,
    /// both the same side's moves) of `plies` played from `start`. The moves
    /// are judged here (cached after a review), so the window's loss is
    /// computed, not taken on trust.
    pub fn drift_report(
        &mut self,
        start: &Board,
        plies: &[Move],
        first_ply: usize,
        last_ply: usize,
    ) -> Result<DriftReport, AnalysisError> {
        if first_ply == 0
            || last_ply < first_ply
            || last_ply > plies.len()
            || (last_ply - first_ply) % 2 != 0
        {
            return Err(AnalysisError::BadWindow);
        }
        let mut board = start.clone();
        for &mv in &plies[..first_ply - 1] {
            board.play(mv);
        }
        let side = board.side_to_move();
        let window_moves = &plies[first_ply - 1..last_ply];
        let mut b = board.clone();
        let mut judged = Vec::new();
        for (i, &mv) in window_moves.iter().enumerate() {
            if i % 2 == 0 {
                judged.push(self.judge_move(&b, mv)?);
            }
            b.play(mv);
        }
        let w = Window {
            first_ply,
            last_ply,
            moves: judged.len(),
            loss_cp: judged.iter().map(|j| j.loss_cp).sum(),
        };
        let first = &judged[0];
        let last = judged.last().expect("at least one move");
        let side_moves = numbered_side_moves(&board, window_moves, side);
        let marked: Vec<String> = judged
            .iter()
            .zip(&side_moves)
            .filter(|(j, _)| !matches!(j.verdict, Verdict::Best | Verdict::Good))
            .map(|(_, m)| m.clone())
            .collect();
        let played_sans: Vec<String> = side_moves
            .iter()
            .map(|m| notation::strip_move_number(m).to_string())
            .collect();
        // The engine's line, cut to as many of the side's moves as the window.
        let engine_moves: Vec<Move> = first
            .best_line_moves
            .iter()
            .copied()
            .take(2 * w.moves - 1)
            .collect();
        let hits = find_in_line(&board, &played_sans, &engine_moves);
        let me = notation::side_name(side);
        let comparison_text = if hits.is_empty() {
            format!(
                "None of {me}'s moves in this stretch is among {me}'s moves in the engine's line from the same position: a different plan."
            )
        } else {
            let found: Vec<String> = hits.iter().map(|h| h.engine_move.clone()).collect();
            format!(
                "{} of {me}'s {} moves here also {} in the engine's line from the same position ({}); the rest differ.",
                hits.len(),
                w.moves,
                if hits.len() == 1 { "occurs" } else { "occur" },
                found.join(", ")
            )
        };
        let start_white = first.best_eval.white_pov(side);
        let end_white = last.eval_after.white_pov(side);
        Ok(DriftReport {
            side: color_name(side),
            window: w.clone(),
            marked_moves: marked.clone(),
            played_moves: side_moves.join(" "),
            played_line: notation::format_line(&board, window_moves),
            played_line_in_words: all_in_words(&board, window_moves),
            played_plan: summarize(&board, window_moves, side),
            loss_text: format!(
                "{me}'s {} moves {} to {} {}together they lost {:.2} pawns compared with the engine's choices.",
                w.moves,
                side_moves.first().map(String::as_str).unwrap_or(""),
                side_moves.last().map(String::as_str).unwrap_or(""),
                if marked.is_empty() { "each lost little (none was marked), but " } else { "include marked moves; " },
                w.loss_cp as f64 / 100.0
            ),
            eval_start_text: start_white.describe_white(),
            eval_end_text: end_white.describe_white(),
            engine_line: notation::format_line(&board, &engine_moves),
            engine_line_in_words: all_in_words(&board, &engine_moves),
            engine_plan: summarize(&board, &engine_moves, side),
            played_moves_in_engine_line: hits,
            comparison_text,
            opponent_threat_at_start: self.threats(&board)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moves(losses: &[(usize, i32, bool)]) -> Vec<MoveLoss> {
        losses
            .iter()
            .map(|&(ply, loss_cp, marked)| MoveLoss {
                ply,
                loss_cp,
                marked,
                eval_before_cp: Some(-30),
            })
            .collect()
    }

    #[test]
    fn small_losses_that_add_up_are_found_and_trimmed() {
        // Black's moves 1...–11... of a club game (review losses in cp);
        // 11...e5 was marked ?!.
        let black = moves(&[
            (2, 0, false),
            (4, 27, false),
            (6, 0, false),
            (8, 1, false),
            (10, 0, false),
            (12, 17, false),
            (14, 18, false),
            (16, 46, false),
            (18, 31, false),
            (20, 1, false),
            (22, 114, true),
        ]);
        assert_eq!(
            find_windows(&black),
            vec![Window {
                first_ply: 12,
                last_ply: 18,
                moves: 4,
                loss_cp: 112
            }]
        );
    }

    #[test]
    fn marked_moves_decided_games_and_small_totals_are_not_windows() {
        // The same losses, but split by a marked move: no 4-move stretch
        // reaches the threshold.
        let split = moves(&[
            (2, 30, false),
            (4, 30, false),
            (6, 30, false),
            (8, 90, true),
            (10, 30, false),
            (12, 30, false),
            (14, 30, false),
        ]);
        assert!(find_windows(&split).is_empty());
        let mut decided = moves(&[
            (2, 30, false),
            (4, 30, false),
            (6, 30, false),
            (8, 30, false),
        ]);
        for m in &mut decided {
            m.eval_before_cp = Some(-700);
        }
        assert!(find_windows(&decided).is_empty());
        let small = moves(&[
            (2, 15, false),
            (4, 15, false),
            (6, 15, false),
            (8, 15, false),
            (10, 14, false),
        ]);
        assert!(find_windows(&small).is_empty());
    }

    #[test]
    fn two_separate_stretches_give_two_windows() {
        let m = moves(&[
            (1, 30, false),
            (3, 30, false),
            (5, 30, false),
            (7, 30, false),
            (9, 0, false),
            (11, 0, false),
            (13, 0, false),
            (15, 40, false),
            (17, 40, false),
            (19, 40, false),
            (21, 40, false),
        ]);
        let w = find_windows(&m);
        assert_eq!(w.len(), 2, "{w:?}");
        assert_eq!((w[0].first_ply, w[0].last_ply, w[0].loss_cp), (1, 7, 120));
        assert_eq!((w[1].first_ply, w[1].last_ply, w[1].loss_cp), (15, 21, 160));
    }

    #[test]
    fn summary_follows_pieces_regions_and_pawn_breaks() {
        // Club game, before 6...Nbd7: Black played Nbd7 Re8 c5 Nb6 while
        // White played Nc3 Bg5 d5.
        let board: Board = "rnbq1rk1/ppp1ppbp/3p1np1/8/2PP4/5NP1/PP2PPBP/RNBQ1RK1 b - - 4 6"
            .parse()
            .unwrap();
        let line = notation::parse_line(&board, "Nbd7 Nc3 Re8 Bg5 c5 d5 Nb6")
            .unwrap()
            .0;
        let s = summarize(&board, &line, Color::Black);
        assert_eq!(
            s.pieces,
            vec!["knight b8 → d7 → b6", "rook f8 → e8", "pawn c7 → c5"]
        );
        assert_eq!(s.regions, "queenside 2, centre 2, kingside 0");
        assert_eq!(s.pawn_moves, vec!["c7-c5 (then attacks the pawn on d4)"]);
        // The engine's line from there: Bf5 Qb3 Qc8 Nc3 Nc6 d5 Na5.
        let engine = notation::parse_line(&board, "Bf5 Qb3 Qc8 Nc3 Nc6 d5 Na5")
            .unwrap()
            .0;
        let e = summarize(&board, &engine, Color::Black);
        assert_eq!(
            e.pieces,
            vec!["bishop c8 → f5", "queen d8 → c8", "knight b8 → c6 → a5"]
        );
        assert_eq!(e.regions, "queenside 3, centre 0, kingside 1");
    }
}
