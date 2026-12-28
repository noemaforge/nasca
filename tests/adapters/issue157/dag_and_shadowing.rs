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

use std::time::{Duration, Instant};

use nasca::app::App;
use nasca::core::discovery::Method;
use nasca::core::fragment::SchemaType;

use super::helpers::*;
use super::seeds_and_fail_open::assert_selection_falls_back;

// ---------------------------------------------------------------------------
// 28. Round-6 review: dense class DAG traversal is memoized and bounded (M-3)
// ---------------------------------------------------------------------------

#[test]
fn dense_class_dag_discovery_is_bounded() {
    let mut classes = String::new();
    for level in 0..8 {
        for field in 0..8 {
            let mut body = String::new();
            if level + 1 < 8 {
                for next in 0..8 {
                    body.push_str(&format!(" n{next}: L{}F{next};", level + 1));
                }
            } else {
                body.push_str(" leaf: Leaf;");
            }
            classes.push_str(&format!("class L{level}F{field} {{{body} }}\n"));
        }
    }
    let source = format!(
        r#"import express from 'express';
export interface Leaf {{ id: string; }}
export interface Unused {{ note: string; }}
{classes}
function mystery(): any {{ return null; }}
const app = express();
app.get('/dag', (req, res) => res.json(mystery() as L0F0));
"#
    );
    let (_dir, repo) = write_repo(&[("src/app.ts", &source)]);
    let started = Instant::now();
    let discovery = discover(&repo);
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(5),
        "an 8x8 class DAG must traverse in bounded time, took {elapsed:?}"
    );

    let route = find_route(&discovery, Method::Get, "/dag");
    assert_eq!(route.schema_seeds, ["Leaf".to_owned()]);
    assert!(!route.schema_seed_unknown);

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert!(summary.unknown_seed_routes.is_empty());
    assert_eq!(summary.schemas_discovered, 2);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 1);
}

// ---------------------------------------------------------------------------
// 29. Round-7 review: a class in scope shadows a same-named schema or alias
//     (M-1)
// ---------------------------------------------------------------------------

