//! Surface management for iOS.
//!
//! The two surface kinds have almost nothing in common here.
//!
//! A *generic* surface is an `IOSurface`, exactly as on macOS, so it can still
//! be handed to another context or another thread. It reaches GL through a
//! `CVPixelBuffer` and the owning context's `CVOpenGLESTextureCache`, because
//! iOS has no `CGLTexImageIOSurface2D`.
//!
//! A *widget* surface is not an `IOSurface` at all. It is a `CAEAGLLayer`
//! drawable attached to a colour renderbuffer, which is the only documented way
//! to put GL ES output on screen on iOS. That is also why widget surfaces here
//! cannot be wrapped in a `SurfaceTexture`: there is no shareable buffer to
//! wrap, only a renderbuffer owned by the presenting context.

use super::ffi::{CAEAGLLayer, CVOpenGLESTexture};
use crate::context::ContextID;
use crate::renderbuffers::Renderbuffers;
use crate::SurfaceID;

use euclid::default::Size2D;
use glow::{Renderbuffer, Texture};
use objc2::rc::Retained;
use objc2_core_foundation::CFRetained;
use objc2_core_video::CVPixelBuffer;
use objc2_io_surface::IOSurfaceRef;
use objc2_ui_kit::UIView;

use std::fmt::{self, Debug, Formatter};
use std::marker::PhantomData;
use std::thread;

/// Represents a hardware buffer of pixels that can be rendered to via the CPU or GPU and either
/// displayed in a native widget or bound to a texture for reading.
///
/// Surfaces come in two varieties: generic and widget surfaces. Generic surfaces can be bound to a
/// texture but cannot be displayed in a widget (without using other APIs such as Core Animation).
/// Widget surfaces are the opposite: they can be displayed in a widget but not bound to a texture.
///
/// Surfaces are specific to a given context and cannot be rendered to from any context other than
/// the one they were created with. However, generic surfaces can be *read* from any context on any
/// thread (as long as that context shares the same adapter and connection), by wrapping them in a
/// `SurfaceTexture`.
///
/// Surfaces must be destroyed with the `destroy_surface()` method, or a panic will occur.
pub struct Surface {
    pub(crate) size: Size2D<i32>,
    pub(crate) context_id: ContextID,
    pub(crate) destroyed: bool,
    pub(crate) framebuffer_object: Option<glow::Framebuffer>,
    pub(crate) renderbuffers: Renderbuffers,
    pub(crate) kind: SurfaceKind,
}

pub(crate) enum SurfaceKind {
    Generic(GenericSurface),
    Widget(WidgetSurface),
}

/// An off-screen `IOSurface`, reachable from GL through the texture cache.
pub(crate) struct GenericSurface {
    pub(crate) io_surface: CFRetained<IOSurfaceRef>,
    /// The `CVPixelBuffer` view of `io_surface`. `CVOpenGLESTextureCache` takes
    /// a `CVImageBuffer`, not an `IOSurface`, so this wrapper is what actually
    /// gets handed to it.
    pub(crate) pixel_buffer: CFRetained<CVPixelBuffer>,
    /// Owns `texture_object`. The cache invalidates the GL name as soon as the
    /// last reference to the `CVOpenGLESTexture` goes away, so this has to be
    /// kept alive for exactly as long as the texture is used.
    pub(crate) cv_texture: Option<CFRetained<CVOpenGLESTexture>>,
    pub(crate) texture_object: Option<Texture>,
}

/// An on-screen `CAEAGLLayer` drawable.
pub(crate) struct WidgetSurface {
    /// Retained so the layer stays in a live layer tree for the surface's life.
    #[allow(dead_code)]
    pub(crate) view: Retained<UIView>,
    pub(crate) layer: Retained<CAEAGLLayer>,
    pub(crate) color_renderbuffer: Option<Renderbuffer>,
}

/// Represents an OpenGL ES texture that wraps a surface.
///
/// Reading from the associated OpenGL texture reads from the surface. It is undefined behavior to
/// write to such a texture (e.g. by binding it to a framebuffer and rendering to that
/// framebuffer).
///
/// Surface textures are local to a context, but that context does not have to be the same context
/// as that associated with the underlying surface. The texture must be destroyed with the
/// `destroy_surface_texture()` method, or a panic will occur.
pub struct SurfaceTexture {
    pub(crate) surface: Surface,
    /// As in `GenericSurface`, this owns `texture_object`.
    pub(crate) cv_texture: Option<CFRetained<CVOpenGLESTexture>>,
    pub(crate) texture_object: Option<Texture>,
    pub(crate) phantom: PhantomData<*const ()>,
}

/// A wrapper around an `IOSurfaceRef`.
#[derive(Clone)]
pub struct NativeSurface(pub CFRetained<IOSurfaceRef>);

/// A native widget on iOS.
///
/// This is a `UIView` plus the `CAEAGLLayer` that `surfman` installed in it.
/// The layer is created up front, on the main thread, because `create_surface`
/// makes no main-thread guarantee and mutating a view's layer tree off the main
/// thread is not allowed.
#[derive(Clone)]
pub struct NativeWidget {
    /// The `UIView` object.
    pub view: Retained<UIView>,
    /// The `CAEAGLLayer` that widget surfaces render through.
    pub layer: Retained<CAEAGLLayer>,
}

// SAFETY: A generic surface is just an `IOSurface` and its CoreVideo wrappers,
// all of which are thread-safe. A widget surface holds UIKit objects, but it is
// pinned to the context that created it and is never handed to another thread
// by `surfman` itself.
unsafe impl Send for Surface {}

impl Debug for Surface {
    fn fmt(&self, formatter: &mut Formatter) -> fmt::Result {
        write!(formatter, "Surface({:x})", self.id().0)
    }
}

impl Debug for SurfaceTexture {
    fn fmt(&self, f: &mut Formatter) -> Result<(), fmt::Error> {
        write!(f, "SurfaceTexture({:?})", self.surface)
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        if !self.destroyed && !thread::panicking() {
            panic!("Should have destroyed the surface first with `destroy_surface()`!")
        }
    }
}

impl Surface {
    #[inline]
    pub(crate) fn id(&self) -> SurfaceID {
        match self.kind {
            SurfaceKind::Generic(ref generic) => {
                SurfaceID(&*generic.io_surface as *const IOSurfaceRef as usize)
            }
            // A widget surface has no shareable buffer, so the layer stands in
            // as the stable per-surface identity.
            SurfaceKind::Widget(ref widget) => {
                SurfaceID(Retained::as_ptr(&widget.layer) as usize)
            }
        }
    }

    #[inline]
    pub(crate) fn generic(&self) -> Option<&GenericSurface> {
        match self.kind {
            SurfaceKind::Generic(ref generic) => Some(generic),
            SurfaceKind::Widget(_) => None,
        }
    }
}
