#[test]
fn input_rejections_have_distinct_rpc_semantics() {
    use kettle_ctl::protocol::error_codes as ec;

    assert_eq!(ctl_input_error(PaneInputResult::Queued), None);
    assert_eq!(
        ctl_input_error(PaneInputResult::ReadOnly).map(|error| error.0),
        Some(ec::READ_ONLY)
    );
    assert_eq!(
        ctl_input_error(PaneInputResult::Backpressured).map(|error| error.0),
        Some(ec::BUSY)
    );
    assert_eq!(
        ctl_input_error(PaneInputResult::Oversize).map(|error| error.0),
        Some(ec::BAD_PARAMS)
    );
    assert_eq!(
        ctl_input_error(PaneInputResult::Failed).map(|error| error.0),
        Some(ec::INTERNAL)
    );
}

#[test]
fn input_rejection_notifications_keep_their_rate_limit() {
    use super::should_notify_input_rejection;
    use std::time::{Duration, Instant};

    let result = PaneInputResult::Backpressured;
    let now = Instant::now();
    let last = Some((result, now));
    assert!(should_notify_input_rejection(None, result, now));
    assert!(!should_notify_input_rejection(
        last,
        result,
        now + Duration::from_millis(2_999)
    ));
    assert!(should_notify_input_rejection(
        last,
        result,
        now + Duration::from_secs(3)
    ));

    let report = production_fn(include_str!("notifications.rs"), "report_input_result");
    let limit = report.find("if should_notify_input_rejection(").unwrap();
    let notice = report.find("self.notify_input_refused(").unwrap();
    assert!(limit < notice);
    assert!(report[notice..].contains("self.last_input_rejection_notice = Some((result, now));"));
}

#[test]
fn desktop_notifications_never_call_the_os_backend_on_the_ui_thread() {
    let src = production_source();
    let body = src
        .split("pub(crate) fn fire_notify(")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .expect("fire_notify body");
    assert!(body.contains("crate::queue_desktop_notification("));
    assert!(
        !src.contains("notify_rust::"),
        "the UI event-loop module must not be able to call a platform notifier"
    );
}

#[test]
fn protocol_notifications_are_wired_to_ui_dispatch() {
    let src = production_source();
    assert!(
        src.contains("drain_protocol_notifications()"),
        "drain_events must consume OSC 9/777 notification requests"
    );
    assert!(
        src.contains("self.notify_from_program(ws, Some(pane_id), &ev.title, &ev.body);"),
        "protocol notifications must go through the notification router"
    );
    assert!(
        !src.contains("fire_notify(&ev.title, &ev.body);"),
        "a program notification never goes straight to the desktop"
    );
    assert!(
        src.contains("\"protocol_notification\""),
        "protocol notifications must be visible to control/event subscribers"
    );
}

/// The visual bell's time profile: instant on, quadratic ease-out, gone
/// at `BELL_FLASH_DURATION`. The renderer scales the configured lightness
/// step by this value, so its shape is the flash's perceived shape.
#[test]
fn bell_flash_ramp_is_instant_on_and_eases_out_within_the_duration() {
    use super::{BELL_FLASH_DURATION, bell_flash_ramp};
    use std::time::Duration;

    assert_eq!(BELL_FLASH_DURATION, Duration::from_millis(300));
    assert_eq!(
        bell_flash_ramp(Duration::ZERO),
        1.0,
        "the frame it rang is the peak"
    );
    assert!((bell_flash_ramp(Duration::from_millis(150)) - 0.25).abs() < 1e-6);
    assert!((bell_flash_ramp(Duration::from_millis(30)) - 0.81).abs() < 1e-6);
    assert_eq!(bell_flash_ramp(BELL_FLASH_DURATION), 0.0);
    assert_eq!(bell_flash_ramp(Duration::from_secs(5)), 0.0);
    let mut last = 1.0_f32;
    for ms in (0..=300).step_by(10) {
        let value = bell_flash_ramp(Duration::from_millis(ms));
        assert!(value <= last, "the ramp must never rise again ({ms} ms)");
        assert!((0.0..=1.0).contains(&value));
        last = value;
    }
    // Ease-out: the first half sheds most of the strength.
    assert!(bell_flash_ramp(Duration::from_millis(150)) < 0.5);
}

