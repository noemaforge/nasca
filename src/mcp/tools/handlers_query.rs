//! Handlers for report, explain, operation, schema, usage, and citation queries.

use super::*;

/// `nasca_report`: read the workspace scorecard.
pub fn run_report(configured_root: &Path, _args: &ReportArgs) -> Result<Report, ToolError> {
    let app = open_existing_workspace(configured_root)?;
    app.report().map_err(ToolError::from)
}

/// `nasca_explain`: explain stored provenance for one target.
pub fn run_explain(configured_root: &Path, args: &ExplainArgs) -> Result<Explanation, ToolError> {
    let mut query = ExplainQuery::new(args.target.clone());
    if let Some(kind) = args.kind.as_deref() {
        let kind = crate::cli::commands::parse_element_kind(kind)
            .map_err(|message| ToolError::new("invalid_arguments", message))?;
        query = query.with_element_kind(kind);
    }
    let app = open_existing_workspace(configured_root)?;
    app.explain(&query).map_err(ToolError::from)
}

/// Validate a bounded query limit: zero is rejected, larger values are
/// clamped to [`MAX_QUERY_LIMIT`] so one call can never return unbounded output.
pub(super) fn bounded_query_limit(limit: usize) -> Result<usize, ToolError> {
    if limit == 0 {
        return Err(ToolError::new(
            "invalid_arguments",
            "limit must be at least 1",
        ));
    }
    Ok(limit.min(MAX_QUERY_LIMIT))
}

