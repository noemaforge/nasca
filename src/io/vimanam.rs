//! Runner for the external `vimanam` CLI dependency and Contract v2 hygiene
//! derivation.
//!
//! # CLI contract
//!
//! This module shells out to the configured `vimanam` binary with only fixed
//! invocations: `--version`, `surface --help`, `surface <spec>`, `diff --help`,
//! and `diff <old> <new> --format json`. No user-controlled extra arguments are
//! ever appended; spec paths are always passed as positional arguments.
//!
//! # Binary selection
//!
//! The binary is configurable in this precedence order:
//!
//! 1. explicit option (`--vimanam PATH`, MCP `vimanam`, or
//!    [`VimanamOptions::binary`]);
//! 2. the [`VIMANAM_BIN_ENV`] environment variable;
//! 3. `vimanam` resolved through `PATH`.
//!
//! No binary path or expected version is hardcoded. The version string is
//! obtained dynamically from the configured binary's `--version` output and
//! is reported only; it never gates readiness.
//!
//! # Capability policy
//!
//! Capability gating is purely behavioral: after `--version` succeeds, the
//! binary must answer `surface --help` with exit status 0 and functional help
//! output (either empty or mentioning `surface`). This accepts any build
//! whose `surface` subcommand works, regardless of version string, and rejects
//! legacy binaries that fall back to top-level help without a `surface`
//! subcommand. [`VimanamStatus`] records the outcome:
//!
//! - [`VimanamStatus::Ready`]: the binary answered `--version` and
//!   `surface --help` succeeded with functional output;
//! - [`VimanamStatus::Missing`]: the binary could not be spawned (not found);
//! - [`VimanamStatus::TooOld`]: the binary answered `--version` but
//!   `surface --help` exited 0 with output that does not describe a functional
//!   `surface` subcommand;
//! - [`VimanamStatus::SurfaceUnavailable`]: `--version` failed after spawning,
//!   the version could not be parsed, or `surface --help` exited unsuccessfully
//!   or failed to execute.
//!
//! The app treats `Missing`, `TooOld`, and `SurfaceUnavailable` as a clean
//! degradation (a warning in the structured result, no requeues, successful
//! exit); only a `surface` execution or JSON parse failure is an error.
//!
//! # Bounded process execution
//!
//! Every child process runs with a timeout (default 30 seconds) and bounded
//! captured stdout (`surface` is capped at 16 MiB). Child pipes are drained
//! by reader threads so large output cannot deadlock the timeout path. On
//! Unix the child runs in its own process group so a timeout kills descendants
//! as well; reader teardown is bounded by the same overall deadline and
//! detached rather than joined indefinitely.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::core::evidence::ElementKind;
use crate::io::pointer::{append_token, route_pointer, schema_pointer};

/// Default `vimanam` binary name resolved through `PATH` when neither an
/// explicit option nor [`VIMANAM_BIN_ENV`] is configured.
pub const DEFAULT_VIMANAM_BIN: &str = "vimanam";

/// Environment variable overriding the default `vimanam` binary path or name.
///
/// Precedence is: explicit option (`--vimanam`, MCP `vimanam`,
/// [`VimanamOptions::binary`]) > `NASCA_VIMANAM_BIN` > `vimanam` on `PATH`.
pub const VIMANAM_BIN_ENV: &str = "NASCA_VIMANAM_BIN";

/// Default timeout for each `vimanam` invocation.
pub const DEFAULT_VIMANAM_TIMEOUT: Duration = Duration::from_secs(30);

/// Maximum captured stdout for `vimanam surface <spec>` (16 MiB).
pub const MAX_SURFACE_STDOUT_BYTES: usize = 16 * 1024 * 1024;

/// Maximum captured stdout for `vimanam diff ... --format json` (32 MiB).
pub const MAX_DIFF_STDOUT_BYTES: usize = 32 * 1024 * 1024;

const MAX_VERSION_STDOUT_BYTES: usize = 64 * 1024;
const MAX_HELP_STDOUT_BYTES: usize = 256 * 1024;
const MAX_STDERR_BYTES: usize = 64 * 1024;
const MAX_STDERR_EXCERPT_CHARS: usize = 400;

/// vimanam Contract v2 hygiene finding code: operation lacks both summary and
/// description.
pub const FINDING_MISSING_OPERATION_DESCRIPTION: &str = "missing-operation-description";
/// vimanam Contract v2 hygiene finding code: unresolved `$ref` or dangling
/// `references[]` entity id.
pub const FINDING_UNRESOLVED_REF: &str = "unresolved-ref";
/// vimanam Contract v2 hygiene finding code: 2xx response (except 204) has no
/// schema attributes.
pub const FINDING_MISSING_RESPONSE_SCHEMA: &str = "missing-response-schema";
/// vimanam Contract v2 hygiene finding code: component type is never
/// referenced by another entity.
pub const FINDING_UNUSED_COMPONENT_SCHEMA: &str = "unused-component-schema";

/// Options controlling one `vimanam` check invocation.
///
/// `binary` defaults to [`VIMANAM_BIN_ENV`] when set and non-blank, otherwise
/// `vimanam` resolved through `PATH`; `spec` defaults to `<repo>/openapi.yaml`
/// (the app assembles it on demand when absent). An explicit relative `spec`
/// is resolved against the repository root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VimanamOptions {
    /// Binary path or name resolved through `PATH`.
    pub binary: PathBuf,
    /// Per-invocation timeout.
    pub timeout: Duration,
    /// Optional spec file override; `None` means `<repo>/openapi.yaml`.
    pub spec: Option<PathBuf>,
}

