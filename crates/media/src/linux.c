// Screen and sound capture through PipeWire, and video encoding through FFmpeg.
//
// Encoding goes through FFmpeg so that one path covers NVENC, VAAPI, Vulkan Video and software.
// All of it is driven from a single Rust thread; PipeWire runs its own loop thread.

#include <libavcodec/avcodec.h>
#include <libavfilter/avfilter.h>
#include <libavfilter/buffersink.h>
#include <libavfilter/buffersrc.h>
#include <libavutil/hwcontext.h>
#include <libavutil/hwcontext_drm.h>
#include <libavutil/imgutils.h>
#include <libavutil/opt.h>
#include <libswscale/swscale.h>
#include <fcntl.h>
#include <pipewire/pipewire.h>
#include <signal.h>
#include <spa/param/audio/format-utils.h>
#include <spa/param/video/format-utils.h>
#include <spa/param/props.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

#define DRM_LINEAR 0ULL

typedef struct {
    int w, h, stride;
    int pixfmt; // AVPixelFormat
    const uint8_t *data; // NULL for DMA-BUF
    int fd;
    uint32_t offset;
    size_t size;
} ds_img;

// ---------------------------------------------------------------- screen capture

typedef struct {
    struct pw_thread_loop *loop;
    struct pw_context *ctx;
    struct pw_core *core;
    struct pw_stream *stream;
    struct spa_hook stream_hook;
    struct pw_buffer *held; // newest frame, kept until the next so a still screen can be encoded again
    int fresh;              // it has not been taken yet
    int w, h, pixfmt, dmabuf, dead;
    int fps, allow_dmabuf;
    char err[200];
} ds_cap;

static void cap_state(void *u, enum pw_stream_state old, enum pw_stream_state st, const char *err) {
    ds_cap *c = u;
    if (st == PW_STREAM_STATE_ERROR || (st == PW_STREAM_STATE_UNCONNECTED && old != st)) {
        c->dead = 1;
        snprintf(c->err, sizeof c->err, "screen stream ended%s%s", err ? ": " : "", err ? err : "");
        pw_thread_loop_signal(c->loop, false);
    }
}

static void cap_param(void *u, uint32_t id, const struct spa_pod *p) {
    ds_cap *c = u;
    if (!p || id != SPA_PARAM_Format) return;
    struct spa_video_info_raw i = {0};
    if (spa_format_video_raw_parse(p, &i) < 0) return;
    c->w = i.size.width;
    c->h = i.size.height;
    switch (i.format) {
    case SPA_VIDEO_FORMAT_BGRx: case SPA_VIDEO_FORMAT_BGRA: c->pixfmt = AV_PIX_FMT_BGR0; break;
    case SPA_VIDEO_FORMAT_RGBx: case SPA_VIDEO_FORMAT_RGBA: c->pixfmt = AV_PIX_FMT_RGB0; break;
    default: return;
    }
    c->dmabuf = spa_pod_find_prop(p, NULL, SPA_FORMAT_VIDEO_modifier) != NULL;
    uint8_t b[512];
    struct spa_pod_builder pb = SPA_POD_BUILDER_INIT(b, sizeof b);
    int types = c->dmabuf ? 1 << SPA_DATA_DmaBuf : 1 << SPA_DATA_MemFd | 1 << SPA_DATA_MemPtr;
    const struct spa_pod *params[1] = {spa_pod_builder_add_object(&pb,
        SPA_TYPE_OBJECT_ParamBuffers, SPA_PARAM_Buffers,
        SPA_PARAM_BUFFERS_buffers, SPA_POD_CHOICE_RANGE_Int(6, 3, 16),
        SPA_PARAM_BUFFERS_dataType, SPA_POD_CHOICE_FLAGS_Int(types))};
    pw_stream_update_params(c->stream, params, 1);
}

static void cap_remove(void *u, struct pw_buffer *b) {
    ds_cap *c = u;
    if (c->held == b) {
        c->held = NULL;
        c->fresh = 0;
    }
}

static void cap_process(void *u) {
    ds_cap *c = u;
    struct pw_buffer *b, *fresh = NULL;
    while ((b = pw_stream_dequeue_buffer(c->stream))) {
        struct spa_buffer *s = b->buffer;
        struct spa_data *d = &s->datas[0];
        // Some compositors send buffers without a picture, for cursor or metadata updates.
        int usable = d->chunk && !(d->chunk->flags & SPA_CHUNK_FLAG_CORRUPTED) &&
                     (d->type == SPA_DATA_DmaBuf || (d->data && d->chunk->size));
        if (!usable) {
            pw_stream_queue_buffer(c->stream, b);
            continue;
        }
        if (fresh) pw_stream_queue_buffer(c->stream, fresh);
        fresh = b;
    }
    if (!fresh) return;
    if (c->held) pw_stream_queue_buffer(c->stream, c->held);
    c->held = fresh;
    c->fresh = 1;
    pw_thread_loop_signal(c->loop, false);
}

