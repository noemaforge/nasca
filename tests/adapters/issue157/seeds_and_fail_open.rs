//! Regression tests for issue #157 (Express adapter), found by full-source
//! ingest of demo-shop-api:
//!
//! 1. a named string-literal union (`type OrderStatus = "placed" |
//!    "cancelled"`, used as `status: OrderStatus`) was reported as an opaque
//!    `object` property with a dangling `type_name`;
//! 2. inline Express handlers resolved no schema seeds, so every route was an
//!    unknown-seed route and reachable-only selection fell back to keeping
//!    every schema;
//! 3. `discover` reported `exclusions: 0` next to
//!    `exclusions_by_reason: {test_code: 4}`.
//!
//! These tests pin the fixed contract: unions map to their primitive without a
//! dangling reference, handlers seed schemas through `req.body` assertions and
//! imported class method return types, and the exclusion total agrees with its
//! per-reason breakdown (test-code skips count, while still creating no task
//! rows).

use std::path::Path;

use nasca::app::App;
use nasca::core::discovery::Method;
use nasca::core::fragment::SchemaType;

use super::helpers::*;

// ---------------------------------------------------------------------------
// 1. String-literal union aliases
// ---------------------------------------------------------------------------

#[test]
fn string_literal_union_alias_maps_to_its_primitive() {
    let source = r#"import express from 'express';
export type OrderStatus = "placed" | "cancelled";
export type RetryCount = 1 | 2 | 3;
export type CycleA = CycleB;
export type CycleB = CycleA;
export interface Totals { totalCents: number; }
export interface Order {
  status: OrderStatus;
  statuses: OrderStatus[];
  retries: RetryCount;
  cycle: CycleA;
  totals: Totals;
}
const app = express();
app.get('/orders', (req, res) => res.json({}));
"#;
    let (_dir, repo) = write_repo(&[("src/orders/order.ts", source)]);
    let discovery = discover(&repo);
    let order = discovery
        .schemas
        .iter()
        .find(|schema| schema.name == "Order")
        .expect("Order schema");

    let status = &order.property_metadata["status"];
    assert_eq!(
        status.schema_type,
        SchemaType::String,
        "a string-literal union is a string, not an object"
    );
    assert_eq!(
        status.type_name, None,
        "the union alias is not a discovered schema, so it must not be a type_name"
    );
    assert!(status.type_refs.is_empty());

    let statuses = &order.property_metadata["statuses"];
    assert_eq!(statuses.schema_type, SchemaType::Array);
    assert_eq!(statuses.item_type, Some(SchemaType::String));

    assert_eq!(
        order.property_metadata["retries"].schema_type,
        SchemaType::Number,
        "a numeric-literal union is a number"
    );

    let cycle = &order.property_metadata["cycle"];
    assert_eq!(
        cycle.type_name, None,
        "an alias cycle has no underlying schema, so it must not be a type_name"
    );
    assert!(cycle.type_refs.is_empty());

    let totals = &order.property_metadata["totals"];
    assert_eq!(totals.schema_type, SchemaType::Object);
    assert_eq!(totals.type_name.as_deref(), Some("Totals"));
    assert_eq!(totals.type_refs, ["Totals"]);
}

// ---------------------------------------------------------------------------
// 2. Handler schema seeds
// ---------------------------------------------------------------------------

const SEEDED_ROUTES: &str = r#"import express, { Router } from 'express';
import type { OrderService } from './order.service.js';
export function orderRouter(orders: OrderService): Router {
  const router = Router();
  router.get('/orders/:id', (req, res) => {
    res.json(orders.get(req.params.id));
  });
  router.post('/orders', (req, res) => {
    const input = req.body as CreateOrder;
    res.status(201).json(orders.place(input));
  });
  return router;
}
const app = express();
app.use(orderRouter({} as OrderService));
"#;

const ORDER_SERVICE: &str = r#"export interface Order { id: string; }
export interface CreateOrder { item: string; }
export interface Unused { note: string; }
export class OrderService {
  get(id: string): Order { return { id }; }
  place(input: CreateOrder): Order { return { id: 'x' }; }
}
"#;

