//! FFI declarations for the parts of the iOS graphics stack that have no
//! `objc2` bindings.
//!
//! Three gaps have to be filled by hand:
//!
//! * EAGL itself. There is no `objc2-open-gles` crate at all.
//! * `CAEAGLLayer`. `objc2-quartz-core` ships the module, but the file is
//!   empty because `header-translator` runs against the macOS SDK, where the
//!   class does not exist.
//! * `CVOpenGLESTextureCache`. `objc2-core-video` wraps only the desktop
//!   `CVOpenGLTextureCache`, which is `#[cfg(target_os = "macos")]`.

#![allow(non_snake_case, non_upper_case_globals)]

use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::marker::{PhantomData, PhantomPinned};
use core::ptr::NonNull;

use objc2::rc::{Allocated, Retained};
use objc2::runtime::NSObject;
use objc2::{extern_class, extern_methods, AllocAnyThread};
use objc2_core_foundation::{cf_type, CFAllocator, CFDictionary, CFRetained};
use objc2_core_video::{CVImageBuffer, CVOptionFlags, CVReturn};
use objc2_quartz_core::CALayer;

/// The GL ES version an `EAGLContext` is created for.
///
/// `EAGLRenderingAPI` is an `NSUInteger` enum.
pub(crate) type EAGLRenderingAPI = usize;

pub(crate) const kEAGLRenderingAPIOpenGLES2: EAGLRenderingAPI = 2;
pub(crate) const kEAGLRenderingAPIOpenGLES3: EAGLRenderingAPI = 3;

/// `GL_RENDERBUFFER`, the only renderbuffer target GL ES has.
pub(crate) const GL_RENDERBUFFER: u32 = 0x8D41;

extern_class!(
    /// The object that owns a set of GL ES objects shared between contexts.
    #[unsafe(super(NSObject))]
    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct EAGLSharegroup;
);

extern_class!(
    /// An OpenGL ES rendering context.
    ///
    /// This is the iOS analogue of a `CGLContextObj`, but it is a real
    /// Objective-C object rather than an opaque CF-style handle, and the
    /// current context is tracked per thread by EAGL itself.
    #[unsafe(super(NSObject))]
    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct EAGLContext;
);

impl EAGLContext {
    extern_methods!(
        #[unsafe(method(initWithAPI:))]
        #[unsafe(method_family = init)]
        pub(crate) fn initWithAPI(
            this: Allocated<Self>,
            api: EAGLRenderingAPI,
        ) -> Option<Retained<Self>>;

        #[unsafe(method(initWithAPI:sharegroup:))]
        #[unsafe(method_family = init)]
        pub(crate) fn initWithAPI_sharegroup(
            this: Allocated<Self>,
            api: EAGLRenderingAPI,
            sharegroup: &EAGLSharegroup,
        ) -> Option<Retained<Self>>;

        #[unsafe(method(setCurrentContext:))]
        #[unsafe(method_family = none)]
        pub(crate) fn setCurrentContext(context: Option<&EAGLContext>) -> bool;

        #[unsafe(method(currentContext))]
        #[unsafe(method_family = none)]
        pub(crate) fn currentContext() -> Option<Retained<EAGLContext>>;

        #[unsafe(method(API))]
        #[unsafe(method_family = none)]
        pub(crate) fn API(&self) -> EAGLRenderingAPI;

        #[unsafe(method(sharegroup))]
        #[unsafe(method_family = none)]
        pub(crate) fn sharegroup(&self) -> Retained<EAGLSharegroup>;

        /// Attaches the layer's drawable to the renderbuffer currently bound to
        /// `target`, sizing it from the layer's bounds and contents scale.
        #[unsafe(method(renderbufferStorage:fromDrawable:))]
        #[unsafe(method_family = none)]
        pub(crate) fn renderbufferStorage_fromDrawable(
            &self,
            target: usize,
            drawable: Option<&CAEAGLLayer>,
        ) -> bool;

        /// Presents the renderbuffer currently bound to `target`.
        #[unsafe(method(presentRenderbuffer:))]
        #[unsafe(method_family = none)]
        pub(crate) fn presentRenderbuffer(&self, target: usize) -> bool;
    );
}

impl EAGLContext {
    /// Creates a context for `api`, optionally sharing objects with an existing
    /// context's sharegroup.
    pub(crate) fn with_api(
        api: EAGLRenderingAPI,
        share_with: Option<&EAGLContext>,
    ) -> Option<Retained<EAGLContext>> {
        match share_with {
            None => Self::initWithAPI(Self::alloc(), api),
            Some(other) => {
                Self::initWithAPI_sharegroup(Self::alloc(), api, &other.sharegroup())
            }
        }
    }
}

extern_class!(
    /// A `CALayer` that can back an OpenGL ES renderbuffer.
    ///
    /// This is the only `EAGLDrawable` iOS has, so
    /// `renderbufferStorage:fromDrawable:` is typed against it directly rather
    /// than against a protocol object.
    #[unsafe(super(CALayer, NSObject))]
    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct CAEAGLLayer;
);

