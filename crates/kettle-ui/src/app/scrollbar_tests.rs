//! The scrollbar the pointer grabs and AccessKit announces is the one the
//! renderer paints: the same thumb, the same full-height channel, and a hit
//! strip that still runs to the pane's edge.

use super::accessibility::scrollback_bar_accessibility_node;
use super::{pane_scrollbar, production_source, scrollbar_drag_target, scrollbar_hit_contains};
use crate::mux::Mux;
use crate::window_state::WindowState;
use kettle_config::{Config, ScrollbarMode};

const PANE: u64 = 7;
/// The 6.0 comparison's window: 51 rows and 10,000 lines of history over a
/// 920 px terminal.
const ROWS: usize = 51;
const HISTORY: usize = 10_000;
const SCROLLED_BACK: usize = 360;

fn terminal(scale: f32) -> (f32, f32, f32, f32) {
    (40.0 * scale, 30.0 * scale, 800.0 * scale, 920.0 * scale)
}

/// Rest, hovered and scrolled back: the pane's scrollbar is the renderer's
/// for the same pointer state, its 40 logical px thumb is where a press
/// takes hold without moving the view, and a press beside it moves the
/// view. The hit strip covers the drawn bar and reaches the pane's edge.
#[test]
fn pointer_grabs_the_thumb_the_painter_draws() {
    let cfg = Config::default();
    let mut ws = WindowState::new(1, Mux::new());
    for scale in [1.0, 2.0] {
        let terminal = terminal(scale);
        let (x, y, w, h) = terminal;
        for (hover, off) in [(None, 0), (Some(PANE), 0), (None, SCROLLED_BACK)] {
            ws.scrollbar_hover = hover;
            let context = format!("scale {scale} hover {hover:?} offset {off}");
            let bar = pane_scrollbar(&cfg, &ws, PANE, terminal, scale, (ROWS, HISTORY, off));
            let painted = kettle_render::pane_scrollbar_geometry(
                terminal,
                scale,
                &cfg,
                ROWS,
                HISTORY,
                off,
                hover == Some(PANE),
            );
            assert_eq!(bar, painted, "{context}");
            let (_, top, _, height) = bar.thumb_rect.expect("a thumb");
            assert_eq!(height, 40.0 * scale, "{context}");
            for py in [top, top + height / 2.0, top + height] {
                let (grab, target) =
                    scrollbar_drag_target(&bar, terminal, py, HISTORY, None).expect("a thumb");
                assert_eq!(target, off, "{context}: a press at {py} on the thumb");
                assert!((grab - (py - top)).abs() < 1e-3, "{context}");
            }
            let (_, beside) =
                scrollbar_drag_target(&bar, terminal, top - 4.0 * scale, HISTORY, None).unwrap();
            assert!(
                beside > off,
                "{context}: a press above the thumb scrolls back"
            );
            let (tx, _, tw, _) = bar.track_rect;
            for px in [tx, tx + tw, x + w] {
                assert!(
                    scrollbar_hit_contains(bar.hit_rect, px, y + h / 2.0),
                    "{context}: {px} is on the strip"
                );
            }
        }
    }
}

/// Hovering a pane that is not focused widens only that pane's bar; a drag
/// widens the focused pane's.
#[test]
fn pointer_state_widens_the_bar_the_renderer_widens() {
    let cfg = Config::default();
    let mut ws = WindowState::new(1, Mux::new());
    let lines = (ROWS, HISTORY, 0);
    let width = |ws: &WindowState, pane| pane_scrollbar(&cfg, ws, pane, terminal(1.0), 1.0, lines);
    assert_eq!(width(&ws, PANE).track_rect.2, 6.0);
    ws.scrollbar_hover = Some(PANE);
    assert_eq!(width(&ws, PANE).track_rect.2, 10.0);
    assert_eq!(width(&ws, PANE + 1).track_rect.2, 6.0);
    ws.scrollbar_hover = None;
    // No pane is focused in an empty mux, so a drag widens none.
    ws.scrollbar_drag_offset = Some(4.0);
    assert_eq!(width(&ws, PANE).track_rect.2, 6.0);
}

