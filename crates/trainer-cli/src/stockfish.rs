//! Download the official Stockfish build when none is installed. Stockfish
//! (GPL) stays a separate program: it is fetched by the user's choice from
//! the official GitHub releases, checked against the SHA-256 GitHub lists
//! for the file, and kept in the per-user data directory; it is never part
//! of our archive.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

const LATEST: &str = "https://api.github.com/repos/official-stockfish/Stockfish/releases/latest";

/// `$CHESS_TRAINER_DATA`, else the OS's per-user data directory.
pub fn data_dir() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("CHESS_TRAINER_DATA").filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(p));
    }
    let var = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let dir = if cfg!(windows) {
        var("LOCALAPPDATA")?
    } else if cfg!(target_os = "macos") {
        var("HOME")?.join("Library/Application Support")
    } else {
        var("XDG_DATA_HOME").or_else(|| var("HOME").map(|h| h.join(".local/share")))?
    };
    Some(dir.join("chess-trainer"))
}

fn exe_name() -> &'static str {
    if cfg!(windows) {
        "stockfish.exe"
    } else {
        "stockfish"
    }
}

/// The downloaded engine, if there is one.
pub fn installed() -> Option<PathBuf> {
    let p = data_dir()?.join("stockfish").join(exe_name());
    p.is_file().then_some(p)
}

#[derive(Deserialize, Clone, Debug)]
pub struct Asset {
    pub name: String,
    pub size: u64,
    pub browser_download_url: String,
    /// "sha256:<hex>", listed by GitHub for release assets.
    #[serde(default)]
    pub digest: Option<String>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Release {
    pub tag_name: String,
    pub name: String,
    pub assets: Vec<Asset>,
}

/// What would be downloaded for this computer.
#[derive(Serialize, Clone, Debug)]
pub struct Offer {
    pub version: String,
    pub file: String,
    pub size: u64,
    pub url: String,
}

/// The release file for an OS/arch (`std::env::consts` spelling). Stockfish
/// ships one "universal" build per platform, which picks the CPU features
/// itself.
pub fn pick_asset<'a>(assets: &'a [Asset], os: &str, arch: &str) -> Option<&'a Asset> {
    let arch = match arch {
        "x86_64" => "x86-64",
        "aarch64" => "arm64",
        other => other,
    };
    let prefix = match os {
        "macos" => "stockfish-macos-".to_string(),
        "linux" => format!("stockfish-linux-{arch}"),
        "windows" => format!("stockfish-windows-{arch}"),
        _ => return None,
    };
    let ext = if os == "windows" { ".zip" } else { ".tar.gz" };
    let mut found: Vec<&Asset> = assets
        .iter()
        .filter(|a| a.name.starts_with(&prefix) && a.name.ends_with(ext))
        .collect();
    // Prefer the universal build if a release also has specialised ones.
    found.sort_by_key(|a| !a.name.contains("universal"));
    found.first().copied()
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .build()
        .into()
}

pub fn latest_release() -> Result<Release> {
    let mut resp = agent(Duration::from_secs(15))
        .get(LATEST)
        .header("Accept", "application/vnd.github+json")
        .call()
        .context("asking GitHub for the latest Stockfish release")?;
    let text = resp.body_mut().read_to_string()?;
    serde_json::from_str(&text).context("reading the Stockfish release list")
}

pub fn offer() -> Result<(Release, Offer)> {
    let rel = latest_release()?;
    let a = pick_asset(&rel.assets, std::env::consts::OS, std::env::consts::ARCH)
        .with_context(|| {
            format!(
                "{} has no build for {} {}; install Stockfish yourself",
                rel.name,
                std::env::consts::OS,
                std::env::consts::ARCH
            )
        })?
        .clone();
    let offer = Offer {
        version: rel.name.clone(),
        file: a.name.clone(),
        size: a.size,
        url: a.browser_download_url.clone(),
    };
    Ok((rel, offer))
}

/// Download, verify, unpack and test the engine; returns its path. Calls
/// `progress(done, total)` while downloading.
pub fn install(progress: &dyn Fn(u64, u64)) -> Result<PathBuf> {
    let (rel, offer) = offer()?;
    let asset = rel
        .assets
        .iter()
        .find(|a| a.name == offer.file)
        .expect("offered asset is in the release");
    let Some(want) = asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
    else {
        bail!(
            "GitHub lists no SHA-256 for {}; not installing an unverified file",
            asset.name
        );
    };
    let root = data_dir()
        .context("no data directory (set CHESS_TRAINER_DATA)")?
        .join("stockfish");
    std::fs::create_dir_all(&root).with_context(|| format!("creating {}", root.display()))?;

    let archive = root.join(&asset.name);
    let got = download(&asset.browser_download_url, &archive, asset.size, progress)?;
    if !got.eq_ignore_ascii_case(want) {
        let _ = std::fs::remove_file(&archive);
        bail!(
            "checksum mismatch for {} (expected {want}, got {got})",
            asset.name
        );
    }

    // The unpacked release (licence, source pointers) is kept next to the
    // program we run.
    let unpack = root.join(&rel.tag_name);
    let _ = std::fs::remove_dir_all(&unpack);
    std::fs::create_dir_all(&unpack)?;
    unpack_archive(&archive, &unpack)?;
    let _ = std::fs::remove_file(&archive);
    let bin = find_binary(&unpack)
        .with_context(|| format!("no Stockfish program found in {}", asset.name))?;
    let target = root.join(exe_name());
    let _ = std::fs::remove_file(&target);
    // Moved, not copied: the program is ~100 MB; the release's licence and
    // source files stay in the unpacked folder.
    std::fs::rename(&bin, &target).with_context(|| format!("moving to {}", target.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755))?;
    }
    trainer_core::engine::Engine::start(&target).with_context(|| {
        format!(
            "the downloaded engine at {} does not start",
            target.display()
        )
    })?;
    std::fs::write(
        root.join("VERSION"),
        format!("{}\n{}\n", rel.name, asset.name),
    )?;
    Ok(target)
}

