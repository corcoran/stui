//! Folder versioning: kinds, menu rows and summaries

use crate::api::Versioning;
use crate::logic::path::map_to_host;
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Clone, PartialEq)]
pub enum VersioningKind {
    Off,
    TrashCan,
    Simple,
    Staggered,
    External,
    Unknown(String),
}

impl VersioningKind {
    pub fn from_type(t: &str) -> Self {
        match t {
            "" => Self::Off,
            "trashcan" => Self::TrashCan,
            "simple" => Self::Simple,
            "staggered" => Self::Staggered,
            "external" => Self::External,
            other => Self::Unknown(other.to_string()),
        }
    }

    pub fn type_str(&self) -> &str {
        match self {
            Self::Off => "",
            Self::TrashCan => "trashcan",
            Self::Simple => "simple",
            Self::Staggered => "staggered",
            Self::External => "external",
            Self::Unknown(raw) => raw,
        }
    }

    pub fn label(&self) -> &str {
        match self {
            Self::Off => "Off",
            Self::TrashCan => "Trash can",
            Self::Simple => "Simple",
            Self::Staggered => "Staggered",
            Self::External => "External",
            Self::Unknown(raw) => raw,
        }
    }
}

/// Kinds the type menu offers. External is listed only while it is the current kind,
/// so it can be kept but not newly chosen.
pub fn menu_rows(current: &VersioningKind) -> Vec<VersioningKind> {
    let mut rows = vec![
        VersioningKind::Off,
        VersioningKind::TrashCan,
        VersioningKind::Simple,
        VersioningKind::Staggered,
    ];
    if *current == VersioningKind::External {
        rows.push(VersioningKind::External);
    }
    rows
}

/// A param that is missing or not a number takes Syncthing's default.
fn param(v: &Versioning, key: &str, default: u64) -> u64 {
    v.params
        .get(key)
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}

fn days(n: u64) -> String {
    format!("{} day{}", n, if n == 1 { "" } else { "s" })
}

