//! A small PGN reader and writer: tag pairs, moves, comments, NAGs and
//! variations (a tree: each move keeps the alternatives to it).
//!
//! Comments are attached to the move they follow; a comment before the first
//! move of a variation is that move's `pre_comment` (before the first move
//! of the game: `Game::initial_comment`). `[%eval …]`-style commands stay in
//! the comment text.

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

/// One half-move, with the alternatives to it.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Ply {
    #[serde(skip)]
    pub mv: Move,
    pub san: String,
    pub uci: String,
    /// Position before the move.
    pub fen_before: String,
    /// Comment written before the move (first move of a variation).
    pub pre_comment: Option<String>,
    pub comment: Option<String>,
    pub nags: Vec<u16>,
    /// Lines played instead of this move, from the same position.
    pub variations: Vec<Vec<Ply>>,
}

impl Ply {
    /// `mv` played from `board`; no comments, NAGs or variations yet.
    pub fn new(board: &Board, mv: Move) -> Self {
        Ply {
            mv,
            san: notation::san(board, mv),
            uci: notation::uci(board, mv),
            fen_before: board.to_string(),
            pre_comment: None,
            comment: None,
            nags: Vec::new(),
            variations: Vec::new(),
        }
    }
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
    let headers: Vec<(String, String)> = toks
        .iter()
        .filter_map(|t| match t {
            Tok::Tag(k, v) => Some((k.clone(), v.clone())),
            _ => None,
        })
        .collect();
    let start = match headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("FEN")) {
        Some((_, fen)) => fen.parse::<Board>().map_err(|_| PgnError::BadFen {
            game: game_no,
            fen: fen.clone(),
        })?,
        None => Board::default(),
    };
    let mut p = LineParser {
        toks: &toks,
        i: 0,
        game_no,
        result: None,
    };
    // At the top level a stray ')' is ignored, so the line never "closes".
    let (mut plies, _, pending) = p.line(start.clone(), 0)?;
    // A comment before the first move belongs to the game.
    let mut initial_comment = pending;
    if let Some(first) = plies.first_mut() {
        if let Some(pc) = first.pre_comment.take() {
            initial_comment = Some(join_comment(initial_comment, pc));
        }
    }
    Ok(Game {
        headers,
        start,
        plies,
        result: p.result,
        initial_comment,
    })
}

fn join_comment(prev: Option<String>, c: String) -> String {
    match prev {
        Some(p) => format!("{p} {c}"),
        None => c,
    }
}

struct LineParser<'a> {
    toks: &'a [Tok],
    i: usize,
    game_no: usize,
    result: Option<String>,
}

impl LineParser<'_> {
    /// Moves from `board` until the line's ')' (true) or the end (false); also
    /// returns a trailing comment that had no move to attach to.
    fn line(
        &mut self,
        mut board: Board,
        depth: usize,
    ) -> Result<(Vec<Ply>, bool, Option<String>), PgnError> {
        let mut line: Vec<Ply> = Vec::new();
        // Board before the last move of `line`, where its variations start.
        let mut before_last: Option<Board> = None;
        let mut pending: Option<String> = None;
        while self.i < self.toks.len() {
            let t = &self.toks[self.i];
            self.i += 1;
            match t {
                Tok::Tag(..) => {}
                Tok::VariationEnd if depth > 0 => return Ok((line, true, pending)),
                Tok::VariationEnd => {}
                Tok::VariationStart => {
                    let from = before_last.clone().unwrap_or_else(|| board.clone());
                    let (var, closed, _) = self.line(from, depth + 1)?;
                    if !closed {
                        return Err(PgnError::Unterminated {
                            game: self.game_no,
                            what: "variation",
                        });
                    }
                    match line.last_mut() {
                        Some(last) if !var.is_empty() => last.variations.push(var),
                        _ => {} // a variation before any move: nothing to hang it on
                    }
                }
                Tok::Comment(c) => match line.last_mut() {
                    Some(p) => p.comment = Some(join_comment(p.comment.take(), c.clone())),
                    None => pending = Some(join_comment(pending.take(), c.clone())),
                },
                Tok::Nag(n) => {
                    if let Some(p) = line.last_mut() {
                        p.nags.push(*n);
                    }
                }
                Tok::Result(r) => {
                    if depth == 0 {
                        self.result = Some(r.clone());
                    }
                }
                Tok::Symbol(s) => {
                    let mv =
                        notation::parse_move(&board, s).map_err(|source| PgnError::BadMove {
                            game: self.game_no,
                            ply: line.len() + 1,
                            token: s.clone(),
                            source,
                        })?;
                    let mut ply = Ply::new(&board, mv);
                    if let Some(n) = glyph_nag(s) {
                        ply.nags.push(n);
                    }
                    ply.pre_comment = pending.take();
                    line.push(ply);
                    before_last = Some(board.clone());
                    board.play(mv);
                }
            }
        }
        Ok((line, false, pending))
    }
}