#[test]
fn class_names_shadow_same_named_schemas_and_aliases() {
    let line =
        "export interface Line { sku: string; }\nexport interface Unused { note: string; }\n";
    let other = "import type { Line } from './line.js';\nexport interface Store { nested: Line; }\nexport type Inner = string;\n";
    let app_source = r#"import express from 'express';
import type { Line } from './line.js';
class Store { line: Line; }
class Inner { line: Line; }
function mystery(): any { return null; }
const app = express();
app.get('/assert-store', (req, res) => res.json(mystery() as Store));
app.get('/param-store', (req, res, s: Store) => res.json(s));
app.get('/assert-inner', (req, res) => res.json(mystery() as Inner));
"#;
    let (_dir, repo) = write_repo(&[
        ("src/line.ts", line),
        ("src/other.ts", other),
        ("src/app.ts", app_source),
    ]);
    let discovery = discover(&repo);

    for path in ["/assert-store", "/param-store", "/assert-inner"] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(
            route.schema_seeds,
            ["Line".to_owned()],
            "{path}: a class in scope must shadow the same-named schema/alias"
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

#[test]
fn imported_class_names_shadow_same_named_schemas_and_aliases() {
    let line =
        "export interface Line { sku: string; }\nexport interface Unused { note: string; }\n";
    let classes = "import type { Line } from './line.js';\nexport class Store { line: Line; }\nexport class Inner { line: Line; }\n";
    let other = "import type { Line } from './line.js';\nexport interface Store { nested: Line; }\nexport type Inner = string;\n";
    let app_source = r#"import express from 'express';
import type { Store, Inner } from './classes.js';
function mystery(): any { return null; }
const app = express();
app.get('/assert-store', (req, res) => res.json(mystery() as Store));
app.get('/param-store', (req, res, s: Store) => res.json(s));
app.get('/assert-inner', (req, res) => res.json(mystery() as Inner));
"#;
    let (_dir, repo) = write_repo(&[
        ("src/line.ts", line),
        ("src/classes.ts", classes),
        ("src/other.ts", other),
        ("src/app.ts", app_source),
    ]);
    let discovery = discover(&repo);

    for path in ["/assert-store", "/param-store", "/assert-inner"] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(
            route.schema_seeds,
            ["Line".to_owned()],
            "{path}: an imported class must shadow the same-named schema/alias"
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

#[test]
fn member_access_on_shadowing_class_does_not_fall_through_to_schema() {
    let line =
        "export interface Line { sku: string; }\nexport interface Unused { note: string; }\n";
    let other =
        "import type { Line } from './line.js';\nexport interface Store { nested: Line; }\n";
    let app_source = r#"import express from 'express';
import type { Line } from './line.js';
class Store { line: Line; }
const app = express();
app.get('/member', (req, res, s: Store) => res.json(s.nested));
"#;
    let (_dir, repo) = write_repo(&[
        ("src/line.ts", line),
        ("src/other.ts", other),
        ("src/app.ts", app_source),
    ]);
    let discovery = discover(&repo);
    let route = find_route(&discovery, Method::Get, "/member");
    assert!(
        route.schema_seeds.is_empty(),
        "a missing class field must not resolve through the shadowed schema, got {:?}",
        route.schema_seeds
    );
    assert!(
        route.schema_seed_unknown,
        "a missing class field must fail open instead of claiming known"
    );
    assert_selection_falls_back(&repo, 3);
}

// ---------------------------------------------------------------------------
// 30. Round-7 review: inherited properties keep their declaring file (M-2)
// ---------------------------------------------------------------------------

#[test]
fn cross_file_interface_inheritance_keeps_property_declaring_file() {
    let line =
        "export interface Line { sku: string; }\nexport interface Unused { note: string; }\n";
    let inner = "import type { Line } from './line.js';\nexport class Inner { line: Line; }\n";
    let base =
        "import type { Inner } from './inner.js';\nexport interface Base { nested: Inner; }\n";
    let holder =
        "import type { Base } from './base.js';\nexport interface Holder extends Base { }\n";
    let app_source = r#"import express from 'express';
import type { Holder } from './holder.js';
const app = express();
app.get('/member', (req, res, h: Holder) => res.json(h.nested));
"#;
    let (_dir, repo) = write_repo(&[
        ("src/line.ts", line),
        ("src/inner.ts", inner),
        ("src/base.ts", base),
        ("src/holder.ts", holder),
        ("src/app.ts", app_source),
    ]);
    let discovery = discover(&repo);

    let route = find_route(&discovery, Method::Get, "/member");
    assert_eq!(
        route.schema_seeds,
        ["Line".to_owned()],
        "an inherited property must resolve class names through its declaring file"
    );
    assert!(!route.schema_seed_unknown);

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert!(summary.unknown_seed_routes.is_empty());
    assert_eq!(summary.schemas_discovered, 4);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 3);
}

#[test]
fn inherited_property_ignores_same_named_class_in_derived_file() {
    let line =
        "export interface Line { sku: string; }\nexport interface Unused { note: string; }\n";
    let order = "export interface Order { id: string; }\n";
    let inner = "import type { Line } from './line.js';\nexport class Inner { line: Line; }\n";
    let base =
        "import type { Inner } from './inner.js';\nexport interface Base { nested: Inner; }\n";
    let holder = "import type { Base } from './base.js';\nimport type { Order } from './order.js';\nexport interface Holder extends Base { }\nclass Inner { order: Order; }\n";
    let app_source = r#"import express from 'express';
import type { Holder } from './holder.js';
const app = express();
app.get('/member', (req, res, h: Holder) => res.json(h.nested));
"#;
    let (_dir, repo) = write_repo(&[
        ("src/line.ts", line),
        ("src/order.ts", order),
        ("src/inner.ts", inner),
        ("src/base.ts", base),
        ("src/holder.ts", holder),
        ("src/app.ts", app_source),
    ]);
    let discovery = discover(&repo);

    let route = find_route(&discovery, Method::Get, "/member");
    assert_eq!(
        route.schema_seeds,
        ["Line".to_owned()],
        "the base property's own file must resolve Inner, not the derived file's class"
    );
    assert!(!route.schema_seed_unknown);

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert!(summary.unknown_seed_routes.is_empty());
    assert_eq!(summary.schemas_discovered, 5);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 4);
}

// ---------------------------------------------------------------------------
// 31. Round-7 review: dense class DAG with self-fields stays memoized (L-1)
// ---------------------------------------------------------------------------

#[test]
fn dense_class_dag_with_self_fields_is_bounded() {
    let mut classes = String::new();
    for level in 0..8 {
        for field in 0..8 {
            let mut body = format!(" self: L{level}F{field};");
            if level + 1 < 8 {
                for next in 0..8 {
                    body.push_str(&format!(" n{next}: L{}F{next};", level + 1));
                }
            } else {
                body.push_str(" leaf: Leaf;");
            }
            classes.push_str(&format!("class L{level}F{field} {{{body} }}\n"));
        }
    }
    let source = format!(
        r#"import express from 'express';
export interface Leaf {{ id: string; }}
export interface Unused {{ note: string; }}
{classes}
function mystery(): any {{ return null; }}
const app = express();
app.get('/dag', (req, res) => res.json(mystery() as L0F0));
"#
    );
    let (_dir, repo) = write_repo(&[("src/app.ts", &source)]);
    let started = Instant::now();
    let discovery = discover(&repo);
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(5),
        "an 8x8 class DAG with self-fields must traverse in bounded time, took {elapsed:?}"
    );

    let route = find_route(&discovery, Method::Get, "/dag");
    assert_eq!(route.schema_seeds, ["Leaf".to_owned()]);
    assert!(!route.schema_seed_unknown);

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert!(summary.unknown_seed_routes.is_empty());
    assert_eq!(summary.schemas_discovered, 2);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 1);
}

// ---------------------------------------------------------------------------
// 32. Round-8 review: a schema property's class name is not shadowed by a
//     same-named schema or alias (M-1 residual)
// ---------------------------------------------------------------------------

