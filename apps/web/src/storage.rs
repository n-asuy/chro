//! Local UI preferences in IndexedDB.
//!
//! Each logical key is one record `{ bytes, revision }` in the `values`
//! store. A compare-and-swap or removal is one readwrite transaction over
//! `values` and `meta`: it reads the committed revision, compares, and only
//! then writes. IndexedDB runs readwrite transactions with overlapping scopes
//! one at a time, in creation order, across every tab of the origin, so two
//! tabs racing on a key see exactly one winner and the other gets the
//! winner's revision in its conflict.
//!
//! Revisions come from one counter in `meta`, advanced in the same
//! transaction as the write, so a revision is never issued twice for the
//! database's lifetime: a writer holding the revision of a removed value
//! cannot match a later value of the same key.
//!
//! Every operation starts its transaction when called. Dropping the future
//! before the transaction completes aborts it, and an aborted transaction
//! writes nothing.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use futures::channel::oneshot;
use js_sys::{Object, Reflect};
use ui_core::host::{HostError, HostFuture, Storage, StorageWrite, StoredValue};
use wasm_bindgen::{JsCast as _, JsValue, closure::Closure};
use web_sys::{IdbDatabase, IdbObjectStore, IdbRequest, IdbTransaction, IdbTransactionMode};

use crate::js::{self, ready};

const DATABASE: &str = "chro-host";
const VERSION: u32 = 1;
const VALUES: &str = "values";
const META: &str = "meta";
const REVISION_COUNTER: &str = "revision";

pub struct WebStorage {
    database: IdbDatabase,
    _on_version_change: Closure<dyn FnMut()>,
}

impl WebStorage {
    /// Opens (creating on first use) the origin's preference database.
    pub async fn open() -> Result<Self, HostError> {
        Self::open_named(DATABASE).await
    }

    pub(crate) async fn open_named(name: &str) -> Result<Self, HostError> {
        let factory = js::window()?
            .indexed_db()
            .map_err(|error| js::host_error(&error))?
            .ok_or(HostError::Unsupported)?;
        let request = factory
            .open_with_u32(name, VERSION)
            .map_err(|error| js::host_error(&error))?;
        let on_upgrade = Closure::<dyn FnMut()>::new({
            let request = request.clone();
            move || {
                let Ok(database) = request.result() else {
                    return;
                };
                let database: IdbDatabase = database.unchecked_into();
                let stores = database.object_store_names();
                for store in [VALUES, META] {
                    if !stores.contains(store) {
                        // A failure aborts the upgrade, which fails the open.
                        let _ = database.create_object_store(store);
                    }
                }
            }
        });
        request.set_onupgradeneeded(Some(on_upgrade.as_ref().unchecked_ref()));
        let opened = Completion::of(&request).await;
        request.set_onupgradeneeded(None);
        let database: IdbDatabase = opened?.unchecked_into();
        // A newer client in another tab upgrades the schema only after every
        // open connection closes; this one steps aside, and its later
        // operations fail visibly instead of blocking that tab.
        let on_version_change = Closure::<dyn FnMut()>::new({
            let database = database.clone();
            move || database.close()
        });
        database.set_onversionchange(Some(on_version_change.as_ref().unchecked_ref()));
        Ok(Self {
            database,
            _on_version_change: on_version_change,
        })
    }

    fn transaction(&self, mode: IdbTransactionMode) -> Result<Transaction, HostError> {
        Transaction::new(&self.database, mode)
    }

    #[cfg(test)]
    pub(crate) fn close(&self) {
        self.database.close();
    }
}

impl Drop for WebStorage {
    fn drop(&mut self) {
        self.database.set_onversionchange(None);
    }
}

fn validate_key(key: &str) -> Result<(), HostError> {
    if key.is_empty() {
        return Err(HostError::InvalidInput(
            "storage keys are never empty".into(),
        ));
    }
    Ok(())
}

fn record(bytes: &[u8], revision: &str) -> Result<JsValue, HostError> {
    let record = Object::new();
    let set = |name: &str, value: &JsValue| {
        Reflect::set(&record, &name.into(), value).map_err(|error| js::host_error(&error))
    };
    set("bytes", &js::bytes_to_js(bytes))?;
    set("revision", &revision.into())?;
    Ok(record.into())
}

fn field(record: &JsValue, name: &str) -> JsValue {
    Reflect::get(record, &name.into()).unwrap_or(JsValue::UNDEFINED)
}

/// The committed revision of a `values` record, `None` when absent.
fn revision_of(record: &JsValue) -> Option<String> {
    if record.is_undefined() {
        return None;
    }
    field(record, "revision").as_string()
}

fn result_of(request: &IdbRequest) -> JsValue {
    request.result().unwrap_or(JsValue::UNDEFINED)
}

type Outcome<T> = Rc<RefCell<Option<Result<T, HostError>>>>;

