use super::super::*;
use super::*;

#[test]
fn render_response_calls_seed_schemas() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import "net/http"

type UserResponse struct {
    ID string `json:"id"`
}

type ArticleResponse struct {
    Title string `json:"title"`
}

func handler(w http.ResponseWriter, r *http.Request) {
    user := UserResponse{}
    render.JSON(w, r, user)
    render.Render(w, r, ArticleResponse{})
    render.Respond(w, r, user)
    render.RenderList(w, r, nil)
}

func routes() {
    mux := http.NewServeMux()
    mux.HandleFunc("GET /render", handler)
}
"#,
    )]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Get, "/render");
    assert_eq!(route.schema_seeds, ["ArticleResponse", "UserResponse"]);
    assert!(!route.schema_seed_unknown);
}

#[test]
fn handler_citations_and_schema_seeds_resolve_functions_and_methods() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import (
    "encoding/json"
    "net/http"
)

type CreateUserRequest struct {
    Name string `json:"name"`
}

type UserResponse struct {
    ID string `json:"id"`
}

type Server struct{}

func (s *Server) createUser(w http.ResponseWriter, r *http.Request) {
    var req CreateUserRequest
    if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
        http.Error(w, "bad request", http.StatusBadRequest)
        return
    }
    resp := UserResponse{ID: "1"}
    w.WriteHeader(http.StatusCreated)
    json.NewEncoder(w).Encode(resp)
}

func routes(s *Server) {
    mux := http.NewServeMux()
    mux.HandleFunc("POST /users", s.createUser)
}
"#,
    )]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Post, "/users");
    assert_eq!(route.schema_seeds, ["CreateUserRequest", "UserResponse"]);
    assert!(!route.schema_seed_unknown);
    assert_eq!(route.nearby_schema_spans.len(), 2);
    assert!(
        route
            .handler_citation
            .snippet
            .contains("func (s *Server) createUser"),
        "{:?}",
        route.handler_citation
    );
    assert_all_citations(&repo, &discovery);
}

#[test]
fn handler_resolution_is_receiver_and_binding_aware() {
    // Issue #152: `a.publish` resolves through `*api`'s receiver (never to
    // `DetailService.publish` in an earlier file), a wrapper local built
    // from `http.HandlerFunc(h.create)` resolves to `QuestionAPI.create`
    // (never to the same-file `api.create`), and a parameter passed to a
    // factory call resolves through the factory's return values.
    let (_dir, repo) = write_repo(&[
        (
            "a_detail.go",
            r#"package main

type DetailService struct{}

func (s *DetailService) publish(job int) {
}
"#,
        ),
        (
            "b_routes.go",
            r#"package main

import "net/http"

type api struct{}

func (a *api) publish(w http.ResponseWriter, r *http.Request) {
}

func (a *api) create(w http.ResponseWriter, r *http.Request) {
}

func (a *api) handler(create http.Handler, atlasCreate http.Handler) http.Handler {
	routes := http.NewServeMux()
	routes.HandleFunc("POST /works/{work}/publish", a.publish)
	routes.Handle("POST /works/{work}/questions", create)
	routes.Handle("POST /works/{work}/atlas/detail", atlasCreate)
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		routes.ServeHTTP(w, r)
	})
}

func (a *api) register(create http.Handler, atlasCreate http.Handler) http.Handler {
	return a.handler(create, atlasCreate)
}

func wire() http.Handler {
	h := &QuestionAPI{}
	create, _ := protect(http.HandlerFunc(h.create))
	_, atlasCreate, _ := newAtlas()
	a := &api{}
	return a.register(create, atlasCreate)
}

func protect(next http.Handler) (http.Handler, error) {
	return next, nil
}
"#,
        ),
        (
            "c_atlas.go",
            r#"package main

import "net/http"

type AtlasAPI struct{}

func newAtlas() (*AtlasAPI, http.Handler, error) {
	a := &AtlasAPI{}
	return a, http.HandlerFunc(a.createDetail), nil
}

func (a *AtlasAPI) createDetail(w http.ResponseWriter, r *http.Request) {
}

type QuestionAPI struct{}

func (h *QuestionAPI) create(w http.ResponseWriter, r *http.Request) {
}
"#,
        ),
    ]);
    let discovery = discover(&repo);
    assert_all_citations(&repo, &discovery);

    let publish = find_route(&discovery, Method::Post, "/works/{work}/publish");
    assert!(
        publish
            .handler_citation
            .snippet
            .contains("func (a *api) publish"),
        "wrong owner cited: {:?}",
        publish.handler_citation
    );

    let questions = find_route(&discovery, Method::Post, "/works/{work}/questions");
    assert!(
        questions
            .handler_citation
            .snippet
            .contains("func (h *QuestionAPI) create"),
        "wrong owner cited: {:?}",
        questions.handler_citation
    );

    let atlas = find_route(&discovery, Method::Post, "/works/{work}/atlas/detail");
    assert!(
        atlas
            .handler_citation
            .snippet
            .contains("func (a *AtlasAPI) createDetail"),
        "wrong owner cited: {:?}",
        atlas.handler_citation
    );
}

