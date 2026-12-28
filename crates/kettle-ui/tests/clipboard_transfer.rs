pub use arboard::{Clear, Get, Set};

#[allow(dead_code, unexpected_cfgs)]
#[rustfmt::skip]
#[path = "../../../vendor/arboard-3.6.1/src/common.rs"]
mod common;
pub use common::Error;

#[expect(unexpected_cfgs, reason = "image-data is an arboard feature")]
#[rustfmt::skip]
#[path = "../../../vendor/arboard-3.6.1/src/platform/x11_incr.rs"]
mod x11_incr;

#[cfg(target_os = "linux")]
#[test]
fn default_paste_times_out_on_unterminated_x11_media() {
    use std::sync::Arc;
    use std::time::Duration;
    use x11rb::{
        connection::Connection,
        protocol::{Event, xproto::*},
        wrapper::ConnectionExt as _,
    };
    if std::env::var_os("KETTLE_X11_CLIPBOARD_TEST").as_deref() != Some("1".as_ref()) {
        eprintln!("SKIP: requires KETTLE_X11_CLIPBOARD_TEST=1 on a private X11 display");
        return;
    }
    let (owner, screen) = x11rb::connect(None).unwrap();
    let win = owner.generate_id().unwrap();
    owner
        .create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            win,
            owner.setup().roots[screen].root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new().event_mask(EventMask::STRUCTURE_NOTIFY),
        )
        .unwrap();
    let atom = |name: &[u8]| {
        owner
            .intern_atom(false, name)
            .unwrap()
            .reply()
            .unwrap()
            .atom
    };
    let selection = atom(b"CLIPBOARD");
    let incr = atom(b"INCR");
    let png = atom(b"image/png");
    let uri = atom(b"text/uri-list");
    owner
        .set_selection_owner(win, selection, x11rb::CURRENT_TIME)
        .unwrap();
    owner.sync().unwrap();
    let owner = Arc::new(owner);
    let shutdown = owner.clone();
    let serving = std::thread::spawn(move || {
        let mut transfer = None;
        let mut received = [false; 2];
        loop {
            match owner.wait_for_event().unwrap() {
                Event::SelectionRequest(request) => {
                    assert!([png, uri].contains(&request.target));
                    owner
                        .change_window_attributes(
                            request.requestor,
                            &ChangeWindowAttributesAux::new()
                                .event_mask(EventMask::PROPERTY_CHANGE),
                        )
                        .unwrap();
                    owner
                        .change_property32(
                            PropMode::REPLACE,
                            request.requestor,
                            request.property,
                            incr,
                            &[1],
                        )
                        .unwrap();
                    let reply = SelectionNotifyEvent {
                        response_type: SELECTION_NOTIFY_EVENT,
                        sequence: 0,
                        time: request.time,
                        requestor: request.requestor,
                        selection: request.selection,
                        target: request.target,
                        property: request.property,
                    };
                    owner
                        .send_event(false, request.requestor, EventMask::NO_EVENT, reply)
                        .unwrap();
                    transfer = Some((request.requestor, request.property, request.target, 0));
                    owner.flush().unwrap();
                }
                Event::PropertyNotify(event) if event.state == Property::DELETE => {
                    let Some((window, property, target, sent)) = transfer else {
                        continue;
                    };
                    if event.window != window || event.atom != property {
                        continue;
                    }
                    // Timeout cleanup can delete one unread chunk. Require two
                    // data acknowledgements so at least one chunk was read.
                    received[usize::from(target == png)] |= sent >= 2;
                    transfer = owner
                        .change_property8(PropMode::REPLACE, window, property, target, b"x")
                        .unwrap()
                        .check()
                        .ok()
                        .map(|_| (window, property, target, sent + 1));
                }
                Event::DestroyNotify(event) if event.window == win => break,
                _ => {}
            }
        }
        received
    });
    // Queue shutdown behind the last acknowledgement, even if the owner is descheduled.
    let stop = || {
        shutdown.destroy_window(win).unwrap();
        shutdown.flush().unwrap();
        serving.join().unwrap()
    };
    // These are the acquisitions invoked before text by App::paste_clipboard.
    for image in [false, true] {
        let (tx, rx) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            let mut clipboard = arboard::Clipboard::new().unwrap();
            let result = if image {
                clipboard.get_image().map(|_| ())
            } else {
                clipboard.get().file_list().map(|_| ())
            };
            tx.send(result).unwrap();
        });
        let result = rx.recv_timeout(Duration::from_secs(5));
        if !matches!(result, Ok(Err(arboard::Error::Timeout))) {
            stop();
            panic!("paste acquisition failed to stop waiting: {result:?}");
        }
        reader.join().unwrap();
    }
    assert_eq!(stop(), [true, true]);
}
