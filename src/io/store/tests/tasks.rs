use std::collections::HashSet;

use super::super::*;
use super::{enqueue_n, open_temp_store};

#[test]
fn meta_roundtrip_and_overwrite() {
    let (_dir, mut store) = open_temp_store();
    assert_eq!(store.get_meta().expect("empty meta"), None);

    let first = Meta {
        repo_path: "/tmp/repo".to_owned(),
        git_commit: "abc123".to_owned(),
        adapters_json: r#"["rust-axum"]"#.to_owned(),
        created_at: format_timestamp(1_700_000_000),
        spec_title: Some("Widgets API".to_owned()),
        spec_version: Some("2.1.0".to_owned()),
        servers_json: Some(r#"["https://api.example.com"]"#.to_owned()),
        emitted_outputs_json: Some(r#"{"/tmp/repo":{"openapi_sha256":"a"}}"#.to_owned()),
        examples_mode: Some("redact".to_owned()),
    };
    store.set_meta(&first).expect("set meta");
    assert_eq!(store.get_meta().expect("get meta"), Some(first));

    let second = Meta {
        repo_path: "/tmp/repo".to_owned(),
        git_commit: "def456".to_owned(),
        adapters_json: r#"["rust-axum","python-ha"]"#.to_owned(),
        created_at: format_timestamp(1_700_000_100),
        ..Meta::default()
    };
    store.set_meta(&second).expect("overwrite meta");
    assert_eq!(store.get_meta().expect("get meta"), Some(second));

    let rows: i64 = store
        .conn
        .query_row("SELECT COUNT(*) FROM meta", [], |row| row.get(0))
        .expect("meta count");
    assert_eq!(rows, 1);
}
#[test]
fn enqueue_is_idempotent_and_preserves_terminal_status() {
    let (_dir, mut store) = open_temp_store();
    let mut task = Task::pending("route:GET /health", TaskKind::Route, "GET /health");
    task.transport = Some("http".to_owned());
    task.discovery_source = Some("adapter_static".to_owned());
    task.payload_json = Some(r#"{"v":1}"#.to_owned());
    store.enqueue_task(&task).expect("enqueue");

    let mut updated = task.clone();
    updated.payload_json = Some(r#"{"v":2}"#.to_owned());
    store.enqueue_task(&updated).expect("upsert");
    assert_eq!(store.count_tasks().expect("task count"), 1);

    let fetched = store
        .get_task("route:GET /health")
        .expect("get task")
        .expect("task exists");
    assert_eq!(fetched.payload_json.as_deref(), Some(r#"{"v":2}"#));
    assert_eq!(fetched.status, TaskStatus::Pending);

    let batch = store.claim_batch_at(None, 1, 300, 1_000).expect("claim");
    assert_eq!(batch.tasks.len(), 1);
    assert!(
        store
            .mark_done_for_claim("route:GET /health", &batch.claim_id)
            .expect("mark done")
    );
    let mut requeued = updated.clone();
    requeued.payload_json = Some(r#"{"v":3}"#.to_owned());
    store.enqueue_task(&requeued).expect("re-enqueue");
    let fetched = store
        .get_task("route:GET /health")
        .expect("get task")
        .expect("task exists");
    assert_eq!(fetched.status, TaskStatus::Done);
    assert_eq!(fetched.payload_json.as_deref(), Some(r#"{"v":3}"#));
    assert_eq!(fetched.claim_id, None);
    assert_eq!(fetched.claimed_at, None);
}
#[test]
fn enqueue_requeue_task_reopens_done_and_excluded_but_preserves_active_leases() {
    let (_dir, mut store) = open_temp_store();
    let mut task = Task::pending("requeue:GET /x", TaskKind::Requeue, "GET /x");
    task.payload_json = Some(r#"{"v":1}"#.to_owned());
    store.enqueue_requeue_task(&task).expect("insert requeue");
    let fetched = store
        .get_task("requeue:GET /x")
        .expect("get task")
        .expect("exists");
    assert_eq!(fetched.status, TaskStatus::Pending);

    // Pending rows stay pending, with the payload refreshed.
    task.payload_json = Some(r#"{"v":2}"#.to_owned());
    store.enqueue_requeue_task(&task).expect("update pending");
    let fetched = store
        .get_task("requeue:GET /x")
        .expect("get task")
        .expect("exists");
    assert_eq!(fetched.status, TaskStatus::Pending);
    assert_eq!(fetched.payload_json.as_deref(), Some(r#"{"v":2}"#));

    // Claimed rows preserve their status and lease.
    let batch = store
        .claim_batch_at(Some(TaskKind::Requeue), 1, 300, 1_000)
        .expect("claim requeue");
    assert_eq!(batch.tasks.len(), 1);
    let claim_id = batch.claim_id.clone();
    task.payload_json = Some(r#"{"v":3}"#.to_owned());
    store.enqueue_requeue_task(&task).expect("update claimed");
    let fetched = store
        .get_task("requeue:GET /x")
        .expect("get task")
        .expect("exists");
    assert_eq!(fetched.status, TaskStatus::Claimed);
    assert_eq!(fetched.claim_id.as_deref(), Some(claim_id.as_str()));
    assert!(fetched.claimed_at.is_some());
    assert_eq!(fetched.payload_json.as_deref(), Some(r#"{"v":3}"#));

    // Done rows reopen to pending with the lease cleared.
    assert!(
        store
            .mark_done_for_claim("requeue:GET /x", &claim_id)
            .expect("mark done")
    );
    task.payload_json = Some(r#"{"v":4}"#.to_owned());
    store.enqueue_requeue_task(&task).expect("reopen done");
    let fetched = store
        .get_task("requeue:GET /x")
        .expect("get task")
        .expect("exists");
    assert_eq!(fetched.status, TaskStatus::Pending);
    assert_eq!(fetched.claim_id, None);
    assert_eq!(fetched.claimed_at, None);
    assert_eq!(fetched.payload_json.as_deref(), Some(r#"{"v":4}"#));

    // Excluded rows also reopen to pending with the lease cleared.
    let batch = store
        .claim_batch_at(Some(TaskKind::Requeue), 1, 300, 2_000)
        .expect("claim reopened");
    assert_eq!(batch.tasks.len(), 1);
    assert!(
        store
            .mark_excluded_for_claim("requeue:GET /x", &batch.claim_id)
            .expect("mark excluded")
    );
    task.payload_json = Some(r#"{"v":5}"#.to_owned());
    store.enqueue_requeue_task(&task).expect("reopen excluded");
    let fetched = store
        .get_task("requeue:GET /x")
        .expect("get task")
        .expect("exists");
    assert_eq!(fetched.status, TaskStatus::Pending);
    assert_eq!(fetched.claim_id, None);
    assert_eq!(fetched.claimed_at, None);
    assert_eq!(fetched.payload_json.as_deref(), Some(r#"{"v":5}"#));
}
#[test]
fn claim_batch_filters_kind_and_respects_limit() {
    let (_dir, mut store) = open_temp_store();
    enqueue_n(&mut store, "schema", TaskKind::Schema, 2);
    enqueue_n(&mut store, "route", TaskKind::Route, 3);
    enqueue_n(&mut store, "requeue", TaskKind::Requeue, 1);

    let batch = store
        .claim_batch_at(Some(TaskKind::Schema), 1, 300, 1_000)
        .expect("claim schema");
    assert_eq!(batch.tasks.len(), 1);
    assert_eq!(batch.tasks[0].id, "schema:0");
    assert_eq!(batch.tasks[0].status, TaskStatus::Claimed);
    assert_eq!(
        batch.tasks[0].claim_id.as_deref(),
        Some(batch.claim_id.as_str())
    );
    assert_eq!(
        batch.tasks[0].claimed_at.as_deref(),
        Some(format_timestamp(1_000).as_str())
    );

    let route_batch = store
        .claim_batch_at(Some(TaskKind::Route), 10, 300, 1_000)
        .expect("claim routes");
    assert_eq!(route_batch.tasks.len(), 3);
    assert!(route_batch.tasks.iter().all(|t| t.kind == TaskKind::Route));

    let remaining = store
        .claim_batch_at(None, 10, 300, 1_000)
        .expect("claim remaining");
    let ids: HashSet<&str> = remaining.tasks.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, HashSet::from(["schema:1", "requeue:0"]));

    let done = store
        .mark_done_for_claim("schema:0", &batch.claim_id)
        .expect("mark done with claim");
    assert!(done);
    assert!(
        !store
            .mark_done_for_claim("schema:0", &batch.claim_id)
            .expect("second done no-op")
    );
    let excluded = store
        .mark_excluded_for_claim("requeue:0", &remaining.claim_id)
        .expect("mark excluded");
    assert!(excluded);
    assert_eq!(
        store
            .get_task("requeue:0")
            .expect("get excluded")
            .expect("exists")
            .status,
        TaskStatus::Excluded
    );

    let listed_routes = store
        .list_tasks(Some(TaskKind::Route), Some(TaskStatus::Claimed))
        .expect("list routes");
    assert_eq!(listed_routes.len(), 3);
}
#[test]
fn lease_expiry_allows_reclaim_without_double_claim() {
    let (_dir, mut store) = open_temp_store();
    store
        .enqueue_task(&Task::pending("route:0", TaskKind::Route, "GET /0"))
        .expect("enqueue");

    let first = store
        .claim_batch_at(None, 1, 300, 1_000)
        .expect("initial claim");
    assert_eq!(first.tasks.len(), 1);

    // 299 seconds later the lease is still valid.
    let early = store
        .claim_batch_at(None, 1, 300, 1_299)
        .expect("early claim");
    assert!(early.tasks.is_empty());

    // At exactly the TTL boundary the claim is stale and can be reclaimed.
    let expired = store
        .claim_batch_at(None, 1, 300, 1_300)
        .expect("expired claim");
    assert_eq!(expired.tasks.len(), 1);
    assert_eq!(expired.tasks[0].id, "route:0");
    assert_ne!(expired.claim_id, first.claim_id);
    assert_eq!(
        expired.tasks[0].claimed_at.as_deref(),
        Some(format_timestamp(1_300).as_str())
    );

    // The stale claim id can no longer complete the task.
    assert!(
        !store
            .mark_done_for_claim("route:0", &first.claim_id)
            .expect("stale claim completion")
    );
    assert!(
        store
            .mark_done_for_claim("route:0", &expired.claim_id)
            .expect("current claim completion")
    );
}
#[test]
fn explicit_reclaim_resets_stale_claims_to_pending() {
    let (_dir, mut store) = open_temp_store();
    store
        .enqueue_task(&Task::pending("schema:0", TaskKind::Schema, "RunSummary"))
        .expect("enqueue");

    let batch = store.claim_batch_at(None, 1, 300, 5_000).expect("claim");
    assert_eq!(batch.tasks.len(), 1);
    assert_eq!(
        store
            .reclaim_stale_claims_at(300, 5_299)
            .expect("reclaim early"),
        0
    );
    assert_eq!(
        store
            .reclaim_stale_claims_at(300, 5_300)
            .expect("reclaim stale"),
        1
    );

    let task = store
        .get_task("schema:0")
        .expect("get task")
        .expect("task exists");
    assert_eq!(task.status, TaskStatus::Pending);
    assert_eq!(task.claim_id, None);
    assert_eq!(task.claimed_at, None);

    let reclaimed = store
        .claim_batch_at(None, 1, 300, 5_301)
        .expect("reclaim via claim");
    assert_eq!(reclaimed.tasks.len(), 1);
    assert_eq!(reclaimed.tasks[0].id, "schema:0");
}
#[test]
fn mark_excluded_for_claim_rejects_stale_claim() {
    let (_dir, mut store) = open_temp_store();
    store
        .enqueue_task(&Task::pending("schema:0", TaskKind::Schema, "RunSummary"))
        .expect("enqueue");

    let first = store.claim_batch_at(None, 1, 300, 1_000).expect("claim");
    assert_eq!(first.tasks.len(), 1);

    let second = store.claim_batch_at(None, 1, 300, 1_300).expect("reclaim");
    assert_eq!(second.tasks.len(), 1);
    assert_ne!(first.claim_id, second.claim_id);

    assert!(
        !store
            .mark_excluded_for_claim("schema:0", &first.claim_id)
            .expect("stale exclusion")
    );
    let still_claimed = store
        .get_task("schema:0")
        .expect("get task")
        .expect("task exists");
    assert_eq!(still_claimed.status, TaskStatus::Claimed);
    assert_eq!(
        still_claimed.claim_id.as_deref(),
        Some(second.claim_id.as_str())
    );

    assert!(
        store
            .mark_excluded_for_claim("schema:0", &second.claim_id)
            .expect("current exclusion")
    );
    let excluded = store
        .get_task("schema:0")
        .expect("get task")
        .expect("task exists");
    assert_eq!(excluded.status, TaskStatus::Excluded);
    assert_eq!(excluded.claim_id, None);
}
#[test]
fn lease_ttl_and_batch_limit_are_validated() {
    let (_dir, mut store) = open_temp_store();
    store
        .enqueue_task(&Task::pending("route:0", TaskKind::Route, "GET /0"))
        .expect("enqueue");

    let zero_ttl = store
        .claim_batch_at(None, 1, 0, 1_000)
        .expect_err("zero ttl must fail");
    assert!(matches!(zero_ttl, StoreError::InvalidValue(_)));
    let negative_ttl = store
        .claim_batch_at(None, 1, -5, 1_000)
        .expect_err("negative ttl must fail");
    assert!(matches!(negative_ttl, StoreError::InvalidValue(_)));
    let zero_limit = store
        .claim_batch_at(None, 0, 300, 1_000)
        .expect_err("zero limit must fail");
    assert!(matches!(zero_limit, StoreError::InvalidValue(_)));
    let over_max = store
        .claim_batch_at(None, 1, MAX_LEASE_TTL_SECS + 1, 1_000)
        .expect_err("over-max ttl must fail");
    assert!(matches!(over_max, StoreError::InvalidValue(_)));
    let reclaim_negative = store
        .reclaim_stale_claims_at(-1, 1_000)
        .expect_err("negative reclaim ttl must fail");
    assert!(matches!(reclaim_negative, StoreError::InvalidValue(_)));
    let renew_over_max = store
        .renew_claim_at("claim", Some(MAX_LEASE_TTL_SECS + 1), 1_000)
        .expect_err("over-max renew ttl must fail");
    assert!(matches!(renew_over_max, StoreError::InvalidValue(_)));

    let task = store
        .get_task("route:0")
        .expect("get task")
        .expect("task exists");
    assert_eq!(task.status, TaskStatus::Pending);
    assert_eq!(task.claim_id, None);
}
#[test]
fn custom_lease_ttl_is_honoured_by_stale_claims_and_reclaim() {
    let (_dir, mut store) = open_temp_store();
    store
        .enqueue_task(&Task::pending("route:0", TaskKind::Route, "GET /0"))
        .expect("enqueue");

    let claim = store
        .claim_batch_at(Some(TaskKind::Route), 1, 60, 1_000)
        .expect("claim with 60s lease");
    assert_eq!(claim.tasks.len(), 1);
    let claimed_id = claim.tasks[0].id.clone();
    assert_eq!(claim.tasks[0].lease_secs, 60);

    // A later caller using the default 300s lease must still honour the
    // row's persisted 60s lease: not stale at +59s.
    let early = store
        .claim_batch_at(Some(TaskKind::Route), 2, 300, 1_059)
        .expect("early claim");
    assert!(early.tasks.is_empty());
    assert_eq!(
        store
            .reclaim_stale_claims_at(300, 1_059)
            .expect("early reclaim"),
        0
    );

    // At +60s the 60s lease is stale even with a 300s caller lease.
    let expired = store
        .claim_batch_at(Some(TaskKind::Route), 2, 300, 1_060)
        .expect("reclaim custom lease");
    assert_eq!(expired.tasks.len(), 1);
    assert_eq!(expired.tasks[0].id, claimed_id);
    assert_ne!(expired.claim_id, claim.claim_id);
    assert_eq!(expired.tasks[0].lease_secs, 300);

    // Explicit reclaim uses the persisted per-row lease as well.
    let (_dir2, mut store2) = open_temp_store();
    store2
        .enqueue_task(&Task::pending("route:1", TaskKind::Route, "GET /1"))
        .expect("enqueue second");
    let other = store2
        .claim_batch_at(Some(TaskKind::Route), 1, 60, 2_000)
        .expect("claim second with 60s lease");
    assert_eq!(other.tasks.len(), 1);
    assert_eq!(
        store2
            .reclaim_stale_claims_at(300, 2_059)
            .expect("early reclaim second"),
        0
    );
    assert_eq!(
        store2
            .reclaim_stale_claims_at(300, 2_060)
            .expect("stale reclaim second"),
        1
    );
    let reclaimed = store2
        .get_task(&other.tasks[0].id)
        .expect("get second")
        .expect("second exists");
    assert_eq!(reclaimed.status, TaskStatus::Pending);
    assert_eq!(reclaimed.claimed_at, None);
    assert_eq!(reclaimed.lease_secs, DEFAULT_LEASE_TTL_SECS);
}
#[test]
fn stage_fragment_refreshes_claim_lease_with_persisted_ttl() {
    let (_dir, mut store) = open_temp_store();
    let task_id = "route:POST /api/runs";
    let other_id = "route:POST /api/other";
    store
        .enqueue_task(&Task::pending(task_id, TaskKind::Route, "POST /api/runs"))
        .expect("enqueue");
    store
        .enqueue_task(&Task::pending(other_id, TaskKind::Route, "POST /api/other"))
        .expect("enqueue");
    let batch = store
        .claim_batch_at(Some(TaskKind::Route), 2, 120, 1_000)
        .expect("claim");
    assert_eq!(batch.tasks.len(), 2);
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

    let outcome = store
        .stage_fragment_at(&fragment, &drops, task_id, &batch.claim_id, 1_100)
        .expect("stage at +100s");
    assert_eq!(outcome.lease_expires_at, format_timestamp(1_220));
    let still_claimed = store
        .get_task(task_id)
        .expect("get task")
        .expect("task exists");
    assert_eq!(still_claimed.status, TaskStatus::Claimed);
    assert_eq!(
        still_claimed.claimed_at.as_deref(),
        Some(format_timestamp(1_100).as_str())
    );
    assert_eq!(still_claimed.lease_secs, 120);
    // Co-claimed batch rows are also refreshed under the same claim id.
    let sibling = store
        .get_task(other_id)
        .expect("get sibling")
        .expect("sibling exists");
    assert_eq!(
        sibling.claimed_at.as_deref(),
        Some(format_timestamp(1_100).as_str())
    );

    // The original expiry (+1120s) no longer reclaims the task; the new
    // expiry (+1220s) does.
    assert!(
        store
            .claim_batch_at(Some(TaskKind::Route), 2, 300, 1_199)
            .expect("before refreshed expiry")
            .tasks
            .is_empty()
    );
    let reclaimed = store
        .claim_batch_at(Some(TaskKind::Route), 2, 300, 1_220)
        .expect("at refreshed expiry");
    assert_eq!(reclaimed.tasks.len(), 2);
}
#[test]
fn submit_fragment_refreshes_lease_expiry_and_returns_it() {
    let (_dir, mut store) = open_temp_store();
    let task_id = "schema:RunSummary";
    store
        .enqueue_task(&Task::pending(task_id, TaskKind::Schema, "RunSummary"))
        .expect("enqueue");
    let batch = store.claim_batch_at(None, 1, 120, 1_000).expect("claim");
    let fragment = VerifiedFragment {
        task_id: task_id.to_owned(),
        kind: "schema".to_owned(),
        target_key: "RunSummary".to_owned(),
        fragment_json: r#"{"kind":"schema"}"#.to_owned(),
        evidence_json: r#"{"kept":[]}"#.to_owned(),
        kept_element_count: 1,
        updated_at: format_timestamp(1_100),
        verified_commit: String::new(),
        nasca_version: String::new(),
        verified_at: String::new(),
    };
    let outcome = store
        .submit_fragment_at(&fragment, &[], task_id, &batch.claim_id, 1_100)
        .expect("submit at +100s");
    assert_eq!(outcome.lease_expires_at, format_timestamp(1_220));
    assert_eq!(outcome.drops_appended, 0);
    let done = store
        .get_task(task_id)
        .expect("get task")
        .expect("task exists");
    assert_eq!(done.status, TaskStatus::Done);
}
#[test]
fn renew_claim_refreshes_tasks_and_validates_active_claim() {
    let (_dir, mut store) = open_temp_store();
    store
        .enqueue_task(&Task::pending("schema:A", TaskKind::Schema, "A"))
        .expect("enqueue A");
    store
        .enqueue_task(&Task::pending("schema:B", TaskKind::Schema, "B"))
        .expect("enqueue B");
    let batch = store
        .claim_batch_at(Some(TaskKind::Schema), 2, 300, 1_000)
        .expect("claim");
    assert_eq!(batch.tasks.len(), 2);

    let renewal = store
        .renew_claim_at(&batch.claim_id, Some(120), 1_050)
        .expect("renew claim");
    assert_eq!(renewal.claim_id, batch.claim_id);
    assert_eq!(renewal.task_ids, vec!["schema:A", "schema:B"]);
    assert_eq!(renewal.claimed_at, format_timestamp(1_050));
    assert_eq!(renewal.lease_ttl_secs, 120);
    assert_eq!(renewal.lease_expires_at, format_timestamp(1_170));
    let task = store
        .get_task("schema:A")
        .expect("get A")
        .expect("A exists");
    assert_eq!(
        task.claimed_at.as_deref(),
        Some(format_timestamp(1_050).as_str())
    );
    assert_eq!(task.lease_secs, 120);

    // Renewal without a new lease keeps the persisted 120s lease.
    let keep = store
        .renew_claim_at(&batch.claim_id, None, 1_100)
        .expect("renew keep lease");
    assert_eq!(keep.lease_ttl_secs, 120);
    assert_eq!(keep.lease_expires_at, format_timestamp(1_220));
    assert!(
        store
            .claim_batch_at(Some(TaskKind::Schema), 2, 300, 1_219)
            .expect("before expiry")
            .tasks
            .is_empty()
    );
    let reclaimed = store
        .claim_batch_at(Some(TaskKind::Schema), 2, 300, 1_220)
        .expect("at expiry");
    assert_eq!(reclaimed.tasks.len(), 2);

    // The old claim id no longer renews after reclaim.
    let err = store
        .renew_claim_at(&batch.claim_id, None, 1_221)
        .expect_err("reclaimed claim");
    assert!(matches!(
        err,
        StoreError::ClaimNotActive { ref claim_id } if claim_id == &batch.claim_id
    ));
    let unknown = store
        .renew_claim_at("claim-does-not-exist", None, 1_221)
        .expect_err("unknown claim");
    assert!(matches!(unknown, StoreError::ClaimNotActive { .. }));

    // An expired lease that has not been reclaimed yet is also inactive
    // for renewal.
    store
        .enqueue_task(&Task::pending("schema:C", TaskKind::Schema, "C"))
        .expect("enqueue C");
    let expiring = store
        .claim_batch_at(Some(TaskKind::Schema), 1, 60, 2_000)
        .expect("claim C");
    assert_eq!(
        store
            .renew_claim_at(&expiring.claim_id, None, 2_059)
            .expect("renew before expiry")
            .lease_ttl_secs,
        60
    );
    let expired = store
        .renew_claim_at(&expiring.claim_id, Some(300), 2_119)
        .expect_err("expired claim cannot renew");
    assert!(matches!(expired, StoreError::ClaimNotActive { .. }));
}
