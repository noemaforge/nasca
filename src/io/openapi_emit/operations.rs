//! `paths`, operation, response, header, example, and body-schema rendering.

use super::*;

impl<'a> Emitter<'a> {
    pub(super) fn build_paths(
        &mut self,
        routes: &[RouteFragment],
    ) -> Result<(Yaml, Option<Yaml>), EmitError> {
        let mut grouped: BTreeMap<&str, Vec<&RouteFragment>> = BTreeMap::new();
        let mut static_fallback: Option<&RouteFragment> = None;
        for route in routes {
            if is_static_fallback_route(route) {
                if static_fallback.is_some() {
                    return Err(EmitError::DuplicateOperation {
                        method: route.method.as_str().to_owned(),
                        path: route.path.clone(),
                    });
                }
                static_fallback = Some(route);
            } else {
                grouped.entry(route.path.as_str()).or_default().push(route);
            }
        }
        let mut paths = Vec::new();
        for (path, mut path_routes) in grouped {
            path_routes.sort_by_key(|route| method_rank(route.method));
            for pair in path_routes.windows(2) {
                if pair[0].method == pair[1].method {
                    return Err(EmitError::DuplicateOperation {
                        method: pair[0].method.as_str().to_owned(),
                        path: path.to_owned(),
                    });
                }
            }
            let mut item = Vec::new();
            for route in path_routes {
                let method_key = route.method.as_str().to_ascii_lowercase();
                let pointer = route_pointer(route.method.as_str(), &route.path);
                item.push((method_key, self.build_route(route, &pointer, false)?));
            }
            paths.push((path.to_owned(), Yaml::Map(item)));
        }
        let static_fallback = match static_fallback {
            Some(route) => {
                let pointer = static_fallback_pointer();
                Some(self.build_route(route, &pointer, true)?)
            }
            None => None,
        };
        Ok((Yaml::Map(paths), static_fallback))
    }

    /// Enforce that a non-fallback operation path is a normalized OpenAPI
    /// template whose `{name}` variables match exactly one `in: path`
    /// parameter each, with no undeclared or duplicated path parameters.
    pub(super) fn validate_route_path(
        &self,
        route: &RouteFragment,
        pointer: &str,
    ) -> Result<(), EmitError> {
        let template = normalize_path_template(&route.path);
        if !template.is_expressible() {
            return Err(EmitError::UnsupportedPathTemplate {
                pointer: pointer.to_owned(),
                path: route.path.clone(),
                forms: template
                    .unsupported
                    .iter()
                    .map(ToString::to_string)
                    .collect(),
            });
        }
        if template.path != route.path {
            return Err(EmitError::UnnormalizedPath {
                pointer: pointer.to_owned(),
                path: route.path.clone(),
                normalized: template.path,
            });
        }
        let mut declared: BTreeMap<&str, usize> = BTreeMap::new();
        for parameter in &route.parameters {
            if parameter.location == ParameterLocation::Path {
                *declared.entry(parameter.name.as_str()).or_default() += 1;
            }
        }
        let missing: Vec<String> = template
            .parameters
            .iter()
            .filter(|name| !declared.contains_key(name.as_str()))
            .cloned()
            .collect();
        let undeclared: Vec<String> = declared
            .keys()
            .filter(|name| !template.declares(name))
            .map(|name| (*name).to_owned())
            .collect();
        let duplicate: Vec<String> = declared
            .iter()
            .filter(|(_, count)| **count > 1)
            .map(|(name, _)| (*name).to_owned())
            .collect();
        if missing.is_empty() && undeclared.is_empty() && duplicate.is_empty() {
            Ok(())
        } else {
            Err(EmitError::PathParameterMismatch {
                pointer: pointer.to_owned(),
                path: route.path.clone(),
                missing,
                undeclared,
                duplicate,
            })
        }
    }

