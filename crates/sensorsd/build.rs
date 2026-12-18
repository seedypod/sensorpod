//! Stamps the commit the binary was built from, so two builds of one version can be told
//! apart (the dev channel of ADR 0011). `SENSORSD_COMMIT` wins when it is a commit hash:
//! the release scripts set it, because `cross` builds in a container that has no git.
//! Otherwise git is asked, and a build from a tarball has no commit.

use std::path::Path;
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let dir = std::env::var("CARGO_MANIFEST_DIR").ok()?;
    let out = Command::new("git").args(args).current_dir(dir).output().ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    (out.status.success() && !text.trim().is_empty()).then(|| text.trim().to_owned())
}

fn is_commit(text: &str) -> bool {
    (7..=40).contains(&text.len()) && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn main() {
    println!("cargo:rerun-if-env-changed=SENSORSD_COMMIT");
    // Every commit and checkout appends to HEAD's log.
    for file in ["HEAD", "logs/HEAD"] {
        if let Some(path) = git(&["rev-parse", "--path-format=absolute", "--git-path", file]) {
            if Path::new(&path).exists() {
                println!("cargo:rerun-if-changed={path}");
            }
        }
    }
    let commit = std::env::var("SENSORSD_COMMIT")
        .ok()
        .map(|c| c.trim().to_owned())
        .filter(|c| is_commit(c))
        .or_else(|| git(&["rev-parse", "HEAD"]).filter(|c| is_commit(c)))
        .unwrap_or_default();
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let build = match commit.get(..7) {
        Some(short) => format!("{version}+{short}"),
        None => version,
    };
    println!("cargo:rustc-env=SENSORSD_COMMIT={commit}");
    println!("cargo:rustc-env=SENSORSD_BUILD={build}");
}
