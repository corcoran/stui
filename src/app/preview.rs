//! File preview methods
//!
//! Methods for displaying file content in popups:
//! - Text file preview with ANSI art support
//! - Image preview with terminal graphics protocols
//! - Binary file text extraction

use crate::api::FileVersion;
use crate::logic::diff::DIFF_TIMEOUT;
use crate::logic::formatted::MAX_FORMATTED_BYTES;
use crate::logic::versioning::VersionsLocation;
use crate::model::{PreviewVersions, VersionDiff};
use crate::{App, BrowseItem, Folder, ImageMetadata, ImagePreviewState, log_debug, logic, model};
use anyhow::Result;
use std::collections::HashMap;
use std::sync::Arc;

impl App {
    /// Store a loaded image under `key` and, when the preview shows that file and version,
    /// replace its loading text
    pub(crate) fn apply_image_update(&mut self, key: String, state: ImagePreviewState) {
        if let Some(popup) = self.model.ui.file_info_popup.as_mut()
            && popup.image_key() == key
        {
            log_debug(&format!("Updating image state for {}", key));
            match &state {
                ImagePreviewState::Ready { .. } => {
                    popup.file_content = Ok("[Image preview - see right panel]".to_string());
                }
                ImagePreviewState::Failed { .. } => {
                    popup.file_content = Err("Image preview unavailable".to_string());
                }
                ImagePreviewState::Loading => {}
            }
            popup.rendered_rows = None;
        }
        self.image_state_map.insert(key, state);
    }

    /// Re-reads the previewed file, keeping the scroll position and raw view
    pub(crate) async fn reload_preview(&mut self) {
        let Some(popup) = self.model.ui.file_info_popup.clone() else {
            return;
        };
        self.fetch_file_info_and_content(popup.folder_id, popup.file_path, popup.browse_item)
            .await;
        if let Some(reloaded) = self.model.ui.file_info_popup.as_mut() {
            reloaded.scroll_offset = popup.scroll_offset;
            reloaded.raw_view = popup.raw_view;
        }
    }

    pub(crate) async fn fetch_file_info_and_content(
        &mut self,
        folder_id: String,
        file_path: String,
        browse_item: BrowseItem,
    ) {
        // Find the folder
        let folder = match self
            .model
            .syncthing
            .folders
            .iter()
            .find(|f| f.id == folder_id)
        {
            Some(f) => f.clone(),
            None => {
                self.model.ui.file_info_popup = Some(model::FileInfoPopupState {
                    folder_id,
                    file_path,
                    browse_item,
                    file_details: None,
                    file_content: Err("Folder not found".to_string()),
                    exists_on_disk: false,
                    is_binary: false,
                    is_image: false,
                    art: None,
                    archive: None,
                    gzip: None,
                    rendered_rows: None,
                    scroll_offset: 0,
                    raw_view: false,
                    versions: None,
                    diff: None,
                    show_diff: true,
                });
                return;
            }
        };

        let versions = self.preview_versions(&folder, &file_path);
        let has_current = versions.as_ref().is_none_or(|v| v.has_current);

        // Initialize popup state with loading message first
        self.model.ui.file_info_popup = Some(model::FileInfoPopupState {
            folder_id: folder_id.clone(),
            file_path: file_path.clone(),
            browse_item,
            file_details: None,
            file_content: Err("Loading...".to_string()),
            exists_on_disk: false,
            is_binary: false,
            is_image: Self::is_image_file(&file_path),
            art: None,
            archive: None,
            gzip: None,
            rendered_rows: None,
            scroll_offset: 0,
            raw_view: false,
            versions,
            diff: None,
            show_diff: true,
        });

        // A file that exists only as saved versions has no FileInfo
        if has_current {
            let file_details = self.client.get_file_info(&folder_id, &file_path).await.ok();
            if let Some(popup) = self.model.ui.file_info_popup.as_mut() {
                popup.file_details = file_details;
            }
        }

        self.load_preview_entry().await;
    }

