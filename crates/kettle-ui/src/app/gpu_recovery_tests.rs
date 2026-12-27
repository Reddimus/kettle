#[test]
fn software_recovery_title_notice_is_translated() {
    use kettle_i18n::{Language, Text, Translator};

    let src = production_source();
    let desired = kettle_test_support::method_body(&src, "desired_window_title");
    // rustfmt may split the call across lines; compare without whitespace.
    let compact: String = desired.split_whitespace().collect();
    assert!(compact.contains("self.ui_text.text(kettle_i18n::Text::WindowTitleSoftwareFallback)"));
    let en = Translator::new(Language::En);
    let es = Translator::new(Language::Es);
    let key = Text::ALL
        .iter()
        .copied()
        .find(|key| en.text(*key) == "software rendering (GPU unavailable)")
        .expect("software fallback notice is in the typed catalogue");
    assert_eq!(es.text(key), "renderizado por software (GPU no disponible)");
}

/// Source-drift guard: while the GPU device is lost the redraw guard must
/// reset the output pacer + snapshot `seen_output_gen` so a streaming pane
/// can't spin the loop. Recovery itself is driven from `about_to_wait_inner`
/// on a bounded backoff.
#[test]
fn gpu_lost_quiesces_and_schedules_recovery() {
    let src = production_source();
    let guard = src
        .find("if self.window_gpu_lost(ws) {\n            let title")
        .expect("gpu_lost redraw guard present");
    let body = &src[guard..guard + 1400];
    assert!(
        body.contains("ws.output_pacer.reset()") && body.contains("ws.seen_output_gen.clear()"),
        "the gpu_lost redraw guard must reset pacing + snapshot seen_output_gen"
    );
    let wait = src
        .find("fn about_to_wait_inner(")
        .expect("about_to_wait_inner present");
    let wait_body = &src[wait..];
    // about_to_wait_inner is the last method in the impl, so the next
    // column-0 `}` closes the impl (excludes the test module below).
    let end = wait_body
        .find("\n}\n")
        .map(|i| i + 2)
        .unwrap_or(wait_body.len());
    assert!(
        wait_body[..end].contains("self.try_recover_gpu(ws,")
            && wait_body[..end].contains("gpu_recovery_backoff("),
        "about_to_wait_inner must drive GPU recovery while the device is lost"
    );
}

#[test]
fn live_gpu_context_uses_event_loop_owned_display_handle() {
    let src = production_source();
    let resumed = src
        .find("fn resumed_inner(")
        .expect("resumed_inner present");
    let resumed_tail = &src[resumed..];
    let resumed_body = &resumed_tail[..resumed_tail
        .find("\n    }\n")
        .expect("end of resumed_inner")];
    assert!(
        resumed_body.contains("Renderer::new_with_display_handle(")
            && resumed_body.contains("event_loop.owned_display_handle()"),
        "initial GPU creation must retain the event-loop display connection, not window 1"
    );

    let recovery = src
        .find("fn try_recover_gpu(")
        .expect("try_recover_gpu present");
    let recovery_tail = &src[recovery..];
    let recovery_end = recovery_tail
        .find("\n    }\n")
        .expect("try_recover_gpu end");
    let recovery_body = &recovery_tail[..recovery_end];
    assert!(
        recovery_body.contains("Renderer::new_with_escalation_and_display_handle(")
            && recovery_body.contains("event_loop.owned_display_handle()"),
        "GPU recovery must rebuild with the event-loop display connection"
    );
    let stash = kettle_test_support::method_body(&src, "stash_gpu_windows_for_recovery");
    assert!(
        recovery_body.contains("Self::stash_gpu_windows_for_recovery(ws, &mut self.windows)")
            && stash.contains("Self::stash_renderer_for_gpu_recovery(ws)")
            && stash.contains("Self::stash_renderer_for_gpu_recovery(other)")
            && recovery_body.matches("restore_gpu_renderer_state(").count() == 2
            && recovery_body
                .matches("finish_gpu_renderer_recovery(")
                .count()
                == 2,
        "GPU recovery must retain, restore, and reflow every window around the atomic rebuild"
    );
    let restore = src
        .split("fn restore_gpu_renderer_state(")
        .nth(1)
        .unwrap()
        .split("\n}\n")
        .next()
        .unwrap();
    assert_eq!(
        restore
            .matches("renderer.restore_recovery_state(snapshot)")
            .count(),
        1
    );
    assert!(
        restore.find("restore_recovery_state(snapshot)").unwrap()
            < restore
                .find("set_font_family(cfg.font_family.clone())")
                .unwrap()
    );
}

