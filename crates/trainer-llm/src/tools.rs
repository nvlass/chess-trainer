//! Tool schemas over `trainer-core` and their dispatch. Every chess fact the
//! model sees comes from here.

use crate::provider::ToolSpec;
use cozy_chess::{Board, Color, Move, Square};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use trainer_core::analysis::Analyzer;
use trainer_core::engine::{color_name, Score};
use trainer_core::{features, notation, plans, profile};

const AFTER_MOVES: &str = "Optional. Moves (SAN, space-separated) to play from the current \
position first; the tool then examines the resulting position. Omit to use the current position.";

pub fn specs() -> Vec<ToolSpec> {
    let after = json!({"type": "string", "description": AFTER_MOVES});
    vec![
        ToolSpec {
            name: "engine_lines",
            description: "Engine's best lines (principal variations) for a position. \
                eval_white is from White's point of view; eval_text says the same in words. \
                material_after_line is the material once the whole line is played.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "count": {"type": "integer", "minimum": 1, "maximum": 5,
                              "description": "How many lines (default 3)."},
                    "after_moves": after,
                },
            }),
        },
        ToolSpec {
            name: "judge_move",
            description: "How good is one move for the side to move, compared with the engine's \
                best? eval_after and best_eval are from the mover's point of view. \
                continuation is the engine's reply line after the move (the refutation if it \
                is a mistake).",
            parameters: json!({
                "type": "object",
                "properties": {
                    "move": {"type": "string", "description": "The move in SAN, e.g. Nf3 or O-O."},
                    "after_moves": after,
                },
                "required": ["move"],
            }),
        },
        ToolSpec {
            name: "test_line",
            description: "Play a sequence of moves (both sides, alternating, starting with the \
                side to move) from the current position and evaluate where it ends. \
                Use this to test a plan. Evals are from White's point of view. \
                move_checks judges every move of the line against the engine. If `warning` \
                is present, a move in the line (often the opponent's reply you chose) is a \
                mistake: the final eval depends on it and is NOT the value of the plan. \
                Report the warning and the eval with the engine's move instead.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "moves": {"type": "string", "description": "SAN, space-separated, e.g. \"Nf3 Nc6 d4\"."},
                },
                "required": ["moves"],
            }),
        },
        ToolSpec {
            name: "threats",
            description: "What would the opponent do if the side to move passed (null move)? \
                Shows the opponent's threat, or equivalently what the side NOT to move would \
                play with a free tempo. Evals are from White's point of view.",
            parameters: json!({
                "type": "object",
                "properties": {"after_moves": after},
            }),
        },
        ToolSpec {
            name: "move_purpose",
            description: "What does a move do, in the chess sense of \"prevents\" or \"stops\"? \
                Compares the move with its side passing: lists the opponent's ideas that a free \
                move would have allowed and what becomes of each after the move (not_possible, \
                now_loses = still legal but a mistake, much_weaker, weaker, still_works), with \
                lines. Use it for \"why was X played\", \"what does X prevent\", \"is X \
                against Y\". Omit `move` to examine the move just played (the one that led to \
                the current position): its purpose is about the position BEFORE it.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "move": {"type": "string", "description": "Optional. A move for the side to move now (SAN), to ask what it would do. Omit for the move just played."},
                    "after_moves": {"type": "string", "description": "Optional, only with `move`: moves (SAN) to play from the current position first."},
                },
            }),
        },
        ToolSpec {
            name: "check_claims",
            description: "Check what the player says a move was for, claim by claim: \"I \
                played Ng5 to attack f7 and stop ...Nxe4\". Turn their words into typed claims \
                (one per idea; do not add ideas they did not state) and judge nothing yourself: \
                each claim comes back true / partly / false / unclear with the evidence, and \
                the move itself is judged too (a claim can be true and the move still a \
                mistake). Word the critique from the verdicts and evidence only. An idea that \
                fits none of the kinds (\"to confuse him\") cannot be checked: say so, do \
                not judge it. Omit `move` for the move just played.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "move": {"type": "string", "description": "Optional. A move for the side to move now (SAN) the player intends. Omit for the move just played."},
                    "after_moves": {"type": "string", "description": "Optional, only with `move`: moves (SAN) to play from the current position first."},
                    "claims": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "kind": {"type": "string", "enum": ["attack", "defend", "prevent", "trade", "plan", "develop", "structure"], "description": "develop: \"develop my knight\", \"get my pieces out\", \"castle to bring the rook\"; needs no other field."},
                                "target": {"type": "string", "description": "attack/defend: the square, e.g. \"f7\" (for a piece: its square)."},
                                "opponent_move": {"type": "string", "description": "prevent: the opponent's move (SAN) the move is meant to stop, e.g. \"Nb4\"."},
                                "piece": {"type": "string", "description": "trade: square of the mover's piece to give, e.g. \"d3\" (before the move, if the move itself is the capture: g5 for Bxf6)."},
                                "for_piece": {"type": "string", "description": "trade: square of the opponent's piece to get for it."},
                                "moves": {"type": "string", "description": "plan: the mover's own next moves after this one (SAN), without the opponent's replies, e.g. \"Rd1 Rxd7\"."},
                                "goal": {"type": "string", "enum": ["passed_pawn", "open_file", "rook_on_open_file", "outpost", "rook_on_seventh", "doubled_rooks", "pawn_majority", "isolated_pawn", "backward_pawn", "bad_bishop"], "description": "structure: the positional goal."},
                                "whose": {"type": "string", "enum": ["mine", "theirs"], "description": "structure, optional: whose passed pawn / weakness. Default: weaknesses (isolated, backward pawn, bad bishop) are the opponent's, the rest the mover's. \"Fix my isolated pawn\" = isolated_pawn + mine."},
                                "where": {"type": "string", "description": "structure, optional: a file (\"c\"), square (\"d5\"), wing (\"queenside\") or bishop colour (\"light\")."},
                            },
                            "required": ["kind"],
                        },
                    },
                },
                "required": ["claims"],
            }),
        },
        ToolSpec {
            name: "position_features",
            description: "Static facts, no evaluation: material, loose (undefended or \
                insufficiently defended) pieces, pins, open/half-open files, pawn structure \
                (passed, isolated, doubled), king safety.",
            parameters: json!({
                "type": "object",
                "properties": {"after_moves": after},
            }),
        },
        ToolSpec {
            name: "position_profile",
            description: "Positional facts as a strong player sees them, no evaluation: \
                good and bad bishops (own pawns fixed on its colour), bishop pair, \
                outposts (squares an own pawn defends that no enemy pawn can attack) and \
                pieces on them, passive knights/bishops, undeveloped pieces, backward \
                pawns, pawn islands, wing majorities and candidate passed pawns, rooks on \
                open/half-open files and the 7th, doubled rooks, opposite-coloured \
                bishops. `facts` has each as a sentence. Whether a feature matters is \
                for the engine to say.",
            parameters: json!({
                "type": "object",
                "properties": {"after_moves": after},
            }),
        },
        ToolSpec {
            name: "candidate_plans",
            description: "Plans in human terms, from several engine lines rather than one: \
                the lines within 0.5 pawns of the best (depth 20), each followed for up \
                to 12 plies with a fresh search every 4, and what each line changes \
                (trades, passed pawns, outposts reached, open files taken, bad bishops \
                traded, ...). `shared_goals` = goals reached by 2+ good lines: that is \
                the plan. `single_line_goals` are move-order detail, not a plan. Say \
                \"the good lines share ...\", never \"the best plan is\". Slow (about 20 \
                seconds): use it for \"what is the plan here\", not for tactics. \
                `side` = the other side gives its plans with a free move.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "side": {"type": "string", "enum": ["white", "black"], "description": "Optional. Default: the side to move."},
                    "after_moves": after,
                },
            }),
        },
        ToolSpec {
            name: "trade_value",
            description: "What trading one piece for another is worth, e.g. \"trade my bad \
                bishop\" or \"swap off his good knight\": the eval with both pieces taken off \
                the board against the eval now, for the side giving `piece`. Hypothetical (it \
                measures the pieces, not how to trade them). Refused when the position is not \
                quiet (a check or a loose piece): then the tactics matter more. If \
                `loose_without` is not empty, part of the difference is that loose piece; say \
                so. Use verdict_text.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "piece": {"type": "string", "description": "Square of the piece given, e.g. \"d3\"."},
                    "for_piece": {"type": "string", "description": "Square of the opponent's piece taken for it, e.g. \"c8\"."},
                    "after_moves": after,
                },
                "required": ["piece", "for_piece"],
            }),
        },
        ToolSpec {
            name: "pawn_ending",
            description: "Would the pawn ending be good? Every piece except kings and pawns \
                taken off the board, evaluated with White to move and with Black to move \
                (who moves first often decides a pawn ending). For \"trade everything \
                off\" or \"go into the king and pawn ending\". Hypothetical: it does not say \
                how to get there. Use verdict_text.",
            parameters: json!({
                "type": "object",
                "properties": {"after_moves": after},
            }),
        },
        ToolSpec {
            name: "check_plan",
            description: "Check a plan for the side to move: give that side's own intended \
                moves in order, WITHOUT the opponent's replies (e.g. \"Rd1 Rxd7\"). The first \
                move must be legal now. Judges the first move against the engine and finds plan \
                moves inside the engine's own line, so it can tell \"right idea, wrong move \
                order\" apart from a wrong idea. verdict_text states the result in words.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "plan_moves": {"type": "string", "description": "SAN, space-separated, side to move only."},
                    "after_moves": after,
                },
                "required": ["plan_moves"],
            }),
        },
        ToolSpec {
            name: "legal_moves",
            description: "Legal moves in SAN, optionally only those of the piece on one square. \
                Use this to turn an idea (\"bring the knight to the kingside\") into concrete \
                moves before testing them.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "from_square": {"type": "string", "description": "Optional, e.g. \"g1\"."},
                    "after_moves": after,
                },
            }),
        },
    ]
}

