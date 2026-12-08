//! Benchmark cases and automatic checks of a coach answer. The checks are
//! literal: expected / forbidden words, gendered pronouns, truncation, and
//! "ungrounded" moves (SAN in the answer that is neither legal now nor
//! anywhere in the analysis the model was given — i.e. invented).

use cozy_chess::{Board, Piece};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use trainer_core::notation;

use crate::lang::{written_in, Lang};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Case {
    pub id: String,
    pub fen: String,
    /// Where the position comes from, given to the model ("Opera game, after 12...Rd8").
    #[serde(default)]
    pub context: String,
    /// `ask`, `plan`, `explore`, `explore white`, `explore black`, or
    /// `mistake <SAN>`: explain that move, played from `fen`.
    pub mode: String,
    /// For `summary`: the saved explanations the summary is built from.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<crate::modes::SummaryItem>,
    /// For `drift`: the stretch's moves (SAN, both sides) from `fen`; the
    /// coach explains them as one stretch of the side to move in `fen`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moves: Option<String>,
    /// For `ask`: a move (SAN) played from `fen` first; the question is then
    /// about the position after it, and "the move just played" is this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_move: Option<String>,
    /// The user's words ("I was thinking…").
    #[serde(default)]
    pub text: String,
    /// Case-insensitive substrings the answer must contain.
    #[serde(default)]
    pub expect: Vec<String>,
    /// Case-insensitive substrings the answer must not contain.
    #[serde(default)]
    pub forbid: Vec<String>,
    /// Tools the model must call (e.g. `candidate_plans`): the expected
    /// words alone could come from the bundle or a guess.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    /// `check_claims` verdicts the model's claims must get: the player's
    /// words must have been turned into claims the tool then judged so.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub verdicts: Vec<ExpectedVerdict>,
    /// Why the case exists; not shown to the model.
    #[serde(default)]
    pub note: String,
    /// Answer language; the answer must then be mostly in it. Default English.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lang: Option<Lang>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpectedVerdict {
    /// The claim kind (`attack`, `prevent`, ...).
    pub kind: String,
    /// Case-insensitive words the claim must contain ("f7", "Nb4").
    #[serde(default)]
    pub about: String,
    /// `true`, `partly`, `false`, or several joined by `|` ("true|partly").
    pub verdict: String,
}

impl std::fmt::Display for ExpectedVerdict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {} = {}", self.kind, self.about, self.verdict)
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Checks {
    pub missing: Vec<String>,
    pub forbidden: Vec<String>,
    pub ungrounded_moves: Vec<String>,
    pub pronouns: Vec<String>,
    pub truncated: bool,
    /// The case asked for another language and the answer is not in it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wrong_language: bool,
    /// Tools the case requires that the model did not call.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_tools: Vec<String>,
    /// Expected `check_claims` verdicts no claim got.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_verdicts: Vec<String>,
}

impl Checks {
    pub fn pass(&self) -> bool {
        self.missing.is_empty()
            && self.forbidden.is_empty()
            && self.ungrounded_moves.is_empty()
            && self.pronouns.is_empty()
            && !self.truncated
            && !self.wrong_language
            && self.missing_tools.is_empty()
            && self.missing_verdicts.is_empty()
    }

    /// Record the case's expected verdicts that no `check_claims` result
    /// (raw tool JSON) gave.
    pub fn require_verdicts(&mut self, case: &Case, results: &[&str]) {
        let got: Vec<(String, String, String)> = results
            .iter()
            .filter_map(|r| serde_json::from_str::<serde_json::Value>(r).ok())
            .flat_map(|v| v["claims"].as_array().cloned().unwrap_or_default())
            .map(|c| {
                let s = |k: &str| c[k].as_str().unwrap_or("").to_lowercase();
                (s("kind"), s("claim"), s("verdict"))
            })
            .collect();
        self.missing_verdicts = case
            .verdicts
            .iter()
            .filter(|e| {
                let about = e.about.to_lowercase();
                let wanted: Vec<String> = e
                    .verdict
                    .to_lowercase()
                    .split('|')
                    .map(String::from)
                    .collect();
                !got.iter().any(|(k, claim, v)| {
                    k == &e.kind.to_lowercase() && claim.contains(&about) && wanted.contains(v)
                })
            })
            .map(|e| e.to_string())
            .collect();
    }

