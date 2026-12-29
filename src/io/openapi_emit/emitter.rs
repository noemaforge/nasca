//! Emission context, `components.schemas` rendering, and fragment YAML helpers.

use super::*;

pub(super) struct Emitter<'a> {
    pub(super) schema_names: BTreeSet<String>,
    pub(super) verified: BTreeMap<String, VerifiedAggregate>,
    pub(super) nullable: &'a BTreeSet<String>,
    pub(super) inline_evidence: bool,
    pub(super) entries: BTreeMap<String, RecordedEntry>,
    pub(super) examples: &'a [Example],
    /// The examples that the document has.
    pub(super) shown: Vec<&'a Example>,
}

impl<'a> Emitter<'a> {
    pub(super) fn record(
        &mut self,
        pointer: &str,
        structural: bool,
        default_evidence: Evidence,
        default_citation: Option<&Citation>,
    ) -> Result<(), EmitError> {
        let check_kind = if structural {
            ElementKind::Operation
        } else {
            ElementKind::Description
        };
        if !is_admissible(check_kind, default_evidence) {
            return Err(EmitError::InadmissibleEvidence {
                pointer: pointer.to_owned(),
                evidence: default_evidence,
            });
        }
        let mut evidence = default_evidence;
        let mut citation = default_citation.cloned();
        let mut depends_on = Vec::new();
        if let Some(verified) = self.verified.get(pointer) {
            // Filter-first admissibility, mirroring `core::merge::assemble_spec`:
            // every supplied entry is checked individually before any merging,
            // so an inadmissible `Inferred` or `Observed(0)` entry is rejected
            // on its own even when an admissible duplicate exists, and it never
            // silently poisons (or is laundered by) the valid grade.
            for grade in &verified.grades {
                if !is_admissible(check_kind, *grade) {
                    return Err(EmitError::InadmissibleEvidence {
                        pointer: pointer.to_owned(),
                        evidence: *grade,
                    });
                }
            }
            for grade in &verified.grades {
                evidence = merge_evidence(evidence, *grade);
            }
            if let Some(verified_citation) = &verified.citation {
                citation = Some(verified_citation.clone());
            }
            depends_on = verified.dependencies.iter().cloned().collect();
        }
        if self.entries.contains_key(pointer) {
            return Err(EmitError::DuplicatePointer {
                pointer: pointer.to_owned(),
            });
        }
        self.entries.insert(
            pointer.to_owned(),
            RecordedEntry {
                evidence,
                citation,
                depends_on,
            },
        );
        Ok(())
    }

    pub(super) fn record_structural(
        &mut self,
        pointer: &str,
        default_evidence: Evidence,
        citation: &Citation,
    ) -> Result<(), EmitError> {
        self.record(pointer, true, default_evidence, Some(citation))
    }

    pub(super) fn record_description(&mut self, pointer: &str) -> Result<(), EmitError> {
        self.record(pointer, false, Evidence::Inferred, None)
    }

    pub(super) fn attach_inline_evidence(
        &self,
        entries: &mut Vec<(String, Yaml)>,
        pointer: &str,
        children: &[(String, String)],
    ) {
        if !self.inline_evidence {
            return;
        }
        let Some(own) = self.entries.get(pointer) else {
            return;
        };
        let mut extension = vec![("evidence".to_owned(), Yaml::Str(own.evidence.as_str()))];
        if let Some(citation) = &own.citation {
            extension.push(("citation".to_owned(), citation_yaml(citation)));
        }
        if !own.depends_on.is_empty() {
            extension.push(("depends_on".to_owned(), dependencies_yaml(&own.depends_on)));
        }
        let mut child_entries = Vec::new();
        for (key, child_pointer) in children {
            if let Some(child) = self.entries.get(child_pointer) {
                let mut child_entry =
                    vec![("evidence".to_owned(), Yaml::Str(child.evidence.as_str()))];
                if let Some(citation) = &child.citation {
                    child_entry.push(("citation".to_owned(), citation_yaml(citation)));
                }
                if !child.depends_on.is_empty() {
                    child_entry.push((
                        "depends_on".to_owned(),
                        dependencies_yaml(&child.depends_on),
                    ));
                }
                child_entries.push((key.clone(), Yaml::Map(child_entry)));
            }
        }
        if !child_entries.is_empty() {
            extension.push(("children".to_owned(), Yaml::Map(child_entries)));
        }
        entries.push(("x-evidence".to_owned(), Yaml::Map(extension)));
    }

