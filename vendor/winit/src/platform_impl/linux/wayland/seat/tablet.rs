//! Pens and other tablet tools from `zwp_tablet_manager_v2`.
//!
//! SolidCraft: whole file. A compositor sends a pen's input only through this protocol: KWin
//! (since Plasma 6.3) and Mutter don't turn it into pointer events for a client that doesn't
//! bind it, so without this a pen can't click, drag or use its buttons on native Wayland.
//! Each tool event becomes a [`WindowEvent::TabletTool`] with the tool's kind, pressure and
//! tilt, followed by the pointer event a mouse would have sent (tip as left, first barrel
//! button as right, second as middle), because once we bind the protocol nobody else emulates
//! the mouse for us.
//! Backport of rust-windowing/winit#4318 (`winit-wayland/src/types/wp_tablet_input_v2.rs`),
//! which is only in winit 0.31; eframe 0.37 still needs winit 0.30. The types match 0.31's.
//! Two things differ from 0.31 on purpose: BTN_STYLUS is the barrel button, not the tip
//! (rust-windowing/winit#4851), and the tool gets a cursor.

use std::sync::{Mutex, MutexGuard, PoisonError};

use sctk::reexports::client::globals::{BindError, GlobalList};
use sctk::reexports::client::protocol::wl_seat::WlSeat;
use sctk::reexports::client::protocol::wl_surface::WlSurface;
use sctk::reexports::client::{
    delegate_dispatch, event_created_child, Connection, Dispatch, Proxy, QueueHandle, WEnum,
};
use sctk::reexports::protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{
    Shape, WpCursorShapeDeviceV1,
};
use sctk::reexports::protocols::wp::cursor_shape::v1::client::wp_cursor_shape_manager_v1::WpCursorShapeManagerV1;
use sctk::reexports::protocols::wp::tablet::zv2::client::zwp_tablet_manager_v2::ZwpTabletManagerV2;
use sctk::reexports::protocols::wp::tablet::zv2::client::zwp_tablet_pad_group_v2::{
    self, ZwpTabletPadGroupV2,
};
use sctk::reexports::protocols::wp::tablet::zv2::client::zwp_tablet_pad_ring_v2::ZwpTabletPadRingV2;
use sctk::reexports::protocols::wp::tablet::zv2::client::zwp_tablet_pad_strip_v2::ZwpTabletPadStripV2;
use sctk::reexports::protocols::wp::tablet::zv2::client::zwp_tablet_pad_v2::{
    self, ZwpTabletPadV2,
};
use sctk::reexports::protocols::wp::tablet::zv2::client::zwp_tablet_seat_v2::{
    self, ZwpTabletSeatV2,
};
use sctk::reexports::protocols::wp::tablet::zv2::client::zwp_tablet_tool_v2::{
    ButtonState, Event as ToolEvent, Type as ToolType, ZwpTabletToolV2,
};
use sctk::reexports::protocols::wp::tablet::zv2::client::zwp_tablet_v2::ZwpTabletV2;

use sctk::globals::GlobalData;

use crate::dpi::LogicalPosition;
use crate::event::{
    ElementState, Force, MouseButton, TabletToolButton, TabletToolData, TabletToolEvent,
    TabletToolKind, TabletToolTilt, WindowEvent,
};
use crate::platform_impl::wayland::state::WinitState;
use crate::platform_impl::wayland::{self, make_wid, WindowId};
use crate::window::CursorIcon;

/// The `zwp_tablet_manager_v2` global, bound when the compositor has it.
pub struct TabletState {
    manager: ZwpTabletManagerV2,

    /// Gives a tool its cursor. A tool has a cursor of its own, apart from the pointer's.
    // shortcut: without wp_cursor_shape_manager_v1 the tool has no cursor; draw one on a
    // surface with zwp_tablet_tool_v2.set_cursor if a compositor turns up that needs it.
    cursor_shape: Option<WpCursorShapeManagerV1>,
}

impl TabletState {
    /// Bind the tablet manager global.
    pub fn new(
        globals: &GlobalList,
        queue_handle: &QueueHandle<WinitState>,
    ) -> Result<Self, BindError> {
        // Version 1, as winit 0.31 does: version 2 only adds pad dials, which we don't read.
        Ok(Self {
            manager: globals.bind(queue_handle, 1..=1, GlobalData)?,
            cursor_shape: globals.bind(queue_handle, 1..=1, GlobalData).ok(),
        })
    }