#[derive(Deserialize)]
struct AfterArgs {
    #[serde(default)]
    after_moves: Option<String>,
}

#[derive(Deserialize)]
struct LinesArgs {
    #[serde(default)]
    count: Option<usize>,
    #[serde(default)]
    after_moves: Option<String>,
}

#[derive(Deserialize)]
struct JudgeArgs {
    #[serde(rename = "move")]
    mv: String,
    #[serde(default)]
    after_moves: Option<String>,
}

#[derive(Deserialize)]
struct PurposeArgs {
    #[serde(default, rename = "move")]
    mv: Option<String>,
    #[serde(default)]
    after_moves: Option<String>,
}

#[derive(Deserialize)]
struct ClaimsArgs {
    #[serde(default, rename = "move")]
    mv: Option<String>,
    #[serde(default)]
    after_moves: Option<String>,
    /// Read one by one, so a malformed claim comes back `unclear` instead
    /// of failing the call (a model then retried the same call five times).
    claims: Vec<Value>,
}

#[derive(Deserialize)]
struct LineArgs {
    moves: String,
}

#[derive(Deserialize)]
struct LegalArgs {
    #[serde(default)]
    from_square: Option<String>,
    #[serde(default)]
    after_moves: Option<String>,
}

#[derive(Deserialize)]
struct PlansArgs {
    side: Option<String>,
    #[serde(default)]
    after_moves: Option<String>,
}

