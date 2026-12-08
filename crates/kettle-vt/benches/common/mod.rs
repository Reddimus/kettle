//! Workloads shared by the Criterion benches (`extract.rs`, `parse.rs`) and
//! the performance gate (`gate.rs`), so the gate counts exactly what the
//! benches time.

// Each bench binary compiles this module and uses only part of it.
#![allow(dead_code)]

use kettle_vt::{ChunkRef, Extractor, kitty::KittyState};

/// The PTY reader's read size: inputs are fed in chunks this large, so
/// chunk-boundary state handling is part of every measured path.
pub const PTY_READ: usize = 64 * 1024;

/// Feed `payload` through a fresh extractor with the owning `feed` API, as
/// the published extractor numbers have always measured it.
pub fn extract(payload: &[u8]) -> usize {
    let mut extractor = Extractor::new();
    payload
        .chunks(PTY_READ)
        .map(|chunk| extractor.feed(chunk).len())
        .sum()
}

/// A `vte::Perform` that only counts what the parser dispatches, so a parse
/// measures the state machine with nothing behind it.
#[derive(Default)]
pub struct Tally {
    pub printed: usize,
    pub executed: usize,
    pub sequences: usize,
}

impl vte::Perform for Tally {
    fn print(&mut self, _: char) {
        self.printed += 1;
    }

    fn print_ascii(&mut self, text: &str) {
        self.printed += text.len();
    }

    fn execute(&mut self, _: u8) {
        self.executed += 1;
    }

    fn csi_dispatch(&mut self, _: &vte::Params, _: &[u8], _: bool, _: char) {
        self.sequences += 1;
    }

    fn esc_dispatch(&mut self, _: &[u8], _: bool, _: u8) {
        self.sequences += 1;
    }

    fn osc_dispatch(&mut self, _: &[&[u8]], _: bool) {
        self.sequences += 1;
    }
}

/// Extract `payload` with the PTY reader's borrowing API and parse the bytes
/// meant for the terminal, as the reader does before the grid sees them.
pub fn extract_and_parse(
    extractor: &mut Extractor,
    parser: &mut vte::Parser,
    tally: &mut Tally,
    payload: &[u8],
) {
    for read in payload.chunks(PTY_READ) {
        extractor.feed_with_slices(read, |_, chunk| {
            if let ChunkRef::Pass(bytes) | ChunkRef::Terminal(bytes) = chunk {
                parser.advance(tally, bytes);
            }
        });
    }
}

/// A Kitty decoder state holding the deepest relative-placement chain the
/// placement cap allows, all hanging from placement 1 of image 1.
pub fn maximum_depth_relative_chain() -> KittyState {
    let mut state = KittyState::default();
    state.feed("a=t,i=1,f=32,s=1,v=1;AAAA/w==");
    let cap = kettle_vt::GraphicsLimits::default().placements as u32;
    for placement in 1..=cap {
        state.feed(&format!(
            "a=p,i=1,p={placement},P=1,Q={}",
            placement.saturating_sub(1)
        ));
    }
    state
}

/// Deleting the chain's root, which cascades through every relative.
pub const DELETE_ROOT: &str = "a=d,d=i,i=1,p=1";