static const struct pw_stream_events cap_events = {
    PW_VERSION_STREAM_EVENTS,
    .state_changed = cap_state,
    .param_changed = cap_param,
    .remove_buffer = cap_remove,
    .process = cap_process,
};

static const struct spa_pod *cap_format(struct spa_pod_builder *b, int w, int h, int fps, int dmabuf) {
    struct spa_pod_frame f;
    spa_pod_builder_push_object(b, &f, SPA_TYPE_OBJECT_Format, SPA_PARAM_EnumFormat);
    spa_pod_builder_add(b,
        SPA_FORMAT_mediaType, SPA_POD_Id(SPA_MEDIA_TYPE_video),
        SPA_FORMAT_mediaSubtype, SPA_POD_Id(SPA_MEDIA_SUBTYPE_raw),
        SPA_FORMAT_VIDEO_format, SPA_POD_CHOICE_ENUM_Id(5, SPA_VIDEO_FORMAT_BGRx,
            SPA_VIDEO_FORMAT_BGRx, SPA_VIDEO_FORMAT_BGRA, SPA_VIDEO_FORMAT_RGBx, SPA_VIDEO_FORMAT_RGBA), 0);
    if (dmabuf) {
        // Only linear buffers: every encoder can import them, whatever the GPU's tiling is.
        spa_pod_builder_prop(b, SPA_FORMAT_VIDEO_modifier, SPA_POD_PROP_FLAG_MANDATORY);
        spa_pod_builder_long(b, DRM_LINEAR);
    }
    spa_pod_builder_add(b,
        SPA_FORMAT_VIDEO_size, SPA_POD_CHOICE_RANGE_Rectangle(&SPA_RECTANGLE(w, h),
            &SPA_RECTANGLE(1, 1), &SPA_RECTANGLE(16384, 16384)),
        // 0/1 means "whenever the picture changes"; the cap is what limits the rate.
        SPA_FORMAT_VIDEO_framerate, SPA_POD_Fraction(&SPA_FRACTION(0, 1)),
        SPA_FORMAT_VIDEO_maxFramerate, SPA_POD_CHOICE_RANGE_Fraction(&SPA_FRACTION(fps, 1),
            &SPA_FRACTION(1, 1), &SPA_FRACTION(fps, 1)), 0);
    return spa_pod_builder_pop(b, &f);
}

void ds_cap_close(ds_cap *c) {
    if (!c) return;
    if (c->loop) pw_thread_loop_stop(c->loop);
    if (c->stream) pw_stream_destroy(c->stream);
    if (c->core) pw_core_disconnect(c->core);
    if (c->ctx) pw_context_destroy(c->ctx);
    if (c->loop) pw_thread_loop_destroy(c->loop);
    free(c);
}

// Starts receiving `node`, instead of the one before if there was one. Call with the loop locked.
// `w` and `h` matter only to virtual monitors, which take on the size they are asked for.
static int cap_connect(ds_cap *c, uint32_t node, int w, int h) {
    if (w <= 0 || h <= 0) w = 1920, h = 1080;
    if (c->stream) {
        // Without its events, or its end would look like the end of the capture.
        spa_hook_remove(&c->stream_hook);
        pw_stream_destroy(c->stream);
        c->held = NULL;
        c->fresh = c->w = c->h = 0;
    }
    c->stream = pw_stream_new(c->core, "deskstream", pw_properties_new(PW_KEY_MEDIA_TYPE, "Video",
        PW_KEY_MEDIA_CATEGORY, "Capture", PW_KEY_MEDIA_ROLE, "Screen", NULL));
    if (!c->stream) return 0;
    spa_zero(c->stream_hook);
    pw_stream_add_listener(c->stream, &c->stream_hook, &cap_events, c);
    uint8_t b[2048];
    struct spa_pod_builder pb = SPA_POD_BUILDER_INIT(b, sizeof b);
    const struct spa_pod *params[2];
    int n = 0;
    if (c->allow_dmabuf) params[n++] = cap_format(&pb, w, h, c->fps, 1);
    params[n++] = cap_format(&pb, w, h, c->fps, 0);
    return pw_stream_connect(c->stream, PW_DIRECTION_INPUT, node,
               PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS, params, n) >= 0;
}