impl Default for VimanamOptions {
    fn default() -> Self {
        Self {
            binary: binary_from_env_value(std::env::var_os(VIMANAM_BIN_ENV)),
            timeout: DEFAULT_VIMANAM_TIMEOUT,
            spec: None,
        }
    }
}

fn binary_from_env_value(value: Option<OsString>) -> PathBuf {
    match value {
        Some(value) if !value.to_string_lossy().trim().is_empty() => PathBuf::from(value),
        _ => PathBuf::from(DEFAULT_VIMANAM_BIN),
    }
}

impl VimanamOptions {
    /// Options with defaults (`vimanam` on `PATH`, 30 second timeout, default
    /// assembled spec path).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Override the `vimanam` binary path or name.
    #[must_use]
    pub fn with_binary(mut self, binary: impl Into<PathBuf>) -> Self {
        self.binary = binary.into();
        self
    }

    /// Override the per-invocation timeout.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Override the spec path (relative paths resolve against the repo root).
    #[must_use]
    pub fn with_spec(mut self, spec: impl Into<PathBuf>) -> Self {
        self.spec = Some(spec.into());
        self
    }
}

/// Result of capability probing a `vimanam` binary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum VimanamStatus {
    /// `surface` is available and ready to run.
    Ready {
        /// Dynamically parsed version string (for example `"2.8.1"`).
        version: String,
    },
    /// The binary could not be found or spawned.
    Missing,
    /// Binary answered `--version` and `surface --help` exited 0, but the
    /// output did not describe a functional `surface` subcommand.
    TooOld {
        /// Dynamically parsed version string.
        version: String,
    },
    /// Binary answered `--version` but `surface --help` is unavailable or
    /// failed to execute.
    SurfaceUnavailable {
        /// Parsed version string, or `"unknown"` when probing failed.
        version: String,
        /// Sanitized reason for the failure.
        reason: String,
    },
}

impl VimanamStatus {
    /// Whether `surface` can be invoked.
    #[must_use]
    pub const fn is_ready(&self) -> bool {
        matches!(self, Self::Ready { .. })
    }

    /// Parsed version string, when one was obtained.
    #[must_use]
    pub fn version(&self) -> Option<&str> {
        match self {
            Self::Ready { version } | Self::TooOld { version } => Some(version),
            Self::SurfaceUnavailable { version, .. } => {
                if version == "unknown" {
                    None
                } else {
                    Some(version)
                }
            }
            Self::Missing => None,
        }
    }

    /// Human-readable warning reason for a degraded status, or `None` when
    /// [`Self::Ready`].
    #[must_use]
    pub fn degradation_reason(&self) -> Option<String> {
        match self {
            Self::Ready { .. } => None,
            Self::Missing => Some(
                "the configured vimanam binary was not found; install vimanam with the \
                 `surface` subcommand, pass --vimanam PATH, or set NASCA_VIMANAM_BIN (hygiene \
                 check skipped)"
                    .to_owned(),
            ),
            Self::TooOld { version } => Some(format!(
                "vimanam {version} does not provide a functional `vimanam surface` subcommand \
                 (hygiene check skipped)"
            )),
            Self::SurfaceUnavailable { version, reason } => Some(format!(
                "vimanam {version} cannot run `surface`: {reason} (hygiene check skipped)"
            )),
        }
    }
}

/// Structured failure of the external Vimanam runner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VimanamError {
    /// Binary could not be spawned because it was not found.
    Missing,
    /// Binary answered `--version` but does not provide a functional
    /// `surface` subcommand.
    TooOld {
        /// Parsed version string.
        version: String,
    },
    /// Surface capability probe failed for a binary that answered `--version`.
    SurfaceUnavailable {
        /// Parsed version string or `"unknown"`.
        version: String,
        /// Sanitized reason.
        reason: String,
    },
    /// A child process did not exit before the configured timeout.
    Timeout {
        /// Operation label (`--version`, `surface --help`, or `surface`).
        operation: String,
    },
    /// A child process exited unsuccessfully.
    ExitStatus {
        /// Operation label (`--version`, `surface --help`, or `surface`).
        operation: String,
        /// Exit code, `None` when terminated by signal.
        code: Option<i32>,
        /// Sanitized stderr excerpt (bounded, control characters flattened).
        stderr_excerpt: String,
    },
    /// Spawning or waiting on the child process failed.
    Spawn {
        /// Operation label.
        operation: String,
        /// IO error message.
        message: String,
    },
    /// `surface` output was not a valid Contract v2 openapi JSON document.
    Json {
        /// Parser/validation message (never includes spec contents).
        message: String,
    },
    /// Captured stdout exceeded the configured limit for the operation.
    OutputTooLarge {
        /// Operation label (`diff`).
        operation: String,
        /// Configured stdout cap in bytes.
        limit: usize,
    },
}

