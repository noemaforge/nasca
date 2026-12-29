//! Deterministic Markdown rendering and bundle writing for CLI port briefs.

use std::collections::BTreeMap;
use std::path::Path;

use crate::core::cli_contract::{CliOutputChannel, CliValueType};
use crate::core::fragment::Citation;
use crate::io::bundle_dir::write_new_dir;

use super::generate::{CliExcerptStatus, CliPortBrief};
use super::manifest::{
    CLI_INDEX_FILENAME, CLI_MANIFEST_FILENAME, CLI_PROBE_TEMPLATE_FILENAME, CliBriefError,
    CliBriefManifest,
};

/// In-memory CLI port brief bundle ready to inspect or write atomically.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliBriefBundle {
    /// Manifest scoping `CliPortGate`.
    pub manifest: CliBriefManifest,
    /// Per-command briefs in deterministic `command_paths` order.
    pub briefs: Vec<CliPortBrief>,
    /// Index `README.md`.
    pub index_markdown: String,
    /// Combined `probe-plan-template.toml`.
    pub probe_plan_template: String,
}

impl CliBriefBundle {
    /// Map of relative bundle path to deterministic UTF-8 contents.
    #[must_use]
    pub fn files(&self) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for (brief, entry) in self.briefs.iter().zip(&self.manifest.briefs) {
            let mut json =
                serde_json::to_string_pretty(brief).expect("CliPortBrief always serializes");
            json.push('\n');
            out.insert(entry.json_path.clone(), json);
            out.insert(entry.markdown_path.clone(), brief.render_markdown());
        }
        out.insert(CLI_INDEX_FILENAME.to_owned(), self.index_markdown.clone());
        out.insert(
            CLI_PROBE_TEMPLATE_FILENAME.to_owned(),
            self.probe_plan_template.clone(),
        );
        let mut manifest_json = serde_json::to_string_pretty(&self.manifest)
            .expect("CliBriefManifest always serializes");
        manifest_json.push('\n');
        out.insert(CLI_MANIFEST_FILENAME.to_owned(), manifest_json);
        out
    }

    /// Atomically write the bundle into a new or empty directory.
    ///
    /// # Errors
    ///
    /// Returns [`CliBriefError::Output`] if the target directory is unsafe or
    /// non-empty, or if staging/renaming fails.
    pub fn write_to(&self, out: &Path) -> Result<(), CliBriefError> {
        write_new_dir(out, &self.files())?;
        Ok(())
    }
}