// Takes ownership of `fd`.
ds_cap *ds_cap_open(int fd, uint32_t node, int w, int h, int fps, int dmabuf) {
    pw_init(NULL, NULL);
    ds_cap *c = calloc(1, sizeof *c);
    c->fps = fps;
    c->allow_dmabuf = dmabuf;
    c->loop = pw_thread_loop_new("deskstream-video", NULL);
    c->ctx = c->loop ? pw_context_new(pw_thread_loop_get_loop(c->loop), NULL, 0) : NULL;
    if (!c->ctx || pw_thread_loop_start(c->loop) < 0) {
        close(fd);
        ds_cap_close(c);
        return NULL;
    }
    pw_thread_loop_lock(c->loop);
    c->core = pw_context_connect_fd(c->ctx, fd, NULL, 0); // closes fd on failure too
    int ok = c->core && cap_connect(c, node, w, h);
    pw_thread_loop_unlock(c->loop);
    if (!ok) {
        ds_cap_close(c);
        return NULL;
    }
    return c;
}

// Continues with another screen of the same portal session. 0 when that failed.
int ds_cap_switch(ds_cap *c, uint32_t node, int w, int h) {
    pw_thread_loop_lock(c->loop);
    int ok = cap_connect(c, node, w, h);
    pw_thread_loop_unlock(c->loop);
    return ok;
}

void ds_cap_active(ds_cap *c, int on) {
    pw_thread_loop_lock(c->loop);
    if (c->stream) pw_stream_set_active(c->stream, on);
    pw_thread_loop_unlock(c->loop);
}

// 1: `out` describes a frame, valid until ds_cap_release. 0: nothing in time. -1: ended.
// With a negative timeout the newest frame is returned even if it was taken before.
// The loop stays locked while a frame is out, so its memory cannot disappear underneath us.
int ds_cap_wait(ds_cap *c, int64_t timeout_us, ds_img *out) {
    struct timespec until;
    pw_thread_loop_lock(c->loop);
    if (timeout_us < 0 && c->held) c->fresh = 1;
    pw_thread_loop_get_time(c->loop, &until, timeout_us < 0 ? 0 : timeout_us * 1000);
    while (!c->fresh && !c->dead)
        if (pw_thread_loop_timed_wait_full(c->loop, &until) != 0) break;
    if (c->dead || !c->fresh) {
        int r = c->dead ? -1 : 0;
        pw_thread_loop_unlock(c->loop);
        return r;
    }
    c->fresh = 0;
    struct spa_data *d = &c->held->buffer->datas[0];
    *out = (ds_img){.w = c->w, .h = c->h, .stride = d->chunk->stride, .pixfmt = c->pixfmt, .fd = -1};
    if (!out->stride) out->stride = c->w * 4;
    if (d->type == SPA_DATA_DmaBuf) {
        out->fd = d->fd;
        out->offset = d->chunk->offset;
        out->size = (size_t)out->stride * c->h + out->offset;
    } else {
        uint32_t off = d->maxsize ? d->chunk->offset % d->maxsize : 0;
        if ((uint64_t)off + (uint64_t)out->stride * (c->h - 1) + c->w * 4 > d->maxsize) {
            // Buffer from before a resize: skip it.
            pw_thread_loop_unlock(c->loop);
            return 0;
        }
        out->data = (const uint8_t *)d->data + off;
    }
    return 1;
}

void ds_cap_release(ds_cap *c) { pw_thread_loop_unlock(c->loop); }

const char *ds_cap_error(ds_cap *c) { return c->err; }

// ---------------------------------------------------------------- sound capture

typedef void (*ds_audio_cb)(void *user, const float *stereo, int frames);

typedef struct {
    struct pw_thread_loop *loop;
    struct pw_stream *stream;
    ds_audio_cb cb;
    void *user;
} ds_audio;

static void audio_process(void *u) {
    ds_audio *a = u;
    struct pw_buffer *b = pw_stream_dequeue_buffer(a->stream);
    if (!b) return;
    struct spa_data *d = &b->buffer->datas[0];
    if (d->data && d->chunk->size) {
        uint32_t off = SPA_MIN(d->chunk->offset, d->maxsize);
        uint32_t size = SPA_MIN(d->chunk->size, d->maxsize - off);
        a->cb(a->user, (const float *)((const uint8_t *)d->data + off), size / 8);
    }
    pw_stream_queue_buffer(a->stream, b);
}

static const struct pw_stream_events audio_events = {PW_VERSION_STREAM_EVENTS, .process = audio_process};