/// The ScrollBar node covers the painted channel, full height and as wide as
/// the bar, at rest, hovered and scrolled back, at 1x and 2x; with no
/// history it still marks where the bar would be.
#[test]
fn accessibility_scrollbar_bounds_match_paint() {
    let tr = kettle_i18n::Translator::default();
    for mode in [ScrollbarMode::Auto, ScrollbarMode::Always] {
        let cfg = Config {
            scrollbar: mode,
            ..Config::default()
        };
        let mut ws = WindowState::new(1, Mux::new());
        for scale in [1.0, 2.0] {
            let terminal = terminal(scale);
            for (hover, hist, off) in [
                (None, HISTORY, 0),
                (Some(PANE), HISTORY, 0),
                (None, HISTORY, SCROLLED_BACK),
                (None, 0, 0),
            ] {
                ws.scrollbar_hover = hover;
                let bar = pane_scrollbar(&cfg, &ws, PANE, terminal, scale, (ROWS, hist, off));
                let node = scrollback_bar_accessibility_node(hist, off, ROWS, bar.track_rect, &tr);
                let bounds = node.bounds().expect("bounds");
                let (x, y, w, h) = bar.track_rect;
                let context = format!("{mode:?} scale {scale} hover {hover:?} offset {off}");
                assert_eq!(
                    (bounds.x0, bounds.y0, bounds.x1, bounds.y1),
                    (
                        f64::from(x),
                        f64::from(y),
                        f64::from(x + w),
                        f64::from(y + h)
                    ),
                    "{context}"
                );
                assert_eq!(h, terminal.3, "{context}: full height");
                let wide =
                    hist > 0 && (hover.is_some() || off > 0 || mode == ScrollbarMode::Always);
                assert_eq!(w, if wide { 10.0 } else { 6.0 } * scale, "{context}");
            }
        }
    }
}

/// The pointer, AccessKit and `kettle ctl ui_geometry` take the bar and its
/// command ticks from that one geometry.
#[test]
fn the_pointer_and_accessibility_read_the_painted_bar() {
    let source: String = production_source().split_whitespace().collect();
    for needle in [
        "letbar=pane_scrollbar(cfg,ws,pane,terminal,scale,(rows,hist,off));",
        "scrollbar_drag_target(&bar,terminal,py,hist,grab_offset)?;",
        "scrollback_bar_accessibility_node(history,offset,screen,bar.track_rect,&self.ui_text,)",
        "letbar=super::pointer::pane_scrollbar(&self.cfg,target,*id,partition.terminal,scale,lines,);",
    ] {
        assert!(source.contains(needle), "missing: {needle}");
    }
    assert_eq!(
        source
            .matches("letcolumn=(bar.track_rect.0,bar.track_rect.2);")
            .count(),
        2,
        "AccessKit and ui_geometry lay ticks across the bar"
    );
    assert!(!source.contains("scrollbar_width*scale).max(1.0)"));
}

/// The pointer shows the arrow, not the I-beam, over a scrollbar a press
/// would grab, and keeps it while the bar is dragged. The hover strip is the
/// one the press and the brighten use (`scrollbar_pane_at`), and a program
/// that takes the press, or a pane with no history, leaves the I-beam. A link
/// whose click opens it, which the press reaches first, keeps the hand.
#[test]
fn the_scrollbar_shows_the_arrow_where_a_press_grabs_it() {
    let source: String = production_source().split_whitespace().collect();
    for needle in [
        "ifws.scrollbar_drag_offset.is_some(){returntrue;}letarea=self.area(ws);letSome(pane)=self.scrollbar_pane_at(ws,area,ws.cursor.xasf32,ws.cursor.yasf32)else{returnfalse;};",
        "scrollbar_grabs_press(term.grid().history_size(),track,ws.mods.shift_key(),p.read_only,)",
        "history>0&&(track==input::MouseTracking::Off||shift||read_only)",
        "ifwant_pointer{CursorIcon::Pointer}elseifself.scrollbar_takes_pointer(ws){//Ascrollbarisacontrol,nottext:thearrow,as//overthechrome.CursorIcon::Default}else{CursorIcon::Text}",
    ] {
        assert!(source.contains(needle), "missing: {needle}");
    }
}

