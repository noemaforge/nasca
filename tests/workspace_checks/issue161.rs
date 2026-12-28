//! Regression tests for issue #161: exclusion-row collapsing made
//! `route_coverage.total` disagree with the true operation count.
//!
//! Found by python-ha full ingest of home-assistant/core: multiple excluded
//! operations collapsed into few task rows (adapter-level dedup) and some
//! views produced no row at all, so `route_coverage.total` understated the
//! route surface.
//!
//! The report layer reads stored state only (task rows), never re-running
//! discovery. It cannot recover operations an adapter collapsed before
//! recording any row; what it *can* do is count exclusions per canonical
//! `(Method, path)` route so every stored route-operation row is accounted
//! for exactly once:
//!
//! - a route task row and an exclusion row for the same canonical route count
//!   once (the route task wins, matching the completeness layer);
//! - multiple exclusion rows for the same canonical route count once (the
//!   first row wins);
//! - the remaining collapsed rows are surfaced as `route_coverage.unaccounted`
//!   so `total + unaccounted` equals the number of stored route-operation rows
//!   (route tasks plus non-test-code adapter exclusion rows);
//! - `test_code` exclusion rows are skipped sources, not operations, and never
//!   inflate coverage.

use crate::harness::write_repo;
use std::fs;
use std::path::Path;

use nasca::app::{App, Report, RequeuePayload, TaskPayload};
use nasca::io::store::{Store, Task, TaskKind, TaskStatus};

fn rewrite(repo: &Path, rel: &str, content: &str) {
    let path = repo.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(&path, content).expect("rewrite fixture");
}

/// Stored route-operation rows: `(route task rows, non-test-code exclusion
/// rows)`. This is the report's entire route-surface input.
fn stored_route_rows(app: &App) -> (usize, usize) {
    let tasks = app
        .store()
        .expect("store")
        .list_tasks(None, None)
        .expect("list tasks");
    let route_rows = tasks
        .iter()
        .filter(|task| task.kind == TaskKind::Route)
        .count();
    let exclusion_rows = tasks
        .iter()
        .filter(|task| {
            task.kind == TaskKind::Requeue
                && task.status == TaskStatus::Excluded
                && task.id.starts_with("exclude:")
                && task_requeue_reason(task).as_deref() != Some("test_code")
        })
        .count();
    (route_rows, exclusion_rows)
}

fn task_requeue_reason(task: &Task) -> Option<String> {
    let raw = task.payload_json.as_deref()?;
    match TaskPayload::from_json(raw).ok()? {
        TaskPayload::Requeue(payload) => Some(payload.reason),
        _ => None,
    }
}

/// The report's own accounting invariant: every stored route-operation row is
/// either counted in `total` or surfaced in `unaccounted`.
fn assert_rows_add_up(report: &Report, app: &App) {
    let coverage = &report.route_coverage;
    let (route_rows, exclusion_rows) = stored_route_rows(app);
    assert_eq!(
        coverage.total,
        coverage.done + coverage.pending + coverage.claimed + coverage.excluded,
        "total must equal the sum of its status buckets"
    );
    assert_eq!(
        coverage.total + coverage.unaccounted,
        route_rows + exclusion_rows,
        "total + unaccounted must equal stored route-operation rows \
         (route rows {route_rows} + exclusion rows {exclusion_rows})"
    );
    assert_eq!(
        coverage.excluded,
        coverage.excluded_reasons.values().sum::<usize>(),
        "the excluded reason breakdown must sum to the excluded count"
    );
}

// ---------------------------------------------------------------------------
// 1. Multiple dynamic views collapse into one exclusion row (python-ha style)
// ---------------------------------------------------------------------------

/// Two views whose `extra_urls` is a computed/unresolvable value each serve
/// their static `url` and one dynamic path (4 AST operations total). The
/// adapter dedups the dynamic-path exclusions by canonical route key, so
/// discovery records 2 route rows and 1 exclusion row: the 3 stored rows are
/// all the report can see, and each is counted once.
const COLLAPSED_DYNAMIC_SOURCE: &str = r#"from homeassistant.components.http import HomeAssistantView

URLS_A = ["/api/alpha/extra"]
URLS_B = ["/api/beta/extra"]