#[test]
fn inline_handlers_seed_schemas_from_req_body_and_service_returns() {
    let (_dir, repo) = write_repo(&[
        ("src/orders/order.routes.ts", SEEDED_ROUTES),
        ("src/orders/order.service.ts", ORDER_SERVICE),
    ]);
    let discovery = discover(&repo);

    let get = find_route(&discovery, Method::Get, "/orders/:id");
    assert_eq!(get.schema_seeds, ["Order".to_owned()]);
    assert!(!get.schema_seed_unknown);

    let create = find_route(&discovery, Method::Post, "/orders");
    assert_eq!(
        create.schema_seeds,
        ["CreateOrder".to_owned(), "Order".to_owned()]
    );
    assert!(!create.schema_seed_unknown);
}

#[test]
fn reachable_selection_parks_schemas_no_seeded_handler_can_reach() {
    let (_dir, repo) = write_repo(&[
        ("src/orders/order.routes.ts", SEEDED_ROUTES),
        ("src/orders/order.service.ts", ORDER_SERVICE),
    ]);
    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");

    assert!(
        !summary.schema_fallback_all,
        "every handler has a resolved seed, so selection must not fail open"
    );
    assert!(summary.unknown_seed_routes.is_empty());
    assert_eq!(summary.schemas_discovered, 3);
    assert_eq!(summary.schemas_reachable, 2);
    assert_eq!(summary.schemas_enqueued, 2);
    assert_eq!(summary.schemas_parked, 1);
}

// ---------------------------------------------------------------------------
// 3. Exclusion counts
// ---------------------------------------------------------------------------

#[test]
fn exclusion_total_agrees_with_the_reason_breakdown() {
    let app_source = r#"const express = require('express');
const app = express();
function h(req, res) { res.json({}); }
app.get('/prod', h);
"#;
    let test_source = r#"const express = require('express');
const app = express();
function h(req, res) { res.json({}); }
app.get('/test-only', h);
"#;
    let (_dir, repo) = write_repo(&[
        ("src/app.js", app_source),
        ("tests/app.test.js", test_source),
    ]);

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert_eq!(summary.routes_enqueued, 1);
    assert_eq!(summary.exclusions, 1);
    assert_eq!(summary.exclusions_by_reason.get("test_code"), Some(&1));
    assert_eq!(
        summary.exclusions,
        summary.exclusions_by_reason.values().sum::<usize>(),
        "the exclusion total must agree with its per-reason breakdown"
    );
    assert!(
        app.store()
            .expect("store")
            .get_task("route:GET /test-only")
            .expect("get task")
            .is_none(),
        "test-code skips are reported, not enqueued"
    );
    drop(app);

    // The CLI JSON surface carries the same consistent numbers.
    let json = nasca_json(&["discover", repo.to_str().expect("repo path"), "--json"]);
    assert_eq!(json["exclusions"], 1);
    assert_eq!(json["exclusions_by_reason"]["test_code"], 1);
    let reasons = json["exclusions_by_reason"]
        .as_object()
        .expect("reason map")
        .values()
        .map(|value| value.as_u64().expect("count"))
        .sum::<u64>();
    assert_eq!(json["exclusions"].as_u64(), Some(reasons));
}

// ---------------------------------------------------------------------------
// 4. Handler inference fails open when it cannot follow a value
// ---------------------------------------------------------------------------

/// Discover the repo through the app and assert reachable-only selection fell
/// back to keeping every schema (nothing was wrongly parked).
pub(super) fn assert_selection_falls_back(repo: &Path, discovered: usize) {
    let mut app = App::init(repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert_eq!(summary.schemas_discovered, discovered);
    assert!(
        summary.schema_fallback_all,
        "an unknown handler seed must keep every schema"
    );
    assert_eq!(summary.schemas_parked, 0);
    assert_eq!(summary.schemas_reachable, discovered);
}

#[test]
fn unresolved_method_call_fails_open_instead_of_parking_schemas() {
    let routes = r#"import express from 'express';
import { repo } from './db';
interface Order { id: string; }
const app = express();
app.get('/orders/:id', (req, res) => {
  res.json(repo.findOrder(req.params.id));
});
"#;
    let db = r#"export const repo = {
  findOrder(id: string) { return { id }; },
};
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", routes), ("src/db.ts", db)]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Get, "/orders/:id");
    assert!(route.schema_seeds.is_empty());
    assert!(
        route.schema_seed_unknown,
        "a method on an unresolved receiver must fail open, got seeds {:?}",
        route.schema_seeds
    );
    assert_selection_falls_back(&repo, 1);
}

#[test]
fn unannotated_function_return_fails_open() {
    let source = r#"import express from 'express';
interface Order { id: string; }
const orders: Order[] = [];
function getOrders() { return orders; }
const app = express();
app.get('/orders', (req, res) => { res.json(getOrders()); });
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Get, "/orders");
    assert!(
        route.schema_seed_unknown,
        "a function with no declared return type must fail open, got seeds {:?}",
        route.schema_seeds
    );
    assert_selection_falls_back(&repo, 1);
}