void ds_audio_close(ds_audio *a) {
    if (!a) return;
    if (a->loop) pw_thread_loop_stop(a->loop);
    if (a->stream) pw_stream_destroy(a->stream);
    if (a->loop) pw_thread_loop_destroy(a->loop);
    free(a);
}

// Records what the default output is playing, as 48 kHz stereo float.
ds_audio *ds_audio_open(ds_audio_cb cb, void *user) {
    pw_init(NULL, NULL);
    ds_audio *a = calloc(1, sizeof *a);
    a->cb = cb;
    a->user = user;
    a->loop = pw_thread_loop_new("deskstream-audio", NULL);
    if (a->loop)
        a->stream = pw_stream_new_simple(pw_thread_loop_get_loop(a->loop), "deskstream",
            pw_properties_new(PW_KEY_MEDIA_TYPE, "Audio", PW_KEY_MEDIA_CATEGORY, "Capture",
                PW_KEY_MEDIA_ROLE, "Screen", PW_KEY_STREAM_CAPTURE_SINK, "true",
                PW_KEY_NODE_LATENCY, "480/48000", NULL),
            &audio_events, a);
    uint8_t b[1024];
    struct spa_pod_builder pb = SPA_POD_BUILDER_INIT(b, sizeof b);
    const struct spa_pod *params[1] = {spa_format_audio_raw_build(&pb, SPA_PARAM_EnumFormat,
        &SPA_AUDIO_INFO_RAW_INIT(.format = SPA_AUDIO_FORMAT_F32, .rate = 48000, .channels = 2))};
    if (!a->stream ||
        pw_stream_connect(a->stream, PW_DIRECTION_INPUT, PW_ID_ANY,
            PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS, params, 1) < 0 ||
        pw_thread_loop_start(a->loop) < 0) {
        ds_audio_close(a);
        return NULL;
    }
    return a;
}

// ---------------------------------------------------------------- microphone

typedef void (*ds_mic_cb)(void *user, float *mono, int frames);

typedef struct {
    struct pw_thread_loop *loop;
    struct pw_stream *stream;
    ds_mic_cb cb;
    void *user;
} ds_mic;

static void mic_process(void *u) {
    ds_mic *m = u;
    struct pw_buffer *b = pw_stream_dequeue_buffer(m->stream);
    if (!b) return;
    struct spa_data *d = &b->buffer->datas[0];
    if (d->data) {
        uint32_t n = d->maxsize / 4;
        n = SPA_MIN(n, b->requested ? b->requested : 480);
        m->cb(m->user, d->data, n);
        d->chunk->offset = 0;
        d->chunk->stride = 4;
        d->chunk->size = n * 4;
    }
    pw_stream_queue_buffer(m->stream, b);
}

static const struct pw_stream_events mic_events = {PW_VERSION_STREAM_EVENTS, .process = mic_process};

void ds_mic_close(ds_mic *m) {
    if (!m) return;
    if (m->loop) pw_thread_loop_stop(m->loop);
    if (m->stream) pw_stream_destroy(m->stream);
    if (m->loop) pw_thread_loop_destroy(m->loop);
    free(m);
}

// Makes a microphone that apps can choose. `cb` runs whenever one of them records from it.
ds_mic *ds_mic_open(ds_mic_cb cb, void *user) {
    pw_init(NULL, NULL);
    ds_mic *m = calloc(1, sizeof *m);
    m->cb = cb;
    m->user = user;
    m->loop = pw_thread_loop_new("deskstream-mic", NULL);
    if (m->loop)
        m->stream = pw_stream_new_simple(pw_thread_loop_get_loop(m->loop), "Deskstream microphone",
            pw_properties_new(PW_KEY_MEDIA_TYPE, "Audio", PW_KEY_MEDIA_CLASS, "Audio/Source",
                PW_KEY_NODE_NAME, "deskstream-microphone", PW_KEY_NODE_DESCRIPTION, "Deskstream microphone",
                PW_KEY_NODE_VIRTUAL, "true", PW_KEY_NODE_LATENCY, "480/48000",
                // Below real ones, so that it does not become the default next to them.
                PW_KEY_PRIORITY_SESSION, "100", PW_KEY_PRIORITY_DRIVER, "100", NULL),
            &mic_events, m);
    uint8_t b[1024];
    struct spa_pod_builder pb = SPA_POD_BUILDER_INIT(b, sizeof b);
    const struct spa_pod *params[1] = {spa_format_audio_raw_build(&pb, SPA_PARAM_EnumFormat,
        &SPA_AUDIO_INFO_RAW_INIT(.format = SPA_AUDIO_FORMAT_F32, .rate = 48000, .channels = 1, .position = {SPA_AUDIO_CHANNEL_MONO}))};
    if (!m->stream ||
        pw_stream_connect(m->stream, PW_DIRECTION_OUTPUT, PW_ID_ANY,
            PW_STREAM_FLAG_MAP_BUFFERS | PW_STREAM_FLAG_RT_PROCESS, params, 1) < 0 ||
        pw_thread_loop_start(m->loop) < 0) {
        ds_mic_close(m);
        return NULL;
    }
    return m;
}

