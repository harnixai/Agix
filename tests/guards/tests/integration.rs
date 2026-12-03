//! The architecture guards, compiled into one test binary that reads the
//! workspace once; each module is one family of guards. One family alone:
//! `cargo test -p guards --test integration process_state::`.

mod api_surface;
mod architecture_doc;
mod base;
mod blackbox_discipline;
mod decorators;
mod delegation;
mod deps;
mod embed_surface;
mod engine_dirs;
mod facade;
mod frontmatter;
mod layering;
mod model_calls;
mod module_order;
mod permissions;
mod process_state;
mod session_state;
mod size;
mod sources;
mod spawn;
mod support_selftest;
mod tool_pipeline;
mod transcript_writers;
mod units;
mod unused_deps;
mod wiring;
