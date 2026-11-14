// SPDX-License-Identifier: GPL-3.0-only
//! The pure Clasp parsers, compiled straight from the product sources for
//! libFuzzer. See docs/SECURITY-REVIEW.md for how the targets are run.
#![allow(dead_code)]

#[path = "../../crates/clasp/src/appearance.rs"]
pub mod appearance;
#[path = "../../crates/clasp/src/export.rs"]
pub mod export;
#[path = "../../crates/clasp/src/greet_ipc.rs"]
pub mod greet_ipc;
#[path = "../../crates/clasp/src/pam.rs"]
pub mod pam;
#[path = "../../crates/clasp/src/secret.rs"]
pub mod secret;
#[path = "../../crates/clasp/src/sessions.rs"]
pub mod sessions;
