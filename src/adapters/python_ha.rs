//! Python Home Assistant `aiohttp` adapter compatibility facade.
//!
//! All parsing, constant folding, schema discovery, citation selection, and
//! `HomeAssistantView` inheritance resolution live in [`super::aiohttp`].
//! This module keeps [`PythonHaAdapter`] (`id = "python-ha"`) intact so
//! existing callers, `--adapter python-ha` workflows, and tests continue to
//! work unchanged.

use std::path::Path;

use super::aiohttp::{citations, detect, ha_views};
use super::{AdapterDiscovery, AdapterError, DiscoverOptions, FrameworkAdapter, GlobPattern};

/// Home Assistant `aiohttp` view adapter (`id = "python-ha"`).
#[derive(Debug, Default)]
pub struct PythonHaAdapter;

impl FrameworkAdapter for PythonHaAdapter {
    fn id(&self) -> &'static str {
        "python-ha"
    }

    fn detect(&self, repo: &Path) -> bool {
        detect::detect_ha(repo)
    }

    fn discover_with_options(
        &self,
        repo: &Path,
        includes: &[GlobPattern],
        options: DiscoverOptions,
    ) -> Result<AdapterDiscovery, AdapterError> {
        ha_views::discover_views(repo, includes, options)
    }

    fn status_symbols(&self, code: u16) -> &'static [&'static str] {
        citations::status_symbols_for(code)
    }

    fn implicit_ok_markers(&self) -> &'static [&'static str] {
        citations::HA_IMPLICIT_OK_MARKERS
    }
}

#[cfg(test)]
pub(crate) use super::aiohttp::citations::{
    DYNAMIC_PATH, REASON_DYNAMIC_URL, REASON_HANDLER_SPAN_CAP, REASON_INVALID_URL,
    REASON_MISSING_METHODS, REASON_MISSING_URL, REASON_OPERATION_ANCHOR, REASON_OPERATION_SPAN_CAP,
    UNKNOWN_PATH,
};
#[cfg(test)]
pub(crate) use super::aiohttp::consts::UrlValue;
#[cfg(test)]
pub(crate) use super::aiohttp::ha_views::{is_camera_proxy, parse_file, resolve_views};
#[cfg(test)]
pub(crate) use super::aiohttp::schemas::{
    PyPropertyInfo, PySchemaDraft, SchemaOrigin, collect_schema_drafts,
};
#[cfg(test)]
pub(crate) use super::{
    AdapterExclusion, AdapterProperty, AdapterRoute, AdapterSchema, SecurityHint,
};
#[cfg(test)]
pub(crate) use crate::core::discovery::{Method, Transport};
#[cfg(test)]
pub(crate) use crate::core::fragment::{Citation, SchemaType};
#[cfg(test)]
pub(crate) use crate::io::citation_reader::MAX_SPAN_LINE_DIFF;
#[cfg(test)]
pub(crate) use std::path::PathBuf;

#[cfg(test)]
mod tests;