/// Trim an optional filter, treating blank text as omitted.
pub(super) fn filter_text(value: Option<&String>) -> Option<String> {
    value
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// `nasca_find_operation`: search stored route tasks and verified route
/// fragments (read-only).
pub fn run_find_operation(
    configured_root: &Path,
    args: &FindOperationArgs,
) -> Result<OperationSearchResult, ToolError> {
    let query = FindOperationQuery {
        text: filter_text(args.query.as_ref()),
        method: filter_text(args.method.as_ref()),
        path: filter_text(args.path.as_ref()),
        pattern: filter_text(args.pattern.as_ref()),
        handler: filter_text(args.handler.as_ref()),
        summary: filter_text(args.summary.as_ref()),
        tag: filter_text(args.tag.as_ref()),
        service: filter_text(args.service.as_ref()),
        limit: bounded_query_limit(args.limit)?,
        offset: args.offset,
    };
    let app = open_existing_workspace(configured_root)?;
    crate::query::find_operations(&app, &query).map_err(ToolError::from)
}

/// `nasca_impact`: find dependents of a pointer, task, schema, route, or file
/// (read-only over stored state).
pub fn run_impact(configured_root: &Path, args: &ImpactArgs) -> Result<ImpactResult, ToolError> {
    if args.target.trim().is_empty() {
        return Err(ToolError::new(
            "invalid_arguments",
            "target must not be empty",
        ));
    }
    if args.line == Some(0) {
        return Err(ToolError::new(
            "invalid_arguments",
            "line must be at least 1",
        ));
    }
    let query = ImpactQuery {
        target: args.target.clone(),
        line: args.line,
        limit: bounded_query_limit(args.limit)?,
        offset: args.offset,
    };
    let app = open_existing_workspace(configured_root)?;
    crate::query::impact(&app, &query).map_err(ToolError::from)
}

/// `nasca_unknowns`: list what stored state still cannot determine (read-only).
pub fn run_unknowns(
    configured_root: &Path,
    args: &UnknownsArgs,
) -> Result<UnknownsResult, ToolError> {
    let query = UnknownsQuery {
        capability: filter_text(args.capability.as_ref()),
        subject: filter_text(args.subject.as_ref()),
        limit: bounded_query_limit(args.limit)?,
        offset: args.offset,
    };
    let app = open_existing_workspace(configured_root)?;
    crate::query::unknowns(&app, &query).map_err(ToolError::from)
}

/// `nasca_evidence`: read stored evidence, drops, and findings for one target
/// (read-only, no source reads).
pub fn run_evidence(
    configured_root: &Path,
    args: &EvidenceArgs,
) -> Result<EvidenceResult, ToolError> {
    if args.target.trim().is_empty() {
        return Err(ToolError::new(
            "invalid_arguments",
            "target must not be empty",
        ));
    }
    let element_kind = match args.kind.as_deref() {
        Some(kind) => Some(
            crate::cli::commands::parse_element_kind(kind)
                .map_err(|message| ToolError::new("invalid_arguments", message))?,
        ),
        None => None,
    };
    let query = EvidenceQuery {
        target: args.target.clone(),
        element_kind,
        limit: bounded_query_limit(args.limit)?,
        offset: args.offset,
    };
    let app = open_existing_workspace(configured_root)?;
    crate::query::evidence(&app, &query).map_err(ToolError::from)
}

/// `nasca_changes`: bounded contract change report between two committed
/// revisions (issue #107), read-only for the workspace.
pub fn run_changes(
    configured_root: &Path,
    args: &ChangesArgs,
) -> Result<ChangesQueryResult, ToolError> {
    let limit = bounded_query_limit(args.limit)?;
    let app = open_existing_workspace(configured_root)?;
    let pin = match app.store() {
        Some(store) => store
            .get_meta()?
            .map(|meta| meta.git_commit)
            .unwrap_or_default(),
        None => String::new(),
    };
    let from = filter_text(args.from.as_ref()).unwrap_or_else(|| pin.clone());
    if from.trim().is_empty() {
        return Err(ToolError::new(
            "invalid_arguments",
            "from is required when the workspace has no git pin; pass from or run nasca_init \
             in a git repository",
        ));
    }
    let to =
        filter_text(args.to.as_ref()).unwrap_or_else(|| crate::changes::DEFAULT_TO_REF.to_owned());
    let mut options = crate::changes::ChangesOptions::new(from, to);
    if let Some(spec) = filter_text(args.spec.as_ref()) {
        let _ = confine_relative_path(configured_root, &spec, "spec")?;
        options = options.with_spec(PathBuf::from(spec));
    }
    let report = crate::changes::run(configured_root, &options)
        .map_err(|err| ToolError::new(err.code(), err.to_string()))?;
    Ok(ChangesQueryResult::new(report, args.offset, limit))
}

/// `nasca_find_schema`: search stored schema tasks and verified schema
/// fragments (read-only).
pub fn run_find_schema(
    configured_root: &Path,
    args: &FindSchemaArgs,
) -> Result<SchemaSearchResult, ToolError> {
    let query = FindSchemaQuery {
        schema: filter_text(args.schema.as_ref()),
        property: filter_text(args.property.as_ref()),
        schema_type: filter_text(args.schema_type.as_ref()),
        format: filter_text(args.format.as_ref()),
        grade: filter_text(args.grade.as_ref()),
        observed: args.observed,
        limit: bounded_query_limit(args.limit)?,
        offset: args.offset,
    };
    let app = open_existing_workspace(configured_root)?;
    crate::query::find_schemas(&app, &query).map_err(ToolError::from)
}

/// Resolve the single schema/pointer/target spelling accepted by
/// `nasca_usages`.
pub(super) fn usage_target(args: &UsagesArgs) -> Result<String, ToolError> {
    let mut values = Vec::new();
    for value in [&args.schema, &args.pointer, &args.target] {
        if let Some(value) = filter_text(value.as_ref()) {
            values.push(value);
        }
    }
    values.sort();
    values.dedup();
    match values.len() {
        0 => Err(ToolError::new(
            "invalid_arguments",
            "one of schema, pointer, or target is required",
        )),
        1 => Ok(values.remove(0)),
        _ => Err(ToolError::new(
            "invalid_arguments",
            "pass only one of schema, pointer, or target",
        )),
    }
}

/// `nasca_usages`: find operations referencing a schema directly or
/// transitively through `$ref` chains (read-only).
pub fn run_usages(configured_root: &Path, args: &UsagesArgs) -> Result<UsagesResult, ToolError> {
    let target = usage_target(args)?;
    let query = UsagesQuery {
        target,
        limit: bounded_query_limit(args.limit)?,
        offset: args.offset,
    };
    let app = open_existing_workspace(configured_root)?;
    crate::query::usages(&app, &query).map_err(ToolError::from)
}

/// Resolve an optional line-range spelling from MCP arguments.
pub(super) fn citation_line_range(args: &CitationsArgs) -> Result<Option<(u32, u32)>, ToolError> {
    let mut range: Option<(u32, u32)> = None;
    if let Some(lines) = args.lines.as_deref() {
        let parsed = crate::query::parse_line_range(lines)
            .map_err(|message| ToolError::new("invalid_arguments", message))?;
        range = Some(parsed);
    }
    if args.line_start.is_some() || args.line_end.is_some() {
        if range.is_some() {
            return Err(ToolError::new(
                "invalid_arguments",
                "pass either lines or line_start/line_end, not both",
            ));
        }
        let (Some(start), Some(end)) = (args.line_start, args.line_end) else {
            return Err(ToolError::new(
                "invalid_arguments",
                "line_start and line_end must be provided together",
            ));
        };
        if start == 0 || end < start {
            return Err(ToolError::new(
                "invalid_arguments",
                "line range must start at 1 and end_line must be >= start_line",
            ));
        }
        range = Some((start, end));
    }
    if let Some(line) = args.line {
        if line == 0 {
            return Err(ToolError::new(
                "invalid_arguments",
                "line must be at least 1",
            ));
        }
        if range.is_some() {
            return Err(ToolError::new(
                "invalid_arguments",
                "pass either lines/line_start/line_end or line, not both",
            ));
        }
        range = Some((line, line));
    }
    Ok(range)
}

/// `nasca_citations`: find every kept evidence element citing a file and
/// optional line range (read-only; inverse of `nasca_evidence`).
pub fn run_citations(
    configured_root: &Path,
    args: &CitationsArgs,
) -> Result<CitationsResult, ToolError> {
    let file = args.file.trim();
    if file.is_empty() {
        return Err(ToolError::new(
            "invalid_arguments",
            "file must not be empty",
        ));
    }
    let range = citation_line_range(args)?;
    let query = CitationsQuery {
        file: file.to_owned(),
        line_start: range.map(|(start, _)| start),
        line_end: range.map(|(_, end)| end),
        limit: bounded_query_limit(args.limit)?,
        offset: args.offset,
    };
    let app = open_existing_workspace(configured_root)?;
    crate::query::citations(&app, &query).map_err(ToolError::from)
}