/// The App owns each window's accent and may change it while the window
/// has no renderer (a config reload or a tear-off during GPU recovery), so
/// every renderer that replaces a window's renderer must be given it. A
/// renderer-held copy restored from before the change would draw the old
/// accent until the next config change.
#[test]
fn every_replacement_renderer_receives_the_window_accent() {
    let src = production_source();
    let body = |name: &str| {
        let start = src.find(name).unwrap_or_else(|| panic!("{name} present"));
        let tail = &src[start..];
        let end = tail[1..]
            .find("\n    }\n")
            .map_or(tail.len(), |end| end + 1);
        tail[..end].to_owned()
    };
    let finish = body("fn finish_gpu_renderer_recovery(");
    assert!(
        finish.contains("crate::window_accent::apply_accent(ws);"),
        "GPU recovery must apply each window's current accent claim"
    );
    let surface = body("fn try_recover_window_renderer(");
    let installed = surface
        .find("ws.renderer = Some(replacement);")
        .expect("surface recovery installs its replacement");
    assert!(
        surface[installed..].contains("crate::window_accent::apply_accent(ws);"),
        "surface recovery must apply the window's current accent claim"
    );
    // Every recovery path that installs a renderer finishes through one of
    // the two functions above.
    let recover = body("fn try_recover_gpu(");
    assert_eq!(
        recover.matches(".renderer = Some(").count(),
        2,
        "try_recover_gpu installs the primary and secondary renderers"
    );
    assert_eq!(recover.matches("finish_gpu_renderer_recovery(").count(), 2);
}

#[test]
fn gpu_recovery_backoff_grows_and_caps() {
    let ms = |attempt| super::gpu_recovery_backoff(attempt).as_millis();
    assert_eq!(ms(1), 500);
    assert_eq!(ms(2), 1000);
    assert_eq!(ms(3), 2000);
    assert_eq!(ms(4), 4000);
    assert_eq!(ms(50), 4000);
    for attempt in 1..20 {
        assert!(super::gpu_recovery_backoff(attempt) <= super::gpu_recovery_backoff(attempt + 1));
    }
}

#[test]
fn gpu_recovery_set_is_all_or_nothing_with_injected_factory() {
    let mut calls = Vec::new();
    let result = super::build_recovery_set([(2, "a"), (3, "b"), (4, "c")], |value| {
        calls.push(value);
        if value == "b" {
            Err("unsupported surface")
        } else {
            Ok(value.to_ascii_uppercase())
        }
    });

    assert_eq!(calls, ["a", "b", "c"]);
    assert_eq!(result, Err(vec![(3, "unsupported surface")]));

    let rebuilt = super::build_recovery_set([(2, 20), (3, 30)], Ok::<_, ()>).unwrap();
    assert_eq!(rebuilt, [(2, 20), (3, 30)]);
}

