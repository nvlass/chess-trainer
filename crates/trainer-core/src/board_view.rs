//! Plain-text board rendering for terminals and LLM prompts.

use cozy_chess::{Board, Color, File, Piece, Rank, Square};

fn glyph(p: Piece, c: Color, unicode: bool) -> char {
    if unicode {
        let (w, b) = match p {
            Piece::King => ('♔', '♚'),
            Piece::Queen => ('♕', '♛'),
            Piece::Rook => ('♖', '♜'),
            Piece::Bishop => ('♗', '♝'),
            Piece::Knight => ('♘', '♞'),
            Piece::Pawn => ('♙', '♟'),
        };
        if c == Color::White {
            w
        } else {
            b
        }
    } else {
        let ch = crate::features::piece_letter(p);
        if c == Color::White {
            ch
        } else {
            ch.to_ascii_lowercase()
        }
    }
}

/// Render the board with rank/file labels. `flip` shows it from Black's side.
pub fn render(board: &Board, flip: bool, unicode: bool) -> String {
    let mut ranks: Vec<Rank> = Rank::ALL.iter().rev().copied().collect();
    let mut files: Vec<File> = File::ALL.to_vec();
    if flip {
        ranks.reverse();
        files.reverse();
    }
    let mut out = String::new();
    for r in &ranks {
        out.push_str(&format!("{} ", *r as usize + 1));
        for f in &files {
            let sq = Square::new(*f, *r);
            let ch = match (board.piece_on(sq), board.color_on(sq)) {
                (Some(p), Some(c)) => glyph(p, c, unicode),
                _ => '·',
            };
            out.push(' ');
            out.push(ch);
        }
        out.push('\n');
    }
    out.push_str("  ");
    for f in &files {
        out.push(' ');
        out.push((b'a' + *f as u8) as char);
    }
    out.push('\n');
    out
}
