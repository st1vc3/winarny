// Decodes a file through the winarny driver, opens the pictures as Firefox
// does, and compares every sample with software decoding. For development.
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES3/gl32.h>
#include <GLES2/gl2ext.h>
#include <fcntl.h>
#include <gbm.h>
#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/hwcontext.h>
#include <libavutil/hwcontext_drm.h>
#include <libavutil/pixdesc.h>
#include <stdio.h>
#include <time.h>

static EGLDisplay egl;
static enum AVPixelFormat want(AVCodecContext *c, const enum AVPixelFormat *f)
{
    (void)c;
    for (; *f != AV_PIX_FMT_NONE; f++)
        if (*f == AV_PIX_FMT_VAAPI)
            return *f;
    return AV_PIX_FMT_NONE;
}

static void *read_plane(const AVDRMFrameDescriptor *d, int i, int w, int h, int ten, int whole_w, int whole_h)
{
    static PFNEGLCREATEIMAGEKHRPROC create;
    static PFNEGLDESTROYIMAGEKHRPROC destroy;
    static PFNGLEGLIMAGETARGETTEXTURE2DOESPROC target;
    if (!create) {
        create = (void *)eglGetProcAddress("eglCreateImageKHR");
        destroy = (void *)eglGetProcAddress("eglDestroyImageKHR");
        target = (void *)eglGetProcAddress("glEGLImageTargetTexture2DOES");
    }
    const AVDRMLayerDescriptor *l = &d->layers[i];
    EGLint a[] = { EGL_WIDTH, whole_w, EGL_HEIGHT, whole_h, EGL_LINUX_DRM_FOURCC_EXT, l->format, EGL_DMA_BUF_PLANE0_FD_EXT, d->objects[l->planes[0].object_index].fd,
                   EGL_DMA_BUF_PLANE0_OFFSET_EXT, l->planes[0].offset, EGL_DMA_BUF_PLANE0_PITCH_EXT, l->planes[0].pitch, EGL_NONE };
    EGLImageKHR image = create(egl, EGL_NO_CONTEXT, EGL_LINUX_DMA_BUF_EXT, NULL, a);
    if (!image)
        return NULL;
    GLuint t, f;
    glGenTextures(1, &t);
    glBindTexture(GL_TEXTURE_2D, t);
    target(GL_TEXTURE_2D, image);
    glGenFramebuffers(1, &f);
    glBindFramebuffer(GL_FRAMEBUFFER, f);
    glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, t, 0);
    // OpenGL ES promises only this way of reading, so pick out what's needed.
    uint8_t *all = calloc((size_t)w * h, 4 << ten), *p = calloc((size_t)w * h, (i + 1) << ten);
    glPixelStorei(GL_PACK_ALIGNMENT, 1);
    glReadPixels(0, 0, w, h, GL_RGBA, ten ? GL_UNSIGNED_SHORT : GL_UNSIGNED_BYTE, all);
    GLenum error = glGetError(), whole = glCheckFramebufferStatus(GL_FRAMEBUFFER);
    size_t each = (i + 1) << ten;
    for (size_t k = 0; k < (size_t)w * h; k++)
        memcpy(p + k * each, all + k * (4 << ten), each);
    free(all);
    if (error) {
        printf("  OpenGL error %x, framebuffer %x\n", error, whole);
        free(p);
        p = NULL;
    }
    glDeleteFramebuffers(1, &f);
    glDeleteTextures(1, &t);
    destroy(egl, image);
    return p;
}

static AVFrame *next(AVFormatContext *in, AVCodecContext *c)
{
    AVFrame *f = av_frame_alloc();
    AVPacket *p = av_packet_alloc();
    while (1) {
        int r = avcodec_receive_frame(c, f);
        if (!r)
            break;
        if (r != AVERROR(EAGAIN)) {
            av_frame_free(&f);
            break;
        }
        int e = av_read_frame(in, p);
        if (!e && p->stream_index) {
            av_packet_unref(p);
            continue;
        }
        e = avcodec_send_packet(c, e ? NULL : p);
        av_packet_unref(p);
        if (e < 0 && e != AVERROR_EOF) {
            printf("  decoding failed: %s\n", av_err2str(e));
            av_frame_free(&f);
            break;
        }
    }
    av_packet_free(&p);
    return f;
}

static AVCodecContext *start(const char *file, AVFormatContext **in, AVBufferRef *gpu)
{
    *in = NULL;
    if (avformat_open_input(in, file, NULL, NULL) || avformat_find_stream_info(*in, NULL) < 0)
        return NULL;
    enum AVCodecID id = (*in)->streams[0]->codecpar->codec_id;
    const AVCodec *codec = gpu && id == AV_CODEC_ID_AV1 ? avcodec_find_decoder_by_name("av1") : avcodec_find_decoder(id);
    AVCodecContext *c = avcodec_alloc_context3(codec);
    avcodec_parameters_to_context(c, (*in)->streams[0]->codecpar);
    if (gpu) {
        c->hw_device_ctx = av_buffer_ref(gpu);
        c->get_format = want;
        c->extra_hw_frames = 8;
    } else
        c->thread_count = 8;
    return avcodec_open2(c, codec, NULL) ? NULL : c;
}

