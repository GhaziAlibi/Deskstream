// The screen as the graphics card shows it, below any desktop, and input through the kernel. For the
// login screen, where nobody is there yet to ask for permission. Needs root, or CAP_SYS_ADMIN.
//
// Every layer that is shown (the picture, the pointer) is drawn into one image by the graphics card
// and read back from there, because layers can be stored in ways only the card understands.

#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES2/gl2.h>
#include <GLES2/gl2ext.h>
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <libavutil/pixfmt.h>
#include <linux/uinput.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <unistd.h>
#include <xf86drm.h>
#include <xf86drmMode.h>

// ---------------------------------------------------------------- displays

typedef struct {
    char card[32];
    uint32_t connector;
    int w, h;
} ds_kms_out;

static int open_card(const char *path) {
    int fd = open(path, O_RDWR | O_CLOEXEC);
    if (fd < 0) return -1;
    // Whoever opens it while nobody draws becomes its master, which would keep the desktop out.
    drmDropMaster(fd);
    return fd;
}

static uint32_t crtc_of(int fd, drmModeConnector *c) {
    drmModeEncoder *e = c->encoder_id ? drmModeGetEncoder(fd, c->encoder_id) : NULL;
    uint32_t id = e ? e->crtc_id : 0;
    drmModeFreeEncoder(e);
    return id;
}

// Displays that are plugged in, on or not. Returns how many.
int ds_kms_list(ds_kms_out *out, int max) {
    int n = 0;
    for (int i = 0; i < 16; i++) {
        char path[32];
        snprintf(path, sizeof path, "/dev/dri/card%d", i);
        int fd = open_card(path);
        if (fd < 0) continue;
        drmModeRes *r = drmModeGetResources(fd);
        for (int k = 0; r && k < r->count_connectors && n < max; k++) {
            drmModeConnector *c = drmModeGetConnectorCurrent(fd, r->connectors[k]);
            if (!c) continue;
            if (c->connection == DRM_MODE_CONNECTED && c->connector_type != DRM_MODE_CONNECTOR_WRITEBACK) {
                ds_kms_out *o = &out[n++];
                memcpy(o->card, path, sizeof path);
                o->connector = c->connector_id;
                o->w = c->count_modes ? c->modes[0].hdisplay : 1280;
                o->h = c->count_modes ? c->modes[0].vdisplay : 720;
                uint32_t id = crtc_of(fd, c);
                drmModeCrtc *t = id ? drmModeGetCrtc(fd, id) : NULL;
                if (t && t->mode_valid) o->w = t->mode.hdisplay, o->h = t->mode.vdisplay;
                drmModeFreeCrtc(t);
            }
            drmModeFreeConnector(c);
        }
        drmModeFreeResources(r);
        close(fd);
    }
    return n;
}

// ---------------------------------------------------------------- capture

enum { P_TYPE, P_ZPOS, P_CX, P_CY, P_CW, P_CH, P_SX, P_SY, P_SW, P_SH, PROPS };
static const char *const prop_names[PROPS] = {"type", "zpos", "CRTC_X", "CRTC_Y", "CRTC_W", "CRTC_H", "SRC_X", "SRC_Y", "SRC_W", "SRC_H"};
#define MAX_LAYERS 16

typedef struct {
    uint32_t id, props[PROPS];
} plane;

typedef struct {
    uint32_t fb;
    uint64_t v[PROPS];
} layer;

// Loaded when first needed, so that sharing a desktop works without these libraries.
#define EGL_FUNCTIONS(F) \
    F(PFNEGLGETPLATFORMDISPLAYEXTPROC, eglGetPlatformDisplayEXT) F(PFNEGLINITIALIZEPROC, eglInitialize) \
    F(PFNEGLBINDAPIPROC, eglBindAPI) F(PFNEGLCHOOSECONFIGPROC, eglChooseConfig) F(PFNEGLCREATECONTEXTPROC, eglCreateContext) \
    F(PFNEGLMAKECURRENTPROC, eglMakeCurrent) F(PFNEGLDESTROYCONTEXTPROC, eglDestroyContext) F(PFNEGLTERMINATEPROC, eglTerminate) \
    F(PFNEGLCREATEIMAGEKHRPROC, eglCreateImageKHR) F(PFNEGLDESTROYIMAGEKHRPROC, eglDestroyImageKHR) F(PFNEGLGETERRORPROC, eglGetError)
