//! Recall engine library.
//!
//! Phase 1 is deliberately headless and offline: a deterministic fixture, an
//! independent grader and a demo report. Later phases add the Savant adapter
//! and the working edit loop on top of these modules.

pub mod civil;
pub mod demo;
pub mod fixture;
pub mod grader;
pub mod provider;
pub mod sha256;
pub mod transport;
