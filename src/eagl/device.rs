//! A handle to the device. (This is a no-op, because handles are implicit in EAGL.)

use super::connection::Connection;
use super::context::{Context, ContextDescriptor, CurrentContextGuard, NativeContext};
use super::error::{ToWindowingApiError, CV_RETURN_SUCCESS};
use super::ffi::{
    CVOpenGLESTextureCache, EAGLContext, GL_RENDERBUFFER, kEAGLRenderingAPIOpenGLES2,
    kEAGLRenderingAPIOpenGLES3,
};
use super::surface::{
    GenericSurface, NativeSurface, NativeWidget, Surface, SurfaceKind, SurfaceTexture,
    WidgetSurface,
};
use crate::context::{ContextAttributeFlags, ContextAttributes, ContextID, CREATE_CONTEXT_MUTEX};
use crate::renderbuffers::Renderbuffers;
use crate::surface::Framebuffer;
use crate::{gl, gl_utils, Error, GLApi, GLVersion, Gl};
use crate::{SurfaceAccess, SurfaceInfo, SurfaceType, WindowingApiError};

use euclid::default::Size2D;
use glow::{HasContext, NativeTexture, Renderbuffer, Texture};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_core_foundation::{
    kCFAllocatorDefault, kCFTypeDictionaryKeyCallBacks, kCFTypeDictionaryValueCallBacks, CFDictionary,
    CFIndex, CFNumber, CFRetained, CFString, CGPoint, CGRect, CGSize,
};
use objc2_core_video::{kCVPixelFormatType_32BGRA, CVImageBuffer, CVPixelBuffer};
use objc2_core_video::CVPixelBufferCreateWithIOSurface;
use objc2_io_surface::{
    kIOSurfaceBytesPerElement, kIOSurfaceBytesPerRow, kIOSurfaceCacheMode, kIOSurfaceHeight,
    kIOSurfacePixelFormat, kIOSurfaceWidth, IOSurfaceRef,
};
use objc2_metal::{MTLCreateSystemDefaultDevice, MTLDevice};

use std::ffi::CString;
use std::marker::PhantomData;
use std::num::NonZeroU32;
use std::os::raw::c_void;
use std::ptr::{self, NonNull};
use std::rc::Rc;

/// Unlike CGL, the texture cache hands back ordinary 2D textures.
const SURFACE_GL_TEXTURE_TARGET: u32 = gl::TEXTURE_2D;

const BYTES_PER_PIXEL: i32 = 4;

/// `GL_BGRA_EXT`. `IOSurface`s are BGRA, and `GL_APPLE_texture_format_BGRA8888`
/// is core on every GL ES implementation iOS ships.
const GL_BGRA_EXT: u32 = 0x80E1;

/// Cache-mode bits for `kIOSurfaceCacheMode`, from `IOKit/IOTypes.h`.
const K_IO_DEFAULT_CACHE: i32 = 0;
const K_IO_WRITE_COMBINE_CACHE: i32 = 4;
const K_IO_MAP_CACHE_SHIFT: i32 = 8;
const K_IO_MAP_DEFAULT_CACHE: i32 = K_IO_DEFAULT_CACHE << K_IO_MAP_CACHE_SHIFT;
const K_IO_MAP_WRITE_COMBINE_CACHE: i32 = K_IO_WRITE_COMBINE_CACHE << K_IO_MAP_CACHE_SHIFT;

/// `RTLD_DEFAULT` on Apple platforms.
const RTLD_DEFAULT: *mut c_void = -2isize as *mut c_void;

/// Represents a hardware display adapter that can be used for rendering (including the CPU).
///
/// iOS devices have exactly one GPU and no software renderer, so this carries nothing.
#[derive(Clone, Debug)]
pub struct Adapter;

/// A thread-local handle to a device.
///
/// Devices contain most of the relevant surface management methods.
#[derive(Clone)]
pub struct Device {
    phantom: PhantomData<*mut ()>,
}

/// The Metal device corresponding to this device.
///
/// GL ES on iOS gives no way to name the GPU, but every iOS device that runs GL
/// ES also runs Metal on the same GPU, so the Metal system device is an
/// accurate answer.
#[derive(Clone)]
pub struct NativeDevice(pub Retained<ProtocolObject<dyn MTLDevice>>);

impl Device {
    #[inline]
    pub(crate) fn new(_adapter: Adapter) -> Result<Device, Error> {
        Ok(Device {
            phantom: PhantomData,
        })
    }

    /// Returns the native device corresponding to this device.
    #[inline]
    pub fn native_device(&self) -> NativeDevice {
        NativeDevice(MTLCreateSystemDefaultDevice().expect("No Metal device found!"))
    }

    /// Returns the display server connection that this device was created with.
    #[inline]
    pub fn connection(&self) -> Connection {
        Connection
    }

    /// Returns the adapter that this device was created with.
    #[inline]
    pub fn adapter(&self) -> Adapter {
        Adapter
    }

