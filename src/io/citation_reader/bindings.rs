use super::*;
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use crate::core::citation::{CitationFacts, DropReason, VerifyResult, verify_element};
use crate::core::evidence::{ElementKind, Evidence};
use crate::core::fragment::{ParameterLocation, description_allowed};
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
        rules.matches_in(kind, target, text, language)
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
