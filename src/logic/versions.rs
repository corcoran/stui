//! Saved file versions: ordering, counts and the rows of the versions filter.

use crate::SortMode;
use crate::api::{BrowseItem, FileVersion, Folder, SyncState};
use crate::logic::sorting::compare_browse_items;
use std::collections::{HashMap, HashSet};

/// Saved versions per path, each list newest first.
pub type VersionMap = HashMap<String, Vec<FileVersion>>;

/// Rows of a level under the versions filter. `deleted` names the rows that exist only as
/// saved versions.
pub struct FilteredLevel {
    pub rows: Vec<BrowseItem>,
    pub deleted: HashSet<String>,
}

/// Whether Syncthing can list the folder's saved versions: trash can, simple or staggered
/// versioning on a folder that isn't paused.
pub fn listable(folder: &Folder) -> bool {
    !folder.paused
        && matches!(
            folder.versioning.versioning_type.as_str(),
            "trashcan" | "simple" | "staggered"
        )
}

/// Orders every list newest first by `version_time`; a time that doesn't parse goes last.
pub fn newest_first(map: HashMap<String, Vec<FileVersion>>) -> VersionMap {
    map.into_iter()
        .map(|(path, mut versions)| {
            versions.sort_by_key(|v| {
                std::cmp::Reverse(
                    chrono::DateTime::parse_from_rfc3339(&v.version_time)
                        .ok()
                        .map(|t| t.timestamp_nanos_opt().unwrap_or(i64::MAX)),
                )
            });
            (path, versions)
        })
        .collect()
}

/// Whether `entries` holds a version made at the instant `version_time`. A time that doesn't
/// parse, on either side, matches nothing.
pub fn has_version_at(entries: &[FileVersion], version_time: &str) -> bool {
    let Ok(wanted) = chrono::DateTime::parse_from_rfc3339(version_time) else {
        return false;
    };
    entries
        .iter()
        .any(|v| chrono::DateTime::parse_from_rfc3339(&v.version_time).is_ok_and(|t| t == wanted))
}

pub fn count(map: &VersionMap, path: &str) -> usize {
    map.get(path).map_or(0, Vec::len)
}

/// Rows for a level under the versions filter: the listed items that have versions (a
/// directory when a version lies below it), then a row for each first path component under
/// `prefix` that no item names. A component with something after it is a directory row.
pub fn filter_level(
    items: &[BrowseItem],
    prefix: Option<&str>,
    map: &VersionMap,
    dir_prefixes: &HashSet<String>,
) -> FilteredLevel {
    let prefix = prefix.unwrap_or("");
    let mut rows: Vec<BrowseItem> = items
        .iter()
        .filter(|item| {
            if item.item_type == "FILE_INFO_TYPE_DIRECTORY" {
                dir_prefixes.contains(&format!("{prefix}{}/", item.name))
            } else {
                map.contains_key(&format!("{prefix}{}", item.name))
            }
        })
        .cloned()
        .collect();

    let listed: HashSet<&str> = items.iter().map(|i| i.name.as_str()).collect();
    // name -> newest version of a deleted file; None once a directory claims the name
    let mut missing: HashMap<&str, Option<&FileVersion>> = HashMap::new();
    for (path, versions) in map {
        let Some(rest) = path.strip_prefix(prefix) else {
            continue;
        };
        let (name, is_dir) = match rest.split_once('/') {
            Some((name, _)) => (name, true),
            None => (rest, false),
        };
        if name.is_empty() || listed.contains(name) {
            continue;
        }
        let newest = if is_dir { None } else { versions.first() };
        missing
            .entry(name)
            .and_modify(|e| {
                if is_dir {
                    *e = None;
                }
            })
            .or_insert(newest);
    }

    let mut deleted_rows: Vec<BrowseItem> = missing
        .into_iter()
        .map(|(name, newest)| match newest {
            Some(v) => BrowseItem {
                name: name.to_string(),
                item_type: "FILE_INFO_TYPE_FILE".to_string(),
                mod_time: v.mod_time.clone(),
                size: v.size,
            },
            None => BrowseItem {
                name: name.to_string(),
                item_type: "FILE_INFO_TYPE_DIRECTORY".to_string(),
                mod_time: String::new(),
                size: 0,
            },
        })
        .collect();
    deleted_rows.sort_by(|a, b| a.name.cmp(&b.name));
    let deleted: HashSet<String> = deleted_rows.iter().map(|r| r.name.clone()).collect();
    rows.extend(deleted_rows);
    FilteredLevel { rows, deleted }
}