    pub(super) fn build_route(
        &mut self,
        route: &RouteFragment,
        pointer: &str,
        static_fallback: bool,
    ) -> Result<Yaml, EmitError> {
        let pointer = pointer.to_owned();
        if !static_fallback {
            self.validate_route_path(route, &pointer)?;
        }
        self.record_structural(&pointer, Evidence::Cited, &route.operation_citation)?;
        let summary_pointer = append_token(&pointer, "summary");
        let description_pointer = append_token(&pointer, "description");
        let security_pointer = append_token(&pointer, "security");
        if route.summary.is_some() {
            self.record_description(&summary_pointer)?;
        }
        if route.description.is_some() {
            self.record_description(&description_pointer)?;
        }

        let mut entries = Vec::new();
        if static_fallback {
            entries.push((
                "method".to_owned(),
                Yaml::Str(route.method.as_str().to_owned()),
            ));
            entries.push(("path".to_owned(), Yaml::Str(route.path.clone())));
            entries.push((
                "transport".to_owned(),
                Yaml::Str(route.transport.as_str().to_owned()),
            ));
        }
        if let Some(summary) = &route.summary {
            entries.push(("summary".to_owned(), Yaml::Str(summary.clone())));
        }
        if let Some(description) = &route.description {
            entries.push(("description".to_owned(), Yaml::Str(description.clone())));
        }
        if let Some(operation_id) = &route.operation_id {
            entries.push(("operationId".to_owned(), Yaml::Str(operation_id.clone())));
        }
        if !route.parameters.is_empty() {
            let params_ptr = append_token(&pointer, "parameters");
            let mut parameters = Vec::new();
            for (index, parameter) in route.parameters.iter().enumerate() {
                let param_ptr = append_token(&params_ptr, &index.to_string());
                parameters.push(self.build_parameter(&param_ptr, parameter)?);
            }
            entries.push(("parameters".to_owned(), Yaml::Seq(parameters)));
        }
        if let Some(body) = &route.request_body {
            let body_ptr = append_token(&pointer, "requestBody");
            entries.push((
                "requestBody".to_owned(),
                self.build_request_body(&body_ptr, body)?,
            ));
        }
        let responses_ptr = append_token(&pointer, "responses");
        let mut responses = Vec::new();
        for (status, response) in &route.responses {
            let response_ptr = append_token(&responses_ptr, status);
            responses.push((
                status.clone(),
                self.build_response(&response_ptr, status, response)?,
            ));
        }
        entries.push(("responses".to_owned(), Yaml::Map(responses)));
        let all_security = route.all_security();
        let mut inline_children = vec![
            ("summary".to_owned(), summary_pointer),
            ("description".to_owned(), description_pointer),
        ];
        if all_security.len() == 1 {
            self.record_structural(
                &security_pointer,
                Evidence::Cited,
                &all_security[0].citation,
            )?;
            entries.push((
                "security".to_owned(),
                Yaml::Seq(vec![Yaml::Map(vec![(
                    all_security[0].name.clone(),
                    Yaml::Seq(Vec::new()),
                )])]),
            ));
            inline_children.push(("security".to_owned(), security_pointer));
        } else if all_security.len() > 1 {
            let mut requirements = Vec::with_capacity(all_security.len());
            for (index, security) in all_security.iter().enumerate() {
                let item_pointer = append_token(&security_pointer, &index.to_string());
                self.record_structural(&item_pointer, Evidence::Cited, &security.citation)?;
                requirements.push(Yaml::Map(vec![(
                    security.name.clone(),
                    Yaml::Seq(Vec::new()),
                )]));
                inline_children.push((format!("security/{index}"), item_pointer));
            }
            entries.push(("security".to_owned(), Yaml::Seq(requirements)));
        }
        if route.transport != Transport::Http && !static_fallback {
            entries.push((
                "x-transport".to_owned(),
                Yaml::Str(route.transport.as_str().to_owned()),
            ));
        }
        self.attach_inline_evidence(&mut entries, &pointer, &inline_children);
        Ok(Yaml::Map(entries))
    }

