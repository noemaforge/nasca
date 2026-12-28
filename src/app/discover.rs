use super::error::AppError;
use super::payload_types::{PayloadError, RequeuePayload, RouteTaskInput, SchemaTaskInput};
use super::refresh::{REASON_SOURCE_CHANGED, build_refresh_requeue_task, enum_members};
use super::report::{detected_anchor_rules, stored_route_candidate, task_schema_excluded_reason};
use super::task_builders::{
    TaskPayload, build_route_task, build_route_tasks, build_schema_task_with_exclusion,
    schema_index_from_verified_fragments,
};
use super::types::{DiscoverSummary, RegisterRouteInput, RegisterRouteResult};
use super::workspace::App;
use std::collections::{BTreeMap, BTreeSet};

use crate::adapters::fallback::{self, RegisterRouteRequest};
use crate::adapters::glob::MAX_BRACE_EXPANSIONS;
use crate::adapters::{
    AdapterRegistry, AdapterSchema, GlobPattern, REASON_UNREACHABLE_SCHEMA, RegistryDiscovery,
};
use crate::adapters::{DiscoverOptions, SchemaSelection};
use crate::core::discovery::{Candidate, DiscoverySource, Transport, merge_discovered};
use crate::io::citation_reader::CitationReader;
use crate::io::store::{StoreTx, Task, TaskKind, TaskStatus};

pub(super) fn parse_include_patterns(includes: &[String]) -> Result<Vec<GlobPattern>, AppError> {
    includes
        .iter()
        .map(|raw| {
            validate_glob_pattern(raw)?;
            Ok(GlobPattern::new(raw.clone()))
        })
        .collect()
}

fn validate_glob_pattern(pattern: &str) -> Result<(), AppError> {
    let invalid = |reason: &str| AppError::InvalidGlobPattern {
        pattern: pattern.to_owned(),
        reason: reason.to_owned(),
    };
    if pattern.trim().is_empty() {
        return Err(invalid("pattern is empty"));
    }
    if pattern.chars().any(char::is_control) {
        return Err(invalid("pattern contains a control character"));
    }
    if brace_alternatives_exceed(pattern, MAX_BRACE_EXPANSIONS) {
        return Err(invalid(&format!(
            "brace expansion exceeds {MAX_BRACE_EXPANSIONS} alternatives"
        )));
    }
    Ok(())
}

fn brace_alternatives_exceed(pattern: &str, limit: usize) -> bool {
    let chars: Vec<char> = pattern.chars().collect();
    let mut budget = limit.saturating_add(1);
    let mut count = 0usize;
    expand_brace_count(&chars, &mut budget, &mut count);
    count > limit
}

fn expand_brace_count(pattern: &[char], budget: &mut usize, count: &mut usize) {
    if *budget == 0 {
        return;
    }
    let Some((open, close)) = find_brace_group(pattern) else {
        *budget -= 1;
        *count += 1;
        return;
    };
    let prefix = &pattern[..open];
    let content = &pattern[open + 1..close];
    let suffix = &pattern[close + 1..];
    for part in split_top_level_commas(content) {
        if *budget == 0 {
            return;
        }
        let mut combined = Vec::with_capacity(prefix.len() + part.len() + suffix.len());
        combined.extend_from_slice(prefix);
        combined.extend_from_slice(part);
        combined.extend_from_slice(suffix);
        expand_brace_count(&combined, budget, count);
    }
}

fn find_brace_group(pattern: &[char]) -> Option<(usize, usize)> {
    let mut start = 0;
    while start < pattern.len() {
        if pattern[start] == '\\' {
            start += 2;
            continue;
        }
        if pattern[start] != '{' {
            start += 1;
            continue;
        }
        let mut depth = 0usize;
        let mut index = start;
        while index < pattern.len() {
            match pattern[index] {
                '\\' => {
                    index += 2;
                    continue;
                }
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some((start, index));
                    }
                }
                _ => {}
            }
            index += 1;
        }
        start += 1;
    }
    None
}

fn split_top_level_commas(content: &[char]) -> Vec<&[char]> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut part_start = 0;
    let mut index = 0;
    while index < content.len() {
        match content[index] {
            '\\' => {
                index += 2;
                continue;
            }
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&content[part_start..index]);
                part_start = index + 1;
            }
            _ => {}
        }
        index += 1;
    }
    parts.push(&content[part_start.min(content.len())..]);
    parts
}

