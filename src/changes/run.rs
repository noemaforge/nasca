use super::diff::{SpecView, native_diff};
use super::evidence::attach_evidence;
use super::load::{
    LoadedSide, Scratch, Side, load_plain_side, load_side, normalize_relative, read_blob,
    resolve_ref, validate_spec_path, working_tree_dirty,
};
use super::port::build_port_report;
use super::report::ChangeReport;
use super::types::{
    ChangeProfile, ChangeSummary, ChangesError, ChangesOptions, ENGINE_NASCA, ENGINE_VIMANAM,
    ReportMode, RevisionInfo, Sides,
};
use super::vimanam::try_vimanam_diff;
use crate::io::git_repo::GitRepo;
use std::fs;
use std::path::Path;

/// Run a change report for `repo_root`.
///
/// Plain-files mode (`--spec-a`/`--spec-b`) ignores `repo_root` and never runs
/// git or creates scratch worktrees; git mode compares committed revisions.
pub fn run(repo_root: &Path, options: &ChangesOptions) -> Result<ChangeReport, ChangesError> {
    if options.profile == ChangeProfile::Standard
        && let Some(dir) = &options.briefs
    {
        return Err(ChangesError::Briefs {
            path: dir.join("manifest.json"),
            message: "--briefs requires --profile port".to_owned(),
        });
    }
    if options.port_source.is_some()
        && (options.profile == ChangeProfile::Standard || !options.is_plain())
    {
        return Err(ChangesError::PlainOptions {
            detail: "--port-source requires --profile port with --spec-a/--spec-b".to_owned(),
        });
    }
    if options.is_plain() {
        return run_plain(options);
    }
    let repo_root = fs::canonicalize(repo_root)?;
    // Resolve the repository once (issue #153): a tracked subdirectory reads
    // its own subtree of the enclosing repository's commits; an untracked
    // root is refused instead of reading the enclosing repository.
    let repo = GitRepo::for_root(&repo_root).map_err(ChangesError::RepoRootUntracked)?;
    let from_commit = resolve_ref(&repo, &options.from)?;
    let to_commit = resolve_ref(&repo, &options.to)?;
    // An unindexed root is compared only when one side contains it
    // (`RepoScope.lean`, `unindexed_reads_only_revisions_with_root`).
    repo.admit_diff(&from_commit, &to_commit)
        .map_err(ChangesError::RepoRootUntracked)?;
    let mut warnings = Vec::new();
    if working_tree_dirty(&repo)? {
        warnings.push(
            "working tree has uncommitted changes; only committed revisions are compared"
                .to_owned(),
        );
    }

    if let Some(spec) = &options.spec {
        validate_spec_path(spec)?;
        let spec = normalize_relative(spec);
        let from_present = read_blob(&repo, &from_commit, &spec)?.is_some();
        let to_present = read_blob(&repo, &to_commit, &spec)?.is_some();
        if !from_present && !to_present {
            return Err(ChangesError::SpecPath {
                path: spec,
                detail: "does not exist at either revision".to_owned(),
            });
        }
    }

    // Only assembly needs scratch worktrees; --spec mode is read-only and
    // must work in a read-only repository.
    let mut scratch = if options.spec.is_none() {
        Some(Scratch::new(&repo_root, &repo)?)
    } else {
        None
    };
    let from_side = load_side(
        &repo_root,
        &repo,
        scratch.as_mut(),
        Side::From,
        &options.from,
        &from_commit,
        options,
        &mut warnings,
    )?;
    let to_side = load_side(
        &repo_root,
        &repo,
        scratch.as_mut(),
        Side::To,
        &options.to,
        &to_commit,
        options,
        &mut warnings,
    )?;
    let from_info = RevisionInfo {
        reference: options.from.clone(),
        commit: from_commit,
    };
    let to_info = RevisionInfo {
        reference: options.to.clone(),
        commit: to_commit,
    };
    let spec_path = options
        .spec
        .as_ref()
        .map(|path| path.to_string_lossy().into_owned());
    compare_loaded(
        options,
        from_side,
        to_side,
        from_info,
        to_info,
        ReportMode::Git,
        spec_path,
        warnings,
    )
}