    /// Reads the preview's selected entry, the current file or a saved version with its diff,
    /// into the popup and shows it from the top. Reading a version leaves `exists_on_disk`
    /// alone.
    pub(crate) async fn load_preview_entry(&mut self) {
        let Some(popup) = self.model.ui.file_info_popup.as_ref() else {
            return;
        };
        let Some(folder) = self.model.syncthing.get_folder(&popup.folder_id).cloned() else {
            return;
        };
        let file_path = popup.file_path.clone();
        let browse_item = popup.browse_item.clone();
        let key = popup.image_key();
        let versions = popup.versions.clone();
        let selected = versions
            .as_ref()
            .and_then(|v| Some((v, v.selected_version()?)));

        // Clear any old image state for this entry to prevent rendering artifacts
        self.image_state_map.remove(&key);

        let is_current = selected.is_none();
        let mut read = match selected {
            Some((versions, version)) => {
                self.read_version(&folder.id, &file_path, version, &versions.location, key)
                    .await
            }
            None => {
                let host_path = host_path(&self.path_map, &folder, &file_path);
                self.read_entry(&host_path, &file_path, key).await
            }
        };

        if is_current
            && !read.exists
            && logic::display::item_display(&logic::display::ItemInput {
                base: None,
                item: &BrowseItem {
                    name: file_path.clone(),
                    ..browse_item
                },
                prefix: None,
                syncing: self.model.syncthing.syncing_files.get(&folder.id),
                index: self.model.syncthing.need_index.get(&folder.id),
                ignored_exists: None,
                pending: self
                    .model
                    .pending
                    .get(&folder.id, &file_path)
                    .map(|c| &c.kind),
            }) == Some(logic::display::ItemDisplay::LocallyDeleted)
        {
            read.content = Err(logic::sync_states::locally_deleted_message().to_string());
        }

        let diff = match selected {
            Some((versions, version)) => Some(
                self.version_diff(&folder, &file_path, versions, version, &read)
                    .await,
            ),
            None => None,
        };

        let Some(popup) = self.model.ui.file_info_popup.as_mut() else {
            return;
        };
        let content_ok = read.content.is_ok();
        if is_current {
            popup.exists_on_disk = read.exists;
        }
        popup.file_content = read.content;
        popup.is_binary = read.is_binary;
        // The image pane has nothing to draw for a missing file and would show
        // "Loading image..." forever; the text pane shows why it is missing
        popup.is_image = Self::is_image_file(&file_path) && read.exists;
        popup.art = read.art.filter(|_| content_ok);
        popup.archive = read.archive.filter(|_| content_ok);
        popup.gzip = read.gzip.filter(|_| content_ok);
        popup.rendered_rows = None;
        popup.scroll_offset = 0;
        popup.raw_view = false;
        popup.diff = diff;
    }

    /// The diff from saved `version` of `file_path`, read as `read`, to the current file or,
    /// for a deleted file, to its newest version.
    async fn version_diff(
        &mut self,
        folder: &Folder,
        file_path: &str,
        versions: &PreviewVersions,
        version: &FileVersion,
        read: &TextRead,
    ) -> VersionDiff {
        let Some(old) = read.text() else {
            return VersionDiff::NotText;
        };
        let now = jiff::ZonedDateTime::now();
        let (other, target) = if versions.has_current {
            let host_path = host_path(&self.path_map, folder, file_path);
            let read = read_host_file(&host_path, file_path).await;
            (read, "current".to_string())
        } else {
            let newest = match versions.entries.first() {
                Some(newest) if versions.selected != Some(0) => newest,
                _ => return VersionDiff::NoTarget,
            };
            let key = format!("{file_path}~{}", newest.version_time);
            let read = self
                .read_version(&folder.id, file_path, newest, &versions.location, key)
                .await;
            (read, logic::versions::list_time(&newest.version_time, &now))
        };
        let Some(new) = other.text() else {
            return VersionDiff::NotText;
        };
        if old.len() > MAX_FORMATTED_BYTES || new.len() > MAX_FORMATTED_BYTES {
            return VersionDiff::TooLarge;
        }

        let name = file_path.rsplit('/').next().unwrap_or(file_path);
        let old_label = format!(
            "{name}  {}",
            logic::versions::list_time(&version.version_time, &now)
        );
        let new_label = format!("{name}  {target}");
        let (old, new) = (old.to_string(), new.to_string());
        let rows = tokio::task::spawn_blocking(move || {
            logic::diff::diff_rows(&old, &new, &old_label, &new_label, DIFF_TIMEOUT)
        })
        .await;
        match rows {
            Ok(rows) => VersionDiff::Rows(Arc::new(rows)),
            Err(e) => {
                log_debug(&format!("Diff of {file_path} failed: {e}"));
                VersionDiff::NotText
            }
        }
    }