    pub(super) fn build_parameter(
        &mut self,
        pointer: &str,
        parameter: &ParameterDraft,
    ) -> Result<Yaml, EmitError> {
        self.record_structural(pointer, Evidence::Cited, &parameter.citation)?;
        let description_pointer = append_token(pointer, "description");
        if parameter.description.is_some() {
            self.record_description(&description_pointer)?;
        }
        let mut entries = vec![
            ("name".to_owned(), Yaml::Str(parameter.name.clone())),
            (
                "in".to_owned(),
                Yaml::Str(parameter.location.as_str().to_owned()),
            ),
            (
                "required".to_owned(),
                Yaml::Bool(parameter.required || parameter.location == ParameterLocation::Path),
            ),
        ];
        if let Some(description) = &parameter.description {
            entries.push(("description".to_owned(), Yaml::Str(description.clone())));
        }
        let mut schema = vec![(
            "type".to_owned(),
            self.type_yaml(pointer, parameter.schema_type),
        )];
        if let Some(format) = &parameter.format {
            schema.push(("format".to_owned(), Yaml::Str(format.clone())));
        }
        if let Some(pattern) = &parameter.pattern {
            schema.push(("pattern".to_owned(), Yaml::Str(pattern.clone())));
        }
        let mut children = self.build_constraints(
            pointer,
            &parameter.constraints,
            None,
            Evidence::Cited,
            &mut schema,
        )?;
        children.insert(0, ("description".to_owned(), description_pointer));
        entries.push(("schema".to_owned(), Yaml::Map(schema)));
        self.attach_inline_evidence(&mut entries, pointer, &children);
        Ok(Yaml::Map(entries))
    }

    pub(super) fn build_request_body(
        &mut self,
        pointer: &str,
        body: &RequestBodyDraft,
    ) -> Result<Yaml, EmitError> {
        self.record_structural(pointer, Evidence::Cited, &body.citation)?;
        let description_pointer = append_token(pointer, "description");
        if body.description.is_some() {
            self.record_description(&description_pointer)?;
        }
        let schema = if let Some(items) = &body.items {
            let items =
                self.build_schema_node(&append_token(pointer, "items"), items, Evidence::Cited)?;
            Yaml::Map(vec![
                ("type".to_owned(), Yaml::Str("array".to_owned())),
                ("items".to_owned(), items),
            ])
        } else {
            self.build_body_schema(pointer, body.schema_ref.as_deref(), &body.properties)?
        };
        let mut entries = Vec::new();
        if body.required {
            entries.push(("required".to_owned(), Yaml::Bool(true)));
        }
        if let Some(description) = &body.description {
            entries.push(("description".to_owned(), Yaml::Str(description.clone())));
        }
        entries.push((
            "content".to_owned(),
            Yaml::Map(vec![(
                body.content_type.clone(),
                Yaml::Map(vec![("schema".to_owned(), schema)]),
            )]),
        ));
        self.attach_inline_evidence(
            &mut entries,
            pointer,
            &[("description".to_owned(), description_pointer)],
        );
        Ok(Yaml::Map(entries))
    }
}

impl<'a> Emitter<'a> {
    pub(super) fn build_response(
        &mut self,
        pointer: &str,
        status: &str,
        response: &ResponseDraft,
    ) -> Result<Yaml, EmitError> {
        self.record_structural(pointer, Evidence::Cited, &response.citation)?;
        let description_pointer = append_token(pointer, "description");
        if response.description.is_some() {
            self.record_description(&description_pointer)?;
        }
        // OpenAPI 3.1 requires a response `description` string; when the draft
        // carries none we emit the HTTP reason phrase for the status (for
        // example `"OK"` for 200) as a deterministic, non-inferred default.
        // The default is not an evidence element: only an explicitly drafted
        // description is recorded as `inferred`.
        let default_description = status_reason_phrase(status);
        let mut entries = vec![(
            "description".to_owned(),
            Yaml::Str(
                response
                    .description
                    .clone()
                    .unwrap_or_else(|| default_description.to_owned()),
            ),
        )];
        if !response.headers.is_empty() {
            let headers_ptr = append_token(pointer, "headers");
            let mut headers = Vec::new();
            for (name, header) in &response.headers {
                let header_ptr = append_token(&headers_ptr, name);
                headers.push((name.clone(), self.build_header(&header_ptr, header)?));
            }
            entries.push(("headers".to_owned(), Yaml::Map(headers)));
        }
        if response.has_schema() || response.content_type.is_some() {
            let media_type = response
                .content_type
                .clone()
                .unwrap_or_else(|| "application/json".to_owned());
            let mut media_value = if let Some(items) = &response.items {
                let items = self.build_schema_node(
                    &append_token(pointer, "items"),
                    items,
                    Evidence::Cited,
                )?;
                let schema = Yaml::Map(vec![
                    ("type".to_owned(), Yaml::Str("array".to_owned())),
                    ("items".to_owned(), items),
                ]);
                vec![("schema".to_owned(), schema)]
            } else if response.has_schema() {
                let schema = self.build_body_schema(
                    pointer,
                    response.schema_ref.as_deref(),
                    &response.properties,
                )?;
                vec![("schema".to_owned(), schema)]
            } else {
                Vec::new()
            };
            let examples = self.build_examples(pointer);
            if !examples.is_empty() {
                media_value.push(("examples".to_owned(), Yaml::Map(examples)));
            }
            entries.push((
                "content".to_owned(),
                Yaml::Map(vec![(media_type, Yaml::Map(media_value))]),
            ));
        }
        let mut inline_children = vec![("description".to_owned(), description_pointer)];
        if let Some(sse) = &response.sse {
            let sse_ptr = append_token(pointer, "x-nasca-sse");
            let sse_yaml = self.build_sse_stream(&sse_ptr, sse, &mut inline_children)?;
            entries.push(("x-nasca-sse".to_owned(), sse_yaml));
        }
        self.attach_inline_evidence(&mut entries, pointer, &inline_children);
        Ok(Yaml::Map(entries))
    }

