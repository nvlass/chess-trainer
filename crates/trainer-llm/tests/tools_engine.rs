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
}
