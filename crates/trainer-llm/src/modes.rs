//! The two coaching modes: each is mode instructions plus a pre-computed
//! analysis bundle, so the model starts from the facts and needs few tool
//! calls. The bundle is computed here, never by the model.

use crate::tools::{engine_lines, EngineLines};
use cozy_chess::{Board, Color};
use serde::Serialize;
use trainer_core::analysis::{Analyzer, ThreatReport};
use trainer_core::engine::{color_name, Score};
use trainer_core::features::{self, Features};
use trainer_core::{plans, profile};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    CheckPlan,
    Explore(Color),
    /// The plans the good engine lines share (`candidate_plans`), for one side.
    Plans(Color),
}

#[derive(Serialize)]
pub struct Bundle {
    pub fen: String,
    pub side_to_move: &'static str,
    /// The side the user asked about.
    pub for_side: &'static str,
    /// Current position, from White's point of view.
    pub eval_white: Score,
    pub eval_text: String,
    /// Engine's best lines for the side to move in the real position.
    pub engine_lines: EngineLines,
    /// What the side NOT to move would play if the side to move passed:
    /// the opponent's threat. Absent when the side to move is in check.
    pub opponent_threat: Option<ThreatReport>,
    /// Only when `for_side` is not to move: its best lines if it had a free
    /// move (null move). Hypothetical — the other side really moves next.
    pub free_move_lines: Option<EngineLines>,
    pub features: Features,
    /// Positional facts (bishops, outposts, weak pawns, majorities, rooks)
    /// as sentences, from `profile::profile`.
    pub positional_facts: Vec<String>,
}

pub fn bundle(analyzer: &mut Analyzer, board: &Board, mode: Mode) -> Result<Bundle, String> {
    let stm = board.side_to_move();
    let for_side = match mode {
        Mode::CheckPlan => stm,
        Mode::Explore(c) | Mode::Plans(c) => c,
    };
    let lines = engine_lines(analyzer, board, 3)?;
    let best = lines.lines.first().ok_or("the engine returned no lines")?;
    let (eval_white, eval_text) = (best.eval_white, best.eval_text.clone());
    let opponent_threat = analyzer.threats(board).map_err(|e| e.to_string())?;
    let free_move_lines = match (for_side != stm, board.null_move()) {
        (true, Some(passed)) => Some(engine_lines(analyzer, &passed, 3)?),
        _ => None,
    };
    Ok(Bundle {
        fen: board.to_string(),
        side_to_move: color_name(stm),
        for_side: color_name(for_side),
        eval_white,
        eval_text,
        engine_lines: lines,
        opponent_threat,
        free_move_lines,
        features: features::features(board),
        positional_facts: profile::profile(board).facts,
    })
}

fn side(c: Color) -> &'static str {
    match c {
        Color::White => "White",
        Color::Black => "Black",
    }
}