/// Sorts like the file list, except that in `VisualIndicator` mode a deleted row follows the
/// other rows of its kind whatever `reverse` is.
pub fn sort_rows(
    rows: &mut [BrowseItem],
    deleted: &HashSet<String>,
    mode: SortMode,
    reverse: bool,
    states: &HashMap<String, SyncState>,
) {
    rows.sort_by(|a, b| {
        let same_kind = (a.item_type == "FILE_INFO_TYPE_DIRECTORY")
            == (b.item_type == "FILE_INFO_TYPE_DIRECTORY");
        if mode == SortMode::VisualIndicator && same_kind {
            let (a_deleted, b_deleted) = (deleted.contains(&a.name), deleted.contains(&b.name));
            if a_deleted != b_deleted {
                return a_deleted.cmp(&b_deleted);
            }
        }
        compare_browse_items(a, b, mode, reverse, states)
    });
}

/// `YYYYMMDD-HHMMSS` of a `versionTime` in its own offset; `None` when it doesn't parse.
pub fn tag(version_time: &str) -> Option<String> {
    let time = chrono::DateTime::parse_from_rfc3339(version_time).ok()?;
    Some(time.format("%Y%m%d-%H%M%S").to_string())
}

/// Relative paths a saved version may be stored under, in the order to try them: the name
/// Syncthing 1.x and 2.x give it (tag before the extension), the older name (tag at the
/// end), then the plain path when `version_time` has no tag.
pub fn version_paths(rel_path: &str, version_time: &str) -> Vec<String> {
    let Some(tag) = tag(version_time) else {
        return vec![rel_path.to_string()];
    };
    let (dir, file) = match rel_path.rsplit_once('/') {
        Some((dir, file)) => (format!("{dir}/"), file),
        None => (String::new(), rel_path),
    };
    let (stem, ext) = file.rfind('.').map_or((file, ""), |i| file.split_at(i));
    vec![
        format!("{dir}{stem}~{tag}{ext}"),
        format!("{rel_path}~{tag}"),
        rel_path.to_string(),
    ]
}

/// A time for a list row in this machine's local time; the raw string when it doesn't parse.
pub fn list_time(time: &str, now: chrono::DateTime<chrono::Local>) -> String {
    use chrono::Datelike;
    let Ok(time) = chrono::DateTime::parse_from_rfc3339(time) else {
        return time.to_string();
    };
    let time = time.with_timezone(&chrono::Local);
    let format = if time.year() == now.year() {
        "%b %d %H:%M"
    } else {
        "%Y-%m-%d"
    };
    time.format(format).to_string()
}

/// Preview title prefix for version `index` (0-based) of `total`.
pub fn version_title(
    index: usize,
    total: usize,
    version: &FileVersion,
    trash_can: bool,
    now: chrono::DateTime<chrono::Local>,
) -> String {
    let mut title = format!(
        "Version {} of {} · saved {} · ",
        index + 1,
        total,
        list_time(&version.version_time, now)
    );
    if !trash_can {
        title.push_str(&format!(
            "modified {} · ",
            list_time(&version.mod_time, now)
        ));
    }
    title
}

/// The folder's label, else its id
pub fn folder_label(folders: &[Folder], folder_id: &str) -> String {
    folders
        .iter()
        .find(|f| f.id == folder_id)
        .and_then(|f| f.label.clone())
        .unwrap_or_else(|| folder_id.to_string())
}

pub fn versioning_off_message(label: &str) -> String {
    format!("Versioning is off for {label}. Turn it on with v in the folder list")
}

pub fn external_message(label: &str) -> String {
    format!("{label} uses external versioning, which Syncthing can't list")
}

pub fn paused_message(label: &str) -> String {
    format!("{label} is paused, so Syncthing can't list its versions")
}

pub fn no_versions_message(label: &str) -> String {
    format!("No saved versions in {label}")
}

pub fn failed_message(cause: &str) -> String {
    format!("Failed to list versions: {cause}")
}

pub fn deleted_message(name: &str) -> String {
    format!("{name} was deleted")
}

pub fn deleted_file_message(name: &str) -> String {
    format!("{name} was deleted. Enter shows its versions")
}

pub fn versions_unmapped_message() -> &'static str {
    "Versions aren't mapped to this machine (path_map)"
}

pub fn open_version_message() -> &'static str {
    "o opens the current file. Select Current with ["
}

pub fn missing_version_message() -> &'static str {
    "This version is no longer on disk"
}

