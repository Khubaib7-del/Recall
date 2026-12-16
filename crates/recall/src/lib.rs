//! Recall engine library.
//!
//! The engine is headless and offline by default: deterministic fixtures,
//! independent grading, a provider-neutral Savant boundary, a bounded edit
//! loop, long-context comparison and durable operation recovery. Interactive
//! and cross-platform surfaces build on these modules.

pub mod agent;
pub mod arms;
pub mod async_transport;
pub mod atlas;
pub mod auth;
pub mod chat;
pub mod checkpoint;
pub mod civil;
pub mod comparison;
pub mod demo;
pub mod fixture;
pub mod grader;
pub mod harness;
pub mod journal;
pub mod longcontext;
pub mod platform;
pub mod privacy;
pub mod process_runtime;
pub mod project;
pub mod provider;
pub mod run;
pub mod session_store;
pub mod sha256;
pub mod snapshot;
pub mod source_graph;
pub mod tools;
pub mod transport;
pub mod tui;
pub mod verification;
pub mod workspace;
