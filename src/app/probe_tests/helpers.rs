use super::*;

pub(in crate::app) struct TestServer {
    pub(in crate::app) base_url: String,
    recorded: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl TestServer {
    pub(in crate::app) fn start<F>(handler: F) -> Self
    where
        F: Fn(usize) -> (u16, String) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind test server");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().expect("addr").port();
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let recorded_thread = Arc::clone(&recorded);
        let stop_thread = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            let mut count = 0usize;
            while !stop_thread.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                        let request = read_request_line(&mut stream).unwrap_or_default();
                        recorded_thread.lock().unwrap().push(request);
                        let (status, body) = handler(count);
                        count += 1;
                        write_json_response(&mut stream, status, &body);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(1));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            base_url: format!("http://127.0.0.1:{port}"),
            recorded,
            stop,
            handle: Some(handle),
        }
    }

    pub(in crate::app) fn finish(mut self) -> Vec<String> {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            handle.join().expect("join server");
        }
        self.recorded.lock().unwrap().clone()
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

pub(super) fn read_request_line(stream: &mut TcpStream) -> std::io::Result<String> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.windows(4).any(|window| window == b"\r\n\r\n") || buffer.len() > 16 * 1024 {
            break;
        }
    }
    let text = String::from_utf8_lossy(&buffer);
    Ok(text.lines().next().unwrap_or_default().to_owned())
}

pub(super) fn write_json_response(stream: &mut TcpStream, status: u16, body: &str) {
    let reason = match status {
        200 => "OK",
        404 => "Not Found",
        500 => "Internal Server Error",
        _ => "Status",
    };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

pub(super) fn citation() -> Citation {
    Citation {
        file: "src/server.rs".to_owned(),
        start_line: 1,
        end_line: 1,
        snippet: "pub struct RunSummary {".to_owned(),
    }
}

pub(super) fn schema_fragment(properties: &[(&str, SchemaType, bool)]) -> SchemaFragment {
    let mut map = BTreeMap::new();
    for (name, schema_type, required) in properties {
        map.insert(
            (*name).to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: *schema_type,
                format: None,
                schema_ref: None,
                required: *required,
                citation: citation(),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            },
        );
    }
    SchemaFragment {
        constraints: crate::core::fragment::Constraints::default(),
        schema_type: crate::core::fragment::SchemaType::Object,
        task_id: "schema:RunSummary".to_owned(),
        name: "RunSummary".to_owned(),
        source_kind: SourceKind::LlmDraft,
        citation: citation(),
        description: None,
        properties: map,
    }
}

pub(super) fn route_fragment(
    schema_ref: Option<&str>,
    properties: &[(&str, SchemaType, bool)],
) -> RouteFragment {
    route_fragment_at(Method::Get, "/api/runs", schema_ref, properties)
}

pub(super) fn route_fragment_at(
    method: Method,
    path: &str,
    schema_ref: Option<&str>,
    properties: &[(&str, SchemaType, bool)],
) -> RouteFragment {
    let mut map = BTreeMap::new();
    for (name, schema_type, required) in properties {
        map.insert(
            (*name).to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: *schema_type,
                format: None,
                schema_ref: None,
                required: *required,
                citation: citation(),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            },
        );
    }
    RouteFragment {
        task_id: format!("route:{} {path}", method.as_str()),
        method,
        operation_id: None,
        path: path.to_owned(),
        transport: Transport::Http,
        operation_citation: citation(),
        handler_citation: citation(),
        summary: None,
        description: None,
        security: None,
        parameters: Vec::new(),
        request_body: None,
        responses: BTreeMap::from([(
            "200".to_owned(),
            ResponseDraft {
                items: None,
                content_type: Some("application/json".to_owned()),
                schema_ref: schema_ref.map(str::to_owned),
                properties: map,
                headers: BTreeMap::new(),
                citation: citation(),
                description: None,
                sse: None,
            },
        )]),
        security_alternatives: Vec::new(),
    }
}

