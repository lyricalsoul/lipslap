// In C because x264_param_t changes between versions: only the installed header knows its layout.
#include <stdint.h>
#include <stddef.h>
#include <x264.h>

x264_t *lipslap_x264_open(int width, int height, int fps) {
    x264_param_t p;
    if (x264_param_default_preset(&p, "superfast", NULL) < 0) return NULL;
    p.i_width = width;
    p.i_height = height;
    p.i_csp = X264_CSP_I420;
    p.i_fps_num = fps;
    p.i_fps_den = 1;
    p.b_vfr_input = 0;
    p.i_threads = 1;
    p.i_log_level = X264_LOG_ERROR;
    p.b_annexb = 1;
    p.b_repeat_headers = 1;
    // not crf: that analyses a smaller copy of every whole frame, a third of the time spent here.
    p.rc.i_rc_method = X264_RC_CQP;
    p.rc.i_qp_constant = 18;
    // one frame in, one frame out: nothing is looked at ahead of time.
    p.rc.i_lookahead = 0;
    p.i_sync_lookahead = 0;
    p.rc.b_mb_tree = 0;
    p.i_bframe = 0;
    p.i_scenecut_threshold = 0;
    p.i_keyint_max = X264_KEYINT_MAX_INFINITE;
    p.analyse.i_weighted_pred = 0;
    p.analyse.b_mb_info = 1;
    p.vui.b_fullrange = 0;
    p.vui.i_colorprim = p.vui.i_transfer = p.vui.i_colmatrix = 1; // bt.709
    if (x264_param_apply_profile(&p, "high") < 0) return NULL;
    return x264_encoder_open(&p);
}

// Returns the size of the encoded frame, which stays valid until the next call. Negative on failure.
int lipslap_x264_encode(x264_t *encoder, const uint8_t *i420, int width, int height, int64_t index,
                        const uint8_t *unchanged, const uint8_t **out) {
    x264_picture_t in, encoded;
    x264_nal_t *nals;
    int count;
    x264_picture_init(&in);
    in.i_pts = index;
    in.img.i_csp = X264_CSP_I420;
    in.img.i_plane = 3;
    in.img.plane[0] = (uint8_t *)i420;
    in.img.plane[1] = in.img.plane[0] + width * height;
    in.img.plane[2] = in.img.plane[1] + width * height / 4;
    in.img.i_stride[0] = width;
    in.img.i_stride[1] = in.img.i_stride[2] = width / 2;
    in.prop.mb_info = (uint8_t *)unchanged; // 1 is X264_MBINFO_CONSTANT
    int size = x264_encoder_encode(encoder, &nals, &count, &in, &encoded);
    *out = size > 0 ? nals[0].p_payload : NULL;
    return size;
}

void lipslap_x264_close(x264_t *encoder) { x264_encoder_close(encoder); }

_Static_assert(X264_MBINFO_CONSTANT == 1, "the callers' map uses 1 for unchanged");