#define GL_FUNCTIONS(F) \
    F(PFNGLCREATESHADERPROC, glCreateShader) F(PFNGLSHADERSOURCEPROC, glShaderSource) F(PFNGLCOMPILESHADERPROC, glCompileShader) \
    F(PFNGLCREATEPROGRAMPROC, glCreateProgram) F(PFNGLATTACHSHADERPROC, glAttachShader) F(PFNGLBINDATTRIBLOCATIONPROC, glBindAttribLocation) \
    F(PFNGLLINKPROGRAMPROC, glLinkProgram) F(PFNGLGETPROGRAMIVPROC, glGetProgramiv) F(PFNGLUSEPROGRAMPROC, glUseProgram) \
    F(PFNGLGENTEXTURESPROC, glGenTextures) F(PFNGLBINDTEXTUREPROC, glBindTexture) F(PFNGLTEXPARAMETERIPROC, glTexParameteri) \
    F(PFNGLTEXIMAGE2DPROC, glTexImage2D) F(PFNGLGENFRAMEBUFFERSPROC, glGenFramebuffers) F(PFNGLBINDFRAMEBUFFERPROC, glBindFramebuffer) \
    F(PFNGLFRAMEBUFFERTEXTURE2DPROC, glFramebufferTexture2D) F(PFNGLCHECKFRAMEBUFFERSTATUSPROC, glCheckFramebufferStatus) \
    F(PFNGLVIEWPORTPROC, glViewport) F(PFNGLCLEARPROC, glClear) F(PFNGLCLEARCOLORPROC, glClearColor) F(PFNGLENABLEPROC, glEnable) \
    F(PFNGLDISABLEPROC, glDisable) F(PFNGLBLENDFUNCPROC, glBlendFunc) F(PFNGLVERTEXATTRIBPOINTERPROC, glVertexAttribPointer) \
    F(PFNGLENABLEVERTEXATTRIBARRAYPROC, glEnableVertexAttribArray) F(PFNGLDRAWARRAYSPROC, glDrawArrays) \
    F(PFNGLREADPIXELSPROC, glReadPixels) F(PFNGLGETERRORPROC, glGetError) \
    F(PFNGLEGLIMAGETARGETTEXTURE2DOESPROC, glEGLImageTargetTexture2DOES)
#define DECLARE(type, name) static type p_##name;
EGL_FUNCTIONS(DECLARE)
GL_FUNCTIONS(DECLARE)
static void *(*gbm_create)(int);
static void (*gbm_destroy)(void *);

typedef struct {
    int fd;
    // For the driver alone: it would take a buffer we close for one of its own, and show old pictures.
    int own;
    uint32_t connector;
    plane *planes;
    int count;
    void *gbm;
    EGLDisplay dpy;
    EGLContext ctx;
    GLuint source, target, fbo;
    int w, h; // size of `target` and `pixels`
    uint8_t *pixels;
    char err[200];
} ds_kms;

static int load(char *err, int n) {
    static int done;
    if (done) return 1;
    void *egl = dlopen("libEGL.so.1", RTLD_NOW), *gbm = dlopen("libgbm.so.1", RTLD_NOW);
    PFNEGLGETPROCADDRESSPROC get = egl ? (PFNEGLGETPROCADDRESSPROC)dlsym(egl, "eglGetProcAddress") : NULL;
    if (gbm) {
        gbm_create = (void *(*)(int))dlsym(gbm, "gbm_create_device");
        gbm_destroy = (void (*)(void *))dlsym(gbm, "gbm_device_destroy");
    }
    if (!get || !gbm_create || !gbm_destroy) {
        snprintf(err, n, "the libraries libEGL and libgbm are needed");
        return 0;
    }
    const char *missing = NULL;
#define FIND(type, name) if (!(p_##name = (type)get(#name)) && !(p_##name = (type)dlsym(egl, #name))) missing = #name;
    EGL_FUNCTIONS(FIND)
    GL_FUNCTIONS(FIND)
    if (missing) {
        snprintf(err, n, "the graphics driver lacks %s", missing);
        return 0;
    }
    return done = 1;
}

