//! Frames shared by the Criterion bench (`frame.rs`) and the performance gate
//! (`gate.rs`): an offscreen CPU renderer, Linux's default backend, drawing
//! one pane that fills a 1600x1000 window, from snapshots captured the way
//! the UI captures them.

// Each bench binary compiles this module and uses only part of it.
#![allow(dead_code)]

use std::sync::Arc;

use alacritty_terminal::term::{Config as TermConfig, Term, test::TermSize};
use alacritty_terminal::vte::ansi::Processor;
use kettle_config::Config;
use kettle_core::EventProxy;
use kettle_render::{Overlay, PaneBroadcast, PaneSnapshot, PaneView, Renderer, TabBar};
use kettle_test_support::perf_corpus;

pub const WIDTH: u32 = 1600;
pub const HEIGHT: u32 = 1000;

/// A terminal with an event proxy nobody reads, as `PaneSnapshot::capture`
/// takes the UI's terminal type.
pub fn term(cols: usize, rows: usize) -> Term<EventProxy> {
    let (tx, rx) = crossbeam_channel::unbounded();
    // Replies queue unread for the life of the bench.
    std::mem::forget(rx);
    let config = TermConfig {
        scrolling_history: 10_000,
        grapheme_clustering: true,
        ..TermConfig::default()
    };
    Term::new(
        config,
        &TermSize::new(cols, rows),
        EventProxy::new(tx, Arc::new(|| {})),
    )
}

/// An offscreen CPU renderer and the pane geometry it draws.
pub struct Frames {
    pub renderer: Renderer,
    pub cfg: Config,
    pub overlay: Overlay,
    pub tabbar: TabBar,
    pub cols: usize,
    pub rows: usize,
}

impl Frames {
    pub fn new() -> Self {
        let cfg = Config::default();
        let renderer =
            Renderer::new_cpu_offscreen(WIDTH, HEIGHT, 1.0, &cfg, None).expect("CPU renderer");
        let cols = ((WIDTH as f32 - 2.0 * cfg.padding_x) / renderer.cell_w).floor() as usize;
        let rows = ((HEIGHT as f32 - 2.0 * cfg.padding_y) / renderer.cell_h).floor() as usize;
        let overlay = Overlay {
            window_focused: true,
            cursor_visible: true,
            ..Overlay::default()
        };
        Self {
            renderer,
            cfg,
            overlay,
            tabbar: TabBar::hidden(),
            cols,
            rows,
        }
    }

    /// Draw one frame of `snap` filling the window. An offscreen frame is
    /// drawn and kept, never presented, so its outcome says nothing more.
    pub fn draw(&mut self, snap: &PaneSnapshot) {
        let whole = (0.0, 0.0, WIDTH as f32, HEIGHT as f32);
        let pane = PaneView {
            id: 1,
            rect: whole,
            terminal: whole,
            titlebar: None,
            snap,
            inline_cards: None,
            tr: self.overlay.tr,
            focused: true,
            images: &[],
            title: "",
            title_prefix: "",
            title_path: None,
            size_cols: self.cols as u16,
            size_rows: self.rows as u16,
            bell: false,
            bell_flash: 0.0,
            group_name: None,
            broadcast: PaneBroadcast::Off,
        };
        let _ = self
            .renderer
            .render_frame(&[pane], &self.tabbar, &self.cfg, &self.overlay)
            .expect("offscreen frame");
    }

    /// Snapshots of a full-screen program redrawing every row, one per
    /// repaint, each row's text and colours differing from the last.
    pub fn redraw_snapshots(&self, count: usize) -> Vec<PaneSnapshot> {
        let mut term = term(self.cols, self.rows);
        let mut parser: Processor = Processor::new();
        (0..count)
            .map(|frame| {
                parser.advance(
                    &mut term,
                    &perf_corpus::redraw_frame(self.cols, self.rows, frame),
                );
                capture(&term)
            })
            .collect()
    }

    /// Snapshots of a log scrolling one line per frame, `count + 1` of them,
    /// starting from a full screen.
    pub fn scroll_snapshots(&self, count: usize) -> Vec<PaneSnapshot> {
        let mut term = term(self.cols, self.rows);
        let mut parser: Processor = Processor::new();
        for n in 0..self.rows {
            parser.advance(&mut term, perf_corpus::log_line(n).as_bytes());
        }
        let mut snaps = vec![capture(&term)];
        for n in self.rows..self.rows + count {
            parser.advance(&mut term, perf_corpus::log_line(n).as_bytes());
            snaps.push(capture(&term));
        }
        snaps
    }
}

pub fn capture(term: &Term<EventProxy>) -> PaneSnapshot {
    let mut snap = PaneSnapshot::default();
    snap.capture(term);
    snap
}

/// A terminal showing one repaint of the redraw corpus.
pub fn redrawn_term(cols: usize, rows: usize) -> Term<EventProxy> {
    let mut term = term(cols, rows);
    let mut parser: Processor = Processor::new();
    parser.advance(&mut term, &perf_corpus::redraw_frame(cols, rows, 0));
    term
}

/// Indices `0, 1, .., len - 1, len - 2, .., 0, 1, ..`: walking scroll
/// snapshots back and forth, so every step scrolls by exactly one line.
pub struct PingPong {
    len: usize,
    at: usize,
    forward: bool,
}

impl PingPong {
    pub fn new(len: usize) -> Self {
        assert!(len >= 2, "a walk needs two positions");
        Self {
            len,
            at: 0,
            forward: false,
        }
    }

    pub fn next(&mut self) -> usize {
        if self.at == 0 || self.at == self.len - 1 {
            self.forward = !self.forward;
        }
        if self.forward {
            self.at += 1;
        } else {
            self.at -= 1;
        }
        self.at
    }
}