/// A drag holds the arrow wherever the pointer takes it, so releasing it over
/// text must give the pointer its I-beam back at once, and narrow the bar it
/// held wide, rather than leave both for the next event in an idle window.
/// The native release works the cursor out again as the drag ends, and both
/// releases end the drag through the helper that asks for the frame.
#[test]
fn releasing_a_scrollbar_drag_restores_the_cursor_at_once() {
    let source: String = production_source().split_whitespace().collect();
    for needle in [
        "ifend_scrollbar_drag(ws){self.update_scrollbar_hover(ws);self.sync_cursor_icon(ws);}",
        "ifbcode==0{end_scrollbar_drag(ws);ws.tab_drag_active=false;",
        "fnend_scrollbar_drag(ws:&mutWindowState)->bool{ifws.scrollbar_drag_offset.take().is_none(){returnfalse;}ws.scrollbar_hover=None;ifletSome(window)=&ws.window{window.request_redraw();}true}",
    ] {
        assert!(source.contains(needle), "missing: {needle}");
    }
}

/// A program reporting motion (DEC 1003) takes the motion and returns before
/// the rest of the hover work, so the scrollbar hover is updated first: moving
/// from one pane's bar into a split whose program reports motion, or off a bar
/// reached with Shift held, no longer leaves that bar lit and wide. A drag
/// keeps the hover it started with.
#[test]
fn a_program_taking_motion_leaves_no_scrollbar_lit() {
    let source: String = production_source().split_whitespace().collect();
    let moved = source
        .split("WindowEvent::CursorMoved{position,..}=>{")
        .nth(1)
        .and_then(|rest| rest.split("WindowEvent::MouseInput{").next())
        .expect("CursorMoved arm");
    let hover = moved
        .find("self.update_scrollbar_hover(ws);")
        .expect("the scrollbar hover is updated on motion");
    let report = moved
        .find("self.send_mouse(ws,input::MOUSE_NO_BUTTON,true,true)")
        .expect("motion is reported");
    assert!(
        hover < report,
        "the hover is updated before a program takes the motion"
    );
    assert_eq!(
        moved.matches("scrollbar_pane_at(").count(),
        0,
        "one hover update"
    );
    assert!(source.contains(
        "fnupdate_scrollbar_hover(&self,ws:&mutWindowState){ifws.scrollbar_drag_offset.is_some(){return;}letarea=self.area(ws);lethover=scrollbar_hover_pointer(ws).and_then(|(px,py)|self.scrollbar_pane_at(ws,area,px,py));ifhover!=ws.scrollbar_hover{ws.scrollbar_hover=hover;"
    ));
}

/// A drag freezes the bar's hover, so it stays wide while held. Released off
/// the bar, over text and without moving again, it must narrow: ending the
/// drag lets the frozen hover go, and the native release works the hover out
/// again from where the pointer is, which keeps it only on the bar.
#[test]
fn a_drag_released_off_the_bar_leaves_it_narrow() {
    let mut ws = WindowState::new(1, Mux::new());
    ws.scrollbar_hover = Some(PANE);
    ws.scrollbar_drag_offset = Some(4.0);
    assert!(super::end_scrollbar_drag(&mut ws));
    assert_eq!(
        ws.scrollbar_hover, None,
        "the frozen hover went with the drag"
    );
    let cfg = Config {
        scrollbar: ScrollbarMode::Auto,
        ..Config::default()
    };
    let lines = (ROWS, HISTORY, 0);
    let released = pane_scrollbar(&cfg, &ws, PANE, terminal(1.0), 1.0, lines);
    ws.scrollbar_hover = Some(PANE);
    let hovered = pane_scrollbar(&cfg, &ws, PANE, terminal(1.0), 1.0, lines);
    assert!(
        released.track_rect.2 < hovered.track_rect.2,
        "released off the bar it is drawn at its resting width"
    );
}