impl fmt::Display for VimanamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => f.write_str("vimanam binary was not found"),
            Self::TooOld { version } => write!(
                f,
                "vimanam {version} does not provide a functional `surface` subcommand"
            ),
            Self::SurfaceUnavailable { version, reason } => {
                write!(f, "vimanam {version} cannot run `surface`: {reason}")
            }
            Self::Timeout { operation } => {
                write!(f, "vimanam {operation} timed out")
            }
            Self::ExitStatus {
                operation,
                code,
                stderr_excerpt,
            } => {
                let status = code.map_or_else(|| "signal".to_owned(), |code| code.to_string());
                if stderr_excerpt.is_empty() {
                    write!(f, "vimanam {operation} exited with status {status}")
                } else {
                    write!(
                        f,
                        "vimanam {operation} exited with status {status}: {stderr_excerpt}"
                    )
                }
            }
            Self::Spawn { operation, message } => {
                write!(f, "failed to spawn vimanam {operation}: {message}")
            }
            Self::Json { message } => {
                write!(f, "invalid vimanam Contract v2 JSON: {message}")
            }
            Self::OutputTooLarge { operation, limit } => {
                write!(f, "vimanam {operation} output exceeded {limit} bytes")
            }
        }
    }
}

impl std::error::Error for VimanamError {}

/// Generator metadata in a Contract v2 surface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SurfaceGenerator {
    /// Generator name (`vimanam`).
    pub name: String,
    /// Generator version.
    pub version: String,
}

/// One entity in a Contract v2 surface.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SurfaceEntity {
    /// Stable entity id.
    pub id: String,
    /// Entity kind (`service`, `operation`, `result`, `argument`, `type`,
    /// `field`, ...).
    pub kind: String,
    /// Display name.
    pub name: String,
    /// Containing entity id, when nested.
    #[serde(default)]
    pub parent: Option<String>,
    /// Service memberships.
    #[serde(default)]
    pub services: Vec<String>,
    /// Native coordinate object (`method`, `path`, `status`, ...); kept as
    /// JSON because formats differ.
    #[serde(default)]
    pub native: Value,
    /// Contract-language attributes (`summary`, `description`, `$ref`,
    /// `type`, `properties`, ...).
    #[serde(default)]
    pub attributes: Value,
    /// Referenced entity ids.
    #[serde(default)]
    pub references: Vec<String>,
}

/// Contract payload of a Contract v2 surface.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SurfaceContract {
    /// Source contract format (`openapi`).
    pub format: String,
    /// Declared API title.
    pub title: String,
    /// Declared API version.
    pub version: String,
    /// Surface entities.
    #[serde(default)]
    pub entities: Vec<SurfaceEntity>,
}

/// Parsed `vimanam surface <FILE>` Contract v2 JSON envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContractSurface {
    /// Always 2 for Contract v2.
    pub schema_version: u32,
    /// Generator identity.
    pub generator: SurfaceGenerator,
    /// Raw input file SHA-256.
    pub file_sha256: String,
    /// Adapted contract.
    pub contract: SurfaceContract,
}

/// Alias for [`ContractSurface`].
pub type VimanamSurface = ContractSurface;

/// One actionable hygiene finding derived from a Contract v2 surface.
///
/// Findings are deduplicated by `(kind, task_id, pointer)`; `dedup_key`
/// records that identity as `"{kind}|{task_id}|{pointer}"`. `expected` and
/// `observed` describe the yes/no expectation in the same spirit as probe
/// requeue evidence and are copied onto the requeue payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HygieneFinding {
    /// Stable finding code (for example `missing-operation-description`).
    pub kind: String,
    /// Owning canonical task id (`route:METHOD /path` or `schema:<name>`).
    pub task_id: String,
    /// Canonical target key (`METHOD /path` or schema name).
    pub target_key: String,
    /// Canonical RFC 6901 pointer from [`crate::io::pointer`].
    pub pointer: String,
    /// Element-kind spelling following the app's kept-element convention.
    pub element_kind: String,
    /// Human-readable description of the finding.
    pub detail: String,
    /// Stable dedup identity `"{kind}|{task_id}|{pointer}"`.
    pub dedup_key: String,
    /// What the contract expected at this pointer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
    /// What the surface actually contained at this pointer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<String>,
}

/// External `vimanam` CLI runner.
#[derive(Debug, Clone)]
pub struct VimanamRunner {
    options: VimanamOptions,
}

impl Default for VimanamRunner {
    fn default() -> Self {
        Self::new(VimanamOptions::default())
    }
}

impl VimanamRunner {
    /// Build a runner with the given options.
    #[must_use]
    pub fn new(options: VimanamOptions) -> Self {
        Self { options }
    }

    /// Options used by this runner.
    #[must_use]
    pub fn options(&self) -> &VimanamOptions {
        &self.options
    }

    /// Probe binary availability, version, and `surface` capability.
    #[must_use]
    pub fn detect(&self) -> VimanamStatus {
        detect(&self.options)
    }

    /// Run `vimanam surface <spec>` and parse Contract v2 JSON.
    pub fn surface(&self, spec: &Path) -> Result<ContractSurface, VimanamError> {
        surface(&self.options, spec)
    }
}