// ---------------------------------------------------------------- encoding

enum { NVENC, VAAPI, VAAPI_LP, VULKAN, SOFTWARE };

typedef struct {
    int kind;
    AVCodecContext *c;
    AVFilterGraph *graph;
    AVFilterContext *src, *sink;
    AVBufferRef *dev, *drm_dev, *drm_frames;
    struct SwsContext *sws;
    AVFrame *last; // most recent picture, ready to encode again
    AVPacket *pkt;
    int64_t pts;
    int src_w, src_h, src_fmt, src_dmabuf;
} ds_enc;

void ds_enc_close(ds_enc *e) {
    if (!e) return;
    av_frame_free(&e->last);
    av_packet_free(&e->pkt);
    avcodec_free_context(&e->c);
    avfilter_graph_free(&e->graph);
    av_buffer_unref(&e->drm_frames);
    av_buffer_unref(&e->drm_dev);
    av_buffer_unref(&e->dev);
    sws_freeContext(e->sws);
    free(e);
}

static int fail(char *err, int n, const char *what, int code) {
    char b[AV_ERROR_MAX_STRING_SIZE] = "";
    av_strerror(code, b, sizeof b);
    snprintf(err, n, "%s: %s", what, b);
    return code < 0 ? code : -1;
}

// Upload (or import) plus colour conversion and scaling, all on the GPU.
static int open_filters(ds_enc *e, const char *gpu, int w, int h, char *err, int en) {
    int vulkan = e->kind == VULKAN, r;
    enum AVHWDeviceType type = vulkan ? AV_HWDEVICE_TYPE_VULKAN : AV_HWDEVICE_TYPE_VAAPI;
    const char *node = gpu && *gpu ? gpu : "/dev/dri/renderD128";
    if (e->src_dmabuf) {
        if ((r = av_hwdevice_ctx_create(&e->drm_dev, AV_HWDEVICE_TYPE_DRM, node, NULL, 0)) < 0)
            return fail(err, en, "open GPU", r);
        r = av_hwdevice_ctx_create_derived(&e->dev, type, e->drm_dev, 0);
    } else {
        r = av_hwdevice_ctx_create(&e->dev, type, vulkan ? NULL : node, NULL, 0);
    }
    if (r < 0) return fail(err, en, "open GPU", r);

    e->graph = avfilter_graph_alloc();
    e->src = avfilter_graph_alloc_filter(e->graph, avfilter_get_by_name("buffer"), "in");
    AVBufferSrcParameters *p = av_buffersrc_parameters_alloc();
    p->width = e->src_w;
    p->height = e->src_h;
    p->time_base = e->c->time_base;
    p->format = e->src_fmt;
    if (e->src_dmabuf) {
        p->format = AV_PIX_FMT_DRM_PRIME;
        e->drm_frames = av_hwframe_ctx_alloc(e->drm_dev);
        AVHWFramesContext *f = (void *)e->drm_frames->data;
        f->format = AV_PIX_FMT_DRM_PRIME;
        f->sw_format = e->src_fmt;
        f->width = e->src_w;
        f->height = e->src_h;
        if ((r = av_hwframe_ctx_init(e->drm_frames)) < 0) {
            av_free(p);
            return fail(err, en, "describe DMA-BUF", r);
        }
        p->hw_frames_ctx = e->drm_frames;
    }
    r = av_buffersrc_parameters_set(e->src, p);
    av_free(p);
    if (r < 0 || (r = avfilter_init_str(e->src, NULL)) < 0) return fail(err, en, "filter input", r);
    if ((r = avfilter_graph_create_filter(&e->sink, avfilter_get_by_name("buffersink"), "out", NULL, NULL, e->graph)) < 0)
        return fail(err, en, "filter output", r);

    char size[128];
    snprintf(size, sizeof size, "w=%d:h=%d:format=nv12%s", w, h, vulkan ? ":out_range=tv" : ":out_color_matrix=bt709:out_range=tv");
    const char *steps[][2] = {{e->src_dmabuf ? "hwmap" : "hwupload", NULL}, {vulkan ? "scale_vulkan" : "scale_vaapi", size}};
    AVFilterContext *last = e->src;
    for (int i = 0; i < 2; i++) {
        AVFilterContext *f = avfilter_graph_alloc_filter(e->graph, avfilter_get_by_name(steps[i][0]), steps[i][0]);
        if (!f) return fail(err, en, steps[i][0], AVERROR_FILTER_NOT_FOUND);
        // Newer versions of FFmpeg want the GPU before the filter is initialised.
        f->hw_device_ctx = av_buffer_ref(e->dev);
        if ((r = avfilter_init_str(f, steps[i][1])) < 0 || (r = avfilter_link(last, 0, f, 0)) < 0)
            return fail(err, en, steps[i][0], r);
        last = f;
    }
    if ((r = avfilter_link(last, 0, e->sink, 0)) < 0) return fail(err, en, "build filters", r);
    if ((r = avfilter_graph_config(e->graph, NULL)) < 0) return fail(err, en, "start filters", r);
    AVBufferRef *hf = av_buffersink_get_hw_frames_ctx(e->sink);
    if (!hf) return fail(err, en, "filters gave no GPU frames", AVERROR(EINVAL));
    e->c->hw_frames_ctx = av_buffer_ref(hf);
    e->c->pix_fmt = vulkan ? AV_PIX_FMT_VULKAN : AV_PIX_FMT_VAAPI;
    return 0;
}

