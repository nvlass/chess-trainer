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
    /// `eval_after` / `best_eval` in words, naming the side.
    pub eval_after_text: String,
    pub best_eval_text: String,
    pub material_now: MaterialBalance,
    /// After the played move and its continuation.
    pub material_after_continuation: MaterialBalance,
    /// After the whole best line.
    pub material_after_best_line: MaterialBalance,
}

/// Result of playing a user-proposed sequence and asking the engine about it.
#[derive(Debug, Clone, Serialize)]
pub struct LineTest {
    pub start_fen: String,
    pub line: String,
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

    /// Engine lines for a position (cached by FEN, limit and MultiPV).
    pub fn analyse(&mut self, board: &Board, multipv: usize) -> Result<Analysis, AnalysisError> {
        let key = (board.to_string(), self.limit, multipv);
        if let Some(a) = self.cache.get(&key) {
            return Ok(a.clone());
        }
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
        let (start_score, start_line, _) = self.position_score(board)?;
        let (end_score, continuation, cont_moves) = self.position_score(&end)?;
        let eval_white = end_score.white_pov(end.side_to_move());
        let start_eval_white = start_score.white_pov(board.side_to_move());
        Ok(LineTest {
            start_fen: board.to_string(),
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