impl CAEAGLLayer {
    extern_methods!(
        #[unsafe(method(new))]
        #[unsafe(method_family = new)]
        pub(crate) fn new() -> Retained<Self>;
    );
}

/// The CoreVideo cache that maps `CVPixelBuffer`s onto GL ES textures.
///
/// This is what replaces `CGLTexImageIOSurface2D` from the `cgl` backend: on
/// iOS there is no way to hand an `IOSurface` straight to GL, so the surface is
/// wrapped in a `CVPixelBuffer` and handed to the cache instead.
#[doc(alias = "CVOpenGLESTextureCacheRef")]
#[repr(C)]
pub struct CVOpenGLESTextureCache {
    inner: [u8; 0],
    _p: UnsafeCell<PhantomData<(*const UnsafeCell<()>, PhantomPinned)>>,
}

cf_type!(
    unsafe impl CVOpenGLESTextureCache {}
);

/// A GL ES texture vended by a [`CVOpenGLESTextureCache`].
///
/// The texture name stays valid only as long as this object is alive, so it is
/// kept alongside the surface rather than being extracted and dropped.
#[doc(alias = "CVOpenGLESTextureRef")]
#[repr(C)]
pub struct CVOpenGLESTexture {
    inner: [u8; 0],
    _p: UnsafeCell<PhantomData<(*const UnsafeCell<()>, PhantomPinned)>>,
}

cf_type!(
    unsafe impl CVOpenGLESTexture {}
);

extern "C-unwind" {
    fn CVOpenGLESTextureCacheCreate(
        allocator: Option<&CFAllocator>,
        cache_attributes: Option<&CFDictionary>,
        eagl_context: *mut c_void,
        texture_attributes: Option<&CFDictionary>,
        cache_out: NonNull<*mut CVOpenGLESTextureCache>,
    ) -> CVReturn;

    fn CVOpenGLESTextureCacheCreateTextureFromImage(
        allocator: Option<&CFAllocator>,
        texture_cache: &CVOpenGLESTextureCache,
        source_image: &CVImageBuffer,
        texture_attributes: Option<&CFDictionary>,
        target: u32,
        internal_format: i32,
        width: i32,
        height: i32,
        format: u32,
        ty: u32,
        plane_index: usize,
        texture_out: NonNull<*mut CVOpenGLESTexture>,
    ) -> CVReturn;

    fn CVOpenGLESTextureCacheFlush(texture_cache: &CVOpenGLESTextureCache, options: CVOptionFlags);

    fn CVOpenGLESTextureGetName(image: &CVOpenGLESTexture) -> u32;

    fn CVOpenGLESTextureGetTarget(image: &CVOpenGLESTexture) -> u32;
}

impl CVOpenGLESTextureCache {
    /// Creates a texture cache bound to `context`.
    ///
    /// The cache retains the context, so it must be destroyed before the
    /// context is.
    pub(crate) fn create(context: &EAGLContext) -> Option<CFRetained<CVOpenGLESTextureCache>> {
        let mut cache: *mut CVOpenGLESTextureCache = core::ptr::null_mut();
        let status = unsafe {
            CVOpenGLESTextureCacheCreate(
                None,
                None,
                context as *const EAGLContext as *mut c_void,
                None,
                NonNull::from(&mut cache),
            )
        };
        if status != 0 {
            return None;
        }
        // SAFETY: `CVOpenGLESTextureCacheCreate` follows the Create Rule, so
        // the returned reference is already owned.
        NonNull::new(cache).map(|cache| unsafe { CFRetained::from_raw(cache) })
    }

    /// Wraps `image` in a GL ES texture of the given target and format.
    pub(crate) fn create_texture_from_image(
        &self,
        image: &CVImageBuffer,
        target: u32,
        internal_format: i32,
        width: i32,
        height: i32,
        format: u32,
        ty: u32,
    ) -> Option<CFRetained<CVOpenGLESTexture>> {
        let mut texture: *mut CVOpenGLESTexture = core::ptr::null_mut();
        let status = unsafe {
            CVOpenGLESTextureCacheCreateTextureFromImage(
                None,
                self,
                image,
                None,
                target,
                internal_format,
                width,
                height,
                format,
                ty,
                0,
                NonNull::from(&mut texture),
            )
        };
        if status != 0 {
            return None;
        }
        // SAFETY: Create Rule, as above.
        NonNull::new(texture).map(|texture| unsafe { CFRetained::from_raw(texture) })
    }

    /// Releases textures the cache is still holding on to.
    ///
    /// The cache does not free a texture's backing store until this is called,
    /// so a resize that drops the old texture has to flush or the old surface
    /// stays resident.
    pub(crate) fn flush(&self) {
        unsafe { CVOpenGLESTextureCacheFlush(self, 0) }
    }
}

impl CVOpenGLESTexture {
    /// The GL texture name.
    pub(crate) fn name(&self) -> u32 {
        unsafe { CVOpenGLESTextureGetName(self) }
    }

    /// The GL texture target the name is bound to, always `GL_TEXTURE_2D` for
    /// the formats this backend asks for.
    #[allow(dead_code)]
    pub(crate) fn target(&self) -> u32 {
        unsafe { CVOpenGLESTextureGetTarget(self) }
    }
}