/// Each ringing pane receives its own flash ramp in the frame builder.
#[test]
fn the_bell_flash_is_stamped_and_drawn_per_pane() {
    let src = production_source();
    let drain = src
        .split("if bell_flashes(self.cfg.bell, self.motion_allowed()) {")
        .nth(1)
        .and_then(|body| body.split("if self.cfg.bell.attention()").next())
        .expect("visual bell branch in drain_events");
    assert!(
        drain.contains("for id in &bell_panes {")
            && drain.contains("ws.bell_flashes.insert(*id, now);"),
        "every ringing pane must get its own flash stamp"
    );
    assert!(
        src.contains("bell_flash: *bell_flash,")
            && src.contains(".map_or(0.0, |rang| bell_flash_ramp(rang.elapsed())),"),
        "the frame builder must feed each pane its own ramp"
    );
    assert!(
        !src.contains("last_bell"),
        "the window-level bell timestamp is gone; a flash belongs to the pane that rang"
    );
}

#[test]
fn bell_flash_redraws_are_due_at_33_ms_intervals() {
    use std::time::{Duration, Instant};

    let mut ws = WindowState::new(1, Mux::new());
    let now = Instant::now();
    ws.bell_flashes.insert(1, now);
    for (elapsed, redraw, remaining) in [
        (0, true, 33),
        (16, false, 17),
        (32, false, 1),
        (33, true, 33),
        (50, false, 16),
        (66, true, 33),
    ] {
        assert_eq!(
            super::poll_bell_flash(&mut ws, now + Duration::from_millis(elapsed), false),
            (redraw, Some(Duration::from_millis(remaining))),
            "{elapsed} ms after the bell"
        );
    }
}

#[test]
fn bell_flash_erases_once_then_schedules_nothing() {
    use std::time::{Duration, Instant};

    let mut ws = WindowState::new(1, Mux::new());
    let now = Instant::now();
    assert_eq!(super::poll_bell_flash(&mut ws, now, false), (false, None));
    ws.bell_flashes.insert(1, now);
    assert_eq!(
        super::poll_bell_flash(&mut ws, now + Duration::from_millis(297), false),
        (true, Some(Duration::from_millis(3)))
    );
    assert_eq!(
        super::poll_bell_flash(&mut ws, now + Duration::from_millis(300), false),
        (true, None)
    );
    assert_eq!(
        super::poll_bell_flash(&mut ws, now + Duration::from_millis(650), false),
        (false, None)
    );
    assert!(ws.bell_flashes.is_empty());
}

#[test]
fn the_pane_bell_indicator_is_wired_to_real_pane_state() {
    let src = production_source();
    let at = src.find("metas.push((").expect("frame builder");
    let push: String = src[at..].chars().take(900).collect();
    assert!(
        push.contains("p.bell || p.focused_bell(),"),
        "the frame must carry each pane's OWN bell state; a literal here is \
             what made `icon_bell` undrawable"
    );
    // Bounded to the drain body, with the needle assembled at runtime, so
    // the guard cannot match its own text and keep passing after the
    // production call is deleted.
    let needle = ["ws.mux.clear_focused", "_pane_bell();"].concat();
    let drain = src
        .split("fn drain_events(&mut self, ws: &mut WindowState) {")
        .nth(1)
        .and_then(|b| b.split("\n    }\n").next())
        .expect("drain_events body");
    assert!(
        drain.contains(needle.as_str()),
        "the focused pane's bell must be cleared on the drain path, where \
             the current focus is always known — clearing it only on \
             focus-change events leaks the latch on every other route focus \
             can take (tab switch, reap promoting a sibling, ctl, restore)"
    );
}

#[test]
fn malformed_config_notification_is_edge_triggered() {
    use super::should_notify_malformed;
    let none: Vec<String> = vec![];
    let a = vec!["cursor-style = beem".to_string()];
    let b = vec!["cursor-style = beem".to_string(), "bell = loud".to_string()];
    // Nothing malformed → never notify.
    assert!(!should_notify_malformed(&none, &none));
    assert!(!should_notify_malformed(&none, &a));
    // First appearance of a problem → notify.
    assert!(should_notify_malformed(&a, &none));
    // Same problem set on the next reload (e.g. a settings-persistence
    // write) → stay quiet.
    assert!(!should_notify_malformed(&a, &a));
    // A newly-introduced/changed problem → notify again.
    assert!(should_notify_malformed(&b, &a));
    // Fixing everything → no notification (and resets the latch).
    assert!(!should_notify_malformed(&none, &b));
}