    pub(super) fn type_yaml(&self, pointer: &str, schema_type: SchemaType) -> Yaml {
        let types = json_schema_type_array(schema_type, self.nullable.contains(pointer));
        if types.len() == 1 {
            Yaml::Str(types[0].to_owned())
        } else {
            Yaml::FlowSeq(
                types
                    .into_iter()
                    .map(|name| Yaml::Str(name.to_owned()))
                    .collect(),
            )
        }
    }

    /// Write the allowed values, the pattern and the bounds of the element at
    /// `pointer`, and return the pointer of each for the inline evidence.
    pub(super) fn build_constraints(
        &mut self,
        pointer: &str,
        constraints: &Constraints,
        pattern: Option<&Cited<String>>,
        default_evidence: Evidence,
        entries: &mut Vec<(String, Yaml)>,
    ) -> Result<Vec<(String, String)>, EmitError> {
        let mut children = Vec::new();
        for (index, value) in constraints.values.iter().enumerate() {
            let child = enum_value_pointer(pointer, index);
            self.record_structural(&child, default_evidence, &value.citation)?;
            children.push((format!("enum/{index}"), child));
        }
        let nullable = self.nullable.contains(pointer);
        let values = constraint::written(nullable, &constraints.values);
        if !values.is_empty() {
            let values = values.into_iter().map(|value| match value {
                Some(value) => match value.value {
                    EnumValue::Text(value) => Yaml::Str(value),
                    EnumValue::Number(value) => Yaml::Number(value),
                },
                None => Yaml::Null,
            });
            entries.push(("enum".to_owned(), Yaml::Seq(values.collect())));
        }
        if let Some(pattern) = pattern {
            let child = append_token(pointer, "pattern");
            self.record_structural(&child, default_evidence, &pattern.citation)?;
            entries.push(("pattern".to_owned(), Yaml::Str(pattern.value.clone())));
            children.push(("pattern".to_owned(), child));
        }
        for (bound, value) in constraints.bounds() {
            let child = append_token(pointer, bound.keyword());
            self.record_structural(&child, default_evidence, &value.citation)?;
            entries.push((
                bound.keyword().to_owned(),
                Yaml::Number(value.value.clone()),
            ));
            children.push((bound.keyword().to_owned(), child));
        }
        Ok(children)
    }

    pub(super) fn check_schema_ref(&self, pointer: &str, target: &str) -> Result<(), EmitError> {
        if self.schema_names.contains(target) {
            Ok(())
        } else {
            Err(EmitError::DanglingRef {
                pointer: pointer.to_owned(),
                target: target.to_owned(),
            })
        }
    }
}

impl<'a> Emitter<'a> {
    pub(super) fn build_components(
        &mut self,
        schemas: &[&SchemaFragment],
        schemes: &BTreeMap<String, SecurityScheme>,
    ) -> Result<Option<Yaml>, EmitError> {
        if schemas.is_empty() && schemes.is_empty() {
            return Ok(None);
        }
        let mut components = Vec::new();
        if !schemas.is_empty() {
            let mut schema_entries = Vec::new();
            for schema in schemas {
                schema_entries.push((schema.name.clone(), self.build_schema(schema)?));
            }
            components.push(("schemas".to_owned(), Yaml::Map(schema_entries)));
        }
        if !schemes.is_empty() {
            let mut scheme_entries = Vec::new();
            for (name, scheme) in schemes {
                let pointer = security_scheme_pointer(name);
                self.record_structural(&pointer, Evidence::Cited, &scheme.citation)?;
                let mut scheme_object = match security_scheme_yaml(scheme)? {
                    Yaml::Map(entries) => entries,
                    _ => unreachable!("security_scheme_yaml always returns a mapping"),
                };
                self.attach_inline_evidence(&mut scheme_object, &pointer, &[]);
                scheme_entries.push((name.clone(), Yaml::Map(scheme_object)));
            }
            components.push(("securitySchemes".to_owned(), Yaml::Map(scheme_entries)));
        }
        Ok(Some(Yaml::Map(components)))
    }

