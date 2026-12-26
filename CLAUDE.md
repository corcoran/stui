# stui - Syncthing TUI Manager

## Project Overview

Building a Rust Ratatui CLI that manages Syncthing via its REST API — listing folders, showing contents, adding .stignore rules, and deleting directories safely with Docker path-mapping support.

## claude instructions

### CRITICAL: Test-Driven Development is MANDATORY

**YOU MUST WRITE TESTS FIRST. NO EXCEPTIONS.**

Every code change requires this exact workflow:

1. **STOP and think**: "What tests do I need?"
2. **Write tests FIRST** that expose the bug or define the feature
3. **Verify tests fail** (proving they test the right thing)
4. **Implement** minimal code to pass tests
5. **Verify tests pass**
6. **Only then** commit

**Why this matters:**
- Without tests, you waste user's time and money debugging blind
- Tests document expected behavior and catch regressions
- TDD prevents over-engineering and scope creep
- Example: Commit fcf4362 (reconnection fix) - 10 tests written first, exposed exact bug, guided perfect solution

**Red flags that you're doing it wrong:**
- ❌ "Let me try this change and see if it works"
- ❌ "I'll add some debug logging to investigate"
- ❌ Making multiple attempts without tests
- ❌ Saying "I think this should work"

**What you should do instead:**
- ✅ "Let me write a test that reproduces this bug"
- ✅ "I'll write tests for these 3 scenarios first"
- ✅ "Here's a failing test - now I'll implement the fix"
- ✅ "All 10 tests pass, ready to commit"

**When to write tests:**
- Adding new features → Write feature tests first
- Fixing bugs → Write test that reproduces bug first
- Refactoring → Ensure existing tests pass, add coverage if missing
- Changing state logic → Write state transition tests first
- User reports "X doesn't work" → Write test showing X failing

**If you catch yourself coding before testing:**
1. STOP immediately
2. Delete/revert the code
3. Write tests first
4. Start over with proper TDD

This is not optional. This is not a suggestion. **This is how professional software is built.**

### Git Commit Commands

**CRITICAL: Avoid "STDIN" prefix in commit messages**

The user has `cat` aliased to `bat`, which adds "STDIN" label when reading from heredocs. **Always use `/bin/cat` instead of `cat` in git commit commands.**

**Bad pattern (adds "STDIN" prefix):**
```bash
git commit -m "$(cat <<'EOF'
commit message
EOF
)"
```

**Good pattern (no STDIN prefix):**
```bash
git commit -m "$(/bin/cat <<'EOF'
commit message
EOF
)"
```

**Why:** `cat` is aliased to `bat --style header --style snip --style changes --style header`, and bat labels stdin input as "STDIN".

**CRITICAL: Never add co-authored-by attribution**

Do not add "Co-Authored-By: Claude" or similar attribution lines to commit messages.

**Bad pattern:**
```bash
git commit -m "$(/bin/cat <<'EOF'
feat: Add new feature

🤖 Generated with [Claude Code](https://claude.com/claude-code)

Co-Authored-By: Claude <noreply@anthropic.com>
EOF
)"
```

**Good pattern:**
```bash
git commit -m "$(/bin/cat <<'EOF'
feat: Add new feature
EOF
)"
```

**Why:** Commit authorship is already tracked by Git. Additional attribution is redundant and clutters commit history.

### Syncthing API Testing with curl

**CRITICAL: Always read API credentials from user config file**

When testing Syncthing API endpoints with curl commands:

1. **Read the config file first**: `~/.config/stui/config.yaml`
2. **Extract `api_key` and `base_url` from the config**
3. **Use those values in curl commands**

**Example workflow:**
```bash
# Read config to get API key and base URL
cat ~/.config/stui/config.yaml

# Then use extracted values in curl
curl -s -H "X-API-Key: <key-from-config>" "<base_url-from-config>/rest/db/need?folder=lok75-7d42r"
```

**NEVER:**
- ❌ Use hardcoded API keys
- ❌ Guess at API credentials
- ❌ Use old/stale credentials from previous sessions

**ALWAYS:**
- ✅ Read config file first
- ✅ Use current credentials from config
- ✅ Verify base_url matches user's setup

### Preferred Tools for File Operations

**Use `ag` (The Silver Surfer) for content search:**
```bash
# Search for text pattern in code
ag "search_term"

# Search in specific file type
ag --rust "pattern"

# Search with context
ag -C 3 "pattern"

# Case-insensitive search
ag -i "pattern"
```

**CRITICAL: Always put ag options BEFORE the pattern, never after files:**
```bash
# ✅ CORRECT - options before pattern
ag -C 3 "pattern" src/

# ❌ WRONG - options after files will fail
ag "pattern" src/ -C 3
```

**Use `fd` for finding files:**
```bash
# Find files by name pattern
fd "pattern"

# Find in specific directory
fd "pattern" src/

# Find by file type
fd -e rs      # Rust files
fd -e toml    # TOML files

# Combine with other commands
fd "test" | head -10
```

**Why these tools:**
- `ag`: Faster than grep, respects .gitignore, better syntax highlighting
- `fd`: Faster than find, simpler syntax, respects .gitignore

**AVOID using:**
- ❌ `grep -r` - use `ag` instead
- ❌ `find` - use `fd` instead

### Code Formatting Requirements

**CRITICAL: All code must pass `cargo fmt` and `cargo clippy`**

These checks run on every PR and release - failures will block merging/releasing.

#### Rust Formatting with cargo fmt

**Before committing, always run:**
```bash
cargo fmt
```

This auto-formats all Rust code to match Rustfmt style. Never commit code that fails this check.

**Formatting rules (enforced by Rustfmt):**

**Imports:**
- Use alphabetical ordering: `use crate::...`, `use std::...`, `use external::...`
- Group related imports together with blank lines between groups
- Remove unused imports

Example:
```rust
// Good - alphabetical order, grouped
use crate::utils;
use anyhow::{Context, Result};
use std::collections::HashMap;
use std::path::PathBuf;

// Bad - not alphabetical
use anyhow::{Context, Result};
use crate::utils;
use std::path::PathBuf;
```

**Line length:**
- Max 100 characters per line (Rustfmt default)
- Long function arguments and match arms split across multiple lines

Example:
```rust
// Good - split long argument list
log_debug(&format!(
    "Failed to get files for {}: {}",
    folder_id, error
));

// Bad - exceeds line length
log_debug(&format!("Failed to get files for {}: {}", folder_id, error));
```