pub fn instructions(mode: Mode, board: &Board) -> String {
    let stm = side(board.side_to_move());
    match mode {
        Mode::CheckPlan => format!(
            "Mode: CHECK MY PLAN for {stm} (the side to move).\n\
             1. Turn the user's idea into concrete {stm} moves (use legal_moves if unsure what is possible).\n\
             2. Call check_plan with those moves in the order the user intends, {stm}'s moves only. \
             If the idea can be read in more than one way, check each reading.\n\
             3. Start the answer with the verdict in one sentence (from verdict_text): is the idea \
             right, is the move order right? Then explain why, using the lines, threats, \
             features and positional_facts below and the check_plan result. If the move order is wrong, say which move \
             comes first and what goes wrong otherwise (the continuation).\n\
             If the user's plan is for the side not to move, say so and use opponent_threat instead.\n\
             Be brief: at most about 250 words."
        ),
        Mode::Explore(c) if c == board.side_to_move() => format!(
            "Mode: WHAT'S GOOD HERE for {stm} (the side to move).\n\
             Group the candidates in engine_lines into 2–3 ideas (plans), e.g. \"open the d-file \
             against the king\", naming the concrete moves and lines from the analysis that belong \
             to each idea and how they compare (eval_text). Mention what the opponent threatens \
             (opponent_threat) and the relevant features and positional_facts (they say which \
             pieces are good or bad and what the pawn structure offers; the engine lines say \
             whether it matters now). Call tools only for something the \
             analysis below does not answer. Be brief: at most about 250 words."
        ),
        Mode::Plans(c) => {
            let s = side(c);
            let free = if c == board.side_to_move() {
                String::new()
            } else {
                format!(
                    " {s} is NOT to move ({stm} moves next): these lines give {s} a free move \
                     (a null move), so say clearly that they show {s}'s ideas, not what happens next."
                )
            };
            format!(
                "Mode: PLANS for {s}.{free}\n\
                 The analysis below is candidate_plans: several engine lines within 0.5 pawns of \
                 the best, each followed for up to 12 plies; its `facts` sum it up. Explain it in \
                 this order:\n\
                 1. What the good lines share: shared_goals, shared_moves (with what each move does, \
                 from `purpose`) and shared_patterns (named plans with their routes). Say \
                 \"the good lines share …\", never \"the best plan is\".\n\
                 2. If there are several ideas, name each with its first moves and eval_text.\n\
                 3. What the opponent does in these lines (opponent_shared_moves, \
                 opponent_shared_patterns).\n\
                 If only one line is close to the best, say the position is concrete and give that \
                 line instead of a plan. If forced_mate is set, give the mate and nothing else. \
                 single_line_goals are move-order detail, not a plan. Write moves exactly as they \
                 appear below; never add a reason that the analysis does not give. Do not call \
                 candidate_plans again. Be brief: at most about 250 words."
            )
        }
        Mode::Explore(c) => {
            let s = side(c);
            format!(
                "Mode: WHAT'S GOOD HERE for {s}, who is NOT to move ({stm} moves next).\n\
                 free_move_lines show what {s} would play with a free move (a null move). Say \
                 clearly that this is hypothetical: these are {s}'s ideas and threats. Group them \
                 into 2–3 ideas with their concrete moves. Then say what {stm} will actually do \
                 (engine_lines), and whether it stops {s}'s ideas. Call tools only for something \
                 the analysis below does not answer. Be brief: at most about 250 words."
            )
        }
    }
}

/// The user turn for a mode: position context, instructions, bundle JSON and
/// the user's words.
pub fn message(
    context: &str,
    mode: Mode,
    board: &Board,
    bundle: &Bundle,
    user_text: &str,
) -> String {
    let json = serde_json::to_string(bundle).unwrap_or_default();
    let mut m = format!(
        "{context}\n{}\n\nPre-computed analysis (from the engine and code, trust it):\n{json}\n",
        instructions(mode, board)
    );
    if !user_text.is_empty() {
        m.push_str(&format!("\nUser: {user_text}\n"));
    }
    m
}

/// The user turn for a mode, with its analysis computed here: the bundle,
/// or for `Plans` the `candidate_plans` result (~35 s at depth 20).
pub fn compose(
    analyzer: &mut Analyzer,
    context: &str,
    mode: Mode,
    board: &Board,
    user_text: &str,
) -> Result<String, String> {
    let Mode::Plans(c) = mode else {
        let b = bundle(analyzer, board, mode)?;
        return Ok(message(context, mode, board, &b, user_text));
    };
    let plans = analyzer
        .candidate_plans(board, c, plans::PLAN_LIMIT)
        .map_err(|e| e.to_string())?;
    let json = serde_json::to_string(&plans).unwrap_or_default();
    let mut m = format!(
        "{context}\n{}\n\nPre-computed analysis (from the engine and code, trust it):\n{json}\n",
        instructions(mode, board)
    );
    if !user_text.is_empty() {
        m.push_str(&format!("\nUser: {user_text}\n"));
    }
    Ok(m)
}

/// "Explain this mistake": the classifier's facts about one move, and what
/// the move changed in pins and loose pieces, judged for the mover.
#[derive(Serialize)]
pub struct MistakeBundle {
    pub fen_before: String,
    pub mistake: trainer_core::mistakes::MistakeAnalysis,
    pub changes: Vec<features::Change>,
}

pub fn mistake_bundle(
    analyzer: &mut Analyzer,
    before: &Board,
    mv: cozy_chess::Move,
) -> Result<MistakeBundle, String> {
    let (_, mistake) = analyzer
        .classify_mistake(before, mv)
        .map_err(|e| e.to_string())?;
    Ok(mistake_bundle_from(before, mv, mistake))
}