impl CliPortBrief {
    /// Render this command brief as deterministic Markdown.
    #[must_use]
    pub fn render_markdown(&self) -> String {
        let title = if self.command_path.is_empty() {
            format!("{} (root)", self.contract_name)
        } else {
            format!("{} {}", self.contract_name, self.command_path.join(" "))
        };
        let mut out = String::new();
        out.push_str(&format!("# `{title}`\n\n"));
        out.push_str(&format!("- **Brief version:** `{}`\n", self.brief_version));
        out.push_str(&format!("- **Contract:** `{}`\n", self.contract_name));
        out.push_str(&format!("- **Slug:** `{}`\n", self.slug));
        if !self.aliases.is_empty() {
            out.push_str(&format!(
                "- **Aliases:** {}\n",
                self.aliases
                    .iter()
                    .map(|a| format!("`{a}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if let Some(help) = &self.help {
            out.push_str(&format!("\n{help}\n"));
        }

        out.push_str("\n## Flags\n\n");
        if self.flags.is_empty() {
            out.push_str("None.\n");
        } else {
            out.push_str(
                "| Flag | Type | Default | Required | Repeatable | Env | Config | Conflicts | Citation |\n",
            );
            out.push_str("| --- | --- | --- | --- | --- | --- | --- | --- | --- |\n");
            for flag in &self.flags {
                let mut names = Vec::new();
                if let Some(short) = &flag.short {
                    names.push(format!("`-{short}`"));
                }
                if let Some(long) = &flag.long {
                    names.push(format!("`--{long}`"));
                }
                for alias in &flag.aliases {
                    names.push(format!("`{alias}`"));
                }
                let default = flag
                    .default
                    .as_ref()
                    .map_or_else(|| "-".to_owned(), |v| format!("`{v}`"));
                let env = flag
                    .env_var
                    .as_deref()
                    .map_or_else(|| "-".to_owned(), |e| format!("`{e}`"));
                let cfg = flag
                    .config_key
                    .as_ref()
                    .map_or_else(|| "-".to_owned(), |k| format!("`{}`", k.join(".")));
                let conflicts = if flag.conflicts.is_empty() {
                    "-".to_owned()
                } else {
                    flag.conflicts
                        .iter()
                        .map(|c| format!("`{c}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                out.push_str(&format!(
                    "| {} | `{}` | {} | {} | {} | {} | {} | {} | {} |\n",
                    names.join(", "),
                    format_value_type(&flag.value_type),
                    default,
                    bool_label(flag.required),
                    bool_label(flag.repeatable),
                    env,
                    cfg,
                    conflicts,
                    format_citation(flag.citation.as_ref()),
                ));
            }
            let described: Vec<_> = self.flags.iter().filter(|f| f.help.is_some()).collect();
            if !described.is_empty() {
                out.push('\n');
                for flag in described {
                    if let Some(help) = &flag.help {
                        out.push_str(&format!("- `{}`: {help}\n", flag.canonical_id()));
                    }
                }
            }
        }

        out.push_str("\n## Positionals\n\n");
        if self.positionals.is_empty() {
            out.push_str("None.\n");
        } else {
            out.push_str("| Index | Name | Type | Required | Variadic | Default | Citation |\n");
            out.push_str("| --- | --- | --- | --- | --- | --- | --- |\n");
            for pos in &self.positionals {
                let default = pos
                    .default
                    .as_ref()
                    .map_or_else(|| "-".to_owned(), |v| format!("`{v}`"));
                out.push_str(&format!(
                    "| {} | `{}` | `{}` | {} | {} | {} | {} |\n",
                    pos.index,
                    pos.name,
                    format_value_type(&pos.value_type),
                    bool_label(pos.required),
                    bool_label(pos.variadic),
                    default,
                    format_citation(pos.citation.as_ref()),
                ));
            }
        }

        out.push_str("\n## Environment Bindings\n\n");
        if self.env_bindings.is_empty() {
            out.push_str("None.\n");
        } else {
            out.push_str("| Env Var | Flag | Type | Config Key | Default | Precedence |\n");
            out.push_str("| --- | --- | --- | --- | --- | --- |\n");
            for binding in &self.env_bindings {
                let cfg = binding
                    .config_key
                    .as_ref()
                    .map_or_else(|| "-".to_owned(), |k| format!("`{}`", k.join(".")));
                out.push_str(&format!(
                    "| `{}` | `{}` | `{}` | {} | {} | `{}` |\n",
                    binding.env_var,
                    binding.flag_id,
                    format_value_type(&binding.value_type),
                    cfg,
                    bool_label(binding.has_default),
                    binding.precedence.join(" > "),
                ));
            }
        }

        out.push_str("\n## Config Keys\n\n");
        if self.config_keys.is_empty() {
            out.push_str("None.\n");
        } else {
            out.push_str("| Key | Type | Required | Default | Citation |\n");
            out.push_str("| --- | --- | --- | --- | --- |\n");
            for key in &self.config_keys {
                let default = key
                    .default
                    .as_ref()
                    .map_or_else(|| "-".to_owned(), |v| format!("`{v}`"));
                out.push_str(&format!(
                    "| `{}` | `{}` | {} | {} | {} |\n",
                    key.key_path.join("."),
                    format_value_type(&key.value_type),
                    bool_label(key.required),
                    default,
                    format_citation(key.citation.as_ref()),
                ));
            }
        }

        out.push_str("\n## Exit Codes\n\n");
        if self.exit_codes.is_empty() {
            out.push_str("None.\n");
        } else {
            out.push_str("| Code | Category | Meaning | Citation |\n");
            out.push_str("| --- | --- | --- | --- |\n");
            for ec in &self.exit_codes {
                let category = ec
                    .category
                    .as_deref()
                    .map_or_else(|| "-".to_owned(), |c| format!("`{c}`"));
                let meaning = ec.meaning.as_deref().unwrap_or("-");
                out.push_str(&format!(
                    "| {} | {} | {} | {} |\n",
                    ec.code,
                    category,
                    meaning,
                    format_citation(ec.citation.as_ref()),
                ));
            }
        }

        out.push_str("\n## Outputs\n\n");
        if self.outputs.is_empty() {
            out.push_str("None.\n");
        } else {
            out.push_str("| Channel | Schema ID | Description | Citation |\n");
            out.push_str("| --- | --- | --- | --- |\n");
            for item in &self.outputs {
                let schema_id = item
                    .schema_id
                    .as_deref()
                    .map_or_else(|| "-".to_owned(), |s| format!("`{s}`"));
                let desc = item.description.as_deref().unwrap_or("-");
                out.push_str(&format!(
                    "| `{}` | {} | {} | {} |\n",
                    output_channel_str(item.channel),
                    schema_id,
                    desc,
                    format_citation(item.citation.as_ref()),
                ));
            }
        }

        out.push_str("\n## Acceptance Checklist\n\n");
        out.push_str(
            "Derived directly from the canonical `CliCommandFingerprint` (prose-free, permutation-invariant).\n\n",
        );
        let checklist_json = serde_json::to_string_pretty(&self.acceptance_checklist)
            .expect("CliCommandFingerprint always serializes");
        out.push_str("```json\n");
        out.push_str(&checklist_json);
        out.push_str("\n```\n");

        out.push_str("\n## Source Excerpts\n\n");
        if self.source_excerpts.is_empty() {
            out.push_str("None.\n");
        } else {
            for excerpt in &self.source_excerpts {
                let range = if excerpt.start_line == excerpt.end_line {
                    format!("{}:{}", excerpt.file, excerpt.start_line)
                } else {
                    format!(
                        "{}:{}-{}",
                        excerpt.file, excerpt.start_line, excerpt.end_line
                    )
                };
                out.push_str(&format!("### `{}` (`{range}`)\n\n", excerpt.element));
                match excerpt.status {
                    CliExcerptStatus::Loaded => {
                        out.push_str("```text\n");
                        if let Some(lines) = &excerpt.lines {
                            for line in lines {
                                out.push_str(line);
                                out.push('\n');
                            }
                        }
                        out.push_str("```\n\n");
                    }
                    CliExcerptStatus::Unavailable => {
                        let reason = excerpt.reason.as_deref().unwrap_or("unavailable");
                        out.push_str(&format!("_Unavailable: {reason}_\n\n"));
                    }
                }
            }
        }

        out.push_str("## Probe Plan Template\n\n");
        out.push_str("```toml\n");
        out.push_str(&self.probe_plan_template);
        if !self.probe_plan_template.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("```\n");
        out
    }
}

/// Render the deterministic bundle index `README.md`.
#[must_use]
pub fn render_index_markdown(manifest: &CliBriefManifest, briefs: &[CliPortBrief]) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "# CLI Port Briefs: `{}`\n\n",
        manifest.contract_name
    ));
    out.push_str(&format!(
        "- **Brief version:** `{}`\n",
        manifest.brief_version
    ));
    out.push_str(&format!(
        "- **Fingerprint SHA-256:** `{}`\n",
        manifest.fingerprint_sha256
    ));
    out.push_str(&format!(
        "- **Commands:** {}\n",
        manifest.command_paths.len()
    ));
    out.push_str(&format!(
        "- **Probe plan template:** [`{}`]({})\n\n",
        manifest.probe_plan_template, manifest.probe_plan_template
    ));
    out.push_str("| Command | Flags | Positionals | Env | Exit Codes | Markdown | JSON |\n");
    out.push_str("| --- | --- | --- | --- | --- | --- | --- |\n");
    for (brief, entry) in briefs.iter().zip(&manifest.briefs) {
        let label = if brief.command_path.is_empty() {
            "(root)".to_owned()
        } else {
            brief.command_path.join(" ")
        };
        out.push_str(&format!(
            "| `{label}` | {} | {} | {} | {} | [md]({}) | [json]({}) |\n",
            brief.flags.len(),
            brief.positionals.len(),
            brief.env_bindings.len(),
            brief.exit_codes.len(),
            entry.markdown_path,
            entry.json_path,
        ));
    }
    out
}

fn format_value_type(value_type: &CliValueType) -> String {
    match value_type {
        CliValueType::Bool => "bool".to_owned(),
        CliValueType::String => "string".to_owned(),
        CliValueType::Int => "int".to_owned(),
        CliValueType::Float => "float".to_owned(),
        CliValueType::Path => "path".to_owned(),
        CliValueType::Enum(values) => format!("enum({})", values.join("|")),
    }
}

const fn output_channel_str(channel: CliOutputChannel) -> &'static str {
    match channel {
        CliOutputChannel::Stdout => "stdout",
        CliOutputChannel::Stderr => "stderr",
        CliOutputChannel::JsonStdout => "json_stdout",
    }
}

const fn bool_label(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

fn format_citation(citation: Option<&Citation>) -> String {
    let Some(c) = citation else {
        return "-".to_owned();
    };
    if c.start_line == c.end_line {
        format!("`{}:{}`", c.file, c.start_line)
    } else {
        format!("`{}:{}-{}`", c.file, c.start_line, c.end_line)
    }
}