#[test]
fn handler_resolution_fails_closed_on_unknown_receivers() {
    // A receiver whose declared type cannot be resolved is never matched
    // to an unrelated same-named method on another type: the citation
    // falls back to the operation and the handler stays unknown.
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import "net/http"

type DetailService struct{}

func (s *DetailService) publish(job int) {
}

func routes() {
	var mystery interface{ publish(http.ResponseWriter, *http.Request) }
	mux := http.NewServeMux()
	mux.HandleFunc("POST /works/{work}/publish", mystery.publish)
}
"#,
    )]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Post, "/works/{work}/publish");
    assert_eq!(route.handler_citation, route.operation_citation);
    assert!(route.schema_seed_unknown);
}

#[test]
fn unknown_decode_targets_mark_schema_seeds_unknown() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import (
    "encoding/json"
    "net/http"
)

func dynamic(w http.ResponseWriter, r *http.Request) {
    payload := buildPayload()
    json.NewDecoder(r.Body).Decode(&payload)
    json.NewEncoder(w).Encode(payload)
}

func routes() {
    mux := http.NewServeMux()
    mux.HandleFunc("POST /dynamic", dynamic)
}
"#,
    )]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Post, "/dynamic");
    assert!(route.schema_seed_unknown);
}

#[test]
fn struct_schemas_map_tags_pointers_collections_time_and_references() {
    let (_dir, repo) = write_repo(&[(
        "models.go",
        r#"package models

import "time"

type Base struct {
    ID string `json:"id"`
}

type Address struct {
    Street string `json:"street"`
}

type UserID string

type User struct {
    Base
    Name      string            `json:"name"`
    Nick      *string           `json:"nick,omitempty"`
    Age       int               `json:"age"`
    Score     float64           `json:"score"`
    Active    bool              `json:"active"`
    Tags      []string          `json:"tags"`
    Addresses []Address         `json:"addresses"`
    Meta      map[string]string `json:"meta"`
    CreatedAt time.Time         `json:"created_at"`
    Address   Address           `json:"address"`
    Ignored   string            `json:"-"`
    Untagged  string
    Ref       UserID            `json:"ref"`
}
"#,
    )]);
    let discovery = discover(&repo);
    let names: Vec<&str> = discovery
        .schemas
        .iter()
        .map(|schema| schema.name.as_str())
        .collect();
    assert_eq!(names, ["Address", "Base", "User"]);
    let user = discovery
        .schemas
        .iter()
        .find(|schema| schema.name == "User")
        .expect("User schema");
    let props = &user.property_metadata;
    assert_eq!(props["id"].schema_type, SchemaType::String);
    assert!(props["id"].required);
    assert_eq!(props["name"].schema_type, SchemaType::String);
    assert!(!props["nick"].required);
    assert_eq!(props["nick"].nullable, Some(true));
    assert_eq!(props["age"].schema_type, SchemaType::Integer);
    assert_eq!(props["score"].schema_type, SchemaType::Number);
    assert_eq!(props["active"].schema_type, SchemaType::Boolean);
    assert_eq!(props["tags"].schema_type, SchemaType::Array);
    assert_eq!(props["tags"].item_type, Some(SchemaType::String));
    assert_eq!(props["addresses"].schema_type, SchemaType::Array);
    assert_eq!(props["addresses"].item_type, Some(SchemaType::Object));
    assert!(props["addresses"].type_refs.contains(&"Address".to_owned()));
    assert_eq!(props["meta"].schema_type, SchemaType::Object);
    assert_eq!(props["created_at"].schema_type, SchemaType::String);
    assert_eq!(props["address"].type_name.as_deref(), Some("Address"));
    assert_eq!(props["ref"].schema_type, SchemaType::String);
    assert!(!props.contains_key("Ignored"));
    assert!(props.contains_key("Untagged"));
    assert_all_citations(&repo, &discovery);
}

