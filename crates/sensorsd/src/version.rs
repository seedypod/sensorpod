//! Which build this is. The version alone doesn't say on the dev channel, where every build
//! of a version shares it, so the commit is stamped in by `build.rs`.

/// The workspace version, e.g. `0.1.0`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Version and short commit, e.g. `0.1.0+989ccdc`; the version alone when the commit isn't known.
pub const BUILD: &str = env!("SENSORSD_BUILD");

/// The full commit hash, when the build knew it.
pub fn commit() -> Option<&'static str> {
    Some(env!("SENSORSD_COMMIT")).filter(|commit| !commit.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_build_is_the_version_with_the_commit_when_there_is_one() {
        match commit() {
            Some(commit) => assert_eq!(BUILD, format!("{VERSION}+{}", &commit[..7])),
            None => assert_eq!(BUILD, VERSION),
        }
    }
}