pub fn summary(v: &Versioning) -> String {
    let kind = VersioningKind::from_type(&v.versioning_type);
    let cleanout = param(v, "cleanoutDays", 0);
    match &kind {
        VersioningKind::Off => "No versioning".to_string(),
        VersioningKind::TrashCan if cleanout > 0 => {
            format!("{}, {}", kind.label(), days(cleanout))
        }
        VersioningKind::Simple => {
            let mut text = format!("{}, keep {}", kind.label(), param(v, "keep", 5));
            if cleanout > 0 {
                text.push_str(&format!(", {}", days(cleanout)));
            }
            text
        }
        VersioningKind::Staggered => {
            let max_age = param(v, "maxAge", 31_536_000);
            let age = match max_age {
                0 => "forever".to_string(),
                s if s < 86_400 => "<1 day".to_string(),
                s => days(s / 86_400),
            };
            format!("{}, {}", kind.label(), age)
        }
        _ => kind.label().to_string(),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct VersionsLocation {
    pub container: String,
    pub host: Option<String>,
}

impl VersionsLocation {
    pub fn display(&self) -> &str {
        self.host.as_deref().unwrap_or(&self.container)
    }
}

/// Syncthing's rule for where versions go; `tilde` is Syncthing's home directory.
pub fn versions_location(
    v: &Versioning,
    folder_path: &str,
    tilde: Option<&str>,
    path_map: &HashMap<String, String>,
) -> VersionsLocation {
    let folder = folder_path.trim_end_matches('/');
    let fs_path = v.fs_path.as_str();
    let container = if fs_path.is_empty() {
        format!("{}/.stversions", folder)
    } else if fs_path == "~" || fs_path.starts_with("~/") {
        match tilde {
            Some(home) => format!("{}{}", home.trim_end_matches('/'), &fs_path[1..]),
            None => fs_path.to_string(),
        }
    } else if fs_path.starts_with('/') {
        fs_path.to_string()
    } else {
        format!("{}/{}", folder, fs_path)
    };
    let host = if path_map.is_empty() && container.starts_with('/') {
        Some(container.clone())
    } else {
        map_to_host(&container, path_map)
    };
    VersionsLocation { container, host }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FormField {
    pub key: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
    pub text: String,
    pub initial: String,
}

const SECONDS_PER_DAY: u64 = 86_400;

/// `(key, label, hint, default)` per field; Staggered's `maxAge` is shown in days.
fn field_specs(
    kind: &VersioningKind,
) -> &'static [(&'static str, &'static str, &'static str, u64)] {
    match kind {
        VersioningKind::TrashCan => &[("cleanoutDays", "Delete after (days)", "0=never", 0)],
        VersioningKind::Simple => &[
            ("keep", "Keep versions", "", 5),
            ("cleanoutDays", "Delete after (days)", "0=never", 0),
        ],
        VersioningKind::Staggered => &[("maxAge", "Max age (days)", "0=forever", 365)],
        _ => &[],
    }
}

/// Fields show the current values only when `current` is already of this kind.
pub fn form_fields(kind: &VersioningKind, current: &Versioning) -> Vec<FormField> {
    let same_kind = VersioningKind::from_type(&current.versioning_type) == *kind;
    field_specs(kind)
        .iter()
        .map(|&(key, label, hint, default)| {
            let stored = current
                .params
                .get(key)
                .and_then(|s| s.parse::<u64>().ok())
                .filter(|_| same_kind);
            let text = match (stored, key) {
                (Some(seconds), "maxAge") => (seconds / SECONDS_PER_DAY).to_string(),
                (Some(n), _) => n.to_string(),
                (None, _) => default.to_string(),
            };
            FormField {
                key,
                label,
                hint,
                initial: text.clone(),
                text,
            }
        })
        .collect()
}

/// `Err` holds the index of the first field that doesn't hold a valid number.
pub fn build_params(
    kind: &VersioningKind,
    fields: &[FormField],
    current: &Versioning,
) -> Result<BTreeMap<String, String>, usize> {
    let keeps_stored = *kind == VersioningKind::Staggered
        && VersioningKind::from_type(&current.versioning_type) == VersioningKind::Staggered;
    let mut params = BTreeMap::new();
    for (i, field) in fields.iter().enumerate() {
        let n: u64 = field.text.trim().parse().map_err(|_| i)?;
        let value = match field.key {
            "keep" if n < 1 => return Err(i),
            "maxAge" => {
                let stored = current
                    .params
                    .get("maxAge")
                    .filter(|s| s.parse::<u64>().is_ok());
                match stored {
                    Some(seconds) if keeps_stored && field.text == field.initial => seconds.clone(),
                    _ => n.checked_mul(SECONDS_PER_DAY).ok_or(i)?.to_string(),
                }
            }
            _ => n.to_string(),
        };
        params.insert(field.key.to_string(), value);
    }
    Ok(params)
}

/// Returns `folder` with only `type` and `params` of its `versioning` replaced. Every other key of
/// the old `versioning` stays (`cleanupIntervalS`, `fsPath` and `fsType` get defaults when
/// missing), so the PUT that carries the result doesn't reset them.
pub fn with_versioning(
    mut folder: serde_json::Value,
    versioning_type: &str,
    params: &BTreeMap<String, String>,
) -> anyhow::Result<serde_json::Value> {
    let object = folder
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("folder config is not a JSON object"))?;
    let mut versioning = match object.get("versioning") {
        Some(serde_json::Value::Object(old)) => old.clone(),
        _ => serde_json::Map::new(),
    };
    versioning.insert("type".to_string(), serde_json::json!(versioning_type));
    versioning.insert("params".to_string(), serde_json::json!(params));
    for (key, default) in [
        ("cleanupIntervalS", serde_json::json!(3600)),
        ("fsPath", serde_json::json!("")),
        ("fsType", serde_json::json!("basic")),
    ] {
        if versioning.get(key).is_none_or(|v| v.is_null()) {
            versioning.insert(key.to_string(), default);
        }
    }
    object.insert(
        "versioning".to_string(),
        serde_json::Value::Object(versioning),
    );
    Ok(folder)
}

