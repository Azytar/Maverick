//! Optional TOML overlay on the compiled baseline — never fatal.
//!
//! # Pipeline
//!
//! ```text
//! compiled_config()                        // compiled baseline (config.rs)
//!        │  ▲
//!        │  └────────────── merge_config(baseline, UserConfig) → Cfg
//!        ▼                                ▲
//! load_from_path ── read_to_string ── parse_user(Event stream) ──► UserConfig
//! ```
//!
//! `parse_user` turns `maverick-toml`'s strict event stream into a transient
//! `UserConfig` whose every field is an `Option`; `merge_config` folds that
//! overlay onto an owned `Cfg` and returns it together with `Diagnostics`.
//! `load_config` wraps that with XDG path resolution and `dump_diagnostics`.
//! The resulting `Cfg` reaches `Engine::new` at startup and `Engine::reload`
//! after a reload.
//!
//! # Precedence
//!
//! The overlay is per *field*, not per table or file: a user entry overrides
//! only the keys it actually sets, and everything else keeps the compiled
//! value. The order-sensitive cases are:
//!
//! * User keybindings replace the compiled shortcuts unless `inherit_keybindings`
//!   asks to keep unclaimed shortcuts. Rules and autostart lists still replace
//!   their respective defaults when present.
//! * Generated View binds are appended last within the keybind list, and
//!   only into unclaimed slots (see `append_numeric_keybindings`).
//!
//! # Failure policy
//!
//! Config never aborts startup. A missing file is silent; a syntax error
//! discards the whole file and returns the compiled baseline; a semantic fault
//! drops only the offending value or entry and is recorded in `Diagnostics`.
//! Callers decide what a diagnostic means:
//! `load_config` logs and continues, `--check-config` turns it into an exit
//! code, and `reload_config` goes further — it asks for the [`ConfigSource`]
//! first, because a compiled baseline returned for a missing or unparseable file
//! is not the configuration the session is already running, so it keeps that one
//! and only warns (see `load_from_path_classified`).
//!
//! What is reported is scoped to what Maverick can name. A key inside a table
//! it knows (`[general]`, `[colors]`, `[autostart]`, `[[keybindings]]`,
//! `[[rules]]`) with no field behind it is a warning: the file still loads, but
//! the user is told which setting did not take. An unrelated *table* it has never
//! heard of stays silent for forward compatibility; a name close to a known
//! table is reported as a likely typo instead of disappearing.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use maverick_toml::{parse, Event, ParseError, Value};
use x11rb::protocol::xproto::ModMask;

use crate::config::{compiled_config, normalize_ksym, Cfg, KeyRepeat, Rule};
use crate::log;
use crate::types::{Action, RibbonAlignment};

/// Accumulated config diagnostics, separated from logging so a caller can
/// decide what to do with them. The boot path and `reload_config` dump both
/// lists via `log::warn` and carry on, while `--check-config` inspects them to
/// decide its exit code.
///
/// * `errors`   — a value that could not be applied at all: unknown keysym,
///   unknown action, binding conflict, workspace out of range, unknown
///   `window_type`, numeric value out of range, rule with no criteria.
/// * `warnings` — a value that was accepted-but-degraded: wrong-typed field,
///   unknown key in a known table or empty entry discarded.
///
/// A warning still makes `--check-config` exit non-zero (`is_clean` requires
/// both lists empty), so "the file loads" is never mistaken for "the file is
/// what you wrote".
#[derive(Debug, Default, Clone)]
pub struct Diagnostics {
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
    /// A rejected managed list must never be applied as an instruction to stop children.
    pub invalid_managed: bool,
}

impl Diagnostics {
    /// True when there is nothing worth reporting (used by the `--check-config`
    /// contract test and exit-code decision).
    pub fn is_clean(&self) -> bool {
        self.warnings.is_empty() && self.errors.is_empty()
    }
}

/// Emit every diagnostic via `log::warn`; the runtime path keeps going
/// regardless, so a broken config costs a warning, never a session.
pub fn dump_diagnostics(path: &Path, diag: &Diagnostics) {
    for w in &diag.warnings {
        log::warn!("config warning: {}: {w}", path.display());
    }
    for e in &diag.errors {
        // Config faults are non-fatal at runtime, so they stay on the warning
        // log channel; keep the semantic severity explicit in the message.
        log::warn!("config error: {}: {e}", path.display());
    }
}
#[derive(Debug, Default)]
struct UserConfig {
    floating: maverick_core::stacking::FloatingConfig,
    general: Option<GeneralCfg>,
    colors: Option<ColorsCfg>,
    keybindings: Vec<KeybindEntry>,
    rules: Vec<RuleEntry>,
    autostart: Option<Vec<Vec<String>>>,
    managed: Option<Vec<Vec<String>>>,
}

#[derive(Debug, Default)]
struct GeneralCfg {
    /// Header location for diagnostics involving more than one setting.
    line: usize,
    border_width: Option<u32>,
    gaps_inner: Option<u32>,
    gaps_outer: Option<u32>,
    smart_gaps: Option<bool>,
    corner_radius: Option<u32>,
    view_count: Option<usize>,
    /// Width of a freshly created column as a fraction (0.1–1.0) of the
    /// workarea.
    column_width: Option<f32>,
    /// Overview zoom-out floor (0.05–1.0): the smallest scale Overview may use,
    /// see `Cfg::overview_min_scale`.
    overview_min_scale: Option<f32>,
    /// Compatibility alias for `overview_min_scale` (the former key name).
    overview_zoom_min: Option<f32>,
    /// Overview entry scale (0.05–1.0): the scale the mode is entered at, see
    /// `Cfg::overview_scale`.
    overview_scale: Option<f32>,
    /// Experimental STILLPOINT camera policy, see `Cfg::stillpoint`.
    stillpoint: Option<bool>,
    /// Placement of a ribbon shorter than the viewport, see
    /// `Cfg::ribbon_alignment`.
    ribbon_alignment: Option<RibbonAlignment>,
    /// Auto-generate `Super+1..n` / `Super+Shift+1..n` View binds.
    /// Defaults to `true`; when `false` no View binds are added.
    auto_view_binds: Option<bool>,
    inherit_keybindings: Option<bool>,
    focus_mouse: Option<bool>,
    warp_cursor: Option<bool>,
    view_names: Option<Vec<String>>,
    /// Global policy for the client's map-time `_NET_WM_STATE`. `false` (the
    /// default) normalizes away a window's initial maximized/fullscreen request
    /// so it opens as a normal tile; `true` honours it. See `Cfg::honor_initial_state`.
    honor_initial_state: Option<bool>,
}

#[derive(Debug, Default)]
struct ColorsCfg {
    normal: Option<u32>,
    focused: Option<u32>,
    urgent: Option<u32>,
}

#[derive(Debug, Default)]
struct KeybindEntry {
    line: usize,
    key: String,
    action: String,
    repeat: Option<bool>,
    repeat_interval_ms: Option<u32>,
    repeat_error: Option<&'static str>,
}

impl KeybindEntry {
    fn repeat_policy(&self) -> Result<Option<KeyRepeat>, &'static str> {
        if let Some(reason) = self.repeat_error {
            return Err(reason);
        }
        match (self.repeat, self.repeat_interval_ms) {
            (Some(false), Some(_)) => Err("repeat_interval_ms conflicts with repeat = false"),
            (_, Some(ms @ 20..=60_000)) => Ok(Some(KeyRepeat::Interval(ms))),
            (_, Some(_)) => Err("repeat_interval_ms must be in 20..=60000"),
            (Some(true), None) => Ok(Some(KeyRepeat::Interval(100))),
            (Some(false), None) => Ok(Some(KeyRepeat::Once)),
            (None, None) => Ok(None),
        }
    }
}

#[derive(Debug, Default)]
struct RuleEntry {
    line: usize,
    class: Option<String>,
    instance: Option<String>,
    window_type: Option<String>,
    title: Option<String>,
    float: bool,
    sticky: bool,
    above_fullscreen: Option<bool>,
    view: Option<usize>,
    /// `[width, height]` in pixels for forced floating size.
    size: Option<[u32; 2]>,
    /// `[x, y]` relative to the monitor workarea origin, for forced position.
    position: Option<[i32; 2]>,
    /// 0.0-1.0, validated while reading the TOML row.
    opacity: Option<f32>,
    border_width: Option<u32>,
    /// Forces the window's map-time `_NET_WM_STATE` to be normalized away.
    /// See `config::Rule::ignore_initial_state`.
    ignore_initial_state: bool,
    /// Per-rule override of the global `honor_initial_state` policy: `Some(true)`
    /// honours this window's map-time state, `Some(false)` normalizes it away,
    /// `None` defers to the global config. See `config::Rule::honor_initial_state`.
    honor_initial_state: Option<bool>,
    /// Drop the app's own runtime fullscreen requests (F11 / EWMH); `Mod4+Shift+F`
    /// is unaffected. See `config::Rule::deny_fullscreen`.
    deny_fullscreen: bool,
    /// Exclusive, ribbon-free fullscreen for games. Wins over
    /// `deny_fullscreen`; see `config::Rule::true_fullscreen`.
    true_fullscreen: bool,
}

/// The current top-level table the event stream is inside. `Plain` tables are
/// `[general]`-style singletons; `Rows` tables are `[[keybindings]]`/`[[rules]]`
/// arrays whose keys append to the most recent entry.
#[derive(Debug, Clone, Copy)]
enum Cur<'a> {
    Plain(&'a str),
    Row(&'a str),
}

/// Return Maverick's XDG config path without requiring it to exist: an empty
/// `XDG_CONFIG_HOME` is treated as unset, and the `HOME` fallback only
/// produces a path, never the directory or the file.
pub fn config_path() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(xdg).join("maverick/config.toml"));
    }
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|home| PathBuf::from(home).join(".config/maverick/config.toml"))
}

/// Load the user config from `path` (when `None`, falls back to the standard
/// XDG path; if even that is missing, the compiled defaults are used). All
/// diagnostics are logged and startup proceeds regardless — config is never
/// fatal.
pub fn load_config(path: Option<&Path>) -> Cfg {
    let Some(path) = path.map(Path::to_path_buf).or_else(config_path) else {
        let cfg = default_config();
        log::config_snapshot("normalized_no_path", &cfg);
        return cfg;
    };
    let (cfg, diag) = load_from_path(&path);
    dump_diagnostics(&path, &diag);
    cfg
}

/// The complete fail-safe default: the compiled baseline plus the auto-generated
/// numeric View keybindings (`Super+1..n` → view, `Super+Shift+1..n` → move).
///
/// Every fallback path in the loader (no path, missing file, unreadable file,
/// broken TOML) returns this, so a WM that never reads a config file still
/// starts with a reachable View keymap. A file that *does* parse is never
/// merged onto it: `merge_config` takes [`compiled_config`] as its baseline and
/// adds the generated binds itself, so they reflect the file's `view_count` and
/// `auto_view_binds`. The compiled baseline therefore stays free of
/// View binds — they are generated, never configured.
fn default_config() -> Cfg {
    with_numeric_view_binds(compiled_config())
}

fn with_numeric_view_binds(mut cfg: Cfg) -> Cfg {
    append_numeric_keybindings(&mut cfg.keybinds, cfg.n_tags);
    cfg
}

/// Why a load ended the way it did — information `Diagnostics` cannot carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigSource {
    /// The file was read and parsed: the returned `Cfg` is the compiled
    /// baseline with the file's overlay merged onto it. Values the file got
    /// wrong are dropped and recorded in `Diagnostics` as always, so a non-empty
    /// `errors` list does NOT make this variant.
    UserFile,
    /// The file is missing, unreadable, or not valid TOML: the returned `Cfg`
    /// is the compiled baseline (`default_config`), and it is NOT the user's
    /// configuration.
    CompiledBaseline,
}

/// Parse `path` into a `Cfg`, the full `Diagnostics`, and the [`ConfigSource`]
/// the load ended on. On a missing file the compiled defaults are returned with
/// an empty diagnostic; on a read or syntax error the defaults are returned with
/// the error recorded; on semantic issues the offending entries are dropped and
/// reported. Never panics and never returns `None`.
///
/// The source is not a restatement of the diagnostic — it is the one fact the
/// diagnostic cannot express. A missing file is *clean*, and a file that parsed
/// but had a value rejected reports that through `errors` while the rest of the
/// file is merged in, so neither `is_clean()` nor `!errors.is_empty()`
/// identifies the compiled baseline. Startup (`load_config`, `--check-config`)
/// takes the `Cfg` either way, because falling back to compiled defaults is what
/// it is for.
pub fn load_from_path_classified(path: &Path) -> (ConfigSource, Cfg, Diagnostics) {
    log::config_trace("defaults_start", format_args!("path={}", path.display()));
    let baseline = compiled_config();
    log::config_trace("defaults_end", format_args!(""));
    let mut diag = Diagnostics::default();

    log::config_trace("config_read_start", format_args!("path={}", path.display()));
    let read_result = std::fs::read_to_string(path);
    log::config_trace(
        "config_read_end",
        format_args!("ok={}", read_result.is_ok()),
    );
    let source = match read_result {
        Ok(source) => source,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let fallback = with_numeric_view_binds(baseline);
            log::config_snapshot("normalized_missing_file", &fallback);
            return (ConfigSource::CompiledBaseline, fallback, diag);
        }
        Err(e) => {
            diag.errors.push(format!(
                "cannot read configuration: {e}; using compiled defaults"
            ));
            return (
                ConfigSource::CompiledBaseline,
                with_numeric_view_binds(baseline),
                diag,
            );
        }
    };

    if log::config_trace_enabled() {
        log::config_trace(
            "source_identity",
            format_args!(
                "bytes={} fingerprint={:016x}",
                source.len(),
                log::config_fingerprint(source.as_bytes())
            ),
        );
    }
    log::config_trace(
        "deserialize_start",
        format_args!("parser=maverick_toml_event_stream"),
    );
    let parsed = parse_user(&source, &mut diag);
    log::config_trace(
        "deserialize_end",
        format_args!(
            "ok={} warnings={} errors={}",
            parsed.is_ok(),
            diag.warnings.len(),
            diag.errors.len()
        ),
    );
    let user = match parsed {
        Ok(user) => user,
        Err(e) => {
            diag.errors.push(format!(
                "line {}: invalid TOML ({}); using compiled defaults",
                e.line, e.kind
            ));
            return (
                ConfigSource::CompiledBaseline,
                with_numeric_view_binds(baseline),
                diag,
            );
        }
    };

    log::config_trace("validation_start", format_args!("phase=semantic_merge"));
    // Keep the baseline free of generated View binds: merge_config adds them for the
    // `view_count` the file ended up with and only when `auto_view_binds`
    // allows it. Pre-generating them would seed a bind for every digit
    // of the compiled tag count, which no flag could then take away — the
    // generated binds are indistinguishable from the user's own once merged in.
    let cfg = merge_config(baseline, user, &mut diag);
    log::config_trace(
        "validation_end",
        format_args!(
            "warnings={} errors={}",
            diag.warnings.len(),
            diag.errors.len()
        ),
    );
    log::config_snapshot("normalized_config", &cfg);
    (ConfigSource::UserFile, cfg, diag)
}

/// The BOOT view of [`load_from_path_classified`]: the `Cfg` and its
/// `Diagnostics`, with the [`ConfigSource`] thrown away. At startup a fallback to
/// the compiled baseline is the intended outcome, not a fault, so nothing needs
/// the distinction.
///
/// The reload path must NOT use this view. A reload *replaces* the
/// configuration that is already live, and a compiled baseline returned for a
/// missing, unreadable or unparseable file is not that configuration — adopting
/// it would silently swap the user's keybinds, rules and tag count for
/// the compiled ones. `reload_config` therefore calls
/// [`load_from_path_classified`] and keeps the configuration it is already
/// running when the source is [`ConfigSource::CompiledBaseline`].
pub fn load_from_path(path: &Path) -> (Cfg, Diagnostics) {
    let (_source, cfg, diag) = load_from_path_classified(path);
    (cfg, diag)
}

