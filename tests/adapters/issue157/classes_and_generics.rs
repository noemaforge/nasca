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

use nasca::app::App;
use nasca::core::discovery::Method;

use super::helpers::*;
use super::seeds_and_fail_open::assert_selection_falls_back;

// ---------------------------------------------------------------------------
// 18. Round-4 review: class-typed and constructor response values must follow
//     their fields/constructor parameters instead of claiming known-empty
// ---------------------------------------------------------------------------

#[test]
fn class_typed_and_constructor_values_seed_their_field_schemas() {
    let source = r#"import express from 'express';
export interface Line { sku: string; }
export interface Order { id: string; }
export interface Unused { note: string; }
class Nested { inner: Line; constructor(line: Line) { this.inner = line; } }
export class Store { cache: Order; line: Line; }
function getStore(): Store { return new Store(); }
const app = express();
app.get('/bare-ctor', (req, res, line: Line) => res.json(new Nested(line)));
app.get('/ctor-literal', (req, res) => res.json(new Nested({ sku: 's' })));
app.get('/class-instance', (req, res, store: Store) => res.json(store));
app.get('/destruct-field', (req, res, store: Store) => {
  const { cache } = store;
  res.json(cache);
});
app.get('/destruct-annot', (req, res, store: Store) => {
  const { cache }: { cache: Order } = store;
  res.json(cache);
});
app.get('/destruct-init', (req, res) => {
  const { cache } = getStore();
  res.json(cache);
});
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);

    for (path, expected) in [
        ("/bare-ctor", vec!["Line".to_owned()]),
        ("/ctor-literal", vec!["Line".to_owned()]),
        (
            "/class-instance",
            vec!["Line".to_owned(), "Order".to_owned()],
        ),
        ("/destruct-field", vec!["Order".to_owned()]),
        ("/destruct-annot", vec!["Order".to_owned()]),
        ("/destruct-init", vec!["Order".to_owned()]),
    ] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(route.schema_seeds, expected, "{path}");
        assert!(
            !route.schema_seed_unknown,
            "{path}: a class-typed value is known once its fields are followed"
        );
    }

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert_eq!(summary.schemas_discovered, 3);
    assert_eq!(summary.schemas_reachable, 2);
    assert_eq!(summary.schemas_parked, 1);
}

// ---------------------------------------------------------------------------
// 19. Round-4 review: typed Request generics model req.body/req.query and
//     keep redirect/sendFile/write handlers known
// ---------------------------------------------------------------------------

#[test]
fn typed_request_generics_keep_handlers_known_and_model_request_members() {
    let source = r#"import express from 'express';
import { Request, Response } from 'express';
export interface CreateOrder { item: string; }
export interface ListQuery { page: number; }
export interface Order { id: string; }
export interface Unused { note: string; }
const app = express();
app.post('/typed-body', (req: Request<{}, {}, CreateOrder>, res: Response) => {
  res.json(req.body);
});
app.post('/typed-body-local', (req: Request<{}, {}, CreateOrder>, res: Response) => {
  const input = req.body;
  res.json(input);
});
app.get('/typed-query', (req: Request<{}, {}, {}, ListQuery>, res: Response) => {
  res.json(req.query);
});
app.post('/typed-redirect', (req: Request<{}, {}, CreateOrder>, res: Response) => {
  res.redirect('/done');
});
app.post('/typed-sendfile', (req: Request<{}, {}, CreateOrder>, res: Response) => {
  res.sendFile('/tmp/file');
});
app.post('/typed-write', (req: Request<{}, {}, CreateOrder>, res: Response) => {
  res.write('ok');
});
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);

    for (method, path, expected) in [
        (Method::Post, "/typed-body", vec!["CreateOrder".to_owned()]),
        (
            Method::Post,
            "/typed-body-local",
            vec!["CreateOrder".to_owned()],
        ),
        (Method::Get, "/typed-query", vec!["ListQuery".to_owned()]),
        (
            Method::Post,
            "/typed-redirect",
            vec!["CreateOrder".to_owned()],
        ),
        (
            Method::Post,
            "/typed-sendfile",
            vec!["CreateOrder".to_owned()],
        ),
        (Method::Post, "/typed-write", vec!["CreateOrder".to_owned()]),
    ] {
        let route = find_route(&discovery, method, path);
        assert_eq!(route.schema_seeds, expected, "{path}");
        assert!(
            !route.schema_seed_unknown,
            "{path}: a typed Request generic must stay known"
        );
    }

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(
        !summary.schema_fallback_all,
        "typed handlers must not force fail-open selection repo-wide"
    );
    assert!(summary.unknown_seed_routes.is_empty());
    assert_eq!(summary.schemas_discovered, 4);
    assert_eq!(summary.schemas_reachable, 2);
    assert_eq!(summary.schemas_parked, 2);
}