/// A drag captured past the window's edge can end with a release before any
/// move: `CursorLeft` has cleared the hover and the physical pointer, while
/// the last position seen inside, still in `ws.cursor`, may be on the bar.
/// The hover the release works out again reads the physical pointer, so it
/// finds nothing and the bar stays narrow with the pointer outside.
#[test]
fn a_release_after_the_pointer_left_lights_no_bar() {
    let source: String = production_source().split_whitespace().collect();
    let update = source
        .split("fnupdate_scrollbar_hover(&self,ws:&mutWindowState){")
        .nth(1)
        .and_then(|rest| rest.split("ifhover!=ws.scrollbar_hover{").next())
        .expect("update_scrollbar_hover");
    assert!(
        update.contains("lethover=scrollbar_hover_pointer(ws).and_then(|(px,py)|self.scrollbar_pane_at(ws,area,px,py));"),
        "the hover reads the physical pointer: {update}"
    );
    assert!(
        !update.contains("ws.cursor"),
        "not the cursor a release keeps"
    );
    assert!(source.contains(
        "fnscrollbar_hover_pointer(ws:&WindowState)->Option<(f32,f32)>{ws.native_pointer.map(|p|(p.xasf32,p.yasf32))}"
    ));
}

#[test]
fn pane_scrollbar_shares_active_auto_ease_width() {
    let cfg = Config {
        scrollbar: ScrollbarMode::Auto,
        ..Config::default()
    };
    let mut ws = WindowState::new(1, Mux::new());
    ws.scrollbar_hover = Some(PANE);
    ws.scrollbar_ease.insert(
        PANE,
        crate::window_state::ScrollbarEase {
            from: 0.0,
            to: 1.0,
            started: std::time::Instant::now() - std::time::Duration::from_millis(40),
        },
    );
    let eased = pane_scrollbar(&cfg, &ws, PANE, terminal(1.0), 1.0, (ROWS, HISTORY, 0));
    assert!(
        eased.track_rect.2 > 6.0 && eased.track_rect.2 < 10.0,
        "eased Auto bar width should interpolate between rest (6px) and active (10px), got {}",
        eased.track_rect.2
    );
}

/// A hover publishes the scrollbar node as its `auto` ease begins, at the
/// rest width. Once the ease has run, with the hover held and nothing else
/// changed, the node reports the active width, so the ease's end must change
/// the accessibility key: scheduling drops the finished ease and redraws, and
/// the key hashes whether each pane is easing.
#[test]
fn scrollbar_node_reports_the_settled_width_after_its_ease() {
    let cfg = Config {
        scrollbar: ScrollbarMode::Auto,
        ..Config::default()
    };
    let tr = kettle_i18n::Translator::default();
    let mut ws = WindowState::new(1, Mux::new());
    let width = |ws: &WindowState| {
        let bar = pane_scrollbar(&cfg, ws, PANE, terminal(1.0), 1.0, (ROWS, HISTORY, 0));
        let node = scrollback_bar_accessibility_node(HISTORY, 0, ROWS, bar.track_rect, &tr);
        let bounds = node.bounds().expect("scrollbar bounds");
        (bounds.x1 - bounds.x0) as f32
    };
    let rest = width(&ws);
    ws.scrollbar_hover = Some(PANE);
    let active = width(&ws);
    assert!(active > rest, "hover widens the bar: {rest} -> {active}");
    let now = std::time::Instant::now();
    ws.scrollbar_ease.insert(
        PANE,
        crate::window_state::ScrollbarEase {
            from: 0.0,
            to: 1.0,
            started: now,
        },
    );
    let start = width(&ws);
    assert!(
        start < (rest + active) / 2.0,
        "a fresh ease reports near the rest width, got {start}"
    );
    ws.scrollbar_ease.get_mut(&PANE).unwrap().started =
        now - crate::window_state::SCROLLBAR_EASE_DURATION - std::time::Duration::from_millis(1);
    assert_eq!(width(&ws), active, "past the ease, the active width");

    let src = production_source();
    let key = src
        .split_once("fn accessibility_key(&self, ws: &WindowState, overlay: &Overlay) -> u64")
        .expect("accessibility_key")
        .1
        .split("fn publish_accessibility_if_due")
        .next()
        .unwrap();
    let panes: String = key
        .split_once("for (pane_id, partition) in layout {")
        .expect("per-pane key")
        .1
        .split_whitespace()
        .collect();
    assert!(panes.contains("ws.scrollbar_ease.contains_key(&pane_id).hash(&muthasher);"));
    let wait: String = src
        .split_once("fn about_to_wait_inner(")
        .expect("about_to_wait_inner")
        .1
        .split_whitespace()
        .collect();
    assert!(wait.contains(
        "ws.scrollbar_ease.retain(|_,ease|{now.saturating_duration_since(ease.started)<crate::window_state::SCROLLBAR_EASE_DURATION});"
    ));
    assert!(wait.contains("||scrollbar_ease_finished);"));
    assert!(wait.contains("||micro_anim_finished"));
}

