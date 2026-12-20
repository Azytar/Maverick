//! Cross-crate architectural contracts.
//!
//! The unit tests prove behaviour; these prove the shape that makes the
//! behaviour testable without a display: the core stays dependency-free and
//! platform-free, the workspace graph stays acyclic, test tooling never reaches
//! a production dependency, and the authoritative state is defined once.
//!
//! They read manifests and sources on purpose. A type-system boundary is
//! preferable where one exists (the core crate cannot name X11 because it does
//! not depend on it), but the feature graph and the "defined once" rules are not
//! expressible as a type, and a manifest line is exactly where they regress.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    let path = root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
}

/// Entries of one top-level TOML table, comments and blank lines included so a
/// caller can decide what they mean.
fn section<'a>(manifest: &'a str, header: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut inside = false;
    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            inside = trimmed == header;
            continue;
        }
        if inside {
            out.push(trimmed);
        }
    }
    out
}

fn dependency_entries(manifest: &str) -> Vec<&str> {
    [
        "[dependencies]",
        "[build-dependencies]",
        "[dev-dependencies]",
    ]
    .iter()
    .flat_map(|header| section(manifest, header))
    .filter(|line| !line.is_empty() && !line.starts_with('#'))
    .collect()
}

fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            rs_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// The code part of a line: comments are contract prose, not dependencies.
fn code(line: &str) -> &str {
    line.split("//").next().unwrap_or("").trim()
}

#[test]
fn the_core_has_no_runtime_dependencies() {
    let manifest = read("maverick-core/Cargo.toml");
    for header in ["[dependencies]", "[build-dependencies]"] {
        let entries = section(&manifest, header);
        assert!(
            entries
                .iter()
                .all(|line| line.is_empty() || line.starts_with('#')),
            "maverick-core must stay dependency-free, but {header} has: {entries:?}"
        );
    }
}

#[test]
fn the_core_stays_free_of_platform_and_io() {
    let mut files = Vec::new();
    rs_files(&root().join("maverick-core/src"), &mut files);
    assert!(!files.is_empty(), "no core sources found");

    let forbidden = [
        "x11rb",
        "rustix",
        "libc::",
        "maverick_sys",
        "maverick_x11",
        "maverick_toml",
        "std::fs",
        "std::process",
        "std::net",
        "std::env",
        "std::thread",
        "std::os::unix",
        "serde",
        "UnixStream",
        "unsafe",
    ];
    for path in files {
        let text = std::fs::read_to_string(&path).expect("core source is readable");
        for (n, raw) in text.lines().enumerate() {
            let line = code(raw);
            for needle in forbidden {
                assert!(
                    !line.contains(needle),
                    "{}:{}: the pure core names `{needle}`: {line}",
                    path.display(),
                    n + 1
                );
            }
        }
    }
}

#[test]
fn the_wm_has_no_control_server() {
    // Outside requests arrive through X11, so no shipped crate listens on a
    // socket of its own.
    let mut files = Vec::new();
    for dir in [
        "src",
        "maverick-core/src",
        "maverick-sys/src",
        "maverick-toml/src",
        "maverick-x11/src",
    ] {
        rs_files(&root().join(dir), &mut files);
    }
    assert!(!files.is_empty(), "no production sources found");
    for path in files {
        let text = std::fs::read_to_string(&path).expect("source is readable");
        for (n, raw) in text.lines().enumerate() {
            let line = code(raw);
            assert!(
                !line.contains("UnixListener") && !line.contains("UnixDatagram"),
                "{}:{}: the WM must not serve a control socket: {line}",
                path.display(),
                n + 1
            );
        }
    }
}

#[test]
fn the_default_feature_set_is_empty() {
    let manifest = read("Cargo.toml");
    let features = section(&manifest, "[features]");
    assert!(
        features
            .iter()
            .any(|line| line.replace(' ', "") == "default=[]"),
        "the default feature set must stay empty (Minimal), got {features:?}"
    );
}

#[test]
fn testkit_never_reaches_a_production_dependency() {
    for manifest in ["Cargo.toml", "maverick-core/Cargo.toml"] {
        let text = read(manifest);
        for entry in dependency_entries(&text) {
            assert!(
                !entry.starts_with("maverick-testkit"),
                "{manifest} depends on the X11 testkit: {entry}"
            );
        }
    }
}

/// Package name → manifest path for every workspace member.
fn workspace_members() -> BTreeMap<String, PathBuf> {
    let manifest = read("Cargo.toml");
    let mut dirs = Vec::new();
    let mut in_members = false;
    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("members = [") {
            in_members = true;
        }
        if in_members {
            dirs.extend(trimmed.split('"').skip(1).step_by(2).map(str::to_string));
            if trimmed.contains(']') {
                in_members = false;
            }
        }
    }
    let mut out = BTreeMap::new();
    for dir in dirs {
        let path = root().join(&dir).join("Cargo.toml");
        let text = std::fs::read_to_string(&path).expect("member manifest is readable");
        let name = section(&text, "[package]")
            .into_iter()
            .find_map(|line| line.strip_prefix("name = "))
            .map(|value| value.trim_matches('"').to_string())
            .unwrap_or_else(|| panic!("{} has no package name", path.display()));
        out.insert(name, path);
    }
    out
}