**Spacing:**
- Use consistent spacing around operators and delimiters
- Single space after keywords (`if `, `for `, `match `, etc.)
- No space between function name and opening parenthesis

Example:
```rust
// Good
if x > 0 {
    do_something();
}
let result = calculate(a, b);

// Bad
if(x>0){
    do_something();
}
let result = calculate (a, b);
```

**Type annotations:**
- Always include explicit type annotations on public functions
- Use `:` with no space before type: `foo: String`

Example:
```rust
// Good
pub fn get_path() -> PathBuf {
    let cache_dir: Option<PathBuf> = dirs::cache_dir();
    cache_dir
}

// Bad
pub fn get_path() { // missing return type
    let cache_dir = dirs::cache_dir();
}
```

#### Clippy Linting

**Before committing, run:** `cargo clippy --all-targets -- -D warnings` (failures block CI/CD)

**Key patterns:**
- Use `is_some_and`/`is_none_or` instead of `map_or` with booleans
- Use `.first()` not `.get(0)`, `contains_key()` not `.get().is_none()`
- Use pattern matching instead of unwrap after is_ok/is_err checks
- Collapse nested ifs with `&&`, use `if let` for single pattern matches
- Use `saturating_sub()` for safe subtraction
- Avoid `format!()` for static strings, use string literals or `.to_string()`
- Add `Default` impl for types with `new()`
- Box large enum variants (>3x size difference)
- Prefix unused variables with `_`
- Use `#[allow(clippy::too_many_arguments)]` for Ratatui render functions (idiomatic pattern)

#### GitHub Actions Checks

The CI pipeline runs these checks automatically:
1. **tests.yml** (on PRs and pushes):
   - `cargo test` - Run test suite
   - `cargo fmt -- --check` - Verify formatting
   - `cargo clippy --all-targets -- -D warnings` - Run linter
   - `cargo build --release` - Build project
   - `cargo test` on macOS and `cargo build` on Windows

2. **release.yml** (on version tags):
   - `cargo test --verbose` - Run all tests before building

3. **audit.yml** (when `Cargo.toml` or `Cargo.lock` changes, and weekly):
   - `cargo audit` - Fails on a known vulnerability, warns about unmaintained crates

**If checks fail:**
1. Run locally to see the issue: `cargo fmt` and `cargo clippy`
2. Fix the issues (most cargo fmt issues auto-fix)
3. Commit the fixes
4. Push again to re-run checks

### Other Instructions

- If you make a change that doesn't work, do not just keep adding more things on. If a change didn't fix things, consider that and revert it before attempting a new solution.
- Use debug logs for general development and troubleshooting
- Make logging comprehensive but concise - debug logs should be informative without overwhelming
- When adding new features or fixes, git commit once user has confirmed working and tests are written

## CRITICAL: Data Type Constants

**BrowseItem.item_type values** (from Syncthing API):
- Directory: `"FILE_INFO_TYPE_DIRECTORY"` (the ONLY directory type)
- File: Anything else (various file types, but NOT equal to `"FILE_INFO_TYPE_DIRECTORY"`)

**NEVER use**:
- ❌ `"directory"`
- ❌ `"file"`
- ❌ `"dir"`

**ALWAYS use**:
- ✅ `item.item_type == "FILE_INFO_TYPE_DIRECTORY"` for checking directories
- ✅ `item.item_type != "FILE_INFO_TYPE_DIRECTORY"` for checking files

See `src/api.rs:43` for `BrowseItem` struct definition.


## Architecture Context

- **Syncthing Environment**: Runs in Docker container
- **CLI Environment**: Runs on host machine
- **Path Translation**: Container paths differ from host paths; use configurable `path_map` to translate container paths to host paths for file operations
- **Data Source**: Syncthing REST API (not direct filesystem scanning)

## Tech Stack

- **Language**: Rust
- **TUI Framework**: Ratatui
- **Dependencies**:
  - `reqwest` (HTTP client)
  - `serde` / `serde_json` (serialization), `serde-saphyr` (config YAML, read only)
  - `crossterm` (terminal handling)
  - `tokio` (async runtime)
  - `rusqlite` (SQLite cache)
  - `ratatui-image` (terminal image rendering)
  - `image` (image processing and resizing)
  - `anyhow` (error handling)
  - `urlencoding` (URL encoding)
  - `dirs` (directory paths)
  - `glob` (pattern matching)
  - `clap` (CLI argument parsing)
  - `unicode-width` (text width calculations)
  - `codepage-437` (CP437 encoding for ANSI art)
  - `similar` (diffs)

## Core Features

### Display & Navigation

- List folders from `/rest/system/config` with real-time status icons
- Browse folder contents via `/rest/db/browse` with recursive traversal
- Multi-pane breadcrumb navigation showing directory hierarchy
- Keyboard navigation:
  - `↑` / `↓`: Navigate items
  - `Enter`: Preview file (if file) or drill into folder (if directory)
  - `←` / `Backspace`: Go back
  - `q`: Quit

### Sync State Icons

Display visual indicators for file/folder states following `<file|dir><status>` pattern:
- `📄✅` / `📁✅` Synced
- `📄⛅` / `📁⛅` Remote-only
- `📄💻` / `📁💻` Local-only
- `📄❗` / `📁❗` Out-of-sync OR Ignored (exists on disk)
- `📄👻` / `📁👻` Exists only as saved versions (deleted from disk, shown by the versions filter)
- `📄⏸` / `📁⏸` Paused
- `📄🚫` / `📁🚫` Ignored (deleted from disk)
- `📄🔄` / `📁🔄` Syncing (actively downloading/uploading)
- `📄❓` / `📁❓` Unknown

### User Actions