#[test]
fn generic_receiver_with_unresolved_type_parameter_fails_open() {
    let routes = r#"import express from 'express';
import type { Repository } from './repository.js';
import type { Order } from './order.js';
const app = express();
app.get('/orders/:id', (req: any, res: any, repo: Repository<Order>) => {
  res.json(repo.findOrder(req.params.id));
});
"#;
    let repository = r#"export class Repository<T> {
  findOrder(id: string): T { return { id } as T; }
}
"#;
    let order = "export interface Order { id: string; }\n";
    let (_dir, repo) = write_repo(&[
        ("src/app.ts", routes),
        ("src/repository.ts", repository),
        ("src/order.ts", order),
    ]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Get, "/orders/:id");
    assert!(
        route.schema_seed_unknown,
        "a generic receiver whose method returns a type parameter must fail open, got seeds {:?}",
        route.schema_seeds
    );
    assert_selection_falls_back(&repo, 1);
}

// ---------------------------------------------------------------------------
// 5. Annotated local declarations
// ---------------------------------------------------------------------------

#[test]
fn annotated_local_declaration_feeds_the_response() {
    let source = r#"import express from 'express';
export interface CreateOrder { item: string; }
const app = express();
app.post('/orders', (req, res) => {
  const body: CreateOrder = req.body;
  res.json(body);
});
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Post, "/orders");
    assert_eq!(route.schema_seeds, ["CreateOrder".to_owned()]);
    assert!(!route.schema_seed_unknown);

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert_eq!(summary.schemas_parked, 0);
    assert_eq!(summary.schemas_reachable, 1);
}

#[test]
fn function_type_annotation_is_not_truncated_at_its_arrow() {
    let source = r#"import express from 'express';
export interface CreateOrder { item: string; }
export interface Order { id: string; }
const app = express();
app.post('/orders', (req, res) => {
  const h: (body: CreateOrder) => Order = (body) => ({ id: body.item });
  res.json(h(req.body));
});
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Post, "/orders");
    assert_eq!(
        route.schema_seeds,
        ["CreateOrder".to_owned(), "Order".to_owned()],
        "the function type's parameter and return must be part of the annotation"
    );
}

#[test]
fn initializer_equals_inside_an_annotation_literal_does_not_truncate_it() {
    let source = r#"import express from 'express';
export interface CreateOrder { item: string; }
const app = express();
app.post('/orders', (req, res) => {
  const body: "a=b" | CreateOrder = req.body;
  res.json(body);
});
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Post, "/orders");
    assert_eq!(
        route.schema_seeds,
        ["CreateOrder".to_owned()],
        "an `=` inside a string literal is not the initializer"
    );
    assert!(!route.schema_seed_unknown);
}

#[test]
fn cyclic_class_bases_do_not_overflow_method_lookup() {
    let source = r#"import express from 'express';
class A extends B { }
class B extends A { }
const app = express();
app.get('/cycle', (req, res, a: A) => res.json(a.find(req.params.id)));
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Get, "/cycle");
    assert!(
        route.schema_seed_unknown,
        "an unresolvable cyclic base must fail open, not overflow"
    );
}

// ---------------------------------------------------------------------------
// 6. Only response writes count as response arguments
// ---------------------------------------------------------------------------

#[test]
fn non_response_send_calls_do_not_seed_schemas() {
    let source = r#"import express from 'express';
export interface EmailTemplate { subject: string; }
export class Mailer { send(t: EmailTemplate): void {} }
function makeTemplate(): EmailTemplate { return { subject: 'x' }; }
const app = express();
app.post('/notify', (req: any, res: any, mailer: Mailer) => {
  mailer.send(makeTemplate());
  res.json({ ok: true });
});
app.get('/template', (req, res) => res.send(makeTemplate()));
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);

    let notify = find_route(&discovery, Method::Post, "/notify");
    assert!(
        notify.schema_seeds.is_empty(),
        "a `.send` on a mailer is not a response write, got {:?}",
        notify.schema_seeds
    );
    assert!(!notify.schema_seed_unknown);

    let template = find_route(&discovery, Method::Get, "/template");
    assert_eq!(
        template.schema_seeds,
        ["EmailTemplate".to_owned()],
        "a `.send` on the response still seeds"
    );
    assert!(!template.schema_seed_unknown);
}