#[test]
fn gpu_recovery_snapshot_survives_failed_attempts_until_commit() {
    let mut retained = None;
    super::retain_renderer_recovery_snapshot(&mut retained, Some("live-font-zoom"));
    assert_eq!(retained, Some("live-font-zoom"));

    // Failed candidates cannot replace the state captured from the last
    // live renderer, even after that renderer has been dropped.
    super::retain_renderer_recovery_snapshot(&mut retained, None);
    assert_eq!(retained, Some("live-font-zoom"));
    super::retain_renderer_recovery_snapshot(&mut retained, Some("candidate-defaults"));
    assert_eq!(retained, Some("live-font-zoom"));

    // Successful commit is the only point that clears the retained state.
    retained = None;
    super::retain_renderer_recovery_snapshot(&mut retained, Some("post-recovery-live"));
    assert_eq!(retained, Some("post-recovery-live"));
}

/// A fresh window starts its first pane before it creates the window and
/// the GPU, so the shell starts while they initialize. The renderer then
/// takes over the fonts the pane was sized with.
#[test]
fn a_fresh_window_starts_its_first_pane_before_the_window_and_gpu() {
    let src = super::production_source();
    let body = src
        .split_once("fn resumed_inner(")
        .expect("resumed_inner")
        .1;
    let spawn = body
        .find("self.spawn_first_tab(ws, has_launch_override)")
        .expect("early spawn");
    let window = body
        .find("event_loop.create_window(attrs)")
        .expect("window creation");
    let gpu = body
        .find("Renderer::new_with_display_handle(")
        .expect("renderer init");
    assert!(spawn < window && window < gpu);
    assert!(body[gpu..].contains("ws.startup_fonts.take(),"));
}

/// Drift guard. The GPU device-picker branch writes THREE keys
/// (vendor/device/name) and must check every `persist_pref` result, and say
/// when the pin did not reach disk. The restart note follows the reloaded
/// config (`settings::pending_apply`), so a pin that never landed never
/// promises a restart. A behavioral test needs a live Settings overlay + a
/// failing config write; pin the checked-result shape at the source.
#[test]
fn gpu_picker_checks_persist_results_before_flagging_restart() {
    let src = production_source();
    let arm = src
        .split("if key_str == \"gpu\" {")
        .nth(1)
        .and_then(|s| {
            s.split("\n        // Notify if the Settings change can't")
                .next()
        })
        .expect("gpu picker branch present");
    assert!(
        arm.contains("let a = self.persist_pref(\"gpu-vendor-id\", \"0\");")
            && arm.contains("a && b && c"),
        "the auto branch must fold all three persist_pref results together"
    );
    assert!(
        arm.contains("if !saved {") && arm.contains("fire_notify("),
        "a failed write must be surfaced via fire_notify"
    );
}

/// A full GPU recovery builds the new device from the reloaded config, so
/// Settings' restart note compares the saved graphics settings with what
/// the recovery applied, not with the launch's.
#[test]
fn gpu_recovery_updates_the_running_graphics() {
    let src = production_source();
    let recover = kettle_test_support::method_body(&src, "try_recover_gpu");
    let flat: String = recover.split_whitespace().collect();
    let installed = flat.find("self.gpu=Some(new_gpu);").expect("installs the device");
    let updated = flat
        .find(
            "self.running_graphics=Some(running.after_gpu_rebuild(&cfg,&adapter,self.gpu_software_fallback));",
        )
        .expect("updates the running graphics");
    assert!(installed < updated);
}

#[test]
fn gpu_init_watchdog_fires_only_on_a_real_hang() {
    use super::gpu_init_timed_out;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;
    // Drift guard. `done` never set within the window → reports a
    // hang (true), so the real watchdog would log + exit.
    let stuck = AtomicBool::new(false);
    assert!(gpu_init_timed_out(
        &stuck,
        Duration::from_millis(60),
        Duration::from_millis(10)
    ));
    // `done` already set (init finished) → stands down immediately (false),
    // even with a long nominal timeout, so a fast init/failure is never
    // killed.
    let finished = AtomicBool::new(true);
    assert!(!gpu_init_timed_out(
        &finished,
        Duration::from_secs(30),
        Duration::from_millis(10)
    ));
}

