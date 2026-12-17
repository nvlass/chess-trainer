//! A minimal synchronous UCI client for Stockfish (or any UCI engine).
//!
//! The engine runs as a separate process and is talked to over stdin/stdout,
//! so its licence (GPLv3 for Stockfish) does not extend to this code.

use crate::notation;
use cozy_chess::{Board, Color, Move};
use serde::Serialize;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum EngineError {
    #[error("could not start engine '{path}': {source}")]
    Spawn {
        path: String,
        source: std::io::Error,
    },
    #[error("engine I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("engine closed its output unexpectedly")]
    Closed,
    #[error("the engine answered with a move that is not legal here: '{0}'")]
    BadMove(String),
    #[error("no UCI engine found; install Stockfish or set CHESS_TRAINER_ENGINE")]
    NotFound,
}

/// Evaluation from the point of view of the side to move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Serialises as `{"pawns": 1.25}` or `{"mate_in": N}`: the unit is in the
/// name, and readers (LLMs included) never convert centipawns themselves.
pub enum Score {
    /// Centipawns.
    Cp(i32),
    /// Mate in N moves (negative: getting mated).
    Mate(i32),
}

impl Serialize for Score {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut m = s.serialize_map(Some(1))?;
        match *self {
            Score::Cp(c) => m.serialize_entry("pawns", &(c as f64 / 100.0))?,
            Score::Mate(n) => m.serialize_entry("mate_in", &n)?,
        }
        m.end()
    }
}

impl Score {
    /// A single comparable number; mates map far outside the centipawn range.
    pub fn as_cp(self) -> i32 {
        match self {
            Score::Cp(c) => c,
            Score::Mate(n) if n > 0 => 100_000 - n,
            Score::Mate(n) => -100_000 - n,
        }
    }

    pub fn negate(self) -> Score {
        match self {
            Score::Cp(c) => Score::Cp(-c),
            Score::Mate(n) => Score::Mate(-n),
        }
    }

    /// Convert a side-to-move score into White's point of view.
    pub fn white_pov(self, side_to_move: Color) -> Score {
        if side_to_move == Color::White {
            self
        } else {
            self.negate()
        }
    }

    /// Plain words for a score that is already from White's point of view,
    /// naming the side so no point-of-view convention is needed to read it.
    pub fn describe_white(self) -> String {
        match self {
            Score::Mate(0) => "checkmate on the board".into(),
            Score::Mate(n) if n > 0 => format!("White mates in {n}"),
            Score::Mate(n) => format!("Black mates in {}", -n),
            Score::Cp(c) => {
                let side = if c > 0 { "White" } else { "Black" };
                let shown = format!("{} pawns", self.display());
                match c.unsigned_abs() {
                    0..=29 => format!("roughly equal ({shown})"),
                    30..=99 => format!("{side} is slightly better ({shown})"),
                    100..=299 => format!("{side} is clearly better ({shown})"),
                    _ => format!("{side} is winning ({shown})"),
                }
            }
        }
    }

