//! Move notation: SAN and UCI, in both directions.
//!
//! `cozy-chess` represents castling as "king captures own rook" (to support
//! Chess960). Everything that leaves this module uses standard notation, so
//! callers never see that internal encoding.

use crate::features;
use cozy_chess::{util, Board, Color, GameStatus, Move, Piece};
use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum NotationError {
    #[error("cannot parse move '{0}'")]
    Unparseable(String),
    #[error("illegal move '{0}' in this position")]
    Illegal(String),
    #[error("ambiguous move '{0}': more than one piece can make it; write one of {options}", options = .1.join(", "))]
    Ambiguous(String, Vec<String>),
}

/// Standard Algebraic Notation for a legal move, including `+`/`#`.
///
/// # Panics
/// If `mv` is not legal on `board`. Use [`parse_move`] to obtain legal moves.
pub fn san(board: &Board, mv: Move) -> String {
    util::display_san_move(board, mv).to_string()
}

/// UCI long algebraic notation (`e2e4`, `e1g1` for castling, `e7e8q`).
pub fn uci(board: &Board, mv: Move) -> String {
    util::display_uci_move(board, mv).to_string()
}

/// Parse a UCI move and check it is legal.
pub fn parse_uci(board: &Board, s: &str) -> Result<Move, NotationError> {
    let mv = util::parse_uci_move(board, s.trim())
        .map_err(|_| NotationError::Unparseable(s.to_string()))?;
    if board.is_legal(mv) {
        Ok(mv)
    } else {
        Err(NotationError::Illegal(s.to_string()))
    }
}

/// Strip things humans and PGN files add around SAN that the strict parser
/// does not accept: annotation glyphs (`!`, `?`), `e.p.`, zero-castling.
fn normalize_san(s: &str) -> String {
    let mut t = s.trim().to_string();
    for suffix in ["e.p.", "ep"] {
        if let Some(stripped) = t.strip_suffix(suffix) {
            t = stripped.trim_end().to_string();
        }
    }
    while t.ends_with(['!', '?']) {
        t.pop();
    }
    // Castling written with zeros
    if t.starts_with("0-0") {
        t = t.replace('0', "O");
    }
    t
}

fn looks_like_uci(s: &str) -> bool {
    let b = s.as_bytes();
    (b.len() == 4 || b.len() == 5)
        && (b'a'..=b'h').contains(&b[0])
        && (b'1'..=b'8').contains(&b[1])
        && (b'a'..=b'h').contains(&b[2])
        && (b'1'..=b'8').contains(&b[3])
        && (b.len() == 4 || b"qrbn".contains(&b[4]))
}

/// Parse SAN leniently (annotations, `0-0`, `e.p.` tolerated).
pub fn parse_san(board: &Board, s: &str) -> Result<Move, NotationError> {
    let norm = normalize_san(s);
    util::parse_san_move(board, &norm).map_err(|_| {
        // `Rb1` when both rooks can go there: name the options instead of
        // calling it illegal (a model told "illegal" drops a good idea).
        let want = without_disambiguation(&norm);
        let options: Vec<String> = legal_moves(board)
            .into_iter()
            .map(|m| san(board, m))
            .filter(|m| without_disambiguation(m) == want)
            .collect();
        if options.len() > 1 {
            NotationError::Ambiguous(s.to_string(), options)
        } else {
            NotationError::Illegal(s.to_string())
        }
    })
}

/// `Rab1+` → `Rb1`, `Nbxd2` → `Nxd2`; pawn moves and castling unchanged.
fn without_disambiguation(san: &str) -> String {
    let s = san.trim_end_matches(['+', '#']);
    let (body, promo) = s.split_once('=').map_or((s, ""), |(b, p)| (b, p));
    match body.chars().next() {
        Some(p @ ('K' | 'Q' | 'R' | 'B' | 'N')) if body.len() >= 3 => {
            let to = &body[body.len() - 2..];
            let x = if body.contains('x') { "x" } else { "" };
            format!("{p}{x}{to}")
        }
        _ if promo.is_empty() => body.to_string(),
        _ => format!("{body}={promo}"),
    }
}

/// Parse a move given either as SAN or as UCI.
pub fn parse_move(board: &Board, s: &str) -> Result<Move, NotationError> {
    let t = s.trim();
    if t.is_empty() {
        return Err(NotationError::Unparseable(s.to_string()));
    }
    match parse_san(board, t) {
        Ok(mv) => Ok(mv),
        Err(e) => {
            if looks_like_uci(t) {
                parse_uci(board, t)
            } else {
                Err(e)
            }
        }
    }
}

