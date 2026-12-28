use super::*;
fn parse_repo_path(value: &Value) -> RepoPath {
    parse_vec(value, "Path", |part| {
        expect_str(part, "path component").to_owned()
    })
}
fn encode_repo_path(path: &RepoPath) -> Value {
    json!(path)
}
fn parse_opt_repo_path(value: &Value) -> Option<RepoPath> {
    (!value.is_null()).then(|| parse_repo_path(value))
}
fn encode_opt_repo_path(path: &Option<RepoPath>) -> Value {
    path.as_ref().map_or(Value::Null, encode_repo_path)
}
fn parse_root_facts(value: &Value) -> RootFacts {
    let object = expect_object(value, "RootFacts");
    RootFacts {
        git_runs: expect_bool(get(object, "gitRuns", "RootFacts"), "RootFacts.gitRuns"),
        inside_work_tree: expect_bool(
            get(object, "insideWorkTree", "RootFacts"),
            "RootFacts.insideWorkTree",
        ),
        path_prefix: parse_opt_repo_path(get(object, "pathPrefix", "RootFacts")),
        track: match expect_str(get(object, "track", "RootFacts"), "RootFacts.track") {
            "tracked" => TrackProbe::Tracked,
            "gitlink" => TrackProbe::Gitlink,
            "untracked" => TrackProbe::Untracked,
            "failed" => TrackProbe::Failed,
            other => panic!("unknown TrackProbe {other:?}"),
        },
        ignored: expect_bool(get(object, "ignored", "RootFacts"), "RootFacts.ignored"),
    }
}
fn parse_location(value: &Value) -> Location {
    if let Some(name) = value.as_str() {
        return match name {
            "ownRepo" => Location::OwnRepo,
            "noRepo" => Location::NoRepo,
            "gitUnavailable" => Location::GitUnavailable,
            other => panic!("unknown Location {other:?}"),
        };
    }
    let parts = expect_array(value, "Location");
    assert_eq!(parts.len(), 2, "Location constructor has one field");
    let prefix = parse_repo_path(&parts[1]);
    match expect_str(&parts[0], "Location constructor") {
        "trackedSubdir" => Location::TrackedSubdir(prefix),
        "unindexedSubdir" => Location::UnindexedSubdir(prefix),
        "ignoredInsideRepo" => Location::IgnoredInsideRepo(prefix),
        "uninitializedSubmodule" => Location::UninitializedSubmodule(prefix),
        "trackingUnknown" => Location::TrackingUnknown(prefix),
        other => panic!("unknown Location {other:?}"),
    }
}
fn encode_location(location: &Location) -> Value {
    match location {
        Location::OwnRepo => json!("ownRepo"),
        Location::TrackedSubdir(prefix) => json!(["trackedSubdir", prefix]),
        Location::UnindexedSubdir(prefix) => json!(["unindexedSubdir", prefix]),
        Location::IgnoredInsideRepo(prefix) => json!(["ignoredInsideRepo", prefix]),
        Location::UninitializedSubmodule(prefix) => {
            json!(["uninitializedSubmodule", prefix])
        }
        Location::TrackingUnknown(prefix) => json!(["trackingUnknown", prefix]),
        Location::NoRepo => json!("noRepo"),
        Location::GitUnavailable => json!("gitUnavailable"),
    }
}
fn parse_read_target(value: &Value) -> ReadTarget {
    if let Some(name) = value.as_str() {
        assert_eq!(name, "workTree", "unknown ReadTarget {name:?}");
        return ReadTarget::WorkTree;
    }
    let parts = expect_array(value, "ReadTarget");
    match expect_str(&parts[0], "ReadTarget constructor") {
        "revision" => ReadTarget::Revision {
            has_root: expect_bool(&parts[1], "ReadTarget.revision"),
        },
        "diff" => ReadTarget::Diff {
            from_has_root: expect_bool(&parts[1], "ReadTarget.diff from"),
            to_has_root: expect_bool(&parts[2], "ReadTarget.diff to"),
        },
        other => panic!("unknown ReadTarget {other:?}"),
    }
}
fn refusal_name(reason: Refusal) -> &'static str {
    match reason {
        Refusal::Ignored => "ignored",
        Refusal::NotInIndex => "notInIndex",
        Refusal::AbsentFromRevision => "absentFromRevision",
        Refusal::UninitializedSubmodule => "uninitializedSubmodule",
        Refusal::TrackingUnknown => "trackingUnknown",
    }
}
fn parse_read_scope(value: &Value) -> ReadScope {
    if let Some(name) = value.as_str() {
        assert_eq!(name, "noRepository", "unknown ReadScope {name:?}");
        return ReadScope::NoRepository;
    }
    let parts = expect_array(value, "ReadScope");
    match expect_str(&parts[0], "ReadScope constructor") {
        "scoped" => ReadScope::Scoped(parse_repo_path(&parts[1])),
        "refuse" => {
            let name = expect_str(&parts[1], "Refusal");
            let reason = [
                Refusal::Ignored,
                Refusal::NotInIndex,
                Refusal::AbsentFromRevision,
                Refusal::UninitializedSubmodule,
                Refusal::TrackingUnknown,
            ]
            .into_iter()
            .find(|reason| refusal_name(*reason) == name)
            .unwrap_or_else(|| panic!("unknown Refusal {name:?}"));
            ReadScope::Refuse(reason)
        }
        other => panic!("unknown ReadScope {other:?}"),
    }
}
fn encode_read_scope(scope: &ReadScope) -> Value {
    match scope {
        ReadScope::Scoped(prefix) => json!(["scoped", prefix]),
        ReadScope::Refuse(reason) => json!(["refuse", refusal_name(*reason)]),
        ReadScope::NoRepository => json!("noRepository"),
    }
}
fn parse_prefix_path(value: &Value, what: &str) -> (RepoPath, RepoPath) {
    let object = expect_object(value, what);
    (
        parse_repo_path(get(object, "pathPrefix", what)),
        parse_repo_path(get(object, "path", what)),
    )
}
fn parse_query_mode(value: &Value) -> QueryMode {
    match expect_str(value, "QueryMode") {
        "file" => QueryMode::File,
        "changed" => QueryMode::Changed,
        other => panic!("unknown QueryMode {other:?}"),
    }
}
fn parse_base_location(value: &Value) -> BaseLocation {
    match expect_str(value, "BaseLocation") {
        "found" => BaseLocation::Found,
        "fileMissing" => BaseLocation::FileMissing,
        "rangeInvalid" => BaseLocation::RangeInvalid,
        other => panic!("unknown BaseLocation {other:?}"),
    }
}
fn base_location_name(location: BaseLocation) -> &'static str {
    match location {
        BaseLocation::Found => "found",
        BaseLocation::FileMissing => "fileMissing",
        BaseLocation::RangeInvalid => "rangeInvalid",
    }
}
fn parse_claim_facts(value: &Value) -> ClaimFacts {
    let object = expect_object(value, "ClaimFacts");
    ClaimFacts {
        passes_filter: expect_bool(
            get(object, "passesFilter", "ClaimFacts"),
            "ClaimFacts.passesFilter",
        ),
        rev_comparable: expect_bool(
            get(object, "revComparable", "ClaimFacts"),
            "ClaimFacts.revComparable",
        ),
        at_base: parse_base_location(get(object, "atBase", "ClaimFacts")),
        direct: expect_bool(get(object, "direct", "ClaimFacts"), "ClaimFacts.direct"),
        nearby: expect_bool(get(object, "nearby", "ClaimFacts"), "ClaimFacts.nearby"),
    }
}
fn claim_status_name(status: ClaimStatus) -> &'static str {
    match status {
        ClaimStatus::Filtered => "filtered",
        ClaimStatus::Matched => "matched",
        ClaimStatus::NotComparable => "notComparable",
        ClaimStatus::NotFound => "notFound",
        ClaimStatus::Direct => "direct",
        ClaimStatus::Nearby => "nearby",
        ClaimStatus::Unchanged => "unchanged",
    }
}
fn parse_claim_status(value: &Value) -> ClaimStatus {
    match expect_str(value, "ClaimStatus") {
        "filtered" => ClaimStatus::Filtered,
        "matched" => ClaimStatus::Matched,
        "notComparable" => ClaimStatus::NotComparable,
        "notFound" => ClaimStatus::NotFound,
        "direct" => ClaimStatus::Direct,
        "nearby" => ClaimStatus::Nearby,
        "unchanged" => ClaimStatus::Unchanged,
        other => panic!("unknown ClaimStatus {other:?}"),
    }
}
fn encode_claim_summary(summary: &ClaimSummary) -> Value {
    json!({
        "checked": summary.checked,
        "matched": summary.matched,
        "direct": summary.direct,
        "nearby": summary.nearby,
        "notComparable": summary.not_comparable,
        "notFound": summary.not_found,
        "unchanged": summary.unchanged,
        "filtered": summary.filtered,
    })
}
fn parse_claim_summary(value: &Value) -> ClaimSummary {
    let object = expect_object(value, "Summary");
    let count = |key: &str| {
        usize::try_from(expect_u64(get(object, key, "Summary"), key)).expect("count fits")
    };
    ClaimSummary {
        checked: count("checked"),
        matched: count("matched"),
        direct: count("direct"),
        nearby: count("nearby"),
        not_comparable: count("notComparable"),
        not_found: count("notFound"),
        unchanged: count("unchanged"),
        filtered: count("filtered"),
    }
}
fn parse_cited(value: &Value) -> Vec<Option<String>> {
    parse_vec(value, "cited extensions", parse_opt_string)
}
fn cited_refs(cited: &[Option<String>]) -> Vec<Option<&str>> {
    cited.iter().map(Option::as_deref).collect()
}
fn parse_cited_files(value: &Value) -> Vec<CitedFile<u64>> {
    parse_vec(value, "CitedFile list", |file| {
        let object = expect_object(file, "CitedFile");
        CitedFile {
            path: expect_u64(get(object, "path", "CitedFile"), "CitedFile.path"),
            extension: parse_opt_string(get(object, "extension", "CitedFile")),
        }
    })
}
fn parse_symbol_scan(value: &Value) -> (u64, Vec<CitedFile<u64>>, Vec<ScanEntry<u64>>) {
    let object = expect_object(value, "symbol scan input");
    (
        expect_u64(get(object, "limit", "symbol scan input"), "limit"),
        parse_cited_files(get(object, "cited", "symbol scan input")),
        parse_scan_entries(get(object, "entries", "symbol scan input")),
    )
}
fn parse_skip(value: &Value) -> Option<SkipReason> {
    match parse_opt_string(value)?.as_str() {
        "tooLarge" => Some(SkipReason::TooLarge),
        "binary" => Some(SkipReason::Binary),
        other => panic!("unknown SkipReason {other:?}"),
    }
}
fn encode_skip(skip: &Option<SkipReason>) -> Value {
    match skip {
        None => Value::Null,
        Some(SkipReason::TooLarge) => json!("tooLarge"),
        Some(SkipReason::Binary) => json!("binary"),
    }
}
fn parse_skip_counts(value: &Value) -> SkipCounts {
    let object = expect_object(value, "SkipCounts");
    SkipCounts {
        too_large: parse_usize(get(object, "tooLarge", "SkipCounts"), "tooLarge"),
        binary: parse_usize(get(object, "binary", "SkipCounts"), "binary"),
    }
}
fn encode_skip_counts(counts: SkipCounts) -> Value {
    json!({ "tooLarge": counts.too_large, "binary": counts.binary })
}
fn parse_search_answer(value: &Value) -> SearchAnswer<u64> {
    if value.is_string() {
        assert_eq!(expect_str(value, "SearchAnswer"), "absent");
        return SearchAnswer::Absent;
    }
    let object = expect_object(value, "SearchAnswer");
    match object.get("found") {
        Some(path) => SearchAnswer::Found(expect_u64(path, "SearchAnswer.found")),
        None => {
            SearchAnswer::Incomplete(parse_skip_counts(get(object, "incomplete", "SearchAnswer")))
        }
    }
}
fn encode_search_answer(answer: &SearchAnswer<u64>) -> Value {
    match answer {
        SearchAnswer::Found(path) => json!({ "found": path }),
        SearchAnswer::Absent => json!("absent"),
        SearchAnswer::Incomplete(skipped) => {
            json!({ "incomplete": encode_skip_counts(*skipped) })
        }
    }
}
fn parse_scan_entries(value: &Value) -> Vec<ScanEntry<u64>> {
    parse_vec(value, "ScanEntry list", |entry| {
        let object = expect_object(entry, "ScanEntry");
        ScanEntry {
            path: expect_u64(get(object, "path", "ScanEntry"), "ScanEntry.path"),
            extension: parse_opt_string(get(object, "extension", "ScanEntry")),
            size: expect_u64(get(object, "size", "ScanEntry"), "ScanEntry.size"),
            has_nul: expect_bool(get(object, "hasNul", "ScanEntry"), "ScanEntry.hasNul"),
            symbol_in_code: expect_bool(
                get(object, "symbolInCode", "ScanEntry"),
                "ScanEntry.symbolInCode",
            ),
        }
    })
}

