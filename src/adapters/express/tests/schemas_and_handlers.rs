use super::super::*;
use super::*;
use crate::core::fragment::SourceKind;

#[test]
fn discovers_typescript_interfaces_with_property_metadata() {
    let source = r#"export interface Profile {
  bio?: string;
  age: number | null;
  active: boolean;
  tags: string[];
  meta: Record<string, unknown>;
  role: 'admin' | 'user';
  owner: Owner;
}

export interface UserResponse extends Profile {
  id: string;
}

export type CreateUserRequest = {
  name: string;
  nickname?: string;
  count: number;
  items: Owner[];
};
"#;
    let (_dir, repo) = write_repo(&[("src/types.ts", source)]);
    let discovery = discover(&repo, &[]);

    let names: Vec<&str> = discovery
        .schemas
        .iter()
        .map(|schema| schema.name.as_str())
        .collect();
    assert_eq!(names, ["CreateUserRequest", "Profile", "UserResponse"]);

    let profile = discovery
        .schemas
        .iter()
        .find(|schema| schema.name == "Profile")
        .unwrap();
    assert_eq!(profile.source_kind, SourceKind::DeterministicStatic);
    assert!(!profile.property_metadata["bio"].required);
    assert_eq!(
        profile.property_metadata["bio"].schema_type,
        SchemaType::String
    );
    assert!(!profile.property_metadata["age"].required);
    assert_eq!(
        profile.property_metadata["age"].schema_type,
        SchemaType::Number
    );
    assert_eq!(
        profile.property_metadata["age"].nullable,
        Some(true),
        "`number | null` allows null"
    );
    assert_eq!(
        profile.property_metadata["bio"].nullable,
        Some(false),
        "`bio?: string` is optional, not nullable"
    );
    assert_eq!(
        profile.property_metadata["active"].schema_type,
        SchemaType::Boolean
    );
    assert_eq!(
        profile.property_metadata["tags"].schema_type,
        SchemaType::Array
    );
    assert_eq!(
        profile.property_metadata["tags"].item_type,
        Some(SchemaType::String)
    );
    assert_eq!(
        profile.property_metadata["meta"].schema_type,
        SchemaType::Object
    );
    assert_eq!(
        profile.property_metadata["role"].schema_type,
        SchemaType::String
    );
    assert_eq!(
        profile.property_metadata["owner"].type_name.as_deref(),
        Some("Owner")
    );
    assert_eq!(profile.property_metadata["owner"].type_refs, ["Owner"]);

    let inherited = discovery
        .schemas
        .iter()
        .find(|schema| schema.name == "UserResponse")
        .unwrap();
    assert!(inherited.property_metadata.contains_key("bio"));
    assert!(inherited.property_metadata.contains_key("id"));
    assert!(inherited.property_metadata["id"].required);

    let create = discovery
        .schemas
        .iter()
        .find(|schema| schema.name == "CreateUserRequest")
        .unwrap();
    assert!(!create.property_metadata["nickname"].required);
    assert_eq!(
        create.property_metadata["items"].schema_type,
        SchemaType::Array
    );
    assert_eq!(create.property_metadata["items"].type_refs, ["Owner"]);
    assert_all_citations(&repo, &discovery);
}

#[test]
fn handler_request_response_generics_seed_schemas() {
    let source = r#"import express from 'express';
import { Request, Response } from 'express';

export interface CreateRunner {
  name: string;
}

export interface RunnerResponse {
  id: string;
}

export async function createRunner(
  req: Request<{}, RunnerResponse, CreateRunner>,
  res: Response<RunnerResponse>
) {
  res.status(201).json({});
}

const app = express();
app.post('/runners', createRunner);
app.get('/plain', function plain(req, res) { res.send('ok'); });
app.get('/inline', (req, res) => { res.json({}); });
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo, &[]);

    let create = find_route(&discovery, Method::Post, "/runners");
    assert_eq!(
        create.schema_seeds,
        ["CreateRunner".to_owned(), "RunnerResponse".to_owned()]
    );
    assert!(!create.schema_seed_unknown);
    assert!(
        create
            .handler_citation
            .snippet
            .contains("async function createRunner")
    );

    let plain = find_route(&discovery, Method::Get, "/plain");
    assert!(
        !plain.schema_seed_unknown,
        "a literal send is fully analyzed: no schema is involved"
    );
    assert!(plain.schema_seeds.is_empty());

    let inline = find_route(&discovery, Method::Get, "/inline");
    assert!(
        !inline.schema_seed_unknown,
        "an object-literal json body is fully analyzed"
    );
    assert_eq!(inline.handler_citation, inline.operation_citation);
    assert_all_citations(&repo, &discovery);
}

