//! What kind of mistake a move was, worked out from the engine's lines and
//! material counts — so the coach can explain it without calculating.
//!
//! Material is only counted where a line has *settled*: trailing captures
//! whose piece can be taken back are dropped, so a line the engine cut off
//! in the middle of an exchange does not read as "wins a rook".

use cozy_chess::{Board, Color, Move, Piece};
use serde::Serialize;

use crate::analysis::Verdict;
use crate::engine::{color_name, Score};
use crate::features::{attackers, side_material};
use crate::notation;

/// How far into a line material is looked at.
pub const MAX_PLIES: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MistakeKind {
    /// After the move the opponent has a forced mate (and had none before).
    AllowsMate,
    /// The mover had a forced mate and the move gives it up.
    MissesMate,
    /// The engine's line after the move costs the mover material that the
    /// best move would have kept.
    LosesMaterial,
    /// ... and the piece that moved is the one taken.
    HangsMovedPiece,
    /// The best move wins material; the move played does not.
    MissesMaterialWin,
    /// The opponent already threatened this before the move (null move) and
    /// the move did nothing about it.
    IgnoresThreat,
    /// The move itself created the problem: nothing was threatened before.
    CreatesProblem,
    /// No mate and the same material outcome in both lines.
    Positional,
    /// The move's line keeps *more* material than the best line and is still
    /// rated worse: what decides (an attack, a trapped piece, mate threats)
    /// lies beyond the material counted in these lines.
    WorseDespiteMaterial,
}

/// What the classifier needs; all from one `judge_move` plus a null-move
/// search. Scores are from the mover's point of view.
pub struct MistakeInput<'a> {
    /// Before the move.
    pub board: &'a Board,
    pub played: Move,
    /// The engine's line after the move played (opponent first).
    pub reply_line: &'a [Move],
    /// The engine's line from `board`, best move first.
    pub best_line: &'a [Move],
    pub eval_after: Score,
    pub best_eval: Score,
    pub verdict: Verdict,
    /// The opponent's line if the mover had passed (opponent first) and its
    /// score for the mover; `None` when passing was impossible (in check).
    pub threat: Option<(&'a [Move], Score)>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MistakeAnalysis {
    pub mover: &'static str,
    /// With its move number: `15... Nxd7`.
    pub played: String,
    pub best: String,
    pub verdict: Verdict,
    pub kinds: Vec<MistakeKind>,
    /// Plain sentences, each naming the side and the moves; the coach
    /// explains these and nothing else.
    pub facts: Vec<String>,
    /// Move played + engine reply, up to where material settles.
    pub played_line: String,
    pub best_line: String,
    pub played_line_in_words: Vec<String>,
    pub best_line_in_words: Vec<String>,
    /// Material points the mover gains (+) or loses (-) along each line,
    /// compared with before the move.
    pub material_change_played_line: i32,
    pub material_change_best_line: i32,
}

fn is_capture(b: &Board, mv: Move) -> bool {
    b.color_on(mv.to) == Some(!b.side_to_move())
        || (b.piece_on(mv.from) == Some(Piece::Pawn) && mv.from.file() != mv.to.file())
}

/// How many plies of `moves` (at most [`MAX_PLIES`]) to count material
/// over: trailing captures that can be recaptured are dropped.
pub fn settled_len(board: &Board, moves: &[Move]) -> usize {
    let moves = &moves[..moves.len().min(MAX_PLIES)];
    let mut boards = vec![board.clone()];
    for &m in moves {
        let mut b = boards.last().expect("non-empty").clone();
        b.play(m);
        boards.push(b);
    }
    let mut k = moves.len();
    while k > 0 {
        let (before, end, mv) = (&boards[k - 1], &boards[k], moves[k - 1]);
        if !is_capture(before, mv) {
            break;
        }
        let can_retake = !attackers(end, mv.to, end.side_to_move(), end.occupied()).is_empty();
        if !can_retake {
            break;
        }
        k -= 1;
    }
    k
}

fn played_out(board: &Board, moves: &[Move]) -> Board {
    let mut b = board.clone();
    for &m in moves {
        b.play(m);
    }
    b
}

/// Mover's points minus the opponent's.
fn balance(b: &Board, mover: Color) -> i32 {
    side_material(b, mover).points as i32 - side_material(b, !mover).points as i32
}