/// Probe binary availability, version, and `surface` capability.
///
/// Runs only `vimanam --version` and `vimanam surface --help`.
#[must_use]
pub fn detect(options: &VimanamOptions) -> VimanamStatus {
    let version_text = match probe_version(options) {
        Ok(version) => version,
        Err(status) => return status,
    };
    let help_args = [OsStr::new("surface"), OsStr::new("--help")];
    let help_result = run_command(
        &options.binary,
        &help_args,
        options.timeout,
        MAX_HELP_STDOUT_BYTES,
    );
    match help_result {
        Ok(output) if output.status.success() => {
            if subcommand_help_is_functional(&output, "surface") {
                VimanamStatus::Ready {
                    version: version_text,
                }
            } else {
                VimanamStatus::TooOld {
                    version: version_text,
                }
            }
        }
        Ok(output) => {
            let reason = format!(
                "`surface --help` exited with {}: {}",
                status_label(&output.status),
                stderr_excerpt(&output.stderr)
            );
            VimanamStatus::SurfaceUnavailable {
                version: version_text,
                reason,
            }
        }
        Err(ExecFailure::NotFound) => VimanamStatus::Missing,
        Err(ExecFailure::Timeout) => VimanamStatus::SurfaceUnavailable {
            version: version_text,
            reason: format!("`surface --help` timed out after {:?}", options.timeout),
        },
        Err(ExecFailure::Spawn(err)) => VimanamStatus::SurfaceUnavailable {
            version: version_text,
            reason: format!("could not spawn `surface --help`: {err}"),
        },
        Err(ExecFailure::Wait(err)) => VimanamStatus::SurfaceUnavailable {
            version: version_text,
            reason: format!("could not wait for `surface --help`: {err}"),
        },
    }
}

/// Capability of the configured binary's `diff` subcommand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VimanamDiffStatus {
    /// `diff` is available and ready to run.
    Ready {
        /// Dynamically parsed version string.
        version: String,
    },
    /// The binary could not be found or spawned.
    Missing,
    /// The binary answered `--version` but `diff --help` is unavailable.
    Unavailable {
        /// Parsed version string, or `"unknown"`.
        version: String,
        /// Sanitized reason.
        reason: String,
    },
}

impl VimanamDiffStatus {
    /// Whether `diff` can be invoked.
    #[must_use]
    pub const fn is_ready(&self) -> bool {
        matches!(self, Self::Ready { .. })
    }

    /// Parsed version string, when one was obtained.
    #[must_use]
    pub fn version(&self) -> Option<&str> {
        match self {
            Self::Ready { version } => Some(version),
            Self::Unavailable { version, .. } if version != "unknown" => Some(version),
            Self::Unavailable { .. } | Self::Missing => None,
        }
    }

    /// Human-readable degradation reason, or `None` when ready.
    #[must_use]
    pub fn degradation_reason(&self) -> Option<String> {
        match self {
            Self::Ready { .. } => None,
            Self::Missing => Some(
                "the configured vimanam binary was not found; install vimanam with the \
                 `diff` subcommand, pass --vimanam PATH, or set NASCA_VIMANAM_BIN (using \
                 Nasca's own diff)"
                    .to_owned(),
            ),
            Self::Unavailable { version, reason } => Some(format!(
                "vimanam {version} cannot run `diff`: {reason} (using Nasca's own diff)"
            )),
        }
    }
}

/// Probe binary availability, version, and `diff` capability.
///
/// Runs only `vimanam --version` and `vimanam diff --help`.
#[must_use]
pub fn detect_diff(options: &VimanamOptions) -> VimanamDiffStatus {
    let version_text = match probe_version(options) {
        Ok(version) => version,
        Err(VimanamStatus::Missing) => return VimanamDiffStatus::Missing,
        Err(VimanamStatus::SurfaceUnavailable { version, reason }) => {
            return VimanamDiffStatus::Unavailable { version, reason };
        }
        Err(VimanamStatus::TooOld { version }) => {
            return VimanamDiffStatus::Unavailable {
                version,
                reason: "the binary does not support the `diff` subcommand".to_owned(),
            };
        }
        Err(VimanamStatus::Ready { .. }) => {
            return VimanamDiffStatus::Unavailable {
                version: "unknown".to_owned(),
                reason: "capability probe failed".to_owned(),
            };
        }
    };
    let help_args = [OsStr::new("diff"), OsStr::new("--help")];
    let help_result = run_command(
        &options.binary,
        &help_args,
        options.timeout,
        MAX_HELP_STDOUT_BYTES,
    );
    match help_result {
        Ok(output) if output.status.success() => {
            if subcommand_help_is_functional(&output, "diff") {
                VimanamDiffStatus::Ready {
                    version: version_text,
                }
            } else {
                VimanamDiffStatus::Unavailable {
                    version: version_text,
                    reason: "`diff --help` did not describe a functional diff subcommand"
                        .to_owned(),
                }
            }
        }
        Ok(output) => VimanamDiffStatus::Unavailable {
            version: version_text,
            reason: format!(
                "`diff --help` exited with {}: {}",
                status_label(&output.status),
                stderr_excerpt(&output.stderr)
            ),
        },
        Err(ExecFailure::NotFound) => VimanamDiffStatus::Missing,
        Err(ExecFailure::Timeout) => VimanamDiffStatus::Unavailable {
            version: version_text,
            reason: format!("`diff --help` timed out after {:?}", options.timeout),
        },
        Err(ExecFailure::Spawn(err)) => VimanamDiffStatus::Unavailable {
            version: version_text,
            reason: format!("could not spawn `diff --help`: {err}"),
        },
        Err(ExecFailure::Wait(err)) => VimanamDiffStatus::Unavailable {
            version: version_text,
            reason: format!("could not wait for `diff --help`: {err}"),
        },
    }
}