    /// Record the case's required tools that are not among `called`.
    pub fn require_tools(&mut self, case: &Case, called: &[&str]) {
        self.missing_tools = case
            .tools
            .iter()
            .filter(|t| !called.contains(&t.as_str()))
            .cloned()
            .collect();
    }
}

/// `answer` checked against `case`; `grounding` is every text the model was
/// given for this question (the user turn and all tool results).
pub fn check(case: &Case, board: &Board, answer: &str, grounding: &str, truncated: bool) -> Checks {
    // Models write "O‑O" with Unicode hyphens; expectations use ASCII.
    let lower = answer
        .replace(
            ['\u{2010}', '\u{2011}', '\u{2012}', '\u{2013}', '\u{2212}'],
            "-",
        )
        .to_lowercase();
    let has = |s: &String| lower.contains(&s.to_lowercase());
    let mut known: BTreeSet<String> = san_tokens(grounding).into_iter().collect();
    known.extend(san_tokens(&case.text));
    known.extend(pieces_named(grounding));
    for mv in notation::legal_moves(board) {
        known.insert(normalize(&notation::san(board, mv)));
    }
    let ungrounded: BTreeSet<String> = san_tokens_after(answer)
        .into_iter()
        .filter(|(prev, m)| !known.contains(m) && !names_a_square(board, prev, m))
        .map(|(_, m)| m)
        .collect();
    Checks {
        missing: case.expect.iter().filter(|s| !has(s)).cloned().collect(),
        forbidden: case.forbid.iter().filter(|s| has(s)).cloned().collect(),
        ungrounded_moves: ungrounded.into_iter().collect(),
        pronouns: pronouns(answer),
        truncated,
        wrong_language: !written_in(answer, case.lang.unwrap_or_default()),
        missing_tools: Vec::new(),
        missing_verdicts: Vec::new(),
    }
}

/// "queen e7" in the given text grounds "Qe7": the tools name pieces by
/// square in positions along a line ("takes d7 away from the Black queen
/// e7"), and models shorten that to the letter.
fn pieces_named(text: &str) -> Vec<String> {
    let words: Vec<String> = text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    words
        .windows(2)
        .filter_map(|w| {
            let letter = match w[0].as_str() {
                "king" => 'K',
                "queen" => 'Q',
                "rook" => 'R',
                "bishop" => 'B',
                "knight" => 'N',
                _ => return None,
            };
            let sq = w[1].as_bytes();
            (sq.len() == 2 && (b'a'..=b'h').contains(&sq[0]) && (b'1'..=b'8').contains(&sq[1]))
                .then(|| format!("{letter}{}", w[1]))
        })
        .collect()
}

fn normalize(san: &str) -> String {
    san.trim_end_matches(['+', '#', '!', '?']).replace('0', "O")
}

fn is_file(c: u8) -> bool {
    (b'a'..=b'h').contains(&c)
}
fn is_rank(c: u8) -> bool {
    (b'1'..=b'8').contains(&c)
}

/// Whether `t` (already without `+#!?`) has the shape of a SAN move.
fn looks_like_san(t: &str) -> bool {
    if t == "O-O" || t == "O-O-O" {
        return true;
    }
    let (body, promo) = match t.split_once('=') {
        Some((b, p)) => (b, Some(p)),
        None => (t, None),
    };
    if promo.is_some_and(|p| !matches!(p, "Q" | "R" | "B" | "N")) {
        return false;
    }
    let b = body.as_bytes();
    let n = b.len();
    if n < 2 || !is_file(b[n - 2]) || !is_rank(b[n - 1]) {
        return false;
    }
    let head = &b[..n - 2];
    match head.first() {
        // Pawn: e4, exd5.
        None => true,
        Some(&c) if is_file(c) => head.len() == 2 && head[1] == b'x',
        // Piece: Nf3, Nbd2, R1e1, Qh4xe1, Rxd7.
        Some(b'K' | b'Q' | b'R' | b'B' | b'N') => {
            let mut rest = &head[1..];
            if let Some((&b'x', r)) = rest.split_last() {
                rest = r;
            }
            match rest {
                [] => true,
                [c] => is_file(*c) || is_rank(*c),
                [f, r] => is_file(*f) && is_rank(*r),
                _ => false,
            }
        }
        _ => false,
    }
}