/// Compute the reachable schema set for `selection` (issue #90).
///
/// Seeds come from each discovered route's adapter-computed
/// [`AdapterRoute::schema_seeds`](crate::adapters::AdapterRoute); the closure
/// follows [`AdapterSchema::referenced_schemas`] transitively and is
/// cycle-safe. In reachable mode, any route with
/// `schema_seed_unknown == true` triggers a fail-open fallback to all
/// discovered schemas (reported via `schema_fallback_all` and
/// `unknown_seed_routes`).
pub(super) fn schema_reachability(
    discovery: &RegistryDiscovery,
    selection: SchemaSelection,
) -> (BTreeSet<String>, Vec<String>, bool) {
    let schema_names: BTreeSet<&str> = discovery
        .schemas
        .iter()
        .map(|schema| schema.name.as_str())
        .collect();
    let references: BTreeMap<&str, BTreeSet<String>> = discovery
        .schemas
        .iter()
        .map(|schema| (schema.name.as_str(), schema.referenced_schemas()))
        .collect();
    let mut unknown_seed_routes: Vec<String> = discovery
        .routes
        .iter()
        .filter(|route| route.claim.schema_seed_unknown)
        .map(|route| route.claim.task_id())
        .collect();
    unknown_seed_routes.sort();

    let all_names: BTreeSet<String> = schema_names.iter().map(|name| (*name).to_owned()).collect();
    if selection == SchemaSelection::All {
        return (all_names, unknown_seed_routes, false);
    }
    if !unknown_seed_routes.is_empty() {
        return (all_names, unknown_seed_routes, true);
    }
    let mut reachable = BTreeSet::new();
    let mut stack: Vec<String> = discovery
        .routes
        .iter()
        .flat_map(|route| route.claim.schema_seeds.iter().cloned())
        .collect();
    while let Some(name) = stack.pop() {
        if !schema_names.contains(name.as_str()) || !reachable.insert(name.clone()) {
            continue;
        }
        if let Some(children) = references.get(name.as_str()) {
            stack.extend(children.iter().cloned());
        }
    }
    (reachable, unknown_seed_routes, false)
}

pub(super) fn schema_inputs_from_discovery(discovery: &RegistryDiscovery) -> Vec<SchemaTaskInput> {
    discovery
        .schemas
        .iter()
        .map(schema_input_from_adapter)
        .collect()
}

fn schema_input_from_adapter(schema: &AdapterSchema) -> SchemaTaskInput {
    SchemaTaskInput {
        name: schema.name.clone(),
        source_kind: schema.source_kind,
        discovery_source: schema.discovery_source,
        declaration_span: schema.declaration_span.clone(),
        property_spans: schema.property_spans.clone(),
        property_metadata: schema.property_metadata.clone(),
        enum_values: schema.enum_values.clone(),
    }
}

pub(super) fn route_inputs_from_discovery(discovery: &RegistryDiscovery) -> Vec<RouteTaskInput> {
    discovery
        .routes
        .iter()
        .map(|route| {
            let claim = &route.claim;
            RouteTaskInput {
                method: claim.method,
                path: claim.path.clone(),
                transport: claim.transport,
                discovery_source: claim.discovery_source,
                operation_citation: claim.operation_citation.clone(),
                handler_citation: Some(claim.handler_citation.clone()),
                nearby_schema_spans: claim.nearby_schema_spans.clone(),
                security: claim.security,
                view_name: claim.view_name.clone(),
                path_constraints: claim.path_constraints.clone(),
                schema_seeds: claim.schema_seeds.clone(),
                schema_seed_unknown: Some(claim.schema_seed_unknown),
            }
        })
        .collect()
}

pub(super) fn build_exclusion_task(
    exclusion: &crate::adapters::AdapterExclusion,
) -> Result<Task, PayloadError> {
    let target_key = format!("{} {}", exclusion.method.as_str(), exclusion.path);
    let task_id = format!("exclude:{target_key}");
    let payload = TaskPayload::Requeue(RequeuePayload::new(
        task_id.clone(),
        target_key.clone(),
        exclusion.reason.clone(),
    ));
    let mut task = Task::pending(task_id, TaskKind::Requeue, target_key);
    task.discovery_source = Some(DiscoverySource::AdapterStatic.as_str().to_owned());
    task.status = TaskStatus::Excluded;
    task.payload_json = Some(payload.to_json()?);
    Ok(task)
}