impl Storage for WebStorage {
    fn load(&self, key: String) -> HostFuture<Option<StoredValue>> {
        let started = (|| {
            validate_key(&key)?;
            let transaction = self.transaction(IdbTransactionMode::Readonly)?;
            let current = transaction.store(VALUES)?.get(&JsValue::from(key));
            let current = current.map_err(|error| js::host_error(&error))?;
            Ok((transaction, current))
        })();
        let (transaction, current) = match started {
            Ok(started) => started,
            Err(error) => return ready(Err(error)),
        };
        Box::pin(async move {
            transaction.finish().await?;
            let current = result_of(&current);
            Ok(revision_of(&current).map(|revision| StoredValue {
                bytes: js::bytes_from_js(&field(&current, "bytes")),
                revision,
            }))
        })
    }

    fn compare_and_swap(&self, write: StorageWrite) -> HostFuture<String> {
        let outcome: Outcome<String> = Rc::default();
        let started = (|| {
            validate_key(&write.key)?;
            let mut transaction = self.transaction(IdbTransactionMode::Readwrite)?;
            let values = transaction.store(VALUES)?;
            let meta = transaction.store(META)?;
            let request = |result: Result<IdbRequest, JsValue>| {
                result.map_err(|error| js::host_error(&error))
            };
            let current = request(values.get(&JsValue::from(write.key.as_str())))?;
            // Requests in one transaction complete in order: when the counter
            // read succeeds, the value read has too.
            let counter = request(meta.get(&JsValue::from(REVISION_COUNTER)))?;
            let outcome = outcome.clone();
            let aborter = transaction.transaction.clone();
            transaction.on_success(&counter.clone(), move || {
                let actual = revision_of(&result_of(&current));
                if actual != write.expected_revision {
                    *outcome.borrow_mut() = Some(Err(HostError::Conflict {
                        actual_revision: actual,
                    }));
                    return;
                }
                let next = result_of(&counter).as_f64().unwrap_or(0.0) + 1.0;
                let revision = format!("{next}");
                let written = record(&write.bytes, &revision).and_then(|record| {
                    let key = JsValue::from(write.key.as_str());
                    request(values.put_with_key(&record, &key))?;
                    request(
                        meta.put_with_key(&JsValue::from(next), &JsValue::from(REVISION_COUNTER)),
                    )?;
                    Ok(())
                });
                if let Err(error) = written {
                    let _ = aborter.abort();
                    *outcome.borrow_mut() = Some(Err(error));
                    return;
                }
                *outcome.borrow_mut() = Some(Ok(revision));
            });
            Ok(transaction)
        })();
        settle(started, outcome)
    }

    fn remove(&self, key: String, expected_revision: String) -> HostFuture<()> {
        let outcome: Outcome<()> = Rc::default();
        let started = (|| {
            validate_key(&key)?;
            let mut transaction = self.transaction(IdbTransactionMode::Readwrite)?;
            let values = transaction.store(VALUES)?;
            let key: JsValue = key.into();
            let current = values.get(&key).map_err(|error| js::host_error(&error))?;
            let outcome = outcome.clone();
            let aborter = transaction.transaction.clone();
            transaction.on_success(&current.clone(), move || {
                let actual = revision_of(&result_of(&current));
                if actual.as_deref() != Some(expected_revision.as_str()) {
                    *outcome.borrow_mut() = Some(Err(HostError::Conflict {
                        actual_revision: actual,
                    }));
                    return;
                }
                if let Err(error) = values.delete(&key) {
                    let _ = aborter.abort();
                    *outcome.borrow_mut() = Some(Err(js::host_error(&error)));
                    return;
                }
                *outcome.borrow_mut() = Some(Ok(()));
            });
            Ok(transaction)
        })();
        settle(started, outcome)
    }

    fn flush(&self) -> HostFuture<()> {
        // A readwrite transaction over both stores starts only after every
        // earlier one has finished, so its completion means they committed.
        match self.transaction(IdbTransactionMode::Readwrite) {
            Ok(transaction) => Box::pin(transaction.finish()),
            Err(error) => ready(Err(error)),
        }
    }
}

fn settle<T: 'static>(
    started: Result<Transaction, HostError>,
    outcome: Outcome<T>,
) -> HostFuture<T> {
    let transaction = match started {
        Ok(transaction) => transaction,
        Err(error) => return ready(Err(error)),
    };
    Box::pin(async move {
        let finished = transaction.finish().await;
        let outcome = outcome.borrow_mut().take();
        match (finished, outcome) {
            (_, Some(Err(error))) | (Err(error), _) => Err(error),
            (Ok(()), Some(Ok(value))) => Ok(value),
            (Ok(()), None) => Err(HostError::Io(
                "the storage transaction completed without an outcome".into(),
            )),
        }
    })
}

/// One IndexedDB transaction over both stores. Dropping it before it
/// settles aborts it; its listeners go with it either way.
struct Transaction {
    transaction: IdbTransaction,
    done: Option<oneshot::Receiver<Result<(), HostError>>>,
    settled: Rc<Cell<bool>>,
    _on_complete: Closure<dyn FnMut()>,
    _on_abort: Closure<dyn FnMut()>,
    successes: Vec<(IdbRequest, Closure<dyn FnMut()>)>,
}

