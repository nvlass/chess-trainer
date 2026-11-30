//! The game library: a folder of PGN files (one game per file; sub-folders
//! are folders in the library) in the per-user data directory. The list is
//! read from the files themselves, so PGNs copied in by hand show up too.
//! Ids are paths relative to the library root and are checked so they can
//! never leave it. Deleting moves a file to `.trash`.

use anyhow::{bail, Context, Result};
use serde::Serialize;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;
use trainer_core::pgn;

/// `<data dir>/library`.
pub fn root() -> Option<PathBuf> {
    crate::stockfish::data_dir().map(|d| d.join("library"))
}

/// The file for an id: a relative path of plain names ending in `.pgn`, not
/// inside a hidden folder.
pub fn resolve(root: &Path, id: &str) -> Result<PathBuf> {
    let rel = Path::new(id);
    let plain = !id.is_empty()
        && rel.components().all(|c| match c {
            Component::Normal(s) => !s.to_string_lossy().starts_with('.'),
            _ => false,
        });
    if !plain || rel.extension().and_then(|e| e.to_str()) != Some("pgn") {
        bail!("not a library game: {id}");
    }
    Ok(root.join(rel))
}

/// A folder name from the page: plain names separated by `/`, or empty.
fn folder_path(folder: &str) -> Result<PathBuf> {
    let folder = folder.trim().trim_matches('/');
    if folder.is_empty() {
        return Ok(PathBuf::new());
    }
    let p = Path::new(folder);
    let ok = p.components().all(|c| match c {
        Component::Normal(s) => !s.to_string_lossy().starts_with('.'),
        _ => false,
    });
    if !ok {
        bail!("not a folder name: {folder}");
    }
    Ok(p.to_path_buf())
}

fn id_of(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

fn modified(path: &Path) -> u64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as u64)
}

#[derive(Serialize, Debug, Clone)]
pub struct Entry {
    pub id: String,
    /// "" for the top level.
    pub folder: String,
    pub title: String,
    pub white: String,
    pub black: String,
    pub event: String,
    pub date: String,
    pub result: String,
    /// Main-line half-moves of the first game.
    pub plies: usize,
    pub variations: usize,
    /// Coach answers saved in comments.
    pub notes: usize,
    pub games: usize,
    /// Milliseconds since the Unix epoch.
    pub modified: u64,
    pub error: Option<String>,
}

fn count_variations(line: &[pgn::Ply]) -> usize {
    line.iter()
        .map(|p| {
            p.variations.len()
                + p.variations
                    .iter()
                    .map(|v| count_variations(v))
                    .sum::<usize>()
        })
        .sum()
}

fn entry(root: &Path, path: &Path) -> Entry {
    let id = id_of(root, path);
    let folder = id.rsplit_once('/').map_or("", |(f, _)| f).to_string();
    let mut e = Entry {
        title: path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default(),
        id,
        folder,
        white: String::new(),
        black: String::new(),
        event: String::new(),
        date: String::new(),
        result: String::new(),
        plies: 0,
        variations: 0,
        notes: 0,
        games: 0,
        modified: modified(path),
        error: None,
    };
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(err) => {
            e.error = Some(err.to_string());
            return e;
        }
    };
    e.notes = text.matches("Coach (").count();
    match pgn::parse_games(&text) {
        Ok(games) => {
            e.games = games.len();
            if let Some(g) = games.first() {
                let tag = |k: &str| g.header(k).filter(|v| *v != "?").unwrap_or("").to_string();
                e.white = tag("White");
                e.black = tag("Black");
                e.event = tag("Event");
                e.date = tag("Date")
                    .replace("??", "")
                    .trim_end_matches('.')
                    .to_string();
                e.result = g.result.clone().unwrap_or_default();
                e.plies = g.plies.len();
                e.variations = count_variations(&g.plies);
            }
        }
        Err(err) => e.error = Some(err.to_string()),
    }
    e
}

/// Every folder under the root (hidden ones skipped), empty ones included,
/// as ids ("Openings/Sicilian"), sorted.
pub fn folders(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() && !e.file_name().to_string_lossy().starts_with('.') {
                out.push(id_of(root, &p));
                stack.push(p);
            }
        }
    }
    out.sort();
    out
}

/// Every `.pgn` under the root (hidden folders skipped), newest first.
pub fn list(root: &Path) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            let hidden = e.file_name().to_string_lossy().starts_with('.');
            if hidden {
                continue;
            }
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().and_then(|x| x.to_str()) == Some("pgn") {
                out.push(entry(root, &p));
            }
        }
    }
    out.sort_by_key(|e| std::cmp::Reverse(e.modified));
    out
}

/// "Morphy - Duke Karl, Paris 1858": a readable file name, without
/// characters that file systems or URLs dislike.
pub fn file_stem(title: &str) -> String {
    let s: String = title
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || " -_.,()".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let s = s.trim_matches(|c: char| c == '.' || c == ' ' || c == '_');
    let s: String = s.chars().take(80).collect();
    if s.is_empty() {
        "Game".into()
    } else {
        s
    }
}