impl App {
    /// Discover schemas, routes, and exclusions and enqueue them as tasks.
    ///
    /// `includes` are raw `--include` glob patterns; an invalid pattern
    /// returns [`AppError::InvalidGlobPattern`].
    pub fn discover(&mut self, includes: &[String]) -> Result<DiscoverSummary, AppError> {
        self.discover_with_options(includes, DiscoverOptions::default())
    }

    /// Discover with explicit options (for example `--include-tests`).
    pub fn discover_with_options(
        &mut self,
        includes: &[String],
        options: DiscoverOptions,
    ) -> Result<DiscoverSummary, AppError> {
        let patterns = parse_include_patterns(includes)?;
        self.discover_with_patterns(&patterns, options)
    }

    /// Discover using already-parsed glob patterns.
    pub fn discover_globs(
        &mut self,
        includes: &[GlobPattern],
    ) -> Result<DiscoverSummary, AppError> {
        self.discover_with_patterns(includes, DiscoverOptions::default())
    }

    /// Discover using already-parsed glob patterns and explicit options.
    pub fn discover_globs_with_options(
        &mut self,
        includes: &[GlobPattern],
        options: DiscoverOptions,
    ) -> Result<DiscoverSummary, AppError> {
        self.discover_with_patterns(includes, options)
    }