    /// Reads saved `version` of `file_path` from the first of its `version_paths` that
    /// exists under the versions location. A missing file asks for the folder's versions
    /// again.
    async fn read_version(
        &mut self,
        folder_id: &str,
        file_path: &str,
        version: &FileVersion,
        location: &VersionsLocation,
        key: String,
    ) -> TextRead {
        let Some(host) = location.host.as_deref() else {
            return TextRead::failed(
                logic::versions::unmapped_versions_message(&location.container),
                false,
            );
        };
        let root = host.trim_end_matches('/');
        for rel in logic::versions::version_paths(file_path, &version.version_time) {
            let path = format!("{root}/{rel}");
            if tokio::fs::metadata(&path).await.is_ok() {
                return self.read_entry(&path, file_path, key).await;
            }
        }
        self.request_folder_versions(folder_id);
        TextRead::failed(
            logic::versions::missing_version_message().to_string(),
            false,
        )
    }

    /// Reads the file at `host_path` for the preview; `name` is its path in the folder. An
    /// image starts loading in the background, and its state arrives on `image_update_tx`
    /// under `key`.
    async fn read_entry(&self, host_path: &str, name: &str, key: String) -> TextRead {
        if !Self::is_image_file(name) {
            return read_host_file(host_path, name).await;
        }
        if tokio::fs::metadata(host_path).await.is_err() {
            return TextRead::failed("File not found on disk".to_string(), false);
        }
        let Some(picker) = self.image_picker.clone() else {
            return TextRead {
                is_binary: true,
                ..TextRead::failed("Image preview disabled".to_string(), true)
            };
        };

        let image_tx = self.image_update_tx.clone();
        let host_path_buf = std::path::PathBuf::from(host_path);
        tokio::spawn(async move {
            log_debug(&format!("Background: Loading image {}", key));
            match Self::load_image_preview(host_path_buf, picker).await {
                Ok((protocol, metadata)) => {
                    log_debug(&format!("Background: Image loaded successfully {}", key));
                    let _ = image_tx.send((
                        key,
                        ImagePreviewState::Ready {
                            protocol: Box::new(protocol),
                            metadata,
                        },
                    ));
                }
                Err(metadata) => {
                    log_debug(&format!("Background: Image load failed {}", key));
                    let _ = image_tx.send((key, ImagePreviewState::Failed { metadata }));
                }
            }
        });

        TextRead {
            content: Ok("Loading image preview...".to_string()),
            exists: true,
            is_binary: true,
            art: None,
            archive: None,
            gzip: None,
        }
    }

    /// Moves the focused level's selection to the adjacent file in display order and
    /// previews it. Returns false, changing nothing, when there is no file that way.
    pub(crate) async fn preview_adjacent_file(&mut self, forward: bool) -> bool {
        let Some(level) = self
            .model
            .navigation
            .focus_level
            .checked_sub(1)
            .and_then(|i| self.model.navigation.breadcrumb_trail.get_mut(i))
        else {
            return false;
        };
        let Some(current) = level.selected_index else {
            return false;
        };
        let Some(next) =
            logic::navigation::adjacent_file_index(level.display_items(), current, forward)
        else {
            return false;
        };

        level.selected_index = Some(next);
        let item = level.display_items()[next].clone();
        let file_path = format!("{}{}", level.prefix.as_deref().unwrap_or(""), item.name);
        let folder_id = level.folder_id.clone();
        self.fetch_file_info_and_content(folder_id, file_path, item)
            .await;
        true
    }

    fn is_image_file(path: &str) -> bool {
        logic::file::is_image_file(path)
    }