void ds_kms_close(ds_kms *k) {
    if (!k) return;
    if (k->dpy) {
        p_eglMakeCurrent(k->dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
        // Its textures go with it.
        if (k->ctx) p_eglDestroyContext(k->dpy, k->ctx);
        p_eglTerminate(k->dpy);
    }
    if (k->gbm) gbm_destroy(k->gbm);
    if (k->own >= 0) close(k->own);
    if (k->fd >= 0) close(k->fd);
    free(k->planes);
    free(k->pixels);
    free(k);
}

ds_kms *ds_kms_open(const char *card, uint32_t connector, char *err, int n) {
    ds_kms *k = calloc(1, sizeof *k);
    k->connector = connector;
    k->own = open_card(card);
    k->fd = open_card(card);
    if (k->fd < 0 || k->own < 0) {
        snprintf(err, n, "cannot open %s: %s", card, strerror(errno));
        ds_kms_close(k);
        return NULL;
    }
    // The first shows the pointer's layer, the second where layers are.
    drmSetClientCap(k->fd, DRM_CLIENT_CAP_UNIVERSAL_PLANES, 1);
    drmSetClientCap(k->fd, DRM_CLIENT_CAP_ATOMIC, 1);
    drmModePlaneRes *r = drmModeGetPlaneResources(k->fd);
    if (!r) {
        snprintf(err, n, "%s does not tell what it shows: %s", card, strerror(errno));
        ds_kms_close(k);
        return NULL;
    }
    k->planes = calloc(r->count_planes, sizeof *k->planes);
    k->count = r->count_planes;
    for (int i = 0; i < k->count; i++) {
        plane *p = &k->planes[i];
        p->id = r->planes[i];
        drmModeObjectProperties *all = drmModeObjectGetProperties(k->fd, p->id, DRM_MODE_OBJECT_PLANE);
        for (uint32_t j = 0; all && j < all->count_props; j++) {
            drmModePropertyRes *x = drmModeGetProperty(k->fd, all->props[j]);
            for (int q = 0; x && q < PROPS; q++)
                if (!strcmp(x->name, prop_names[q])) p->props[q] = x->prop_id;
            drmModeFreeProperty(x);
        }
        drmModeFreeObjectProperties(all);
    }
    drmModeFreePlaneResources(r);
    return k;
}

static int fail(ds_kms *k, const char *what, int code) {
    snprintf(k->err, sizeof k->err, "%s (0x%x)", what, code);
    return -1;
}

// On the thread that captures, as the context belongs to one.
static int start(ds_kms *k) {
    if (!load(k->err, sizeof k->err)) return -1;
    if (!(k->gbm = gbm_create(k->own))) return fail(k, "the graphics card cannot be used for drawing", errno);
    k->dpy = p_eglGetPlatformDisplayEXT(EGL_PLATFORM_GBM_KHR, k->gbm, NULL);
    if (!k->dpy || !p_eglInitialize(k->dpy, NULL, NULL)) {
        k->dpy = NULL;
        return fail(k, "EGL does not start", p_eglGetError());
    }
    p_eglBindAPI(EGL_OPENGL_ES_API);
    static const EGLint want[] = {EGL_SURFACE_TYPE, EGL_DONT_CARE, EGL_RENDERABLE_TYPE, EGL_OPENGL_ES2_BIT, EGL_NONE};
    static const EGLint version[] = {EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE};
    EGLConfig cfg;
    EGLint found = 0;
    p_eglChooseConfig(k->dpy, want, &cfg, 1, &found);
    k->ctx = p_eglCreateContext(k->dpy, found ? cfg : (EGLConfig)0, EGL_NO_CONTEXT, version);
    if (!k->ctx || !p_eglMakeCurrent(k->dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, k->ctx)) return fail(k, "OpenGL does not start", p_eglGetError());

    static const char *const code[2] = {
        "attribute vec4 at; varying vec2 uv; void main() { gl_Position = vec4(at.xy, 0.0, 1.0); uv = at.zw; }",
        "#extension GL_OES_EGL_image_external : require\n"
        "precision mediump float; varying highp vec2 uv; uniform samplerExternalOES image;"
        "void main() { gl_FragColor = texture2D(image, uv); }"};
    GLuint prog = p_glCreateProgram();
    for (int i = 0; i < 2; i++) {
        GLuint s = p_glCreateShader(i ? GL_FRAGMENT_SHADER : GL_VERTEX_SHADER);
        p_glShaderSource(s, 1, &code[i], NULL);
        p_glCompileShader(s);
        p_glAttachShader(prog, s);
    }
    p_glBindAttribLocation(prog, 0, "at");
    p_glLinkProgram(prog);
    GLint ok = 0;
    p_glGetProgramiv(prog, GL_LINK_STATUS, &ok);
    if (!ok) return fail(k, "the graphics driver cannot read what other programs show", p_glGetError());
    p_glUseProgram(prog);
    p_glEnableVertexAttribArray(0);
    p_glGenTextures(1, &k->source);
    p_glGenTextures(1, &k->target);
    p_glGenFramebuffers(1, &k->fbo);
    p_glBlendFunc(GL_ONE, GL_ONE_MINUS_SRC_ALPHA);
    p_glClearColor(0, 0, 0, 1);
    return 0;
}

static int resize(ds_kms *k, int w, int h) {
    if (k->pixels && k->w == w && k->h == h) return 0;
    free(k->pixels);
    k->pixels = calloc((size_t)w * h, 4);
    k->w = w;
    k->h = h;
    p_glBindTexture(GL_TEXTURE_2D, k->target);
    p_glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
    p_glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA, w, h, 0, GL_RGBA, GL_UNSIGNED_BYTE, NULL);
    p_glBindFramebuffer(GL_FRAMEBUFFER, k->fbo);
    p_glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, k->target, 0);
    if (!k->pixels || p_glCheckFramebufferStatus(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE) return fail(k, "no memory for the picture", 0);
    p_glViewport(0, 0, w, h);
    return 0;
}

