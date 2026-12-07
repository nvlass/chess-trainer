//! "Is this trade good for me?" and "would the pawn ending win?": positions
//! with pieces taken off the board, evaluated against the real one. Both are
//! hypothetical by definition (nothing else moves), so the outputs say so.

use crate::analysis::{AnalysisError, Analyzer};
use crate::engine::{Limit, Score};
use crate::features::{self, piece_value};
use crate::notation::{piece_name, side_name};
use cozy_chess::{Board, BoardBuilder, Color, Piece, Square};
use serde::Serialize;

/// Depth for both evaluations of a trade (the same for both, so the
/// difference is the trade's, not the search's).
pub const TRADE_LIMIT: Limit = Limit::Depth(20);
/// Pawn endings need depth (races, opposition); 30 took two minutes with
/// ten pawns on one thread, 22 the same verdicts in about 15 s.
pub const PAWN_ENDING_LIMIT: Limit = Limit::Depth(22);
/// A trade that changes the eval by less than this "makes little difference".
pub const LITTLE_CP: i32 = 25;

/// The board without the pieces on `squares`; castling rights that need a
/// removed rook go, en passant is cleared. `None` if the result is not a
/// legal position (the side not to move would be in check).
pub fn without(board: &Board, squares: &[Square]) -> Option<Board> {
    let mut b = BoardBuilder::from_board(board);
    for &sq in squares {
        if let Some((Piece::Rook, c)) = b.square(sq) {
            if sq.rank() == cozy_chess::Rank::First.relative_to(c) {
                let r = b.castle_rights_mut(c);
                if r.short == Some(sq.file()) {
                    r.short = None;
                }
                if r.long == Some(sq.file()) {
                    r.long = None;
                }
            }
        }
        *b.square_mut(sq) = None;
    }
    b.en_passant = None;
    b.build().ok()
}

/// Why a position is not quiet enough to compare a trade in, if it is not:
/// a check or a loose piece decides more than any trade.
pub fn not_quiet(board: &Board) -> Option<String> {
    if !board.checkers().is_empty() {
        return Some(format!("{} is in check", side_name(board.side_to_move())));
    }
    let loose = loose_names(board);
    if !loose.is_empty() {
        return Some(format!("loose pieces: {}", loose.join(", ")));
    }
    None
}

/// "the White pawn b5 (undefended)" for each loose piece.
fn loose_names(board: &Board) -> Vec<String> {
    features::features(board)
        .loose_pieces
        .iter()
        .map(|l| {
            let sq = l
                .piece
                .get(l.piece.len() - 2..)
                .and_then(|s| s.parse().ok());
            let name = sq.map_or_else(|| l.piece.clone(), |sq| named(board, sq));
            format!("{name} ({})", l.reason)
        })
        .collect()
}