#[test]
fn bare_response_and_unresolved_request_generics_mark_seed_unknown() {
    let known: HashSet<String> = ["Known".to_owned()].into_iter().collect();
    let (seeds, known_flag) = extract_handler_seeds(
        "function h(req, res) { const r = new Response('ok'); res.json({}); }",
        &known,
    );
    assert!(seeds.is_empty());
    assert!(!known_flag);

    let (seeds, known_flag) = extract_handler_seeds(
        "function h(req, res) { const re = /Response<Foo>/; res.json({}); }",
        &known,
    );
    assert!(seeds.is_empty());
    assert!(!known_flag);

    let (seeds, known_flag) = extract_handler_seeds(
        "function h(req: Request<{}, Unknown>, res: Response<{ ok: boolean }>) {}",
        &known,
    );
    assert!(seeds.is_empty());
    assert!(!known_flag);

    let (seeds, known_flag) = extract_handler_seeds(
        "function h(req: Request<{}, Known>, res: Response<{ ok: boolean }>) {}",
        &known,
    );
    assert_eq!(seeds, ["Known"]);
    assert!(known_flag);
}

#[test]
fn reachable_schema_selection_handles_unknown_and_known_seeds() {
    let unknown_source = r#"import express from 'express';
import { Request, Response } from 'express';
export interface Used { id: string; }
export interface Unused { note: string; }
function bare(req: any, res: any) {
  const r = new Response('ok');
  res.json({});
}
function unresolved(req: Request<{}, MissingType>, res: Response<{ ok: boolean }>) {
  res.json({});
}
function regexHandler(req: any, res: any) {
  const re = /Response<Used>/;
  res.json({});
}
const app = express();
app.get('/bare', bare);
app.get('/unresolved', unresolved);
app.get('/regex-reflection', regexHandler);
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", unknown_source)]);
    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(summary.schema_fallback_all);
    assert_eq!(summary.schemas_discovered, 2);
    assert_eq!(summary.schemas_enqueued, 2);
    assert_eq!(summary.schemas_parked, 0);
    assert!(
        !summary
            .unknown_seed_routes
            .contains(&"route:GET /bare".to_owned()),
        "a literal response is fully analyzed: {:?}",
        summary.unknown_seed_routes
    );
    assert!(
        summary
            .unknown_seed_routes
            .contains(&"route:GET /unresolved".to_owned())
    );
    assert!(
        !summary
            .unknown_seed_routes
            .contains(&"route:GET /regex-reflection".to_owned()),
        "a regex literal is not a type annotation: {:?}",
        summary.unknown_seed_routes
    );

    let typed_source = r#"import express from 'express';
import { Request, Response } from 'express';
export interface Used { id: string; }
export interface Unused { note: string; }
function typed(req: Request<{}, Used>, res: Response<Used>) {
  res.json({});
}
const app = express();
app.get('/typed', typed);
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", typed_source)]);
    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert_eq!(summary.schemas_discovered, 2);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_enqueued, 1);
    assert_eq!(summary.schemas_parked, 1);
    assert!(summary.unknown_seed_routes.is_empty());
}

#[test]
fn typescript_generic_constraints_with_arrow_types_are_discovered() {
    let source = r#"export interface Generic<T extends (x: string) => void> {
  a: T;
}

export type Alias<T extends (x: string) => void> = {
  b: T;
};
"#;
    let (_dir, repo) = write_repo(&[("src/types.ts", source)]);
    let discovery = discover(&repo, &[]);
    let names: Vec<&str> = discovery
        .schemas
        .iter()
        .map(|schema| schema.name.as_str())
        .collect();
    assert_eq!(names, ["Alias", "Generic"]);
    for (schema_name, property_name) in [("Alias", "b"), ("Generic", "a")] {
        let schema = discovery
            .schemas
            .iter()
            .find(|schema| schema.name == schema_name)
            .unwrap();
        let prop = &schema.property_metadata[property_name];
        assert_eq!(prop.type_name.as_deref(), Some("T"));
        assert_eq!(prop.type_refs, ["T"]);
    }
    assert_all_citations(&repo, &discovery);
}

#[test]
fn resolves_non_async_arrow_and_falls_back_for_unresolved_handlers() {
    let source = r#"const express = require('express');
const app = express();
const syncHandler = (req, res) => res.json({ ok: true });
app.get('/sync', syncHandler);
app.get('/missing', importedHandler);
"#;
    let (_dir, repo) = write_repo(&[("src/app.js", source)]);
    let discovery = discover(&repo, &[]);
    let sync = find_route(&discovery, Method::Get, "/sync");
    assert!(sync.handler_citation.snippet.contains("const syncHandler"));
    assert!(
        !sync.schema_seed_unknown,
        "an object-literal json body is fully analyzed"
    );
    let missing = find_route(&discovery, Method::Get, "/missing");
    assert_eq!(missing.handler_citation, missing.operation_citation);
    assert!(missing.schema_seed_unknown);
    assert_all_citations(&repo, &discovery);
}

