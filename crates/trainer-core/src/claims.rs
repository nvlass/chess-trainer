//! `check_claims`: "why did you play this?" checked claim by claim. The
//! model only turns the player's words into typed claims; each claim goes
//! to the code or engine fact that can settle it and comes back true,
//! partly or false with the evidence in words.

use crate::analysis::{AnalysisError, Analyzer, Verdict};
use crate::features::{self, attackers};
use crate::notation::{self, piece_name, side_name};
use crate::plans;
use crate::profile;
use crate::purpose::{self, IdeaStatus};
use crate::simplify::LITTLE_CP;
use cozy_chess::{get_bishop_moves, BitBoard, Board, Color, Move, Piece, Square};
use serde::{Deserialize, Serialize};

/// Plies of the engine's line after the move searched for a structure
/// goal the move itself does not reach.
const STRUCTURE_PLIES: usize = 8;
/// Engine lines after the move searched for the player's follow-up moves,
/// and how far below the best one may be.
const FOLLOW_UP_LINES: usize = 3;
const GOOD_LINE_CP: i32 = 50;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Claim {
    /// "My move attacks c7 / the queen": a square (a piece's square).
    Attack { target: String },
    /// "It defends e4."
    Defend { target: String },
    /// "It stops ...Nb4": the opponent's move.
    Prevent { opponent_move: String },
    /// "I want to trade my bishop d3 for the knight f6": squares.
    Trade { piece: String, for_piece: String },
    /// "Next I play Rd1 and Rxd7": the mover's own follow-up moves, after
    /// the played move, without the opponent's replies.
    Plan { moves: String },
    /// "It develops my knight / gets my pieces out" (see [`develop`]).
    Develop,
    /// A positional goal (see [`Goal`]).
    Structure {
        goal: Goal,
        /// `mine` or `theirs`; default: weaknesses are the opponent's,
        /// strengths the mover's.
        #[serde(default)]
        whose: Option<Whose>,
        /// A file ("c"), square ("d5"), wing ("queenside") or colour
        /// ("light") narrowing the goal.
        #[serde(default, rename = "where")]
        at: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Goal {
    PassedPawn,
    /// The file has no pawns at all.
    OpenFile,
    RookOnOpenFile,
    Outpost,
    RookOnSeventh,
    DoubledRooks,
    PawnMajority,
    IsolatedPawn,
    BackwardPawn,
    BadBishop,
}

impl Goal {
    fn weakness(self) -> bool {
        matches!(
            self,
            Goal::IsolatedPawn | Goal::BackwardPawn | Goal::BadBishop
        )
    }
    fn words(self) -> &'static str {
        match self {
            Goal::PassedPawn => "a passed pawn",
            Goal::OpenFile => "an open file",
            Goal::RookOnOpenFile => "a rook on an open file",
            Goal::Outpost => "a piece on an outpost",
            Goal::RookOnSeventh => "a rook on the 7th rank",
            Goal::DoubledRooks => "doubled rooks",
            Goal::PawnMajority => "a pawn majority",
            Goal::IsolatedPawn => "an isolated pawn",
            Goal::BackwardPawn => "a backward pawn",
            Goal::BadBishop => "a bad bishop",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Whose {
    Mine,
    Theirs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Truth {
    True,
    Partly,
    False,
    /// The claim could not be checked (bad square, illegal move, ...).
    Unclear,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClaimResult {
    /// The claim in words: "attack c7".
    pub claim: String,
    pub kind: &'static str,
    pub verdict: Truth,
    /// Why, in sentences that name sides and moves.
    pub evidence: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClaimsCheck {
    pub fen_before: String,
    pub mover: &'static str,
    /// Numbered: "17. a3".
    pub played: String,
    pub played_in_words: Vec<String>,
    /// The move itself, judged by the engine: a claim can be true and the
    /// move still a mistake.
    pub move_verdict: Verdict,
    pub best: String,
    pub eval_white_after_text: String,
    pub best_eval_text: String,
    pub claims: Vec<ClaimResult>,
}

/// The last square named in `s`: "c7", "Qc7", "the queen on c7".
pub fn square_in(s: &str) -> Option<Square> {
    let b = s.as_bytes();
    (0..b.len().saturating_sub(1))
        .rev()
        .find(|&i| {
            matches!(b[i], b'a'..=b'h')
                && matches!(b[i + 1], b'1'..=b'8')
                && (i == 0 || !b[i - 1].is_ascii_alphabetic() || b[i - 1].is_ascii_uppercase())
                && (i + 2 == b.len() || !b[i + 2].is_ascii_alphanumeric())
        })
        .and_then(|i| s[i..i + 2].parse().ok())
}

/// "the Black queen c7", "the empty square c7".
fn on(board: &Board, sq: Square) -> String {
    match (board.piece_on(sq), board.color_on(sq)) {
        (Some(p), Some(c)) => format!("the {} {} {sq}", side_name(c), piece_name(p)),
        _ => format!("the empty square {sq}"),
    }
}

fn names(board: &Board, bb: BitBoard) -> String {
    let v: Vec<String> = bb
        .iter()
        .map(|s| {
            let p = board.piece_on(s).map(piece_name).unwrap_or("piece");
            format!("{p} {s}")
        })
        .collect();
    v.join(", ")
}

fn verdict_word(v: Verdict) -> &'static str {
    match v {
        Verdict::Best => "the best move",
        Verdict::Good => "a good move",
        Verdict::Inaccuracy => "an inaccuracy",
        Verdict::Mistake => "a mistake",
        Verdict::Blunder => "a blunder",
    }
}

impl Analyzer {
    /// Check each claim about `mv` played from `before`.
    pub fn check_claims(
        &mut self,
        before: &Board,
        mv: Move,
        claims: &[Claim],
    ) -> Result<ClaimsCheck, AnalysisError> {
        let mover = before.side_to_move();
        let judged = self.judge_move(before, mv)?;
        let mut after = before.clone();
        after.play(mv);
        let played = notation::format_line(before, &[mv]);
        let mut out = Vec::new();
        for c in claims {
            let (claim, kind) = describe(c);
            let r = match c {
                Claim::Attack { target } => self.attack(before, &after, mv, &played, target, false),
                Claim::Defend { target } => self.attack(before, &after, mv, &played, target, true),
                Claim::Prevent { opponent_move } => {
                    self.prevent(before, &after, &played, opponent_move)
                }
                Claim::Trade { piece, for_piece } => {
                    self.trade(before, &after, mv, &played, piece, for_piece)
                }
                Claim::Plan { moves } => self.follow_up(before, mv, moves),
                Claim::Develop => Ok(develop(before, &after, mv, &played)),
                Claim::Structure { goal, whose, at } => Ok(structure(
                    before,
                    &after,
                    &played,
                    &judged.continuation_moves,
                    *goal,
                    whose.unwrap_or(if goal.weakness() {
                        Whose::Theirs
                    } else {
                        Whose::Mine
                    }),
                    at.as_deref(),
                )),
            };
            let (verdict, evidence) = r.unwrap_or_else(|e| (Truth::Unclear, e.to_string()));
            let mut ch = evidence.chars();
            let evidence = ch
                .next()
                .map(|f| f.to_uppercase().chain(ch).collect())
                .unwrap_or_default();
            out.push(ClaimResult {
                claim,
                kind,
                verdict,
                evidence,
            });
        }
        Ok(ClaimsCheck {
            fen_before: before.to_string(),
            mover: side_name(mover),
            played_in_words: notation::line_in_words(before, &[mv]),
            played,
            move_verdict: judged.verdict,
            best: judged.best.clone(),
            eval_white_after_text: judged.eval_after.white_pov(mover).describe_white(),
            best_eval_text: judged.best_eval.white_pov(mover).describe_white(),
            claims: out,
        })
    }

    /// Attack (`defend` false) or defend a square, newly by the move.
    fn attack(
        &mut self,
        before: &Board,
        after: &Board,
        mv: Move,
        played: &str,
        target: &str,
        defend: bool,
    ) -> Result<(Truth, String), AnalysisError> {
        let mover = before.side_to_move();
        let me = side_name(mover);
        let sq = square_in(target).ok_or_else(|| bad(format!("no square in '{target}'")))?;
        // A piece that just moved is followed to its new square.
        let was = if sq == mv.to { mv.from } else { sq };
        let what = on(after, sq);
        if defend && after.color_on(sq) != Some(mover) {
            return Ok((
                Truth::False,
                format!("After {played} there is no {me} piece on {sq} to defend ({what})."),
            ));
        }
        if !defend && after.color_on(sq) == Some(mover) {
            return Ok((
                Truth::False,
                format!("After {played}, {sq} holds {me}'s own piece ({what})."),
            ));
        }
        let mut occ_before = before.occupied();
        if defend {
            // A defender is counted as if the piece could be taken there.
            occ_before |= sq.bitboard();
        }
        let by_before = attackers(before, was, mover, occ_before) & !was.bitboard();
        let by_after = attackers(after, sq, mover, after.occupied()) & !sq.bitboard();
        let verb = if defend { "defends" } else { "attacks" };
        let none = if defend { "defended" } else { "attacked" };
        if by_after.is_empty() {
            return Ok((
                Truth::False,
                format!("After {played}, no {me} piece {verb} {sq} ({what})."),
            ));
        }
        // Taking or driving away a defender also adds to an attack.
        let theirs_before = attackers(before, was, !mover, before.occupied() | was.bitboard());
        let theirs_after = attackers(after, sq, !mover, after.occupied() | sq.bitboard());
        let fewer_defenders = !defend
            && by_after.len() == by_before.len()
            && theirs_after.len() < theirs_before.len();
        let mut truth = if by_after.len() > by_before.len() {
            Truth::True
        } else {
            Truth::Partly
        };
        let mut text = if fewer_defenders {
            let gone = theirs_before & !theirs_after;
            format!(
                "{what} was already attacked before {played} (by {}), but the move removes a defender ({}): now defended by {}.",
                names(before, by_before),
                names(before, gone),
                if theirs_after.is_empty() { "nothing".to_string() } else { names(after, theirs_after) }
            )
        } else if by_before.is_empty() {
            format!(
                "After {played}, {what} is {none} by {}; before, it was not.",
                names(after, by_after)
            )
        } else if truth == Truth::True {
            format!(
                "After {played}, {what} is {none} by {} (before: {}).",
                names(after, by_after),
                names(before, by_before)
            )
        } else {
            format!(
                "{what} was already {none} before {played} (by {}); the move adds nothing there.",
                names(before, by_before)
            )
        };
        let them = side_name(!mover);
        if defend {
            let enemy = attackers(after, sq, !mover, after.occupied());
            if enemy.is_empty() && truth == Truth::True {
                truth = Truth::Partly;
                text.push_str(&format!(" But nothing of {them}'s attacks it."));
            } else if !enemy.is_empty() {
                text.push_str(&format!(" {them} attacks it with {}.", names(after, enemy)));
            }
        } else if after.color_on(sq) == Some(!mover) {
            if let Some(t) = self.threats(after)? {
                let first = t.threat_line.split_whitespace().find(|w| !w.ends_with('.'));
                let takes = first.is_some_and(|w| w.contains('x') && w.contains(&sq.to_string()));
                if takes {
                    text.push_str(&format!(
                        " It is a real threat: if {them} passed, {me} would take it ({}; {}).",
                        purpose::first_plies(&t.threat_line, 6),
                        t.eval_white_after_pass_text
                    ));
                } else {
                    text.push_str(&format!(
                        " It is not the main threat: if {them} passed, {me}'s best would be {} ({}).",
                        purpose::first_plies(&t.threat_line, 6), t.eval_white_after_pass_text
                    ));
                }
            }
        }
        Ok((truth, text))
    }

    fn prevent(
        &mut self,
        before: &Board,
        after: &Board,
        played: &str,
        opponent_move: &str,
    ) -> Result<(Truth, String), AnalysisError> {
        let mover = before.side_to_move();
        let (me, them) = (side_name(mover), side_name(!mover));
        let Some(passed) = before.null_move() else {
            return Err(bad(format!(
                "{me} was in check, so {them} had no move of their own to prevent"
            )));
        };
        let m = notation::parse_move(&passed, opponent_move).map_err(|_| {
            bad(format!(
                "{opponent_move} was not a legal move for {them} before {played} either (with a free move)"
            ))
        })?;
        let idea = notation::format_line(&passed, &[m]);
        let j_pass = self.judge_move(&passed, m)?;
        let pass_text = j_pass.eval_after.white_pov(!mover).describe_white();
        // As in `move_purpose`: an idea is a threat only if, with a free
        // move, it is worth `RELEVANT_CP` more to them than their best
        // after the real move.
        let after_best = self
            .analyse(after, 1)?
            .best()
            .map(|l| l.score.as_cp())
            .unwrap_or(0);
        let now_text = self
            .analyse(after, 1)?
            .best()
            .map(|l| l.score.white_pov(!mover).describe_white())
            .unwrap_or_default();
        let blunder = matches!(j_pass.verdict, Verdict::Mistake | Verdict::Blunder);
        let never = blunder || j_pass.eval_after.as_cp() < after_best + purpose::RELEVANT_CP;
        let never_text = if blunder {
            format!(
                " But {idea} was not a threat: even with a free move it was {} for {them} ({pass_text}; best {}).",
                verdict_word(j_pass.verdict),
                j_pass.best
            )
        } else if never {
            format!(
                " But {idea} was not a threat: even with a free move it gives {them} no more than {played} does ({pass_text} against {now_text})."
            )
        } else {
            String::new()
        };
        let was_capture = passed.color_on(m.to) == Some(mover);
        let legal = notation::legal_moves(after).contains(&m);
        if !legal || (was_capture && after.color_on(m.to) != Some(mover)) {
            let why = if legal {
                format!("there is nothing left to take on {}", m.to)
            } else {
                format!("{idea} is no longer legal")
            };
            let truth = if never { Truth::Partly } else { Truth::True };
            return Ok((
                truth,
                format!("With a free move {them} could play {idea} ({pass_text}). After {played}, {why}.{never_text}"),
            ));
        }
        let j = self.judge_move(after, m)?;
        let reply = notation::format_line(after, &[m]);
        let after_text = j.eval_after.white_pov(!mover).describe_white();
        let st = purpose::status(j_pass.eval_after.as_cp(), j.eval_after.as_cp(), j.verdict);
        let (truth, how) = match st {
            IdeaStatus::NowLoses => (
                Truth::True,
                format!(
                    "{reply} is now {} for {them}: {} ({after_text})",
                    verdict_word(j.verdict),
                    short(&reply, &j.continuation)
                ),
            ),
            IdeaStatus::MuchWeaker | IdeaStatus::Weaker => (
                Truth::Partly,
                format!(
                    "{reply} is still playable but worth less to {them}: {} ({after_text})",
                    short(&reply, &j.continuation)
                ),
            ),
            _ => (
                Truth::False,
                format!(
                    "{reply} still works: {} ({after_text})",
                    short(&reply, &j.continuation)
                ),
            ),
        };
        let truth = if never && truth == Truth::True {
            Truth::Partly
        } else {
            truth
        };
        Ok((
            truth,
            format!("With a free move {them} could play {idea} ({pass_text}). After {played}, {how}.{never_text}"),
        ))
    }

    fn trade(
        &mut self,
        before: &Board,
        after: &Board,
        mv: Move,
        played: &str,
        piece: &str,
        for_piece: &str,
    ) -> Result<(Truth, String), AnalysisError> {
        let a = square_in(piece).ok_or_else(|| bad(format!("no square in '{piece}'")))?;
        let b = square_in(for_piece).ok_or_else(|| bad(format!("no square in '{for_piece}'")))?;
        // "Bxf6 to trade the bishop for the knight f6", given as f6 for f6:
        // the mover's piece is the one that went there.
        let a = if a == b && a == mv.to { mv.from } else { a };
        // Squares may be given before or after the move; measure where both
        // pieces stand after it, else before it.
        // The moved piece may be named by either square.
        let fwd = |s: Square| {
            if after.piece_on(s).is_none() && s == mv.from {
                mv.to
            } else {
                s
            }
        };
        let back = |s: Square| {
            if before.piece_on(s).is_none() && s == mv.to {
                mv.from
            } else {
                s
            }
        };
        let t = match self.trade_value(after, fwd(a), fwd(b)) {
            Ok(t) => t,
            Err(AnalysisError::NotComparable(_)) => self.trade_value(before, back(a), back(b))?,
            Err(e) => return Err(e),
        };
        let truth = match t.change_for_side_pawns {
            Some(d) if d * 100.0 >= LITTLE_CP as f64 => Truth::True,
            Some(d) if d * 100.0 > -(LITTLE_CP as f64) => Truth::Partly,
            Some(_) => Truth::False,
            None => Truth::Unclear,
        };
        let occ = after.occupied();
        let (sa, sb) = (fwd(a), fwd(b));
        let on_board = after.piece_on(sa).is_some()
            && after.piece_on(sb).is_some()
            && (attackers(after, sb, after.color_on(sa).unwrap_or(Color::White), occ).has(sa)
                || attackers(after, sa, after.color_on(sb).unwrap_or(Color::White), occ).has(sb));
        let takes = |s: Square| s == mv.to && before.color_on(s) == Some(!before.side_to_move());
        let offered = if takes(a) || takes(b) {
            format!(" {played} makes the trade itself: it takes on {}.", mv.to)
        } else if on_board {
            format!(" After {played} the two pieces attack each other: the trade is on the board.")
        } else {
            format!(" After {played} neither piece attacks the other yet.")
        };
        Ok((
            truth,
            format!("{} ({}).{offered}", t.verdict_text, t.material_text),
        ))
    }

    fn follow_up(
        &mut self,
        before: &Board,
        mv: Move,
        moves: &str,
    ) -> Result<(Truth, String), AnalysisError> {
        let follow: Vec<String> = moves
            .split([' ', ',', ';'])
            .map(notation::strip_move_number)
            .filter(|t| !t.is_empty())
            .map(String::from)
            .collect();
        if follow.is_empty() {
            return Err(AnalysisError::EmptyPlan);
        }
        let j = self.judge_move(before, mv)?;
        let played = notation::format_line(before, &[mv]);
        let me = side_name(before.side_to_move());
        // One line is not a plan (D4): every engine line after the move
        // within `GOOD_LINE_CP` of its best counts.
        let mut after = before.clone();
        after.play(mv);
        let a = self.analyse(&after, FOLLOW_UP_LINES)?;
        let top = a.best().map(|l| l.score.as_cp()).unwrap_or(0);
        let lines: Vec<Vec<Move>> = a
            .lines
            .iter()
            .filter(|l| top - l.score.as_cp() <= GOOD_LINE_CP)
            .map(|l| {
                let mut v = vec![mv];
                v.extend(l.moves.iter().copied());
                v
            })
            .collect();
        let n_lines = lines.len().max(1);
        let (best_k, hits) = lines
            .iter()
            .map(|l| crate::plan::find_in_line(before, &follow, l))
            .enumerate()
            .max_by_key(|(k, h)| (h.len(), std::cmp::Reverse(*k)))
            .unwrap_or((0, Vec::new()));
        let line = lines.get(best_k).cloned().unwrap_or_else(|| vec![mv]);
        let shown = purpose::first_plies(&notation::format_line(before, &line), 12);
        let which = if n_lines == 1 {
            "The engine's line".to_string()
        } else {
            format!(
                "Of the engine's {n_lines} good lines (within 0.5 pawns), line {}",
                best_k + 1
            )
        };
        let found: Vec<String> = hits
            .iter()
            .map(|h| {
                format!(
                    "{} (as {}, {me}'s move {})",
                    h.plan_move, h.engine_move, h.side_move_number
                )
            })
            .collect();
        let missing: Vec<&String> = follow
            .iter()
            .filter(|f| !hits.iter().any(|h| &h.plan_move == *f))
            .collect();
        let truth = if missing.is_empty() {
            Truth::True
        } else if hits.is_empty() {
            Truth::False
        } else {
            Truth::Partly
        };
        let mut text = format!("{which} after {played}: {shown}.");
        if !found.is_empty() {
            text.push_str(&format!(" It plays {}.", found.join(", ")));
        }
        if !missing.is_empty() {
            let m: Vec<&str> = missing.iter().map(|s| s.as_str()).collect();
            text.push_str(&format!(
                " It does not play {} in its first moves.",
                m.join(", ")
            ));
        }
        if matches!(
            j.verdict,
            Verdict::Mistake | Verdict::Blunder | Verdict::Inaccuracy
        ) {
            text.push_str(&format!(
                " {played} itself is {} (best {}).",
                verdict_word(j.verdict),
                j.best
            ));
        }
        Ok((truth, text))
    }
}

/// A reply and its continuation, cut to 6 plies.
fn short(reply: &str, continuation: &str) -> String {
    purpose::first_plies(&format!("{reply} {continuation}"), 6)
}

fn bad(m: String) -> AnalysisError {
    AnalysisError::NotComparable(m)
}

fn describe(c: &Claim) -> (String, &'static str) {
    match c {
        Claim::Attack { target } => (format!("attack {target}"), "attack"),
        Claim::Defend { target } => (format!("defend {target}"), "defend"),
        Claim::Prevent { opponent_move } => (format!("prevent {opponent_move}"), "prevent"),
        Claim::Trade { piece, for_piece } => (format!("trade {piece} for {for_piece}"), "trade"),
        Claim::Plan { moves } => (format!("follow up with {moves}"), "plan"),
        Claim::Develop => ("develop a piece".to_string(), "develop"),
        Claim::Structure { goal, whose, at } => {
            let w = match whose {
                Some(Whose::Mine) => " (mine)",
                Some(Whose::Theirs) => " (theirs)",
                None => "",
            };
            let at = at
                .as_deref()
                .map(|a| format!(" on {a}"))
                .unwrap_or_default();
            (format!("{}{at}{w}", goal.words()), "structure")
        }
    }
}

/// The mover's knights and bishops still on their starting squares.
fn at_home(board: &Board, c: Color) -> Vec<String> {
    [Piece::Knight, Piece::Bishop]
        .into_iter()
        .flat_map(|p| board.colored_pieces(c, p) & profile::home_squares(c, p))
        .map(|sq| features::describe(board, sq))
        .collect()
}

/// "It develops a piece": true when a knight or bishop leaves its starting
/// square (partly when it lands passive: `profile::PASSIVE_SQUARES` safe
/// squares or fewer) and for castling (the rook comes out); partly for a
/// pawn move that gives a bishop still at home more squares; otherwise
/// false (a piece moved a second time, a queen, rook or king move).
fn develop(before: &Board, after: &Board, mv: Move, played: &str) -> (Truth, String) {
    let mover = before.side_to_move();
    let home = at_home(after, mover);
    let still = if home.is_empty() {
        "all of its knights and bishops have left their starting squares".to_string()
    } else {
        format!("still at home: {}", home.join(", "))
    };
    let me = side_name(mover);
    let piece = before.piece_on(mv.from);
    if piece == Some(Piece::King) && before.color_on(mv.to) == Some(mover) {
        return (
            Truth::True,
            format!("{played} castles: the rook comes into play and the king is tucked away ({me}: {still})."),
        );
    }
    match piece {
        Some(p @ (Piece::Knight | Piece::Bishop)) => {
            let name = features::describe(before, mv.from);
            if !profile::home_squares(mover, p).has(mv.from) {
                return (
                    Truth::False,
                    format!("The {name} had already left its starting square: {played} moves it again ({me}: {still})."),
                );
            }
            let safe = profile::safe_squares(after, mv.to, mover);
            if safe <= profile::PASSIVE_SQUARES {
                (
                    Truth::Partly,
                    format!(
                        "{played} brings the {name} out, but on {} it is passive: {safe} safe {} to go to (not own-occupied, not attacked by an enemy pawn).",
                        mv.to,
                        if safe == 1 { "square" } else { "squares" }
                    ),
                )
            } else {
                (
                    Truth::True,
                    format!("{played} takes the {name} off its starting square; on {} it has {safe} safe squares ({me}: {still}).", mv.to),
                )
            }
        }
        Some(Piece::Pawn) => {
            let own = |b: &Board| b.colors(mover);
            let freed: Vec<String> = (before.colored_pieces(mover, Piece::Bishop)
                & profile::home_squares(mover, Piece::Bishop))
            .into_iter()
            .filter_map(|sq| {
                let n = |b: &Board| (get_bishop_moves(sq, b.occupied()) & !own(b)).len();
                let (was, now) = (n(before), n(after));
                (now > was)
                    .then(|| format!("{} ({was} → {now} squares)", features::describe(before, sq)))
            })
            .collect();
            if freed.is_empty() {
                (
                    Truth::False,
                    format!("{played} is a pawn move and opens no line for a bishop still at home ({me}: {still})."),
                )
            } else {
                (
                    Truth::Partly,
                    format!(
                        "{played} develops nothing itself, but opens a line for the {}; the development comes with that bishop's move.",
                        freed.join(" and ")
                    ),
                )
            }
        }
        _ => (
            Truth::False,
            format!("{played} moves no knight or bishop off its starting square ({me}: {still})."),
        ),
    }
}

/// Whether a state key (`plans::state`) is `goal` for `side` at `at`.
fn key_matches(key: &str, goal: Goal, side: &str, at: Option<&str>) -> bool {
    let Some(rest) = key.strip_prefix(side).and_then(|r| r.strip_prefix(' ')) else {
        return false;
    };
    let kind_ok = match goal {
        Goal::PassedPawn => rest.starts_with("passed "),
        Goal::RookOnOpenFile => rest.starts_with("rook open "),
        Goal::Outpost => rest.contains(" outpost "),
        Goal::RookOnSeventh => rest == "rook 7th",
        Goal::DoubledRooks => rest.starts_with("doubled "),
        Goal::PawnMajority => rest.starts_with("majority "),
        Goal::IsolatedPawn => rest.starts_with("isolated "),
        Goal::BackwardPawn => rest.starts_with("backward "),
        Goal::BadBishop => rest.starts_with("bad "),
        Goal::OpenFile => false,
    };
    kind_ok
        && at.is_none_or(|a| {
            let a = a.trim().to_ascii_lowercase();
            let a = a.trim_end_matches("-file").trim_end_matches(" file");
            rest.split_whitespace().last().is_some_and(|w| w == a)
        })
}

/// Structure goals that hold on `b`, as sentences ("gained" wording),
/// for `side` (owner) and the wanted change (`appear` = gained).
fn holding(b: &Board, goal: Goal, side: Color, at: Option<&str>) -> Vec<(String, String)> {
    if goal == Goal::OpenFile {
        let files = features::features(b).files.open;
        return files
            .into_iter()
            .filter(|f| at.is_none_or(|a| a.trim().to_ascii_lowercase().starts_with(*f)))
            .map(|f| (format!("open {f}"), format!("the {f}-file is open")))
            .collect();
    }
    let s = side_name(side);
    plans::state(b)
        .into_iter()
        .filter(|(k, _)| key_matches(k, goal, s, at))
        .map(|(k, t)| (k, t.gained))
        .collect()
}

/// Did the move (or the engine's line after it) bring about the goal?
fn structure(
    before: &Board,
    after: &Board,
    played: &str,
    line: &[Move],
    goal: Goal,
    whose: Whose,
    at: Option<&str>,
) -> (Truth, String) {
    let mover = before.side_to_move();
    let owner = if whose == Whose::Mine { mover } else { !mover };
    // Good for the mover: own strengths and enemy weaknesses appear, own
    // weaknesses and enemy strengths disappear. Open files belong to nobody.
    let appear = goal == Goal::OpenFile || goal.weakness() == (owner != mover);
    let keys = |b: &Board| holding(b, goal, owner, at);
    let start = keys(before);
    let has = |k: &str, v: &[(String, String)]| v.iter().any(|(x, _)| x == k);
    let changed = |now: &[(String, String)]| -> Vec<String> {
        if appear {
            now.iter()
                .filter(|(k, _)| !has(k, &start))
                .map(|(_, t)| t.clone())
                .collect()
        } else {
            start
                .iter()
                .filter(|(k, _)| !has(k, now))
                .map(|(_, t)| format!("no longer: {t}"))
                .collect()
        }
    };
    let wanted = format!(
        "{} {}{}",
        if appear { "to get" } else { "to get rid of" },
        goal.words(),
        at.map(|a| format!(" ({a})")).unwrap_or_default()
    );
    let owner_name = side_name(owner);
    let first = changed(&keys(after));
    if !first.is_empty() {
        return (
            Truth::True,
            format!("{played} does it ({owner_name}): {}.", first.join("; ")),
        );
    }
    let mut b = after.clone();
    for (i, &m) in line.iter().take(STRUCTURE_PLIES).enumerate() {
        let shown = notation::format_line(&b, &[m]);
        b.play(m);
        let got = changed(&keys(&b));
        if !got.is_empty() {
            return (
                Truth::Partly,
                format!(
                    "Not by {played} itself, but in the engine's line after it, by {shown} (ply {}): {}.",
                    i + 1,
                    got.join("; ")
                ),
            );
        }
    }
    let have = if start.is_empty() {
        String::new()
    } else {
        format!(
            " Before the move: {}.",
            start
                .iter()
                .map(|(_, t)| t.clone())
                .collect::<Vec<_>>()
                .join("; ")
        )
    };
    (
        Truth::False,
        format!(
            "Neither {played} nor the engine's next {STRUCTURE_PLIES} plies after it achieve {wanted} for {owner_name}.{have}"
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board(fen: &str) -> Board {
        Board::from_fen(fen, false).unwrap()
    }

    #[test]
    fn a_square_is_found_in_the_models_words() {
        let sq = |s: &str| square_in(s).map(|q| q.to_string());
        assert_eq!(sq("c7").as_deref(), Some("c7"));
        assert_eq!(sq("Qc7").as_deref(), Some("c7"));
        assert_eq!(sq("the queen on d8").as_deref(), Some("d8"));
        assert_eq!(sq("the knight").as_deref(), None);
        assert_eq!(sq("bad bishop").as_deref(), None);
    }

    fn develop_after(fen: &str, san: &str) -> (Truth, String) {
        let b = board(fen);
        let mv = notation::parse_move(&b, san).unwrap();
        let mut after = b.clone();
        after.play(mv);
        develop(&b, &after, mv, &notation::format_line(&b, &[mv]))
    }

    const START: &str = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";
    // 1. e4 e5 2. Nf3 Nc6
    const ITALIAN: &str = "r1bqkbnr/pppp1ppp/2n5/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R w KQkq - 2 3";

    #[test]
    fn developing_a_minor_piece_is_true_and_to_the_rim_partly() {
        let (t, e) = develop_after(ITALIAN, "Bc4");
        assert_eq!(t, Truth::True, "{e}");
        assert!(e.contains("still at home: Nb1, Bc1"), "{e}");
        // On h3 the knight has g1, f4 and g5.
        assert_eq!(develop_after(START, "Nh3").0, Truth::True);
        // White's pawns e4 and g4 take f5 away: Nh6 has g8 and g4 only.
        let (t, e) = develop_after(
            "rnbqkbnr/pppppppp/8/8/4P1P1/8/PPPP1P1P/RNBQKBNR b KQkq - 0 2",
            "Nh6",
        );
        assert_eq!(t, Truth::Partly, "{e}");
        assert!(e.contains("passive"), "{e}");
    }

    #[test]
    fn moving_a_developed_piece_again_or_a_queen_is_not_development() {
        let (t, e) = develop_after(ITALIAN, "Ng5");
        assert_eq!(t, Truth::False, "{e}");
        assert!(e.contains("Nf3 had already left"), "{e}");
        assert_eq!(develop_after(ITALIAN, "Qe2").0, Truth::False);
    }

    #[test]
    fn castling_is_development_and_a_pawn_move_may_free_a_bishop() {
        // 1. e4 e5 2. Nf3 Nc6 3. Bc4 Bc5
        let b = "r1bqk1nr/pppp1ppp/2n5/2b1p3/2B1P3/5N2/PPPP1PPP/RNBQK2R w KQkq - 4 4";
        assert_eq!(develop_after(b, "O-O").0, Truth::True);
        let (t, e) = develop_after(START, "e4");
        assert_eq!(t, Truth::Partly, "{e}");
        assert!(e.contains("Bf1"), "{e}");
        assert_eq!(develop_after(START, "a3").0, Truth::False);
    }

    #[test]
    fn claims_parse_from_the_tool_json() {
        let c: Vec<Claim> = serde_json::from_str(
            r#"[{"kind":"attack","target":"f7"},
                {"kind":"prevent","opponent_move":"Nb4"},
                {"kind":"structure","goal":"isolated_pawn","where":"d"}]"#,
        )
        .unwrap();
        assert!(
            matches!(&c[2], Claim::Structure { goal: Goal::IsolatedPawn, whose: None, at: Some(a) } if a == "d")
        );
    }

    #[test]
    fn an_isolated_pawn_given_to_the_opponent_is_found_by_file() {
        // Black's d5 has no c- or e-pawn beside it: isolated.
        let b = board("rnbqkbnr/pp3ppp/8/3p4/3P4/8/PP2PPPP/RNBQKBNR w KQkq - 0 5");
        let iso = holding(&b, Goal::IsolatedPawn, Color::Black, Some("d"));
        assert_eq!(iso.len(), 1, "{iso:?}");
        assert!(holding(&b, Goal::IsolatedPawn, Color::Black, Some("c")).is_empty());
        assert!(key_matches(
            "White rook open c",
            Goal::RookOnOpenFile,
            "White",
            Some("c-file")
        ));
        assert!(!key_matches(
            "White rook open c",
            Goal::RookOnOpenFile,
            "Black",
            None
        ));
    }
}
