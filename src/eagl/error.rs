//! Translation of CoreVideo return codes to `surfman` errors.
//!
//! EAGL itself has no error codes: its methods return `BOOL`. The only numeric
//! statuses this backend sees come from `CVOpenGLESTextureCache`, and CoreVideo
//! does not enumerate them the way CGL does, so the mapping is coarse.

use crate::WindowingApiError;

use objc2_core_video::CVReturn;

/// `kCVReturnSuccess`.
pub(crate) const CV_RETURN_SUCCESS: CVReturn = 0;

pub(crate) trait ToWindowingApiError {
    fn to_windowing_api_error(self) -> WindowingApiError;
}

impl ToWindowingApiError for CVReturn {
    fn to_windowing_api_error(self) -> WindowingApiError {
        match self {
            CV_RETURN_SUCCESS => WindowingApiError::Failed,
            // kCVReturnInvalidArgument
            -6661 => WindowingApiError::BadValue,
            // kCVReturnAllocationFailed
            -6662 => WindowingApiError::BadAlloc,
            // kCVReturnUnsupported
            -6663 => WindowingApiError::BadAttribute,
            // kCVReturnInvalidPixelFormat
            -6680 => WindowingApiError::BadPixelFormat,
            // kCVReturnInvalidSize
            -6681 => WindowingApiError::BadValue,
            // kCVReturnInvalidPixelBufferAttributes
            -6682 => WindowingApiError::BadAttribute,
            // kCVReturnPixelBufferNotOpenGLCompatible
            -6683 => WindowingApiError::BadMatch,
            _ => WindowingApiError::Failed,
        }
    }
}
