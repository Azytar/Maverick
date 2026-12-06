//! Keyboard model: XKB/core keymap reading, layout resolution and grab planning.
//!
//! One resolver answers two questions that must agree: which bindings to grab
//! (`plan_key_grabs`) and which action a `KeyPress` means (`resolve_binding`).
//! `ActiveLayout::resolve_key` is shared by both, so a grab the planner emits
//! cannot be a shortcut the dispatcher fails to resolve.
//!
//! Ownership: pure functions and small value types over the keymap snapshot
//! `WindowManager` owns (`keymap`, `xkb`, `raw_keymap`, lock columns). Nothing
//! here talks to X except `fetch_keyboard_state`, which only reads.

use super::*;

pub(super) struct KeyboardState {
    pub(super) keysyms: Vec<u32>,
    pub(super) kpk: usize,
    pub(super) min: u8,
    pub(super) numlock: u16,
    /// Modifier-map column that carries Scroll Lock (0 when unmapped). Treated
    /// as an ignored lock like Caps/Num: grabs get `| scroll` variants and
    /// `clean_mask` strips it, so binds fire with the lock on or off.
    pub(super) scroll: u16,
    /// Complete XKB key types and symbols used by the unified resolver.
    pub(super) xkb: Option<XkbKeyboardMap>,
    /// Effective XKB group captured with `xkb`.
    pub(super) xkb_group: u8,
}

/// Apply the XKB out-of-range group policy for one key row.
pub(super) fn effective_group(row: &KeySymMap, requested: u8) -> u8 {
    let groups = row.group_info & 0x0f;
    if requested < groups {
        return requested;
    }
    match row.group_info & 0xc0 {
        0x40 => groups - 1,
        0x80 => {
            let target = (row.group_info >> 4) & 0x3;
            if target < groups {
                target
            } else {
                0
            }
        }
        _ => requested % groups,
    }
}

/// Pipelined keyboard+modifier state: fire both requests, then collect both
/// replies, so the two round trips collapse into one.
pub(super) fn fetch_keyboard_state(
    conn: &XConn,
) -> Result<KeyboardState, Box<dyn std::error::Error>> {
    let setup = conn.setup();
    let min = setup.min_keycode;
    let max = setup.max_keycode;
    // `count` is a `u8` (CARD8): `max - min + 1` can only exceed 255 with a
    // hostile/broken Setup (`min=0, max=255` → 256 → truncates to 0 and the
    // mapping comes back empty, silently dropping all binds). Reject an
    // inverted range and clamp the count instead of wrapping.
    if max < min {
        return Err("keyboard: inverted keycode range in Setup".into());
    }
    let count = (max as u16 - min as u16 + 1).min(u8::MAX as u16) as u8;
    if count == 0 {
        return Err("keyboard: empty keycode range in Setup".into());
    }

    let c_kb = conn.get_keyboard_mapping(min, count)?;
    let c_mod = conn.get_modifier_mapping()?;

    let map = c_kb.reply()?;
    let kpk = map.keysyms_per_keycode as usize;
    let keysyms = map.keysyms.clone();

    let (numlock, scroll) = if let Ok(modmap) = c_mod.reply() {
        let kpm = modmap.keycodes_per_modifier() as usize;
        (
            compute_numlock(&modmap.keycodes, kpm, &keysyms, kpk, min, max),
            compute_scroll(&modmap.keycodes, kpm, &keysyms, kpk, min, max),
        )
    } else {
        (0, 0)
    };

    use x11rb::protocol::xkb::{ConnectionExt as _, ID};
    let xkb_supported = match conn.xkb_use_extension(1, 0) {
        Ok(cookie) => match cookie.reply() {
            Ok(reply) => reply.supported,
            Err(ReplyError::ConnectionError(ConnectionError::UnsupportedExtension)) => false,
            Err(error) => return Err(error.into()),
        },
        Err(ConnectionError::UnsupportedExtension) => false,
        Err(error) => return Err(error.into()),
    };
    let (xkb, xkb_group) = if xkb_supported {
        let map = conn
            .xkb_get_map(
                ID::USE_CORE_KBD.into(),
                MapPart::KEY_TYPES | MapPart::KEY_SYMS,
                0u16.into(),
                0,
                0,
                min,
                count,
                0,
                0,
                0,
                0,
                0u16.into(),
                0,
                0,
                0,
                0,
                0,
                0,
            )?
            .reply()?;
        let xkb = XkbKeyboardMap::from_reply(&map)
            .ok_or("keyboard: XKB reply omitted key types or key symbols")?;
        let group = conn
            .xkb_get_state(ID::USE_CORE_KBD.into())?
            .reply()?
            .group
            .into();
        (Some(xkb), group)
    } else {
        (None, 0)
    };
    Ok(KeyboardState {
        keysyms,
        kpk,
        min,
        numlock,
        scroll,
        xkb,
        xkb_group,
    })
}