#[test]
fn shadowed_response_name_does_not_turn_a_mailer_send_into_a_response_write() {
    let source = r#"import express from 'express';
export interface EmailTemplate { subject: string; }
export class Mailer { send(t: EmailTemplate): void {} }
function makeTemplate(): EmailTemplate { return { subject: 'x' }; }
const app = express();
app.post('/notify', (req: any, res: any) => {
  {
    const res = new Mailer();
    res.send(makeTemplate());
  }
});
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);
    let notify = find_route(&discovery, Method::Post, "/notify");
    assert!(
        notify.schema_seeds.is_empty(),
        "a shadowed `res` bound to a mailer is not the response, got {:?}",
        notify.schema_seeds
    );
}

// ---------------------------------------------------------------------------
// 7. Round-2 review: a call's result is the method's return type, not the
//    receiver's
// ---------------------------------------------------------------------------

#[test]
fn unresolved_method_on_a_known_receiver_fails_open() {
    let routes = r#"import express from 'express';
import { OrderService } from './service.js';
export interface Order { id: string; }
export interface Item { sku: string; }
const app = express();
app.get('/map', (req, res, byId: Map<string, Order>) => {
  res.json(byId.get(req.params.id));
});
app.get('/array', (req, res, items: Item[]) => {
  res.json(items.map((item: Item) => item));
});
app.get('/service', (req, res, orders: OrderService) => {
  res.json(orders.get(req.params.id));
});
"#;
    let service = r#"export interface Order { id: string; }
export class OrderService {
  get = (id: string): Order => ({ id });
}
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", routes), ("src/service.ts", service)]);
    let discovery = discover(&repo);
    for path in ["/map", "/array", "/service"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.schema_seed_unknown,
            "{path}: an unresolved method on a known receiver must fail open, got seeds {:?}",
            route.schema_seeds
        );
    }
    assert_selection_falls_back(&repo, 2);
}

// ---------------------------------------------------------------------------
// 8. Round-2 review: handler expressions that are not function bodies
// ---------------------------------------------------------------------------

#[test]
fn handler_expressions_without_a_body_fail_open() {
    let source = r#"import express from 'express';
export interface Order { id: string; }
const controller = { list: (req: any, res: any) => res.json({ ok: true }) };
function asyncHandler(fn: any) { return fn; }
const app = express();
app.get('/orders/:id', controller.list);
app.get('/wrapped', asyncHandler(controller.list));
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);
    for path in ["/orders/:id", "/wrapped"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.schema_seed_unknown,
            "{path}: a handler expression without a visible body must fail open"
        );
    }
    assert_selection_falls_back(&repo, 1);
}

// ---------------------------------------------------------------------------
// 9. Round-2 review: a known legacy analysis must not mask an unresolved body
// ---------------------------------------------------------------------------

#[test]
fn typed_request_generic_does_not_mask_an_unresolved_body_value() {
    let source = r#"import express from 'express';
import { Request, Response } from 'express';
export interface CreateOrder { item: string; }
export interface Order { id: string; }
const app = express();
app.post('/orders', (req: Request<{}, {}, CreateOrder>, res: Response) => {
  res.json(mysteryValue);
});
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Post, "/orders");
    assert!(
        route.schema_seed_unknown,
        "a typed Request generic must not make an unresolved body value known, got seeds {:?}",
        route.schema_seeds
    );
    assert_selection_falls_back(&repo, 2);
}

// ---------------------------------------------------------------------------
// 10. Round-2 review: generic classes resolve without substitution
// ---------------------------------------------------------------------------

#[test]
fn generic_class_method_return_does_not_seed_its_declared_type_parameter() {
    let routes = r#"import express from 'express';
import type { Repository } from './repository.js';
import type { Item } from './item.js';
const app = express();
app.get('/items/:id', (req: any, res: any, repo: Repository<Item>) => {
  res.json(repo.find(req.params.id));
});
"#;
    let repository = r#"export class Repository<Order> {
  find(id: string): Order { return { id } as Order; }
}
"#;
    let order = "export interface Order { id: string; }\n";
    let item = "export interface Item { sku: string; }\n";
    let (_dir, repo) = write_repo(&[
        ("src/app.ts", routes),
        ("src/repository.ts", repository),
        ("src/order.ts", order),
        ("src/item.ts", item),
    ]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Get, "/items/:id");
    assert!(
        !route.schema_seeds.contains(&"Order".to_owned()),
        "the declared type parameter name must not be seeded, got {:?}",
        route.schema_seeds
    );
    assert!(
        route.schema_seed_unknown,
        "an unsubstituted generic method return must fail open"
    );
}

