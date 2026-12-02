//! Where the pointer is while winit delivers a file drag to the main window.
//!
//! winit 0.30 reports `HoveredFile` and `DroppedFile` with no position on
//! every platform, and the window gets no `CursorMoved` while another
//! application drives the drag. The drop overlay has two zones and the
//! status bar's drive buttons as targets, so it needs that position: this
//! asks the platform for it directly. AppKit's window mouse location, Win32
//! `GetCursorPos` and Xlib `XQueryPointer` all answer outside the event
//! stream, and each is turned into the frame `CursorMoved` uses: physical
//! pixels from the top-left of the window's content area.
//!
//! Native Wayland drops arrive through Copperline's own data device
//! (wayland_data.rs), whose enter and motion events carry the position; a
//! Wayland client has no way to ask for it otherwise, so a Wayland window
//! gets no query here.
//!
//! TODO: remove this module once winit 0.31's positional drag events reach
//! Copperline through egui-winit.

use winit::dpi::PhysicalPosition;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

/// A way to ask where the pointer is, for one window system.
pub(super) struct DragPointer {
    #[cfg(any(
        target_os = "linux",
        target_os = "dragonfly",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd"
    ))]
    xlib: x11_dl::xlib::Xlib,
}

impl DragPointer {
    /// A query for `window`, or None when its window system cannot answer
    /// one (native Wayland, which reports positions in its drag events).
    pub(super) fn new(window: &Window) -> Option<Self> {
        let handle = window.window_handle().ok()?.as_raw();
        match handle {
            #[cfg(target_os = "macos")]
            RawWindowHandle::AppKit(_) => Some(Self {}),
            #[cfg(target_os = "windows")]
            RawWindowHandle::Win32(_) => Some(Self {}),
            #[cfg(any(
                target_os = "linux",
                target_os = "dragonfly",
                target_os = "freebsd",
                target_os = "netbsd",
                target_os = "openbsd"
            ))]
            RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_) => {
                match x11_dl::xlib::Xlib::open() {
                    Ok(xlib) => Some(Self { xlib }),
                    Err(e) => {
                        log::warn!("drop zones: libX11 would not load ({e}); drops insert");
                        None
                    }
                }
            }
            _ => None,
        }
    }

    /// The pointer relative to `window`'s content area, in physical
    /// pixels. It may lie outside the window. None when the platform
    /// would not say.
    pub(super) fn position(&self, window: &Window) -> Option<PhysicalPosition<f64>> {
        let handle = window.window_handle().ok()?.as_raw();
        self.query(window, handle)
    }

    #[cfg(target_os = "macos")]
    fn query(&self, window: &Window, handle: RawWindowHandle) -> Option<PhysicalPosition<f64>> {
        use objc2_app_kit::NSView;
        let RawWindowHandle::AppKit(handle) = handle else {
            return None;
        };
        // SAFETY: the handle is winit's live content view, and this runs on
        // the main thread, which owns it, while the window is alive.
        let view: &NSView = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
        let ns_window = view.window()?;
        let in_window = ns_window.mouseLocationOutsideOfEventStream();
        // winit's content view is flipped, so its own coordinates already
        // run down from the top-left, as `CursorMoved` reports them.
        let in_view = view.convertPoint_fromView(in_window, None);
        let scale = window.scale_factor();
        Some(PhysicalPosition::new(in_view.x * scale, in_view.y * scale))
    }

    #[cfg(target_os = "windows")]
    fn query(&self, _window: &Window, handle: RawWindowHandle) -> Option<PhysicalPosition<f64>> {
        use windows_sys::Win32::Foundation::{HWND, POINT};
        use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
        use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
        let RawWindowHandle::Win32(handle) = handle else {
            return None;
        };
        let hwnd = handle.hwnd.get() as HWND;
        let mut point = POINT { x: 0, y: 0 };
        // SAFETY: `point` is a valid out-parameter for both calls, and
        // `hwnd` is the live window winit created. The process is
        // per-monitor DPI aware (winit's default), so both answer in
        // physical pixels, as `CursorMoved` does.
        let ok = unsafe { GetCursorPos(&mut point) != 0 && ScreenToClient(hwnd, &mut point) != 0 };
        ok.then(|| PhysicalPosition::new(f64::from(point.x), f64::from(point.y)))
    }

    #[cfg(any(
        target_os = "linux",
        target_os = "dragonfly",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd"
    ))]
    fn query(&self, window: &Window, handle: RawWindowHandle) -> Option<PhysicalPosition<f64>> {
        use winit::raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
        let xlib = &self.xlib;
        let xwindow = match handle {
            RawWindowHandle::Xlib(handle) => handle.window,
            // XQueryPointer takes the native width (c_ulong), which is
            // 32 bits on a 32-bit target.
            RawWindowHandle::Xcb(handle) => std::os::raw::c_ulong::from(handle.window.get()),
            _ => return None,
        };
        let display = match window.display_handle().ok()?.as_raw() {
            RawDisplayHandle::Xlib(handle) => handle.display?.as_ptr().cast(),
            _ => return None,
        };
        let (mut root, mut child) = (0, 0);
        let (mut root_x, mut root_y, mut x, mut y) = (0, 0, 0, 0);
        let mut mask = 0;
        // SAFETY: `display` is winit's own open connection and `xwindow` its
        // live window; the call runs on the event-loop thread that uses that
        // connection, and every out-parameter is a valid local. A drag
        // source's pointer grab does not stop the query answering.
        let same_screen = unsafe {
            (xlib.XQueryPointer)(
                display,
                xwindow,
                &mut root,
                &mut child,
                &mut root_x,
                &mut root_y,
                &mut x,
                &mut y,
                &mut mask,
            )
        };
        (same_screen != 0).then(|| PhysicalPosition::new(f64::from(x), f64::from(y)))
    }

    #[cfg(not(any(
        target_os = "macos",
        target_os = "windows",
        target_os = "linux",
        target_os = "dragonfly",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd"
    )))]
    fn query(&self, _window: &Window, _handle: RawWindowHandle) -> Option<PhysicalPosition<f64>> {
        None
    }
}