    /// Returns the OpenGL API flavor that this device supports (OpenGL or OpenGL ES).
    #[inline]
    pub fn gl_api(&self) -> GLApi {
        GLApi::GLES
    }

    /// Creates a context descriptor with the given attributes.
    ///
    /// Context descriptors are local to this device.
    pub fn create_context_descriptor(
        &self,
        attributes: &ContextAttributes,
    ) -> Result<ContextDescriptor, Error> {
        // There is no compatibility profile in OpenGL ES; asking for one is a
        // request this backend cannot honour rather than one it can ignore.
        if attributes
            .flags
            .contains(ContextAttributeFlags::COMPATIBILITY_PROFILE)
        {
            return Err(Error::UnsupportedGLProfile);
        }

        // The depth and stencil formats `Renderbuffers` uses (`DEPTH24_STENCIL8`,
        // `DEPTH_COMPONENT24`) are only core in ES 3.0, so anything below that
        // would produce incomplete framebuffers as soon as either flag is set.
        let (api, version) = if attributes.version.major >= 3 {
            (kEAGLRenderingAPIOpenGLES3, attributes.version)
        } else if attributes
            .flags
            .intersects(ContextAttributeFlags::DEPTH | ContextAttributeFlags::STENCIL)
        {
            (kEAGLRenderingAPIOpenGLES3, GLVersion::new(3, 0))
        } else {
            (kEAGLRenderingAPIOpenGLES2, GLVersion::new(2, 0))
        };

        Ok(ContextDescriptor {
            api,
            flags: attributes.flags,
            version,
        })
    }

    /// Creates a new OpenGL ES context and makes it current.
    ///
    /// The context initially has no surface attached. Until a surface is bound to it, rendering
    /// commands will fail or have no effect.
    pub fn create_context(
        &self,
        descriptor: &ContextDescriptor,
        share_with: Option<&Context>,
    ) -> Result<Context, Error> {
        let mut next_context_id = CREATE_CONTEXT_MUTEX.lock().unwrap();

        let share_with = share_with.and_then(|context| context.eagl_context.as_deref());
        let eagl_context = EAGLContext::with_api(descriptor.api, share_with)
            .ok_or(Error::ContextCreationFailed(WindowingApiError::Failed))?;

        if !EAGLContext::setCurrentContext(Some(&eagl_context)) {
            return Err(Error::MakeCurrentFailed(WindowingApiError::Failed));
        }

        let texture_cache = CVOpenGLESTextureCache::create(&eagl_context);

        let context = Context {
            eagl_context: Some(eagl_context),
            texture_cache,
            id: *next_context_id,
            framebuffer: Framebuffer::None,
            gl: Rc::new(unsafe { Gl::from_loader_function(get_proc_address) }),
            descriptor: descriptor.clone(),
        };
        next_context_id.0 += 1;
        Ok(context)
    }

    /// Wraps an `EAGLContext` in a `surfman` context and returns it.
    ///
    /// # Safety
    ///
    /// The context must be current on this thread, since its attributes are read back from GL.
    pub unsafe fn create_context_from_native_context(
        &self,
        native_context: NativeContext,
    ) -> Result<Context, Error> {
        let mut next_context_id = CREATE_CONTEXT_MUTEX.lock().unwrap();

        let eagl_context = native_context.0;
        let texture_cache = CVOpenGLESTextureCache::create(&eagl_context);
        let gl = Rc::new(unsafe { Gl::from_loader_function(get_proc_address) });

        // EAGL only reports the API version, and says nothing about the depth
        // or stencil the caller set up, so assume both are present rather than
        // silently dropping attachments an external context already has.
        let descriptor = ContextDescriptor {
            api: eagl_context.API(),
            flags: ContextAttributeFlags::DEPTH | ContextAttributeFlags::STENCIL,
            version: GLVersion::current(&gl),
        };

        let context = Context {
            eagl_context: Some(eagl_context),
            texture_cache,
            id: *next_context_id,
            framebuffer: Framebuffer::None,
            gl,
            descriptor,
        };
        next_context_id.0 += 1;
        Ok(context)
    }

    /// Destroys a context.
    ///
    /// The context must have been created on this device.
    pub fn destroy_context(&self, context: &mut Context) -> Result<(), Error> {
        if context.eagl_context.is_none() {
            return Ok(());
        }

        if let Framebuffer::Surface(mut surface) =
            std::mem::replace(&mut context.framebuffer, Framebuffer::None)
        {
            self.destroy_surface(context, &mut surface)?;
        }

        // The cache retains the context, so it has to go first or the context
        // outlives this call.
        context.texture_cache = None;

        EAGLContext::setCurrentContext(None);
        context.eagl_context = None;
        Ok(())
    }

    /// Returns the descriptor that this context was created with.
    #[inline]
    pub fn context_descriptor(&self, context: &Context) -> ContextDescriptor {
        context.descriptor.clone()
    }

