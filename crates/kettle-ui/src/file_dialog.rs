//! Native OS file chooser for choosing a background image or animated GIF/APNG/WebP.
//!
//! Backends reuse the platform crates already in `kettle-ui`'s dependency graph:
//! - macOS: non-blocking `NSOpenPanel` sheet via `objc2-app-kit` + `UTType`.
//! - Linux: XDG Desktop Portal `org.freedesktop.portal.FileChooser.OpenFile` over
//!   `crate::dbus_bound` + `zbus`, with X11 (`x11:<hex>`) and Wayland
//!   (`wayland:<handle>` via `zxdg_exporter_v2`) parent handles. When no portal is
//!   available, returns [`FilePickerResult::Unavailable`] so Settings falls back to
//!   the inline path editor.
//! - Windows: `IFileOpenDialog` on a dedicated STA COM thread via `windows`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use winit::event_loop::EventLoopProxy;
use winit::window::Window;

use crate::app::UserEvent;

/// Supported background image and animation filename extensions.
pub(crate) const IMAGE_EXTENSIONS: &[&str] = &["png", "apng", "jpg", "jpeg", "webp", "gif", "bmp"];

/// Request parameters for opening the native OS file picker.
#[derive(Debug, Clone)]
pub(crate) struct FilePickerRequest {
    pub(crate) title: String,
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub(crate) filter_images_label: String,
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub(crate) filter_all_label: String,
    pub(crate) initial_dir: Option<PathBuf>,
}

/// Outcome returned asynchronously from the OS file picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilePickerResult {
    Selected(PathBuf),
    Cancelled,
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    Unavailable,
}

/// Reason a chosen or dropped background path was refused at the trust boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PickValidationError {
    InvalidPath,
    TooLong,
    NotRegularFile,
}

/// Live handle for an in-flight OS file dialog owned by one window.
pub(crate) struct ActiveFilePicker {
    pub(crate) generation: u64,
    #[cfg(target_os = "linux")]
    cancel: Option<async_channel::Sender<()>>,
    #[cfg(target_os = "linux")]
    pub(crate) wayland_export_id: Option<u64>,
}

impl ActiveFilePicker {
    /// Cancel any waiting portal request when the window closes or resets.
    pub(crate) fn cancel(&mut self) {
        #[cfg(target_os = "linux")]
        if let Some(cancel) = self.cancel.take() {
            let _ = cancel.try_send(());
        }
    }
}

impl Drop for ActiveFilePicker {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn home_dir() -> Option<PathBuf> {
    for key in ["HOME", "USERPROFILE", "APPDATA"] {
        if let Ok(val) = std::env::var(key)
            && !val.is_empty()
        {
            return Some(PathBuf::from(val));
        }
    }
    None
}

/// Expand leading `~/` or `~\` against `home`.
pub(crate) fn expand_home_path(raw: &str, home: Option<&Path>) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        return Some(home?.join(rest.trim_start_matches(['/', '\\'])));
    }
    Some(PathBuf::from(trimmed))
}

/// Suggest a folder without probing the filesystem on the event loop.
pub(crate) fn initial_directory(current: &str) -> Option<PathBuf> {
    let home = home_dir();
    if !current.contains('\0')
        && let Some(path) = expand_home_path(current, home.as_deref())
        && let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        return Some(parent.to_path_buf());
    }
    home.map(|home| home.join("Pictures"))
}

/// Abbreviate a leading `home` prefix to `~/` for config storage and display.
pub(crate) fn abbreviate_home_path(path: &str, home: Option<&str>) -> String {
    let Some(home) = home.filter(|h| !h.is_empty()) else {
        return path.to_string();
    };
    let clean_home = home.trim_end_matches(std::path::is_separator);
    if clean_home.is_empty() {
        return path.to_string();
    }
    if let Some(rest) = path.strip_prefix(clean_home)
        && let Some(stripped) = rest.strip_prefix(std::path::is_separator)
    {
        return format!("~/{stripped}");
    }
    path.to_string()
}