pub struct Saved {
    pub id: String,
    pub modified: u64,
    /// The game changed on disk since it was opened; saved as a copy.
    pub copied: bool,
}

/// Write `text` to an existing id (if it has not changed on disk since
/// `expected` — otherwise to a copy), or to a new file named after `title`
/// in `folder`.
pub fn save(
    root: &Path,
    id: Option<&str>,
    expected: Option<u64>,
    title: &str,
    folder: &str,
    text: &str,
) -> Result<Saved> {
    let (path, copied) = match id {
        Some(id) => {
            let p = resolve(root, id)?;
            let changed = p.exists() && expected.is_some_and(|m| m != modified(&p));
            if changed {
                let dir = p.parent().unwrap_or(root).to_path_buf();
                let stem = p
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                (unique(&dir, &format!("{stem} (copy)")), true)
            } else {
                (p, false)
            }
        }
        None => (
            unique(&root.join(folder_path(folder)?), &file_stem(title)),
            false,
        ),
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let tmp = path.with_extension("pgn.tmp");
    std::fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, &path).with_context(|| format!("writing {}", path.display()))?;
    Ok(Saved {
        id: id_of(root, &path),
        modified: modified(&path),
        copied,
    })
}

/// `<dir>/<stem>.pgn`, or `<stem> 2.pgn`, `<stem> 3.pgn`, … if taken.
fn unique(dir: &Path, stem: &str) -> PathBuf {
    let first = dir.join(format!("{stem}.pgn"));
    if !first.exists() {
        return first;
    }
    (2..)
        .map(|n| dir.join(format!("{stem} {n}.pgn")))
        .find(|p| !p.exists())
        .expect("some name is free")
}

/// Rename a game and/or move it to another folder; a taken name gets a
/// number. Returns the new id. The file's mtime is kept.
pub fn move_game(root: &Path, id: &str, name: &str, folder: &str) -> Result<String> {
    let from = resolve(root, id)?;
    if !from.is_file() {
        bail!("no such game: {id}");
    }
    let stem = file_stem(name);
    let dir = root.join(folder_path(folder)?);
    let same_place = from.parent() == Some(dir.as_path())
        && from
            .file_stem()
            .map(|s| s.to_string_lossy() == stem.as_str())
            == Some(true);
    if same_place {
        return Ok(id.to_string());
    }
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let to = unique(&dir, &stem);
    std::fs::rename(&from, &to).with_context(|| format!("moving {id}"))?;
    Ok(id_of(root, &to))
}

/// Create a folder (and its parents). Returns its id.
pub fn create_folder(root: &Path, folder: &str) -> Result<String> {
    let rel = folder_path(folder)?;
    if rel.as_os_str().is_empty() {
        bail!("the folder needs a name");
    }
    std::fs::create_dir_all(root.join(&rel))?;
    Ok(id_of(root, &root.join(rel)))
}

/// Rename or move a folder with everything in it; refuses to merge into an
/// existing folder or to move a folder into itself.
pub fn rename_folder(root: &Path, from: &str, to: &str) -> Result<String> {
    let (f, t) = (folder_path(from)?, folder_path(to)?);
    if f.as_os_str().is_empty() || t.as_os_str().is_empty() {
        bail!("the folder needs a name");
    }
    if t.starts_with(&f) {
        bail!("cannot move a folder into itself");
    }
    let (fp, tp) = (root.join(&f), root.join(&t));
    if !fp.is_dir() {
        bail!("no such folder: {from}");
    }
    if tp.exists() {
        bail!("a folder named {to} already exists");
    }
    if let Some(parent) = tp.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::rename(&fp, &tp).with_context(|| format!("renaming {from}"))?;
    Ok(id_of(root, &tp))
}

/// Remove a folder; only when nothing visible is left in it (games are
/// deleted one by one, to the trash).
pub fn delete_folder(root: &Path, folder: &str) -> Result<()> {
    let rel = folder_path(folder)?;
    if rel.as_os_str().is_empty() {
        bail!("the folder needs a name");
    }
    let p = root.join(rel);
    let visible = std::fs::read_dir(&p)
        .with_context(|| format!("no such folder: {folder}"))?
        .flatten()
        .any(|e| !e.file_name().to_string_lossy().starts_with('.'));
    if visible {
        bail!("{folder} is not empty");
    }
    std::fs::remove_dir_all(&p).with_context(|| format!("removing {folder}"))?;
    Ok(())
}

pub fn read(root: &Path, id: &str) -> Result<(String, u64)> {
    let p = resolve(root, id)?;
    let text = std::fs::read_to_string(&p).with_context(|| format!("reading {id}"))?;
    Ok((text, modified(&p)))
}