/// Parse a sequence of moves (SAN or UCI, whitespace separated, move numbers
/// like `12.` / `12...` ignored) and play them. Returns the moves and the
/// final board.
pub fn parse_line(board: &Board, text: &str) -> Result<(Vec<Move>, Board), NotationError> {
    let mut b = board.clone();
    let mut moves = Vec::new();
    for raw in text.split_whitespace() {
        let tok = strip_move_number(raw);
        if tok.is_empty() {
            continue;
        }
        let mv = parse_move(&b, tok)?;
        b.play(mv);
        moves.push(mv);
    }
    Ok((moves, b))
}

/// `12.` -> ``, `12...Nf6` -> `Nf6`, `Nf6` -> `Nf6`. Digits only count as a
/// move number when a dot follows, so `0-0` survives.
pub fn strip_move_number(tok: &str) -> &str {
    let t = tok.trim_start_matches(|c: char| c.is_ascii_digit());
    if t.len() != tok.len() && t.starts_with('.') {
        t.trim_start_matches('.').trim_start()
    } else {
        tok
    }
}

/// Convert a UCI move list (as Stockfish reports a PV) into moves, playing
/// them in sequence. Stops at the first move that does not parse.
pub fn uci_line(board: &Board, uci_moves: &[&str]) -> Vec<Move> {
    let mut b = board.clone();
    let mut out = Vec::new();
    for s in uci_moves {
        match parse_uci(&b, s) {
            Ok(mv) => {
                b.play(mv);
                out.push(mv);
            }
            Err(_) => break,
        }
    }
    out
}

/// SAN for each move of a line, played from `board`.
pub fn line_san(board: &Board, moves: &[Move]) -> Vec<String> {
    let mut b = board.clone();
    moves
        .iter()
        .map(|&mv| {
            let s = san(&b, mv);
            b.play(mv);
            s
        })
        .collect()
}

/// A line with move numbers: `12. Nf3 Nc6 13. Bb5` or `12... Nc6 13. Bb5`.
pub fn format_line(board: &Board, moves: &[Move]) -> String {
    let mut b = board.clone();
    let mut out = String::new();
    let mut number = b.fullmove_number();
    for (i, &mv) in moves.iter().enumerate() {
        let white = b.side_to_move() == Color::White;
        if white {
            out.push_str(&format!("{number}. "));
        } else if i == 0 {
            out.push_str(&format!("{number}... "));
        }
        out.push_str(&san(&b, mv));
        out.push(' ');
        if !white {
            number += 1;
        }
        b.play(mv);
    }
    out.trim_end().to_string()
}

/// Plies spelled out by [`line_in_words`]; later moves matter less and cost tokens.
pub const WORDS_PLIES: usize = 8;

pub fn piece_name(p: Piece) -> &'static str {
    match p {
        Piece::Pawn => "pawn",
        Piece::Knight => "knight",
        Piece::Bishop => "bishop",
        Piece::Rook => "rook",
        Piece::Queen => "queen",
        Piece::King => "king",
    }
}

pub fn side_name(c: Color) -> &'static str {
    match c {
        Color::White => "White",
        Color::Black => "Black",
    }
}

/// A legal move in words: `White rook d1 takes knight on d7, check`.
pub fn describe_move(board: &Board, mv: Move) -> String {
    let side = side_name(board.side_to_move());
    let piece = board.piece_on(mv.from).expect("legal move has a piece");
    let mut s = if piece == Piece::King && board.colors(board.side_to_move()).has(mv.to) {
        let long = (mv.to.file() as u8) < (mv.from.file() as u8);
        format!(
            "{side} castles {}",
            if long { "queenside" } else { "kingside" }
        )
    } else {
        let what = format!("{side} {} {}", piece_name(piece), mv.from);
        let en_passant = piece == Piece::Pawn && mv.from.file() != mv.to.file();
        match board.piece_on(mv.to) {
            Some(victim) => format!("{what} takes {} on {}", piece_name(victim), mv.to),
            None if en_passant => format!("{what} takes pawn en passant, landing on {}", mv.to),
            None => format!("{what} to {}", mv.to),
        }
    };
    if let Some(p) = mv.promotion {
        s.push_str(&format!(", promotes to {}", piece_name(p)));
    }
    let mut after = board.clone();
    after.play(mv);
    if after.status() == GameStatus::Won {
        s.push_str(", checkmate");
        return s;
    }
    let attacks = new_attacks(board, &after);
    if !attacks.is_empty() {
        s.push_str(&format!(", now attacks {}", attacks.join(" and ")));
    }
    if !after.checkers().is_empty() {
        s.push_str(", check");
    }
    s
}