    /// Report the tools of `seat` as window events.
    pub fn get_tablet_seat(
        &self,
        seat: &WlSeat,
        queue_handle: &QueueHandle<WinitState>,
    ) -> ZwpTabletSeatV2 {
        self.manager.get_tablet_seat(seat, queue_handle, GlobalData)
    }
}

/// What one tool has reported, kept between its frames.
#[derive(Debug, Default)]
pub struct TabletToolState {
    inner: Mutex<TabletToolStateInner>,
}

#[derive(Debug, Default)]
struct TabletToolStateInner {
    kind: TabletToolKind,
    data: TabletToolData,

    /// What the tool did since its last `frame`, in order.
    pending: Vec<Pending>,

    /// The window the tool is over.
    window_id: Option<WindowId>,

    /// Where it is on that window's surface, in logical pixels.
    position: (f64, f64),

    /// The serial of the proximity that put it there, which setting its cursor needs.
    enter_serial: u32,

    shape_device: Option<WpCursorShapeDeviceV1>,

    /// The cursor the tool shows now (`Some(None)` is hidden), so it is set only on a change.
    cursor: Option<Option<CursorIcon>>,
}

#[derive(Debug)]
enum Pending {
    Enter { serial: u32, surface: WlSurface },
    Left,
    Moved,
    Button { button: TabletToolButton, state: ElementState },
}

impl TabletToolState {
    fn lock(&self) -> MutexGuard<'_, TabletToolStateInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The button a `zwp_tablet_tool_v2.button` code is (the codes are Linux input event codes).
fn tool_button(code: u32) -> TabletToolButton {
    match code {
        // BTN_STYLUS, BTN_STYLUS2, BTN_STYLUS3.
        0x14b => TabletToolButton::Barrel,
        0x14c => TabletToolButton::Other(1),
        0x149 => TabletToolButton::Other(2),
        code => TabletToolButton::Other(u16::try_from(code).unwrap_or(u16::MAX)),
    }
}

/// The mouse button a tool's button stands in for, as in winit 0.31's
/// `From<TabletToolButton> for Option<MouseButton>`.
fn mouse_button(button: TabletToolButton) -> Option<MouseButton> {
    Some(match button {
        TabletToolButton::Contact => MouseButton::Left,
        TabletToolButton::Barrel => MouseButton::Right,
        TabletToolButton::Other(1) => MouseButton::Middle,
        TabletToolButton::Other(3) => MouseButton::Back,
        TabletToolButton::Other(4) => MouseButton::Forward,
        TabletToolButton::Other(_) => return None,
    })
}

/// The protocol's pressure, 0 to 65535, as a force from 0 to 1.
fn force(pressure: u32) -> Force {
    Force::Normalized(f64::from(pressure.min(65535)) / 65535.0)
}

/// The protocol's tilt in degrees. A value that isn't a number reads as upright.
fn tilt(x: f64, y: f64) -> TabletToolTilt {
    let degrees = |v: f64| if v.is_finite() { v.clamp(-90.0, 90.0).round() as i8 } else { 0 };
    TabletToolTilt { x: degrees(x), y: degrees(y) }
}

/// The protocol's rotation in degrees clockwise, as 0 to 359.
fn twist(degrees: f64) -> Option<u16> {
    degrees.is_finite().then(|| degrees.rem_euclid(360.0) as u16 % 360)
}

/// The protocol's slider position, -65535 to 65535, as -1 to 1.
fn slider(position: i32) -> f32 {
    position.clamp(-65535, 65535) as f32 / 65535.0
}

fn shape_of(icon: CursorIcon) -> Shape {
    match icon {
        CursorIcon::ContextMenu => Shape::ContextMenu,
        CursorIcon::Help => Shape::Help,
        CursorIcon::Pointer => Shape::Pointer,
        CursorIcon::Progress => Shape::Progress,
        CursorIcon::Wait => Shape::Wait,
        CursorIcon::Cell => Shape::Cell,
        CursorIcon::Crosshair => Shape::Crosshair,
        CursorIcon::Text => Shape::Text,
        CursorIcon::VerticalText => Shape::VerticalText,
        CursorIcon::Alias => Shape::Alias,
        CursorIcon::Copy => Shape::Copy,
        CursorIcon::Move => Shape::Move,
        CursorIcon::NoDrop => Shape::NoDrop,
        CursorIcon::NotAllowed => Shape::NotAllowed,
        CursorIcon::Grab => Shape::Grab,
        CursorIcon::Grabbing => Shape::Grabbing,
        CursorIcon::EResize => Shape::EResize,
        CursorIcon::NResize => Shape::NResize,
        CursorIcon::NeResize => Shape::NeResize,
        CursorIcon::NwResize => Shape::NwResize,
        CursorIcon::SResize => Shape::SResize,
        CursorIcon::SeResize => Shape::SeResize,
        CursorIcon::SwResize => Shape::SwResize,
        CursorIcon::WResize => Shape::WResize,
        CursorIcon::EwResize => Shape::EwResize,
        CursorIcon::NsResize => Shape::NsResize,
        CursorIcon::NeswResize => Shape::NeswResize,
        CursorIcon::NwseResize => Shape::NwseResize,
        CursorIcon::ColResize => Shape::ColResize,
        CursorIcon::RowResize => Shape::RowResize,
        CursorIcon::AllScroll => Shape::AllScroll,
        CursorIcon::ZoomIn => Shape::ZoomIn,
        CursorIcon::ZoomOut => Shape::ZoomOut,
        _ => Shape::Default,
    }
}

/// `SOLIDCRAFT_PEN_LOG=1` prints what each tool reports to stderr, for testing a pen.
fn pen_log() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("SOLIDCRAFT_PEN_LOG").is_some())
}