/// Run `vimanam --version` and parse the version, or return the degraded
/// status that prevented it.
fn probe_version(options: &VimanamOptions) -> Result<String, VimanamStatus> {
    let version_args = [OsStr::new("--version")];
    let version_output = match run_command(
        &options.binary,
        &version_args,
        options.timeout,
        MAX_VERSION_STDOUT_BYTES,
    ) {
        Ok(output) => output,
        Err(ExecFailure::NotFound) => return Err(VimanamStatus::Missing),
        Err(ExecFailure::Timeout) => {
            return Err(VimanamStatus::SurfaceUnavailable {
                version: "unknown".to_owned(),
                reason: format!("`--version` timed out after {:?}", options.timeout),
            });
        }
        Err(ExecFailure::Spawn(err)) => {
            return Err(VimanamStatus::SurfaceUnavailable {
                version: "unknown".to_owned(),
                reason: format!("could not spawn `--version`: {err}"),
            });
        }
        Err(ExecFailure::Wait(err)) => {
            return Err(VimanamStatus::SurfaceUnavailable {
                version: "unknown".to_owned(),
                reason: format!("could not wait for `--version`: {err}"),
            });
        }
    };
    if !version_output.status.success() {
        return Err(VimanamStatus::SurfaceUnavailable {
            version: "unknown".to_owned(),
            reason: format!(
                "`--version` exited with {}: {}",
                status_label(&version_output.status),
                stderr_excerpt(&version_output.stderr)
            ),
        });
    }
    let version_stdout = String::from_utf8_lossy(&version_output.stdout);
    let Some(version) = parse_version(&version_stdout) else {
        return Err(VimanamStatus::SurfaceUnavailable {
            version: "unknown".to_owned(),
            reason: format!(
                "could not parse version from `--version` output {:?}",
                truncate_text(version_stdout.trim(), 120)
            ),
        });
    };
    Ok(version.to_string())
}

/// A successful `<subcommand> --help` normally names the subcommand in its
/// usage or description. Older CLIs that predate the subcommand may treat it as
/// top-level `usage --help` and exit 0 with the main command help instead; that
/// output never mentions the subcommand and is rejected. Empty output is
/// accepted so minimal stubs that simply exit 0 still count as functional.
fn subcommand_help_is_functional(output: &ProcessOutput, subcommand: &str) -> bool {
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let trimmed = combined.trim();
    trimmed.is_empty() || trimmed.to_ascii_lowercase().contains(subcommand)
}

/// Run `vimanam surface <spec>` and parse its Contract v2 JSON envelope.
///
/// The output must have `schema_version == 2` and `contract.format ==
/// "openapi"`. Standard output is capped at [`MAX_SURFACE_STDOUT_BYTES`];
/// stderr excerpts are bounded and sanitized.
pub fn surface(options: &VimanamOptions, spec: &Path) -> Result<ContractSurface, VimanamError> {
    let args = [OsStr::new("surface"), spec.as_os_str()];
    let output = run_command(
        &options.binary,
        &args,
        options.timeout,
        MAX_SURFACE_STDOUT_BYTES,
    )
    .map_err(|failure| exec_failure_to_vimanam("surface", failure))?;
    if !output.status.success() {
        return Err(VimanamError::ExitStatus {
            operation: "surface".to_owned(),
            code: output.status.code(),
            stderr_excerpt: stderr_excerpt(&output.stderr),
        });
    }
    if output.stdout_truncated {
        return Err(VimanamError::Json {
            message: format!("stdout exceeded {MAX_SURFACE_STDOUT_BYTES} bytes"),
        });
    }
    let parsed: ContractSurface =
        serde_json::from_slice(&output.stdout).map_err(|err| VimanamError::Json {
            message: err.to_string(),
        })?;
    if parsed.schema_version != 2 {
        return Err(VimanamError::Json {
            message: format!(
                "unsupported schema_version {} (expected 2)",
                parsed.schema_version
            ),
        });
    }
    if parsed.contract.format != "openapi" {
        return Err(VimanamError::Json {
            message: format!(
                "unsupported contract format {:?} (expected \"openapi\")",
                parsed.contract.format
            ),
        });
    }
    Ok(parsed)
}

/// Run `vimanam diff <old> <new> --format json` and return the raw JSON bytes.
///
/// The arguments are fixed: two spec paths and the JSON output format. No
/// user-controlled extra arguments are appended. `--fail-on-breaking` is
/// deliberately not passed, so a breaking change is still a successful
/// (exit 0) run whose JSON the caller classifies. Stdout is capped at
/// [`MAX_DIFF_STDOUT_BYTES`]; stderr excerpts are bounded and sanitized.
pub fn diff_json(
    options: &VimanamOptions,
    old_spec: &Path,
    new_spec: &Path,
) -> Result<Vec<u8>, VimanamError> {
    let args = [
        OsStr::new("diff"),
        old_spec.as_os_str(),
        new_spec.as_os_str(),
        OsStr::new("--format"),
        OsStr::new("json"),
    ];
    let output = run_command(
        &options.binary,
        &args,
        options.timeout,
        MAX_DIFF_STDOUT_BYTES,
    )
    .map_err(|failure| exec_failure_to_vimanam("diff", failure))?;
    if !output.status.success() {
        return Err(VimanamError::ExitStatus {
            operation: "diff".to_owned(),
            code: output.status.code(),
            stderr_excerpt: stderr_excerpt(&output.stderr),
        });
    }
    if output.stdout_truncated {
        return Err(VimanamError::OutputTooLarge {
            operation: "diff".to_owned(),
            limit: MAX_DIFF_STDOUT_BYTES,
        });
    }
    Ok(output.stdout)
}