    async fn load_image_preview(
        host_path: std::path::PathBuf,
        picker: ratatui_image::picker::Picker,
    ) -> Result<(ratatui_image::protocol::StatefulProtocol, ImageMetadata), ImageMetadata> {
        let max_size_bytes = 20 * 1024 * 1024; // 20MB limit

        // Check file size
        let metadata = match tokio::fs::metadata(&host_path).await {
            Ok(m) => m,
            Err(_e) => {
                return Err(ImageMetadata {
                    dimensions: None,
                    format: None,
                    file_size: 0,
                });
            }
        };

        let file_size = metadata.len();
        if file_size > max_size_bytes {
            return Err(ImageMetadata {
                dimensions: None,
                format: Some("Too large".to_string()),
                file_size,
            });
        }

        // Load image
        let img_result = tokio::task::spawn_blocking(move || open_upright(&host_path)).await;

        let img = match img_result {
            Ok(Ok(img)) => img,
            Ok(Err(e)) => {
                return Err(ImageMetadata {
                    dimensions: None,
                    format: Some(format!("Load error: {}", e)),
                    file_size,
                });
            }
            Err(e) => {
                return Err(ImageMetadata {
                    dimensions: None,
                    format: Some(format!("Task error: {}", e)),
                    file_size,
                });
            }
        };

        // Extract metadata (original dimensions)
        let dimensions = (img.width(), img.height());
        let format = match img.color() {
            image::ColorType::L8 => "Grayscale 8-bit",
            image::ColorType::La8 => "Grayscale+Alpha 8-bit",
            image::ColorType::Rgb8 => "RGB 8-bit",
            image::ColorType::Rgba8 => "RGBA 8-bit",
            image::ColorType::L16 => "Grayscale 16-bit",
            image::ColorType::La16 => "Grayscale+Alpha 16-bit",
            image::ColorType::Rgb16 => "RGB 16-bit",
            image::ColorType::Rgba16 => "RGBA 16-bit",
            image::ColorType::Rgb32F => "RGB 32-bit float",
            image::ColorType::Rgba32F => "RGBA 32-bit float",
            _ => "Unknown",
        };

        let load_start = std::time::Instant::now();
        log_debug(&format!(
            "Loading image: {}x{} pixels",
            img.width(),
            img.height()
        ));

        // Pre-downscale large images with adaptive quality/performance balance
        let font_size = picker.font_size();

        // Estimate maximum reasonable size: ~200 cells × ~60 cells (typical large terminal)
        // Use 1.25x headroom for quality (balanced for performance)
        let max_reasonable_width = 200 * font_size.width as u32 * 5 / 4;
        let max_reasonable_height = 60 * font_size.height as u32 * 5 / 4;

        let processed_img =
            if img.width() > max_reasonable_width || img.height() > max_reasonable_height {
                let scale_factor = (img.width() as f32 / max_reasonable_width as f32)
                    .max(img.height() as f32 / max_reasonable_height as f32);

                log_debug(&format!(
                    "Pre-downscaling {}x{} by {:.2}x to fit {}x{} for better quality",
                    img.width(),
                    img.height(),
                    scale_factor,
                    max_reasonable_width,
                    max_reasonable_height
                ));

                // Adaptive filter selection based on downscale amount
                let filter = if scale_factor > 4.0 {
                    // Extreme downscale (>4x): Use Triangle for speed
                    image::imageops::FilterType::Triangle
                } else if scale_factor > 2.0 {
                    // Large downscale (2-4x): Use CatmullRom for balance
                    image::imageops::FilterType::CatmullRom
                } else {
                    // Moderate downscale (<2x): Use Lanczos3 for quality
                    image::imageops::FilterType::Lanczos3
                };

                log_debug(&format!(
                    "Using {:?} filter for {:.2}x downscale",
                    filter, scale_factor
                ));
                let resize_start = std::time::Instant::now();
                let resized = img.resize(max_reasonable_width, max_reasonable_height, filter);
                log_debug(&format!(
                    "Resize took {:.2}s",
                    resize_start.elapsed().as_secs_f32()
                ));
                resized
            } else {
                img
            };

        log_debug("Creating protocol...");
        let protocol_start = std::time::Instant::now();
        let protocol = picker.new_resize_protocol(processed_img);
        log_debug(&format!(
            "Protocol creation took {:.2}s",
            protocol_start.elapsed().as_secs_f32()
        ));
        log_debug(&format!(
            "Total image load took {:.2}s",
            load_start.elapsed().as_secs_f32()
        ));

        // Return both protocol and metadata
        let metadata = ImageMetadata {
            dimensions: Some(dimensions),
            format: Some(format.to_string()),
            file_size,
        };

        Ok((protocol, metadata))
    }