    /// Makes the context the current OpenGL ES context for this thread.
    ///
    /// After calling this function, it is valid to use OpenGL rendering commands.
    pub fn make_context_current(&self, context: &Context) -> Result<(), Error> {
        if EAGLContext::setCurrentContext(context.eagl_context.as_deref()) {
            Ok(())
        } else {
            Err(Error::MakeCurrentFailed(WindowingApiError::Failed))
        }
    }

    /// Removes the current OpenGL ES context from this thread.
    ///
    /// After calling this function, OpenGL rendering commands will fail until a new context is
    /// made current.
    pub fn make_no_context_current(&self) -> Result<(), Error> {
        if EAGLContext::setCurrentContext(None) {
            Ok(())
        } else {
            Err(Error::MakeCurrentFailed(WindowingApiError::Failed))
        }
    }

    pub(crate) fn temporarily_make_context_current(
        &self,
        context: &Context,
    ) -> Result<CurrentContextGuard, Error> {
        let guard = CurrentContextGuard::new();
        self.make_context_current(context)?;
        Ok(guard)
    }

    /// Returns the attributes that the context descriptor was created with.
    pub fn context_descriptor_attributes(
        &self,
        context_descriptor: &ContextDescriptor,
    ) -> ContextAttributes {
        ContextAttributes {
            flags: context_descriptor.flags,
            version: context_descriptor.version,
        }
    }

    /// Fetches the address of an OpenGL ES function associated with this context.
    ///
    /// OpenGL functions are local to a context. You should not use OpenGL functions on one context
    /// with any other context.
    #[inline]
    pub fn get_proc_address(&self, _: &Context, symbol_name: &str) -> *const c_void {
        get_proc_address(symbol_name)
    }

    /// Attaches a surface to a context for rendering.
    ///
    /// This function takes ownership of the surface. The surface must have been created with this
    /// context, or an `IncompatibleSurface` error is returned.
    ///
    /// If this function is called with a surface already bound, a `SurfaceAlreadyBound` error is
    /// returned. To avoid this error, first unbind the existing surface with
    /// `unbind_surface_from_context`.
    ///
    /// If an error is returned, the surface is returned alongside it.
    pub fn bind_surface_to_context(
        &self,
        context: &mut Context,
        new_surface: Surface,
    ) -> Result<(), (Error, Surface)> {
        match context.framebuffer {
            Framebuffer::External(_) => return Err((Error::ExternalRenderTarget, new_surface)),
            Framebuffer::Surface(_) => return Err((Error::SurfaceAlreadyBound, new_surface)),
            Framebuffer::None => {}
        }

        if new_surface.context_id != context.id {
            return Err((Error::IncompatibleSurface, new_surface));
        }

        context.framebuffer = Framebuffer::Surface(new_surface);
        Ok(())
    }

    /// Removes and returns any attached surface from this context.
    ///
    /// Any pending OpenGL commands targeting this surface will be automatically flushed, so the
    /// surface is safe to read from immediately when this function returns.
    pub fn unbind_surface_from_context(
        &self,
        context: &mut Context,
    ) -> Result<Option<Surface>, Error> {
        match context.framebuffer {
            Framebuffer::External(_) => return Err(Error::ExternalRenderTarget),
            Framebuffer::None | Framebuffer::Surface(_) => {}
        }

        match std::mem::replace(&mut context.framebuffer, Framebuffer::None) {
            Framebuffer::External(_) => unreachable!(),
            Framebuffer::None => Ok(None),
            Framebuffer::Surface(surface) => {
                // Make sure all changes are synchronized. Apple requires this.
                let _guard = self.temporarily_make_context_current(context)?;
                let gl = &context.gl;
                unsafe {
                    gl.flush();
                }

                if let Some(framebuffer) = surface.framebuffer_object {
                    gl_utils::unbind_framebuffer_if_necessary(gl, framebuffer);
                }
                Ok(Some(surface))
            }
        }
    }

    /// Returns a unique ID representing a context.
    ///
    /// This ID is unique to all currently-allocated contexts. If you destroy a context and create
    /// a new one, the new context might have the same ID as the destroyed one.
    #[inline]
    pub fn context_id(&self, context: &Context) -> ContextID {
        context.id
    }

    /// Returns various information about the surface attached to a context.
    ///
    /// This includes, most notably, the OpenGL framebuffer object needed to render to the surface.
    pub fn context_surface_info(&self, context: &Context) -> Result<Option<SurfaceInfo>, Error> {
        match context.framebuffer {
            Framebuffer::None => Ok(None),
            Framebuffer::External(_) => Err(Error::ExternalRenderTarget),
            Framebuffer::Surface(ref surface) => Ok(Some(self.surface_info(surface))),
        }
    }

    /// Given a context, returns its underlying `EAGLContext`.
    #[inline]
    pub fn native_context(&self, context: &Context) -> NativeContext {
        NativeContext(
            context
                .eagl_context
                .clone()
                .expect("Context has already been destroyed!"),
        )
    }