    pub(super) fn build_schema(&mut self, schema: &SchemaFragment) -> Result<Yaml, EmitError> {
        let pointer = schema_pointer(&schema.name);
        let default_evidence = schema_evidence(schema.source_kind);
        self.record_structural(&pointer, default_evidence, &schema.citation)?;
        let description_pointer = append_token(&pointer, "description");
        if schema.description.is_some() {
            self.record_description(&description_pointer)?;
        }

        let mut entries = vec![(
            "type".to_owned(),
            Yaml::Str(schema.schema_type.as_str().to_owned()),
        )];
        if let Some(description) = &schema.description {
            entries.push(("description".to_owned(), Yaml::Str(description.clone())));
        }
        let mut children = self.build_constraints(
            &pointer,
            &schema.constraints,
            None,
            Evidence::Cited,
            &mut entries,
        )?;
        children.insert(0, ("description".to_owned(), description_pointer));
        let required = required_properties(&schema.properties);
        if !required.is_empty() {
            entries.push(("required".to_owned(), Yaml::Seq(required)));
        }
        if !schema.properties.is_empty() {
            let props_ptr = append_token(&pointer, "properties");
            let mut properties = Vec::new();
            for (name, property) in &schema.properties {
                let prop_ptr = append_token(&props_ptr, name);
                properties.push((
                    name.clone(),
                    self.build_schema_node(&prop_ptr, property, default_evidence)?,
                ));
            }
            entries.push(("properties".to_owned(), Yaml::Map(properties)));
        }
        self.attach_inline_evidence(&mut entries, &pointer, &children);
        Ok(Yaml::Map(entries))
    }

    pub(super) fn build_schema_node(
        &mut self,
        pointer: &str,
        property: &PropertyDraft,
        default_evidence: Evidence,
    ) -> Result<Yaml, EmitError> {
        self.record_structural(pointer, default_evidence, &property.citation)?;
        let description_pointer = append_token(pointer, "description");
        if property.description.is_some() {
            self.record_description(&description_pointer)?;
        }

        if let Some(target) = &property.schema_ref {
            self.check_schema_ref(pointer, target)?;
            return Ok(Yaml::Map(vec![(
                "$ref".to_owned(),
                Yaml::Str(format!("#/components/schemas/{}", escape_token(target))),
            )]));
        }
        let mut entries = vec![(
            "type".to_owned(),
            self.type_yaml(pointer, property.schema_type),
        )];
        if let Some(format) = &property.format {
            entries.push(("format".to_owned(), Yaml::Str(format.clone())));
        }
        if let Some(description) = &property.description {
            entries.push(("description".to_owned(), Yaml::Str(description.clone())));
        }
        let mut children = self.build_constraints(
            pointer,
            &property.constraints,
            property.pattern.as_deref(),
            Evidence::Cited,
            &mut entries,
        )?;
        children.insert(0, ("description".to_owned(), description_pointer));
        if property.schema_type == SchemaType::Object {
            let required = required_properties(&property.properties);
            if !required.is_empty() {
                entries.push(("required".to_owned(), Yaml::Seq(required)));
            }
            if !property.properties.is_empty() {
                let props_ptr = append_token(pointer, "properties");
                let mut properties = Vec::new();
                for (name, nested) in &property.properties {
                    let nested_ptr = append_token(&props_ptr, name);
                    properties.push((
                        name.clone(),
                        self.build_schema_node(&nested_ptr, nested, default_evidence)?,
                    ));
                }
                entries.push(("properties".to_owned(), Yaml::Map(properties)));
            }
        }
        if property.schema_type == SchemaType::Array
            && let Some(items) = &property.items
        {
            let items_ptr = append_token(pointer, "items");
            let items_yaml = self.build_schema_node(&items_ptr, items, default_evidence)?;
            entries.push(("items".to_owned(), items_yaml));
        }
        self.attach_inline_evidence(&mut entries, pointer, &children);
        Ok(Yaml::Map(entries))
    }
}