pub fn select_version_to_diff_message() -> &'static str {
    "Select a version with ] to diff it"
}

pub fn cannot_diff_message() -> &'static str {
    "This file can't be diffed"
}

pub fn no_diff_target_message() -> &'static str {
    "The newest version has nothing to compare with"
}

pub fn select_version_to_restore_message() -> &'static str {
    "Select a version with ] to restore it"
}

pub fn restore_running_message() -> &'static str {
    "A restore is already running"
}

pub fn restored_message(name: &str, saved: &str) -> String {
    format!("Restored {name} from {saved}")
}

pub fn version_gone_message() -> &'static str {
    "That version is gone. The list has been refreshed."
}

/// `trash_can_nested`: a Trash can file in a subfolder that still has a current copy
pub fn restore_failed_message(name: &str, reason: &str, trash_can_nested: bool) -> String {
    let mut message = format!("Failed to restore {name}: {reason}");
    if trash_can_nested {
        message.push_str(
            " Trash can can't restore over an existing file in a subfolder. \
             Move or delete the current file, then restore.",
        );
    }
    message
}

pub fn unmapped_versions_message(container: &str) -> String {
    format!(
        "Versions are stored in {container}, which isn't mapped to this machine. \
         Add it to path_map to preview them."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logic::need_paging::out_of_sync_dir_prefixes;

    fn folder_of(kind: &str, paused: bool) -> Folder {
        serde_json::from_value(serde_json::json!({
            "id": "f", "path": "/data/f", "paused": paused, "type": "sendreceive",
            "versioning": {"type": kind}
        }))
        .unwrap()
    }

    #[test]
    fn test_listable_by_type_and_pause() {
        for kind in ["", "external"] {
            assert!(!listable(&folder_of(kind, false)), "{kind:?}");
        }
        assert!(!listable(&folder_of("simple", true)));
        for kind in ["trashcan", "simple", "staggered"] {
            assert!(listable(&folder_of(kind, false)), "{kind}");
        }
    }

    const DIR: &str = "FILE_INFO_TYPE_DIRECTORY";
    const FILE: &str = "FILE_INFO_TYPE_FILE";

    fn ver(time: &str) -> FileVersion {
        FileVersion {
            version_time: time.to_string(),
            mod_time: "2026-01-01T00:00:00Z".to_string(),
            size: 1,
        }
    }

    fn item(name: &str, item_type: &str) -> BrowseItem {
        BrowseItem {
            name: name.to_string(),
            item_type: item_type.to_string(),
            mod_time: String::new(),
            size: 0,
        }
    }

    fn map_of(paths: &[&str]) -> VersionMap {
        paths
            .iter()
            .map(|p| (p.to_string(), vec![ver("2026-01-01T00:00:00Z")]))
            .collect()
    }

    fn run(items: &[BrowseItem], prefix: Option<&str>, map: &VersionMap) -> FilteredLevel {
        let dirs = out_of_sync_dir_prefixes(map.keys());
        filter_level(items, prefix, map, &dirs)
    }

    fn names(level: &FilteredLevel) -> Vec<&str> {
        level.rows.iter().map(|r| r.name.as_str()).collect()
    }

    // ========================================
    // ORDER AND COUNTS
    // ========================================

    #[test]
    fn test_newest_first_orders_by_version_time() {
        let mut map = HashMap::new();
        map.insert(
            "a.md".to_string(),
            vec![
                ver("2026-03-01T10:00:00+01:00"),
                ver("2026-03-01T09:30:00Z"),
                ver("2026-03-01T08:00:00+01:00"),
            ],
        );
        let ordered = newest_first(map);
        let times: Vec<&str> = ordered["a.md"]
            .iter()
            .map(|v| v.version_time.as_str())
            .collect();
        assert_eq!(
            times,
            vec![
                "2026-03-01T09:30:00Z",
                "2026-03-01T10:00:00+01:00",
                "2026-03-01T08:00:00+01:00"
            ]
        );
    }

    #[test]
    fn test_newest_first_puts_unparseable_time_last() {
        let mut map = HashMap::new();
        map.insert(
            "a.md".to_string(),
            vec![ver("garbage"), ver("2026-03-01T09:30:00Z")],
        );
        let ordered = newest_first(map);
        assert_eq!(ordered["a.md"][0].version_time, "2026-03-01T09:30:00Z");
        assert_eq!(ordered["a.md"][1].version_time, "garbage");
    }

    #[test]
    fn test_count_of_known_path() {
        let mut map = map_of(&["a.md"]);
        map.get_mut("a.md")
            .unwrap()
            .push(ver("2026-02-01T00:00:00Z"));
        assert_eq!(count(&map, "a.md"), 2);
    }

    #[test]
    fn test_count_zero_for_unknown_path() {
        assert_eq!(count(&map_of(&["a.md"]), "b.md"), 0);
    }

    // ========================================
    // FILTERED ROWS
    // ========================================

    #[test]
    fn test_filter_keeps_versioned_files_and_their_dirs() {
        let items = vec![item("docs", DIR), item("a.md", FILE), item("b.md", FILE)];
        let level = run(&items, None, &map_of(&["a.md", "docs/x.md"]));
        assert_eq!(names(&level), vec!["docs", "a.md"]);
        assert!(level.deleted.is_empty());
    }

    #[test]
    fn test_filter_in_subdirectory() {
        let items = vec![item("x.md", FILE), item("y.md", FILE)];
        let level = run(&items, Some("docs/"), &map_of(&["docs/x.md"]));
        assert_eq!(names(&level), vec!["x.md"]);
    }

    #[test]
    fn test_prefix_does_not_match_sibling() {
        let level = run(&[], Some("doc/"), &map_of(&["docs/a.md"]));
        assert!(level.rows.is_empty());
        assert!(level.deleted.is_empty());
    }

    // ========================================
    // DELETED ROWS
    // ========================================

    #[test]
    fn test_deleted_file_row() {
        let mut map = VersionMap::new();
        map.insert(
            "gone.md".to_string(),
            vec![
                FileVersion {
                    version_time: "2026-03-01T00:00:00Z".to_string(),
                    mod_time: "M".to_string(),
                    size: 7,
                },
                FileVersion {
                    version_time: "2026-02-01T00:00:00Z".to_string(),
                    mod_time: "OLD".to_string(),
                    size: 3,
                },
            ],
        );
        let level = run(&[], None, &map);
        assert_eq!(level.rows.len(), 1);
        let row = &level.rows[0];
        assert_eq!(row.name, "gone.md");
        assert_eq!(row.item_type, FILE);
        assert_eq!(row.size, 7);
        assert_eq!(row.mod_time, "M");
        assert_eq!(level.deleted, HashSet::from(["gone.md".to_string()]));
    }

    #[test]
    fn test_deleted_dir_row_named_once() {
        let level = run(&[], None, &map_of(&["old/a.md", "old/b.md"]));
        assert_eq!(level.rows.len(), 1);
        let row = &level.rows[0];
        assert_eq!(row.name, "old");
        assert_eq!(row.item_type, DIR);
        assert_eq!(row.mod_time, "");
        assert_eq!(row.size, 0);
        assert_eq!(level.deleted, HashSet::from(["old".to_string()]));
    }

    #[test]
    fn test_deleted_path_under_existing_dir_is_not_deleted() {
        let items = vec![item("docs", DIR)];
        let level = run(&items, None, &map_of(&["docs/old.md"]));
        assert_eq!(names(&level), vec!["docs"]);
        assert!(level.deleted.is_empty());
    }

    #[test]
    fn test_deleted_file_and_dir_same_name_gives_dir() {
        let level = run(&[], None, &map_of(&["x", "x/y.md"]));
        assert_eq!(level.rows.len(), 1);
        assert_eq!(level.rows[0].name, "x");
        assert_eq!(level.rows[0].item_type, DIR);
    }

    // ========================================
    // SORTING
    // ========================================

    #[test]
    fn test_sort_rows_deleted_last_in_sync_state_sort() {
        let deleted = HashSet::from(["gone.md".to_string()]);
        let states = HashMap::new();
        for reverse in [false, true] {
            let mut rows = vec![item("gone.md", FILE), item("a.md", FILE), item("d", DIR)];
            sort_rows(
                &mut rows,
                &deleted,
                SortMode::VisualIndicator,
                reverse,
                &states,
            );
            let order: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
            let files: Vec<&str> = order
                .iter()
                .copied()
                .filter(|n| n.ends_with(".md"))
                .collect();
            assert_eq!(order[0], "d");
            if !reverse {
                assert_eq!(files, vec!["a.md", "gone.md"]);
            } else {
                assert_eq!(files.last(), Some(&"gone.md"));
            }
        }
    }

    #[test]
    fn test_sort_rows_deleted_dir_after_other_dirs() {
        let deleted = HashSet::from(["a".to_string()]);
        let mut rows = vec![item("a", DIR), item("b", DIR), item("f.md", FILE)];
        sort_rows(
            &mut rows,
            &deleted,
            SortMode::VisualIndicator,
            false,
            &HashMap::new(),
        );
        let order: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(order, vec!["b", "a", "f.md"]);
    }

    #[test]
    fn test_sort_rows_by_name_mixes_deleted() {
        let deleted = HashSet::from(["a.md".to_string()]);
        let mut rows = vec![item("b.md", FILE), item("a.md", FILE)];
        sort_rows(
            &mut rows,
            &deleted,
            SortMode::Alphabetical,
            false,
            &HashMap::new(),
        );
        let order: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(order, vec!["a.md", "b.md"]);
    }

    // ========================================
    // TAGS
    // ========================================

    const T: &str = "2026-11-27T14:30:05+01:00";

    #[test]
    fn test_tag_uses_the_time_own_offset() {
        assert_eq!(tag(T).as_deref(), Some("20261127-143005"));
        assert_eq!(
            tag("2026-11-27T14:30:05Z").as_deref(),
            Some("20261127-143005")
        );
        assert_eq!(
            tag("2026-11-27T14:30:05.123456789-05:00").as_deref(),
            Some("20261127-143005")
        );
    }

    #[test]
    fn test_tag_none_when_unparsable() {
        assert_eq!(tag("yesterday"), None);
    }

    // ========================================
    // FILE NAMES
    // ========================================

    #[test]
    fn test_version_paths_order() {
        assert_eq!(
            version_paths("docs/a.tar.gz", T),
            vec![
                "docs/a.tar~20261127-143005.gz",
                "docs/a.tar.gz~20261127-143005",
                "docs/a.tar.gz"
            ]
        );
    }

    #[test]
    fn test_version_paths_tag_filename_cases() {
        assert_eq!(version_paths(".bashrc", T)[0], "~20261127-143005.bashrc");
        assert_eq!(version_paths("Makefile", T)[0], "Makefile~20261127-143005");
        assert_eq!(
            version_paths("notes v2.final.md", T)[0],
            "notes v2.final~20261127-143005.md"
        );
        assert_eq!(
            version_paths("d/résumé.pdf", T)[0],
            "d/résumé~20261127-143005.pdf"
        );
    }

    #[test]
    fn test_version_paths_untagged_only_without_tag() {
        assert_eq!(version_paths("a.md", "bad"), vec!["a.md"]);
        assert_eq!(version_paths("a.md", T).len(), 3);
    }

    // ========================================
    // TEXT
    // ========================================

    fn local(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> chrono::DateTime<chrono::Local> {
        use chrono::TimeZone;
        chrono::Local.with_ymd_and_hms(y, mo, d, h, mi, 0).unwrap()
    }

    fn now() -> chrono::DateTime<chrono::Local> {
        local(2026, 11, 28, 12, 0)
    }

    #[test]
    fn test_list_time_formats() {
        assert_eq!(
            list_time(&local(2026, 11, 26, 9, 12).to_rfc3339(), now()),
            "Nov 26 09:12"
        );
        assert_eq!(
            list_time(&local(2025, 12, 2, 9, 12).to_rfc3339(), now()),
            "2025-12-02"
        );
        assert_eq!(list_time("bad", now()), "bad");
    }

    fn version() -> FileVersion {
        FileVersion {
            version_time: local(2026, 11, 26, 9, 12).to_rfc3339(),
            mod_time: local(2026, 11, 25, 18, 3).to_rfc3339(),
            size: 10,
        }
    }

    #[test]
    fn test_version_title() {
        assert_eq!(
            version_title(0, 3, &version(), false, now()),
            "Version 1 of 3 · saved Nov 26 09:12 · modified Nov 25 18:03 · "
        );
        assert_eq!(
            version_title(0, 1, &version(), true, now()),
            "Version 1 of 1 · saved Nov 26 09:12 · "
        );
    }

    #[test]
    fn test_has_version_at_compares_instants() {
        let entries = vec![FileVersion {
            version_time: "2026-11-27T14:30:05+01:00".to_string(),
            mod_time: String::new(),
            size: 1,
        }];
        assert!(has_version_at(&entries, "2026-11-27T13:30:05Z"));
        assert!(!has_version_at(&entries, "2026-11-27T13:30:06Z"));
        assert!(!has_version_at(&entries, "bad"));
        let bad = vec![FileVersion {
            version_time: "bad".to_string(),
            mod_time: String::new(),
            size: 1,
        }];
        assert!(!has_version_at(&bad, "bad"));
    }
}