    /// Creates either a generic or a widget surface, depending on the supplied surface type.
    ///
    /// Only the given context may ever render to the surface, but generic surfaces can be wrapped
    /// up in a `SurfaceTexture` for reading by other contexts.
    pub fn create_surface(
        &self,
        context: &Context,
        access: SurfaceAccess,
        surface_type: SurfaceType<NativeWidget>,
    ) -> Result<Surface, Error> {
        let _guard = self.temporarily_make_context_current(context)?;
        let attributes = self.context_descriptor_attributes(&context.descriptor);
        let gl = &context.gl;

        unsafe {
            let framebuffer_object = gl
                .create_framebuffer()
                .map_err(|_| Error::SurfaceCreationFailed(WindowingApiError::Failed))?;
            let _fbo_guard =
                self.temporarily_bind_framebuffer(gl.clone(), Some(framebuffer_object));

            let (size, kind) = match surface_type {
                SurfaceType::Generic { size } => {
                    let generic = self.create_generic_surface(context, gl, &size, access)?;
                    gl.framebuffer_texture_2d(
                        gl::FRAMEBUFFER,
                        gl::COLOR_ATTACHMENT0,
                        SURFACE_GL_TEXTURE_TARGET,
                        generic.texture_object,
                        0,
                    );
                    (size, SurfaceKind::Generic(generic))
                }
                SurfaceType::Widget { native_widget } => {
                    let (size, widget) = self.create_widget_surface(context, gl, native_widget)?;
                    gl.framebuffer_renderbuffer(
                        gl::FRAMEBUFFER,
                        gl::COLOR_ATTACHMENT0,
                        gl::RENDERBUFFER,
                        widget.color_renderbuffer,
                    );
                    (size, SurfaceKind::Widget(widget))
                }
            };

            let mut renderbuffers = Renderbuffers::new(gl, &size, &attributes);
            renderbuffers.bind_to_current_framebuffer(gl);

            if gl.get_error() != gl::NO_ERROR
                || gl.check_framebuffer_status(gl::FRAMEBUFFER) != gl::FRAMEBUFFER_COMPLETE
            {
                renderbuffers.destroy(gl);
                gl.delete_framebuffer(framebuffer_object);
                let mut surface = Surface {
                    size,
                    context_id: context.id,
                    destroyed: false,
                    framebuffer_object: None,
                    renderbuffers: Renderbuffers::IndividualDepthStencil {
                        depth: None,
                        stencil: None,
                    },
                    kind,
                };
                self.destroy_surface_resources(gl, &mut surface);
                surface.destroyed = true;
                return Err(Error::SurfaceCreationFailed(WindowingApiError::Failed));
            }

            Ok(Surface {
                size,
                context_id: context.id,
                destroyed: false,
                framebuffer_object: Some(framebuffer_object),
                renderbuffers,
                kind,
            })
        }
    }

    fn create_generic_surface(
        &self,
        context: &Context,
        gl: &Gl,
        size: &Size2D<i32>,
        access: SurfaceAccess,
    ) -> Result<GenericSurface, Error> {
        let io_surface = create_io_surface(size, access)?;
        let pixel_buffer = wrap_io_surface_in_pixel_buffer(&io_surface)?;
        let (cv_texture, texture_object) =
            self.bind_to_gl_texture(context, gl, &pixel_buffer, size)?;

        Ok(GenericSurface {
            io_surface,
            pixel_buffer,
            cv_texture: Some(cv_texture),
            texture_object: Some(texture_object),
        })
    }

    fn create_widget_surface(
        &self,
        _context: &Context,
        gl: &Gl,
        native_widget: NativeWidget,
    ) -> Result<(Size2D<i32>, WidgetSurface), Error> {
        let NativeWidget { view, layer } = native_widget;
        let color_renderbuffer = attach_drawable(gl, &layer)?;
        let size = renderbuffer_size(gl);
        Ok((
            size,
            WidgetSurface {
                view,
                layer,
                color_renderbuffer: Some(color_renderbuffer),
            },
        ))
    }

    /// Creates a surface texture from an existing generic surface for use with the given context.
    ///
    /// The surface texture is local to the supplied context and takes ownership of the surface.
    /// Destroying the surface texture allows you to retrieve the surface again.
    ///
    /// *The supplied context does not have to be the same context that the surface is associated
    /// with.* This allows you to render to a surface in one context and sample from that surface
    /// in another context.
    ///
    /// Calling this method on a widget surface returns a `WidgetAttached` error.
    pub fn create_surface_texture(
        &self,
        context: &mut Context,
        surface: Surface,
    ) -> Result<SurfaceTexture, (Error, Surface)> {
        if surface.generic().is_none() {
            return Err((Error::WidgetAttached, surface));
        }

        let guard = match self.temporarily_make_context_current(context) {
            Ok(guard) => guard,
            Err(err) => return Err((err, surface)),
        };

        let size = surface.size;
        let pixel_buffer = surface.generic().unwrap().pixel_buffer.clone();
        let result = self.bind_to_gl_texture(context, &context.gl, &pixel_buffer, &size);
        drop(guard);

        match result {
            Ok((cv_texture, texture_object)) => Ok(SurfaceTexture {
                surface,
                cv_texture: Some(cv_texture),
                texture_object: Some(texture_object),
                phantom: PhantomData,
            }),
            Err(err) => Err((err, surface)),
        }
    }