#[test]
fn command_deadlines_are_maintained_before_gpu_recovery() {
    let src = production_source();
    let scheduler = src.split("fn about_to_wait_inner(").nth(1).unwrap();
    let maintenance = scheduler
        .find("self.check_pending_run_deadlines(ws);")
        .unwrap();
    let recovery = scheduler.find("if self.window_gpu_lost(ws) {").unwrap();
    assert!(
        maintenance < recovery,
        "GPU recovery waits must not bypass command timeout maintenance"
    );
    assert!(scheduler[..recovery].contains("chain(pending_run_wait)"));
    let recovery = scheduler[recovery..]
        .split("if ws.pty_resize_retry")
        .next()
        .unwrap();
    assert_eq!(
        recovery.matches("automation_wait.map_or").count(),
        2,
        "both recovery backoff returns must retain the command deadline"
    );
}


#[test]
fn recovery_initialization_arms_and_disarms_the_shared_watchdog() {
    let source = production_source();
    let recovery = kettle_test_support::method_body(&source, "try_recover_gpu");
    let armed = recovery
        .find("GpuInitWatchdog::arm()")
        .expect("GPU recovery must arm a fresh initialization watchdog");
    assert!(
        armed
            < recovery
                .find("Renderer::new_with_escalation_and_display_handle(")
                .unwrap()
    );
    fn failed_attempt(done: Arc<std::sync::atomic::AtomicBool>) -> Result<(), ()> {
        let _guard = super::GpuInitWatchdog { done };
        Err(())
    }
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    assert!(failed_attempt(done.clone()).is_err());
    assert!(
        done.load(Ordering::Acquire),
        "every returning error path must disarm the watchdog"
    );
}

fn cpu_window_for_gpu_recovery_test(seq: u64) -> WindowState {
    let cfg = kettle_config::Config::default();
    let mut ws = WindowState::new(seq, Mux::new());
    ws.renderer = Some(
        kettle_render::Renderer::new_cpu_offscreen(64, 32, 1.0, &cfg, None).expect("CPU renderer"),
    );
    ws
}

/// A Linux window whose CPU presenter fails moves to the shared GPU while
/// the other windows stay on the CPU, so a device loss must stop only the
/// windows on the device. A unit test has no device: a window with no
/// renderer stands for a GPU window whose renderer recovery stashed.
#[test]
fn a_lost_gpu_stops_only_the_windows_on_it() {
    let cpu = cpu_window_for_gpu_recovery_test(1);
    let gpu = WindowState::new(2, Mux::new());
    assert!(super::window_draws_on_cpu(&cpu));
    assert!(!super::window_draws_on_cpu(&gpu));
    assert!(
        !super::window_waits_on_lost_gpu(true, &cpu),
        "a CPU window keeps presenting while the GPU is lost"
    );
    assert!(super::window_waits_on_lost_gpu(true, &gpu));
    assert!(!super::window_waits_on_lost_gpu(false, &gpu));
}

/// Recovery stashes and rebuilds only the windows on the lost device. CPU
/// windows keep their presenters through the stash, so a failed rebuild
/// after it leaves them drawing, and the next attempt skips them again.
#[test]
fn gpu_recovery_keeps_cpu_presenters_through_a_failed_rebuild() {
    let mut primary = WindowState::new(1, Mux::new());
    let mut others = std::collections::BTreeMap::new();
    others.insert(2, cpu_window_for_gpu_recovery_test(2));
    others.insert(3, WindowState::new(3, Mux::new()));
    others.insert(4, cpu_window_for_gpu_recovery_test(4));
    for attempt in 1..=2 {
        assert_eq!(
            App::stash_gpu_windows_for_recovery(&mut primary, &mut others),
            [3],
            "attempt {attempt} rebuilds only the other GPU window"
        );
        assert!(primary.renderer.is_none());
        assert!(super::window_draws_on_cpu(&others[&2]));
        assert!(super::window_draws_on_cpu(&others[&4]));
    }
    let mut cpu_primary = cpu_window_for_gpu_recovery_test(5);
    App::stash_gpu_windows_for_recovery(&mut cpu_primary, &mut others);
    assert!(
        super::window_draws_on_cpu(&cpu_primary),
        "a CPU window is never stashed"
    );
}