static void set_rate(AVCodecContext *c, int64_t bps, int fps) {
    c->bit_rate = c->rc_max_rate = bps;
    // Two frames of buffer: enough for quality, small enough that a frame never queues for long.
    c->rc_buffer_size = bps * 2 / fps;
}

static AVCodecContext *new_codec(const AVCodec *codec, int w, int h, int fps, int64_t bps) {
    AVCodecContext *c = avcodec_alloc_context3(codec);
    c->width = w;
    c->height = h;
    c->time_base = (AVRational){1, fps};
    c->framerate = (AVRational){fps, 1};
    c->gop_size = 1 << 20; // keyframes only on request
    c->max_b_frames = 0;
    c->color_range = AVCOL_RANGE_MPEG;
    c->colorspace = AVCOL_SPC_BT709;
    c->color_primaries = AVCOL_PRI_BT709;
    c->color_trc = AVCOL_TRC_BT709;
    c->flags |= AV_CODEC_FLAG_LOW_DELAY;
    set_rate(c, bps, fps);
    return c;
}

// What the encoders need that take their frames from the GPU.
static void gpu_options(int kind, AVDictionary **o) {
    av_dict_set(o, "rc_mode", kind == VULKAN ? "cbr" : "CBR", 0);
    av_dict_set(o, "async_depth", "1", 0);
    if (kind == VAAPI_LP) av_dict_set(o, "low_power", "1", 0);
    if (kind == VULKAN) {
        av_dict_set(o, "tune", "ull", 0);
        av_dict_set(o, "usage", "stream", 0);
    }
}

