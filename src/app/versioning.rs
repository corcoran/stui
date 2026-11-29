//! Folder versioning: opening the `v` menu and saving a choice

use crate::App;
use crate::api::Versioning;
use crate::logic::versioning::{self, VersioningKind};
use crate::model::types::VersioningMenuState;

impl App {
    /// Menu for the selected folder, on the row of its current kind
    pub fn versioning_menu_for_selected(&self) -> Option<VersioningMenuState> {
        let folder = self.model.selected_folder()?;
        let tilde = self
            .model
            .syncthing
            .system_status
            .as_ref()
            .and_then(|s| s.tilde.as_deref());
        let current = folder.versioning.clone();
        let location = versioning::versions_location(&current, &folder.path, tilde, &self.path_map);
        let kind = VersioningKind::from_type(&current.versioning_type);
        let rows = versioning::menu_rows(&kind);
        // An unknown type has no row; Off would save on Enter, so start on Trash can
        let selected_index = rows.iter().position(|r| *r == kind).unwrap_or(1);
        Some(VersioningMenuState {
            folder_id: folder.id.clone(),
            folder_label: folder.label.clone().unwrap_or_else(|| folder.id.clone()),
            folder_paused: folder.paused,
            current,
            location,
            rows,
            selected_index,
        })
    }