#[derive(Deserialize)]
struct TradeArgs {
    piece: String,
    for_piece: String,
    #[serde(default)]
    after_moves: Option<String>,
}

/// A square from the model: "d3", or a piece with its square ("Bd3").
fn square_arg(s: &str) -> Result<Square, String> {
    let t = s.trim();
    t.get(t.len().saturating_sub(2)..)
        .and_then(|x| x.to_ascii_lowercase().parse().ok())
        .ok_or_else(|| format!("'{s}' is not a square: give one like \"d3\""))
}

#[derive(Deserialize)]
struct PlanArgs {
    plan_moves: String,
    #[serde(default)]
    after_moves: Option<String>,
}

#[derive(Serialize)]
pub struct EngineLine {
    pub rank: usize,
    pub eval_white: Score,
    pub eval_text: String,
    pub material_after_line: features::MaterialBalance,
    pub depth: u32,
    pub line: String,
    /// First moves of `line` in words ("13. Rxd7: White rook d1 takes knight on d7").
    pub line_in_words: Vec<String>,
}

#[derive(Serialize)]
pub struct EngineLines {
    pub fen: String,
    pub side_to_move: &'static str,
    pub lines: Vec<EngineLine>,
}

/// Top `count` (1–5) engine lines with White-POV evals in numbers and words.
pub fn engine_lines(
    analyzer: &mut Analyzer,
    b: &Board,
    count: usize,
) -> Result<EngineLines, String> {
    if notation::legal_moves(b).is_empty() {
        return Err("no legal moves: the game is over in this position".into());
    }
    let res = analyzer
        .analyse(b, count.clamp(1, 5))
        .map_err(|e| e.to_string())?;
    Ok(EngineLines {
        fen: res.fen,
        side_to_move: res.side_to_move,
        lines: res
            .lines
            .into_iter()
            .map(|l| {
                let eval_white = l.score.white_pov(b.side_to_move());
                EngineLine {
                    rank: l.rank,
                    eval_white,
                    eval_text: eval_white.describe_white(),
                    material_after_line: features::material_after(b, &l.moves),
                    depth: l.depth,
                    line: l.san,
                    line_in_words: notation::line_in_words(b, &l.moves),
                }
            })
            .collect(),
    })
}

