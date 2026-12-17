//! Higher-level questions built on the engine. These are the operations the
//! LLM will call as tools; their outputs are plain, serialisable facts.

use crate::engine::{color_name, Analysis, Engine, EngineError, Limit, Score};
use crate::features::{material_after, material_balance, MaterialBalance};
use crate::notation::{self, NotationError};
use crate::pgn::Game;
use cozy_chess::{Board, Move};
use serde::Serialize;
use std::collections::HashMap;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AnalysisError {
    #[error(transparent)]
    Engine(#[from] EngineError),
    #[error(transparent)]
    Notation(#[from] NotationError),
    #[error("the game is over in this position")]
    GameOver,
    #[error("the plan has no moves")]
    EmptyPlan,
    #[error("a stretch must start and end with the same side's moves inside the game")]
    BadWindow,
    #[error("the side to move is in check, so the other side cannot have a free move")]
    NoFreeMove,
    #[error("{0}")]
    NotComparable(String),
}

/// How costly a move was, in the usual vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Best,
    Good,
    Inaccuracy,
    Mistake,
    Blunder,
}

impl Verdict {
    pub fn from_loss(loss_cp: i32) -> Self {
        match loss_cp {
            i32::MIN..=15 => Verdict::Best,
            16..=50 => Verdict::Good,
            51..=120 => Verdict::Inaccuracy,
            121..=300 => Verdict::Mistake,
            _ => Verdict::Blunder,
        }
    }

    pub fn symbol(self) -> &'static str {
        match self {
            Verdict::Best => "",
            Verdict::Good => "",
            Verdict::Inaccuracy => "?!",
            Verdict::Mistake => "?",
            Verdict::Blunder => "??",
        }
    }
}

/// Result of judging one move against the engine's choice.
#[derive(Debug, Clone, Serialize)]
pub struct MoveJudgement {
    pub fen: String,
    pub mover: &'static str,
    pub played: String,
    /// Mover's point of view, after the move.
    pub eval_after: Score,
    pub best: String,
    /// Mover's point of view, after the best move.
    pub best_eval: Score,
    /// Centipawns lost versus the best move (0 when it *is* the best move).
    pub loss_cp: i32,
    pub verdict: Verdict,
    /// Engine's expected continuation after the played move (the refutation,
    /// if it was a mistake).
    pub continuation: String,
    /// Engine's main line starting with the best move.
    pub best_line: String,
    /// First moves of `continuation` / `best_line` spelled out in words.
    pub continuation_in_words: Vec<String>,
    pub best_line_in_words: Vec<String>,
    #[serde(skip)]
    pub best_line_moves: Vec<Move>,
    #[serde(skip)]
    pub continuation_moves: Vec<Move>,
    /// `eval_after` / `best_eval` in words, naming the side.
    pub eval_after_text: String,
    pub best_eval_text: String,
    pub material_now: MaterialBalance,
    /// After the played move and its continuation.
    pub material_after_continuation: MaterialBalance,
    /// After the whole best line.
    pub material_after_best_line: MaterialBalance,
}

/// One move of a tested line, compared with the engine's choice there.
#[derive(Debug, Clone, Serialize)]
pub struct LineMoveCheck {
    /// With its move number: `16... Nxe5`.
    pub played: String,
    pub side: &'static str,
    /// The engine's move in that position.
    pub engine_move: String,
    /// Pawns lost against the engine's move (0 when it is the engine's move).
    pub loss_pawns: f64,
    pub verdict: Verdict,
}

/// Result of playing a user-proposed sequence and asking the engine about it.
#[derive(Debug, Clone, Serialize)]
pub struct LineTest {
    pub start_fen: String,
    pub line: String,
    /// Present when a move of the line (by either side) is a mistake: the
    /// final eval then depends on that move and is not the value of the plan.
    pub warning: Option<String>,
    /// Every move of the line judged against the engine's choice.
    pub move_checks: Vec<LineMoveCheck>,
    /// `line` and `continuation` spelled out in words (first moves).
    pub line_in_words: Vec<String>,
    pub continuation_in_words: Vec<String>,
    pub end_fen: String,
    /// Side to move at the end of the line, and the eval from White's side.
    pub side_to_move: &'static str,
    pub eval_white: Score,
    /// What the engine would play next, with its line.
    pub continuation: String,
    /// Eval of the start position (White's view), for comparison.
    pub start_eval_white: Score,
    pub start_best_line: String,
    pub eval_white_text: String,
    pub start_eval_white_text: String,
    pub material_start: MaterialBalance,
    /// After the user's line, before the engine's continuation.
    pub material_end: MaterialBalance,
    pub material_after_continuation: MaterialBalance,
}