fn exec_failure_to_vimanam(operation: &str, failure: ExecFailure) -> VimanamError {
    match failure {
        ExecFailure::NotFound => VimanamError::Missing,
        ExecFailure::Timeout => VimanamError::Timeout {
            operation: operation.to_owned(),
        },
        ExecFailure::Spawn(err) | ExecFailure::Wait(err) => VimanamError::Spawn {
            operation: operation.to_owned(),
            message: err.to_string(),
        },
    }
}

/// Derive sorted, deduplicated actionable hygiene findings from a Contract v2
/// surface.
///
/// # Rules
///
/// - `missing-operation-description`: an `operation` entity whose attributes
///   have neither a non-blank `summary` nor a non-blank `description`.
///   Summary-only (or description-only) operations satisfy this check.
/// - `unresolved-ref`: a `result` or `argument` entity with an
///   `attributes.$ref` or `attributes.schema.$ref` naming
///   `#/components/schemas/<X>` where no `type` entity is named `<X>`, or
///   whose `references[]` contains an id absent from the surface entity ids.
/// - `missing-response-schema`: a `result` entity with a 2xx status other than
///   `204` whose attributes are null/empty or contain none of `$ref`, `type`,
///   `schema`, or `properties`.
/// - `unused-component-schema`: a `type` entity whose id never appears in
///   another entity's `references[]` (self-references do not count).
///
/// `element_kind` follows the app's kept-element vocabulary: `operation` for
/// operations, `statusCode` for response pointers, and `requestField` for
/// request-body/argument and schema-declaration pointers (the submission
/// pipeline records schema declarations as `requestField`). Findings are
/// sorted by `(kind, task_id, pointer, element_kind, detail)` and deduplicated
/// by `(kind, task_id, pointer)`.
#[must_use]
pub fn derive_hygiene_findings(surface: &ContractSurface) -> Vec<HygieneFinding> {
    let entities = &surface.contract.entities;
    let entity_ids: BTreeSet<&str> = entities.iter().map(|entity| entity.id.as_str()).collect();
    let by_id: BTreeMap<&str, &SurfaceEntity> = entities
        .iter()
        .map(|entity| (entity.id.as_str(), entity))
        .collect();
    let type_names: BTreeSet<&str> = entities
        .iter()
        .filter(|entity| entity.kind == "type")
        .map(|entity| entity.name.as_str())
        .collect();
    let mut referenced_by_other: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for entity in entities {
        for reference in &entity.references {
            referenced_by_other
                .entry(reference.as_str())
                .or_default()
                .insert(entity.id.as_str());
        }
    }

    let mut findings = Vec::new();
    for entity in entities {
        match entity.kind.as_str() {
            "operation" => {
                let (Some(method), Some(path)) =
                    (native_str(entity, "method"), native_str(entity, "path"))
                else {
                    continue;
                };
                let has_summary = attribute_nonblank(entity, "summary");
                let has_description = attribute_nonblank(entity, "description");
                if !has_summary && !has_description {
                    let target_key = format!("{method} {path}");
                    findings.push(make_finding(
                        FINDING_MISSING_OPERATION_DESCRIPTION,
                        format!("route:{target_key}"),
                        route_pointer(method, path),
                        ElementKind::Operation.as_str(),
                        format!("operation {method} {path} has neither summary nor description"),
                        "non-empty summary or description",
                        "missing",
                    ));
                }
            }
            "type" => {
                let referenced = referenced_by_other
                    .get(entity.id.as_str())
                    .is_some_and(|ids| ids.iter().any(|id| *id != entity.id.as_str()));
                if !referenced {
                    let target_key = entity.name.clone();
                    findings.push(make_finding(
                        FINDING_UNUSED_COMPONENT_SCHEMA,
                        format!("schema:{target_key}"),
                        schema_pointer(&entity.name),
                        ElementKind::RequestField.as_str(),
                        format!("component schema {} is never referenced", entity.name),
                        "referenced component schema",
                        "unreferenced",
                    ));
                }
            }
            "result" | "argument" => {
                let Some((method, path)) = owning_operation(&by_id, entity) else {
                    continue;
                };
                let is_result = entity.kind == "result";
                let status = if is_result {
                    native_str(entity, "status").or(Some(entity.name.as_str()))
                } else {
                    None
                };
                let base = route_pointer(method, path);
                let pointer = if is_result {
                    let Some(status) = status else {
                        continue;
                    };
                    append_token(&append_token(&base, "responses"), status)
                } else {
                    append_token(&base, "requestBody")
                };
                let target_key = format!("{method} {path}");
                let task_id = format!("route:{target_key}");

                let mut unresolved_reasons = Vec::new();
                let mut missing_refs = BTreeSet::new();
                for reference in candidate_refs(entity) {
                    if let Some(schema_name) = component_schema_name(reference)
                        && !type_names.contains(schema_name.as_str())
                    {
                        missing_refs.insert(schema_name);
                    }
                }
                for name in &missing_refs {
                    unresolved_reasons.push(format!(
                        "$ref #/components/schemas/{name} has no type entity"
                    ));
                }
                let mut unknown_references = BTreeSet::new();
                for reference in &entity.references {
                    if !entity_ids.contains(reference.as_str()) {
                        unknown_references.insert(reference.as_str());
                    }
                }
                for id in &unknown_references {
                    unresolved_reasons.push(format!("references unknown entity id {id}"));
                }
                if !unresolved_reasons.is_empty() {
                    let role = if is_result { "result" } else { "argument" };
                    let element_kind = if is_result {
                        ElementKind::StatusCode.as_str()
                    } else {
                        ElementKind::RequestField.as_str()
                    };
                    let observed = unresolved_reasons.join("; ");
                    findings.push(make_finding(
                        FINDING_UNRESOLVED_REF,
                        task_id.clone(),
                        pointer.clone(),
                        element_kind,
                        format!("{role} {method} {path}: {observed}"),
                        "resolved reference",
                        observed,
                    ));
                }

                if is_result {
                    let Some(status) = status else {
                        continue;
                    };
                    if is_actionable_2xx_status(status) && !has_response_schema(&entity.attributes)
                    {
                        let observed = format!("{status} response has no schema attributes");
                        findings.push(make_finding(
                            FINDING_MISSING_RESPONSE_SCHEMA,
                            task_id,
                            pointer,
                            ElementKind::StatusCode.as_str(),
                            format!("result {method} {path} {observed}"),
                            "response schema attributes ($ref, type, schema, or properties)",
                            observed,
                        ));
                    }
                }
            }
            _ => {}
        }
    }

    findings.sort_by(|left, right| {
        left.kind
            .cmp(&right.kind)
            .then_with(|| left.task_id.cmp(&right.task_id))
            .then_with(|| left.pointer.cmp(&right.pointer))
            .then_with(|| left.element_kind.cmp(&right.element_kind))
            .then_with(|| left.detail.cmp(&right.detail))
    });
    let mut seen = BTreeSet::new();
    findings.retain(|finding| seen.insert(finding.dedup_key.clone()));
    findings
}