pub(super) fn kept(pointer: String, kind: ElementKind, evidence: Evidence) -> KeptElementRecord {
    KeptElementRecord {
        pointer,
        element_kind: kind.as_str().to_owned(),
        evidence: evidence.as_str(),
        citation: Some(citation()),
        gate_verified: false,
        depends_on: Vec::new(),
        dependency_status: None,
    }
}

pub(super) fn verified_row(
    task_id: &str,
    fragment: &DraftFragment,
    kept_records: Vec<KeptElementRecord>,
) -> VerifiedFragment {
    let evidence = FragmentEvidence {
        task_id: task_id.to_owned(),
        kind: fragment.kind().as_str().to_owned(),
        target_key: fragment.target_key(),
        kept: kept_records,
    };
    let count = evidence.kept.len();
    verified_fragment_from_draft(
        fragment,
        serde_json::to_string(&evidence).expect("evidence json"),
        count,
        format_timestamp(1_000),
    )
    .expect("verified fragment")
}

pub(super) fn route_kept_records(
    route: &RouteFragment,
    inline_fields: &[&str],
) -> Vec<KeptElementRecord> {
    let base = route_fragment_pointer(route);
    let mut records = vec![
        kept(base.clone(), ElementKind::Operation, Evidence::Cited),
        kept(
            append_token(&append_token(&base, "responses"), "200"),
            ElementKind::StatusCode,
            Evidence::Cited,
        ),
    ];
    for field in inline_fields {
        records.push(kept(
            append_token(
                &append_token(
                    &append_token(&append_token(&base, "responses"), "200"),
                    "properties",
                ),
                field,
            ),
            ElementKind::ResponseField,
            Evidence::Cited,
        ));
    }
    records
}

pub(super) fn schema_kept_records(
    schema: &SchemaFragment,
    fields: &[&str],
) -> Vec<KeptElementRecord> {
    let base = schema_pointer(&schema.name);
    let mut records = vec![kept(
        base.clone(),
        ElementKind::RequestField,
        Evidence::Static,
    )];
    for field in fields {
        records.push(kept(
            append_token(&append_token(&base, "properties"), field),
            ElementKind::RequestField,
            Evidence::Static,
        ));
    }
    records
}

pub(super) fn schema_index_entry() -> Vec<SchemaIndexEntry> {
    vec![
        SchemaIndexEntry::new("RunSummary")
            .with_task_id("schema:RunSummary")
            .with_citation(citation())
            .with_source_kind(SourceKind::DeterministicStatic),
    ]
}

pub(super) fn seed_canonical_route(app: &mut App) {
    let input = RouteTaskInput::new(
        Method::Get,
        "/api/runs",
        Transport::Http,
        DiscoverySource::AdapterStatic,
        citation(),
        Some(citation()),
    )
    .with_nearby_schema_span("RunSummary", citation());
    let task = build_route_task(&input, &schema_index_entry()).expect("route task");
    app.store_mut()
        .expect("store")
        .enqueue_task(&task)
        .expect("enqueue route task");
}

pub(super) fn seed_canonical_schema(app: &mut App) {
    let input = SchemaTaskInput::new("RunSummary", SourceKind::LlmDraft, citation())
        .with_property_span("id", citation());
    let task = build_schema_task(&input, &schema_index_entry()).expect("schema task");
    app.store_mut()
        .expect("store")
        .enqueue_task(&task)
        .expect("enqueue schema task");
}

pub(super) fn seed_row(app: &mut App, row: VerifiedFragment) {
    app.store_mut()
        .expect("store")
        .upsert_verified_fragment(&row)
        .expect("upsert fragment");
}

pub(super) fn write_plan(repo: &Path, name: &str, toml: &str) {
    fs::write(repo.join(name), toml).expect("write plan");
}

pub(super) fn single_step_plan(base_url: &str) -> String {
    format!(
        "base_url = \"{base_url}\"\n[[steps]]\nname = \"get-run\"\nmethod = \"GET\"\npath = \"/api/runs\"\n"
    )
}