/// A bare square like `c6` is a pawn move in SAN, but in prose it usually
/// names a square: "the knight on c6". Treat it as a square when a piece
/// stands there or the word before it is a preposition. `Rd1` with a rook
/// on d1 names that rook ("with Rd1 already on the open file"): no piece
/// moves to its own square.
fn names_a_square(board: &Board, prev: &str, token: &str) -> bool {
    if let [letter, f, r] = token.as_bytes() {
        let piece = match letter {
            b'K' => Piece::King,
            b'Q' => Piece::Queen,
            b'R' => Piece::Rook,
            b'B' => Piece::Bishop,
            b'N' => Piece::Knight,
            _ => return false,
        };
        return format!("{}{}", *f as char, *r as char)
            .parse::<cozy_chess::Square>()
            .is_ok_and(|sq| board.piece_on(sq) == Some(piece));
    }
    if token.len() != 2 {
        return false;
    }
    let occupied = token
        .parse::<cozy_chess::Square>()
        .is_ok_and(|sq| board.occupied().has(sq));
    let preposition = matches!(
        prev.to_lowercase().as_str(),
        "on" | "to"
            | "from"
            | "at"
            | "of"
            | "via"
            | "into"
            | "onto"
            | "towards"
            | "toward"
            | "square"
            | "against"
            | "the"
    );
    occupied || preposition
}

/// SAN-shaped tokens in free text, normalised (no `+#!?`, `0-0` → `O-O`).
/// Tolerates markdown, move numbers (`13.Rxd7`, `13…Qe6`) and the
/// non-breaking hyphens models like to write in `O‑O`.
pub fn san_tokens(text: &str) -> Vec<String> {
    san_tokens_after(text).into_iter().map(|(_, t)| t).collect()
}

/// Like [`san_tokens`], each with the word just before it.
fn san_tokens_after(text: &str) -> Vec<(String, String)> {
    let text = text.replace(['\u{2010}', '\u{2011}', '\u{2012}', '\u{2013}'], "-");
    let mut prev = String::new();
    let mut out = Vec::new();
    for t in
        text.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '=' | '+' | '#')))
    {
        if t.is_empty() {
            continue;
        }
        let n = normalize(t.trim_matches('-'));
        if looks_like_san(&n) {
            out.push((prev.clone(), n));
        }
        prev = t.to_string();
    }
    out
}

fn pronouns(answer: &str) -> Vec<String> {
    let words: BTreeSet<String> = answer
        .split(|c: char| !c.is_alphabetic())
        .map(str::to_lowercase)
        .filter(|w| matches!(w.as_str(), "he" | "she" | "him" | "her" | "his" | "hers"))
        .collect();
    words.into_iter().collect()
}

#[cfg(test)]
mod tests {

    #[test]
    fn unicode_hyphens_match_ascii_expectations() {
        let board: Board = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1"
            .parse()
            .unwrap();
        let case = Case {
            id: "t".into(),
            fen: String::new(),
            context: String::new(),
            mode: "ask".into(),
            text: String::new(),
            expect: vec!["O-O".into()],
            forbid: vec![],
            note: String::new(),
            lang: None,
            last_move: None,
            moves: None,
            items: Vec::new(),
            tools: Vec::new(),
            verdicts: Vec::new(),
        };
        let c = check(
            &case,
            &board,
            "Best is 5. O\u{2011}O here.",
            "5. O-O",
            false,
        );
        assert!(c.missing.is_empty(), "{c:?}");
    }
    use super::*;