pub fn mistake_bundle_from(
    before: &Board,
    mv: cozy_chess::Move,
    mistake: trainer_core::mistakes::MistakeAnalysis,
) -> MistakeBundle {
    let mut after = before.clone();
    after.play(mv);
    let changes = features::changes(
        &features::features(before),
        &features::features(&after),
        before.side_to_move(),
        &mistake.played,
    );
    MistakeBundle {
        fen_before: before.to_string(),
        mistake,
        changes,
    }
}

pub fn mistake_instructions(b: &MistakeBundle) -> String {
    let m = &b.mistake;
    let (played, mover) = (&m.played, side_of(m.mover));
    format!(
        "Mode: EXPLAIN THIS MOVE: {played} by {mover}, judged a {verdict} by the engine.\n\
         The analysis below was computed by the engine and code. `kinds` says what went wrong and \
         `facts` says it in sentences: explain those facts, in this order:\n\
         1. One sentence: what kind of mistake it was (from kinds/facts), naming {played}.\n\
         2. What goes wrong after it: walk through played_line using played_line_in_words.\n\
         3. What was better ({best}) and why, from best_line / best_line_in_words.\n\
         4. If kinds has ignores_threat: say what the threat was and that it existed before the \
         move. If creates_problem: say what the move itself allowed.\n\
         `changes` lists what the move changed in pins and loose pieces, each judged for \
         {mover} (for_mover). Only a change marked \"worse\" can be part of why the move was bad; \
         a \"better\" change is something the move achieved — never present it as the problem. \
         If no change is \"worse\", the reason is in the lines (what the better line achieves), \
         not in a static feature: say so.\n\
         For positional or worse_despite_material: do not claim material is won or lost beyond \
         what the facts say; say what the lines show.\n\
         Never state a move, capture, threat or evaluation that is not in this analysis or a tool \
         result. Refer to the sides as White and Black. Be brief: at most about 200 words.",
        verdict = format!("{:?}", m.verdict).to_lowercase(),
        best = m.best,
    )
}

fn side_of(name: &str) -> &'static str {
    if name.eq_ignore_ascii_case("white") {
        "White"
    } else {
        "Black"
    }
}

/// The user turn for "explain this move".
pub fn mistake_message(context: &str, b: &MistakeBundle, user_text: &str) -> String {
    let json = serde_json::to_string(b).unwrap_or_default();
    let mut m = format!(
        "{context}\n{}\n\nPre-computed analysis (from the engine and code, trust it):\n{json}\n",
        mistake_instructions(b)
    );
    if !user_text.is_empty() {
        m.push_str(&format!("\nUser: {user_text}\n"));
    }
    m
}

/// "Why did you play this?" (play mode, after a `?` or `??`): the player's
/// reasons are checked claim by claim (`check_claims`), then set against
/// the classifier's facts about the move.
pub fn why_instructions(b: &MistakeBundle) -> String {
    let m = &b.mistake;
    let (played, mover) = (&m.played, side_of(m.mover));
    format!(
        "Mode: WHY DID YOU PLAY IT: the player ({mover}) played {played}, judged a {verdict} by \
         the engine. The coach asked what they were trying to achieve; their answer is below.\n\
         1. Call check_claims (omit `move`: it is {played}) with the ideas the player stated, one \
         claim per idea; add none they did not state. If no idea fits a claim kind, skip the call \
         and say their idea cannot be checked.\n\
         2. What was right in their thinking (claims true or partly), then what was not (false), \
         from the evidence only.\n\
         3. Why {played} was still a {verdict}: from `kinds`, `facts` and played_line_in_words in \
         the analysis below.\n\
         4. What was better ({best}) and why, from best_line / best_line_in_words.\n\
         `changes` lists what the move changed in pins and loose pieces, judged for {mover}: only \
         a \"worse\" change can be part of the problem.\n\
         The opponent has not replied yet: describe the lines as what would follow, not as \
         what happened. Speak to the player as \"you\". Never state a move, capture, threat or evaluation that \
         is not in this analysis or a tool result. Be brief and plain: at most about 200 words.",
        verdict = format!("{:?}", m.verdict).to_lowercase(),
        best = m.best,
    )
}