fn args<T: DeserializeOwned>(raw: &str) -> Result<T, String> {
    let raw = if raw.trim().is_empty() { "{}" } else { raw };
    serde_json::from_str(raw).map_err(|e| format!("bad arguments: {e}"))
}

/// Small models sometimes send placeholders instead of omitting a field.
fn given(s: &Option<String>) -> Option<&str> {
    let s = s.as_deref()?.trim();
    match s.to_ascii_lowercase().as_str() {
        "" | "none" | "null" | "-" => None,
        _ => Some(s),
    }
}

fn reach(board: &Board, after: &Option<String>) -> Result<Board, String> {
    match given(after) {
        None => Ok(board.clone()),
        Some(line) => notation::parse_line(board, line)
            .map(|(_, end)| end)
            .map_err(|e| format!("after_moves: {e}")),
    }
}

fn to_value<T: Serialize>(v: &T) -> Result<Value, String> {
    serde_json::to_value(v).map_err(|e| e.to_string())
}

/// Tools that need no engine.
fn run_static(board: &Board, name: &str, raw: &str) -> Option<Result<Value, String>> {
    let r = match name {
        "position_features" => args::<AfterArgs>(raw)
            .and_then(|a| reach(board, &a.after_moves))
            .and_then(|b| to_value(&features::features(&b))),
        "position_profile" => args::<AfterArgs>(raw)
            .and_then(|a| reach(board, &a.after_moves))
            .and_then(|b| to_value(&profile::profile(&b))),
        "legal_moves" => args::<LegalArgs>(raw).and_then(|a| {
            let b = reach(board, &a.after_moves)?;
            let from = match given(&a.from_square) {
                None => None,
                Some(s) => Some(
                    s.to_ascii_lowercase()
                        .parse::<Square>()
                        .map_err(|_| format!("bad square '{s}'"))?,
                ),
            };
            let mut moves: Vec<String> = notation::legal_moves(&b)
                .into_iter()
                .filter(|m| from.is_none_or(|f| m.from == f))
                .map(|m| notation::san(&b, m))
                .collect();
            moves.sort();
            Ok(json!({
                "fen": b.to_string(),
                "side_to_move": color_name(b.side_to_move()),
                "moves": moves,
            }))
        }),
        _ => return None,
    };
    Some(r)
}

