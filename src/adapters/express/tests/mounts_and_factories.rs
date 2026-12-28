use super::super::*;
use super::*;

#[test]
fn unresolved_cross_file_mounts_emit_exclusions_and_exported_routers_fail_closed() {
    let app = r#"const express = require('express');
const app = express();
const imported = require('./imported');

app.use('/users', require('./users'));
app.use('/imported', imported);
app.use('/products', productRouter(deps.products));
"#;
    let routes = r#"const express = require('express');
const router = express.Router();
function listUsers(req, res) { res.json([]); }
router.get('/list', listUsers);
module.exports = router;
"#;
    let (_dir, repo) = write_repo(&[("src/app.js", app), ("src/routes.js", routes)]);
    let discovery = discover(&repo, &[]);

    assert!(
        discovery.routes.iter().all(|route| route.path != "/list"),
        "exported unmounted router route must fail closed: {:?}",
        discovery.routes
    );
    let users = find_exclusion(
        &discovery,
        Method::Get,
        "/users/<mounted-router-unresolved>",
    );
    assert_eq!(users.reason, "mounted_router_unresolved");
    let imported = find_exclusion(
        &discovery,
        Method::Get,
        "/imported/<mounted-router-unresolved>",
    );
    assert_eq!(imported.reason, "mounted_router_unresolved");
    let products = find_exclusion(
        &discovery,
        Method::Get,
        "/products/<mounted-router-unresolved>",
    );
    assert_eq!(products.reason, "mounted_router_unresolved");
    let exported = find_exclusion(&discovery, Method::Get, "/list");
    assert_eq!(exported.reason, "mounted_router_unresolved");
}

#[test]
fn object_literal_exports_fail_closed_for_router_bindings() {
    let cjs = r#"const express = require('express');
const router = express.Router();
const other = express.Router();
function h(req, res) { res.json({}); }
router.get('/cjs', h);
other.get('/renamed', h);
module.exports = { router, api: other };
"#;
    let esm = r#"import express from 'express';
const router = express.Router();
function h(req, res) { res.json({}); }
router.get('/esm', h);
export default { router };
"#;
    let bracket = r#"const express = require('express');
const router = express.Router();
function h(req, res) { res.json({}); }
router.get('/bracket', h);
module.exports['router'] = router;
"#;
    let exports_bracket = r#"const express = require('express');
const router = express.Router();
function h(req, res) { res.json({}); }
router.get('/exports-bracket', h);
exports['api'] = router;
"#;
    let ts_export = r#"import express from 'express';
const router = express.Router();
function h(req, res) { res.json({}); }
router.get('/ts-export', h);
export = router;
"#;
    let (_dir, repo) = write_repo(&[
        ("src/cjs.js", cjs),
        ("src/esm.js", esm),
        ("src/bracket.cjs", bracket),
        ("src/exports-bracket.cjs", exports_bracket),
        ("src/export-equals.ts", ts_export),
    ]);
    let discovery = discover(&repo, &[]);
    assert!(
        discovery.routes.is_empty(),
        "exported routers must fail closed: {:?}",
        discovery.routes
    );
    for path in [
        "/cjs",
        "/renamed",
        "/esm",
        "/bracket",
        "/exports-bracket",
        "/ts-export",
    ] {
        let ex = find_exclusion(&discovery, Method::Get, path);
        assert_eq!(ex.reason, "mounted_router_unresolved", "path {path}");
    }
}

#[test]
fn resolves_cross_file_router_factories_and_keeps_distinct_mounted_paths() {
    let app = r#"import express from 'express';
import { productRouter } from './products/product.routes.js';
import { orderRouter } from './orders/order.routes.js';
const app = express();
app.get('/health', (req, res) => res.json({ ok: true }));
app.use('/products', productRouter(deps.products));
app.use('/orders', orderRouter(deps.orders));
"#;
    let products = r#"import { Router } from 'express';
export function productRouter(products: ProductRepository): Router {
  const router = Router();
  router.get('/', (req, res) => res.json([]));
  router.post('/', (req, res) => res.status(201).json({}));
  router.get('/:id', (req, res) => res.json({}));
  return router;
}
"#;
    let orders = r#"import { Router } from 'express';
export function orderRouter(orders: OrderService): Router {
  const router = Router();
  router.post('/', (req, res) => res.status(201).json({}));
  router.get('/:id', (req, res) => res.json({}));
  return router;
}
"#;
    let (_dir, repo) = write_repo(&[
        ("src/app.ts", app),
        ("src/products/product.routes.ts", products),
        ("src/orders/order.routes.ts", orders),
    ]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.routes.len(), 6, "{:?}", discovery.routes);
    for (method, path) in [
        (Method::Get, "/health"),
        (Method::Get, "/products/"),
        (Method::Post, "/products/"),
        (Method::Get, "/products/:id"),
        (Method::Post, "/orders/"),
        (Method::Get, "/orders/:id"),
    ] {
        find_route(&discovery, method, path);
    }
    // Both routers declare `POST /` and `GET /:id`; the resolved mount
    // prefixes keep them as distinct canonical route keys.
    for local in ["/", "/:id"] {
        assert!(
            discovery.routes.iter().all(|route| route.path != local),
            "unprefixed local path {local} leaked: {:?}",
            discovery.routes
        );
    }
    assert!(
        discovery.exclusions.is_empty(),
        "{:?}",
        discovery.exclusions
    );
    assert_all_citations(&repo, &discovery);
}