/// The user turn for "why did you play this?".
pub fn why_message(context: &str, b: &MistakeBundle, user_text: &str) -> String {
    let json = serde_json::to_string(b).unwrap_or_default();
    format!(
        "{context}\n{}\n\nPre-computed analysis (from the engine and code, trust it):\n{json}\n\n\
         The player's answer: {user_text}\n",
        why_instructions(b)
    )
}

/// Tokens of one explanation (a marked move or a stretch) in a fresh
/// conversation, for "Explain all"'s estimate: a little above the largest
/// bench averages (glm-5p3-flash stretches: 3.5k prompt + 1.8k completion;
/// mistakes on four models: 3.1–3.8k + 0.5–1.7k).
pub const EXPLANATION_TOKENS: crate::provider::Usage = crate::provider::Usage {
    prompt_tokens: 4000,
    completion_tokens: 1800,
    cached_prompt_tokens: 0,
    reasoning_tokens: 0,
};

/// "Explain this stretch": several moves of one side that each lost little
/// but together gave a lot away (`trainer_core::drift`).
pub fn drift_instructions(r: &trainer_core::drift::DriftReport) -> String {
    let side = side_of(r.side);
    format!(
        "Mode: EXPLAIN THIS STRETCH: {side}'s moves {moves}. No single move is the problem; \
         together they gave away {loss:.2} pawns.\n\
         The analysis below was computed by the engine and code. Explain it in this order:\n\
         1. One or two sentences from loss_text, eval_start_text and eval_end_text: the stretch as \
         a whole cost the advantage, not one move.\n\
         2. What {side} was doing, as a plan: played_plan (piece routes, regions, pawn moves) and \
         played_line_in_words.\n\
         3. What the engine wanted from the same position: engine_line, engine_plan and \
         engine_line_in_words; say how it differs, using comparison_text.\n\
         4. Why the engine's plan is better — only from these facts (the lines, \
         opponent_threat_at_start, the evals). If the facts do not show why, say that the engine \
         prefers it by this much and give its line; do not invent reasons.\n\
         Use `move_purpose` or other tools only for something the analysis does not answer. \
         Never state a move, capture, threat or evaluation that is not in this analysis or a tool \
         result, and do not describe geometry yourself. Refer to the sides as White and Black. \
         Be brief: at most about 250 words.",
        moves = r.played_moves,
        loss = r.window.loss_cp as f64 / 100.0,
    )
}

/// "What were you doing over these moves?" (play mode, after a stretch of
/// slow drift): the player's own account set against what the moves did
/// and what the engine wanted.
pub fn drift_why_instructions(r: &trainer_core::drift::DriftReport) -> String {
    let side = side_of(r.side);
    format!(
        "Mode: WHAT WERE YOU DOING: the player ({side}) played {moves}. No single move was a \
         mistake, but together they gave away {loss:.2} pawns. The coach asked what they were \
         trying to do over these moves; their answer is below.\n\
         1. Compare what they say with what the moves did: played_plan (piece routes, regions, \
         pawn moves) and played_line_in_words. Say plainly where it matches and where it does not.\n\
         2. What the engine wanted from the same position: engine_line, engine_plan, \
         engine_line_in_words and comparison_text.\n\
         3. Why the engine's way is better — only from these facts (the lines, \
         opponent_threat_at_start, the evals). If they do not show why, say the engine prefers it \
         by this much; do not invent reasons.\n\
         If the player names a concrete idea (an attack, a trade, a follow-up), you may check it \
         with check_claims on the stretch's last move (omit `move`). Speak to the player as \
         \"you\". Never state a move, capture, threat or evaluation that is not in this analysis \
         or a tool result. Be brief and plain: at most about 250 words.",
        moves = r.played_moves,
        loss = r.window.loss_cp as f64 / 100.0,
    )
}

/// The user turn for "what were you doing over these moves?".
pub fn drift_why_message(
    context: &str,
    r: &trainer_core::drift::DriftReport,
    user_text: &str,
) -> String {
    let json = serde_json::to_string(r).unwrap_or_default();
    format!(
        "{context}\n{}\n\nPre-computed analysis (from the engine and code, trust it):\n{json}\n\n\
         The player's answer: {user_text}\n",
        drift_why_instructions(r)
    )
}

