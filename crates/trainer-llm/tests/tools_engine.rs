//! Tool dispatch against a real engine; skipped when none is installed.

use serde_json::Value;
use trainer_core::analysis::Analyzer;
use trainer_core::engine::{locate_engine, Engine, Limit};
use trainer_core::Board;
use trainer_llm::tools::run;

fn analyzer() -> Option<Analyzer> {
    let Some(path) = locate_engine() else {
        eprintln!("no UCI engine found; skipping");
        return None;
    };
    Some(Analyzer::new(
        Engine::start(&path).expect("engine starts"),
        Limit::Depth(10),
    ))
}

#[test]
fn engine_lines_report_white_pov_when_black_mates() {
    let Some(mut a) = analyzer() else { return };
    // 1.f3 e5 2.g4: Black mates with Qh4#.
    let b: Board = "rnbqkbnr/pppp1ppp/8/4p3/6P1/5P2/PPPPP2P/RNBQKBNR b KQkq - 0 2"
        .parse()
        .unwrap();
    let v: Value =
        serde_json::from_str(&run(&mut a, &b, "engine_lines", r#"{"count":1}"#)).unwrap();
    assert_eq!(v["side_to_move"], "black");
    let eval = &v["lines"][0]["eval_white"];
    assert!(eval["mate_in"].as_i64().unwrap() < 0, "{v}");
}

#[test]
fn judge_and_test_line_go_through_after_moves() {
    let Some(mut a) = analyzer() else { return };
    let b = Board::default();
    let v: Value = serde_json::from_str(&run(
        &mut a,
        &b,
        "judge_move",
        r#"{"move":"Qh5","after_moves":"e4 e5 Bc4 Nc6"}"#,
    ))
    .unwrap();
    assert_eq!(v["mover"], "white");
    assert_eq!(v["played"], "Qh5");

    let v: Value =
        serde_json::from_str(&run(&mut a, &b, "test_line", r#"{"moves":"e4 e5"}"#)).unwrap();
    assert_eq!(v["side_to_move"], "white");
    let v: Value =
        serde_json::from_str(&run(&mut a, &b, "judge_move", r#"{"move":"Ke2"}"#)).unwrap();
    assert!(
        v["error"].is_string(),
        "illegal move must come back as an error: {v}"
    );
}

#[test]
fn judge_reports_words_and_material_for_the_opera_sacrifice() {
    let Some(mut a) = analyzer() else { return };
    // Opera game after 12...Rd8; Morphy played 13.Rxd7!
    let b: Board = "3rkb1r/p2nqppp/5n2/1B2p1B1/4P3/1Q6/PPP2PPP/2KR3R w k - 3 13"
        .parse()
        .unwrap();
    let v: Value =
        serde_json::from_str(&run(&mut a, &b, "judge_move", r#"{"move":"Rxd7"}"#)).unwrap();
    assert_eq!(v["material_now"]["white_minus_black"], -1);
    assert!(
        v["eval_after_text"].as_str().unwrap().starts_with("White"),
        "{v}"
    );
    assert!(v["material_after_continuation"]["text"].is_string());
    assert!(v["material_after_best_line"]["text"].is_string());
    // A small model once read 13.Rxd7 as taking the rook on d8.
    assert_eq!(
        v["best_line_in_words"][0],
        "13. Rxd7: White rook d1 takes knight on d7, now attacks pawn a7 (undefended) \
         and queen e7 and rook d8",
        "{v}"
    );
    assert!(v["continuation_in_words"]
        .as_array()
        .is_some_and(|a| !a.is_empty()));
}

const OPERA_13: &str = "3rkb1r/p2nqppp/5n2/1B2p1B1/4P3/1Q6/PPP2PPP/2KR3R w k - 3 13";

#[test]
fn check_plan_spots_the_wrong_move_order() {
    let Some(mut a) = analyzer() else { return };
    let b: Board = OPERA_13.parse().unwrap();
    let v: Value =
        serde_json::from_str(&run(&mut a, &b, "check_plan", r#"{"plan_moves":"Rxd7"}"#)).unwrap();
    assert_eq!(v["verdict"], "engine_agrees", "{v}");
    // Same idea, but starting with the bishop trade: Rxd7 is the engine's first move.
    let v: Value = serde_json::from_str(&run(
        &mut a,
        &b,
        "check_plan",
        r#"{"plan_moves":"Bxf6 Rxd7"}"#,
    ))
    .unwrap();
    assert_eq!(v["verdict"], "right_idea_wrong_order", "{v}");
    assert_eq!(v["plan_moves_in_engine_line"][0]["engine_move"], "13. Rxd7");
    assert!(v["verdict_text"]
        .as_str()
        .unwrap()
        .starts_with("Right idea"));
    let v: Value =
        serde_json::from_str(&run(&mut a, &b, "check_plan", r#"{"plan_moves":"Ke2"}"#)).unwrap();
    assert!(v["error"].is_string(), "{v}");
}

#[test]
fn explore_bundle_for_the_side_not_to_move_uses_a_free_move() {
    use trainer_llm::modes::{bundle, Mode};
    let Some(mut a) = analyzer() else { return };
    let b: Board = OPERA_13.parse().unwrap();
    let own = bundle(&mut a, &b, Mode::Explore(trainer_core::Color::White)).unwrap();
    assert!(own.free_move_lines.is_none());
    assert_eq!(own.engine_lines.lines.len(), 3);
    assert!(own.opponent_threat.is_some());

    let other = bundle(&mut a, &b, Mode::Explore(trainer_core::Color::Black)).unwrap();
    assert_eq!(other.for_side, "black");
    let free = other.free_move_lines.expect("free-move lines for Black");
    assert_eq!(free.side_to_move, "black");
    assert!(
        free.lines[0].line.starts_with("13..."),
        "{}",
        free.lines[0].line
    );
}

/// A user's line where the opponent's reply is a blunder: the final eval
/// (+6) is not the value of the plan, and the tool must say so.
#[test]
fn test_line_warns_when_the_opponent_blunders_in_the_users_line() {
    let Some(mut a) = analyzer() else { return };
    let b: Board = "r2qr1k1/ppbn2pp/2p1p3/2Ppp3/1P3P2/3QPN2/PB4PP/R4RK1 w - - 0 16"
        .parse()
        .unwrap();
    let v: Value = serde_json::from_str(&run(
        &mut a,
        &b,
        "test_line",
        r#"{"moves":"fxe5 Nxe5 Nxe5"}"#,
    ))
    .unwrap();
    assert!(v["eval_white"]["pawns"].as_f64().unwrap() > 3.0, "{v}");
    let w = v["warning"].as_str().expect("warning");
    assert!(w.starts_with("16... Nxe5 by Black is a blunder"), "{w}");
    assert_eq!(v["move_checks"][0]["played"], "16. fxe5");
    assert_eq!(v["move_checks"][1]["verdict"], "blunder");
    // A sound line gets no warning.
    let v: Value =
        serde_json::from_str(&run(&mut a, &b, "test_line", r#"{"moves":"fxe5"}"#)).unwrap();
    assert!(v["warning"].is_null(), "{v}");
    // "Rb1" is ambiguous here, not illegal.
    let v: Value =
        serde_json::from_str(&run(&mut a, &b, "test_line", r#"{"moves":"Rb1"}"#)).unwrap();
    assert!(v["error"].as_str().unwrap().contains("Rab1, Rfb1"), "{v}");
}

#[test]
fn move_purpose_finds_what_the_last_move_prevents() {
    let Some(mut a) = analyzer() else { return };
    // WCh 2026 g6 after 16...Bd5: without 17.a3, Black has 17...Nb4 with
    // ...Nxa2+; after a3, Nb4 loses the knight to axb4.
    let before: Board = "r2q2k1/pp2p1bp/1nn3p1/3b4/3pNB2/5Q2/PPP2PPP/2KR1B1R w - - 4 17"
        .parse()
        .unwrap();
    let mv = trainer_core::notation::parse_san(&before, "a3").unwrap();
    let mut after = before.clone();
    after.play(mv);
    let v: Value = serde_json::from_str(&trainer_llm::tools::run_with(
        &mut a,
        &after,
        Some((&before, mv)),
        "move_purpose",
        "{}",
    ))
    .unwrap();
    let nb4 = v["opponent_ideas"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["idea"] == "17... Nb4")
        .unwrap_or_else(|| panic!("{v:#}"));
    assert_eq!(nb4["status"], "now_loses", "{v:#}");
    assert!(nb4["text"].as_str().unwrap().contains("axb4"), "{v:#}");
    // The order of the prevented ideas depends on the Stockfish version
    // (CI's Ubuntu package lists Rc8 first).
    let summary = v["summary"].as_str().unwrap();
    let prevents = summary.split("prevents ").nth(1).unwrap_or_default();
    assert!(prevents.contains("17... Nb4"), "{v:#}");
    // Without a played move and without `move`, the model is told to give one.
    let e: Value = serde_json::from_str(&run(&mut a, &after, "move_purpose", "{}")).unwrap();
    assert!(e["error"].is_string());
}
