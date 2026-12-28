//! The bundled demo fixture, embedded in the crate at compile time.
//!
//! The fixture is a tiny axum users API (`GET /users`, `POST /users`,
//! `GET /users/{id}`) with two serde wire types. `nasca demo` writes it into a
//! temporary workspace and runs the real discover/claim/submit/assemble
//! machinery over it.
//!
//! The crate manifest ships as `Cargo.toml.fixture` (like the accuracy and
//! bad-draft fixtures) so cargo never mistakes it for a second package and
//! prunes the tree from the published crate; [`materialize`] writes it as
//! `Cargo.toml` in the demo workspace.

use std::fs;
use std::io;
use std::path::Path;

/// Every fixture file as `(workspace-relative path, contents)`.
///
/// Embedded with `include_str!`, so a fixture file missing from the packaged
/// crate is a compile error, not a runtime surprise.
pub const FIXTURE_FILES: &[(&str, &str)] = &[
    (
        "Cargo.toml",
        include_str!("fixture/repo/Cargo.toml.fixture"),
    ),
    ("src/main.rs", include_str!("fixture/repo/src/main.rs")),
    ("src/models.rs", include_str!("fixture/repo/src/models.rs")),
];

/// Write every fixture file under `dest`, creating parent directories.
pub fn materialize(dest: &Path) -> io::Result<()> {
    for (relative, contents) in FIXTURE_FILES {
        let path = dest.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, contents)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
