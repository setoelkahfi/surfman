//! Bindings to Apple's OpenGL ES implementation on iOS.
//!
//! The shape mirrors `crate::cgl`, but the two on-screen paths are unrelated:
//! CGL scans out an `IOSurface` through a `CALayer`'s `contents`, whereas here
//! a widget surface is a `CAEAGLLayer` whose drawable backs a colour
//! renderbuffer, presented with `-[EAGLContext presentRenderbuffer:]`. That is
//! the only documented way to get GL ES output on screen on iOS.
//!
//! Off-screen surfaces stay `IOSurface`-backed, so they can still be shared
//! between contexts and threads. Since iOS has no `CGLTexImageIOSurface2D`, the
//! surface is wrapped in a `CVPixelBuffer` and bound to a `GL_TEXTURE_2D`
//! through a `CVOpenGLESTextureCache` owned by the context.

pub mod connection;
pub mod context;
pub mod device;
pub mod surface;

mod error;
mod ffi;

crate::implement_interfaces!();
