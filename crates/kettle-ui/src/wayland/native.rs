mod drag;
mod files;
mod primary;
mod selection;
pub(crate) use drag::{Point, Update};
pub(crate) use files::FileUpdate;
pub(crate) use selection::shared as selection;

use std::collections::BTreeMap;
use std::io::Write;
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use wayland_client::backend::{Backend, ObjectId};
use wayland_client::protocol::{
    wl_data_device_manager, wl_keyboard, wl_pointer, wl_registry, wl_seat, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols::xdg::activation::v1::client::{xdg_activation_token_v1, xdg_activation_v1};
use wayland_protocols::xdg::foreign::zv2::client::{zxdg_exported_v2, zxdg_exporter_v2};
use winit::event_loop::OwnedDisplayHandle;
use winit::raw_window_handle::{
    HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
};
use winit::window::Window;

const ACTIVATION_WITHIN: Duration = Duration::from_secs(2);
const MAX_PENDING: usize = 8;

struct LiveWindow {
    window: Weak<Window>,
    surface: ObjectId,
}

struct Seat {
    proxy: wl_seat::WlSeat,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    mouse_window: Option<u64>,
    key_window: Option<u64>,
}

struct Pending {
    token: xdg_activation_token_v1::XdgActivationTokenV1,
    ready: Option<String>,
    target_seq: u64,
    target: Arc<Window>,
    _source: Arc<Window>,
    deadline: Instant,
}

struct ExportedParent {
    proxy: zxdg_exported_v2::ZxdgExportedV2,
    _window: Arc<Window>,
    tx: Option<async_channel::Sender<String>>,
}

#[derive(Default)]
struct State {
    activation: Option<xdg_activation_v1::XdgActivationV1>,
    exporter: Option<zxdg_exporter_v2::ZxdgExporterV2>,
    exported_parents: BTreeMap<u64, ExportedParent>,
    seats: BTreeMap<u32, Seat>,
    windows: BTreeMap<u64, LiveWindow>,
    gestures: super::Gestures,
    primary: super::PrimaryPresses,
    pending: BTreeMap<u64, Pending>,
    next_request: u64,
    drag: drag::State,
    primary_selection: primary::State,
    wake: Option<kettle_core::Waker>,
}

/// Protocol objects share Winit's display, but own their event queue. The
/// reader wakes Winit after every socket read, including reads containing
/// only Winit's events. Neither loop can steal the other's only wakeup.
pub(crate) struct Bridge {
    reader: Option<JoinHandle<()>>,
    stop: UnixStream,
    state: State,
    queue: EventQueue<State>,
    _registry: wl_registry::WlRegistry,
    connection: Connection,
    _display: OwnedDisplayHandle,
}

impl Bridge {
    pub(crate) fn new(display: OwnedDisplayHandle, wake: kettle_core::Waker) -> Option<Self> {
        let RawDisplayHandle::Wayland(raw) = display.display_handle().ok()?.as_raw() else {
            return None;
        };
        // SAFETY: the owned display is retained until all protocol objects and
        // the joined reader are gone. This backend never disconnects it.
        let backend = unsafe { Backend::from_foreign_display(raw.display.as_ptr().cast()) };
        let connection = Connection::from_backend(backend);
        let queue = connection.new_event_queue::<State>();
        let registry = connection.display().get_registry(&queue.handle(), ());
        connection.flush().ok()?;
        let (stop, stopped) = UnixStream::pair().ok()?;
        let state = State {
            wake: Some(wake.clone()),
            ..State::default()
        };
        let read = connection.clone();
        let reader = std::thread::Builder::new()
            .name("kettle-wayland".into())
            .spawn(move || read_events(read, stopped, wake))
            .ok()?;
        selection::shared().attach(connection.clone(), queue.handle());
        Some(Self {
            reader: Some(reader),
            stop,
            state,
            queue,
            _registry: registry,
            connection,
            _display: display,
        })
    }

    pub(crate) fn poll(&mut self, live: &BTreeMap<u64, Arc<Window>>) {
        self.state.windows.retain(|seq, entry| {
            live.get(seq).is_some_and(|window| {
                entry
                    .window
                    .upgrade()
                    .is_some_and(|old| Arc::ptr_eq(&old, window))
            })
        });
        for (seq, window) in live {
            if !self.state.windows.contains_key(seq)
                && let Some(surface) = surface(&self.connection, window)
            {
                self.state.windows.insert(
                    *seq,
                    LiveWindow {
                        window: Arc::downgrade(window),
                        surface: surface.id(),
                    },
                );
            }
        }
        if self.queue.dispatch_pending(&mut self.state).is_err() {
            self.state.disconnect(selection::shared());
            return;
        }
        self.state
            .drag
            .ensure_devices(&self.state.seats, &self.queue.handle());
        self.state
            .primary_selection
            .ensure_devices(&self.state.seats, &self.queue.handle());
        self.state.drag.poll();
        let now = Instant::now();
        self.state.pending.retain(|_, request| {
            let live = live
                .get(&request.target_seq)
                .is_some_and(|window| Arc::ptr_eq(window, &request.target));
            if !live || now >= request.deadline {
                request.token.destroy();
                return false;
            }
            if let Some(token) = request
                .ready
                .take()
                .filter(|token| crate::quick_terminal::portal::valid_token(token))
            {
                if let (Some(manager), Some(target)) = (
                    &self.state.activation,
                    surface(&self.connection, &request.target),
                ) {
                    manager.activate(token, &target);
                }
                request.token.destroy();
                return false;
            }
            true
        });
        let _ = self.connection.flush();
    }

    /// A launcher supplies the compositor-issued capability over private activation IPC.
    pub(crate) fn activate_external(&mut self, token: &str, target: &Window) -> bool {
        if token.is_empty() || token.len() > 4096 || token.chars().any(char::is_control) {
            return false;
        }
        let Some(manager) = self.state.activation.as_ref() else {
            return false;
        };
        let Some(target) = surface(&self.connection, target) else {
            return false;
        };
        manager.activate(token.to_string(), &target);
        self.connection.flush().is_ok()
    }

    pub(crate) fn activate(
        &mut self,
        from: u64,
        source: Arc<Window>,
        to: u64,
        target: Arc<Window>,
    ) -> bool {
        if self.state.pending.len() >= MAX_PENDING {
            return false;
        }
        if self.state.activation.is_none() {
            return false;
        }
        let Some((seat, serial)) = self.state.gestures.take(from, Instant::now()) else {
            return false;
        };
        self.activate_with_serial(seat, serial, source, to, target)
    }

    /// xdg-activation-v1 explicitly permits omitting the event serial. This is
    /// best effort for tokenless portal backends; it confers no focus privilege.
    pub(crate) fn activate_without_gesture(&mut self, to: u64, target: Arc<Window>) -> bool {
        if self.state.pending.len() >= MAX_PENDING {
            return false;
        }
        let Some(manager) = self.state.activation.as_ref() else {
            return false;
        };
        let Some(id) = self.state.next_request.checked_add(1) else {
            return false;
        };
        self.state.next_request = id;
        let token = manager.get_activation_token(&self.queue.handle(), id);
        token.set_app_id("kettle".into());
        token.commit();
        self.state.pending.insert(
            id,
            Pending {
                token,
                ready: None,
                target_seq: to,
                target: target.clone(),
                _source: target,
                deadline: Instant::now() + ACTIVATION_WITHIN,
            },
        );
        let _ = self.connection.flush();
        true
    }

    fn activate_with_serial(
        &mut self,
        seat: u32,
        serial: u32,
        source: Arc<Window>,
        to: u64,
        target: Arc<Window>,
    ) -> bool {
        if self.state.pending.len() >= MAX_PENDING {
            return false;
        }
        let Some(manager) = self.state.activation.as_ref() else {
            return false;
        };
        let Some(seat) = self.state.seats.get(&seat) else {
            return false;
        };
        let Some(origin) = surface(&self.connection, &source) else {
            return false;
        };
        let Some(id) = self.state.next_request.checked_add(1) else {
            return false;
        };
        self.state.next_request = id;
        let token = manager.get_activation_token(&self.queue.handle(), id);
        token.set_serial(serial, &seat.proxy);
        token.set_surface(&origin);
        token.commit();
        self.state.pending.insert(
            id,
            Pending {
                token,
                ready: None,
                target_seq: to,
                target,
                _source: source,
                deadline: Instant::now() + ACTIVATION_WITHIN,
            },
        );
        let _ = self.connection.flush();
        true
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.state
            .pending
            .values()
            .map(|request| request.deadline)
            .chain(self.state.drag.deadline())
            .min()
    }

    /// Export `window`'s toplevel via `zxdg_exporter_v2` so an out-of-process
    /// portal dialog (such as `FileChooser`) can attach to it as its parent.
    pub(crate) fn export_parent(
        &mut self,
        window: &Arc<Window>,
    ) -> Option<(u64, async_channel::Receiver<String>)> {
        if self.state.exported_parents.len() >= MAX_PENDING {
            return None;
        }
        let exporter = self.state.exporter.as_ref()?;
        let wl_surface = surface(&self.connection, window)?;
        self.state.next_request = self.state.next_request.wrapping_add(1);
        let id = self.state.next_request;
        let (tx, rx) = async_channel::bounded(1);
        let proxy = exporter.export_toplevel(&wl_surface, &self.queue.handle(), id);
        if self.connection.flush().is_err() {
            proxy.destroy();
            return None;
        }
        self.state.exported_parents.insert(
            id,
            ExportedParent {
                proxy,
                _window: Arc::clone(window),
                tx: Some(tx),
            },
        );
        Some((id, rx))
    }

    /// Revoke an exported toplevel handle once the portal dialog completes.
    pub(crate) fn unexport_parent(&mut self, id: u64) {
        if let Some(exported) = self.state.exported_parents.remove(&id) {
            exported.proxy.destroy();
            let _ = self.connection.flush();
        }
    }
}

fn surface(connection: &Connection, window: &Window) -> Option<wl_surface::WlSurface> {
    let RawWindowHandle::Wayland(handle) = window.window_handle().ok()?.as_raw() else {
        return None;
    };
    // SAFETY: the borrowed window remains alive through this call; callers
    // retain an Arc whenever the proxy is used by an asynchronous request.
    let id = unsafe {
        ObjectId::from_ptr(
            wl_surface::WlSurface::interface(),
            handle.surface.as_ptr().cast(),
        )
    }
    .ok()?;
    wl_surface::WlSurface::from_id(connection, id).ok()
}

fn read_events(connection: Connection, stopped: UnixStream, wake: kettle_core::Waker) {
    loop {
        let Some(guard) = connection.prepare_read() else {
            if connection.backend().dispatch_inner_queue().is_err() {
                wake();
                break;
            }
            wake();
            continue;
        };
        let mut fds = [
            libc::pollfd {
                fd: connection.as_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: stopped.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        // SAFETY: both borrowed descriptors and the writable array stay live
        // until poll returns. Closing the control writer interrupts shutdown.
        let result = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, -1) };
        if result < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        if result < 0 || fds[1].revents != 0 {
            break;
        }
        match guard.read() {
            Ok(_) => {}
            Err(wayland_client::backend::WaylandError::Io(error))
                if error.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(_) => {
                wake();
                break;
            }
        }
        if connection.backend().dispatch_inner_queue().is_err() {
            wake();
            break;
        }
        wake();
    }
}

impl State {
    /// The connection failed: let go of every protocol object, the
    /// selections' with the rest. A bridge that outlives its connection must
    /// not go on reporting a clipboard, a PRIMARY or a stale offer it can no
    /// longer read, or callers would not fall back.
    fn disconnect(&mut self, selection: &selection::Selection) {
        selection.close();
        self.drag.close();
        self.primary_selection.close();
        for (_, request) in std::mem::take(&mut self.pending) {
            request.token.destroy();
        }
        for (_, exported) in std::mem::take(&mut self.exported_parents) {
            exported.proxy.destroy();
        }
        if let Some(manager) = self.activation.take() {
            manager.destroy();
        }
        if let Some(exporter) = self.exporter.take() {
            exporter.destroy();
        }
    }

    fn window(&self, surface: &wl_surface::WlSurface) -> Option<u64> {
        self.windows.iter().find_map(|(&seq, entry)| {
            (entry.surface.protocol_id() == surface.id().protocol_id()
                && entry.window.upgrade().is_some())
            .then_some(seq)
        })
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => match interface.as_str() {
                "xdg_activation_v1" if state.activation.is_none() => {
                    state.activation = Some(registry.bind(name, version.min(1), qh, ()))
                }
                "zxdg_exporter_v2" if state.exporter.is_none() => {
                    state.exporter = Some(registry.bind(name, version.min(1), qh, ()))
                }
                "wl_seat" if state.seats.len() < super::MAX_SEATS => {
                    let proxy = registry.bind(name, version.min(7), qh, name);
                    state.seats.insert(
                        name,
                        Seat {
                            proxy,
                            pointer: None,
                            keyboard: None,
                            mouse_window: None,
                            key_window: None,
                        },
                    );
                }
                "wl_data_device_manager" if version >= 3 && state.drag.data_manager.is_none() => {
                    let manager: wl_data_device_manager::WlDataDeviceManager =
                        registry.bind(name, 3, qh, ());
                    selection::shared().set_manager(manager.clone());
                    state.drag.data_manager = Some(manager);
                }
                "xdg_toplevel_drag_manager_v1" if state.drag.manager.is_none() => {
                    state.drag.manager = Some(registry.bind(name, 1, qh, ()));
                }
                "zwp_primary_selection_device_manager_v1"
                    if state.primary_selection.manager.is_none() =>
                {
                    let manager: primary::Manager = registry.bind(name, 1, qh, ());
                    selection::shared().set_primary_manager(manager.clone());
                    state.primary_selection.manager = Some(manager);
                }
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name } => {
                if let Some(seat) = state.seats.remove(&name) {
                    seat.destroy();
                }
                state.gestures.0.remove(&name);
                state.primary.0.remove(&name);
                selection::shared().remove_devices(
                    state.drag.device(name),
                    state.primary_selection.device(name),
                );
                state.drag.remove_seat(name);
                state.primary_selection.remove_seat(name);
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_seat::WlSeat, u32> for State {
    fn event(
        state: &mut Self,
        _: &wl_seat::WlSeat,
        event: wl_seat::Event,
        name: &u32,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let Some(seat) = state.seats.get_mut(name) else {
            return;
        };
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
        {
            if capabilities.contains(wl_seat::Capability::Pointer) {
                if seat.pointer.is_none() {
                    seat.pointer = Some(seat.proxy.get_pointer(qh, *name));
                }
            } else if let Some(pointer) = seat.pointer.take() {
                if pointer.version() >= 3 {
                    pointer.release();
                }
                seat.mouse_window = None;
                state.primary.0.remove(name);
            }
            if capabilities.contains(wl_seat::Capability::Keyboard) {
                if seat.keyboard.is_none() {
                    seat.keyboard = Some(seat.proxy.get_keyboard(qh, *name));
                }
            } else if let Some(keyboard) = seat.keyboard.take() {
                if keyboard.version() >= 3 {
                    keyboard.release();
                }
                seat.key_window = None;
            }
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, u32> for State {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let entered = if let wl_pointer::Event::Enter { ref surface, .. } = event {
            state.window(surface)
        } else {
            None
        };
        let Some(seat) = state.seats.get_mut(name) else {
            return;
        };
        if let wl_pointer::Event::Button {
            button,
            serial,
            state: WEnum::Value(button_state),
            ..
        } = &event
        {
            state.primary.button(
                *name,
                seat.mouse_window,
                *button,
                *button_state == wl_pointer::ButtonState::Pressed,
                *serial,
            );
        }
        match event {
            wl_pointer::Event::Enter { .. } => seat.mouse_window = entered,
            wl_pointer::Event::Leave { .. } => seat.mouse_window = None,
            wl_pointer::Event::Button {
                serial,
                state: WEnum::Value(wl_pointer::ButtonState::Pressed),
                ..
            } => {
                if let Some(window) = seat.mouse_window {
                    state.gestures.press(*name, window, serial, Instant::now());
                }
                selection::shared().input(
                    state.drag.device(*name),
                    state.primary_selection.device(*name),
                    serial,
                );
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, u32> for State {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let entered = if let wl_keyboard::Event::Enter { ref surface, .. } = event {
            state.window(surface)
        } else {
            None
        };
        let Some(seat) = state.seats.get_mut(name) else {
            return;
        };
        match event {
            wl_keyboard::Event::Enter { serial, .. } => {
                seat.key_window = entered;
                selection::shared().input(
                    state.drag.device(*name),
                    state.primary_selection.device(*name),
                    serial,
                );
            }
            wl_keyboard::Event::Leave { .. } => seat.key_window = None,
            wl_keyboard::Event::Key {
                serial,
                state: WEnum::Value(wl_keyboard::KeyState::Pressed),
                ..
            } => {
                if let Some(window) = seat.key_window {
                    state.gestures.press(*name, window, serial, Instant::now());
                }
                selection::shared().input(
                    state.drag.device(*name),
                    state.primary_selection.device(*name),
                    serial,
                );
            }
            // Dropping Keymap closes its owned descriptor; no text is read.
            _ => {}
        }
    }
}

impl Dispatch<xdg_activation_v1::XdgActivationV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &xdg_activation_v1::XdgActivationV1,
        _: xdg_activation_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<xdg_activation_token_v1::XdgActivationTokenV1, u64> for State {
    fn event(
        state: &mut Self,
        _: &xdg_activation_token_v1::XdgActivationTokenV1,
        event: xdg_activation_token_v1::Event,
        id: &u64,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token } = event
            && let Some(request) = state.pending.get_mut(id)
        {
            request.ready = Some(token);
        }
    }
}

impl Dispatch<zxdg_exporter_v2::ZxdgExporterV2, ()> for State {
    fn event(
        _: &mut Self,
        _: &zxdg_exporter_v2::ZxdgExporterV2,
        _: zxdg_exporter_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zxdg_exported_v2::ZxdgExportedV2, u64> for State {
    fn event(
        state: &mut Self,
        _: &zxdg_exported_v2::ZxdgExportedV2,
        event: zxdg_exported_v2::Event,
        id: &u64,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_exported_v2::Event::Handle { handle } = event
            && let Some(exported) = state.exported_parents.get_mut(id)
            && let Some(tx) = exported.tx.take()
        {
            let _ = tx.try_send(handle);
        }
    }
}

impl Seat {
    fn destroy(self) {
        if let Some(pointer) = self.pointer
            && pointer.version() >= 3
        {
            pointer.release();
        }
        if let Some(keyboard) = self.keyboard
            && keyboard.version() >= 3
        {
            keyboard.release();
        }
        if self.proxy.version() >= 5 {
            self.proxy.release();
        }
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        selection::shared().close();
        self.state.drag.close();
        self.state.primary_selection.close();
        let _ = self.stop.write_all(&[0]);
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        for (_, request) in std::mem::take(&mut self.state.pending) {
            request.token.destroy();
        }
        for (_, exported) in std::mem::take(&mut self.state.exported_parents) {
            exported.proxy.destroy();
        }
        for (_, seat) in std::mem::take(&mut self.state.seats) {
            seat.destroy();
        }
        if let Some(manager) = self.state.activation.take() {
            manager.destroy();
        }
        if let Some(exporter) = self.state.exporter.take() {
            exporter.destroy();
        }
        let _ = self.connection.flush();
    }
}

impl crate::quick_terminal::portal::ActivationBridge for Bridge {
    type Window = Arc<Window>;
    fn external(&mut self, token: &str, target: &Self::Window) -> bool {
        self.activate_external(token, target)
    }
    fn recent(&mut self, from: u64, source: Self::Window, to: u64, target: Self::Window) -> bool {
        self.activate(from, source, to, target)
    }
    fn without_gesture(&mut self, to: u64, target: Self::Window) -> bool {
        self.activate_without_gesture(to, target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_connection_closes_the_selections_with_the_devices() {
        // A socket no compositor answers is enough to hold protocol objects.
        let (client, _compositor) = UnixStream::pair().unwrap();
        let Ok(connection) = Connection::from_socket(client) else {
            eprintln!("libwayland-client is not installed; skipped");
            return;
        };
        let queue = connection.new_event_queue::<State>();
        let qh = queue.handle();
        let registry = connection.display().get_registry(&qh, ());
        let data: wl_data_device_manager::WlDataDeviceManager = registry.bind(1, 3, &qh, ());
        let primary: primary::Manager = registry.bind(2, 1, &qh, ());
        let selection = selection::Selection::detached();
        selection.attach(connection.clone(), qh);
        selection.set_manager(data.clone());
        selection.set_primary_manager(primary.clone());
        let mut state = State::default();
        state.drag.data_manager = Some(data);
        state.primary_selection.manager = Some(primary);
        assert!(selection.available() && selection.primary_available());

        state.disconnect(&selection);
        assert!(
            !selection.primary_available(),
            "PRIMARY must fall back once the bridge cannot serve it"
        );
        assert!(!selection.available(), "and so must CLIPBOARD writes");
        assert!(state.primary_selection.manager.is_none());
        // A second failed dispatch finds nothing left to close.
        state.disconnect(&selection);
        assert!(!selection.primary_available());
    }
}