    /// Human form: `+0.35`, `-1.20`, `#3`, `#-2`.
    pub fn display(self) -> String {
        match self {
            Score::Cp(c) => format!("{:+.2}", c as f64 / 100.0),
            Score::Mate(n) => format!("#{n}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Limit {
    Depth(u32),
    MoveTimeMs(u64),
    Nodes(u64),
}

impl Limit {
    fn go(&self) -> String {
        match self {
            Limit::Depth(d) => format!("go depth {d}"),
            Limit::MoveTimeMs(t) => format!("go movetime {t}"),
            Limit::Nodes(n) => format!("go nodes {n}"),
        }
    }
}

/// One principal variation.
#[derive(Debug, Clone, Serialize)]
pub struct Line {
    /// 1-based MultiPV rank.
    pub rank: usize,
    pub depth: u32,
    /// From the side to move.
    pub score: Score,
    #[serde(skip)]
    pub moves: Vec<Move>,
    /// The PV in SAN with move numbers.
    pub san: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Analysis {
    pub fen: String,
    pub side_to_move: &'static str,
    pub lines: Vec<Line>,
}

impl Analysis {
    pub fn best(&self) -> Option<&Line> {
        self.lines.first()
    }
}

pub struct Engine {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    pub name: String,
    /// The executable, so a second engine (the opponent in play) can be started.
    pub path: PathBuf,
    multipv: usize,
}

/// Stockfish's `UCI_Elo` range (16–19); below it only Maia plays human-like.
pub const MIN_ELO: u32 = 1320;
pub const MAX_ELO: u32 = 3190;

/// Look for an engine: `$CHESS_TRAINER_ENGINE`, then `stockfish` on PATH,
/// then a few common install locations.
pub fn locate_engine() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("CHESS_TRAINER_ENGINE") {
        let p = PathBuf::from(p);
        if p.exists() {
            return Some(p);
        }
    }
    let exe = if cfg!(windows) {
        "stockfish.exe"
    } else {
        "stockfish"
    };
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let cand = dir.join(exe);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    [
        "/opt/homebrew/bin/stockfish",
        "/usr/local/bin/stockfish",
        "/usr/games/stockfish",
        "/usr/bin/stockfish",
    ]
    .iter()
    .map(PathBuf::from)
    .find(|p| p.is_file())
}

impl Engine {
    /// Start the engine found by [`locate_engine`].
    pub fn start_default() -> Result<Self, EngineError> {
        let path = locate_engine().ok_or(EngineError::NotFound)?;
        Self::start(&path)
    }

    pub fn start(path: &Path) -> Result<Self, EngineError> {
        let mut child = Command::new(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|source| EngineError::Spawn {
                path: path.display().to_string(),
                source,
            })?;
        let stdin = child.stdin.take().ok_or(EngineError::Closed)?;
        let stdout = BufReader::new(child.stdout.take().ok_or(EngineError::Closed)?);
        let mut e = Engine {
            child,
            stdin,
            stdout,
            name: String::new(),
            path: path.to_path_buf(),
            multipv: 1,
        };
        e.send("uci")?;
        loop {
            let line = e.read_line()?;
            if let Some(n) = line.strip_prefix("id name ") {
                e.name = n.trim().to_string();
            }
            if line.trim() == "uciok" {
                break;
            }
        }
        e.ready()?;
        Ok(e)
    }

    fn send(&mut self, cmd: &str) -> Result<(), EngineError> {
        writeln!(self.stdin, "{cmd}")?;
        self.stdin.flush()?;
        Ok(())
    }

    fn read_line(&mut self) -> Result<String, EngineError> {
        let mut s = String::new();
        if self.stdout.read_line(&mut s)? == 0 {
            return Err(EngineError::Closed);
        }
        Ok(s)
    }

    fn ready(&mut self) -> Result<(), EngineError> {
        self.send("isready")?;
        while self.read_line()?.trim() != "readyok" {}
        Ok(())
    }

    pub fn set_option(&mut self, name: &str, value: &str) -> Result<(), EngineError> {
        self.send(&format!("setoption name {name} value {value}"))?;
        self.ready()
    }

    pub fn new_game(&mut self) -> Result<(), EngineError> {
        self.send("ucinewgame")?;
        self.ready()
    }

    /// Play at about `elo` (clamped to [`MIN_ELO`, `MAX_ELO`]), or at full
    /// strength with `None`.
    pub fn set_elo(&mut self, elo: Option<u32>) -> Result<(), EngineError> {
        match elo {
            Some(e) => {
                self.set_option("UCI_LimitStrength", "true")?;
                self.set_option("UCI_Elo", &e.clamp(MIN_ELO, MAX_ELO).to_string())
            }
            None => self.set_option("UCI_LimitStrength", "false"),
        }
    }

    /// The engine's move in a game: the position is sent as `start` plus
    /// `moves` so repetitions count, and the move is `bestmove` — with a
    /// strength limit, often not the first move of the reported line.
    pub fn best_move(
        &mut self,
        start: &Board,
        moves: &[Move],
        limit: Limit,
    ) -> Result<Move, EngineError> {
        if self.multipv != 1 {
            self.set_option("MultiPV", "1")?;
            self.multipv = 1;
        }
        let mut b = start.clone();
        let mut cmd = format!("position fen {start}");
        if !moves.is_empty() {
            cmd.push_str(" moves");
        }
        for &m in moves {
            cmd.push(' ');
            cmd.push_str(&notation::uci(&b, m));
            b.play(m);
        }
        self.send(&cmd)?;
        self.send(&limit.go())?;
        loop {
            let line = self.read_line()?;
            if let Some(rest) = line.trim().strip_prefix("bestmove") {
                let uci = rest.split_whitespace().next().unwrap_or("");
                return notation::parse_uci(&b, uci)
                    .map_err(|_| EngineError::BadMove(uci.to_string()));
            }
        }
    }

    /// Analyse `board` and return up to `multipv` lines, best first.
    pub fn analyse(
        &mut self,
        board: &Board,
        limit: Limit,
        multipv: usize,
    ) -> Result<Analysis, EngineError> {
        let multipv = multipv.max(1);
        if multipv != self.multipv {
            self.set_option("MultiPV", &multipv.to_string())?;
            self.multipv = multipv;
        }
        let fen = board.to_string();
        self.send(&format!("position fen {fen}"))?;
        self.send(&limit.go())?;

        let mut latest: Vec<Option<(u32, Score, Vec<String>)>> = vec![None; multipv];
        loop {
            let line = self.read_line()?;
            let line = line.trim();
            if line.starts_with("bestmove") {
                break;
            }
            if let Some(info) = parse_info(line) {
                if info.rank >= 1 && info.rank <= multipv {
                    latest[info.rank - 1] = Some((info.depth, info.score, info.pv));
                }
            }
        }

        let lines = latest
            .into_iter()
            .enumerate()
            .filter_map(|(i, l)| l.map(|l| (i, l)))
            .map(|(i, (depth, score, pv))| {
                let refs: Vec<&str> = pv.iter().map(String::as_str).collect();
                let moves = notation::uci_line(board, &refs);
                let san = notation::format_line(board, &moves);
                Line {
                    rank: i + 1,
                    depth,
                    score,
                    moves,
                    san,
                }
            })
            .collect();

        Ok(Analysis {
            fen,
            side_to_move: color_name(board.side_to_move()),
            lines,
        })
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.send("quit");
        let _ = self.child.wait();
    }
}

pub fn color_name(c: Color) -> &'static str {
    match c {
        Color::White => "white",
        Color::Black => "black",
    }
}

struct Info {
    rank: usize,
    depth: u32,
    score: Score,
    pv: Vec<String>,
}

/// Parse a UCI `info` line that carries a score and a PV. Bound scores
/// (`lowerbound`/`upperbound`) are ignored: they are not final for that depth.
fn parse_info(line: &str) -> Option<Info> {
    let mut it = line.split_whitespace();
    if it.next()? != "info" {
        return None;
    }
    let mut rank = 1;
    let mut depth = None;
    let mut score = None;
    let mut pv = Vec::new();
    while let Some(tok) = it.next() {
        match tok {
            "depth" => depth = it.next()?.parse().ok(),
            "multipv" => rank = it.next()?.parse().ok()?,
            "score" => {
                let kind = it.next()?;
                let v: i32 = it.next()?.parse().ok()?;
                score = Some(match kind {
                    "cp" => Score::Cp(v),
                    "mate" => Score::Mate(v),
                    _ => return None,
                });
            }
            "lowerbound" | "upperbound" => return None,
            "string" => return None,
            "pv" => {
                pv = it.by_ref().map(str::to_string).collect();
            }
            _ => {}
        }
    }
    if pv.is_empty() {
        return None;
    }
    Some(Info {
        rank,
        depth: depth?,
        score: score?,
        pv,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn white_pov_scores_in_words() {
        assert_eq!(
            Score::Cp(12).describe_white(),
            "roughly equal (+0.12 pawns)"
        );
        assert_eq!(
            Score::Cp(-45).describe_white(),
            "Black is slightly better (-0.45 pawns)"
        );
        assert_eq!(
            Score::Cp(185).describe_white(),
            "White is clearly better (+1.85 pawns)"
        );
        assert_eq!(
            Score::Cp(850).describe_white(),
            "White is winning (+8.50 pawns)"
        );
        assert_eq!(Score::Mate(3).describe_white(), "White mates in 3");
        assert_eq!(Score::Mate(-2).describe_white(), "Black mates in 2");
    }

    #[test]
    fn score_json_names_its_unit() {
        let j = |s: Score| serde_json::to_string(&s).unwrap();
        assert_eq!(j(Score::Cp(-35)), r#"{"pawns":-0.35}"#);
        assert_eq!(j(Score::Cp(804)), r#"{"pawns":8.04}"#);
        assert_eq!(j(Score::Mate(3)), r#"{"mate_in":3}"#);
    }

    #[test]
    fn parses_info_lines() {
        let l = "info depth 18 seldepth 25 multipv 2 score cp -34 nodes 123 nps 1 hashfull 3 tbhits 0 time 50 pv e7e5 g1f3 b8c6";
        let i = parse_info(l).unwrap();
        assert_eq!((i.rank, i.depth, i.score), (2, 18, Score::Cp(-34)));
        assert_eq!(i.pv, ["e7e5", "g1f3", "b8c6"]);
        assert!(parse_info("info depth 10 score cp 20 lowerbound nodes 5 pv e2e4").is_none());
        assert!(parse_info("info string NNUE evaluation using nn.bin").is_none());
        let m = parse_info("info depth 5 score mate -3 pv h7h6").unwrap();
        assert_eq!(m.score, Score::Mate(-3));
    }

    #[test]
    fn score_ordering_and_display() {
        assert!(Score::Mate(2).as_cp() > Score::Mate(5).as_cp());
        assert!(Score::Mate(-5).as_cp() > Score::Mate(-2).as_cp());
        assert!(Score::Cp(900).as_cp() < Score::Mate(30).as_cp());
        assert_eq!(Score::Cp(35).display(), "+0.35");
        assert_eq!(Score::Cp(-120).white_pov(Color::Black).display(), "+1.20");
        assert_eq!(Score::Mate(-2).display(), "#-2");
    }
}
