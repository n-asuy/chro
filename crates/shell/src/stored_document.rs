//! A value kept in the host's storage under one key. Readers see the
//! process's copy at once; an update applies to the copy immediately and
//! one compare-and-swap at a time commits the newest copy, so intermediate
//! values coalesce and writes stay in order.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::ForegroundExecutor;
use ui_core::host::{HostError, Storage, StorageWrite};

/// How a document turns into stored bytes.
pub type Encode<T> = fn(&T) -> Result<Vec<u8>, String>;

struct Inner<T> {
    storage: Rc<dyn Storage>,
    key: &'static str,
    value: T,
    revision: Option<String>,
    encode: Encode<T>,
    writing: bool,
    dirty: bool,
    failures: u64,
}

/// One stored document. Clones share it.
pub struct StoredDocument<T> {
    inner: Rc<RefCell<Inner<T>>>,
    executor: ForegroundExecutor,
}

impl<T> Clone for StoredDocument<T> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            executor: self.executor.clone(),
        }
    }
}

impl<T: 'static> StoredDocument<T> {
    /// The document under `key`, holding `value` as stored at `revision`
    /// (`None` when absent).
    pub fn new(
        storage: Rc<dyn Storage>,
        key: &'static str,
        value: T,
        revision: Option<String>,
        encode: Encode<T>,
        executor: ForegroundExecutor,
    ) -> Self {
        Self {
            inner: Rc::new(RefCell::new(Inner {
                storage,
                key,
                value,
                revision,
                encode,
                writing: false,
                dirty: false,
                failures: 0,
            })),
            executor,
        }
    }

    pub fn read<R>(&self, read: impl FnOnce(&T) -> R) -> R {
        read(&self.inner.borrow().value)
    }

    /// Applies `update` to the copy now and commits it soon.
    pub fn update(&self, update: impl FnOnce(&mut T)) {
        let mut inner = self.inner.borrow_mut();
        update(&mut inner.value);
        inner.dirty = true;
        if inner.writing {
            return;
        }
        inner.writing = true;
        drop(inner);
        self.executor.spawn(commit(self.inner.clone())).detach();
    }
}