/// A lost device that no window draws on is released: the windows, all on
/// the CPU, have nothing to rebuild, and later windows open on the CPU again.
#[test]
fn a_lost_gpu_with_no_window_on_it_is_released() {
    let cpu = [
        cpu_window_for_gpu_recovery_test(1),
        cpu_window_for_gpu_recovery_test(2),
    ];
    assert!(super::lost_gpu_unused(true, cpu.iter()));
    assert!(
        !super::lost_gpu_unused(false, cpu.iter()),
        "a healthy device stays"
    );
    let mixed = [
        cpu_window_for_gpu_recovery_test(1),
        WindowState::new(2, Mux::new()),
    ];
    assert!(
        !super::lost_gpu_unused(true, mixed.iter()),
        "a window on the device still needs its recovery"
    );

    let src = production_source();
    let release = kettle_test_support::method_body(&src, "release_unused_lost_gpu");
    let flat: String = release.split_whitespace().collect();
    for reset in [
        "self.gpu=None;",
        "self.cpu_only=true;",
        "self.gpu_recovery.recovered();",
    ] {
        assert!(flat.contains(reset), "the release runs {reset}");
    }
    let tick = src
        .split_once("fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {")
        .expect("about_to_wait")
        .1;
    let released = tick
        .find("self.release_unused_lost_gpu();")
        .expect("about_to_wait releases an unused lost device");
    let window_loop = tick
        .find("let Some(mut ws) = self.windows.remove(&seq)")
        .expect("the window loop");
    assert!(
        released < window_loop,
        "every window is in the map when the release checks them"
    );
}

/// The paint, resize, output and recovery paths of a window ask
/// `window_gpu_lost`, which a CPU window passes, rather than the device.
#[test]
fn window_paths_check_their_own_backend_for_gpu_loss() {
    let src = production_source();
    assert_eq!(
        src.matches("is_lost()").count(),
        2,
        "only App::gpu_lost and the GPU branch of try_recover_window_renderer read the device"
    );
}

#[test]
fn dx12_rebuild_retains_window_state_until_a_retry_succeeds() {
    let mut ws = cpu_window_for_gpu_recovery_test(1);
    let old = ws.renderer.as_mut().unwrap();
    old.set_font_size(23.0);
    let (completion, reply) = std::sync::mpsc::channel();
    old.set_pending_screenshot(kettle_render::ScreenshotRequest {
        out_path: "queued.png".into(),
        output_policy: kettle_render::ScreenshotOutputPolicy::UserSelected,
        crop: None,
        completion: Some(completion),
        cancellation: None,
        recovery_wake: None,
    })
    .unwrap();
    let cfg = kettle_config::Config::default();
    let failed = super::rebuild_window_gpu_renderer(&mut ws, &cfg, true, || {
        anyhow::bail!("configuration failed")
    });
    assert!(failed.is_err());
    assert!(ws.renderer.is_none() && ws.renderer_recovery.is_some());
    let mut replacement = super::rebuild_window_gpu_renderer(&mut ws, &cfg, true, || {
        kettle_render::Renderer::new_cpu_offscreen(64, 32, 1.0, &cfg, None)
    })
    .unwrap();
    assert_eq!(replacement.font_size(), 23.0);
    let queued = replacement.take_pending_screenshot().unwrap();
    queued
        .completion
        .unwrap()
        .send(Ok(queued.out_path))
        .unwrap();
    assert_eq!(
        reply.try_recv().unwrap().unwrap(),
        std::path::Path::new("queued.png")
    );
    assert!(ws.renderer_recovery.is_none());
}