/// Moved to `.trash/<id>` (with a number if that is taken), not erased.
pub fn trash(root: &Path, id: &str) -> Result<()> {
    let p = resolve(root, id)?;
    if !p.is_file() {
        bail!("no such game: {id}");
    }
    let target = root.join(".trash").join(id);
    let dir = target.parent().unwrap_or(root).to_path_buf();
    std::fs::create_dir_all(&dir)?;
    let stem = target
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    std::fs::rename(&p, unique(&dir, &stem))
        .with_context(|| format!("moving {id} to the trash"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_root(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ct-lib-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn ids_cannot_leave_the_library() {
        let r = Path::new("/lib");
        assert!(resolve(r, "Morphy/opera.pgn").is_ok());
        for bad in [
            "../x.pgn",
            "/etc/x.pgn",
            "a/../../x.pgn",
            ".trash/x.pgn",
            "x.txt",
            "",
            "a/.hidden/x.pgn",
        ] {
            assert!(resolve(r, bad).is_err(), "{bad}");
        }
        assert!(folder_path("../up").is_err());
        assert!(folder_path("/abs").is_ok()); // leading '/' is trimmed
        assert_eq!(
            folder_path(" Openings/Sicilian ").unwrap(),
            PathBuf::from("Openings/Sicilian")
        );
    }

    #[test]
    fn file_names_are_readable_and_safe() {
        assert_eq!(
            file_stem("Paul Morphy – Duke Karl / Count Isouard  Paris 1858.??.??"),
            "Paul Morphy _ Duke Karl _ Count Isouard Paris 1858"
        );
        assert_eq!(file_stem("  ../..  "), "Game");
        assert_eq!(file_stem(""), "Game");
    }

    #[test]
    fn save_list_reopen_and_trash() {
        let root = tmp_root("cycle");
        let pgn = "[White \"A\"]\n[Black \"B\"]\n\n1. e4 {Coach (m): hi} (1. d4) 1... e5 1-0\n";
        let s = save(&root, None, None, "A - B", "Openings", pgn).unwrap();
        assert_eq!(s.id, "Openings/A - B.pgn");
        let again = save(&root, None, None, "A - B", "Openings", pgn).unwrap();
        assert_eq!(again.id, "Openings/A - B 2.pgn");

        let l = list(&root);
        assert_eq!(l.len(), 2);
        let e = l.iter().find(|e| e.id == s.id).unwrap();
        assert_eq!(
            (
                e.folder.as_str(),
                e.white.as_str(),
                e.plies,
                e.variations,
                e.notes
            ),
            ("Openings", "A", 2, 1, 1)
        );

        // Unchanged on disk: overwritten in place.
        let (_, m) = read(&root, &s.id).unwrap();
        let s2 = save(&root, Some(&s.id), Some(m), "", "", pgn).unwrap();
        assert_eq!((s2.id.as_str(), s2.copied), (s.id.as_str(), false));
        // Changed since it was opened: kept as a copy.
        let s3 = save(&root, Some(&s.id), Some(1), "", "", pgn).unwrap();
        assert_eq!(
            (s3.id.as_str(), s3.copied),
            ("Openings/A - B (copy).pgn", true)
        );

        // Rename and move keep the file; a taken name gets a number.
        let moved = move_game(&root, &again.id, "Renamed", "Later/Deep").unwrap();
        assert_eq!(moved, "Later/Deep/Renamed.pgn");
        assert_eq!(
            move_game(&root, &moved, "Renamed", "Later/Deep").unwrap(),
            moved
        );
        save(&root, None, None, "Renamed", "", pgn).unwrap();
        assert_eq!(
            move_game(&root, &moved, "Renamed", "").unwrap(),
            "Renamed 2.pgn"
        );
        assert!(move_game(&root, "Renamed 2.pgn", "x", "../out").is_err());

        // Folders: create, rename (not into itself, not onto another), delete only when empty.
        assert_eq!(
            create_folder(&root, "Endgames/Rook").unwrap(),
            "Endgames/Rook"
        );
        assert!(folders(&root).contains(&"Endgames/Rook".to_string()));
        assert!(rename_folder(&root, "Endgames", "Endgames/Sub").is_err());
        assert!(rename_folder(&root, "Endgames", "Openings").is_err());
        assert_eq!(
            rename_folder(&root, "Endgames", "Technique/Endgames").unwrap(),
            "Technique/Endgames"
        );
        assert!(delete_folder(&root, "Openings").is_err(), "not empty");
        assert!(delete_folder(&root, "Technique").is_err(), "holds a folder");
        delete_folder(&root, "Technique/Endgames/Rook").unwrap();
        assert!(!folders(&root).contains(&"Technique/Endgames/Rook".to_string()));
        assert!(delete_folder(&root, "").is_err() && create_folder(&root, "..").is_err());

        trash(&root, &s.id).unwrap();
        assert!(!root.join(&s.id).exists());
        assert!(root.join(".trash").join(&s.id).exists());
        assert!(list(&root).iter().all(|e| e.id != s.id), "trash is hidden");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