/// The user turn for "explain this stretch".
pub fn drift_message(
    context: &str,
    r: &trainer_core::drift::DriftReport,
    user_text: &str,
) -> String {
    let json = serde_json::to_string(r).unwrap_or_default();
    let mut m = format!(
        "{context}\n{}\n\nPre-computed analysis (from the engine and code, trust it):\n{json}\n",
        drift_instructions(r)
    );
    if !user_text.is_empty() {
        m.push_str(&format!("\nUser: {user_text}\n"));
    }
    m
}

/// One saved explanation for the key-moments summary: the moment ("23.
/// Qg4??", "6... Nbd7 – 9... Nb6"), its kind, the evaluations around it
/// (worded by the caller from saved engine evals) and the answer text.
#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub struct SummaryItem {
    pub moment: String,
    /// `mistake` or `drift`.
    pub kind: String,
    pub eval_before_text: Option<String>,
    pub eval_after_text: Option<String>,
    pub explanation: String,
}

pub const SUMMARY_INSTRUCTIONS: &str = "Mode: KEY MOMENTS OF THE GAME.\n\
Below are the explanations already given for this game's key moments (marked mistakes \
and stretches of slow drift), in game order, each with the evaluation before and after \
it. Write a short summary of how the game was decided:\n\
1. 3–6 bullet points in game order, one per moment that mattered most (leave out moments \
that changed little), each naming the moment and saying in one sentence what happened \
there, taken from its explanation.\n\
2. One closing sentence: which moment decided the game, judged by the evaluations.\n\
Use only what the explanations and evaluations below say: no new moves, lines, threats, \
plans or evaluations, and no tools. Refer to the sides as White and Black. At most about \
200 words.";

/// The user turn for the key-moments summary.
pub fn summary_message(context: &str, items: &[SummaryItem]) -> String {
    let json = serde_json::to_string(items).unwrap_or_default();
    format!("{context}\n{SUMMARY_INSTRUCTIONS}\n\nSaved explanations (in game order):\n{json}\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use trainer_core::analysis::Verdict;
    use trainer_core::mistakes::{classify, MistakeInput};
    use trainer_core::notation;

    #[test]
    fn plans_for_the_side_not_to_move_say_it_is_a_free_move() {
        let b: Board = "r1bqrnk1/pp2bppp/2p2n2/3p2B1/3P4/2NBPN2/PPQ2PPP/R4RK1 w - - 8 11"
            .parse()
            .unwrap();
        let own = instructions(Mode::Plans(Color::White), &b);
        assert!(own.contains("PLANS for White.") && !own.contains("free move"));
        let other = instructions(Mode::Plans(Color::Black), &b);
        assert!(other.contains("Black is NOT to move") && other.contains("free move"));
        assert!(other.contains("never \"the best plan is\""));
    }

    #[test]
    fn mistake_message_carries_the_facts_and_names_the_move() {
        // 2...Qg5?? 3.Nxg5: the queen is lost.
        let before: Board = "rnbqkbnr/pppp1ppp/8/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R b KQkq - 1 2"
            .parse()
            .unwrap();
        let mv = notation::parse_san(&before, "Qg5").unwrap();
        let mut after = before.clone();
        after.play(mv);
        let reply = notation::parse_line(&after, "Nxg5").unwrap().0;
        let best = notation::parse_line(&before, "Nc6 Bb5").unwrap().0;
        let mistake = classify(&MistakeInput {
            board: &before,
            played: mv,
            reply_line: &reply,
            best_line: &best,
            eval_after: Score::Cp(-900),
            best_eval: Score::Cp(-30),
            verdict: Verdict::Blunder,
            threat: None,
        });
        let b = mistake_bundle_from(&before, mv, mistake);
        let m = mistake_message("Game: test", &b, "why?");
        assert!(
            m.contains("EXPLAIN THIS MOVE: 2... Qg5 by Black, judged a blunder"),
            "{m}"
        );
        assert!(
            m.contains("\"kinds\":[\"loses_material\",\"hangs_moved_piece\"]"),
            "{m}"
        );
        assert!(m.contains("The queen that moved to g5 is taken"), "{m}");
        assert!(m.trim_end().ends_with("User: why?"));
    }
}