- `?` or `Enter` (on files): Show detailed file info popup with metadata and preview:
  - **Text files**: Scrollable preview with vim keybindings (j/k, gg/G or Home/End, Ctrl-d/u/f/b, PgUp/PgDn)
  - **Markdown files**: Rendered (headings, lists, code blocks, links, tables); `r` toggles the raw source
  - **JSON files**: Pretty-printed and colored by `logic::json`; `r` toggles the raw source
  - **CSV/TSV files**: Drawn as a table fitted to the pane by `logic::csv` and cut off at the pane edge (never wrapped) when it is still too wide with every column at 3; `r` toggles the raw source. `logic::file::RenderedView` names the formatted types and `logic::formatted::render` dispatches; JSON, CSV and TSV over `MAX_FORMATTED_BYTES` (2 MB) show raw under a notice
  - **Archives**: zip-family files, tar and tar.gz list as a summary line plus date, size and path per entry (`logic::archive`). `archive_kind` detects them from the first 8 KB, not the extension, and runs before the 20 MB size check. Entries sort by path components. Zips list from the central directory only and show the first 10,000 rows (totals cover all entries). Tarballs stop at 10,000 entries or 64 MB read (tar.gz also 8 times that unpacked) and say so. A rendered-format name (`.json`, `.csv`) never turns an archive listing into a rendered view. The listing is `FileInfoPopupState.archive`; `r` does nothing for it
  - **gzip**: a gzip that `archive_kind` doesn't call a tarball (`logic::gzip::is_plain_gzip`) is decompressed by `logic::gzip::gunzip_limited` (every member, first `MAX_GUNZIP_BYTES` = 20 MB of output, a damaged stream keeps what decoded) after the archive check and before the 20 MB size check, then decoded under its name without `.gz` (`inner_name`). `FileInfoPopupState.gzip` (`GzipNote`) holds that name and the truncated/incomplete flags; `FileInfoPopupState::view_path` returns it, so the rendered view and `r` follow the inner file. Titles read `Preview (gzip · JSON | …)`
  - **Preview borders**: the top title names the view (`Preview (JSON | ↑↓/j/k, …)`, `Diff to current (…)`) and the scroll-key groups that fit (`logic::formatting::join_fitting`); the bottom border lists the keys that apply now, whole items only (`ui::dialogs::preview_actions`): `[/]: newer/older`, `d: diff`/`d: contents`, `r: raw`/`r: rendered`/`r: formatted`, `u: restore`, `o: open`, `Shift+↑↓: next/prev file` (`J/K` in vim mode)
  - **Versions**: a `Versions (N)` list under the metadata (`Current` first, then newest to oldest). `]` selects the next older entry (down the list) and `[` the next newer (up), both wrapping at the ends (`App::step_preview_version`); the version's diff shows under the title prefix `Version i of n · saved … · modified … · `; the version is read from the folder's version store by host path (`path_map`), so an unmapped store shows a message instead
  - **Version diff**: on a selected version the right pane shows a diff to the current file (to the newest version for a deleted file), built by `logic::diff` with `similar` from both sides' decoded raw text, off the UI thread with a 1 s timeout, and kept as rows in `FileInfoPopupState` drawn like the text preview. Gutter of both line numbers, 3 lines of context, changed words highlighted. `d` toggles diff and contents (`app::versions`) and holds while stepping versions of the same file; `r` does nothing on the diff. Images, binary files, archives, ANSI art and texts over `MAX_FORMATTED_BYTES` show contents instead
  - **Restore**: `u` on a selected version opens `ConfirmAction::RestoreVersion` (`y`/`n`/`Esc`); a Receive Only folder adds a local-change warning. The request (`ApiRequest::RestoreVersion`) always refetches the folder's version list and posts only when the path still has a version at that instant, because Syncthing archives the current file before failing on an unknown time. Outcomes `Restored`, `Gone` and `Failed(reason)` come back as `VersionRestored`; Restored rescans the path, refetches versions and returns the preview to `Current`; the preview's size and modified time then come from the restored version entry, and the sync details are fetched again once the folder's rescan reply arrives (`UiModel.preview_details_refetch`; the metadata says `Loading sync details…` meanwhile, and `u: restore` leaves the bottom border while a restore runs). Failed rescans the path and refetches versions too, and leaves the preview alone. Works with an unmapped version store
  - **Stepping**: `Shift+↑/↓` (or `K`/`J` in vim mode) previews the previous/next file, skipping directories
  - **Open**: `o` opens the previewed file like `o` in the file list; the preview reloads after an editor returns
  - **ANSI art files**: Detected by extension (`.ans`/`.asc`/`.nfo`/`.diz`; an `.nfo`/`.diz` that is valid UTF-8 with a multi-byte character or starts with `<` is plain text), a character-art SAUCE record or content; CP437 or ISO-8859-1 (Amiga), drawn at the SAUCE canvas width (80 without one) and cut off at the pane edge, never wrapped; SGR colors in the CGA palette on black
  - **UTF-16 text**: BOM or BOM-less UTF-16 decodes as text
  - **Image files**: Terminal rendering (Kitty/iTerm2/Sixel/Halfblocks), non-blocking load. With `image_protocol` `auto` or `iterm2`, startup asks the terminal its name with XTVERSION (`terminal_query::ask`, in-band, so it works over SSH where `TERM_PROGRAM`/`LC_TERMINAL` are missing), and iTerm2 (`logic::platform::is_iterm2`) also for its `ReportCellSize`. ratatui-image's own query runs inside `terminal_query::keep_mode`, because it leaves raw mode on when the terminal doesn't answer. For `auto`, `logic::platform::auto_protocol` gives iTerm2 and WezTerm iTerm2's protocol and kitty Kitty's, and otherwise keeps ratatui-image's detection and `protocol_override`. With iTerm2's protocol the picker uses iTerm2's cell size in pixels (points × Retina scale, rounded down): ratatui-image measures points, so images would show at half size on a Retina screen. Under tmux, tmux answers XTVERSION, so iTerm2 keeps the measured size
  - **Binary files**: Extracted text or metadata
- `c`: **Context-aware action**:
  - **Folder view** (focus_level == 0): Change folder type (Send Only, Send & Receive, Receive Only) with selection menu
  - **Breadcrumb view** (focus_level > 0): Copy file/directory path (mapped host path) with `clipboard_command`, or through the terminal with OSC 52 when it is unset
- `e`: **Folder group** (folder view, Syncthing 2.1+): menu of existing groups, `No group` and `New group…` (one-line name input; a case-insensitive match reuses the existing spelling). Saves by rewriting the whole folder (`SyncthingClient::rewrite_folder_config`). Syncthing without groups (no `group` field in folder configs) gets a warning toast naming its version instead
- `i`: Toggle ignore state (add/remove from `.stignore`) via `PUT /rest/db/ignores`
- `I`: Ignore AND delete locally (immediate action, no confirmation)
- `o`: Open a file with `open_command` (started in the background) or with the editor inside stui's window (`editor`, else `$VISUAL`, else `$EDITOR`; with none, `o` warns). `logic::open::open_with`: over SSH or without a desktop session text files and directories go to the editor and binary files are blocked with a warning; on the desktop, text files go to the editor when `open_text_in_editor` is set. `o` in the preview opens the previewed file the same way, and `run_app` reloads the preview after an editor returns. In folder view, `o` always opens the Syncthing web UI with `open_command`
- `d`: Delete file/directory from disk (with confirmation prompt)
- `r`: **Rescan folder** - Shows confirmation dialog with options:
  - `y`: Normal rescan - Trigger Syncthing scan, wait for sequence change to invalidate cache
  - `f`: Force refresh - Immediately invalidate cache and trigger rescan (useful for stale cache bugs)
  - `n` or `Esc`: Cancel