/// Run tool `name` with the model's raw JSON `arguments` against `board`.
/// Always returns JSON text; failures become `{"error": …}` so the model can
/// correct itself.
pub fn run(analyzer: &mut Analyzer, board: &Board, name: &str, raw: &str) -> String {
    run_with(analyzer, board, None, name, raw)
}

/// `run`, also knowing the move that led to `board` (and the position before
/// it), for questions about the move just played.
pub fn run_with(
    analyzer: &mut Analyzer,
    board: &Board,
    last: Option<(&Board, Move)>,
    name: &str,
    raw: &str,
) -> String {
    let result = run_static(board, name, raw).unwrap_or_else(|| match name {
        "move_purpose" => args::<PurposeArgs>(raw).and_then(|a| {
            let (before, mv) = match given(&a.mv) {
                Some(san) => {
                    let b = reach(board, &a.after_moves)?;
                    let mv = notation::parse_move(&b, san).map_err(|e| e.to_string())?;
                    (b, mv)
                }
                None => {
                    let (b, mv) =
                        last.ok_or("no move has been played before this position: give `move`")?;
                    (b.clone(), mv)
                }
            };
            to_value(
                &analyzer
                    .move_purpose(&before, mv)
                    .map_err(|e| e.to_string())?,
            )
        }),
        "check_claims" => args::<ClaimsArgs>(raw).and_then(|a| {
            let (before, mv) = match given(&a.mv) {
                Some(san) => {
                    let b = reach(board, &a.after_moves)?;
                    let mv = notation::parse_move(&b, san).map_err(|e| e.to_string())?;
                    (b, mv)
                }
                None => {
                    let (b, mv) =
                        last.ok_or("no move has been played before this position: give `move`")?;
                    (b.clone(), mv)
                }
            };
            let mut claims = Vec::new();
            let mut unreadable = Vec::new();
            for raw in a.claims {
                match serde_json::from_value::<trainer_core::claims::Claim>(raw.clone()) {
                    Ok(c) => claims.push(c),
                    Err(e) => unreadable.push(trainer_core::claims::ClaimResult {
                        claim: raw.to_string(),
                        kind: "unreadable",
                        verdict: trainer_core::claims::Truth::Unclear,
                        evidence: format!(
                            "This claim could not be read ({e}), so it was not checked; do not \
                             retry it. Say the idea cannot be checked."
                        ),
                    }),
                }
            }
            let mut check = analyzer
                .check_claims(&before, mv, &claims)
                .map_err(|e| e.to_string())?;
            check.claims.extend(unreadable);
            to_value(&check)
        }),
        "engine_lines" => args::<LinesArgs>(raw).and_then(|a| {
            let b = reach(board, &a.after_moves)?;
            to_value(&engine_lines(analyzer, &b, a.count.unwrap_or(3))?)
        }),
        "judge_move" => args::<JudgeArgs>(raw).and_then(|a| {
            let b = reach(board, &a.after_moves)?;
            let mv = notation::parse_move(&b, &a.mv).map_err(|e| e.to_string())?;
            to_value(&analyzer.judge_move(&b, mv).map_err(|e| e.to_string())?)
        }),
        "candidate_plans" => args::<PlansArgs>(raw).and_then(|a| {
            let b = reach(board, &a.after_moves)?;
            let side = match a.side.as_deref().map(str::to_ascii_lowercase).as_deref() {
                None | Some("") => b.side_to_move(),
                Some("white") => Color::White,
                Some("black") => Color::Black,
                Some(other) => return Err(format!("side must be white or black, not '{other}'")),
            };
            to_value(
                &analyzer
                    .candidate_plans(&b, side, plans::PLAN_LIMIT)
                    .map_err(|e| e.to_string())?,
            )
        }),
        "trade_value" => args::<TradeArgs>(raw).and_then(|a| {
            let b = reach(board, &a.after_moves)?;
            to_value(
                &analyzer
                    .trade_value(&b, square_arg(&a.piece)?, square_arg(&a.for_piece)?)
                    .map_err(|e| e.to_string())?,
            )
        }),
        "pawn_ending" => args::<AfterArgs>(raw).and_then(|a| {
            let b = reach(board, &a.after_moves)?;
            to_value(&analyzer.pawn_ending(&b).map_err(|e| e.to_string())?)
        }),
        "check_plan" => args::<PlanArgs>(raw).and_then(|a| {
            let b = reach(board, &a.after_moves)?;
            to_value(
                &analyzer
                    .check_plan(&b, &a.plan_moves)
                    .map_err(|e| e.to_string())?,
            )
        }),
        "test_line" => args::<LineArgs>(raw).and_then(|a| {
            to_value(
                &analyzer
                    .test_line(board, &a.moves)
                    .map_err(|e| e.to_string())?,
            )
        }),
        "threats" => args::<AfterArgs>(raw).and_then(|a| {
            let b = reach(board, &a.after_moves)?;
            match analyzer.threats(&b).map_err(|e| e.to_string())? {
                Some(t) => to_value(&t),
                None => Ok(json!({
                    "in_check": true,
                    "note": "the side to move is in check, so passing is impossible",
                })),
            }
        }),
        other => Err(format!("unknown tool '{other}'")),
    });
    match result {
        Ok(v) => v.to_string(),
        Err(e) => json!({ "error": e }).to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_s(fen: &str, name: &str, raw: &str) -> Value {
        let b: Board = fen.parse().unwrap();
        let r = run_static(&b, name, raw).expect("static tool");
        match r {
            Ok(v) => v,
            Err(e) => json!({ "error": e }),
        }
    }

    const START: &str = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";

    #[test]
    fn legal_moves_from_square() {
        let v = run_s(START, "legal_moves", r#"{"from_square":"G1"}"#);
        assert_eq!(v["moves"], json!(["Nf3", "Nh3"]));
        assert_eq!(v["side_to_move"], "white");
    }

    #[test]
    fn after_moves_reaches_the_derived_position() {
        let v = run_s(
            START,
            "legal_moves",
            r#"{"after_moves":"e4 e5 Nf3 Nc6 Bc4 Nf6","from_square":"e1"}"#,
        );
        assert_eq!(v["moves"], json!(["Ke2", "Kf1", "O-O"]));
    }

    #[test]
    fn bad_input_becomes_an_error_for_the_model() {
        let v = run_s(START, "legal_moves", r#"{"after_moves":"e5"}"#);
        assert!(v["error"].as_str().unwrap().starts_with("after_moves:"));
        let v = run_s(START, "position_features", "not json");
        assert!(v["error"].as_str().unwrap().starts_with("bad arguments"));
        let v = run_s(
            START,
            "legal_moves",
            r#"{"after_moves":"None","from_square":"null"}"#,
        );
        assert_eq!(v["moves"].as_array().unwrap().len(), 20);
        // Empty argument strings are treated as {}.
        let v = run_s(START, "position_features", "");
        assert_eq!(v["side_to_move"], "white");
    }

    #[test]
    fn features_see_the_hanging_piece() {
        // Black knight on e5 attacked by the f3 knight, defended by nothing.
        let fen = "rnbqkb1r/pppp1ppp/8/4n3/4P3/5N2/PPPP1PPP/RNBQKB1R w KQkq - 0 1";
        let v = run_s(fen, "position_features", "{}");
        let loose = v["loose_pieces"].as_array().unwrap();
        assert!(loose
            .iter()
            .any(|l| l["color"] == "black" && l["piece"].as_str().unwrap().contains("e5")));
    }

    #[test]
    fn profile_after_moves() {
        // French Advance reached from the start: Black's c8 bishop is bad.
        let v = run_s(
            START,
            "position_profile",
            r#"{"after_moves":"e4 e6 d4 d5 e5 c5"}"#,
        );
        let facts = v["facts"].as_array().unwrap();
        assert!(
            facts.iter().any(|f| f
                .as_str()
                .unwrap()
                .starts_with("The Black bishop c8 is a bad bishop")),
            "{facts:?}"
        );
    }

    #[test]
    fn every_spec_has_an_object_schema() {
        for s in specs() {
            assert_eq!(s.parameters["type"], "object", "{}", s.name);
        }
    }
}