/// "If the side to move passed, what would the opponent do?"
#[derive(Debug, Clone, Serialize)]
pub struct ThreatReport {
    pub fen: String,
    pub passing_side: &'static str,
    /// Opponent's best line after the pass.
    pub threat_line: String,
    /// First moves of `threat_line` in words.
    pub threat_line_in_words: Vec<String>,
    /// Eval of the pass position, from White's view.
    pub eval_white_after_pass: Score,
    /// Eval of the real position, from White's view.
    pub eval_white_now: Score,
    pub eval_white_after_pass_text: String,
    pub eval_white_now_text: String,
    pub material_now: MaterialBalance,
    /// After the opponent's threat line is played out.
    pub material_after_threat_line: MaterialBalance,
}

#[derive(Debug, Clone, Serialize)]
pub struct GameReviewEntry {
    pub ply: usize,
    pub move_number: String,
    #[serde(flatten)]
    pub judgement: MoveJudgement,
}

pub struct Analyzer {
    engine: Engine,
    pub limit: Limit,
    cache: HashMap<(String, Limit, usize), Analysis>,
}

impl Analyzer {
    pub fn new(engine: Engine, limit: Limit) -> Self {
        Analyzer {
            engine,
            limit,
            cache: HashMap::new(),
        }
    }

    pub fn engine_name(&self) -> &str {
        &self.engine.name
    }

    pub fn engine_path(&self) -> &std::path::Path {
        &self.engine.path
    }

    /// Engine lines for a position (cached by FEN, limit and MultiPV).
    pub fn analyse(&mut self, board: &Board, multipv: usize) -> Result<Analysis, AnalysisError> {
        let key = (board.to_string(), self.limit, multipv);
        if let Some(a) = self.cache.get(&key) {
            return Ok(a.clone());
        }
        // A clear hash makes a result depend only on (position, limit,
        // MultiPV): otherwise what the engine searched before (the engine
        // panel, earlier questions) changes it, and the review's marks and
        // stretches differ between runs.
        self.engine.new_game()?;
        let a = self.engine.analyse(board, self.limit, multipv)?;
        self.cache.insert(key, a.clone());
        Ok(a)
    }

    fn best_score(&mut self, board: &Board) -> Result<Option<(Score, Analysis)>, AnalysisError> {
        if notation::legal_moves(board).is_empty() {
            return Ok(None);
        }
        let a = self.analyse(board, 1)?;
        Ok(a.best().map(|l| l.score).map(|s| (s, a)))
    }

    /// Score of a terminal or non-terminal position from the side to move,
    /// with the engine's line (SAN and moves).
    fn position_score(
        &mut self,
        board: &Board,
    ) -> Result<(Score, String, Vec<Move>), AnalysisError> {
        match self.best_score(board)? {
            Some((s, a)) => {
                let (san, moves) = a
                    .best()
                    .map(|l| (l.san.clone(), l.moves.clone()))
                    .unwrap_or_default();
                Ok((s, san, moves))
            }
            None => {
                // No legal moves: checkmated (mate in 0 against) or stalemate.
                if board.checkers().is_empty() {
                    Ok((Score::Cp(0), "stalemate".into(), Vec::new()))
                } else {
                    Ok((Score::Mate(0), "checkmate".into(), Vec::new()))
                }
            }
        }
    }

    /// A deeper search than the default limit, used to resolve disagreements.
    fn deeper(&self) -> Limit {
        match self.limit {
            Limit::Depth(d) => Limit::Depth(d + 6),
            Limit::MoveTimeMs(t) => Limit::MoveTimeMs(t * 4),
            Limit::Nodes(n) => Limit::Nodes(n * 8),
        }
    }