// `which`: 0 for H.264, 1 for HEVC, 2 for AV1.
ds_enc *ds_enc_open(int kind, int which, const char *gpu, const ds_img *img, int w, int h, int fps,
                    int64_t bps, char *err, int en) {
    static const char *names[][3] = {{"h264_nvenc", "hevc_nvenc", "av1_nvenc"}, {"h264_vaapi", "hevc_vaapi", "av1_vaapi"},
        {"h264_vaapi", "hevc_vaapi", "av1_vaapi"}, {"h264_vulkan", "hevc_vulkan", "av1_vulkan"}, {"libx264", NULL, NULL}};
    const char *name = names[kind][which];
    const AVCodec *codec = name ? avcodec_find_encoder_by_name(name) : NULL;
    if (!codec) {
        snprintf(err, en, "not in this FFmpeg build");
        return NULL;
    }
    av_log_set_level(getenv("DESKSTREAM_FFMPEG_LOG") ? AV_LOG_VERBOSE : AV_LOG_FATAL);
    ds_enc *e = calloc(1, sizeof *e);
    e->kind = kind;
    e->src_w = img->w;
    e->src_h = img->h;
    e->src_fmt = img->pixfmt;
    e->src_dmabuf = !img->data;
    e->pkt = av_packet_alloc();
    e->last = av_frame_alloc();
    AVCodecContext *c = e->c = new_codec(codec, w, h, fps, bps);
    AVDictionary *o = NULL;
    int r = 0;
    if (kind == NVENC || kind == SOFTWARE) {
        if (e->src_dmabuf) {
            snprintf(err, en, "cannot read DMA-BUF frames; set zero_copy = false");
            ds_enc_close(e);
            return NULL;
        }
        if (kind == NVENC) {
            // NVENC takes RGB directly and converts it with the BT.601 matrix.
            c->pix_fmt = img->pixfmt;
            c->colorspace = AVCOL_SPC_SMPTE170M;
            av_dict_set(&o, "preset", "p3", 0);
            av_dict_set(&o, "tune", "ull", 0);
            av_dict_set(&o, "rc", "cbr", 0);
            av_dict_set(&o, "delay", "0", 0);
            av_dict_set(&o, "zerolatency", "1", 0);
        } else {
            c->pix_fmt = AV_PIX_FMT_YUV420P;
            c->thread_count = 0;
            c->thread_type = FF_THREAD_SLICE;
            av_dict_set(&o, "preset", "ultrafast", 0);
            av_dict_set(&o, "tune", "zerolatency", 0);
            av_dict_set(&o, "x264-params", "scenecut=0", 0);
        }
        av_dict_set(&o, "forced-idr", "1", 0);
        e->last->format = c->pix_fmt;
        e->last->width = w;
        e->last->height = h;
        e->last->colorspace = c->colorspace;
        e->last->color_range = c->color_range;
        r = av_frame_get_buffer(e->last, 0);
        if (r >= 0 && (w != img->w || h != img->h || (int)c->pix_fmt != img->pixfmt)) {
            e->sws = sws_alloc_context();
            av_opt_set_int(e->sws, "srcw", img->w, 0);
            av_opt_set_int(e->sws, "srch", img->h, 0);
            av_opt_set_int(e->sws, "src_format", img->pixfmt, 0);
            av_opt_set_int(e->sws, "dstw", w, 0);
            av_opt_set_int(e->sws, "dsth", h, 0);
            av_opt_set_int(e->sws, "dst_format", c->pix_fmt, 0);
            av_opt_set_int(e->sws, "sws_flags", w == img->w ? SWS_FAST_BILINEAR : SWS_BILINEAR, 0);
            av_opt_set_int(e->sws, "threads", 0, 0);
            const int *k = sws_getCoefficients(SWS_CS_ITU709);
            sws_setColorspaceDetails(e->sws, k, 1, k, 0, 0, 1 << 16, 1 << 16);
            r = sws_init_context(e->sws, NULL, NULL);
        }
        if (r < 0) fail(err, en, "prepare frames", r);
    } else {
        gpu_options(kind, &o);
        r = open_filters(e, gpu, w, h, err, en);
    }
    if (r >= 0 && (r = avcodec_open2(c, codec, &o)) < 0) fail(err, en, "open encoder", r);
    av_dict_free(&o);
    if (r < 0) {
        ds_enc_close(e);
        return NULL;
    }
    return e;
}

static void free_drm(void *opaque, uint8_t *data) { av_free(data); }
static void keep(void *opaque, uint8_t *data) {} // the memory belongs to PipeWire

