use super::anchors::{
    BloodHttpStatusArg, blood_extract_fn_sigs, blood_find_matching,
    blood_is_explicit_response_type, blood_parse_http_attr_at, blood_read_dotted_path,
    blood_read_ident, blood_response_has_status, blood_skip_ws,
    mask_blood_strings_preserve_offsets,
};
use super::*;
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use crate::core::citation::{CitationFacts, DropReason, VerifyResult, verify_element};
use crate::core::evidence::{ElementKind, Evidence};
use crate::core::fragment::{ParameterLocation, description_allowed};
use crate::core::lexical::Family;
use crate::core::param_source::{self, HeaderUse, Syntax};

impl CitationReader {
    /// Full-file Python HomeAssistantView operation-anchor fallback: when a
    /// citation span contains the handler definition but not the class URL
    /// (a multi-method view farther apart than the span cap, or a folded
    /// constant URL), verify the path and handler in the enclosing class block
    /// of the same file.
    pub(super) fn python_operation_anchor_fallback(
        &self,
        citation: &Citation,
        method: &str,
        path: &str,
    ) -> bool {
        if !citation.file.ends_with(".py") {
            return false;
        }
        let Ok(cached) = self.load_source(&citation.file) else {
            return false;
        };
        let full_text = String::from_utf8_lossy(&cached.content);
        let consts = self.python_consts_for(&citation.file, &full_text);
        python_class_operation_anchor_matches(
            &full_text,
            &consts,
            citation.start_line,
            citation.end_line,
            method,
            path,
        )
    }