    /// Lists the file when its first bytes say it is an archive; `None` for anything else.
    async fn read_archive_listing(host_path: &str) -> Option<TextRead> {
        use tokio::io::AsyncReadExt;

        let mut head = vec![0u8; 8192];
        let mut file = tokio::fs::File::open(host_path).await.ok()?;
        let n = file.read(&mut head).await.ok()?;
        head.truncate(n);
        let kind = logic::archive::archive_kind(&head)?;

        let path = std::path::PathBuf::from(host_path);
        let listed = tokio::task::spawn_blocking(move || logic::archive::read_archive(&path, kind))
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        Some(match listed {
            Ok(listing) => TextRead {
                content: Ok(String::new()),
                exists: true,
                is_binary: false,
                art: None,
                archive: Some(listing),
                gzip: None,
            },
            Err(e) => TextRead {
                content: Err(format!("Couldn't read archive: {e}")),
                exists: true,
                is_binary: false,
                art: None,
                archive: None,
                gzip: None,
            },
        })
    }

    /// Decompresses a plain gzip and decodes the inner file under its name without `.gz`;
    /// `None` when the file is not a plain gzip.
    async fn read_gzip(host_path: &str, relative_path: &str) -> Option<TextRead> {
        use tokio::io::AsyncReadExt;

        let mut head = vec![0u8; 8192];
        let mut file = tokio::fs::File::open(host_path).await.ok()?;
        let n = file.read(&mut head).await.ok()?;
        head.truncate(n);
        if !logic::gzip::is_plain_gzip(&head) {
            return None;
        }

        let path = std::path::PathBuf::from(host_path);
        let unpacked = tokio::task::spawn_blocking(move || {
            let file = std::fs::File::open(&path).map_err(|e| e.to_string())?;
            logic::gzip::gunzip_limited(
                std::io::BufReader::new(file),
                logic::gzip::MAX_GUNZIP_BYTES,
            )
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
        Some(match unpacked {
            Ok(out) => {
                let inner_name = logic::gzip::inner_name(relative_path).to_string();
                let decoded = logic::file::decode_preview_bytes(&inner_name, &out.bytes);
                TextRead {
                    content: Ok(decoded.text),
                    exists: true,
                    is_binary: decoded.is_binary,
                    art: decoded.art,
                    archive: None,
                    gzip: Some(logic::gzip::GzipNote {
                        inner_name,
                        truncated: out.truncated,
                        incomplete: out.incomplete,
                    }),
                }
            }
            Err(e) => TextRead {
                content: Err(format!("Couldn't decompress: {e}")),
                exists: true,
                is_binary: false,
                art: None,
                archive: None,
                gzip: None,
            },
        })
    }
}

/// The host path of `relative_path` in `folder`, through `path_map`.
fn host_path(path_map: &HashMap<String, String>, folder: &Folder, relative_path: &str) -> String {
    logic::path::translate_path(&folder.path, relative_path, path_map)
}

/// Reads the file at `host_path` for the text preview. `name` is the file's path in its
/// folder: it picks the decoding and the gzip inner name, so a saved version stored under
/// a tagged name previews like the file it came from.
async fn read_host_file(host_path: &str, name: &str) -> TextRead {
    const MAX_SIZE: u64 = 20 * 1024 * 1024; // 20MB

    let metadata = match tokio::fs::metadata(host_path).await {
        Ok(m) => m,
        Err(_) => return TextRead::failed("File not found on disk".to_string(), false),
    };

    if metadata.is_dir() {
        return TextRead {
            content: Ok("[Directory]".to_string()),
            exists: true,
            is_binary: false,
            art: None,
            archive: None,
            gzip: None,
        };
    }

    if let Some(read) = App::read_archive_listing(host_path).await {
        return read;
    }
    if let Some(read) = App::read_gzip(host_path, name).await {
        return read;
    }

    if metadata.len() > MAX_SIZE {
        return TextRead::failed(
            format!(
                "File too large ({}) - max 20MB",
                crate::utils::format_bytes(metadata.len())
            ),
            true,
        );
    }

    match tokio::fs::read(host_path).await {
        Ok(bytes) => {
            let decoded = logic::file::decode_preview_bytes(name, &bytes);
            TextRead {
                content: Ok(decoded.text),
                exists: true,
                is_binary: decoded.is_binary,
                art: decoded.art,
                archive: None,
                gzip: None,
            }
        }
        Err(e) => TextRead::failed(format!("Failed to read file: {}", e), true),
    }
}

/// What reading a file for the text preview produced.
struct TextRead {
    content: Result<String, String>,
    exists: bool,
    is_binary: bool,
    art: Option<logic::file::ArtStyle>,
    archive: Option<logic::archive::ArchiveListing>,
    gzip: Option<logic::gzip::GzipNote>,
}

impl TextRead {
    /// The decoded text, unless the read is an image, binary file, archive, ANSI art or error
    fn text(&self) -> Option<&str> {
        match &self.content {
            Ok(text) if !self.is_binary && self.archive.is_none() && self.art.is_none() => {
                Some(text)
            }
            _ => None,
        }
    }

    fn failed(message: String, exists: bool) -> Self {
        TextRead {
            content: Err(message),
            exists,
            is_binary: false,
            art: None,
            archive: None,
            gzip: None,
        }
    }
}

/// Decode the image at `path`, rotated and flipped as its EXIF orientation says. Camera
/// photos often store pixels sideways and rely on that tag.
pub(crate) fn open_upright(path: &std::path::Path) -> image::ImageResult<image::DynamicImage> {
    use image::ImageDecoder;
    let mut decoder = image::ImageReader::open(path)?
        .with_guessed_format()?
        .into_decoder()?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = image::DynamicImage::from_decoder(decoder)?;
    img.apply_orientation(orientation);
    Ok(img)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 2x1 JPEG, optionally carrying an EXIF orientation tag
    fn jpeg_2x1(orientation: Option<u16>) -> Vec<u8> {
        let mut jpeg = Vec::new();
        image::RgbImage::from_pixel(2, 1, image::Rgb([200, 30, 30]))
            .write_to(
                &mut std::io::Cursor::new(&mut jpeg),
                image::ImageFormat::Jpeg,
            )
            .unwrap();
        let Some(orientation) = orientation else {
            return jpeg;
        };
        // APP1 "Exif" segment: big-endian TIFF header, one IFD entry (0x0112 Orientation, SHORT)
        let mut exif = b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01".to_vec();
        exif.extend_from_slice(&orientation.to_be_bytes());
        exif.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
        let mut out = jpeg[..2].to_vec(); // SOI
        out.extend_from_slice(&[0xFF, 0xE1]);
        out.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(&exif);
        out.extend_from_slice(&jpeg[2..]);
        out
    }

    fn write_temp(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("stui-{}-{}", std::process::id(), name));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn test_open_upright_applies_exif_rotation() {
        let path = write_temp("rotated.jpg", &jpeg_2x1(Some(6)));
        let img = open_upright(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!((img.width(), img.height()), (1, 2));
    }

    #[test]
    fn test_open_upright_leaves_untagged_image_alone() {
        let path = write_temp("plain.jpg", &jpeg_2x1(None));
        let img = open_upright(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!((img.width(), img.height()), (2, 1));
    }

    #[tokio::test]
    async fn test_archive_over_20mb_still_lists() {
        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(3);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, "a.txt", &b"abc"[..])
            .unwrap();
        let dir = std::env::temp_dir().join(format!("stui-bigtar-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("big.tar");
        std::fs::write(&path, builder.into_inner().unwrap()).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(21 * 1024 * 1024)
            .unwrap();
        let folder = Folder {
            id: "f".into(),
            label: None,
            path: dir.to_string_lossy().into_owned(),
            paused: false,
            folder_type: "sendreceive".into(),
            devices: vec![],
            group: None,
            versioning: Default::default(),
        };
        let read = read_host_file(&host_path(&HashMap::new(), &folder, "big.tar"), "big.tar").await;
        let _ = std::fs::remove_dir_all(&dir);
        assert!(read.content.is_ok(), "{:?}", read.content);
        assert_eq!(read.archive.map(|a| a.total_files), Some(1));
    }

    fn gzip_bytes(bytes: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(bytes).unwrap();
        enc.finish().unwrap()
    }

    /// Reads `name` holding `bytes` from a fresh folder.
    async fn read_one(name: &str, bytes: &[u8]) -> TextRead {
        let dir = std::env::temp_dir().join(format!(
            "stui-gz-{}-{}",
            std::process::id(),
            name.replace('.', "-")
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(name), bytes).unwrap();
        let folder = Folder {
            id: "f".into(),
            label: None,
            path: dir.to_string_lossy().into_owned(),
            paused: false,
            folder_type: "sendreceive".into(),
            devices: vec![],
            group: None,
            versioning: Default::default(),
        };
        let read = read_host_file(&host_path(&HashMap::new(), &folder, name), name).await;
        let _ = std::fs::remove_dir_all(&dir);
        read
    }

    #[tokio::test]
    async fn test_gzip_previews_the_inner_file() {
        let read = read_one("config.json.gz", &gzip_bytes(br#"{"a":1}"#)).await;
        assert_eq!(read.content, Ok(r#"{"a":1}"#.to_string()));
        assert!(!read.is_binary);
        assert!(read.archive.is_none());
        assert_eq!(
            read.gzip,
            Some(logic::gzip::GzipNote {
                inner_name: "config.json".into(),
                truncated: false,
                incomplete: false,
            })
        );
    }

    #[tokio::test]
    async fn test_gzip_inner_art_name_renders_art() {
        let read = read_one("logo.ans.gz", &gzip_bytes(b"\x1b[31mX\x1b[0m")).await;
        assert!(read.art.is_some());
    }

    #[tokio::test]
    async fn test_gzip_inner_output_stops_at_20mb() {
        let read = read_one("zeros.txt.gz", &gzip_bytes(&vec![b'a'; 21 * 1024 * 1024])).await;
        assert_eq!(read.content.map(|c| c.len()), Ok(20 * 1024 * 1024));
        assert!(read.gzip.is_some_and(|g| g.truncated));
    }

    #[tokio::test]
    async fn test_damaged_gzip_shows_error() {
        let read = read_one("bad.gz", &[0x1f, 0x8b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]).await;
        assert!(
            read.content
                .as_ref()
                .is_err_and(|e| e.starts_with("Couldn't decompress")),
            "{:?}",
            read.content
        );
    }

    #[tokio::test]
    async fn test_tar_gz_still_lists() {
        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_ustar();
        header.set_size(3);
        header.set_cksum();
        builder
            .append_data(&mut header, "a.txt", &b"abc"[..])
            .unwrap();
        let read = read_one("s.tar.gz", &gzip_bytes(&builder.into_inner().unwrap())).await;
        assert!(read.archive.is_some());
        assert!(read.gzip.is_none());
    }

    // ========================================
    // READING BY HOST PATH
    // ========================================

    #[tokio::test]
    async fn test_read_host_file_detects_by_name() {
        let path = write_temp("x.ans~20261127-143005", b"hello\n");
        let host = path.to_string_lossy().into_owned();
        let art = read_host_file(&host, "x.ans").await;
        let plain = read_host_file(&host, "x.txt").await;
        let _ = std::fs::remove_file(&path);
        assert!(art.art.is_some());
        assert!(plain.art.is_none());
    }

    #[tokio::test]
    async fn test_read_host_file_gzip_inner_name_from_name() {
        let path = write_temp("x.json~TAG", &gzip_bytes(br#"{"a":1}"#));
        let host = path.to_string_lossy().into_owned();
        let read = read_host_file(&host, "x.json.gz").await;
        let _ = std::fs::remove_file(&path);
        assert_eq!(read.gzip.map(|g| g.inner_name), Some("x.json".to_string()));
    }

    #[test]
    fn test_host_path_trims_host_prefix() {
        let map = HashMap::from([("/data".to_string(), "/home/u/sync/".to_string())]);
        let folder = Folder {
            id: "f".into(),
            label: None,
            path: "/data/f".into(),
            paused: false,
            folder_type: "sendreceive".into(),
            devices: vec![],
            group: None,
            versioning: Default::default(),
        };
        assert_eq!(host_path(&map, &folder, "a.md"), "/home/u/sync/f/a.md");
    }

    // ========================================
    // IMAGE UPDATES
    // ========================================

    const LOADING: &str = "Loading image preview...";

    /// App previewing `photo.png` with its loading text already drawn
    fn app_previewing_photo() -> App {
        let mut app = crate::test_support::create_test_app();
        app.model.ui.file_info_popup = Some(model::FileInfoPopupState {
            folder_id: "f".to_string(),
            file_path: "photo.png".to_string(),
            browse_item: crate::test_support::file_item("photo.png"),
            file_details: None,
            file_content: Ok(LOADING.to_string()),
            exists_on_disk: true,
            is_binary: true,
            is_image: true,
            art: None,
            archive: None,
            gzip: None,
            rendered_rows: Some(model::RenderedRows {
                width: 40,
                raw_view: false,
                rows: Arc::new(vec![ratatui::text::Line::from(LOADING)]),
            }),
            scroll_offset: 0,
            raw_view: false,
            versions: None,
            diff: None,
            show_diff: true,
        });
        app
    }

    fn metadata() -> ImageMetadata {
        ImageMetadata {
            dimensions: Some((2, 2)),
            format: Some("PNG".to_string()),
            file_size: 70,
        }
    }

    fn ready() -> ImagePreviewState {
        let picker = ratatui_image::picker::Picker::halfblocks();
        ImagePreviewState::Ready {
            protocol: Box::new(picker.new_resize_protocol(image::DynamicImage::new_rgb8(2, 2))),
            metadata: metadata(),
        }
    }

    fn popup(app: &App) -> &model::FileInfoPopupState {
        app.model.ui.file_info_popup.as_ref().unwrap()
    }

    #[test]
    fn test_loaded_image_replaces_loading_text_and_its_rows() {
        let mut app = app_previewing_photo();

        app.apply_image_update("photo.png".to_string(), ready());

        assert!(matches!(
            app.image_state_map.get("photo.png"),
            Some(ImagePreviewState::Ready { .. })
        ));
        let popup = popup(&app);
        assert!(matches!(&popup.file_content, Ok(text) if text != LOADING));
        assert!(
            popup.rendered_rows.is_none(),
            "rows of the loading text must not stay on screen"
        );
    }

    #[test]
    fn test_failed_image_shows_an_error_instead_of_loading_text() {
        let mut app = app_previewing_photo();

        app.apply_image_update(
            "photo.png".to_string(),
            ImagePreviewState::Failed {
                metadata: metadata(),
            },
        );

        let popup = popup(&app);
        assert!(popup.file_content.is_err());
        assert!(popup.rendered_rows.is_none());
    }

    #[test]
    fn test_image_for_another_file_is_kept_but_leaves_the_preview_alone() {
        let mut app = app_previewing_photo();

        app.apply_image_update("other.png".to_string(), ready());

        assert!(app.image_state_map.contains_key("other.png"));
        let popup = popup(&app);
        assert_eq!(popup.file_content.as_deref(), Ok(LOADING));
        assert!(popup.rendered_rows.is_some());
    }

    #[test]
    fn test_image_without_a_preview_is_kept() {
        let mut app = crate::test_support::create_test_app();

        app.apply_image_update("photo.png".to_string(), ready());

        assert!(app.image_state_map.contains_key("photo.png"));
    }
}