/// "the White knight d2".
fn named(board: &Board, sq: Square) -> String {
    match (board.piece_on(sq), board.color_on(sq)) {
        (Some(p), Some(c)) => format!("the {} {} {sq}", side_name(c), piece_name(p)),
        _ => format!("the empty square {sq}"),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TradeValue {
    pub fen: String,
    /// The position with both pieces taken off, same side to move.
    pub fen_without: String,
    /// "the White knight d2".
    pub piece: String,
    pub for_piece: String,
    /// The side giving `piece`.
    pub side: &'static str,
    pub eval_white_now: Score,
    pub eval_white_now_text: String,
    pub eval_white_without: Score,
    pub eval_white_without_text: String,
    /// How much better (+) or worse (-) the position is for `side` without
    /// both pieces, in pawns. Absent when either eval is a mate.
    pub change_for_side_pawns: Option<f64>,
    /// "like for like", or what else changes hands.
    pub material_text: String,
    /// Pieces loose only because the two are gone (one defended the other
    /// piece): part of the eval difference is then that piece, not the trade.
    pub loose_without: Vec<String>,
    pub verdict_text: String,
    pub definition: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct PawnEnding {
    pub fen: String,
    pub eval_white_now: Score,
    pub eval_white_now_text: String,
    /// Kings and pawns only, White to move (absent if that is illegal).
    pub fen_white_to_move: Option<String>,
    pub eval_white_if_white_to_move: Option<Score>,
    pub eval_white_if_white_to_move_text: Option<String>,
    pub fen_black_to_move: Option<String>,
    pub eval_white_if_black_to_move: Option<Score>,
    pub eval_white_if_black_to_move_text: Option<String>,
    pub pawns_white: u32,
    pub pawns_black: u32,
    pub verdict_text: String,
    pub definition: &'static str,
}

const TRADE_DEFINITION: &str = "Both pieces are taken off the board and nothing else \
changes (same side to move, depth 20 for both evals). Hypothetical: it measures the pieces, \
not how to trade them; in a real exchange the recapturing piece lands on another square.";

const PAWN_DEFINITION: &str = "Every piece except the kings and pawns is taken off the \
board and nothing else changes; evaluated by the engine at depth 22 with each side to move \
(no tablebase). Hypothetical: it says whether the pawn ending is good, not how to reach it.";

/// Coarse outcome bucket for comparing two evals in words.
fn bucket(s: Score) -> i32 {
    let cp = s.as_cp();
    match cp.abs() {
        0..=29 => 0,
        30..=99 => cp.signum(),
        100..=299 => 2 * cp.signum(),
        _ => 3 * cp.signum(),
    }
}

impl Analyzer {
    fn eval_white(&mut self, board: &Board, limit: Limit) -> Result<Score, AnalysisError> {
        let saved = std::mem::replace(&mut self.limit, limit);
        let r = self.analyse(board, 1);
        self.limit = saved;
        let a = r?;
        let best = a.best().ok_or(AnalysisError::GameOver)?;
        Ok(best.score.white_pov(board.side_to_move()))
    }

    /// What trading `piece` for `for_piece` is worth to `piece`'s owner:
    /// the eval with both off the board against the eval now. Refused in
    /// positions that are not quiet (`not_quiet`).
    pub fn trade_value(
        &mut self,
        board: &Board,
        piece: Square,
        for_piece: Square,
    ) -> Result<TradeValue, AnalysisError> {
        let bad = |m: String| Err(AnalysisError::NotComparable(m));
        let (Some(pa), Some(ca)) = (board.piece_on(piece), board.color_on(piece)) else {
            return bad(format!("there is no piece on {piece}"));
        };
        let (Some(pb), Some(cb)) = (board.piece_on(for_piece), board.color_on(for_piece)) else {
            return bad(format!("there is no piece on {for_piece}"));
        };
        if pa == Piece::King || pb == Piece::King {
            return bad("kings cannot be traded".into());
        }
        if ca == cb {
            return bad(format!(
                "{} and {} are on the same side: a trade needs one piece of each side",
                named(board, piece),
                named(board, for_piece)
            ));
        }
        if let Some(why) = not_quiet(board) {
            return bad(format!(
                "the position is not quiet ({why}): settle that first, a trade's value means nothing here"
            ));
        }
        let Some(after) = without(board, &[piece, for_piece]) else {
            return bad(format!(
                "without both pieces {} would be in check with {} to move: not a legal position",
                side_name(!board.side_to_move()),
                side_name(board.side_to_move())
            ));
        };
        if !after.checkers().is_empty() {
            return bad(format!(
                "without both pieces {} would be in check: they shield the king, so the trade \
                 cannot be judged by removing them",
                side_name(after.side_to_move())
            ));
        }
        let loose_without = loose_names(&after);
        let now = self.eval_white(board, TRADE_LIMIT)?;
        let without_both = self.eval_white(&after, TRADE_LIMIT)?;
        let (sa, sb) = (named(board, piece), named(board, for_piece));
        let side = side_name(ca);
        let pov = |s: Score| if ca == Color::White { s } else { s.negate() };
        let mates = matches!(now, Score::Mate(_)) || matches!(without_both, Score::Mate(_));
        let change =
            (!mates).then(|| (pov(without_both).as_cp() - pov(now).as_cp()) as f64 / 100.0);
        let (va, vb) = (piece_value(pa) as i32, piece_value(pb) as i32);
        let material_text = if pa == pb {
            "like for like".to_string()
        } else if va == vb {
            format!(
                "a {} for a {} (equal material)",
                piece_name(pa),
                piece_name(pb)
            )
        } else {
            let (up, n) = if vb > va {
                (side, vb - va)
            } else {
                (side_name(cb), va - vb)
            };
            format!(
                "a {} for a {}: {up} gains {n} point{} of material, and the comparison includes it",
                piece_name(pa),
                piece_name(pb),
                if n == 1 { "" } else { "s" }
            )
        };
        let mut verdict_text = match change {
            None => format!(
                "Without {sa} and {sb}: {}; now: {}.",
                without_both.describe_white(),
                now.describe_white()
            ),
            Some(d) => {
                let judged = if (d * 100.0).abs() < LITTLE_CP as f64 {
                    "makes little difference".to_string()
                } else if d > 0.0 {
                    format!("is good for {side}")
                } else {
                    format!("is bad for {side}")
                };
                format!(
                    "Trading {sa} for {sb} {judged} ({d:+.2} pawns for {side}): without both, \
                     {}; now, {}.",
                    without_both.describe_white(),
                    now.describe_white()
                )
            }
        };
        if !loose_without.is_empty() {
            verdict_text.push_str(&format!(
                " Careful: without both pieces these are loose: {}; part of the difference may \
                 be that, not the trade itself.",
                loose_without.join(", ")
            ));
        }
        Ok(TradeValue {
            fen: board.to_string(),
            fen_without: after.to_string(),
            piece: sa,
            for_piece: sb,
            side,
            eval_white_now: now,
            eval_white_now_text: now.describe_white(),
            eval_white_without: without_both,
            eval_white_without_text: without_both.describe_white(),
            change_for_side_pawns: change,
            material_text,
            loose_without,
            verdict_text,
            definition: TRADE_DEFINITION,
        })
    }

    /// The pawn ending: kings and pawns only, with each side to move.
    pub fn pawn_ending(&mut self, board: &Board) -> Result<PawnEnding, AnalysisError> {
        let pieces = board.occupied() & !(board.pieces(Piece::King) | board.pieces(Piece::Pawn));
        let squares: Vec<Square> = pieces.iter().collect();
        let base = without(board, &squares);
        let with_stm = |c: Color| -> Option<Board> {
            let mut b = BoardBuilder::from_board(&base.clone()?);
            b.side_to_move = c;
            b.en_passant = None;
            b.build().ok()
        };
        let (bw, bb) = (with_stm(Color::White), with_stm(Color::Black));
        if bw.is_none() && bb.is_none() {
            return Err(AnalysisError::NotComparable(
                "kings and pawns alone are not a legal position".into(),
            ));
        }
        let now = self.eval_white(board, self.limit)?;
        let mut eval = |b: &Option<Board>| -> Result<Option<Score>, AnalysisError> {
            match b {
                Some(b) if has_moves(b) => Ok(Some(self.eval_white(b, PAWN_ENDING_LIMIT)?)),
                // No legal move: stalemate, or checkmate on the board.
                Some(b) => Ok(Some(if b.checkers().is_empty() {
                    Score::Cp(0)
                } else {
                    Score::Mate(0)
                })),
                None => Ok(None),
            }
        };
        let (ew, eb) = (eval(&bw)?, eval(&bb)?);
        let text = |s: Option<Score>| s.map(|s| s.describe_white());
        let verdict_text = match (ew, eb) {
            (Some(w), Some(b)) if bucket(w) == bucket(b) => format!(
                "The pawn ending (kings and pawns only) is the same whoever moves first: {} with \
                 White to move, {} with Black to move. Now: {}.",
                w.describe_white(),
                b.describe_white(),
                now.describe_white()
            ),
            (Some(w), Some(b)) => format!(
                "In the pawn ending (kings and pawns only) who moves first matters: {} with White \
                 to move, {} with Black to move. Now: {}.",
                w.describe_white(),
                b.describe_white(),
                now.describe_white()
            ),
            (w, b) => {
                let (s, c) = match (w, b) {
                    (Some(s), _) => (s, "White"),
                    (_, Some(s)) => (s, "Black"),
                    _ => unreachable!("checked above"),
                };
                format!(
                    "The pawn ending (kings and pawns only) is only legal with {c} to move: {}. \
                     Now: {}.",
                    s.describe_white(),
                    now.describe_white()
                )
            }
        };
        Ok(PawnEnding {
            fen: board.to_string(),
            eval_white_now: now,
            eval_white_now_text: now.describe_white(),
            fen_white_to_move: bw.as_ref().map(|b| b.to_string()),
            eval_white_if_white_to_move: ew,
            eval_white_if_white_to_move_text: text(ew),
            fen_black_to_move: bb.as_ref().map(|b| b.to_string()),
            eval_white_if_black_to_move: eb,
            eval_white_if_black_to_move_text: text(eb),
            pawns_white: board.colored_pieces(Color::White, Piece::Pawn).len(),
            pawns_black: board.colored_pieces(Color::Black, Piece::Pawn).len(),
            verdict_text,
            definition: PAWN_DEFINITION,
        })
    }
}

fn has_moves(b: &Board) -> bool {
    let mut any = false;
    b.generate_moves(|_| {
        any = true;
        true
    });
    any
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board(fen: &str) -> Board {
        Board::from_fen(fen, false).unwrap()
    }

    #[test]
    fn removing_a_rook_drops_its_castling_right() {
        let b = board("r3k2r/pppq1ppp/2n2n2/3pp3/3PP3/2N2N2/PPPQ1PPP/R3K2R w KQkq - 0 8");
        let a = without(&b, &["h1".parse().unwrap(), "a8".parse().unwrap()]).unwrap();
        assert_eq!(
            a.to_string(),
            "4k2r/pppq1ppp/2n2n2/3pp3/3PP3/2N2N2/PPPQ1PPP/R3K3 w Qk - 0 8"
        );
    }

    #[test]
    fn removing_a_shield_that_leaves_the_other_king_in_check_is_illegal() {
        // The Black bishop e7 blocks the White rook e1; with White to move,
        // Black in check is not a legal position.
        let b = board("4k3/4b3/8/8/8/8/8/4RK2 w - - 0 1");
        assert!(without(&b, &["e7".parse().unwrap()]).is_none());
        assert!(without(&b, &["e1".parse().unwrap()]).is_some());
    }

    #[test]
    fn checks_and_loose_pieces_are_not_quiet() {
        assert!(not_quiet(&board(
            "rnbqkbnr/pppp1ppp/8/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R b KQkq - 1 2"
        ))
        .is_some_and(|w| w.contains("loose")));
        assert!(not_quiet(&board("4k3/8/8/8/8/8/8/4RK2 b - - 0 1"))
            .is_some_and(|w| w.contains("check")));
        // QGD after 10...Nf8: nothing loose, no check.
        assert_eq!(
            not_quiet(&board(
                "r1bqrnk1/pp2bppp/2p2n2/3p2B1/3P4/2NBPN2/PPQ2PPP/R4RK1 w - - 8 11"
            )),
            None
        );
    }

    #[test]
    fn evals_in_the_same_bucket_read_alike() {
        assert_eq!(bucket(Score::Cp(10)), bucket(Score::Cp(-20)));
        assert_ne!(bucket(Score::Cp(350)), bucket(Score::Cp(0)));
        assert_eq!(bucket(Score::Mate(3)), bucket(Score::Cp(900)));
    }
}
