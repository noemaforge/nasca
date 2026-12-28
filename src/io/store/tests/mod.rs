use tempfile::tempdir;

use super::*;

mod migrations;
mod storage;
mod tasks;

fn open_temp_store() -> (tempfile::TempDir, Store) {
    let dir = tempdir().expect("tempdir");
    let store = Store::open_workspace(dir.path()).expect("open workspace store");
    (dir, store)
}
fn enqueue_n(store: &mut Store, prefix: &str, kind: TaskKind, n: usize) {
    for i in 0..n {
        let task = Task::pending(format!("{prefix}:{i}"), kind, format!("/{prefix}/{i}"));
        store.enqueue_task(&task).expect("enqueue task");
    }
}