class AlphaView(HomeAssistantView):
    url = "/api/alpha"
    extra_urls = URLS_A

    async def get(self, request):
        return None


class BetaView(HomeAssistantView):
    url = "/api/beta"
    extra_urls = URLS_B

    async def get(self, request):
        return None
"#;

#[test]
fn collapsed_dynamic_views_are_counted_once_per_stored_row() {
    let (_dir, repo) = write_repo(&[(
        "homeassistant/components/alpha.py",
        COLLAPSED_DYNAMIC_SOURCE,
    )]);
    let mut app = App::init(&repo).expect("init workspace");
    let summary = app.discover(&[]).expect("discover");

    // Upstream collapse: two views' dynamic extra URLs become one exclusion
    // entry for the shared canonical `GET /<dynamic-url>` key.
    assert_eq!(summary.routes_enqueued, 2);
    assert_eq!(summary.exclusions_by_reason.get("dynamic_url"), Some(&1));
    assert_eq!(summary.exclusions, 1);

    let report = app.report().expect("report");
    let coverage = &report.route_coverage;
    // 4 AST operations (2 static + 2 dynamic), 3 stored rows: the report
    // counts each stored row once and never invents the collapsed operation.
    assert_eq!(coverage.pending, 2);
    assert_eq!(coverage.excluded, 1);
    assert_eq!(coverage.unaccounted, 0);
    assert_eq!(coverage.total, 3);
    assert_eq!(coverage.excluded_reasons.get("dynamic_url"), Some(&1));
    assert_rows_add_up(&report, &app);
}

// ---------------------------------------------------------------------------
// 2. A route task row and an exclusion row for the same canonical key
// ---------------------------------------------------------------------------

const PLACEHOLDER_METHODS_MISSING: &str = r#"from homeassistant.components.http import HomeAssistantView


class NotesView(HomeAssistantView):
    url = "/api/notes/{id}"
"#;

const PLACEHOLDER_METHODS_PRESENT: &str = r#"from homeassistant.components.http import HomeAssistantView


class NotesView(HomeAssistantView):
    url = "/api/notes/{note_id}"

    async def get(self, request):
        return None
"#;

#[test]
fn route_task_and_exclusion_for_same_canonical_key_count_once() {
    let (_dir, repo) = write_repo(&[(
        "homeassistant/components/notes.py",
        PLACEHOLDER_METHODS_MISSING,
    )]);
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("first discover");

    let first = app.report().expect("report after first discover");
    assert_eq!(first.route_coverage.excluded, 1);
    assert_eq!(
        first.route_coverage.excluded_reasons.get("missing_methods"),
        Some(&1)
    );
    assert_eq!(first.route_coverage.total, 1);
    assert_eq!(first.route_coverage.unaccounted, 0);

    // Re-discover after the view gained its handler and its placeholder was
    // respelled: the canonical key `GET /api/notes/{}` now has both a route
    // task row and the stale exclusion row from the first run.
    rewrite(
        &repo,
        "homeassistant/components/notes.py",
        PLACEHOLDER_METHODS_PRESENT,
    );
    let second_summary = app.discover(&[]).expect("second discover");
    assert_eq!(second_summary.routes_enqueued, 1);

    let report = app.report().expect("report after second discover");
    let coverage = &report.route_coverage;
    assert_eq!(coverage.pending, 1);
    assert_eq!(
        coverage.excluded, 0,
        "the stale exclusion row must not double-count the canonical route"
    );
    assert_eq!(coverage.unaccounted, 1);
    assert_eq!(coverage.total, 1);
    assert!(
        coverage.excluded_reasons.is_empty(),
        "{:?}",
        coverage.excluded_reasons
    );
    assert_rows_add_up(&report, &app);

    // The completeness layer applies the same canonical rule: the route task's
    // rows win, so the stale exclusion contributes no operation row.
    assert!(
        report
            .completeness
            .rows
            .iter()
            .all(|row| !(row.capability == "operation" && row.subject.starts_with("exclude:"))),
        "{:?}",
        report
            .completeness
            .rows
            .iter()
            .filter(|row| row.subject.starts_with("exclude:"))
            .collect::<Vec<_>>()
    );
}