/// Consume the strict TOML-subset event stream and build the user model.
/// A `ParseError` here means the whole file is rejected by the caller.
/// Type-mismatch warnings discovered while mapping keys are accumulated into
/// `diag` (they are isolated to the offending entry, never fatal).
fn parse_user(source: &str, diag: &mut Diagnostics) -> Result<UserConfig, ParseError> {
    let mut user = UserConfig::default();
    let mut cur: Option<Cur<'_>> = None;

    let mut parser = parse(source);
    while let Some(event) = parser.next() {
        let line = parser.event_line();
        let warning_start = diag.warnings.len();
        let error_start = diag.errors.len();
        let event = event?;
        match event {
            Event::Section(name) => {
                warn_unknown_section_if_typo(diag, name, false);
                if name == "general" {
                    user.general.get_or_insert_with(|| GeneralCfg {
                        line,
                        ..GeneralCfg::default()
                    });
                }
                cur = Some(Cur::Plain(name));
            }
            Event::ArraySection(name) => {
                warn_unknown_section_if_typo(diag, name, true);
                match name {
                    "keybindings" => user.keybindings.push(KeybindEntry {
                        line,
                        ..KeybindEntry::default()
                    }),
                    "rules" => user.rules.push(RuleEntry {
                        line,
                        ..RuleEntry::default()
                    }),
                    _ => {}
                }
                cur = Some(Cur::Row(name));
            }
            Event::KeyValue(key, value) => match cur {
                Some(Cur::Plain("general")) => {
                    let g = user.general.get_or_insert_with(GeneralCfg::default);
                    apply_general_key(g, key, &value, diag);
                }
                Some(Cur::Plain("floating")) => {
                    use maverick_core::stacking::FloatFullscreen;
                    let policy = &mut user.floating;
                    match key {
                        "above_tiles" | "remember_focus" => match value.as_bool() {
                            Some(v) if key == "above_tiles" => policy.above_tiles = v,
                            Some(v) => policy.remember_focus = v,
                            None => warn_bad(diag, key, "a boolean"),
                        },
                        "fullscreen" => match value.as_str() {
                            Some("on_demand") => policy.fullscreen = FloatFullscreen::OnDemand,
                            Some("always") => policy.fullscreen = FloatFullscreen::Always,
                            Some("hidden") => policy.fullscreen = FloatFullscreen::Hidden,
                            _ => warn_bad(diag, key, "on_demand, always or hidden"),
                        },
                        _ => warn_unknown_key(diag, "[floating]", key),
                    }
                }
                Some(Cur::Plain("colors")) => {
                    let c = user.colors.get_or_insert_with(ColorsCfg::default);
                    apply_color_key(c, key, &value, diag);
                }
                Some(Cur::Plain("autostart")) => {
                    apply_autostart_key(&mut user, key, &value, diag);
                }
                Some(Cur::Row("keybindings")) => {
                    if let Some(row) = user.keybindings.last_mut() {
                        apply_keybind_key(row, key, &value, diag);
                    }
                }
                Some(Cur::Row("rules")) => {
                    if let Some(row) = user.rules.last_mut() {
                        apply_rule_key(row, key, &value, diag);
                    }
                }
                // A key with no table open is a different mistake from a key in
                // a table Maverick has never heard of, and only the first is a
                // typo. No valid config places a key at file scope, so say so
                // rather than dropping it on the floor the way an unknown table
                // is dropped.
                None => diag.warnings.push(format!(
                    "key '{key}' appears before any [table] header; ignoring it"
                )),
                // Unknown sections and rows are ignored: a config written for
                // a newer Maverick must still load on an older one. That is
                // also where `[compositor]` and `[animations]` land — the
                // subsystems they configured no longer exist, so there is no
                // key of theirs to honour and no reason to name them here.
                // The trade is deliberate: a whole table Maverick has never
                // heard of is a forward-compatibility case, while a key inside
                // a table it *does* know is a typo only the user can fix — so
                // that one is reported (see `warn_unknown_key`).
                _ => {}
            },
        }
        annotate_event_diagnostics(diag, warning_start, error_start, line);
    }
    Ok(user)
}

fn annotate_event_diagnostics(
    diag: &mut Diagnostics,
    warning_start: usize,
    error_start: usize,
    line: usize,
) {
    for message in &mut diag.warnings[warning_start..] {
        *message = format!("line {line}: {message}");
    }
    for message in &mut diag.errors[error_start..] {
        *message = format!("line {line}: {message}");
    }
}

/// Map one `[general]` key onto the model. A wrong-typed value is skipped
/// with a warning rather than rejecting the file, and a key this table has no
/// field for is reported instead of dropped.
fn apply_general_key(g: &mut GeneralCfg, key: &str, value: &Value<'_>, diag: &mut Diagnostics) {
    match key {
        "border_width" | "border_w" => set_u32_range(
            &mut g.border_width,
            key,
            value,
            0,
            crate::core::layout::MAX_CFG_BORDER as u32,
            diag,
        ),
        "gaps" => {
            let mut legacy = None;
            set_u32_range(
                &mut legacy,
                key,
                value,
                0,
                crate::core::layout::MAX_CFG_GAP as u32,
                diag,
            );
            if let Some(v) = legacy {
                g.gaps_inner = Some(v);
                g.gaps_outer = Some(v);
            }
        }
        "gaps_inner" => set_u32_range(
            &mut g.gaps_inner,
            key,
            value,
            0,
            crate::core::layout::MAX_CFG_GAP as u32,
            diag,
        ),
        "gaps_outer" => set_u32_range(
            &mut g.gaps_outer,
            key,
            value,
            0,
            crate::core::layout::MAX_CFG_GAP as u32,
            diag,
        ),
        "smart_gaps" => set_bool(&mut g.smart_gaps, key, value, diag),
        "corner_radius" => set_u32(&mut g.corner_radius, key, value, diag),
        "view_count" | "n_tags" => set_usize_range(&mut g.view_count, key, value, 1, 9, diag),
        "column_width" => set_f32_range(&mut g.column_width, key, value, 0.1, 1.0, diag),
        "overview_min_scale" => {
            set_f32_range(&mut g.overview_min_scale, key, value, 0.05, 1.0, diag);
        }
        "overview_zoom_min" => {
            set_f32_range(&mut g.overview_zoom_min, key, value, 0.05, 1.0, diag);
        }
        "overview_scale" => {
            set_f32_range(&mut g.overview_scale, key, value, 0.05, 1.0, diag);
        }
        "stillpoint" => set_bool(&mut g.stillpoint, key, value, diag),
        "ribbon_alignment" => match value.as_str() {
            Some(word) => match RibbonAlignment::parse(word) {
                Some(alignment) => g.ribbon_alignment = Some(alignment),
                None => diag.warnings.push(format!(
                    "value for '{key}' must be left, center or right; ignoring it"
                )),
            },
            None => warn_bad(diag, key, "a string"),
        },
        "auto_view_binds" | "auto_workspace_binds" => {
            set_bool(&mut g.auto_view_binds, key, value, diag)
        }
        "inherit_keybindings" => set_bool(&mut g.inherit_keybindings, key, value, diag),
        "focus_mouse" => set_bool(&mut g.focus_mouse, key, value, diag),
        "warp_cursor" => set_bool(&mut g.warp_cursor, key, value, diag),
        "honor_initial_state" => set_bool(&mut g.honor_initial_state, key, value, diag),
        "view_names" | "tag_names" => {
            if let Some(list) = value.as_str_list() {
                let names: Vec<String> = list.iter().map(|s| s.as_ref().to_string()).collect();
                if names.is_empty() || names.iter().any(|name| name.trim().is_empty()) {
                    diag.warnings.push(
                        "view_names must contain at least one non-blank name; ignoring it".into(),
                    );
                } else {
                    g.view_names = Some(names);
                }
            } else {
                warn_bad(diag, key, "a list of strings");
            }
        }
        _ => warn_unknown_key(diag, "[general]", key),
    }
}

/// Map one `[colors]` key onto the model.
fn apply_color_key(c: &mut ColorsCfg, key: &str, value: &Value<'_>, diag: &mut Diagnostics) {
    match key {
        "normal" | "col_normal" => set_u32(&mut c.normal, key, value, diag),
        "focused" | "col_focused" => set_u32(&mut c.focused, key, value, diag),
        "urgent" | "col_urgent" => set_u32(&mut c.urgent, key, value, diag),
        _ => warn_unknown_key(diag, "[colors]", key),
    }
}

/// Map one `[[keybindings]]` key onto the current row.
fn apply_keybind_key(row: &mut KeybindEntry, key: &str, value: &Value<'_>, diag: &mut Diagnostics) {
    match key {
        "key" | "action" => {
            if let Some(text) = value.as_str() {
                let slot = if key == "key" {
                    &mut row.key
                } else {
                    &mut row.action
                };
                *slot = text.to_string();
            } else {
                warn_bad(diag, key, "a string");
            }
        }
        "repeat" => {
            row.repeat = value.as_bool();
            if row.repeat.is_none() {
                row.repeat_error = Some("repeat must be a boolean");
            }
        }
        "repeat_interval_ms" => {
            row.repeat_interval_ms = value.as_u32();
            if row.repeat_interval_ms.is_none() {
                row.repeat_error = Some("repeat_interval_ms must be an integer in 20..=60000");
            }
        }
        _ => warn_unknown_key(diag, "[[keybindings]]", key),
    }
}

/// Map one `[[rules]]` key onto the current row.
fn apply_rule_key(row: &mut RuleEntry, key: &str, value: &Value<'_>, diag: &mut Diagnostics) {
    // Rule bools are plain `bool` (not `Option`), so they need their own
    // setter: warn on a wrong type instead of silently defaulting to false,
    // which is what every neighbouring `Option` setter does.
    fn set_rule_bool(slot: &mut bool, key: &str, value: &Value<'_>, diag: &mut Diagnostics) {
        if let Some(v) = value.as_bool() {
            *slot = v;
        } else {
            warn_bad(diag, key, "a boolean");
        }
    }
    match key {
        "class" => set_string(&mut row.class, key, value, diag),
        "instance" => set_string(&mut row.instance, key, value, diag),
        "window_type" | "type" => set_string(&mut row.window_type, key, value, diag),
        "title" => set_string(&mut row.title, key, value, diag),
        "float" => set_rule_bool(&mut row.float, key, value, diag),
        "above_fullscreen" => set_bool(&mut row.above_fullscreen, key, value, diag),
        "sticky" => set_rule_bool(&mut row.sticky, key, value, diag),
        "view" | "workspace" | "ws" => set_usize(&mut row.view, key, value, diag),
        "size" => {
            if let Some([w, h]) = positive_u32_pair(value) {
                row.size = Some([w, h]);
            } else {
                diag.errors.push(
                    "rule.size must be [width, height] with both values between 1 and 4294967295; ignoring it"
                        .into(),
                );
            }
        }
        "position" => {
            if let Some([x, y]) = i32_pair(value) {
                row.position = Some([x, y]);
            } else {
                diag.errors.push(
                    "rule.position must be [x, y] with both values inside the signed 32-bit range; ignoring it"
                        .into(),
                );
            }
        }
        "opacity" => {
            if let Some(v) = number_f64(value) {
                if v.is_finite() && (0.0..=1.0).contains(&v) {
                    row.opacity = Some(v as f32);
                } else {
                    diag.errors.push(format!(
                        "rule.opacity must be between 0.0 and 1.0; ignoring {v}"
                    ));
                }
            } else {
                warn_bad(diag, key, "a number between 0.0 and 1.0");
            }
        }
        "border_width" | "border_w" => set_u32_range(
            &mut row.border_width,
            key,
            value,
            0,
            crate::core::layout::MAX_CFG_BORDER as u32,
            diag,
        ),
        "ignore_initial_state" | "no_initial_state" | "no_maximize" => {
            set_rule_bool(&mut row.ignore_initial_state, key, value, diag);
        }
        "honor_initial_state" => set_bool(&mut row.honor_initial_state, key, value, diag),
        "deny_fullscreen" | "no_fullscreen" => {
            set_rule_bool(&mut row.deny_fullscreen, key, value, diag);
        }
        "true_fullscreen" | "exclusive_fullscreen" => {
            set_rule_bool(&mut row.true_fullscreen, key, value, diag);
        }
        _ => warn_unknown_key(diag, "[[rules]]", key),
    }
}

// Typed setters: a wrong-typed value leaves the slot at `None` and records a
// warning, so a typo degrades one key instead of the whole file.

/// Parse a two-element integer array, e.g. `size`/`position`.
fn int_pair(value: &Value<'_>) -> Option<[i64; 2]> {
    let list = value.as_int_list()?;
    (list.len() == 2).then(|| [list[0], list[1]])
}

fn positive_u32_pair(value: &Value<'_>) -> Option<[u32; 2]> {
    let [a, b] = int_pair(value)?;
    let a = u32::try_from(a).ok()?;
    let b = u32::try_from(b).ok()?;
    (a > 0 && b > 0).then_some([a, b])
}

fn i32_pair(value: &Value<'_>) -> Option<[i32; 2]> {
    let [a, b] = int_pair(value)?;
    Some([i32::try_from(a).ok()?, i32::try_from(b).ok()?])
}

fn number_f64(value: &Value<'_>) -> Option<f64> {
    value.as_f64().or_else(|| value.as_i64().map(|v| v as f64))
}

fn grid_strings(value: &Value<'_>) -> Option<Vec<Vec<String>>> {
    // The parser gives an untyped `[]` the StrList representation. In a
    // command-list field it is also a valid empty grid, not a type error.
    if matches!(value, Value::StrList(list) if list.is_empty()) {
        return Some(Vec::new());
    }
    Some(
        value
            .as_grid()?
            .iter()
            .map(|row| row.iter().map(|s| s.as_ref().to_string()).collect())
            .collect(),
    )
}

fn apply_autostart_key(
    user: &mut UserConfig,
    key: &str,
    value: &Value<'_>,
    diag: &mut Diagnostics,
) {
    let managed = key == "managed";
    if !managed && !matches!(key, "commands" | "apps" | "programs") {
        warn_unknown_key(diag, "[autostart]", key);
        diag.invalid_managed = true;
        return;
    }
    let Some(rows) = grid_strings(value) else {
        diag.warnings.push(format!(
            "[autostart].{key} must be a list of string lists; ignoring it"
        ));
        diag.invalid_managed |= managed;
        return;
    };
    let mut commands = Vec::with_capacity(rows.len());
    for (index, argv) in rows.into_iter().enumerate() {
        if argv.first().is_none_or(|bin| bin.trim().is_empty()) {
            diag.warnings.push(format!(
                "[autostart].{key} entry #{} has no executable; ignoring it",
                index + 1
            ));
            diag.invalid_managed |= managed;
        } else if managed && commands.contains(&argv) {
            diag.warnings.push(format!(
                "[autostart].managed entry #{} is a duplicate; ignoring it",
                index + 1
            ));
        } else {
            commands.push(argv);
        }
    }
    if managed {
        user.managed = Some(commands);
    } else {
        user.autostart = Some(commands);
    }
}

/// Assign `key`'s `u32` value into `slot`, warning (via `diag`) when the value
/// has the wrong type (the key is then left untouched).
fn set_u32(slot: &mut Option<u32>, key: &str, value: &Value<'_>, diag: &mut Diagnostics) {
    if let Some(v) = value.as_u32() {
        *slot = Some(v);
    } else {
        warn_bad(diag, key, "an unsigned 32-bit integer");
    }
}

