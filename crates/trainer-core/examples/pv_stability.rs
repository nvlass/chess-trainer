//! How far can an engine line be trusted as a "plan"? For positions from
//! PGN games: the principal variation at a fixed depth, then a fresh search
//! at every ply along it. Measures how long the exact moves survive, and how
//! long the *positional changes* (profile facts gained or lost, pieces
//! traded) survive when the line is rebuilt from fresh searches.
//! See docs/decisions.md (D4).
//!
//! cargo run --release -p trainer-core --example pv_stability -- \
//!     --depth 20 --out pv.jsonl games/*.pgn

use std::collections::BTreeSet;
use std::io::Write;

use serde::{Deserialize, Serialize};
use trainer_core::analysis::Analyzer;
use trainer_core::engine::{Engine, Limit, Score};
use trainer_core::{features, notation, pgn, plan, profile, Board, Move};

const PLIES: [usize; 4] = [20, 30, 40, 50];
const MAX: usize = 16;
const HORIZONS: [usize; 4] = [4, 8, 12, 16];

/// Positional state as comparable tokens; a line's "goals" are the tokens
/// it adds or removes.
fn tokens(b: &Board) -> BTreeSet<String> {
    let p = profile::profile(b);
    let f = features::features(b);
    let mut t = BTreeSet::new();
    for (s, sp, pawns, mat) in [
        ("W", &p.white, &f.pawns_white, &f.material.white),
        ("B", &p.black, &f.pawns_black, &f.material.black),
    ] {
        for sq in &pawns.passed {
            t.insert(format!("{s} passed pawn {}-file", &sq[..1]));
        }
        for sq in &pawns.isolated {
            t.insert(format!("{s} isolated pawn {}-file", &sq[..1]));
        }
        for o in sp.outposts.iter().filter(|o| o.occupied_by.is_some()) {
            t.insert(format!("{s} piece on outpost {}", o.square));
        }
        for bi in &sp.bishops {
            t.insert(format!("{s} {} bishop", bi.squares));
            if bi.verdict == "bad" {
                t.insert(format!("{s} bad {} bishop", bi.squares));
            }
        }
        for r in &sp.rooks {
            let file = &r.piece[1..2];
            if r.open_file {
                t.insert(format!("{s} rook on open {file}-file"));
            }
            if r.seventh_rank {
                t.insert(format!("{s} rook on 7th"));
            }
        }
        for fl in &sp.doubled_rooks {
            t.insert(format!("{s} doubled rooks {fl}-file"));
        }
        for w in &sp.backward_pawns {
            t.insert(format!("{s} backward pawn {}", w.square));
        }
        for m in &sp.majorities {
            t.insert(format!("{s} {} majority", m.wing));
        }
        t.insert(format!("{s} knights {}", mat.knights));
        t.insert(format!("{s} rooks {}", mat.rooks));
        t.insert(format!("{s} queens {}", mat.queens));
        t.insert(format!("{s} pawns {}", mat.pawns));
    }
    t
}

fn after(b: &Board, moves: &[Move]) -> Board {
    let mut b = b.clone();
    for &m in moves {
        b.play(m);
    }
    b
}

fn goals(start: &BTreeSet<String>, b: &Board) -> BTreeSet<String> {
    let end = tokens(b);
    let gained = end.difference(start).map(|t| format!("+ {t}"));
    let lost = start.difference(&end).map(|t| format!("- {t}"));
    gained.chain(lost).collect()
}

/// The root side's moves as plan keys (piece + target square).
fn keys(b: &Board, moves: &[Move]) -> BTreeSet<String> {
    let mut b = b.clone();
    let mut out = BTreeSet::new();
    for (i, &m) in moves.iter().enumerate() {
        let san = notation::san(&b, m);
        if i % 2 == 0 {
            if let Some(k) = plan::move_key(&san) {
                out.insert(format!("{k:?}"));
            }
        }
        b.play(m);
    }
    out
}

fn jaccard(a: &BTreeSet<String>, b: &BTreeSet<String>) -> Option<f64> {
    let u = a.union(b).count();
    (u > 0).then(|| a.intersection(b).count() as f64 / u as f64)
}

fn recall(of: &BTreeSet<String>, in_: &BTreeSet<String>) -> Option<f64> {
    (!of.is_empty()).then(|| of.intersection(in_).count() as f64 / of.len() as f64)
}

fn cp(s: Score) -> i32 {
    s.as_cp().clamp(-2000, 2000)
}