fn make_finding(
    kind: &str,
    task_id: String,
    pointer: String,
    element_kind: &str,
    detail: String,
    expected: &str,
    observed: impl Into<String>,
) -> HygieneFinding {
    let target_key = task_id
        .split_once(':')
        .map_or_else(|| task_id.clone(), |(_, target)| target.to_owned());
    let dedup_key = format!("{kind}|{task_id}|{pointer}");
    HygieneFinding {
        kind: kind.to_owned(),
        task_id,
        target_key,
        pointer,
        element_kind: element_kind.to_owned(),
        detail,
        dedup_key,
        expected: Some(expected.to_owned()),
        observed: Some(observed.into()),
    }
}

fn native_str<'a>(entity: &'a SurfaceEntity, key: &str) -> Option<&'a str> {
    entity.native.get(key).and_then(Value::as_str)
}

fn attribute_nonblank(entity: &SurfaceEntity, key: &str) -> bool {
    entity
        .attributes
        .get(key)
        .and_then(Value::as_str)
        .is_some_and(|value| !value.trim().is_empty())
}

fn candidate_refs(entity: &SurfaceEntity) -> Vec<&str> {
    let mut refs = Vec::new();
    if let Some(reference) = entity.attributes.get("$ref").and_then(Value::as_str) {
        refs.push(reference);
    }
    if let Some(reference) = entity
        .attributes
        .get("schema")
        .and_then(|schema| schema.get("$ref"))
        .and_then(Value::as_str)
    {
        refs.push(reference);
    }
    refs
}

fn component_schema_name(reference: &str) -> Option<String> {
    let rest = reference.strip_prefix("#/components/schemas/")?;
    let raw_token = rest.split('/').next()?;
    if raw_token.is_empty() {
        return None;
    }
    let mut decoded = String::with_capacity(raw_token.len());
    let mut chars = raw_token.chars();
    while let Some(ch) = chars.next() {
        if ch == '~' {
            match chars.next() {
                Some('0') => decoded.push('~'),
                Some('1') => decoded.push('/'),
                _ => return None,
            }
        } else {
            decoded.push(ch);
        }
    }
    Some(decoded)
}

fn owning_operation<'a>(
    by_id: &BTreeMap<&'a str, &'a SurfaceEntity>,
    entity: &'a SurfaceEntity,
) -> Option<(&'a str, &'a str)> {
    if let Some(parent_id) = entity.parent.as_deref()
        && let Some(parent) = by_id.get(parent_id)
        && parent.kind == "operation"
        && let (Some(method), Some(path)) =
            (native_str(parent, "method"), native_str(parent, "path"))
    {
        return Some((method, path));
    }
    match (native_str(entity, "method"), native_str(entity, "path")) {
        (Some(method), Some(path)) => Some((method, path)),
        _ => None,
    }
}

fn is_actionable_2xx_status(status: &str) -> bool {
    if status == "204" || status.len() != 3 || !status.starts_with('2') {
        return false;
    }
    status[1..]
        .chars()
        .all(|ch| ch.is_ascii_digit() || ch.eq_ignore_ascii_case(&'x'))
}