#[test]
fn composes_nested_cross_file_mounts() {
    let app = r#"const express = require('express');
const app = express();
const v1 = require('./v1');
app.use('/api', v1);
"#;
    let v1 = r#"const express = require('express');
const { usersRouter } = require('./users');
const router = express.Router();
router.use('/users', usersRouter());
module.exports = router;
"#;
    let users = r#"const express = require('express');
function listUsers(req, res) { res.json([]); }
exports.usersRouter = () => {
  const router = express.Router();
  router.get('/list', listUsers);
  return router;
};
"#;
    let (_dir, repo) = write_repo(&[
        ("src/app.js", app),
        ("src/v1.js", v1),
        ("src/users.js", users),
    ]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.routes.len(), 1, "{:?}", discovery.routes);
    find_route(&discovery, Method::Get, "/api/users/list");
    assert!(
        discovery.exclusions.is_empty(),
        "{:?}",
        discovery.exclusions
    );
    assert_all_citations(&repo, &discovery);
}

#[test]
fn commonjs_router_export_mounts_at_every_prefix() {
    let app = r#"const express = require('express');
const app = express();
const routes = require('./routes');
app.use('/one', routes);
app.use('/two', routes);
"#;
    let routes = r#"const express = require('express');
const router = express.Router();
function show(req, res) { res.json({}); }
router.get('/item', show);
module.exports = router;
"#;
    let (_dir, repo) = write_repo(&[("src/app.js", app), ("src/routes.js", routes)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.routes.len(), 2, "{:?}", discovery.routes);
    find_route(&discovery, Method::Get, "/one/item");
    find_route(&discovery, Method::Get, "/two/item");
    assert_all_citations(&repo, &discovery);
}

#[test]
fn resolves_default_export_arrow_factory() {
    let app = r#"const express = require('express');
const app = express();
const makeRouter = require('./routes').default;
app.use('/r', makeRouter());
"#;
    let routes = r#"const express = require('express');
function h(req, res) { res.json({}); }
export default () => {
  const router = express.Router();
  router.get('/arrow', h);
  return router;
};
"#;
    let (_dir, repo) = write_repo(&[("src/app.js", app), ("src/routes.js", routes)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.routes.len(), 1, "{:?}", discovery.routes);
    find_route(&discovery, Method::Get, "/r/arrow");
    assert!(
        discovery.exclusions.is_empty(),
        "{:?}",
        discovery.exclusions
    );
}

#[test]
fn cyclic_cross_file_routers_terminate_and_fail_closed() {
    let a = r#"const express = require('express');
const router = express.Router();
function ha(req, res) { res.json({}); }
router.get('/a', ha);
router.use('/b', require('./b'));
module.exports = router;
"#;
    let b = r#"const express = require('express');
const router = express.Router();
function hb(req, res) { res.json({}); }
router.get('/b', hb);
router.use('/a', require('./a'));
module.exports = router;
"#;
    let (_dir, repo) = write_repo(&[("src/a.js", a), ("src/b.js", b)]);
    let discovery = discover(&repo, &[]);
    assert!(
        discovery.routes.is_empty(),
        "cyclic routers must fail closed: {:?}",
        discovery.routes
    );
    for path in ["/a", "/b"] {
        let exclusion = find_exclusion(&discovery, Method::Get, path);
        assert_eq!(exclusion.reason, "mounted_router_unresolved");
    }
}

#[test]
fn cyclic_factories_terminate_and_fail_closed() {
    let app = r#"const express = require('express');
const app = express();
const { aRouter } = require('./a');
app.use('/x', aRouter());
"#;
    let a = r#"const express = require('express');
const { bRouter } = require('./b');
exports.aRouter = () => bRouter();
"#;
    let b = r#"const express = require('express');
const { aRouter } = require('./a');
exports.bRouter = () => aRouter();
"#;
    let (_dir, repo) = write_repo(&[("src/app.js", app), ("src/a.js", a), ("src/b.js", b)]);
    let discovery = discover(&repo, &[]);
    assert!(
        discovery.routes.is_empty(),
        "cyclic factories must fail closed: {:?}",
        discovery.routes
    );
    let mount = find_exclusion(&discovery, Method::Get, "/x/<mounted-router-unresolved>");
    assert_eq!(mount.reason, "mounted_router_unresolved");
}

#[test]
fn unresolvable_router_factory_fails_closed_without_root_paths() {
    let app = r#"const express = require('express');
const app = express();
const { productRouter } = require('./products');
app.use('/products', productRouter());
"#;
    let products = r#"const express = require('express');
const router = express.Router();
function show(req, res) { res.json({}); }
router.get('/:id', show);
function buildRouter() { return computeRouter(); }
exports.productRouter = () => buildRouter();
"#;
    let (_dir, repo) = write_repo(&[("src/app.js", app), ("src/products.js", products)]);
    let discovery = discover(&repo, &[]);
    assert!(
        discovery.routes.is_empty(),
        "unresolved factory must not emit root paths: {:?}",
        discovery.routes
    );
    let mount = find_exclusion(
        &discovery,
        Method::Get,
        "/products/<mounted-router-unresolved>",
    );
    assert_eq!(mount.reason, "mounted_router_unresolved");
    let local = find_exclusion(&discovery, Method::Get, "/:id");
    assert_eq!(local.reason, "mounted_router_unresolved");
    assert!(
        discovery.routes.iter().all(|route| route.path != "/:id"),
        "unprefixed router path leaked: {:?}",
        discovery.routes
    );
}

#[test]
fn exported_app_factory_remains_a_root() {
    let source = r#"const express = require('express');
export function createApp() {
  const app = express();
  function health(req, res) { res.json({ ok: true }); }
  app.get('/root', health);
  return app;
}
"#;
    let (_dir, repo) = write_repo(&[("src/app.js", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.routes.len(), 1, "{:?}", discovery.routes);
    find_route(&discovery, Method::Get, "/root");
    assert!(
        discovery.exclusions.is_empty(),
        "{:?}",
        discovery.exclusions
    );
}

#[test]
fn dynamic_mount_prefix_excludes_router_routes_without_root_duplicates() {
    let app = r#"const express = require('express');
const app = express();
const prefix = process.env.PREFIX;
const routes = require('./routes');
app.use(prefix, routes);
"#;
    let routes = r#"const express = require('express');
const router = express.Router();
function h(req, res) { res.json({}); }
router.get('/inner', h);
module.exports = router;
"#;
    let (_dir, repo) = write_repo(&[("src/app.js", app), ("src/routes.js", routes)]);
    let discovery = discover(&repo, &[]);
    assert!(
        discovery.routes.is_empty(),
        "dynamic mount prefix must not emit root paths: {:?}",
        discovery.routes
    );
    let dynamic = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
    assert_eq!(dynamic.reason, "dynamic_url");
}

#[test]
fn function_expression_and_async_arrow_factories_fail_closed() {
    let function_export = r#"const express = require('express');
const router = express.Router();
function h(req, res) { res.json({}); }
router.get('/fn', h);
module.exports = function () { return router; };
"#;
    let async_arrow_export = r#"const express = require('express');
const router = express.Router();
function h(req, res) { res.json({}); }
router.get('/async', h);
module.exports = async () => { return router; };
"#;
    let named_function = r#"const express = require('express');
const router = express.Router();
function h(req, res) { res.json({}); }
router.get('/pick', h);
const pick = function () { return router; };
module.exports = pick;
"#;
    let async_function = r#"const express = require('express');
const router = express.Router();
function h(req, res) { res.json({}); }
router.get('/async-fn', h);
const pick = async function () { return router; };
module.exports = pick;
"#;
    let (_dir, repo) = write_repo(&[
        ("src/function.js", function_export),
        ("src/async-arrow.js", async_arrow_export),
        ("src/named.js", named_function),
        ("src/async-function.js", async_function),
    ]);
    let discovery = discover(&repo, &[]);
    assert!(
        discovery.routes.is_empty(),
        "exported factory routers must not leak at the root: {:?}",
        discovery.routes
    );
    for path in ["/fn", "/async", "/pick", "/async-fn"] {
        let exclusion = find_exclusion(&discovery, Method::Get, path);
        assert_eq!(exclusion.reason, "mounted_router_unresolved", "path {path}");
    }
}

#[test]
fn ambiguous_export_and_mixed_factory_returns_fail_closed() {
    let ternary = r#"const express = require('express');
const a = express.Router();
const b = express.Router();
function h(req, res) { res.json({}); }
a.get('/a', h);
b.get('/b', h);
module.exports = flag ? a : b;
"#;
    let mixed = r#"const express = require('express');
const app = express();
const routed = express.Router();
function h(req, res) { res.json({}); }
routed.get('/routed', h);
function pick() {
  if (flag) return routed;
  return unknownRouter();
}
app.use('/pick', pick);
module.exports = pick;
"#;
    let (_dir, repo) = write_repo(&[("src/ternary.js", ternary), ("src/mixed.js", mixed)]);
    let discovery = discover(&repo, &[]);
    assert!(
        discovery.routes.is_empty(),
        "ambiguous router exports must fail closed: {:?}",
        discovery.routes
    );
    for path in ["/a", "/b", "/routed"] {
        let exclusion = find_exclusion(&discovery, Method::Get, path);
        assert_eq!(exclusion.reason, "mounted_router_unresolved", "path {path}");
    }
    let mount = find_exclusion(&discovery, Method::Get, "/pick/<mounted-router-unresolved>");
    assert_eq!(mount.reason, "mounted_router_unresolved");
}

#[test]
fn over_long_mount_prefix_excludes_routes_without_root_fallback() {
    let long_prefix = format!("/{}", "a".repeat(300));
    let source = format!(
        r#"const express = require('express');
const app = express();
const router = express.Router();
function h(req, res) {{ res.json({{}}); }}
router.get('/r', h);
app.use('{long_prefix}', router);
"#
    );
    let (_dir, repo) = write_repo(&[("src/app.js", &source)]);
    let discovery = discover(&repo, &[]);
    assert!(
        discovery.routes.is_empty(),
        "over-long mount prefix must not root the router: {:?}",
        discovery.routes
    );
    let route = find_exclusion(&discovery, Method::Get, "/r");
    assert_eq!(route.reason, "mount_prefix_too_long");
    let mount = find_exclusion(&discovery, Method::Get, "/<mounted-router-unresolved>");
    assert_eq!(mount.reason, "mount_prefix_too_long");
}

#[test]
fn mount_prefix_budget_exhaustion_is_reported() {
    let app = |name: &str, file: usize| NodeId {
        file,
        name: name.to_owned(),
    };
    let root = app("root", 0);
    let a = app("a", 0);
    let b = app("b", 0);
    let c = app("c", 0);
    let outgoing = BTreeMap::from([(
        root.clone(),
        vec![
            (a.clone(), Prefix::Static("/a".to_owned())),
            (b.clone(), Prefix::Static("/b".to_owned())),
            (c.clone(), Prefix::Static("/c".to_owned())),
        ],
    )]);
    let propagation = propagate_mount_prefixes(&outgoing, std::slice::from_ref(&root), 2, 16);
    assert_eq!(
        propagation.prefixes[&a],
        BTreeSet::from([Prefix::Static("/a".to_owned())])
    );
    assert_eq!(
        propagation.prefixes[&b],
        BTreeSet::from([Prefix::Static("/b".to_owned())])
    );
    assert!(
        propagation.prefixes.get(&c).is_none_or(BTreeSet::is_empty),
        "budget-exhausted child must get no prefix"
    );
    assert!(propagation.issues.contains(&(
        c,
        MountIssue::PrefixBudgetExhausted,
        Prefix::Static("/c".to_owned())
    )));
}

#[test]
fn mount_prefix_limit_is_reported() {
    let mut source = String::from(
        "const express = require('express');\nconst app = express();\nconst shared = express.Router();\nfunction h(req, res) { res.json({}); }\nshared.get('/s', h);\n",
    );
    for index in 1..=17 {
        source.push_str(&format!("app.use('/p{index}', shared);\n"));
    }
    let (_dir, repo) = write_repo(&[("src/app.js", &source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(
        discovery.routes.len(),
        16,
        "at most 16 mount prefixes per router: {:?}",
        discovery.routes
    );
    let dropped: Vec<&AdapterExclusion> = discovery
        .exclusions
        .iter()
        .filter(|exclusion| exclusion.reason == "mount_prefix_limit_exceeded")
        .collect();
    assert_eq!(dropped.len(), 1, "{:?}", discovery.exclusions);
    assert!(
        dropped[0].path.starts_with("/p")
            && dropped[0].path.ends_with("/<mounted-router-unresolved>"),
        "{:?}",
        dropped[0]
    );
}

#[test]
fn mount_cycles_do_not_create_phantom_operations() {
    let source = r#"const express = require('express');
const app = express();
const a = express.Router();
const b = express.Router();
function h(req, res) { res.json({}); }
a.get('/a', h);
a.use('/x', b);
b.get('/b', h);
b.use('/y', a);
app.use('/root', a);
"#;
    let (_dir, repo) = write_repo(&[("src/app.js", source)]);
    let discovery = discover(&repo, &[]);
    let paths: Vec<&str> = discovery
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    assert_eq!(paths, ["/root/a", "/root/x/b"], "{:?}", discovery.routes);
    assert!(
        discovery
            .routes
            .iter()
            .all(|route| !route.path.contains("/y/")),
        "cyclic mount expanded into phantom operations: {:?}",
        discovery.routes
    );
    let exclusion = find_exclusion(
        &discovery,
        Method::Get,
        "/root/x/y/<mounted-router-unresolved>",
    );
    assert_eq!(exclusion.reason, "mounted_router_cycle");
}

#[test]
fn require_property_mount_resolves_named_export() {
    let app = r#"const express = require('express');
const app = express();
app.use('/api', require('./routes').api);
app.use('/bracket', require('./routes')['api']);
"#;
    let routes = r#"const express = require('express');
const router = express.Router();
function h(req, res) { res.json({}); }
router.get('/inner', h);
exports.api = router;
"#;
    let (_dir, repo) = write_repo(&[("src/app.js", app), ("src/routes.js", routes)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.routes.len(), 2, "{:?}", discovery.routes);
    find_route(&discovery, Method::Get, "/api/inner");
    find_route(&discovery, Method::Get, "/bracket/inner");
    assert!(
        discovery.exclusions.is_empty(),
        "{:?}",
        discovery.exclusions
    );
}

#[test]
fn factory_returning_inline_router_is_discovered() {
    let app = r#"const express = require('express');
const app = express();
const make = require('./routes');
app.use('/inline', make());
"#;
    let routes = r#"const express = require('express');
function h(req, res) { res.json({}); }
module.exports = () => {
  return express.Router().get('/inline', h);
};
"#;
    let (_dir, repo) = write_repo(&[("src/app.js", app), ("src/routes.js", routes)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.routes.len(), 1, "{:?}", discovery.routes);
    find_route(&discovery, Method::Get, "/inline/inline");
}

#[test]
fn router_reassignment_is_over_approximated() {
    // Documented limitation: the first declaration fixes a name's kind, so
    // a later reassignment is not modelled. This over-approximates routers
    // (both calls are treated as router calls) rather than dropping one.
    let source = r#"const express = require('express');
const app = express();
let router = express.Router();
function h(req, res) { res.json({}); }
router.get('/before', h);
router = h;
router.get('/after', h);
"#;
    let (_dir, repo) = write_repo(&[("src/app.js", source)]);
    let discovery = discover(&repo, &[]);
    find_route(&discovery, Method::Get, "/before");
    find_route(&discovery, Method::Get, "/after");
}

#[test]
fn cycle_truncated_resolutions_are_not_memoized() {
    // m0..m14 re-export the next module, m15 is the router. Resolving m0
    // first exhausts MAX_RESOLVE_DEPTH around m12; the truncated results
    // for m10+ must not be memoized, because mounting m10 directly starts
    // shallow and resolves all the way to m15.
    let mut files: Vec<(String, String)> = Vec::new();
    for index in 0..15 {
        files.push((
            format!("src/m{index}.js"),
            format!(
                "const next = require('./m{}');\nmodule.exports = next;\n",
                index + 1
            ),
        ));
    }
    files.push((
        "src/m15.js".to_owned(),
        r#"const express = require('express');
const router = express.Router();
function h(req, res) { res.json({}); }
router.get('/deep', h);
module.exports = router;
"#
        .to_owned(),
    ));
    files.push((
        "src/app.js".to_owned(),
        r#"const express = require('express');
const app = express();
app.use('/head', require('./m0'));
app.use('/mid', require('./m10'));
"#
        .to_owned(),
    ));
    let owned: Vec<(String, String)> = files;
    let refs: Vec<(&str, &str)> = owned
        .iter()
        .map(|(path, content)| (path.as_str(), content.as_str()))
        .collect();
    let (_dir, repo) = write_repo(&refs);
    let discovery = discover(&repo, &[]);
    find_route(&discovery, Method::Get, "/mid/deep");
    assert!(
        discovery.routes.iter().all(|route| route.path != "/deep"),
        "depth-truncated router leaked at the root: {:?}",
        discovery.routes
    );
}
