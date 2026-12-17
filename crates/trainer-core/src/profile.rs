//! Positional facts in a strong player's terms: good and bad bishops,
//! outposts, passive pieces, weak pawns, majorities, active rooks. No
//! evaluation: each term has the literal definition given on its field, and
//! the engine stays the judge of whether it matters.

use cozy_chess::{
    get_between_rays, get_bishop_moves, get_knight_moves, get_pawn_attacks, BitBoard, Board, Color,
    File, Piece, Rank, Square,
};
use serde::Serialize;

use crate::engine::color_name;
use crate::features::{adjacent_files, describe, file_char, ranks_ahead, spoken};

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Bishop {
    pub piece: String,
    /// `"light"` or `"dark"`: the squares it moves on.
    pub squares: &'static str,
    /// Own pawns on the bishop's colour.
    pub own_pawns_on_its_colour: Vec<String>,
    /// Of those, the ones blocked by an enemy pawn directly in front: they
    /// cannot leave the bishop's colour.
    pub fixed: Vec<String>,
    /// Squares it can move to now (not occupied by own pieces).
    pub mobility: u32,
    /// `"bad"`: 2 or more own pawns on its colour are fixed. `"good"`: none
    /// fixed on its colour, 2 or more fixed on the other. Else `"ordinary"`.
    pub verdict: &'static str,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Outpost {
    /// A square on the side's 4th–6th rank, defended by an own pawn, that no
    /// enemy pawn can ever attack (none on the neighbouring files ahead of it).
    pub square: String,
    pub defended_by: Vec<String>,
    /// An own knight or bishop standing on it.
    pub occupied_by: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PassivePiece {
    /// A knight or bishop away from its starting square.
    pub piece: String,
    /// Squares it can move to that are neither own-occupied nor attacked by
    /// an enemy pawn; passive = 2 or fewer.
    pub safe_squares: u32,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct BackwardPawn {
    /// No own pawn on a neighbouring file is level with it or behind it (so
    /// none can defend it), and an enemy pawn controls the square in front.
    pub square: String,
    /// No enemy pawn ahead on its file: the opponent's rooks can attack it.
    pub on_half_open_file: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Majority {
    /// `"queenside"` (files a–d) or `"kingside"` (e–h).
    pub wing: &'static str,
    pub pawns: u32,
    pub against: u32,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CandidatePasser {
    /// Not passed, no enemy pawn ahead on its file, and at least as many own
    /// pawns on the neighbouring files (helpers) as enemy pawns ahead on them
    /// (sentries): it can become passed by advancing with its neighbours.
    pub square: String,
    pub helpers: u32,
    pub sentries: u32,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Rook {
    pub piece: String,
    /// No pawns on its file.
    pub open_file: bool,
    /// Only enemy pawns on its file.
    pub half_open_file: bool,
    /// On the side's 7th rank with the enemy king on the 8th or enemy pawns on the 7th.
    pub seventh_rank: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SideProfile {
    pub bishops: Vec<Bishop>,
    /// Two bishops on different colours.
    pub bishop_pair: bool,
    pub outposts: Vec<Outpost>,
    pub passive_pieces: Vec<PassivePiece>,
    /// Knights and bishops on their starting squares (only up to move 20).
    pub undeveloped: Vec<String>,
    pub backward_pawns: Vec<BackwardPawn>,
    /// Groups of pawns on adjacent files.
    pub pawn_islands: u32,
    pub majorities: Vec<Majority>,
    pub candidate_passers: Vec<CandidatePasser>,
    pub rooks: Vec<Rook>,
    /// Files with two own rooks and nothing between them.
    pub doubled_rooks: Vec<char>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Profile {
    pub white: SideProfile,
    pub black: SideProfile,
    /// Each side has exactly one bishop, on different colours.
    pub opposite_coloured_bishops: bool,
    /// The above as plain sentences naming sides and squares.
    pub facts: Vec<String>,
}

fn side_word(c: Color) -> &'static str {
    match c {
        Color::White => "White",
        Color::Black => "Black",
    }
}

fn is_light(sq: Square) -> bool {
    (sq.file() as usize + sq.rank() as usize) % 2 == 1
}

/// Rank from `c`'s side, 0 = its back rank.
fn rel_rank(sq: Square, c: Color) -> usize {
    match c {
        Color::White => sq.rank() as usize,
        Color::Black => 7 - sq.rank() as usize,
    }
}

/// The square in front of `sq` for `c`, if any.
fn in_front(sq: Square, c: Color) -> Option<Square> {
    let r = sq.rank() as i32 + if c == Color::White { 1 } else { -1 };
    (0..8)
        .contains(&r)
        .then(|| Square::new(sq.file(), Rank::index(r as usize)))
}

fn pawn_attacks_of(board: &Board, c: Color) -> BitBoard {
    board
        .colored_pieces(c, Piece::Pawn)
        .iter()
        .fold(BitBoard::EMPTY, |acc, p| acc | get_pawn_attacks(p, c))
}

fn bishops(board: &Board, c: Color) -> Vec<Bishop> {
    let own = board.colors(c);
    let ours = board.colored_pieces(c, Piece::Pawn);
    let theirs = board.colored_pieces(!c, Piece::Pawn);
    board
        .colored_pieces(c, Piece::Bishop)
        .iter()
        .map(|sq| {
            let light = is_light(sq);
            let on_colour: Vec<Square> = ours.iter().filter(|p| is_light(*p) == light).collect();
            let fixed: Vec<Square> = on_colour
                .iter()
                .copied()
                .filter(|p| in_front(*p, c).is_some_and(|f| theirs.has(f)))
                .collect();
            let fixed_off_colour = ours
                .iter()
                .filter(|p| is_light(*p) != light)
                .filter(|p| in_front(*p, c).is_some_and(|f| theirs.has(f)))
                .count();
            let verdict = if fixed.len() >= 2 {
                "bad"
            } else if fixed.is_empty() && fixed_off_colour >= 2 {
                "good"
            } else {
                "ordinary"
            };
            Bishop {
                piece: describe(board, sq),
                squares: if light { "light" } else { "dark" },
                own_pawns_on_its_colour: on_colour.iter().map(|s| s.to_string()).collect(),
                fixed: fixed.iter().map(|s| s.to_string()).collect(),
                mobility: (get_bishop_moves(sq, board.occupied()) & !own).len(),
                verdict,
            }
        })
        .collect()
}

fn outposts(board: &Board, c: Color) -> Vec<Outpost> {
    let ours = board.colored_pieces(c, Piece::Pawn);
    let theirs = board.colored_pieces(!c, Piece::Pawn);
    let pawns = ours | theirs;
    let minors = board.colored_pieces(c, Piece::Knight) | board.colored_pieces(c, Piece::Bishop);
    let mut out = Vec::new();
    for sq in Square::ALL {
        if !(3..=5).contains(&rel_rank(sq, c)) || pawns.has(sq) {
            continue;
        }
        let defenders = get_pawn_attacks(sq, !c) & ours;
        if defenders.is_empty() {
            continue;
        }
        if !(theirs & adjacent_files(sq.file()) & ranks_ahead(sq, c)).is_empty() {
            continue;
        }
        out.push(Outpost {
            square: sq.to_string(),
            defended_by: defenders.iter().map(|s| s.to_string()).collect(),
            occupied_by: minors.has(sq).then(|| describe(board, sq)),
        });
    }
    out
}

pub(crate) fn home_squares(c: Color, piece: Piece) -> BitBoard {
    let rank = if c == Color::White {
        Rank::First
    } else {
        Rank::Eighth
    };
    let files: &[File] = match piece {
        Piece::Knight => &[File::B, File::G],
        Piece::Bishop => &[File::C, File::F],
        _ => &[],
    };
    files.iter().fold(BitBoard::EMPTY, |acc, f| {
        acc | Square::new(*f, rank).bitboard()
    })
}

/// A minor piece is passive with this many safe squares or fewer.
pub(crate) const PASSIVE_SQUARES: u32 = 2;

/// Squares the knight or bishop of `c` on `sq` can move to that are neither
/// own-occupied nor attacked by an enemy pawn.
pub(crate) fn safe_squares(board: &Board, sq: Square, c: Color) -> u32 {
    let blocked = board.colors(c) | pawn_attacks_of(board, !c);
    let moves = match board.piece_on(sq) {
        Some(Piece::Knight) => get_knight_moves(sq),
        _ => get_bishop_moves(sq, board.occupied()),
    };
    (moves & !blocked).len()
}

fn passive_pieces(board: &Board, c: Color) -> Vec<PassivePiece> {
    let mut out = Vec::new();
    for piece in [Piece::Knight, Piece::Bishop] {
        for sq in board.colored_pieces(c, piece) {
            if home_squares(c, piece).has(sq) {
                continue;
            }
            let safe = safe_squares(board, sq, c);
            if safe <= PASSIVE_SQUARES {
                out.push(PassivePiece {
                    piece: describe(board, sq),
                    safe_squares: safe,
                });
            }
        }
    }
    out
}

fn fullmove(board: &Board) -> u32 {
    board
        .to_string()
        .rsplit(' ')
        .next()
        .and_then(|n| n.parse().ok())
        .unwrap_or(1)
}

fn undeveloped(board: &Board, c: Color) -> Vec<String> {
    if fullmove(board) > 20 {
        return vec![];
    }
    [Piece::Knight, Piece::Bishop]
        .into_iter()
        .flat_map(|p| board.colored_pieces(c, p) & home_squares(c, p))
        .map(|sq| describe(board, sq))
        .collect()
}

fn backward_pawns(board: &Board, c: Color) -> Vec<BackwardPawn> {
    let ours = board.colored_pieces(c, Piece::Pawn);
    let theirs = board.colored_pieces(!c, Piece::Pawn);
    let mut out = Vec::new();
    for sq in ours {
        let neighbours = ours & adjacent_files(sq.file());
        if neighbours.is_empty() || !(neighbours & !ranks_ahead(sq, c)).is_empty() {
            continue;
        }
        let Some(stop) = in_front(sq, c) else {
            continue;
        };
        if (get_pawn_attacks(stop, c) & theirs).is_empty() {
            continue;
        }
        out.push(BackwardPawn {
            square: sq.to_string(),
            on_half_open_file: (theirs & sq.file().bitboard() & ranks_ahead(sq, c)).is_empty(),
        });
    }
    out
}

fn pawn_islands(pawns: BitBoard) -> u32 {
    let mut islands = 0;
    let mut prev = false;
    for f in File::ALL {
        let here = !(pawns & f.bitboard()).is_empty();
        if here && !prev {
            islands += 1;
        }
        prev = here;
    }
    islands
}

fn majorities(board: &Board, c: Color) -> Vec<Majority> {
    let ours = board.colored_pieces(c, Piece::Pawn);
    let theirs = board.colored_pieces(!c, Piece::Pawn);
    let wing = |files: &[File]| files.iter().fold(BitBoard::EMPTY, |a, f| a | f.bitboard());
    [
        ("queenside", wing(&[File::A, File::B, File::C, File::D])),
        ("kingside", wing(&[File::E, File::F, File::G, File::H])),
    ]
    .into_iter()
    .filter_map(|(name, bb)| {
        let (p, a) = ((ours & bb).len(), (theirs & bb).len());
        (p > a).then_some(Majority {
            wing: name,
            pawns: p,
            against: a,
        })
    })
    .collect()
}

fn candidate_passers(board: &Board, c: Color) -> Vec<CandidatePasser> {
    let ours = board.colored_pieces(c, Piece::Pawn);
    let theirs = board.colored_pieces(!c, Piece::Pawn);
    let mut out = Vec::new();
    for sq in ours {
        let ahead = ranks_ahead(sq, c);
        if !(theirs & sq.file().bitboard() & ahead).is_empty() {
            continue;
        }
        let adj = adjacent_files(sq.file());
        let sentries = (theirs & adj & ahead).len();
        let helpers = (ours & adj).len();
        if sentries > 0 && helpers >= sentries {
            out.push(CandidatePasser {
                square: sq.to_string(),
                helpers,
                sentries,
            });
        }
    }
    out
}

fn rooks(board: &Board, c: Color) -> (Vec<Rook>, Vec<char>) {
    let ours = board.colored_pieces(c, Piece::Pawn);
    let theirs = board.colored_pieces(!c, Piece::Pawn);
    let rooks = board.colored_pieces(c, Piece::Rook);
    let list = rooks
        .iter()
        .map(|sq| {
            let file = sq.file().bitboard();
            let seventh = rel_rank(sq, c) == 6
                && (rel_rank(board.king(!c), c) == 7 || theirs.iter().any(|p| rel_rank(p, c) == 6));
            Rook {
                piece: describe(board, sq),
                open_file: ((ours | theirs) & file).is_empty(),
                half_open_file: (ours & file).is_empty() && !(theirs & file).is_empty(),
                seventh_rank: seventh,
            }
        })
        .collect();
    let mut doubled = Vec::new();
    for a in rooks {
        for b in rooks {
            if a < b
                && a.file() == b.file()
                && (get_between_rays(a, b) & board.occupied()).is_empty()
            {
                doubled.push(file_char(a.file()));
            }
        }
    }
    (list, doubled)
}

fn side_profile(board: &Board, c: Color) -> SideProfile {
    let bishops = bishops(board, c);
    let (rooks, doubled_rooks) = rooks(board, c);
    SideProfile {
        bishop_pair: bishops.iter().any(|b| b.squares == "light")
            && bishops.iter().any(|b| b.squares == "dark"),
        bishops,
        outposts: outposts(board, c),
        passive_pieces: passive_pieces(board, c),
        undeveloped: undeveloped(board, c),
        backward_pawns: backward_pawns(board, c),
        pawn_islands: pawn_islands(board.colored_pieces(c, Piece::Pawn)),
        majorities: majorities(board, c),
        candidate_passers: candidate_passers(board, c),
        rooks,
        doubled_rooks,
    }
}

fn pawns_word(n: usize) -> &'static str {
    if n == 1 {
        "pawn"
    } else {
        "pawns"
    }
}

fn list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [a] => a.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

fn side_facts(p: &SideProfile, c: Color, out: &mut Vec<String>) {
    let me = side_word(c);
    let col = color_name(c);
    let them = side_word(!c);
    let name = |piece: &str| spoken(piece, col);
    for b in &p.bishops {
        let n = b.own_pawns_on_its_colour.len();
        let colour = format!("{n} {me} {} on {} squares", pawns_word(n), b.squares);
        match b.verdict {
            "bad" => out.push(format!(
                "The {} is a bad bishop: {colour}, {} of them fixed ({}); it has {} squares to move to.",
                name(&b.piece),
                b.fixed.len(),
                b.fixed.join(", "),
                b.mobility
            )),
            "good" => out.push(format!(
                "The {} is a good bishop: none of the {me} pawns on {} squares are fixed, while the fixed ones stand on the other colour; it has {} squares to move to.",
                name(&b.piece),
                b.squares,
                b.mobility
            )),
            _ => {}
        }
    }
    for o in &p.outposts {
        let defended = list(
            &o.defended_by
                .iter()
                .map(|s| format!("pawn {s}"))
                .collect::<Vec<_>>(),
        );
        let on = match &o.occupied_by {
            Some(x) => format!("; the {} stands on it", name(x)),
            None => String::new(),
        };
        out.push(format!(
            "{} is an outpost for {me}: defended by {defended}, and no {them} pawn can attack it{on}.",
            o.square
        ));
    }
    for x in &p.passive_pieces {
        out.push(format!(
            "The {} is passive: {} safe {} to move to (not attacked by {them} pawns).",
            name(&x.piece),
            x.safe_squares,
            if x.safe_squares == 1 {
                "square"
            } else {
                "squares"
            }
        ));
    }
    for w in &p.backward_pawns {
        out.push(format!(
            "The {me} pawn {} is backward: no {me} pawn can defend it and a {them} pawn controls the square in front{}.",
            w.square,
            if w.on_half_open_file {
                "; it stands on a half-open file, open to attack by rooks"
            } else {
                ""
            }
        ));
    }
    for m in &p.majorities {
        out.push(format!(
            "{me} has a {} pawn majority ({} against {}).",
            m.wing, m.pawns, m.against
        ));
    }
    for cp in &p.candidate_passers {
        out.push(format!(
            "The {me} pawn {} is a candidate passed pawn: no {them} pawn in front of it, {} {me} {} on the neighbouring files against {} {them} {} ahead of it there.",
            cp.square,
            cp.helpers,
            pawns_word(cp.helpers as usize),
            cp.sentries,
            pawns_word(cp.sentries as usize)
        ));
    }
    for r in &p.rooks {
        let file = r.piece.chars().nth(1).unwrap_or('?');
        if r.open_file {
            out.push(format!(
                "The {} is on the open {file}-file.",
                name(&r.piece)
            ));
        } else if r.half_open_file {
            out.push(format!(
                "The {} is on the half-open {file}-file.",
                name(&r.piece)
            ));
        }
        if r.seventh_rank {
            out.push(format!("The {} is on the 7th rank.", name(&r.piece)));
        }
    }
    for f in &p.doubled_rooks {
        out.push(format!("{me}'s rooks are doubled on the {f}-file."));
    }
}

pub fn profile(board: &Board) -> Profile {
    let white = side_profile(board, Color::White);
    let black = side_profile(board, Color::Black);
    let opposite_coloured_bishops = white.bishops.len() == 1
        && black.bishops.len() == 1
        && white.bishops[0].squares != black.bishops[0].squares;
    let mut facts = Vec::new();
    side_facts(&white, Color::White, &mut facts);
    side_facts(&black, Color::Black, &mut facts);
    for (me, mine, theirs) in [("White", &white, &black), ("Black", &black, &white)] {
        if mine.bishop_pair && !theirs.bishop_pair {
            facts.push(format!("{me} has the bishop pair."));
        }
        if mine.undeveloped.len() > theirs.undeveloped.len() {
            facts.push(format!(
                "{me} is behind in development: {} still on {} starting {} ({}), against {}.",
                mine.undeveloped.len(),
                if mine.undeveloped.len() == 1 {
                    "its"
                } else {
                    "their"
                },
                if mine.undeveloped.len() == 1 {
                    "square"
                } else {
                    "squares"
                },
                list(&mine.undeveloped),
                theirs.undeveloped.len()
            ));
        }
    }
    if white.pawn_islands != black.pawn_islands {
        facts.push(format!(
            "Pawn islands: White {}, Black {} (fewer is healthier).",
            white.pawn_islands, black.pawn_islands
        ));
    }
    if opposite_coloured_bishops {
        facts.push(format!(
            "Opposite-coloured bishops: White's moves on {} squares, Black's on {}.",
            white.bishops[0].squares, black.bishops[0].squares
        ));
    }
    Profile {
        white,
        black,
        opposite_coloured_bishops,
        facts,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(fen: &str) -> Profile {
        profile(&fen.parse().unwrap())
    }

    #[test]
    fn french_advance_bishops_behind_their_own_chains() {
        let x = p("rnbqkbnr/pp3ppp/4p3/2ppP3/3P4/8/PPP2PPP/RNBQKBNR w KQkq - 0 4");
        let c8 = &x.black.bishops.iter().find(|b| b.piece == "Bc8").unwrap();
        assert_eq!(c8.squares, "light");
        assert_eq!(c8.verdict, "bad");
        assert_eq!(c8.fixed, ["d5", "e6"]);
        let c1 = &x.white.bishops.iter().find(|b| b.piece == "Bc1").unwrap();
        assert_eq!(c1.verdict, "bad");
        assert_eq!(c1.fixed, ["d4", "e5"]);
        // Black's fixed pawns d5/e6 are light: the dark-squared bishop is good.
        let f8 = &x.black.bishops.iter().find(|b| b.piece == "Bf8").unwrap();
        assert_eq!(f8.verdict, "good");
        // White's fixed pawns d4/e5 are dark: the light-squared bishop is good.
        let f1 = &x.white.bishops.iter().find(|b| b.piece == "Bf1").unwrap();
        assert_eq!(f1.verdict, "good");
        assert!(x
            .facts
            .iter()
            .any(|f| f.starts_with("The Black bishop c8 is a bad bishop: 5 Black pawns on light squares, 2 of them fixed (d5, e6)")));
        assert!(x.white.bishop_pair && x.black.bishop_pair);
        assert!(!x.facts.iter().any(|f| f.contains("bishop pair")));
        assert_eq!(x.white.undeveloped, ["Nb1", "Ng1", "Bc1", "Bf1"]);
        assert!(!x.facts.iter().any(|f| f.contains("development")));
        // Opera game, before 12...Rd8: only Bf8 is still at home.
        let y = p("r3kb1r/p2nqppp/5n2/1B2p1B1/4P3/1Q6/PPP2PPP/2KR3R b kq - 2 12");
        assert!(y.facts.contains(
            &"Black is behind in development: 1 still on its starting square (Bf8), against 0."
                .to_string()
        ));
        assert!(y.facts.contains(&"White has the bishop pair.".to_string()));
    }

    #[test]
    fn d5_outpost_and_backward_d6() {
        // Sveshnikov-like structure: White knight on d5, Black pawns d6/e5.
        let x = p("4k3/8/3p4/3Np3/4P3/8/8/4K3 w - - 0 1");
        let d5 = x.white.outposts.iter().find(|o| o.square == "d5").unwrap();
        assert_eq!(d5.defended_by, ["e4"]);
        assert_eq!(d5.occupied_by.as_deref(), Some("Nd5"));
        assert_eq!(
            x.black.backward_pawns,
            [BackwardPawn {
                square: "d6".into(),
                on_half_open_file: true
            }]
        );
        assert!(x.white.backward_pawns.is_empty());
        assert!(x.facts.contains(
            &"d5 is an outpost for White: defended by pawn e4, and no Black pawn can attack it; the White knight d5 stands on it."
                .to_string()
        ));
        // With a Black c-pawn behind, d5 can be attacked by ...c6: no outpost.
        let y = p("4k3/2p5/3p4/3Np3/4P3/8/8/4K3 w - - 0 1");
        assert!(!y.white.outposts.iter().any(|o| o.square == "d5"));
    }

    #[test]
    fn queenside_majority_and_candidate() {
        let x = p("4k3/pp6/8/8/8/8/PPP5/4K3 w - - 0 1");
        assert_eq!(
            x.white.majorities,
            [Majority {
                wing: "queenside",
                pawns: 3,
                against: 2
            }]
        );
        let cands: Vec<_> = x
            .white
            .candidate_passers
            .iter()
            .map(|c| c.square.as_str())
            .collect();
        assert_eq!(cands, ["c2"]);
        assert!(x.black.majorities.is_empty());
        assert!(x.black.candidate_passers.is_empty());
    }

    #[test]
    fn passive_knight_on_the_rim() {
        // Na6: b8, c7, c5, b4; the b5 pawn covers a4 and c4 only, so 4 safe squares.
        let x = p("4k3/8/N7/1p6/8/8/8/4K3 w - - 0 1");
        assert!(x.white.passive_pieces.is_empty());
        // Nh1 with own pawns on f2 and g3: only g3/f2 squares, both own: 0 safe.
        let y = p("4k3/8/8/8/8/6P1/5P2/4K2N w - - 0 1");
        assert_eq!(
            y.white.passive_pieces,
            [PassivePiece {
                piece: "Nh1".into(),
                safe_squares: 0
            }]
        );
    }

    #[test]
    fn rooks_open_file_seventh_and_doubled() {
        let x = p("3r2k1/1R3ppp/8/8/8/8/5PPP/3R2K1 w - - 0 1");
        let d1 = x.white.rooks.iter().find(|r| r.piece == "Rd1").unwrap();
        assert!(d1.open_file);
        let b7 = x.white.rooks.iter().find(|r| r.piece == "Rb7").unwrap();
        assert!(b7.seventh_rank && b7.open_file);
        assert!(x.black.rooks[0].open_file);
        assert!(x.white.doubled_rooks.is_empty());
        let y = p("6k1/5ppp/8/8/8/3R4/5PPP/3R2K1 w - - 0 1");
        assert_eq!(y.white.doubled_rooks, ['d']);
        assert!(y
            .facts
            .contains(&"White's rooks are doubled on the d-file.".to_string()));
    }

    #[test]
    fn islands_and_opposite_bishops() {
        // White a2, c2, e2, g2: 4 islands; Black a7, b7: 1.
        let x = p("4k3/pp3b2/8/8/8/3B4/P1P1P1P1/4K3 w - - 0 1");
        assert_eq!(x.white.pawn_islands, 4);
        assert_eq!(x.black.pawn_islands, 1);
        // d3 is light, f7 is light: same colour.
        assert!(!x.opposite_coloured_bishops);
        let y = p("4k3/pp2b3/8/8/8/3B4/P1P1P1P1/4K3 w - - 0 1");
        assert!(y.opposite_coloured_bishops);
    }
}