fn set_bool(slot: &mut Option<bool>, key: &str, value: &Value<'_>, diag: &mut Diagnostics) {
    if let Some(v) = value.as_bool() {
        *slot = Some(v);
    } else {
        warn_bad(diag, key, "a boolean");
    }
}

fn set_string(slot: &mut Option<String>, key: &str, value: &Value<'_>, diag: &mut Diagnostics) {
    if let Some(v) = value.as_str() {
        *slot = Some(v.to_string());
    } else {
        warn_bad(diag, key, "a string");
    }
}

fn set_u32_range(
    slot: &mut Option<u32>,
    key: &str,
    value: &Value<'_>,
    min: u32,
    max: u32,
    diag: &mut Diagnostics,
) {
    let Some(v) = value.as_u32() else {
        warn_bad(diag, key, "an unsigned 32-bit integer");
        return;
    };
    if (min..=max).contains(&v) {
        *slot = Some(v);
    } else {
        diag.errors.push(format!(
            "{key} must be between {min} and {max}; ignoring {v}"
        ));
    }
}

fn set_f32_range(
    slot: &mut Option<f32>,
    key: &str,
    value: &Value<'_>,
    min: f64,
    max: f64,
    diag: &mut Diagnostics,
) {
    let Some(v) = number_f64(value) else {
        warn_bad(diag, key, "a number");
        return;
    };
    if v.is_finite() && (min..=max).contains(&v) {
        // Check the source precision before rounding to the runtime type.
        *slot = Some(v as f32);
    } else {
        diag.errors.push(format!(
            "{key} must be between {min} and {max}; ignoring {v}"
        ));
    }
}

fn set_usize_range(
    slot: &mut Option<usize>,
    key: &str,
    value: &Value<'_>,
    min: usize,
    max: usize,
    diag: &mut Diagnostics,
) {
    let Some(v) = value.as_u32().map(|v| v as usize) else {
        warn_bad(diag, key, "an unsigned 32-bit integer");
        return;
    };
    if (min..=max).contains(&v) {
        *slot = Some(v);
    } else {
        diag.errors.push(format!(
            "{key} must be between {min} and {max}; ignoring {v}"
        ));
    }
}

fn set_usize(slot: &mut Option<usize>, key: &str, value: &Value<'_>, diag: &mut Diagnostics) {
    if let Some(v) = value.as_u32() {
        *slot = Some(v as usize);
    } else {
        warn_bad(diag, key, "an unsigned 32-bit integer");
    }
}

fn warn_bad(diag: &mut Diagnostics, key: &str, expected: &str) {
    diag.warnings.push(format!(
        "value for '{key}' has an unexpected type; expected {expected}; ignoring it"
    ));
}

const GENERAL_KEYS: &[&str] = &[
    "border_width",
    "gaps_inner",
    "gaps_outer",
    "smart_gaps",
    "corner_radius",
    "view_count",
    "column_width",
    "overview_min_scale",
    "overview_zoom_min",
    "overview_scale",
    "stillpoint",
    "ribbon_alignment",
    "auto_view_binds",
    "inherit_keybindings",
    "focus_mouse",
    "warp_cursor",
    "honor_initial_state",
    "view_names",
];

const COLOR_KEYS: &[&str] = &["normal", "focused", "urgent"];

const AUTOSTART_KEYS: &[&str] = &["commands", "managed"];
const KEYBIND_KEYS: &[&str] = &["key", "action", "repeat", "repeat_interval_ms"];
const RULE_KEYS: &[&str] = &[
    "class",
    "instance",
    "window_type",
    "title",
    "float",
    "sticky",
    "above_fullscreen",
    "view",
    "size",
    "position",
    "opacity",
    "border_width",
    "ignore_initial_state",
    "honor_initial_state",
    "deny_fullscreen",
    "true_fullscreen",
];

fn edit_distance(a: &str, b: &str, row: &mut [usize]) -> usize {
    for (index, cell) in row.iter_mut().enumerate() {
        *cell = index;
    }
    for (i, a_byte) in a.bytes().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, b_byte) in b.bytes().enumerate() {
            let above = row[j + 1];
            row[j + 1] = (above + 1)
                .min(row[j] + 1)
                .min(diagonal + usize::from(a_byte != b_byte));
            diagonal = above;
        }
    }
    row[b.len()]
}

fn nearest_name<'a>(name: &str, candidates: &'a [&str]) -> Option<&'a str> {
    // No accepted suggestion can be more than two edits away. Length alone
    // rules out unrelated long keys without scanning them for every candidate.
    let width = candidates
        .iter()
        .filter(|candidate| name.len().abs_diff(candidate.len()) <= 2)
        .map(|candidate| candidate.len())
        .max()?;
    let mut row = vec![0; width + 1];
    let mut best: Option<(&str, usize)> = None;
    for candidate in candidates {
        if name.len().abs_diff(candidate.len()) > 2 {
            continue;
        }
        let distance = edit_distance(name, candidate, &mut row[..=candidate.len()]);
        if best.is_none_or(|(_, best_distance)| distance < best_distance) {
            best = Some((candidate, distance));
        }
    }
    let (candidate, distance) = best?;
    let threshold = if name.len().max(candidate.len()) <= 6 {
        1
    } else {
        2
    };
    (distance <= threshold).then_some(candidate)
}

fn known_keys(section: &str) -> &'static [&'static str] {
    match section {
        "[general]" => GENERAL_KEYS,
        "[floating]" => &["above_tiles", "fullscreen", "remember_focus"],
        "[colors]" => COLOR_KEYS,
        "[autostart]" => AUTOSTART_KEYS,
        "[[keybindings]]" => KEYBIND_KEYS,
        "[[rules]]" => RULE_KEYS,
        _ => &[],
    }
}

/// Unknown tables stay silent for forward compatibility, except when their name
/// is close enough to a table Maverick already owns that it is almost certainly
/// a typo. That keeps a future `[compositor]` harmless while making `[genreal]`
/// actionable.
fn warn_unknown_section_if_typo(diag: &mut Diagnostics, name: &str, array: bool) {
    const PLAIN: &[&str] = &["general", "colors", "autostart", "floating"];
    const ROWS: &[&str] = &["keybindings", "rules"];
    let candidates = if array { ROWS } else { PLAIN };
    if candidates.contains(&name) {
        return;
    }
    let other_kind = if array { PLAIN } else { ROWS };
    if other_kind.contains(&name) {
        diag.invalid_managed |= name == "autostart";
        let (open, close, expected_open, expected_close) = if array {
            ("[[", "]]", "[", "]")
        } else {
            ("[", "]", "[[", "]]")
        };
        diag.warnings.push(format!(
            "unknown table '{open}{name}{close}'; use '{expected_open}{name}{expected_close}' instead"
        ));
        return;
    }
    if let Some(suggestion) = nearest_name(name, candidates) {
        diag.invalid_managed |= suggestion == "autostart";
        let open = if array { "[[" } else { "[" };
        let close = if array { "]]" } else { "]" };
        diag.warnings.push(format!(
            "unknown table '{open}{name}{close}'; did you mean '{open}{suggestion}{close}'?"
        ));
    }
}

fn removed_key_replacement(section: &str, key: &str) -> Option<&'static str> {
    Some(match (section, key) {
        // These old width/bias settings do not have a 1:1 semantic mapping to
        // the current fractional column-width model, so silently translating
        // them would be misleading. Exact aliases are handled by the table
        // dispatchers above and never reach this function.
        ("[general]", "default_col_width" | "default_col_w" | "split_bias") => "column_width",
        _ => return None,
    })
}

/// A longer migration note for a removed setting whose replacement is not a
/// single rename. Kept separate from [`removed_key_replacement`], which only
/// names an exact new spelling.
fn removed_key_migration(section: &str, key: &str) -> Option<&'static str> {
    Some(match (section, key) {
        ("[general]", "theme") => "; remove 'theme' and set explicit border colors in [colors]",
        ("[general]", "accordion_boost") => {
            "; accordion_boost was removed: it widened the focused column \
             implicitly. Resize a column explicitly with GrowColumn, and use \
             STILLPOINT to keep the camera still; neither reproduces \
             focus-driven widening. See docs/migration-2.0.md#accordion"
        }
        _ => return None,
    })
}

/// Report a key that a known table has no field for. The value is accepted and
/// the rest of the file still merges, so this is a warning rather than an error.
/// Close spellings name the canonical key explicitly; unrelated unknown keys are
/// still reported without guessing.
fn warn_unknown_key(diag: &mut Diagnostics, section: &str, key: &str) {
    let mut message = format!("unknown key '{section}.{key}'; ignoring it");
    if let Some(migration) = removed_key_migration(section, key) {
        message.push_str(migration);
    } else if let Some(replacement) = removed_key_replacement(section, key) {
        message.push_str(&format!("; this spelling was removed, use '{replacement}'"));
    } else if let Some(suggestion) = nearest_name(key, known_keys(section)) {
        message.push_str(&format!("; did you mean '{section}.{suggestion}'?"));
    }
    diag.warnings.push(message);
}

/// Fold [`UserConfig`] into the baseline [`Cfg`], recording per-entry
/// diagnostics. The resulting `Cfg` is what the WM runs on: it is handed to
/// `Engine::new` at startup and replaces the live one on reload.
fn merge_config(mut cfg: Cfg, user: UserConfig, diag: &mut Diagnostics) -> Cfg {
    cfg.floating = user.floating;
    let auto_ws = user
        .general
        .as_ref()
        .is_none_or(|g| g.auto_view_binds.unwrap_or(true));

    let inherit = user
        .general
        .as_ref()
        .and_then(|g| g.inherit_keybindings)
        .unwrap_or(false);
    if let Some(general) = user.general {
        apply_general(&mut cfg, general, diag);
    }
    if let Some(colors) = user.colors {
        apply_colors(&mut cfg, colors, diag);
    }

    if !user.keybindings.is_empty() {
        apply_keybindings(&mut cfg, &user.keybindings, inherit, diag);
    }
    if auto_ws {
        append_numeric_keybindings(&mut cfg.keybinds, cfg.n_tags);
    }
    if !user.rules.is_empty() {
        cfg.rules = parse_rules(user.rules, cfg.n_tags, diag);
    }
    if let Some(autostart) = user.autostart {
        cfg.autostart = autostart;
    }
    if let Some(mut managed) = user.managed {
        managed.retain(|argv| {
            if cfg.autostart.contains(argv) {
                diag.warnings.push(
                    "[autostart] command also listed in managed; keeping it in commands".into(),
                );
                false
            } else {
                true
            }
        });
        cfg.managed = managed;
    }
    normalize_view_names(&mut cfg);
    cfg
}

fn apply_general(cfg: &mut Cfg, general: GeneralCfg, diag: &mut Diagnostics) {
    if let Some(v) = general.border_width {
        cfg.border_w = v;
    }
    if let Some(v) = general.gaps_inner {
        cfg.gaps_inner = v;
    }
    if let Some(v) = general.gaps_outer {
        cfg.gaps_outer = v;
    }
    if let Some(v) = general.smart_gaps {
        cfg.smart_gaps = v;
    }
    if let Some(v) = general.corner_radius {
        cfg.corner_radius = v;
    }
    if let Some(v) = general.view_count {
        cfg.n_tags = v;
    }
    if let Some(v) = general.column_width {
        cfg.column_width = v;
    }
    // `overview_min_scale` is canonical; `overview_zoom_min` stays an accepted
    // alias for existing files. When both appear they address the same floor, so
    // the canonical key wins and a disagreement is diagnosed rather than
    // silently resolved by parse order.
    let overview_floor = match (general.overview_min_scale, general.overview_zoom_min) {
        (Some(canonical), Some(alias)) => {
            if (canonical - alias).abs() > f32::EPSILON {
                diag.warnings.push(format!(
                    "line {}: general.overview_min_scale ({}) and its alias general.overview_zoom_min \
                     ({}) disagree; using overview_min_scale",
                    general.line, canonical, alias
                ));
            }
            Some(canonical)
        }
        (Some(canonical), None) => Some(canonical),
        (None, Some(alias)) => Some(alias),
        (None, None) => None,
    };
    if let Some(v) = overview_floor {
        cfg.overview_min_scale = v;
    }
    if let Some(v) = general.overview_scale {
        cfg.overview_scale = v;
    }
    if let Some(v) = general.stillpoint {
        cfg.stillpoint = v;
    }
    if let Some(v) = general.ribbon_alignment {
        cfg.ribbon_alignment = v;
    }
    // The pair invariant `ALPHA_MIN <= floor <= target <= 1.0` (see
    // `layout::sanitized_overview_scales`, the runtime backstop for a `Cfg`
    // assembled in code): a floor above the target would widen the entry back
    // toward the settled view the target asked to leave, silently cancelling
    // the reduction. Diagnose it and normalize the floor toward the target
    // instead of pretending the combination is valid.
    if cfg.overview_min_scale > cfg.overview_scale {
        diag.errors.push(format!(
            "line {}: general.overview_min_scale ({}) must not exceed general.overview_scale ({}); \
             using {} as the floor",
            general.line, cfg.overview_min_scale, cfg.overview_scale, cfg.overview_scale
        ));
        cfg.overview_min_scale = cfg.overview_scale;
    }
    if let Some(v) = general.focus_mouse {
        cfg.focus_mouse = v;
    }
    if let Some(v) = general.warp_cursor {
        cfg.warp_cursor = v;
    }
    if let Some(names) = general.view_names {
        if names.len() > cfg.n_tags {
            diag.warnings.push(format!(
                "line {}: view_names has {} entries but view_count is {}; ignoring {} trailing name(s)",
                general.line,
                names.len(),
                cfg.n_tags,
                names.len() - cfg.n_tags
            ));
        }
        cfg.tag_names = names;
    }
    if let Some(v) = general.honor_initial_state {
        cfg.honor_initial_state = v;
    }
}

fn apply_colors(cfg: &mut Cfg, colors: ColorsCfg, _diag: &mut Diagnostics) {
    if let Some(v) = colors.normal {
        cfg.col_normal = v;
    }
    if let Some(v) = colors.focused {
        cfg.col_focused = v;
    }
    if let Some(v) = colors.urgent {
        cfg.col_urgent = v;
    }
}

/// Force the runtime View-name vector to be exactly `view_count` long: surplus
/// names are dropped and missing ones are auto-numbered, so bars
/// can index it without a range check.
fn normalize_view_names(cfg: &mut Cfg) {
    cfg.tag_names.truncate(cfg.n_tags);
    while cfg.tag_names.len() < cfg.n_tags {
        cfg.tag_names.push((cfg.tag_names.len() + 1).to_string());
    }
}

