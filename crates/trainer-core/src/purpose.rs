//! "What does this move do?": the opponent's ideas if the mover had passed
//! instead, and what becomes of each once the move is played. This answers
//! "a3 prevents Nb4" in the chess sense — not "Nb4 is illegal" but "Nb4
//! now loses a piece".

use crate::analysis::{AnalysisError, Analyzer, Verdict};
use crate::engine::color_name;
use crate::notation;
use cozy_chess::{Board, Move};
use serde::Serialize;

/// Opponent ideas looked at (MultiPV of the pass position).
const IDEAS: usize = 5;
/// An idea is listed only if, with a free move, it was worth at least this
/// much more to the opponent than their best move after the real move.
pub(crate) const RELEVANT_CP: i32 = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IdeaStatus {
    /// Illegal now, or the capture has nothing left to take.
    NotPossible,
    /// Still legal, but now a mistake or blunder.
    NowLoses,
    /// Still playable, but worth at least a pawn less to the opponent.
    MuchWeaker,
    /// Worth 0.5–1 pawn less.
    Weaker,
    StillWorks,
}

/// `pass_cp` / `after_cp`: the idea's value for the opponent (their view)
/// with a free move and after the real move; `loss_cp` / `verdict`: the idea
/// judged against the opponent's best after the real move.
pub fn status(pass_cp: i32, after_cp: i32, verdict: Verdict) -> IdeaStatus {
    if matches!(verdict, Verdict::Mistake | Verdict::Blunder) {
        return IdeaStatus::NowLoses;
    }
    match pass_cp - after_cp {
        d if d >= 100 => IdeaStatus::MuchWeaker,
        d if d >= 50 => IdeaStatus::Weaker,
        _ => IdeaStatus::StillWorks,
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Idea {
    /// The opponent's move, numbered: "17... Nb4".
    pub idea: String,
    /// With a free move: the opponent's line, its first moves in words,
    /// and the eval (White's view).
    pub line_if_passed: String,
    pub line_if_passed_in_words: Vec<String>,
    pub eval_white_if_passed_text: String,
    pub status: IdeaStatus,
    /// After the real move: the engine's reply line to the idea and the eval.
    pub line_after_move: Option<String>,
    pub line_after_move_in_words: Vec<String>,
    pub eval_white_after_move_text: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct MovePurpose {
    pub fen_before: String,
    pub mover: &'static str,
    /// Numbered: "17. a3".
    pub played: String,
    /// The move itself in words, with what it newly attacks.
    pub played_in_words: Vec<String>,
    pub verdict: Verdict,
    pub best: String,
    pub eval_white_after_text: String,
    /// Evaluation if the mover had passed instead (White's view): what the
    /// move is worth compared with doing nothing.
    pub eval_white_if_passed_text: Option<String>,
    /// The opponent's ideas that mattered before the move.
    pub opponent_ideas: Vec<Idea>,
    pub summary: String,
}

pub(crate) fn first_plies(line: &str, plies: usize) -> String {
    // "17... Nb4 18. Bd2 Nxa2+ 19. Kb1" — numbers are separate tokens.
    let mut out = Vec::new();
    let mut number = None;
    let mut n = 0;
    for tok in line.split_whitespace() {
        if tok.ends_with('.') && tok.starts_with(|c: char| c.is_ascii_digit()) {
            number = Some(tok);
            continue;
        }
        if n == plies {
            out.push("…");
            break;
        }
        out.extend(number.take());
        out.push(tok);
        n += 1;
    }
    out.join(" ")
}

impl Analyzer {
    pub fn move_purpose(&mut self, before: &Board, mv: Move) -> Result<MovePurpose, AnalysisError> {
        let mover = before.side_to_move();
        let me = notation::side_name(mover);
        let them = notation::side_name(!mover);
        let played = notation::format_line(before, &[mv]);
        let judged = self.judge_move(before, mv)?;
        let mut after = before.clone();
        after.play(mv);
        let mut ideas = Vec::new();
        let mut eval_if_passed = None;
        if let Some(passed) = before.null_move() {
            let a = self.analyse(&passed, IDEAS)?;
            eval_if_passed = a.best().map(|l| l.score.white_pov(passed.side_to_move()));
            // The opponent's best after the real move, from their view.
            let after_best = -judged.eval_after.as_cp();
            for line in &a.lines {
                let Some(&m) = line.moves.first() else {
                    continue;
                };
                let pass_cp = line.score.as_cp();
                if pass_cp < after_best + RELEVANT_CP {
                    continue;
                }
                let idea = notation::format_line(&passed, &[m]);
                let if_passed_text = line.score.white_pov(!mover).describe_white();
                let was_capture = passed.color_on(m.to) == Some(mover);
                let legal = notation::legal_moves(&after).contains(&m);
                let still_capture = after.color_on(m.to) == Some(mover);
                let mut item = Idea {
                    idea: idea.clone(),
                    line_if_passed: first_plies(&line.san, 6),
                    line_if_passed_in_words: notation::line_in_words(&passed, &line.moves)
                        .into_iter()
                        .take(4)
                        .collect(),
                    eval_white_if_passed_text: if_passed_text.clone(),
                    status: IdeaStatus::NotPossible,
                    line_after_move: None,
                    line_after_move_in_words: Vec::new(),
                    eval_white_after_move_text: None,
                    text: String::new(),
                };
                if !legal || (was_capture && !still_capture) {
                    let why = if legal {
                        format!("there is nothing left to take on {}", m.to)
                    } else {
                        "it is no longer a legal move".into()
                    };
                    item.text = format!(
                        "If {me} had passed, {them} could play {idea} ({}; {if_passed_text}). After {played}, {why}.",
                        item.line_if_passed
                    );
                    ideas.push(item);
                    continue;
                }
                let j = self.judge_move(&after, m)?;
                let st = status(pass_cp, j.eval_after.as_cp(), j.verdict);
                let reply = notation::format_line(&after, &[m]);
                let line_after = first_plies(&format!("{reply} {}", j.continuation), 6);
                let eval_after = j.eval_after.white_pov(!mover).describe_white();
                let mut words = notation::line_in_words(&after, &[m]);
                words.extend(j.continuation_in_words.iter().take(3).cloned());
                item.text = match st {
                    IdeaStatus::NowLoses => format!(
                        "If {me} had passed, {them} could play {idea} ({}; {if_passed_text}). After {played}, {reply} is a {}: {line_after} ({eval_after}). {played} prevents it.",
                        item.line_if_passed,
                        format!("{:?}", j.verdict).to_lowercase(),
                    ),
                    IdeaStatus::MuchWeaker | IdeaStatus::Weaker => format!(
                        "If {me} had passed, {them} could play {idea} ({}; {if_passed_text}). After {played} it is still playable but worth {} less to {them}: {line_after} ({eval_after}).",
                        item.line_if_passed,
                        if st == IdeaStatus::MuchWeaker { "much" } else { "somewhat" },
                    ),
                    _ => format!(
                        "{them}'s idea {idea} ({}; {if_passed_text}) still works after {played}: {line_after} ({eval_after}).",
                        item.line_if_passed
                    ),
                };
                item.status = st;
                item.line_after_move = Some(line_after);
                item.line_after_move_in_words = words;
                item.eval_white_after_move_text = Some(eval_after);
                ideas.push(item);
            }
        }
        let names = |f: &dyn Fn(IdeaStatus) -> bool| {
            ideas
                .iter()
                .filter(|i| f(i.status))
                .map(|i| i.idea.clone())
                .collect::<Vec<_>>()
        };
        let stopped = names(&|s| matches!(s, IdeaStatus::NotPossible | IdeaStatus::NowLoses));
        let weakened = names(&|s| matches!(s, IdeaStatus::MuchWeaker | IdeaStatus::Weaker));
        let working = names(&|s| s == IdeaStatus::StillWorks);
        let mut summary = match &eval_if_passed {
            None => format!(
                "{me} was in check, so there was no choice of passing; {played} answers the check."
            ),
            Some(p) => format!(
                "Compared with {me} passing ({}), {played} gives {}.",
                p.describe_white(),
                judged.eval_after.white_pov(mover).describe_white()
            ),
        };
        if !stopped.is_empty() {
            summary.push_str(&format!(" It prevents {}.", stopped.join(", ")));
        }
        if !weakened.is_empty() {
            summary.push_str(&format!(" It weakens {}.", weakened.join(", ")));
        }
        if !working.is_empty() {
            summary.push_str(&format!(" It does not stop {}.", working.join(", ")));
        }
        if eval_if_passed.is_some() && ideas.is_empty() {
            summary.push_str(&format!(" {them} had no strong idea that it stops."));
        }
        Ok(MovePurpose {
            fen_before: before.to_string(),
            mover: color_name(mover),
            played_in_words: notation::line_in_words(before, &[mv]),
            played,
            verdict: judged.verdict,
            best: judged.best.clone(),
            eval_white_after_text: judged.eval_after.white_pov(mover).describe_white(),
            eval_white_if_passed_text: eval_if_passed.map(|s| s.describe_white()),
            opponent_ideas: ideas,
            summary,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_now_losing_idea_counts_as_prevented() {
        // WCh 2026 g6, 17.a3: 17...Nb4 was worth +2.31 to Black with a free
        // move; after a3 it is a blunder (18.axb4).
        assert_eq!(status(231, -379, Verdict::Blunder), IdeaStatus::NowLoses);
        // 17...Qd7 stays Black's best move but drops from +2.95 to +0.09.
        assert_eq!(status(295, 9, Verdict::Best), IdeaStatus::MuchWeaker);
        assert_eq!(status(120, 60, Verdict::Good), IdeaStatus::Weaker);
        assert_eq!(status(120, 100, Verdict::Best), IdeaStatus::StillWorks);
    }

    #[test]
    fn first_plies_counts_moves_not_numbers() {
        assert_eq!(
            first_plies("17... Nb4 18. Bd2 Nxa2+ 19. Kb1 a5", 3),
            "17... Nb4 18. Bd2 Nxa2+ …"
        );
        assert_eq!(first_plies("17... Nb4 18. Bd2", 6), "17... Nb4 18. Bd2");
    }
}