    /// Judge `mv` on `board` against the engine's best move.
    ///
    /// The played move is always evaluated by searching the position *after*
    /// it, which is effectively one ply deeper than the parent search. If the
    /// parent's "best" move turns out to be much worse one ply later (typically
    /// a sacrifice the shallower search pruned), the parent is re-searched at a
    /// greater depth before a verdict is given.
    pub fn judge_move(&mut self, board: &Board, mv: Move) -> Result<MoveJudgement, AnalysisError> {
        let (mut best_score, mut best_a) =
            self.best_score(board)?.ok_or(AnalysisError::GameOver)?;

        let mut after = board.clone();
        after.play(mv);
        let (opp_score, continuation, cont_moves) = self.position_score(&after)?;
        // Mate(0) from the side to move means it is mated: the mover delivered mate.
        let eval_after = match opp_score {
            Score::Mate(0) => Score::Mate(1),
            s => s.negate(),
        };

        let first = |a: &Analysis| a.best().and_then(|l| l.moves.first().copied());
        if first(&best_a) == Some(mv) && best_score.as_cp() - eval_after.as_cp() > 100 {
            let saved = self.limit;
            self.limit = self.deeper();
            let res = self.analyse(board, 1);
            self.limit = saved;
            best_a = res?;
            best_score = best_a.best().map(|l| l.score).unwrap_or(best_score);
        }
        let best_line = best_a.best().ok_or(AnalysisError::GameOver)?;
        let best_mv = best_line.moves.first().copied();

        let loss_cp = if Some(mv) == best_mv {
            0
        } else {
            (best_score.as_cp() - eval_after.as_cp()).clamp(0, 10_000)
        };

        let mover = board.side_to_move();
        Ok(MoveJudgement {
            fen: board.to_string(),
            mover: color_name(mover),
            played: notation::san(board, mv),
            eval_after,
            best: best_mv.map(|m| notation::san(board, m)).unwrap_or_default(),
            best_eval: best_score,
            loss_cp,
            verdict: Verdict::from_loss(loss_cp),
            continuation,
            best_line: best_line.san.clone(),
            continuation_in_words: notation::line_in_words(&after, &cont_moves),
            best_line_in_words: notation::line_in_words(board, &best_line.moves),
            best_line_moves: best_line.moves.clone(),
            continuation_moves: cont_moves.clone(),
            eval_after_text: eval_after.white_pov(mover).describe_white(),
            best_eval_text: best_score.white_pov(mover).describe_white(),
            material_now: material_balance(board),
            material_after_continuation: material_after(&after, &cont_moves),
            material_after_best_line: material_after(board, &best_line.moves),
        })
    }

    /// Play a line (SAN/UCI text) from `board` and evaluate where it leads.
    pub fn test_line(&mut self, board: &Board, line: &str) -> Result<LineTest, AnalysisError> {
        let (moves, end) = notation::parse_line(board, line)?;
        let (start_score, start_line, start_moves) = self.position_score(board)?;
        let (end_score, continuation, cont_moves) = self.position_score(&end)?;
        let eval_white = end_score.white_pov(end.side_to_move());
        let start_eval_white = start_score.white_pov(board.side_to_move());
        let (move_checks, warning) =
            self.check_line_moves(board, &moves, (start_score, start_moves), end_score)?;
        Ok(LineTest {
            start_fen: board.to_string(),
            warning,
            move_checks,
            line: notation::format_line(board, &moves),
            line_in_words: notation::line_in_words(board, &moves),
            continuation_in_words: notation::line_in_words(&end, &cont_moves),
            end_fen: end.to_string(),
            side_to_move: color_name(end.side_to_move()),
            eval_white,
            continuation,
            start_eval_white,
            start_best_line: start_line,
            eval_white_text: eval_white.describe_white(),
            start_eval_white_text: start_eval_white.describe_white(),
            material_start: material_balance(board),
            material_end: material_balance(&end),
            material_after_continuation: material_after(&end, &cont_moves),
        })
    }