impl Transaction {
    fn new(database: &IdbDatabase, mode: IdbTransactionMode) -> Result<Self, HostError> {
        let stores = js_sys::Array::of2(&VALUES.into(), &META.into());
        let transaction = database
            .transaction_with_str_sequence_and_mode(&stores, mode)
            .map_err(|error| match js::error_name(&error).as_deref() {
                Some("InvalidStateError") => HostError::Io(
                    "the preference database was closed for a newer version of this client".into(),
                ),
                _ => js::host_error(&error),
            })?;
        let (sender, receiver) = oneshot::channel();
        let sender = Rc::new(RefCell::new(Some(sender)));
        let settled = Rc::new(Cell::new(false));
        let finish = move |sender: &Rc<RefCell<Option<oneshot::Sender<_>>>>, result| {
            if let Some(sender) = sender.borrow_mut().take() {
                let _ = sender.send(result);
            }
        };
        let on_complete = Closure::<dyn FnMut()>::new({
            let sender = sender.clone();
            let settled = settled.clone();
            move || {
                settled.set(true);
                finish(&sender, Ok(()));
            }
        });
        let on_abort = Closure::<dyn FnMut()>::new({
            let transaction = transaction.clone();
            let settled = settled.clone();
            move || {
                settled.set(true);
                let error = match transaction.error() {
                    Some(error) if error.name() == "QuotaExceededError" => {
                        HostError::Io("the browser's storage quota is exhausted".into())
                    }
                    Some(error) => HostError::Io(format!("{}: {}", error.name(), error.message())),
                    None => HostError::Cancelled,
                };
                finish(&sender, Err(error));
            }
        });
        transaction.set_oncomplete(Some(on_complete.as_ref().unchecked_ref()));
        transaction.set_onabort(Some(on_abort.as_ref().unchecked_ref()));
        Ok(Self {
            transaction,
            done: Some(receiver),
            settled,
            _on_complete: on_complete,
            _on_abort: on_abort,
            successes: Vec::new(),
        })
    }

    fn store(&self, name: &str) -> Result<IdbObjectStore, HostError> {
        self.transaction
            .object_store(name)
            .map_err(|error| js::host_error(&error))
    }

    /// Runs `callback` inside the transaction when `request` succeeds, so
    /// further requests it issues join the same transaction.
    fn on_success(&mut self, request: &IdbRequest, callback: impl FnMut() + 'static) {
        let closure = Closure::<dyn FnMut()>::new(callback);
        request.set_onsuccess(Some(closure.as_ref().unchecked_ref()));
        self.successes.push((request.clone(), closure));
    }

    async fn finish(mut self) -> Result<(), HostError> {
        let done = self.done.take().expect("finish runs once");
        done.await.unwrap_or(Err(HostError::Cancelled))
    }
}

impl Drop for Transaction {
    fn drop(&mut self) {
        for (request, _) in &self.successes {
            request.set_onsuccess(None);
        }
        self.transaction.set_oncomplete(None);
        self.transaction.set_onabort(None);
        if !self.settled.get() {
            let _ = self.transaction.abort();
        }
    }
}

/// Resolves with an IndexedDB request's result.
struct Completion {
    request: IdbRequest,
    receiver: oneshot::Receiver<Result<JsValue, HostError>>,
    _on_success: Closure<dyn FnMut()>,
    _on_error: Closure<dyn FnMut()>,
}

impl Completion {
    fn of(request: &IdbRequest) -> Self {
        let (sender, receiver) = oneshot::channel();
        let sender = Rc::new(RefCell::new(Some(sender)));
        let reply = move |sender: &Rc<RefCell<Option<oneshot::Sender<_>>>>, result| {
            if let Some(sender) = sender.borrow_mut().take() {
                let _ = sender.send(result);
            }
        };
        let on_success = Closure::<dyn FnMut()>::new({
            let sender = sender.clone();
            let request = request.clone();
            move || {
                reply(
                    &sender,
                    request.result().map_err(|error| js::host_error(&error)),
                )
            }
        });
        let on_error = Closure::<dyn FnMut()>::new({
            let request = request.clone();
            move || {
                let error = match request.error() {
                    Ok(Some(error)) if error.name() == "SecurityError" => HostError::Denied,
                    Ok(Some(error)) => {
                        HostError::Io(format!("{}: {}", error.name(), error.message()))
                    }
                    _ => HostError::Io("the preference database failed to open".into()),
                };
                reply(&sender, Err(error));
            }
        });
        request.set_onsuccess(Some(on_success.as_ref().unchecked_ref()));
        request.set_onerror(Some(on_error.as_ref().unchecked_ref()));
        Self {
            request: request.clone(),
            receiver,
            _on_success: on_success,
            _on_error: on_error,
        }
    }
}

impl Future for Completion {
    type Output = Result<JsValue, HostError>;

    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        std::pin::Pin::new(&mut self.receiver)
            .poll(cx)
            .map(|result| result.unwrap_or(Err(HostError::Cancelled)))
    }
}

impl Drop for Completion {
    fn drop(&mut self) {
        self.request.set_onsuccess(None);
        self.request.set_onerror(None);
    }
}

#[cfg(test)]
mod tests;
