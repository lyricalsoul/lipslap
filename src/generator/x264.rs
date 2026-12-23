//! H.264 output through libx264, for pictures where only a small part moves.
use std::ffi::{c_int, c_void};

unsafe extern "C" {
    fn lipslap_x264_open(width: c_int, height: c_int, fps: c_int) -> *mut c_void;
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
    /// Both sides must be even: the color planes have half the size.
    pub fn new(width: usize, height: usize, fps: u32) -> anyhow::Result<Self> {
        let valid = |side: usize| side > 0 && side <= 4096 && side.is_multiple_of(2);
        anyhow::ensure!(valid(width) && valid(height), "cannot encode a {width}x{height} video");
        // safety: plain numbers in, and the result is checked.
        let handle = unsafe { lipslap_x264_open(width as c_int, height as c_int, fps as c_int) };
        anyhow::ensure!(!handle.is_null(), "failed to start the video encoder");
        Ok(Self { handle, width, height, frames: 0 })
    }

    /// Encodes one frame and returns its part of the stream. `unchanged` has one byte for each 16x16 block,
    /// row by row: 1 where the picture is the same as in the previous frame, which saves looking at it.
    pub fn encode(&mut self, i420: &[u8], unchanged: Option<&[u8]>) -> anyhow::Result<&[u8]> {
        anyhow::ensure!(i420.len() == self.width * self.height * 3 / 2, "wrong frame size");
        if let Some(map) = unchanged {
            anyhow::ensure!(map.len() == self.width.div_ceil(16) * self.height.div_ceil(16), "wrong block map size");
        }
        let mut out = std::ptr::null();
        // safety: the sizes were checked above, the encoder copies the frame and is done with the map when it
        // returns, and `out` lives until the next call, which needs `&mut self`.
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
        // safety: opened in `new` and closed only here.
        unsafe { lipslap_x264_close(self.handle) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 320;
    const H: usize = 208;

    // a gradient with a white 32x32 square that moves inside the top left 96x96.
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
        let mut encoder = Encoder::new(W, H, 24).unwrap();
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
            // 8 pixels in: the filter that smooths block edges may touch the border.
            let still = |p: &[u8]| (104..H).flat_map(|y| p[y * W..][..W].to_vec()).collect::<Vec<_>>();
            // it may be refined by a step or two at first, which no one can see, but must not drift.
            let change = still(picture).iter().zip(still(&decoded[if n < 20 { 0 } else { 20 }])).map(|(a, b)| a.abs_diff(b)).max().unwrap();
            assert!(change == 0 && n >= 20 || change <= 3 && n < 20, "the still part changed by {change} in frame {n}");
        }
    }

    #[test]
    fn sizes_it_cannot_encode_are_refused() {
        assert!(Encoder::new(333, 201, 24).is_err());
        assert!(Encoder::new(0, 0, 24).is_err());
        let mut encoder = Encoder::new(W, H, 24).unwrap();
        assert!(encoder.encode(&[0; 10], None).is_err());
        assert!(encoder.encode(&frame(0), Some(&[1; 3])).is_err());
    }
}
