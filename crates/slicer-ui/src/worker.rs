//! Slicing and reading files in a Web Worker, for the browser build.
//!
//! The browser has no threads, and a slice or a large file read on the
//! page itself would freeze it. So every such job starts a worker from
//! `worker.js` (next to the page), which loads the same WebAssembly module
//! and calls [`serve`]. The two sides talk in messages:
//!
//! - page to worker: a slice request as a `Uint8Array` ([`crate::wire`]),
//!   or a model or project file as the array `[name, Uint8Array]`;
//! - worker to page: `[step, fraction]` arrays while slicing (step as in
//!   [`crate::wire::step_code`]), then the outcome as a `Uint8Array`, or a
//!   text if the worker failed.
//!
//! Cancel terminates the worker; so does the end of the job, which frees
//! its memory.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::Sender;

use js_sys::{Array, ArrayBuffer, Uint8Array};
use slicer_core::{Diagnose, Diagnostic, Diagnostics};
use slicer_fdm::{Progress, Step};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{DedicatedWorkerGlobalScope, ErrorEvent, Event, MessageEvent, Worker};

use crate::job::{SliceRequest, SliceResult, slice};
use crate::project::{Opened, open_file};
use crate::wire;

/// The worker script, relative to the page.
const SCRIPT: &str = "./worker.js";

type Outcome<T> = Result<T, Diagnostic>;

/// What a worker is started for.
pub struct Work<T> {
    /// The message with the request, and the buffer in it to hand over.
    message: JsValue,
    buffer: ArrayBuffer,
    /// Reads the outcome the worker posts back.
    decode: fn(&[u8]) -> Outcome<T>,
    /// The error if the worker fails.
    failed: fn(&str) -> Diagnostic,
}

impl Work<SliceResult> {
    /// Slices `request`.
    pub fn slice(request: &SliceRequest) -> Self {
        let bytes = Uint8Array::from(wire::encode_request(request).as_slice());
        Self {
            buffer: bytes.buffer(),
            message: bytes.into(),
            decode: wire::decode_outcome,
            failed: slice_failed,
        }
    }
}

impl Work<(Opened, Diagnostics)> {
    /// Reads the file `bytes`, as [`open_file`] does.
    pub fn open(name: &str, bytes: &[u8]) -> Self {
        let bytes = Uint8Array::from(bytes);
        Self {
            buffer: bytes.buffer(),
            message: Array::of2(&JsValue::from_str(name), &bytes).into(),
            decode: wire::decode_opened,
            failed: open_failed,
        }
    }
}

/// The page's side of a job in a worker, with the outcome `T`.
pub struct WorkerJob<T: 'static> {
    /// `None` if the worker could not be started.
    worker: Option<Worker>,
    end: Rc<End<T>>,
    /// The message handlers; they must live as long as the worker.
    handlers: Option<Handlers>,
}

type Handlers = (Closure<dyn FnMut(MessageEvent)>, Closure<dyn FnMut(Event)>);

impl<T> std::fmt::Debug for WorkerJob<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkerJob")
            .field("running", &!self.end.done.get())
            .finish()
    }
}

/// Hands the outcome to the job, once.
struct End<T> {
    sender: Sender<Outcome<T>>,
    notify: RefCell<Option<Box<dyn FnOnce()>>>,
    done: Cell<bool>,
}

impl<T> End<T> {
    fn deliver(&self, outcome: Outcome<T>) {
        if self.done.replace(true) {
            return;
        }
        // The receiver is gone if the job was dropped; nobody waits then.
        let _ = self.sender.send(outcome);
        if let Some(notify) = self.notify.take() {
            notify();
        }
    }
}

impl<T> WorkerJob<T> {
    /// Starts a worker that does `work`. Progress goes to `progress`, the
    /// outcome to `sender`, then `notify` is called. If no worker can be
    /// started, that is the outcome.
    pub fn start(
        work: &Work<T>,
        sender: Sender<Outcome<T>>,
        progress: Arc<Progress>,
        notify: impl FnOnce() + 'static,
    ) -> Self {
        let end = Rc::new(End {
            sender,
            notify: RefCell::new(Some(Box::new(notify))),
            done: Cell::new(false),
        });
        match spawn(work, &end, progress) {
            Ok((worker, handlers)) => Self {
                worker: Some(worker),
                end,
                handlers: Some(handlers),
            },
            Err(error) => {
                end.deliver(Err((work.failed)(&format!(
                    "could not start in the background: {}",
                    js_text(&error)
                ))));
                Self {
                    worker: None,
                    end,
                    handlers: None,
                }
            }
        }
    }

    /// Stops the worker; the outcome is the `slicing.cancelled` error
    /// unless the slice had already ended.
    pub fn cancel(&self) {
        if self.end.done.get() {
            return;
        }
        if let Some(worker) = &self.worker {
            worker.terminate();
        }
        self.end
            .deliver(Err(slicer_fdm::FdmError::Cancelled.diagnostic()));
    }
}

impl<T> Drop for WorkerJob<T> {
    fn drop(&mut self) {
        // No message may arrive once the handlers are gone.
        if let Some(worker) = &self.worker {
            worker.terminate();
            worker.set_onmessage(None);
            worker.set_onerror(None);
        }
        drop(self.handlers.take());
    }
}