    /// Wraps `pixel_buffer` in a GL ES texture through the context's texture cache.
    ///
    /// The returned `CVOpenGLESTexture` owns the GL name and must outlive every
    /// use of it.
    fn bind_to_gl_texture(
        &self,
        context: &Context,
        gl: &Gl,
        pixel_buffer: &CVPixelBuffer,
        size: &Size2D<i32>,
    ) -> Result<(CFRetained<super::ffi::CVOpenGLESTexture>, Texture), Error> {
        let cache = context
            .texture_cache
            .as_ref()
            .ok_or(Error::SurfaceCreationFailed(WindowingApiError::Failed))?;

        let image: &CVImageBuffer = pixel_buffer;
        let cv_texture = cache
            .create_texture_from_image(
                image,
                SURFACE_GL_TEXTURE_TARGET,
                gl::RGBA as i32,
                size.width,
                size.height,
                GL_BGRA_EXT,
                gl::UNSIGNED_BYTE,
            )
            .ok_or(Error::SurfaceCreationFailed(WindowingApiError::Failed))?;

        let name = NonZeroU32::new(cv_texture.name())
            .ok_or(Error::SurfaceCreationFailed(WindowingApiError::Failed))?;
        let texture = NativeTexture(name);

        unsafe {
            gl.bind_texture(SURFACE_GL_TEXTURE_TARGET, Some(texture));
            gl.tex_parameter_i32(
                SURFACE_GL_TEXTURE_TARGET,
                gl::TEXTURE_MAG_FILTER,
                gl::NEAREST as _,
            );
            gl.tex_parameter_i32(
                SURFACE_GL_TEXTURE_TARGET,
                gl::TEXTURE_MIN_FILTER,
                gl::NEAREST as _,
            );
            gl.tex_parameter_i32(
                SURFACE_GL_TEXTURE_TARGET,
                gl::TEXTURE_WRAP_S,
                gl::CLAMP_TO_EDGE as _,
            );
            gl.tex_parameter_i32(
                SURFACE_GL_TEXTURE_TARGET,
                gl::TEXTURE_WRAP_T,
                gl::CLAMP_TO_EDGE as _,
            );
            gl.bind_texture(SURFACE_GL_TEXTURE_TARGET, None);
        }

        Ok((cv_texture, texture))
    }

    /// Destroys a surface.
    ///
    /// The supplied context must be the context the surface is associated with, or this returns
    /// an `IncompatibleSurface` error.
    ///
    /// You must explicitly call this method to dispose of a surface. Otherwise, a panic occurs in
    /// the `drop` method.
    pub fn destroy_surface(
        &self,
        context: &mut Context,
        surface: &mut Surface,
    ) -> Result<(), Error> {
        if context.id != surface.context_id {
            return Err(Error::IncompatibleSurface);
        }

        let gl = &context.gl;
        if let Some(fbo) = surface.framebuffer_object.take() {
            gl_utils::destroy_framebuffer(gl, fbo);
        }
        surface.renderbuffers.destroy(gl);
        self.destroy_surface_resources(gl, surface);

        // The cache keeps a texture's backing store alive until it is flushed,
        // so without this the `IOSurface` we just dropped stays resident.
        if let Some(ref cache) = context.texture_cache {
            cache.flush();
        }

        surface.destroyed = true;
        Ok(())
    }

    /// Releases the colour attachment, whichever kind the surface has.
    fn destroy_surface_resources(&self, gl: &Gl, surface: &mut Surface) {
        match surface.kind {
            SurfaceKind::Generic(ref mut generic) => {
                // The GL name belongs to the `CVOpenGLESTexture`, so it is
                // released by dropping that rather than by `glDeleteTextures`.
                generic.texture_object = None;
                generic.cv_texture = None;
            }
            SurfaceKind::Widget(ref mut widget) => {
                if let Some(renderbuffer) = widget.color_renderbuffer.take() {
                    unsafe { gl.delete_renderbuffer(renderbuffer) };
                }
            }
        }
    }

    /// Destroys a surface texture and returns the underlying surface.
    ///
    /// The supplied context must be the same context the surface texture was created with, or an
    /// `IncompatibleSurfaceTexture` error is returned.
    ///
    /// All surface textures must be explicitly destroyed with this function, or a panic will
    /// occur.
    pub fn destroy_surface_texture(
        &self,
        context: &mut Context,
        mut surface_texture: SurfaceTexture,
    ) -> Result<Surface, (Error, SurfaceTexture)> {
        surface_texture.texture_object = None;
        surface_texture.cv_texture = None;
        if let Some(ref cache) = context.texture_cache {
            cache.flush();
        }
        Ok(surface_texture.surface)
    }