pub(super) fn replay_arm(model: &str, rust_name: &str, cases: &[Value]) -> Option<usize> {
    let count = match (model, rust_name) {
        ("RepoScope", "classify") => replay(
            model,
            rust_name,
            cases,
            parse_root_facts,
            |facts| classify(&facts),
            parse_location,
            encode_location,
        ),
        ("RepoScope", "pinned_commit") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "pinnedCommit input");
                (
                    parse_location(get(object, "location", "pinnedCommit input")),
                    parse_opt_u64(
                        get(object, "head", "pinnedCommit input"),
                        "pinnedCommit.head",
                    ),
                )
            },
            |(location, head)| pinned_commit(&location, head),
            |value| parse_opt_u64(value, "pinnedCommit output"),
            |value| json!(value),
        ),
        ("RepoScope", "read_scope") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "readScope input");
                (
                    parse_location(get(object, "location", "readScope input")),
                    parse_read_target(get(object, "target", "readScope input")),
                )
            },
            |(location, target)| read_scope(&location, target),
            parse_read_scope,
            encode_read_scope,
        ),
        ("RepoScope", "to_git") => replay(
            model,
            rust_name,
            cases,
            |value| parse_prefix_path(value, "toGit input"),
            |(prefix, path)| to_git(&prefix, &path),
            parse_repo_path,
            encode_repo_path,
        ),
        ("RepoScope", "from_git") => replay(
            model,
            rust_name,
            cases,
            |value| parse_prefix_path(value, "fromGit input"),
            |(prefix, path)| from_git(&prefix, &path),
            parse_opt_repo_path,
            encode_opt_repo_path,
        ),
        ("RepoScope", "scope_paths") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "scopePaths input");
                (
                    parse_repo_path(get(object, "pathPrefix", "scopePaths input")),
                    parse_vec(
                        get(object, "paths", "scopePaths input"),
                        "scopePaths.paths",
                        parse_repo_path,
                    ),
                )
            },
            |(prefix, paths)| scope_paths(&prefix, &paths),
            |value| parse_vec(value, "scopePaths output", parse_repo_path),
            |paths| json!(paths),
        ),
        ("RepoScope", "read_path") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "readPath input");
                (
                    parse_location(get(object, "location", "readPath input")),
                    parse_read_target(get(object, "target", "readPath input")),
                    parse_repo_path(get(object, "path", "readPath input")),
                )
            },
            |(location, target, path)| read_path(&location, target, &path),
            parse_opt_repo_path,
            encode_opt_repo_path,
        ),
        ("ClaimScan", "locate_at_base") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "locateAtBase input");
                let number = |key: &str| {
                    parse_opt_u64(get(object, key, "locateAtBase input"), key)
                        .map(|number| u32::try_from(number).expect("line fits"))
                };
                (
                    number("lines"),
                    number("start").expect("start"),
                    number("stop").expect("stop"),
                )
            },
            |(lines, start, stop)| locate_at_base(lines, start, stop),
            parse_base_location,
            |location| json!(base_location_name(*location)),
        ),
        ("ClaimScan", "scan_skip") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "scanSkip input");
                (
                    expect_u64(get(object, "limit", "scanSkip input"), "limit"),
                    expect_u64(get(object, "size", "scanSkip input"), "size"),
                    expect_bool(get(object, "hasNul", "scanSkip input"), "hasNul"),
                )
            },
            |(limit, size, has_nul)| scan_skip(limit, size, has_nul),
            parse_skip,
            encode_skip,
        ),
        ("ClaimScan", "symbol_answer") => replay(
            model,
            rust_name,
            cases,
            parse_symbol_scan,
            |(limit, cited, entries)| symbol_answer(limit, &cited, &entries),
            parse_search_answer,
            encode_search_answer,
        ),
        ("ClaimScan", "snippet_search") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "snippetSearch input");
                (
                    expect_u64(get(object, "limit", "snippetSearch input"), "limit"),
                    expect_u64(get(object, "cited", "snippetSearch input"), "cited"),
                    parse_vec(
                        get(object, "entries", "snippetSearch input"),
                        "SnippetEntry list",
                        |entry| {
                            let object = expect_object(entry, "SnippetEntry");
                            let field = |key| get(object, key, "SnippetEntry");
                            SnippetEntry {
                                path: expect_u64(field("path"), "path"),
                                size: expect_u64(field("size"), "size"),
                                has_nul: expect_bool(field("hasNul"), "hasNul"),
                                has_snippet: expect_bool(field("hasSnippet"), "hasSnippet"),
                            }
                        },
                    ),
                )
            },
            |(limit, cited, entries)| snippet_search(limit, &cited, &entries),
            |value| {
                let object = expect_object(value, "SnippetSearch");
                SnippetSearch {
                    hits: parse_vec(get(object, "hits", "SnippetSearch"), "hits", |hit| {
                        expect_u64(hit, "hit")
                    }),
                    skipped: parse_skip_counts(get(object, "skipped", "SnippetSearch")),
                }
            },
            |search| {
                json!({
                    "hits": search.hits,
                    "skipped": encode_skip_counts(search.skipped),
                })
            },
        ),
        ("ClaimScan", "claim_status") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "claimStatus input");
                (
                    parse_query_mode(get(object, "mode", "claimStatus input")),
                    parse_claim_facts(get(object, "claim", "claimStatus input")),
                )
            },
            |(mode, claim)| claim_status(mode, claim),
            parse_claim_status,
            |status| json!(claim_status_name(*status)),
        ),
        ("ClaimScan", "summarize") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "summarize input");
                (
                    parse_query_mode(get(object, "mode", "summarize input")),
                    parse_vec(
                        get(object, "claims", "summarize input"),
                        "summarize.claims",
                        parse_claim_facts,
                    ),
                )
            },
            |(mode, claims)| summarize(mode, &claims),
            parse_claim_summary,
            encode_claim_summary,
        ),
        ("ClaimScan", "symbol_scan_eligible") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "symbolScanEligible input");
                (
                    parse_opt_string(get(object, "extension", "symbolScanEligible input")),
                    parse_cited(get(object, "cited", "symbolScanEligible input")),
                )
            },
            |(extension, cited)| symbol_scan_eligible(extension.as_deref(), &cited_refs(&cited)),
            |value| expect_bool(value, "symbolScanEligible output"),
            |value| json!(value),
        ),
        ("ClaimScan", "first_symbol_hit") => replay(
            model,
            rust_name,
            cases,
            parse_symbol_scan,
            |(limit, cited, entries)| first_symbol_hit(limit, &cited, &entries),
            |value| parse_opt_u64(value, "firstSymbolHit output"),
            |value| json!(value),
        ),
        _ => return None,
    };
    Some(count)
}