/// Search for `NumLock` keysym in the modifier mapping.
pub(super) fn compute_numlock(
    keycodes: &[u8],
    kpm: usize,
    keysyms: &[u32],
    kpk: usize,
    min: u8,
    max: u8,
) -> u16 {
    if kpk == 0 || kpm == 0 {
        return 0;
    }
    const XK_NUM_LOCK: u32 = 0xff7f;
    modifier_column(keycodes, kpm, keysyms, kpk, min, max, XK_NUM_LOCK)
}

/// Search for `Scroll Lock` keysym in the modifier mapping (0 when unmapped).
pub(super) fn compute_scroll(
    keycodes: &[u8],
    kpm: usize,
    keysyms: &[u32],
    kpk: usize,
    min: u8,
    max: u8,
) -> u16 {
    if kpk == 0 || kpm == 0 {
        return 0;
    }
    const XK_SCROLL_LOCK: u32 = 0xff14;
    modifier_column(keycodes, kpm, keysyms, kpk, min, max, XK_SCROLL_LOCK)
}

/// Modifier-map column whose keycodes carry `keysym` (0 when unmapped). Shared
/// by the `NumLock` and `Scroll Lock` detectors: the column, not the keysym, is
/// what a lock mask looks like in event state.
pub(super) fn modifier_column(
    keycodes: &[u8],
    kpm: usize,
    keysyms: &[u32],
    kpk: usize,
    min: u8,
    max: u8,
    keysym_wanted: u32,
) -> u16 {
    if kpk == 0 || kpm == 0 {
        return 0;
    }
    for (i, codes) in keycodes.chunks(kpm).enumerate() {
        for &code in codes {
            if code == 0 || code < min || code > max {
                continue;
            }
            let idx = (code - min) as usize * kpk;
            if (0..kpk).any(|j| keysyms[idx + j] == keysym_wanted) {
                return 1 << i;
            }
        }
    }
    0
}

/// Keycode of the `i`-th keymap row, or `None` when it falls outside the
/// protocol's 8-bit keycode space (which `Setup.min_keycode/max_keycode`
/// guarantees it won't, but the arithmetic must not be able to wrap).
#[inline]
pub(super) fn row_keycode(min: u8, i: usize) -> Option<u8> {
    u8::try_from(usize::from(min) + i).ok()
}

/// Core modifier state used for XKB lookup. Group bits are kept separate
/// because `XGrabKey` cannot express a group in its modifier mask.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct KeyLookupState {
    pub(super) core: u16,
    pub(super) group: u8,
}

impl KeyLookupState {
    /// `XGrabKey` delivery can omit group bits even though XKB's effective group
    /// is non-zero. `cached_group` comes from the existing `GROUP_STATE`
    /// notification/reread path and is the same policy used before unification.
    pub(super) fn from_x11_with_group(state: u16, cached_group: u8) -> Self {
        let event_group = ((state >> 13) & 0x3) as u8;
        Self {
            core: state & 0xff,
            group: if state & 0x6000 == 0 {
                cached_group
            } else {
                event_group
            },
        }
    }
}

/// One authoritative XKB key translation. Planner and dispatch both
/// construct this value through the same resolver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ResolvedKey {
    pub(super) keycode: u8,
    pub(super) group: u8,
    pub(super) level: u8,
    pub(super) keysym: u32,
    /// Exact core modifier state inside the active key type that selected
    /// the level. This is also the selector portion required by a grab.
    pub(super) required_core: u16,
    /// True when the selected core state matched an active XKB level rule.
    /// A no-rule fallback resolves level 0 for dispatch safety, but the
    /// planner only accepts that implicit default when no selector is active.
    pub(super) rule_matched: bool,
}

