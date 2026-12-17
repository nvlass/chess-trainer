//! How a game ends, from its whole history (threefold repetition needs it).

use crate::engine::color_name;
use cozy_chess::{Board, Color, GameStatus, Move, Piece};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Checkmate,
    Stalemate,
    FiftyMoves,
    Repetition,
    InsufficientMaterial,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Outcome {
    pub reason: Reason,
    /// `white` / `black`; none for a draw.
    pub winner: Option<&'static str>,
    /// PGN result: `1-0`, `0-1`, `1/2-1/2`.
    pub result: &'static str,
}

impl Outcome {
    fn draw(reason: Reason) -> Self {
        Outcome {
            reason,
            winner: None,
            result: "1/2-1/2",
        }
    }
}

/// The game's end after `moves` from `start`, or `None` while it goes on.
/// Draws a player would have to claim (threefold, fifty moves) end it here.
pub fn outcome(start: &Board, moves: &[Move]) -> Option<Outcome> {
    let mut b = start.clone();
    let mut seen = vec![b.clone()];
    for &m in moves {
        b.play(m);
        seen.push(b.clone());
    }
    match b.status() {
        GameStatus::Won => {
            let winner = !b.side_to_move();
            return Some(Outcome {
                reason: Reason::Checkmate,
                winner: Some(color_name(winner)),
                result: if winner == Color::White { "1-0" } else { "0-1" },
            });
        }
        GameStatus::Drawn if b.halfmove_clock() >= 100 => {
            return Some(Outcome::draw(Reason::FiftyMoves))
        }
        GameStatus::Drawn => return Some(Outcome::draw(Reason::Stalemate)),
        GameStatus::Ongoing => {}
    }
    if seen.iter().filter(|p| p.same_position(&b)).count() >= 3 {
        return Some(Outcome::draw(Reason::Repetition));
    }
    if insufficient_material(&b) {
        return Some(Outcome::draw(Reason::InsufficientMaterial));
    }
    None
}

/// King against king with at most one knight or one bishop, or bishops
/// only, all on one colour.
fn insufficient_material(b: &Board) -> bool {
    let heavy = b.pieces(Piece::Pawn) | b.pieces(Piece::Rook) | b.pieces(Piece::Queen);
    if !heavy.is_empty() {
        return false;
    }
    let knights = b.pieces(Piece::Knight).len();
    let bishops = b.pieces(Piece::Bishop);
    if knights + bishops.len() <= 1 {
        return true;
    }
    knights == 0 && {
        let light = bishops.into_iter().filter(|s| is_light(*s)).count();
        light == 0 || light == bishops.len() as usize
    }
}

fn is_light(s: cozy_chess::Square) -> bool {
    (s.file() as usize + s.rank() as usize) % 2 == 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notation;

    fn after(fen: &str, line: &str) -> Option<Outcome> {
        let start: Board = fen.parse().unwrap();
        let (moves, _) = notation::parse_line(&start, line).unwrap();
        outcome(&start, &moves)
    }

    const START: &str = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";

    #[test]
    fn checkmate_names_the_winner() {
        let o = after(START, "f3 e5 g4 Qh4#").unwrap();
        assert_eq!(o.reason, Reason::Checkmate);
        assert_eq!(o.winner, Some("black"));
        assert_eq!(o.result, "0-1");
    }

    #[test]
    fn third_repetition_ends_the_game_not_the_second() {
        assert_eq!(after(START, "Nf3 Nf6 Ng1 Ng8 Nf3 Nf6 Ng1"), None);
        let o = after(START, "Nf3 Nf6 Ng1 Ng8 Nf3 Nf6 Ng1 Ng8").unwrap();
        assert_eq!(o.reason, Reason::Repetition);
        assert_eq!(o.result, "1/2-1/2");
    }

    #[test]
    fn stalemate_and_bare_kings() {
        let o = after("7k/8/5K2/8/8/8/8/6Q1 w - - 0 1", "Qg6").unwrap();
        assert_eq!(o.reason, Reason::Stalemate);
        let o = after("7k/8/6K1/8/8/8/8/6n1 w - - 0 1", "Kf6").unwrap();
        assert_eq!(o.reason, Reason::InsufficientMaterial);
    }

    #[test]
    fn same_coloured_bishops_cannot_mate_but_opposite_ones_can() {
        assert!(insufficient_material(
            &"7k/8/6K1/8/8/8/2B5/5b2 w - - 0 1".parse().unwrap()
        ));
        assert!(!insufficient_material(
            &"7k/8/6K1/8/8/8/3B4/5b2 w - - 0 1".parse().unwrap()
        ));
        assert!(!insufficient_material(
            &"7k/8/6K1/8/8/8/1N6/5b2 w - - 0 1".parse().unwrap()
        ));
    }
}