#[derive(Serialize, Deserialize)]
struct Horizon {
    plies: usize,
    pv_goals: Option<Vec<String>>,
    fresh_goals: Vec<String>,
    goal_jaccard: Option<f64>,
    goal_recall: Option<f64>,
    key_recall: Option<f64>,
    /// Fresh eval after n plies of the PV minus the root eval, root side's view.
    eval_drift_cp: Option<i32>,
}

#[derive(Serialize, Deserialize)]
struct Report {
    game: String,
    ply: usize,
    fen: String,
    root_eval_cp: i32,
    pv: String,
    pv_len: usize,
    /// agree[i]: a fresh search after i PV plies picks PV move i (i >= 1).
    agree: Vec<bool>,
    exact_survival: usize,
    fresh_line: String,
    horizons: Vec<Horizon>,
}

fn san_line(b: &Board, moves: &[Move]) -> String {
    let mut b = b.clone();
    let mut out = Vec::new();
    for &m in moves {
        out.push(notation::san(&b, m));
        b.play(m);
    }
    out.join(" ")
}

fn study(an: &mut Analyzer, game: &str, ply: usize, board: &Board) -> Option<Report> {
    if !board.checkers().is_empty() {
        return None;
    }
    let root = an.analyse(board, 1).ok()?;
    let best = root.best()?;
    let root_cp = cp(best.score);
    if root_cp.abs() > 300 {
        return None;
    }
    let pv: Vec<Move> = best.moves.iter().copied().take(MAX).collect();
    let mut agree = vec![true];
    let mut drift = vec![Some(0)];
    for i in 1..=pv.len() {
        let b = after(board, &pv[..i]);
        let a = an.analyse(&b, 1).ok()?;
        let Some(l) = a.best() else {
            drift.push(None);
            break;
        };
        let s = if i % 2 == 0 {
            cp(l.score)
        } else {
            -cp(l.score)
        };
        drift.push(Some(s - root_cp));
        if i < pv.len() {
            agree.push(l.moves.first() == Some(&pv[i]));
        }
    }
    let exact_survival = agree.iter().position(|a| !a).unwrap_or(agree.len());

    let mut fresh = Vec::new();
    let mut h = board.clone();
    for _ in 0..MAX {
        let a = an.analyse(&h, 1).ok()?;
        let Some(m) = a.best().and_then(|l| l.moves.first().copied()) else {
            break;
        };
        fresh.push(m);
        h.play(m);
    }

    let start = tokens(board);
    let horizons = HORIZONS
        .iter()
        .map(|&n| {
            let fg = goals(&start, &after(board, &fresh[..n.min(fresh.len())]));
            let pg = (pv.len() >= n).then(|| goals(&start, &after(board, &pv[..n])));
            let fk = keys(board, &fresh[..n.min(fresh.len())]);
            let pk = (pv.len() >= n).then(|| keys(board, &pv[..n]));
            Horizon {
                plies: n,
                goal_jaccard: pg.as_ref().and_then(|p| jaccard(p, &fg)),
                goal_recall: pg.as_ref().and_then(|p| recall(p, &fg)),
                key_recall: pk.as_ref().and_then(|p| recall(p, &fk)),
                eval_drift_cp: drift.get(n).copied().flatten(),
                pv_goals: pg.map(|g| g.into_iter().collect()),
                fresh_goals: fg.into_iter().collect(),
            }
        })
        .collect();
    Some(Report {
        game: game.into(),
        ply,
        fen: board.to_string(),
        root_eval_cp: root_cp,
        pv: san_line(board, &pv),
        pv_len: best.moves.len(),
        agree,
        exact_survival,
        fresh_line: san_line(board, &fresh),
        horizons,
    })
}

