//! Static facts about a position, computed exactly (no evaluation).
//!
//! These give the LLM concrete hooks to explain *why* an engine line works:
//! what is loose, what is pinned, which files are open, how exposed each king is.
//! They are deliberately simple and literal — the engine remains the judge.

use cozy_chess::{
    get_between_rays, get_bishop_moves, get_bishop_rays, get_king_moves, get_knight_moves,
    get_pawn_attacks, get_rook_moves, get_rook_rays, BitBoard, Board, Color, File, Piece, Rank,
    Square,
};
use serde::Serialize;

use crate::engine::color_name;

pub fn piece_value(p: Piece) -> u32 {
    match p {
        Piece::Pawn => 1,
        Piece::Knight | Piece::Bishop => 3,
        Piece::Rook => 5,
        Piece::Queen => 9,
        Piece::King => 0,
    }
}

pub fn piece_letter(p: Piece) -> char {
    match p {
        Piece::Pawn => 'P',
        Piece::Knight => 'N',
        Piece::Bishop => 'B',
        Piece::Rook => 'R',
        Piece::Queen => 'Q',
        Piece::King => 'K',
    }
}

/// `"Nf3"`, `"Pe4"` — piece letter plus square.
pub fn describe(board: &Board, sq: Square) -> String {
    match board.piece_on(sq) {
        Some(p) => format!("{}{}", piece_letter(p), sq),
        None => sq.to_string(),
    }
}

/// Pieces of `by` that attack `sq`, given an occupancy (x-rays not counted).
pub fn attackers(board: &Board, sq: Square, by: Color, occupied: BitBoard) -> BitBoard {
    let p = |piece| board.colored_pieces(by, piece);
    let diag = p(Piece::Bishop) | p(Piece::Queen);
    let ortho = p(Piece::Rook) | p(Piece::Queen);
    (get_knight_moves(sq) & p(Piece::Knight))
        | (get_king_moves(sq) & p(Piece::King))
        | (get_pawn_attacks(sq, !by) & p(Piece::Pawn))
        | (get_bishop_moves(sq, occupied) & diag)
        | (get_rook_moves(sq, occupied) & ortho)
}

fn squares(bb: BitBoard, board: &Board) -> Vec<String> {
    bb.iter().map(|s| describe(board, s)).collect()
}