fn parse_rules(entries: Vec<RuleEntry>, view_count: usize, diag: &mut Diagnostics) -> Vec<Rule> {
    entries
        .into_iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            if entry.class.as_deref().is_none_or(str::is_empty)
                && entry.instance.as_deref().is_none_or(str::is_empty)
                && entry.window_type.as_deref().is_none_or(str::is_empty)
                && entry.title.as_deref().is_none_or(str::is_empty)
            {
                diag.errors.push(format!(
                    "line {}: discarded rule #{}: class, instance, window_type and title are all empty",
                    entry.line,
                    index + 1
                ));
                return None;
            }
            let window_type = if let Some(wt) = entry.window_type {
                // The EWMH atom names only; a typo would otherwise become a
                // criterion that silently never matches.
                const KNOWN_TYPES: [&str; 8] = [
                    "normal", "desktop", "dock", "toolbar", "menu", "utility", "splash", "dialog",
                ];
                let normalized = wt.to_ascii_lowercase();
                if !KNOWN_TYPES.contains(&normalized.as_str()) {
                    diag.errors.push(format!(
                        "line {}: discarded rule #{}: unknown window_type '{wt}'",
                        entry.line,
                        index + 1
                    ));
                    return None;
                }
                Some(normalized)
            } else {
                None
            };
            // `view` is 1-based in the file, 0-based in `Rule::ws`; a reload
            // that shrinks `view_count` re-clamps it at manage time.
            let ws = match entry.view {
                Some(ws) if ws == 0 || ws > view_count => {
                    diag.errors.push(format!(
                        "line {}: discarded rule #{}: view {ws} is outside 1..={view_count}",
                        entry.line,
                        index + 1
                    ));
                    return None;
                }
                Some(ws) => Some(ws - 1),
                None => None,
            };
            Some(Rule {
                class: entry.class.filter(|s| !s.is_empty()),
                instance: entry.instance.filter(|s| !s.is_empty()),
                window_type,
                title: entry.title.filter(|s| !s.is_empty()),
                float: entry.float,
                sticky: entry.sticky,
                above_fullscreen: entry.above_fullscreen,
                ws,
                size: entry.size.map(|[w, h]| (w, h)),
                position: entry.position.map(|[x, y]| (x, y)),
                opacity: entry.opacity,
                border_w: entry.border_width,
                ignore_initial_state: entry.ignore_initial_state,
                deny_fullscreen: entry.deny_fullscreen,
                true_fullscreen: entry.true_fullscreen,
                honor_initial_state: entry.honor_initial_state,
            })
        })
        .collect()
}

/// Only valid user rows claim a chord. The first wins among user rows, and
/// an inherited shortcut is replaced only if its normalized chord was claimed.
fn apply_keybindings(
    cfg: &mut Cfg,
    entries: &[KeybindEntry],
    inherit: bool,
    diag: &mut Diagnostics,
) {
    let view_count = cfg.n_tags;
    let mut claimed = BTreeMap::new();
    let mut parsed = Vec::with_capacity(entries.len());
    for entry in entries {
        let policy = match entry.repeat_policy() {
            Ok(policy) => policy,
            Err(reason) => {
                diag.errors.push(format!(
                    "line {}: discarded keybinding '{}': {reason}",
                    entry.line, entry.key
                ));
                continue;
            }
        };
        let Some((mods, keysym)) = keybind_from_str(&entry.key) else {
            diag.errors.push(format!(
                "line {}: discarded keybinding '{}': invalid key combination",
                entry.line, entry.key
            ));
            continue;
        };
        let Some(action) = action_from_str(&entry.action) else {
            let verb = entry
                .action
                .trim()
                .split([':', ' ', '\t'])
                .next()
                .unwrap_or_default();
            let hint = match verb.to_ascii_lowercase().replace('-', "_").as_str() {
                "layout" | "set_layout" => {
                    "; remove this binding or use 'center_focused_column' to recenter"
                }
                "viewport_zoom" => "; viewport zoom was removed, delete this binding",
                _ => "",
            };
            diag.errors.push(format!(
                "line {}: discarded keybinding '{}': invalid action '{}'{hint}",
                entry.line, entry.key, entry.action
            ));
            continue;
        };
        if !action_view_is_valid(&action, view_count) {
            diag.errors.push(format!(
                "line {}: discarded keybinding '{}': action workspace is outside 1..={view_count}",
                entry.line, entry.key
            ));
            continue;
        }
        // First-wins on duplicate combinations; later entries are dropped.
        let chord = (mods, normalize_ksym(keysym));
        if let Some(first) = claimed.get(&chord) {
            diag.errors.push(format!(
                "line {}: keybinding '{}' (mods={mods:#x}, keysym={keysym:#x}) duplicates an earlier \
                 bind and was ignored; keeping {}",
                entry.line,
                entry.key,
                first
            ));
            continue;
        }
        claimed.insert(chord, crate::core::action::name(&action));
        if let Some(policy) = policy {
            cfg.key_repeats.insert(chord, policy);
        }
        parsed.push((mods, keysym, action));
    }
    if inherit {
        cfg.keybinds
            .retain(|(mods, key, _)| !claimed.contains_key(&(*mods, normalize_ksym(*key))));
        cfg.keybinds.extend(parsed);
    } else {
        cfg.keybinds = parsed;
    }
}

fn action_view_is_valid(action: &Action, view_count: usize) -> bool {
    match action {
        Action::View(ws) | Action::MoveToWs(ws) | Action::ViewRemove(ws) => *ws < view_count,
        _ => true,
    }
}

/// Add `Super+1..n` / `Super+Shift+1..n` for `view_count`, capped at 9 because the
/// digit row has no tenth key. Only unclaimed combinations are filled, so a
/// user bind on e.g. `Super+1` wins and the generated `View(0)` is skipped.
fn append_numeric_keybindings(keybinds: &mut Vec<(u16, u32, Action)>, view_count: usize) {
    let sup = u16::from(ModMask::M4);
    let shift_sup = sup | u16::from(ModMask::SHIFT);
    for ws in 0..view_count.min(9) {
        let keysym = b'1' as u32 + ws as u32;
        let view = (sup, keysym);
        let move_to = (shift_sup, keysym);
        if !keybinds.iter().any(|(m, k, _)| (*m, *k) == view) {
            keybinds.push((view.0, view.1, Action::View(ws)));
        }
        if !keybinds.iter().any(|(m, k, _)| (*m, *k) == move_to) {
            keybinds.push((move_to.0, move_to.1, Action::MoveToWs(ws)));
        }
    }
}

/// Curated, layout-independent key name → X11 keysym table: the vocabulary TOML
/// keybindings may use by name. Anything not listed here can still be expressed
/// with the raw `0x<hex>` escape. Letters (`a`–`z`) and digits (`0`–`9`) are
/// handled by computation, so they are not listed here.
///
/// Order is not significant (lookup is a linear scan, which is fine — this runs
/// only at config load); the only requirement is that every keysym the compiled
/// defaults rely on has a name here (see `keysym_name_exists` + the contract
/// test).
pub static KEYSYMS: &[(&str, u32)] = &[
    // ASCII symbols and named non-printing keys
    ("ampersand", 0x26),
    ("apostrophe", 0x27),
    ("asciicircum", 0x5e),
    ("asciitilde", 0x7e),
    ("asterisk", 0x2a),
    ("at", 0x40),
    ("backslash", 0x5c),
    ("backspace", 0xff08),
    ("bar", 0x7c),
    ("braceleft", 0x7b),
    ("braceright", 0x7d),
    ("bracketleft", 0x5b),
    ("bracketright", 0x5d),
    ("colon", 0x3a),
    ("comma", 0x2c),
    ("delete", 0xffff),
    ("dollar", 0x24),
    ("down", 0xff54),
    ("end", 0xff57),
    ("equal", 0x3d),
    ("escape", 0xff1b),
    ("exclam", 0x21),
    ("greater", 0x3e),
    ("grave", 0x60),
    ("home", 0xff50),
    ("insert", 0xff63),
    ("left", 0xff51),
    ("less", 0x3c),
    ("menu", 0xff67),
    ("minus", 0x2d),
    ("next", 0xff56),
    ("numbersign", 0x23),
    ("parenleft", 0x28),
    ("parenright", 0x29),
    ("pause", 0xff13),
    ("percent", 0x25),
    ("period", 0x2e),
    ("plus", 0x2b),
    ("print", 0xff61),
    ("prior", 0xff55),
    ("question", 0x3f),
    ("quotedbl", 0x22),
    ("right", 0xff53),
    ("scroll_lock", 0xff14),
    ("semicolon", 0x3b),
    ("slash", 0x2f),
    ("space", 0x20),
    ("tab", 0xff09),
    ("underscore", 0x5f),
    ("up", 0xff52),
    // function keys
    ("f1", 0xffbe),
    ("f2", 0xffbf),
    ("f3", 0xffc0),
    ("f4", 0xffc1),
    ("f5", 0xffc2),
    ("f6", 0xffc3),
    ("f7", 0xffc4),
    ("f8", 0xffc5),
    ("f9", 0xffc6),
    ("f10", 0xffc7),
    ("f11", 0xffc8),
    ("f12", 0xffc9),
    // enter, and keys that need an alias because their X11 name differs
    ("return", 0xff0d),
    ("enter", 0xff0d),
    ("pageup", 0xff55),
    ("pagedown", 0xff56),
    // keypad
    ("kp_0", 0xffb0),
    ("kp_1", 0xffb1),
    ("kp_2", 0xffb2),
    ("kp_3", 0xffb3),
    ("kp_4", 0xffb4),
    ("kp_5", 0xffb5),
    ("kp_6", 0xffb6),
    ("kp_7", 0xffb7),
    ("kp_8", 0xffb8),
    ("kp_9", 0xffb9),
    ("kp_enter", 0xff8d),
    ("kp_add", 0xffab),
    ("kp_subtract", 0xffad),
    ("kp_multiply", 0xffaa),
    ("kp_divide", 0xffaf),
    ("kp_decimal", 0xffae),
    // X11 XF86 symbols, never hardware keycodes. The prefix is optional on input.
    ("xf86monbrightnessup", 0x1008ff02),
    ("xf86monbrightnessdown", 0x1008ff03),
    ("xf86kbdlightonoff", 0x1008ff04),
    ("xf86kbdbrightnessup", 0x1008ff05),
    ("xf86kbdbrightnessdown", 0x1008ff06),
    ("xf86monbrightnesscycle", 0x1008ff07),
    ("xf86audiolowervolume", 0x1008ff11),
    ("xf86audiomute", 0x1008ff12),
    ("xf86audioraisevolume", 0x1008ff13),
    ("xf86audioplay", 0x1008ff14),
    ("xf86audiostop", 0x1008ff15),
    ("xf86audioprev", 0x1008ff16),
    ("xf86audionext", 0x1008ff17),
    ("xf86audiorecord", 0x1008ff1c),
    ("xf86calculator", 0x1008ff1d),
    ("xf86poweroff", 0x1008ff2a),
    ("xf86screensaver", 0x1008ff2d),
    ("xf86sleep", 0x1008ff2f),
    ("xf86audiopause", 0x1008ff31),
    ("xf86audiomedia", 0x1008ff32),
    ("xf86audiorewind", 0x1008ff3e),
    ("xf86display", 0x1008ff59),
    ("xf86bluetooth", 0x1008ff94),
    ("xf86wlan", 0x1008ff95),
    ("xf86audioforward", 0x1008ff97),
    ("xf86touchpadtoggle", 0x1008ffa9),
    ("xf86touchpadon", 0x1008ffb0),
    ("xf86touchpadoff", 0x1008ffb1),
    ("xf86audiomicmute", 0x1008ffb2),
    ("xf86rfkill", 0x1008ffb5),
];

/// Convert a supported key name to an X11 keysym. Accepts:
/// - a single `a`–`z` letter or `0`–`9` digit (computed),
/// - any name in `KEYSYMS`,
/// - a raw `0x<hex>` escape for keysyms not in the table.
pub fn keysym_from_name(name: &str) -> Option<u32> {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    if let Some(hex) = lower.strip_prefix("0x") {
        return u32::from_str_radix(hex, 16).ok();
    }
    if lower.len() == 1 {
        let byte = lower.as_bytes()[0];
        if byte.is_ascii_lowercase() || byte.is_ascii_digit() {
            return Some(u32::from(byte));
        }
    }
    KEYSYMS
        .iter()
        .find(|(n, _)| *n == lower || n.strip_prefix("xf86") == Some(lower.as_str()))
        .map(|(_, k)| *k)
}

/// True when `ksym` is reachable by name (a letter/digit or a `KEYSYMS` entry).
/// Used by the contract test that every compiled-default keysym is expressible.
#[cfg(test)]
fn keysym_name_exists(ksym: u32) -> bool {
    (ksym as u8).is_ascii_lowercase()
        || (ksym as u8).is_ascii_digit()
        || KEYSYMS.iter().any(|(_, k)| *k == ksym)
}

/// Reverse of `keysym_from_name`, for diagnostics only. Falls back to the raw
/// `0x<hex>` escape, which is itself valid config syntax — so whatever this
/// prints can be pasted straight back into a keybinding.
pub fn keysym_name(ksym: u32) -> String {
    if let Some((name, _)) = KEYSYMS.iter().find(|(_, k)| *k == ksym) {
        return (*name).to_string();
    }
    if ksym < 0x80 {
        let byte = ksym as u8;
        if byte.is_ascii_alphanumeric() {
            return (byte as char).to_string();
        }
    }
    format!("0x{ksym:x}")
}

/// Render a modifier mask the way a user writes it in the TOML
/// (`Super+Shift`). Returns an empty string for a bind with no modifiers.
pub fn mods_name(mask: u16) -> String {
    let mut parts: Vec<&str> = Vec::with_capacity(4);
    for (bit, name) in [
        (u16::from(ModMask::M4), "Super"),
        (u16::from(ModMask::CONTROL), "Control"),
        (u16::from(ModMask::M1), "Alt"),
        (u16::from(ModMask::SHIFT), "Shift"),
    ] {
        if mask & bit != 0 {
            parts.push(name);
        }
    }
    parts.join("+")
}

/// Parse a `Mod+Shift+key` binding into `(ModMask, keysym)`. A repeated
/// modifier (`Super+Super+a`) is rejected rather than folded, so a typo cannot
/// silently change which chord is grabbed.
fn keybind_from_str(input: &str) -> Option<(u16, u32)> {
    let mut parts = input.rsplit('+').map(str::trim);
    let key = parts.next()?;
    let keysym = keysym_from_name(key)?;
    // X11 reserves zero for NoSymbol; it cannot name a key to grab.
    if keysym == 0 {
        return None;
    }
    let mut mask = 0;
    for modifier in parts {
        let bit = match modifier.to_ascii_lowercase().as_str() {
            "super" | "mod" | "mod4" => u16::from(ModMask::M4),
            "shift" => u16::from(ModMask::SHIFT),
            "control" | "ctrl" => u16::from(ModMask::CONTROL),
            "alt" | "mod1" => u16::from(ModMask::M1),
            _ => return None,
        };
        if mask & bit != 0 {
            return None;
        }
        mask |= bit;
    }
    Some((mask, keysym))
}

