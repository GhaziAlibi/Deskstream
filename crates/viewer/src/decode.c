// Decoding with FFmpeg: on the graphics card where that works, on the processor otherwise.

#include <libavcodec/avcodec.h>
#include <libavutil/hwcontext.h>
#include <libavutil/hwcontext_vaapi.h>
#include <libavutil/log.h>
#include <stdint.h>
#include <stdio.h>
#include <unistd.h>
#include <va/va.h>

typedef struct {
    AVCodecContext *ctx;
    AVFrame *got;
    AVPacket *pkt;
    enum AVPixelFormat hw;
    char name[24];
} ds_dec;

typedef struct {
    int w, h;
    int planes; // 2: NV12. 3: I420.
    const uint8_t *data[3];
    int stride[3];
    int64_t id;
} ds_shown;

// The order to try them in. Vulkan comes last, as drivers are still learning it.
static const enum AVHWDeviceType kinds[] = {AV_HWDEVICE_TYPE_VAAPI, AV_HWDEVICE_TYPE_CUDA, AV_HWDEVICE_TYPE_VDPAU, AV_HWDEVICE_TYPE_VULKAN};

static enum AVPixelFormat choose(AVCodecContext *c, const enum AVPixelFormat *list) {
    ds_dec *d = c->opaque;
    // Asked again without the graphics card's format when the card cannot do this video after all.
    for (const enum AVPixelFormat *f = list; *f != AV_PIX_FMT_NONE; f++)
        if (*f == d->hw) return *f;
    snprintf(d->name, sizeof d->name, "software");
    return avcodec_default_get_format(c, list);
}

void ds_dec_close(ds_dec *d) {
    if (!d) return;
    avcodec_free_context(&d->ctx);
    av_frame_free(&d->got);
    av_packet_free(&d->pkt);
    av_free(d);
}

// `codec`: 1 H.264, 2 HEVC, 3 AV1. `hardware`: 0 to use the processor.
ds_dec *ds_dec_open(int codec, int hardware) {
    av_log_set_level(AV_LOG_FATAL);
    static const enum AVCodecID ids[] = {0, AV_CODEC_ID_H264, AV_CODEC_ID_HEVC, AV_CODEC_ID_AV1};
    // For AV1 the usual one uses the processor, and FFmpeg's own only the graphics card.
    const AVCodec *c = codec == 3 && hardware ? avcodec_find_decoder_by_name("av1") : avcodec_find_decoder(ids[codec]);
    if (!c) return NULL;
    ds_dec *d = av_mallocz(sizeof *d);
    d->hw = AV_PIX_FMT_NONE;
    snprintf(d->name, sizeof d->name, "software");
    d->got = av_frame_alloc();
    d->pkt = av_packet_alloc();
    d->ctx = avcodec_alloc_context3(c);
    d->ctx->opaque = d;
    d->ctx->flags |= AV_CODEC_FLAG_LOW_DELAY;
    // Threads that work on one picture together. Those that work on several would add delay.
    d->ctx->thread_type = FF_THREAD_SLICE;
    long cpus = sysconf(_SC_NPROCESSORS_ONLN);
    d->ctx->thread_count = cpus > 8 ? 8 : cpus;
    for (int k = 0; hardware && k < 4 && d->hw == AV_PIX_FMT_NONE; k++) {
        const AVCodecHWConfig *cfg;
        for (int i = 0; (cfg = avcodec_get_hw_config(c, i)); i++) {
            if (cfg->device_type != kinds[k] || !(cfg->methods & AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX)) continue;
            if (av_hwdevice_ctx_create(&d->ctx->hw_device_ctx, kinds[k], NULL, NULL, 0) < 0) break;
            d->hw = cfg->pix_fmt;
            d->ctx->get_format = choose;
            snprintf(d->name, sizeof d->name, "%s", av_hwdevice_get_type_name(kinds[k]));
            break;
        }
    }
    if (avcodec_open2(d->ctx, c, NULL) < 0) {
        ds_dec_close(d);
        return NULL;
    }
    return d;
}

const char *ds_dec_name(const ds_dec *d) { return d->name; }

AVFrame *ds_frame_new(void) { return av_frame_alloc(); }
void ds_frame_free(AVFrame *f) { av_frame_free(&f); }

// Decodes one frame into `into`, which keeps its memory for the next time. 1: there is a picture.
// 0: not yet. -1: this could not be decoded.
int ds_dec_frame(ds_dec *d, uint8_t *data, int len, int64_t id, AVFrame *into, ds_shown *out) {
    // FFmpeg reads a little further than the end, and wants zeros there.
    if (av_new_packet(d->pkt, len) < 0) return -1;
    memcpy(d->pkt->data, data, len);
    d->pkt->pts = id;
    int r = avcodec_send_packet(d->ctx, d->pkt);
    av_packet_unref(d->pkt);
    if (r < 0) return -1;
    int have = 0;
    // The last one counts, if there is more than one.
    while ((r = avcodec_receive_frame(d->ctx, d->got)) >= 0) {
        if (d->got->format == d->hw && d->got->hw_frames_ctx) {
            AVHWFramesContext *fc = (AVHWFramesContext *)d->got->hw_frames_ctx->data;
            if (into->format != fc->sw_format || into->width != d->got->width || into->height != d->got->height || !into->buf[0] || !av_frame_is_writable(into)) {
                av_frame_unref(into);
                into->format = fc->sw_format;
                into->width = d->got->width;
                into->height = d->got->height;
                if (av_frame_get_buffer(into, 0) < 0) return -1;
            }
            if (av_hwframe_transfer_data(into, d->got, 0) < 0) return -1;
            into->pts = d->got->pts;
            av_frame_unref(d->got);
        } else {
            av_frame_unref(into);
            av_frame_move_ref(into, d->got);
        }
        have = 1;
    }
    if (r != AVERROR(EAGAIN)) return -1;
    if (!have) return 0;
    int planes = into->format == AV_PIX_FMT_NV12 ? 2 : into->format == AV_PIX_FMT_YUV420P ? 3 : 0;
    if (!planes) return -1;
    *out = (ds_shown){.w = into->width, .h = into->height, .planes = planes, .id = into->pts};
    for (int i = 0; i < planes; i++) out->data[i] = into->data[i], out->stride[i] = into->linesize[i];
    return 1;
}

// Whether the graphics card decodes AV1. Only VAAPI can tell without trying.
int ds_dec_has_av1(void) {
    av_log_set_level(AV_LOG_FATAL);
    AVBufferRef *dev = NULL;
    if (!avcodec_find_decoder_by_name("av1") || av_hwdevice_ctx_create(&dev, AV_HWDEVICE_TYPE_VAAPI, NULL, NULL, 0) < 0) return 0;
    VADisplay dpy = ((AVVAAPIDeviceContext *)((AVHWDeviceContext *)dev->data)->hwctx)->display;
    VAEntrypoint all[32];
    int n = 0, found = 0;
    if (vaMaxNumEntrypoints(dpy) <= 32 && vaQueryConfigEntrypoints(dpy, VAProfileAV1Profile0, all, &n) == VA_STATUS_SUCCESS)
        for (int i = 0; i < n; i++) found |= all[i] == VAEntrypointVLD;
    av_buffer_unref(&dev);
    return found;
}
