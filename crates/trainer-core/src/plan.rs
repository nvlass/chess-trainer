//! "Check my plan": compare the moves a user intends with the engine's line,
//! to spot the typical "right idea, wrong move order".

use crate::analysis::{AnalysisError, Analyzer, MoveJudgement, Verdict};
use crate::engine::color_name;
use crate::notation;
use cozy_chess::{Board, Color};
use serde::Serialize;

/// Only this many of the side's own moves in the engine line are compared;
/// further out, matches are more likely coincidence than the same idea.
const SIDE_MOVES_COMPARED: usize = 5;

/// What a move does, independent of the position it is played in: `Rd1`
/// and `Rhd1` are the same idea.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MoveKey {
    Castle { long: bool },
    To { piece: char, to: String },
}

/// Key of a SAN move written by a user or produced by the engine. Lenient:
/// move numbers, `+#!?`, `0-0`, `x`, promotion suffixes are accepted.
pub fn move_key(san: &str) -> Option<MoveKey> {
    let s = notation::strip_move_number(san.trim())
        .trim_end_matches(['+', '#', '!', '?'])
        .replace('0', "O");
    match s.as_str() {
        "O-O" => return Some(MoveKey::Castle { long: false }),
        "O-O-O" => return Some(MoveKey::Castle { long: true }),
        _ => {}
    }
    let body = s.split('=').next()?;
    let body = body.strip_suffix(['Q', 'R', 'B', 'N']).unwrap_or(body);
    let to: String = body
        .chars()
        .rev()
        .take(2)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let mut c = to.chars();
    if !(matches!(c.next(), Some('a'..='h')) && matches!(c.next(), Some('1'..='8'))) {
        return None;
    }
    let piece = match body.chars().next()? {
        p @ ('K' | 'Q' | 'R' | 'B' | 'N') => p,
        _ => 'P',
    };
    Some(MoveKey::To { piece, to })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanVerdict {
    /// The plan's first move is (as good as) the engine's best.
    EngineAgrees,
    /// The first move is worse, but the engine's own line uses plan moves.
    RightIdeaWrongOrder,
    /// The first move is fine but the engine's line goes elsewhere.
    PlayableAlternative,
    EngineDisagrees,
}

pub fn classify(first_move_loss_cp: i32, plan_moves_in_engine_line: usize) -> PlanVerdict {
    match Verdict::from_loss(first_move_loss_cp) {
        Verdict::Best => PlanVerdict::EngineAgrees,
        _ if plan_moves_in_engine_line > 0 => PlanVerdict::RightIdeaWrongOrder,
        Verdict::Good => PlanVerdict::PlayableAlternative,
        _ => PlanVerdict::EngineDisagrees,
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PlanMoveInLine {
    pub plan_move: String,
    /// As it appears in the engine's line, with its move number.
    pub engine_move: String,
    /// 1 = the side's first move in the engine line.
    pub side_move_number: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlanCheck {
    pub fen: String,
    pub side: &'static str,
    pub plan: Vec<String>,
    /// The plan's first move judged against the engine.
    pub first_move: MoveJudgement,
    pub plan_moves_in_engine_line: Vec<PlanMoveInLine>,
    pub verdict: PlanVerdict,
    pub verdict_text: String,
}

fn numbered(board: &Board, san: &str) -> String {
    let n = board.fullmove_number();
    match board.side_to_move() {
        Color::White => format!("{n}. {san}"),
        Color::Black => format!("{n}... {san}"),
    }
}

/// Plan moves (by key) among the side's first moves of `line`.
pub(crate) fn find_in_line(
    board: &Board,
    plan: &[String],
    line: &[cozy_chess::Move],
) -> Vec<PlanMoveInLine> {
    let keys: Vec<Option<MoveKey>> = plan.iter().map(|m| move_key(m)).collect();
    let mut used = vec![false; plan.len()];
    let mut out = Vec::new();
    let mut b = board.clone();
    for (ply, &mv) in line.iter().enumerate().take(2 * SIDE_MOVES_COMPARED) {
        if ply % 2 == 0 {
            let san = notation::san(&b, mv);
            let key = move_key(&san);
            if let Some(k) = (0..plan.len()).find(|&k| !used[k] && key.is_some() && keys[k] == key)
            {
                used[k] = true;
                out.push(PlanMoveInLine {
                    plan_move: plan[k].clone(),
                    engine_move: numbered(&b, &san),
                    side_move_number: ply / 2 + 1,
                });
            }
        }
        b.play(mv);
    }
    out
}

fn verdict_text(v: PlanVerdict, j: &MoveJudgement, hits: &[PlanMoveInLine]) -> String {
    let hit_list = hits
        .iter()
        .map(|h| h.engine_move.clone())
        .collect::<Vec<_>>()
        .join(", ");
    let cost = format!(
        "{:.2} pawns worse than {}",
        j.loss_cp as f64 / 100.0,
        j.best
    );
    match v {
        PlanVerdict::EngineAgrees if j.loss_cp == 0 => format!(
            "The engine agrees: {} is its best move ({}).",
            j.played, j.eval_after_text
        ),
        PlanVerdict::EngineAgrees => format!(
            "The engine agrees: {} is about as good as its best move {} ({:.2} pawns apart; {}).",
            j.played,
            j.best,
            j.loss_cp as f64 / 100.0,
            j.eval_after_text
        ),
        PlanVerdict::RightIdeaWrongOrder => format!(
            "Right idea, wrong move order: the engine's own line also plays {hit_list}, \
             but it starts with {}. Starting with {} is a {} ({cost}).",
            j.best,
            j.played,
            verdict_word(j.verdict)
        ),
        PlanVerdict::PlayableAlternative => format!(
            "{} is playable ({cost}), but the engine's line does not use the plan's moves.",
            j.played
        ),
        PlanVerdict::EngineDisagrees => format!(
            "The engine disagrees: {} is a {} ({cost}), and the engine's line does not use \
             the plan's moves.",
            j.played,
            verdict_word(j.verdict)
        ),
    }
}

fn verdict_word(v: Verdict) -> &'static str {
    match v {
        Verdict::Best => "best move",
        Verdict::Good => "good move",
        Verdict::Inaccuracy => "inaccuracy",
        Verdict::Mistake => "mistake",
        Verdict::Blunder => "blunder",
    }
}

impl Analyzer {
    /// `plan` is the side to move's own intended moves, in order, without the
    /// opponent's replies (e.g. "Rd1 Rxd7"). The first must be legal now.
    pub fn check_plan(&mut self, board: &Board, plan: &str) -> Result<PlanCheck, AnalysisError> {
        let plan: Vec<String> = plan
            .split([' ', ',', ';'])
            .map(notation::strip_move_number)
            .filter(|t| !t.is_empty())
            .map(String::from)
            .collect();
        let first = plan.first().ok_or(AnalysisError::EmptyPlan)?;
        let mv = notation::parse_move(board, first)?;
        let j = self.judge_move(board, mv)?;
        let hits = find_in_line(board, &plan, &j.best_line_moves);
        let verdict = classify(j.loss_cp, hits.len());
        Ok(PlanCheck {
            fen: board.to_string(),
            side: color_name(board.side_to_move()),
            verdict_text: verdict_text(verdict, &j, &hits),
            plan,
            first_move: j,
            plan_moves_in_engine_line: hits,
            verdict,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to(piece: char, sq: &str) -> Option<MoveKey> {
        Some(MoveKey::To {
            piece,
            to: sq.into(),
        })
    }

    #[test]
    fn move_keys_ignore_decoration_and_disambiguation() {
        assert_eq!(move_key("Rd1"), to('R', "d1"));
        assert_eq!(move_key("14. Rhd1+"), to('R', "d1"));
        assert_eq!(move_key("Rxd7!"), to('R', "d7"));
        assert_eq!(move_key("exd5"), to('P', "d5"));
        assert_eq!(move_key("e8=Q#"), to('P', "e8"));
        assert_eq!(move_key("0-0-0"), Some(MoveKey::Castle { long: true }));
        assert_eq!(move_key("O-O"), Some(MoveKey::Castle { long: false }));
        assert_eq!(move_key("castle"), None);
    }

    #[test]
    fn verdicts() {
        assert_eq!(classify(0, 0), PlanVerdict::EngineAgrees);
        assert_eq!(classify(10, 0), PlanVerdict::EngineAgrees);
        assert_eq!(classify(200, 1), PlanVerdict::RightIdeaWrongOrder);
        assert_eq!(classify(40, 0), PlanVerdict::PlayableAlternative);
        assert_eq!(classify(400, 0), PlanVerdict::EngineDisagrees);
    }

    #[test]
    fn plan_moves_found_in_a_line_by_idea() {
        // After 1.e4 e5: the line 2.Nf3 Nc6 3.Bb5 a6 4.Ba4 Nf6 5.O-O.
        let b = Board::default();
        let (_, b) = notation::parse_line(&b, "e4 e5").unwrap();
        let (line, _) = notation::parse_line(&b, "Nf3 Nc6 Bb5 a6 Ba4 Nf6 O-O").unwrap();
        let plan: Vec<String> = ["0-0", "Bb5", "d4"].map(String::from).into();
        let hits = find_in_line(&b, &plan, &line);
        let got: Vec<(&str, &str, usize)> = hits
            .iter()
            .map(|h| {
                (
                    h.plan_move.as_str(),
                    h.engine_move.as_str(),
                    h.side_move_number,
                )
            })
            .collect();
        assert_eq!(got, vec![("Bb5", "3. Bb5", 2), ("0-0", "5. O-O", 4)]);
    }
}