/// Parse the TOML action vocabulary (`spawn:...`, `focus:left`, `view:2`, …).
pub fn action_from_str(input: &str) -> Option<Action> {
    crate::core::action::parse(input)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Dir;
    use proptest::prelude::*;

    fn reference_suggestion<'a>(name: &str, candidates: &'a [&str]) -> Option<&'a str> {
        let mut best = None;
        for &candidate in candidates {
            let mut previous: Vec<_> = (0..=candidate.len()).collect();
            let mut current = vec![0; candidate.len() + 1];
            for (i, a) in name.bytes().enumerate() {
                current[0] = i + 1;
                for (j, b) in candidate.bytes().enumerate() {
                    current[j + 1] = (previous[j + 1] + 1)
                        .min(current[j] + 1)
                        .min(previous[j] + usize::from(a != b));
                }
                std::mem::swap(&mut previous, &mut current);
            }
            let distance = previous[candidate.len()];
            if best.is_none_or(|(_, old)| distance < old) {
                best = Some((candidate, distance));
            }
        }
        let (candidate, distance) = best?;
        let threshold = if name.len().max(candidate.len()) <= 6 {
            1
        } else {
            2
        };
        (distance <= threshold).then_some(candidate)
    }

    proptest::proptest! {
        #[test]
        fn suggestions_preserve_reference_ties_and_thresholds(
            name in "[a-z_-]{0,28}",
            candidates in proptest::collection::vec("[a-z_-]{0,20}", 0..12)
        ) {
            let candidates: Vec<_> = candidates.iter().map(String::as_str).collect();
            proptest::prop_assert_eq!(nearest_name(&name, &candidates), reference_suggestion(&name, &candidates));
        }
    }

    #[test]
    fn suggestions_preserve_single_edits_of_every_general_key() {
        for name in GENERAL_KEYS {
            for index in 0..name.len() {
                let mut typo = name.to_string();
                typo.remove(index);
                assert_eq!(
                    nearest_name(&typo, GENERAL_KEYS),
                    reference_suggestion(&typo, GENERAL_KEYS)
                );
                typo.insert(index, 'z');
                assert_eq!(
                    nearest_name(&typo, GENERAL_KEYS),
                    reference_suggestion(&typo, GENERAL_KEYS)
                );
            }
        }
        assert_eq!(
            nearest_name("ab", &["", "abcd"]),
            reference_suggestion("ab", &["", "abcd"])
        );
        assert_eq!(nearest_name("", &[]), None);
    }

    #[test]
    fn rule_type_normalization_keeps_the_original_diagnostic() {
        let mut diag = Diagnostics::default();
        let user = parse_user("[[rules]]\nwindow_type = \"DiAlOg\"\n", &mut diag).unwrap();
        let cfg = merge_config(compiled_config(), user, &mut diag);
        assert_eq!(cfg.rules[0].window_type.as_deref(), Some("dialog"));
        assert!(diag.is_clean());
        let user = parse_user("[[rules]]\nwindow_type = \"BAD_TYPE\"\n", &mut diag).unwrap();
        let cfg = merge_config(compiled_config(), user, &mut diag);
        assert!(cfg.rules.is_empty());
        assert!(diag.errors[0].contains("'BAD_TYPE'"));
    }

    #[test]
    #[ignore = "manual timing workload; run with --release --ignored --nocapture"]
    fn config_load_workload() {
        for (name, source, iterations) in [
            (
                "small",
                "[general]\nview_count = 3\nauto_view_binds = false\n".to_string(),
                4_000,
            ),
            (
                "sample",
                include_str!("../config/config.toml").to_string(),
                1_000,
            ),
            (
                "long_unknown_key",
                format!("[general]\n{} = 1\n", "x".repeat(4096)),
                32,
            ),
        ] {
            let path = write_temp(&source);
            let mut samples = Vec::new();
            for _ in 0..7 {
                let start = std::time::Instant::now();
                for _ in 0..iterations {
                    std::hint::black_box(load_from_path_classified(std::hint::black_box(&path)));
                }
                samples.push(start.elapsed().as_nanos() / iterations);
            }
            samples.sort_unstable();
            println!(
                "config_load name={name} iterations={iterations} median_ns={} min_ns={} max_ns={}",
                samples[3], samples[0], samples[6]
            );
            std::fs::remove_file(path).unwrap();
        }
    }

    /// Parse TOML text straight into the user model, panicking on a syntax
    /// error: these tests only ever feed well-formed input.
    fn parse_string(source: &str) -> UserConfig {
        let mut d = Diagnostics::default();
        parse_user(source, &mut d).expect("valid TOML")
    }

    /// A uniquely named config file that removes itself when dropped.
    ///
    /// `NamedTempFile` creates the file with `O_EXCL` under a random name, so
    /// two tests running in parallel can never select the same path; the
    /// previous pid-plus-clock name could collide within one process when two
    /// calls landed on the same clock tick.
    fn write_temp(contents: &str) -> tempfile::TempPath {
        use std::io::Write;

        let mut file = tempfile::Builder::new()
            .prefix("maverick-config-")
            .suffix(".toml")
            .tempfile()
            .expect("create temporary config");
        file.write_all(contents.as_bytes())
            .expect("write temporary config");
        file.into_temp_path()
    }

    #[test]
    fn temporary_config_paths_are_unique_and_self_cleaning() {
        // The retired name was pid + wall clock, so two calls on one clock tick
        // could collide. 256 rapid calls must all land on distinct paths, each
        // holding its own contents, and dropping the guards must remove them.
        let files: Vec<tempfile::TempPath> =
            (0..256).map(|i| write_temp(&format!("n = {i}"))).collect();
        let mut paths: Vec<std::path::PathBuf> = files.iter().map(|f| f.to_path_buf()).collect();
        paths.sort();
        paths.dedup();
        assert_eq!(paths.len(), files.len(), "write_temp reused a path");
        for (i, f) in files.iter().enumerate() {
            assert_eq!(
                std::fs::read_to_string(&**f).expect("fixture is readable"),
                format!("n = {i}"),
                "a fixture read another fixture's contents"
            );
        }
        drop(files);
        assert!(
            paths.iter().all(|p| !p.exists()),
            "a dropped fixture left its file behind"
        );
    }

    #[test]
    fn mod_alias_matches_super_for_legibility_chords() {
        assert_eq!(
            keybind_from_str("Mod+Ctrl+h"),
            keybind_from_str("Super+Ctrl+h")
        );
    }

    #[test]
    fn bindings_reject_empty_chord_parts_and_no_symbol() {
        for chord in ["+a", "Super++a", "Super+a+", "Super+ +a", "0x0"] {
            assert!(keybind_from_str(chord).is_none(), "{chord}");
        }
        assert_eq!(
            keybind_from_str(" Super + Control + a "),
            keybind_from_str("Ctrl+Super+a")
        );
    }

    #[test]
    fn floats_are_validated_before_narrowing() {
        for (key, value) in [
            ("column_width", "1.0000000001"),
            ("column_width", "0.0999999999"),
            ("overview_scale", "0.0499999999"),
            ("overview_min_scale", "0.0499999999"),
            ("overview_zoom_min", "0.0499999999"),
            ("overview_scale", "1.0000000001"),
        ] {
            let mut diag = Diagnostics::default();
            let user = parse_user(&format!("[general]\n{key} = {value}\n"), &mut diag).unwrap();
            let _cfg = merge_config(compiled_config(), user, &mut diag);
            assert_eq!(diag.errors.len(), 1, "{key}={value}: {diag:?}");
        }
        for value in [
            "1.0000000001",
            "-0.000000000000000000000000000000000000000000000000000000000001",
        ] {
            let mut diag = Diagnostics::default();
            let user = parse_user(
                &format!("[[rules]]\nclass = \"x\"\nopacity = {value}\n"),
                &mut diag,
            )
            .unwrap();
            let cfg = merge_config(compiled_config(), user, &mut diag);
            assert_eq!(cfg.rules[0].opacity, None, "{value}: {diag:?}");
            assert_eq!(diag.errors.len(), 1, "{value}: {diag:?}");
        }
    }

    #[test]
    fn known_tables_with_the_wrong_header_kind_are_diagnosed() {
        for (header, replacement) in [
            ("[rules]", "[[rules]]"),
            ("[keybindings]", "[[keybindings]]"),
            ("[[general]]", "[general]"),
            ("[[colors]]", "[colors]"),
            ("[[autostart]]", "[autostart]"),
        ] {
            let mut diag = Diagnostics::default();
            parse_user(&format!("{header}\n"), &mut diag).unwrap();
            assert_eq!(diag.warnings.len(), 1, "{header}: {diag:?}");
            assert!(diag.warnings[0].starts_with("line 1:"), "{diag:?}");
            assert!(diag.warnings[0].contains(replacement), "{diag:?}");
        }
    }

    #[test]
    fn wrongly_typed_autostart_keeps_the_baseline_commands() {
        let mut baseline = compiled_config();
        baseline.autostart = vec![vec!["baseline-command".into()]];
        let mut diag = Diagnostics::default();
        let user = parse_user("[autostart]\ncommands = true\n", &mut diag).unwrap();
        let cfg = merge_config(baseline.clone(), user, &mut diag);
        assert_eq!(cfg.autostart, baseline.autostart);
        assert_eq!(diag.warnings.len(), 1, "{diag:?}");
    }

    #[test]
    fn cross_field_diagnostics_locate_the_general_table() {
        let mut diag = Diagnostics::default();
        let user = parse_user(
            "# configuration\n\n[general]\nview_count = 1\n\
             view_names = [\"a\", \"b\"]\noverview_zoom_min = 1.0\n",
            &mut diag,
        )
        .unwrap();
        let _cfg = merge_config(compiled_config(), user, &mut diag);
        assert_eq!(diag.warnings.len(), 1, "{diag:?}");
        assert_eq!(diag.errors.len(), 1, "{diag:?}");
        assert!(diag.warnings[0].starts_with("line 3:"), "{diag:?}");
        assert!(diag.errors[0].starts_with("line 3:"), "{diag:?}");
    }

    #[test]
    fn wrongly_typed_binding_fields_report_the_expected_type_at_the_value_line() {
        let mut diag = Diagnostics::default();
        let _user = parse_user("[[keybindings]]\nkey = false\naction = 12\n", &mut diag).unwrap();
        assert_eq!(diag.warnings.len(), 2, "{diag:?}");
        assert!(diag.warnings[0].starts_with("line 2:"), "{diag:?}");
        assert!(diag.warnings[1].starts_with("line 3:"), "{diag:?}");
        assert!(diag
            .warnings
            .iter()
            .all(|message| message.contains("expected a string")));
    }

    #[test]
    fn missing_file_uses_entire_compiled_config() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("definitely-missing.toml");
        let (cfg, _diag) = load_from_path(&path);
        assert_eq!(cfg.keybinds.len(), default_config().keybinds.len());
        assert_eq!(cfg.rules.len(), compiled_config().rules.len());
    }

    #[test]
    fn broken_toml_uses_entire_compiled_config() {
        let path = write_temp("[general\ngaps_inner = nope");
        let (cfg, _diag) = load_from_path(&path);
        let baseline = default_config();
        assert_eq!(cfg.gaps_inner, baseline.gaps_inner);
        assert_eq!(cfg.gaps_outer, baseline.gaps_outer);
        assert_eq!(cfg.keybinds.len(), baseline.keybinds.len());
        assert_eq!(cfg.rules.len(), baseline.rules.len());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn fallback_config_has_reachable_workspace_binds() {
        // Every fail-safe path (no file / missing / unreadable / broken TOML)
        // must still yield a WM whose workspaces are reachable: the baseline
        // carries no workspace keybinding of its own.
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("maverick-config-missing.toml");
        let (cfg, _diag) = load_from_path(&path);
        let sup = u16::from(ModMask::M4);
        let shift_sup = sup | u16::from(ModMask::SHIFT);
        for i in 0..cfg.n_tags.min(9) {
            let ksym = b'1' as u32 + i as u32;
            assert!(
                cfg.keybinds.iter().any(|(m, k, a)| {
                    *m == sup && *k == ksym && matches!(a, &Action::View(v) if v == i)
                }),
                "fallback config missing View({i}) on Super+{}",
                i + 1
            );
            assert!(
                cfg.keybinds.iter().any(|(m, k, a)| {
                    *m == shift_sup && *k == ksym && matches!(a, &Action::MoveToWs(v) if v == i)
                }),
                "fallback config missing MoveToWs({i}) on Super+Shift+{}",
                i + 1
            );
        }
    }

    #[test]
    fn row_semantic_errors_keep_their_table_header_line() {
        let path = write_temp(
            "[[keybindings]]\nkey = \"Mod4+q\"\naction = \"not-real\"\n\n\
             [[rules]]\nclass = \"x\"\nview = 99\n",
        );
        let (_source, _cfg, diag) = load_from_path_classified(&path);
        let _ = std::fs::remove_file(path);
        assert!(
            diag.errors
                .iter()
                .any(|e| e.starts_with("line 1:") && e.contains("invalid action")),
            "{diag:?}"
        );
        assert!(
            diag.errors
                .iter()
                .any(|e| e.starts_with("line 5:") && e.contains("view 99")),
            "{diag:?}"
        );
    }

    #[test]
    fn invalid_binding_is_dropped_without_losing_valid_file_values() {
        let path = write_temp(
            r#"
[general]
gaps_inner = 17
gaps_outer = 17

[[keybindings]]
key = "super+not-a-key"
action = "grow_col:abc"

[[keybindings]]
key = "super+q"
action = "kill"
"#,
        );
        let (cfg, _diag) = load_from_path(&path);
        assert_eq!(cfg.gaps_inner, 17);
        assert_eq!(cfg.gaps_outer, 17);
        assert!(cfg
            .keybinds
            .iter()
            .any(|(_, key, action)| { *key == u32::from(b'q') && matches!(action, Action::Kill) }));
        assert_eq!(cfg.keybinds.len(), 19); // valid q plus 18 generated View binds
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn media_symbols_have_one_round_trippable_name_and_optional_prefix() {
        for &(name, sym) in KEYSYMS {
            if let Some(short) = name.strip_prefix("xf86") {
                assert_eq!(keysym_from_name(short), Some(sym));
                assert_eq!(keysym_from_name(&keysym_name(sym)), Some(sym));
                assert_eq!(keysym_from_name(&name.to_ascii_uppercase()), Some(sym));
            }
        }
        assert_eq!(keybind_from_str("XF86RFKill"), Some((0, 0x1008ffb5)));
        assert_eq!(keybind_from_str("AudioMicMute"), Some((0, 0x1008ffb2)));
        assert_eq!(
            keybind_from_str("XF86KbdBrightnessDown"),
            Some((0, 0x1008ff06))
        );
        assert_eq!(
            keybind_from_str("XF86TouchpadToggle"),
            Some((0, 0x1008ffa9))
        );
        assert_eq!(keybind_from_str("XF86Return"), None);
    }

    #[test]
    fn inherited_chords_obey_user_precedence_and_normalization() {
        let path = write_temp(
            r#"
[general]
inherit_keybindings = true
[[keybindings]]
key = "Super+0x50"
action = "view:3"
repeat = false
[[keybindings]]
key = "Mod4+p"
action = "view:4"
repeat = true
[[keybindings]]
key = "Super+2"
action = "view:1"
repeat_interval_ms = 125
[[keybindings]]
key = "XF86AudioRaiseVolume"
action = "spawn:volume up"
repeat = true
"#,
        );
        let (cfg, diag) = load_from_path(&path);
        assert_eq!(diag.errors.len(), 1, "{diag:?}");
        assert!(diag.errors[0].contains("duplicates"));
        assert_eq!(cfg.keybinds.len(), default_config().keybinds.len() + 1);
        let sup = u16::from(ModMask::M4);
        assert!(cfg.keybinds.contains(&(sup, 0x50, Action::View(2))));
        assert!(!cfg.keybinds.iter().any(|&(m, k, _)| (m, k) == (sup, 0x70)));
        assert!(cfg.keybinds.contains(&(sup, 0x32, Action::View(0))));
        assert_eq!(cfg.key_repeats[&(sup, 0x70)], KeyRepeat::Once);
        assert_eq!(cfg.key_repeats[&(sup, 0x32)], KeyRepeat::Interval(125));
        assert_eq!(cfg.key_repeats[&(0, 0x1008ff13)], KeyRepeat::Interval(100));
    }

    #[test]
    fn invalid_policies_do_not_claim_an_inherited_shortcut() {
        for setting in [
            "repeat = false\nrepeat_interval_ms = 100",
            "repeat_interval_ms = 19",
            "repeat_interval_ms = 60001",
            "repeat_interval_ms = -1",
            "repeat_interval_ms = \"100\"",
            "repeat = 1",
        ] {
            let path = write_temp(&format!(
                "[general]\ninherit_keybindings = true\nauto_view_binds = false\n\
                 [[keybindings]]\nkey = \"Super+Return\"\naction = \"quit\"\n{setting}\n"
            ));
            let (cfg, diag) = load_from_path(&path);
            assert!(!diag.is_clean(), "{setting}");
            assert_eq!(cfg.keybinds, compiled_config().keybinds, "{setting}");
            assert!(cfg.key_repeats.is_empty());
        }
    }

    #[test]
    fn optional_media_example_extends_the_neutral_sample() {
        let (cfg, diag) = load_from_path(Path::new("config/media-keys.toml"));
        assert!(diag.is_clean(), "{diag:?}");
        let base = default_config();
        assert!(base.key_repeats.is_empty());
        assert!(base.keybinds.iter().all(|(_, key, _)| *key < 0x10080000));
        assert!(base.keybinds.iter().all(|item| cfg.keybinds.contains(item)));
        assert_eq!(cfg.key_repeats[&(0, 0x1008ff12)], KeyRepeat::Once);
        assert_eq!(cfg.key_repeats[&(0, 0x1008ff02)], KeyRepeat::Interval(100));
        assert!(!cfg.key_repeats.contains_key(&(0, 0x1008ffb5)));
    }

    #[test]
    fn user_numeric_bind_keeps_other_auto_binds() {
        // A user binding on a digit slot claims only that slot; the other
        // auto-generated View binds survive (there is no full
        // suppression), and the claimed slot keeps the user's action.
        let user = parse_string(
            r#"
[[keybindings]]
key = "super+1"
action = "view:2"
"#,
        );
        let mut diag = Diagnostics::default();
        let cfg = merge_config(compiled_config(), user, &mut diag);
        // 1 user bind + 17 remaining generated (the other 8 super-view binds
        // plus the 9 super+shift move binds; super+1's generated view is skipped).
        assert_eq!(cfg.keybinds.len(), 18, "other auto binds must survive");
        let sup = u16::from(ModMask::M4);
        assert!(
            cfg.keybinds
                .iter()
                .any(|(m, k, a)| *m == sup && *k == b'1' as u32 && matches!(a, Action::View(1))),
            "user's claimed slot keeps view:2"
        );
        assert!(
            !cfg.keybinds.iter().any(|(m, k, a)| {
                *m == sup && *k == b'1' as u32 && matches!(a, Action::View(0))
            }),
            "generated view:0 for the claimed slot must be suppressed"
        );
        assert!(
            cfg.keybinds
                .iter()
                .any(|(m, k, a)| *m == sup && *k == b'2' as u32 && matches!(a, Action::View(1))),
            "a non-claimed slot keeps its generated bind"
        );
    }

    #[test]
    fn auto_workspace_binds_false_disables_generation() {
        // Both branches that can generate binds: the no-user-keybindings path
        // keeps the compiled keymap as-is, and the `[[keybindings]]` path
        // rebuilds the list from the user's own entries.
        let user = parse_string(
            r"
[general]
auto_view_binds = false
",
        );
        let mut diag = Diagnostics::default();
        let cfg = merge_config(compiled_config(), user, &mut diag);
        assert!(!cfg.keybinds.iter().any(|(_, k, a)| {
            (b'1'..=b'9').contains(&(*k as u8))
                && matches!(a, Action::View(_) | Action::MoveToWs(_))
        }));

        let user = parse_string(
            r#"
[general]
auto_view_binds = false

[[keybindings]]
key = "super+q"
action = "quit"
"#,
        );
        let cfg = merge_config(compiled_config(), user, &mut Diagnostics::default());
        assert_eq!(cfg.keybinds.len(), 1, "only the user's own bind may remain");
        assert!(matches!(cfg.keybinds[0].2, Action::Quit));
    }

    /// `auto_view_binds = false` has to hold on the config the loader
    /// actually returns. The merge baseline is the compiled keymap, which never
    /// contained a workspace bind; the fail-safe `default_config` does, so a
    /// baseline that already carried them would make every generated chord
    /// unreachable to this flag — and indistinguishable from the user's own once
    /// merged, so nothing downstream could take them away again.
    #[test]
    fn auto_workspace_binds_false_survives_the_loader() {
        let path = write_temp("[general]\nauto_view_binds = false\n");
        let (cfg, diag) = load_from_path(&path);
        assert!(
            diag.is_clean(),
            "disabling a feature is not a fault: {diag:?}"
        );
        assert!(
            !cfg.keybinds.iter().any(|(_, k, a)| {
                (b'1'..=b'9').contains(&(*k as u8))
                    && matches!(a, Action::View(_) | Action::MoveToWs(_))
            }),
            "an explicit false must leave no generated workspace binding"
        );
        // The compiled keymap is untouched: the flag suppresses generation, it
        // does not disable the WM.
        assert_eq!(cfg.keybinds.len(), compiled_config().keybinds.len());
        let _ = std::fs::remove_file(path);
    }

    /// Generated binds must cover the file's own `view_count`. A baseline that
    /// generated them before the file was read would keep chords for workspaces
    /// the user just removed (`View(8)` on a three-tag WM).
    #[test]
    fn generated_workspace_binds_follow_the_files_n_tags() {
        let path = write_temp("[general]\nview_count = 3\n");
        let (cfg, diag) = load_from_path(&path);
        assert!(diag.is_clean(), "{diag:?}");
        assert_eq!(cfg.n_tags, 3);
        let workspaces: Vec<usize> = cfg
            .keybinds
            .iter()
            .filter_map(|(_, k, a)| {
                let digit = *k as u8;
                if !(b'1'..=b'9').contains(&digit) {
                    return None;
                }
                match a {
                    Action::View(ws) | Action::MoveToWs(ws) => Some(*ws),
                    _ => None,
                }
            })
            .collect();
        assert_eq!(workspaces.len(), 6, "3 tags = 3 view + 3 move binds");
        assert!(
            workspaces.iter().all(|ws| *ws < cfg.n_tags),
            "a bind for a workspace the file removed: {workspaces:?}"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn n_tags_limits_generated_workspace_binds() {
        let user = parse_string(
            r"
[general]
view_count = 3
",
        );
        let mut diag = Diagnostics::default();
        let cfg = merge_config(compiled_config(), user, &mut diag);
        let numeric = cfg
            .keybinds
            .iter()
            .filter(|(_, k, a)| {
                (b'1'..=b'3').contains(&(*k as u8))
                    && matches!(a, Action::View(_) | Action::MoveToWs(_))
            })
            .count();
        assert_eq!(numeric, 6);
        assert_eq!(cfg.n_tags, 3);
    }

    #[test]
    fn parses_supported_keys_and_actions() {
        assert_eq!(keysym_from_name("F12"), Some(0xffc9));
        assert_eq!(keysym_from_name("z"), Some(u32::from(b'z')));
        assert_eq!(keysym_from_name("unknown"), None);
        assert!(matches!(
            action_from_str("focus:left"),
            Some(Action::FocusDir(Dir::Left))
        ));
        assert!(matches!(
            action_from_str("grow_col:-50"),
            Some(Action::GrowCol(-50))
        ));
        assert!(action_from_str("grow_col:abc").is_none());
        assert!(action_from_str("spawn:").is_none());
    }

    #[test]
    fn empty_autostart_commands_disable_compiled_commands_without_warnings() {
        let path = write_temp("[autostart]\ncommands = []\n");
        let (cfg, diag) = load_from_path(&path);
        std::fs::remove_file(path).expect("remove config fixture");
        assert!(cfg.autostart.is_empty());
        assert!(diag.is_clean(), "valid empty command list: {diag:?}");
    }

    #[test]
    fn empty_autostart_rows_are_diagnosed_at_the_commands_line() {
        let path = write_temp("[autostart]\ncommands = [[\"\", \"ignored\"], [\"picom\"]]\n");
        let (cfg, diag) = load_from_path(&path);
        let _ = std::fs::remove_file(path);
        assert_eq!(cfg.autostart, vec![vec!["picom"]]);
        assert_eq!(diag.warnings.len(), 1, "{diag:?}");
        assert!(
            diag.warnings[0].starts_with("line 2:")
                && diag.warnings[0].contains("entry #1 has no executable"),
            "{diag:?}"
        );
    }

    #[test]
    fn managed_and_ordinary_commands_merge_independently() {
        for key in ["commands", "apps", "programs"] {
            let source = format!(
                "[autostart]\nmanaged = [[\"panel\", \"left\"], [\"panel\", \"right\"]]\n\
                 {key} = [[\"term\"]]\n"
            );
            let mut diag = Diagnostics::default();
            let user = parse_user(&source, &mut diag).unwrap();
            let cfg = merge_config(compiled_config(), user, &mut diag);
            assert!(diag.is_clean(), "{diag:?}");
            assert_eq!(cfg.autostart, vec![vec!["term"]]);
            let expected = vec![vec!["panel", "left"], vec!["panel", "right"]];
            assert_eq!(cfg.managed, expected);
        }
    }

    #[test]
    fn managed_duplicates_and_overlap_with_commands_are_diagnosed() {
        let source = r#"
[autostart]
commands = [["keep"]]
managed = [["keep"], ["bar"], ["bar"]]
"#;
        let mut diag = Diagnostics::default();
        let user = parse_user(source, &mut diag).unwrap();
        let cfg = merge_config(compiled_config(), user, &mut diag);
        assert_eq!(cfg.autostart, vec![vec!["keep"]]);
        assert_eq!(cfg.managed, vec![vec!["bar"]]);
        assert_eq!(diag.warnings.len(), 2);
    }

    #[test]
    fn rejected_managed_list_is_distinct_from_explicit_removal() {
        for value in ["true", r#"["panel"]"#, r#"[[" "]]"#] {
            let mut diag = Diagnostics::default();
            let source = format!("[autostart]\nmanaged = {value}\n");
            parse_user(&source, &mut diag).unwrap();
            assert!(diag.invalid_managed);
            assert!(diag.warnings[0].starts_with("line 2:"));
        }
        let mut diag = Diagnostics::default();
        let user = parse_user("[autostart]\nmanaged = []\n", &mut diag).unwrap();
        assert_eq!(user.managed, Some(Vec::new()));
        assert!(!diag.invalid_managed);
        assert!(diag.is_clean());
    }

    #[test]
    fn nonempty_flat_autostart_lists_still_warn() {
        let path = write_temp("[autostart]\ncommands = [\"example\"]\n");
        let (_, diag) = load_from_path(&path);
        std::fs::remove_file(path).expect("remove config fixture");
        assert_eq!(diag.warnings.len(), 1, "{diag:?}");
        assert!(diag.errors.is_empty(), "{diag:?}");
    }

    #[test]
    fn list_sections_replace_compiled_lists() {
        let user = parse_string(
            r#"
[[rules]]
class = "Firefox"
float = true

[autostart]
commands = [["example", "--flag"]]
"#,
        );
        let cfg = merge_config(compiled_config(), user, &mut Diagnostics::default());
        assert_eq!(cfg.rules.len(), 1);
        assert_eq!(cfg.rules[0].class.as_deref(), Some("Firefox"));
        assert_eq!(cfg.autostart, vec![vec!["example", "--flag"]]);
    }

    #[test]
    fn rule_fullscreen_policy_uses_one_canonical_spelling() {
        let user = parse_string(
            "[[rules]]\nclass = \"game\"\ndeny_fullscreen = true\ntrue_fullscreen = true\n",
        );
        let cfg = merge_config(compiled_config(), user, &mut Diagnostics::default());
        assert_eq!(cfg.rules.len(), 1);
        assert!(cfg.rules[0].deny_fullscreen);
        assert!(cfg.rules[0].true_fullscreen);

        let user = parse_string("[[rules]]\nclass = \"firefox\"\n");
        let cfg = merge_config(compiled_config(), user, &mut Diagnostics::default());
        assert!(!cfg.rules[0].deny_fullscreen);
        assert!(!cfg.rules[0].true_fullscreen);
    }

    /// The documented per-rule opt-in (`config/config.toml`: "opt a single app
    /// in with `[[rules]] honor_initial_state = true`") has to reach
    /// `Rule::honor_initial_state`, which is the only thing `manage::apply_rules`
    /// reads before it either keeps or strips the client's map-time
    /// `_NET_WM_STATE`. A rule field the parser never fills is indistinguishable
    /// from one that does not exist, so the escape hatch silently does nothing
    /// while the documentation promises otherwise.
    #[test]
    fn rule_honor_initial_state_reaches_the_runtime_policy() {
        // Both directions, because the rule is an `Option`: `Some(true)` has to
        // let one window keep its launch state under the global `false`, and
        // `Some(false)` has to normalize it under a global `true`.
        for (rule_value, global) in [("true", false), ("false", true)] {
            let user = parse_string(&format!(
                "[general]\nhonor_initial_state = {global}\n\n\
                 [[rules]]\nclass = \"firefox\"\nhonor_initial_state = {rule_value}\n"
            ));
            let mut diag = Diagnostics::default();
            let cfg = merge_config(compiled_config(), user, &mut diag);
            assert!(diag.is_clean(), "unexpected diagnostics: {diag:?}");
            assert_eq!(cfg.honor_initial_state, global);
            assert_eq!(cfg.rules.len(), 1);
            assert_eq!(
                cfg.rules[0].honor_initial_state,
                Some(rule_value == "true"),
                "'honor_initial_state = {rule_value}' must survive parse and merge"
            );
        }
        // Absent stays `None`, which is what makes the rule defer to the global
        // policy instead of silently normalizing every other window too.
        let user = parse_string("[[rules]]\nclass = \"firefox\"\n");
        let cfg = merge_config(compiled_config(), user, &mut Diagnostics::default());
        assert_eq!(cfg.rules[0].honor_initial_state, None);
        assert!(!cfg.honor_initial_state, "global default must normalize");
        // A wrong-typed value leaves the rule deferring to the global rather
        // than reading as `false`, which would force normalization.
        let mut diag = Diagnostics::default();
        let user = parse_user(
            "[[rules]]\nclass = \"firefox\"\nhonor_initial_state = \"yes\"\n",
            &mut diag,
        )
        .expect("valid TOML");
        let cfg = merge_config(compiled_config(), user, &mut diag);
        assert_eq!(cfg.rules[0].honor_initial_state, None);
        assert!(
            diag.warnings
                .iter()
                .any(|w| w.contains("honor_initial_state")),
            "the bad value must be reported: {:?}",
            diag.warnings
        );
    }

    #[test]
    fn rule_ignore_initial_state_uses_one_canonical_spelling() {
        let user = parse_string("[[rules]]\nclass = \"firefox\"\nignore_initial_state = true\n");
        let cfg = merge_config(compiled_config(), user, &mut Diagnostics::default());
        assert_eq!(cfg.rules.len(), 1);
        assert!(cfg.rules[0].ignore_initial_state);

        let user = parse_string("[[rules]]\nclass = \"firefox\"\n");
        let cfg = merge_config(compiled_config(), user, &mut Diagnostics::default());
        assert!(!cfg.rules[0].ignore_initial_state);
    }

    #[test]
    fn retired_1_1_1_bindings_explain_migration_without_remapping() {
        let user = parse_string(
            r#"
[[keybindings]]
key = "Mod4+t"
action = "layout:column"
[[keybindings]]
key = "Mod4+z"
action = "viewport_zoom:0.2"
[[keybindings]]
key = "Mod4+Shift+z"
action = "viewport_zoom:-0.2"
[[keybindings]]
key = "Mod4+Shift+q"
action = "quit"
"#,
        );
        let mut diag = Diagnostics::default();
        let cfg = merge_config(compiled_config(), user, &mut diag);
        assert_eq!(diag.errors.len(), 3, "{diag:?}");
        assert!(diag.errors[0].contains("center_focused_column"));
        assert!(diag.errors[1..]
            .iter()
            .all(|e| e.contains("delete this binding")));
        assert!(cfg
            .keybinds
            .iter()
            .any(|(_, _, a)| matches!(a, Action::Quit)));
        assert!(!cfg
            .keybinds
            .iter()
            .any(|(_, _, a)| matches!(a, Action::CenterFocusedColumn)));
    }

    #[test]
    fn removed_theme_key_is_reported_and_explicit_colors_still_apply() {
        let baseline = compiled_config();
        let mut diag = Diagnostics::default();
        let user = parse_user(
            r#"
[general]
theme = "nord"

[colors]
focused = 0x00ff00
"#,
            &mut diag,
        )
        .expect("valid TOML");
        let cfg = merge_config(compiled_config(), user, &mut diag);

        assert_eq!(cfg.col_normal, baseline.col_normal);
        assert_eq!(cfg.col_focused, 0x00ff00);
        assert_eq!(cfg.col_urgent, baseline.col_urgent);
        assert_eq!(diag.warnings.len(), 1, "{diag:?}");
        assert!(
            diag.warnings[0].contains("[general].theme") && diag.warnings[0].contains("[colors]"),
            "removed theme key must be named explicitly: {:?}",
            diag.warnings
        );
        assert!(diag.errors.is_empty(), "{diag:?}");
    }

    #[test]
    fn gaps_and_borders_reject_values_above_the_layout_contract() {
        let max_gap = crate::core::layout::MAX_CFG_GAP as u32;
        let max_border = crate::core::layout::MAX_CFG_BORDER as u32;
        let path = write_temp(&format!(
            "[general]\ngaps_inner = {}\ngaps_outer = {}\nborder_width = {}\n",
            max_gap + 1,
            max_gap + 1,
            max_border + 1,
        ));
        let (_source, cfg, diag) = load_from_path_classified(&path);
        let _ = std::fs::remove_file(path);
        let baseline = compiled_config();
        assert_eq!(cfg.gaps_inner, baseline.gaps_inner);
        assert_eq!(cfg.gaps_outer, baseline.gaps_outer);
        assert_eq!(cfg.border_w, baseline.border_w);
        assert_eq!(diag.errors.len(), 3, "{diag:?}");
        assert!(
            diag.errors
                .iter()
                .any(|e| e.starts_with("line 2:") && e.contains("gaps_inner")),
            "{diag:?}"
        );
        assert!(
            diag.errors
                .iter()
                .any(|e| e.starts_with("line 3:") && e.contains("gaps_outer")),
            "{diag:?}"
        );
        assert!(
            diag.errors
                .iter()
                .any(|e| e.starts_with("line 4:") && e.contains("border_width")),
            "{diag:?}"
        );
    }

    #[test]
    fn simple_general_range_errors_report_the_source_line() {
        let path =
            write_temp("[general]\ncolumn_width = 2.0\noverview_scale = 2.0\nview_count = 42\n");
        let (_source, cfg, diag) = load_from_path_classified(&path);
        let _ = std::fs::remove_file(path);
        assert_eq!(cfg.column_width, compiled_config().column_width);
        assert_eq!(cfg.overview_scale, compiled_config().overview_scale);
        assert_eq!(cfg.n_tags, compiled_config().n_tags);
        assert_eq!(diag.errors.len(), 3, "{diag:?}");
        assert!(
            diag.errors
                .iter()
                .any(|e| e.starts_with("line 2:") && e.contains("column_width")),
            "{diag:?}"
        );
        assert!(
            diag.errors
                .iter()
                .any(|e| e.starts_with("line 3:") && e.contains("overview_scale")),
            "{diag:?}"
        );
        assert!(
            diag.errors
                .iter()
                .any(|e| e.starts_with("line 4:") && e.contains("view_count")),
            "{diag:?}"
        );
    }

    /// A floor above the target is contradictory: the parser diagnoses it and
    /// normalizes the floor toward the target, so the file cannot silently
    /// cancel the reduction the target asked for. Valid pairs — including the
    /// explicit full-size `1.0 / 1.0` — merge untouched and stay
    /// diagnostic-clean.
    #[test]
    fn overview_floor_above_target_is_diagnosed_and_normalized() {
        // Contradictory: floor 1.0 above the default 0.76 target.
        let user = parse_string("[general]\noverview_zoom_min = 1.0\n");
        let mut diag = Diagnostics::default();
        let cfg = merge_config(compiled_config(), user, &mut diag);
        assert_eq!(cfg.overview_scale, 0.76);
        assert_eq!(
            cfg.overview_min_scale, cfg.overview_scale,
            "the floor must normalize toward the target, not cancel the reduction"
        );
        assert!(
            diag.errors
                .iter()
                .any(|e| e.contains("overview_min_scale") && e.contains("overview_scale")),
            "the contradiction must be diagnosed: {:?}",
            diag.errors
        );
        // Explicit full-size pair: valid, silent.
        let user = parse_string("[general]\noverview_scale = 1.0\noverview_zoom_min = 1.0\n");
        let mut diag = Diagnostics::default();
        let cfg = merge_config(compiled_config(), user, &mut diag);
        assert_eq!(cfg.overview_scale, 1.0);
        assert_eq!(cfg.overview_min_scale, 1.0);
        assert!(diag.is_clean(), "{diag:?}");
        // Ordinary valid pair: silent.
        let user = parse_string("[general]\noverview_scale = 0.76\noverview_zoom_min = 0.25\n");
        let mut diag = Diagnostics::default();
        let cfg = merge_config(compiled_config(), user, &mut diag);
        assert_eq!(cfg.overview_scale, 0.76);
        assert_eq!(cfg.overview_min_scale, 0.25);
        assert!(diag.is_clean(), "{diag:?}");
    }

    /// `overview_min_scale` is canonical and `overview_zoom_min` is its alias:
    /// either alone sets the same floor, and when both appear the canonical key
    /// wins with a diagnostic instead of depending on parse order.
    #[test]
    fn overview_min_scale_and_its_alias_name_the_same_floor() {
        fn merge(body: &str) -> (Cfg, Diagnostics) {
            let user = parse_string(body);
            let mut diag = Diagnostics::default();
            let cfg = merge_config(compiled_config(), user, &mut diag);
            (cfg, diag)
        }

        let (cfg, diag) = merge("[general]\noverview_min_scale = 0.4\n");
        assert_eq!(cfg.overview_min_scale, 0.4);
        assert!(diag.is_clean(), "{diag:?}");

        let (cfg, diag) = merge("[general]\noverview_zoom_min = 0.4\n");
        assert_eq!(cfg.overview_min_scale, 0.4);
        assert!(diag.is_clean(), "{diag:?}");

        let (cfg, diag) = merge("[general]\noverview_min_scale = 0.4\noverview_zoom_min = 0.3\n");
        assert_eq!(cfg.overview_min_scale, 0.4, "the canonical key wins");
        assert_eq!(diag.warnings.len(), 1, "{diag:?}");
        assert!(diag.warnings[0].contains("overview_min_scale"), "{diag:?}");
    }

    #[test]
    fn removed_non_equivalent_settings_are_diagnosed() {
        let cases = [
            ("[general]\nsplit_bias = 0.5\n", "column_width"),
            ("[general]\ndefault_col_width = 400\n", "column_width"),
            ("[general]\ndefault_col_w = 400\n", "column_width"),
        ];
        for (body, replacement) in cases {
            let mut diag = Diagnostics::default();
            parse_user(body, &mut diag).expect("valid TOML");
            assert_eq!(diag.warnings.len(), 1, "{body}: {diag:?}");
            assert!(
                diag.warnings[0].contains("was removed") && diag.warnings[0].contains(replacement),
                "{body}: {:?}",
                diag.warnings
            );
        }
    }

    #[test]
    fn accordion_boost_is_diagnosed_as_removed_with_migration() {
        let mut diag = Diagnostics::default();
        parse_user("[general]\naccordion_boost = 0.3\n", &mut diag).expect("valid TOML");
        assert_eq!(diag.warnings.len(), 1, "{diag:?}");
        let warning = &diag.warnings[0];
        assert!(
            warning.contains("accordion_boost")
                && warning.contains("GrowColumn")
                && warning.contains("STILLPOINT"),
            "the diagnostic must name the key and both migration paths: {warning:?}"
        );
    }

    #[test]
    fn view_names_reject_blank_entries_at_the_source_line() {
        let path = write_temp("[general]\nview_names = [\"web\", \"   \"]\n");
        let (_source, cfg, diag) = load_from_path_classified(&path);
        let _ = std::fs::remove_file(path);
        assert_eq!(cfg.tag_names, compiled_config().tag_names);
        assert_eq!(diag.warnings.len(), 1, "{diag:?}");
        assert!(
            diag.warnings[0].starts_with("line 2:") && diag.warnings[0].contains("non-blank"),
            "{diag:?}"
        );
    }

    #[test]
    fn surplus_view_names_are_explicitly_reported() {
        let user =
            parse_string("[general]\nview_count = 2\nview_names = [\"web\", \"code\", \"chat\"]\n");
        let mut diag = Diagnostics::default();
        let cfg = merge_config(compiled_config(), user, &mut diag);
        assert_eq!(cfg.tag_names, vec!["web", "code"]);
        assert_eq!(diag.warnings.len(), 1, "{diag:?}");
        assert!(diag.warnings[0].contains("1 trailing name"), "{diag:?}");
    }

    proptest! {
        #[test]
        fn exact_legacy_general_aliases_match_canonical_runtime_values(
            gap in 0u32..=crate::core::layout::MAX_CFG_GAP as u32,
            views in 1usize..=9,
            auto_binds in any::<bool>(),
        ) {
            let mut legacy_diag = Diagnostics::default();
            let legacy = parse_user(
                &format!(
                    "[general]\ngaps = {gap}\nn_tags = {views}\nauto_workspace_binds = {auto_binds}\n"
                ),
                &mut legacy_diag,
            )
            .expect("generated legacy config is valid TOML");
            let legacy = merge_config(compiled_config(), legacy, &mut legacy_diag);

            let mut canonical_diag = Diagnostics::default();
            let canonical = parse_user(
                &format!(
                    "[general]\ngaps_inner = {gap}\ngaps_outer = {gap}\nview_count = {views}\nauto_view_binds = {auto_binds}\n"
                ),
                &mut canonical_diag,
            )
            .expect("generated canonical config is valid TOML");
            let canonical = merge_config(compiled_config(), canonical, &mut canonical_diag);

            prop_assert!(legacy_diag.is_clean(), "legacy diagnostics: {legacy_diag:?}");
            prop_assert!(
                canonical_diag.is_clean(),
                "canonical diagnostics: {canonical_diag:?}"
            );
            prop_assert_eq!(legacy.gaps_inner, canonical.gaps_inner);
            prop_assert_eq!(legacy.gaps_outer, canonical.gaps_outer);
            prop_assert_eq!(legacy.n_tags, canonical.n_tags);
            prop_assert_eq!(legacy.keybinds, canonical.keybinds);
        }
    }

    #[test]
    fn gaps_inner_outer_can_be_set_independently() {
        let user = parse_string(
            r"
[general]
gaps_inner = 4
gaps_outer = 12
smart_gaps = true
corner_radius = 10
",
        );
        let cfg = merge_config(compiled_config(), user, &mut Diagnostics::default());
        assert_eq!(cfg.gaps_inner, 4);
        assert_eq!(cfg.gaps_outer, 12);
        assert!(cfg.smart_gaps);
        assert_eq!(cfg.corner_radius, 10);
    }

    #[test]
    fn stillpoint_is_an_explicit_opt_in() {
        let default = merge_config(
            compiled_config(),
            parse_string(""),
            &mut Diagnostics::default(),
        );
        assert!(!default.stillpoint);
        assert!(!default.layout().stillpoint);

        let user = parse_string("[general]\nstillpoint = true\n");
        let cfg = merge_config(compiled_config(), user, &mut Diagnostics::default());
        assert!(cfg.stillpoint);
        assert!(cfg.layout().stillpoint);
    }

    #[test]
    fn ribbon_alignment_accepts_named_edges_and_rejects_others() {
        let default = merge_config(
            compiled_config(),
            parse_string(""),
            &mut Diagnostics::default(),
        );
        assert_eq!(default.ribbon_alignment, RibbonAlignment::Center);
        assert_eq!(default.layout().ribbon_alignment, RibbonAlignment::Center);

        for (word, expected) in [
            ("left", RibbonAlignment::Left),
            ("center", RibbonAlignment::Center),
            ("right", RibbonAlignment::Right),
        ] {
            let user = parse_string(&format!("[general]\nribbon_alignment = \"{word}\"\n"));
            let cfg = merge_config(compiled_config(), user, &mut Diagnostics::default());
            assert_eq!(cfg.ribbon_alignment, expected);
            assert_eq!(cfg.layout().ribbon_alignment, expected);
        }

        let mut diag = Diagnostics::default();
        let user = parse_user("[general]\nribbon_alignment = \"diagonal\"\n", &mut diag)
            .expect("valid TOML");
        assert_eq!(diag.warnings.len(), 1);
        let cfg = merge_config(compiled_config(), user, &mut diag);
        assert_eq!(cfg.ribbon_alignment, RibbonAlignment::Center);
    }

    #[test]
    fn rule_numeric_fields_reject_lossy_or_out_of_range_values() {
        let mut diag = Diagnostics::default();
        let user = parse_user(
            r#"
[[rules]]
class = "broken"
float = true
size = [-1, 300]
position = [2147483648, 0]
opacity = 1.5
"#,
            &mut diag,
        )
        .expect("valid TOML");
        let cfg = merge_config(compiled_config(), user, &mut diag);
        assert_eq!(cfg.rules.len(), 1, "the rule itself remains useful");
        let rule = &cfg.rules[0];
        assert_eq!(rule.size, None);
        assert_eq!(rule.position, None);
        assert_eq!(rule.opacity, None);
        assert_eq!(diag.errors.len(), 3, "{diag:?}");
        assert!(
            diag.errors.iter().any(|e| e.contains("rule.size")),
            "{diag:?}"
        );
        assert!(
            diag.errors.iter().any(|e| e.contains("rule.position")),
            "{diag:?}"
        );
        assert!(
            diag.errors.iter().any(|e| e.contains("rule.opacity")),
            "{diag:?}"
        );
    }

    #[test]
    fn rule_numeric_fields_accept_exact_boundaries_without_casting() {
        let user = parse_string(
            r#"
[[rules]]
class = "exact"
size = [1, 4294967295]
position = [-2147483648, 2147483647]
opacity = 1
"#,
        );
        let mut diag = Diagnostics::default();
        let cfg = merge_config(compiled_config(), user, &mut diag);
        assert!(diag.is_clean(), "{diag:?}");
        assert_eq!(cfg.rules[0].size, Some((1, u32::MAX)));
        assert_eq!(cfg.rules[0].position, Some((i32::MIN, i32::MAX)));
        assert_eq!(cfg.rules[0].opacity, Some(1.0));
    }

    #[test]
    fn floating_settings_and_overrides_are_checked() {
        use maverick_core::stacking::{FloatFullscreen, FloatingConfig};
        let mut diag = Diagnostics::default();
        let valid = parse_user(
            r#"
[floating]
above_tiles = false
fullscreen = "hidden"
remember_focus = false
[[rules]]
class = "mpv"
float = true
above_fullscreen = true
"#,
            &mut diag,
        )
        .unwrap();
        let cfg = merge_config(compiled_config(), valid, &mut diag);
        assert!(diag.warnings.is_empty(), "{:?}", diag.warnings);
        assert_eq!(
            cfg.floating,
            FloatingConfig {
                above_tiles: false,
                fullscreen: FloatFullscreen::Hidden,
                remember_focus: false
            }
        );
        assert_eq!(cfg.rules[0].above_fullscreen, Some(true));
        let invalid = parse_user(
            r#"
[floating]
above_tiles = "no"
fullscreen = "never"
remember_fokus = false
"#,
            &mut diag,
        )
        .unwrap();
        assert_eq!(invalid.floating, FloatingConfig::default());
        assert_eq!(diag.warnings.len(), 3);
    }

    #[test]
    fn rule_opacity_and_border_width_are_parsed() {
        let user = parse_string(
            r#"
[[rules]]
class = "mpv"
float = true
opacity = 0.9
border_width = 0
"#,
        );
        let cfg = merge_config(compiled_config(), user, &mut Diagnostics::default());
        assert_eq!(cfg.rules.len(), 1);
        assert_eq!(cfg.rules[0].opacity, Some(0.9));
        assert_eq!(cfg.rules[0].border_w, Some(0));
    }

    #[test]
    fn practical_custom_keymap_and_autostart_remain_supported() {
        let path = write_temp(
            r#"
[general]
border_width = 0
corner_radius = 0

[[keybindings]]
key = "Mod4+Return"
action = "spawn:aura"

[[keybindings]]
key = "Mod4+Shift+p"
action = "spawn:rofi -show run"

[[keybindings]]
key = "Mod4+p"
action = "spawn:rofi -show drun"

[[keybindings]]
key = "Mod4+Shift+c"
action = "kill"

[[keybindings]]
key = "Mod4+Shift+space"
action = "toggle_float"

[[keybindings]]
key = "Mod4+Shift+f"
action = "toggle_fullscreen"

[[keybindings]]
key = "Mod4+h"
action = "focus:left"

[[keybindings]]
key = "Mod4+l"
action = "focus:right"

[[keybindings]]
key = "Mod4+Shift+h"
action = "move:left"

[[keybindings]]
key = "Mod4+Shift+l"
action = "move:right"

[[keybindings]]
key = "Mod4+Control+h"
action = "grow_col:-50"

[[keybindings]]
key = "Mod4+Control+l"
action = "grow_col:50"

[[keybindings]]
key = "Mod4+Shift+q"
action = "quit"

[[keybindings]]
key = "Mod4+o"
action = "toggle_overview"

[autostart]
commands = [["picom"], ["polybar", "main"]]
"#,
        );
        let (cfg, diag) = load_from_path(&path);
        let _ = std::fs::remove_file(path);
        assert!(diag.is_clean(), "{diag:?}");
        assert_eq!(cfg.border_w, 0);
        assert_eq!(cfg.corner_radius, 0);
        assert_eq!(cfg.autostart.len(), 2);
        assert_eq!(
            cfg.keybinds.len(),
            32,
            "14 custom + 18 generated View binds"
        );
        assert!(cfg.keybinds.iter().any(|(_, _, action)| {
            matches!(action, Action::Spawn(argv) if argv.first().is_some_and(|bin| bin == "aura"))
        }));
        assert!(cfg
            .keybinds
            .iter()
            .any(|(_, _, action)| matches!(action, Action::ToggleOverview)));
    }

    #[test]
    fn shipped_example_config_parses() {
        // Copying the sample must preserve the neutral runtime defaults.
        let (cfg, diag) = load_from_path(Path::new("config/config.toml"));
        assert!(!cfg.keybinds.is_empty(), "keybindings must parse");
        // Diagnostic-clean, because this is the file users copy and
        // `--check-config` is documented as a CI gate: a shipped example that
        // exits 1 (or, worse, one whose keys quietly do nothing) teaches the
        // wrong thing twice over.
        assert!(
            diag.is_clean(),
            "the shipped example must not warn: {diag:?}"
        );
        assert!(
            !cfg.honor_initial_state,
            "default must normalize initial state"
        );
        assert_eq!(cfg.border_w, 0);
        assert_eq!(cfg.corner_radius, 0);
        assert!(cfg.rules.is_empty());
        assert!(cfg.autostart.is_empty());
        assert_eq!(cfg.keybinds, default_config().keybinds);
        // Numeric View binds are auto-restored when no digit keybinds exist.
        assert!(cfg
            .keybinds
            .iter()
            .any(|(_, k, a)| { *k == b'1' as u32 && matches!(a, crate::types::Action::View(0)) }));
        // Quitting is an in-process action: the sample must bind `Mod4+Shift+q`
        // to `Action::Quit`, never to a `spawn:` of a helper that would put a
        // prompt and a second process on the quit path.
        let sup_shift = u16::from(ModMask::M4) | u16::from(ModMask::SHIFT);
        let q = u32::from(b'q');
        assert_eq!(
            cfg.keybinds
                .iter()
                .find(|(m, k, _)| *m == sup_shift && *k == q),
            Some(&(sup_shift, q, Action::Quit)),
            "example config must quit natively"
        );
    }

    #[test]
    fn uncommented_keybinding_examples_preserve_default_shortcuts() {
        let sample = include_str!("../config/config.toml");
        let bindings = sample
            .lines()
            .filter_map(|line| line.strip_prefix("# "))
            .filter(|line| {
                *line == "[[keybindings]]"
                    || line.starts_with("key = ")
                    || line.starts_with("action = ")
            })
            .collect::<Vec<_>>()
            .join("\n");
        let mut diag = Diagnostics::default();
        let user = parse_user(&bindings, &mut diag).expect("keybinding examples parse");
        let cfg = merge_config(compiled_config(), user, &mut diag);
        assert!(diag.is_clean(), "{diag:?}");
        assert_eq!(cfg.keybinds, default_config().keybinds);
    }

    #[test]
    fn floating_example_adds_four_bindings_without_changing_the_defaults() {
        let (cfg, diag) = load_from_path(Path::new("config/floating.toml"));
        assert!(diag.is_clean(), "{diag:?}");
        let defaults = default_config();
        assert_eq!(cfg.keybinds.len(), defaults.keybinds.len() + 4);
        for binding in defaults.keybinds {
            assert!(cfg.keybinds.contains(&binding), "{binding:?}");
        }
    }

    #[test]
    fn shipped_sample_inherits_the_compiled_keymap() {
        // The sample keeps every binding commented, so loading it must be
        // indistinguishable from the compiled defaults. The uncommented-example
        // test above pins the other direction: if the comments were enabled,
        // they would still describe the same map.
        let (cfg, diag) = load_from_path(Path::new("config/config.toml"));
        assert!(diag.is_clean(), "{diag:?}");
        assert_eq!(cfg.keybinds, default_config().keybinds);
    }

    #[test]
    fn shipped_autostart_examples_are_generic_and_opt_in() {
        let sample = include_str!("../config/config.toml");
        assert!(
            !sample.contains("xdg-desktop-portal"),
            "the generic sample must not hard-code distribution-specific portal paths"
        );
        assert!(
            sample.contains("# [\"picom\"]") && sample.contains("# [\"polybar\", \"main\"]"),
            "the sample should still demonstrate ordinary argv-style autostart entries"
        );

        let (cfg, diag) = load_from_path(Path::new("config/config.toml"));
        assert!(diag.is_clean(), "{diag:?}");
        assert!(
            cfg.autostart.is_empty() && cfg.managed.is_empty(),
            "commented sample commands must stay opt-in"
        );
    }

    #[test]
    fn every_compiled_default_keysym_is_named() {
        // Contract test for `KEYSYMS`: every keysym the compiled config binds
        // must be expressible by name (a letter/digit or a `KEYSYMS` entry),
        // or that default bind would be literally unconfigurable.
        let cfg = compiled_config();
        for (_mods, ksym, action) in &cfg.keybinds {
            assert!(
                keysym_name_exists(*ksym),
                "keysym {ksym:#x} used by action {action:?} has no name in KEYSYMS"
            );
        }
    }

    #[test]
    fn classified_load_marks_a_broken_file_as_the_compiled_baseline() {
        let path = write_temp("[general\ngaps_inner = nope");
        let (source, cfg, diag) = load_from_path_classified(&path);
        assert_eq!(source, ConfigSource::CompiledBaseline);
        assert_eq!(cfg.keybinds.len(), default_config().keybinds.len());
        assert!(
            diag.errors.iter().any(|e| e.contains("invalid TOML")),
            "the syntax fault must be reported: {:?}",
            diag.errors
        );
        // Boot keeps the documented baseline fallback — same config, same
        // diagnostic; only the reason is dropped.
        let (boot_cfg, boot_diag) = load_from_path(&path);
        assert_eq!(boot_cfg.keybinds.len(), cfg.keybinds.len());
        assert_eq!(boot_diag.errors, diag.errors);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn classified_load_marks_a_missing_file_as_the_compiled_baseline() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("maverick-config-classified-missing.toml");
        let (source, cfg, diag) = load_from_path_classified(&path);
        assert_eq!(source, ConfigSource::CompiledBaseline);
        assert_eq!(cfg.keybinds.len(), default_config().keybinds.len());
        // A missing file yields a CLEAN diagnostic: the reason has to come from
        // `ConfigSource`, never from the diagnostic lists.
        assert!(diag.is_clean(), "{diag:?}");
        let (boot_cfg, _) = load_from_path(&path);
        assert_eq!(boot_cfg.keybinds.len(), cfg.keybinds.len());
    }

    #[test]
    fn classified_load_marks_a_partly_rejected_file_as_the_users_file() {
        // `diag.errors` is NOT an unusable signal: a rejected value is recorded
        // while every other value in the file is merged in, so a reload must
        // still adopt this config.
        let path = write_temp("[general]\ngaps_inner = 17\ngaps_outer = 17\nview_count = 42\n");
        let (source, cfg, diag) = load_from_path_classified(&path);
        assert_eq!(source, ConfigSource::UserFile);
        assert_eq!(cfg.gaps_inner, 17);
        assert_eq!(cfg.gaps_outer, 17);
        assert!(
            diag.errors.iter().any(|e| e.contains("view_count")),
            "{:?}",
            diag.errors
        );
        let _ = std::fs::remove_file(path);
    }

    /// A table for a subsystem Maverick no longer has must not cost the user
    /// their whole config. An unknown section is skipped, so the rest of the
    /// file still merges and the compiled values survive untouched.
    #[test]
    fn a_table_for_a_removed_subsystem_loads_without_touching_the_config() {
        let body = "[compositor]\nenabled = true\n[animations]\nstiffness = 300.0\n\
                    [[keybindings]]\nkey = \"super+q\"\naction = \"quit\"\n\
                    [general]\ngaps_inner = 17\n";
        let mut diag = Diagnostics::default();
        let user = parse_user(body, &mut diag).expect("valid TOML");
        let cfg = merge_config(compiled_config(), user, &mut diag);
        // The keys Maverick does know still applied, so the file was merged
        // rather than discarded along with the tables it does not.
        assert_eq!(cfg.gaps_inner, 17);
        // Silent, and not merely error-free: a config written for a newer
        // Maverick names tables this build has never heard of, and reporting
        // them would make every such file fail `--check-config`. Only a key
        // inside a table Maverick *does* know is reported (see
        // `an_unknown_key_in_a_known_table_is_reported`).
        assert!(diag.is_clean(), "unknown tables must stay silent: {diag:?}");
    }

    /// A key no known table has a field for is a setting the user believes they
    /// made and did not, so it has to be named — silently dropping it is how a
    /// documented key like `honor_initial_state` can be missing from the parser
    /// for years while every test still passes.
    #[test]
    fn an_unknown_key_in_a_known_table_is_reported() {
        let path = write_temp("[general]\nhonour_initial_state = true\ngaps_inner = 17\n");
        let (source, cfg, diag) = load_from_path_classified(&path);
        assert_eq!(
            source,
            ConfigSource::UserFile,
            "one bad key is not a bad file"
        );
        // Everything else in the file still merges: the value is degraded, not
        // discarded.
        assert_eq!(cfg.gaps_inner, 17);
        assert!(diag.errors.is_empty(), "{:?}", diag.errors);
        assert_eq!(diag.warnings.len(), 1, "{:?}", diag.warnings);
        let warning = &diag.warnings[0];
        assert!(
            warning.contains("line 2") && warning.contains("[general].honour_initial_state"),
            "the warning must name the line, table and key: {warning}"
        );
        // `--check-config` exits on `!is_clean()`, so a warning alone is enough
        // to fail the CI gate: "the file loads" is not "the file is what you
        // wrote".
        assert!(!diag.is_clean(), "{diag:?}");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn likely_table_typos_are_reported_but_future_tables_stay_silent() {
        let typo = write_temp("[genreal]\ngaps_inner = 17\n[general]\ngaps_outer = 11\n");
        let (_source, cfg, diag) = load_from_path_classified(&typo);
        assert_eq!(cfg.gaps_outer, 11);
        assert_eq!(diag.warnings.len(), 1, "{diag:?}");
        assert!(
            diag.warnings[0].contains("did you mean '[general]'"),
            "{:?}",
            diag.warnings
        );
        let _ = std::fs::remove_file(typo);

        let future = write_temp("[compositor]\nenabled = true\n[general]\ngaps_inner = 13\n");
        let (_source, cfg, diag) = load_from_path_classified(&future);
        assert_eq!(cfg.gaps_inner, 13);
        assert!(
            diag.is_clean(),
            "unrelated future table must stay silent: {diag:?}"
        );
        let _ = std::fs::remove_file(future);
    }

    #[test]
    fn unknown_key_diagnostic_suggests_the_canonical_spelling() {
        let path = write_temp("[general]\nhonour_initial_state = true\n");
        let (_source, _cfg, diag) = load_from_path_classified(&path);
        assert_eq!(diag.warnings.len(), 1, "{diag:?}");
        assert!(
            diag.warnings[0].contains("did you mean '[general].honor_initial_state'"),
            "{:?}",
            diag.warnings
        );
        let _ = std::fs::remove_file(path);
    }

    /// A key written before any table header is a typo, not a forward-
    /// compatibility case, and must be reported the way a typo inside a known
    /// table is. The two are different mistakes: an unknown `[table]` has keys
    /// Maverick cannot judge, but a bare key at file scope matches nothing at
    /// all and was being dropped without a word.
    #[test]
    fn a_key_before_any_table_is_reported() {
        let path = write_temp("n_tgas = 3\n[general]\ngaps_inner = 11\n");
        let (_source, cfg, diag) = load_from_path_classified(&path);
        // The rest of the file must still merge: the bad key is degraded, not
        // discarded, and it must not abort the tables after it.
        assert_eq!(cfg.gaps_inner, 11);
        assert!(diag.errors.is_empty(), "{:?}", diag.errors);
        assert_eq!(diag.warnings.len(), 1, "{:?}", diag.warnings);
        let warning = &diag.warnings[0];
        assert!(
            warning.contains("n_tgas"),
            "the warning must name the key: {warning}"
        );
        assert!(
            !diag.is_clean(),
            "--check-config must fail the gate on a bare key: {diag:?}"
        );
        let _ = std::fs::remove_file(path);
    }

    /// Every table with a dispatcher reports its unknown keys, so the guarantee
    /// cannot be lost one table at a time as tables are added.
    #[test]
    fn every_known_table_reports_its_unknown_keys() {
        for (body, expected) in [
            ("[general]\ntypo = 1\n", "[general].typo"),
            ("[colors]\nfocus = 1\n", "[colors].focus"),
            ("[autostart]\nprogrms = [[\"x\"]]\n", "[autostart].progrms"),
            (
                "[[keybindings]]\nkey = \"super+q\"\nact = \"quit\"\n",
                "[[keybindings]].act",
            ),
            (
                "[[rules]]\nclass = \"x\"\nfloatt = true\n",
                "[[rules]].floatt",
            ),
        ] {
            let mut diag = Diagnostics::default();
            parse_user(body, &mut diag).expect("valid TOML");
            assert_eq!(diag.warnings.len(), 1, "{body} -> {:?}", diag.warnings);
            assert!(
                diag.warnings[0].contains(expected),
                "{body} -> {:?}",
                diag.warnings[0]
            );
            assert!(diag.errors.is_empty(), "{body} is degraded, not rejected");
        }
    }
}
