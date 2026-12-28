use std::collections::HashSet;
use std::sync::{Arc, Barrier};
use std::thread;

use tempfile::tempdir;

use super::super::*;
use super::{enqueue_n, open_temp_store};

#[test]
fn submit_fragment_commits_atomically_and_rolls_back_on_error() {
    let (_dir, mut store) = open_temp_store();
    let task_id = "route:POST /api/runs";
    store
        .enqueue_task(&Task::pending(task_id, TaskKind::Route, "POST /api/runs"))
        .expect("enqueue");
    let batch = store.claim_batch_at(None, 1, 300, 1_000).expect("claim");
    assert_eq!(batch.tasks.len(), 1);

    let fragment = VerifiedFragment {
        task_id: task_id.to_owned(),
        kind: "route".to_owned(),
        target_key: "POST /api/runs".to_owned(),
        fragment_json: r#"{"kind":"route"}"#.to_owned(),
        evidence_json: r#"{"operation":"cited"}"#.to_owned(),
        kept_element_count: 2,
        updated_at: format_timestamp(1_000),
        verified_commit: String::new(),
        nasca_version: String::new(),
        verified_at: String::new(),
    };
    let drops = vec![
        DropRecord::new(
            task_id,
            "param",
            "/paths/~1api~1runs/post/parameters/0",
            "missing_anchor",
            "{}",
            format_timestamp(1_000),
        ),
        DropRecord::new(
            task_id,
            "header",
            "/paths/~1api~1runs/post/responses/200/headers/x-trace",
            "identifier_not_found",
            "{}",
            format_timestamp(1_000),
        ),
    ];

    let err = store
        .submit_fragment(&fragment, &drops, task_id, "wrong-claim")
        .expect_err("wrong claim must roll back");
    assert!(matches!(err, StoreError::InvalidValue(_)));
    assert_eq!(
        store
            .get_verified_fragment(task_id)
            .expect("get fragment after rollback"),
        None
    );
    assert_eq!(store.count_drops().expect("drops after rollback"), 0);
    let still_claimed = store
        .get_task(task_id)
        .expect("get task")
        .expect("task exists");
    assert_eq!(still_claimed.status, TaskStatus::Claimed);

    let mismatch = store
        .submit_fragment(&fragment, &drops, "route:other", &batch.claim_id)
        .expect_err("mismatched task id must fail");
    assert!(matches!(mismatch, StoreError::InvalidValue(_)));
    assert_eq!(store.count_drops().expect("drops after mismatch"), 0);

    let outcome = store
        .submit_fragment(&fragment, &drops, task_id, &batch.claim_id)
        .expect("atomic submit");
    assert_eq!(outcome.task_id, task_id);
    assert_eq!(outcome.drops_appended, 2);
    assert_eq!(
        store.get_verified_fragment(task_id).expect("get fragment"),
        Some(fragment)
    );
    assert_eq!(store.count_drops().expect("drops"), 2);
    let done = store
        .get_task(task_id)
        .expect("get task")
        .expect("task exists");
    assert_eq!(done.status, TaskStatus::Done);
    assert_eq!(done.claim_id, None);
}
#[test]
fn stage_fragment_persists_partial_evidence_and_keeps_the_lease() {
    let (_dir, mut store) = open_temp_store();
    let task_id = "route:POST /api/runs";
    store
        .enqueue_task(&Task::pending(task_id, TaskKind::Route, "POST /api/runs"))
        .expect("enqueue");
    let batch = store.claim_batch_at(None, 1, 300, 1_000).expect("claim");
    let fragment = VerifiedFragment {
        task_id: task_id.to_owned(),
        kind: "route".to_owned(),
        target_key: "POST /api/runs".to_owned(),
        fragment_json: r#"{"kind":"route"}"#.to_owned(),
        evidence_json: r#"{"operation":"cited"}"#.to_owned(),
        kept_element_count: 1,
        updated_at: format_timestamp(1_000),
        verified_commit: String::new(),
        nasca_version: String::new(),
        verified_at: String::new(),
    };
    let drops = vec![DropRecord::new(
        task_id,
        "statusCode",
        "/paths/~1api~1runs/post/responses/200",
        "snippetMismatch",
        "{}",
        format_timestamp(1_000),
    )];

    // A wrong claim rolls the staging back completely.
    let err = store
        .stage_fragment(&fragment, &drops, task_id, "wrong-claim")
        .expect_err("wrong claim must roll back");
    assert!(matches!(err, StoreError::InvalidValue(_)));
    assert_eq!(
        store
            .get_verified_fragment(task_id)
            .expect("get fragment after rollback"),
        None
    );
    assert_eq!(store.count_drops().expect("drops after rollback"), 0);

    // Staging under the live claim stores the partial fragment and drop
    // but leaves the task claimed under its lease.
    let outcome = store
        .stage_fragment(&fragment, &drops, task_id, &batch.claim_id)
        .expect("stage partial fragment");
    assert_eq!(outcome.task_id, task_id);
    assert_eq!(outcome.drops_appended, 1);
    assert_eq!(
        store.get_verified_fragment(task_id).expect("get fragment"),
        Some(fragment.clone())
    );
    assert_eq!(store.count_drops().expect("drops"), 1);
    let still_claimed = store
        .get_task(task_id)
        .expect("get task")
        .expect("task exists");
    assert_eq!(still_claimed.status, TaskStatus::Claimed);
    assert_eq!(
        still_claimed.claim_id.as_deref(),
        Some(batch.claim_id.as_str())
    );
    assert!(still_claimed.claimed_at.is_some());

    // Staging may also be attributed to a different claimed task than the
    // fragment's canonical task (the requeue-completion path).
    let requeue_id = "requeue:POST /api/runs";
    store
        .enqueue_task(&Task::pending(
            requeue_id,
            TaskKind::Requeue,
            "POST /api/runs",
        ))
        .expect("enqueue requeue");
    let requeue_batch = store
        .claim_batch_at(None, 1, 300, 1_100)
        .expect("claim requeue");
    let outcome = store
        .stage_fragment(&fragment, &drops, requeue_id, &requeue_batch.claim_id)
        .expect("stage for requeue task");
    assert_eq!(outcome.task_id, requeue_id);
    assert_eq!(
        store
            .get_task(requeue_id)
            .expect("get requeue")
            .expect("requeue exists")
            .status,
        TaskStatus::Claimed
    );
}
#[test]
fn concurrent_claimers_never_double_claim() {
    let dir = tempdir().expect("tempdir");
    let path = {
        let mut store = Store::open_workspace(dir.path()).expect("open workspace");
        enqueue_n(&mut store, "route", TaskKind::Route, 24);
        store.path().to_path_buf()
    };

    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for _ in 0..2 {
        let path = path.clone();
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            let mut store = Store::open(&path).expect("thread store");
            barrier.wait();
            let mut claimed = Vec::new();
            loop {
                let batch = store
                    .claim_batch_at(None, 4, 300, 10_000)
                    .expect("concurrent claim");
                if batch.tasks.is_empty() {
                    break;
                }
                for task in batch.tasks {
                    assert_eq!(task.status, TaskStatus::Claimed);
                    claimed.push(task.id);
                }
            }
            claimed
        }));
    }

    let mut all_claimed = Vec::new();
    for handle in handles {
        all_claimed.extend(handle.join().expect("thread join"));
    }

    assert_eq!(all_claimed.len(), 24);
    let unique: HashSet<&str> = all_claimed.iter().map(String::as_str).collect();
    assert_eq!(unique.len(), 24);

    let store = Store::open(&path).expect("verify store");
    let claimed_tasks = store
        .list_tasks(Some(TaskKind::Route), Some(TaskStatus::Claimed))
        .expect("list claimed");
    assert_eq!(claimed_tasks.len(), 24);
    assert!(
        store
            .list_tasks(Some(TaskKind::Route), Some(TaskStatus::Pending))
            .expect("list pending")
            .is_empty()
    );
}
#[test]
fn verified_fragments_upsert_and_query() {
    let (_dir, mut store) = open_temp_store();
    let first = VerifiedFragment {
        task_id: "route:POST /api/runs".to_owned(),
        kind: "route".to_owned(),
        target_key: "POST /api/runs".to_owned(),
        fragment_json: r#"{"kind":"route"}"#.to_owned(),
        evidence_json: r#"{"operation":"cited"}"#.to_owned(),
        kept_element_count: 2,
        updated_at: format_timestamp(1_000),
        verified_commit: String::new(),
        nasca_version: String::new(),
        verified_at: String::new(),
    };
    store
        .upsert_verified_fragment(&first)
        .expect("insert fragment");
    assert_eq!(
        store
            .get_verified_fragment("route:POST /api/runs")
            .expect("get fragment"),
        Some(first.clone())
    );

    let mut second = first.clone();
    second.fragment_json = r#"{"kind":"route","v":2}"#.to_owned();
    second.kept_element_count = 3;
    second.updated_at = format_timestamp(2_000);
    store
        .upsert_verified_fragment(&second)
        .expect("update fragment");
    assert_eq!(store.count_verified_fragments().expect("fragment rows"), 1);
    assert_eq!(
        store
            .count_verified_fragments_for_task("route:POST /api/runs")
            .expect("task fragment rows"),
        1
    );
    assert_eq!(
        store
            .count_verified_fragments_for_task("missing")
            .expect("missing fragment rows"),
        0
    );
    assert_eq!(store.count_kept_elements().expect("kept elements"), 3);
    assert_eq!(
        store
            .count_kept_elements_for_task("route:POST /api/runs")
            .expect("task kept elements"),
        3
    );
    assert_eq!(
        store
            .count_kept_elements_for_task("missing")
            .expect("missing kept elements"),
        0
    );
    assert_eq!(
        store
            .get_verified_fragment("route:POST /api/runs")
            .expect("get fragment"),
        Some(second)
    );
    assert_eq!(
        store
            .get_verified_fragment("missing")
            .expect("missing fragment"),
        None
    );
}
#[test]
fn drops_are_append_only_and_support_conservation_counts() {
    let (_dir, mut store) = open_temp_store();

    let fragment = VerifiedFragment {
        task_id: "route:POST /api/runs".to_owned(),
        kind: "route".to_owned(),
        target_key: "POST /api/runs".to_owned(),
        fragment_json: r#"{"kind":"route","parameters":[1,2],"responses":{"200":{}}}"#.to_owned(),
        evidence_json: r#"{"operation":"cited","param:0":"cited","response:200":"cited"}"#
            .to_owned(),
        kept_element_count: 3,
        updated_at: format_timestamp(1_000),
        verified_commit: String::new(),
        nasca_version: String::new(),
        verified_at: String::new(),
    };
    store
        .upsert_verified_fragment(&fragment)
        .expect("store kept fragment");

    let first = DropRecord::new(
        "route:POST /api/runs",
        "param",
        "/paths/~1api~1runs/post/parameters/0",
        "missing_anchor",
        r#"{"file":"src/server.rs","start_line":10}"#,
        format_timestamp(1_000),
    );
    let second = DropRecord::new(
        "route:POST /api/runs",
        "status_code",
        "/paths/~1api~1runs/post/responses/418",
        "status_symbol_mismatch",
        r#"{"file":"src/server.rs","start_line":20}"#,
        format_timestamp(1_001),
    );
    let other = DropRecord::new(
        "schema:RunSummary",
        "field",
        "/components/schemas/RunSummary/properties/seed",
        "identifier_not_found",
        r#"{"file":"src/domain.rs","start_line":122}"#,
        format_timestamp(1_002),
    );

    let id1 = store.append_drop(&first).expect("append first drop");
    let id2 = store.append_drop(&second).expect("append second drop");
    let id3 = store.append_drop(&other).expect("append other drop");
    assert!(id2 > id1);
    assert!(id3 > id2);

    assert_eq!(store.count_drops().expect("count drops"), 3);
    assert_eq!(
        store
            .count_drops_for_task("route:POST /api/runs")
            .expect("count task drops"),
        2
    );
    let task_drops = store
        .list_drops_for_task("route:POST /api/runs")
        .expect("list task drops");
    assert_eq!(task_drops.len(), 2);
    assert_eq!(task_drops[0].id, Some(id1));
    assert_eq!(task_drops[0].drop_reason, "missing_anchor");
    assert_eq!(task_drops[1].id, Some(id2));

    // One fragment row carries three kept elements; proposed = kept + dropped.
    assert_eq!(
        store
            .count_verified_fragments_for_task("route:POST /api/runs")
            .expect("route fragment rows"),
        1
    );
    assert_eq!(
        store
            .count_verified_fragments_for_task("schema:RunSummary")
            .expect("schema fragment rows"),
        0
    );
    let kept_elements = store.count_kept_elements().expect("kept elements");
    assert_eq!(kept_elements, 3);
    assert_eq!(
        store
            .count_kept_elements_for_task("route:POST /api/runs")
            .expect("route kept elements"),
        3
    );
    assert_eq!(
        store
            .count_kept_elements_for_task("schema:RunSummary")
            .expect("schema kept elements"),
        0
    );
    let dropped = store.count_drops().expect("dropped count");
    assert_eq!(dropped, 3);
    let proposed = 3 + 3;
    assert_eq!(proposed, kept_elements + dropped);

    // Append-only triggers reject mutation, deletion, and INSERT OR REPLACE.
    let update_err = store
        .conn
        .execute(
            "UPDATE drops SET drop_reason = 'tampered' WHERE id = ?1",
            params![id1],
        )
        .expect_err("update must fail");
    assert!(
        update_err
            .to_string()
            .contains("drops table is append-only")
    );
    let delete_err = store
        .conn
        .execute("DELETE FROM drops WHERE id = ?1", params![id1])
        .expect_err("delete must fail");
    assert!(
        delete_err
            .to_string()
            .contains("drops table is append-only")
    );

    let replace_err = store
        .conn
        .execute(
            "INSERT OR REPLACE INTO drops (
                     id, task_id, element_kind, pointer, drop_reason, citation_json, created_at
                 ) VALUES (?1, 'schema:RunSummary', 'field', '/x', 'replaced', '{}', ?2)",
            params![id1, format_timestamp(1_003)],
        )
        .expect_err("INSERT OR REPLACE must fail");
    assert!(
        replace_err
            .to_string()
            .contains("drops table is append-only")
    );

    assert_eq!(store.count_drops().expect("count drops"), 3);
    let all = store.list_drops().expect("list all drops");
    assert_eq!(all.len(), 3);
    assert_eq!(all[0].task_id, "route:POST /api/runs");
}
#[test]
fn probe_runs_insert_finish_and_update() {
    let (_dir, mut store) = open_temp_store();
    let run = ProbeRun {
        id: None,
        base_url: "http://127.0.0.1:8080".to_owned(),
        started_at: format_timestamp(2_000),
        finished_at: None,
        summary_json: None,
    };
    let id = store.insert_probe_run(&run).expect("insert probe run");
    assert_eq!(id, 1);
    let stored = store
        .get_probe_run(id)
        .expect("get probe run")
        .expect("probe run exists");
    assert_eq!(stored.finished_at, None);
    assert_eq!(stored.base_url, "http://127.0.0.1:8080");

    assert!(
        store
            .finish_probe_run(
                id,
                &format_timestamp(2_100),
                Some(r#"{"steps":3,"confirmed":2,"mismatch":1}"#)
            )
            .expect("finish probe run")
    );
    let finished = store
        .get_probe_run(id)
        .expect("get finished run")
        .expect("exists");
    assert_eq!(
        finished.finished_at.as_deref(),
        Some(format_timestamp(2_100).as_str())
    );
    assert_eq!(
        finished.summary_json.as_deref(),
        Some(r#"{"steps":3,"confirmed":2,"mismatch":1}"#)
    );

    let mut updated = finished.clone();
    updated.base_url = "http://localhost:9090".to_owned();
    updated.summary_json = Some(r#"{"steps":4}"#.to_owned());
    assert!(store.update_probe_run(&updated).expect("update probe run"));
    assert_eq!(store.get_probe_run(id).expect("get updated"), Some(updated));

    let mut missing = run.clone();
    missing.id = Some(999);
    assert!(!store.update_probe_run(&missing).expect("missing update"));
    assert!(
        !store
            .finish_probe_run(999, &format_timestamp(2_200), None)
            .expect("missing finish")
    );
    assert_eq!(store.list_probe_runs().expect("list probe runs").len(), 1);
}
#[test]
fn timestamps_are_fixed_width_iso8601_utc() {
    assert_eq!(format_timestamp(0), "1970-01-01T00:00:00Z");
    assert_eq!(format_timestamp(951_782_400), "2000-02-29T00:00:00Z");
    assert_eq!(format_timestamp(1_700_000_000), "2023-11-14T22:13:20Z");
    assert_eq!(format_timestamp(-1), "1969-12-31T23:59:59Z");
}
#[test]
fn long_custom_lease_is_not_reclaimed_by_default_ttl() {
    let (_dir, mut store) = open_temp_store();
    store
        .enqueue_task(&Task::pending("route:long", TaskKind::Route, "GET /long"))
        .expect("enqueue");
    let claim = store
        .claim_batch_at(Some(TaskKind::Route), 1, 600, 1_000)
        .expect("claim 600s");
    assert_eq!(claim.tasks[0].lease_secs, 600);

    // A caller with the default 300s lease must not reclaim at +300/+301.
    for now in [1_300, 1_301] {
        let early = store
            .claim_batch_at(Some(TaskKind::Route), 1, 300, now)
            .expect("early claim");
        assert!(early.tasks.is_empty(), "reclaimed at {now}");
    }
    // At its own expiry it is stale.
    let expired = store
        .claim_batch_at(Some(TaskKind::Route), 1, 300, 1_600)
        .expect("reclaim at expiry");
    assert_eq!(expired.tasks.len(), 1);
    assert_eq!(expired.tasks[0].id, "route:long");
}
#[test]
fn backwards_clock_does_not_shorten_lease() {
    let (_dir, mut store) = open_temp_store();
    store
        .enqueue_task(&Task::pending("route:clock", TaskKind::Route, "GET /clock"))
        .expect("enqueue");
    let claim = store
        .claim_batch_at(Some(TaskKind::Route), 1, 300, 1_000)
        .expect("claim");
    let claim_id = claim.claim_id.clone();

    // Clock steps back: renew must keep the later stored claimed_at.
    let renewal = store
        .renew_claim_at(&claim_id, None, 900)
        .expect("renew with backwards clock");
    assert_eq!(renewal.claimed_at, "1970-01-01T00:16:40Z");
    assert_eq!(renewal.lease_expires_at, "1970-01-01T00:21:40Z");

    // Same for a refresh under an active claim.
    store
        .with_transaction(|tx| tx.refresh_claim_lease(&claim_id, 800))
        .expect("refresh");
    let task = store.get_task("route:clock").expect("get").expect("task");
    assert_eq!(task.claimed_at.as_deref(), Some("1970-01-01T00:16:40Z"));
    let early = store
        .claim_batch_at(Some(TaskKind::Route), 1, 300, 1_299)
        .expect("not stale");
    assert!(early.tasks.is_empty());
}