- `R`: Restore deleted files (revert receive-only folder)
- `s`: Cycle sort mode (Sync State → A-Z → Timestamp → Size)
- `S`: Toggle reverse sort order
- `t`: Toggle info display (Off → TimestampOnly → TimestampAndSize → Off)
- `p`: Pause/resume folder (folder view only, with confirmation)
- `v` (breadcrumb view): **Versions filter** - only files with saved versions, their directories and `👻` rows for files that exist only as saved versions; counts show as ` ⏪N` after names whatever the filter. Warns for Off and External versioning and for paused folders. Mutually exclusive with search and the out-of-sync filter. On a deleted row `d`, `i`, `I`, `o` warn and `u` restores: a 👻 file's newest version at once, a 👻 folder's files after a `Restore folder` confirmation (a row already restoring toasts instead). The legend reads `u:Undelete` (deleted locally), `u:Restore version` (👻 file) or `u:Restore {n} files` (👻 folder). Syncthing saves versions only for changes from other devices and never for empty folders; `c` copies the version's path, `Enter`/`?` preview the newest version. `v` in the folder view is the versioning menu
- `u` (breadcrumb view): **Undelete** a file deleted locally in a Receive Only folder (shown 📄❌ "Deleted locally"); `u:Undelete` appears in the legend for such a file; 👻 rows in the versions filter get `u:Restore version` or `u:Restore {n} files` (see `v`)
- `u` (folder view): **Folder Update History** - Shows recent file updates for the selected folder with lazy-loading pagination
  - Loads files in batches of 100 as you scroll
  - Auto-loads when within 10 items of bottom
  - Press `Enter` on a file to jump directly to that file's location in breadcrumbs
- `v` (folder view): **Versioning** menu (Off, Trash can, Simple, Staggered; External only when the folder already uses it, and selecting it toasts to change it in the web UI). Off saves at once; the others open a form of that type's limits (Trash can: days; Simple: versions kept, days; Staggered: max age in days; 0 = never/forever). Tab/Shift+Tab or ↑/↓ move, digits and Backspace edit, Enter saves, Esc goes back. The form shows the version store's host path read-only (`path_map`; "not mapped to this machine" without an entry). Saving GETs `/rest/config/folders/<id>` and PUTs the whole folder with only `versioning` replaced; no version gate. Code in `logic::versioning`, `app::versioning`, `ui::versioning`
- `L` (folder view): **Syncthing log** (2.x only; 1.x gets a warning toast). In the popup `L` cycles All → Warnings and errors → Errors, `Enter` shows the line in full, `Esc` goes back. Other keys do nothing there, `q` included
- Vim keybindings (optional): `hjkl`, `gg`, `G`, `Ctrl-d/u`, `Ctrl-f/b`

### Search Feature

**Real-time recursive search** with wildcards (`*`), case-insensitive, shows parent dirs with matching descendants. Trigger with `Ctrl-F` or `/` (vim mode). Search persists when drilling down, context-aware clearing when backing out past origin. SQLite cache enables instant recursive queries across all subdirectories.

### Status Bar & UI Elements

**UI Layout:** System bar → Main content (folders + breadcrumb panels with smart sizing) → Hotkey legend → Status bar

**Folder List (focus_level == 0):**
- Cards built by `logic::folder_card::card_lines` for the pane's width: line 1 is state icon, name and right-aligned status (only progress, scanning variants, errors); line 2 is dimmed type glyph (⇅ ⇡ ⇣), size, file count; line 3 is what's left to sync. Wide/medium/narrow tiers drop detail as the folder pane narrows while browsing
- Folders are kept in group order in `model.syncthing.folders` (always set through `Model::set_folders`; `Model::set_folder_group` after an edit). Group headers are render-only rows from `logic::folder_groups::folder_rows`; selection stays a folder index. On Syncthing 2.1+ there is always at least an "Ungrouped" header and cards are compact; older Syncthing gets no headers and spaced cards
- Full-width highlight on the selected card while the list has focus, cyan text otherwise
- Title shows counts (total, synced, syncing, paused), shortened by width

**Status Bar (context-aware):**
- **Folder view (focus_level == 0)**: Activity feed + versioning of the selected folder + device count
  - Shows last sync activity with a short age ("SYNCED file 'example.txt' • 5m ago"; `s/m/h/d`)
  - Shows the folder's versioning ("Simple, keep 5", "No versioning")
  - Shows connected device count ("3 devices")
- **Breadcrumb view (focus_level > 0)**: Folder/file details + sort mode + filter status

**Key UI features:**
- Context-aware hotkey legend (folder view vs breadcrumb view)
- Three-state file info toggle (Off/TimestampOnly/TimestampAndSize)
- Multi-mode sorting (Sync State/A-Z/Timestamp/Size) with visual indicators
- Scrollbar indicators on breadcrumb panels when content exceeds viewport
- Confirmation dialogs for destructive operations

### Configuration

YAML config at `~/.config/stui/config.yaml` (Linux) with: API key, base URL, `path_map`, `vim_mode`, `icon_mode`, `open_command`, `clipboard_command`, `editor`, `open_text_in_editor`, image preview settings, `terminal_title`. Command settings take arguments (`logic::command::parse_command`, shell quoting, no shell). `config.yaml.example` ships in every release; the README's config block must match it (a test checks). `Config::from_yaml` is the only parser (`serde-saphyr`); a file with no settings (blank or comments only) parses as `{}`, otherwise its error says "end of input" instead of naming `api_key`

CLI flags: `--debug`, `--vim`, `--config <path>`

## Syncthing REST API Endpoints