#[test]
fn string_literal_union_alias_maps_property_metadata_to_string() {
    let source = r#"import express from 'express';
export type OrderStatus = "placed" | "cancelled";
export type RetryCount = 1 | 2 | 3;
export interface Order {
  status: OrderStatus;
  statuses: OrderStatus[];
  retries: RetryCount;
  label: "a" | "b";
}
const app = express();
app.get('/orders', (req, res) => res.json({}));
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo, &[]);
    let order = discovery
        .schemas
        .iter()
        .find(|schema| schema.name == "Order")
        .expect("Order schema");

    let status = &order.property_metadata["status"];
    assert_eq!(status.schema_type, SchemaType::String);
    assert_eq!(status.type_name, None);
    assert!(status.type_refs.is_empty());

    let statuses = &order.property_metadata["statuses"];
    assert_eq!(statuses.schema_type, SchemaType::Array);
    assert_eq!(statuses.item_type, Some(SchemaType::String));

    assert_eq!(
        order.property_metadata["retries"].schema_type,
        SchemaType::Number
    );
    assert_eq!(
        order.property_metadata["label"].schema_type,
        SchemaType::String
    );
    assert_all_citations(&repo, &discovery);
}

#[test]
fn handler_seeds_resolve_req_body_assertions_and_route_locals() {
    let source = r#"import express from 'express';
interface CreateOrder { item: string; }
interface Order { id: string; }
interface Unused { note: string; }
function place(body: CreateOrder): Order { return { id: 'x' }; }
const app = express();
app.post('/orders', (req, res) => {
  const body = req.body as CreateOrder;
  const order = place(body);
  res.json(order);
});
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo, &[]);
    let route = find_route(&discovery, Method::Post, "/orders");
    assert_eq!(
        route.schema_seeds,
        ["CreateOrder".to_owned(), "Order".to_owned()]
    );
    assert!(!route.schema_seed_unknown);
    assert_all_citations(&repo, &discovery);
}

#[test]
fn handler_seeds_follow_imported_class_method_return_types() {
    let routes = r#"import express, { Router } from 'express';
import type { OrderService } from './order.service.js';
export function orderRouter(orders: OrderService): Router {
  const router = Router();
  router.get('/orders/:id', (req, res) => {
    res.json(orders.get(req.params.id));
  });
  router.post('/orders', (req, res) => {
    res.status(201).json(orders.place(req.body as CreateOrder));
  });
  return router;
}
const app = express();
app.use(orderRouter({} as OrderService));
"#;
    let service = r#"export interface Order { id: string; }
export interface CreateOrder { item: string; }
export class OrderService {
  get(id: string): Order { return { id }; }
  place(input: CreateOrder): Order { return { id: 'x' }; }
}
"#;
    let (_dir, repo) = write_repo(&[
        ("src/orders/order.routes.ts", routes),
        ("src/orders/order.service.ts", service),
    ]);
    let discovery = discover(&repo, &[]);
    let get = find_route(&discovery, Method::Get, "/orders/:id");
    assert_eq!(get.schema_seeds, ["Order".to_owned()]);
    assert!(!get.schema_seed_unknown);
    let place = find_route(&discovery, Method::Post, "/orders");
    assert_eq!(
        place.schema_seeds,
        ["CreateOrder".to_owned(), "Order".to_owned()]
    );
    assert!(!place.schema_seed_unknown);
    assert_all_citations(&repo, &discovery);
}

#[test]
fn handler_seeds_stay_unknown_for_unresolved_response_values() {
    let source = r#"import express from 'express';
const app = express();
function getOrders() { return []; }
app.get('/mystery', (req, res) => { res.json(mysteryValue); });
app.get('/unannotated', (req, res) => { res.json(getOrders()); });
app.get('/erased', (req, res) => { res.json(req.body as any); });
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo, &[]);
    let route = find_route(&discovery, Method::Get, "/mystery");
    assert!(route.schema_seeds.is_empty());
    assert!(
        route.schema_seed_unknown,
        "an unbound response value must fail open"
    );
    let unannotated = find_route(&discovery, Method::Get, "/unannotated");
    assert!(
        unannotated.schema_seed_unknown,
        "a function with no declared return type must fail open"
    );
    let erased = find_route(&discovery, Method::Get, "/erased");
    assert!(
        erased.schema_seed_unknown,
        "an `as any` assertion erases the type and must fail open"
    );
}