impl ResolvedKey {
    pub(super) fn planner_valid(self) -> bool {
        self.rule_matched || self.required_core == 0
    }
}

/// Immutable XKB map assembled from `XkbGetMap(KEY_TYPES | KEY_SYMS)`.
/// The core mapping remains a separate fallback only when XKB is absent.
#[derive(Debug, Clone, Default)]
pub(super) struct XkbKeyboardMap {
    pub(super) first_type: u8,
    pub(super) first_key_sym: u8,
    pub(super) types: Vec<KeyType>,
    pub(super) keys: Vec<KeySymMap>,
}

impl XkbKeyboardMap {
    pub(super) fn from_reply(reply: &xkb::GetMapReply) -> Option<Self> {
        Some(Self {
            first_type: reply.first_type,
            first_key_sym: reply.first_key_sym,
            types: reply.map.types_rtrn.as_ref()?.clone(),
            keys: reply.map.syms_rtrn.as_ref()?.clone(),
        })
    }

    pub(super) fn row(&self, keycode: u8) -> Option<&KeySymMap> {
        if keycode < self.first_key_sym {
            return None;
        }
        self.keys.get(usize::from(keycode - self.first_key_sym))
    }

    pub(super) fn parts(
        &self,
        keycode: u8,
        requested_group: u8,
    ) -> Option<(&KeySymMap, &KeyType, u8)> {
        let row = self.row(keycode)?;
        let groups = row.group_info & 0x0f;
        if groups == 0 || row.width == 0 {
            return None;
        }

        let group = effective_group(row, requested_group);
        let group_index = usize::from(group);
        let type_index = usize::from(
            row.kt_index
                .get(group_index)?
                .checked_sub(self.first_type)?,
        );
        let key_type = self.types.get(type_index)?;
        Some((row, key_type, group))
    }

    pub(super) fn resolve(&self, keycode: u8, state: KeyLookupState) -> Option<ResolvedKey> {
        let (row, key_type, group) = self.parts(keycode, state.group)?;
        let group_index = usize::from(group);
        let selected = state.core & u16::from(key_type.mods_mask);
        let rule = key_type
            .map
            .iter()
            .enumerate()
            .find(|(_, entry)| entry.active && u16::from(entry.mods_mask) == selected);
        let level = rule.map_or(0, |(_, entry)| usize::from(entry.level));
        if level >= usize::from(key_type.num_levels) || level >= usize::from(row.width) {
            return None;
        }
        let symbol_index = group_index
            .checked_mul(usize::from(row.width))?
            .checked_add(level)?;
        let keysym = row.syms.get(symbol_index).copied().unwrap_or(0);

        Some(ResolvedKey {
            keycode,
            group,
            level: level as u8,
            keysym,
            required_core: selected,
            rule_matched: rule.is_some(),
        })
    }
}

/// What `grab_keys` should ask the server for, computed without touching X so
/// it can be unit-tested against synthetic keymaps.
#[derive(Debug, Default)]
pub(super) struct KeyGrabPlan {
    /// `(raw XGrabKey modifier mask, config keysym, keycode)` triples,
    /// deduplicated by `(mask, keycode)`.
    pub(super) grabs: Vec<(u16, u32, u8)>,
    /// Binds whose keysym cannot be produced by the active XKB group.
    pub(super) missing: Vec<(u16, u32)>,
}

/// Borrowed view of the authoritative keyboard map plus lock columns.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct ActiveLayout<'a> {
    pub(super) keysyms: &'a [u32],
    pub(super) min: u8,
    pub(super) kpk: usize,
    pub(super) xkb: Option<&'a XkbKeyboardMap>,
    pub(super) group: u8,
    pub(super) numlock: u16,
    pub(super) scroll: u16,
}