    /// Returns the OpenGL texture object containing the contents of this surface.
    ///
    /// It is only legal to read from, not write to, this texture object.
    #[inline]
    pub fn surface_texture_object(&self, surface_texture: &SurfaceTexture) -> Option<Texture> {
        surface_texture.texture_object
    }

    /// Returns the OpenGL texture target needed to read from this surface texture.
    #[inline]
    pub fn surface_gl_texture_target(&self) -> u32 {
        SURFACE_GL_TEXTURE_TARGET
    }

    /// Displays the contents of the currently bound surface to the screen, if
    /// it is a widget surface.
    pub fn present_bound_surface(&self, context: &mut Context) -> Result<(), Error> {
        let _guard = self.temporarily_make_context_current(context)?;
        match context.framebuffer {
            Framebuffer::Surface(ref surface) => present(context, surface),
            _ => Ok(()),
        }
    }

    /// Displays the contents of a widget surface on screen.
    ///
    /// The supplied context must match the context the surface was created with, or an
    /// `IncompatibleSurface` error is returned.
    pub fn present_surface(&self, context: &Context, surface: &mut Surface) -> Result<(), Error> {
        if context.id != surface.context_id {
            return Err(Error::IncompatibleSurface);
        }
        let _guard = self.temporarily_make_context_current(context)?;
        present(context, surface)
    }

    /// If the currently bound surface is a widget surface, resize it.
    pub fn resize_bound_surface(
        &self,
        context: &mut Context,
        size: Size2D<i32>,
    ) -> Result<(), Error> {
        let _guard = self.temporarily_make_context_current(context)?;
        let attributes = self.context_descriptor_attributes(&context.descriptor);
        let gl = context.gl.clone();
        let texture_cache = context.texture_cache.clone();
        if let Framebuffer::Surface(ref mut surface) = context.framebuffer {
            return resize_inner(&gl, texture_cache.as_deref(), surface, size, attributes);
        }
        Ok(())
    }

    /// Resizes a widget surface.
    pub fn resize_surface(
        &self,
        context: &Context,
        surface: &mut Surface,
        size: Size2D<i32>,
    ) -> Result<(), Error> {
        if context.id != surface.context_id {
            return Err(Error::IncompatibleSurface);
        }

        let _guard = self.temporarily_make_context_current(context)?;
        let attributes = self.context_descriptor_attributes(&context.descriptor);
        resize_inner(
            &context.gl,
            context.texture_cache.as_deref(),
            surface,
            size,
            attributes,
        )
    }

    fn temporarily_bind_framebuffer(
        &self,
        gl: Rc<Gl>,
        new_framebuffer: Option<glow::Framebuffer>,
    ) -> FramebufferGuard {
        unsafe {
            let current_draw_framebuffer =
                gl.get_parameter_framebuffer(gl::DRAW_FRAMEBUFFER_BINDING);
            let current_read_framebuffer =
                gl.get_parameter_framebuffer(gl::READ_FRAMEBUFFER_BINDING);
            gl.bind_framebuffer(gl::FRAMEBUFFER, new_framebuffer);
            FramebufferGuard {
                gl,
                draw: current_draw_framebuffer,
                read: current_read_framebuffer,
            }
        }
    }

    /// Returns various information about the surface, including the framebuffer object needed to
    /// render to this surface.
    #[inline]
    pub fn surface_info(&self, surface: &Surface) -> SurfaceInfo {
        SurfaceInfo {
            size: surface.size,
            id: surface.id(),
            context_id: surface.context_id,
            framebuffer_object: surface.framebuffer_object,
        }
    }

    /// Returns the native `IOSurface` corresponding to this surface.
    ///
    /// Returns `None` for a widget surface, which is a `CAEAGLLayer` drawable rather than an
    /// `IOSurface` and so has nothing shareable behind it.
    #[inline]
    pub fn native_surface(&self, surface: &Surface) -> Option<NativeSurface> {
        surface
            .generic()
            .map(|generic| NativeSurface(generic.io_surface.clone()))
    }
}

/// Presents `surface` if it is a widget surface, and does nothing otherwise.
///
/// The caller must have made `context` current.
fn present(context: &Context, surface: &Surface) -> Result<(), Error> {
    let widget = match surface.kind {
        SurfaceKind::Widget(ref widget) => widget,
        SurfaceKind::Generic(_) => return Err(Error::NoWidgetAttached),
    };
    let eagl_context = context
        .eagl_context
        .as_ref()
        .ok_or(Error::NoCurrentContext)?;

    unsafe {
        // `presentRenderbuffer:` acts on whatever is bound to `GL_RENDERBUFFER`,
        // not on the framebuffer's colour attachment, so the binding has to be
        // made explicitly here.
        context
            .gl
            .bind_renderbuffer(gl::RENDERBUFFER, widget.color_renderbuffer);
    }

    if eagl_context.presentRenderbuffer(GL_RENDERBUFFER as usize) {
        Ok(())
    } else {
        Err(Error::PresentFailed(WindowingApiError::Failed))
    }
}