fn run_plain(options: &ChangesOptions) -> Result<ChangeReport, ChangesError> {
    let spec_a = options
        .spec_a
        .as_ref()
        .ok_or_else(|| ChangesError::PlainOptions {
            detail: "both --spec-a and --spec-b are required".to_owned(),
        })?;
    let spec_b = options
        .spec_b
        .as_ref()
        .ok_or_else(|| ChangesError::PlainOptions {
            detail: "both --spec-a and --spec-b are required".to_owned(),
        })?;
    if options.spec.is_some() {
        return Err(ChangesError::PlainOptions {
            detail: "--spec cannot be combined with --spec-a/--spec-b".to_owned(),
        });
    }
    let mut warnings = Vec::new();
    let load_fingerprint = options.profile == ChangeProfile::Port;
    let from_side = load_plain_side(
        spec_a,
        options.evidence_a.as_deref(),
        load_fingerprint,
        &mut warnings,
    )?;
    let to_side = load_plain_side(
        spec_b,
        options.evidence_b.as_deref(),
        load_fingerprint,
        &mut warnings,
    )?;
    let from_sha = from_side.info.spec_sha256.clone().unwrap_or_default();
    let to_sha = to_side.info.spec_sha256.clone().unwrap_or_default();
    let from_info = RevisionInfo {
        reference: spec_a.to_string_lossy().into_owned(),
        commit: from_sha,
    };
    let to_info = RevisionInfo {
        reference: spec_b.to_string_lossy().into_owned(),
        commit: to_sha,
    };
    compare_loaded(
        options,
        from_side,
        to_side,
        from_info,
        to_info,
        ReportMode::Plain,
        None,
        warnings,
    )
}

#[allow(clippy::too_many_arguments)]
fn compare_loaded(
    options: &ChangesOptions,
    mut from_side: LoadedSide,
    mut to_side: LoadedSide,
    from_info: RevisionInfo,
    to_info: RevisionInfo,
    mode: ReportMode,
    spec_path: Option<String>,
    warnings: Vec<String>,
) -> Result<ChangeReport, ChangesError> {
    // The port gate reports the port's malformed entries itself.
    let port = options.profile == ChangeProfile::Port;
    let unreadable = [
        from_side.evidence_unreadable.take(),
        to_side.evidence_unreadable.take().filter(|_| !port),
    ];
    if let Some(err) = unreadable.into_iter().flatten().next() {
        return Err(err);
    }
    match options.profile {
        ChangeProfile::Standard => build_standard_report(
            options, from_side, to_side, from_info, to_info, mode, spec_path, warnings,
        ),
        ChangeProfile::Port => build_port_report(
            options, from_side, to_side, from_info, to_info, mode, spec_path, warnings,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_standard_report(
    options: &ChangesOptions,
    from_side: LoadedSide,
    to_side: LoadedSide,
    from_info: RevisionInfo,
    to_info: RevisionInfo,
    mode: ReportMode,
    spec_path: Option<String>,
    mut warnings: Vec<String>,
) -> Result<ChangeReport, ChangesError> {
    let from_view = SpecView::new(&from_side.spec);
    let to_view = SpecView::new(&to_side.spec);

    let native = native_diff(&from_view, &to_view);
    let mut engine = ENGINE_NASCA;
    let mut vimanam_version = None;
    let (mut changes, operations) = match try_vimanam_diff(
        options,
        &from_side,
        &to_side,
        &from_view,
        &to_view,
        &mut warnings,
    )? {
        Some(mapped) => {
            engine = ENGINE_VIMANAM;
            vimanam_version = Some(mapped.version);
            (mapped.changes, mapped.operations)
        }
        None => (native.changes, native.operations),
    };

    for change in &mut changes {
        attach_evidence(
            change,
            &from_side.evidence,
            &to_side.evidence,
            &from_view,
            &to_view,
        );
    }

    let mut report = ChangeReport {
        from: from_info,
        to: to_info,
        spec_path,
        mode,
        profile: ChangeProfile::Standard,
        engine: engine.to_owned(),
        vimanam_version,
        summary: ChangeSummary {
            operations_added: operations.added,
            operations_removed: operations.removed,
            operations_changed: operations.changed,
            ..ChangeSummary::default()
        },
        sides: Sides {
            from: from_side.info,
            to: to_side.info,
        },
        changes,
        port_gate: None,
        warnings,
    };
    report.finalize();
    Ok(report)
}