pub fn saved_toast(
    label: &str,
    saved: &Versioning,
    location: &VersionsLocation,
    paused: bool,
) -> String {
    let mut text = format!("{}: {}", label, summary(saved));
    if VersioningKind::from_type(&saved.versioning_type) == VersioningKind::Off {
        text.push_str(&format!(
            ". Existing versions stay in {}",
            location.display()
        ));
    }
    if paused {
        text.push_str(". Applies when the folder resumes");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(t: &str, params: &[(&str, &str)]) -> Versioning {
        Versioning {
            versioning_type: t.to_string(),
            params: params
                .iter()
                .map(|(k, val)| (k.to_string(), val.to_string()))
                .collect(),
            fs_path: String::new(),
        }
    }

    // ========================================
    // KINDS
    // ========================================

    #[test]
    fn test_kind_from_type() {
        use VersioningKind::*;
        for (t, kind) in [
            ("", Off),
            ("trashcan", TrashCan),
            ("simple", Simple),
            ("staggered", Staggered),
            ("external", External),
            ("weird", Unknown("weird".into())),
        ] {
            assert_eq!(VersioningKind::from_type(t), kind);
            assert_eq!(kind.type_str(), t);
        }
    }

    #[test]
    fn test_kind_labels() {
        use VersioningKind::*;
        assert_eq!(Off.label(), "Off");
        assert_eq!(TrashCan.label(), "Trash can");
        assert_eq!(Simple.label(), "Simple");
        assert_eq!(Staggered.label(), "Staggered");
        assert_eq!(External.label(), "External");
        assert_eq!(Unknown("weird".into()).label(), "weird");
    }

    #[test]
    fn test_menu_rows_add_external_only_when_current() {
        use VersioningKind::*;
        assert_eq!(menu_rows(&Simple), [Off, TrashCan, Simple, Staggered]);
        assert_eq!(
            menu_rows(&External),
            [Off, TrashCan, Simple, Staggered, External]
        );
        assert_eq!(
            menu_rows(&Unknown("x".into())),
            [Off, TrashCan, Simple, Staggered]
        );
    }

    // ========================================
    // SUMMARY
    // ========================================

    #[test]
    fn test_summary() {
        for (versioning, text) in [
            (v("", &[]), "No versioning"),
            (v("trashcan", &[]), "Trash can"),
            (
                v("trashcan", &[("cleanoutDays", "30")]),
                "Trash can, 30 days",
            ),
            (v("trashcan", &[("cleanoutDays", "1")]), "Trash can, 1 day"),
            (v("simple", &[]), "Simple, keep 5"),
            (v("simple", &[("keep", "x")]), "Simple, keep 5"),
            (
                v("simple", &[("keep", "3"), ("cleanoutDays", "30")]),
                "Simple, keep 3, 30 days",
            ),
            (v("staggered", &[]), "Staggered, 365 days"),
            (v("staggered", &[("maxAge", "0")]), "Staggered, forever"),
            (v("staggered", &[("maxAge", "3600")]), "Staggered, <1 day"),
            (v("staggered", &[("maxAge", "90000")]), "Staggered, 1 day"),
            (v("external", &[("command", "x")]), "External"),
            (v("weird", &[]), "weird"),
        ] {
            assert_eq!(summary(&versioning), text, "{:?}", versioning);
        }
    }

    // ========================================
    // VERSIONS LOCATION
    // ========================================

    fn with_path(p: &str) -> Versioning {
        Versioning {
            fs_path: p.to_string(),
            ..v("simple", &[])
        }
    }

    fn loc(fs_path: &str, folder: &str, tilde: Option<&str>) -> VersionsLocation {
        let map = HashMap::from([("/data".to_string(), "/home/u/sync".to_string())]);
        versions_location(&with_path(fs_path), folder, tilde, &map)
    }

    fn location(container: &str, host: Option<&str>) -> VersionsLocation {
        VersionsLocation {
            container: container.to_string(),
            host: host.map(str::to_string),
        }
    }

    #[test]
    fn test_location_without_path_map_is_local() {
        let l = versions_location(&with_path(""), "/home/u/Sync", None, &HashMap::new());
        assert_eq!(
            l,
            location("/home/u/Sync/.stversions", Some("/home/u/Sync/.stversions"))
        );
    }

    #[test]
    fn test_location_unmatched_with_path_map_is_not_mapped() {
        assert_eq!(loc("", "/other/notes", None).host, None);
    }

    #[test]
    fn test_location_tilde_unknown_without_path_map() {
        let l = versions_location(&with_path("~/v"), "/home/u/Sync", None, &HashMap::new());
        assert_eq!(l.host, None);
    }

    #[test]
    fn test_location_default_is_stversions() {
        assert_eq!(
            loc("", "/data/notes", None),
            location(
                "/data/notes/.stversions",
                Some("/home/u/sync/notes/.stversions")
            )
        );
    }

    #[test]
    fn test_location_ignores_trailing_slash() {
        assert_eq!(
            loc("", "/data/notes/", None),
            location(
                "/data/notes/.stversions",
                Some("/home/u/sync/notes/.stversions")
            )
        );
    }

    #[test]
    fn test_location_tilde() {
        assert_eq!(
            loc("~/versions", "/data/notes", Some("/config")),
            location("/config/versions", None)
        );
    }

    #[test]
    fn test_location_bare_tilde() {
        assert_eq!(
            loc("~", "/data/notes", Some("/config")),
            location("/config", None)
        );
    }

    #[test]
    fn test_location_tilde_unknown() {
        assert_eq!(
            loc("~/versions", "/data/notes", None),
            location("~/versions", None)
        );
    }

    #[test]
    fn test_location_relative() {
        assert_eq!(
            loc("vers", "/data/notes", None),
            location("/data/notes/vers", Some("/home/u/sync/notes/vers"))
        );
    }

    #[test]
    fn test_location_absolute() {
        assert_eq!(
            loc("/data/old", "/data/notes", None),
            location("/data/old", Some("/home/u/sync/old"))
        );
    }

    #[test]
    fn test_location_display() {
        assert_eq!(
            loc("vers", "/data/notes", None).display(),
            "/home/u/sync/notes/vers"
        );
        assert_eq!(
            loc("~/versions", "/data/notes", Some("/config")).display(),
            "/config/versions"
        );
    }

    // ========================================
    // FORM
    // ========================================

    fn texts(fields: &[FormField]) -> Vec<&str> {
        fields.iter().map(|f| f.text.as_str()).collect()
    }

    fn set_texts(fields: &mut [FormField], values: &[&str]) {
        for (f, t) in fields.iter_mut().zip(values) {
            f.text = t.to_string();
        }
    }

    fn params_of(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn test_form_fields_keep_current_values_for_same_kind() {
        let f = form_fields(
            &VersioningKind::Simple,
            &v("simple", &[("keep", "9"), ("cleanoutDays", "30")]),
        );
        assert_eq!(texts(&f), ["9", "30"]);
        assert_eq!(f[0].label, "Keep versions");
        assert_eq!(f[1].hint, "0=never");
    }

    #[test]
    fn test_form_fields_use_defaults_when_switching_kind() {
        assert_eq!(
            texts(&form_fields(
                &VersioningKind::Simple,
                &v("trashcan", &[("cleanoutDays", "30")])
            )),
            ["5", "0"]
        );
        assert_eq!(
            texts(&form_fields(&VersioningKind::Staggered, &v("", &[]))),
            ["365"]
        );
        assert_eq!(
            texts(&form_fields(&VersioningKind::TrashCan, &v("", &[]))),
            ["0"]
        );
    }

    #[test]
    fn test_form_fields_unparsable_value_shows_default() {
        assert_eq!(
            texts(&form_fields(
                &VersioningKind::Simple,
                &v("simple", &[("keep", "five")])
            )),
            ["5", "0"]
        );
    }

    #[test]
    fn test_form_fields_staggered_shows_days() {
        assert_eq!(
            texts(&form_fields(
                &VersioningKind::Staggered,
                &v("staggered", &[("maxAge", "2592000")])
            )),
            ["30"]
        );
    }

    #[test]
    fn test_form_fields_none_for_kinds_without_params() {
        for kind in [
            VersioningKind::Off,
            VersioningKind::External,
            VersioningKind::Unknown("x".into()),
        ] {
            assert!(form_fields(&kind, &v("", &[])).is_empty());
        }
    }

    #[test]
    fn test_build_params_simple_and_trash_can() {
        let current = v("", &[]);
        let mut f = form_fields(&VersioningKind::Simple, &current);
        set_texts(&mut f, &["9", "30"]);
        assert_eq!(
            build_params(&VersioningKind::Simple, &f, &current),
            Ok(params_of(&[("keep", "9"), ("cleanoutDays", "30")]))
        );
        let mut f = form_fields(&VersioningKind::TrashCan, &current);
        set_texts(&mut f, &["7"]);
        assert_eq!(
            build_params(&VersioningKind::TrashCan, &f, &current),
            Ok(params_of(&[("cleanoutDays", "7")]))
        );
    }

    #[test]
    fn test_build_params_marks_first_bad_field() {
        let current = v("", &[]);
        let check = |values: &[&str]| {
            let mut f = form_fields(&VersioningKind::Simple, &current);
            set_texts(&mut f, values);
            build_params(&VersioningKind::Simple, &f, &current)
        };
        assert_eq!(check(&["", "x"]), Err(0));
        assert_eq!(check(&["5", "x"]), Err(1));
        assert_eq!(check(&["0", "0"]), Err(0));
        assert_eq!(check(&["5", "-1"]), Err(1));
    }

    #[test]
    fn test_build_params_staggered_converts_days() {
        let current = v("", &[]);
        let mut f = form_fields(&VersioningKind::Staggered, &current);
        set_texts(&mut f, &["30"]);
        assert_eq!(
            build_params(&VersioningKind::Staggered, &f, &current),
            Ok(params_of(&[("maxAge", "2592000")]))
        );
        set_texts(&mut f, &["0"]);
        assert_eq!(
            build_params(&VersioningKind::Staggered, &f, &current),
            Ok(params_of(&[("maxAge", "0")]))
        );
    }

    #[test]
    fn test_build_params_staggered_untouched_keeps_stored_seconds() {
        let current = v("staggered", &[("maxAge", "100000")]);
        let mut f = form_fields(&VersioningKind::Staggered, &current);
        assert_eq!(texts(&f), ["1"]);
        assert_eq!(
            build_params(&VersioningKind::Staggered, &f, &current).unwrap()["maxAge"],
            "100000"
        );
        f[0].text = "2".into();
        assert_eq!(
            build_params(&VersioningKind::Staggered, &f, &current).unwrap()["maxAge"],
            "172800"
        );
    }

    #[test]
    fn test_build_params_overflow_is_invalid() {
        let current = v("", &[]);
        let mut f = form_fields(&VersioningKind::Staggered, &current);
        set_texts(&mut f, &["99999999999999999999"]);
        assert_eq!(
            build_params(&VersioningKind::Staggered, &f, &current),
            Err(0)
        );
        set_texts(&mut f, &["300000000000000"]);
        assert_eq!(
            build_params(&VersioningKind::Staggered, &f, &current),
            Err(0)
        );
    }

    #[test]
    fn test_saved_toast() {
        let l = location(
            "/data/notes/.stversions",
            Some("/home/u/sync/notes/.stversions"),
        );
        let simple = v("simple", &[("keep", "5"), ("cleanoutDays", "0")]);
        assert_eq!(
            saved_toast("Notes", &simple, &l, false),
            "Notes: Simple, keep 5"
        );
        assert_eq!(
            saved_toast("Notes", &v("", &[]), &l, false),
            "Notes: No versioning. Existing versions stay in /home/u/sync/notes/.stversions"
        );
        assert_eq!(
            saved_toast("Notes", &simple, &l, true),
            "Notes: Simple, keep 5. Applies when the folder resumes"
        );
        let no_host = location("/data/notes/.stversions", None);
        assert_eq!(
            saved_toast("Notes", &v("", &[]), &no_host, false),
            "Notes: No versioning. Existing versions stay in /data/notes/.stversions"
        );
    }

    // ========================================
    // FOLDER JSON
    // ========================================

    #[test]
    fn test_with_versioning_replaces_type_and_params_and_keeps_the_rest() {
        let folder = serde_json::json!({"id": "notes", "xattrFilter": {"entries": []},
            "versioning": {"type": "simple", "params": {"keep": "5", "cleanoutDays": "3"},
                           "cleanupIntervalS": 7200, "fsPath": "/vers", "fsType": "basic"}});
        let params = BTreeMap::from([("maxAge".to_string(), "86400".to_string())]);
        let out = with_versioning(folder, "staggered", &params).unwrap();
        assert_eq!(
            out["versioning"],
            serde_json::json!({"type": "staggered", "params": {"maxAge": "86400"},
                "cleanupIntervalS": 7200, "fsPath": "/vers", "fsType": "basic"})
        );
        assert_eq!(out["xattrFilter"], serde_json::json!({"entries": []}));
        assert_eq!(out["id"], "notes");
    }

    #[test]
    fn test_with_versioning_fills_missing_fields() {
        let out = with_versioning(serde_json::json!({"id": "a"}), "", &BTreeMap::new()).unwrap();
        assert_eq!(
            out["versioning"],
            serde_json::json!({"type": "", "params": {},
                "cleanupIntervalS": 3600, "fsPath": "", "fsType": "basic"})
        );
    }

    #[test]
    fn test_with_versioning_keeps_unknown_versioning_keys() {
        let folder = serde_json::json!({"id": "a", "versioning": {
            "type": "simple", "params": {"keep": "5", "cleanoutDays": "0"},
            "cleanupIntervalS": 60, "fsPath": "/v", "fsType": "basic", "futureKey": 1}});
        let params = BTreeMap::from([("maxAge".to_string(), "86400".to_string())]);
        let out = with_versioning(folder, "staggered", &params).unwrap();
        assert_eq!(out["versioning"]["futureKey"], 1);
        assert_eq!(
            out["versioning"]["params"],
            serde_json::json!({"maxAge": "86400"})
        );
        assert_eq!(out["versioning"]["type"], "staggered");
        assert_eq!(out["versioning"]["cleanupIntervalS"], 60);
    }

    #[test]
    fn test_with_versioning_rejects_non_object() {
        assert!(with_versioning(serde_json::json!([1]), "simple", &BTreeMap::new()).is_err());
    }
}