/// The Seven Tag Roster, in its required order.
const STR_TAGS: [&str; 7] = ["Event", "Site", "Date", "Round", "White", "Black", "Result"];

/// The game as PGN text: tags (Seven Tag Roster first), then moves with
/// comments, NAGs and variations, wrapped at 80 columns.
pub fn write_game(g: &Game) -> String {
    let result = g.result.clone().unwrap_or_else(|| "*".into());
    let mut out = String::new();
    for k in STR_TAGS {
        let v = if k == "Result" {
            result.clone()
        } else {
            g.header(k).map(str::to_string).unwrap_or_else(|| {
                if k == "Date" {
                    "????.??.??".into()
                } else {
                    "?".into()
                }
            })
        };
        out.push_str(&tag_line(k, &v));
    }
    let custom_start = g.start != Board::default();
    for (k, v) in &g.headers {
        let skip = STR_TAGS.iter().any(|s| s.eq_ignore_ascii_case(k))
            || (custom_start && (k.eq_ignore_ascii_case("FEN") || k.eq_ignore_ascii_case("SetUp")));
        if !skip {
            out.push_str(&tag_line(k, v));
        }
    }
    if custom_start {
        out.push_str(&tag_line("SetUp", "1"));
        out.push_str(&tag_line("FEN", &g.start.to_string()));
    }
    out.push('\n');
    let mut toks: Vec<String> = Vec::new();
    if let Some(c) = &g.initial_comment {
        toks.push(comment_token(c));
    }
    write_line(&mut toks, &g.plies, g.start.clone());
    toks.push(result);
    out.push_str(&wrap(&toks, 80));
    out.push('\n');
    out
}

fn tag_line(k: &str, v: &str) -> String {
    format!(
        "[{k} \"{}\"]\n",
        v.replace('\\', "\\\\").replace('"', "\\\"")
    )
}

/// `}` cannot appear inside a PGN comment.
fn comment_token(c: &str) -> String {
    format!("{{{}}}", collapse_ws(&c.replace('}', ")")))
}

fn write_line(toks: &mut Vec<String>, line: &[Ply], mut board: Board) {
    let mut need_number = true;
    for p in line {
        if let Some(c) = &p.pre_comment {
            toks.push(comment_token(c));
            need_number = true;
        }
        let n = board.fullmove_number();
        if board.side_to_move() == cozy_chess::Color::White {
            toks.push(format!("{n}."));
        } else if need_number {
            toks.push(format!("{n}..."));
        }
        toks.push(p.san.clone());
        need_number = false;
        for nag in &p.nags {
            toks.push(format!("${nag}"));
        }
        if let Some(c) = &p.comment {
            toks.push(comment_token(c));
            need_number = true;
        }
        for v in &p.variations {
            toks.push("(".into());
            write_line(toks, v, board.clone());
            toks.push(")".into());
            need_number = true;
        }
        board.play(p.mv);
    }
}