    #[test]
    fn san_tokens_from_model_prose() {
        let t = "**13. Rxd7!** wins; after 13…Qe6 14.Qxe6+ fxe6 and O‑O, \
                 the e-file opens. Nbd2, R1e1, e8=Q# and exd5 too. Not: Be, h, a1-file, 2.5";
        assert_eq!(
            san_tokens(t),
            vec!["Rxd7", "Qe6", "Qxe6", "fxe6", "O-O", "Nbd2", "R1e1", "e8=Q", "exd5"]
        );
    }

    #[test]
    fn a_piece_named_by_square_in_the_tools_is_grounded() {
        assert_eq!(
            pieces_named(
                "takes d7 away from the Black bishop c8, knight f8 and queen e7 (no ...Qd7)"
            ),
            ["Bc8", "Nf8", "Qe7"]
        );
    }

    #[test]
    fn expected_verdicts_are_matched_by_kind_words_and_verdict() {
        let mut case: Case = serde_json::from_str(
            r#"{"id":"x","fen":"startpos","mode":"ask","verdicts":[
                {"kind":"attack","about":"f7","verdict":"true"},
                {"kind":"prevent","about":"nxe4","verdict":"true|partly"}]}"#,
        )
        .unwrap();
        let result = r#"{"claims":[
            {"claim":"attack f7","kind":"attack","verdict":"true","evidence":""},
            {"claim":"prevent Nxe4","kind":"prevent","verdict":"false","evidence":""}]}"#;
        let mut c = Checks::default();
        c.require_verdicts(&case, &[result]);
        assert_eq!(c.missing_verdicts, vec!["prevent nxe4 = true|partly"]);
        case.verdicts.pop();
        c.require_verdicts(&case, &[result]);
        assert!(c.pass());
    }

    #[test]
    fn a_required_tool_must_be_called() {
        let case: Case = serde_json::from_str(
            r#"{"id":"x","fen":"startpos","mode":"ask","tools":["candidate_plans"]}"#,
        )
        .unwrap();
        let mut c = Checks::default();
        c.require_tools(&case, &["engine_lines"]);
        assert_eq!(c.missing_tools, ["candidate_plans"]);
        assert!(!c.pass());
        c.require_tools(&case, &["engine_lines", "candidate_plans"]);
        assert!(c.pass());
    }

    #[test]
    fn checks_flag_invented_moves_pronouns_and_words() {
        // Scholar's setup, Black to move: 3...Nf6?? allows Qxf7#.
        let b: Board = "r1bqkbnr/pppp1ppp/2n5/4p2Q/2B1P3/8/PPPP1PPP/RNB1K1NR b KQkq - 3 3"
            .parse()
            .unwrap();
        let case = Case {
            id: "t".into(),
            fen: b.to_string(),
            context: String::new(),
            mode: "plan".into(),
            text: "I want Nf6".into(),
            expect: vec!["Qxf7".into(), "mate".into()],
            forbid: vec!["good move".into()],
            note: String::new(),
            lang: None,
            last_move: None,
            moves: None,
            items: Vec::new(),
            tools: Vec::new(),
            verdicts: Vec::new(),
        };
        let grounding = r#"{"continuation":"4. Qxf7#"}"#;
        let answer = "After Nf6 he plays Qxf7# — mate. Better is g6, then Bb5 and Qd4. \
                      The knight on c6 and the king e8 are squares, not moves; so is to d5.";
        let c = check(&case, &b, answer, grounding, false);
        // Nf6, g6: legal now. Qxf7: in the analysis. Bb5 (Black has no such
        // bishop move now) and Qd4 are neither.
        assert_eq!(c.ungrounded_moves, vec!["Bb5", "Qd4"]);
        // Pieces named by their square are not moves; a move to a square the
        // piece is not on still is.
        let pieces = check(
            &case,
            &b,
            "The Bc4 and the Qh5 aim at f7; Qd5 is not in the analysis.",
            grounding,
            false,
        );
        assert_eq!(pieces.ungrounded_moves, vec!["Qd5"]);
        assert_eq!(c.pronouns, vec!["he"]);
        assert!(c.missing.is_empty() && c.forbidden.is_empty());
        assert!(!c.pass());
    }
}