/// Pieces lost by one side between two positions, per type: queen, rook,
/// bishop, knight, pawn.
fn losses(before: &Board, after: &Board, c: Color) -> [i32; 5] {
    let (b, a) = (side_material(before, c), side_material(after, c));
    [
        b.queens as i32 - a.queens as i32,
        b.rooks as i32 - a.rooks as i32,
        b.bishops as i32 - a.bishops as i32,
        b.knights as i32 - a.knights as i32,
        b.pawns as i32 - a.pawns as i32,
    ]
}

fn piece_list(counts: &[i32; 5]) -> String {
    let names = ["queen", "rook", "bishop", "knight", "pawn"];
    let v: Vec<String> = counts
        .iter()
        .zip(names)
        .filter(|(n, _)| **n > 0)
        .map(|(n, name)| match n {
            1 => format!("a {name}"),
            n => format!("{n} {name}s"),
        })
        .collect();
    match v.as_slice() {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// Net material change for `mover`, equal trades cancelled, worded by who
/// comes out ahead: "Black gives a bishop and 2 pawns for a knight",
/// "White wins a knight for a pawn", "White trades a bishop for a knight".
pub(crate) fn exchange_text(before: &Board, after: &Board, mover: Color) -> String {
    let mine = losses(before, after, mover);
    let theirs = losses(before, after, !mover);
    let mut gave = [0; 5];
    let mut got = [0; 5];
    for k in 0..5 {
        let net = mine[k] - theirs[k];
        if net > 0 {
            gave[k] = net;
        } else {
            got[k] = -net;
        }
    }
    let me = notation::side_name(mover);
    let value = |c: &[i32; 5]| {
        c.iter()
            .zip([9, 5, 3, 3, 1])
            .map(|(n, v)| n * v)
            .sum::<i32>()
    };
    match (piece_list(&gave), piece_list(&got)) {
        (g, w) if g.is_empty() && w.is_empty() => "equal trades only".into(),
        (g, w) if w.is_empty() => format!("{me} loses {g}"),
        (g, w) if g.is_empty() => format!("{me} wins {w}"),
        (g, w) => match value(&got).cmp(&value(&gave)) {
            std::cmp::Ordering::Greater => format!("{me} wins {w} for {g}"),
            std::cmp::Ordering::Less => format!("{me} gives {g} for {w}"),
            std::cmp::Ordering::Equal => format!("{me} trades {g} for {w}"),
        },
    }
}

fn points(n: i32) -> String {
    match n.abs() {
        1 => "1 point".into(),
        a => format!("{a} points"),
    }
}

fn with_number(board: &Board, mv: Move) -> String {
    notation::format_line(board, &[mv])
}

pub fn classify(i: &MistakeInput) -> MistakeAnalysis {
    let board = i.board;
    let mover = board.side_to_move();
    let (me, them) = (notation::side_name(mover), notation::side_name(!mover));
    let played = with_number(board, i.played);
    let best = i
        .best_line
        .first()
        .map(|&m| with_number(board, m))
        .unwrap_or_default();

    let mut played_full = vec![i.played];
    played_full.extend_from_slice(i.reply_line);
    let kp = settled_len(board, &played_full);
    let kb = settled_len(board, i.best_line);
    let after_played = played_out(board, &played_full[..kp]);
    let after_best = played_out(board, &i.best_line[..kb]);
    let now = balance(board, mover);
    let d_played = balance(&after_played, mover) - now;
    let d_best = balance(&after_best, mover) - now;
    let played_line = notation::format_line(board, &played_full[..kp.max(1)]);
    let best_line = notation::format_line(board, &i.best_line[..kb.max(1).min(i.best_line.len())]);

    let mut kinds = Vec::new();
    let mut facts = vec![format!(
        "{played} ({verdict}). After it: {after}. After {best} instead: {best_text}.",
        verdict = format!("{:?}", i.verdict).to_lowercase(),
        after = i.eval_after.white_pov(mover).describe_white(),
        best_text = i.best_eval.white_pov(mover).describe_white(),
    )];

    let mated_after = matches!(i.eval_after, Score::Mate(n) if n < 0);
    let mated_anyway = matches!(i.best_eval, Score::Mate(n) if n < 0);
    let mate_for_me = |s: Score| matches!(s, Score::Mate(n) if n > 0);
    let mut allows_mate = false;
    if mated_after && !mated_anyway {
        allows_mate = true;
        kinds.push(MistakeKind::AllowsMate);
        let Score::Mate(n) = i.eval_after else {
            unreachable!()
        };
        let after = played_out(board, &[i.played]);
        facts.push(format!(
            "After {played}, {them} mates in {}: {}.",
            -n,
            notation::format_line(&after, i.reply_line)
        ));
    }
    let misses_mate = mate_for_me(i.best_eval) && !mate_for_me(i.eval_after);
    if misses_mate {
        kinds.push(MistakeKind::MissesMate);
        let Score::Mate(n) = i.best_eval else {
            unreachable!()
        };
        facts.push(format!(
            "{me} had mate in {n}: {}. After {played} there is no forced mate.",
            notation::format_line(board, i.best_line)
        ));
    }

    let mut loses = false;
    if !allows_mate && d_played <= -1 && d_best - d_played >= 1 {
        loses = true;
        kinds.push(MistakeKind::LosesMaterial);
        let best_outcome = match d_best {
            0 => "material stays level".to_string(),
            d if d > 0 => format!("{me} wins {}", points(d)),
            d => format!("{me} loses only {}", points(d)),
        };
        facts.push(format!(
            "After {played_line}, {me} is {} down compared with before the move ({}). With {best_line} instead, {best_outcome}.",
            points(d_played),
            exchange_text(board, &after_played, mover),
        ));
        if let Some(text) = hangs_moved_piece(board, &played_full[..kp]) {
            kinds.push(MistakeKind::HangsMovedPiece);
            facts.push(text);
        }
    } else if !misses_mate && d_best >= 1 && d_best - d_played >= 1 {
        kinds.push(MistakeKind::MissesMaterialWin);
        let played_outcome = match d_played {
            0 => "material stays level".to_string(),
            d if d > 0 => format!("{me} wins only {}", points(d)),
            d => format!("{me} loses {}", points(d)),
        };
        facts.push(format!(
            "{me} could win material with {best}: after {best_line}, {me} is {} up ({}). After {played_line}, {played_outcome}.",
            points(d_best),
            exchange_text(board, &after_best, mover),
        ));
    }

    if loses || allows_mate {
        if let Some((threat_line, threat_eval)) = i.threat {
            let passed = board
                .null_move()
                .expect("threat given, so passing was possible");
            let kt = settled_len(&passed, threat_line);
            let d_threat = balance(&played_out(&passed, &threat_line[..kt]), mover) - now;
            let threatened = d_threat <= -1 || matches!(threat_eval, Score::Mate(n) if n < 0);
            let same = threatened
                && !threat_line.is_empty()
                && i.reply_line.first().map(|m| (m.from, m.to))
                    == threat_line.first().map(|m| (m.from, m.to));
            if same {
                kinds.push(MistakeKind::IgnoresThreat);
                facts.push(format!(
                    "{them} already threatened {} before {played} (if {me} had passed: {}); {played} did nothing about it.",
                    with_number(&passed, threat_line[0]),
                    notation::format_line(&passed, &threat_line[..kt.max(1)]),
                ));
            } else {
                kinds.push(MistakeKind::CreatesProblem);
                facts.push(format!(
                    "This was not threatened before the move: {played} itself allowed it."
                ));
            }
        }
    }

    if kinds.is_empty() {
        kinds.push(if d_played == d_best {
            MistakeKind::Positional
        } else {
            MistakeKind::WorseDespiteMaterial
        });
        let shown = notation::format_line(board, &i.best_line[..i.best_line.len().min(6)]);
        let played_x = exchange_text(board, &after_played, mover);
        let best_x = exchange_text(board, &after_best, mover);
        let text = if d_played == 0 && d_best == 0 {
            format!(
                "No material changes hands within the engine's lines (first {MAX_PLIES} half-moves): the difference is positional. The engine prefers {shown}."
            )
        } else if d_played == d_best {
            format!(
                "Material ends the same in both lines ({played_line}: {played_x}; {best_line}: {best_x}): the difference is positional. The engine prefers {shown}."
            )
        } else {
            // The move played keeps more material within the lines and is
            // still worse: what decides lies beyond material counts.
            let (side, by) = if d_played > d_best {
                ("better", d_played - d_best)
            } else {
                ("worse", d_best - d_played)
            };
            format!(
                "In material, {played_line} ends {} {side} for {me} ({played_x}) than {best_line} ({best_x}), yet the engine rates it worse: the difference is not material within these lines. The engine prefers {shown}.",
                points(by)
            )
        };
        facts.push(text);
    }

    MistakeAnalysis {
        mover: color_name(mover),
        played,
        best,
        verdict: i.verdict,
        kinds,
        facts,
        played_line,
        best_line,
        played_line_in_words: notation::line_in_words(board, &played_full[..kp.max(1)]),
        best_line_in_words: notation::line_in_words(
            board,
            &i.best_line[..kb.max(1).min(i.best_line.len())],
        ),
        material_change_played_line: d_played,
        material_change_best_line: d_best,
    }
}

/// The opponent captures the piece that just moved, before it moves again.
fn hangs_moved_piece(board: &Board, line: &[Move]) -> Option<String> {
    let (&played, replies) = line.split_first()?;
    let piece = board.piece_on(played.from)?;
    let castles = piece == Piece::King && board.colors(board.side_to_move()).has(played.to);
    if castles {
        return None;
    }
    let mut b = played_out(board, &[played]);
    let mover = board.side_to_move();
    for &m in replies {
        if b.side_to_move() == mover {
            if m.from == played.to {
                return None;
            }
        } else if m.to == played.to {
            let text = format!(
                "The {} that moved to {} is taken: {}.",
                notation::piece_name(piece),
                played.to,
                notation::line_in_words(&b, &[m])
                    .into_iter()
                    .next()
                    .unwrap_or_default()
            );
            return Some(text);
        }
        b.play(m);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(fen: &str) -> Board {
        fen.parse().unwrap()
    }

    fn line(board: &Board, san: &str) -> Vec<Move> {
        notation::parse_line(board, san).unwrap().0
    }

    fn after(board: &Board, san: &str) -> Board {
        notation::parse_line(board, san).unwrap().1
    }

    #[test]
    fn material_settles_before_a_pending_recapture() {
        let start = b("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
        // 3.exd5 can be met by ...Qxd5: count before it.
        assert_eq!(settled_len(&start, &line(&start, "e4 d5 exd5")), 2);
        // A capture nobody can answer counts (2...Qg5 3.Nxg5).
        let pos = b("rnb1kbnr/pppp1ppp/8/4p1q1/4P3/5N2/PPPP1PPP/RNBQKB1R w KQkq - 2 3");
        assert_eq!(settled_len(&pos, &line(&pos, "Nxg5")), 1);
    }

    #[test]
    fn equal_trades_cancel_in_the_material_text() {
        // White gives queen + knight, Black gives queen + bishop + 2 pawns.
        let before = b("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
        let after = b("rn2kbnr/ppp1ppp1/8/8/8/8/PPPPPPPP/R1B1KBNR w KQkq - 0 1");
        assert_eq!(
            exchange_text(&before, &after, Color::Black),
            "Black gives a bishop and 2 pawns for a knight"
        );
        assert_eq!(
            exchange_text(&before, &after, Color::White),
            "White wins a bishop and 2 pawns for a knight"
        );
        // Game 6, WCh 2026: 21.Qe2 Rc8 22.h4 Nbc4 23.Bd2 Nxb2 24.Kxb2.
        let start = b("r5k1/pp2p1bp/1nq3p1/n2b4/3pNB2/P2B1Q2/1PP2PPP/2KR3R w - - 7 21");
        let end = super::tests::after(&start, "Qe2 Rc8 h4 Nbc4 Bd2 Nxb2 Kxb2");
        assert_eq!(
            exchange_text(&start, &end, Color::White),
            "White wins a knight for a pawn"
        );
        let end = super::tests::after(&start, "Rhe1 Nb3+ Kb1 Nc5 Qe2 Nxd3 Rxd3");
        assert_eq!(
            exchange_text(&start, &end, Color::White),
            "White trades a bishop for a knight"
        );
        assert_eq!(
            exchange_text(&before, &before, Color::White),
            "equal trades only"
        );
    }

    #[test]
    fn scholars_mate_allowed_and_threatened_before() {
        // 1.e4 e5 2.Qh5 Nc6 3.Bc4, Black to move: 3...Nf6?? 4.Qxf7#.
        let pos = b("r1bqkbnr/pppp1ppp/2n5/4p2Q/2B1P3/8/PPPP1PPP/RNB1K1NR b KQkq - 3 3");
        let played = notation::parse_san(&pos, "Nf6").unwrap();
        let reply = line(&after(&pos, "Nf6"), "Qxf7#");
        let best = line(&pos, "g6 Qf3 Nf6");
        let passed = pos.null_move().unwrap();
        let threat = line(&passed, "Qxf7#");
        let a = classify(&MistakeInput {
            board: &pos,
            played,
            reply_line: &reply,
            best_line: &best,
            eval_after: Score::Mate(-1),
            best_eval: Score::Cp(-20),
            verdict: Verdict::Blunder,
            threat: Some((&threat, Score::Mate(-1))),
        });
        assert_eq!(
            a.kinds,
            vec![MistakeKind::AllowsMate, MistakeKind::IgnoresThreat]
        );
        assert_eq!(a.played, "3... Nf6");
        assert!(
            a.facts[1].contains("White mates in 1: 4. Qxf7#"),
            "{:?}",
            a.facts
        );
        assert!(
            a.facts[2].contains("already threatened 4. Qxf7#"),
            "{:?}",
            a.facts
        );
    }

    #[test]
    fn queen_left_where_a_knight_takes_it() {
        // 1.e4 e5 2.Nf3, Black plays 2...Qg5?? 3.Nxg5.
        let pos = b("rnbqkbnr/pppp1ppp/8/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R b KQkq - 1 2");
        let played = notation::parse_san(&pos, "Qg5").unwrap();
        let reply = line(&after(&pos, "Qg5"), "Nxg5");
        let best = line(&pos, "Nc6 Bb5 a6");
        let passed = pos.null_move().unwrap();
        let threat = line(&passed, "Nxe5");
        let a = classify(&MistakeInput {
            board: &pos,
            played,
            reply_line: &reply,
            best_line: &best,
            eval_after: Score::Cp(-900),
            best_eval: Score::Cp(-30),
            verdict: Verdict::Blunder,
            threat: Some((&threat, Score::Cp(-100))),
        });
        assert_eq!(
            a.kinds,
            vec![
                MistakeKind::LosesMaterial,
                MistakeKind::HangsMovedPiece,
                MistakeKind::CreatesProblem
            ]
        );
        assert_eq!(
            (a.material_change_played_line, a.material_change_best_line),
            (-9, 0)
        );
        assert!(
            a.facts[1].contains("Black is 9 points down")
                && a.facts[1].contains("Black loses a queen"),
            "{:?}",
            a.facts
        );
        assert!(a.facts[1].contains("material stays level"), "{:?}", a.facts);
        assert!(
            a.facts[2].contains("The queen that moved to g5 is taken: 3. Nxg5"),
            "{:?}",
            a.facts
        );
    }

    #[test]
    fn not_taking_a_hanging_queen() {
        // Black's queen on g5 hangs; White plays 3.d4 instead of 3.Nxg5.
        let pos = b("rnb1kbnr/pppp1ppp/8/4p1q1/4P3/5N2/PPPP1PPP/RNBQKB1R w KQkq - 2 3");
        let played = notation::parse_san(&pos, "d4").unwrap();
        let reply = line(&after(&pos, "d4"), "exd4");
        let best = line(&pos, "Nxg5");
        let a = classify(&MistakeInput {
            board: &pos,
            played,
            reply_line: &reply,
            best_line: &best,
            eval_after: Score::Cp(50),
            best_eval: Score::Cp(900),
            verdict: Verdict::Blunder,
            threat: None,
        });
        assert_eq!(a.kinds, vec![MistakeKind::MissesMaterialWin]);
        assert_eq!(
            (a.material_change_played_line, a.material_change_best_line),
            (0, 9)
        );
        assert!(
            a.facts[1].starts_with("White could win material with 3. Nxg5"),
            "{:?}",
            a.facts
        );
    }

    #[test]
    fn missed_back_rank_mate() {
        let pos = b("6k1/5ppp/8/8/8/8/5PPP/R5K1 w - - 0 1");
        let played = notation::parse_san(&pos, "h3").unwrap();
        let reply = line(&after(&pos, "h3"), "h6");
        let best = line(&pos, "Ra8#");
        let a = classify(&MistakeInput {
            board: &pos,
            played,
            reply_line: &reply,
            best_line: &best,
            eval_after: Score::Cp(500),
            best_eval: Score::Mate(1),
            verdict: Verdict::Blunder,
            threat: None,
        });
        assert_eq!(a.kinds, vec![MistakeKind::MissesMate]);
        assert!(
            a.facts[1].contains("White had mate in 1: 1. Ra8#"),
            "{:?}",
            a.facts
        );
    }

    #[test]
    fn quiet_difference_is_positional() {
        let pos = b("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
        let played = notation::parse_san(&pos, "a3").unwrap();
        let reply = line(&after(&pos, "a3"), "e5");
        let best = line(&pos, "e4 e5 Nf3");
        let a = classify(&MistakeInput {
            board: &pos,
            played,
            reply_line: &reply,
            best_line: &best,
            eval_after: Score::Cp(-40),
            best_eval: Score::Cp(30),
            verdict: Verdict::Inaccuracy,
            threat: Some((&[], Score::Cp(-30))),
        });
        assert_eq!(a.kinds, vec![MistakeKind::Positional]);
        assert!(
            a.facts[1].contains("The engine prefers 1. e4 e5 2. Nf3"),
            "{:?}",
            a.facts
        );
    }
}
