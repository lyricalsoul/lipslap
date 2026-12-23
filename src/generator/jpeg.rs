//! JPEG through libjpeg-turbo (`libturbojpeg0-dev` to build, `libturbojpeg0` to run).
//! About 3x faster than Skia's, which is built without SIMD on x86 and does an extra
//! pass to save a few percent of file size. We link it dynamically because Skia
//! bundles the same functions and the names would clash.
use std::ffi::{c_int, c_uchar, c_ulong, c_void};

const TJPF_RGBX: c_int = 2;
const TJSAMP_420: c_int = 2;
const TJFLAG_ACCURATEDCT: c_int = 4096;

#[link(name = "turbojpeg")]
unsafe extern "C" {
    fn tjInitCompress() -> *mut c_void;
    fn tjCompress2(
        handle: *mut c_void,
        pixels: *const c_uchar,
        width: c_int,
        pitch: c_int,
        height: c_int,
        pixel_format: c_int,
        jpeg: *mut *mut c_uchar,
        jpeg_size: *mut c_ulong,
        subsampling: c_int,
        quality: c_int,
        flags: c_int,
    ) -> c_int;
    fn tjFree(buffer: *mut c_uchar);
    fn tjDestroy(handle: *mut c_void) -> c_int;
}

/// The surface must be RGBA8888. `draw_surface` always makes those.
pub fn encode(surface: &mut skia_safe::Surface, quality: u8) -> anyhow::Result<Vec<u8>> {
    let pixmap = surface.peek_pixels().ok_or_else(|| anyhow::anyhow!("failed to read pixels"))?;
    anyhow::ensure!(pixmap.color_type() == skia_safe::ColorType::RGBA8888, "unexpected pixel format");

    let mut jpeg = std::ptr::null_mut();
    let mut size = 0;
    // safety: the pixmap borrows the surface, so the pixels stay valid during the call.
    // the library allocates `jpeg` and we copy it before freeing it
    unsafe {
        let handle = tjInitCompress();
        anyhow::ensure!(!handle.is_null(), "failed to start the jpeg encoder");
        let status = tjCompress2(
            handle,
            pixmap.addr().cast(),
            pixmap.width(),
            pixmap.row_bytes() as c_int,
            pixmap.height(),
            TJPF_RGBX,
            &mut jpeg,
            &mut size,
            TJSAMP_420,
            quality.clamp(1, 100) as c_int,
            TJFLAG_ACCURATEDCT,
        );
        let bytes = (status == 0 && !jpeg.is_null()).then(|| std::slice::from_raw_parts(jpeg, size as usize).to_vec());
        tjFree(jpeg);
        tjDestroy(handle);
        bytes.ok_or_else(|| anyhow::anyhow!("failed to encode image"))
    }
}
