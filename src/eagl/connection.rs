//! Represents the connection to the iOS window server.
//!
//! Connection types are zero-sized on iOS for the same reason they are on
//! macOS: the system APIs manage the window server connection for us.

use super::device::{Adapter, Device, NativeDevice};
use super::ffi::CAEAGLLayer;
use super::surface::NativeWidget;
use crate::Error;
use crate::GLApi;

use euclid::default::Size2D;
use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_ui_kit::UIView;

use std::os::raw::c_void;

/// A no-op connection.
///
/// Connections to the window server are implicit on iOS, so this is a zero-sized type.
#[derive(Clone)]
pub struct Connection;

/// An empty placeholder for native connections.
///
/// Connections to the window server are implicit on iOS, so this is a zero-sized type.
#[derive(Clone)]
pub struct NativeConnection;

impl Connection {
    /// Connects to the default display.
    #[inline]
    pub fn new() -> Result<Connection, Error> {
        Ok(Connection)
    }

    /// An alias for `Connection::new()`, present for consistency with other backends.
    #[inline]
    pub unsafe fn from_native_connection(_: NativeConnection) -> Result<Connection, Error> {
        Connection::new()
    }

    /// Returns the underlying native connection.
    #[inline]
    pub fn native_connection(&self) -> NativeConnection {
        NativeConnection
    }

    /// Returns the OpenGL API flavor that this connection supports (OpenGL or OpenGL ES).
    #[inline]
    pub fn gl_api(&self) -> GLApi {
        GLApi::GLES
    }

    /// Returns the "best" adapter on this system, preferring high-performance hardware adapters.
    ///
    /// This is an alias for `Connection::create_hardware_adapter()`.
    #[inline]
    pub fn create_adapter(&self) -> Result<Adapter, Error> {
        self.create_hardware_adapter()
    }

    /// Returns the "best" adapter on this system, preferring high-performance hardware adapters.
    ///
    /// iOS devices have exactly one GPU, so every flavour of this call returns the same adapter.
    #[inline]
    pub fn create_hardware_adapter(&self) -> Result<Adapter, Error> {
        Ok(Adapter)
    }

    /// Returns the "best" adapter on this system, preferring low-power hardware adapters.
    #[inline]
    pub fn create_low_power_adapter(&self) -> Result<Adapter, Error> {
        Ok(Adapter)
    }

    /// Returns the "best" adapter on this system, preferring software adapters.
    ///
    /// There is no software renderer on iOS, so this returns the hardware adapter.
    #[inline]
    pub fn create_software_adapter(&self) -> Result<Adapter, Error> {
        Ok(Adapter)
    }

    /// Opens the hardware device corresponding to the given adapter.
    ///
    /// Device handles are local to a single thread.
    #[inline]
    pub fn create_device(&self, adapter: &Adapter) -> Result<Device, Error> {
        Device::new(adapter.clone())
    }

    /// An alias for `connection.create_device()` with the default adapter.
    #[inline]
    pub unsafe fn create_device_from_native_device(
        &self,
        _: NativeDevice,
    ) -> Result<Device, Error> {
        self.create_device(&self.create_adapter()?)
    }

    /// Opens the display connection corresponding to the given `RawDisplayHandle`.
    #[cfg(feature = "sm-raw-window-handle-05")]
    pub fn from_raw_display_handle(_: rwh_05::RawDisplayHandle) -> Result<Connection, Error> {
        Connection::new()
    }

    /// Opens the display connection corresponding to the given `DisplayHandle`.
    #[cfg(feature = "sm-raw-window-handle-06")]
    pub fn from_display_handle(_: rwh_06::DisplayHandle) -> Result<Connection, Error> {
        Connection::new()
    }

    /// Creates a native widget from a raw pointer to a `UIView`.
    ///
    /// # Safety
    ///
    /// `raw` must be a valid `UIView`, and this must be called on the main thread.
    pub unsafe fn create_native_widget_from_ptr(
        &self,
        raw: *mut c_void,
        _size: Size2D<i32>,
    ) -> NativeWidget {
        let mtm = MainThreadMarker::new().expect("UIView is only usable on the main thread");
        // SAFETY: Validity of the `UIView` is upheld by the caller.
        let view: Retained<UIView> = unsafe { Retained::retain(raw.cast()) }
            .expect("null UIView passed to create_native_widget_from_ptr");
        install_eagl_layer(view, mtm)
    }

    /// Create a native widget type from the given `RawWindowHandle`.
    #[cfg(feature = "sm-raw-window-handle-05")]
    #[inline]
    pub fn create_native_widget_from_raw_window_handle(
        &self,
        raw_handle: rwh_05::RawWindowHandle,
        _size: Size2D<i32>,
    ) -> Result<NativeWidget, Error> {
        use objc2::Message;
        use rwh_05::RawWindowHandle::UiKit;

        match raw_handle {
            UiKit(handle) => {
                let mtm =
                    MainThreadMarker::new().ok_or(Error::IncompatibleNativeWidget)?;
                // SAFETY: The pointer is valid for as long as the handle is,
                // and we just checked that we're on the main thread.
                let view = unsafe { handle.ui_view.cast::<UIView>().as_ref() }
                    .ok_or(Error::IncompatibleNativeWidget)?;
                Ok(install_eagl_layer(view.retain(), mtm))
            }
            _ => Err(Error::IncompatibleNativeWidget),
        }
    }

    /// Create a native widget type from the given `WindowHandle`.
    #[cfg(feature = "sm-raw-window-handle-06")]
    #[inline]
    pub fn create_native_widget_from_window_handle(
        &self,
        handle: rwh_06::WindowHandle,
        _size: Size2D<i32>,
    ) -> Result<NativeWidget, Error> {
        use objc2::Message;
        use rwh_06::RawWindowHandle::UiKit;

        match handle.as_raw() {
            UiKit(handle) => {
                let mtm =
                    MainThreadMarker::new().ok_or(Error::IncompatibleNativeWidget)?;
                // SAFETY: The pointer is valid for as long as the handle is,
                // and we just checked that we're on the main thread.
                let view = unsafe { handle.ui_view.cast::<UIView>().as_ref() };
                Ok(install_eagl_layer(view.retain(), mtm))
            }
            _ => Err(Error::IncompatibleNativeWidget),
        }
    }
}

/// Adds the `CAEAGLLayer` that widget surfaces render through as a sublayer of
/// the view's own layer.
///
/// It has to be a `CAEAGLLayer` specifically — that is the only `EAGLDrawable`
/// iOS has — and it has to be created here rather than at surface-creation
/// time, because touching a view's layer tree off the main thread is not
/// allowed and `create_surface` has no main-thread guarantee.
fn install_eagl_layer(view: Retained<UIView>, _mtm: MainThreadMarker) -> NativeWidget {
    let bounds = view.bounds();
    let scale = view.contentScaleFactor();

    let layer = CAEAGLLayer::new();
    layer.setFrame(CGRect::new(
        CGPoint::ZERO,
        CGSize::new(bounds.size.width, bounds.size.height),
    ));
    layer.setContentsScale(scale);
    // A non-opaque drawable costs a composite pass per frame and buys nothing
    // for a browser window.
    layer.setOpaque(true);

    view.layer().addSublayer(&layer);

    NativeWidget { view, layer }
}

impl NativeConnection {
    /// Returns the current native connection.
    ///
    /// This is a no-op on iOS, because window server connections are implicit in the platform
    /// APIs.
    #[inline]
    pub fn current() -> Result<NativeConnection, Error> {
        Ok(NativeConnection)
    }
}