/// Reallocates a surface's colour attachment at `size` and rebuilds the depth
/// and stencil renderbuffers to match.
///
/// The caller must have made the owning context current.
fn resize_inner(
    gl: &Rc<Gl>,
    texture_cache: Option<&CVOpenGLESTextureCache>,
    surface: &mut Surface,
    size: Size2D<i32>,
    attributes: ContextAttributes,
) -> Result<(), Error> {
    let framebuffer_object = surface.framebuffer_object;
    unsafe {
        let old_draw = gl.get_parameter_framebuffer(gl::DRAW_FRAMEBUFFER_BINDING);
        let old_read = gl.get_parameter_framebuffer(gl::READ_FRAMEBUFFER_BINDING);
        gl.bind_framebuffer(gl::FRAMEBUFFER, framebuffer_object);

        let actual_size = match surface.kind {
            SurfaceKind::Widget(ref mut widget) => {
                // The drawable takes its size from the layer, so the layer has
                // to be resized before the renderbuffer is reattached.
                widget.layer.setFrame(CGRect::new(
                    CGPoint::ZERO,
                    CGSize::new(
                        size.width as f64 / widget.layer.contentsScale(),
                        size.height as f64 / widget.layer.contentsScale(),
                    ),
                ));

                if let Some(renderbuffer) = widget.color_renderbuffer.take() {
                    gl.delete_renderbuffer(renderbuffer);
                }
                let renderbuffer = attach_drawable(gl, &widget.layer)?;
                widget.color_renderbuffer = Some(renderbuffer);
                gl.framebuffer_renderbuffer(
                    gl::FRAMEBUFFER,
                    gl::COLOR_ATTACHMENT0,
                    gl::RENDERBUFFER,
                    Some(renderbuffer),
                );
                renderbuffer_size(gl)
            }
            SurfaceKind::Generic(ref mut generic) => {
                let io_surface = create_io_surface(&size, SurfaceAccess::GPUOnly)?;
                let pixel_buffer = wrap_io_surface_in_pixel_buffer(&io_surface)?;

                let cache = texture_cache.ok_or(Error::SurfaceCreationFailed(
                    WindowingApiError::Failed,
                ))?;
                let cv_texture = cache
                    .create_texture_from_image(
                        &pixel_buffer,
                        SURFACE_GL_TEXTURE_TARGET,
                        gl::RGBA as i32,
                        size.width,
                        size.height,
                        GL_BGRA_EXT,
                        gl::UNSIGNED_BYTE,
                    )
                    .ok_or(Error::SurfaceCreationFailed(WindowingApiError::Failed))?;
                let name = NonZeroU32::new(cv_texture.name())
                    .ok_or(Error::SurfaceCreationFailed(WindowingApiError::Failed))?;
                let texture = NativeTexture(name);

                // Drop the previous texture before flushing, or the cache holds
                // the old backing store for another frame.
                generic.texture_object = None;
                generic.cv_texture = None;
                cache.flush();

                generic.io_surface = io_surface;
                generic.pixel_buffer = pixel_buffer;
                generic.cv_texture = Some(cv_texture);
                generic.texture_object = Some(texture);

                gl.framebuffer_texture_2d(
                    gl::FRAMEBUFFER,
                    gl::COLOR_ATTACHMENT0,
                    SURFACE_GL_TEXTURE_TARGET,
                    Some(texture),
                    0,
                );
                size
            }
        };

        let renderbuffers = Renderbuffers::new(gl, &actual_size, &attributes);
        renderbuffers.bind_to_current_framebuffer(gl);
        surface.renderbuffers.destroy(gl);
        surface.renderbuffers = renderbuffers;
        surface.size = actual_size;

        debug_assert_eq!(
            (gl.get_error(), gl.check_framebuffer_status(gl::FRAMEBUFFER)),
            (gl::NO_ERROR, gl::FRAMEBUFFER_COMPLETE),
        );

        gl.bind_framebuffer(gl::READ_FRAMEBUFFER, old_read);
        gl.bind_framebuffer(gl::DRAW_FRAMEBUFFER, old_draw);
    }

    Ok(())
}

/// Creates a colour renderbuffer backed by `layer`'s drawable and leaves it
/// bound to `GL_RENDERBUFFER`.
fn attach_drawable(gl: &Gl, layer: &super::ffi::CAEAGLLayer) -> Result<Renderbuffer, Error> {
    let context = EAGLContext::currentContext().ok_or(Error::NoCurrentContext)?;
    unsafe {
        let renderbuffer = gl
            .create_renderbuffer()
            .map_err(|_| Error::SurfaceCreationFailed(WindowingApiError::Failed))?;
        gl.bind_renderbuffer(gl::RENDERBUFFER, Some(renderbuffer));

        if !context.renderbufferStorage_fromDrawable(GL_RENDERBUFFER as usize, Some(layer)) {
            gl.delete_renderbuffer(renderbuffer);
            return Err(Error::SurfaceCreationFailed(WindowingApiError::BadDrawable));
        }
        Ok(renderbuffer)
    }
}