static int by_height(const void *a, const void *b) {
    const layer *x = a, *y = b;
    // Primary is 1, overlay 0, cursor 2: the order where the driver does not number them.
    static const int order[3] = {1, 0, 2};
    if (x->v[P_ZPOS] != y->v[P_ZPOS]) return x->v[P_ZPOS] < y->v[P_ZPOS] ? -1 : 1;
    return order[x->v[P_TYPE] % 3] - order[y->v[P_TYPE] % 3];
}

// 1: drawn. 0: it has just been replaced. -1: an error.
static int draw(ds_kms *k, const layer *l, int first) {
    drmModeFB2 *fb = drmModeGetFB2(k->fd, l->fb);
    if (!fb) return 0;
    if (!fb->handles[0]) {
        drmModeFreeFB2(fb);
        return fail(k, "reading the screen needs root", 0);
    }
    static const EGLint names[4][5] = {
#define NAMES(n) {EGL_DMA_BUF_PLANE##n##_FD_EXT, EGL_DMA_BUF_PLANE##n##_OFFSET_EXT, EGL_DMA_BUF_PLANE##n##_PITCH_EXT, \
                  EGL_DMA_BUF_PLANE##n##_MODIFIER_LO_EXT, EGL_DMA_BUF_PLANE##n##_MODIFIER_HI_EXT}
        NAMES(0), NAMES(1), NAMES(2), NAMES(3)};
    EGLint a[64] = {EGL_WIDTH, fb->width, EGL_HEIGHT, fb->height, EGL_LINUX_DRM_FOURCC_EXT, fb->pixel_format};
    int n = 6, fds[4] = {-1, -1, -1, -1}, r = 1;
    for (int i = 0; i < 4 && fb->handles[i]; i++) {
        if (drmPrimeHandleToFD(k->fd, fb->handles[i], O_CLOEXEC, &fds[i]) < 0) r = 0;
        a[n++] = names[i][0], a[n++] = fds[i];
        a[n++] = names[i][1], a[n++] = fb->offsets[i];
        a[n++] = names[i][2], a[n++] = fb->pitches[i];
        if (fb->flags & DRM_MODE_FB_MODIFIERS) {
            a[n++] = names[i][3], a[n++] = (EGLint)(fb->modifier & 0xffffffff);
            a[n++] = names[i][4], a[n++] = (EGLint)(fb->modifier >> 32);
        }
    }
    a[n] = EGL_NONE;
    // Several of them can be the same one.
    for (int i = 0; i < 4; i++) {
        int seen = !fb->handles[i];
        for (int j = 0; j < i; j++) seen |= fb->handles[j] == fb->handles[i];
        if (!seen) drmCloseBufferHandle(k->fd, fb->handles[i]);
    }
    EGLImageKHR image = r ? p_eglCreateImageKHR(k->dpy, EGL_NO_CONTEXT, EGL_LINUX_DMA_BUF_EXT, NULL, a) : NULL;
    if (r && !image) {
        r = fail(k, "the graphics driver cannot read this kind of picture", p_eglGetError());
    } else if (r) {
        p_glBindTexture(GL_TEXTURE_EXTERNAL_OES, k->source);
        p_glTexParameteri(GL_TEXTURE_EXTERNAL_OES, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
        p_glTexParameteri(GL_TEXTURE_EXTERNAL_OES, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
        p_glEGLImageTargetTexture2DOES(GL_TEXTURE_EXTERNAL_OES, image);
        // Without places, as with old drivers, it covers the display.
        int placed = l->v[P_CW] && l->v[P_SW];
        float x = placed ? (int32_t)l->v[P_CX] : 0, y = placed ? (int32_t)l->v[P_CY] : 0;
        float w = placed ? (float)l->v[P_CW] : k->w, h = placed ? (float)l->v[P_CH] : k->h;
        float u = placed ? l->v[P_SX] / 65536.f / fb->width : 0, v = placed ? l->v[P_SY] / 65536.f / fb->height : 0;
        float du = placed ? l->v[P_SW] / 65536.f / fb->width : 1, dv = placed ? l->v[P_SH] / 65536.f / fb->height : 1;
        // Rows are read from the bottom of what OpenGL draws, so the top goes there.
#define X(at) ((at) / k->w * 2 - 1)
#define Y(at) ((at) / k->h * 2 - 1)
        float q[16] = {X(x), Y(y), u, v, X(x + w), Y(y), u + du, v, X(x), Y(y + h), u, v + dv, X(x + w), Y(y + h), u + du, v + dv};
        if (first) p_glDisable(GL_BLEND); else p_glEnable(GL_BLEND);
        p_glVertexAttribPointer(0, 4, GL_FLOAT, GL_FALSE, 0, q);
        p_glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
    }
    if (image) p_eglDestroyImageKHR(k->dpy, image);
    for (int i = 0; i < 4; i++) if (fds[i] >= 0) close(fds[i]);
    drmModeFreeFB2(fb);
    return r;
}

// Takes a picture. 1: there is one. 0: the display is off. -1: an error, see ds_kms_error.
// It stays until the next call.
int ds_kms_grab(ds_kms *k, int *w, int *h, int *pixfmt, const uint8_t **data) {
    if (!k->ctx && start(k) < 0) return -1;
    p_eglMakeCurrent(k->dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, k->ctx);
    drmModeConnector *c = drmModeGetConnectorCurrent(k->fd, k->connector);
    if (!c) return fail(k, "the display is gone", errno);
    uint32_t id = crtc_of(k->fd, c);
    drmModeFreeConnector(c);
    drmModeCrtc *t = id ? drmModeGetCrtc(k->fd, id) : NULL;
    int on = t && t->mode_valid, tw = on ? t->mode.hdisplay : 0, th = on ? t->mode.vdisplay : 0;
    drmModeFreeCrtc(t);
    if (!on) return 0;

    layer all[MAX_LAYERS];
    int n = 0;
    for (int i = 0; i < k->count && n < MAX_LAYERS; i++) {
        plane *p = &k->planes[i];
        drmModePlane *s = drmModeGetPlane(k->fd, p->id);
        if (s && s->crtc_id == id && s->fb_id) {
            layer *l = &all[n++];
            *l = (layer){.fb = s->fb_id};
            drmModeObjectProperties *v = drmModeObjectGetProperties(k->fd, p->id, DRM_MODE_OBJECT_PLANE);
            for (uint32_t j = 0; v && j < v->count_props; j++)
                for (int q = 0; q < PROPS; q++)
                    if (p->props[q] && p->props[q] == v->props[j]) l->v[q] = v->prop_values[j];
            drmModeFreeObjectProperties(v);
        }
        drmModeFreePlane(s);
    }
    if (!n) return 0;
    qsort(all, n, sizeof *all, by_height);
    if (resize(k, tw, th) < 0) return -1;
    p_glClear(GL_COLOR_BUFFER_BIT);
    for (int i = 0; i < n; i++)
        if (draw(k, &all[i], i == 0) < 0) return -1;
    p_glReadPixels(0, 0, tw, th, GL_RGBA, GL_UNSIGNED_BYTE, k->pixels);
    int e = p_glGetError();
    if (e) return fail(k, "reading the picture failed", e);
    *w = tw;
    *h = th;
    *pixfmt = AV_PIX_FMT_RGB0;
    *data = k->pixels;
    return 1;
}

const char *ds_kms_error(ds_kms *k) { return k->err; }

// ---------------------------------------------------------------- input

// `mouse`: 0 for a keyboard, 1 for a pointer that is told where to be, 2 for one that is told how far
// to move. Returns a file that takes events, or -1.
int ds_uinput_open(int mouse) {
    int fd = open("/dev/uinput", O_WRONLY | O_CLOEXEC);
    if (fd < 0) return -1;
    struct uinput_setup s = {.id = {.bustype = BUS_VIRTUAL, .vendor = 0x4453, .product = 1 + mouse, .version = 1}};
    snprintf(s.name, sizeof s.name, "Deskstream %s", mouse == 0 ? "keyboard" : mouse == 1 ? "pointer" : "mouse");
    int bad = ioctl(fd, UI_SET_EVBIT, EV_KEY) < 0;
    if (!mouse) {
        for (int k = 1; k < 249; k++) bad |= ioctl(fd, UI_SET_KEYBIT, k) < 0;
    } else {
        for (int b = BTN_LEFT; b <= BTN_EXTRA; b++) bad |= ioctl(fd, UI_SET_KEYBIT, b) < 0;
        static const int wheels[] = {REL_WHEEL, REL_HWHEEL, REL_WHEEL_HI_RES, REL_HWHEEL_HI_RES};
        bad |= ioctl(fd, UI_SET_EVBIT, EV_REL) < 0;
        for (int i = 0; i < 4; i++) bad |= ioctl(fd, UI_SET_RELBIT, wheels[i]) < 0;
        if (mouse == 1) {
            bad |= ioctl(fd, UI_SET_EVBIT, EV_ABS) < 0;
            for (int axis = ABS_X; axis <= ABS_Y; axis++) {
                struct uinput_abs_setup a = {.code = axis, .absinfo = {.maximum = 65535}};
                bad |= ioctl(fd, UI_ABS_SETUP, &a) < 0;
            }
        } else {
            bad |= ioctl(fd, UI_SET_RELBIT, REL_X) < 0 || ioctl(fd, UI_SET_RELBIT, REL_Y) < 0;
        }
    }
    if (bad || ioctl(fd, UI_DEV_SETUP, &s) < 0 || ioctl(fd, UI_DEV_CREATE) < 0) {
        close(fd);
        return -1;
    }
    return fd;
}

// `ev` holds type, code and value of each event.
int ds_uinput_send(int fd, const int *ev, int count) {
    for (int i = 0; i <= count; i++) {
        struct input_event e = {0}; // ends with EV_SYN, which is all zeros
        if (i < count) e.type = ev[i * 3], e.code = ev[i * 3 + 1], e.value = ev[i * 3 + 2];
        if (write(fd, &e, sizeof e) != sizeof e) return -1;
    }
    return 0;
}

void ds_uinput_close(int fd) { close(fd); }
