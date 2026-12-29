//! Generic Python `aiohttp.web` adapter and shared Python discovery engine.
//!
//! Splits the former monolithic `python_ha.rs` into cohesive submodules:
//! - [`detect`]: bounded detection and Python file collection
//! - [`lexer`]: Python masking, indentation, bracket, and literal helpers
//! - [`consts`]: module-level constant folding and URL value parsing
//! - [`annotations`]: handler annotations, framework filters, and schema seeds
//! - [`schemas`]: `TypedDict` and `@dataclass` Phase 1.5 schema discovery
//! - [`vol_schemas`]: `vol.Schema` / `probatio.Schema` discovery
//! - [`routes`]: generic `aiohttp.web` route discovery
//! - [`ha_views`]: Home Assistant `HomeAssistantView` / `HomeAssistantWebSocket` layer
//! - [`citations`]: `<= 16`-line citation windows, anchor verification, and exclusions
//!
//! [`crate::adapters::PythonHaAdapter`] stays a thin compatibility facade over
//! [`ha_views`] and these shared modules.

use std::path::Path;

use super::{AdapterDiscovery, AdapterError, DiscoverOptions, FrameworkAdapter, GlobPattern};

pub(crate) mod annotations;
pub(crate) mod citations;
pub(crate) mod consts;
pub(crate) mod detect;
pub(crate) mod ha_views;
pub(crate) mod lexer;
pub(crate) mod routes;
pub(crate) mod schemas;
pub(crate) mod vol_schemas;

/// Generic `aiohttp.web` adapter (`id = "python-aiohttp"`).
///
/// Discovers `app.router.add_*`, `app.add_routes([web.get(...), ...])`,
/// `web.RouteTableDef` decorators, and `web.View` subclasses while skipping
/// Home Assistant `HomeAssistantView` classes so HA repositories are not
/// duplicated with [`crate::adapters::PythonHaAdapter`].
#[derive(Debug, Default)]
pub struct AiohttpAdapter;

impl FrameworkAdapter for AiohttpAdapter {
    fn id(&self) -> &'static str {
        "python-aiohttp"
    }

    fn detect(&self, repo: &Path) -> bool {
        detect::detect_aiohttp(repo)
    }

    fn discover_with_options(
        &self,
        repo: &Path,
        includes: &[GlobPattern],
        options: DiscoverOptions,
    ) -> Result<AdapterDiscovery, AdapterError> {
        routes::discover_aiohttp(repo, includes, options)
    }

    fn status_symbols(&self, code: u16) -> &'static [&'static str] {
        citations::status_symbols_for(code)
    }

    fn implicit_ok_markers(&self) -> &'static [&'static str] {
        citations::AIOHTTP_IMPLICIT_OK_MARKERS
    }
}

#[cfg(test)]
mod tests;