// ---------------------------------------------------------------------------
// 20. Round-4 review: compound receivers, optional/bracket/space writes, and
//     local declaration/assertion edge cases
// ---------------------------------------------------------------------------

#[test]
fn compound_receivers_are_not_response_writes_and_optional_or_bracket_writes_work() {
    let source = r#"import express from 'express';
export interface Order { id: string; }
export interface Unused { note: string; }
const app = express();
app.get('/client-res', (req: any, res: any) => {
  const client = { res: { end() {} } };
  client.res.end();
});
app.get('/response-body', (req: any, res: any) => {
  const response = { body: { json(x: any) {} } };
  response.body.json({});
});
app.get('/space-generic', (req: any, res: any) => res.json <Order>({ id: '1' }));
app.get('/optional-call', (req: any, res: any) => res.json?.({ id: '1' } as Order));
app.get('/bracket-call', (req: any, res: any) => res['json']({ id: '1' } as Order));
app.get('/multi-decl', (req: any, res: any) => {
  const a = 1, b: Order = { id: 'x' };
  res.json(b);
});
app.get('/as-paren', (req: any, res: any) => {
  const b = (req.body)as Order;
  res.json(b);
});
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);

    for path in ["/client-res", "/response-body"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.schema_seeds.is_empty(),
            "{path}: a compound receiver is not the response, got {:?}",
            route.schema_seeds
        );
        assert!(
            route.schema_seed_unknown,
            "{path}: no recognized response write must fail open"
        );
    }
    for path in [
        "/space-generic",
        "/optional-call",
        "/bracket-call",
        "/multi-decl",
        "/as-paren",
    ] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(route.schema_seeds, ["Order".to_owned()], "{path}");
        assert!(!route.schema_seed_unknown, "{path}");
    }
}

// ---------------------------------------------------------------------------
// 21. Round-5 review: `as` assertions to a class must follow its field
//     schemas, and an unresolved asserted type must fail open
// ---------------------------------------------------------------------------

#[test]
fn as_assertion_to_a_class_seeds_its_field_schemas() {
    let source = r#"import express from 'express';
export interface Line { sku: string; }
export interface Order { id: string; }
export interface Unused { note: string; }
class Store { cache: Order; line: Line; }
class CreateOrder { item: Line; }
function mystery(): any { return {} as any; }
const app = express();
app.get('/direct', (req, res) => res.json(mystery() as Store));
app.get('/local', (req, res) => {
  const s = mystery() as Store;
  res.json(s);
});
app.get('/paren', (req, res) => res.json((mystery())as Store));
app.get('/double', (req, res) => res.json(mystery() as unknown as Store));
app.post('/body', (req, res) => res.json(req.body as CreateOrder));
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);

    for path in ["/direct", "/local", "/paren", "/double"] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(
            route.schema_seeds,
            ["Line".to_owned(), "Order".to_owned()],
            "{path}: an `as` assertion to a class must seed the schemas its fields carry"
        );
        assert!(!route.schema_seed_unknown, "{path}");
    }

    let body = find_route(&discovery, Method::Post, "/body");
    assert_eq!(
        body.schema_seeds,
        ["Line".to_owned()],
        "req.body asserted to a class must seed its field schemas"
    );
    assert!(!body.schema_seed_unknown);

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(
        !summary.schema_fallback_all,
        "class assertions must not fail open selection repo-wide"
    );
    assert_eq!(summary.schemas_discovered, 3);
    assert_eq!(summary.schemas_reachable, 2);
    assert_eq!(summary.schemas_parked, 1);
}