pub(super) fn schema_evidence(source_kind: SourceKind) -> Evidence {
    match source_kind {
        SourceKind::DeterministicStatic => Evidence::Static,
        SourceKind::LlmDraft => Evidence::Cited,
    }
}

pub(super) fn required_properties(properties: &BTreeMap<String, PropertyDraft>) -> Vec<Yaml> {
    properties
        .iter()
        .filter(|(_, property)| property.required)
        .map(|(name, _)| Yaml::Str(name.clone()))
        .collect()
}

pub(super) const METHOD_ORDER: [Method; 7] = [
    Method::Get,
    Method::Post,
    Method::Put,
    Method::Patch,
    Method::Delete,
    Method::Head,
    Method::Options,
];

pub(super) fn method_rank(method: Method) -> usize {
    METHOD_ORDER
        .iter()
        .position(|candidate| *candidate == method)
        .unwrap_or(METHOD_ORDER.len())
}

pub(super) fn security_scheme_yaml(scheme: &SecurityScheme) -> Result<Yaml, EmitError> {
    let entries = match scheme.scheme.as_str() {
        "bearer" | "basic" | "digest" => vec![
            ("type".to_owned(), Yaml::Str("http".to_owned())),
            ("scheme".to_owned(), Yaml::Str(scheme.scheme.clone())),
        ],
        "api_key" => {
            let location = scheme.effective_location();
            let key_name = match location {
                ApiKeyLocation::Cookie => scheme
                    .cookie_name
                    .clone()
                    .unwrap_or_else(|| scheme.name.clone()),
                ApiKeyLocation::Header => scheme
                    .header_name
                    .clone()
                    .unwrap_or_else(|| scheme.name.clone()),
                ApiKeyLocation::Query => scheme.name.clone(),
            };
            vec![
                ("type".to_owned(), Yaml::Str("apiKey".to_owned())),
                ("in".to_owned(), Yaml::Str(location.as_str().to_owned())),
                ("name".to_owned(), Yaml::Str(key_name)),
            ]
        }
        "oauth2" => vec![
            ("type".to_owned(), Yaml::Str("oauth2".to_owned())),
            ("flows".to_owned(), Yaml::Map(Vec::new())),
        ],
        "openIdConnect" => vec![
            ("type".to_owned(), Yaml::Str("openIdConnect".to_owned())),
            ("openIdConnectUrl".to_owned(), Yaml::Str(String::new())),
        ],
        other => {
            return Err(EmitError::InvalidSecurityScheme {
                name: scheme.name.clone(),
                scheme: other.to_owned(),
            });
        }
    };
    Ok(Yaml::Map(entries))
}

pub(super) fn citation_yaml(citation: &Citation) -> Yaml {
    Yaml::Map(vec![
        ("file".to_owned(), Yaml::Str(citation.file.clone())),
        (
            "start_line".to_owned(),
            Yaml::Int(i64::from(citation.start_line)),
        ),
        (
            "end_line".to_owned(),
            Yaml::Int(i64::from(citation.end_line)),
        ),
    ])
}

/// YAML mapping for one declared dependency, matching `$defs.dependency` in
/// the published evidence schema (optional fields omitted).
pub(super) fn dependency_yaml(dependency: &Dependency) -> Yaml {
    let mut fields = vec![
        ("file".to_owned(), Yaml::Str(dependency.file.clone())),
        (
            "kind".to_owned(),
            Yaml::Str(dependency.kind.as_str().to_owned()),
        ),
    ];
    if let Some((start, end)) = dependency.span() {
        fields.push(("start_line".to_owned(), Yaml::Int(i64::from(start))));
        fields.push(("end_line".to_owned(), Yaml::Int(i64::from(end))));
    }
    if let Some(name) = &dependency.name {
        fields.push(("name".to_owned(), Yaml::Str(name.clone())));
    }
    Yaml::Map(fields)
}

pub(super) fn dependencies_yaml(dependencies: &[Dependency]) -> Yaml {
    Yaml::Seq(dependencies.iter().map(dependency_yaml).collect())
}