impl ActiveLayout<'_> {
    /// The single translation path shared by planning and dispatch.
    pub(super) fn resolve_key(&self, keycode: u8, state: KeyLookupState) -> Option<ResolvedKey> {
        if let Some(xkb) = self.xkb {
            return xkb.resolve(keycode, state);
        }

        let level = dispatch_col(
            state.core & u16::from(ModMask::SHIFT) != 0,
            state.core & u16::from(ModMask::LOCK) != 0,
            self.kpk,
        );
        let keysym = input::keysym_at_col(self.keysyms, self.min, self.kpk, keycode, level);
        (keysym != 0).then_some(ResolvedKey {
            keycode,
            group: 0,
            level: level as u8,
            keysym,
            required_core: if level == 1 {
                u16::from(ModMask::SHIFT)
            } else {
                0
            },
            rule_matched: true,
        })
    }

    pub(super) fn xkb_parts(&self, keycode: u8) -> Option<(&KeySymMap, &KeyType, u8)> {
        self.xkb?.parts(keycode, self.group)
    }

    /// Resolve a configured keysym to the least-constrained XKB/core level
    /// that actually contains it. Planner and dispatch both call this before
    /// `resolve_key`; it never contains a second level-selection algorithm.
    pub(super) fn resolve_configured_key(&self, keycode: u8, keysym: u32) -> Option<ResolvedKey> {
        let wanted = normalize_ksym(keysym);
        if wanted == 0 {
            return None;
        }

        if let Some((_, key_type, group)) = self.xkb_parts(keycode) {
            let type_mask = u16::from(key_type.mods_mask);
            let mut normalized_fallback = None;
            for selected in mask_submasks(type_mask) {
                let candidate = self.resolve_key(
                    keycode,
                    KeyLookupState {
                        core: selected,
                        group,
                    },
                );
                if candidate.is_none_or(|resolved| {
                    !resolved.planner_valid() || normalize_ksym(resolved.keysym) != wanted
                }) {
                    continue;
                }
                if candidate.is_some_and(|resolved| resolved.keysym == keysym) {
                    return candidate;
                }
                normalized_fallback.get_or_insert(candidate);
            }
            return normalized_fallback.flatten();
        }

        if self.kpk == 0 {
            return None;
        }
        let level0 = input::keysym_at_col(self.keysyms, self.min, self.kpk, keycode, 0);
        let level1 = input::keysym_at_col(self.keysyms, self.min, self.kpk, keycode, 1);
        let level = if level0 == keysym {
            0
        } else if level1 == keysym {
            1
        } else if normalize_ksym(level0) == wanted {
            0
        } else if normalize_ksym(level1) == wanted {
            1
        } else {
            return None;
        };
        self.resolve_key(
            keycode,
            KeyLookupState {
                core: if level == 1 {
                    u16::from(ModMask::SHIFT)
                } else {
                    0
                },
                group: 0,
            },
        )
    }

    /// Return the exact raw grab masks that can represent this binding.
    /// Every candidate is validated through `resolve_key`; no second
    /// level-selection rule lives in the planner.
    pub(super) fn grab_masks_for_binding(
        &self,
        keycode: u8,
        bind_mask: u16,
        keysym: u32,
    ) -> Vec<u16> {
        let Some(candidate) = self.resolve_configured_key(keycode, keysym) else {
            return Vec::new();
        };
        let wanted = normalize_ksym(keysym);
        let group = candidate.group;
        let base = bind_mask | candidate.required_core;
        let mut masks = Vec::new();
        for variant in mod_variants(self.numlock, self.scroll) {
            let raw_mask = base | variant;
            let Some(resolved) = self.resolve_key(
                keycode,
                KeyLookupState {
                    core: raw_mask & 0xff,
                    group,
                },
            ) else {
                continue;
            };
            let effective_match =
                resolved.planner_valid() && normalize_ksym(resolved.keysym) == wanted;
            let ignored_locks = u16::from(ModMask::LOCK) | self.scroll;
            let explicit_extras =
                resolved.required_core & !candidate.required_core & !ignored_locks;
            let binding_only_match =
                candidate.required_core == 0 && explicit_extras & !bind_mask == 0;
            if (effective_match || binding_only_match) && !masks.contains(&raw_mask) {
                masks.push(raw_mask);
            }
        }
        masks
    }
}

pub(super) fn mask_submasks(mask: u16) -> Vec<u16> {
    let mut submasks = Vec::with_capacity(1usize << mask.count_ones().min(8));
    let mut submask = mask;
    loop {
        submasks.push(submask);
        if submask == 0 {
            break;
        }
        submask = (submask - 1) & mask;
    }
    submasks.reverse();
    submasks
}