    /// Resolve (or reuse) the module-level Python constants of one cited file.
    /// Keyed by cited path for the reader's lifetime, mirroring the source
    /// cache snapshot semantics: `invalidate` / `clear_cache` drop entries.
    pub(super) fn python_consts_for(&self, cited: &str, full_text: &str) -> Arc<PythonConstMap> {
        if let Ok(cache) = self.python_consts.lock()
            && let Some(cached) = cache.get(cited).cloned()
        {
            return cached;
        }
        let map = Arc::new(resolve_python_consts_for_repo(
            &self.repo_root,
            cited,
            full_text,
        ));
        #[cfg(test)]
        self.python_const_resolutions
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut cache) = self.python_consts.lock() {
            cache.insert(cited.to_owned(), Arc::clone(&map));
        }
        map
    }

    #[cfg(test)]
    pub(super) fn python_const_resolution_count(&self) -> usize {
        self.python_const_resolutions
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Verify an operation citation without a snippet, including the Python
    /// HomeAssistantView full-file class fallback.
    #[must_use]
    pub fn verify_operation_citation_without_snippet(
        &self,
        citation: &Citation,
        method: &str,
        path: &str,
        anchor: Option<LanguageAnchorPredicate<'_>>,
    ) -> CitationCheck {
        let mut check = self.check(citation, anchor, false);
        if check.failure == Some(CitationFailure::AnchorMismatch)
            && (self.python_operation_anchor_fallback(citation, method, path)
                || self.nextjs_operation_anchor_fallback(citation, method, path)
                || self.django_operation_anchor_fallback(citation, method, path))
        {
            check.facts.anchor_matches = true;
            check.failure = None;
        }
        check
    }

    /// Verify one element against the full citation gate (rules 1–5).
    ///
    /// The rule-5 anchor predicate is built from the element's
    /// [`ElementKind`], [`AnchorTarget`] and framework-supplied
    /// [`AnchorRules`], then evaluated over the comment-stripped span text by
    /// [`Self::verify_citation`]. The resulting facts go through the pure core
    /// gate (`core::citation::verify_element`), so every dropped element
    /// carries the exact [`DropReason`] plus the logging fields App/T4.3 needs
    /// (`task_id`, `element_kind`, `pointer`, `drop_reason`, `citation`).
    ///
    /// # Source-kind policy
    ///
    /// - `DeterministicStatic` keeps the core exemption for **structural**
    ///   kinds (blueprint: adapter-discovered static schemas are trusted, so a
    ///   failing anchor keeps `Static` evidence). This is deliberate and
    ///   tested.
    /// - `Description` is **never** exempt: the verified-parent gate applies
    ///   to every source kind, before the core gate. A description whose
    ///   parent failed verification — cited or not, static or drafted — is
    ///   dropped with [`DropReason::AnchorMismatch`] (an earlier rule failure
    ///   such as `FileMissing` keeps its priority).
    /// - An uncited description (the only permitted uncited kind) is kept with
    ///   [`Evidence::Inferred`] under a verified parent and dropped otherwise;
    ///   rules 1–4 are vacuous because there is no citation to check. Any
    ///   other uncited element fails closed with [`DropReason::FileMissing`].
    #[must_use]
    pub fn verify_element_citation(
        &self,
        element: &ElementRequest,
        rules: &AnchorRules<'_>,
    ) -> ElementResult {
        let is_description = element.kind == ElementKind::Description;
        let description_gate_ok = match &element.target {
            AnchorTarget::Description { parent_verified } => description_allowed(*parent_verified),
            // Wrong target shape for a Description fails closed.
            _ => false,
        };

        // Uncited elements: only a gated description may pass without a
        // citation.
        let Some(citation) = element.citation.as_ref() else {
            if is_description {
                let check = CitationCheck {
                    // No citation to verify: rules 1–4 are vacuously true and
                    // only the parent gate decides.
                    facts: CitationFacts {
                        file_exists: true,
                        range_valid: true,
                        span_within_cap: true,
                        snippet_matches: true,
                        anchor_matches: description_gate_ok,
                    },
                    failure: if description_gate_ok {
                        None
                    } else {
                        Some(CitationFailure::AnchorMismatch)
                    },
                };
                return if description_gate_ok {
                    ElementResult::Kept(VerifiedElement {
                        task_id: element.task_id.clone(),
                        element_kind: element.kind,
                        pointer: element.pointer.clone(),
                        citation: None,
                        evidence: Evidence::Inferred,
                        check,
                    })
                } else {
                    ElementResult::Dropped(DroppedElement {
                        task_id: element.task_id.clone(),
                        element_kind: element.kind,
                        pointer: element.pointer.clone(),
                        drop_reason: DropReason::AnchorMismatch,
                        citation: None,
                        check,
                    })
                };
            }
            // Non-description uncited element: fail closed.
            return ElementResult::Dropped(DroppedElement {
                task_id: element.task_id.clone(),
                element_kind: element.kind,
                pointer: element.pointer.clone(),
                drop_reason: DropReason::FileMissing,
                citation: None,
                check: CitationCheck {
                    facts: CitationFacts::default(),
                    failure: Some(CitationFailure::FileMissing {
                        cited: "<uncited>".to_owned(),
                    }),
                },
            });
        };

        let anchor = |text: &str, language: AnchorLanguage| {
            self.matches_target_in(
                citation,
                element.kind,
                &element.target,
                text,
                language,
                rules,
            )
        };
        let mut check = self.check(citation, Some(&anchor), true);
        if check.failure == Some(CitationFailure::AnchorMismatch)
            && element.kind == ElementKind::Operation
            && let AnchorTarget::Operation { method, path } = &element.target
            && (self.python_operation_anchor_fallback(citation, method, path)
                || self.nextjs_operation_anchor_fallback(citation, method, path)
                || self.django_operation_anchor_fallback(citation, method, path))
        {
            check.facts.anchor_matches = true;
            check.failure = None;
        }
        let outcome = if is_description && !description_gate_ok {
            // The Description parent gate is enforced for every source kind,
            // overriding the DeterministicStatic exemption. An earlier rule
            // failure keeps its core priority.
            VerifyResult::Dropped(check.drop_reason().unwrap_or(DropReason::AnchorMismatch))
        } else {
            verify_element(element.source_kind, check.facts)
        };
        match outcome {
            VerifyResult::Kept(evidence) => ElementResult::Kept(VerifiedElement {
                task_id: element.task_id.clone(),
                element_kind: element.kind,
                pointer: element.pointer.clone(),
                citation: Some(citation.clone()),
                evidence,
                check,
            }),
            VerifyResult::Dropped(drop_reason) => ElementResult::Dropped(DroppedElement {
                task_id: element.task_id.clone(),
                element_kind: element.kind,
                pointer: element.pointer.clone(),
                drop_reason,
                citation: Some(citation.clone()),
                check,
            }),
        }
    }

    /// Match comment-stripped `text` (under `language`) against `target`,
    /// applying constraint text extraction and repo-confined constant/default
    /// header bindings for [`AnchorTarget::ApiKey`] (issue #211).
    #[must_use]
    pub fn matches_target_in(
        &self,
        citation: &Citation,
        kind: ElementKind,
        target: &AnchorTarget,
        text: &str,
        language: AnchorLanguage,
        rules: &AnchorRules<'_>,
    ) -> bool {
        let constraint = self.constraint_text(citation, target);
        let text = constraint.as_deref().unwrap_or(text);
        if let (ElementKind::Security, AnchorTarget::ApiKey(header)) = (kind, target)
            && let Some(extra) = self.header_bindings_for(citation, target)
        {
            let guard = security_anchor_matches_in(text, language);
            return header_anchor_matches_with(
                text,
                header,
                HeaderUse::Read,
                guard,
                language,
                &extra,
            );
        }
        if let (ElementKind::Security, AnchorTarget::ApiKeyCookie(cookie)) = (kind, target)
            && let Some(extra) = self.header_bindings_for(citation, target)
        {
            let guard = security_anchor_matches_in(text, language);
            return cookie_anchor_matches_with(text, cookie, guard, language, &extra);
        }
        if let (
            ElementKind::Param,
            AnchorTarget::Parameter {
                name,
                location: ParameterLocation::Cookie,
            },
        ) = (kind, target)
            && let Some(extra) = self.header_bindings_for(citation, target)
        {
            let identifier = rules.matches_in(
                kind,
                &AnchorTarget::Identifier(name.clone()),
                text,
                language,
            );
            return cookie_parameter_anchor_matches_with(text, name, identifier, language, &extra);
        }
        if let (ElementKind::ResponseField, AnchorTarget::SseEvent(event_name)) = (kind, target) {
            let extra = self.header_bindings_for(citation, target);
            return sse_event_anchor_matches_with(text, event_name, language, extra.as_deref());
        }
        if let (ElementKind::Header, AnchorTarget::SseReconnect) = (kind, target)
            && let Some(extra) = self.header_bindings_for(citation, target)
        {
            return sse_reconnect_anchor_matches_with(text, language, &extra);
        }
        if let (ElementKind::StatusCode | ElementKind::ResponseField, AnchorTarget::StatusCode(200)) =
            (kind, target)
            && language == AnchorLanguage::Other(Family::Blood)
        {
            if rules.matches_in(kind, target, text, language) {
                return self.blood_attr_not_followed_by_explicit_response(citation, text);
            }
            return self.blood_api_implicit_ok_matches(citation, text);
        }
        rules.matches_in(kind, target, text, language)
    }

    /// When a Blood `200` anchor matched via `blood_http_attr_anchors_200`,
    /// verify that at least one qualifying `@http.<verb>(...)` inside the
    /// cited span is not paired in the full file with an explicit response
    /// wrapper (`http.Response`, `http.With<...>`, `http.ResponseHead`, `()`)
    /// or an implicit-unit `fn` with no `-> RetType` (including multiline
    /// signatures that start inside the span).
    pub(super) fn blood_attr_not_followed_by_explicit_response(
        &self,
        citation: &Citation,
        span_text: &str,
    ) -> bool {
        // Explicit numeric `200` or `http.Response.ok()` etc. always pass.
        let blood = AnchorLanguage::Other(Family::Blood);
        if contains_number_literal(span_text, 200, blood)
            || blood_response_has_status(span_text, 200)
        {
            return true;
        }
        let Ok(cached) = self.load_source(&citation.file) else {
            return true;
        };
        let full_text = cached.full_anchor_text();
        let full_masked = mask_blood_strings_preserve_offsets(&full_text);
        let span_start = blood_line_start_offset(&full_masked, citation.start_line as usize);
        let span_end = blood_line_end_offset(&full_masked, citation.end_line as usize);
        let fns = blood_extract_fn_sigs(&full_masked);
        let mut offset = span_start;
        while offset < span_end {
            let Some(rel) = full_masked[offset..span_end].find('@') else {
                break;
            };
            let at = offset + rel;
            if let Some((attr_end, status)) = blood_parse_http_attr_at(&full_masked, at) {
                if status != BloodHttpStatusArg::Non200 {
                    let next_fn = fns.iter().find(|sig| sig.kw_offset >= attr_end);
                    let blocked = match next_fn {
                        Some(sig) => {
                            let between = &full_masked[attr_end..sig.kw_offset];
                            !between.contains('}')
                                && sig
                                    .return_type
                                    .as_deref()
                                    .is_none_or(blood_is_explicit_response_type)
                        }
                        None => false,
                    };
                    if !blocked {
                        return true;
                    }
                }
                offset = attr_end;
                continue;
            }
            offset = at + 1;
        }
        false
    }

    /// Anti-spoofing context check for Blood `@derive(http.Api)` typed handler
    /// implicit `200` anchors (issue #236).
    ///
    /// Accepts a cited `fn <name>(...) -> <RetType>` (where `<RetType>`, with
    /// inline `fails`/`needs` trimmed, is non-empty and not `http.Response`,
    /// `Response`, `http.With<...>`, `With<...>`, `http.ResponseHead`,
    /// `ResponseHead`, or `()`) ONLY when:
    /// 1. directly annotated with `@http.<verb>(...)` in the cited span with
    ///    no non-200 `status:` argument, OR
    /// 2. a direct member of a `@derive(http.Api)` `service <S> { ... }` block
    ///    whose `@http.<verb>(...)` has no non-200 `status:` argument, OR
    /// 3. a direct member of a `layer <L>(...): <S> { ... }` block where `<S>`
    ///    is a `@derive(http.Api)` `service` (in the cited file or a
    ///    repo-confined non-test sibling/referenced `.blood` file) declaring
    ///    `fn <name>` without a non-200 `status:` argument.
    pub(super) fn blood_api_implicit_ok_matches(
        &self,
        citation: &Citation,
        span_text: &str,
    ) -> bool {
        let span_masked = mask_blood_strings_preserve_offsets(span_text);
        let span_fns = blood_extract_fn_sigs(&span_masked);
        if span_fns.is_empty() {
            return false;
        }
        let Ok(cached) = self.load_source(&citation.file) else {
            return false;
        };
        let full_text = cached.full_anchor_text();
        let full_masked = mask_blood_strings_preserve_offsets(&full_text);
        let api_services = parse_blood_api_services(&full_masked);
        let layers = parse_blood_layer_blocks(&full_masked);

        for sig in &span_fns {
            let Some(ret) = sig.return_type.as_deref() else {
                continue;
            };
            if blood_is_explicit_response_type(ret) {
                continue;
            }
            // 1. Direct `@http.<verb>(...)` annotation in the cited span.
            if blood_span_has_http_attr_before_fn(&span_masked, sig.kw_offset) {
                return true;
            }
            let fn_line_in_span = span_masked[..sig.kw_offset]
                .bytes()
                .filter(|&b| b == b'\n')
                .count();
            let fn_file_line = citation.start_line as usize + fn_line_in_span;
            let Some(file_fn_offset) =
                blood_find_fn_offset_on_line(&full_masked, fn_file_line, &sig.name)
            else {
                continue;
            };

            // 2. Direct member of a `@derive(http.Api)` `service` block.
            if let Some(svc) = api_services.iter().find(|s| {
                file_fn_offset > s.body_open
                    && file_fn_offset < s.body_close
                    && blood_brace_depth(&full_masked[s.body_open + 1..file_fn_offset]) == 0
            }) && svc
                .methods
                .get(&sig.name)
                .is_some_and(|st| *st != BloodHttpStatusArg::Non200)
            {
                return true;
            }

            // 3. Direct member of a `layer <L>(...): <S>` block backed by a
            //    `@derive(http.Api)` `service <S>`.
            if let Some(layer) = layers.iter().find(|l| {
                file_fn_offset > l.body_open
                    && file_fn_offset < l.body_close
                    && blood_brace_depth(&full_masked[l.body_open + 1..file_fn_offset]) == 0
            }) && self.blood_layer_method_is_implicit_200(
                &citation.file,
                &full_masked,
                &api_services,
                &layer.service_path,
                &sig.name,
            ) {
                return true;
            }
        }
        false
    }

    /// Resolve a `layer`'s `: <service_path>` against `@derive(http.Api)`
    /// services in the cited file, same-directory non-test `.blood` siblings,
    /// and repo-confined referenced package directories.
    pub(super) fn blood_layer_method_is_implicit_200(
        &self,
        cited_file: &str,
        cited_masked: &str,
        cited_services: &[BloodApiService],
        service_path: &str,
        method_name: &str,
    ) -> bool {
        let (qualifier, simple_name) = match service_path.rsplit_once('.') {
            Some((q, s)) => (Some(q), s),
            None => (None, service_path),
        };
        let collect_matches =
            |out: &mut Vec<bool>, services: &[BloodApiService], ns: Option<&str>| {
                for svc in services {
                    if svc.name == simple_name
                        && qualifier.is_none_or(|q| {
                            ns == Some(q) || ns.is_some_and(|n| n.ends_with(&format!(".{q}")))
                        })
                    {
                        let ok = svc
                            .methods
                            .get(method_name)
                            .is_some_and(|st| *st != BloodHttpStatusArg::Non200);
                        out.push(ok);
                    }
                }
            };

        let cited_ns = blood_declared_namespace(cited_masked);
        let mut matches: Vec<bool> = Vec::new();
        collect_matches(&mut matches, cited_services, cited_ns);

        // Gather sibling and referenced Blood files (repo-confined, bounded,
        // excluding `tests/` and `testdata/` directories).
        let mut visited: BTreeSet<String> = BTreeSet::new();
        visited.insert(cited_file.replace('\\', "/"));
        let mut files_read = 1usize;
        let mut bytes_read = cited_masked.len();
        let mut candidate_files: Vec<String> = Vec::new();
        let mut blood_refs: BTreeSet<String> = blood_referenced_prefixes(cited_masked);
        if let Some(q) = qualifier {
            blood_refs.insert(q.to_owned());
        }

        let cited_dir = Path::new(cited_file)
            .parent()
            .unwrap_or_else(|| Path::new(""));
        if !blood_is_test_dir(cited_dir) {
            for rel in list_same_ext_siblings(&self.repo_root, cited_dir, "blood") {
                if visited.insert(rel.clone()) {
                    candidate_files.push(rel);
                }
            }
        }

        let mut candidate_dirs: Vec<PathBuf> = Vec::new();
        let mut visited_dirs: BTreeSet<PathBuf> = BTreeSet::new();
        visited_dirs.insert(cited_dir.to_path_buf());
        let mut dir = cited_dir.to_path_buf();
        for _ in 0..MAX_HEADER_BINDING_PARENT_LEVELS {
            let Some(parent) = dir.parent() else {
                break;
            };
            if parent == dir {
                break;
            }
            dir = parent.to_path_buf();
            if !blood_is_test_dir(&dir) && visited_dirs.insert(dir.clone()) {
                candidate_dirs.push(dir.clone());
            }
        }
        for ns in &blood_refs {
            let segs: Vec<&str> = ns.split('.').collect();
            let tails: Vec<String> = if segs.len() >= 2 {
                vec![segs[1..].join("/"), segs.join("/")]
            } else {
                vec![ns.clone()]
            };
            for tail in tails {
                for root in ["pkg", "src", ""] {
                    let cand = if root.is_empty() {
                        PathBuf::from(&tail)
                    } else {
                        PathBuf::from(root).join(&tail)
                    };
                    if !blood_is_test_dir(&cand) && visited_dirs.insert(cand.clone()) {
                        candidate_dirs.push(cand);
                    }
                }
            }
        }

        for cand_dir in candidate_dirs {
            if files_read + candidate_files.len() >= MAX_HEADER_BINDING_FILES {
                break;
            }
            for rel in list_same_ext_siblings(&self.repo_root, &cand_dir, "blood") {
                if visited.insert(rel.clone()) {
                    candidate_files.push(rel);
                }
            }
        }

        for rel in candidate_files {
            if files_read >= MAX_HEADER_BINDING_FILES {
                break;
            }
            let Ok(cached) = self.load_source(&rel) else {
                continue;
            };
            let size = cached.content.len();
            if bytes_read.saturating_add(size) > MAX_HEADER_BINDING_BYTES {
                continue;
            }
            files_read += 1;
            bytes_read += size;
            let text = cached.full_anchor_text();
            let masked = mask_blood_strings_preserve_offsets(&text);
            let services = parse_blood_api_services(&masked);
            if services.is_empty() {
                continue;
            }
            let ns = blood_declared_namespace(&masked);
            collect_matches(&mut matches, &services, ns);
            if matches.len() > 1 {
                // Ambiguous same-named `@derive(http.Api)` services fail closed.
                return false;
            }
        }
        matches.len() == 1 && matches[0]
    }

    /// Resolve (and cache) repo-confined constant/default header bindings for
    /// `AnchorTarget::ApiKey` citations (issue #211).
    ///
    /// Gathers comment-stripped bindings in order from:
    /// 1. the cited file,
    /// 2. same-directory non-test siblings with the same extension,
    /// 3. referenced same-repo package directories (parent directories whose
    ///    Blood `namespace` is referenced, `pkg/...` / `src/...` paths matching
    ///    a referenced Blood namespace, or Go imported package suffixes).
    ///
    /// All reads go through [`Self::load_source`] (strictly repo-confined) and
    /// respect [`MAX_HEADER_BINDING_FILES`] and [`MAX_HEADER_BINDING_BYTES`].
    pub(super) fn header_bindings_for(
        &self,
        citation: &Citation,
        target: &AnchorTarget,
    ) -> Option<Arc<param_source::ExtractedBindings>> {
        if !matches!(
            target,
            AnchorTarget::ApiKey(_)
                | AnchorTarget::ApiKeyCookie(_)
                | AnchorTarget::SseEvent(_)
                | AnchorTarget::SseReconnect
                | AnchorTarget::Parameter {
                    location: ParameterLocation::Cookie,
                    ..
                }
        ) {
            return None;
        }
        if let Ok(cache) = self.header_bindings.lock()
            && let Some(cached) = cache.get(&citation.file).cloned()
        {
            return Some(cached);
        }
        let cited_cached = self.load_source(&citation.file).ok()?;
        let language = anchor_language(&cited_cached.resolved);
        let syntax = lookup_syntax(language)?;
        let ext = cited_cached
            .resolved
            .extension()
            .and_then(OsStr::to_str)?
            .to_owned();

        let mut merged = param_source::ExtractedBindings::default();
        let mut visited: BTreeSet<String> = BTreeSet::new();
        let mut files_read = 0usize;
        let mut bytes_read = 0usize;
        let mut blood_refs: BTreeSet<String> = BTreeSet::new();
        let mut go_imports: BTreeSet<String> = BTreeSet::new();

        let ingest = |rel: &str,
                      merged: &mut param_source::ExtractedBindings,
                      visited: &mut BTreeSet<String>,
                      files_read: &mut usize,
                      bytes_read: &mut usize|
         -> Option<String> {
            let norm = rel.replace('\\', "/");
            if visited.contains(&norm) || *files_read >= MAX_HEADER_BINDING_FILES {
                return None;
            }
            let cached = self.load_source(&norm).ok()?;
            let size = cached.content.len();
            if bytes_read.saturating_add(size) > MAX_HEADER_BINDING_BYTES {
                return None;
            }
            visited.insert(norm);
            *files_read += 1;
            *bytes_read += size;
            let text = cached.full_anchor_text();
            let literals = literal_spans(&text, language);
            merged.merge(param_source::ExtractedBindings::extract(
                syntax, &text, &literals,
            ));
            Some(text)
        };

        // 1. Cited file itself.
        if let Some(text) = ingest(
            &citation.file,
            &mut merged,
            &mut visited,
            &mut files_read,
            &mut bytes_read,
        ) {
            if syntax == Syntax::Blood {
                blood_refs.extend(blood_referenced_prefixes(&text));
            } else if syntax == Syntax::Go {
                go_imports.extend(go_import_paths(&text));
            }
        }

        // 2. Same-directory sibling files (same extension, non-test).
        let cited_dir = Path::new(&citation.file)
            .parent()
            .unwrap_or_else(|| Path::new(""));
        for sibling in list_same_ext_siblings(&self.repo_root, cited_dir, &ext) {
            if let Some(text) = ingest(
                &sibling,
                &mut merged,
                &mut visited,
                &mut files_read,
                &mut bytes_read,
            ) {
                if syntax == Syntax::Blood {
                    blood_refs.extend(blood_referenced_prefixes(&text));
                } else if syntax == Syntax::Go {
                    go_imports.extend(go_import_paths(&text));
                }
            }
        }

        // 3. Referenced packages in the same repo (bounded, repo-confined).
        if syntax == Syntax::Blood && !blood_refs.is_empty() {
            let mut candidate_dirs: Vec<PathBuf> = Vec::new();
            let mut visited_dirs: BTreeSet<PathBuf> = BTreeSet::new();
            visited_dirs.insert(cited_dir.to_path_buf());

            // Ancestor directories (e.g. `pkg/gate/http` -> `pkg/gate`).
            let mut dir = cited_dir.to_path_buf();
            for _ in 0..MAX_HEADER_BINDING_PARENT_LEVELS {
                let Some(parent) = dir.parent() else {
                    break;
                };
                if parent == dir {
                    break;
                }
                dir = parent.to_path_buf();
                if visited_dirs.insert(dir.clone()) {
                    candidate_dirs.push(dir.clone());
                }
            }

            // Direct namespace-to-directory mapping (e.g. `keel.gate.http` ->
            // `pkg/gate/http`, `src/gate/http`, `gate/http`).
            for ns in &blood_refs {
                let segs: Vec<&str> = ns.split('.').collect();
                if segs.len() >= 2 {
                    let tail = segs[1..].join("/");
                    for root in ["pkg", "src", ""] {
                        let cand = if root.is_empty() {
                            PathBuf::from(&tail)
                        } else {
                            PathBuf::from(root).join(&tail)
                        };
                        if visited_dirs.insert(cand.clone()) {
                            candidate_dirs.push(cand);
                        }
                    }
                }
            }

            // Process queue so a referenced package (e.g. `keel.gate.http`)
            // can pull in its own referenced package (`keel.gate`).
            let mut idx = 0usize;
            while idx < candidate_dirs.len() && files_read < MAX_HEADER_BINDING_FILES {
                let cand = candidate_dirs[idx].clone();
                idx += 1;
                let files = list_same_ext_siblings(&self.repo_root, &cand, &ext);
                if files.is_empty() {
                    continue;
                }
                // Verify at least one file declares a referenced namespace.
                let mut matches_ref = false;
                let mut preloaded: Vec<String> = Vec::new();
                for rel in files {
                    if files_read + preloaded.len() >= MAX_HEADER_BINDING_FILES {
                        break;
                    }
                    let Ok(cached) = self.load_source(&rel) else {
                        continue;
                    };
                    if bytes_read + cached.content.len() > MAX_HEADER_BINDING_BYTES {
                        continue;
                    }
                    let text = cached.full_anchor_text();
                    if let Some(ns) = blood_declared_namespace(&text)
                        && blood_refs.contains(ns)
                    {
                        matches_ref = true;
                    }
                    preloaded.push(rel);
                }
                if !matches_ref {
                    continue;
                }
                for rel in preloaded {
                    if let Some(text) = ingest(
                        &rel,
                        &mut merged,
                        &mut visited,
                        &mut files_read,
                        &mut bytes_read,
                    ) {
                        for new_ns in blood_referenced_prefixes(&text) {
                            if blood_refs.insert(new_ns.clone()) {
                                let segs: Vec<&str> = new_ns.split('.').collect();
                                if segs.len() >= 2 {
                                    let tail = segs[1..].join("/");
                                    for root in ["pkg", "src", ""] {
                                        let next_dir = if root.is_empty() {
                                            PathBuf::from(&tail)
                                        } else {
                                            PathBuf::from(root).join(&tail)
                                        };
                                        if visited_dirs.insert(next_dir.clone()) {
                                            candidate_dirs.push(next_dir);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        } else if syntax == Syntax::Go && !go_imports.is_empty() {
            for import_path in go_imports {
                let segs: Vec<&str> = import_path.split('/').collect();
                for start in 0..segs.len() {
                    let tail = segs[start..].join("/");
                    let cand = Path::new(&tail);
                    if cand.is_absolute() || cand.components().any(|c| c == Component::ParentDir) {
                        continue;
                    }
                    let files = list_same_ext_siblings(&self.repo_root, cand, &ext);
                    if !files.is_empty() {
                        for rel in files {
                            let _ = ingest(
                                &rel,
                                &mut merged,
                                &mut visited,
                                &mut files_read,
                                &mut bytes_read,
                            );
                        }
                        break;
                    }
                }
                if files_read >= MAX_HEADER_BINDING_FILES {
                    break;
                }
            }
        }

        let arc = Arc::new(merged);
        if let Ok(mut cache) = self.header_bindings.lock() {
            cache.insert(citation.file.clone(), Arc::clone(&arc));
        }
        Some(arc)
    }

    /// The cited text for a target that is an allowed value, a bound or a
    /// pattern, and `None` for any other. Those are read from string literals
    /// and attributes that the other anchors do not look at.
    #[must_use]
    pub fn constraint_text(&self, citation: &Citation, target: &AnchorTarget) -> Option<String> {
        if !matches!(target, AnchorTarget::Constraint { .. }) {
            return None;
        }
        let cached = self.load_source(&citation.file).ok()?;
        Some(cached.constraint_text(citation.start_line, citation.end_line))
    }

    /// Verify an uncited `Description` annotation gated on its parent element.
    ///
    /// Returns [`ElementResult::Kept`] with [`Evidence::Inferred`] when the
    /// parent element passed verification, and
    /// [`ElementResult::Dropped`] with [`DropReason::AnchorMismatch`] (fully
    /// loggable via [`DroppedElement::into_drop_record`]) otherwise.
    #[must_use]
    pub fn verify_description(
        &self,
        task_id: impl Into<String>,
        pointer: impl Into<String>,
        parent_verified: bool,
    ) -> ElementResult {
        let request = ElementRequest::description(task_id, pointer, parent_verified);
        self.verify_element_citation(&request, &AnchorRules::empty())
    }

    /// Verify a batch of elements, partitioning kept elements and drop records
    /// while preserving input order.
    ///
    /// Accounting conservation holds: `kept.len() + dropped.len() ==
    /// elements.len()`.
    #[must_use]
    pub fn verify_element_batch(
        &self,
        elements: &[ElementRequest],
        rules: &AnchorRules<'_>,
    ) -> ElementBatchResult {
        let mut result = ElementBatchResult::default();
        for element in elements {
            match self.verify_element_citation(element, rules) {
                ElementResult::Kept(kept) => result.kept.push(kept),
                ElementResult::Dropped(dropped) => result.dropped.push(dropped),
            }
        }
        result
    }
}

#[derive(Debug, Clone)]
pub(super) struct BloodApiService {
    pub(super) name: String,
    pub(super) body_open: usize,
    pub(super) body_close: usize,
    pub(super) methods: std::collections::BTreeMap<String, BloodHttpStatusArg>,
}

#[derive(Debug, Clone)]
pub(super) struct BloodLayerBlock {
    pub(super) service_path: String,
    pub(super) body_open: usize,
    pub(super) body_close: usize,
}

pub(super) fn blood_brace_depth(masked_slice: &str) -> isize {
    let mut depth = 0isize;
    for byte in masked_slice.bytes() {
        match byte {
            b'{' => depth += 1,
            b'}' => depth = (depth - 1).max(0),
            _ => {}
        }
    }
    depth
}

pub(super) fn blood_is_test_dir(dir: &Path) -> bool {
    dir.components().any(|comp| {
        comp.as_os_str()
            .to_str()
            .is_some_and(|seg| matches!(seg, "tests" | "testdata"))
    })
}

pub(super) fn blood_line_start_offset(text: &str, line_1_based: usize) -> usize {
    if line_1_based <= 1 {
        return 0;
    }
    let mut line = 1usize;
    for (idx, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            line += 1;
            if line == line_1_based {
                return idx + 1;
            }
        }
    }
    text.len()
}

pub(super) fn blood_line_end_offset(text: &str, line_1_based: usize) -> usize {
    if line_1_based == 0 {
        return 0;
    }
    let mut line = 1usize;
    for (idx, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            if line == line_1_based {
                return idx + 1;
            }
            line += 1;
        }
    }
    text.len()
}

pub(super) fn blood_find_fn_offset_on_line(
    masked: &str,
    line_1_based: usize,
    fn_name: &str,
) -> Option<usize> {
    if line_1_based == 0 {
        return None;
    }
    let mut start = 0usize;
    if line_1_based > 1 {
        let mut line = 1usize;
        for (idx, byte) in masked.bytes().enumerate() {
            if byte == b'\n' {
                line += 1;
                if line == line_1_based {
                    start = idx + 1;
                    break;
                }
            }
        }
        if line != line_1_based {
            return None;
        }
    }
    let end = masked[start..]
        .find('\n')
        .map_or(masked.len(), |rel| start + rel);
    let line_slice = &masked[start..end];
    for sig in blood_extract_fn_sigs(line_slice) {
        if sig.name == fn_name {
            return Some(start + sig.kw_offset);
        }
    }
    None
}

pub(super) fn blood_span_has_http_attr_before_fn(span_masked: &str, fn_kw_offset: usize) -> bool {
    let prefix = &span_masked[..fn_kw_offset];
    let mut offset = 0usize;
    let mut found = None;
    while let Some(rel) = prefix[offset..].find('@') {
        let at = offset + rel;
        if let Some((attr_end, status)) = blood_parse_http_attr_at(prefix, at) {
            let between = &prefix[attr_end..];
            if !between.contains('}') {
                found = Some(status);
            }
            offset = attr_end;
            continue;
        }
        offset = at + 1;
    }
    found.is_some_and(|st| st != BloodHttpStatusArg::Non200)
}

pub(super) fn blood_skip_attr_at(masked: &str, at: usize) -> Option<usize> {
    if masked.as_bytes().get(at) != Some(&b'@') {
        return None;
    }
    let (_, after_path) = blood_read_dotted_path(masked, at + 1)?;
    let after_ws = blood_skip_ws(masked, after_path);
    if masked.as_bytes().get(after_ws) == Some(&b'(') {
        let close = blood_find_matching(masked, after_ws, b'(', b')')?;
        Some(close + 1)
    } else {
        Some(after_path)
    }
}

pub(super) fn blood_skip_visibility(masked: &str, mut pos: usize) -> usize {
    loop {
        pos = blood_skip_ws(masked, pos);
        if let Some((word, end)) = blood_read_ident(masked, pos)
            && matches!(word, "pub" | "priv" | "mut")
        {
            pos = end;
            continue;
        }
        return pos;
    }
}

pub(super) fn parse_blood_api_services(masked: &str) -> Vec<BloodApiService> {
    let bytes = masked.as_bytes();
    let mut out = Vec::new();
    let mut offset = 0usize;
    while let Some(rel) = masked[offset..].find("@derive") {
        let start = offset + rel;
        let after_kw = start + "@derive".len();
        if bytes
            .get(after_kw)
            .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
        {
            offset = after_kw;
            continue;
        }
        let open = blood_skip_ws(masked, after_kw);
        if bytes.get(open) != Some(&b'(') {
            offset = after_kw;
            continue;
        }
        let Some(close) = blood_find_matching(masked, open, b'(', b')') else {
            offset = open + 1;
            continue;
        };
        let is_http_api = masked[open + 1..close]
            .split(',')
            .any(|item| item.trim() == "http.Api");
        if !is_http_api {
            offset = close + 1;
            continue;
        }
        let mut pos = close + 1;
        loop {
            pos = blood_skip_ws(masked, pos);
            if bytes.get(pos) == Some(&b'@')
                && let Some(next) = blood_skip_attr_at(masked, pos)
            {
                pos = next;
                continue;
            }
            break;
        }
        pos = blood_skip_visibility(masked, pos);
        let Some((kw, after_kw)) = blood_read_ident(masked, pos) else {
            offset = close + 1;
            continue;
        };
        if kw != "service" {
            offset = after_kw;
            continue;
        }
        let name_start = blood_skip_ws(masked, after_kw);
        let Some((name, after_name)) = blood_read_ident(masked, name_start) else {
            offset = after_kw;
            continue;
        };
        let body_open = blood_skip_ws(masked, after_name);
        if bytes.get(body_open) != Some(&b'{') {
            offset = after_name;
            continue;
        }
        let Some(body_close) = blood_find_matching(masked, body_open, b'{', b'}') else {
            offset = body_open + 1;
            continue;
        };

        let mut methods = std::collections::BTreeMap::new();
        let mut scan = body_open + 1;
        let mut pending: Option<BloodHttpStatusArg> = None;
        while scan < body_close {
            scan = blood_skip_ws(masked, scan);
            if scan >= body_close {
                break;
            }
            if bytes[scan] == b'@' {
                if let Some((attr_end, status)) = blood_parse_http_attr_at(masked, scan) {
                    pending = Some(status);
                    scan = attr_end;
                    continue;
                }
                if let Some(attr_end) = blood_skip_attr_at(masked, scan) {
                    scan = attr_end;
                    continue;
                }
                scan += 1;
                continue;
            }
            if let Some((word, after_word)) = blood_read_ident(masked, scan) {
                if matches!(word, "pub" | "priv") {
                    scan = after_word;
                    continue;
                }
                if word == "fn" {
                    let m_start = blood_skip_ws(masked, after_word);
                    if let Some((method_name, after_m)) = blood_read_ident(masked, m_start)
                        && let Some(status) = pending.take()
                    {
                        methods.insert(method_name.to_owned(), status);
                        scan = after_m;
                        continue;
                    }
                    pending = None;
                }
                scan = after_word;
                continue;
            }
            scan += 1;
        }

        out.push(BloodApiService {
            name: name.to_owned(),
            body_open,
            body_close,
            methods,
        });
        offset = body_close + 1;
    }
    out
}

pub(super) fn parse_blood_layer_blocks(masked: &str) -> Vec<BloodLayerBlock> {
    let bytes = masked.as_bytes();
    let mut out = Vec::new();
    let mut offset = 0usize;
    while let Some(rel) = masked[offset..].find("layer") {
        let start = offset + rel;
        let after_kw = start + "layer".len();
        let left_ok =
            start == 0 || !(bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_');
        let right_ok = after_kw >= bytes.len()
            || !(bytes[after_kw].is_ascii_alphanumeric() || bytes[after_kw] == b'_');
        if !left_ok || !right_ok {
            offset = start + 1;
            continue;
        }
        let line_start = masked[..start].rfind('\n').map_or(0, |p| p + 1);
        let prefix = masked[line_start..start].trim();
        if !(prefix.is_empty() || matches!(prefix, "pub" | "priv")) {
            offset = start + 1;
            continue;
        }
        let name_start = blood_skip_ws(masked, after_kw);
        let Some((_layer_name, mut pos)) = blood_read_dotted_path(masked, name_start) else {
            offset = after_kw;
            continue;
        };
        pos = blood_skip_ws(masked, pos);
        if bytes.get(pos) == Some(&b'(') {
            let Some(close) = blood_find_matching(masked, pos, b'(', b')') else {
                offset = pos + 1;
                continue;
            };
            pos = blood_skip_ws(masked, close + 1);
        }
        if bytes.get(pos) != Some(&b':') {
            offset = pos;
            continue;
        }
        pos = blood_skip_ws(masked, pos + 1);
        let Some((service_path, after_svc)) = blood_read_dotted_path(masked, pos) else {
            offset = pos;
            continue;
        };
        pos = blood_skip_ws(masked, after_svc);
        if bytes.get(pos) == Some(&b'<')
            && let Some(close) = blood_find_matching(masked, pos, b'<', b'>')
        {
            pos = blood_skip_ws(masked, close + 1);
        }
        // Skip optional `needs { ... }`, `fails { ... }`, `where ...` clauses.
        let mut body_open = None;
        while pos < bytes.len() {
            pos = blood_skip_ws(masked, pos);
            if pos >= bytes.len() {
                break;
            }
            if bytes[pos] == b'{' {
                body_open = Some(pos);
                break;
            }
            if let Some((word, end)) = blood_read_ident(masked, pos) {
                if matches!(word, "needs" | "fails" | "where") {
                    pos = blood_skip_ws(masked, end);
                    if bytes.get(pos) == Some(&b'{')
                        && let Some(close) = blood_find_matching(masked, pos, b'{', b'}')
                    {
                        pos = close + 1;
                        continue;
                    }
                }
                pos = end;
                continue;
            }
            if bytes[pos] == b';' {
                break;
            }
            pos += 1;
        }
        let Some(open) = body_open else {
            offset = after_svc;
            continue;
        };
        let Some(close) = blood_find_matching(masked, open, b'{', b'}') else {
            offset = open + 1;
            continue;
        };
        out.push(BloodLayerBlock {
            service_path,
            body_open: open,
            body_close: close,
        });
        offset = after_svc;
    }
    out
}