/// One real `/bin/cat` pane, focused, with history to scroll. The pane kills
/// its program when dropped.
struct HistoryPane {
    ws: WindowState,
    pane: u64,
}

impl HistoryPane {
    fn new() -> Self {
        let (mux, panes) = super::tests::title_test_tab_mux(1);
        let fixture = Self {
            ws: WindowState::new(1, mux),
            pane: panes[0],
        };
        let mut term = fixture.ws.mux.panes[&fixture.pane]
            .term
            .term
            .lock()
            .unwrap();
        let mut parser: alacritty_terminal::vte::ansi::Processor = Default::default();
        parser.advance(&mut *term, "history\r\n".repeat(2_000).as_bytes());
        drop(term);
        fixture
    }

    /// Rows, history and display offset.
    fn lines(&self) -> (usize, usize, usize) {
        use kettle_core::Dimensions;
        let term = self.ws.mux.panes[&self.pane].term.term.lock().unwrap();
        let grid = term.grid();
        (
            grid.screen_lines(),
            grid.history_size(),
            grid.display_offset(),
        )
    }
}

impl Drop for HistoryPane {
    fn drop(&mut self) {
        self.ws.mux.kill_children();
    }
}

/// The 6.0 macOS render check left the thumb drag "not verified": one
/// synthetic drag left the thumb wide and the view where it was. Pressing,
/// moving and releasing on a real pane's thumb, as the native arms do, does
/// scroll it. That drag pressed 3 pt inside the window's right edge, where
/// AppKit's resize border takes the press (a titled window's frame view, not
/// Kettle's content view, hit-tests the outer 3 pt), so Kettle saw the move
/// to the thumb and nothing after it: its last pointer position stayed on the
/// bar and kept it lit. `kettle ctl send_mouse` does not grab the bar at all
/// (ctl presses keep to terminal input and selection), but its release ends a
/// drag the pointer started.
#[test]
fn a_thumb_press_drag_and_release_scroll_the_pane_as_the_native_arms_do() {
    use super::{end_scrollbar_drag, scroll_focused_pane_by_scrollbar};
    let cfg = Config::default();
    assert_eq!(cfg.scrollbar, ScrollbarMode::Auto);
    let mut fixture = HistoryPane::new();
    let (rows, hist, off) = fixture.lines();
    assert!(
        hist > 1_000 && off == 0,
        "history to scroll: {hist}, at {off}"
    );
    let scale = 1.0;
    let terminal = (0.0, 32.0, 640.0, rows as f32 * 16.0);
    let pane = fixture.pane;
    let bar =
        |ws: &WindowState, off| pane_scrollbar(&cfg, ws, pane, terminal, scale, (rows, hist, off));
    let rest = bar(&fixture.ws, 0);
    let (tx, ty, tw, th) = rest.thumb_rect.expect("a thumb at the bottom");
    let (px, py) = (tx + tw / 2.0, ty + th / 2.0);

    // Press, as `scrollbar_jump` does: on the strip, the thumb takes hold
    // without moving the view, and the press arm keeps the hold.
    let grab = scroll_focused_pane_by_scrollbar(
        &cfg,
        &mut fixture.ws,
        terminal,
        scale,
        (px, py),
        true,
        None,
    )
    .expect("a press on the thumb grabs it");
    assert!((grab - th / 2.0).abs() < 1e-3);
    assert_eq!(fixture.lines().2, 0, "a press on the thumb keeps the view");
    fixture.ws.scrollbar_drag_offset = Some(grab);
    assert!(
        bar(&fixture.ws, 0).track_rect.2 > rest.track_rect.2,
        "held, the bar is wide"
    );

    // Move, as the CursorMoved arm does: the hold, not the strip, decides,
    // so the pointer may wander off the bar.
    let mut offsets = Vec::new();
    for dy in [-40.0, -120.0, -200.0] {
        let at = (tx - 300.0, py + dy);
        assert_eq!(
            scroll_focused_pane_by_scrollbar(
                &cfg,
                &mut fixture.ws,
                terminal,
                scale,
                at,
                false,
                Some(grab)
            ),
            Some(grab)
        );
        let off = fixture.lines().2;
        let (_, top, _, _) = bar(&fixture.ws, off).thumb_rect.unwrap();
        assert!(
            (top + grab - at.1).abs() <= 1.0,
            "the thumb follows the pointer where it took hold: {dy} -> top {top}"
        );
        offsets.push(off);
    }
    assert!(
        offsets[0] > 0 && offsets.windows(2).all(|w| w[0] < w[1]),
        "{offsets:?}"
    );
    for (y, expected) in [(0.0, hist), (py, 0)] {
        scroll_focused_pane_by_scrollbar(
            &cfg,
            &mut fixture.ws,
            terminal,
            scale,
            (px, y),
            false,
            Some(grab),
        );
        assert_eq!(fixture.lines().2, expected, "dragged to {y}");
    }

    // Release, as both release arms do: the hold ends once and the bar
    // narrows, so a later move scrolls nothing.
    assert!(end_scrollbar_drag(&mut fixture.ws));
    assert_eq!(fixture.ws.scrollbar_drag_offset, None);
    assert_eq!(bar(&fixture.ws, 0).track_rect.2, rest.track_rect.2);
    assert!(!end_scrollbar_drag(&mut fixture.ws));

    // Off the strip a press grabs nothing and scrolls nothing.
    assert_eq!(
        scroll_focused_pane_by_scrollbar(
            &cfg,
            &mut fixture.ws,
            terminal,
            scale,
            (tx - 40.0, ty),
            true,
            None
        ),
        None
    );
    assert_eq!(fixture.lines().2, 0);

    // The arms run exactly those steps: the press grabs after terminal
    // input declines it and keeps the hold, the move drags with the hold
    // and returns, both releases end the drag, and ctl presses and moves
    // never grab the bar.
    let source: String = production_source().split_whitespace().collect();
    assert!(source.contains(
        "letterminal=self.focused_terminal(ws,area)?;letscale=ws.window.as_ref().map(|window|window.scale_factor()asf32).unwrap_or(1.0);scroll_focused_pane_by_scrollbar(&self.cfg,ws,terminal,scale,(px,py),require_zone,grab_offset,)"
    ));
    assert!(source.contains("self.scrollbar_at(ws,area,px,py,true,None)"));
    let press = source
        .split("WindowEvent::MouseInput{state:ElementState::Pressed,")
        .nth(1)
        .and_then(|rest| {
            rest.split("WindowEvent::MouseInput{state:ElementState::Released,")
                .next()
        })
        .expect("native press arm");
    let report = press
        .find("ifself.send_mouse(ws,bcode,true,false){return;}")
        .expect("terminal input first");
    let grab_at = press
        .find("ifbcode==0&&letSome(grab)=self.scrollbar_jump(ws,area,px,py){ws.scrollbar_drag_offset=Some(grab);")
        .expect("the press grabs the bar");
    assert!(report < grab_at);
    let moved = source
        .split("WindowEvent::CursorMoved{position,..}=>{")
        .nth(1)
        .and_then(|rest| rest.split("WindowEvent::MouseInput{").next())
        .expect("CursorMoved arm");
    assert!(moved.contains(
        "ifletSome(grab)=ws.scrollbar_drag_offset{letarea=self.area(ws);let(px,py)=(ws.cursor.xasf32,ws.cursor.yasf32);self.scrollbar_at(ws,area,px,py,false,Some(grab));"
    ));
    let between = |from: &str, to: &str| {
        source
            .split(from)
            .nth(1)
            .and_then(|rest| rest.split(to).next())
            .unwrap_or_else(|| panic!("{from}"))
            .to_string()
    };
    for (from, to) in [
        ("fnctl_mouse_move(", "fnctl_mouse_press("),
        ("fnctl_mouse_press(", "fnctl_mouse_release("),
    ] {
        let body = between(from, to);
        assert!(
            !body.contains("scrollbar_jump(") && !body.contains("scrollbar_at("),
            "{from}"
        );
    }
    let ctl_release = between("fnctl_mouse_release(", "fnctl_mouse_wheel(");
    assert!(ctl_release.contains("ifbcode==0{end_scrollbar_drag(ws);"));
}