// ---------------------------------------------------------------------------
// 11. Round-2 review: explicit response type arguments and chain operators
// ---------------------------------------------------------------------------

#[test]
fn generic_response_calls_seed_their_type_argument() {
    let source = r#"import express from 'express';
export interface Order { id: string; }
export interface Unused { note: string; }
const app = express();
app.get('/orders', (req, res) => res.json<Order>({ id: 'x' }));
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Get, "/orders");
    assert_eq!(route.schema_seeds, ["Order".to_owned()]);
    assert!(!route.schema_seed_unknown);
}

#[test]
fn chained_response_operators_still_count_as_response_writes() {
    let source = r#"import express from 'express';
export interface Order { id: string; }
const app = express();
app.get('/bang', (req, res) => res!.json({} as Order));
app.get('/chain', (req, res) => res?.status(200)?.send({} as Order));
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);
    for path in ["/bang", "/chain"] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(route.schema_seeds, ["Order".to_owned()], "{path}");
        assert!(!route.schema_seed_unknown, "{path}");
    }
}

// ---------------------------------------------------------------------------
// 12. Round-3 review: inferred bindings must sink their schema refs
// ---------------------------------------------------------------------------

#[test]
fn inferred_bindings_seed_response_arguments_and_locals() {
    let source = r#"import express from 'express';
export interface CreateOrder { item: string; }
export interface Order { id: string; }
export interface Unused { note: string; }
export class OrderStore { cache: Order; }
const app = express();
app.post('/typed-param', (req, res, body: CreateOrder) => res.json(body));
app.get('/class-field', (req, res, store: OrderStore) => res.json(store.cache));
app.get('/local-field', (req, res, store: OrderStore) => {
  const cached = store.cache;
  res.json(cached);
});
app.get('/local-param', (req, res, body: CreateOrder) => {
  const copy = body;
  res.json(copy);
});
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);

    let typed = find_route(&discovery, Method::Post, "/typed-param");
    assert_eq!(typed.schema_seeds, ["CreateOrder".to_owned()]);
    assert!(!typed.schema_seed_unknown);

    let class_field = find_route(&discovery, Method::Get, "/class-field");
    assert_eq!(class_field.schema_seeds, ["Order".to_owned()]);
    assert!(!class_field.schema_seed_unknown);

    let local_field = find_route(&discovery, Method::Get, "/local-field");
    assert_eq!(local_field.schema_seeds, ["Order".to_owned()]);
    assert!(!local_field.schema_seed_unknown);

    let local_param = find_route(&discovery, Method::Get, "/local-param");
    assert_eq!(local_param.schema_seeds, ["CreateOrder".to_owned()]);
    assert!(!local_param.schema_seed_unknown);
}

// ---------------------------------------------------------------------------
// 13. Round-3 review: `new X().method()` is a method call, not a bare
//     constructor expression
// ---------------------------------------------------------------------------

#[test]
fn chained_constructor_call_seeds_its_method_return() {
    let source = r#"import express from 'express';
export interface Order { id: string; }
export interface Unused { note: string; }
class OrderService { get(id: string): Order { return { id }; } }
const app = express();
app.get('/orders', (req, res) => res.json(new OrderService().get('1')));
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Get, "/orders");
    assert_eq!(route.schema_seeds, ["Order".to_owned()]);
    assert!(!route.schema_seed_unknown);
}

// ---------------------------------------------------------------------------
// 14. Round-3 review: the handler must itself be function-shaped, not merely
//     contain a function token inside call arguments
// ---------------------------------------------------------------------------

#[test]
fn handlers_wrapped_in_calls_are_not_function_shaped() {
    let source = r#"import express from 'express';
export interface Order { id: string; }
export interface Unused { note: string; }
function controller(req: any, res: any) { res.json({ id: '1' } as Order); }
function decorate(fn: any, extra: any) { return fn; }
function pick(fn: any, marker: string) { return fn; }
const app = express();
app.get('/arrow-arg', decorate(controller, () => 1));
app.get('/function-arg', decorate(controller, function () { return 1; }));
app.get('/string-arg', pick(controller, "=>"));
app.get('/real', (req, res) => res.json({ id: '1' } as Order));
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);
    for path in ["/arrow-arg", "/function-arg", "/string-arg"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.schema_seeds.is_empty(),
            "{path}: a wrapped handler expression must not claim seeds, got {:?}",
            route.schema_seeds
        );
        assert!(
            route.schema_seed_unknown,
            "{path}: a handler that is not itself function-shaped must fail open"
        );
    }
    let real = find_route(&discovery, Method::Get, "/real");
    assert_eq!(real.schema_seeds, ["Order".to_owned()]);
    assert!(!real.schema_seed_unknown);
}