/// Streams to `<path>.part`, hashing as it goes; returns the hex SHA-256.
fn download(url: &str, path: &Path, size: u64, progress: &dyn Fn(u64, u64)) -> Result<String> {
    let part = path.with_extension("part");
    let resp = agent(Duration::from_secs(600))
        .get(url)
        .call()
        .with_context(|| format!("downloading {url}"))?;
    let mut reader = resp.into_body().into_reader();
    let mut out =
        std::fs::File::create(&part).with_context(|| format!("creating {}", part.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut done = 0u64;
    loop {
        let n = reader.read(&mut buf).context("download interrupted")?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n])?;
        done += n as u64;
        progress(done, size);
    }
    out.flush()?;
    drop(out);
    std::fs::rename(&part, path)?;
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// `tar` unpacks both .tar.gz and (on Windows 10+, bsdtar) .zip.
fn unpack_archive(archive: &Path, into: &Path) -> Result<()> {
    let st = std::process::Command::new("tar")
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(into)
        .status()
        .context("running tar to unpack Stockfish")?;
    if !st.success() {
        bail!("tar could not unpack {}", archive.display());
    }
    Ok(())
}

/// The largest file named `stockfish*` (without a text extension).
fn find_binary(dir: &Path) -> Option<PathBuf> {
    let mut best: Option<(u64, PathBuf)> = None;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).ok()?.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            let name = p.file_name()?.to_string_lossy().to_lowercase();
            let texty = [".txt", ".md", ".sh", ".py", ".nnue"]
                .iter()
                .any(|x| name.ends_with(x));
            if !name.starts_with("stockfish") || texty {
                continue;
            }
            let size = e.metadata().map(|m| m.len()).unwrap_or(0);
            if best.as_ref().is_none_or(|(s, _)| size > *s) {
                best = Some((size, p));
            }
        }
    }
    best.map(|(_, p)| p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(name: &str) -> Asset {
        Asset {
            name: name.into(),
            size: 1,
            browser_download_url: format!("https://example.com/{name}"),
            digest: Some("sha256:00".into()),
        }
    }

    /// The asset names of Stockfish 19.
    fn sf19() -> Vec<Asset> {
        [
            "stockfish-android-arm64-universal.tar.gz",
            "stockfish-android-armv7-neon.tar.gz",
            "stockfish-linux-arm64-universal.tar.gz",
            "stockfish-linux-riscv64-universal.tar.gz",
            "stockfish-linux-x86-64-universal.tar.gz",
            "stockfish-macos-universal.tar.gz",
            "stockfish-windows-arm64-universal.zip",
            "stockfish-windows-x86-64-universal.zip",
        ]
        .iter()
        .map(|n| asset(n))
        .collect()
    }

    #[test]
    fn picks_the_build_for_each_platform() {
        let a = sf19();
        let pick = |os, arch| pick_asset(&a, os, arch).map(|a| a.name.as_str());
        assert_eq!(
            pick("macos", "aarch64"),
            Some("stockfish-macos-universal.tar.gz")
        );
        assert_eq!(
            pick("macos", "x86_64"),
            Some("stockfish-macos-universal.tar.gz")
        );
        assert_eq!(
            pick("linux", "x86_64"),
            Some("stockfish-linux-x86-64-universal.tar.gz")
        );
        assert_eq!(
            pick("linux", "aarch64"),
            Some("stockfish-linux-arm64-universal.tar.gz")
        );
        assert_eq!(
            pick("windows", "x86_64"),
            Some("stockfish-windows-x86-64-universal.zip")
        );
        assert_eq!(
            pick("windows", "aarch64"),
            Some("stockfish-windows-arm64-universal.zip")
        );
        assert_eq!(pick("freebsd", "x86_64"), None);
    }

    #[test]
    fn prefers_universal_over_specialised_builds() {
        let a: Vec<Asset> = [
            "stockfish-linux-x86-64-avx2.tar.gz",
            "stockfish-linux-x86-64-universal.tar.gz",
        ]
        .iter()
        .map(|n| asset(n))
        .collect();
        assert_eq!(
            pick_asset(&a, "linux", "x86_64").unwrap().name,
            "stockfish-linux-x86-64-universal.tar.gz"
        );
    }

    #[test]
    fn finds_the_program_among_the_release_files() {
        let dir = std::env::temp_dir().join(format!("sf-find-{}", std::process::id()));
        let sub = dir.join("stockfish");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("stockfish-macos-universal"), vec![0u8; 100]).unwrap();
        std::fs::write(sub.join("stockfish-readme.md"), vec![0u8; 500]).unwrap();
        std::fs::write(sub.join("Copying.txt"), vec![0u8; 900]).unwrap();
        assert_eq!(
            find_binary(&dir).unwrap().file_name().unwrap(),
            "stockfish-macos-universal"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
