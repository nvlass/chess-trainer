//! A small PGN reader: tag pairs, main line, comments, NAGs.
//!
//! Side variations are parsed for well-formedness and skipped for now; the
//! trainer walks the main line. Comments are attached to the move they follow.

use crate::notation::{self, NotationError};
use cozy_chess::{Board, Move};
use serde::Serialize;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum PgnError {
    #[error("game {game}: bad FEN tag '{fen}'")]
    BadFen { game: usize, fen: String },
    #[error("game {game}, ply {ply}: move '{token}': {source}")]
    BadMove {
        game: usize,
        ply: usize,
        token: String,
        source: NotationError,
    },
    #[error("game {game}: unterminated {what}")]
    Unterminated { game: usize, what: &'static str },
    #[error("no games found")]
    Empty,
}

/// One half-move of the main line.
#[derive(Debug, Clone, Serialize)]
pub struct Ply {
    #[serde(skip)]
    pub mv: Move,
    pub san: String,
    pub uci: String,
    /// Position before the move.
    pub fen_before: String,
    pub comment: Option<String>,
    pub nags: Vec<u16>,
}

#[derive(Debug, Clone)]
pub struct Game {
    pub headers: Vec<(String, String)>,
    pub start: Board,
    pub plies: Vec<Ply>,
    pub result: Option<String>,
    pub initial_comment: Option<String>,
}

impl Game {
    pub fn header(&self, key: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }

    /// Board after `n` plies of the main line (0 = starting position).
    pub fn board_at(&self, n: usize) -> Board {
        let mut b = self.start.clone();
        for p in self.plies.iter().take(n) {
            b.play(p.mv);
        }
        b
    }

    pub fn title(&self) -> String {
        let w = self.header("White").unwrap_or("?");
        let bl = self.header("Black").unwrap_or("?");
        let ev = self.header("Event").unwrap_or("");
        let date = self.header("Date").unwrap_or("");
        format!("{w} – {bl}  {ev} {date}").trim().to_string()
    }
}

#[derive(Debug, PartialEq)]
enum Tok {
    Tag(String, String),
    Comment(String),
    VariationStart,
    VariationEnd,
    Nag(u16),
    Result(String),
    Symbol(String),
}

fn tokenize(text: &str, game_no: usize) -> Result<Vec<Tok>, PgnError> {
    let chars: Vec<char> = text.chars().collect();
    let mut toks = Vec::new();
    let mut i = 0;
    let mut line_start = true;
    while i < chars.len() {
        let c = chars[i];
        if c == '\n' {
            line_start = true;
            i += 1;
            continue;
        }
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        // '%' at the start of a line: escape mechanism, ignore line.
        if line_start && c == '%' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        line_start = false;
        match c {
            '[' => {
                let start = i + 1;
                let mut j = start;
                let mut in_str = false;
                while j < chars.len() {
                    match chars[j] {
                        '\\' if in_str => j += 1,
                        '"' => in_str = !in_str,
                        ']' if !in_str => break,
                        _ => {}
                    }
                    j += 1;
                }
                if j >= chars.len() {
                    return Err(PgnError::Unterminated {
                        game: game_no,
                        what: "tag",
                    });
                }
                let inner: String = chars[start..j].iter().collect();
                if let Some((k, v)) = parse_tag(&inner) {
                    toks.push(Tok::Tag(k, v));
                }
                i = j + 1;
            }
            '{' => {
                let start = i + 1;
                let mut j = start;
                while j < chars.len() && chars[j] != '}' {
                    j += 1;
                }
                if j >= chars.len() {
                    return Err(PgnError::Unterminated {
                        game: game_no,
                        what: "comment",
                    });
                }
                let s: String = chars[start..j].iter().collect();
                toks.push(Tok::Comment(collapse_ws(&s)));
                i = j + 1;
            }
            ';' => {
                let start = i + 1;
                let mut j = start;
                while j < chars.len() && chars[j] != '\n' {
                    j += 1;
                }
                let s: String = chars[start..j].iter().collect();
                toks.push(Tok::Comment(collapse_ws(&s)));
                i = j;
            }
            '(' => {
                toks.push(Tok::VariationStart);
                i += 1;
            }
            ')' => {
                toks.push(Tok::VariationEnd);
                i += 1;
            }
            '$' => {
                let mut j = i + 1;
                while j < chars.len() && chars[j].is_ascii_digit() {
                    j += 1;
                }
                let n: String = chars[i + 1..j].iter().collect();
                if let Ok(v) = n.parse() {
                    toks.push(Tok::Nag(v));
                }
                i = j;
            }
            _ => {
                let start = i;
                let mut j = i;
                while j < chars.len() && !chars[j].is_whitespace() && !"{}()[];$".contains(chars[j])
                {
                    j += 1;
                }
                let s: String = chars[start..j].iter().collect();
                i = j;
                match s.as_str() {
                    "1-0" | "0-1" | "1/2-1/2" | "*" => toks.push(Tok::Result(s)),
                    _ => {
                        let sym = notation::strip_move_number(&s);
                        if !sym.is_empty() {
                            toks.push(Tok::Symbol(sym.to_string()));
                        }
                    }
                }
            }
        }
    }
    Ok(toks)
}

fn parse_tag(inner: &str) -> Option<(String, String)> {
    let inner = inner.trim();
    let (key, rest) = inner.split_once(char::is_whitespace)?;
    let rest = rest.trim();
    let val = rest.strip_prefix('"')?.strip_suffix('"')?;
    Some((
        key.to_string(),
        val.replace("\\\"", "\"").replace("\\\\", "\\"),
    ))
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Suffix glyphs (`!`, `?!`...) as standard NAG numbers.
fn glyph_nag(sym: &str) -> Option<u16> {
    let g: String = sym
        .chars()
        .rev()
        .take_while(|c| *c == '!' || *c == '?')
        .collect();
    let g: String = g.chars().rev().collect();
    match g.as_str() {
        "!" => Some(1),
        "?" => Some(2),
        "!!" => Some(3),
        "??" => Some(4),
        "!?" => Some(5),
        "?!" => Some(6),
        _ => None,
    }
}

/// Parse every game in a PGN text.
pub fn parse_games(text: &str) -> Result<Vec<Game>, PgnError> {
    // Split into games: a game ends with a result token, or when a new tag
    // section starts after moves.
    let toks = tokenize(text, 1)?;
    let mut games = Vec::new();
    let mut current: Vec<Tok> = Vec::new();
    let mut seen_moves = false;
    for t in toks {
        match &t {
            Tok::Tag(..) if seen_moves => {
                games.push(build_game(std::mem::take(&mut current), games.len() + 1)?);
                seen_moves = false;
                current.push(t);
            }
            Tok::Result(_) => {
                current.push(t);
                games.push(build_game(std::mem::take(&mut current), games.len() + 1)?);
                seen_moves = false;
            }
            Tok::Symbol(_) => {
                seen_moves = true;
                current.push(t);
            }
            _ => current.push(t),
        }
    }
    if current
        .iter()
        .any(|t| matches!(t, Tok::Symbol(_) | Tok::Tag(..)))
    {
        games.push(build_game(current, games.len() + 1)?);
    }
    if games.is_empty() {
        return Err(PgnError::Empty);
    }
    Ok(games)
}

/// Parse the first game in a PGN text.
pub fn parse_game(text: &str) -> Result<Game, PgnError> {
    parse_games(text)?.into_iter().next().ok_or(PgnError::Empty)
}

fn build_game(toks: Vec<Tok>, game_no: usize) -> Result<Game, PgnError> {
    let mut headers = Vec::new();
    let mut plies: Vec<Ply> = Vec::new();
    let mut result = None;
    let mut initial_comment = None;
    let mut depth = 0usize;

    for t in &toks {
        if let Tok::Tag(k, v) = t {
            headers.push((k.clone(), v.clone()));
        }
    }
    let start = match headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("FEN")) {
        Some((_, fen)) => fen.parse::<Board>().map_err(|_| PgnError::BadFen {
            game: game_no,
            fen: fen.clone(),
        })?,
        None => Board::default(),
    };
    let mut board = start.clone();

    for t in toks {
        match t {
            Tok::Tag(..) => {}
            Tok::VariationStart => depth += 1,
            Tok::VariationEnd => depth = depth.saturating_sub(1),
            _ if depth > 0 => {} // inside a side variation: skipped for now
            Tok::Comment(c) => match plies.last_mut() {
                Some(p) => {
                    p.comment = Some(match p.comment.take() {
                        Some(prev) => format!("{prev} {c}"),
                        None => c,
                    })
                }
                None => initial_comment = Some(c),
            },
            Tok::Nag(n) => {
                if let Some(p) = plies.last_mut() {
                    p.nags.push(n);
                }
            }
            Tok::Result(r) => result = Some(r),
            Tok::Symbol(s) => {
                let mv = notation::parse_move(&board, &s).map_err(|source| PgnError::BadMove {
                    game: game_no,
                    ply: plies.len() + 1,
                    token: s.clone(),
                    source,
                })?;
                let mut nags = Vec::new();
                if let Some(n) = glyph_nag(&s) {
                    nags.push(n);
                }
                plies.push(Ply {
                    mv,
                    san: notation::san(&board, mv),
                    uci: notation::uci(&board, mv),
                    fen_before: board.to_string(),
                    comment: None,
                    nags,
                });
                board.play(mv);
            }
        }
    }
    if depth > 0 {
        return Err(PgnError::Unterminated {
            game: game_no,
            what: "variation",
        });
    }
    Ok(Game {
        headers,
        start,
        plies,
        result,
        initial_comment,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPERA: &str = r#"[Event "Paris"]
[Site "Paris FRA"]
[Date "1858.??.??"]
[White "Paul Morphy"]
[Black "Duke Karl / Count Isouard"]
[Result "1-0"]

1. e4 e5 2. Nf3 d6 3. d4 Bg4 {This is a weak move already.} 4. dxe5 Bxf3
5. Qxf3 dxe5 6. Bc4 Nf6 7. Qb3 Qe7 8. Nc3 c6 9. Bg5 b5 10. Nxb5! cxb5
11. Bxb5+ Nbd7 12. O-O-O Rd8 13. Rxd7 Rxd7 14. Rd1 Qe6 15. Bxd7+ Nxd7
16. Qb8+ Nxb8 17. Rd8# 1-0
"#;

    #[test]
    fn parses_opera_game() {
        let g = parse_game(OPERA).unwrap();
        assert_eq!(g.header("White"), Some("Paul Morphy"));
        assert_eq!(g.plies.len(), 33);
        assert_eq!(g.plies[32].san, "Rd8#");
        assert_eq!(
            g.plies[5].comment.as_deref(),
            Some("This is a weak move already.")
        );
        assert_eq!(g.plies[18].san, "Nxb5");
        assert_eq!(g.plies[18].nags, vec![1]);
        assert_eq!(g.plies[22].uci, "e1c1");
        assert_eq!(g.result.as_deref(), Some("1-0"));
    }

    #[test]
    fn skips_variations_and_handles_nags() {
        let pgn = "1. e4 (1. d4 d5 (1... Nf6 2. c4) 2. c4) 1... c5 $1 {Sicilian} 2. Nf3 *";
        let g = parse_game(pgn).unwrap();
        let sans: Vec<_> = g.plies.iter().map(|p| p.san.as_str()).collect();
        assert_eq!(sans, ["e4", "c5", "Nf3"]);
        assert_eq!(g.plies[1].nags, vec![1]);
        assert_eq!(g.plies[1].comment.as_deref(), Some("Sicilian"));
    }

    #[test]
    fn multiple_games_and_fen_start() {
        let pgn = r#"[White "A"]
1. e4 e5 1-0

[White "B"]
[SetUp "1"]
[FEN "4k3/8/8/8/8/8/4P3/4K3 w - - 0 1"]
1. e4 Kd7 *
"#;
        let gs = parse_games(pgn).unwrap();
        assert_eq!(gs.len(), 2);
        assert_eq!(gs[1].header("White"), Some("B"));
        assert_eq!(gs[1].plies.len(), 2);
        assert_eq!(
            gs[1].board_at(2).to_string(),
            "8/3k4/8/8/4P3/8/8/4K3 w - - 1 2"
        );
    }

    #[test]
    fn reports_bad_moves() {
        let err = parse_game("1. e4 e5 2. Ke3 *").unwrap_err();
        assert!(matches!(err, PgnError::BadMove { ply: 3, .. }), "{err}");
    }
}