/// Enemy pieces (not the king) the mover attacks after the move but not
/// before it, including discovered attacks: `bishop g5 (undefended)`.
fn new_attacks(before: &Board, after: &Board) -> Vec<String> {
    let mover = before.side_to_move();
    let enemy = !mover;
    let targets = after.colors(enemy) & !after.pieces(Piece::King);
    targets
        .iter()
        .filter(|&sq| {
            !features::attackers(after, sq, mover, after.occupied()).is_empty()
                && features::attackers(before, sq, mover, before.occupied()).is_empty()
        })
        .map(|sq| {
            let p = after.piece_on(sq).expect("target is occupied");
            let defended = !features::attackers(after, sq, enemy, after.occupied()).is_empty();
            let note = if defended { "" } else { " (undefended)" };
            format!("{} {sq}{note}", piece_name(p))
        })
        .collect()
}

/// The first [`WORDS_PLIES`] moves of a line, one entry per move:
/// `13. Rxd7: White rook d1 takes knight on d7`. Small models misread
/// captures in SAN; this spells out what each move does.
pub fn line_in_words(board: &Board, moves: &[Move]) -> Vec<String> {
    let mut b = board.clone();
    let mut out = Vec::new();
    for &mv in moves.iter().take(WORDS_PLIES) {
        let n = b.fullmove_number();
        let dots = if b.side_to_move() == Color::White {
            "."
        } else {
            "..."
        };
        out.push(format!(
            "{n}{dots} {}: {}",
            san(&b, mv),
            describe_move(&b, mv)
        ));
        b.play(mv);
    }
    out
}