/// A bell in the focused pane marks the active tab (`bell = visual` or
/// `both` only), and the mark follows answers and focus moves from every
/// route: the drain and every window dispatch reconcile it against the mux
/// focus. The OS window focus arm never touches it, so an unseen bell
/// survives the window losing and regaining focus.
#[test]
fn the_focused_bell_mark_is_set_by_visual_bells_and_settled_on_every_dispatch() {
    let src = production_source();
    let drain = src
        .split("fn drain_events(&mut self, ws: &mut WindowState) {")
        .nth(1)
        .and_then(|b| b.split("\n    }\n").next())
        .expect("drain_events body");
    let ring = drain
        .split("for id in bell_panes {")
        .nth(1)
        .and_then(|b| b.split("ws.mux.touch_tab_bell(id);").next())
        .expect("bell loop");
    assert!(
        ring.contains("if self.cfg.bell.visual() {\n                ws.mux.ring_focused_bell(id);"),
        "only a visual bell marks the focused pane"
    );
    let clear = drain.find("ws.mux.clear_focused_pane_bell();").unwrap();
    let sync = drain.find("self.sync_focused_bell(ws);").unwrap();
    assert!(clear < sync);
    let finish = src
        .split("fn finish_window_dispatch(")
        .nth(1)
        .and_then(|b| b.split("\n    }\n").next())
        .expect("finish_window_dispatch");
    let settle = finish.find("self.sync_focused_bell(&mut ws);").unwrap();
    assert!(settle < finish.rfind("self.windows.insert(seq, ws);").unwrap());
    let sync_body = src
        .split("fn sync_focused_bell(")
        .nth(1)
        .and_then(|b| b.split("\n    }\n").next())
        .expect("sync_focused_bell");
    assert!(sync_body.contains("ws.mux.settle_focused_bells();"));
    assert!(!sync_body.contains("window_focused"));
    let focus_arm = src
        .split("WindowEvent::Focused(f) => {")
        .nth(1)
        .and_then(|body| body.split("WindowEvent::").next())
        .expect("focus event arm");
    for answer in ["answer_focused_bell", "settle_focused_bells", "answer_bell_by_press"] {
        assert!(!focus_arm.contains(answer), "OS focus must not answer the bell");
    }
    // A press in a pane answers it whether or not the program reports the
    // mouse: the answer comes before the press can go to the program.
    let press = src
        .split("let pre = self.focus_key(ws);")
        .find(|arm| arm.contains("ws.mux.answer_bell_by_press(pressed);"))
        .expect("native press arm");
    let answer = press.find("ws.mux.answer_bell_by_press(pressed);").unwrap();
    let report = press
        .find("if self.send_mouse(ws, bcode, true, false) {")
        .expect("mouse report after the press");
    assert!(answer < report, "the bell is answered before the program sees the press");
}

/// The flash is motion Kettle starts on its own: `reduce-motion` (or the
/// system's Reduce Motion under `auto`) holds it back, and only the drain's
/// flash branch asks. The focused-bell mark does not depend on it.
#[test]
fn the_bell_flash_honours_reduced_motion() {
    use kettle_config::BellMode;
    for bell in [BellMode::Visual, BellMode::Both] {
        assert!(super::bell_flashes(bell, true), "{bell:?} with motion");
        assert!(!super::bell_flashes(bell, false), "{bell:?} reduced");
    }
    for bell in [BellMode::Off, BellMode::Attention] {
        for motion in [true, false] {
            assert!(!super::bell_flashes(bell, motion), "{bell:?}");
        }
    }
    let src = production_source();
    let drain = src
        .split("fn drain_events(&mut self, ws: &mut WindowState) {")
        .nth(1)
        .and_then(|b| b.split("\n    }\n").next())
        .expect("drain_events body");
    let flash = drain
        .find("if bell_flashes(self.cfg.bell, self.motion_allowed()) {")
        .expect("the flash asks for motion");
    let stamp = drain.find("ws.bell_flashes.insert(*id, now);").unwrap();
    assert!(flash < stamp);
    assert_eq!(drain.matches("ws.bell_flashes.insert(").count(), 1);
    // The mark is set on the visual mode alone.
    assert!(drain.contains("if self.cfg.bell.visual() {\n                ws.mux.ring_focused_bell(id);"));
}
