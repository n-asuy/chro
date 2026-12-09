use ui_core::host::{HostError, StorageWrite, StoredValue, contract_tests};
use wasm_bindgen_test::wasm_bindgen_test;

use super::*;
use crate::test_support::unique;

const KEY: &str = "workspace-ui/v1";

/// A database of its own, removed when the test ends.
struct Scratch {
    name: String,
    connections: Vec<WebStorage>,
}

impl Scratch {
    async fn new() -> Self {
        let name = unique("chro-host-test");
        let first = WebStorage::open_named(&name).await.expect("open");
        Self {
            name,
            connections: vec![first],
        }
    }

    /// Opens another connection to the same database, as another tab does.
    async fn open_second_tab(&mut self) {
        let storage = WebStorage::open_named(&self.name).await.expect("open");
        self.connections.push(storage);
    }

    fn storage(&self) -> &WebStorage {
        &self.connections[0]
    }

    fn second_tab(&self) -> &WebStorage {
        &self.connections[1]
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        for storage in &self.connections {
            storage.close();
        }
        if let Some(factory) =
            web_sys::window().and_then(|window| window.indexed_db().ok().flatten())
        {
            let _ = factory.delete_database(&self.name);
        }
    }
}

fn write(key: &str, expected_revision: Option<&str>, bytes: &[u8]) -> StorageWrite {
    StorageWrite {
        key: key.into(),
        expected_revision: expected_revision.map(Into::into),
        bytes: bytes.to_vec(),
    }
}

fn conflict(actual_revision: Option<&str>) -> HostError {
    HostError::Conflict {
        actual_revision: actual_revision.map(Into::into),
    }
}

#[wasm_bindgen_test]
async fn compare_and_swap_follows_the_host_contract() {
    let scratch = Scratch::new().await;
    contract_tests::storage_compare_and_swap(scratch.storage(), KEY).await;
}

#[wasm_bindgen_test]
async fn two_tabs_racing_on_one_revision_get_exactly_one_winner() {
    let mut scratch = Scratch::new().await;
    let base = scratch
        .storage()
        .compare_and_swap(write(KEY, None, b"base"))
        .await
        .unwrap();
    scratch.open_second_tab().await;
    let other = scratch.second_tab();
    let other_write = other.compare_and_swap(write(KEY, Some(&base), b"from the other tab"));
    let this_write = scratch
        .storage()
        .compare_and_swap(write(KEY, Some(&base), b"from this tab"));
    let (other_result, this_result) = futures::join!(other_write, this_write);
    let winner = match (&other_result, &this_result) {
        (Ok(winner), Err(error)) | (Err(error), Ok(winner)) => {
            assert_eq!(*error, conflict(Some(winner)));
            winner.clone()
        }
        results => panic!("exactly one writer wins: {results:?}"),
    };
    let committed = scratch.storage().load(KEY.into()).await.unwrap().unwrap();
    assert_eq!(committed.revision, winner);
}

#[wasm_bindgen_test]
async fn a_value_written_in_one_tab_reads_the_same_in_another() {
    let mut scratch = Scratch::new().await;
    let revision = scratch
        .storage()
        .compare_and_swap(write(KEY, None, &[0, 159, 255]))
        .await
        .unwrap();
    scratch.open_second_tab().await;
    assert_eq!(
        scratch.second_tab().load(KEY.into()).await,
        Ok(Some(StoredValue {
            bytes: vec![0, 159, 255],
            revision,
        }))
    );
}

#[wasm_bindgen_test]
async fn dropping_a_write_before_it_commits_writes_nothing() {
    let scratch = Scratch::new().await;
    let storage = scratch.storage();
    let dropped = storage.compare_and_swap(write(KEY, None, b"abandoned"));
    drop(dropped);
    assert_eq!(storage.flush().await, Ok(()));
    assert_eq!(storage.load(KEY.into()).await, Ok(None));

    let kept = storage
        .compare_and_swap(write(KEY, None, b"kept"))
        .await
        .unwrap();
    let abandoned_removal = storage.remove(KEY.into(), kept.clone());
    drop(abandoned_removal);
    assert_eq!(
        storage
            .load(KEY.into())
            .await
            .unwrap()
            .map(|value| value.revision),
        Some(kept)
    );
}

#[wasm_bindgen_test]
async fn dropping_a_transaction_with_queued_writes_aborts_them() {
    // The window after a compare-and-swap has queued its writes and before
    // they commit: dropping its future then must still write nothing.
    let scratch = Scratch::new().await;
    let storage = scratch.storage();
    let transaction = storage
        .transaction(IdbTransactionMode::Readwrite)
        .expect("transaction");
    transaction
        .store(VALUES)
        .unwrap()
        .put_with_key(&record(b"queued", "1").unwrap(), &JsValue::from(KEY))
        .expect("queued write");
    drop(transaction);
    assert_eq!(storage.flush().await, Ok(()));
    assert_eq!(storage.load(KEY.into()).await, Ok(None));
}

#[wasm_bindgen_test]
async fn a_dropped_write_leaves_earlier_and_later_writes_alone() {
    let scratch = Scratch::new().await;
    let storage = scratch.storage();
    let earlier = storage.compare_and_swap(write("a/v1", None, b"earlier"));
    drop(storage.compare_and_swap(write("b/v1", None, b"dropped")));
    let later = storage.compare_and_swap(write("c/v1", None, b"later"));
    assert!(earlier.await.is_ok());
    assert!(later.await.is_ok());
    assert_eq!(storage.load("b/v1".into()).await, Ok(None));
    assert!(storage.load("a/v1".into()).await.unwrap().is_some());
}

#[wasm_bindgen_test]
async fn revisions_are_never_reissued_after_a_removal() {
    let scratch = Scratch::new().await;
    let storage = scratch.storage();
    let first = storage
        .compare_and_swap(write(KEY, None, b"same"))
        .await
        .unwrap();
    storage.remove(KEY.into(), first.clone()).await.unwrap();
    let again = storage
        .compare_and_swap(write(KEY, None, b"same"))
        .await
        .unwrap();
    assert_ne!(first, again);
}

#[wasm_bindgen_test]
async fn flush_waits_for_writes_issued_before_it() {
    let scratch = Scratch::new().await;
    let storage = scratch.storage();
    let pending = storage.compare_and_swap(write(KEY, None, b"pending"));
    // The write's transaction exists although its future is not polled yet.
    assert_eq!(storage.flush().await, Ok(()));
    let revision = pending.await.unwrap();
    assert_eq!(
        storage
            .load(KEY.into())
            .await
            .unwrap()
            .map(|value| value.revision),
        Some(revision)
    );
}

#[wasm_bindgen_test]
async fn empty_keys_are_refused() {
    let scratch = Scratch::new().await;
    let storage = scratch.storage();
    assert!(matches!(
        storage.load(String::new()).await,
        Err(HostError::InvalidInput(_))
    ));
    assert!(matches!(
        storage.compare_and_swap(write("", None, b"x")).await,
        Err(HostError::InvalidInput(_))
    ));
}

#[wasm_bindgen_test]
async fn a_connection_closed_for_a_newer_client_fails_visibly() {
    let scratch = Scratch::new().await;
    scratch.storage().close();
    assert!(matches!(
        scratch.storage().load(KEY.into()).await,
        Err(HostError::Io(_))
    ));
}
