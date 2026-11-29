//! Business Logic
//!
//! This module contains pure business logic functions that can be unit tested:
//! - diff: Diff rows from two texts
//! - display: How an item is shown (icon and status text)
//! - errors: Error classification and formatting
//! - file: File type detection and utilities
//! - file_navigation: File navigation logic for jumping to files
//! - folder: Folder validation and business logic
//! - formatted: Formatted preview views (Markdown, JSON, CSV, TSV)
//! - formatting: Data formatting for human-readable display
//! - ignore: Pattern matching for .stignore rules
//! - layout: UI layout calculations and constraints
//! - navigation: Navigation selection calculations
//! - need_paging: Paging of the need list behind the out-of-sync filter
//! - path: Path mapping and translation utilities
//! - performance: Batching and performance optimizations
//! - platform: Terminal detection for image previews
//! - reconnect: Backoff between reconnect attempts
//! - search: Search query matching and filtering
//! - sorting: Comparison functions for sorting browse items
//! - sync_states: Sync state priority and transitions
//! - system_log: Parsing, filtering and selection for the Syncthing log viewer
//! - ui: UI state transitions and cycling

pub mod archive;
pub mod clipboard;
pub mod command;
pub mod csv;
pub mod diff;
pub mod display;
pub mod errors;
pub mod file;
pub mod file_navigation;
pub mod folder;
pub mod folder_card;
pub mod folder_groups;
pub mod folder_history;
pub mod formatted;
pub mod formatting;
pub mod gzip;
pub mod ignore;
pub mod json;
pub mod layout;
pub mod markdown;
pub mod navigation;
pub mod need_paging;
pub mod open;
pub mod path;
pub mod pending;
pub mod performance;
pub mod platform;
pub mod preview_rows;
pub mod reconnect;
pub mod search;
pub mod sorting;
pub mod sync_states;
pub mod system_log;
pub mod ui;
pub mod versioning;
pub mod versions;