// ---------------------------------------------------------------------------
// 3. Operations represented only as exclusions, collapsing onto one key
// ---------------------------------------------------------------------------

const LOGBOOK_DATETIME: &str = r#"from homeassistant.components.http import HomeAssistantView


class LogbookView(HomeAssistantView):
    url = "/api/logbook/{datetime}"
"#;

const LOGBOOK_DATE: &str = r#"from homeassistant.components.http import HomeAssistantView


class LogbookView(HomeAssistantView):
    url = "/api/logbook/{date}"
"#;

#[test]
fn exclusion_rows_with_the_same_canonical_key_count_once() {
    let (_dir, repo) = write_repo(&[("homeassistant/components/logbook.py", LOGBOOK_DATETIME)]);
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("first discover");

    // Respell the placeholder: the raw path (and therefore the exclusion task
    // id) changes while the canonical route key `/api/logbook/{}` does not.
    rewrite(&repo, "homeassistant/components/logbook.py", LOGBOOK_DATE);
    app.discover(&[]).expect("second discover");

    let tasks = app
        .store()
        .expect("store")
        .list_tasks(Some(TaskKind::Requeue), Some(TaskStatus::Excluded))
        .expect("list tasks");
    let exclusion_rows = tasks
        .iter()
        .filter(|task| task.id.starts_with("exclude:"))
        .count();
    assert_eq!(
        exclusion_rows, 2,
        "both raw spellings must be stored as separate rows"
    );

    let report = app.report().expect("report");
    let coverage = &report.route_coverage;
    assert_eq!(coverage.excluded, 1);
    assert_eq!(coverage.unaccounted, 1);
    assert_eq!(coverage.total, 1);
    assert_eq!(coverage.excluded_reasons.get("missing_methods"), Some(&1));
    assert_rows_add_up(&report, &app);

    // The completeness layer applies the same canonical rule: the first
    // exclusion row for `/api/logbook/{}` is the operation row, and the
    // duplicate raw spelling adds no second one.
    let operation_rows = report
        .completeness
        .rows
        .iter()
        .filter(|row| row.capability == "operation" && row.subject.starts_with("exclude:"))
        .count();
    assert_eq!(
        operation_rows, 1,
        "duplicate canonical exclusion rows must yield one operation row"
    );
}

// ---------------------------------------------------------------------------
// 4. test_code exclusions never inflate coverage
// ---------------------------------------------------------------------------

const TEST_CODE_SOURCE: &str = r#"from homeassistant.components.http import HomeAssistantView


class TestOnlyView(HomeAssistantView):
    url = "/api/test-only"

    async def get(self, request):
        return None
"#;

#[test]
fn test_code_exclusions_do_not_inflate_coverage() {
    let (_dir, repo) = write_repo(&[
        ("homeassistant/components/real.py", PRODUCTION_SOURCE),
        (
            "homeassistant/components/tests/test_only.py",
            TEST_CODE_SOURCE,
        ),
    ]);
    let mut app = App::init(&repo).expect("init workspace");
    let summary = app.discover(&[]).expect("discover");

    // Skipped test sources are reported by discovery but create no task rows.
    assert_eq!(summary.routes_enqueued, 1);
    assert_eq!(summary.exclusions_by_reason.get("test_code"), Some(&1));
    let report = app.report().expect("report");
    assert_eq!(report.route_coverage.total, 1);
    assert_eq!(report.route_coverage.pending, 1);
    assert_eq!(report.route_coverage.excluded, 0);
    assert_eq!(report.route_coverage.unaccounted, 0);
    assert_rows_add_up(&report, &app);

    // Defensive: even if a test_code row ever exists in the store, it is not
    // an API operation and must not inflate coverage or its reason breakdown.
    {
        let mut store = Store::open_workspace(&repo).expect("open store");
        let task_id = "exclude:GET homeassistant/components/tests/test_only.py";
        let payload = TaskPayload::Requeue(RequeuePayload::new(
            task_id,
            "GET homeassistant/components/tests/test_only.py",
            "test_code",
        ));
        let mut task = Task::pending(
            task_id,
            TaskKind::Requeue,
            "GET homeassistant/components/tests/test_only.py",
        );
        task.discovery_source = Some("adapter_static".to_owned());
        task.status = TaskStatus::Excluded;
        task.payload_json = Some(payload.to_json().expect("payload"));
        store.enqueue_task(&task).expect("seed test_code row");
    }

    let report = app.report().expect("report with seeded test_code row");
    let coverage = &report.route_coverage;
    assert_eq!(coverage.pending, 1);
    assert_eq!(coverage.excluded, 0);
    assert_eq!(coverage.unaccounted, 0);
    assert_eq!(coverage.total, 1);
    assert!(
        !coverage.excluded_reasons.contains_key("test_code"),
        "{:?}",
        coverage.excluded_reasons
    );
    assert_rows_add_up(&report, &app);
}

