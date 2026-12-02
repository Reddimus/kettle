//! Compact storage for cold scrollback lines (Kettle's compact scrollback
//! design, `docs/design/scrollback-compaction.md` sections 5.2, 5.3 and
//! 5.10): the format 2 codec ([`codec`]), a line's shape from its layout
//! records ([`shape`]), the lazy rewrap of a line over column changes
//! ([`rewrap`]), and the grid's own reflow loop for the lines that rule
//! cannot take ([`reference`]).
//!
//! Nothing here is wired into the grid yet; the tests check it against the
//! grid's reflow.

pub mod codec;
#[cfg(any(test, feature = "fuzzing"))]
pub mod fuzzing;
pub mod reference;
pub mod rewrap;
pub mod shape;
#[cfg(test)]
mod tests;
