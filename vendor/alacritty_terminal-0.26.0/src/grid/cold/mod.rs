//! Compact storage for cold scrollback lines (Kettle's compact scrollback
//! design, `docs/design/scrollback-compaction.md` sections 5.2, 5.3 and
//! 5.10): the format 2 codec ([`codec`]), a line's shape from its layout
//! records ([`shape`]), the lazy rewrap of a line over column changes
//! ([`rewrap`]), and the grid's own reflow loop for the lines that rule
//! cannot take ([`mod@reference`]).
//!
//! [`store`] keeps a grid's cold rows in blocks of that format: the grid's
//! `Storage` moves rows that leave its hot ring into it, and reads them
//! back through it.

#[cfg(test)]
pub(crate) mod alloc_count;
pub mod codec;
#[cfg(any(test, feature = "fuzzing"))]
pub mod fuzzing;
pub mod reference;
pub mod rewrap;
pub mod shape;
pub mod store;
#[cfg(test)]
mod tests;
