//! Integration tests against a real UCI engine. They are skipped (pass
//! trivially, with a note) when no engine is installed.

use trainer_core::analysis::{Analyzer, Verdict};
use trainer_core::engine::{locate_engine, Engine, Limit, Score};
use trainer_core::{notation, pgn, Board};

fn analyzer(depth: u32) -> Option<Analyzer> {
    let Some(path) = locate_engine() else {
        eprintln!("no UCI engine found; skipping");
        return None;
    };
    Some(Analyzer::new(
        Engine::start(&path).expect("engine starts"),
        Limit::Depth(depth),
    ))
}

#[test]
fn finds_mate_in_one() {
    let Some(mut a) = analyzer(10) else { return };
    let board: Board = "r1bqkb1r/pppp1ppp/2n2n2/4p2Q/2B1P3/8/PPPP1PPP/RNB1K1NR w KQkq - 4 4"
        .parse()
        .unwrap();
    let res = a.analyse(&board, 3).unwrap();
    let best = res.best().unwrap();
    assert_eq!(best.score, Score::Mate(1));
    assert_eq!(best.san, "4. Qxf7#");
    assert_eq!(res.lines.len(), 3);
}

#[test]
fn judges_a_blunder_and_the_best_move() {
    let Some(mut a) = analyzer(12) else { return };
    // 1. e4 e5 2. Qh5 Nc6 3. Bc4: Black must stop Qxf7#.
    let start = Board::default();
    let (_, board) = notation::parse_line(&start, "e4 e5 Qh5 Nc6 Bc4").unwrap();
    let blunder = notation::parse_move(&board, "Nf6").unwrap();
    let j = a.judge_move(&board, blunder).unwrap();
    assert_eq!(j.verdict, Verdict::Blunder);
    assert!(matches!(j.eval_after, Score::Mate(n) if n < 0));
    assert!(j.continuation.contains("Qxf7#"), "{}", j.continuation);

    let good = notation::parse_move(&board, "g6").unwrap();
    let j = a.judge_move(&board, good).unwrap();
    assert!(matches!(j.verdict, Verdict::Best | Verdict::Good), "{j:?}");
}

#[test]
fn threats_reveal_the_mate_threat() {
    let Some(mut a) = analyzer(10) else { return };
    let (_, board) = notation::parse_line(&Board::default(), "e4 e5 Qh5 Nc6 Bc4").unwrap();
    let t = a.threats(&board).unwrap().expect("not in check");
    assert_eq!(t.passing_side, "black");
    assert!(t.threat_line.starts_with("4. Qxf7#"), "{}", t.threat_line);
}

#[test]
fn test_line_evaluates_where_a_plan_leads() {
    let Some(mut a) = analyzer(10) else { return };
    let t = a.test_line(&Board::default(), "e4 e5 Ke2").unwrap();
    assert_eq!(t.line, "1. e4 e5 2. Ke2");
    assert_eq!(t.side_to_move, "black");
    assert!(t.eval_white.as_cp() < t.start_eval_white.as_cp());
}

#[test]
fn reviews_the_opera_game() {
    let Some(mut a) = analyzer(14) else { return };
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/opera.pgn"
    ))
    .unwrap();
    let game = pgn::parse_game(&text).unwrap();
    let review = a.review_game(&game, |_, _| {}).unwrap();
    assert_eq!(review.len(), 33);
    // 15...Nxd7 walks into 16.Qb8+! Nxb8 17.Rd8#. A depth-14 parent search
    // misses the queen sacrifice; the judge must still catch it.
    let nxd7 = &review[29].judgement;
    assert_eq!(nxd7.played, "Nxd7");
    assert_eq!(nxd7.verdict, Verdict::Blunder, "{nxd7:?}");
    assert_eq!(review[32].judgement.played, "Rd8#");
}