/// Resolve configured bindings into raw passive-grab masks for the active
/// XKB group. XKB and core fallback both call `ActiveLayout::resolve_key`.
pub(super) fn plan_key_grabs(binds: &[(u16, u32)], layout: ActiveLayout<'_>) -> KeyGrabPlan {
    let mut plan = KeyGrabPlan::default();
    let mut seen = BTreeSet::new();

    for &(bind_mask, keysym) in binds {
        let mut found = false;
        let keycodes: Vec<u8> = if let Some(xkb) = layout.xkb {
            (0..xkb.keys.len())
                .filter_map(|index| xkb.first_key_sym.checked_add(index as u8))
                .collect()
        } else {
            let rows = layout.keysyms.len().checked_div(layout.kpk).unwrap_or(0);
            (0..rows)
                .filter_map(|index| row_keycode(layout.min, index))
                .collect()
        };

        for keycode in keycodes {
            for raw_mask in layout.grab_masks_for_binding(keycode, bind_mask, keysym) {
                found = true;
                if seen.insert((raw_mask, keycode)) {
                    plan.grabs.push((raw_mask, keysym, keycode));
                }
            }
        }
        if !found {
            plan.missing.push((bind_mask, keysym));
        }
    }
    plan
}

/// Core fallback level selection. XKB never calls this path; it remains only
/// for servers where the XKB extension is unavailable.
#[inline]
pub(super) fn dispatch_col(shift: bool, lock: bool, kpk: usize) -> usize {
    usize::from(shift ^ lock).min(1).min(kpk.saturating_sub(1))
}

/// Match a resolved key against the logical binding map. The exact observed
/// modifier mask wins. Otherwise the binding is the inverse of planner's rule:
/// `binding_mask | required_level_mask == observed_state`.
pub(super) fn resolve_binding(
    keymap: &BTreeMap<(u16, u32), Action>,
    layout: ActiveLayout<'_>,
    resolved: ResolvedKey,
    mods: u16,
) -> Option<((u16, u32), Action)> {
    let layout = ActiveLayout {
        group: resolved.group,
        ..layout
    };
    let keysym = normalize_ksym(resolved.keysym);
    if keysym == 0 {
        return None;
    }
    if let Some(action) = keymap.get(&(mods, keysym)) {
        crate::log::config_trace(
            "key_binding",
            format_args!(
                "keycode={} group={} level={} state={:#x} required={:#x} mods={:#x} selector=explicit resolved={:#x} action={action:?} outcome=matched",
                resolved.keycode,
                resolved.group,
                resolved.level,
                mods,
                resolved.required_core,
                mods,
                keysym,
            ),
        );
        return Some(((mods, keysym), action.clone()));
    }

    let observed = mods | resolved.required_core;
    let mut fallback: Option<(u16, Action)> = None;
    for (&(binding_mods, candidate_keysym), action) in keymap {
        if candidate_keysym != keysym || binding_mods | resolved.required_core != observed {
            continue;
        }
        if fallback
            .as_ref()
            .is_none_or(|(best, _)| binding_mods.count_ones() > best.count_ones())
        {
            fallback = Some((binding_mods, action.clone()));
        }
    }
    if let Some((binding_mods, action)) = fallback {
        crate::log::config_trace(
            "key_binding",
            format_args!(
                "keycode={} group={} level={} state={:#x} required={:#x} mods={:#x} selector=level_implicit resolved={:#x} action={action:?} outcome=matched",
                resolved.keycode,
                resolved.group,
                resolved.level,
                mods,
                resolved.required_core,
                binding_mods,
                keysym,
            ),
        );
        return Some(((binding_mods, keysym), action));
    }

    let mut configured: Option<(u16, u32, Action)> = None;
    for (&(binding_mods, candidate_keysym), action) in keymap {
        if binding_mods & !mods != 0 {
            continue;
        }
        let Some(candidate) = layout.resolve_configured_key(resolved.keycode, candidate_keysym)
        else {
            continue;
        };
        if (binding_mods | candidate.required_core) & !mods != 0 {
            continue;
        }
        if configured
            .as_ref()
            .is_none_or(|(best, _, _)| binding_mods.count_ones() > best.count_ones())
        {
            configured = Some((binding_mods, candidate_keysym, action.clone()));
        }
    }
    if let Some((binding_mods, candidate_keysym, action)) = configured {
        crate::log::config_trace(
            "key_binding",
            format_args!(
                "keycode={} group={} level={} state={:#x} required={:#x} mods={:#x} selector=configured_key resolved={:#x} action={action:?} outcome=matched",
                resolved.keycode,
                resolved.group,
                resolved.level,
                mods,
                resolved.required_core,
                binding_mods,
                candidate_keysym,
            ),
        );
        return Some(((binding_mods, candidate_keysym), action));
    }

    crate::log::config_trace(
        "key_binding",
        format_args!(
            "keycode={} group={} level={} state={:#x} required={:#x} mods={:#x} resolved={:#x} outcome=unmatched",
            resolved.keycode,
            resolved.group,
            resolved.level,
            mods,
            resolved.required_core,
            mods,
            keysym,
        ),
    );
    None
}

