//! Standalone browser writes. Only a closed writable stream confirms a file or displaces its
//! owner. Keep this module and its tests identical in editors that use a browser file picker.
use std::{collections::HashMap, path::Path};

#[derive(Clone, Copy)]
pub enum SaveMode {
    Save,
    SaveAs,
}

#[derive(Clone, Copy)]
pub enum DownloadBaseline {
    /// A download handoff is unconfirmed; keep tracking the previous physical file.
    KeepLastFile,
    /// The editor counts a download handoff as its saved baseline, not as a retained file.
    Handoff,
}

#[derive(Clone, Copy)]
pub enum Intent {
    Save { document: u64, mode: SaveMode, download_baseline: DownloadBaseline },
    Copy,
}

impl Intent {
    fn document(self) -> Option<u64> {
        match self {
            Self::Save { document, .. } => Some(document),
            Self::Copy => None,
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub enum Destination {
    Pick,
    Download,
}

#[cfg(target_arch = "wasm32")]
pub struct Request<T> {
    pub ticket: T,
    pub intent: Intent,
    pub destination: Destination,
    pub name: String,
    pub kind: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    IdentityUnknown,
    FileChanged,
    #[cfg(target_arch = "wasm32")]
    Browser(String),
}

#[cfg(target_arch = "wasm32")]
pub enum Outcome {
    /// `name` is the file actually written. `suggested_name` is only for a future picker.
    File {
        name: String,
        suggested_name: Option<String>,
        displaced: Option<u64>,
    },
    Downloaded(String),
    Cancelled,
    Failed(Error),
}

struct Owner {
    document: u64,
    reusable_name: Option<String>,
}

struct Write<W> {
    number: u64,
    document: Option<u64>,
    finished: W,
}

struct File<H, W> {
    /// Never changes while any registered write can refer to this file.
    key: H,
    /// Use the latest successful handle for new comparisons and ordinary Save.
    handle: H,
    owner: Option<Owner>,
    writes: Vec<Write<W>>,
}

struct Ledger<H, W> {
    next: u64,
    files: Vec<File<H, W>>,
    documents: HashMap<u64, (u64, W)>,
}

struct Linked<H, W> {
    number: u64,
    target: Option<H>,
    prior: Vec<W>,
}

// True means a matching handle, false a different file, and None unknown identity.
type Compared<H> = Vec<(H, Option<bool>)>;

enum Finish<H> {
    File { handle: H, reusable_name: Option<String> },
    Download,
    Failed,
    Unchanged,
}

impl<H: PartialEq, W> File<H, W> {
    fn owns(&self, document: u64, name: &str) -> bool {
        self.owner.as_ref().is_some_and(|o| o.document == document && o.reusable_name.as_deref() == Some(name))
    }
}

impl<H: Clone + PartialEq, W: Clone> Ledger<H, W> {
    fn new() -> Self {
        Self { next: 0, files: Vec::new(), documents: HashMap::new() }
    }

    fn reusable(&self, document: u64, name: &str) -> Option<H> {
        self.files.iter().find(|file| file.owns(document, name) && file.writes.iter().all(|w| w.document == Some(document))).map(|file| file.handle.clone())
    }

    fn revalidate(&self, key: Option<&H>, handle: &H, document: u64, name: &str) -> Result<(), Error> {
        if self.files.iter().any(|file| Some(&file.key) == key && &file.handle == handle && file.owns(document, name)) {
            Ok(())
        } else {
            Err(Error::FileChanged)
        }
    }

    /// Called in registration order, before waiting on any write. The document tail also covers
    /// downloads, which have no physical-file tail. The dependency edges all point backwards.
    fn link(&mut self, intent: Intent, picked: Option<(H, Compared<H>)>, finished: W) -> Result<Linked<H, W>, Error> {
        self.files.retain(|file| file.owner.is_some() || !file.writes.is_empty());
        let mut prior = Vec::new();
        let document = intent.document();
        if let Some((_, before)) = document.and_then(|d| self.documents.get(&d)) {
            prior.push(before.clone());
        }
        let number = self.next;
        self.next += 1;
        let target = if let Some((handle, compared)) = picked {
            let mut matching = None;
            for (i, file) in self.files.iter().enumerate() {
                let same = if file.key == handle || file.handle == handle {
                    Some(true)
                } else {
                    compared.iter().find(|(key, _)| *key == file.key).and_then(|(_, same)| *same)
                };
                match same {
                    None => return Err(Error::IdentityUnknown),
                    Some(true) => matching = Some(i),
                    Some(false) => {}
                }
            }
            let at = matching.unwrap_or_else(|| {
                self.files.push(File { key: handle.clone(), handle, owner: None, writes: Vec::new() });
                self.files.len() - 1
            });
            let file = &mut self.files[at];
            if let Some(write) = file.writes.last() {
                prior.push(write.finished.clone());
            }
            file.writes.push(Write { number, document, finished: finished.clone() });
            Some(file.key.clone())
        } else {
            None
        };
        if let Some(document) = document {
            self.documents.insert(document, (number, finished));
        }
        Ok(Linked { number, target, prior })
    }

    fn finish(&mut self, linked: &Linked<H, W>, intent: Intent, result: Finish<H>) -> Option<u64> {
        let document = intent.document();
        if let Some(d) = document
            && self.documents.get(&d).is_some_and(|(number, _)| *number == linked.number)
        {
            self.documents.remove(&d);
        }
        if matches!(result, Finish::Download) {
            if let Intent::Save { document, mode, download_baseline } = intent {
                for file in &mut self.files {
                    if file.owner.as_ref().is_some_and(|o| o.document == document) {
                        match (mode, download_baseline) {
                            (_, DownloadBaseline::Handoff) => file.owner = None,
                            (SaveMode::SaveAs, DownloadBaseline::KeepLastFile) => {
                                if let Some(owner) = &mut file.owner {
                                    owner.reusable_name = None;
                                }
                            }
                            (SaveMode::Save, DownloadBaseline::KeepLastFile) => {}
                        }
                    }
                }
            }
            return None;
        }
        let at = self.files.iter().position(|file| Some(&file.key) == linked.target.as_ref())?;
        self.files[at].writes.retain(|w| w.number != linked.number);
        match result {
            Finish::File { handle, reusable_name } => {
                self.files[at].handle = handle;
                let previous = self.files[at].owner.take();
                if let Some(d) = document {
                    for file in &mut self.files {
                        if file.owner.as_ref().is_some_and(|o| o.document == d) {
                            file.owner = None;
                        }
                    }
                    self.files[at].owner = Some(Owner { document: d, reusable_name });
                }
                previous.and_then(|owner| (Some(owner.document) != document).then_some(owner.document))
            }
            Finish::Failed => {
                if let Some(owner) = &mut self.files[at].owner
                    && Some(owner.document) == document
                {
                    owner.reusable_name = None;
                }
                None
            }
            _ => None,
        }
    }
}

fn extension(name: &str) -> Option<String> {
    Some(Path::new(name).extension()?.to_str()?.to_ascii_lowercase())
}

/// Keep a safe next-save suggestion separate from the path we actually committed.
fn written_names(intent: Intent, requested: String, chosen: String) -> (String, Option<String>, Option<String>) {
    if intent.document().is_none() {
        (chosen, None, None)
    } else if extension(&chosen) == extension(&requested) {
        (chosen.clone(), None, Some(chosen))
    } else {
        (chosen, Some(requested), None)
    }
}

#[cfg(target_arch = "wasm32")]
mod browser {
    use super::{Destination, Error, Finish, Intent, Ledger, Outcome, Request, SaveMode, extension, written_names};
    use js_sys::{Array, Function, Object, Promise, Reflect, Uint8Array};
    use std::{cell::RefCell, rc::Rc};
    use wasm_bindgen::{JsCast, JsValue};
    use wasm_bindgen_futures::{JsFuture, future_to_promise};

    thread_local! {
        static LEDGER: RefCell<Ledger<JsValue, Promise>> = RefCell::new(Ledger::new());
        static REGISTERED: RefCell<Promise> = RefCell::new(Promise::resolve(&JsValue::UNDEFINED));
    }

    enum Choice {
        Reuse(JsValue, u64),
        Picker(JsFuture),
        Download,
        Cancel,
    }

    /// Submit at the user gesture, retaining the caller's exact ticket in the completion. The
    /// download callback reports handoff, not a confirmed filesystem write.
    pub fn submit<T: 'static>(req: Request<T>, download: impl FnOnce(&str, &[u8]) -> Result<(), String> + 'static, done: impl FnOnce(T, Outcome) + 'static) {
        let choice = Rc::new(RefCell::new(Choice::Cancel));
        let later = choice.clone();
        let before = REGISTERED.with_borrow(Promise::clone);
        let kept = match (req.intent, &req.destination) {
            (Intent::Save { document, mode: SaveMode::Save, .. }, Destination::Pick) => {
                LEDGER.with_borrow(|l| l.reusable(document, &req.name)).map(|handle| Choice::Reuse(handle, document))
            }
            _ => None,
        };
        let pick_request = (matches!(req.destination, Destination::Pick), req.name.clone(), req.kind.clone());
        let registered = future_to_promise(async move {
            let _ = JsFuture::from(before).await;
            let (handle, reuse, cancelled) = match later.replace(Choice::Cancel) {
                Choice::Reuse(handle, document) => (Some(handle), Some(document), false),
                Choice::Picker(answer) => match answer.await {
                    Ok(handle) => (Some(handle), None, false),
                    Err(error) => (None, None, aborted(&error)),
                },
                Choice::Download => (None, None, false),
                Choice::Cancel => (None, None, true),
            };
            let picked = if let Some(handle) = handle {
                let others = LEDGER.with_borrow(|l| {
                    l.files
                        .iter()
                        .filter(|f| f.handle != handle && f.key != handle && (f.owner.is_some() || !f.writes.is_empty()))
                        .map(|f| (f.key.clone(), f.handle.clone()))
                        .collect::<Vec<_>>()
                });
                let mut compared = Vec::new();
                for (key, other) in others {
                    let same = call(&other, "isSameEntry", Some(&handle)).await.ok().and_then(|v| v.as_bool());
                    compared.push((key, same));
                }
                Some((handle, compared))
            } else {
                None
            };
            // A promise whose resolver is used after recording the terminal state and outcome.
            let mut settle = None;
            let finished = Promise::new(&mut |resolve, _| settle = Some(resolve));
            let handle = picked.as_ref().map(|(handle, _)| handle.clone());
            let (linked, identity_error) = LEDGER.with_borrow_mut(|l| match l.link(req.intent, picked, finished.clone()) {
                Ok(linked) => (Ok(linked), None),
                // Nothing may touch an unknown file. Still wait for earlier results for this
                // document so a failure cannot arrive ahead of a save that the app will settle.
                Err(error) => (l.link(req.intent, None, finished), Some(error)),
            });
            let linked = match linked {
                Ok(linked) => linked,
                Err(error) => {
                    done(req.ticket, Outcome::Failed(error));
                    return Ok(JsValue::UNDEFINED);
                }
            };
            // Registration ends here. The detached task waits for the dependencies it just linked.
            wasm_bindgen_futures::spawn_local(async move {
                let before = Array::new();
                for write in &linked.prior {
                    before.push(write);
                }
                let _ = JsFuture::from(Promise::all(&before)).await;
                let (result, report) = if let Some(error) = identity_error {
                    (Finish::Unchanged, Outcome::Failed(error))
                } else if cancelled {
                    (Finish::Unchanged, Outcome::Cancelled)
                } else if let Some(handle) = handle {
                    if let Some(error) = reuse.and_then(|d| LEDGER.with_borrow(|l| l.revalidate(linked.target.as_ref(), &handle, d, &req.name)).err()) {
                        (Finish::Unchanged, Outcome::Failed(error))
                    } else {
                        match write_file(&handle, &req.bytes).await {
                            Err(error) => (Finish::Failed, Outcome::Failed(Error::Browser(reason(&error)))),
                            Ok(()) => {
                                let chosen = text(&handle, "name").unwrap_or_else(|| req.name.clone());
                                let (name, suggested_name, reusable_name) = written_names(req.intent, req.name, chosen);
                                (Finish::File { handle, reusable_name }, Outcome::File { name, suggested_name, displaced: None })
                            }
                        }
                    }
                } else {
                    match download(&req.name, &req.bytes) {
                        Ok(()) => (Finish::Download, Outcome::Downloaded(req.name)),
                        Err(error) => (Finish::Unchanged, Outcome::Failed(Error::Browser(error))),
                    }
                };
                let previous = LEDGER.with_borrow_mut(|l| l.finish(&linked, req.intent, result));
                let outcome = match report {
                    Outcome::File { name, suggested_name, .. } => Outcome::File { name, suggested_name, displaced: previous },
                    rest => rest,
                };
                done(req.ticket, outcome);
                if let Some(resolve) = settle {
                    let _ = resolve.call0(&JsValue::UNDEFINED);
                }
            });
            Ok(JsValue::UNDEFINED)
        });
        REGISTERED.with_borrow_mut(|last| *last = registered);
        // future_to_promise polls on a later microtask. Open now, after reserving the request's
        // place and while transient user activation still lasts. Observe rejections immediately.
        let (pick, name, kind) = pick_request;
        choice.replace(kept.unwrap_or_else(|| {
            if !pick {
                return Choice::Download;
            }
            match open_dialog(&name, &kind) {
                Ok(dialog) => Choice::Picker(JsFuture::from(dialog)),
                Err(error) if aborted(&error) => Choice::Cancel,
                Err(_) => Choice::Download,
            }
        }));
    }

    async fn write_file(handle: &JsValue, bytes: &[u8]) -> Result<(), JsValue> {
        let stream = call(handle, "createWritable", None).await?;
        call(&stream, "write", Some(&Uint8Array::from(bytes))).await?;
        call(&stream, "close", None).await?;
        Ok(())
    }

    async fn call(target: &JsValue, method: &str, argument: Option<&JsValue>) -> Result<JsValue, JsValue> {
        let function: Function = Reflect::get(target, &method.into())?.dyn_into()?;
        let answer = match argument {
            Some(argument) => function.call1(target, argument)?,
            None => function.call0(target)?,
        };
        JsFuture::from(Promise::resolve(&answer)).await
    }

    fn open_dialog(name: &str, kind: &str) -> Result<Promise, JsValue> {
        let window = web_sys::window().ok_or(JsValue::UNDEFINED)?;
        let picker: Function = Reflect::get(&window, &"showSaveFilePicker".into())?.dyn_into()?;
        let options = Object::new();
        Reflect::set(&options, &"suggestedName".into(), &name.into())?;
        if let Some(extension) = extension(name) {
            let accept = Object::new();
            Reflect::set(&accept, &"application/octet-stream".into(), &Array::of1(&format!(".{extension}").into()))?;
            let file_type = Object::new();
            Reflect::set(&file_type, &"description".into(), &kind.into())?;
            Reflect::set(&file_type, &"accept".into(), &accept)?;
            Reflect::set(&options, &"types".into(), &Array::of1(&file_type))?;
        }
        picker.call1(&window, &options)?.dyn_into()
    }

    fn text(value: &JsValue, key: &str) -> Option<String> {
        Reflect::get(value, &key.into()).ok()?.as_string()
    }

    fn aborted(error: &JsValue) -> bool {
        text(error, "name").as_deref() == Some("AbortError")
    }

    fn reason(error: &JsValue) -> String {
        text(error, "message").filter(|message| !message.is_empty()).unwrap_or_else(|| format!("{error:?}"))
    }
}

#[cfg(target_arch = "wasm32")]
pub use browser::submit;

#[cfg(test)]
#[path = "browser_write_queue_tests.rs"]
mod tests;
