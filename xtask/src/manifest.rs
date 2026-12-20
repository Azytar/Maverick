//! Reproducible build manifest for a binary used in a comparison.
//!
//! A benchmark or differential result is only reproducible if the two
//! binaries can be named exactly. This prints the fields that are observable
//! from the artifact and its checkout: the commit and dirty state, the
//! artifact's SHA-256, size and mtime, the toolchain, and the build inputs the
//! caller knows (features, profile, target, linker) plus the ones the
//! environment carries.
//!
//! Fields the environment cannot answer are printed as `unavailable` rather
//! than guessed. `sha256sum` is the only external helper; without it the hash
//! fields say so and the rest of the manifest is still emitted.

use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::UNIX_EPOCH;

use crate::command_output;

/// Build inputs that cannot be recovered from the artifact itself.
#[derive(Default)]
struct Options {
    binary: PathBuf,
    features: Option<String>,
    profile: Option<String>,
    target: Option<String>,
    linker: Option<String>,
}

impl Options {
    fn parse(args: &[String]) -> Result<Self, String> {
        let mut options = Self::default();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--features" => options.features = Some(next(args.next(), "--features")?),
                "--profile" => options.profile = Some(next(args.next(), "--profile")?),
                "--target" => options.target = Some(next(args.next(), "--target")?),
                "--linker" => options.linker = Some(next(args.next(), "--linker")?),
                other if other.starts_with("--") => {
                    return Err(format!("unknown manifest option '{other}'"));
                }
                path if options.binary.as_os_str().is_empty() => {
                    options.binary = PathBuf::from(path)
                }
                other => return Err(format!("unexpected argument '{other}'")),
            }
        }
        if options.binary.as_os_str().is_empty() {
            options.binary = PathBuf::from("target/release/maverick");
        }
        Ok(options)
    }
}

fn next(value: Option<&String>, flag: &str) -> Result<String, String> {
    value
        .cloned()
        .ok_or_else(|| format!("{flag} needs a value"))
}

/// A SHA-256 of `path`, or an explicit reason it is missing.
fn sha256(path: &std::path::Path) -> String {
    let text = command_output("sha256sum", &[&path.to_string_lossy()]);
    match text.split_whitespace().next() {
        Some(hash) if !text.starts_with('<') => hash.to_string(),
        _ => "unavailable (sha256sum failed)".to_string(),
    }
}

fn field(out: &mut String, key: &str, value: impl std::fmt::Display) {
    let _ = writeln!(out, "{key}={value}");
}

fn describe(options: &Options) -> Result<String, String> {
    let metadata = fs::metadata(&options.binary)
        .map_err(|error| format!("cannot read {}: {error}", options.binary.display()))?;
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or_else(
            || "unavailable".to_string(),
            |time| time.as_secs().to_string(),
        );

    let rustc = command_output("rustc", &["-vV"]);
    let host = rustc
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .unwrap_or("unavailable");
    let target = options.target.as_deref().unwrap_or(host);

    let mut out = String::new();
    field(
        &mut out,
        "git_sha",
        command_output("git", &["rev-parse", "HEAD"]),
    );
    field(
        &mut out,
        "git_dirty",
        !command_output("git", &["status", "--porcelain"]).is_empty(),
    );
    field(&mut out, "binary", options.binary.display());
    field(&mut out, "binary_sha256", sha256(&options.binary));
    field(&mut out, "binary_size", metadata.len());
    field(&mut out, "binary_mtime_unix", modified);
    field(
        &mut out,
        "rustc",
        rustc.lines().next().unwrap_or("unavailable"),
    );
    field(&mut out, "rustc_verbose", rustc.replace('\n', " | "));
    field(&mut out, "cargo", command_output("cargo", &["--version"]));
    field(&mut out, "target_triple", target);
    field(
        &mut out,
        "features",
        options.features.as_deref().unwrap_or("default"),
    );
    field(
        &mut out,
        "profile",
        options
            .profile
            .as_deref()
            .unwrap_or("unavailable (pass --profile)"),
    );
    field(
        &mut out,
        "linker",
        options
            .linker
            .as_deref()
            .unwrap_or("unavailable (pass --linker)"),
    );
    field(
        &mut out,
        "rustflags",
        std::env::var("RUSTFLAGS").unwrap_or_else(|_| "unset".to_string()),
    );
    field(
        &mut out,
        "cargo_target_dir",
        std::env::var("CARGO_TARGET_DIR").unwrap_or_else(|_| "cargo default".to_string()),
    );
    field(
        &mut out,
        "cargo_lock_sha256",
        sha256(std::path::Path::new("Cargo.lock")),
    );
    Ok(out)
}

pub fn run(args: &[String]) -> ExitCode {
    match Options::parse(args).and_then(|options| describe(&options)) {
        Ok(manifest) => {
            print!("{manifest}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("xtask manifest: {error}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Options;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    #[test]
    fn the_binary_defaults_and_flags_are_named() {
        let default = Options::parse(&args(&[])).unwrap();
        assert_eq!(default.binary.to_string_lossy(), "target/release/maverick");
        let named = Options::parse(&args(&[
            "target/debug/maverick",
            "--profile",
            "dev",
            "--features",
            "work-accounting",
        ]))
        .unwrap();
        assert_eq!(named.binary.to_string_lossy(), "target/debug/maverick");
        assert_eq!(named.profile.as_deref(), Some("dev"));
        assert_eq!(named.features.as_deref(), Some("work-accounting"));
    }

    #[test]
    fn malformed_arguments_are_rejected() {
        for bad in [
            args(&["--profile"]),
            args(&["--unknown"]),
            args(&["a", "b"]),
        ] {
            assert!(Options::parse(&bad).is_err(), "{bad:?} must be rejected");
        }
    }
}