    pub(super) fn build_sse_stream(
        &mut self,
        pointer: &str,
        sse: &crate::core::sse_contract::SseStreamDraft,
        inline_children: &mut Vec<(String, String)>,
    ) -> Result<Yaml, EmitError> {
        let mut entries = vec![(
            "idOrdering".to_owned(),
            Yaml::Str(sse.id_ordering.as_str().to_owned()),
        )];
        if sse.last_event_id_reconnect {
            entries.push(("lastEventIdReconnect".to_owned(), Yaml::Bool(true)));
            if let Some(reconnect_citation) = &sse.reconnect_citation {
                let rec_ptr = append_token(pointer, "reconnect");
                self.record_structural(&rec_ptr, Evidence::Cited, reconnect_citation)?;
                inline_children.push(("x-nasca-sse/reconnect".to_owned(), rec_ptr));
            }
        }
        if let Some(heartbeat) = &sse.heartbeat {
            let hb_ptr = append_token(pointer, "heartbeat");
            self.record_structural(&hb_ptr, Evidence::Cited, &heartbeat.citation)?;
            entries.push((
                "heartbeat".to_owned(),
                Yaml::Map(vec![(
                    "comment".to_owned(),
                    Yaml::Str(heartbeat.comment.clone()),
                )]),
            ));
            inline_children.push(("x-nasca-sse/heartbeat".to_owned(), hb_ptr));
        }
        if let Some(description) = &sse.description {
            let desc_ptr = append_token(pointer, "description");
            self.record_description(&desc_ptr)?;
            entries.push(("description".to_owned(), Yaml::Str(description.clone())));
            inline_children.push(("x-nasca-sse/description".to_owned(), desc_ptr));
        }
        let events_ptr = append_token(pointer, "events");
        let mut sorted_events: Vec<&crate::core::sse_contract::SseEventDraft> =
            sse.events.iter().collect();
        sorted_events.sort_by(|a, b| a.name.cmp(&b.name));
        let mut event_entries = Vec::with_capacity(sorted_events.len());
        for event in sorted_events {
            let ev_ptr = append_token(&events_ptr, &event.name);
            self.record_structural(&ev_ptr, Evidence::Cited, &event.citation)?;
            let mut ev_fields = Vec::new();
            if event.schema_ref.is_some() || !event.properties.is_empty() {
                let schema = self.build_body_schema(
                    &ev_ptr,
                    event.schema_ref.as_deref(),
                    &event.properties,
                )?;
                ev_fields.push(("schema".to_owned(), schema));
            }
            if event.terminal {
                ev_fields.push(("terminal".to_owned(), Yaml::Bool(true)));
            }
            if event.reset {
                ev_fields.push(("reset".to_owned(), Yaml::Bool(true)));
            }
            if let Some(description) = &event.description {
                let desc_ptr = append_token(&ev_ptr, "description");
                self.record_description(&desc_ptr)?;
                ev_fields.push(("description".to_owned(), Yaml::Str(description.clone())));
                inline_children.push((
                    format!("x-nasca-sse/events/{}/description", event.name),
                    desc_ptr,
                ));
            }
            inline_children.push((format!("x-nasca-sse/events/{}", event.name), ev_ptr));
            event_entries.push((event.name.clone(), Yaml::Map(ev_fields)));
        }
        entries.push(("events".to_owned(), Yaml::Map(event_entries)));
        Ok(Yaml::Map(entries))
    }