#[derive(Debug, Clone, Serialize)]
pub struct SideMaterial {
    pub pawns: u32,
    pub knights: u32,
    pub bishops: u32,
    pub rooks: u32,
    pub queens: u32,
    /// Classical 1/3/3/5/9 total.
    pub points: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct Material {
    pub white: SideMaterial,
    pub black: SideMaterial,
    /// White minus Black, in pawns.
    pub balance: i32,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct LoosePiece {
    pub piece: String,
    pub color: &'static str,
    pub attackers: Vec<String>,
    pub defenders: Vec<String>,
    /// `"undefended"` or `"attacked by lower-value piece"`.
    pub reason: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct Pin {
    pub pinned: String,
    pub color: &'static str,
    pub pinned_by: String,
    /// The piece behind (the king, or the queen for a relative pin).
    pub against: String,
    pub absolute: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct PawnStructure {
    pub passed: Vec<String>,
    pub isolated: Vec<String>,
    pub doubled_files: Vec<char>,
}

#[derive(Debug, Clone, Serialize)]
pub struct KingSafety {
    pub square: String,
    /// Own pawns on the three files around the king, one or two ranks ahead.
    pub pawn_shield: u32,
    /// Number of (attacker, square) pairs hitting the king and its neighbours.
    pub zone_attacks: u32,
    /// Open or half-open (for this side) files next to or on the king's file.
    pub open_files_near_king: Vec<char>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Files {
    pub open: Vec<char>,
    pub half_open_for_white: Vec<char>,
    pub half_open_for_black: Vec<char>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Features {
    pub fen: String,
    pub side_to_move: &'static str,
    pub in_check: bool,
    pub checkers: Vec<String>,
    pub legal_move_count: usize,
    pub material: Material,
    pub loose_pieces: Vec<LoosePiece>,
    pub pins: Vec<Pin>,
    pub files: Files,
    pub pawns_white: PawnStructure,
    pub pawns_black: PawnStructure,
    pub king_white: KingSafety,
    pub king_black: KingSafety,
}

pub fn side_material(board: &Board, c: Color) -> SideMaterial {
    let n = |p| board.colored_pieces(c, p).len();
    let (pawns, knights, bishops, rooks, queens) = (
        n(Piece::Pawn),
        n(Piece::Knight),
        n(Piece::Bishop),
        n(Piece::Rook),
        n(Piece::Queen),
    );
    SideMaterial {
        pawns,
        knights,
        bishops,
        rooks,
        queens,
        points: pawns + 3 * (knights + bishops) + 5 * rooks + 9 * queens,
    }
}

fn loose_pieces(board: &Board) -> Vec<LoosePiece> {
    let occ = board.occupied();
    let mut out = Vec::new();
    for c in Color::ALL {
        for sq in board.colors(c) {
            let piece = board.piece_on(sq).unwrap();
            if piece == Piece::King {
                continue;
            }
            let att = attackers(board, sq, !c, occ);
            if att.is_empty() {
                continue;
            }
            let def = attackers(board, sq, c, occ);
            let min_att = att
                .iter()
                .map(|s| piece_value(board.piece_on(s).unwrap()))
                .min()
                .unwrap();
            let min_att = if min_att == 0 { 100 } else { min_att }; // king as attacker: only if undefended
            let reason = if def.is_empty() {
                "undefended"
            } else if min_att < piece_value(piece) {
                "attacked by lower-value piece"
            } else {
                continue;
            };
            out.push(LoosePiece {
                piece: describe(board, sq),
                color: color_name(c),
                attackers: squares(att, board),
                defenders: squares(def, board),
                reason,
            });
        }
    }
    out
}

fn pins(board: &Board) -> Vec<Pin> {
    let occ = board.occupied();
    let mut out = Vec::new();
    for c in Color::ALL {
        let them = !c;
        let diag =
            board.colored_pieces(them, Piece::Bishop) | board.colored_pieces(them, Piece::Queen);
        let ortho =
            board.colored_pieces(them, Piece::Rook) | board.colored_pieces(them, Piece::Queen);
        let mut targets = vec![(board.king(c), true)];
        for q in board.colored_pieces(c, Piece::Queen) {
            targets.push((q, false));
        }
        for (target, absolute) in targets {
            let sliders = (get_bishop_rays(target) & diag) | (get_rook_rays(target) & ortho);
            for s in sliders {
                // A queen cannot be "pinned to the queen" by a queen.
                if !absolute && board.piece_on(s) == Some(Piece::Queen) {
                    continue;
                }
                let between = get_between_rays(target, s) & occ;
                if between.len() == 1 {
                    let p = between.next_square().unwrap();
                    if board.color_on(p) == Some(c) {
                        out.push(Pin {
                            pinned: describe(board, p),
                            color: color_name(c),
                            pinned_by: describe(board, s),
                            against: describe(board, target),
                            absolute,
                        });
                    }
                }
            }
        }
    }
    out
}

pub(crate) fn file_char(f: File) -> char {
    (b'a' + f as u8) as char
}

fn files(board: &Board) -> Files {
    let wp = board.colored_pieces(Color::White, Piece::Pawn);
    let bp = board.colored_pieces(Color::Black, Piece::Pawn);
    let mut r = Files {
        open: vec![],
        half_open_for_white: vec![],
        half_open_for_black: vec![],
    };
    for f in File::ALL {
        let fb = f.bitboard();
        let w = !(wp & fb).is_empty();
        let b = !(bp & fb).is_empty();
        match (w, b) {
            (false, false) => r.open.push(file_char(f)),
            (false, true) => r.half_open_for_white.push(file_char(f)),
            (true, false) => r.half_open_for_black.push(file_char(f)),
            _ => {}
        }
    }
    r
}

pub(crate) fn adjacent_files(f: File) -> BitBoard {
    let i = f as usize;
    let mut bb = BitBoard::EMPTY;
    if i > 0 {
        bb |= File::index(i - 1).bitboard();
    }
    if i < 7 {
        bb |= File::index(i + 1).bitboard();
    }
    bb
}

/// Squares strictly ahead of `sq` (from `c`'s point of view), any file.
pub(crate) fn ranks_ahead(sq: Square, c: Color) -> BitBoard {
    let r = sq.rank() as usize;
    let mut bb = BitBoard::EMPTY;
    for rank in Rank::ALL {
        let ri = rank as usize;
        let ahead = match c {
            Color::White => ri > r,
            Color::Black => ri < r,
        };
        if ahead {
            bb |= rank.bitboard();
        }
    }
    bb
}

fn pawn_structure(board: &Board, c: Color) -> PawnStructure {
    let ours = board.colored_pieces(c, Piece::Pawn);
    let theirs = board.colored_pieces(!c, Piece::Pawn);
    let mut ps = PawnStructure {
        passed: vec![],
        isolated: vec![],
        doubled_files: vec![],
    };
    for sq in ours {
        let f = sq.file();
        let span = (f.bitboard() | adjacent_files(f)) & ranks_ahead(sq, c);
        if (theirs & span).is_empty() {
            ps.passed.push(sq.to_string());
        }
        if (ours & adjacent_files(f)).is_empty() {
            ps.isolated.push(sq.to_string());
        }
    }
    for f in File::ALL {
        if (ours & f.bitboard()).len() > 1 {
            ps.doubled_files.push(file_char(f));
        }
    }
    ps
}

fn king_safety(board: &Board, c: Color, fl: &Files) -> KingSafety {
    let k = board.king(c);
    let occ = board.occupied();
    let zone = get_king_moves(k) | k.bitboard();
    let zone_attacks = zone
        .iter()
        .map(|s| attackers(board, s, !c, occ).len())
        .sum();

    let near = k.file().bitboard() | adjacent_files(k.file());
    let ahead = ranks_ahead(k, c);
    let r = k.rank() as i32;
    let dir = if c == Color::White { 1 } else { -1 };
    let mut shield_ranks = BitBoard::EMPTY;
    for d in [1, 2] {
        let rr = r + dir * d;
        if (0..8).contains(&rr) {
            shield_ranks |= Rank::index(rr as usize).bitboard();
        }
    }
    let pawn_shield = (board.colored_pieces(c, Piece::Pawn) & near & ahead & shield_ranks).len();

    let half_open = if c == Color::White {
        &fl.half_open_for_white
    } else {
        &fl.half_open_for_black
    };
    let kf = k.file() as i32;
    let open_files_near_king = fl
        .open
        .iter()
        .chain(half_open.iter())
        .copied()
        .filter(|ch| ((*ch as i32 - 'a' as i32) - kf).abs() <= 1)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();

    KingSafety {
        square: k.to_string(),
        pawn_shield,
        zone_attacks,
        open_files_near_king,
    }
}

/// Material at a glance, e.g. at the end of an engine line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MaterialBalance {
    /// White minus Black, classical 1/3/3/5/9 points.
    pub white_minus_black: i32,
    /// e.g. "White is up 2 points (White has an extra rook; Black has an extra knight)".
    pub text: String,
}

fn extra_pieces(a: &SideMaterial, b: &SideMaterial) -> Vec<String> {
    [
        (a.queens, b.queens, "queen"),
        (a.rooks, b.rooks, "rook"),
        (a.bishops, b.bishops, "bishop"),
        (a.knights, b.knights, "knight"),
        (a.pawns, b.pawns, "pawn"),
    ]
    .into_iter()
    .filter(|(x, y, _)| x > y)
    .map(|(x, y, name)| match x - y {
        1 => format!("an extra {name}"),
        n => format!("{n} extra {name}s"),
    })
    .collect()
}

fn describe_material(white: &SideMaterial, black: &SideMaterial) -> String {
    let diff = white.points as i32 - black.points as i32;
    let mut parts = Vec::new();
    for (name, a, b) in [("White", white, black), ("Black", black, white)] {
        let extra = extra_pieces(a, b);
        if !extra.is_empty() {
            parts.push(format!("{name} has {}", extra.join(" and ")));
        }
    }
    let detail = if parts.is_empty() {
        String::new()
    } else {
        format!(" ({})", parts.join("; "))
    };
    match diff {
        0 if parts.is_empty() => "material is equal".into(),
        0 => format!("material is equal in points{detail}"),
        d => {
            let side = if d > 0 { "White" } else { "Black" };
            let n = d.unsigned_abs();
            let unit = if n == 1 { "point" } else { "points" };
            format!("{side} is up {n} {unit}{detail}")
        }
    }
}

pub fn material_balance(board: &Board) -> MaterialBalance {
    let white = side_material(board, Color::White);
    let black = side_material(board, Color::Black);
    MaterialBalance {
        white_minus_black: white.points as i32 - black.points as i32,
        text: describe_material(&white, &black),
    }
}

/// Material after playing `moves` (assumed legal) from `board`.
pub fn material_after(board: &Board, moves: &[cozy_chess::Move]) -> MaterialBalance {
    let mut b = board.clone();
    for &m in moves {
        b.play(m);
    }
    material_balance(&b)
}

pub fn features(board: &Board) -> Features {
    let checkers = board.checkers();
    let fl = files(board);
    let white = side_material(board, Color::White);
    let black = side_material(board, Color::Black);
    let balance = white.points as i32 - black.points as i32;
    let summary = describe_material(&white, &black);
    Features {
        fen: board.to_string(),
        side_to_move: color_name(board.side_to_move()),
        in_check: !checkers.is_empty(),
        checkers: squares(checkers, board),
        legal_move_count: crate::notation::legal_moves(board).len(),
        material: Material {
            white,
            black,
            balance,
            summary,
        },
        loose_pieces: loose_pieces(board),
        pins: pins(board),
        pawns_white: pawn_structure(board, Color::White),
        pawns_black: pawn_structure(board, Color::Black),
        king_white: king_safety(board, Color::White, &fl),
        king_black: king_safety(board, Color::Black, &fl),
        files: fl,
    }
}

/// What a move changed in the static facts, judged for the side that moved,
/// so a narrator cannot present an improvement as the reason a move was bad.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Change {
    pub text: String,
    /// `"worse"` or `"better"`, for the side that moved.
    pub for_mover: &'static str,
}

/// `"Ne4"` of `color` as words: `"White knight e4"`.
pub(crate) fn spoken(piece: &str, color: &str) -> String {
    let name = match piece.chars().next() {
        Some('P') => "pawn",
        Some('N') => "knight",
        Some('B') => "bishop",
        Some('R') => "rook",
        Some('Q') => "queen",
        Some('K') => "king",
        _ => "piece",
    };
    let side = if color == "white" { "White" } else { "Black" };
    format!("{side} {name} {}", piece.get(1..).unwrap_or(""))
}

fn other(color: &str) -> &'static str {
    if color == "white" {
        "black"
    } else {
        "white"
    }
}

/// Pins and loose pieces that `played` (by `mover`) created or removed.
pub fn changes(before: &Features, after: &Features, mover: Color, played: &str) -> Vec<Change> {
    let me = color_name(mover);
    let judge = |own: bool, appeared: bool| if own == appeared { "worse" } else { "better" };
    let mut out = Vec::new();
    let pin_key = |p: &Pin| (p.pinned.clone(), p.pinned_by.clone(), p.against.clone());
    let pin_words = |p: &Pin| {
        format!(
            "{} pinned by the {} against the {}",
            spoken(&p.pinned, p.color),
            spoken(&p.pinned_by, other(p.color)),
            spoken(&p.against, p.color)
        )
    };
    for p in &before.pins {
        if !after.pins.iter().any(|q| pin_key(q) == pin_key(p)) {
            out.push(Change {
                text: format!("{played} ended a pin: the {}.", pin_words(p)),
                for_mover: judge(p.color == me, false),
            });
        }
    }
    for p in &after.pins {
        if !before.pins.iter().any(|q| pin_key(q) == pin_key(p)) {
            out.push(Change {
                text: format!("{played} created a pin: the {}.", pin_words(p)),
                for_mover: judge(p.color == me, true),
            });
        }
    }
    for l in &before.loose_pieces {
        if !after
            .loose_pieces
            .iter()
            .any(|m| m.piece == l.piece && m.color == l.color)
        {
            out.push(Change {
                text: format!(
                    "The {} is no longer loose after {played}.",
                    spoken(&l.piece, l.color)
                ),
                for_mover: judge(l.color == me, false),
            });
        }
    }
    for l in &after.loose_pieces {
        if !before
            .loose_pieces
            .iter()
            .any(|m| m.piece == l.piece && m.color == l.color)
        {
            out.push(Change {
                text: format!(
                    "After {played}, the {} is loose ({}).",
                    spoken(&l.piece, l.color),
                    l.reason
                ),
                for_mover: judge(l.color == me, true),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mat(fen: &str) -> MaterialBalance {
        material_balance(&fen.parse().unwrap())
    }

    #[test]
    fn material_balance_in_words() {
        assert_eq!(
            mat("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1").text,
            "material is equal"
        );
        // White rook vs Black knight: up the exchange.
        let m = mat("4k3/8/8/3n4/8/8/8/R3K3 w - - 0 1");
        assert_eq!(m.white_minus_black, 2);
        assert_eq!(
            m.text,
            "White is up 2 points (White has an extra rook; Black has an extra knight)"
        );
        // Three pawns down for Black.
        let m = mat("4k3/8/8/8/8/8/PPP5/4K3 w - - 0 1");
        assert_eq!(m.text, "White is up 3 points (White has 3 extra pawns)");
        // Bishop against knight: same points, different pieces.
        assert_eq!(
            mat("4k3/8/2n5/8/8/2B5/8/4K3 b - - 0 1").text,
            "material is equal in points (White has an extra bishop; Black has an extra knight)"
        );
        assert_eq!(
            mat("3qk3/8/8/8/8/8/8/4K3 w - - 0 1").text,
            "Black is up 9 points (Black has an extra queen)"
        );
    }

    fn f(fen: &str) -> Features {
        features(&fen.parse().unwrap())
    }

    #[test]
    fn start_position_is_quiet() {
        let x = f("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
        assert_eq!(x.material.balance, 0);
        assert_eq!(x.material.white.points, 39);
        assert!(x.loose_pieces.is_empty());
        assert!(x.pins.is_empty());
        assert!(x.files.open.is_empty());
        assert_eq!(x.legal_move_count, 20);
        assert_eq!(x.king_white.pawn_shield, 3);
    }

    #[test]
    fn finds_absolute_and_relative_pins() {
        // Bb5 pins Nc6 to Ke8; Bg5 pins Nf6 to Qd8.
        let x = f("r2qkb1r/ppp2ppp/2np1n2/1B2p1B1/4P3/2N2N2/PPPP1PPP/R2QK2R b KQkq - 0 1");
        let mut pins: Vec<_> = x
            .pins
            .iter()
            .map(|p| (p.pinned.as_str(), p.pinned_by.as_str(), p.absolute))
            .collect();
        pins.sort();
        assert_eq!(pins, [("Nc6", "Bb5", true), ("Nf6", "Bg5", false)]);
    }

    #[test]
    fn finds_loose_pieces() {
        // Black knight on e5 attacked by Nf3, undefended; d4 pawn attacks nothing.
        let x = f("4k3/8/8/4n3/8/5N2/8/4K3 w - - 0 1");
        assert_eq!(x.loose_pieces.len(), 2, "{:?}", x.loose_pieces);
        let e5 = x.loose_pieces.iter().find(|l| l.piece == "Ne5").unwrap();
        assert_eq!(e5.reason, "undefended");
        assert_eq!(e5.attackers, ["Nf3"]);
    }

    #[test]
    fn pawn_structure_and_files() {
        // White: a2, c4, c5 (doubled, isolated? b and d empty -> isolated), h5 passed.
        let x = f("4k3/8/8/2P4P/2P5/8/P7/4K3 w - - 0 1");
        assert_eq!(x.pawns_white.doubled_files, ['c']);
        assert!(x.pawns_white.isolated.contains(&"c4".to_string()));
        assert!(x.pawns_white.passed.contains(&"h5".to_string()));
        assert!(x.files.half_open_for_black.contains(&'c'));
        assert!(x.files.open.contains(&'e'));
    }

    #[test]
    fn changes_are_judged_for_the_side_that_moved() {
        // Gukesh–Sindarov, WCh 2026 game 6: 21.Qe2 ends the pin of White's
        // knight e4 (Bd5 against Qf3). That helps White, so it cannot be why
        // the move was a mistake.
        let before: Board = "r5k1/pp2p1bp/1nq3p1/n2b4/3pNB2/P2B1Q2/1PP2PPP/2KR3R w - - 7 21"
            .parse()
            .unwrap();
        let mut after = before.clone();
        after.play(crate::notation::parse_san(&before, "Qe2").unwrap());
        let c = changes(
            &features(&before),
            &features(&after),
            Color::White,
            "21. Qe2",
        );
        let pin = c
            .iter()
            .find(|c| c.text.contains("ended a pin"))
            .expect("pin change");
        assert_eq!(
            pin.text,
            "21. Qe2 ended a pin: the White knight e4 pinned by the Black bishop d5 against the White queen f3."
        );
        assert_eq!(pin.for_mover, "better");
        assert!(
            !c.iter().any(|c| c.text.contains("c2")),
            "unchanged pin listed: {c:?}"
        );
    }
}
