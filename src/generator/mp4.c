// Writes the mp4 with ffmpeg's own library. Starting the ffmpeg command takes longer than the work itself.
// In C for the same reason as x264.c, the structs change between versions.
#include <libavformat/avformat.h>
#include <libavutil/mem.h>
#include <math.h>
#include <string.h>

// Size of what comes before the first picture in the stream, which is what the mp4 header needs.
static int headers_size(const uint8_t *data, int size) {
    for (int i = 0; i + 3 < size; i++) {
        int type = data[i + 3] & 31;
        if (data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 && type != 7 && type != 8) {
            return i > 0 && data[i - 1] == 0 ? i - 1 : i;
        }
    }
    return 0;
}

static int copy_song(AVFormatContext *in, int from, AVFormatContext *out, AVPacket *packet, double seconds) {
    AVStream *source = in->streams[from], *target = out->streams[1];
    int error;
    while ((error = av_read_frame(in, packet)) >= 0) {
        if (packet->stream_index != from) {
            av_packet_unref(packet);
            continue;
        }
        if (packet->pts != AV_NOPTS_VALUE && packet->pts * av_q2d(source->time_base) >= seconds) {
            av_packet_unref(packet);
            return 0;
        }
        packet->stream_index = 1;
        packet->pos = -1;
        av_packet_rescale_ts(packet, source->time_base, target->time_base);
        if ((error = av_interleaved_write_frame(out, packet)) < 0) return error;
    }
    return error == AVERROR_EOF ? 0 : error;
}

// `sizes` has the bytes of each frame, negative for the ones that don't need the frames before them.
// With a song, the frames repeat until it ends or gets to `max_seconds`. Returns 0, or an ffmpeg error.
int lipslap_write_mp4(const char *path, const uint8_t *h264, const int *sizes, int frames, int fps, int width, int height,
                      const char *song, double max_seconds) {
    AVFormatContext *in = NULL, *out = NULL;
    AVPacket *packet = av_packet_alloc();
    AVDictionary *options = NULL;
    int error, song_stream = -1, total = frames;
    double seconds = 0;
    if (!packet) return AVERROR(ENOMEM);
    av_log_set_level(AV_LOG_ERROR);

    if ((error = avformat_alloc_output_context2(&out, NULL, "mp4", path)) < 0) goto done;
    AVStream *video = avformat_new_stream(out, NULL);
    error = AVERROR(ENOMEM);
    if (!video) goto done;
    int headers = headers_size(h264, abs(sizes[0]));
    AVCodecParameters *p = video->codecpar;
    if (!(p->extradata = av_mallocz(headers + AV_INPUT_BUFFER_PADDING_SIZE))) goto done;
    memcpy(p->extradata, h264, headers);
    p->extradata_size = headers;
    p->codec_type = AVMEDIA_TYPE_VIDEO;
    p->codec_id = AV_CODEC_ID_H264;
    p->width = width;
    p->height = height;
    p->color_primaries = AVCOL_PRI_BT709;
    p->color_trc = AVCOL_TRC_BT709;
    p->color_space = AVCOL_SPC_BT709;
    p->color_range = AVCOL_RANGE_MPEG;
    video->time_base = (AVRational){1, fps};
    video->avg_frame_rate = (AVRational){fps, 1};

    if (song) {
        if ((error = avformat_open_input(&in, song, NULL, NULL)) < 0) goto done;
        if ((error = avformat_find_stream_info(in, NULL)) < 0) goto done;
        if ((error = song_stream = av_find_best_stream(in, AVMEDIA_TYPE_AUDIO, -1, -1, NULL, 0)) < 0) goto done;
        error = AVERROR_INVALIDDATA;
        if (in->duration <= 0) goto done;
        seconds = fmin((double)in->duration / AV_TIME_BASE, max_seconds);
        total = (int)ceil(seconds * fps);
        AVStream *audio = avformat_new_stream(out, NULL);
        error = AVERROR(ENOMEM);
        if (!audio) goto done;
        if ((error = avcodec_parameters_copy(audio->codecpar, in->streams[song_stream]->codecpar)) < 0) goto done;
        audio->codecpar->codec_tag = 0;
        audio->time_base = in->streams[song_stream]->time_base;
    }

    // by default it stops waiting for the song after 10 seconds, and writes all of it at the end of the file
    out->max_interleave_delta = 0;
    if ((error = avio_open(&out->pb, path, AVIO_FLAG_WRITE)) < 0) goto done;
    // the index goes first, so players can start before they have the whole file
    av_dict_set(&options, "movflags", "+faststart", 0);
    if ((error = avformat_write_header(out, &options)) < 0) goto done;

    const uint8_t *data = h264;
    for (int i = 0; i < total; i++) {
        if (i % frames == 0) data = h264;
        int size = abs(sizes[i % frames]);
        // copied, because ffmpeg reads a bit past the end of what we give it
        if ((error = av_new_packet(packet, size)) < 0) goto done;
        memcpy(packet->data, data, size);
        data += size;
        packet->flags = sizes[i % frames] < 0 ? AV_PKT_FLAG_KEY : 0;
        packet->pts = packet->dts = i;
        packet->duration = 1;
        av_packet_rescale_ts(packet, (AVRational){1, fps}, video->time_base);
        if ((error = av_interleaved_write_frame(out, packet)) < 0) goto done;
    }
    if (song && (error = copy_song(in, song_stream, out, packet, seconds)) < 0) goto done;
    error = av_write_trailer(out);

done:
    av_dict_free(&options);
    av_packet_free(&packet);
    avformat_close_input(&in);
    if (out) {
        int closed = avio_closep(&out->pb);
        if (error >= 0) error = closed;
    }
    avformat_free_context(out);
    return error < 0 ? error : 0;
}
