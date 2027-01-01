//! The browser build: starts the app on the page's canvas and replaces the
//! file system with the browser's file picker, dropped files and
//! downloads. The desktop build has the same functions in `native.rs`.
//! The same module also runs in the background worker, which only calls
//! [`run_in_worker`].
//!
//! Browsers read files asynchronously, so picking or dropping a file does
//! not open it at once: its bytes are kept here under its name, and
//! [`opened_files`] hands the names to the app in a later frame, which then
//! reads them with [`read`] like files on disk.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

use eframe::egui;
use wasm_bindgen::prelude::wasm_bindgen;
use wasm_bindgen::{JsCast, JsValue};

use crate::app::App;

thread_local! {
    /// Files read from the browser, by name, with the bytes or why they
    /// could not be read.
    // ponytail: every file ever opened stays in memory (the latest one per
    // name); drop them once nothing refers to them if memory gets tight.
    static FILES: RefCell<HashMap<PathBuf, Result<Vec<u8>, String>>> = RefCell::new(HashMap::new());
    /// Files that arrived since the app last asked, in the order they were
    /// picked or dropped.
    static ARRIVED: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
    /// The object URL of the last download; freed at the next one, since
    /// freeing it right after the click can cancel the download.
    static LAST_DOWNLOAD: RefCell<Option<String>> = const { RefCell::new(None) };
    /// A folder picked with [`pick_folder`] that the app has not taken yet:
    /// its name and the paths of its files, which are kept in `FILES`.
    static FOLDER: RefCell<Option<(PathBuf, Vec<PathBuf>)>> = const { RefCell::new(None) };
}

/// Starts the app on the canvas with the id `slicer`. Does nothing in the
/// background worker, which has no window.
pub fn start() {
    let Some(window) = web_sys::window() else {
        return;
    };
    let document = window.document();
    let Some(canvas) = document
        .as_ref()
        .and_then(|document| document.get_element_by_id("slicer"))
        .and_then(|element| element.dyn_into::<web_sys::HtmlCanvasElement>().ok())
    else {
        web_sys::console::error_1(&"no canvas with the id 'slicer' on the page".into());
        return;
    };
    wasm_bindgen_futures::spawn_local(async move {
        let started = eframe::WebRunner::new()
            .start(
                canvas,
                eframe::WebOptions::default(),
                Box::new(|cc| Ok(Box::new(App::new(&[], cc.storage)))),
            )
            .await;
        // The page shows a message until the app runs.
        if let Some(loading) = document.and_then(|d| d.get_element_by_id("loading")) {
            match started {
                Ok(()) => loading.remove(),
                Err(error) => loading.set_text_content(Some(&format!(
                    "The slicer could not start: {}",
                    js_error(&error)
                ))),
            }
        }
    });
}

/// Entry point of the background worker: `worker.js` calls it with the
/// request the page posted (see `slicer_ui::worker`).
#[wasm_bindgen]
pub fn run_in_worker(request: JsValue) {
    slicer_ui::worker::serve(&request);
}

fn js_error(error: &JsValue) -> String {
    error.as_string().unwrap_or_else(|| format!("{error:?}"))
}

fn not_found(path: &Path) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, path.display().to_string())
}

/// Reads a file the browser handed over.
pub fn read(path: &Path) -> io::Result<Vec<u8>> {
    FILES.with_borrow(|files| match files.get(path) {
        Some(Ok(bytes)) => Ok(bytes.clone()),
        Some(Err(error)) => Err(io::Error::other(error.clone())),
        None => Err(not_found(path)),
    })
}

/// Reads a text file the browser handed over.
pub fn read_to_string(path: &Path) -> io::Result<String> {
    String::from_utf8(read(path)?).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// A file to stream into: none in the browser, which only downloads whole
/// buffers (see `native::create`).
pub fn create(_path: &Path) -> Option<io::Result<io::BufWriter<std::fs::File>>> {
    None
}

/// Offers `bytes` as a download named after the last part of `path`.
pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let name = path
        .file_name()
        .map_or_else(|| "output".into(), |name| name.to_string_lossy());
    download(&name, bytes).map_err(|e| io::Error::other(js_error(&e)))
}

fn download(name: &str, bytes: &[u8]) -> Result<(), JsValue> {
    let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
    let options = web_sys::BlobPropertyBag::new();
    options.set_type("application/octet-stream");
    let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &options)?;
    let url = web_sys::Url::create_object_url_with_blob(&blob)?;
    let document = web_sys::window()
        .and_then(|window| window.document())
        .ok_or_else(|| JsValue::from_str("no document"))?;
    let anchor: web_sys::HtmlAnchorElement = document.create_element("a")?.dyn_into()?;
    anchor.set_href(&url);
    anchor.set_download(name);
    anchor.click();
    if let Some(previous) = LAST_DOWNLOAD.replace(Some(url)) {
        web_sys::Url::revoke_object_url(&previous)?;
    }
    Ok(())
}