/// Validate a file path chosen from an OS dialog or dropped onto Settings >
/// Background before saving it into configuration.
pub(crate) fn validate_picked_path(path: &Path) -> Result<String, PickValidationError> {
    let Some(raw) = path.to_str() else {
        return Err(PickValidationError::InvalidPath);
    };
    // Config lines trim surrounding whitespace when read back, so reject paths
    // with leading or trailing whitespace rather than saving a different name.
    if raw.is_empty() || raw != raw.trim() || raw.chars().any(char::is_control) {
        return Err(PickValidationError::InvalidPath);
    }
    if raw.len() > crate::modal_input::MAX_MODAL_INPUT_BYTES {
        return Err(PickValidationError::TooLong);
    }
    let meta = std::fs::metadata(path).map_err(|_| PickValidationError::NotRegularFile)?;
    if !meta.is_file() {
        return Err(PickValidationError::NotRegularFile);
    }
    let home = home_dir().and_then(|h| h.to_str().map(str::to_string));
    let stored = abbreviate_home_path(raw, home.as_deref());
    if stored.len() > crate::modal_input::MAX_MODAL_INPUT_BYTES {
        return Err(PickValidationError::TooLong);
    }
    Ok(stored)
}

/// Format a configured background path for a narrow Settings chip so the file
/// name stays visible when a deep path would otherwise clip it off the right.
pub(crate) fn display_background_path(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let home = home_dir().and_then(|h| h.to_str().map(str::to_string));
    abbreviate_home_path(trimmed, home.as_deref())
}

/// Parse a `file://` URI returned by XDG Desktop Portal `FileChooser` into a
/// local path, refusing non-file schemes, remote hosts, query/fragment parts,
/// and control characters.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn parse_portal_file_uri(uri: &str) -> Option<PathBuf> {
    if uri.is_empty() || uri.len() > 16 * 1024 || uri.chars().any(char::is_control) {
        return None;
    }
    let parsed = url::Url::parse(uri).ok()?;
    if parsed.scheme() != "file" || parsed.query().is_some() || parsed.fragment().is_some() {
        return None;
    }
    match parsed.host_str() {
        None | Some("") | Some("localhost") => {}
        Some(_) => return None,
    }
    let path = parsed.to_file_path().ok()?;
    let text = path.to_str()?;
    if text.is_empty() || text.chars().any(char::is_control) {
        return None;
    }
    Some(path)
}

