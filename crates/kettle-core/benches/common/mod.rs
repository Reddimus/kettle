//! Workloads shared by the Criterion benches and the performance gate
//! (`gate.rs`), so the gate counts exactly what the benches time.

// Each bench binary compiles this module and uses only part of it.
#![allow(dead_code)]

use std::collections::{HashMap, HashSet};

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::term::{Config as TermConfig, Term, test::TermSize};
use alacritty_terminal::vte::ansi::Processor;
use kettle_core::images::{RelEntry, cascade_removed_relatives};
use kettle_core::{ImageData, PlacementParams};
use kettle_vt::kitty::PlacementKey;
use kettle_vt::{ChunkRef, Extractor};

/// The benchmark pane of `docs/PERFORMANCE.md`: a 1600x1000 window at the
/// Linux default font.
pub const COLS: usize = 187;
pub const ROWS: usize = 51;

/// The PTY reader's read size.
pub const PTY_READ: usize = 64 * 1024;

/// A terminal configured as a Kettle pane is by default: 10,000 lines of
/// scrollback, grapheme clustering (mode 2027) on.
pub fn term(cols: usize, rows: usize) -> Term<VoidListener> {
    let config = TermConfig {
        scrolling_history: 10_000,
        grapheme_clustering: true,
        kitty_keyboard: true,
        ..TermConfig::default()
    };
    Term::new(config, &TermSize::new(cols, rows), VoidListener)
}

/// The PTY reader's text path: the extractor's borrowing pass, then the VT
/// parser applying every forwarded byte to the terminal grid.
pub struct Stream {
    pub extractor: Extractor,
    pub processor: Processor,
    pub term: Term<VoidListener>,
}

impl Stream {
    pub fn new(cols: usize, rows: usize) -> Self {
        Self {
            extractor: Extractor::new(),
            processor: Processor::new(),
            term: term(cols, rows),
        }
    }

    /// Feed `payload` in PTY-read-sized pieces.
    pub fn feed(&mut self, payload: &[u8]) {
        let Self {
            extractor,
            processor,
            term,
        } = self;
        for read in payload.chunks(PTY_READ) {
            extractor.feed_with_slices(read, |_, chunk| {
                if let ChunkRef::Pass(bytes) | ChunkRef::Terminal(bytes) = chunk {
                    processor.advance(term, bytes);
                }
            });
        }
    }
}

fn key(image_id: u32, placement_id: u32) -> PlacementKey {
    PlacementKey {
        image_id,
        placement_id,
    }
}

/// The core registry's deepest relative-placement chain: every placement of
/// image 1 hangs from the one before it, down to placement 1.
pub fn maximum_depth_core_registry() -> HashMap<(u32, u32), RelEntry> {
    let image = ImageData::new(1, 1, vec![1, 2, 3, 4]).expect("benchmark pixel");
    let cap = kettle_vt::GraphicsLimits::default().placements as u32;
    (2..=cap + 1)
        .map(|placement| {
            (
                (1, placement),
                RelEntry {
                    img: image.clone(),
                    parent_img: 1,
                    parent_placement: placement - 1,
                    h: 0,
                    v: 0,
                    z: 0,
                    params: PlacementParams::default(),
                },
            )
        })
        .collect()
}

/// Remove placement 1 and everything that hangs from it.
pub fn cascade_from_root(relatives: &mut HashMap<(u32, u32), RelEntry>) -> usize {
    let mut removed_keys = HashSet::from([key(1, 1)]);
    let mut removed_ids = HashSet::from([1]);
    cascade_removed_relatives(relatives, &mut removed_keys, &mut removed_ids);
    assert!(relatives.is_empty());
    relatives.len()
}

/// The diagram-copy inputs: `bytes` of a unit that opens a diagram block
/// on every line, the scan's worst case.
pub const DIAGRAM_UNITS: [(&str, &str); 2] = [
    ("front_matter", "---\ngraph\n"),
    ("directives", "%%{\n}%%\n"),
];

pub fn diagram_text(unit: &str, bytes: usize) -> String {
    unit.repeat(bytes / unit.len())
}
