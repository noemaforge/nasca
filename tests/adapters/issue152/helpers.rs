//! Regression tests for issue #152: Go handler spans must resolve to the
//! function actually passed to the router registration call, not to a
//! same-named function on another receiver.
//!
//! The fixture mirrors the three sagabreaker mis-attributions:
//!
//! - `POST /works/{work}/publish` passed `a.publish` (a method value on
//!   `*api`) and cited `DetailService.publish` from an earlier file.
//! - `POST /works/{work}/questions` passed a local `create` handler built by
//!   `protectPaid(..., http.HandlerFunc(h.create))` and cited `api.create`
//!   (same file as the registration).
//! - `POST .../atlas/detail` passed `create`, a parameter traced through
//!   `newAtlasAPI` return values, and cited `QuestionAPI.create`.

use nasca::adapters::{AdapterDiscovery, AdapterRoute, FrameworkAdapter, GoAdapter};
use nasca::core::discovery::Method;

pub(super) use crate::harness::write_repo;

pub(super) fn discover(files: &[(&str, &str)]) -> AdapterDiscovery {
    let (_dir, repo) = write_repo(files);
    GoAdapter.discover(&repo, &[]).expect("discover")
}

pub(super) fn find_route(discovery: &AdapterDiscovery, method: Method, path: &str) -> AdapterRoute {
    discovery
        .routes
        .iter()
        .find(|route| route.method == method && route.path == path)
        .unwrap_or_else(|| {
            let found: Vec<String> = discovery
                .routes
                .iter()
                .map(|route| format!("{} {}", route.method.as_str(), route.path))
                .collect();
            panic!("missing route {} {path}; found {found:?}", method.as_str())
        })
        .clone()
}

pub(super) const DETAIL_SOURCE: &str = r#"package analysis

pub(super) type DetailJob struct {
	ID string
}

pub(super) type DetailService struct{}

func (s *DetailService) publish(j DetailJob) {
}
"#;

pub(super) const PUBLISH_SOURCE: &str = r#"package httpapi

import "net/http"

func (a *api) publish(w http.ResponseWriter, r *http.Request) {
}
"#;

pub(super) const WORKS_SOURCE: &str = r#"package httpapi

import "net/http"

pub(super) type api struct{}

func (a *api) register(mux *http.ServeMux, questions *QuestionAPI, create http.Handler, atlasAPI *AtlasAPI, atlasCreate http.Handler) {
	handler := a.handler(questions, create, atlasAPI, atlasCreate)
	mux.Handle("/works", handler)
}

func (a *api) handler(questions *QuestionAPI, create http.Handler, atlasAPI *AtlasAPI, atlasCreate http.Handler) http.Handler {
	routes := http.NewServeMux()
	routes.HandleFunc("POST /works/{work}/publish", a.publish)
	routes.HandleFunc("POST /works", a.create)
	routes.Handle("POST /works/{work}/questions", create)
	if atlasAPI != nil {
		atlasAPI.registerRoutes(routes, atlasCreate)
	}
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		routes.ServeHTTP(w, r)
	})
}

func (a *api) create(w http.ResponseWriter, r *http.Request) {
}
"#;

pub(super) const QUESTIONS_SOURCE: &str = r#"package httpapi

import (
	"encoding/json"
	"net/http"
)

pub(super) type QuestionInput struct {
	Text string `json:"text"`
}

pub(super) type QuestionAPI struct{}

func (h *QuestionAPI) create(w http.ResponseWriter, r *http.Request) {
	var input QuestionInput
	_ = json.NewDecoder(r.Body).Decode(&input)
}

func Register(mux *http.ServeMux) (*QuestionAPI, error) {
	h := &QuestionAPI{}
	create, err := protectPaid(http.HandlerFunc(h.create))
	if err != nil {
		return nil, err
	}
	atlasAPI, atlasCreate, err := newAtlasAPI(nil)
	if err != nil {
		return nil, err
	}
	a := &api{}
	a.register(mux, h, create, atlasAPI, atlasCreate)
	return h, nil
}

func protectPaid(next http.Handler) (http.Handler, error) {
	return next, nil
}
"#;

pub(super) const GATE_SOURCE: &str = r#"package gate

import "net/http"

pub(super) type Gate struct{}

func (g *Gate) Check(w http.ResponseWriter, r *http.Request) {
}
"#;

pub(super) const ATLAS_SOURCE: &str = r#"package httpapi

import (
	"net/http"

	"example.com/sagabreaker/internal/gate"
)

pub(super) type AtlasAPI struct{}

pub(super) type Gate struct{}

func (g *Gate) Check(w http.ResponseWriter, r *http.Request) {
}

func registerGateRoutes(routes *http.ServeMux, g *gate.Gate) {
	routes.HandleFunc("GET /works/{work}/sessions/{session}/gate", g.Check)
}

func newAtlasAPI(g *gate.Gate) (*AtlasAPI, http.Handler, error) {
	a := &AtlasAPI{}
	if g == nil {
		return a, http.HandlerFunc(a.createDetail), nil
	}
	create, err := protectReplayOrPaid(http.HandlerFunc(a.createDetail), http.HandlerFunc(a.replayCommittedDetail))
	if err != nil {
		return nil, nil, err
	}
	return a, create, nil
}

func protectReplayOrPaid(next http.Handler, replayServe http.Handler) (http.Handler, error) {
	return next, nil
}

func (a *AtlasAPI) registerRoutes(routes *http.ServeMux, create http.Handler) {
	if create != nil {
		routes.Handle("POST /works/{work}/sessions/{session}/atlas/detail", create)
	}
}

func (a *AtlasAPI) createDetail(w http.ResponseWriter, r *http.Request) {
}

func (a *AtlasAPI) replayCommittedDetail(w http.ResponseWriter, r *http.Request) {
}
"#;

pub(super) fn fixture() -> AdapterDiscovery {
    discover(&[
        ("go.mod", "module example.com/sagabreaker\n"),
        ("internal/analysis/detail.go", DETAIL_SOURCE),
        ("internal/gate/gate.go", GATE_SOURCE),
        ("internal/httpapi/atlas.go", ATLAS_SOURCE),
        ("internal/httpapi/publish.go", PUBLISH_SOURCE),
        ("internal/httpapi/questions.go", QUESTIONS_SOURCE),
        ("internal/httpapi/works.go", WORKS_SOURCE),
    ])
}