```
/rest/system/config                           # Get folders and devices
/rest/config/folders/<id>                     # GET + PUT the whole folder for every edit (pause, type, group, versioning); never PATCH: on 1.29.6-2.1.1 it resets the folder's other settings
/rest/db/status?folder=<id>                   # Folder sync status (with sequence numbers)
/rest/db/browse?folder=<id>[&prefix=subdir/]  # Browse contents
/rest/db/file?folder=<id>&file=<path>         # Get file sync details
/rest/db/ignores?folder=<id>                  # GET/PUT .stignore rules
/rest/db/scan?folder=<id>                     # Trigger folder rescan
/rest/db/revert?folder=<id>                   # Revert receive-only folder
/rest/db/localchanged?folder=<id>             # Get local changes (receive-only)
/rest/db/need?folder=<id>                     # Get files needed from remote
/rest/folder/versions?folder=<id>             # Saved versions by path (GET); POST {path: versionTime} restores versions (a batch per undelete)
/rest/stats/folder                            # Folder statistics (matches web GUI)
/rest/events?since=<id>&timeout=60            # Event stream (long-polling)
/rest/system/log[?since=<RFC 3339>]           # Last 1000 log lines (2.x: level names; 1.x: numbers)
/rest/system/status                           # System status (device info, uptime)
/rest/system/connections                      # Connection/transfer statistics
```

## Architecture Highlights

### Code Organization