impl Dispatch<ZwpTabletToolV2, TabletToolState, WinitState> for TabletState {
    fn event(
        state: &mut WinitState,
        tool: &ZwpTabletToolV2,
        event: ToolEvent,
        data: &TabletToolState,
        _conn: &Connection,
        queue_handle: &QueueHandle<WinitState>,
    ) {
        let mut inner = data.lock();

        match event {
            ToolEvent::Type { tool_type: WEnum::Value(tool_type) } => {
                inner.kind = match tool_type {
                    ToolType::Pen => TabletToolKind::Pen,
                    ToolType::Eraser => TabletToolKind::Eraser,
                    ToolType::Brush => TabletToolKind::Brush,
                    ToolType::Pencil => TabletToolKind::Pencil,
                    ToolType::Airbrush => TabletToolKind::Airbrush,
                    ToolType::Finger => TabletToolKind::Finger,
                    ToolType::Mouse => TabletToolKind::Mouse,
                    ToolType::Lens => TabletToolKind::Lens,
                    _ => return,
                };
            },
            ToolEvent::Removed => {
                if let Some(device) = inner.shape_device.take() {
                    device.destroy();
                }
                tool.destroy();
            },
            ToolEvent::ProximityIn { serial, surface, .. } => {
                inner.pending.push(Pending::Enter { serial, surface });
            },
            ToolEvent::ProximityOut => inner.pending.push(Pending::Left),
            ToolEvent::Down { .. } => inner.pending.push(Pending::Button {
                button: TabletToolButton::Contact,
                state: ElementState::Pressed,
            }),
            ToolEvent::Up => inner.pending.push(Pending::Button {
                button: TabletToolButton::Contact,
                state: ElementState::Released,
            }),
            ToolEvent::Motion { x, y } => {
                if x.is_finite() && y.is_finite() {
                    inner.position = (x, y);
                    inner.pending.push(Pending::Moved);
                }
            },
            ToolEvent::Pressure { pressure } => inner.data.force = Some(force(pressure)),
            ToolEvent::Tilt { tilt_x, tilt_y } => inner.data.tilt = Some(tilt(tilt_x, tilt_y)),
            ToolEvent::Rotation { degrees } => inner.data.twist = twist(degrees),
            ToolEvent::Slider { position } => inner.data.tangential_force = Some(slider(position)),
            ToolEvent::Button { button, state: WEnum::Value(state), .. } => {
                let state = match state {
                    ButtonState::Pressed => ElementState::Pressed,
                    ButtonState::Released => ElementState::Released,
                    _ => return,
                };
                if pen_log() {
                    eprintln!("pen: button 0x{button:x} {state:?}");
                }
                inner.pending.push(Pending::Button { button: tool_button(button), state });
            },
            ToolEvent::Frame { .. } => {
                let cursor_shape = state.tablet.as_ref().and_then(|t| t.cursor_shape.clone());
                inner.frame(state, tool, cursor_shape.as_ref(), queue_handle);
            },
            _ => (),
        }
    }
}