fn mean(xs: impl Iterator<Item = f64>) -> (f64, usize) {
    let v: Vec<f64> = xs.collect();
    let n = v.len();
    (
        if n == 0 {
            f64::NAN
        } else {
            v.iter().sum::<f64>() / n as f64
        },
        n,
    )
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut depth = 20;
    let mut out_path = None;
    let mut summary_only = false;
    let mut files = Vec::new();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--depth" => depth = args.next().and_then(|d| d.parse().ok()).expect("--depth N"),
            "--out" => out_path = args.next(),
            "--summary" => summary_only = true,
            _ => files.push(a),
        }
    }
    if summary_only {
        let reports: Vec<Report> = files
            .iter()
            .flat_map(|f| {
                std::fs::read_to_string(f)
                    .expect("read jsonl")
                    .lines()
                    .map(|l| serde_json::from_str(l).expect("report line"))
                    .collect::<Vec<_>>()
            })
            .collect();
        summarize(&format!("{} files", files.len()), &reports);
        return;
    }
    let engine = Engine::start_default().expect("no engine");
    let mut an = Analyzer::new(engine, Limit::Depth(depth));
    let mut out = out_path.map(|p| std::fs::File::create(p).expect("--out"));
    let mut reports = Vec::new();
    for path in &files {
        let text = std::fs::read_to_string(path).expect("read pgn");
        let name = std::path::Path::new(path)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        for g in pgn::parse_games(&text).unwrap_or_default() {
            for &ply in &PLIES {
                let Some(p) = g.plies.get(ply) else { continue };
                let board: Board = p.fen_before.parse().unwrap();
                if let Some(r) = study(&mut an, &name, ply, &board) {
                    eprintln!(
                        "{name} ply {ply}: pv {} plies, exact {}",
                        r.pv_len, r.exact_survival
                    );
                    if let Some(f) = out.as_mut() {
                        writeln!(f, "{}", serde_json::to_string(&r).unwrap()).unwrap();
                    }
                    reports.push(r);
                }
            }
        }
    }
    summarize(&format!("depth {depth}"), &reports);
}

fn summarize(label: &str, reports: &[Report]) {
    println!("{label}, {} positions", reports.len());
    let (m, _) = mean(reports.iter().map(|r| r.pv_len as f64));
    println!("PV length (plies, as reported): mean {m:.1}");
    let (m, _) = mean(reports.iter().map(|r| r.exact_survival as f64));
    println!("exact survival (plies until a fresh search disagrees): mean {m:.1}");
    let mut sorted: Vec<usize> = reports.iter().map(|r| r.exact_survival).collect();
    sorted.sort();
    if !sorted.is_empty() {
        println!("  median {}", sorted[sorted.len() / 2]);
    }
    println!("agreement by ply along the PV (fresh search picks the PV move):");
    for i in 1..MAX {
        let (m, n) =
            mean(
                reports
                    .iter()
                    .filter_map(|r| r.agree.get(i))
                    .map(|&a| if a { 1.0 } else { 0.0 }),
            );
        if n > 0 {
            println!("  ply {i:2}: {:3.0}% (n={n})", m * 100.0);
        }
    }
    println!("horizon | goal jaccard | goal recall | key recall | |eval drift| cp (fresh eval after n PV plies vs root)");
    for (k, n) in HORIZONS.iter().enumerate() {
        let f = |g: &dyn Fn(&Horizon) -> Option<f64>| {
            mean(reports.iter().filter_map(|r| g(&r.horizons[k])))
        };
        let (j, jn) = f(&|h| h.goal_jaccard);
        let (rc, _) = f(&|h| h.goal_recall);
        let (kr, _) = f(&|h| h.key_recall);
        let mut drifts: Vec<i32> = reports
            .iter()
            .filter_map(|r| r.horizons[k].eval_drift_cp.map(i32::abs))
            .collect();
        drifts.sort();
        let d = drifts.get(drifts.len() / 2).copied().unwrap_or(0);
        println!(
            "  {n:2}    |    {j:.2}      |    {rc:.2}     |   {kr:.2}     | median {d}  (n={jn})"
        );
    }
    println!("by game ply | positions | exact (median) | goal recall 8 / 12 | key recall 8 / 12");
    for ply in PLIES {
        let rs: Vec<&Report> = reports.iter().filter(|r| r.ply == ply).collect();
        if rs.is_empty() {
            continue;
        }
        let mut ex: Vec<usize> = rs.iter().map(|r| r.exact_survival).collect();
        ex.sort();
        let at = |k: usize, g: &dyn Fn(&Horizon) -> Option<f64>| {
            mean(rs.iter().filter_map(|r| g(&r.horizons[k]))).0
        };
        println!(
            "  {ply:3}       | {:3}       | {:2}             | {:.2} / {:.2}        | {:.2} / {:.2}",
            rs.len(),
            ex[ex.len() / 2],
            at(1, &|h| h.goal_recall),
            at(2, &|h| h.goal_recall),
            at(1, &|h| h.key_recall),
            at(2, &|h| h.key_recall)
        );
    }
}
