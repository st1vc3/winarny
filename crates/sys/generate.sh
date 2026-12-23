#!/bin/bash
# Makes the definitions in src from the headers. Only needed after changing
# what is asked for here:
#   wsl -d winarny-arch bash crates/sys/generate.sh [notices]
# Packages: clang python libva ffnvcodec-headers mesa libdrm; and: cargo install bindgen-cli
# With "notices" it only writes NOTICES.txt, and needs no clang or bindgen.
cd "$(dirname "$0")" && . ../../env.sh || exit
H=$(mktemp) ONLY=$1
make() { # make <name> <header text> <options...>
    echo "$2" > /tmp/winarny-$1.h
    # What it includes, but for the basic types of C and the kernel.
    gcc -M -I/usr/include/libdrm /tmp/winarny-$1.h | tr ' \\' '\n\n' | grep -E '^/usr/include/(va|ffnvcodec|EGL|GLES.|KHR|libdrm|gbm\.h|xf86drm\.h)' >> "$H"
    [ "$ONLY" = notices ] && { rm /tmp/winarny-$1.h; return; }
    "$CARGO_HOME/bin/bindgen" /tmp/winarny-$1.h -o src/$1.rs --use-core --default-enum-style consts --no-prepend-enum-name \
        --no-doc-comments --generate-cstr --merge-extern-blocks --wrap-unsafe-ops --rust-target 1.85 --rust-edition 2024 "${@:3}" -- -I/usr/include/libdrm || exit
    sed -i '1a // The notices of the headers this is made from are in ../NOTICES.txt.' src/$1.rs
    rm /tmp/winarny-$1.h; wc -l src/$1.rs
}
make va '#include <va/va.h>
#include <va/va_drm.h>
#include <va/va_drmcommon.h>
#include <va/va_backend.h>' \
    --allowlist-function 'va(MaxNum.*|QueryVendorString|QueryConfig.*|GetConfigAttributes|(Create|Destroy)(Config|Context|Buffer|Surfaces|Image)|QuerySurfaceAttributes|QueryImageFormats|SyncSurface|DeriveImage|BeginPicture|RenderPicture|EndPicture|GetDisplayDRM|Initialize)' \
    --allowlist-type 'VA(PictureParameterBuffer|IQMatrixBuffer|SliceParameterBuffer|DecPictureParameterBuffer)(H264|HEVC|VP9|AV1)|VADRMPRIMESurfaceDescriptor|VADriverContext|VADriverVTable' \
    --allowlist-var 'VA_(STATUS|FOURCC|RT_FORMAT|SURFACE_ATTRIB|PICTURE_H264|PICTURE_HEVC|INVALID|PROGRESSIVE|EXPORT|MAJOR|MINOR).*' \
    --with-derive-default
make nvenc '#include <ffnvcodec/nvEncodeAPI.h>
#define V(name) name##_IS = name##_VER
enum winarny_versions : unsigned { V(NV_ENCODE_API_FUNCTION_LIST), V(NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS), V(NV_ENC_PRESET_CONFIG), V(NV_ENC_CONFIG),
  V(NV_ENC_INITIALIZE_PARAMS), V(NV_ENC_CREATE_BITSTREAM_BUFFER), V(NV_ENC_REGISTER_RESOURCE), V(NV_ENC_MAP_INPUT_RESOURCE), V(NV_ENC_PIC_PARAMS),
  V(NV_ENC_LOCK_BITSTREAM), WINARNY_API_VERSION = NVENCAPI_VERSION, WINARNY_INFINITE = NVENC_INFINITE_GOPLENGTH };' \
    --allowlist-type 'NV_ENCODE_API_FUNCTION_LIST|NV_ENC_(OPEN_ENCODE_SESSION_EX_PARAMS|PRESET_CONFIG|INITIALIZE_PARAMS|CREATE_BITSTREAM_BUFFER|REGISTER_RESOURCE|MAP_INPUT_RESOURCE|PIC_PARAMS|LOCK_BITSTREAM)|winarny_versions'
make gl '#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES3/gl31.h>
#include <GLES2/gl2ext.h>
#include <gbm.h>
#include <xf86drm.h>
#include <drm_fourcc.h>' \
    --allowlist-function 'egl(MakeCurrent|DestroyContext|Terminate|GetPlatformDisplay|Initialize|GetError|BindAPI|CreateContext|GetProcAddress|GetCurrentContext)|gbm_(bo_(create|destroy|get_fd|get_stride)|(create_device|device_destroy))|gl(CreateShader|ShaderSource|CompileShader|GetShaderiv|GetShaderInfoLog|GenTextures|BindTexture|TexParameteri|CreateProgram|AttachShader|LinkProgram|GetProgramiv|UseProgram|Uniform2i|GetUniformLocation|GenVertexArrays|BindVertexArray|TexStorage2D|GenFramebuffers|BindFramebuffer|FramebufferTexture2D|CheckFramebufferStatus|Viewport|GenBuffers|BindBuffer|BufferData|GetError|DrawArrays|ReadPixels|FenceSync|Flush|ClientWaitSync|DeleteSync|MapBufferRange|UnmapBuffer)' \
    --allowlist-type 'PFN(EGL(CREATE|DESTROY)IMAGEKHR|GL(EGLIMAGETARGETTEXTURE2DOES|GENTEXTURES|GETINTEGERV|BINDTEXTURE|TEXSTORAGE2D|DELETETEXTURES))PROC|_?drm(Version|Device|PciDeviceInfo)(Ptr)?|gbm_bo_flags' \
    --allowlist-var 'EGL_(NO_.*|OPENGL_ES_API|CONTEXT_M.*|PLATFORM_GBM_KHR|NONE|WIDTH|HEIGHT|LINUX_D.*|DMA_BUF_PLANE0.*|GL_TEXTURE_2D_KHR)|GL_(VERTEX_SHADER|FRAGMENT_SHADER|COMPILE_STATUS|LINK_STATUS|TEXTURE_2D|TEXTURE_BINDING_2D|TEXTURE_M.._FILTER|NEAREST|RGBA|RGBA8|R8|RG8|FRAMEBUFFER|FRAMEBUFFER_COMPLETE|COLOR_ATTACHMENT0|PIXEL_PACK_BUFFER|STREAM_READ|TRIANGLES|UNSIGNED_BYTE|SYNC_.*|ALREADY_SIGNALED|CONDITION_SATISFIED|MAP_READ_BIT)'
python3 notices.py < "$H" > NOTICES.txt && rm "$H"