    /// Send `versioning` to Syncthing and, once it accepts, record it in the model
    pub async fn save_versioning(
        &mut self,
        folder_id: &str,
        versioning: Versioning,
    ) -> anyhow::Result<()> {
        self.client
            .set_folder_versioning(folder_id, &versioning.versioning_type, &versioning.params)
            .await?;
        self.model.set_folder_versioning(folder_id, versioning);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::App;
    use crate::model::ToastKind;
    use crate::test_http::{RecordedRequest, spawn_recording_stub};
    use crate::test_support::{create_test_app, create_test_app_at, view_folder_root};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use std::time::Duration;
    use tokio::sync::mpsc::UnboundedReceiver;

    const FOLDER: &str = r#"{"id":"notes","label":"Notes","path":"/data/notes","versioning":{"type":"simple","params":{"keep":"5","cleanoutDays":"0"},"cleanupIntervalS":3600,"fsPath":"","fsType":"basic"}}"#;

    fn folder(versioning: serde_json::Value, paused: bool) -> crate::api::Folder {
        serde_json::from_value(serde_json::json!({
            "id": "notes", "label": "Notes", "path": "/data/notes", "paused": paused,
            "type": "sendreceive", "versioning": versioning
        }))
        .unwrap()
    }

    fn simple() -> serde_json::Value {
        serde_json::json!({"type": "simple", "params": {"keep": "5", "cleanoutDays": "0"}})
    }

    fn with_folder(mut app: App, versioning: serde_json::Value, paused: bool) -> App {
        app.model.set_folders(vec![folder(versioning, paused)]);
        app.model.navigation.folders_state_selection = Some(0);
        app.model.navigation.focus_level = 0;
        app.path_map = [("/data".to_string(), "/home/u/sync".to_string())].into();
        app
    }

    async fn stubbed(
        versioning: serde_json::Value,
        paused: bool,
    ) -> (App, UnboundedReceiver<RecordedRequest>) {
        let (url, requests) = spawn_recording_stub(vec![("200 OK", FOLDER), ("200 OK", "")]).await;
        let (app, _rx) = create_test_app_at(&url);
        (with_folder(app, versioning, paused), requests)
    }

    async fn press(app: &mut App, code: KeyCode) {
        crate::handlers::handle_key(app, KeyEvent::new(code, KeyModifiers::NONE))
            .await
            .unwrap();
    }

    async fn keys(app: &mut App, codes: &[KeyCode]) {
        for code in codes {
            press(app, *code).await;
        }
    }

    fn toast(app: &App) -> (String, ToastKind) {
        let t = app.model.ui.toast.as_ref().expect("toast shown");
        (t.message.clone(), t.kind)
    }

    fn texts(app: &App) -> Vec<String> {
        let form = app.model.ui.versioning_form.as_ref().expect("form open");
        form.fields.iter().map(|f| f.text.clone()).collect()
    }

    async fn no_request(requests: &mut UnboundedReceiver<RecordedRequest>) {
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(requests.try_recv().is_err());
    }

    /// The GET then the PUT; returns the PUT body's versioning object
    fn saved_versioning(requests: &mut UnboundedReceiver<RecordedRequest>) -> serde_json::Value {
        let get = requests.try_recv().expect("GET sent");
        assert!(get.line.starts_with("GET /rest/config/folders/notes"));
        let put = requests.try_recv().expect("PUT sent");
        assert!(put.line.starts_with("PUT /rest/config/folders/notes"));
        let body: serde_json::Value = serde_json::from_str(&put.body).unwrap();
        body["versioning"].clone()
    }

    fn model_type(app: &App) -> String {
        app.model.syncthing.folders[0]
            .versioning
            .versioning_type
            .clone()
    }

    use KeyCode::{BackTab, Backspace, Char, Down, Enter, Esc, Tab, Up};

    // ========================================
    // OPENING THE MENU
    // ========================================

    #[tokio::test]
    async fn test_v_opens_menu_on_current_type() {
        let mut app = with_folder(create_test_app(), simple(), false);

        press(&mut app, Char('v')).await;

        let menu = app.model.ui.versioning_menu.as_ref().expect("menu open");
        assert_eq!(menu.selected_index, 2);
        assert_eq!(menu.folder_label, "Notes");
        assert_eq!(
            menu.location.host.as_deref(),
            Some("/home/u/sync/notes/.stversions")
        );
    }

    #[tokio::test]
    async fn test_unknown_type_does_not_preselect_off() {
        let (mut app, mut requests) =
            stubbed(serde_json::json!({"type": "weird", "params": {}}), false).await;

        press(&mut app, Char('v')).await;

        let menu = app.model.ui.versioning_menu.as_ref().expect("menu open");
        assert_eq!(menu.selected_index, 1);
        no_request(&mut requests).await;
    }

    #[tokio::test]
    async fn test_off_save_failure_keeps_menu_open() {
        let mut app = with_folder(create_test_app(), simple(), false);

        keys(&mut app, &[Char('v'), Up, Up, Enter]).await;

        assert!(app.model.ui.versioning_menu.is_some());
        let (message, kind) = toast(&app);
        assert_eq!(kind, ToastKind::Error);
        assert!(
            message.starts_with("Failed to set versioning:"),
            "{}",
            message
        );
    }

    #[tokio::test]
    async fn test_v_does_nothing_in_breadcrumbs() {
        let mut app = with_folder(create_test_app(), simple(), false);
        view_folder_root(&mut app, "notes", vec![]);

        press(&mut app, Char('v')).await;

        assert!(app.model.ui.versioning_menu.is_none());
    }

    #[tokio::test]
    async fn test_shift_v_does_nothing() {
        let mut app = with_folder(create_test_app(), simple(), false);

        press(&mut app, Char('V')).await;

        assert!(app.model.ui.versioning_menu.is_none());
    }

    #[tokio::test]
    async fn test_v_without_folders_does_nothing() {
        let mut app = create_test_app();
        app.model.set_folders(vec![]);

        press(&mut app, Char('v')).await;

        assert!(app.model.ui.versioning_menu.is_none());
    }

    // ========================================
    // MENU
    // ========================================

    #[tokio::test]
    async fn test_off_saves_at_once() {
        let (mut app, mut requests) = stubbed(simple(), false).await;

        keys(&mut app, &[Char('v'), Up, Up, Enter]).await;

        let v = saved_versioning(&mut requests);
        assert_eq!(v["type"], "");
        assert_eq!(v["params"], serde_json::json!({}));
        assert!(app.model.ui.versioning_menu.is_none());
        assert_eq!(model_type(&app), "");
        assert_eq!(
            toast(&app).0,
            "Notes: No versioning. Existing versions stay in /home/u/sync/notes/.stversions"
        );
    }

    #[tokio::test]
    async fn test_off_when_already_off_sends_nothing() {
        let (mut app, mut requests) = stubbed(serde_json::json!({"type": ""}), false).await;

        keys(&mut app, &[Char('v'), Enter]).await;

        assert!(app.model.ui.versioning_menu.is_none());
        no_request(&mut requests).await;
    }

    #[tokio::test]
    async fn test_external_row_shows_info_toast() {
        let mut app = with_folder(
            create_test_app(),
            serde_json::json!({"type": "external"}),
            false,
        );

        keys(&mut app, &[Char('v'), Enter]).await;

        assert!(app.model.ui.versioning_menu.is_none());
        assert_eq!(
            toast(&app),
            (
                "Change External versioning in the web UI".to_string(),
                ToastKind::Info
            )
        );
    }

    #[tokio::test]
    async fn test_current_type_opens_form_with_values() {
        let mut app = with_folder(create_test_app(), simple(), false);

        keys(&mut app, &[Char('v'), Enter]).await;

        let form = app.model.ui.versioning_form.as_ref().expect("form open");
        assert_eq!(form.kind, crate::logic::versioning::VersioningKind::Simple);
        assert_eq!(texts(&app), ["5", "0"]);
        assert!(app.model.ui.versioning_menu.is_none());
    }

    #[tokio::test]
    async fn test_other_type_opens_form_with_defaults() {
        let mut app = with_folder(create_test_app(), simple(), false);

        keys(&mut app, &[Char('v'), Down, Enter]).await;

        let form = app.model.ui.versioning_form.as_ref().expect("form open");
        assert_eq!(
            form.kind,
            crate::logic::versioning::VersioningKind::Staggered
        );
        assert_eq!(texts(&app), ["365"]);
    }

    // ========================================
    // FORM
    // ========================================

    #[tokio::test]
    async fn test_form_saves_and_closes() {
        let (mut app, mut requests) = stubbed(simple(), false).await;

        keys(&mut app, &[Char('v'), Enter, Backspace, Char('9'), Enter]).await;

        let v = saved_versioning(&mut requests);
        assert_eq!(
            v["params"],
            serde_json::json!({"keep": "9", "cleanoutDays": "0"})
        );
        assert!(app.model.ui.versioning_form.is_none());
        assert_eq!(toast(&app).0, "Notes: Simple, keep 9");
        assert_eq!(
            app.model.syncthing.folders[0].versioning.params["keep"],
            "9"
        );
    }

    #[tokio::test]
    async fn test_form_tab_edits_second_field() {
        let (mut app, mut requests) = stubbed(simple(), false).await;

        keys(
            &mut app,
            &[
                Char('v'),
                Enter,
                Tab,
                Backspace,
                Char('3'),
                Char('0'),
                Enter,
            ],
        )
        .await;

        let v = saved_versioning(&mut requests);
        assert_eq!(v["params"]["cleanoutDays"], "30");
        assert_eq!(v["params"]["keep"], "5");
    }

    #[tokio::test]
    async fn test_form_focus_wraps_both_ways() {
        let mut app = with_folder(create_test_app(), simple(), false);
        keys(&mut app, &[Char('v'), Enter]).await;

        press(&mut app, BackTab).await;
        assert_eq!(app.model.ui.versioning_form.as_ref().unwrap().focused, 1);
        press(&mut app, Down).await;
        assert_eq!(app.model.ui.versioning_form.as_ref().unwrap().focused, 0);
        press(&mut app, Up).await;
        assert_eq!(app.model.ui.versioning_form.as_ref().unwrap().focused, 1);
        press(&mut app, Tab).await;
        assert_eq!(app.model.ui.versioning_form.as_ref().unwrap().focused, 0);
    }

    #[tokio::test]
    async fn test_form_focus_moves_with_j_and_k_like_arrows() {
        let mut app = with_folder(create_test_app(), simple(), false);
        keys(&mut app, &[Char('v'), Enter]).await;

        press(&mut app, Char('j')).await;
        assert_eq!(app.model.ui.versioning_form.as_ref().unwrap().focused, 1);
        press(&mut app, Char('k')).await;
        assert_eq!(app.model.ui.versioning_form.as_ref().unwrap().focused, 0);
        assert_eq!(texts(&app), ["5", "0"], "j and k are not typed");
    }

    #[tokio::test]
    async fn test_form_bad_field_blocks_saving() {
        let (mut app, mut requests) = stubbed(simple(), false).await;

        keys(&mut app, &[Char('v'), Enter, Backspace, Enter]).await;

        let form = app.model.ui.versioning_form.as_ref().expect("form open");
        assert_eq!(form.invalid, Some(0));
        assert_eq!(form.focused, 0);
        no_request(&mut requests).await;
    }

    #[tokio::test]
    async fn test_form_typing_clears_invalid() {
        let mut app = with_folder(create_test_app(), simple(), false);

        keys(&mut app, &[Char('v'), Enter, Backspace, Enter, Char('7')]).await;

        assert_eq!(app.model.ui.versioning_form.as_ref().unwrap().invalid, None);
    }

    #[tokio::test]
    async fn test_form_esc_returns_to_menu() {
        let mut app = with_folder(create_test_app(), simple(), false);

        keys(&mut app, &[Char('v'), Down, Enter, Esc]).await;

        assert!(app.model.ui.versioning_form.is_none());
        let menu = app.model.ui.versioning_menu.as_ref().expect("menu open");
        assert_eq!(menu.selected_index, 3);
    }

    #[tokio::test]
    async fn test_form_letters_are_not_shortcuts() {
        let mut app = with_folder(create_test_app(), simple(), false);

        keys(
            &mut app,
            &[Char('v'), Enter, Char('q'), Char('d'), Char('r')],
        )
        .await;

        assert!(!app.model.ui.should_quit);
        assert_eq!(texts(&app), ["5", "0"]);
        assert!(app.model.ui.confirm_action.is_none());
    }

    #[tokio::test]
    async fn test_save_failure_keeps_form_open() {
        let mut app = with_folder(create_test_app(), simple(), false);

        keys(&mut app, &[Char('v'), Enter, Enter]).await;

        assert!(app.model.ui.versioning_form.is_some());
        let (message, kind) = toast(&app);
        assert!(
            message.starts_with("Failed to set versioning:"),
            "{message}"
        );
        assert_eq!(kind, ToastKind::Error);
    }

    #[tokio::test]
    async fn test_paused_folder_toast_mentions_resume() {
        let (mut app, _requests) = stubbed(simple(), true).await;

        keys(&mut app, &[Char('v'), Enter, Enter]).await;

        assert_eq!(
            toast(&app).0,
            "Notes: Simple, keep 5. Applies when the folder resumes"
        );
    }
}