**Main modules:**
- `src/main.rs` (~1,090 lines) - App struct, main event loop (`run_app`, ~line 993)
- `src/app/` - App orchestration: file_ops, filters, ignore, navigation, main_loop (`run_app`'s per-frame work besides drawing and keys: reconnect backoff, folder refetch after a reconnect, status, system status and connection stats polls, the per-frame event cap, idle work), preview, sorting, sync_states
- `src/handlers/` - Event handlers: keyboard, api, events
- `src/services/` - Background: api (async queue), events (long-polling)
- `src/model/` - Pure state (Elm): syncthing, navigation, ui, performance, types
- `src/logic/` - Pure business logic (16 modules): file, folder, folder_card, formatting, ignore, layout, navigation, path, performance, platform, search, sorting, sync_states, ui, errors
- `src/ui/` - Rendering (13 modules): render, folder_list (card-based), breadcrumb, dialogs, icons, legend, search, status_bar (activity feed), system_bar, toast, layout
- `src/api.rs`, `src/cache.rs`, `src/config.rs`, `src/utils.rs` - Core utilities; `src/terminal_query.rs` asks the terminal questions at startup (XTVERSION, iTerm2's cell size)

**Key patterns:** App initialization loads folders, spawns services. Main event loop (`run_app`) processes API responses, keyboard, cache events. Keyboard handler has confirmation dialogs first.

**CRITICAL Architecture Rules:**
1. **UI Side Effects (toasts, dialogs) MUST be in `handlers/keyboard.rs`**
   - ❌ WRONG: Calling `show_toast()` in helper methods in `main.rs` or `src/app/`
   - ✅ CORRECT: Calling `show_toast()` in keyboard handler where user action happens
   - Helper methods in `main.rs` and `src/app/` should only do business logic (update state, call APIs)
   - All user feedback (toasts, error messages) belongs at the call site in keyboard handler

2. **Separation of Concerns:**
   - `src/api.rs`: Pure API client methods (no UI, no state mutation beyond return values)
   - `src/handlers/keyboard.rs`: Keyboard events → business logic → UI feedback (toasts, dialogs)
   - `src/main.rs` + `src/app/`: Orchestration methods (pure business logic, no UI side effects)
   - `src/model/`: Pure state (cloneable, no side effects, no I/O)
   - `src/logic/`: Pure functions (testable, no state mutation, no I/O)
   - `src/ui/`: Pure rendering (takes state, returns widgets, no mutation)

3. **Adding UI Feedback Pattern:**
   ```rust
   // ❌ WRONG - toast in helper method (main.rs or src/app/)
   fn cycle_sort_mode(&mut self) {
       self.model.ui.sort_mode = new_mode;
       self.model.ui.show_toast("Sort changed"); // WRONG!
   }

   // ✅ CORRECT - toast at call site in keyboard handler
   KeyCode::Char('s') => {
       app.cycle_sort_mode(); // Pure business logic
       app.model.ui.show_toast(format!("Sort: {}", app.model.ui.sort_mode.as_str())); // UI feedback here
   }
   ```

### Event-Driven Cache Invalidation
Long-polling `/rest/events` for real-time updates. `services::events::invalidations_for` maps LocalIndexUpdated, ItemStarted, ItemFinished, RemoteIndexUpdated, ConfigSaved and StateChanged to invalidations (file/dir/folder); other events are ignored, FolderSummary included. StateChanged refetches the folder's status only when its known state is settled (idle, error, unknown): busy folders are polled every 2 s, and `/rest/db/status` is expensive. The last event ID persists in the cache. Syncthing numbers events from 1 again after a restart, and a poll `since` an older ID returns nothing until the new run passes it, so `EventPoller` asks for the latest ID at startup and after an error or empty poll, and resumes from 0 when it is lower.

**Folder config:** `ConfigSaved` only sets `ui.folder_config_stale`. `App::refresh_folder_config` then refetches `/rest/system/config` and never uses the event payload, because events replayed after a restart carry old configs. The config stays stale while disconnected or after a failed fetch, so a later frame retries. `logic::folder::pane_change` decides whether the open pane is kept, reloaded, left or cleared.

**Activity Event Deduplication:** Activity events from ItemFinished are deduplicated by timestamp. Only events newer than existing activity are stored, preventing event replay from overwriting fresh data during event stream reconnection.

### Performance Optimizations
Async API service with priority queue, cache-first rendering, sequence-based validation, request deduplication, 300ms idle threshold, 250ms poll timeout (~1-2% CPU idle).

### Caching Strategy
SQLite at `~/.cache/stui/cache.db` with browse, sync state, folder status caches. Event ID persists. Manual clear on schema changes: `rm ~/.cache/stui/cache.db`

### Preview Rows
`render_preview_column` builds the text preview's screen rows once (`preview_rows`: parsed or formatted, then word-wrapped by `logic::preview_rows::wrap_rows` unless it is art or a table) and keeps them in `FileInfoPopupState.rendered_rows` (`RenderedRows`, keyed by inner width and `raw_view`). Each frame draws only the rows on screen, so scrolling costs the same for any file size. Anything that changes `file_content` in place must reset `rendered_rows` to `None`, or the stale rows stay on screen. `wrap_rows` ports ratatui's `WordWrapper` (`Wrap { trim: false }`), and tests compare it against ratatui cell for cell, except that a double-width character that doesn't fit starts the next row instead of overhanging the pane edge.

### ANSI Art Rendering
`logic::file::decode_preview_bytes` decodes preview bytes by `detect_encoding`, first match wins: UTF-16 BOM, BOM-less UTF-16, `.nfo`/`.diz` that is modern text (valid UTF-8 with a byte >= 0x80, or first non-whitespace byte after an optional BOM is `<`: UTF-8), art extension or character-art SAUCE record (DataType 1; art even with NUL bytes, encoding from `art_encoding`: Amiga SAUCE font → ISO-8859-1, escape codes → CP437, else `is_amiga_art`), a NUL in the first 8 KB (binary), escape codes (CP437), invalid UTF-8 that `is_amiga_art` (ISO-8859-1) or with a run of 4+ block bytes (CP437), else UTF-8. `is_amiga_art`: Amiga symbols (0xA0-0xAF, µ¶·¸½¾×Ø) outnumber both CP437 drawing bytes and accented letters, which keeps Latin-1 prose and PC art using ⌐¬² out. ISO-8859-1 control bytes other than tab/LF/CR/0x1A/ESC become spaces. Escape codes and block runs count only when the first 8 KB has no NUL. CP437 decoding maps control bytes to their DOS glyphs (☺☻♥…, 0x7F ⌂, NUL as a space) except tab, LF, CR, 0x1A (EOF before SAUCE) and ESC (`cp437_screen_char`). Art sets `DecodedText.art: Option<ArtStyle>` (`width`: SAUCE width, else `DEFAULT_ART_WIDTH` 80), copied to `FileInfoPopupState.art`; `Some` (with Ok content) selects the art box (`width + PANE_CHROME` wide), CGA base style and no wrapping, so rows wider than the pane are cut off and scrolling counts parsed rows. `parse_ansi_to_text(text, width)` uses a grid of rows `width` columns wide with cursor moves (CSI A/B/C/D and H/f; writing the last column wraps at once, as on DOS), CSI K erase in line, tab to the next 8-column stop, private/intermediate CSI (`ESC[?7h`) and other ESC sequences skipped, blink (SGR 5/6, 25 off) as blinking text (the SAUCE iCE flag is ignored: it is unreliable, and blinking is the more common intent), SGR colors (fg 30-37/90-97, bg 40-47/100-107, 39/49 default) that carry across line breaks, blank lines kept (trailing ones dropped; a line that fills the width adds no blank line after it), SAUCE stripping. Colors are exact CGA RGB (`logic::file::cga_color`), so terminal themes can't remap them. Bold brightens colors 0-7 and doesn't change the font. Text the file doesn't color has no span color: the preview pane's base style supplies `ANSI_ART_FG` (light grey) on `ANSI_ART_BG` (black), and the border keeps the terminal background. Plain text previews use the same parser without that base style, so they keep the terminal's colors.

### Syncing State
`model.syncthing.syncing_files` maps folder id to the paths Syncthing is downloading: seeded from the `progress` list of the per-folder need fetch (`GetFolderNeed`), updated by ItemStarted/ItemFinished, and cleared when the folder leaves `syncing`/`sync-preparing`. It is overlaid on `file_sync_states` only when an item is drawn or sorted (`logic::display::level_item_display`, through `item_sync_state`), so base states never hold `Syncing`.

### Derived States
`model.syncthing.need_index` holds each folder's queued/rest need entries, receive-only local changes and ignore patterns, refetched on sequence changes and syncing transitions. `logic::sync_states::derived_state` fills states the cache and FileInfo haven't supplied: listed paths and their ancestors get the listed state (a directory's aggregate beats its own Synced FileInfo), and anything else is Synced only when the folder is idle, the index is complete for the current sequence and no ignore pattern could match.

### Pending Local Changes
`model.pending` (`model::pending`) records what the user did until Syncthing confirms it. Per path, `PendingKind` is `DeletedLocally`, `Removed`, `Ignored { exists, deleting }`, `Unignored`, `Restoring`, `Undeleting` (a restore from saved versions, see Saved Versions) or `Reverting` (a folder revert's non-deleted files); `PendingFolderKind::Reverting` covers the folder itself. `deleting` is true only for `I` (ignore and delete); it blocks unignore and counts in the status bar.

`logic::pending` judges every reply: it confirms a change when Syncthing's data shows the result, and keeps it otherwise. Requests for listings, file info, folder status and local changes carry `requested_at`. Older status and listing replies are dropped (`status_applied_at`, `browse_applied_at`). A FileInfo reply is dropped when it is older than an ItemFinished event for the path (`path_events`) or than the reply that confirmed the pending change (`file_info_confirmed_at`).

Deadlines: a per-path change expires 30 s after its folder's rescan returns. A revert's `Reverting` paths and its folder change expire 2 min after the revert request returns. `Restoring` has none. `Undeleting` counts its 30 s only from the undelete reply, for paths Syncthing hasn't confirmed. Expiry drops the change silently and logs it. It refetches the file when an open level lists it, and relists the level for `Removed`. When a rescan returns, the file of each `Ignored` or `Unignored` change in that folder is refetched. `app::pending` applies these rules.

`Unignored` shows the item as loading until Syncthing confirms it is no longer ignored.

`logic::display::level_item_display` draws every item: the pending change first, then Syncthing's state. A directory shows Syncing while a `Restoring`, `Reverting` or `Undeleting` change is below it (`transfer_below`), and a 👻 row shows Syncing while an `Undeleting` change lies at or below its path (`undeleting_at_or_below`).

Cache: reads skip pending paths. Confirmed states and ItemFinished Synced are written through.

### Saved Versions
`model.syncthing.versions` holds the open folder's versions (path to list, from `/rest/folder/versions`; `{}` and `null` mean none) and is dropped on leaving the folder. It is refetched on opening the folder, on `v`, `VERSIONS_REFETCH_DELAY` (2 s) after the last successful ItemFinished, on leaving `cleaning`, when ConfigSaved changes the folder's versioning, on a missing version file, and on the first poll after a reconnect; one request in flight at a time. Deleted rows exist only in `BreadcrumbLevel.filtered_items`, named by `BreadcrumbLevel.deleted_rows`, never in `items`. Code that iterates `display_items()` must skip them for anything that needs the file on disk or in Syncthing's index (FileInfo, sync state, delete, ignore, open). Every browse reply of the folder rebuilds all levels' rows while the filter is on. A deleted path under an existing directory keeps that directory as a normal row.

Undeleting from versions is one request, `ApiRequest::UndeleteFromVersions`: it refetches the versions list, skips paths that exist again (for a folder the subtree browse `/rest/db/browse?folder=<id>&prefix=<dir>`, plus in a Receive Only folder the non-deleted local changes below it, since local additions are invalid globally; for a file a global or local FileInfo entry that isn't deleted), posts one batch to `POST /rest/folder/versions` with each path's newest time (timeout 30 s plus 50 ms per file plus 1 s per 25 MB of the posted versions), rescans the row's path and checks which files are present. The reply `ApiResponse::Undeleted` drives pending updates, a versions refetch, a status refresh and the outcome toast. Paths in flight, and the row's own path, are `PendingKind::Undeleting` (drawn as 🔄, dropped `PATH_DEADLINE` = 30 s after the reply if Syncthing hasn't confirmed them; in a Receive Only folder a restored file confirms as `LocalOnly`). When anything was restored, the row's change waits for a listing even when its files are present, and its level is listed again at once: the listing that shows the row confirms it in the same reply that rebuilds the filter, so the row never shows 👻 in between. A POST that gets no answer (`RestoreError::NoAnswer`: a send or receive error, timeouts included) ends as `UndeleteOutcome::NoAnswer`, which keeps every path pending until that deadline, because Syncthing keeps restoring after the client gives up; a non-2xx answer (`Rejected`) restored nothing and ends as `Failed`. `u` on a 👻 row is refused while `App::restore_running_at_or_below` finds an undelete or the preview's restore at or below it, and `u` in the preview while the previewed file is undeleting.

### Terminal Requests
Only `run_app` owns the terminal, so handlers push `model.ui.terminal_requests` (`TerminalRequest::Copy` for OSC 52, `RunInTerminal` for `o` in terminal mode) and `run_terminal_requests` carries them out before the next draw. `RunInTerminal` leaves the alternate screen and raw mode, waits for the program with `block_in_place` (keys are read inline in the loop, so nothing competes for input; background services keep running), then restores the screen whatever the outcome and reports through `handlers::terminal::handle_run_result`. `o` treats a file as text when `detect_encoding` decodes its first 8 KB (the preview's decision). `o` never opens a path that is not on disk, so an editor cannot create a file inside a synced folder.

### Log Viewer
`model.ui.system_log` (`SystemLogState`, `None` when closed) holds up to 1000 lines in the order Syncthing recorded them, which isn't always time order. `App::poll_system_log` runs each frame and requests `since` just before the latest `when` held (`poll_since`) every 2 s, one request at a time, while connected. `system_log_generation` grows with every opening, and replies from an older one are dropped. `logic::system_log::merge` skips lines already held, because `since` returns everything from the first newer line on, and keeps the selection on the last visible row while it is there. `selected` is an index into `lines`; `offset` counts visible rows and is clamped when drawn. Log text passes through `one_row` before it is drawn, so control characters never reach the terminal.

### Undelete
Syncthing has no per-file revert, so `u` ignores the file's exact path, rescans it (Syncthing forgets the local deletion), puts the original ignore list back and rescans again (Syncthing downloads it). Rescans block while a folder syncs, so batches run in the background, one per folder at a time (`App::undelete_jobs`); presses during a batch join the next one. The temporary patterns are recorded in the cache table `pending_undelete_ignores` before they are added and removed after, and `App::remove_leftover_undelete_patterns` clears any left over at startup. Each restored file is a `Restoring` pending change (see Pending Local Changes) until `ItemFinished`, which marks it Synced and drops its local change.

## Current State

All tests pass (`cargo test` across lib, bin and integration targets), zero warnings, clean Model/Runtime separation. Full ANSI/CP437 support.

## Development Guidelines

### Safety & Best Practices
- **Safety First**: All destructive operations require confirmation (except `I` which is intentionally immediate)
- **Path Mapping**: Always translate container paths to host paths before file operations
- **Error Handling**: Graceful degradation, show errors in status bar or toast messages
- **Non-Blocking**: Keep UI responsive during all API calls
- **Cache Coherency**: Use sequence numbers to validate cached data
- **Testing - CRITICAL REQUIREMENT**:
  - **Test-Driven Development is MANDATORY** (see top of file for detailed TDD workflow)
  - **ALWAYS write tests when:**
    1. Adding new features (especially state management)
    2. Fixing bugs or edge cases
    3. Refactoring existing code
    4. Adding new model fields or business logic
  - **Test-Driven Development Pattern:**
    1. User reports bug or requests feature
    2. **IMMEDIATELY think: "What tests do I need?"**
    3. Write tests FIRST that cover:
       - Happy path (expected behavior)
       - Edge cases (boundary conditions)
       - Error cases (what happens when things go wrong)
       - State transitions (before/after)
    4. Implement the feature/fix
    5. Run tests to verify
    6. If tests fail, fix implementation (not tests)
  - **Test Coverage Requirements:**
    - Model state changes → tests in `src/model/*/tests`
    - Business logic → tests in `src/logic/*/tests`
    - Orchestration (handlers, `src/app/`, `main.rs`) → tests in `src/` that drive a real `App` from `create_test_app_with_api_rx` (see `src/app/main_loop.rs`)
    - Integration tests → `tests/*.rs` files. They reach only the library (`model`, `logic`, `cache`, `api`), not `App` or the handlers, so a test there that "simulates" a handler tests a copy of its logic
    - Aim for 100% coverage of new code paths
  - **Real-World Success Story - Commit fcf4362:**
    - Problem: Folders not populating after reconnection (cost $20 debugging blind)
    - TDD Approach: Wrote 10 tests first exposing exact bug
    - Test `test_state_already_connected_before_system_status` revealed root cause
    - Solution: Simple 1-line fix guided by tests
    - Result: All tests pass, bug fixed perfectly on first try
    - **Lesson: TDD saves time and money**
  - **When Claude forgets to write tests:**
    - User should immediately call it out
    - Claude should apologize and write tests before proceeding
    - This is a critical discipline for production code quality
  - **Existing test guidelines:**
    - Test with real Syncthing Docker instances with large datasets
    - Pure business logic in `src/logic/` should have comprehensive test coverage
    - Model state transitions should have tests in corresponding test modules
    - Run `cargo test` before committing to ensure all tests pass
    - Aim for zero compiler warnings (`cargo build` should be clean)
  - **Test Organization Standards:**
    - **Keep tests inline** using `#[cfg(test)] mod tests` at the bottom of each module
    - **Use section headers** for visual organization when files have >10 tests:
      ```rust
      // ========================================
      // SECTION NAME
      // ========================================
      ```
    - **Group tests logically** by feature/function being tested
    - **When to reorganize:**
      - File has >20 tests and they're randomly ordered → Major reorganization
      - File has >10 tests but well-ordered → Add section headers only
      - File has <10 tests → No changes needed
    - **Examples of well-organized test modules:**
      - `src/logic/file.rs` - 35 tests in 5 sections (Image Detection, Binary Detection, ANSI Code Detection, ANSI Parsing, Binary Text Extraction)
      - `src/logic/ignore.rs` - 13 tests in 4 sections (Pattern Matching, Find Matching, Validation Valid/Invalid/Edge Cases)
      - `src/model/ui.rs` - 16 tests in 4 sections (UI Model Creation, Search Mode, Search Query Operations, Search Origin Level)
      - `src/logic/navigation.rs` - 14 tests in 4 sections (Next Selection, Prev Selection, Edge Cases, Find Item By Name)
    - **Benefits:** Tests can be collapsed by section in IDEs, clear grouping makes finding related tests easy, maintains locality with implementation code
- **Debug Mode**: Use `--debug` flag for verbose logging to `/tmp/stui-debug.log`

### Visual Verification (headless kitty)

Claude can drive stui and look at it: `demo/` runs a throwaway two-node Syncthing with seeded states and a headless sway + kitty session, and screenshots can be viewed with the Read tool. Unit tests share the code's assumptions, so this catches what they miss.

- **For any change to rendering, icons, sync states, navigation, or popups**, after the unit tests pass, capture before/after screenshots (old binary vs new) and compare them for the intended change and for regressions
- **For any change to event handling, status polling or reconnecting**, also run it against the demo with a debug log and drive Syncthing (restart a node, make an edit): see "Behavior checks" in `demo/README.md`. Debug builds need no asking
- Ask before `cargo build --release`
- Never touch the user's real `syncthing` container or `~/.config/stui`; the demo only uses compose project `stui-demo`
- Don't write ad-hoc shots to `docs/assets/`; those are the README assets, regenerated with `demo/record.sh`

How-to, helpers, seeded data, and gotchas: `demo/README.md`.

### Adding New Features - Common Patterns

**Adding a new API endpoint:**
1. Add method to `SyncthingClient` in `src/api.rs` (follow existing patterns)
2. Add request type to `ApiRequest` enum in `src/services/api.rs` if using async service
3. Add response type to `ApiResponse` enum in `src/services/api.rs`
4. Add handler in `src/handlers/api.rs` to process response

**Adding a new keybinding:**
1. Add state to `Model` (usually `model.ui` for dialogs/popups)
2. Add keybinding handler in `src/handlers/keyboard.rs`
   - Confirmation dialogs go at top of match statement (processed first)
   - Regular keys go in main match block with conditional guards (e.g., `focus_level == 0`)
3. Add dialog rendering in `src/ui/dialogs.rs` (if confirmation needed)
4. Add rendering call in `src/ui/render.rs`
5. Update hotkey legend in `src/ui/legend.rs` with context guards

**Example 1: Pause/Resume Feature (confirmation dialog pattern)**
- API: `src/api.rs` - `set_folder_paused()`, a GET + PUT of `/rest/config/folders/{id}` through `rewrite_folder_config`
- State: `model.ui.confirm_pause_resume: Option<(folder_id, label, is_paused)>`
- Keybinding: `KeyCode::Char('p') if focus_level == 0` opens confirmation
- Confirmation: Handles 'y' (execute), 'n'/Esc (cancel)
- Execution: Call API, reload folders via `client.get_folders()`, update `model.syncthing.folders`
- Dialog: `render_pause_resume_confirmation()` with color-coded borders
- Legend: Shows "p:Pause/Resume" only in folder view
- Visual: Pause icon (⏸ emoji /  nerdfont) via `FolderState::Paused`

**Example 2: Change Folder Type (selection menu pattern)**
- API: `src/api.rs` - `set_folder_type()`, a GET + PUT of `/rest/config/folders/{id}` that sets `type` to `sendonly`, `sendreceive` or `receiveonly`
- Data: `Folder` struct has `folder_type: String` field (serde renamed from "type")
- State: `model.ui.folder_type_selection: Option<FolderTypeSelectionState>` with `folder_id`, `folder_label`, `current_type`, `selected_index`
- Keybinding: `KeyCode::Char('c') if focus_level == 0` opens selection menu (context-aware - 'c' copies path in breadcrumbs)
- Selection Menu:
  - Uses `List` widget with ↑↓ navigation, Enter to select, Esc to cancel
  - Current type highlighted in cyan/italic
  - Handler near top of keyboard.rs (check for `folder_type_selection` match)
- Execution: Call API, reload folders, update `model.syncthing.folders`, show toast
- Dialog: `render_folder_type_selection()` shows 3 options with user-friendly names
- Legend: Shows "c:Change Type" only in folder view
- Status Bar: Displays folder type (Send Only, Send & Receive, Receive Only) before state field

**State management patterns:**
- **Model fields**: All application state lives in `Model` struct (pure, cloneable)
- **Runtime fields**: Services, channels, caches in `App` struct (not cloneable)
- **State updates**: Mutate `app.model.*` directly, reload from API when needed
- **Toast messages**: `app.model.ui.show_toast()` for user feedback
- **Modal dialogs**: Set `model.ui.confirm_*` field, handled at top of keyboard handler

**UI rendering patterns:**
- **Icon rendering**: Use `IconRenderer` with `FolderState` or `SyncState` enums
- **Scrollbars**: Automatically rendered by breadcrumb panels using Ratatui's `Scrollbar` widget
- **Context-aware display**: Check `focus_level` to show/hide keys in legend
- **Color coding**: Use `Color::Cyan` (focused), `Color::Blue` (parent), `Color::Gray` (inactive)
- **Text wrapping**:
  - Legend uses `.wrap(ratatui::widgets::Wrap { trim: false })` for text wrapping
  - Fixed height of 3 lines (`Constraint::Length(3)`) - wraps content within available space
  - System bar and status bar also use `Constraint::Length(3)` (fixed height)
  - Note: On very narrow terminals, some hotkeys may be clipped if content exceeds 3 lines