    /// Judge each move of a line against the engine's choice in that
    /// position. `first` is the start position's score and line, `end_score`
    /// the final position's (both side-to-move POV, already searched).
    fn check_line_moves(
        &mut self,
        board: &Board,
        moves: &[Move],
        first: (Score, Vec<Move>),
        end_score: Score,
    ) -> Result<(Vec<LineMoveCheck>, Option<String>), AnalysisError> {
        let mut checks = Vec::new();
        let mut warning = None;
        let (mut before, mut best_line) = first;
        let mut b = board.clone();
        for (i, &mv) in moves.iter().enumerate() {
            let mut after = b.clone();
            after.play(mv);
            let (after_score, after_line) = if i + 1 == moves.len() {
                (end_score, Vec::new())
            } else {
                let (s, _, l) = self.position_score(&after)?;
                (s, l)
            };
            let mover_after = match after_score {
                Score::Mate(0) => Score::Mate(1),
                s => s.negate(),
            };
            let best = best_line.first().copied();
            let loss_cp = if best == Some(mv) {
                0
            } else {
                (before.as_cp() - mover_after.as_cp()).clamp(0, 10_000)
            };
            let verdict = Verdict::from_loss(loss_cp);
            let number = |m: Move| {
                let n = b.fullmove_number();
                let dots = if b.side_to_move() == cozy_chess::Color::White {
                    "."
                } else {
                    "..."
                };
                format!("{n}{dots} {}", notation::san(&b, m))
            };
            let check = LineMoveCheck {
                played: number(mv),
                side: color_name(b.side_to_move()),
                engine_move: best.map(number).unwrap_or_default(),
                loss_pawns: loss_cp as f64 / 100.0,
                verdict,
            };
            if warning.is_none() && matches!(verdict, Verdict::Mistake | Verdict::Blunder) {
                let instead = before.white_pov(b.side_to_move()).describe_white();
                warning = Some(format!(
                    "{} by {} is a {} ({:.2} pawns worse than {}). The final evaluation of \
                     this line depends on that move, so it is not the value of the plan. \
                     With the engine's {} instead: {}.",
                    check.played,
                    if b.side_to_move() == cozy_chess::Color::White {
                        "White"
                    } else {
                        "Black"
                    },
                    if verdict == Verdict::Blunder {
                        "blunder"
                    } else {
                        "mistake"
                    },
                    check.loss_pawns,
                    check.engine_move,
                    check.engine_move,
                    instead
                ));
            }
            checks.push(check);
            before = after_score;
            best_line = after_line;
            b = after;
        }
        Ok((checks, warning))
    }

    /// What the opponent threatens: let the side to move pass and search.
    /// Returns `None` when passing is impossible (side to move is in check).
    pub fn threats(&mut self, board: &Board) -> Result<Option<ThreatReport>, AnalysisError> {
        let Some(passed) = board.null_move() else {
            return Ok(None);
        };
        let (now, _, _) = self.position_score(board)?;
        let (after, line, moves) = self.position_score(&passed)?;
        let eval_white_after_pass = after.white_pov(passed.side_to_move());
        let eval_white_now = now.white_pov(board.side_to_move());
        Ok(Some(ThreatReport {
            fen: board.to_string(),
            passing_side: color_name(board.side_to_move()),
            threat_line: line,
            threat_line_in_words: notation::line_in_words(&passed, &moves),
            eval_white_after_pass,
            eval_white_now,
            eval_white_after_pass_text: eval_white_after_pass.describe_white(),
            eval_white_now_text: eval_white_now.describe_white(),
            material_now: material_balance(board),
            material_after_threat_line: material_after(&passed, &moves),
        }))
    }

    /// Judge a move and say what kind of mistake it was (see `mistakes`).
    pub fn classify_mistake(
        &mut self,
        board: &Board,
        mv: Move,
    ) -> Result<(MoveJudgement, crate::mistakes::MistakeAnalysis), AnalysisError> {
        let j = self.judge_move(board, mv)?;
        // The opponent's threat if the mover had passed, scored for the mover.
        let threat = match board.null_move() {
            Some(passed) if !notation::legal_moves(&passed).is_empty() => {
                let (s, _, moves) = self.position_score(&passed)?;
                Some((moves, s.negate()))
            }
            _ => None,
        };
        let a = crate::mistakes::classify(&crate::mistakes::MistakeInput {
            board,
            played: mv,
            reply_line: &j.continuation_moves,
            best_line: &j.best_line_moves,
            eval_after: j.eval_after,
            best_eval: j.best_eval,
            verdict: j.verdict,
            threat: threat.as_ref().map(|(m, s)| (m.as_slice(), *s)),
        });
        Ok((j, a))
    }

    /// Judge every move of the main line. `progress` is called per ply.
    pub fn review_game(
        &mut self,
        game: &Game,
        mut progress: impl FnMut(usize, usize),
    ) -> Result<Vec<GameReviewEntry>, AnalysisError> {
        let mut out = Vec::new();
        let mut board = game.start.clone();
        let total = game.plies.len();
        for (i, ply) in game.plies.iter().enumerate() {
            progress(i + 1, total);
            let n = board.fullmove_number();
            let move_number = if board.side_to_move() == cozy_chess::Color::White {
                format!("{n}.")
            } else {
                format!("{n}...")
            };
            let j = self.judge_move(&board, ply.mv)?;
            out.push(GameReviewEntry {
                ply: i + 1,
                move_number,
                judgement: j,
            });
            board.play(ply.mv);
        }
        Ok(out)
    }
}