    /// The captured examples of a response, by the step that got them.
    pub(super) fn build_examples(&mut self, pointer: &str) -> Vec<(String, Yaml)> {
        let examples: Vec<&'a Example> = self
            .examples
            .iter()
            .filter(|example| example.origin.pointer == pointer)
            .collect();
        self.shown.extend(&examples);
        examples
            .iter()
            .map(|example| {
                let value = json_yaml(&example.value.to_json());
                (
                    example.origin.step.clone(),
                    Yaml::Map(vec![("value".to_owned(), value)]),
                )
            })
            .collect()
    }

    pub(super) fn build_header(
        &mut self,
        pointer: &str,
        header: &PropertyDraft,
    ) -> Result<Yaml, EmitError> {
        self.record_structural(pointer, Evidence::Cited, &header.citation)?;
        let description_pointer = append_token(pointer, "description");
        if header.description.is_some() {
            self.record_description(&description_pointer)?;
        }
        let mut entries = Vec::new();
        if let Some(description) = &header.description {
            entries.push(("description".to_owned(), Yaml::Str(description.clone())));
        }
        entries.push(("required".to_owned(), Yaml::Bool(header.required)));
        let (schema, mut children) = self.build_header_schema(pointer, header)?;
        children.insert(0, ("description".to_owned(), description_pointer));
        entries.push(("schema".to_owned(), schema));
        self.attach_inline_evidence(&mut entries, pointer, &children);
        Ok(Yaml::Map(entries))
    }

    pub(super) fn build_header_schema(
        &mut self,
        pointer: &str,
        header: &PropertyDraft,
    ) -> Result<(Yaml, Vec<(String, String)>), EmitError> {
        let mut entries = vec![(
            "type".to_owned(),
            self.type_yaml(pointer, header.schema_type),
        )];
        if let Some(format) = &header.format {
            entries.push(("format".to_owned(), Yaml::Str(format.clone())));
        }
        let children = self.build_constraints(
            pointer,
            &header.constraints,
            header.pattern.as_deref(),
            Evidence::Cited,
            &mut entries,
        )?;
        if header.schema_type == SchemaType::Object {
            let required = required_properties(&header.properties);
            if !required.is_empty() {
                entries.push(("required".to_owned(), Yaml::Seq(required)));
            }
            if !header.properties.is_empty() {
                let props_ptr = append_token(pointer, "properties");
                let mut properties = Vec::new();
                for (name, nested) in &header.properties {
                    let nested_ptr = append_token(&props_ptr, name);
                    properties.push((
                        name.clone(),
                        self.build_schema_node(&nested_ptr, nested, Evidence::Cited)?,
                    ));
                }
                entries.push(("properties".to_owned(), Yaml::Map(properties)));
            }
        }
        if header.schema_type == SchemaType::Array
            && let Some(items) = &header.items
        {
            let items_ptr = append_token(pointer, "items");
            let items_yaml = self.build_schema_node(&items_ptr, items, Evidence::Cited)?;
            entries.push(("items".to_owned(), items_yaml));
        }
        Ok((Yaml::Map(entries), children))
    }

    pub(super) fn build_body_schema(
        &mut self,
        pointer: &str,
        schema_ref: Option<&str>,
        properties: &BTreeMap<String, PropertyDraft>,
    ) -> Result<Yaml, EmitError> {
        if let Some(target) = schema_ref {
            self.check_schema_ref(pointer, target)?;
            return Ok(Yaml::Map(vec![(
                "$ref".to_owned(),
                Yaml::Str(format!("#/components/schemas/{}", escape_token(target))),
            )]));
        }
        let mut entries = vec![("type".to_owned(), Yaml::Str("object".to_owned()))];
        let required = required_properties(properties);
        if !required.is_empty() {
            entries.push(("required".to_owned(), Yaml::Seq(required)));
        }
        if !properties.is_empty() {
            let props_ptr = append_token(pointer, "properties");
            let mut property_entries = Vec::new();
            for (name, property) in properties {
                let prop_ptr = append_token(&props_ptr, name);
                property_entries.push((
                    name.clone(),
                    self.build_schema_node(&prop_ptr, property, Evidence::Cited)?,
                ));
            }
            entries.push(("properties".to_owned(), Yaml::Map(property_entries)));
        }
        Ok(Yaml::Map(entries))
    }
}