// Makes `img` the picture that the next ds_enc_encode call sends. Done with `img` on return.
// Returns 1 without touching it when the picture no longer matches what the encoder was opened for.
int ds_enc_load(ds_enc *e, const ds_img *img) {
    int r;
    if (img->w != e->src_w || img->h != e->src_h || img->pixfmt != e->src_fmt || (img->data == NULL) != e->src_dmabuf) return 1;
    if (e->kind == NVENC || e->kind == SOFTWARE) {
        if ((r = av_frame_make_writable(e->last)) < 0) return r;
        const uint8_t *src[4] = {img->data};
        int stride[4] = {img->stride};
        if (e->sws) {
            // Slices are scaled in parallel when frames are refcounted, so wrap without copying.
            AVFrame *f = av_frame_alloc();
            f->format = img->pixfmt;
            f->width = img->w;
            f->height = img->h;
            f->data[0] = (uint8_t *)img->data;
            f->linesize[0] = img->stride;
            f->buf[0] = av_buffer_create((uint8_t *)img->data, (size_t)img->stride * img->h, keep, NULL, AV_BUFFER_FLAG_READONLY);
            r = f->buf[0] ? sws_scale_frame(e->sws, e->last, f) : AVERROR(ENOMEM);
            av_frame_free(&f);
            return r < 0 ? r : 0;
        }
        av_image_copy(e->last->data, e->last->linesize, src, stride, img->pixfmt, img->w, img->h);
        return 0;
    }
    AVFrame *f = av_frame_alloc();
    f->width = img->w;
    f->height = img->h;
    f->pts = e->pts;
    if (e->src_dmabuf) {
        AVDRMFrameDescriptor *d = av_mallocz(sizeof *d);
        d->nb_objects = 1;
        d->objects[0].fd = img->fd;
        d->objects[0].size = img->size;
        d->objects[0].format_modifier = DRM_LINEAR;
        d->nb_layers = 1;
        // DRM names formats by little-endian word: XR24 is BGRx in memory, XB24 is RGBx.
        d->layers[0].format = img->pixfmt == AV_PIX_FMT_BGR0 ? MKTAG('X', 'R', '2', '4') : MKTAG('X', 'B', '2', '4');
        d->layers[0].nb_planes = 1;
        d->layers[0].planes[0].offset = img->offset;
        d->layers[0].planes[0].pitch = img->stride;
        f->format = AV_PIX_FMT_DRM_PRIME;
        f->data[0] = (uint8_t *)d;
        f->buf[0] = av_buffer_create((uint8_t *)d, sizeof *d, free_drm, NULL, 0);
        f->hw_frames_ctx = av_buffer_ref(e->drm_frames);
    } else {
        f->format = img->pixfmt;
        if (e->kind == VULKAN) {
            // It may read the memory after this call, which PipeWire needs back by then.
            if ((r = av_frame_get_buffer(f, 0)) < 0) {
                av_frame_free(&f);
                return r;
            }
            const uint8_t *src[4] = {img->data};
            int stride[4] = {img->stride};
            av_image_copy(f->data, f->linesize, src, stride, img->pixfmt, img->w, img->h);
        } else {
            f->data[0] = (uint8_t *)img->data;
            f->linesize[0] = img->stride;
            f->buf[0] = av_buffer_create((uint8_t *)img->data, (size_t)img->stride * img->h, keep, NULL, AV_BUFFER_FLAG_READONLY);
            if (!f->buf[0]) {
                av_frame_free(&f);
                return AVERROR(ENOMEM);
            }
        }
    }
    r = av_buffersrc_add_frame(e->src, f);
    av_frame_free(&f);
    if (r < 0) return r;
    av_frame_unref(e->last);
    r = av_buffersink_get_frame(e->sink, e->last);
    return r < 0 ? r : 0;
}

// Encodes the loaded picture. 1: `data`/`size`/`key` are set until the next call. 0: no output yet.
int ds_enc_encode(ds_enc *e, int force_key, const uint8_t **data, int *size, int *key) {
    e->last->pts = e->pts++;
    e->last->pict_type = force_key ? AV_PICTURE_TYPE_I : AV_PICTURE_TYPE_NONE;
    int r = avcodec_send_frame(e->c, e->last);
    if (r < 0) return r;
    av_packet_unref(e->pkt);
    r = avcodec_receive_packet(e->c, e->pkt);
    if (r == AVERROR(EAGAIN)) return 0;
    if (r < 0) return r;
    *data = e->pkt->data;
    *size = e->pkt->size;
    *key = !!(e->pkt->flags & AV_PKT_FLAG_KEY);
    return 1;
}

// 1 when applied to the running encoder, 0 when it has to be reopened.
int ds_enc_bitrate(ds_enc *e, int64_t bps, int fps) {
    if (e->kind != NVENC && e->kind != SOFTWARE) return 0;
    set_rate(e->c, bps, fps);
    return 1;
}

// For encoders that cannot change the rate while they run: a new one that goes on with the same
// frames and filters. 0 when that failed, and the encoder can only be closed then.
int ds_enc_restart(ds_enc *e, int64_t bps, int fps) {
    if (e->kind == NVENC || e->kind == SOFTWARE) return 0;
    AVCodecContext *old = e->c, *c = new_codec(old->codec, old->width, old->height, fps, bps);
    c->pix_fmt = old->pix_fmt;
    c->hw_frames_ctx = av_buffer_ref(old->hw_frames_ctx);
    const AVCodec *codec = old->codec;
    avcodec_free_context(&e->c);
    e->c = c;
    AVDictionary *o = NULL;
    gpu_options(e->kind, &o);
    int r = avcodec_open2(c, codec, &o);
    av_dict_free(&o);
    return r >= 0;
}

// ---- Some drivers abort the program when the GPU hangs. That leaves a note for the next start.

static char abort_file[4096];
static volatile sig_atomic_t watching;

static void on_abort(int sig) {
    if (watching) {
        int fd = open(abort_file, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0600);
        if (fd >= 0) {
            if (write(fd, "x", 1) < 0) {} // nothing to be done about it
            close(fd);
        }
    }
    // abort() goes on from here.
}

// `file` gets a byte when the program is aborted. NULL: no encoder runs any more.
void ds_enc_watch(const char *file) {
    watching = 0;
    if (!file || strlen(file) >= sizeof abort_file) return;
    strcpy(abort_file, file);
    signal(SIGABRT, on_abort);
    watching = 1;
}