/// Opens the browser's file picker. Returns nothing: the picked files
/// arrive later through [`opened_files`].
pub fn pick_files(
    ctx: &egui::Context,
    filter: &str,
    extensions: &[&str],
    multiple: bool,
) -> Vec<PathBuf> {
    let dialog = rfd::AsyncFileDialog::new().add_filter(filter, extensions);
    let ctx = ctx.clone();
    wasm_bindgen_futures::spawn_local(async move {
        let picked = if multiple {
            dialog.pick_files().await.unwrap_or_default()
        } else {
            dialog.pick_file().await.into_iter().collect()
        };
        let mut files = Vec::new();
        for file in picked {
            files.push((PathBuf::from(file.file_name()), Ok(file.read().await)));
        }
        arrive(files, &ctx);
    });
    Vec::new()
}

/// Keeps a file the app made, such as an imported profile, in memory under
/// `path`, where [`read`] finds it; nothing is downloaded.
pub fn keep(path: &Path, bytes: &[u8]) -> io::Result<()> {
    FILES.with_borrow_mut(|files| files.insert(path.to_path_buf(), Ok(bytes.to_vec())));
    Ok(())
}

/// Opens the browser's folder picker. The files of the picked folder are
/// read into memory under their paths inside it (`folder/sub/file`), and
/// [`picked_folder`] hands them over in a later frame.
pub fn pick_folder(ctx: &egui::Context) {
    if let Err(error) = open_folder_input(ctx) {
        web_sys::console::error_1(&error);
    }
}

fn open_folder_input(ctx: &egui::Context) -> Result<(), JsValue> {
    let document = web_sys::window()
        .and_then(|window| window.document())
        .ok_or_else(|| JsValue::from_str("no document"))?;
    let input: web_sys::HtmlInputElement = document.create_element("input")?.dyn_into()?;
    input.set_type("file");
    input.set_multiple(true);
    input.set_attribute("webkitdirectory", "")?;
    let ctx = ctx.clone();
    let source = input.clone();
    let changed = wasm_bindgen::closure::Closure::once(move || {
        let Some(list) = source.files() else {
            return;
        };
        let files: Vec<web_sys::File> = (0..list.length()).filter_map(|i| list.get(i)).collect();
        wasm_bindgen_futures::spawn_local(async move {
            let mut paths = Vec::new();
            let mut root = None;
            for file in files {
                // The path inside the picked folder, starting with its name.
                let relative =
                    js_sys::Reflect::get(&file, &JsValue::from_str("webkitRelativePath"))
                        .ok()
                        .and_then(|value| value.as_string())
                        .filter(|path| !path.is_empty())
                        .unwrap_or_else(|| file.name());
                let path = PathBuf::from(&relative);
                if root.is_none() {
                    root = path
                        .components()
                        .next()
                        .map(|c| PathBuf::from(c.as_os_str()));
                }
                let bytes = wasm_bindgen_futures::JsFuture::from(file.array_buffer())
                    .await
                    .map(|buffer| js_sys::Uint8Array::new(&buffer).to_vec())
                    .map_err(|e| js_error(&e));
                FILES.with_borrow_mut(|store| store.insert(path.clone(), bytes));
                paths.push(path);
            }
            FOLDER.set(Some((root.unwrap_or_default(), paths)));
            ctx.request_repaint();
        });
    });
    input.add_event_listener_with_callback("change", changed.as_ref().unchecked_ref())?;
    // The input lives on in the listener until it fires.
    changed.forget();
    input.click();
    Ok(())
}

/// The folder picked with [`pick_folder`] and the paths of its files, once,
/// after they have all been read.
pub fn picked_folder() -> Option<(PathBuf, Vec<PathBuf>)> {
    FOLDER.take()
}

/// The name to download as: there is no save dialog in the browser.
pub fn save_path(name: &str, _filter: &str, _extension: &str) -> Option<PathBuf> {
    Some(PathBuf::from(name))
}

/// Starts reading files dropped onto the page in this frame, and returns
/// the files that finished arriving since the last call.
pub fn opened_files(ctx: &egui::Context) -> Vec<PathBuf> {
    let dropped = ctx.input(|i| i.raw.dropped_files.clone());
    if !dropped.is_empty() {
        let ctx = ctx.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let mut files = Vec::new();
            for file in dropped {
                files.push((file.path().to_path_buf(), file.bytes_async().await));
            }
            arrive(files, &ctx);
        });
    }
    ARRIVED.take()
}

fn arrive(files: Vec<(PathBuf, Result<Vec<u8>, String>)>, ctx: &egui::Context) {
    for (path, bytes) in files {
        FILES.with_borrow_mut(|store| store.insert(path.clone(), bytes));
        ARRIVED.with_borrow_mut(|arrived| arrived.push(path));
    }
    ctx.request_repaint();
}

/// The language the browser asks pages for, such as `de-DE`.
pub fn system_language() -> Option<String> {
    web_sys::window().and_then(|window| window.navigator().language())
}
