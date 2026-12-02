//! The crate's integration tests, compiled into one test binary; each module
//! is one file of this directory. One file alone:
//! `cargo test -p agix-tools --test integration path_style::`.

#[cfg(feature = "coding")]
mod decision_matrix;
#[cfg(feature = "coding")]
mod edits_after_writes;
#[cfg(feature = "coding")]
mod execution_providers;
#[cfg(feature = "coding")]
mod nested_repos;
#[cfg(feature = "coding")]
mod outside_the_project;
#[cfg(feature = "coding")]
mod path_style;
#[cfg(feature = "coding")]
mod permission_rules;
mod permit_all;
#[cfg(feature = "coding")]
mod search_at_scale;
#[cfg(all(feature = "coding", feature = "web", feature = "structured-output"))]
mod spec_snapshot;
#[cfg(feature = "structured-output")]
mod structured_output;
#[cfg(feature = "coding")]
mod write_path_policy;