#[test]
fn release_versions_agree_across_the_workspace() {
    let version = env!("CARGO_PKG_VERSION");
    let mut members = workspace_members();
    members.insert("maverick".into(), root().join("Cargo.toml"));
    for (name, path) in &members {
        let manifest = std::fs::read_to_string(path).expect("workspace member");
        assert!(
            section(&manifest, "[package]").contains(&"version.workspace = true"),
            "{name} must inherit the workspace version"
        );
    }
    let manifest = read("Cargo.toml");
    for line in section(&manifest, "[workspace.dependencies]") {
        if let Some((name, requirement)) = line.split_once('=') {
            if members.contains_key(name.trim()) {
                assert!(
                    requirement.contains(&format!("version = \"{version}\"")),
                    "local requirement differs from {version}: {line}"
                );
            }
        }
    }
}

#[test]
fn release_notes_and_readmes_identify_the_current_build() {
    let version = env!("CARGO_PKG_VERSION");
    let log = read("CHANGELOG.md");
    let mut sections = log
        .lines()
        .filter_map(|line| line.strip_prefix("## ["))
        .filter_map(|line| line.split_once(']').map(|(name, _)| name));
    assert_eq!(sections.next(), Some("Unreleased"));
    assert_eq!(
        sections.next(),
        Some(version),
        "add the current version below Unreleased"
    );
    assert!(
        !sections.any(|v| v == version),
        "duplicate release notes for {version}"
    );
    for doc in ["README.md", "README.es.md"] {
        assert!(
            read(doc).contains(&format!("[{version}](CHANGELOG.md)")),
            "update the version link in {doc}"
        );
    }
}

#[test]
fn the_workspace_dependency_graph_is_acyclic() {
    let members = workspace_members();
    let mut edges: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (name, path) in &members {
        let text = std::fs::read_to_string(path).expect("member manifest is readable");
        let deps = dependency_entries(&text)
            .into_iter()
            .filter_map(|line| line.split('=').next())
            .map(|dep| dep.trim().split('.').next().unwrap_or(""))
            .filter(|dep| members.contains_key(*dep))
            .map(str::to_string)
            .collect();
        edges.insert(name.clone(), deps);
    }

    fn visit(
        node: &str,
        edges: &BTreeMap<String, Vec<String>>,
        active: &mut BTreeSet<String>,
        done: &mut BTreeSet<String>,
    ) {
        if done.contains(node) {
            return;
        }
        assert!(
            active.insert(node.to_string()),
            "dependency cycle at {node}"
        );
        for next in edges.get(node).into_iter().flatten() {
            visit(next, edges, active, done);
        }
        active.remove(node);
        done.insert(node.to_string());
    }

    let mut done = BTreeSet::new();
    for node in edges.keys() {
        visit(node, &edges, &mut BTreeSet::new(), &mut done);
    }
}

#[test]
fn authoritative_state_is_defined_once() {
    let mut files = Vec::new();
    rs_files(root(), &mut files);
    let hits: Vec<String> = files
        .into_iter()
        .filter(|path| !path.components().any(|c| c.as_os_str() == "target"))
        .filter_map(|path| {
            let text = std::fs::read_to_string(&path).ok()?;
            text.lines()
                .any(|line| code(line).starts_with("pub struct State {"))
                .then(|| path.display().to_string())
        })
        .collect();
    assert_eq!(
        hits.len(),
        1,
        "State is the authoritative logical model and must have exactly one definition: {hits:?}"
    );
    assert!(
        hits[0].ends_with("maverick-core/src/types/state.rs"),
        "State belongs to the core domain, found at {}",
        hits[0]
    );
}

#[test]
fn the_pure_layout_and_presentation_engines_live_in_the_core() {
    let core_layout = read("maverick-core/src/layout.rs");
    let core_present = read("maverick-core/src/present.rs");
    assert!(core_layout.contains("pub fn arrange("));
    assert!(core_layout.contains("pub fn ideal_scroll("));
    assert!(core_present.contains("pub fn present_into("));

    // The application modules keep the historical paths as re-exports; they
    // must not grow a second implementation.
    let app_layout = read("src/core/layout.rs");
    let app_present = read("src/core/present.rs");
    assert!(app_layout.contains("pub use maverick_core::layout::*;"));
    assert!(app_present.contains("pub use maverick_core::present::present_into;"));
    assert!(!app_layout.contains("fn arrange_columns("));
    assert!(!app_present.contains("fn maximized_rect("));
}

#[test]
fn the_pure_command_transitions_live_in_the_core() {
    let core = read("maverick-core/src/commands.rs");
    assert!(core.contains("pub trait Command"));
    assert!(core.contains("fn execute(&mut self, state: &mut State, cfg: &DomainConfig)"));
    let app = read("src/core/commands.rs");
    assert!(app.contains("pub use maverick_core::commands::*;"));
    assert!(!app.contains("pub struct FocusDirection("));
}