#[test]
fn classifies_a_blunder_that_allows_a_threatened_mate() {
    use trainer_core::mistakes::MistakeKind;
    let Some(mut a) = analyzer(14) else { return };
    // 1.e4 e5 2.Qh5 Nc6 3.Bc4: 3...Nf6?? 4.Qxf7#, threatened already.
    let b: Board = "r1bqkbnr/pppp1ppp/2n5/4p2Q/2B1P3/8/PPPP1PPP/RNB1K1NR b KQkq - 3 3"
        .parse()
        .unwrap();
    let mv = notation::parse_san(&b, "Nf6").unwrap();
    let (j, m) = a.classify_mistake(&b, mv).unwrap();
    assert_eq!(j.verdict, Verdict::Blunder);
    assert_eq!(
        m.kinds,
        vec![MistakeKind::AllowsMate, MistakeKind::IgnoresThreat]
    );
    assert!(
        m.facts
            .iter()
            .any(|f| f.contains("White mates in 1: 4. Qxf7#")),
        "{:?}",
        m.facts
    );

    // 2...Qg5?? hangs the queen to 3.Nxg5, which was not threatened before.
    let b: Board = "rnbqkbnr/pppp1ppp/8/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R b KQkq - 1 2"
        .parse()
        .unwrap();
    let mv = notation::parse_san(&b, "Qg5").unwrap();
    let (_, m) = a.classify_mistake(&b, mv).unwrap();
    assert!(
        m.kinds
            .starts_with(&[MistakeKind::LosesMaterial, MistakeKind::HangsMovedPiece]),
        "{:?}",
        m.kinds
    );
    assert!(
        m.kinds.contains(&MistakeKind::CreatesProblem),
        "{:?}",
        m.kinds
    );
}

#[test]
fn candidate_plans_rebuild_lines_and_find_shared_goals() {
    let Some(mut a) = analyzer(10) else { return };
    // Queen's Gambit Declined, exchange structure after 10 moves.
    let (_, board) = notation::parse_line(
        &Board::default(),
        "d4 d5 c4 e6 Nc3 Nf6 cxd5 exd5 Bg5 Be7 e3 c6 Bd3 Nbd7 Qc2 O-O Nf3 Re8 O-O Nf8",
    )
    .unwrap();
    let p = a
        .candidate_plans(&board, board.side_to_move(), Limit::Depth(10))
        .unwrap();
    assert_eq!(p.side, "White");
    assert!(!p.free_move);
    assert!(!p.lines.is_empty() && p.lines.len() <= 5);
    for l in &p.lines {
        let plies = notation::parse_line(&board, &l.line).unwrap().0.len();
        assert!(plies <= 12, "{}", l.line);
    }
    for g in &p.shared_goals {
        let n = p.lines.iter().filter(|l| l.goals.contains(&g.goal)).count();
        assert!(n >= 2 && n == g.lines.len(), "{g:?}");
    }
    assert!(p.facts[0].contains("good line"), "{:?}", p.facts);
    // The analyzer's own limit is restored.
    assert_eq!(a.limit, Limit::Depth(10));

    // Black's plans with a free move.
    let p = a
        .candidate_plans(&board, cozy_chess::Color::Black, Limit::Depth(10))
        .unwrap();
    assert!(p.free_move);
    assert!(
        p.lines[0].first_move.contains("..."),
        "{}",
        p.lines[0].first_move
    );
}

#[test]
fn trading_the_good_bishop_for_the_bad_one_costs_white() {
    let Some(mut a) = analyzer(10) else { return };
    // QGD exchange structure: Bd3 is White's good bishop, Bc8 Black's bad one.
    let board: Board = "r1bqrnk1/pp2bppp/2p2n2/3p2B1/3P4/2NBPN2/PPQ2PPP/R4RK1 w - - 8 11"
        .parse()
        .unwrap();
    let t = a
        .trade_value(&board, "d3".parse().unwrap(), "c8".parse().unwrap())
        .unwrap();
    assert_eq!(t.side, "White");
    assert!(
        t.change_for_side_pawns.unwrap() < -0.25,
        "{}",
        t.verdict_text
    );
    assert!(t.verdict_text.contains("is bad for White"));
    assert_eq!(t.material_text, "like for like");
    // Not quiet: the e5 pawn is loose.
    let loose: Board = "rnbqkbnr/pppp1ppp/8/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R b KQkq - 1 2"
        .parse()
        .unwrap();
    let e = a
        .trade_value(&loose, "f3".parse().unwrap(), "c8".parse().unwrap())
        .unwrap_err();
    assert!(e.to_string().contains("not quiet"));
}

