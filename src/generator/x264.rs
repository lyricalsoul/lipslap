//! H.264 encoding with libx264, tuned for pictures that are mostly still.
use std::ffi::{c_int, c_void};

unsafe extern "C" {
    fn lipslap_x264_open(width: c_int, height: c_int, fps: c_int, quality: c_int) -> *mut c_void;
    fn lipslap_x264_encode(
        encoder: *mut c_void,
        i420: *const u8,
        width: c_int,
        height: c_int,
        index: i64,
        unchanged: *const u8,
        out: *mut *const u8,
    ) -> c_int;
    fn lipslap_x264_close(encoder: *mut c_void);
}

pub struct Encoder {
    handle: *mut c_void,
    width: usize,
    height: usize,
    frames: i64,
}

impl Encoder {
    /// Width and height must be even, the color planes are half the size.
    /// `quality` is x264's constant quantizer, lower is better.
    pub fn new(width: usize, height: usize, fps: u32, quality: u32) -> anyhow::Result<Self> {
        let valid = |side: usize| side > 0 && side <= 4096 && side.is_multiple_of(2);
        anyhow::ensure!(valid(width) && valid(height), "cannot encode a {width}x{height} video");
        // safety: we only pass numbers, and check the result
        let handle = unsafe { lipslap_x264_open(width as c_int, height as c_int, fps as c_int, quality as c_int) };
        anyhow::ensure!(!handle.is_null(), "failed to start the video encoder");
        Ok(Self { handle, width, height, frames: 0 })
    }

    /// Encodes a frame and returns its bytes. `unchanged` has a byte per 16x16 block, row by row.
    /// Set it to 1 where nothing changed since the last frame and x264 skips it.
    pub fn encode(&mut self, i420: &[u8], unchanged: Option<&[u8]>) -> anyhow::Result<&[u8]> {
        anyhow::ensure!(i420.len() == self.width * self.height * 3 / 2, "wrong frame size");
        if let Some(map) = unchanged {
            anyhow::ensure!(map.len() == self.width.div_ceil(16) * self.height.div_ceil(16), "wrong block map size");
        }
        let mut out = std::ptr::null();
        // safety: we checked the sizes above. x264 copies the frame, and doesn't keep the map.
        // `out` is valid until the next call, which needs `&mut self`
        unsafe {
            let size = lipslap_x264_encode(
                self.handle,
                i420.as_ptr(),
                self.width as c_int,
                self.height as c_int,
                self.frames,
                unchanged.map_or(std::ptr::null(), <[u8]>::as_ptr),
                &mut out,
            );
            anyhow::ensure!(size > 0 && !out.is_null(), "failed to encode a video frame");
            self.frames += 1;
            Ok(std::slice::from_raw_parts(out, size as usize))
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // safety: `new` opened it and nothing else closes it
        unsafe { lipslap_x264_close(self.handle) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 320;
    const H: usize = 208;

    // gradient with a white 32x32 square moving around the top left 96x96
    fn frame(n: usize) -> Vec<u8> {
        let mut data: Vec<u8> = (0..H).flat_map(|y| (0..W).map(move |x| (40 + (x + y) / 4) as u8)).collect();
        data.resize(W * H * 3 / 2, 128);
        for y in 0..32 {
            data[(y + 16) * W + 2 * (n % 32)..][..32].fill(235);
        }
        data
    }

    fn decode(h264: &[u8]) -> Vec<Vec<u8>> {
        let file = std::env::temp_dir().join(format!("lipslap-x264-{}.h264", crate::generator::random_id()));
        std::fs::write(&file, h264).unwrap();
        let out = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-i", file.to_str().unwrap(), "-f", "rawvideo", "-pix_fmt", "yuv420p", "-"])
            .output()
            .unwrap();
        std::fs::remove_file(file).unwrap();
        assert!(out.status.success() && out.stderr.is_empty(), "{}", String::from_utf8_lossy(&out.stderr));
        out.stdout.chunks(W * H * 3 / 2).map(<[u8]>::to_vec).collect()
    }

    #[test]
    fn the_moving_part_moves_and_the_rest_stays_as_it_was() {
        let (columns, rows) = (W.div_ceil(16), H.div_ceil(16));
        let unchanged: Vec<u8> = (0..columns * rows).map(|i| (i % columns >= 6 || i / columns >= 6) as u8).collect();
        let mut encoder = Encoder::new(W, H, 24, 18).unwrap();
        let mut stream = Vec::new();
        for n in 0..48 {
            let bytes = encoder.encode(&frame(n), (n > 0).then_some(&unchanged[..])).unwrap();
            assert!(!bytes.is_empty(), "frame {n} came out late");
            stream.extend_from_slice(bytes);
        }

        let decoded = decode(&stream);
        assert_eq!(decoded.len(), 48);
        for (n, picture) in decoded.iter().enumerate() {
            let source = frame(n);
            let wrong = (0..W * H).filter(|&i| picture[i].abs_diff(source[i]) > 24).count();
            assert!(wrong < 60, "frame {n} has {wrong} wrong pixels");
            // skip 8 pixels, deblocking can touch the edge
            let still = |p: &[u8]| (104..H).flat_map(|y| p[y * W..][..W].to_vec()).collect::<Vec<_>>();
            // x264 may refine it slightly in the first frames, but after that it can't drift
            let change = still(picture).iter().zip(still(&decoded[if n < 20 { 0 } else { 20 }])).map(|(a, b)| a.abs_diff(b)).max().unwrap();
            assert!(change == 0 && n >= 20 || change <= 3 && n < 20, "the still part changed by {change} in frame {n}");
        }
    }

    #[test]
    fn sizes_it_cannot_encode_are_refused() {
        assert!(Encoder::new(333, 201, 24, 18).is_err());
        assert!(Encoder::new(0, 0, 24, 18).is_err());
        let mut encoder = Encoder::new(W, H, 24, 18).unwrap();
        assert!(encoder.encode(&[0; 10], None).is_err());
        assert!(encoder.encode(&frame(0), Some(&[1; 3])).is_err());
    }
}