    fn discover_with_patterns(
        &mut self,
        includes: &[GlobPattern],
        options: DiscoverOptions,
    ) -> Result<DiscoverSummary, AppError> {
        let repo_root = self
            .repo_root
            .as_ref()
            .ok_or_else(|| AppError::WorkspaceNotOpen { repo_root: None })?
            .clone();
        // Fail fast on an un-opened workspace before running any adapter.
        self.require_store()?;
        let registry = AdapterRegistry::with_builtin_adapters();
        let discovery = registry.discover_with_options(&repo_root, includes, options)?;

        let schema_inputs = schema_inputs_from_discovery(&discovery);
        let route_inputs = route_inputs_from_discovery(&discovery);
        let exclusion_tasks = discovery
            .exclusions
            .iter()
            .filter(|exclusion| !exclusion.is_test_code())
            .map(build_exclusion_task)
            .collect::<Result<Vec<_>, PayloadError>>()?;
        let mut exclusions_by_reason = BTreeMap::new();
        for exclusion in &discovery.exclusions {
            *exclusions_by_reason
                .entry(exclusion.reason.clone())
                .or_insert(0usize) += 1;
        }

        let fragments = self.require_store()?.list_verified_fragments()?;
        let schema_index = schema_index_from_verified_fragments(&fragments);

        let route_tasks = build_route_tasks(&route_inputs, &schema_index)?;
        let (reachable_names, unknown_seed_routes, schema_fallback_all) =
            schema_reachability(&discovery, options.schemas);

        let mut schema_tasks = Vec::with_capacity(schema_inputs.len());
        // Payload variants used when a previously completed/claimed schema is
        // now unreachable: its status is preserved, but the parked
        // `excluded_reason` must not be written onto the preserved row.
        let mut cleared_parked_payloads: BTreeMap<String, Task> = BTreeMap::new();
        for input in &schema_inputs {
            let parked = !reachable_names.contains(&input.name);
            let task = build_schema_task_with_exclusion(
                input,
                &schema_index,
                parked.then_some(REASON_UNREACHABLE_SCHEMA),
            )?;
            if task.status == TaskStatus::Excluded
                && let Some(raw) = task.payload_json.as_deref()
                && let TaskPayload::Schema(mut payload) = TaskPayload::from_json(raw)?
            {
                payload.excluded_reason = None;
                let mut cleared = task.clone();
                cleared.payload_json = Some(TaskPayload::Schema(payload).to_json()?);
                cleared_parked_payloads.insert(task.id.clone(), cleared);
            }
            schema_tasks.push(task);
        }

        let summary = DiscoverSummary {
            adapters_used: discovery
                .adapters_used
                .iter()
                .map(|id| (*id).to_owned())
                .collect(),
            schemas_enqueued: 0,
            schemas_discovered: schema_inputs.len(),
            schemas_reachable: 0,
            schemas_parked: 0,
            schema_selection: options.schemas,
            schema_fallback_all,
            unknown_seed_routes,
            routes_enqueued: route_tasks.len(),
            exclusions: discovery.exclusions.len(),
            exclusions_by_reason,
            title: discovery.title.clone(),
            version: discovery.version.clone(),
            tasks_total: 0,
        };

        // A draft that was verified against other enum members, or against none,
        // has to be written again (issue #164).
        let mut redrafts = Vec::new();
        for task in &schema_tasks {
            let Some(existing) = self.require_store()?.get_task(&task.id)? else {
                continue;
            };
            if existing.status == TaskStatus::Done && enum_members(&existing) != enum_members(task)
            {
                let current = cleared_parked_payloads.get(&task.id).unwrap_or(task);
                let redraft = build_refresh_requeue_task(current, REASON_SOURCE_CHANGED, None)?;
                redrafts.push(redraft);
            }
        }

        let store = self.require_store_mut()?;
        store.with_transaction(|tx| {
            for task in &redrafts {
                tx.enqueue_requeue_task(task)?;
            }
            Self::persist_discovery_metadata_tx(
                tx,
                discovery.title.as_deref(),
                discovery.version.as_deref(),
            )?;
            for task in schema_tasks.iter().chain(route_tasks.iter()) {
                if task.kind == TaskKind::Schema
                    && let Some(existing) = tx.get_task(&task.id)?
                {
                    if task.status == TaskStatus::Excluded {
                        if matches!(existing.status, TaskStatus::Pending | TaskStatus::Excluded) {
                            // Park pending (or already parked) unreachable
                            // schemas; preserve completed/claimed work.
                            tx.set_task_status(&task.id, TaskStatus::Excluded)?;
                        } else if let Some(cleared) = cleared_parked_payloads.get(&task.id) {
                            // Done/claimed rows keep their status; do not put
                            // an `unreachable_schema` reason on the payload.
                            tx.enqueue_task(cleared)?;
                            continue;
                        }
                    } else if existing.status == TaskStatus::Excluded
                        && task_schema_excluded_reason(&existing).as_deref()
                            == Some(REASON_UNREACHABLE_SCHEMA)
                    {
                        // `--schemas all` (or a newly reachable closure)
                        // re-enables parked schema tasks.
                        tx.set_task_status(&task.id, TaskStatus::Pending)?;
                    }
                }
                tx.enqueue_task(task)?;
            }
            for task in exclusion_tasks.iter() {
                tx.enqueue_task(task)?;
            }
            Ok(())
        })?;
        let discovered_ids: BTreeSet<&str> =
            schema_tasks.iter().map(|task| task.id.as_str()).collect();
        let schema_rows = store.list_tasks(Some(TaskKind::Schema), None)?;
        let discovered_rows: Vec<&Task> = schema_rows
            .iter()
            .filter(|task| discovered_ids.contains(task.id.as_str()))
            .collect();
        let actual_parked = discovered_rows
            .iter()
            .filter(|task| {
                task.status == TaskStatus::Excluded
                    && task_schema_excluded_reason(task).as_deref()
                        == Some(REASON_UNREACHABLE_SCHEMA)
            })
            .count();
        let actual_reachable = discovered_rows.len().saturating_sub(actual_parked);
        let tasks_total = store.count_tasks()?;
        Ok(DiscoverSummary {
            schemas_enqueued: actual_reachable,
            schemas_reachable: actual_reachable,
            schemas_parked: actual_parked,
            tasks_total,
            ..summary
        })
    }

    /// Persist adapter-declared OpenAPI metadata seeds when the workspace has
    /// none.
    ///
    /// Precedence (see `resolve_assemble_metadata`): an explicit assemble
    /// flag (`--title`, `--api-version`) always wins, then persisted
    /// workspace metadata, then a fresh adapter seed, then the built-in
    /// default. Seeds therefore only fill empty fields: re-running discovery
    /// never clobbers a value an earlier assemble (or flag) persisted.
    ///
    /// Blank seeds are ignored and an existing blank persisted value counts
    /// as empty (and is repaired): assemble rejects blank metadata, so a
    /// blank value could only poison the workspace.
    fn persist_discovery_metadata_tx(
        tx: &mut StoreTx<'_>,
        title: Option<&str>,
        version: Option<&str>,
    ) -> crate::io::store::StoreResult<()> {
        let title = title.filter(|value| !value.trim().is_empty());
        let version = version.filter(|value| !value.trim().is_empty());
        if title.is_none() && version.is_none() {
            return Ok(());
        }
        let Some(mut meta) = tx.get_meta()? else {
            return Ok(());
        };
        let title_empty = meta
            .spec_title
            .as_deref()
            .is_none_or(|value| value.trim().is_empty());
        let version_empty = meta
            .spec_version
            .as_deref()
            .is_none_or(|value| value.trim().is_empty());
        let mut changed = false;
        if title_empty && let Some(title) = title {
            meta.spec_title = Some(title.to_owned());
            changed = true;
        }
        if version_empty && let Some(version) = version {
            meta.spec_version = Some(version.to_owned());
            changed = true;
        }
        if changed {
            tx.set_meta(&meta)?;
        }
        Ok(())
    }