/// Commits the newest copy until no update is left uncommitted.
async fn commit<T>(inner: Rc<RefCell<Inner<T>>>) {
    loop {
        let (storage, write) = {
            let mut state = inner.borrow_mut();
            if !state.dirty {
                state.writing = false;
                return;
            }
            state.dirty = false;
            let bytes = match (state.encode)(&state.value) {
                Ok(bytes) => bytes,
                Err(error) => {
                    tracing::warn!(key = state.key, %error, "stored document cannot be encoded");
                    state.writing = false;
                    return;
                }
            };
            (
                state.storage.clone(),
                StorageWrite {
                    key: state.key.into(),
                    expected_revision: state.revision.clone(),
                    bytes,
                },
            )
        };
        let result = storage.compare_and_swap(write).await;
        let mut state = inner.borrow_mut();
        match result {
            Ok(revision) => {
                state.revision = Some(revision);
                if state.failures > 0 {
                    tracing::info!(
                        key = state.key,
                        failures = state.failures,
                        "stored document is saving again"
                    );
                    state.failures = 0;
                }
            }
            // Another writer replaced the stored value: this process's copy
            // is the newest it knows, so it is written over theirs.
            Err(HostError::Conflict { actual_revision }) => {
                state.revision = actual_revision;
                state.dirty = true;
            }
            // A lasting failure such as a full disk would repeat this
            // several times a second; report the first and count the rest
            // until a write succeeds.
            Err(error) => {
                state.failures += 1;
                if state.failures == 1 {
                    tracing::warn!(key = state.key, %error, "stored document could not be saved");
                }
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod testing {
    //! Storage in memory, for tests of stored documents.

    use std::cell::RefCell;
    use std::collections::HashMap;

    use futures::future::ready;
    use ui_core::host::{HostError, HostFuture, Storage, StorageWrite, StoredValue};

    /// Revisions count writes.
    #[derive(Default)]
    pub(crate) struct MemoryStorage {
        pub(crate) values: RefCell<HashMap<String, StoredValue>>,
        pub(crate) writes: RefCell<u32>,
    }

    impl MemoryStorage {
        pub(crate) fn get(&self, key: &str) -> Option<StoredValue> {
            self.values.borrow().get(key).cloned()
        }
    }

    impl Storage for MemoryStorage {
        fn load(&self, key: String) -> HostFuture<Option<StoredValue>> {
            Box::pin(ready(Ok(self.get(&key))))
        }

        fn compare_and_swap(&self, write: StorageWrite) -> HostFuture<String> {
            let mut values = self.values.borrow_mut();
            let actual = values.get(&write.key).map(|value| value.revision.clone());
            if actual != write.expected_revision {
                return Box::pin(ready(Err(HostError::Conflict {
                    actual_revision: actual,
                })));
            }
            *self.writes.borrow_mut() += 1;
            let revision = format!("r{}", self.writes.borrow());
            values.insert(
                write.key,
                StoredValue {
                    bytes: write.bytes,
                    revision: revision.clone(),
                },
            );
            Box::pin(ready(Ok(revision)))
        }

        fn remove(&self, key: String, expected_revision: String) -> HostFuture<()> {
            let mut values = self.values.borrow_mut();
            let actual = values.get(&key).map(|value| value.revision.clone());
            if actual.as_deref() != Some(expected_revision.as_str()) {
                return Box::pin(ready(Err(HostError::Conflict {
                    actual_revision: actual,
                })));
            }
            values.remove(&key);
            Box::pin(ready(Ok(())))
        }

        fn flush(&self) -> HostFuture<()> {
            Box::pin(ready(Ok(())))
        }
    }
}

#[cfg(test)]
mod tests {
    use futures::FutureExt as _;

    use super::testing::MemoryStorage;
    use super::*;

    fn encode(value: &Vec<String>) -> Result<Vec<u8>, String> {
        serde_json::to_vec(value).map_err(|error| error.to_string())
    }

    #[gpui::test]
    fn updates_while_a_write_is_in_flight_coalesce_into_the_next(cx: &mut gpui::TestAppContext) {
        let storage = Rc::new(MemoryStorage::default());
        let document = StoredDocument::new(
            storage.clone(),
            "list/v1",
            Vec::new(),
            None,
            encode,
            cx.foreground_executor().clone(),
        );
        for item in ["a", "b", "c"] {
            document.update(|list| list.push(item.into()));
        }
        assert_eq!(document.read(Vec::len), 3, "readers see updates at once");
        cx.run_until_parked();
        assert_eq!(*storage.writes.borrow(), 1, "three updates, one write");
        assert_eq!(storage.get("list/v1").unwrap().bytes, br#"["a","b","c"]"#);
        document.update(|list| list.clear());
        cx.run_until_parked();
        assert_eq!(storage.get("list/v1").unwrap().revision, "r2");
    }

    #[gpui::test]
    fn a_value_written_by_another_process_is_written_over(cx: &mut gpui::TestAppContext) {
        let storage = Rc::new(MemoryStorage::default());
        let document = StoredDocument::new(
            storage.clone(),
            "list/v1",
            Vec::new(),
            None,
            encode,
            cx.foreground_executor().clone(),
        );
        assert!(matches!(
            storage
                .compare_and_swap(StorageWrite {
                    key: "list/v1".into(),
                    expected_revision: None,
                    bytes: b"[]".to_vec(),
                })
                .now_or_never(),
            Some(Ok(_))
        ));
        document.update(|list| list.push("mine".into()));
        cx.run_until_parked();
        assert_eq!(storage.get("list/v1").unwrap().bytes, br#"["mine"]"#);
    }
}