impl TabletToolStateInner {
    /// Send what the tool did since its last frame to the window it is over.
    fn frame(
        &mut self,
        state: &mut WinitState,
        tool: &ZwpTabletToolV2,
        cursor_shape: Option<&WpCursorShapeManagerV1>,
        queue_handle: &QueueHandle<WinitState>,
    ) {
        let device_id =
            crate::event::DeviceId(crate::platform_impl::DeviceId::Wayland(wayland::DeviceId));

        for pending in std::mem::take(&mut self.pending) {
            if let Pending::Enter { serial, surface } = &pending {
                // Only a window of our own takes the tool: a decoration, a subsurface or
                // another client's surface doesn't.
                let window_id = make_wid(surface);
                self.window_id =
                    state.windows.get_mut().contains_key(&window_id).then_some(window_id);
                self.enter_serial = *serial;
                // A new proximity starts without a cursor.
                self.cursor = None;
            }

            let Some(window_id) = self.window_id else {
                continue;
            };
            // The scale is read now, not when the event came in: it can change before `frame`.
            let Some(scale_factor) = state
                .windows
                .get_mut()
                .get(&window_id)
                .map(|window| window.lock().unwrap_or_else(PoisonError::into_inner).scale_factor())
            else {
                self.window_id = None;
                continue;
            };
            let position =
                LogicalPosition::new(self.position.0, self.position.1).to_physical(scale_factor);

            let event = match pending {
                Pending::Enter { .. } => TabletToolEvent::Entered,
                Pending::Left => TabletToolEvent::Left,
                Pending::Moved => TabletToolEvent::Moved,
                Pending::Button { button, state } => TabletToolEvent::Button { button, state },
            };
            if pen_log() && event != TabletToolEvent::Moved {
                eprintln!("pen: {:?} {event:?} at {position:?} {:?}", self.kind, self.data);
            }

            let sink = &mut state.events_sink;
            sink.push_window_event(
                WindowEvent::TabletTool {
                    device_id,
                    kind: self.kind,
                    event,
                    position,
                    data: self.data.clone(),
                },
                window_id,
            );

            // The same thing as a mouse, which is all egui knows.
            match event {
                TabletToolEvent::Entered => {
                    sink.push_window_event(WindowEvent::CursorEntered { device_id }, window_id);
                    sink.push_window_event(
                        WindowEvent::CursorMoved { device_id, position },
                        window_id,
                    );
                },
                TabletToolEvent::Moved => sink
                    .push_window_event(WindowEvent::CursorMoved { device_id, position }, window_id),
                TabletToolEvent::Button { button, state } => {
                    if let Some(button) = mouse_button(button) {
                        sink.push_window_event(
                            WindowEvent::MouseInput { device_id, state, button },
                            window_id,
                        );
                    }
                },
                TabletToolEvent::Left => {
                    sink.push_window_event(WindowEvent::CursorLeft { device_id }, window_id);
                    self.window_id = None;
                    self.data = TabletToolData::default();
                },
            }
        }

        // Show the window's cursor on the tool.
        // shortcut: it follows a cursor change at the tool's next frame, not at once; a pen
        // in range sends frames all the time. Hook WindowState::set_cursor if that shows.
        let Some(wanted) = self.window_id.and_then(|window_id| {
            let windows = state.windows.get_mut();
            let window = windows.get(&window_id)?.lock().unwrap_or_else(PoisonError::into_inner);
            Some(window.tablet_tool_cursor())
        }) else {
            return;
        };
        if self.cursor == Some(wanted) {
            return;
        }
        match (wanted, cursor_shape) {
            (None, _) => tool.set_cursor(self.enter_serial, None, 0, 0),
            (Some(icon), Some(manager)) => self
                .shape_device
                .get_or_insert_with(|| manager.get_tablet_tool_v2(tool, queue_handle, GlobalData))
                .set_shape(self.enter_serial, shape_of(icon)),
            (Some(_), None) => (),
        }
        self.cursor = Some(wanted);
    }
}

impl Dispatch<ZwpTabletSeatV2, GlobalData, WinitState> for TabletState {
    event_created_child!(WinitState, ZwpTabletSeatV2, [
        zwp_tablet_seat_v2::EVT_TABLET_ADDED_OPCODE => (ZwpTabletV2, GlobalData),
        zwp_tablet_seat_v2::EVT_TOOL_ADDED_OPCODE => (ZwpTabletToolV2, TabletToolState::default()),
        zwp_tablet_seat_v2::EVT_PAD_ADDED_OPCODE => (ZwpTabletPadV2, GlobalData),
    ]);

    fn event(
        _: &mut WinitState,
        _: &ZwpTabletSeatV2,
        _: <ZwpTabletSeatV2 as Proxy>::Event,
        _: &GlobalData,
        _: &Connection,
        _: &QueueHandle<WinitState>,
    ) {
        // The tools report for themselves.
    }
}