    /// Register one citation-gated fallback route and enqueue it as a
    /// pending Phase 2 route task.
    ///
    /// # Deterministic-route protection
    ///
    /// Existing routes are computed from both (a) a fresh built-in adapter
    /// discovery pass over the repository (all files, ignoring `--include`)
    /// and (b) stored `route` tasks, merged with `core::discovery` precedence
    /// (`AdapterStatic` beats `AgentRegistered`). The fallback therefore
    /// refuses to override an identical canonical `(Method, Path)` that an
    /// adapter already discovers, even if `discover` has not been run, and
    /// refuses a duplicate agent-registered route via
    /// [`RegisterRouteError::DuplicateAgentRegisteredRoute`] (re-registering
    /// is an error, not a silent upsert, and leaves the existing task
    /// untouched).
    ///
    /// # Citation gate
    ///
    /// The operation citation is checked with the full rule-5 gate anchored
    /// on `METHOD /path`; an optional handler citation is checked for rules
    /// 1–4 only. Invalid method/path, a citation failure, a deterministic
    /// override, or a duplicate agent route returns
    /// [`AppError::RegisterRoute`] before anything is enqueued.
    ///
    /// On success the task is built with [`build_route_task`] (schema index
    /// from current verified schema fragments), stored as `kind = route`,
    /// `discovery_source = agent_registered`, `status = pending`.
    pub fn register_route(
        &mut self,
        input: &RegisterRouteInput,
    ) -> Result<RegisterRouteResult, AppError> {
        let repo_root = self
            .repo_root
            .clone()
            .ok_or_else(|| AppError::WorkspaceNotOpen { repo_root: None })?;
        let transport = input.transport.unwrap_or(Transport::Http);
        let mut request = RegisterRouteRequest::parse(
            &input.method,
            &input.path,
            transport,
            input.operation_citation.clone(),
        )?;
        if let Some(handler_citation) = &input.handler_citation {
            request = request.with_handler_citation(handler_citation.clone());
        }

        // Fail fast before adapter/citation work when no workspace is open.
        self.require_store()?;

        let registry = AdapterRegistry::with_builtin_adapters();
        let discovery = registry.discover(&repo_root, &[])?;
        let mut candidates: Vec<Candidate> = discovery.candidates();
        {
            let store = self.require_store()?;
            for task in store.list_tasks(Some(TaskKind::Route), None)? {
                if let Some(candidate) = stored_route_candidate(&task) {
                    candidates.push(candidate);
                }
            }
        }
        let existing = merge_discovered(&candidates);

        let reader = CitationReader::new(&repo_root)?;
        let combined_rules = detected_anchor_rules(&repo_root);
        let rules = combined_rules.rules();
        let registered = fallback::register_route(&reader, &request, &existing, &rules)?;

        let schema_index = {
            let store = self.require_store()?;
            let fragments = store.list_verified_fragments()?;
            schema_index_from_verified_fragments(&fragments)
        };
        let route_input = RouteTaskInput {
            method: registered.candidate.key.method,
            path: registered.path.clone(),
            transport: registered.candidate.transport,
            discovery_source: registered.candidate.source,
            operation_citation: registered.operation_citation.clone(),
            handler_citation: registered.handler_citation.clone(),
            nearby_schema_spans: BTreeMap::new(),
            security: None,
            view_name: None,
            path_constraints: BTreeMap::new(),
            schema_seeds: Vec::new(),
            schema_seed_unknown: None,
        };
        let task = build_route_task(&route_input, &schema_index)?;
        let status = task.status;
        let task_id = task.id.clone();
        self.require_store_mut()?.enqueue_task(&task)?;

        Ok(RegisterRouteResult {
            task_id,
            method: route_input.method,
            path: route_input.path,
            transport: route_input.transport,
            operation_citation: route_input.operation_citation,
            handler_citation: route_input.handler_citation,
            discovery_source: route_input.discovery_source,
            status,
        })
    }
}