#[test]
fn a_pawn_ending_with_the_opposition_depends_on_who_moves() {
    let Some(mut a) = analyzer(10) else { return };
    // Rooks on: with them off, Ke4/Pe3 against Ke6 wins only with Black to move.
    let board: Board = "r7/8/4k3/8/4K3/4P3/8/7R w - - 0 1".parse().unwrap();
    let p = a.pawn_ending(&board).unwrap();
    assert_eq!(
        p.fen_white_to_move.as_deref(),
        Some("8/8/4k3/8/4K3/4P3/8/8 w - - 0 1")
    );
    assert!(p.eval_white_if_white_to_move.unwrap().as_cp().abs() < 50);
    assert!(p.eval_white_if_black_to_move.unwrap().as_cp() > 300);
    assert!(p.verdict_text.contains("who moves first matters"));
}

#[test]
fn claims_about_a_move_are_checked_one_by_one() {
    use trainer_core::claims::{Claim, Truth};
    let Some(mut a) = analyzer(12) else { return };
    // Two Knights: 4. Ng5 attacks f7 (a real threat) and makes ...Nxe4 a mistake.
    let (_, b) = notation::parse_line(&Board::default(), "e4 e5 Nf3 Nc6 Bc4 Nf6").unwrap();
    let mv = notation::parse_move(&b, "Ng5").unwrap();
    let claims: Vec<Claim> = serde_json::from_str(
        r#"[{"kind":"attack","target":"f7"},{"kind":"prevent","opponent_move":"Nxe4"},
            {"kind":"attack","target":"a7"},{"kind":"prevent","opponent_move":"Qh4"}]"#,
    )
    .unwrap();
    let c = a.check_claims(&b, mv, &claims).unwrap();
    let v: Vec<Truth> = c.claims.iter().map(|r| r.verdict).collect();
    assert_eq!(
        v,
        [Truth::True, Truth::True, Truth::False, Truth::Unclear],
        "{:#?}",
        c.claims
    );
    assert!(
        c.claims[0].evidence.contains("real threat"),
        "{}",
        c.claims[0].evidence
    );

    // QGD exchange: 11. Bxf6 removes a defender of d5, and the bishop for
    // the knight costs White (the trade claim given square-for-square).
    let (_, b) = notation::parse_line(
        &Board::default(),
        "d4 d5 c4 e6 Nc3 Nf6 cxd5 exd5 Bg5 Be7 e3 c6 Bd3 Nbd7 Qc2 O-O Nf3 Re8 O-O Nf8",
    )
    .unwrap();
    let mv = notation::parse_move(&b, "Bxf6").unwrap();
    let claims: Vec<Claim> = serde_json::from_str(
        r#"[{"kind":"attack","target":"d5"},{"kind":"trade","piece":"f6","for_piece":"f6"}]"#,
    )
    .unwrap();
    let c = a.check_claims(&b, mv, &claims).unwrap();
    assert_eq!(c.claims[0].verdict, Truth::Partly);
    assert!(c.claims[0].evidence.contains("removes a defender"));
    assert_eq!(
        c.claims[1].verdict,
        Truth::False,
        "{}",
        c.claims[1].evidence
    );
    assert!(c.claims[1].evidence.contains("makes the trade itself"));
}

#[test]
fn plays_a_move_in_a_game_at_full_and_limited_strength() {
    let Some(path) = locate_engine() else {
        eprintln!("no UCI engine found; skipping");
        return;
    };
    let mut e = Engine::start(&path).expect("engine starts");
    // Both castlings are in the history: sent as e1g1, not king-takes-rook.
    let start = Board::default();
    let (moves, board) =
        notation::parse_line(&start, "e4 e5 Nf3 Nc6 Bc4 Bc5 O-O Nf6 d3 O-O").unwrap();
    let full = e.best_move(&start, &moves, Limit::Depth(12)).unwrap();
    assert!(notation::legal_moves(&board).contains(&full));
    e.set_elo(Some(1500)).unwrap();
    let weak = e.best_move(&start, &moves, Limit::MoveTimeMs(100)).unwrap();
    assert!(notation::legal_moves(&board).contains(&weak));
    e.set_elo(None).unwrap();
    let (moves, board) = notation::parse_line(&start, "e4 e5 Qh5 Nc6 Bc4 Nf6").unwrap();
    let mv = e.best_move(&start, &moves, Limit::Depth(10)).unwrap();
    assert_eq!(notation::san(&board, mv), "Qxf7#");
}