#[test]
fn struct_fields_cover_multi_names_unexported_and_nested_anonymous_structs() {
    // Issue #151: one property per declared name on a multi-name line,
    // unexported fields skipped unless a json tag names them, and a
    // nested anonymous struct keeping its own json tag (inner tags must
    // not leak onto the outer field).
    let (_dir, repo) = write_repo(&[(
        "models.go",
        r#"package models

type admission struct {
	gate   string
	pace   int
	open   bool   `json:"open"`
	Slots, PerMinute int
}

type envelope struct {
	ID    string `json:"id"`
	Usage *struct {
		Input *int64 `json:"input_tokens"`
	} `json:"usage"`
}
"#,
    )]);
    let discovery = discover(&repo);
    let admission = discovery
        .schemas
        .iter()
        .find(|schema| schema.name == "admission")
        .expect("admission schema");
    let names: Vec<&str> = admission
        .property_metadata
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(names, ["PerMinute", "Slots", "open"]);
    assert!(admission.property_spans.contains_key("PerMinute"));

    let envelope = discovery
        .schemas
        .iter()
        .find(|schema| schema.name == "envelope")
        .expect("envelope schema");
    let props = &envelope.property_metadata;
    let names: Vec<&str> = props.keys().map(String::as_str).collect();
    assert_eq!(names, ["id", "usage"]);
    assert_eq!(props["usage"].rust_name, "Usage");
    assert_eq!(props["usage"].nullable, Some(true));
    assert_all_citations(&repo, &discovery);
}

#[test]
fn imported_selector_handlers_never_resolve_to_unrelated_local_functions() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import (
    "net/http"
    "net/http/pprof"
)

func Trace(pattern string) {}

func routes() {
    mux := http.NewServeMux()
    mux.HandleFunc("/debug/pprof/trace", pprof.Trace)
}
"#,
    )]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Get, "/debug/pprof/trace");
    // The imported `pprof.Trace` is not the local `Trace`; the handler
    // falls back to the operation citation and stays unknown.
    assert_eq!(route.handler_citation, route.operation_citation);
    assert!(route.schema_seed_unknown);
}

#[test]
fn imported_package_handlers_resolve_through_the_module_path() {
    let (_dir, repo) = write_repo(&[
        ("go.mod", "module example.com/app\n"),
        (
            "api/handlers.go",
            "package api\n\nimport \"net/http\"\n\nfunc Get(w http.ResponseWriter, r *http.Request) {}\n",
        ),
        (
            "main.go",
            "package main\n\nimport (\n\t\"net/http\"\n\n\t\"example.com/app/api\"\n)\n\nfunc routes() {\n\tmux := http.NewServeMux()\n\tmux.HandleFunc(\"GET /api\", api.Get)\n}\n",
        ),
    ]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Get, "/api");
    assert_eq!(route.handler_citation.file, "api/handlers.go");
    assert!(!route.schema_seed_unknown);
}

#[test]
fn render_bind_seeds_request_schemas_from_the_target_argument() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import (
    "net/http"

    "github.com/go-chi/render"
)

type ArticleRequest struct {
    Title string `json:"title"`
}

func update(w http.ResponseWriter, r *http.Request) {
    var data ArticleRequest
    if err := render.Bind(r, &data); err != nil {
        return
    }
    render.Render(w, r, nil)
}

func routes() {
    mux := http.NewServeMux()
    mux.HandleFunc("PUT /articles", update)
}
"#,
    )]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Put, "/articles");
    assert_eq!(route.schema_seeds, ["ArticleRequest"]);
    assert!(!route.schema_seed_unknown);
    assert!(route.nearby_schema_spans.contains_key("ArticleRequest"));
}

#[test]
fn func_type_struct_fields_do_not_swallow_the_next_function() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import (
    "net/http"
    "time"
)

type Server struct {
    mux *http.ServeMux
}

type Config struct {
    Now func() time.Time
}

func (s *Server) routes() {
    s.mux.HandleFunc("GET /after-func-field", handler)
}

func handler(w http.ResponseWriter, r *http.Request) {}
"#,
    )]);
    let discovery = discover(&repo);
    assert_eq!(route_paths(&discovery), ["GET /after-func-field"]);
}

#[test]
fn grouped_named_results_expand_to_each_type() {
    let source = r#"package main

import "net/http"

func pair() (first, second http.Handler) { return nil, nil }
func single() (h http.Handler) { return nil }
"#;
    let parsed = [parse_go_file("main.go".to_owned(), source.to_owned(), 0)];
    let pair = parsed[0]
        .funcs
        .iter()
        .find(|func| func.name.as_deref() == Some("pair"))
        .expect("pair func");
    assert_eq!(
        func_result_types(&parsed[0], pair),
        ["http.Handler", "http.Handler"]
    );
    let single = parsed[0]
        .funcs
        .iter()
        .find(|func| func.name.as_deref() == Some("single"))
        .expect("single func");
    assert_eq!(func_result_types(&parsed[0], single), ["http.Handler"]);
}