#[test]
fn as_assertion_to_an_unresolved_type_fails_open() {
    let source = r#"import express from 'express';
export interface Order { id: string; }
export interface Unused { note: string; }
function anyVal(): any { return {} as any; }
const app = express();
app.get('/mystery', (req, res) => res.json(anyVal() as MysteryType));
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Get, "/mystery");
    assert!(
        route.schema_seeds.is_empty(),
        "an unresolved asserted type must not seed, got {:?}",
        route.schema_seeds
    );
    assert!(
        route.schema_seed_unknown,
        "an unresolved asserted type must fail open even when the inner value is known"
    );
    assert_selection_falls_back(&repo, 2);
}

// ---------------------------------------------------------------------------
// 22. Round-5 review: an interface/schema member typed as a class must follow
//     the class's field schemas (directly and through destructuring)
// ---------------------------------------------------------------------------

#[test]
fn interface_member_typed_as_a_class_seeds_its_field_schemas() {
    let source = r#"import express from 'express';
export interface Holder { nested: Inner; }
export interface Line { sku: string; }
export interface Unused { note: string; }
class Inner { line: Line; }
const app = express();
app.get('/member', (req, res, h: Holder) => res.json(h.nested));
app.get('/destruct', (req, res, h: Holder) => {
  const { nested } = h;
  res.json(nested);
});
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);

    for path in ["/member", "/destruct"] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(
            route.schema_seeds,
            ["Line".to_owned()],
            "{path}: a member typed as a class must seed the schemas its fields carry"
        );
        assert!(
            !route.schema_seed_unknown,
            "{path}: a class-typed member is known once its fields are followed"
        );
    }

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert_eq!(summary.schemas_discovered, 3);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 2);
}

// ---------------------------------------------------------------------------
// 23. Round-5 review: class type arguments in generic annotations and
//     constructors must follow the class's field schemas
// ---------------------------------------------------------------------------

#[test]
fn generic_class_type_arguments_seed_their_class_field_schemas() {
    let source = r#"import express from 'express';
export interface Line { sku: string; }
export interface Unused { note: string; }
class Wrapper<T> { item: T; }
class Store { line: Line; }
const app = express();
app.get('/annotated', (req, res, w: Wrapper<Store>) => res.json(w));
app.get('/constructed', (req, res) => res.json(new Wrapper<Store>()));
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);

    for path in ["/annotated", "/constructed"] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(
            route.schema_seeds,
            ["Line".to_owned()],
            "{path}: a class type argument must seed the schemas its fields carry"
        );
        assert!(!route.schema_seed_unknown, "{path}");
    }

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert_eq!(summary.schemas_discovered, 2);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 1);
}

// ---------------------------------------------------------------------------
// 24. Round-6 review: generic base applications keep their type arguments so
//     class refs in `extends Base<Store>` are followed (H-1)
// ---------------------------------------------------------------------------

#[test]
fn generic_base_type_arguments_seed_their_class_field_schemas() {
    let source = r#"import express from 'express';
export interface Line { sku: string; }
export interface Unused { note: string; }
class Store { line: Line; }
class Base<T> { item: T; }
class Admin extends Base<Store> { }
class Mid extends Base<Store> { }
class Outer { mid: Mid; }
function mystery(): any { return null; }
const app = express();
app.get('/admin', (req, res) => res.json(mystery() as Admin));
app.get('/admin-param', (req, res, a: Admin) => res.json(a));
app.get('/outer', (req, res, o: Outer) => res.json(o));
app.get('/outer-assert', (req, res) => res.json(mystery() as Outer));
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);

    for path in ["/admin", "/admin-param", "/outer", "/outer-assert"] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(
            route.schema_seeds,
            ["Line".to_owned()],
            "{path}: a generic base type argument must seed the schemas its class carries"
        );
        assert!(!route.schema_seed_unknown, "{path}");
    }

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert!(summary.unknown_seed_routes.is_empty());
    assert_eq!(summary.schemas_discovered, 2);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 1);
}

