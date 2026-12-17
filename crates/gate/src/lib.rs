//! Text and keyboard safety rules checked against the Freefall verdict fixtures.

pub mod deny;
pub mod keys;
#[rustfmt::skip]
pub mod pypatterns;
pub mod rules;

/// Python's character tables and the pattern translator (shared crate).
pub use freedom_dive_pycompat::{pattern, pyclass};

pub use deny::{deny_text, normalize_for_deny, windows_deny_text};
pub use rules::{Action, Command, Platform, Rules, Verdict};