/// Reads back the dimensions EAGL chose for the renderbuffer bound to
/// `GL_RENDERBUFFER`.
///
/// The drawable's size comes from the layer's bounds and contents scale, so it
/// is not necessarily the size the caller asked for.
fn renderbuffer_size(gl: &Gl) -> Size2D<i32> {
    unsafe {
        let width = gl.get_renderbuffer_parameter_i32(gl::RENDERBUFFER, gl::RENDERBUFFER_WIDTH);
        let height = gl.get_renderbuffer_parameter_i32(gl::RENDERBUFFER, gl::RENDERBUFFER_HEIGHT);
        Size2D::new(width, height)
    }
}

/// Allocates a BGRA `IOSurface`, the same way the macOS backend does.
fn create_io_surface(
    size: &Size2D<i32>,
    access: SurfaceAccess,
) -> Result<CFRetained<IOSurfaceRef>, Error> {
    let cache_mode = match access {
        SurfaceAccess::GPUCPUWriteCombined => K_IO_MAP_WRITE_COMBINE_CACHE,
        SurfaceAccess::GPUOnly | SurfaceAccess::GPUCPU => K_IO_MAP_DEFAULT_CACHE,
    };

    unsafe {
        let bytes_per_row = IOSurfaceRef::align_property(
            kIOSurfaceBytesPerRow,
            (size.width * BYTES_PER_PIXEL) as usize,
        ) as i32;
        let keys = [
            kIOSurfaceWidth,
            kIOSurfaceHeight,
            kIOSurfaceBytesPerElement,
            kIOSurfaceBytesPerRow,
            kIOSurfacePixelFormat,
            kIOSurfaceCacheMode,
        ];
        let values = [
            &*CFNumber::new_i32(size.width),
            &*CFNumber::new_i32(size.height),
            &*CFNumber::new_i32(BYTES_PER_PIXEL),
            &*CFNumber::new_i32(bytes_per_row),
            &*CFNumber::new_i32(kCVPixelFormatType_32BGRA as i32),
            &*CFNumber::new_i32(cache_mode),
        ];
        assert_eq!(keys.len(), values.len());
        let len = keys.len() as CFIndex;

        let keys: *const &CFString = keys.as_ptr();
        let keys: *mut *const c_void = keys as _;
        let values: *const &CFNumber = values.as_ptr();
        let values: *mut *const c_void = values as _;

        let properties = CFDictionary::new(
            kCFAllocatorDefault,
            keys,
            values,
            len,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        )
        .ok_or(Error::SurfaceCreationFailed(WindowingApiError::BadAlloc))?;

        IOSurfaceRef::new(&properties)
            .ok_or(Error::SurfaceCreationFailed(WindowingApiError::BadAlloc))
    }
}

/// Wraps an `IOSurface` in the `CVPixelBuffer` the texture cache wants.
fn wrap_io_surface_in_pixel_buffer(
    io_surface: &IOSurfaceRef,
) -> Result<CFRetained<CVPixelBuffer>, Error> {
    let mut pixel_buffer: *mut CVPixelBuffer = ptr::null_mut();
    let status = unsafe {
        CVPixelBufferCreateWithIOSurface(
            None,
            io_surface,
            None,
            NonNull::from(&mut pixel_buffer),
        )
    };
    if status != CV_RETURN_SUCCESS {
        return Err(Error::SurfaceCreationFailed(
            status.to_windowing_api_error(),
        ));
    }
    // SAFETY: `CVPixelBufferCreateWithIOSurface` follows the Create Rule.
    NonNull::new(pixel_buffer)
        .map(|pixel_buffer| unsafe { CFRetained::from_raw(pixel_buffer) })
        .ok_or(Error::SurfaceCreationFailed(WindowingApiError::BadAlloc))
}

/// GL ES entry points are linked straight into the binary from the OpenGLES
/// framework, so unlike macOS there is no bundle to look them up in.
fn get_proc_address(symbol_name: &str) -> *const c_void {
    let symbol_name = match CString::new(symbol_name) {
        Ok(symbol_name) => symbol_name,
        Err(_) => return ptr::null(),
    };
    unsafe { libc::dlsym(RTLD_DEFAULT, symbol_name.as_ptr()) as *const c_void }
}

#[must_use]
struct FramebufferGuard {
    gl: Rc<Gl>,
    draw: Option<glow::Framebuffer>,
    read: Option<glow::Framebuffer>,
}

impl Drop for FramebufferGuard {
    fn drop(&mut self) {
        unsafe {
            self.gl.bind_framebuffer(gl::READ_FRAMEBUFFER, self.read);
            self.gl.bind_framebuffer(gl::DRAW_FRAMEBUFFER, self.draw);
        }
    }
}