// ---------------------------------------------------------------------------
// 25. Round-6 review: cross-file class refs resolve through the declaring
//     file's imports, not the handler file's (H-2)
// ---------------------------------------------------------------------------

#[test]
fn cross_file_class_members_resolve_through_their_declaring_files() {
    let line =
        "export interface Line { sku: string; }\nexport interface Unused { note: string; }\n";
    let inner = "import type { Line } from './line.js';\nexport class Inner { line: Line; }\n";
    let holder =
        "import type { Inner } from './inner.js';\nexport interface Holder { nested: Inner; }\n";
    let store = "import type { Inner } from './inner.js';\nexport class Store { inner: Inner; }\n";
    let app_source = r#"import express from 'express';
import type { Holder } from './holder.js';
import type { Store } from './store.js';
const app = express();
app.get('/member', (req, res, h: Holder) => res.json(h.nested));
app.get('/field', (req, res, store: Store) => res.json(store.inner));
"#;
    let (_dir, repo) = write_repo(&[
        ("src/line.ts", line),
        ("src/inner.ts", inner),
        ("src/holder.ts", holder),
        ("src/store.ts", store),
        ("src/app.ts", app_source),
    ]);
    let discovery = discover(&repo);

    for path in ["/member", "/field"] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(
            route.schema_seeds,
            ["Line".to_owned()],
            "{path}: a cross-file class member must resolve through its declaring file"
        );
        assert!(!route.schema_seed_unknown, "{path}");
    }

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert!(summary.unknown_seed_routes.is_empty());
    assert_eq!(summary.schemas_discovered, 3);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 2);
}

// ---------------------------------------------------------------------------
// 26. Round-6 review: an interface member typed by an undeclared or external
//     name must fail open instead of claiming a known empty result (M-1)
// ---------------------------------------------------------------------------

#[test]
fn unresolved_schema_member_types_fail_open() {
    let source = r#"import express from 'express';
import type { External } from 'some-external-pkg';
export interface Order { id: string; }
export interface Unused { note: string; }
export interface Holder { nested: Mystery; external: External; }
const app = express();
app.get('/mystery-member', (req, res, h: Holder) => res.json(h.nested));
app.get('/external-member', (req, res, h: Holder) => res.json(h.external));
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);

    for path in ["/mystery-member", "/external-member"] {
        let route = find_route(&discovery, Method::Get, path);
        assert!(
            route.schema_seeds.is_empty(),
            "{path}: an unresolved member type must not seed, got {:?}",
            route.schema_seeds
        );
        assert!(
            route.schema_seed_unknown,
            "{path}: an unresolved member type must fail open, not claim known-empty"
        );
    }
    assert_selection_falls_back(&repo, 3);
}

// ---------------------------------------------------------------------------
// 27. Round-6 review: generic and array schema members follow every class
//     name in type_name/type_refs (M-2)
// ---------------------------------------------------------------------------

#[test]
fn generic_and_array_schema_members_follow_their_class_refs() {
    let source = r#"import express from 'express';
export interface Line { sku: string; }
export interface Unused { note: string; }
class Store { line: Line; }
class Wrapper<T> { item: T; }
class Inner { line: Line; }
export interface Holder { generic: Wrapper<Store>; array: Inner[]; }
const app = express();
app.get('/generic-member', (req, res, h: Holder) => res.json(h.generic));
app.get('/array-member', (req, res, h: Holder) => res.json(h.array));
"#;
    let (_dir, repo) = write_repo(&[("src/app.ts", source)]);
    let discovery = discover(&repo);

    for path in ["/generic-member", "/array-member"] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(
            route.schema_seeds,
            ["Line".to_owned()],
            "{path}: every class name in a member's type must be followed"
        );
        assert!(!route.schema_seed_unknown, "{path}");
    }

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert!(summary.unknown_seed_routes.is_empty());
    assert_eq!(summary.schemas_discovered, 3);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 2);
}
