//! Wrapper for EAGL contexts.

use super::ffi::{CVOpenGLESTextureCache, EAGLContext, EAGLRenderingAPI};
use super::surface::Surface;
use crate::context::{ContextAttributeFlags, ContextID};
use crate::surface::Framebuffer;
use crate::{Error, GLVersion, Gl};

use objc2::rc::Retained;
use objc2_core_foundation::CFRetained;

use std::rc::Rc;
use std::thread;

/// Represents an OpenGL ES rendering context.
///
/// A context allows you to issue rendering commands to a surface. When initially created, a
/// context has no attached surface, so rendering commands will fail or be ignored. Typically, you
/// attach a surface to the context before rendering.
///
/// Contexts take ownership of the surfaces attached to them. In order to mutate a surface in any
/// way other than rendering to it (e.g. presenting it to a window, which causes a buffer swap), it
/// must first be detached from its context. Each surface is associated with a single context upon
/// creation and may not be rendered to from any other context. However, you can wrap a surface in
/// a surface texture, which allows the surface to be read from another context.
///
/// OpenGL objects may not be shared across contexts directly, but surface textures effectively
/// allow for sharing of texture data. Contexts are local to a single thread and device.
///
/// A context must be explicitly destroyed with `destroy_context()`, or a panic will occur.
pub struct Context {
    pub(crate) eagl_context: Option<Retained<EAGLContext>>,
    /// Maps `IOSurface`-backed `CVPixelBuffer`s onto GL textures for this
    /// context. Created lazily, because a context that only ever renders to a
    /// widget surface never needs one.
    pub(crate) texture_cache: Option<CFRetained<CVOpenGLESTextureCache>>,
    pub(crate) id: ContextID,
    pub(crate) framebuffer: Framebuffer<Surface, ()>,
    pub(crate) gl: Rc<Gl>,
    /// EAGL cannot be asked what a context was created with beyond its API
    /// version, so the descriptor is carried rather than queried.
    pub(crate) descriptor: ContextDescriptor,
}

/// Wraps a native `EAGLContext`.
#[derive(Clone)]
pub struct NativeContext(pub Retained<EAGLContext>);

impl Drop for Context {
    #[inline]
    fn drop(&mut self) {
        if self.eagl_context.is_some() && !thread::panicking() {
            panic!("Contexts must be destroyed explicitly with `destroy_context`!")
        }
    }
}

/// Options that control OpenGL ES rendering.
///
/// EAGL has no pixel format object, so unlike CGL this is plain data. The
/// renderbuffer formats it describes are chosen when a surface is created, not
/// when the context is.
#[derive(Clone, Debug)]
pub struct ContextDescriptor {
    pub(crate) api: EAGLRenderingAPI,
    pub(crate) flags: ContextAttributeFlags,
    pub(crate) version: GLVersion,
}

#[must_use]
pub(crate) struct CurrentContextGuard {
    old_context: Option<Retained<EAGLContext>>,
}

impl Drop for CurrentContextGuard {
    fn drop(&mut self) {
        EAGLContext::setCurrentContext(self.old_context.as_deref());
    }
}

impl CurrentContextGuard {
    pub(crate) fn new() -> CurrentContextGuard {
        CurrentContextGuard {
            old_context: EAGLContext::currentContext(),
        }
    }
}

impl NativeContext {
    /// Returns the current context, wrapped as a `NativeContext`.
    ///
    /// If there is no current context, this returns a `NoCurrentContext` error.
    #[inline]
    pub fn current() -> Result<NativeContext, Error> {
        match EAGLContext::currentContext() {
            Some(context) => Ok(NativeContext(context)),
            None => Err(Error::NoCurrentContext),
        }
    }
}
