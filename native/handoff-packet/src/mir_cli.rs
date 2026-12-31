//! Library-only CLI ports; no dispatch or live caller.
#![forbid(unsafe_code)]
pub(crate) mod argparse;
pub mod check_docs;
pub mod context;
pub mod context_sync;
pub mod memory;
pub mod migrate;
pub mod policy;
pub mod problem;
pub mod relations;
pub mod settings;

pub mod r#loop;

pub mod changes;

pub mod adoption_native;
#[forbid(unsafe_code)]
pub mod bootstrap;
#[forbid(unsafe_code)]
pub mod bootstrap_adoption;
pub mod capability;
pub mod capability_manager;
pub mod capability_rows;
pub mod project_hooks;

#[cfg(test)]
mod artifact_redirect_tests;
mod embedding_http;
mod embedding_key;