/// Every legal move on the board.
pub fn legal_moves(board: &Board) -> Vec<Move> {
    let mut v = Vec::new();
    board.generate_moves(|pm| {
        v.extend(pm);
        false
    });
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_numbers_are_stripped_but_zero_castling_survives() {
        assert_eq!(strip_move_number("12."), "");
        assert_eq!(strip_move_number("12...Nf6"), "Nf6");
        assert_eq!(strip_move_number("14. Rd1"), "Rd1");
        assert_eq!(strip_move_number("0-0"), "0-0");
        assert_eq!(strip_move_number("0-0-0"), "0-0-0");
        let b = Board::default();
        let (moves, _) = parse_line(&b, "1. e4 e5 2. Nf3 Nc6 3. Bc4 Bc5 4. 0-0").unwrap();
        assert_eq!(
            format_line(&b, &moves),
            "1. e4 e5 2. Nf3 Nc6 3. Bc4 Bc5 4. O-O"
        );
    }

    fn b(fen: &str) -> Board {
        fen.parse().unwrap()
    }

    #[test]
    fn moves_in_words() {
        // Opera game before 13.Rxd7: the rook takes the knight, not the rook on d8.
        let opera = b("3rkb1r/p2nqppp/5n2/1B2p1B1/4P3/1Q6/PPP2PPP/2KR3R w k - 3 13");
        let (moves, _) = parse_line(&opera, "Rxd7 Rxd7 Rd1 Qe6 Bxd7+").unwrap();
        assert_eq!(
            line_in_words(&opera, &moves),
            vec![
                "13. Rxd7: White rook d1 takes knight on d7, now attacks pawn a7 (undefended) \
                 and queen e7 and rook d8",
                "13... Rxd7: Black rook d8 takes rook on d7",
                "14. Rd1: White rook h1 to d1",
                "14... Qe6: Black queen e7 to e6, now attacks queen b3",
                "15. Bxd7+: White bishop b5 takes rook on d7, check",
            ]
        );
        let say = |fen: &str, m: &str| {
            let board = b(fen);
            describe_move(&board, parse_move(&board, m).unwrap())
        };
        let castle = "r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1";
        assert_eq!(say(castle, "O-O-O"), "White castles queenside");
        assert_eq!(say(castle, "O-O"), "White castles kingside");
        assert_eq!(
            say("4k3/8/8/3pP3/8/8/8/4K3 w - d6 0 1", "exd6"),
            "White pawn e5 takes pawn en passant, landing on d6"
        );
        assert_eq!(
            say("1n2k3/P7/8/8/8/8/8/4K3 w - - 0 1", "axb8=Q+"),
            "White pawn a7 takes knight on b8, promotes to queen, check"
        );
        // Discovered attack on a8; b4 was attacked already, so not repeated.
        assert_eq!(
            say("q6k/8/8/8/1p6/2P5/N7/R3K3 w - - 0 1", "Nc1"),
            "White knight a2 to c1, now attacks queen a8 (undefended)"
        );
        // Fool's mate.
        assert_eq!(
            say(
                "rnbqkbnr/pppp1ppp/8/4p3/6P1/5P2/PPPPP2P/RNBQKBNR b KQkq - 0 2",
                "Qh4#"
            ),
            "Black queen d8 to h4, checkmate"
        );
    }

    #[test]
    fn ambiguous_moves_name_the_options() {
        // Both rooks reach b1.
        let board = b("r2qr1k1/ppbn2pp/2p1p3/2Ppp3/1P3P2/3QPN2/PB4PP/R4RK1 w - - 0 16");
        assert_eq!(
            parse_san(&board, "Rb1"),
            Err(NotationError::Ambiguous(
                "Rb1".into(),
                vec!["Rab1".into(), "Rfb1".into()]
            ))
        );
        assert_eq!(
            parse_san(&board, "Rb1").unwrap_err().to_string(),
            "ambiguous move 'Rb1': more than one piece can make it; write one of Rab1, Rfb1"
        );
        assert!(parse_san(&board, "Rab1").is_ok());
        assert_eq!(
            parse_san(&board, "Rb8"),
            Err(NotationError::Illegal("Rb8".into()))
        );
    }

    #[test]
    fn line_in_words_stops_after_the_cap() {
        let board = Board::default();
        let (moves, _) = parse_line(&board, "e4 e5 Nf3 Nc6 Bb5 a6 Ba4 Nf6 O-O Be7").unwrap();
        let words = line_in_words(&board, &moves);
        assert_eq!(words.len(), WORDS_PLIES);
        assert_eq!(
            words[7],
            "4... Nf6: Black knight g8 to f6, now attacks pawn e4 (undefended)"
        );
    }

    #[test]
    fn castling_uses_standard_uci() {
        let board = b("r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1");
        let mv = parse_san(&board, "O-O").unwrap();
        assert_eq!(uci(&board, mv), "e1g1");
        let mv = parse_uci(&board, "e1c1").unwrap();
        assert_eq!(san(&board, mv), "O-O-O");
        assert_eq!(parse_san(&board, "0-0-0").unwrap(), mv);
    }

    #[test]
    fn disambiguation_by_file_and_rank() {
        // Knights on b1 and f1 can both reach d2; rooks on a1 and a7 both reach a4.
        let board = b("4k3/R7/8/8/8/8/8/RN2KN2 w - - 0 1");
        let nbd2 = parse_uci(&board, "b1d2").unwrap();
        assert_eq!(san(&board, nbd2), "Nbd2");
        let r1a4 = parse_uci(&board, "a1a4").unwrap();
        assert_eq!(san(&board, r1a4), "R1a4");
        assert!(
            parse_san(&board, "Nd2").is_err(),
            "ambiguous SAN must be rejected"
        );
    }

    #[test]
    fn promotion_check_and_mate_suffixes() {
        let board = b("7k/4P3/8/8/8/8/8/R3K3 w Q - 0 1");
        let mv = parse_san(&board, "e8=Q+").unwrap();
        assert_eq!(san(&board, mv), "e8=Q+");
        let mate = b("6k1/5ppp/8/8/8/8/8/R3K3 w Q - 0 1");
        let mv = parse_san(&mate, "Ra8").unwrap();
        assert_eq!(san(&mate, mv), "Ra8#");
    }

    #[test]
    fn en_passant_and_annotations() {
        let board = b("4k3/8/8/3pP3/8/8/8/4K3 w - d6 0 2");
        let mv = parse_san(&board, "exd6 e.p.").unwrap();
        assert_eq!(san(&board, mv), "exd6");
        assert_eq!(parse_move(&board, "exd6!?").unwrap(), mv);
        assert_eq!(parse_move(&board, "e5d6").unwrap(), mv);
    }

    #[test]
    fn san_round_trips_for_every_legal_move() {
        let fens = [
            "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1",
            "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1",
            "8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 w - - 0 1",
            "r3k2r/Pppp1ppp/1b3nbN/nP6/BBP1P3/q4N2/Pp1P2PP/R2Q1RK1 w kq - 0 1",
        ];
        for fen in fens {
            let board = b(fen);
            for mv in legal_moves(&board) {
                let s = san(&board, mv);
                assert_eq!(parse_san(&board, &s).unwrap(), mv, "{fen}: {s}");
                let u = uci(&board, mv);
                assert_eq!(parse_uci(&board, &u).unwrap(), mv, "{fen}: {u}");
            }
        }
    }

    #[test]
    fn lines_with_move_numbers() {
        let board = Board::default();
        let (moves, _) = parse_line(&board, "1. e4 e5 2. Nf3 2...Nc6 Bb5").unwrap();
        assert_eq!(format_line(&board, &moves), "1. e4 e5 2. Nf3 Nc6 3. Bb5");
        let after_e4 = {
            let mut x = board.clone();
            x.play(moves[0]);
            x
        };
        assert_eq!(format_line(&after_e4, &moves[1..3]), "1... e5 2. Nf3");
    }

    #[test]
    fn illegal_moves_rejected() {
        let board = Board::default();
        assert!(parse_move(&board, "e5").is_err());
        assert!(parse_move(&board, "e2e5").is_err());
        assert!(parse_move(&board, "hello").is_err());
    }
}