#[test]
fn schema_property_class_shadowed_by_same_named_schema_seeds_only_class_fields() {
    let line = "export interface Line { sku: string; }\n";
    let other = "import type { Line } from './line.js';\nexport interface Inner { other: Line; }\n";
    let classes = "import type { Line } from './line.js';\nexport class Inner { line: Line; }\n";
    let base =
        "import type { Inner } from './classes.js';\nexport interface Base { nested: Inner; }\n";
    let app_source = r#"import express from 'express';
import type { Base } from './base.js';
const app = express();
app.get('/member', (req, res, h: Base) => res.json(h.nested));
"#;
    let (_dir, repo) = write_repo(&[
        ("src/line.ts", line),
        ("src/other.ts", other),
        ("src/classes.ts", classes),
        ("src/base.ts", base),
        ("src/app.ts", app_source),
    ]);
    let discovery = discover(&repo);

    let route = find_route(&discovery, Method::Get, "/member");
    assert_eq!(
        route.schema_seeds,
        ["Line".to_owned()],
        "a class imported into the schema's declaring file must shadow a same-named schema property type"
    );
    assert!(!route.schema_seed_unknown);

    let base_schema = discovery
        .schemas
        .iter()
        .find(|schema| schema.name == "Base")
        .expect("Base schema");
    let nested = &base_schema.property_metadata["nested"];
    assert_eq!(nested.type_name.as_deref(), Some("Inner"));
    assert_eq!(nested.type_refs, ["Inner"]);

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert!(summary.unknown_seed_routes.is_empty());
    assert_eq!(summary.schemas_discovered, 3);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 2);
}

#[test]
fn schema_property_class_shadowed_by_same_named_alias_does_not_seed_alias_target() {
    let line = "export interface Line { sku: string; }\nexport interface Other { o: string; }\n";
    let alias = "import type { Other } from './line.js';\nexport type Inner = Other;\n";
    let classes = "import type { Line } from './line.js';\nexport class Inner { line: Line; }\n";
    let base =
        "import type { Inner } from './classes.js';\nexport interface Base { nested: Inner; }\n";
    let app_source = r#"import express from 'express';
import type { Base } from './base.js';
const app = express();
app.get('/member', (req, res, h: Base) => res.json(h.nested));
"#;
    let (_dir, repo) = write_repo(&[
        ("src/line.ts", line),
        ("src/alias.ts", alias),
        ("src/classes.ts", classes),
        ("src/base.ts", base),
        ("src/app.ts", app_source),
    ]);
    let discovery = discover(&repo);

    let route = find_route(&discovery, Method::Get, "/member");
    assert_eq!(
        route.schema_seeds,
        ["Line".to_owned()],
        "a class imported into the schema's declaring file must shadow a same-named alias"
    );
    assert!(!route.schema_seed_unknown);

    let base_schema = discovery
        .schemas
        .iter()
        .find(|schema| schema.name == "Base")
        .expect("Base schema");
    let nested = &base_schema.property_metadata["nested"];
    assert_eq!(
        nested.schema_type,
        SchemaType::Object,
        "the schema property must keep the class name, not the alias's target schema"
    );
    assert_eq!(nested.type_name.as_deref(), Some("Inner"));
    assert_eq!(nested.type_refs, ["Inner"]);

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert!(summary.unknown_seed_routes.is_empty());
    assert_eq!(summary.schemas_discovered, 3);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 2);
}

#[test]
fn schema_property_class_shadowed_by_primitive_alias_keeps_class_fields() {
    let line = "export interface Line { sku: string; }\n";
    let alias = "export type Inner = string;\n";
    let classes = "import type { Line } from './line.js';\nexport class Inner { line: Line; }\n";
    let base =
        "import type { Inner } from './classes.js';\nexport interface Base { nested: Inner; }\n";
    let app_source = r#"import express from 'express';
import type { Base } from './base.js';
const app = express();
app.get('/member', (req, res, h: Base) => res.json(h.nested));
"#;
    let (_dir, repo) = write_repo(&[
        ("src/line.ts", line),
        ("src/alias.ts", alias),
        ("src/classes.ts", classes),
        ("src/base.ts", base),
        ("src/app.ts", app_source),
    ]);
    let discovery = discover(&repo);

    let route = find_route(&discovery, Method::Get, "/member");
    assert_eq!(
        route.schema_seeds,
        ["Line".to_owned()],
        "a primitive alias must not shadow a class imported into the schema's declaring file"
    );
    assert!(!route.schema_seed_unknown);

    let base_schema = discovery
        .schemas
        .iter()
        .find(|schema| schema.name == "Base")
        .expect("Base schema");
    let nested = &base_schema.property_metadata["nested"];
    assert_eq!(
        nested.schema_type,
        SchemaType::Object,
        "the schema property must not collapse to the primitive alias's string type"
    );
    assert_eq!(nested.type_name.as_deref(), Some("Inner"));
    assert_eq!(nested.type_refs, ["Inner"]);

    let mut app = App::init(&repo).expect("init");
    let summary = app.discover(&[]).expect("discover");
    assert!(!summary.schema_fallback_all);
    assert!(summary.unknown_seed_routes.is_empty());
    assert_eq!(summary.schemas_discovered, 2);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 1);
}