// ---------------------------------------------------------------------------
// 15. Round-3 review: an inline body with no recognized response write fails
//     open
// ---------------------------------------------------------------------------

#[test]
fn inline_handler_without_recognized_response_write_fails_open() {
    let source = r#"import express from 'express';
export interface Order { id: string; }
export interface Unused { note: string; }
function list(req: any, res: any) { res.json({ id: '1' } as Order); }
const service = { handle(req: any, res: any) { res.json({ id: '1' } as Order); } };
const app = express();
app.get('/delegate', (req, res) => list(req, res));
app.get('/service', (req, res) => service.handle(req, res));
app.get('/write', (req, res) => res.write('ok'));
app.get('/render', (req, res) => res.render('view'));
app.get('/known', (req, res) => res.json({ id: '1' } as Order));
app.delete('/no-content', (req, res) => res.status(204).end());
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);

    for path in ["/delegate", "/service", "/write", "/render"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.schema_seeds.is_empty(),
            "{path}: a body with no recognized response write must not seed, got {:?}",
            route.schema_seeds
        );
        assert!(
            route.schema_seed_unknown,
            "{path}: a body with no recognized response write must fail open"
        );
    }

    let known = find_route(&discovery, Method::Get, "/known");
    assert_eq!(known.schema_seeds, ["Order".to_owned()]);
    assert!(!known.schema_seed_unknown);

    let no_content = find_route(&discovery, Method::Delete, "/no-content");
    assert!(no_content.schema_seeds.is_empty());
    assert!(
        !no_content.schema_seed_unknown,
        "`res.status(204).end()` is a recognized response write with no value"
    );
}

// ---------------------------------------------------------------------------
// 16. Round-3 review: builtin `any`/`unknown` annotations are not nominal
//     response types and keep the conventional-name fallback
// ---------------------------------------------------------------------------

#[test]
fn any_typed_response_keeps_conventional_name_fallback() {
    let source = r#"import express from 'express';
export interface Order { id: string; }
export interface Unused { note: string; }
function getOrder(): Order { return { id: '1' }; }
const app = express();
app.get('/response-any', (req: any, response: any) => response.json(getOrder()));
app.get('/res-unknown', (req: any, res: unknown) => res.json(getOrder()));
app.get('/reply-any', (req: any, reply: any) => reply.json(getOrder()));
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);
    for path in ["/response-any", "/res-unknown", "/reply-any"] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(route.schema_seeds, ["Order".to_owned()], "{path}");
        assert!(!route.schema_seed_unknown, "{path}");
    }
}

// ---------------------------------------------------------------------------
// 17. Round-3 review: a block-shadowed response local does not leak outside
//     its block
// ---------------------------------------------------------------------------

#[test]
fn block_shadowed_response_does_not_poison_the_outer_response() {
    let source = r#"import express from 'express';
export interface EmailTemplate { subject: string; }
export interface Order { id: string; }
export interface Unused { note: string; }
export class Mailer { send(t: EmailTemplate): void {} }
function makeTemplate(): EmailTemplate { return { subject: 'x' }; }
const app = express();
app.get('/orders', (req: any, res: any) => {
  {
    const res = new Mailer();
    res.send(makeTemplate());
  }
  res.json({ id: 'x' } as Order);
});
app.get('/shadowed', (req: any, res: any) => {
  const res = new Mailer();
  res.json({ id: 'x' } as Order);
});
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);

    let orders = find_route(&discovery, Method::Get, "/orders");
    assert_eq!(orders.schema_seeds, ["Order".to_owned()]);
    assert!(
        !orders.schema_seed_unknown,
        "the outer response write must still be analyzed"
    );

    let shadowed = find_route(&discovery, Method::Get, "/shadowed");
    assert!(
        shadowed.schema_seeds.is_empty(),
        "a handler-scope mailer named res must not seed the route, got {:?}",
        shadowed.schema_seeds
    );
    assert!(
        shadowed.schema_seed_unknown,
        "a handler-scope shadow of res leaves no recognized response write, so it must fail open"
    );
}