/// Open the native OS file picker asynchronously. The result is delivered on
/// the event loop as [`UserEvent::BackgroundImagePicked`].
pub(crate) fn open_background_picker(
    window_seq: u64,
    generation: u64,
    window: Option<&Arc<Window>>,
    #[cfg(target_os = "linux")] wayland: Option<&mut crate::wayland::Bridge>,
    request: FilePickerRequest,
    proxy: EventLoopProxy<UserEvent>,
) -> Option<ActiveFilePicker> {
    #[cfg(target_os = "macos")]
    {
        macos::open(window_seq, generation, window, request, proxy)
    }
    #[cfg(target_os = "linux")]
    {
        linux::open(window_seq, generation, window, wayland, request, proxy)
    }
    #[cfg(windows)]
    {
        windows_impl::open(window_seq, generation, window, request, proxy)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        let _ = (window_seq, generation, window, request, proxy);
        None
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use block2::RcBlock;
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2_app_kit::{NSModalResponse, NSModalResponseOK, NSOpenPanel, NSView, NSWindow};
    use objc2_foundation::{MainThreadMarker, NSArray, NSString, NSURL};
    use objc2_uniform_type_identifiers::UTType;
    use winit::event_loop::EventLoopProxy;
    use winit::raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
    use winit::window::Window;

    use super::{ActiveFilePicker, FilePickerRequest, FilePickerResult, IMAGE_EXTENSIONS};
    use crate::app::UserEvent;

    fn parent_ns_window(window: &Window) -> Option<Retained<NSWindow>> {
        let RawWindowHandle::AppKit(handle) = window.window_handle().ok()?.as_raw() else {
            return None;
        };
        let ptr = handle.ns_view.as_ptr().cast::<NSView>();
        // SAFETY: `window` is alive on the main thread, so `ns_view` is a valid
        // AppKit `NSView` owned by winit for the duration of this call.
        let view = unsafe { ptr.as_ref() }?;
        view.window()
    }

    pub(super) fn open(
        window_seq: u64,
        generation: u64,
        window: Option<&Arc<Window>>,
        request: FilePickerRequest,
        proxy: EventLoopProxy<UserEvent>,
    ) -> Option<ActiveFilePicker> {
        let mtm = MainThreadMarker::new()?;
        // SAFETY: `mtm` proves execution on the AppKit main thread. All panel
        // configuration runs before presenting the sheet/panel.
        let panel = unsafe { NSOpenPanel::openPanel(mtm) };
        // SAFETY: `panel` is a newly created `NSOpenPanel` on the main thread.
        unsafe {
            panel.setCanChooseFiles(true);
            panel.setCanChooseDirectories(false);
            panel.setAllowsMultipleSelection(false);
            panel.setResolvesAliases(true);
            panel.setAllowsOtherFileTypes(false);
            let title = NSString::from_str(&request.title);
            panel.setTitle(Some(&title));
            if let Some(dir) = request.initial_dir.as_deref().and_then(|p| p.to_str()) {
                let ns_dir = NSString::from_str(dir);
                let url = NSURL::fileURLWithPath_isDirectory(&ns_dir, true);
                panel.setDirectoryURL(Some(&url));
            }
            let mut types: Vec<Retained<UTType>> = Vec::new();
            let mut seen = Vec::new();
            for ext in IMAGE_EXTENSIONS {
                let ns_ext = NSString::from_str(ext);
                if let Some(ut) = UTType::typeWithFilenameExtension(&ns_ext) {
                    let id = ut.identifier().to_string();
                    if !seen.contains(&id) {
                        seen.push(id);
                        types.push(ut);
                    }
                }
            }
            if !types.is_empty() {
                let array = NSArray::from_vec(types);
                // `allowedContentTypes` is available on macOS 11+ (Kettle's
                // deployment target) and replaces deprecated `allowedFileTypes`.
                let _: () = msg_send![&*panel, setAllowedContentTypes: &*array];
            }
        }

        let panel_for_block = panel.clone();
        let sent = Arc::new(AtomicBool::new(false));
        let block = RcBlock::new(move |response: NSModalResponse| {
            if sent.swap(true, Ordering::AcqRel) {
                return;
            }
            let result = if response == NSModalResponseOK {
                // SAFETY: AppKit invokes the completion handler on the main
                // thread while `panel_for_block` is retained by this block.
                let urls = unsafe { panel_for_block.URLs() };
                let picked = urls.first().and_then(|url| {
                    // SAFETY: `url` is a live `NSURL` owned by `urls`.
                    let is_file = unsafe { url.isFileURL() };
                    if !is_file {
                        return None;
                    }
                    // SAFETY: `url` is a live file `NSURL`.
                    let path = unsafe { url.path() }?;
                    Some(PathBuf::from(path.to_string()))
                });
                match picked {
                    Some(path) => FilePickerResult::Selected(path),
                    None => FilePickerResult::Cancelled,
                }
            } else {
                FilePickerResult::Cancelled
            };
            let _ = proxy.send_event(UserEvent::BackgroundImagePicked {
                window_seq,
                generation,
                result,
            });
        });

        let parent = window.and_then(|w| parent_ns_window(w));
        // SAFETY: `panel`, optional `parent`, and heap-copied `RcBlock` are all
        // valid on the main thread; AppKit retains the block until completion.
        unsafe {
            if let Some(ns_window) = parent {
                panel.beginSheetModalForWindow_completionHandler(&ns_window, &block);
            } else {
                panel.beginWithCompletionHandler(&block);
            }
        }
        Some(ActiveFilePicker { generation })
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::HashMap;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Duration;

    use futures_lite::{StreamExt as _, future};
    use winit::event_loop::EventLoopProxy;
    use winit::raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
    use winit::window::Window;
    use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
    use zbus::{Connection, MatchRule, Message, MessageStream, Proxy};

    use super::{ActiveFilePicker, FilePickerRequest, FilePickerResult, parse_portal_file_uri};
    use crate::app::UserEvent;

    pub(super) const DEST: &str = "org.freedesktop.portal.Desktop";
    pub(super) const ROOT: &str = "/org/freedesktop/portal/desktop";
    const FILE_CHOOSER: &str = "org.freedesktop.portal.FileChooser";
    pub(super) const REQUEST_IFACE: &str = "org.freedesktop.portal.Request";
    pub(super) const REQUEST_PREFIX: &str = "/org/freedesktop/portal/desktop/request/";
    const CALL_TIMEOUT: Duration = Duration::from_secs(5);
    const EXPORT_TIMEOUT: Duration = Duration::from_millis(300);

    type FilterItem = (u32, String);
    type Filter = (String, Vec<FilterItem>);

    enum ParentSource {
        Static(String),
        Wayland(async_channel::Receiver<String>),
    }

    async fn cancellable<T>(
        cancel: &async_channel::Receiver<()>,
        work: impl Future<Output = T>,
    ) -> Option<T> {
        future::or(
            async {
                let _ = cancel.recv().await;
                None
            },
            async { Some(work.await) },
        )
        .await
    }

    // zbus's method timeout covers the reply, but not connection setup or writes.
    async fn timed_call<T>(work: impl Future<Output = zbus::Result<T>>) -> zbus::Result<T> {
        future::or(work, async {
            async_io::Timer::after(CALL_TIMEOUT).await;
            Err(zbus::Error::Failure("file chooser call timed out".into()))
        })
        .await
    }

    async fn connect(parent: ParentSource) -> zbus::Result<(Connection, String)> {
        let parent_window = match parent {
            ParentSource::Static(s) => s,
            ParentSource::Wayland(rx) => {
                let got = future::or(async { rx.recv().await.ok() }, async {
                    async_io::Timer::after(EXPORT_TIMEOUT).await;
                    None
                })
                .await;
                got.filter(|h| !h.is_empty() && !h.chars().any(char::is_control))
                    .map_or_else(String::new, |h| format!("wayland:{h}"))
            }
        };
        let connection = crate::dbus_bound::connect(
            None,
            crate::dbus_bound::Options {
                max_queued: Some(16),
                method_timeout: Some(CALL_TIMEOUT),
            },
        )
        .await?;
        Ok((connection, parent_window))
    }

    fn x11_parent_handle(window: &Window) -> Option<String> {
        match window.window_handle().ok()?.as_raw() {
            RawWindowHandle::Xlib(h) if h.window != 0 => Some(format!("x11:{:x}", h.window)),
            RawWindowHandle::Xcb(h) => Some(format!("x11:{:x}", h.window.get())),
            _ => None,
        }
    }

    fn random_token() -> zbus::Result<String> {
        let mut bytes = [0u8; 8];
        getrandom::fill(&mut bytes)
            .map_err(|_| zbus::Error::Failure("file chooser entropy unavailable".into()))?;
        Ok(format!("kettle_bg_{:016x}", u64::from_ne_bytes(bytes)))
    }

    fn folder_bytes(dir: &Path) -> Vec<u8> {
        let mut bytes = OsStr::as_bytes(dir.as_os_str()).to_vec();
        bytes.push(0);
        bytes
    }

    fn build_filters(request: &FilePickerRequest) -> (Vec<Filter>, Filter) {
        let mut patterns: Vec<FilterItem> = vec![
            (1, "image/png".to_string()),
            (1, "image/jpeg".to_string()),
            (1, "image/webp".to_string()),
            (1, "image/gif".to_string()),
            (1, "image/bmp".to_string()),
        ];
        for ext in super::IMAGE_EXTENSIONS {
            patterns.push((0, format!("*.{ext}")));
            patterns.push((0, format!("*.{}", ext.to_ascii_uppercase())));
        }
        let images: Filter = (request.filter_images_label.clone(), patterns);
        let all: Filter = (request.filter_all_label.clone(), vec![(0, "*".to_string())]);
        (vec![images.clone(), all], images)
    }

    fn bounded_message(message: &Message) -> zbus::Result<()> {
        if message.body().len() > 32 * 1024 {
            return Err(zbus::Error::Failure("portal reply too large".into()));
        }
        Ok(())
    }

    fn extract_response_result(
        response: u32,
        mut results: HashMap<String, OwnedValue>,
    ) -> FilePickerResult {
        if response != 0 {
            return FilePickerResult::Cancelled;
        }
        let uris: Vec<String> = results
            .remove("uris")
            .and_then(|v| Vec::<String>::try_from(v).ok())
            .unwrap_or_default();
        uris.into_iter()
            .next()
            .and_then(|uri| parse_portal_file_uri(&uri))
            .map_or(FilePickerResult::Cancelled, FilePickerResult::Selected)
    }

    pub(super) async fn open_on_connection(
        connection: &Connection,
        parent_window: &str,
        request: &FilePickerRequest,
        cancel: &async_channel::Receiver<()>,
    ) -> FilePickerResult {
        let setup = async {
            let portal = Proxy::new(connection, DEST, ROOT, FILE_CHOOSER).await?;
            let owners = portal.receive_owner_changed().await?;
            let rule = MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .interface(REQUEST_IFACE)?
                .member("Response")?
                .path_namespace("/org/freedesktop/portal/desktop/request")?
                .build();
            let signals = MessageStream::for_match_rule(rule, connection, Some(16)).await?;

            let handle_token = random_token()?;
            let (filters, current_filter) = build_filters(request);
            let mut options: HashMap<&str, Value<'_>> = HashMap::new();
            options.insert("handle_token", Value::from(handle_token.as_str()));
            options.insert("modal", Value::from(true));
            options.insert("multiple", Value::from(false));
            options.insert("filters", Value::from(filters));
            options.insert("current_filter", Value::from(current_filter));
            if let Some(dir) = request.initial_dir.as_deref() {
                options.insert("current_folder", Value::from(folder_bytes(dir)));
            }
            let reply = portal
                .call_method(
                    "OpenFile",
                    &(parent_window, request.title.as_str(), options),
                )
                .await?;
            bounded_message(&reply)?;
            Ok((owners, signals, reply))
        };
        let (mut owners, mut signals, reply) = match cancellable(cancel, timed_call(setup)).await {
            Some(Ok(started)) => started,
            Some(Err(_)) => return FilePickerResult::Unavailable,
            None => return FilePickerResult::Cancelled,
        };
        let Some(expected_sender) = reply.header().sender().map(|s| s.to_owned()) else {
            return FilePickerResult::Unavailable;
        };
        let Ok(handle): zbus::Result<OwnedObjectPath> = reply.body().deserialize() else {
            return FilePickerResult::Unavailable;
        };
        if !handle.as_str().starts_with(REQUEST_PREFIX) {
            return FilePickerResult::Unavailable;
        }

        // OpenFile can activate the portal. Only its own acquisition is harmless.
        let owner_lost = async {
            while let Some(Some(owner)) = owners.next().await {
                if owner != expected_sender {
                    break;
                }
            }
            FilePickerResult::Unavailable
        };
        let wait_response = async {
            while let Some(Ok(msg)) = signals.next().await {
                if msg.header().path().map(|p| p.as_str()) != Some(handle.as_str()) {
                    continue;
                }
                if msg.header().sender().map(|s| s.as_str()) != Some(expected_sender.as_str()) {
                    continue;
                }
                if bounded_message(&msg).is_err() {
                    return FilePickerResult::Cancelled;
                }
                let Ok((code, results)): zbus::Result<(u32, HashMap<String, OwnedValue>)> =
                    msg.body().deserialize()
                else {
                    return FilePickerResult::Cancelled;
                };
                return extract_response_result(code, results);
            }
            FilePickerResult::Unavailable
        };

        if let Some(result) = cancellable(cancel, future::or(owner_lost, wait_response)).await {
            return result;
        }
        let _ = timed_call(async {
            let request = Proxy::new(connection, expected_sender, handle, REQUEST_IFACE).await?;
            request.call_noreply("Close", &()).await
        })
        .await;
        FilePickerResult::Cancelled
    }

    pub(super) fn open(
        window_seq: u64,
        generation: u64,
        window: Option<&Arc<Window>>,
        mut wayland: Option<&mut crate::wayland::Bridge>,
        request: FilePickerRequest,
        proxy: EventLoopProxy<UserEvent>,
    ) -> Option<ActiveFilePicker> {
        let mut wayland_export_id = None;
        let parent_source = if let Some(win) = window {
            if let Some(x11) = x11_parent_handle(win) {
                ParentSource::Static(x11)
            } else if let Some(bridge) = wayland.as_deref_mut()
                && let Some((id, rx)) = bridge.export_parent(win)
            {
                wayland_export_id = Some(id);
                ParentSource::Wayland(rx)
            } else {
                ParentSource::Static(String::new())
            }
        } else {
            ParentSource::Static(String::new())
        };

        let (cancel_tx, cancel_rx) = async_channel::bounded(1);
        let spawned = std::thread::Builder::new()
            .name("kettle-file-dialog".into())
            .spawn(move || {
                let result = future::block_on(async {
                    let (connection, parent_window) =
                        match cancellable(&cancel_rx, timed_call(connect(parent_source))).await {
                            Some(Ok(connected)) => connected,
                            Some(Err(_)) => return FilePickerResult::Unavailable,
                            None => return FilePickerResult::Cancelled,
                        };
                    open_on_connection(&connection, &parent_window, &request, &cancel_rx).await
                });
                let _ = proxy.send_event(UserEvent::BackgroundImagePicked {
                    window_seq,
                    generation,
                    result,
                });
            });
        if spawned.is_err() {
            if let (Some(bridge), Some(id)) = (wayland, wayland_export_id) {
                bridge.unexport_parent(id);
            }
            return None;
        }
        Some(ActiveFilePicker {
            generation,
            cancel: Some(cancel_tx),
            wayland_export_id,
        })
    }
}

#[cfg(windows)]
mod windows_impl {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt as _;
    use std::path::PathBuf;
    use std::sync::Arc;

    use windows::Win32::Foundation::{ERROR_CANCELLED, HWND, RPC_E_CHANGED_MODE};
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
        CoInitializeEx, CoTaskMemFree, CoUninitialize,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_PATHMUSTEXIST, FileOpenDialog,
        IFileOpenDialog, IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
    };
    use windows::core::PCWSTR;
    use winit::event_loop::EventLoopProxy;
    use winit::raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
    use winit::window::Window;

    use super::{ActiveFilePicker, FilePickerRequest, FilePickerResult};
    use crate::app::UserEvent;

    struct ComGuard(bool);

    impl ComGuard {
        fn init() -> Result<Self, windows::core::Error> {
            // SAFETY: Initializes COM on this dedicated worker thread.
            let hr =
                unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
            if hr.is_ok() {
                Ok(Self(true))
            } else if hr == RPC_E_CHANGED_MODE {
                Ok(Self(false))
            } else {
                Err(hr.into())
            }
        }
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: Matches the successful `CoInitializeEx` call on this thread.
                unsafe { CoUninitialize() };
            }
        }
    }

    fn wide_nul(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn run_dialog(hwnd_raw: isize, request: &FilePickerRequest) -> FilePickerResult {
        let Ok(_com) = ComGuard::init() else {
            return FilePickerResult::Unavailable;
        };
        // SAFETY: COM is initialized on this thread; `FileOpenDialog` is a
        // standard in-proc Shell COM class.
        let dialog: windows::core::Result<IFileOpenDialog> =
            unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) };
        let Ok(dialog) = dialog else {
            return FilePickerResult::Unavailable;
        };
        let title_w = wide_nul(OsStr::new(&request.title));
        let img_label_w = wide_nul(OsStr::new(&request.filter_images_label));
        let img_spec = super::IMAGE_EXTENSIONS
            .iter()
            .map(|ext| format!("*.{ext}"))
            .collect::<Vec<_>>()
            .join(";");
        let img_spec_w = wide_nul(OsStr::new(&img_spec));
        let all_label_w = wide_nul(OsStr::new(&request.filter_all_label));
        let all_spec_w = wide_nul(OsStr::new("*.*"));
        let filters = [
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(img_label_w.as_ptr()),
                pszSpec: PCWSTR(img_spec_w.as_ptr()),
            },
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(all_label_w.as_ptr()),
                pszSpec: PCWSTR(all_spec_w.as_ptr()),
            },
        ];

        // SAFETY: All wide string buffers live across every COM call in this block.
        unsafe {
            if let Ok(opts) = dialog.GetOptions() {
                let _ = dialog.SetOptions(
                    opts | FOS_FILEMUSTEXIST
                        | FOS_FORCEFILESYSTEM
                        | FOS_PATHMUSTEXIST
                        | FOS_NOCHANGEDIR,
                );
            }
            let _ = dialog.SetTitle(PCWSTR(title_w.as_ptr()));
            if dialog.SetFileTypes(&filters).is_ok() {
                let _ = dialog.SetFileTypeIndex(1);
            }
            if let Some(dir) = request.initial_dir.as_deref() {
                let dir_w = wide_nul(dir.as_os_str());
                if let Ok(folder) =
                    SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(dir_w.as_ptr()), None)
                {
                    let _ = dialog.SetFolder(&folder);
                }
            }
            let owner = (hwnd_raw != 0).then_some(HWND(hwnd_raw as *mut _));
            match dialog.Show(owner) {
                Ok(()) => {}
                Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => {
                    return FilePickerResult::Cancelled;
                }
                Err(_) => return FilePickerResult::Unavailable,
            }
            let Ok(item) = dialog.GetResult() else {
                return FilePickerResult::Cancelled;
            };
            let Ok(pwstr) = item.GetDisplayName(SIGDN_FILESYSPATH) else {
                return FilePickerResult::Cancelled;
            };
            let path = pwstr.to_string().ok().map(PathBuf::from);
            CoTaskMemFree(Some(pwstr.0.cast()));
            path.map_or(FilePickerResult::Cancelled, FilePickerResult::Selected)
        }
    }

    pub(super) fn open(
        window_seq: u64,
        generation: u64,
        window: Option<&Arc<Window>>,
        request: FilePickerRequest,
        proxy: EventLoopProxy<UserEvent>,
    ) -> Option<ActiveFilePicker> {
        let hwnd_raw = window
            .and_then(|w| w.window_handle().ok())
            .and_then(|h| match h.as_raw() {
                RawWindowHandle::Win32(win) => Some(win.hwnd.get()),
                _ => None,
            })
            .unwrap_or(0);
        std::thread::Builder::new()
            .name("kettle-file-dialog".into())
            .spawn(move || {
                let result = run_dialog(hwnd_raw, &request);
                let _ = proxy.send_event(UserEvent::BackgroundImagePicked {
                    window_seq,
                    generation,
                    result,
                });
            })
            .ok()?;
        Some(ActiveFilePicker { generation })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_and_abbreviate_home_paths_handle_posix_and_windows_separators() {
        let home = Path::new("/Users/tester");
        assert_eq!(
            expand_home_path("~/Pictures/bg.gif", Some(home)),
            Some(PathBuf::from("/Users/tester/Pictures/bg.gif"))
        );
        assert_eq!(
            expand_home_path("~\\Pictures\\bg.png", Some(home)),
            Some(PathBuf::from("/Users/tester/Pictures\\bg.png"))
        );
        assert_eq!(
            expand_home_path("~//etc/passwd", Some(home)),
            Some(home.join("etc/passwd"))
        );
        assert_eq!(
            expand_home_path(r"~\\\server\share", Some(home)),
            Some(home.join(r"server\share"))
        );
        assert_eq!(expand_home_path("   ", Some(home)), None);
        assert_eq!(
            abbreviate_home_path("/Users/tester/Pictures/bg.gif", Some("/Users/tester")),
            "~/Pictures/bg.gif"
        );
        assert_eq!(
            abbreviate_home_path("/Users/tester2/bg.gif", Some("/Users/tester")),
            "/Users/tester2/bg.gif"
        );
        #[cfg(unix)]
        {
            let path = r"/home/alice\photos/bg.png";
            assert_eq!(abbreviate_home_path(path, Some("/home/alice")), path);
        }
        #[cfg(windows)]
        assert_eq!(
            abbreviate_home_path("C:\\Users\\k\\bg.png", Some("C:\\Users\\k")),
            "~/bg.png"
        );
    }

    #[test]
    fn initial_directory_suggests_the_configured_parent_even_if_missing() {
        let root = crate::test_tempdir();
        let missing = root.path().join("missing");
        let file = missing.join("bg.png");
        assert_eq!(initial_directory(file.to_str().unwrap()), Some(missing));
        let pictures = home_dir().map(|home| home.join("Pictures"));
        for path in ["", "bg.png", "bad\0path/bg.png"] {
            assert_eq!(initial_directory(path), pictures);
        }
    }

    #[test]
    fn validate_picked_path_accepts_regular_files_and_rejects_directories_controls_and_oversized() {
        let dir = crate::test_tempdir();
        let file = dir.path().join("wallpaper.gif");
        std::fs::write(&file, b"GIF89a").unwrap();

        let validated = validate_picked_path(&file).expect("regular file accepted");
        assert!(validated.ends_with("wallpaper.gif"));

        assert_eq!(
            validate_picked_path(dir.path()),
            Err(PickValidationError::NotRegularFile)
        );
        assert_eq!(
            validate_picked_path(Path::new("/tmp/bad\npath.png")),
            Err(PickValidationError::InvalidPath)
        );
        let trailing = dir.path().join("wallpaper.gif ");
        std::fs::write(&trailing, b"GIF89a").unwrap();
        assert_eq!(
            validate_picked_path(&trailing),
            Err(PickValidationError::InvalidPath)
        );
        let huge = format!(
            "/{}.png",
            "a".repeat(crate::modal_input::MAX_MODAL_INPUT_BYTES + 1)
        );
        assert_eq!(
            validate_picked_path(Path::new(&huge)),
            Err(PickValidationError::TooLong)
        );
    }

    #[test]
    fn parse_portal_file_uri_decodes_local_files_and_refuses_unsafe_uris() {
        #[cfg(not(windows))]
        {
            assert_eq!(
                parse_portal_file_uri("file:///home/user/my%20wallpaper.webp"),
                Some(PathBuf::from("/home/user/my wallpaper.webp"))
            );
            assert_eq!(
                parse_portal_file_uri("file://localhost/tmp/bg.png"),
                Some(PathBuf::from("/tmp/bg.png"))
            );
        }
        #[cfg(windows)]
        {
            assert_eq!(
                parse_portal_file_uri("file:///C:/Users/user/my%20wallpaper.webp"),
                Some(PathBuf::from(r"C:\Users\user\my wallpaper.webp"))
            );
            assert_eq!(
                parse_portal_file_uri("file://localhost/C:/tmp/bg.png"),
                Some(PathBuf::from(r"C:\tmp\bg.png"))
            );
        }
        assert_eq!(parse_portal_file_uri("https://example.com/bg.png"), None);
        assert_eq!(parse_portal_file_uri("file://evil.host/tmp/bg.png"), None);
        assert_eq!(parse_portal_file_uri("file:///tmp/bg.png?foo=1"), None);
        assert_eq!(parse_portal_file_uri("file:///tmp/bg%00.png"), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn portal_select_cancel_malformed_and_unavailable() {
        use std::collections::HashMap;
        use std::time::Duration;

        use futures_lite::future;
        use zbus::Connection;
        use zbus::object_server::{ResponseDispatchNotifier, SignalEmitter};
        use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

        struct MockFileChooser {
            mode: MockMode,
            cancel: async_channel::Sender<()>,
        }

        #[derive(Clone)]
        enum MockMode {
            Select(String),
            Cancel,
            CancelDuringOpen,
            LoseOwner,
            Unsupported,
        }

        #[zbus::interface(name = "org.freedesktop.portal.FileChooser")]
        impl MockFileChooser {
            async fn open_file(
                &self,
                #[zbus(connection)] conn: &Connection,
                _parent_window: String,
                _title: String,
                options: HashMap<String, OwnedValue>,
            ) -> zbus::fdo::Result<ResponseDispatchNotifier<OwnedObjectPath>> {
                let mode = self.mode.clone();
                if matches!(mode, MockMode::CancelDuringOpen) {
                    self.cancel.try_send(()).unwrap();
                    self.cancel.closed().await;
                    return Err(zbus::fdo::Error::Failed("picker stopped".into()));
                }
                if matches!(mode, MockMode::Unsupported) {
                    return Err(zbus::fdo::Error::NotSupported("no portal".into()));
                }
                let token: String = options
                    .get("handle_token")
                    .and_then(|v| String::try_from(v.try_clone().ok()?).ok())
                    .unwrap_or_else(|| "tok".into());
                let path =
                    OwnedObjectPath::try_from(format!("{}1_1/{token}", linux::REQUEST_PREFIX))
                        .unwrap();
                let conn_clone = conn.clone();
                let (reply, sent) = ResponseDispatchNotifier::new(path.clone());
                std::thread::spawn(move || {
                    future::block_on(async move {
                        sent.await;
                        let Ok(emitter) = SignalEmitter::new(&conn_clone, path.as_str()) else {
                            return;
                        };
                        let (code, body): (u32, HashMap<String, OwnedValue>) = match mode {
                            MockMode::Select(uri) => {
                                let mut map = HashMap::new();
                                map.insert(
                                    "uris".into(),
                                    OwnedValue::try_from(Value::from(vec![uri])).unwrap(),
                                );
                                (0, map)
                            }
                            MockMode::LoseOwner => {
                                conn_clone.release_name(linux::DEST).await.unwrap();
                                return;
                            }
                            MockMode::Cancel => (1, HashMap::new()),
                            MockMode::Unsupported | MockMode::CancelDuringOpen => unreachable!(),
                        };
                        let _ = emitter
                            .emit(linux::REQUEST_IFACE, "Response", &(code, body))
                            .await;
                    });
                });
                Ok(reply)
            }
        }

        fn run_mock(mode: MockMode) -> FilePickerResult {
            let bus = crate::test_bus::Bus::start();
            future::block_on(async {
                let (cancel, rx) = async_channel::bounded(1);
                let server = zbus::connection::Builder::address(bus.address.as_str())
                    .unwrap()
                    .name(linux::DEST)
                    .unwrap()
                    .serve_at(linux::ROOT, MockFileChooser { mode, cancel })
                    .unwrap()
                    .build()
                    .await
                    .unwrap();
                let client = crate::dbus_bound::connect(
                    Some(bus.address.as_str()),
                    crate::dbus_bound::Options {
                        max_queued: Some(16),
                        method_timeout: Some(Duration::from_secs(2)),
                    },
                )
                .await
                .unwrap();
                let req = FilePickerRequest {
                    title: "Choose background image or GIF".into(),
                    filter_images_label: "Images and GIFs".into(),
                    filter_all_label: "All files".into(),
                    initial_dir: None,
                };
                let res = future::or(
                    linux::open_on_connection(&client, "x11:1234", &req, &rx),
                    async {
                        async_io::Timer::after(Duration::from_secs(3)).await;
                        panic!("picker remained pending");
                    },
                )
                .await;
                drop(server);
                res
            })
        }

        assert_eq!(
            run_mock(MockMode::Select("file:///tmp/my%20bg.gif".into())),
            FilePickerResult::Selected(PathBuf::from("/tmp/my bg.gif"))
        );
        assert_eq!(run_mock(MockMode::Cancel), FilePickerResult::Cancelled);
        assert_eq!(
            run_mock(MockMode::CancelDuringOpen),
            FilePickerResult::Cancelled
        );
        assert_eq!(run_mock(MockMode::LoseOwner), FilePickerResult::Unavailable);
        assert_eq!(
            run_mock(MockMode::Select("https://example.com/bg.png".into())),
            FilePickerResult::Cancelled
        );
        assert_eq!(
            run_mock(MockMode::Unsupported),
            FilePickerResult::Unavailable
        );
    }
}