fn has_response_schema(attributes: &Value) -> bool {
    let Some(object) = attributes.as_object() else {
        return false;
    };
    ["$ref", "type", "schema", "properties"]
        .iter()
        .any(|key| object.contains_key(*key))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct SemVer {
    major: u64,
    minor: u64,
    patch: u64,
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

fn parse_version(output: &str) -> Option<SemVer> {
    for token in output.split_whitespace() {
        let trimmed = token.trim_matches(|ch: char| ch == ',' || ch == ';' || ch == ')');
        let trimmed = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed);
        let core = trimmed.split(['-', '+']).next().unwrap_or(trimmed);
        let mut parts = core.split('.');
        let (Some(major), Some(minor), Some(patch), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if let (Ok(major), Ok(minor), Ok(patch)) = (
            major.parse::<u64>(),
            minor.parse::<u64>(),
            patch.parse::<u64>(),
        ) {
            return Some(SemVer {
                major,
                minor,
                patch,
            });
        }
    }
    None
}

struct ProcessOutput {
    status: std::process::ExitStatus,
    stdout: Vec<u8>,
    stdout_truncated: bool,
    stderr: Vec<u8>,
}

enum ExecFailure {
    NotFound,
    Spawn(std::io::Error),
    Timeout,
    Wait(std::io::Error),
}

fn run_command(
    binary: &Path,
    args: &[&OsStr],
    timeout: Duration,
    stdout_limit: usize,
) -> Result<ProcessOutput, ExecFailure> {
    let mut command = Command::new(binary);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    // ETXTBSY (os error 26 on Unix) can occur transiently when another
    // thread in the same process forks between a script write and close.
    // Retrying briefly keeps process execution robust under parallel tests.
    let mut attempts = 0u32;
    let mut child = loop {
        match command.spawn() {
            Ok(child) => break child,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(ExecFailure::NotFound);
            }
            Err(err) if err.raw_os_error() == Some(26) && attempts < 5 => {
                attempts += 1;
                thread::sleep(Duration::from_millis(10));
            }
            Err(err) => return Err(ExecFailure::Spawn(err)),
        }
    };
    let pid = child.id();
    let stdout = child
        .stdout
        .take()
        .expect("piped stdout is available on spawned child");
    let stderr = child
        .stderr
        .take()
        .expect("piped stderr is available on spawned child");
    let stdout_reader = spawn_reader(stdout, stdout_limit);
    let stderr_reader = spawn_reader(stderr, MAX_STDERR_BYTES);
    let deadline = Instant::now()
        .checked_add(timeout)
        .unwrap_or_else(|| Instant::now() + Duration::from_secs(86_400));
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    kill_child_tree(&mut child);
                    // Drop (detach) reader handles rather than joining: the
                    // overall deadline has elapsed.
                    drop(stdout_reader);
                    drop(stderr_reader);
                    return Err(ExecFailure::Timeout);
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(err) => {
                kill_child_tree(&mut child);
                drop(stdout_reader);
                drop(stderr_reader);
                return Err(ExecFailure::Wait(err));
            }
        }
    };
    let stdout_result = stdout_reader.join_until(deadline);
    let stderr_result = stderr_reader.join_until(deadline);
    let (Some((stdout, stdout_truncated)), Some((stderr, _))) = (stdout_result, stderr_result)
    else {
        // The direct child exited, but descendants may still hold its stdout
        // or stderr pipes open past the overall deadline. Kill any remaining
        // process-group members and detach readers instead of hanging.
        kill_process_group(pid);
        return Err(ExecFailure::Timeout);
    };
    Ok(ProcessOutput {
        status,
        stdout,
        stdout_truncated,
        stderr,
    })
}

fn kill_child_tree(child: &mut Child) {
    kill_process_group(child.id());
    let _ = child.kill();
    let _ = child.wait();
}

fn kill_process_group(pid: u32) {
    #[cfg(unix)]
    {
        let Ok(pgid) = libc::pid_t::try_from(pid) else {
            return;
        };
        // SAFETY: `kill` is a thread-safe libc syscall wrapper with scalar
        // arguments; a negative pid targets the child's dedicated process
        // group (`process_group(0)`).
        let _ = unsafe { libc::kill(-pgid, libc::SIGKILL) };
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
    }
}

struct Reader {
    receiver: mpsc::Receiver<(Vec<u8>, bool)>,
    join: thread::JoinHandle<()>,
}

impl Reader {
    /// Wait for the reader thread until `deadline`, then detach it if it has
    /// not finished (dropping both the receiver and join handle).
    fn join_until(self, deadline: Instant) -> Option<(Vec<u8>, bool)> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match self.receiver.recv_timeout(remaining) {
            Ok(result) => {
                let _ = self.join.join();
                Some(result)
            }
            Err(_) => None,
        }
    }
}

fn spawn_reader<R: Read + Send + 'static>(mut reader: R, limit: usize) -> Reader {
    let (sender, receiver) = mpsc::channel();
    let join = thread::spawn(move || {
        let mut collected = Vec::new();
        let mut truncated = false;
        let mut buffer = [0u8; 8192];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => {
                    if collected.len() < limit {
                        let take = (limit - collected.len()).min(read);
                        collected.extend_from_slice(&buffer[..take]);
                        if take < read {
                            truncated = true;
                        }
                    } else {
                        truncated = true;
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        let _ = sender.send((collected, truncated));
    });
    Reader { receiver, join }
}

fn status_label(status: &std::process::ExitStatus) -> String {
    status
        .code()
        .map_or_else(|| "signal".to_owned(), |code| code.to_string())
}

fn stderr_excerpt(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut out = String::new();
    let mut count = 0usize;
    for ch in text.chars() {
        if count >= MAX_STDERR_EXCERPT_CHARS {
            break;
        }
        if ch.is_control() || ch.is_whitespace() {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
                count += 1;
            }
        } else {
            out.push(ch);
            count += 1;
        }
    }
    out.trim().to_owned()
}

fn truncate_text(text: &str, limit: usize) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        if out.chars().count() >= limit {
            break;
        }
        if ch.is_control() || ch.is_whitespace() {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
        } else {
            out.push(ch);
        }
    }
    out.trim().to_owned()
}

#[cfg(test)]
mod tests;