/// Starts the worker and sends it the request.
fn spawn<T: 'static>(
    work: &Work<T>,
    end: &Rc<End<T>>,
    progress: Arc<Progress>,
) -> Result<(Worker, Handlers), JsValue> {
    let options = web_sys::WorkerOptions::new();
    options.set_type(web_sys::WorkerType::Module);
    let worker = Worker::new_with_options(SCRIPT, &options)?;

    let (decode, failed) = (work.decode, work.failed);
    let (end_message, worker_message) = (Rc::clone(end), worker.clone());
    let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
        let data = event.data();
        if let Some(bytes) = data.dyn_ref::<Uint8Array>() {
            worker_message.terminate();
            end_message.deliver(decode(&bytes.to_vec()));
        } else if Array::is_array(&data) {
            let report: Array = data.unchecked_into();
            let step = report
                .get(0)
                .as_f64()
                .and_then(|code| wire::step_from_code(code as u8));
            if let (Some(step), Some(fraction)) = (step, report.get(1).as_f64()) {
                progress.set(step, fraction);
            }
        } else {
            worker_message.terminate();
            end_message.deliver(Err(failed(&format!(
                "stopped unexpectedly: {}",
                js_text(&data)
            ))));
        }
    });
    worker.set_onmessage(Some(on_message.as_ref().unchecked_ref()));

    // The script could not be loaded, or the worker failed outside a job.
    let (end_error, worker_error) = (Rc::clone(end), worker.clone());
    let on_error = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
        event.prevent_default();
        let detail = event
            .dyn_ref::<ErrorEvent>()
            .map(ErrorEvent::message)
            .filter(|message| !message.is_empty())
            .unwrap_or_else(|| format!("{SCRIPT} could not be loaded"));
        worker_error.terminate();
        end_error.deliver(Err(failed(&format!("stopped unexpectedly: {detail}"))));
    });
    worker.set_onerror(Some(on_error.as_ref().unchecked_ref()));

    worker.post_message_with_transfer(&work.message, &Array::of1(&work.buffer))?;
    Ok((worker, (on_message, on_error)))
}

/// The last progress posted to the page, as step × 1000 + per mille; posts
/// in between are left out.
static POSTED: AtomicU32 = AtomicU32::new(u32::MAX);

/// Runs in the worker (`worker.js` calls it with the message from the
/// page): slices the request or reads the file, and posts progress and the
/// outcome back.
pub fn serve(request: &JsValue) {
    let scope: DedicatedWorkerGlobalScope = js_sys::global().unchecked_into();
    let outcome = if let Some(parts) = request.dyn_ref::<Array>() {
        let name = parts.get(0).as_string().unwrap_or_default();
        wire::encode_opened(&match parts.get(1).dyn_into::<Uint8Array>() {
            Ok(bytes) => open_file(&name, &bytes.to_vec()),
            Err(_) => Err(open_failed("got no file")),
        })
    } else {
        wire::encode_outcome(&match request.dyn_ref::<Uint8Array>() {
            Some(bytes) => wire::decode_request(&bytes.to_vec()).and_then(|request| {
                POSTED.store(u32::MAX, Ordering::Relaxed);
                let progress = Progress::with_report(post_progress);
                // Cancel terminates the worker; nothing sets this.
                slice(&request, &AtomicBool::new(false), &progress)
            }),
            None => Err(slice_failed("got no request")),
        })
    };
    let message = Uint8Array::from(outcome.as_slice());
    if let Err(error) = scope.post_message_with_transfer(&message, &Array::of1(&message.buffer())) {
        web_sys::console::error_1(&error);
    }
}

/// Posts the progress to the page if it moved by a tenth of a per cent or
/// went to another step.
fn post_progress(step: Step, fraction: f64) {
    let code = wire::step_code(step);
    let key = u32::from(code) * 1000 + (fraction.clamp(0.0, 1.0) * 999.0) as u32;
    if POSTED.swap(key, Ordering::Relaxed) == key {
        return;
    }
    let scope: DedicatedWorkerGlobalScope = js_sys::global().unchecked_into();
    let report = Array::of2(&JsValue::from(code), &JsValue::from(fraction));
    // A lost progress message only delays the bar.
    let _ = scope.post_message(&report);
}

/// The error for a slice that failed in the browser; `message` says what
/// slicing did.
fn slice_failed(message: &str) -> Diagnostic {
    Diagnostic::error("ui.slice_failed", format!("slicing {message}"))
}

/// The error for a file that could not be read in the browser's worker;
/// `message` says what opening did.
fn open_failed(message: &str) -> Diagnostic {
    Diagnostic::error("ui.load_failed", format!("opening {message}"))
}

/// A JavaScript value as text, for messages.
fn js_text(value: &JsValue) -> String {
    value
        .as_string()
        .or_else(|| {
            value
                .dyn_ref::<js_sys::Error>()
                .map(|error| String::from(error.message()))
        })
        .unwrap_or_else(|| format!("{value:?}"))
}