/// Joins tokens with spaces ("(" and ")" hug their contents) and breaks
/// lines at `width`; long comments are broken between words.
fn wrap(toks: &[String], width: usize) -> String {
    let mut words: Vec<String> = Vec::new();
    let mut glue_next = false;
    for t in toks {
        let glue = glue_next || t == ")";
        glue_next = t == "(";
        let parts: Vec<&str> = t.split(' ').collect();
        for (k, w) in parts.iter().enumerate() {
            if k == 0 && glue {
                if let Some(last) = words.last_mut() {
                    last.push_str(w);
                    continue;
                }
            }
            words.push((*w).to_string());
        }
    }
    let mut out = String::new();
    let mut col = 0;
    for w in words {
        // Columns are characters: Greek letters are two bytes each.
        let len = w.chars().count();
        if col > 0 && col + 1 + len > width {
            out.push('\n');
            col = 0;
        } else if col > 0 {
            out.push(' ');
            col += 1;
        }
        out.push_str(&w);
        col += len;
    }
    out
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
    fn keeps_variations_as_a_tree() {
        let pgn =
            "1. e4 ({Also good:} 1. d4 d5 (1... Nf6 2. c4) 2. c4) 1... c5 $1 {Sicilian} 2. Nf3 *";
        let g = parse_game(pgn).unwrap();
        let sans: Vec<_> = g.plies.iter().map(|p| p.san.as_str()).collect();
        assert_eq!(sans, ["e4", "c5", "Nf3"]);
        assert_eq!(g.plies[1].nags, vec![1]);
        assert_eq!(g.plies[1].comment.as_deref(), Some("Sicilian"));
        // 1. d4 is an alternative to 1. e4, from the starting position.
        let v = &g.plies[0].variations[0];
        assert_eq!(v[0].san, "d4");
        assert_eq!(v[0].pre_comment.as_deref(), Some("Also good:"));
        assert_eq!(v[0].fen_before, g.plies[0].fen_before);
        // 1... Nf6 is an alternative to 1... d5 inside it.
        assert_eq!(v[1].variations[0][0].san, "Nf6");
        assert_eq!(v[1].variations[0][1].san, "c4");
        assert_eq!(v[2].san, "c4");
    }

    #[test]
    fn written_pgn_reads_back_the_same() {
        let pgn = r#"[Event "Test"]
[White "A"]
[Black "B"]
[Annotator "chess-trainer"]

{Start.} 1. e4 ({Also:} 1. d4 d5 (1... Nf6 2. c4 {Indian}) 2. c4) 1... c5 $1
{Sicilian [%eval 0.31]} 2. Nf3 d6 $6 (2... Nc6 3. d4) 3. d4 1-0
"#;
        let g = parse_game(pgn).unwrap();
        let text = write_game(&g);
        let back = parse_game(&text).unwrap();
        assert_eq!(back.plies, g.plies, "{text}");
        assert_eq!(back.initial_comment, g.initial_comment);
        assert_eq!(back.result.as_deref(), Some("1-0"));
        assert!(
            text.starts_with("[Event \"Test\"]\n[Site \"?\"]\n[Date \"????.??.??\"]"),
            "{text}"
        );
        assert!(text.contains("[Annotator \"chess-trainer\"]"));
        assert!(
            text.contains("1. e4 ({Also:} 1. d4 d5 (1... Nf6 2. c4 {Indian}) 2. c4) 1... c5 $1"),
            "{text}"
        );
        assert!(text.lines().all(|l| l.len() <= 80), "{text}");
    }

    #[test]
    fn wraps_by_characters_not_bytes() {
        let pgn = "1. e4 {Λάθος. Καλύτερο ήταν το d4, γιατί ανοίγει τη διαγώνιο του αξιωματικού \
                   και κρατά το κέντρο.} e5 *";
        let g = parse_game(pgn).unwrap();
        let text = write_game(&g);
        let body: Vec<&str> = text.lines().filter(|l| !l.starts_with('[')).collect();
        assert!(body.iter().all(|l| l.chars().count() <= 80), "{text}");
        assert!(
            body.iter().any(|l| l.chars().count() > 60),
            "wrapped too early: {text}"
        );
        assert_eq!(parse_game(&text).unwrap().plies, g.plies);
    }

    #[test]
    fn writes_fen_starts_and_black_first_moves() {
        let pgn = "[FEN \"4k3/8/8/8/8/8/4P3/4K3 b - - 0 7\"]\n7... Kd7 8. e4 *";
        let g = parse_game(pgn).unwrap();
        let text = write_game(&g);
        assert!(
            text.contains("[SetUp \"1\"]\n[FEN \"4k3/8/8/8/8/8/4P3/4K3 b - - 0 7\"]"),
            "{text}"
        );
        assert!(text.contains("7... Kd7 8. e4 *"), "{text}");
        assert_eq!(parse_game(&text).unwrap().plies, g.plies);
    }

    #[test]
    fn comments_cannot_break_out_and_tags_are_escaped() {
        let mut g = parse_game("1. e4 *").unwrap();
        g.plies[0].comment = Some("a } b".into());
        g.headers.push(("White".into(), "Say \"hi\"".into()));
        let text = write_game(&g);
        assert!(text.contains("{a ) b}"), "{text}");
        assert!(text.contains(r#"[White "Say \"hi\""]"#), "{text}");
        let back = parse_game(&text).unwrap();
        assert_eq!(back.header("White"), Some("Say \"hi\""));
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
