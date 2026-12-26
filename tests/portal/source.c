// A PipeWire video source for tests: BGRx, 1280x720 or of the size in the second and third argument, with a moving bar at 120 fps. Prints its node id.
// While the file named by the first argument exists the screen is still: like a compositor, it then
// sends one picture when a viewer starts and nothing after.
#include <pipewire/pipewire.h>
#include <spa/param/video/format-utils.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>
enum { FPS = 120 };
static int W = 1280, H = 720;
static struct pw_main_loop *loop;
static struct pw_stream *st;
static struct spa_source *timer;
static uint32_t n;
static const char *still;
static int sent;

static void tick(void *u, uint64_t e) {
    if (sent && still && access(still, F_OK) == 0) return;
    pw_stream_trigger_process(st);
}

static void process(void *u) {
    struct pw_buffer *b = pw_stream_dequeue_buffer(st);
    if (!b) return;
    sent = 1;
    struct spa_data *d = &b->buffer->datas[0];
    if (d->data) {
        uint32_t *p = d->data;
        for (int i = 0; i < W * H; i++) p[i] = 0x406080;
        int x = n++ * 8 % (W - 80);
        for (int y = 100; y < 600; y++)
            for (int i = 0; i < 80; i++) p[y * W + x + i] = 0xf0f0f0;
        d->chunk->offset = 0;
        d->chunk->stride = W * 4;
        d->chunk->size = W * H * 4;
    }
    pw_stream_queue_buffer(st, b);
}

static void param(void *u, uint32_t id, const struct spa_pod *p) {
    if (!p || id != SPA_PARAM_Format) return;
    uint8_t b[512];
    struct spa_pod_builder pb = SPA_POD_BUILDER_INIT(b, sizeof b);
    const struct spa_pod *ps[1] = {spa_pod_builder_add_object(&pb, SPA_TYPE_OBJECT_ParamBuffers, SPA_PARAM_Buffers,
        SPA_PARAM_BUFFERS_buffers, SPA_POD_CHOICE_RANGE_Int(6, 2, 8), SPA_PARAM_BUFFERS_blocks, SPA_POD_Int(1),
        SPA_PARAM_BUFFERS_size, SPA_POD_Int(W * H * 4), SPA_PARAM_BUFFERS_stride, SPA_POD_Int(W * 4))};
    pw_stream_update_params(st, ps, 1);
}

static void state(void *u, enum pw_stream_state o, enum pw_stream_state s, const char *e) {
    if (s == PW_STREAM_STATE_PAUSED && o != PW_STREAM_STATE_STREAMING) {
        printf("%u\n", pw_stream_get_node_id(st));
        fflush(stdout);
    }
    sent = 0;
    struct timespec t = {0, s == PW_STREAM_STATE_STREAMING ? 1000000000 / FPS : 0};
    pw_loop_update_timer(pw_main_loop_get_loop(loop), timer, &t, &t, false);
    if (s == PW_STREAM_STATE_ERROR) {
        fprintf(stderr, "%s\n", e);
        pw_main_loop_quit(loop);
    }
}

static const struct pw_stream_events ev = {PW_VERSION_STREAM_EVENTS, .state_changed = state, .param_changed = param, .process = process};

int main(int argc, char **argv) {
    still = argv[1];
    if (argc > 3) W = atoi(argv[2]), H = atoi(argv[3]);
    pw_init(NULL, NULL);
    loop = pw_main_loop_new(NULL);
    timer = pw_loop_add_timer(pw_main_loop_get_loop(loop), tick, NULL);
    st = pw_stream_new_simple(pw_main_loop_get_loop(loop), "fakescreen",
        pw_properties_new(PW_KEY_MEDIA_CLASS, "Video/Source", PW_KEY_NODE_NAME, "fakescreen", NULL), &ev, NULL);
    uint8_t b[1024];
    struct spa_pod_builder pb = SPA_POD_BUILDER_INIT(b, sizeof b);
    const struct spa_pod *ps[1] = {spa_pod_builder_add_object(&pb, SPA_TYPE_OBJECT_Format, SPA_PARAM_EnumFormat,
        SPA_FORMAT_mediaType, SPA_POD_Id(SPA_MEDIA_TYPE_video), SPA_FORMAT_mediaSubtype, SPA_POD_Id(SPA_MEDIA_SUBTYPE_raw),
        SPA_FORMAT_VIDEO_format, SPA_POD_Id(SPA_VIDEO_FORMAT_BGRx), SPA_FORMAT_VIDEO_size, SPA_POD_Rectangle(&SPA_RECTANGLE(W, H)),
        SPA_FORMAT_VIDEO_framerate, SPA_POD_Fraction(&SPA_FRACTION(0, 1)),
        SPA_FORMAT_VIDEO_maxFramerate, SPA_POD_CHOICE_RANGE_Fraction(&SPA_FRACTION(FPS, 1), &SPA_FRACTION(1, 1), &SPA_FRACTION(FPS, 1)))};
    pw_stream_connect(st, PW_DIRECTION_OUTPUT, PW_ID_ANY, PW_STREAM_FLAG_DRIVER | PW_STREAM_FLAG_MAP_BUFFERS, ps, 1);
    pw_main_loop_run(loop);
}