int main(int argc, char **argv)
{
    setvbuf(stdout, NULL, _IOLBF, 0);
    av_log_set_level(AV_LOG_ERROR);
    struct gbm_device *gbm = gbm_create_device(open("/dev/dri/renderD128", O_RDWR));
    egl = eglGetPlatformDisplay(EGL_PLATFORM_GBM_KHR, gbm, NULL);
    eglInitialize(egl, NULL, NULL);
    eglBindAPI(EGL_OPENGL_ES_API);
    EGLint es3[] = { EGL_CONTEXT_MAJOR_VERSION, 3, EGL_NONE };
    eglMakeCurrent(egl, EGL_NO_SURFACE, EGL_NO_SURFACE, eglCreateContext(egl, EGL_NO_CONFIG_KHR, NULL, es3));
    AVBufferRef *gpu = NULL;
    if (av_hwdevice_ctx_create(&gpu, AV_HWDEVICE_TYPE_VAAPI, "/dev/dri/renderD128", NULL, 0))
        return puts("no device"), 1;
    int bad = 0;
    for (int i = 1; i < argc; i++) {
        AVFormatContext *in[2];
        AVCodecContext *hw = start(argv[i], &in[0], gpu), *sw = start(argv[i], &in[1], NULL);
        AVFrame *a, *b = NULL;
        int n = 0, wrong = 0, most = 0;
        double spent = 0;
        if (!hw || !sw)
            return printf("%s: can't open\n", argv[i]), 1;
        while (1) {
            struct timespec t0, t1;
            clock_gettime(CLOCK_MONOTONIC, &t0);
            a = next(in[0], hw);
            AVFrame *m = av_frame_alloc();
            m->format = AV_PIX_FMT_DRM_PRIME;
            int e = a ? av_hwframe_map(m, a, AV_HWFRAME_MAP_READ) : 0;
            clock_gettime(CLOCK_MONOTONIC, &t1);
            spent += (t1.tv_sec - t0.tv_sec) * 1e3 + (t1.tv_nsec - t0.tv_nsec) / 1e6;
            b = next(in[1], sw);
            if (!a || !b || e || n == 150) {
                if (n < 150 && (e || !a != !b))
                    printf("  stopped at %d: %s\n", n, e ? av_err2str(e) : "one side ended early"), bad = 1;
                break;
            }
            int ten = av_pix_fmt_desc_get(b->format)->comp[0].depth == 10, w = b->width, h = b->height, off = 0;
            const AVDRMFrameDescriptor *d = (void *)m->data[0];
            const AVHWFramesContext *big = (void *)a->hw_frames_ctx->data; // with padding
            uint8_t *y = read_plane(d, 0, w, h, ten, big->width, big->height), *uv = read_plane(d, 1, w / 2, h / 2, ten, big->width / 2, big->height / 2);
            if (!y || !uv)
                return puts("  can't open the picture"), 1;
#define AT(p, k) (ten ? ((uint16_t *)(p))[k] >> 6 : ((uint8_t *)(p))[k])
#define SW(q, x, l) (ten ? *(uint16_t *)(b->data[q] + (l) * b->linesize[q] + (x) * 2) : b->data[q][(l) * b->linesize[q] + (x)])
            for (int l = 0; l < h; l++)
                for (int x = 0; x < w; x++) {
                    int k = abs(AT(y, l * w + x) - SW(0, x, l));
                    if (!(l & 1) && !(x & 1) && l / 2 < h / 2 && x / 2 < w / 2) {
                        int c = (l / 2 * (w / 2) + x / 2) * 2, u = abs(AT(uv, c) - SW(1, x / 2, l / 2)), v = abs(AT(uv, c + 1) - SW(2, x / 2, l / 2));
                        k = k > u ? k : u;
                        k = k > v ? k : v;
                    }
                    off += k != 0;
                    most = most > k ? most : k;
                }
            wrong += off != 0;
            n++;
            free(y), free(uv);
            av_frame_free(&m), av_frame_free(&a), av_frame_free(&b);
        }
        const char *name = strrchr(argv[i], '/');
        printf("%-22s %4d pictures, %d differ (by at most %d), %.2f ms each to decode and share\n", name ? name + 1 : argv[i], n, wrong, most, n ? spent / n : 0);
        bad |= wrong || !n;
        avcodec_free_context(&hw), avcodec_free_context(&sw);
        avformat_close_input(&in[0]), avformat_close_input(&in[1]);
    }
    av_buffer_unref(&gpu);
    return bad;
}