const PRODUCTION_SOURCE: &str = r#"from homeassistant.components.http import HomeAssistantView


class RealView(HomeAssistantView):
    url = "/api/real"

    async def get(self, request):
        return None
"#;

// ---------------------------------------------------------------------------
// 5. total + unaccounted equals the AST-enumerated operation count
// ---------------------------------------------------------------------------

const SHARED_MIXIN_SOURCE: &str = r#"class SharedMixin:
    async def get(self, request):
        return None
"#;

const SPLIT_VIEWS_SOURCE: &str = r#"from homeassistant.components.http import HomeAssistantView

from .base import SharedMixin


class GoodAView(HomeAssistantView):
    url = "/api/good/a"

    async def get(self, request):
        return None


class GoodBView(HomeAssistantView):
    url = "/api/good/b"

    async def get(self, request):
        return None


class SplitOneView(SharedMixin, HomeAssistantView):
    url = "/api/split/one"


class SplitTwoView(SharedMixin, HomeAssistantView):
    url = "/api/split/two"
"#;

#[test]
fn total_plus_unaccounted_equals_true_operation_count() {
    let (_dir, repo) = write_repo(&[
        ("homeassistant/components/base.py", SHARED_MIXIN_SOURCE),
        ("homeassistant/components/views.py", SPLIT_VIEWS_SOURCE),
    ]);
    let mut app = App::init(&repo).expect("init workspace");
    let summary = app.discover(&[]).expect("discover");

    // AST-enumerated operations: two self-contained GET views plus two views
    // whose GET handler is inherited from another file (real operations the
    // citation gate must exclude, each recorded as its own exclusion row).
    const TRUE_OPERATIONS: usize = 4;
    assert_eq!(summary.routes_enqueued, 2);
    assert_eq!(
        summary
            .exclusions_by_reason
            .get("operation_anchor_unavailable"),
        Some(&2)
    );

    let report = app.report().expect("report");
    let coverage = &report.route_coverage;
    assert_eq!(coverage.pending, 2);
    assert_eq!(coverage.excluded, 2);
    assert_eq!(coverage.unaccounted, 0);
    assert_eq!(
        coverage.total + coverage.unaccounted,
        TRUE_OPERATIONS,
        "every true operation has exactly one distinct canonical row"
    );
    assert_rows_add_up(&report, &app);
}

// ---------------------------------------------------------------------------
// 6. JSON shape: `unaccounted` is exposed and optional for old payloads
// ---------------------------------------------------------------------------

#[test]
fn route_coverage_json_exposes_unaccounted_and_accepts_missing_field() {
    let (_dir, repo) = write_repo(&[("homeassistant/components/real.py", PRODUCTION_FOR_JSON)]);
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let report = app.report().expect("report");
    let value = serde_json::to_value(&report).expect("serialize report");
    assert_eq!(value["route_coverage"]["unaccounted"], 0);
    assert_eq!(value["route_coverage"]["total"], 1);

    // A report payload written before `unaccounted` existed still deserializes.
    let legacy = serde_json::json!({
        "total": 2,
        "done": 1,
        "pending": 1,
        "claimed": 0,
        "excluded": 0,
        "excluded_reasons": {},
    });
    let coverage: nasca::app::RouteCoverage =
        serde_json::from_value(legacy).expect("legacy route coverage");
    assert_eq!(coverage.total, 2);
    assert_eq!(coverage.unaccounted, 0);
}

const PRODUCTION_FOR_JSON: &str = r#"from homeassistant.components.http import HomeAssistantView


class RealView(HomeAssistantView):
    url = "/api/real"

    async def get(self, request):
        return None
"#;