/// Human-readable name of a bind, for diagnostics (`Super+Shift+k`).
pub(super) fn bind_name(mask: u16, keysym: u32) -> String {
    let mods = crate::userconfig::mods_name(mask);
    let key = crate::userconfig::keysym_name(keysym);
    if mods.is_empty() {
        key
    } else {
        format!("{mods}+{key}")
    }
}

/// The distinct lock-modifier combinations a grab must cover.
///
/// `CapsLock` is always the `Lock` mask, but `NumLock` and `ScrollLock` are
/// whatever modifier columns the keymap maps them to, and `0` when the key is
/// absent. The eight bit combinations are therefore not always eight distinct
/// masks: on a keymap without those keys only `0` and `Lock` remain. Grabbing
/// the same button/key with the same mask twice is a duplicate request, so the
/// duplicates are dropped here rather than sent to the server. No allocation:
/// each value is compared against the ones before it.
pub(super) fn mod_variants(numlock: u16, scroll: u16) -> impl Iterator<Item = u16> {
    let lock = u16::from(ModMask::LOCK);
    let combinations = [
        0,
        numlock,
        lock,
        scroll,
        numlock | lock,
        numlock | scroll,
        lock | scroll,
        numlock | lock | scroll,
    ];
    combinations
        .into_iter()
        .enumerate()
        .filter_map(move |(index, value)| {
            (!combinations[..index].contains(&value)).then_some(value)
        })
}

#[inline]
pub(super) fn normalize_ksym(k: u32) -> u32 {
    if (0x41..=0x5a).contains(&k) {
        k + 0x20
    } else {
        k
    }
}

#[inline]
pub(super) fn clean_mask(state: u16, numlock: u16, scroll: u16) -> u16 {
    let lock: u16 = ModMask::LOCK.into();
    // The Scroll Lock column arrives from the modifier map; when the key is
    // unmapped this is simply 0 and behaves exactly like before.
    state
        & !(numlock | lock | scroll)
        & (u16::from(ModMask::SHIFT)
            | u16::from(ModMask::CONTROL)
            | u16::from(ModMask::M1)
            | u16::from(ModMask::M2)
            | u16::from(ModMask::M3)
            | u16::from(ModMask::M4)
            | u16::from(ModMask::M5))
}

#[cfg(test)]
mod tests {
    use super::mod_variants;

    const LOCK: u16 = 0x02;

    #[test]
    fn absent_lock_keys_collapse_to_the_two_real_masks() {
        let variants: Vec<u16> = mod_variants(0, 0).collect();
        assert_eq!(variants, vec![0, LOCK]);
    }

    #[test]
    fn one_lock_key_yields_four_distinct_masks() {
        // NumLock on Mod2: 0, Mod2, Lock, Mod2|Lock.
        let variants: Vec<u16> = mod_variants(0x10, 0).collect();
        assert_eq!(variants, vec![0, 0x10, LOCK, 0x10 | LOCK]);
    }

    #[test]
    fn distinct_lock_columns_yield_all_eight() {
        let variants: Vec<u16> = mod_variants(0x10, 0x80).collect();
        assert_eq!(variants.len(), 8);
        let unique: std::collections::BTreeSet<_> = variants.iter().copied().collect();
        assert_eq!(unique.len(), 8);
    }
}