// Tablets and pads carry nothing we use, but the compositor creates their objects, and an
// object nobody is ready for is a protocol error.
impl Dispatch<ZwpTabletPadV2, GlobalData, WinitState> for TabletState {
    event_created_child!(WinitState, ZwpTabletPadV2, [
        zwp_tablet_pad_v2::EVT_GROUP_OPCODE => (ZwpTabletPadGroupV2, GlobalData),
    ]);

    fn event(
        _: &mut WinitState,
        _: &ZwpTabletPadV2,
        _: <ZwpTabletPadV2 as Proxy>::Event,
        _: &GlobalData,
        _: &Connection,
        _: &QueueHandle<WinitState>,
    ) {
    }
}

impl Dispatch<ZwpTabletPadGroupV2, GlobalData, WinitState> for TabletState {
    event_created_child!(WinitState, ZwpTabletPadGroupV2, [
        zwp_tablet_pad_group_v2::EVT_RING_OPCODE => (ZwpTabletPadRingV2, GlobalData),
        zwp_tablet_pad_group_v2::EVT_STRIP_OPCODE => (ZwpTabletPadStripV2, GlobalData),
    ]);

    fn event(
        _: &mut WinitState,
        _: &ZwpTabletPadGroupV2,
        _: <ZwpTabletPadGroupV2 as Proxy>::Event,
        _: &GlobalData,
        _: &Connection,
        _: &QueueHandle<WinitState>,
    ) {
    }
}

macro_rules! ignore_events {
    ($($interface:ty),*) => {$(
        impl Dispatch<$interface, GlobalData, WinitState> for TabletState {
            fn event(
                _: &mut WinitState,
                _: &$interface,
                _: <$interface as Proxy>::Event,
                _: &GlobalData,
                _: &Connection,
                _: &QueueHandle<WinitState>,
            ) {
            }
        }
        delegate_dispatch!(WinitState: [$interface: GlobalData] => TabletState);
    )*};
}
ignore_events!(ZwpTabletManagerV2, ZwpTabletV2, ZwpTabletPadRingV2, ZwpTabletPadStripV2);

delegate_dispatch!(WinitState: [ZwpTabletSeatV2: GlobalData] => TabletState);
delegate_dispatch!(WinitState: [ZwpTabletPadV2: GlobalData] => TabletState);
delegate_dispatch!(WinitState: [ZwpTabletPadGroupV2: GlobalData] => TabletState);
delegate_dispatch!(WinitState: [ZwpTabletToolV2: TabletToolState] => TabletState);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_barrel_buttons_are_right_and_middle_and_the_tip_is_left() {
        assert_eq!(mouse_button(TabletToolButton::Contact), Some(MouseButton::Left));
        // BTN_STYLUS is the barrel, not the tip (winit 0.31 has it as the tip, winit#4851).
        assert_eq!(tool_button(0x14b), TabletToolButton::Barrel);
        assert_eq!(mouse_button(tool_button(0x14b)), Some(MouseButton::Right));
        assert_eq!(mouse_button(tool_button(0x14c)), Some(MouseButton::Middle));
        // BTN_STYLUS3 and unknown codes reach the pen event but click nothing.
        assert_eq!(mouse_button(tool_button(0x149)), None);
        assert_eq!(mouse_button(tool_button(0x110)), None);
        assert_eq!(tool_button(u32::MAX), TabletToolButton::Other(u16::MAX));
    }

    #[test]
    fn hostile_axis_values_stay_in_range() {
        assert_eq!(force(0), Force::Normalized(0.0));
        assert_eq!(force(65535), Force::Normalized(1.0));
        assert_eq!(force(u32::MAX), Force::Normalized(1.0));

        assert_eq!(tilt(-50.4, 12.6), TabletToolTilt { x: -50, y: 13 });
        assert_eq!(tilt(1e9, -1e9), TabletToolTilt { x: 90, y: -90 });
        assert_eq!(tilt(f64::NAN, f64::INFINITY), TabletToolTilt { x: 0, y: 0 });

        assert_eq!(twist(359.9), Some(359));
        assert_eq!(twist(-90.0), Some(270));
        assert_eq!(twist(720.0), Some(0));
        assert_eq!(twist(f64::NAN), None);

        assert_eq!(slider(i32::MIN), -1.0);
        assert_eq!(slider(65535), 1.0);
    }
}
