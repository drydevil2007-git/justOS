/*
 * Drawing of Direct2D effects
 *
 * Part of justOS's changes to Wine.
 *
 * This library is free software; you can redistribute it and/or
 * modify it under the terms of the GNU Lesser General Public
 * License as published by the Free Software Foundation; either
 * version 2.1 of the License, or (at your option) any later version.
 *
 * This library is distributed in the hope that it will be useful,
 * but WITHOUT ANY WARRANTY; without even the implied warranty of
 * MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the GNU
 * Lesser General Public License for more details.
 *
 * You should have received a copy of the GNU Lesser General Public
 * License along with this library; if not, write to the Free Software
 * Foundation, Inc., 51 Franklin St, Fifth Floor, Boston, MA 02110-1301, USA
 */

/* An image (a bitmap, a command list or an effect's output) is evaluated
 * on demand: first the bounds, from the inputs to the output, then the
 * pixels, for the area wanted, from the output back to the inputs. Every
 * step is a texture of premultiplied colours that covers a rectangle of
 * the effects' space, in pixels at the DPI of the device context, before
 * its transform. What is outside of it is transparent. */

#include "d2d1_private.h"
#include <float.h>
#include "wincodec.h"
#include <d3dcompiler.h>

WINE_DEFAULT_DEBUG_CHANNEL(d2d);

#define MAX_INPUTS 14
#define MAX_RESOURCES 16
#define MAX_DEPTH 200
#define MAX_TEXTURE 16384
#define LUT_SIZE 1024

/* Not in Wine's headers. */
#define D2D1_BITMAPSOURCE_PROP_WIC_BITMAP_SOURCE 0
#define D2D1_BITMAPSOURCE_PROP_SCALE 1
#define D2D1_BITMAPSOURCE_PROP_INTERPOLATION_MODE 2

struct render_image
{
    LONG refcount;
    ID3D11Texture2D *texture;
    ID3D11ShaderResourceView *srv;
    ID3D11RenderTargetView *rtv;
    D2D1_RECT_L rect;
    DXGI_FORMAT format;
};

/* An effect with its inputs, for this drawing. */
struct frame
{
    struct list entry;
    struct d2d_effect *effect;
    const struct d2d_transform_node *node;
    const struct frame *parent;
    struct source *inputs;
    unsigned int input_count;
};

enum source_type
{
    SOURCE_NONE = 0,
    SOURCE_IMAGE,
    SOURCE_NODE,
};

struct source
{
    enum source_type type;
    ID2D1Image *image;
    struct d2d_transform_node *node;
    struct frame *frame;
};

struct cached_bounds
{
    struct list entry;
    struct source source;
    D2D1_RECT_L rect;
    HRESULT hr;
};

struct cached_image
{
    struct list entry;
    struct source source;
    D2D1_RECT_L wanted;
    struct render_image *image;
};

struct renderer
{
    struct d2d_device_context *context;
    ID3D11Device1 *device;
    ID3D11DeviceContext1 *d3d;
    struct d2d_effect_resources *res;
    float sx, sy;
    unsigned int depth;
    struct list frames;
    struct list bounds;
    struct list images;
};

enum shader_id
{
    SHADER_COPY,
    SHADER_OPAQUE,
    SHADER_PREMULTIPLY,
    SHADER_UNPREMULTIPLY,
    SHADER_COLOR_MATRIX,
    SHADER_LUT,
    SHADER_BLUR,
    SHADER_MORPHOLOGY,
    SHADER_TRANSFORM,
    SHADER_COMPOSITE,
    SHADER_ARITHMETIC,
    SHADER_DISPLACEMENT,
    SHADER_CONVOLVE,
    SHADER_TO_LINEAR,
    SHADER_TO_SRGB,
    SHADER_LIGHT,
    SHADER_TURBULENCE,
    SHADER_CONTRAST,
    SHADER_RGB_TO_HUE,
    SHADER_HUE_TO_RGB,
    SHADER_CHROMA_KEY,
    SHADER_EMBOSS,
    SHADER_SCALE_COLOUR,
    SHADER_INVERT,
    SHADER_POSTERIZE,
    SHADER_SHARPEN,
    SHADER_VIGNETTE,
    SHADER_EDGES,
    SHADER_HIGHLIGHTS,
    SHADER_MASK,
    SHADER_CROSS_FADE,
    SHADER_TONE_MAP,
    SHADER_YCBCR,
    SHADER_LUT_3D,
    SHADER_BLEND,
    SHADER_COUNT = SHADER_BLEND + D2D1_BLEND_MODE_DIVISION + 1,
};

struct sampler_entry
{
    D3D11_FILTER filter;
    D3D11_TEXTURE_ADDRESS_MODE u, v;
    ID3D11SamplerState *state;
};

struct blend_entry
{
    D2D1_BLEND_DESCRIPTION desc;
    ID3D11BlendState *state;
};

struct d2d_effect_resources
{
    ID3D11Device1 *device;
    ID3D11VertexShader *vs[MAX_INPUTS + 1];
    ID3D11PixelShader *ps[SHADER_COUNT];
    ID3D11RasterizerState *rs;
    struct sampler_entry *samplers;
    size_t samplers_size, sampler_count;
    struct blend_entry *blends;
    size_t blends_size, blend_count;
};

static const char ps_head[] =
    "Texture2D t0 : register(t0);\n"
    "Texture2D t1 : register(t1);\n"
    "SamplerState s0 : register(s0);\n"
    "SamplerState s1 : register(s1);\n"
    "cbuffer c : register(b0) { float4 p[8]; };\n"
    "float4 straight(float4 v) { return float4(v.a > 0.0 ? v.rgb / v.a : float3(0.0, 0.0, 0.0), v.a); }\n"
    "float4 premultiplied(float4 v) { return float4(v.rgb * v.a, v.a); }\n";

static const char ps_main1[] =
    "float4 main(float4 pos : SV_POSITION, float4 scene : SCENE_POSITION, float4 uv0 : TEXCOORD0) : SV_TARGET\n";

static const char ps_main2[] =
    "float4 main(float4 pos : SV_POSITION, float4 scene : SCENE_POSITION, float4 uv0 : TEXCOORD0,\n"
    "        float4 uv1 : TEXCOORD1) : SV_TARGET\n";

static const struct
{
    const char *functions;
    const char *main;
    const char *body;
}
shaders[SHADER_BLEND] =
{
    [SHADER_COPY] = {"", ps_main1, "{ return t0.Sample(s0, uv0.xy); }\n"},
    [SHADER_OPAQUE] = {"", ps_main1, "{ return float4(t0.Sample(s0, uv0.xy).rgb, 1.0); }\n"},
    [SHADER_PREMULTIPLY] = {"", ps_main1, "{ return premultiplied(t0.Sample(s0, uv0.xy)); }\n"},
    [SHADER_UNPREMULTIPLY] = {"", ps_main1, "{ return straight(t0.Sample(s0, uv0.xy)); }\n"},
    /* p[0..4]: the matrix's rows; p[5].x: straight colours, p[5].y: clamp. */
    [SHADER_COLOR_MATRIX] = {"", ps_main1,
        "{\n"
        "    float4 v = t0.Sample(s0, uv0.xy);\n"
        "    if (p[5].x == 0.0) v = straight(v);\n"
        "    v = v.r * p[0] + v.g * p[1] + v.b * p[2] + v.a * p[3] + p[4];\n"
        "    if (p[5].y != 0.0) v = saturate(v);\n"
        "    if (p[5].x == 0.0) v = premultiplied(v);\n"
        "    return v;\n"
        "}\n"},
    /* p[0].x: the table's size. */
    [SHADER_LUT] = {"", ps_main1,
        "{\n"
        "    float4 v = saturate(straight(t0.Sample(s0, uv0.xy)));\n"
        "    float4 u = (v * (p[0].x - 1.0) + 0.5) / p[0].x;\n"
        "    v.r = t1.SampleLevel(s1, float2(u.r, 0.5), 0.0).r;\n"
        "    v.g = t1.SampleLevel(s1, float2(u.g, 0.5), 0.0).g;\n"
        "    v.b = t1.SampleLevel(s1, float2(u.b, 0.5), 0.0).b;\n"
        "    v.a = t1.SampleLevel(s1, float2(u.a, 0.5), 0.0).a;\n"
        "    return premultiplied(v);\n"
        "}\n"},
    /* p[0].xy: the step in pixels, p[0].z: steps on each side,
     * p[0].w: 1 / (2 * deviation^2), in steps. */
    [SHADER_BLUR] = {"", ps_main1,
        "{\n"
        "    float4 sum = t0.SampleLevel(s0, uv0.xy, 0.0);\n"
        "    float total = 1.0, i, w;\n"
        "    float2 d = p[0].xy * uv0.zw;\n"
        "    [loop] for (i = 1.0; i <= p[0].z; i += 1.0)\n"
        "    {\n"
        "        w = exp(-i * i * p[0].w);\n"
        "        sum += (t0.SampleLevel(s0, uv0.xy + d * i, 0.0) + t0.SampleLevel(s0, uv0.xy - d * i, 0.0)) * w;\n"
        "        total += 2.0 * w;\n"
        "    }\n"
        "    return sum / total;\n"
        "}\n"},
    /* p[0].xy: the step in pixels, p[0].z: steps before, p[0].w: after,
     * p[1].x: dilate. */
    [SHADER_MORPHOLOGY] = {"", ps_main1,
        "{\n"
        "    float4 v = t0.SampleLevel(s0, uv0.xy, 0.0), s;\n"
        "    float i;\n"
        "    float2 d = p[0].xy * uv0.zw;\n"
        "    [loop] for (i = -p[0].z; i <= p[0].w; i += 1.0)\n"
        "    {\n"
        "        s = t0.SampleLevel(s0, uv0.xy + d * i, 0.0);\n"
        "        if (p[1].x != 0.0) v = max(v, s); else v = min(v, s);\n"
        "    }\n"
        "    return v;\n"
        "}\n"},
    /* p[0..2].xyz: the matrix from the output to the input, p[3]: the input's place and size. */
    [SHADER_TRANSFORM] = {"", ps_main1,
        "{\n"
        "    float3 q = scene.x * p[0].xyz + scene.y * p[1].xyz + p[2].xyz;\n"
        "    if (q.z <= 0.0) return float4(0.0, 0.0, 0.0, 0.0);\n"
        "    return t0.SampleLevel(s0, (q.xy / q.z - p[3].xy) * p[3].zw, 0.0);\n"
        "}\n"},
    /* s * (p[0].x + p[0].y * d.a) + d * (p[0].z + p[0].w * s.a); p[1].x: 1 copy inside, 2 inverted mask. */
    [SHADER_COMPOSITE] = {"", ps_main2,
        "{\n"
        "    float4 d = t0.Sample(s0, uv0.xy), s = t1.Sample(s1, uv1.xy);\n"
        "    if (p[1].x == 1.0)\n"
        "        return (uv1.x >= 0.0 && uv1.y >= 0.0 && uv1.x <= 1.0 && uv1.y <= 1.0) ? s : d;\n"
        "    if (p[1].x == 2.0)\n"
        "        return float4((1.0 - d.rgb) * s.rgb + d.rgb * (1.0 - s.a), d.a);\n"
        "    return s * (p[0].x + p[0].y * d.a) + d * (p[0].z + p[0].w * s.a);\n"
        "}\n"},
    [SHADER_ARITHMETIC] = {"", ps_main2,
        "{\n"
        "    float4 a = t0.Sample(s0, uv0.xy), b = t1.Sample(s1, uv1.xy);\n"
        "    float4 v = p[0].x * a * b + p[0].y * a + p[0].z * b + p[0].w;\n"
        "    if (p[1].x != 0.0) v = saturate(v);\n"
        "    return v;\n"
        "}\n"},
    /* p[0]: the scale; p[1], p[2]: the channel for x and y. */
    [SHADER_DISPLACEMENT] = {"", ps_main2,
        "{\n"
        "    float4 m = straight(t1.Sample(s1, uv1.xy));\n"
        "    float2 d = float2(dot(m, p[1]), dot(m, p[2])) - 0.5;\n"
        "    return t0.SampleLevel(s0, uv0.xy + d * p[0].xy * uv0.zw, 0.0);\n"
        "}\n"},
    /* The kernel is in t1. p[0]: its size and offset, p[1]: divisor, bias, preserve alpha, clamp. */
    [SHADER_CONVOLVE] = {"", ps_main1,
        "{\n"
        "    float4 centre = t0.SampleLevel(s0, uv0.xy, 0.0), sum = float4(0.0, 0.0, 0.0, 0.0), s;\n"
        "    float x, y, k;\n"
        "    if (p[1].z != 0.0) centre = straight(centre);\n"
        "    [loop] for (y = 0.0; y < p[0].y; y += 1.0)\n"
        "    {\n"
        "        [loop] for (x = 0.0; x < p[0].x; x += 1.0)\n"
        "        {\n"
        "            k = t1.SampleLevel(s1, (float2(x, y) + 0.5) / p[0].xy, 0.0).r;\n"
        "            s = t0.SampleLevel(s0, uv0.xy + (float2(x, y) - p[0].zw) * uv0.zw, 0.0);\n"
        "            if (p[1].z != 0.0) s = straight(s);\n"
        "            sum += k * s;\n"
        "        }\n"
        "    }\n"
        "    sum = sum / p[1].x + p[1].y;\n"
        "    if (p[1].z != 0.0) sum.a = centre.a;\n"
        "    if (p[1].w != 0.0) sum = saturate(sum);\n"
        "    if (p[1].z != 0.0) sum = premultiplied(sum);\n"
        "    return sum;\n"
        "}\n"},
    [SHADER_TO_LINEAR] = {
        "float curve(float v) { return v <= 0.04045 ? v / 12.92 : pow(abs((v + 0.055) / 1.055), 2.4); }\n", ps_main1,
        "{\n"
        "    float4 v = t0.Sample(s0, uv0.xy);\n"
        "    if (p[0].x == 0.0) v = straight(v);\n"
        "    v = float4(curve(v.r), curve(v.g), curve(v.b), v.a);\n"
        "    if (p[0].x == 0.0) v = premultiplied(v);\n"
        "    return v;\n"
        "}\n"},
    [SHADER_TO_SRGB] = {
        "float curve(float v) { return v <= 0.0031308 ? v * 12.92 : 1.055 * pow(abs(v), 1.0 / 2.4) - 0.055; }\n", ps_main1,
        "{\n"
        "    float4 v = t0.Sample(s0, uv0.xy);\n"
        "    if (p[0].x == 0.0) v = straight(v);\n"
        "    v = float4(curve(v.r), curve(v.g), curve(v.b), v.a);\n"
        "    if (p[0].x == 0.0) v = premultiplied(v);\n"
        "    return v;\n"
        "}\n"},
    /* p[0]: the light's position or direction, w: 0 distant, 1 point, 2 spot;
     * p[1]: where a spot points, w: its cone's cosine; p[2]: the colour, w: the focus;
     * p[3]: the constant, the exponent, the surface's scale, 1 specular. */
    [SHADER_LIGHT] = {
        "float height(float2 uv) { return t0.SampleLevel(s0, uv, 0.0).a; }\n", ps_main1,
        "{\n"
        "    float2 e = uv0.zw, u = uv0.xy;\n"
        "    float a = height(u + float2(-e.x, -e.y)), b = height(u + float2(0.0, -e.y)), c = height(u + float2(e.x, -e.y));\n"
        "    float d = height(u + float2(-e.x, 0.0)), f = height(u + float2(e.x, 0.0));\n"
        "    float g = height(u + float2(-e.x, e.y)), h = height(u + float2(0.0, e.y)), i = height(u + float2(e.x, e.y));\n"
        "    float3 n = normalize(float3(-p[3].z * 0.25 * ((c + 2.0 * f + i) - (a + 2.0 * d + g)),\n"
        "            -p[3].z * 0.25 * ((g + 2.0 * h + i) - (a + 2.0 * b + c)), 1.0));\n"
        "    float3 l = p[0].xyz, colour = p[2].rgb;\n"
        "    if (p[0].w != 0.0) l = p[0].xyz - float3(scene.xy, p[3].z * height(u));\n"
        "    l = normalize(l);\n"
        "    if (p[0].w == 2.0)\n"
        "    {\n"
        "        float s = -dot(l, normalize(p[1].xyz - p[0].xyz));\n"
        "        if (s <= 0.0 || s < p[1].w) colour = float3(0.0, 0.0, 0.0);\n"
        "        else colour *= pow(abs(s), p[2].w);\n"
        "    }\n"
        "    if (p[3].w == 0.0)\n"
        "        return float4(saturate(p[3].x * max(dot(n, l), 0.0) * colour), 1.0);\n"
        "    float q = pow(max(dot(n, normalize(l + float3(0.0, 0.0, 1.0))), 0.00001), p[3].y);\n"
        "    float3 v = saturate(p[3].x * q * colour);\n"
        "    return float4(v, max(v.r, max(v.g, v.b)));\n"
        "}\n"},
    /* p[0]: offset, frequency; p[1]: octaves, seed, 1 for turbulence. */
    [SHADER_TURBULENCE] = {
        "float2 gradient(float2 q, float n)\n"
        "{\n"
        "    float a = frac(sin(dot(q, float2(127.1, 311.7)) + n * 74.7 + p[1].y * 0.618) * 43758.5453) * 6.2831853;\n"
        "    return float2(cos(a), sin(a));\n"
        "}\n"
        "float noise(float2 q, float n)\n"
        "{\n"
        "    float2 i = floor(q), f = q - i, w = f * f * (3.0 - 2.0 * f);\n"
        "    float a = dot(gradient(i, n), f), b = dot(gradient(i + float2(1.0, 0.0), n), f - float2(1.0, 0.0));\n"
        "    float c = dot(gradient(i + float2(0.0, 1.0), n), f - float2(0.0, 1.0));\n"
        "    float d = dot(gradient(i + float2(1.0, 1.0), n), f - float2(1.0, 1.0));\n"
        "    return lerp(lerp(a, b, w.x), lerp(c, d, w.x), w.y);\n"
        "}\n"
        "float4 noise4(float2 q) { return float4(noise(q, 0.0), noise(q, 1.0), noise(q, 2.0), noise(q, 3.0)); }\n",
        "float4 main(float4 pos : SV_POSITION, float4 scene : SCENE_POSITION) : SV_TARGET\n",
        "{\n"
        "    float4 v = float4(0.0, 0.0, 0.0, 0.0), n;\n"
        "    float2 q = scene.xy * p[0].zw;\n"
        "    float i, ratio = 1.0;\n"
        "    [loop] for (i = 0.0; i < p[1].x; i += 1.0)\n"
        "    {\n"
        "        n = noise4(q * ratio);\n"
        "        v += (p[1].z != 0.0 ? abs(n) : n) / ratio;\n"
        "        ratio *= 2.0;\n"
        "    }\n"
        "    if (p[1].z == 0.0) v = (v + 1.0) * 0.5;\n"
        "    return premultiplied(saturate(v));\n"
        "}\n"},
    /* p[0].xyz: the table's size, p[0].w: straight colours. */
    [SHADER_LUT_3D] = {
        "Texture3D lut : register(t2);\nSamplerState s2 : register(s2);\n", ps_main1,
        "{\n"
        "    float4 v = t0.Sample(s0, uv0.xy);\n"
        "    if (p[0].w == 0.0) v = straight(v);\n"
        "    v.rgb = lut.SampleLevel(s2, (saturate(v.rgb) * (p[0].xyz - 1.0) + 0.5) / p[0].xyz, 0.0).rgb;\n"
        "    if (p[0].w == 0.0) v = premultiplied(v);\n"
        "    return v;\n"
        "}\n"},
    /* p[0].x: the slope, p[0].y: clamp the input. */
    [SHADER_CONTRAST] = {
        "", ps_main1,
        "{\n"
        "    float4 v = straight(t0.Sample(s0, uv0.xy));\n"
        "    if (p[0].y != 0.0) v = saturate(v);\n"
        "    v.rgb = lerp(float3(0.5, 0.5, 0.5), v.rgb, p[0].x);\n"
        "    return premultiplied(saturate(v));\n"
        "}\n"},
    /* p[0].x: 0 for HSV, 1 for HSL. The result is not premultiplied. */
    [SHADER_RGB_TO_HUE] = {
        "", ps_main1,
        "{\n"
        "    float4 v = straight(t0.Sample(s0, uv0.xy));\n"
        "    float x = max(v.r, max(v.g, v.b)), n = min(v.r, min(v.g, v.b)), c = x - n, h = 0.0, s = 0.0, l = (x + n) * 0.5;\n"
        "    if (c > 0.0)\n"
        "    {\n"
        "        if (x == v.r) h = (v.g - v.b) / c + (v.g < v.b ? 6.0 : 0.0);\n"
        "        else if (x == v.g) h = (v.b - v.r) / c + 2.0;\n"
        "        else h = (v.r - v.g) / c + 4.0;\n"
        "        if (p[0].x == 0.0) s = c / x;\n"
        "        else s = c / max(1.0 - abs(2.0 * l - 1.0), 0.00001);\n"
        "    }\n"
        "    return float4(h / 6.0, s, p[0].x == 0.0 ? x : l, v.a);\n"
        "}\n"},
    /* p[0].x: 0 for HSV, 1 for HSL. */
    [SHADER_HUE_TO_RGB] = {
        "", ps_main1,
        "{\n"
        "    float4 v = t0.Sample(s0, uv0.xy);\n"
        "    float h = frac(v.x) * 6.0;\n"
        "    float3 q = saturate(float3(abs(h - 3.0) - 1.0, 2.0 - abs(h - 2.0), 2.0 - abs(h - 4.0)));\n"
        "    if (p[0].x == 0.0) q = v.z * lerp(float3(1.0, 1.0, 1.0), q, v.y);\n"
        "    else q = v.z + (q - 0.5) * (1.0 - abs(2.0 * v.z - 1.0)) * v.y;\n"
        "    return premultiplied(float4(q, v.a));\n"
        "}\n"},
    /* p[0]: the colour and the tolerance, p[1].x: invert, p[1].y: feather. */
    [SHADER_CHROMA_KEY] = {
        "", ps_main1,
        "{\n"
        "    float4 v = straight(t0.Sample(s0, uv0.xy));\n"
        "    float3 e = v.rgb - p[0].rgb;\n"
        "    float q = sqrt(dot(e, e) / 3.0), k;\n"
        "    if (p[1].y != 0.0) k = p[0].w > 0.0 ? smoothstep(p[0].w * 0.5, p[0].w * 1.5, q) : (q > 0.0 ? 1.0 : 0.0);\n"
        "    else k = q > p[0].w ? 1.0 : 0.0;\n"
        "    if (p[1].x != 0.0) k = 1.0 - k;\n"
        "    v.a *= k;\n"
        "    return premultiplied(v);\n"
        "}\n"},
    /* p[0].xy: the direction, p[0].z: the height. */
    [SHADER_EMBOSS] = {
        "float grey(float2 uv) { return dot(t0.SampleLevel(s0, uv, 0.0).rgb, float3(0.299, 0.587, 0.114)); }\n", ps_main1,
        "{\n"
        "    float a = t0.SampleLevel(s0, uv0.xy, 0.0).a;\n"
        "    float2 d = p[0].xy * uv0.zw;\n"
        "    float q = saturate(0.5 * a + p[0].z * (grey(uv0.xy + d) - grey(uv0.xy - d)));\n"
        "    return float4(min(q, a).xxx, a);\n"
        "}\n"},
    /* p[0]: the factors, p[1].x: clamp. */
    [SHADER_SCALE_COLOUR] = {
        "", ps_main1,
        "{\n"
        "    float4 v = t0.Sample(s0, uv0.xy) * p[0];\n"
        "    if (p[1].x != 0.0) v = saturate(v);\n"
        "    return v;\n"
        "}\n"},
    [SHADER_INVERT] = {
        "", ps_main1,
        "{\n"
        "    float4 v = t0.Sample(s0, uv0.xy);\n"
        "    return float4(v.a - v.rgb, v.a);\n"
        "}\n"},
    /* p[0]: how many values. */
    [SHADER_POSTERIZE] = {
        "", ps_main1,
        "{\n"
        "    float4 v = saturate(straight(t0.Sample(s0, uv0.xy)));\n"
        "    v.rgb = min(floor(v.rgb * p[0].rgb), p[0].rgb - 1.0) / (p[0].rgb - 1.0);\n"
        "    return premultiplied(v);\n"
        "}\n"},
    /* p[0].x: how much, p[0].y: from which difference. */
    [SHADER_SHARPEN] = {
        "", ps_main1,
        "{\n"
        "    float4 v = t0.SampleLevel(s0, uv0.xy, 0.0);\n"
        "    float2 e = uv0.zw;\n"
        "    float3 m = (t0.SampleLevel(s0, uv0.xy + float2(e.x, 0.0), 0.0).rgb + t0.SampleLevel(s0, uv0.xy - float2(e.x, 0.0), 0.0).rgb\n"
        "            + t0.SampleLevel(s0, uv0.xy + float2(0.0, e.y), 0.0).rgb + t0.SampleLevel(s0, uv0.xy - float2(0.0, e.y), 0.0).rgb) * 0.25;\n"
        "    float3 d = v.rgb - m;\n"
        "    if (max(abs(d.r), max(abs(d.g), abs(d.b))) < p[0].y) return v;\n"
        "    return float4(clamp(v.rgb + d * p[0].x, 0.0, v.a), v.a);\n"
        "}\n"},
    /* p[0]: the colour, p[1]: the middle and 1 / half the size, p[2]: where it begins and ends. */
    [SHADER_VIGNETTE] = {
        "", ps_main1,
        "{\n"
        "    float4 v = t0.Sample(s0, uv0.xy);\n"
        "    float2 q = abs((scene.xy - p[1].xy) * p[1].zw);\n"
        "    float k = smoothstep(p[2].x, max(p[2].y, p[2].x + 0.0001), length(q)) * p[0].w;\n"
        "    v.rgb = lerp(v.rgb, p[0].rgb * v.a, k);\n"
        "    return v;\n"
        "}\n"},
    /* p[0].x: the strength, p[0].y: 2 for Sobel, 1 for Prewitt, p[0].z: over the input. */
    [SHADER_EDGES] = {
        "float3 at(float2 uv, float x, float y) { return t0.SampleLevel(s0, uv + float2(x, y), 0.0).rgb; }\n", ps_main1,
        "{\n"
        "    float2 e = uv0.zw, u = uv0.xy;\n"
        "    float4 v = t0.SampleLevel(s0, u, 0.0);\n"
        "    float w = p[0].y;\n"
        "    float3 a = at(u, -e.x, -e.y), b = at(u, 0.0, -e.y), c = at(u, e.x, -e.y), d = at(u, -e.x, 0.0), f = at(u, e.x, 0.0);\n"
        "    float3 g = at(u, -e.x, e.y), h = at(u, 0.0, e.y), i = at(u, e.x, e.y);\n"
        "    float3 x = c + w * f + i - a - w * d - g, y = g + w * h + i - a - w * b - c;\n"
        "    float3 q = saturate(sqrt(x * x + y * y) * p[0].x / (w + 2.0) * 2.0);\n"
        "    if (p[0].z != 0.0) return float4(min(v.rgb + q * v.a, v.a), v.a);\n"
        "    return float4(min(q, v.a), v.a);\n"
        "}\n"},
    /* t1: the blurred input. p[0]: highlights, shadows, clarity, 1 if the input is sRGB. */
    [SHADER_HIGHLIGHTS] = {
        "float curve(float v) { return v <= 0.0031308 ? v * 12.92 : 1.055 * pow(abs(v), 1.0 / 2.4) - 0.055; }\n", ps_main2,
        "{\n"
        "    float4 v = straight(t0.Sample(s0, uv0.xy)), m = straight(t1.Sample(s1, uv1.xy));\n"
        "    float l = saturate(dot(v.rgb, float3(0.299, 0.587, 0.114))), b = saturate(dot(m.rgb, float3(0.299, 0.587, 0.114)));\n"
        "    if (p[0].w == 0.0) b = curve(b);\n"
        "    float n = l + p[0].y * 0.5 * (1.0 - smoothstep(0.0, 0.6, b)) * (1.0 - l) * (p[0].y < 0.0 ? 2.0 * l : 1.0);\n"
        "    n += p[0].x * 0.5 * smoothstep(0.4, 1.0, b) * (p[0].x < 0.0 ? l : 1.0 - l);\n"
        "    n = max(n + p[0].z * 0.5 * (l - b), 0.0);\n"
        "    v.rgb = l > 0.0 ? v.rgb * (n / l) : float3(n, n, n);\n"
        "    return premultiplied(saturate(v));\n"
        "}\n"},
    [SHADER_MASK] = {
        "", ps_main2,
        "{\n"
        "    return t0.Sample(s0, uv0.xy) * t1.Sample(s1, uv1.xy).a;\n"
        "}\n"},
    [SHADER_CROSS_FADE] = {
        "", ps_main2,
        "{\n"
        "    return lerp(t1.Sample(s1, uv1.xy), t0.Sample(s0, uv0.xy), p[0].x);\n"
        "}\n"},
    /* p[0].x: the brightest white of the input, in units of the output's. */
    [SHADER_TONE_MAP] = {
        "", ps_main1,
        "{\n"
        "    float4 v = straight(t0.Sample(s0, uv0.xy));\n"
        "    float l = dot(v.rgb, float3(0.2126, 0.7152, 0.0722));\n"
        "    if (l > 0.0) v.rgb *= (1.0 + l / (p[0].x * p[0].x)) / (1.0 + l);\n"
        "    return premultiplied(v);\n"
        "}\n"},
    /* p[0], p[1].xy: from the output to the chroma plane, p[2]: its place and size. */
    [SHADER_YCBCR] = {
        "", ps_main2,
        "{\n"
        "    float y = t0.Sample(s0, uv0.xy).r;\n"
        "    float2 q = scene.x * p[0].xy + scene.y * p[0].zw + p[1].xy;\n"
        "    float2 c = t1.SampleLevel(s0, (q - p[2].xy) * p[2].zw, 0.0).rg - 128.0 / 255.0;\n"
        "    return float4(saturate(float3(y + 1.402 * c.y, y - 0.344136 * c.x - 0.714136 * c.y, y + 1.772 * c.x)), 1.0);\n"
        "}\n"},
};

static const char blend_functions[] =
    "float lum(float3 v) { return dot(v, float3(0.3, 0.59, 0.11)); }\n"
    "float sat(float3 v) { return max(v.r, max(v.g, v.b)) - min(v.r, min(v.g, v.b)); }\n"
    "float3 clip_colour(float3 v)\n"
    "{\n"
    "    float l = lum(v), n = min(v.r, min(v.g, v.b)), x = max(v.r, max(v.g, v.b));\n"
    "    if (n < 0.0) v = l + (v - l) * l / (l - n);\n"
    "    if (x > 1.0) v = l + (v - l) * (1.0 - l) / (x - l);\n"
    "    return v;\n"
    "}\n"
    "float3 set_lum(float3 v, float l) { return clip_colour(v + (l - lum(v))); }\n"
    "float3 set_sat(float3 v, float s)\n"
    "{\n"
    "    float n = min(v.r, min(v.g, v.b)), x = max(v.r, max(v.g, v.b));\n"
    "    return x > n ? (v - n) * s / (x - n) : float3(0.0, 0.0, 0.0);\n"
    "}\n"
    "float burn(float d, float s) { return d >= 1.0 ? 1.0 : s <= 0.0 ? 0.0 : 1.0 - min(1.0, (1.0 - d) / s); }\n"
    "float dodge(float d, float s) { return d <= 0.0 ? 0.0 : s >= 1.0 ? 1.0 : min(1.0, d / (1.0 - s)); }\n"
    "float hard(float d, float s) { return s <= 0.5 ? 2.0 * s * d : 1.0 - 2.0 * (1.0 - s) * (1.0 - d); }\n"
    "float soft(float d, float s)\n"
    "{\n"
    "    float g = d <= 0.25 ? ((16.0 * d - 12.0) * d + 4.0) * d : sqrt(d);\n"
    "    return s <= 0.5 ? d - (1.0 - 2.0 * s) * d * (1.0 - d) : d + (2.0 * s - 1.0) * (g - d);\n"
    "}\n"
    "float vivid(float d, float s) { return s <= 0.5 ? burn(d, 2.0 * s) : dodge(d, 2.0 * s - 1.0); }\n"
    "float pin(float d, float s) { return s <= 0.5 ? min(d, 2.0 * s) : max(d, 2.0 * s - 1.0); }\n";

static const char *const blend_modes[] =
{
    [D2D1_BLEND_MODE_MULTIPLY]      = "s * d",
    [D2D1_BLEND_MODE_SCREEN]        = "s + d - s * d",
    [D2D1_BLEND_MODE_DARKEN]        = "min(s, d)",
    [D2D1_BLEND_MODE_LIGHTEN]       = "max(s, d)",
    [D2D1_BLEND_MODE_DISSOLVE]      = "s",
    [D2D1_BLEND_MODE_COLOR_BURN]    = "float3(burn(d.r, s.r), burn(d.g, s.g), burn(d.b, s.b))",
    [D2D1_BLEND_MODE_LINEAR_BURN]   = "saturate(s + d - 1.0)",
    [D2D1_BLEND_MODE_DARKER_COLOR]  = "lum(s) < lum(d) ? s : d",
    [D2D1_BLEND_MODE_LIGHTER_COLOR] = "lum(s) > lum(d) ? s : d",
    [D2D1_BLEND_MODE_COLOR_DODGE]   = "float3(dodge(d.r, s.r), dodge(d.g, s.g), dodge(d.b, s.b))",
    [D2D1_BLEND_MODE_LINEAR_DODGE]  = "saturate(s + d)",
    [D2D1_BLEND_MODE_OVERLAY]       = "float3(hard(s.r, d.r), hard(s.g, d.g), hard(s.b, d.b))",
    [D2D1_BLEND_MODE_SOFT_LIGHT]    = "float3(soft(d.r, s.r), soft(d.g, s.g), soft(d.b, s.b))",
    [D2D1_BLEND_MODE_HARD_LIGHT]    = "float3(hard(d.r, s.r), hard(d.g, s.g), hard(d.b, s.b))",
    [D2D1_BLEND_MODE_VIVID_LIGHT]   = "float3(vivid(d.r, s.r), vivid(d.g, s.g), vivid(d.b, s.b))",
    [D2D1_BLEND_MODE_LINEAR_LIGHT]  = "saturate(d + 2.0 * s - 1.0)",
    [D2D1_BLEND_MODE_PIN_LIGHT]     = "float3(pin(d.r, s.r), pin(d.g, s.g), pin(d.b, s.b))",
    [D2D1_BLEND_MODE_HARD_MIX]      = "float3(s.r + d.r >= 1.0 ? 1.0 : 0.0, s.g + d.g >= 1.0 ? 1.0 : 0.0, s.b + d.b >= 1.0 ? 1.0 : 0.0)",
    [D2D1_BLEND_MODE_DIFFERENCE]    = "abs(s - d)",
    [D2D1_BLEND_MODE_EXCLUSION]     = "s + d - 2.0 * s * d",
    [D2D1_BLEND_MODE_HUE]           = "set_lum(set_sat(s, sat(d)), lum(d))",
    [D2D1_BLEND_MODE_SATURATION]    = "set_lum(set_sat(d, sat(s)), lum(d))",
    [D2D1_BLEND_MODE_COLOR]         = "set_lum(s, lum(d))",
    [D2D1_BLEND_MODE_LUMINOSITY]    = "set_lum(d, lum(s))",
    [D2D1_BLEND_MODE_SUBTRACT]      = "saturate(d - s)",
    [D2D1_BLEND_MODE_DIVISION]      = "float3(s.r > 0.0 ? min(1.0, d.r / s.r) : 1.0, s.g > 0.0 ? min(1.0, d.g / s.g) : 1.0,"
                                      " s.b > 0.0 ? min(1.0, d.b / s.b) : 1.0)",
};

/* Rectangles. LONG_MIN and LONG_MAX are "without end", as in Direct2D. */

static const D2D1_RECT_L rect_infinite = {LONG_MIN, LONG_MIN, LONG_MAX, LONG_MAX};

static bool rect_empty(const D2D1_RECT_L *r)
{
    return r->left >= r->right || r->top >= r->bottom;
}

static bool rect_is_infinite(const D2D1_RECT_L *r)
{
    return r->left <= -(1 << 28) || r->top <= -(1 << 28) || r->right >= (1 << 28) || r->bottom >= (1 << 28);
}

static bool rect_equal(const D2D1_RECT_L *a, const D2D1_RECT_L *b)
{
    return !memcmp(a, b, sizeof(*a));
}

static bool rect_contains(const D2D1_RECT_L *a, const D2D1_RECT_L *b)
{
    return a->left <= b->left && a->top <= b->top && a->right >= b->right && a->bottom >= b->bottom;
}

static LONG clamp_long(double v)
{
    if (!(v > LONG_MIN)) return LONG_MIN;
    if (v >= LONG_MAX) return LONG_MAX;
    return v;
}

/* An end that is not there stays so. */
static LONG move_edge(LONG v, double d)
{
    if (v <= -(1 << 28) || v >= (1 << 28)) return v;
    return clamp_long(v + d);
}

static D2D1_RECT_L rect_grow(const D2D1_RECT_L *r, double x, double y)
{
    D2D1_RECT_L ret = {move_edge(r->left, -x), move_edge(r->top, -y), move_edge(r->right, x), move_edge(r->bottom, y)};
    return ret;
}

static D2D1_RECT_L rect_offset(const D2D1_RECT_L *r, double x, double y)
{
    D2D1_RECT_L ret = {move_edge(r->left, x), move_edge(r->top, y), move_edge(r->right, x), move_edge(r->bottom, y)};
    return ret;
}

static D2D1_RECT_L rect_and(const D2D1_RECT_L *a, const D2D1_RECT_L *b)
{
    D2D1_RECT_L ret = {max(a->left, b->left), max(a->top, b->top), min(a->right, b->right), min(a->bottom, b->bottom)};
    if (rect_empty(&ret)) memset(&ret, 0, sizeof(ret));
    return ret;
}

static D2D1_RECT_L rect_or(const D2D1_RECT_L *a, const D2D1_RECT_L *b)
{
    D2D1_RECT_L ret = {min(a->left, b->left), min(a->top, b->top), max(a->right, b->right), max(a->bottom, b->bottom)};
    if (rect_empty(a)) return *b;
    if (rect_empty(b)) return *a;
    return ret;
}

static D2D1_RECT_L rect_from_floats(double left, double top, double right, double bottom)
{
    D2D1_RECT_L ret = {clamp_long(floor(left + 0.001)), clamp_long(floor(top + 0.001)),
            clamp_long(ceil(right - 0.001)), clamp_long(ceil(bottom - 0.001))};
    return ret;
}

/* Textures. */

static struct render_image *image_addref(struct render_image *image)
{
    if (image) InterlockedIncrement(&image->refcount);
    return image;
}

static void image_release(struct render_image *image)
{
    if (!image || InterlockedDecrement(&image->refcount)) return;
    if (image->rtv) ID3D11RenderTargetView_Release(image->rtv);
    if (image->srv) ID3D11ShaderResourceView_Release(image->srv);
    if (image->texture) ID3D11Texture2D_Release(image->texture);
    free(image);
}

static HRESULT image_create(struct renderer *r, const D2D1_RECT_L *rect, DXGI_FORMAT format, bool uav,
        struct render_image **out)
{
    struct render_image *image;
    D3D11_TEXTURE2D_DESC desc;
    HRESULT hr;

    if (rect_empty(rect) || rect->right - (INT64)rect->left > MAX_TEXTURE
            || rect->bottom - (INT64)rect->top > MAX_TEXTURE)
    {
        WARN("Unsupported area (%ld,%ld)-(%ld,%ld).\n", rect->left, rect->top, rect->right, rect->bottom);
        return D2DERR_MAX_TEXTURE_SIZE_EXCEEDED;
    }

    if (!(image = calloc(1, sizeof(*image)))) return E_OUTOFMEMORY;
    image->refcount = 1;
    image->rect = *rect;
    image->format = format;

    memset(&desc, 0, sizeof(desc));
    desc.Width = rect->right - rect->left;
    desc.Height = rect->bottom - rect->top;
    desc.MipLevels = 1;
    desc.ArraySize = 1;
    desc.Format = format;
    desc.SampleDesc.Count = 1;
    desc.Usage = D3D11_USAGE_DEFAULT;
    desc.BindFlags = D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET;
    if (uav) desc.BindFlags |= D3D11_BIND_UNORDERED_ACCESS;

    if (FAILED(hr = ID3D11Device1_CreateTexture2D(r->device, &desc, NULL, &image->texture))
            || FAILED(hr = ID3D11Device1_CreateShaderResourceView(r->device, (ID3D11Resource *)image->texture, NULL, &image->srv))
            || FAILED(hr = ID3D11Device1_CreateRenderTargetView(r->device, (ID3D11Resource *)image->texture, NULL, &image->rtv)))
    {
        WARN("Failed to create a texture, hr %#lx.\n", hr);
        image_release(image);
        return hr;
    }

    *out = image;
    return S_OK;
}

static unsigned int format_rank(DXGI_FORMAT format)
{
    switch (format)
    {
        case DXGI_FORMAT_R32G32B32A32_FLOAT:
            return 3;
        case DXGI_FORMAT_R16G16B16A16_FLOAT:
            return 2;
        case DXGI_FORMAT_R16G16B16A16_UNORM:
        case DXGI_FORMAT_R10G10B10A2_UNORM:
        case DXGI_FORMAT_B8G8R8A8_UNORM_SRGB:
        case DXGI_FORMAT_R8G8B8A8_UNORM_SRGB:
            return 1;
        default:
            return 0;
    }
}

static DXGI_FORMAT format_from_rank(unsigned int rank)
{
    static const DXGI_FORMAT formats[] = {DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT,
            DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R32G32B32A32_FLOAT};
    return formats[min(rank, 3)];
}

/* The format of what is made from these images: as precise as they are. */
static DXGI_FORMAT format_for(struct render_image *const *images, unsigned int count)
{
    unsigned int i, rank = 0;

    for (i = 0; i < count; ++i)
        if (images[i]) rank = max(rank, format_rank(images[i]->format));
    return format_from_rank(rank);
}

static DXGI_FORMAT format_from_precision(D2D1_BUFFER_PRECISION precision)
{
    switch (precision)
    {
        case D2D1_BUFFER_PRECISION_8BPC_UNORM: return DXGI_FORMAT_B8G8R8A8_UNORM;
        case D2D1_BUFFER_PRECISION_8BPC_UNORM_SRGB: return DXGI_FORMAT_B8G8R8A8_UNORM_SRGB;
        case D2D1_BUFFER_PRECISION_16BPC_UNORM: return DXGI_FORMAT_R16G16B16A16_UNORM;
        case D2D1_BUFFER_PRECISION_16BPC_FLOAT: return DXGI_FORMAT_R16G16B16A16_FLOAT;
        case D2D1_BUFFER_PRECISION_32BPC_FLOAT: return DXGI_FORMAT_R32G32B32A32_FLOAT;
        default: return DXGI_FORMAT_UNKNOWN;
    }
}

/* Shaders and states, kept with the device. */

void d2d_effect_resources_destroy(struct d2d_effect_resources *res)
{
    unsigned int i;

    if (!res) return;
    for (i = 0; i < ARRAY_SIZE(res->vs); ++i)
        if (res->vs[i]) ID3D11VertexShader_Release(res->vs[i]);
    for (i = 0; i < ARRAY_SIZE(res->ps); ++i)
        if (res->ps[i]) ID3D11PixelShader_Release(res->ps[i]);
    for (i = 0; i < res->sampler_count; ++i)
        ID3D11SamplerState_Release(res->samplers[i].state);
    for (i = 0; i < res->blend_count; ++i)
        ID3D11BlendState_Release(res->blends[i].state);
    if (res->rs) ID3D11RasterizerState_Release(res->rs);
    free(res->samplers);
    free(res->blends);
    free(res);
}

static HRESULT compile(const char *source, const char *target, ID3D10Blob **code)
{
    ID3D10Blob *errors = NULL;
    HRESULT hr;

    if (FAILED(hr = D3DCompile(source, strlen(source), "effect", NULL, NULL, "main", target, 0, 0, code, &errors)))
        ERR("Failed to compile a shader, hr %#lx: %s\n", hr,
                errors ? debugstr_a(ID3D10Blob_GetBufferPointer(errors)) : "");
    if (errors) ID3D10Blob_Release(errors);
    return hr;
}

/* Vertices of the output's rectangle, with a texture coordinate for each input. */
static HRESULT get_vertex_shader(struct renderer *r, unsigned int count, ID3D11VertexShader **vs)
{
    char source[4096], *p = source;
    ID3D10Blob *code;
    unsigned int i;
    HRESULT hr;

    if ((*vs = r->res->vs[count])) return S_OK;

    p += sprintf(p, "cbuffer c : register(b0) { float4 area; float4 inputs[%u]; };\n"
            "void main(uint id : SV_VertexID, out float4 pos : SV_POSITION, out float4 scene : SCENE_POSITION", count + 1);
    for (i = 0; i < count; ++i) p += sprintf(p, ", out float4 uv%u : TEXCOORD%u", i, i);
    p += sprintf(p, ")\n{\n"
            "    float2 k = float2(id & 1, id >> 1), q = area.xy + k * area.zw;\n"
            "    pos = float4(k.x * 2.0 - 1.0, 1.0 - k.y * 2.0, 0.0, 1.0);\n"
            "    scene = float4(q, 0.0, 1.0);\n");
    for (i = 0; i < count; ++i)
        p += sprintf(p, "    uv%u = float4((q - inputs[%u].xy) * inputs[%u].zw, inputs[%u].zw);\n", i, i, i, i);
    sprintf(p, "}\n");

    if (FAILED(hr = compile(source, "vs_4_0", &code))) return hr;
    hr = ID3D11Device1_CreateVertexShader(r->device, ID3D10Blob_GetBufferPointer(code),
            ID3D10Blob_GetBufferSize(code), NULL, &r->res->vs[count]);
    ID3D10Blob_Release(code);
    *vs = r->res->vs[count];
    return hr;
}

static HRESULT get_pixel_shader(struct renderer *r, unsigned int id, ID3D11PixelShader **ps)
{
    ID3D10Blob *code;
    char *source;
    HRESULT hr;

    if ((*ps = r->res->ps[id])) return S_OK;

    if (!(source = malloc(16384))) return E_OUTOFMEMORY;
    if (id >= SHADER_BLEND)
        sprintf(source, "%s%s%s{\n"
                "    float4 dp = t0.Sample(s0, uv0.xy), sp = t1.Sample(s1, uv1.xy);\n"
                "    float3 d = straight(dp).rgb, s = straight(sp).rgb;\n"
                "    float3 b = %s;\n"
                "    return float4(sp.rgb * (1.0 - dp.a) + dp.rgb * (1.0 - sp.a) + b * sp.a * dp.a,\n"
                "            sp.a + dp.a - sp.a * dp.a);\n"
                "}\n", ps_head, blend_functions, ps_main2, blend_modes[id - SHADER_BLEND]);
    else
        sprintf(source, "%s%s%s%s", ps_head, shaders[id].functions, shaders[id].main, shaders[id].body);
    hr = compile(source, "ps_4_0", &code);
    free(source);
    if (FAILED(hr)) return hr;

    hr = ID3D11Device1_CreatePixelShader(r->device, ID3D10Blob_GetBufferPointer(code),
            ID3D10Blob_GetBufferSize(code), NULL, &r->res->ps[id]);
    ID3D10Blob_Release(code);
    *ps = r->res->ps[id];
    return hr;
}

static ID3D11SamplerState *get_sampler(struct renderer *r, D3D11_FILTER filter,
        D3D11_TEXTURE_ADDRESS_MODE u, D3D11_TEXTURE_ADDRESS_MODE v)
{
    struct d2d_effect_resources *res = r->res;
    struct sampler_entry *entry;
    D3D11_SAMPLER_DESC desc;
    unsigned int i;

    for (i = 0; i < res->sampler_count; ++i)
        if (res->samplers[i].filter == filter && res->samplers[i].u == u && res->samplers[i].v == v)
            return res->samplers[i].state;

    if (!d2d_array_reserve((void **)&res->samplers, &res->samplers_size, res->sampler_count + 1, sizeof(*res->samplers)))
        return NULL;
    entry = &res->samplers[res->sampler_count];
    entry->filter = filter;
    entry->u = u;
    entry->v = v;

    memset(&desc, 0, sizeof(desc));
    desc.Filter = filter;
    desc.AddressU = u;
    desc.AddressV = v;
    desc.AddressW = D3D11_TEXTURE_ADDRESS_CLAMP;
    desc.MaxAnisotropy = filter == D3D11_FILTER_ANISOTROPIC ? 4 : 0;
    desc.ComparisonFunc = D3D11_COMPARISON_NEVER;
    if (FAILED(ID3D11Device1_CreateSamplerState(r->device, &desc, &entry->state))) return NULL;
    ++res->sampler_count;
    return entry->state;
}

static ID3D11BlendState *get_blend(struct d2d_effect_resources *res, ID3D11Device1 *device,
        const D2D1_BLEND_DESCRIPTION *blend)
{
    struct blend_entry *entry;
    D3D11_BLEND_DESC desc;
    unsigned int i;

    for (i = 0; i < res->blend_count; ++i)
        if (!memcmp(&res->blends[i].desc, blend, offsetof(D2D1_BLEND_DESCRIPTION, blendFactor)))
            return res->blends[i].state;

    if (!d2d_array_reserve((void **)&res->blends, &res->blends_size, res->blend_count + 1, sizeof(*res->blends)))
        return NULL;
    entry = &res->blends[res->blend_count];
    entry->desc = *blend;

    /* Direct2D's values are Direct3D's. */
    memset(&desc, 0, sizeof(desc));
    desc.RenderTarget[0].BlendEnable = TRUE;
    desc.RenderTarget[0].SrcBlend = (D3D11_BLEND)blend->sourceBlend;
    desc.RenderTarget[0].DestBlend = (D3D11_BLEND)blend->destinationBlend;
    desc.RenderTarget[0].BlendOp = (D3D11_BLEND_OP)blend->blendOperation;
    desc.RenderTarget[0].SrcBlendAlpha = (D3D11_BLEND)blend->sourceBlendAlpha;
    desc.RenderTarget[0].DestBlendAlpha = (D3D11_BLEND)blend->destinationBlendAlpha;
    desc.RenderTarget[0].BlendOpAlpha = (D3D11_BLEND_OP)blend->blendOperationAlpha;
    desc.RenderTarget[0].RenderTargetWriteMask = D3D11_COLOR_WRITE_ENABLE_ALL;
    if (FAILED(ID3D11Device1_CreateBlendState(device, &desc, &entry->state))) return NULL;
    ++res->blend_count;
    return entry->state;
}

static HRESULT create_buffer(struct renderer *r, const void *data, size_t size, ID3D11Buffer **buffer)
{
    D3D11_SUBRESOURCE_DATA init;
    D3D11_BUFFER_DESC desc;
    void *padded;
    HRESULT hr;

    memset(&desc, 0, sizeof(desc));
    desc.ByteWidth = (size + 15) & ~15;
    desc.Usage = D3D11_USAGE_DEFAULT;
    desc.BindFlags = D3D11_BIND_CONSTANT_BUFFER;
    if (!(padded = calloc(1, desc.ByteWidth))) return E_OUTOFMEMORY;
    memcpy(padded, data, size);
    memset(&init, 0, sizeof(init));
    init.pSysMem = padded;
    hr = ID3D11Device1_CreateBuffer(r->device, &desc, &init, buffer);
    free(padded);
    return hr;
}

/* What a pass draws with. */
struct pass
{
    ID3D11PixelShader *ps;
    const void *constants;
    size_t constants_size;
    struct render_image *const *inputs;
    ID3D11SamplerState *samplers[MAX_INPUTS];
    unsigned int input_count;
    ID3D11ShaderResourceView *resources[MAX_RESOURCES];
    ID3D11SamplerState *resource_samplers[MAX_RESOURCES];
    const D2D1_BLEND_DESCRIPTION *blend;
};

static void input_place(const struct render_image *image, float place[4])
{
    memset(place, 0, 4 * sizeof(*place));
    if (!image) return;
    place[0] = image->rect.left;
    place[1] = image->rect.top;
    place[2] = 1.0f / (image->rect.right - image->rect.left);
    place[3] = 1.0f / (image->rect.bottom - image->rect.top);
}

static HRESULT run_pass(struct renderer *r, const struct pass *pass, struct render_image *out)
{
    static ID3D11ShaderResourceView *const no_views[MAX_RESOURCES];
    ID3D11Buffer *vs_cb = NULL, *ps_cb = NULL;
    ID3D11RenderTargetView *no_rtv = NULL;
    float vs_data[MAX_INPUTS + 2][4];
    D3D11_RECT scissor;
    ID3D11VertexShader *vs;
    D3D11_VIEWPORT vp;
    unsigned int i;
    HRESULT hr;

    if (FAILED(hr = get_vertex_shader(r, pass->input_count, &vs))) return hr;

    memset(vs_data, 0, sizeof(vs_data));
    vs_data[0][0] = out->rect.left;
    vs_data[0][1] = out->rect.top;
    vs_data[0][2] = out->rect.right - out->rect.left;
    vs_data[0][3] = out->rect.bottom - out->rect.top;
    for (i = 0; i < pass->input_count; ++i)
        input_place(pass->inputs[i], vs_data[i + 1]);
    if (FAILED(hr = create_buffer(r, vs_data, sizeof(vs_data[0]) * (pass->input_count + 2), &vs_cb))) return hr;
    if (pass->constants_size && FAILED(hr = create_buffer(r, pass->constants, pass->constants_size, &ps_cb)))
    {
        ID3D11Buffer_Release(vs_cb);
        return hr;
    }

    memset(&vp, 0, sizeof(vp));
    vp.Width = out->rect.right - out->rect.left;
    vp.Height = out->rect.bottom - out->rect.top;
    vp.MaxDepth = 1.0f;
    SetRect(&scissor, 0, 0, vp.Width, vp.Height);

    ID3D11DeviceContext1_IASetInputLayout(r->d3d, NULL);
    ID3D11DeviceContext1_IASetPrimitiveTopology(r->d3d, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
    ID3D11DeviceContext1_VSSetShader(r->d3d, vs, NULL, 0);
    ID3D11DeviceContext1_VSSetConstantBuffers(r->d3d, 0, 1, &vs_cb);
    ID3D11DeviceContext1_PSSetShader(r->d3d, pass->ps, NULL, 0);
    ID3D11DeviceContext1_PSSetConstantBuffers(r->d3d, 0, 1, &ps_cb);
    ID3D11DeviceContext1_RSSetViewports(r->d3d, 1, &vp);
    ID3D11DeviceContext1_RSSetScissorRects(r->d3d, 1, &scissor);
    ID3D11DeviceContext1_RSSetState(r->d3d, r->res->rs);
    ID3D11DeviceContext1_OMSetBlendState(r->d3d, pass->blend ? get_blend(r->res, r->device, pass->blend) : NULL,
            pass->blend ? pass->blend->blendFactor : NULL, D3D11_DEFAULT_SAMPLE_MASK);
    ID3D11DeviceContext1_PSSetShaderResources(r->d3d, 0, MAX_RESOURCES, no_views);
    ID3D11DeviceContext1_OMSetRenderTargets(r->d3d, 1, &out->rtv, NULL);
    for (i = 0; i < MAX_RESOURCES; ++i)
    {
        ID3D11ShaderResourceView *srv = pass->resources[i];
        ID3D11SamplerState *sampler = pass->resource_samplers[i];

        if (i < pass->input_count)
        {
            srv = pass->inputs[i] ? pass->inputs[i]->srv : NULL;
            if (!(sampler = pass->samplers[i]))
                sampler = get_sampler(r, D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                        D3D11_TEXTURE_ADDRESS_BORDER, D3D11_TEXTURE_ADDRESS_BORDER);
        }
        if (srv) ID3D11DeviceContext1_PSSetShaderResources(r->d3d, i, 1, &srv);
        if (sampler) ID3D11DeviceContext1_PSSetSamplers(r->d3d, i, 1, &sampler);
    }

    ID3D11DeviceContext1_Draw(r->d3d, 4, 0);

    ID3D11DeviceContext1_PSSetShaderResources(r->d3d, 0, MAX_RESOURCES, no_views);
    ID3D11DeviceContext1_OMSetRenderTargets(r->d3d, 1, &no_rtv, NULL);
    ID3D11Buffer_Release(vs_cb);
    if (ps_cb) ID3D11Buffer_Release(ps_cb);
    return S_OK;
}

/* A pass of one of the shaders above into a new image. */
static HRESULT shade(struct renderer *r, unsigned int id, const void *constants, size_t constants_size,
        struct render_image *const *inputs, unsigned int input_count, ID3D11SamplerState *sampler,
        ID3D11ShaderResourceView *table, const D2D1_RECT_L *rect, DXGI_FORMAT format, struct render_image **out)
{
    float data[8][4] = {{0.0f}};
    struct pass pass;
    HRESULT hr;

    *out = NULL;
    memset(&pass, 0, sizeof(pass));
    if (FAILED(hr = get_pixel_shader(r, id, &pass.ps))) return hr;
    if (constants_size) memcpy(data, constants, min(constants_size, sizeof(data)));
    pass.constants = data;
    pass.constants_size = sizeof(data);
    pass.inputs = inputs;
    pass.input_count = input_count;
    pass.samplers[0] = sampler;
    if (table)
    {
        unsigned int slot = id == SHADER_LUT_3D ? 2 : 1;

        pass.resources[slot] = table;
        pass.resource_samplers[slot] = get_sampler(r, id == SHADER_CONVOLVE ? D3D11_FILTER_MIN_MAG_MIP_POINT
                : D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE_ADDRESS_CLAMP);
    }
    if (FAILED(hr = image_create(r, rect, format, false, out))) return hr;
    if (FAILED(hr = run_pass(r, &pass, *out)))
    {
        image_release(*out);
        *out = NULL;
    }
    return hr;
}

static HRESULT image_copy(struct renderer *r, struct render_image *image, const D2D1_RECT_L *rect,
        struct render_image **out)
{
    ID3D11SamplerState *point = get_sampler(r, D3D11_FILTER_MIN_MAG_MIP_POINT,
            D3D11_TEXTURE_ADDRESS_BORDER, D3D11_TEXTURE_ADDRESS_BORDER);

    return shade(r, SHADER_COPY, NULL, 0, &image, 1, point, NULL, rect, format_for(&image, 1), out);
}

/* A texture of floats: a table of colours, a convolution's kernel. */
static HRESULT create_table(struct renderer *r, const void *data, unsigned int width, unsigned int height,
        DXGI_FORMAT format, unsigned int pixel_size, ID3D11ShaderResourceView **srv)
{
    D3D11_SUBRESOURCE_DATA init;
    D3D11_TEXTURE2D_DESC desc;
    ID3D11Texture2D *texture;
    HRESULT hr;

    memset(&desc, 0, sizeof(desc));
    desc.Width = width;
    desc.Height = height;
    desc.MipLevels = 1;
    desc.ArraySize = 1;
    desc.Format = format;
    desc.SampleDesc.Count = 1;
    desc.Usage = D3D11_USAGE_DEFAULT;
    desc.BindFlags = D3D11_BIND_SHADER_RESOURCE;
    memset(&init, 0, sizeof(init));
    init.pSysMem = data;
    init.SysMemPitch = width * pixel_size;
    if (FAILED(hr = ID3D11Device1_CreateTexture2D(r->device, &desc, &init, &texture))) return hr;
    hr = ID3D11Device1_CreateShaderResourceView(r->device, (ID3D11Resource *)texture, NULL, srv);
    ID3D11Texture2D_Release(texture);
    return hr;
}

/* Sources. */

static HRESULT source_bounds(struct renderer *r, const struct source *source, D2D1_RECT_L *rect);
static HRESULT source_render(struct renderer *r, const struct source *source, const D2D1_RECT_L *wanted,
        struct render_image **out);

static bool source_equal(const struct source *a, const struct source *b)
{
    if (a->type != b->type) return false;
    if (a->type == SOURCE_IMAGE) return a->image == b->image;
    return a->node == b->node && a->frame == b->frame;
}

static HRESULT get_frame(struct renderer *r, struct d2d_effect *effect, const struct d2d_transform_node *node,
        struct frame *parent, const struct source *inputs, struct frame **out)
{
    struct frame *frame;
    unsigned int i;
    HRESULT hr;

    LIST_FOR_EACH_ENTRY(frame, &r->frames, struct frame, entry)
    {
        if (frame->effect == effect && frame->node == node && frame->parent == parent)
        {
            *out = frame;
            return S_OK;
        }
    }

    if (!(frame = calloc(1, sizeof(*frame)))) return E_OUTOFMEMORY;
    frame->effect = effect;
    frame->node = node;
    frame->parent = parent;
    frame->input_count = effect->input_count;
    if (!(frame->inputs = calloc(max(frame->input_count, 1), sizeof(*frame->inputs))))
    {
        free(frame);
        return E_OUTOFMEMORY;
    }
    for (i = 0; i < frame->input_count; ++i)
    {
        if (inputs)
        {
            frame->inputs[i] = inputs[i];
        }
        else if (effect->inputs[i])
        {
            frame->inputs[i].type = SOURCE_IMAGE;
            frame->inputs[i].image = effect->inputs[i];
        }
    }
    list_add_tail(&r->frames, &frame->entry);

    if (!effect->builtin)
    {
        D2D1_CHANGE_TYPE change = effect->prepared ? D2D1_CHANGE_TYPE_PROPERTIES : D2D1_CHANGE_TYPE_GRAPH;

        if (FAILED(hr = ID2D1EffectImpl_PrepareForRender(effect->impl, change)))
        {
            WARN("The effect %p is not ready, hr %#lx.\n", effect, hr);
            list_remove(&frame->entry);
            free(frame->inputs);
            free(frame);
            return hr;
        }
        effect->prepared = true;
    }

    *out = frame;
    return S_OK;
}

static struct source node_input(const struct source *source, unsigned int index)
{
    struct source ret = {SOURCE_NONE};

    if (index >= source->node->input_count) return ret;
    if (source->node->inputs[index])
    {
        ret.type = SOURCE_NODE;
        ret.node = source->node->inputs[index];
        ret.frame = source->frame;
        return ret;
    }
    if (source->node->effect_inputs[index] >= 0 && source->node->effect_inputs[index] < source->frame->input_count)
        return source->frame->inputs[source->node->effect_inputs[index]];
    return ret;
}

/* Properties of the built-in effects. */

static float prop_float(const struct frame *f, UINT32 index)
{
    float v = 0.0f;
    ID2D1Effect_GetValue(&f->effect->ID2D1Effect_iface, index, D2D1_PROPERTY_TYPE_UNKNOWN, (BYTE *)&v, sizeof(v));
    return v;
}

static UINT32 prop_uint(const struct frame *f, UINT32 index)
{
    UINT32 v = 0;
    ID2D1Effect_GetValue(&f->effect->ID2D1Effect_iface, index, D2D1_PROPERTY_TYPE_UNKNOWN, (BYTE *)&v, sizeof(v));
    return v;
}

static void prop_floats(const struct frame *f, UINT32 index, float *v, unsigned int count)
{
    memset(v, 0, count * sizeof(*v));
    ID2D1Effect_GetValue(&f->effect->ID2D1Effect_iface, index, D2D1_PROPERTY_TYPE_UNKNOWN, (BYTE *)v, count * sizeof(*v));
}

static float *prop_blob(const struct frame *f, UINT32 index, unsigned int *count)
{
    UINT32 size = ID2D1Effect_GetValueSize(&f->effect->ID2D1Effect_iface, index);
    float *v;

    *count = size / sizeof(*v);
    if (!*count || !(v = malloc(size))) return NULL;
    if (SUCCEEDED(ID2D1Effect_GetValue(&f->effect->ID2D1Effect_iface, index, D2D1_PROPERTY_TYPE_BLOB, (BYTE *)v, size)))
        return v;
    free(v);
    *count = 0;
    return NULL;
}

static HRESULT input_bounds(struct renderer *r, const struct frame *f, unsigned int index, D2D1_RECT_L *rect)
{
    memset(rect, 0, sizeof(*rect));
    if (index >= f->input_count) return S_OK;
    return source_bounds(r, &f->inputs[index], rect);
}

static HRESULT input_render(struct renderer *r, const struct frame *f, unsigned int index,
        const D2D1_RECT_L *wanted, struct render_image **out)
{
    *out = NULL;
    if (index >= f->input_count) return S_OK;
    return source_render(r, &f->inputs[index], wanted, out);
}

struct builtin
{
    const CLSID *clsid;
    HRESULT (*bounds)(struct renderer *r, const struct frame *f, D2D1_RECT_L *rect);
    /* Draws the wanted area, never empty and inside the bounds. */
    HRESULT (*render)(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted, struct render_image **out);
};

static HRESULT first_bounds(struct renderer *r, const struct frame *f, D2D1_RECT_L *rect)
{
    return input_bounds(r, f, 0, rect);
}

static HRESULT infinite_bounds(struct renderer *r, const struct frame *f, D2D1_RECT_L *rect)
{
    *rect = rect_infinite;
    return S_OK;
}

static HRESULT union_bounds(struct renderer *r, const struct frame *f, D2D1_RECT_L *rect)
{
    D2D1_RECT_L other;
    unsigned int i;
    HRESULT hr;

    memset(rect, 0, sizeof(*rect));
    for (i = 0; i < f->input_count; ++i)
    {
        if (FAILED(hr = input_bounds(r, f, i, &other))) return hr;
        *rect = rect_or(rect, &other);
    }
    return S_OK;
}

static HRESULT pass_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    return input_render(r, f, 0, wanted, out);
}

/* A shader that takes each pixel from the same one of the input. */
static HRESULT pixel_effect(struct renderer *r, const struct frame *f, unsigned int id, const void *constants,
        size_t size, DXGI_FORMAT format, const D2D1_RECT_L *wanted, struct render_image **out)
{
    struct render_image *input;
    HRESULT hr;

    if (FAILED(hr = input_render(r, f, 0, wanted, &input))) return hr;
    if (format == DXGI_FORMAT_UNKNOWN || format_rank(format) < format_rank(format_for(&input, 1)))
        format = format_for(&input, 1);
    hr = shade(r, id, constants, size, &input, 1, get_sampler(r, D3D11_FILTER_MIN_MAG_MIP_POINT,
            D3D11_TEXTURE_ADDRESS_BORDER, D3D11_TEXTURE_ADDRESS_BORDER), NULL, wanted, format, out);
    image_release(input);
    return hr;
}

static HRESULT flood_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    float colour[4];
    HRESULT hr;

    prop_floats(f, D2D1_FLOOD_PROP_COLOR, colour, 4);
    colour[0] *= colour[3];
    colour[1] *= colour[3];
    colour[2] *= colour[3];
    hr = image_create(r, wanted, max(max(colour[0], colour[1]), max(colour[2], colour[3])) > 1.0f
            ? DXGI_FORMAT_R16G16B16A16_FLOAT : DXGI_FORMAT_B8G8R8A8_UNORM, false, out);
    if (SUCCEEDED(hr)) ID3D11DeviceContext1_ClearRenderTargetView(r->d3d, (*out)->rtv, colour);
    return hr;
}

struct color_matrix
{
    float m[5][4];
    float straight, clamp, pad[2];
};

static HRESULT color_matrix_bounds(struct renderer *r, const struct frame *f, D2D1_RECT_L *rect)
{
    float m[5][4];

    prop_floats(f, D2D1_COLORMATRIX_PROP_COLOR_MATRIX, m[0], 20);
    /* What is transparent gets a colour. */
    if (m[4][3] > 0.0f) return infinite_bounds(r, f, rect);
    return first_bounds(r, f, rect);
}

static HRESULT color_matrix_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    struct color_matrix c = {{{0.0f}}};

    prop_floats(f, D2D1_COLORMATRIX_PROP_COLOR_MATRIX, c.m[0], 20);
    c.straight = prop_uint(f, D2D1_COLORMATRIX_PROP_ALPHA_MODE) == D2D1_COLORMATRIX_ALPHA_MODE_STRAIGHT;
    c.clamp = !!prop_uint(f, D2D1_COLORMATRIX_PROP_CLAMP_OUTPUT);
    return pixel_effect(r, f, SHADER_COLOR_MATRIX, &c, sizeof(c), DXGI_FORMAT_UNKNOWN, wanted, out);
}

/* The matrices of CSS's and SVG's filters, by columns: red, green and blue out. */
static HRESULT rgb_matrix_render(struct renderer *r, const struct frame *f, const float v[3][3],
        const D2D1_RECT_L *wanted, struct render_image **out)
{
    struct color_matrix c = {{{0.0f}}};
    unsigned int i, j;

    for (i = 0; i < 3; ++i)
        for (j = 0; j < 3; ++j) c.m[i][j] = v[j][i];
    c.m[3][3] = 1.0f;
    return pixel_effect(r, f, SHADER_COLOR_MATRIX, &c, sizeof(c), DXGI_FORMAT_UNKNOWN, wanted, out);
}

static HRESULT saturation_matrix_render(struct renderer *r, const struct frame *f, float s,
        const D2D1_RECT_L *wanted, struct render_image **out)
{
    const float v[3][3] =
    {
        {0.213f + 0.787f * s, 0.715f - 0.715f * s, 0.072f - 0.072f * s},
        {0.213f - 0.213f * s, 0.715f + 0.285f * s, 0.072f - 0.072f * s},
        {0.213f - 0.213f * s, 0.715f - 0.715f * s, 0.072f + 0.928f * s},
    };
    return rgb_matrix_render(r, f, v, wanted, out);
}

static HRESULT saturation_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    return saturation_matrix_render(r, f, prop_float(f, D2D1_SATURATION_PROP_SATURATION), wanted, out);
}

static HRESULT grayscale_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    static const float v[3][3] = {{0.299f, 0.587f, 0.114f}, {0.299f, 0.587f, 0.114f}, {0.299f, 0.587f, 0.114f}};
    return rgb_matrix_render(r, f, v, wanted, out);
}

static HRESULT hue_rotation_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    float a = prop_float(f, D2D1_HUEROTATION_PROP_ANGLE) * M_PI / 180.0f, c = cosf(a), s = sinf(a);
    const float v[3][3] =
    {
        {0.213f + c * 0.787f - s * 0.213f, 0.715f - c * 0.715f - s * 0.715f, 0.072f - c * 0.072f + s * 0.928f},
        {0.213f - c * 0.213f + s * 0.143f, 0.715f + c * 0.285f + s * 0.140f, 0.072f - c * 0.072f - s * 0.283f},
        {0.213f - c * 0.213f - s * 0.787f, 0.715f - c * 0.715f + s * 0.715f, 0.072f + c * 0.928f + s * 0.072f},
    };
    return rgb_matrix_render(r, f, v, wanted, out);
}

static HRESULT luminance_to_alpha_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    struct color_matrix c = {{{0.0f}}};

    c.m[0][3] = 0.2125f;
    c.m[1][3] = 0.7154f;
    c.m[2][3] = 0.0721f;
    return pixel_effect(r, f, SHADER_COLOR_MATRIX, &c, sizeof(c), DXGI_FORMAT_UNKNOWN, wanted, out);
}

static HRESULT premultiply_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    return pixel_effect(r, f, SHADER_PREMULTIPLY, NULL, 0, DXGI_FORMAT_UNKNOWN, wanted, out);
}

static HRESULT unpremultiply_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    return pixel_effect(r, f, SHADER_UNPREMULTIPLY, NULL, 0, DXGI_FORMAT_UNKNOWN, wanted, out);
}

static bool color_context_is_linear(const struct frame *f, UINT32 index)
{
    ID2D1ColorContext *context = NULL;
    bool ret;

    if (FAILED(ID2D1Effect_GetValue(&f->effect->ID2D1Effect_iface, index, D2D1_PROPERTY_TYPE_UNKNOWN,
            (BYTE *)&context, sizeof(context))) || !context)
        return false;
    ret = d2d_color_context_is_linear(context);
    ID2D1ColorContext_Release(context);
    return ret;
}

/* sRGB's curve on or off; other profiles are taken as sRGB. */
static HRESULT color_management_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    bool from = color_context_is_linear(f, D2D1_COLORMANAGEMENT_PROP_SOURCE_COLOR_CONTEXT);
    bool to = color_context_is_linear(f, D2D1_COLORMANAGEMENT_PROP_DESTINATION_COLOR_CONTEXT);
    float c[4] = {0.0f};

    if (from == to) return pass_render(r, f, wanted, out);
    c[0] = prop_uint(f, D2D1_COLORMANAGEMENT_PROP_ALPHA_MODE) == D2D1_COLORMANAGEMENT_ALPHA_MODE_STRAIGHT;
    return pixel_effect(r, f, to ? SHADER_TO_LINEAR : SHADER_TO_SRGB, c, sizeof(c),
            DXGI_FORMAT_R16G16B16A16_FLOAT, wanted, out);
}

/* Transfer functions, as a table for each channel. */
static HRESULT table_render(struct renderer *r, const struct frame *f, float (*table)[4],
        const D2D1_RECT_L *wanted, struct render_image **out)
{
    ID3D11ShaderResourceView *srv;
    struct render_image *input;
    float c[4] = {LUT_SIZE};
    HRESULT hr;

    if (FAILED(hr = create_table(r, table, LUT_SIZE, 1, DXGI_FORMAT_R32G32B32A32_FLOAT, sizeof(*table), &srv))) return hr;
    if (SUCCEEDED(hr = input_render(r, f, 0, wanted, &input)))
    {
        hr = shade(r, SHADER_LUT, c, sizeof(c), &input, 1, NULL, srv, wanted, format_for(&input, 1), out);
        image_release(input);
    }
    ID3D11ShaderResourceView_Release(srv);
    return hr;
}

static HRESULT transfer_render(struct renderer *r, const struct frame *f, unsigned int kind,
        const D2D1_RECT_L *wanted, struct render_image **out)
{
    static const unsigned int stride[] = {4, 3, 2, 2};
    float (*table)[4], a = 0, b = 0, c = 0, x, y, *values;
    unsigned int channel, i, k, first, count;
    bool disabled, clamp;
    HRESULT hr;

    if (!(table = malloc(LUT_SIZE * sizeof(*table)))) return E_OUTOFMEMORY;
    clamp = !!prop_uint(f, 4 * stride[kind]);
    for (channel = 0; channel < 4; ++channel)
    {
        first = channel * stride[kind];
        values = NULL;
        count = 0;
        disabled = !!prop_uint(f, first + stride[kind] - 1);
        if (kind >= 2)
        {
            values = prop_blob(f, first, &count);
        }
        else
        {
            a = prop_float(f, first);
            b = prop_float(f, first + 1);
            if (!kind) c = prop_float(f, first + 2);
        }
        for (i = 0; i < LUT_SIZE; ++i)
        {
            x = y = i / (LUT_SIZE - 1.0f);
            if (disabled) {}
            else if (kind == 0) y = a * powf(x, b) + c;
            else if (kind == 1) y = a + b * x;
            else if (kind == 2 && count > 1)
            {
                k = min(x * (count - 1), count - 2);
                y = values[k] + (x * (count - 1) - k) * (values[k + 1] - values[k]);
            }
            else if (kind == 3 && count) y = values[min((unsigned int)(x * count), count - 1)];
            else if (count) y = values[0];
            table[i][channel] = clamp ? min(max(y, 0.0f), 1.0f) : y;
        }
        free(values);
    }
    hr = table_render(r, f, table, wanted, out);
    free(table);
    return hr;
}

static HRESULT gamma_transfer_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    return transfer_render(r, f, 0, wanted, out);
}

static HRESULT linear_transfer_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    return transfer_render(r, f, 1, wanted, out);
}

static HRESULT table_transfer_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    return transfer_render(r, f, 2, wanted, out);
}

static HRESULT discrete_transfer_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    return transfer_render(r, f, 3, wanted, out);
}

static HRESULT brightness_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    float (*table)[4], white[2], black[2], x, y, t;
    unsigned int i;
    HRESULT hr;

    if (!(table = malloc(LUT_SIZE * sizeof(*table)))) return E_OUTOFMEMORY;
    prop_floats(f, D2D1_BRIGHTNESS_PROP_WHITE_POINT, white, 2);
    prop_floats(f, D2D1_BRIGHTNESS_PROP_BLACK_POINT, black, 2);
    for (i = 0; i < LUT_SIZE; ++i)
    {
        x = i / (LUT_SIZE - 1.0f);
        t = white[0] > black[0] ? min(max((x - black[0]) / (white[0] - black[0]), 0.0f), 1.0f) : x >= white[0];
        y = black[1] + t * (white[1] - black[1]);
        table[i][0] = table[i][1] = table[i][2] = y;
        table[i][3] = x;
    }
    hr = table_render(r, f, table, wanted, out);
    free(table);
    return hr;
}

/* Blurs. */

static HRESULT blur_pass(struct renderer *r, struct render_image *input, const D2D1_RECT_L *rect,
        float deviation, float dx, float dy, bool hard, struct render_image **out)
{
    D3D11_TEXTURE_ADDRESS_MODE mode = hard ? D3D11_TEXTURE_ADDRESS_CLAMP : D3D11_TEXTURE_ADDRESS_BORDER;
    float c[4], step = max(1.0f, deviation * 3.0f / 48.0f);

    c[0] = dx * step;
    c[1] = dy * step;
    c[2] = ceilf(deviation * 3.0f / step);
    c[3] = step * step / (2.0f * deviation * deviation);
    return shade(r, SHADER_BLUR, c, sizeof(c), &input, 1, get_sampler(r, D3D11_FILTER_MIN_MAG_MIP_LINEAR, mode, mode),
            NULL, rect, format_for(&input, 1), out);
}

static HRESULT blur(struct renderer *r, const struct frame *f, float x, float y, bool hard,
        const D2D1_RECT_L *wanted, struct render_image **out)
{
    D2D1_RECT_L bounds, area, middle;
    struct render_image *input, *half;
    HRESULT hr;

    x = min(max(x, 0.0f), 250.0f);
    y = min(max(y, 0.0f), 250.0f);
    if (x < 0.1f && y < 0.1f) return pass_render(r, f, wanted, out);
    x = max(x, 0.1f);
    y = max(y, 0.1f);

    if (FAILED(hr = input_bounds(r, f, 0, &bounds))) return hr;
    area = rect_grow(wanted, ceilf(x * 3.0f) + 1, ceilf(y * 3.0f) + 1);
    area = rect_and(&area, &bounds);
    if (FAILED(hr = input_render(r, f, 0, &area, &input)) || !input) return hr;
    middle = *wanted;
    middle.top = area.top;
    middle.bottom = area.bottom;
    if (SUCCEEDED(hr = blur_pass(r, input, &middle, x, 1.0f, 0.0f, hard, &half)))
    {
        hr = blur_pass(r, half, wanted, y, 0.0f, 1.0f, hard, out);
        image_release(half);
    }
    image_release(input);
    return hr;
}

static HRESULT gaussian_blur_bounds(struct renderer *r, const struct frame *f, D2D1_RECT_L *rect)
{
    float deviation = min(max(prop_float(f, D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION), 0.0f), 250.0f);
    HRESULT hr;

    if (FAILED(hr = input_bounds(r, f, 0, rect)) || rect_empty(rect)) return hr;
    if (prop_uint(f, D2D1_GAUSSIANBLUR_PROP_BORDER_MODE) != D2D1_BORDER_MODE_HARD)
        *rect = rect_grow(rect, ceilf(deviation * r->sx * 3.0f), ceilf(deviation * r->sy * 3.0f));
    return S_OK;
}

static HRESULT gaussian_blur_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    float deviation = prop_float(f, D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION);

    return blur(r, f, deviation * r->sx, deviation * r->sy,
            prop_uint(f, D2D1_GAUSSIANBLUR_PROP_BORDER_MODE) == D2D1_BORDER_MODE_HARD, wanted, out);
}

static HRESULT shadow_bounds(struct renderer *r, const struct frame *f, D2D1_RECT_L *rect)
{
    float deviation = min(max(prop_float(f, D2D1_SHADOW_PROP_BLUR_STANDARD_DEVIATION), 0.0f), 250.0f);
    HRESULT hr;

    if (FAILED(hr = input_bounds(r, f, 0, rect)) || rect_empty(rect)) return hr;
    *rect = rect_grow(rect, ceilf(deviation * r->sx * 3.0f), ceilf(deviation * r->sy * 3.0f));
    return S_OK;
}

static HRESULT shadow_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    float deviation = prop_float(f, D2D1_SHADOW_PROP_BLUR_STANDARD_DEVIATION);
    struct color_matrix c = {{{0.0f}}};
    struct render_image *blurred;
    HRESULT hr;

    if (FAILED(hr = blur(r, f, deviation * r->sx, deviation * r->sy, false, wanted, &blurred)) || !blurred) return hr;
    prop_floats(f, D2D1_SHADOW_PROP_COLOR, c.m[3], 4);
    c.m[3][0] *= c.m[3][3];
    c.m[3][1] *= c.m[3][3];
    c.m[3][2] *= c.m[3][3];
    c.straight = 1.0f;
    hr = shade(r, SHADER_COLOR_MATRIX, &c, sizeof(c), &blurred, 1, NULL, NULL, wanted, format_for(&blurred, 1), out);
    image_release(blurred);
    return hr;
}

static HRESULT directional_blur_bounds(struct renderer *r, const struct frame *f, D2D1_RECT_L *rect)
{
    float deviation = min(max(prop_float(f, D2D1_DIRECTIONALBLUR_PROP_STANDARD_DEVIATION), 0.0f), 250.0f);
    float angle = prop_float(f, D2D1_DIRECTIONALBLUR_PROP_ANGLE) * M_PI / 180.0f;
    HRESULT hr;

    if (FAILED(hr = input_bounds(r, f, 0, rect)) || rect_empty(rect)) return hr;
    if (prop_uint(f, D2D1_DIRECTIONALBLUR_PROP_BORDER_MODE) != D2D1_BORDER_MODE_HARD)
        *rect = rect_grow(rect, ceilf(fabsf(cosf(angle)) * deviation * r->sx * 3.0f),
                ceilf(fabsf(sinf(angle)) * deviation * r->sy * 3.0f));
    return S_OK;
}

static HRESULT directional_blur_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    float deviation = min(max(prop_float(f, D2D1_DIRECTIONALBLUR_PROP_STANDARD_DEVIATION), 0.0f), 250.0f) * r->sx;
    float angle = prop_float(f, D2D1_DIRECTIONALBLUR_PROP_ANGLE) * M_PI / 180.0f;
    D2D1_RECT_L bounds, area;
    struct render_image *input;
    HRESULT hr;

    if (deviation < 0.1f) return pass_render(r, f, wanted, out);
    if (FAILED(hr = input_bounds(r, f, 0, &bounds))) return hr;
    area = rect_grow(wanted, ceilf(deviation * 3.0f) + 1, ceilf(deviation * 3.0f) + 1);
    area = rect_and(&area, &bounds);
    if (FAILED(hr = input_render(r, f, 0, &area, &input)) || !input) return hr;
    hr = blur_pass(r, input, wanted, deviation, cosf(angle), -sinf(angle),
            prop_uint(f, D2D1_DIRECTIONALBLUR_PROP_BORDER_MODE) == D2D1_BORDER_MODE_HARD, out);
    image_release(input);
    return hr;
}

static HRESULT morphology_bounds(struct renderer *r, const struct frame *f, D2D1_RECT_L *rect)
{
    HRESULT hr;

    if (FAILED(hr = input_bounds(r, f, 0, rect)) || rect_empty(rect)) return hr;
    if (prop_uint(f, 0)) *rect = rect_grow(rect, prop_uint(f, 1) / 2, prop_uint(f, 2) / 2);
    return S_OK;
}

static HRESULT morphology_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    unsigned int width = max(prop_uint(f, 1), 1), height = max(prop_uint(f, 2), 1);
    D2D1_RECT_L area = rect_grow(wanted, width, height), middle = *wanted;
    struct render_image *input, *half;
    float c[2][4] = {{0.0f}};
    HRESULT hr;

    if (FAILED(hr = input_render(r, f, 0, &area, &input)) || !input) return hr;
    middle.top = area.top;
    middle.bottom = area.bottom;
    c[0][0] = 1.0f;
    c[0][2] = (width - 1) / 2;
    c[0][3] = width / 2;
    c[1][0] = !!prop_uint(f, 0);
    if (SUCCEEDED(hr = shade(r, SHADER_MORPHOLOGY, c, sizeof(c), &input, 1, NULL, NULL, &middle,
            format_for(&input, 1), &half)))
    {
        c[0][0] = 0.0f;
        c[0][1] = 1.0f;
        c[0][2] = (height - 1) / 2;
        c[0][3] = height / 2;
        hr = shade(r, SHADER_MORPHOLOGY, c, sizeof(c), &half, 1, NULL, NULL, wanted, format_for(&half, 1), out);
        image_release(half);
    }
    image_release(input);
    return hr;
}

/* Places. */

static D2D1_RECT_L prop_rect(struct renderer *r, const struct frame *f, UINT32 index)
{
    D2D1_RECT_L ret;
    float v[4];

    prop_floats(f, index, v, 4);
    ret.left = clamp_long(floor(v[0] * r->sx + 0.5));
    ret.top = clamp_long(floor(v[1] * r->sy + 0.5));
    ret.right = clamp_long(floor(v[2] * r->sx + 0.5));
    ret.bottom = clamp_long(floor(v[3] * r->sy + 0.5));
    return ret;
}

static HRESULT crop_bounds(struct renderer *r, const struct frame *f, D2D1_RECT_L *rect)
{
    D2D1_RECT_L crop = prop_rect(r, f, D2D1_CROP_PROP_RECT);
    HRESULT hr;

    if (SUCCEEDED(hr = input_bounds(r, f, 0, rect))) *rect = rect_and(rect, &crop);
    return hr;
}

static HRESULT crop_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    struct render_image *input;
    D2D1_RECT_L bounds;
    HRESULT hr;

    if (FAILED(hr = crop_bounds(r, f, &bounds))) return hr;
    if (FAILED(hr = input_render(r, f, 0, wanted, &input)) || !input) return hr;
    if (rect_contains(&bounds, &input->rect))
    {
        *out = input;
        return S_OK;
    }
    hr = image_copy(r, input, wanted, out);
    image_release(input);
    return hr;
}

static HRESULT extend(struct renderer *r, const struct frame *f, const D2D1_RECT_L *tile,
        D3D11_TEXTURE_ADDRESS_MODE u, D3D11_TEXTURE_ADDRESS_MODE v, const D2D1_RECT_L *wanted, struct render_image **out)
{
    struct render_image *input, *exact;
    HRESULT hr;

    if (rect_is_infinite(tile)) return pass_render(r, f, wanted, out);
    if (rect_empty(tile)) return S_OK;
    if (FAILED(hr = input_render(r, f, 0, tile, &input)) || !input) return hr;
    if (!rect_equal(&input->rect, tile))
    {
        hr = image_copy(r, input, tile, &exact);
        image_release(input);
        if (FAILED(hr)) return hr;
        input = exact;
    }
    hr = shade(r, SHADER_COPY, NULL, 0, &input, 1, get_sampler(r, D3D11_FILTER_MIN_MAG_MIP_POINT, u, v), NULL,
            wanted, format_for(&input, 1), out);
    image_release(input);
    return hr;
}

static D3D11_TEXTURE_ADDRESS_MODE address_mode(D2D1_EXTEND_MODE mode)
{
    switch (mode)
    {
        case D2D1_EXTEND_MODE_WRAP: return D3D11_TEXTURE_ADDRESS_WRAP;
        case D2D1_EXTEND_MODE_MIRROR: return D3D11_TEXTURE_ADDRESS_MIRROR;
        default: return D3D11_TEXTURE_ADDRESS_CLAMP;
    }
}

static HRESULT border_bounds(struct renderer *r, const struct frame *f, D2D1_RECT_L *rect)
{
    HRESULT hr;

    if (SUCCEEDED(hr = input_bounds(r, f, 0, rect)) && !rect_empty(rect)) *rect = rect_infinite;
    return hr;
}

static HRESULT border_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    D2D1_RECT_L bounds;
    HRESULT hr;

    if (FAILED(hr = input_bounds(r, f, 0, &bounds))) return hr;
    return extend(r, f, &bounds, address_mode(prop_uint(f, 0)), address_mode(prop_uint(f, 1)), wanted, out);
}

static HRESULT tile_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    D2D1_RECT_L tile = prop_rect(r, f, 0);

    return extend(r, f, &tile, D3D11_TEXTURE_ADDRESS_WRAP, D3D11_TEXTURE_ADDRESS_WRAP, wanted, out);
}

/* A transform of the plane: [x y 1] * m, then divided by the third. */
struct homography
{
    double m[3][3];
};

static bool homography_invert(const struct homography *a, struct homography *out)
{
    const double (*m)[3] = a->m;
    double det, k;

    det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
            - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    if (fabs(det) < 1e-12) return false;
    k = 1.0 / det;
    out->m[0][0] = k * (m[1][1] * m[2][2] - m[1][2] * m[2][1]);
    out->m[0][1] = k * (m[0][2] * m[2][1] - m[0][1] * m[2][2]);
    out->m[0][2] = k * (m[0][1] * m[1][2] - m[0][2] * m[1][1]);
    out->m[1][0] = k * (m[1][2] * m[2][0] - m[1][0] * m[2][2]);
    out->m[1][1] = k * (m[0][0] * m[2][2] - m[0][2] * m[2][0]);
    out->m[1][2] = k * (m[0][2] * m[1][0] - m[0][0] * m[1][2]);
    out->m[2][0] = k * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    out->m[2][1] = k * (m[0][1] * m[2][0] - m[0][0] * m[2][1]);
    out->m[2][2] = k * (m[0][0] * m[1][1] - m[0][1] * m[1][0]);
    return true;
}

static D2D1_RECT_L homography_map(const struct homography *h, const D2D1_RECT_L *rect)
{
    double left = DBL_MAX, top = DBL_MAX, right = -DBL_MAX, bottom = -DBL_MAX, x, y, w;
    unsigned int i;

    if (rect_empty(rect)) return *rect;
    if (rect_is_infinite(rect)) return rect_infinite;
    for (i = 0; i < 4; ++i)
    {
        double px = i & 1 ? rect->right : rect->left, py = i & 2 ? rect->bottom : rect->top;

        w = px * h->m[0][2] + py * h->m[1][2] + h->m[2][2];
        if (w <= 1e-6) return rect_infinite;
        x = (px * h->m[0][0] + py * h->m[1][0] + h->m[2][0]) / w;
        y = (px * h->m[0][1] + py * h->m[1][1] + h->m[2][1]) / w;
        left = min(left, x);
        top = min(top, y);
        right = max(right, x);
        bottom = max(bottom, y);
    }
    return rect_from_floats(left, top, right, bottom);
}

typedef double matrix4[4][4];

static void matrix4_multiply(matrix4 a, const matrix4 b)
{
    matrix4 ret;
    unsigned int i, j;

    for (i = 0; i < 4; ++i)
        for (j = 0; j < 4; ++j)
            ret[i][j] = a[i][0] * b[0][j] + a[i][1] * b[1][j] + a[i][2] * b[2][j] + a[i][3] * b[3][j];
    memcpy(a, ret, sizeof(ret));
}

static void matrix4_translate(matrix4 a, double x, double y, double z)
{
    const matrix4 t = {{1, 0, 0, 0}, {0, 1, 0, 0}, {0, 0, 1, 0}, {x, y, z, 1}};
    matrix4_multiply(a, t);
}

enum transform_kind
{
    TRANSFORM_AFFINE,
    TRANSFORM_SCALE,
    TRANSFORM_3D,
    TRANSFORM_PERSPECTIVE,
};

static struct homography effect_transform(struct renderer *r, const struct frame *f, enum transform_kind kind)
{
    matrix4 m = {{1, 0, 0, 0}, {0, 1, 0, 0}, {0, 0, 1, 0}, {0, 0, 0, 1}};
    const double s[3] = {r->sx, r->sy, 1.0};
    struct homography h;
    unsigned int i, j;
    float v[16];

    switch (kind)
    {
        case TRANSFORM_AFFINE:
            prop_floats(f, D2D1_2DAFFINETRANSFORM_PROP_TRANSFORM_MATRIX, v, 6);
            m[0][0] = v[0];
            m[0][1] = v[1];
            m[1][0] = v[2];
            m[1][1] = v[3];
            m[3][0] = v[4];
            m[3][1] = v[5];
            break;

        case TRANSFORM_SCALE:
            prop_floats(f, D2D1_SCALE_PROP_SCALE, v, 2);
            prop_floats(f, D2D1_SCALE_PROP_CENTER_POINT, v + 2, 2);
            m[0][0] = v[0];
            m[1][1] = v[1];
            m[3][0] = v[2] - v[2] * v[0];
            m[3][1] = v[3] - v[3] * v[1];
            break;

        case TRANSFORM_3D:
            prop_floats(f, D2D1_3DTRANSFORM_PROP_TRANSFORM_MATRIX, v, 16);
            for (i = 0; i < 16; ++i) m[i / 4][i % 4] = v[i];
            break;

        case TRANSFORM_PERSPECTIVE:
        {
            matrix4 rotation = {{1, 0, 0, 0}, {0, 1, 0, 0}, {0, 0, 1, 0}, {0, 0, 0, 1}};
            float origin[2], local[3], global[3], centre[3], angles[3], depth;
            double c, d;

            depth = prop_float(f, D2D1_3DPERSPECTIVETRANSFORM_PROP_DEPTH);
            prop_floats(f, D2D1_3DPERSPECTIVETRANSFORM_PROP_PERSPECTIVE_ORIGIN, origin, 2);
            prop_floats(f, D2D1_3DPERSPECTIVETRANSFORM_PROP_LOCAL_OFFSET, local, 3);
            prop_floats(f, D2D1_3DPERSPECTIVETRANSFORM_PROP_GLOBAL_OFFSET, global, 3);
            prop_floats(f, D2D1_3DPERSPECTIVETRANSFORM_PROP_ROTATION_ORIGIN, centre, 3);
            prop_floats(f, D2D1_3DPERSPECTIVETRANSFORM_PROP_ROTATION, angles, 3);

            matrix4_translate(m, local[0] - centre[0], local[1] - centre[1], local[2] - centre[2]);
            c = cos(angles[0] * M_PI / 180.0);
            d = sin(angles[0] * M_PI / 180.0);
            rotation[1][1] = rotation[2][2] = c;
            rotation[1][2] = d;
            rotation[2][1] = -d;
            matrix4_multiply(m, rotation);
            memset(rotation, 0, sizeof(rotation));
            c = cos(angles[1] * M_PI / 180.0);
            d = sin(angles[1] * M_PI / 180.0);
            rotation[0][0] = rotation[2][2] = c;
            rotation[0][2] = -d;
            rotation[2][0] = d;
            rotation[1][1] = rotation[3][3] = 1.0;
            matrix4_multiply(m, rotation);
            memset(rotation, 0, sizeof(rotation));
            c = cos(angles[2] * M_PI / 180.0);
            d = sin(angles[2] * M_PI / 180.0);
            rotation[0][0] = rotation[1][1] = c;
            rotation[0][1] = d;
            rotation[1][0] = -d;
            rotation[2][2] = rotation[3][3] = 1.0;
            matrix4_multiply(m, rotation);
            matrix4_translate(m, centre[0] + global[0] - origin[0], centre[1] + global[1] - origin[1],
                    centre[2] + global[2]);
            if (depth > 0.0f)
            {
                memset(rotation, 0, sizeof(rotation));
                rotation[0][0] = rotation[1][1] = rotation[2][2] = rotation[3][3] = 1.0;
                rotation[2][3] = -1.0 / depth;
                matrix4_multiply(m, rotation);
            }
            matrix4_translate(m, origin[0], origin[1], 0.0);
            break;
        }
    }

    /* The plane z = 0, from pixels to pixels. */
    for (i = 0; i < 3; ++i)
        for (j = 0; j < 3; ++j)
            h.m[i][j] = m[i == 2 ? 3 : i][j == 2 ? 3 : j] * s[j] / s[i];
    return h;
}

static HRESULT transform_bounds(struct renderer *r, const struct frame *f, enum transform_kind kind, D2D1_RECT_L *rect)
{
    struct homography h = effect_transform(r, f, kind);
    HRESULT hr;

    if (SUCCEEDED(hr = input_bounds(r, f, 0, rect))) *rect = homography_map(&h, rect);
    return hr;
}

static HRESULT transform_image(struct renderer *r, struct render_image *input, const struct homography *inverse,
        bool nearest, bool hard, const D2D1_RECT_L *rect, struct render_image **out)
{
    D3D11_TEXTURE_ADDRESS_MODE mode = hard ? D3D11_TEXTURE_ADDRESS_CLAMP : D3D11_TEXTURE_ADDRESS_BORDER;
    unsigned int i, j;
    float c[4][4];

    for (i = 0; i < 3; ++i)
    {
        for (j = 0; j < 3; ++j) c[i][j] = inverse->m[i][j];
        c[i][3] = 0.0f;
    }
    input_place(input, c[3]);
    return shade(r, SHADER_TRANSFORM, c, sizeof(c), &input, 1, get_sampler(r, nearest ? D3D11_FILTER_MIN_MAG_MIP_POINT
            : D3D11_FILTER_MIN_MAG_MIP_LINEAR, mode, mode), NULL, rect, format_for(&input, 1), out);
}

static HRESULT transform_render(struct renderer *r, const struct frame *f, enum transform_kind kind,
        bool nearest, bool hard, const D2D1_RECT_L *wanted, struct render_image **out)
{
    struct homography h = effect_transform(r, f, kind), inverse;
    struct render_image *input;
    D2D1_RECT_L area, bounds;
    HRESULT hr;

    if (!homography_invert(&h, &inverse)) return S_OK;
    if (FAILED(hr = input_bounds(r, f, 0, &bounds))) return hr;
    area = homography_map(&inverse, wanted);
    area = rect_grow(&area, 2, 2);
    area = rect_and(&area, &bounds);
    if (rect_is_infinite(&area)) area = rect_and(&area, wanted);
    if (FAILED(hr = input_render(r, f, 0, &area, &input)) || !input) return hr;
    hr = transform_image(r, input, &inverse, nearest, hard, wanted, out);
    image_release(input);
    return hr;
}

#define TRANSFORM_EFFECT(name, kind, interpolation, border) \
static HRESULT name##_bounds(struct renderer *r, const struct frame *f, D2D1_RECT_L *rect) \
{ \
    return transform_bounds(r, f, kind, rect); \
} \
static HRESULT name##_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted, \
        struct render_image **out) \
{ \
    return transform_render(r, f, kind, !prop_uint(f, interpolation), \
            prop_uint(f, border) == D2D1_BORDER_MODE_HARD, wanted, out); \
}

TRANSFORM_EFFECT(affine, TRANSFORM_AFFINE, D2D1_2DAFFINETRANSFORM_PROP_INTERPOLATION_MODE, D2D1_2DAFFINETRANSFORM_PROP_BORDER_MODE)
TRANSFORM_EFFECT(scale, TRANSFORM_SCALE, D2D1_SCALE_PROP_INTERPOLATION_MODE, D2D1_SCALE_PROP_BORDER_MODE)
TRANSFORM_EFFECT(transform_3d, TRANSFORM_3D, D2D1_3DTRANSFORM_PROP_INTERPOLATION_MODE, D2D1_3DTRANSFORM_PROP_BORDER_MODE)
TRANSFORM_EFFECT(perspective, TRANSFORM_PERSPECTIVE, D2D1_3DPERSPECTIVETRANSFORM_PROP_INTERPOLATION_MODE,
        D2D1_3DPERSPECTIVETRANSFORM_PROP_BORDER_MODE)

/* Two inputs and more. */

static HRESULT two_inputs(struct renderer *r, const struct frame *f, unsigned int id, const void *constants,
        size_t size, const D2D1_RECT_L *wanted, struct render_image **out)
{
    struct render_image *inputs[2] = {NULL, NULL};
    HRESULT hr;

    if (SUCCEEDED(hr = input_render(r, f, 0, wanted, &inputs[0]))
            && SUCCEEDED(hr = input_render(r, f, 1, wanted, &inputs[1])))
        hr = shade(r, id, constants, size, inputs, 2, NULL, NULL, wanted, format_for(inputs, 2), out);
    image_release(inputs[0]);
    image_release(inputs[1]);
    return hr;
}

static HRESULT blend_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    UINT32 mode = prop_uint(f, D2D1_BLEND_PROP_MODE);

    if (mode > D2D1_BLEND_MODE_DIVISION) mode = D2D1_BLEND_MODE_MULTIPLY;
    return two_inputs(r, f, SHADER_BLEND + mode, NULL, 0, wanted, out);
}

static HRESULT arithmetic_bounds(struct renderer *r, const struct frame *f, D2D1_RECT_L *rect)
{
    D2D1_RECT_L a, b;
    float k[4];
    HRESULT hr;

    prop_floats(f, D2D1_ARITHMETICCOMPOSITE_PROP_COEFFICIENTS, k, 4);
    if (k[3] != 0.0f) return infinite_bounds(r, f, rect);
    if (FAILED(hr = input_bounds(r, f, 0, &a)) || FAILED(hr = input_bounds(r, f, 1, &b))) return hr;
    if (k[1] != 0.0f && k[2] != 0.0f) *rect = rect_or(&a, &b);
    else if (k[1] != 0.0f) *rect = a;
    else if (k[2] != 0.0f) *rect = b;
    else *rect = rect_and(&a, &b);
    return S_OK;
}

static HRESULT arithmetic_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    float c[2][4] = {{0.0f}};

    prop_floats(f, D2D1_ARITHMETICCOMPOSITE_PROP_COEFFICIENTS, c[0], 4);
    c[1][0] = !!prop_uint(f, D2D1_ARITHMETICCOMPOSITE_PROP_CLAMP_OUTPUT);
    return two_inputs(r, f, SHADER_ARITHMETIC, c, sizeof(c), wanted, out);
}

static const float composite_factors[][4] =
{
    [D2D1_COMPOSITE_MODE_SOURCE_OVER]         = {1.0f,  0.0f, 1.0f, -1.0f},
    [D2D1_COMPOSITE_MODE_DESTINATION_OVER]    = {1.0f, -1.0f, 1.0f,  0.0f},
    [D2D1_COMPOSITE_MODE_SOURCE_IN]           = {0.0f,  1.0f, 0.0f,  0.0f},
    [D2D1_COMPOSITE_MODE_DESTINATION_IN]      = {0.0f,  0.0f, 0.0f,  1.0f},
    [D2D1_COMPOSITE_MODE_SOURCE_OUT]          = {1.0f, -1.0f, 0.0f,  0.0f},
    [D2D1_COMPOSITE_MODE_DESTINATION_OUT]     = {0.0f,  0.0f, 1.0f, -1.0f},
    [D2D1_COMPOSITE_MODE_SOURCE_ATOP]         = {0.0f,  1.0f, 1.0f, -1.0f},
    [D2D1_COMPOSITE_MODE_DESTINATION_ATOP]    = {1.0f, -1.0f, 0.0f,  1.0f},
    [D2D1_COMPOSITE_MODE_XOR]                 = {1.0f, -1.0f, 1.0f, -1.0f},
    [D2D1_COMPOSITE_MODE_PLUS]                = {1.0f,  0.0f, 1.0f,  0.0f},
    [D2D1_COMPOSITE_MODE_SOURCE_COPY]         = {1.0f,  0.0f, 0.0f,  0.0f},
    [D2D1_COMPOSITE_MODE_BOUNDED_SOURCE_COPY] = {1.0f,  0.0f, 0.0f,  0.0f},
    [D2D1_COMPOSITE_MODE_MASK_INVERT]         = {1.0f,  0.0f, 1.0f, -1.0f},
};

static HRESULT composite_bounds(struct renderer *r, const struct frame *f, D2D1_RECT_L *rect)
{
    UINT32 mode = prop_uint(f, D2D1_COMPOSITE_PROP_MODE);
    D2D1_RECT_L other;
    unsigned int i;
    HRESULT hr;

    if (FAILED(hr = input_bounds(r, f, 0, rect))) return hr;
    for (i = 1; i < f->input_count; ++i)
    {
        if (FAILED(hr = input_bounds(r, f, i, &other))) return hr;
        switch (mode)
        {
            case D2D1_COMPOSITE_MODE_SOURCE_IN:
            case D2D1_COMPOSITE_MODE_DESTINATION_IN:
                *rect = rect_and(rect, &other);
                break;
            case D2D1_COMPOSITE_MODE_SOURCE_OUT:
            case D2D1_COMPOSITE_MODE_DESTINATION_ATOP:
            case D2D1_COMPOSITE_MODE_SOURCE_COPY:
                *rect = other;
                break;
            case D2D1_COMPOSITE_MODE_DESTINATION_OUT:
            case D2D1_COMPOSITE_MODE_SOURCE_ATOP:
            case D2D1_COMPOSITE_MODE_MASK_INVERT:
                break;
            default:
                *rect = rect_or(rect, &other);
                break;
        }
    }
    return S_OK;
}

static HRESULT composite_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    UINT32 mode = prop_uint(f, D2D1_COMPOSITE_PROP_MODE);
    struct render_image *inputs[2], *result;
    float c[2][4] = {{0.0f}};
    unsigned int i;
    HRESULT hr;

    if (mode >= ARRAY_SIZE(composite_factors)) mode = D2D1_COMPOSITE_MODE_SOURCE_OVER;
    memcpy(c[0], composite_factors[mode], sizeof(c[0]));
    if (mode == D2D1_COMPOSITE_MODE_BOUNDED_SOURCE_COPY) c[1][0] = 1.0f;
    if (mode == D2D1_COMPOSITE_MODE_MASK_INVERT) c[1][0] = 2.0f;

    if (FAILED(hr = input_render(r, f, 0, wanted, &inputs[0]))) return hr;
    for (i = 1; i < f->input_count; ++i)
    {
        if (FAILED(hr = input_render(r, f, i, wanted, &inputs[1])))
        {
            image_release(inputs[0]);
            return hr;
        }
        /* Nothing on top, or nothing below. */
        if (!inputs[1] && mode == D2D1_COMPOSITE_MODE_SOURCE_OVER) continue;
        if (!inputs[0] && mode == D2D1_COMPOSITE_MODE_SOURCE_OVER)
        {
            inputs[0] = inputs[1];
            continue;
        }
        hr = shade(r, SHADER_COMPOSITE, c, sizeof(c), inputs, 2, NULL, NULL, wanted, format_for(inputs, 2), &result);
        image_release(inputs[0]);
        image_release(inputs[1]);
        if (FAILED(hr)) return hr;
        inputs[0] = result;
    }
    *out = inputs[0];
    return S_OK;
}

static HRESULT displacement_bounds(struct renderer *r, const struct frame *f, D2D1_RECT_L *rect)
{
    double d = fabs(prop_float(f, 0)) / 2.0;
    HRESULT hr;

    if (SUCCEEDED(hr = input_bounds(r, f, 0, rect)) && !rect_empty(rect))
        *rect = rect_grow(rect, ceil(d * r->sx), ceil(d * r->sy));
    return hr;
}

static HRESULT displacement_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    struct render_image *inputs[2] = {NULL, NULL};
    float c[3][4] = {{0.0f}}, scale = prop_float(f, 0);
    D2D1_RECT_L area;
    HRESULT hr;

    c[0][0] = scale * r->sx;
    c[0][1] = scale * r->sy;
    c[1][min(prop_uint(f, 1), 3)] = 1.0f;
    c[2][min(prop_uint(f, 2), 3)] = 1.0f;
    area = rect_grow(wanted, ceil(fabs(c[0][0]) / 2.0) + 1, ceil(fabs(c[0][1]) / 2.0) + 1);
    if (SUCCEEDED(hr = input_render(r, f, 0, &area, &inputs[0])) && inputs[0]
            && SUCCEEDED(hr = input_render(r, f, 1, wanted, &inputs[1])))
        hr = shade(r, SHADER_DISPLACEMENT, c, sizeof(c), inputs, 2, NULL, NULL, wanted, format_for(inputs, 1), out);
    image_release(inputs[0]);
    image_release(inputs[1]);
    return hr;
}

static HRESULT convolve_bounds(struct renderer *r, const struct frame *f, D2D1_RECT_L *rect)
{
    HRESULT hr;

    if (SUCCEEDED(hr = input_bounds(r, f, 0, rect)) && !rect_empty(rect) && !prop_uint(f, 9))
        *rect = rect_grow(rect, prop_uint(f, 2) / 2, prop_uint(f, 3) / 2);
    return hr;
}

static HRESULT convolve_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    unsigned int width = min(max(prop_uint(f, 2), 1), 100), height = min(max(prop_uint(f, 3), 1), 100), count, i;
    D3D11_TEXTURE_ADDRESS_MODE mode = prop_uint(f, 9) ? D3D11_TEXTURE_ADDRESS_CLAMP : D3D11_TEXTURE_ADDRESS_BORDER;
    float c[2][4] = {{0.0f}}, offset[2], *kernel, *turned;
    ID3D11ShaderResourceView *srv = NULL;
    struct render_image *input;
    D2D1_RECT_L area;
    HRESULT hr;

    if (!(turned = calloc(width * height, sizeof(*turned)))) return E_OUTOFMEMORY;
    /* A convolution: the kernel is turned around its centre. */
    kernel = prop_blob(f, 4, &count);
    for (i = 0; i < width * height && i < count; ++i) turned[width * height - 1 - i] = kernel[i];
    free(kernel);
    hr = create_table(r, turned, width, height, DXGI_FORMAT_R32_FLOAT, sizeof(*turned), &srv);
    free(turned);
    if (FAILED(hr)) return hr;

    prop_floats(f, 7, offset, 2);
    c[0][0] = width;
    c[0][1] = height;
    c[0][2] = (width - 1) / 2 + offset[0];
    c[0][3] = (height - 1) / 2 + offset[1];
    c[1][0] = prop_float(f, 5);
    if (c[1][0] == 0.0f) c[1][0] = 1.0f;
    c[1][1] = prop_float(f, 6);
    c[1][2] = !!prop_uint(f, 8);
    c[1][3] = !!prop_uint(f, 10);
    area = rect_grow(wanted, width + fabsf(offset[0]), height + fabsf(offset[1]));
    if (SUCCEEDED(hr = input_render(r, f, 0, &area, &input)) && input)
    {
        hr = shade(r, SHADER_CONVOLVE, c, sizeof(c), &input, 1, get_sampler(r, D3D11_FILTER_MIN_MAG_MIP_LINEAR, mode, mode),
                srv, wanted, format_for(&input, 1), out);
        image_release(input);
    }
    ID3D11ShaderResourceView_Release(srv);
    return hr;
}

/* Lights on the alpha channel taken as a surface. The properties are, in
 * order: the light's (azimuth and elevation; its position; or position,
 * target, focus and cone), those of the material, then the surface's scale
 * and the colour. */
static HRESULT light_render(struct renderer *r, const struct frame *f, unsigned int light, bool specular,
        const D2D1_RECT_L *wanted, struct render_image **out)
{
    float c[4][4] = {{0.0f}}, a, b;
    struct render_image *input;
    D2D1_RECT_L area, bounds;
    unsigned int index;
    HRESULT hr;

    c[0][3] = light;
    switch (light)
    {
        case 0:
            a = prop_float(f, 0) * M_PI / 180.0f;
            b = prop_float(f, 1) * M_PI / 180.0f;
            c[0][0] = cosf(a) * cosf(b);
            c[0][1] = sinf(a) * cosf(b);
            c[0][2] = sinf(b);
            index = 2;
            break;
        case 1:
            prop_floats(f, 0, c[0], 3);
            index = 1;
            break;
        default:
            prop_floats(f, 0, c[0], 3);
            prop_floats(f, 1, c[1], 3);
            c[2][3] = prop_float(f, 2);
            c[1][3] = cosf(prop_float(f, 3) * M_PI / 180.0f);
            index = 4;
            break;
    }
    if (light)
    {
        c[0][0] *= r->sx;
        c[0][1] *= r->sy;
        c[1][0] *= r->sx;
        c[1][1] *= r->sy;
    }
    if (specular) c[3][1] = prop_float(f, index++);
    c[3][0] = prop_float(f, index++);
    c[3][2] = prop_float(f, index++);
    prop_floats(f, index, c[2], 3);
    c[3][3] = specular;

    if (FAILED(hr = input_bounds(r, f, 0, &bounds))) return hr;
    area = rect_grow(wanted, 1, 1);
    area = rect_and(&area, &bounds);
    if (FAILED(hr = input_render(r, f, 0, &area, &input)) || !input) return hr;
    hr = shade(r, SHADER_LIGHT, c, sizeof(c), &input, 1, get_sampler(r, D3D11_FILTER_MIN_MAG_MIP_POINT,
            D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE_ADDRESS_CLAMP), NULL, wanted, format_for(&input, 1), out);
    image_release(input);
    return hr;
}

#define LIGHT_EFFECT(name, light, specular) \
static HRESULT name##_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted, \
        struct render_image **out) \
{ \
    return light_render(r, f, light, specular, wanted, out); \
}

LIGHT_EFFECT(distant_diffuse, 0, false)
LIGHT_EFFECT(distant_specular, 0, true)
LIGHT_EFFECT(point_diffuse, 1, false)
LIGHT_EFFECT(point_specular, 1, true)
LIGHT_EFFECT(spot_diffuse, 2, false)
LIGHT_EFFECT(spot_specular, 2, true)

static HRESULT turbulence_bounds(struct renderer *r, const struct frame *f, D2D1_RECT_L *rect)
{
    float v[4];

    prop_floats(f, 0, v, 2);
    prop_floats(f, 1, v + 2, 2);
    *rect = rect_from_floats(v[0] * r->sx, v[1] * r->sy, (v[0] + v[2]) * r->sx, (v[1] + v[3]) * r->sy);
    if (!v[2] || !v[3]) *rect = rect_infinite;
    return S_OK;
}

static HRESULT turbulence_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    float c[2][4] = {{0.0f}};

    prop_floats(f, 2, c[0] + 2, 2);
    c[0][2] /= r->sx;
    c[0][3] /= r->sy;
    c[1][0] = min(max(prop_uint(f, 3), 1), 15);
    c[1][1] = (int)prop_uint(f, 4);
    c[1][2] = prop_uint(f, 5) == D2D1_TURBULENCE_NOISE_TURBULENCE;
    return shade(r, SHADER_TURBULENCE, c, sizeof(c), NULL, 0, NULL, NULL, wanted, DXGI_FORMAT_B8G8R8A8_UNORM, out);
}

/* A picture of WIC's, kept as a bitmap with the effect. */
static struct d2d_bitmap *wic_bitmap(struct renderer *r, const struct frame *f)
{
    struct d2d_effect *effect = f->effect;
    IUnknown *source = NULL;

    if (FAILED(ID2D1Effect_GetValue(&effect->ID2D1Effect_iface, D2D1_BITMAPSOURCE_PROP_WIC_BITMAP_SOURCE,
            D2D1_PROPERTY_TYPE_UNKNOWN, (BYTE *)&source, sizeof(source))) || !source)
        return NULL;
    if (source == effect->wic_source)
    {
        IUnknown_Release(source);
        return effect->wic_bitmap;
    }
    if (effect->wic_source) IUnknown_Release(effect->wic_source);
    if (effect->wic_bitmap) ID2D1Bitmap1_Release(&effect->wic_bitmap->ID2D1Bitmap1_iface);
    effect->wic_source = source;
    d2d_bitmap_load_wic(r->context, source, false, &effect->wic_bitmap);
    return effect->wic_bitmap;
}

static HRESULT bitmap_source_bounds(struct renderer *r, const struct frame *f, D2D1_RECT_L *rect)
{
    struct d2d_bitmap *bitmap = wic_bitmap(r, f);
    float scale[2];

    memset(rect, 0, sizeof(*rect));
    if (!bitmap) return S_OK;
    prop_floats(f, D2D1_BITMAPSOURCE_PROP_SCALE, scale, 2);
    *rect = rect_from_floats(0, 0, bitmap->pixel_size.width * scale[0] * r->sx,
            bitmap->pixel_size.height * scale[1] * r->sy);
    return S_OK;
}

static HRESULT bitmap_source_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    struct homography inverse = {{{1, 0, 0}, {0, 1, 0}, {0, 0, 1}}};
    struct d2d_bitmap *bitmap = wic_bitmap(r, f);
    struct render_image image;
    float scale[2];

    if (!bitmap) return S_OK;
    prop_floats(f, D2D1_BITMAPSOURCE_PROP_SCALE, scale, 2);
    if (!(scale[0] > 0.0f) || !(scale[1] > 0.0f)) return S_OK;
    inverse.m[0][0] = 1.0 / (scale[0] * r->sx);
    inverse.m[1][1] = 1.0 / (scale[1] * r->sy);
    memset(&image, 0, sizeof(image));
    image.refcount = 1;
    image.srv = bitmap->srv;
    image.rect.right = bitmap->pixel_size.width;
    image.rect.bottom = bitmap->pixel_size.height;
    image.format = bitmap->format.format;
    return transform_image(r, &image, &inverse,
            !prop_uint(f, D2D1_BITMAPSOURCE_PROP_INTERPOLATION_MODE), true, wanted, out);
}

/* The effects Windows 10 added, and the histogram. */

static HRESULT contrast_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    float v = min(max(prop_float(f, 0), -1.0f), 1.0f), c[4] = {v < 0.0f ? 1.0f + v : 1.0f / max(1.0f - v, 0.001f)};

    c[1] = !!prop_uint(f, 1);
    return pixel_effect(r, f, SHADER_CONTRAST, c, sizeof(c), DXGI_FORMAT_UNKNOWN, wanted, out);
}

static HRESULT rgb_to_hue_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    float c[4] = {prop_uint(f, 0)};
    return pixel_effect(r, f, SHADER_RGB_TO_HUE, c, sizeof(c), DXGI_FORMAT_R16G16B16A16_FLOAT, wanted, out);
}

static HRESULT hue_to_rgb_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    float c[4] = {prop_uint(f, 0)};
    return pixel_effect(r, f, SHADER_HUE_TO_RGB, c, sizeof(c), DXGI_FORMAT_UNKNOWN, wanted, out);
}

static HRESULT chroma_key_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    float c[2][4] = {{0.0f}};

    prop_floats(f, 0, c[0], 3);
    c[0][3] = prop_float(f, 1);
    c[1][0] = !!prop_uint(f, 2);
    c[1][1] = !!prop_uint(f, 3);
    return pixel_effect(r, f, SHADER_CHROMA_KEY, c, sizeof(c), DXGI_FORMAT_UNKNOWN, wanted, out);
}

/* A shader that looks at the pixels around each one. */
static HRESULT around_effect(struct renderer *r, const struct frame *f, unsigned int id, const float *constants,
        size_t size, double around, const D2D1_RECT_L *wanted, struct render_image **out)
{
    struct render_image *input;
    D2D1_RECT_L rect, bounds;
    HRESULT hr;

    if (FAILED(hr = input_bounds(r, f, 0, &bounds))) return hr;
    rect = rect_grow(wanted, around, around);
    rect = rect_and(&rect, &bounds);
    if (FAILED(hr = input_render(r, f, 0, &rect, &input))) return hr;
    hr = shade(r, id, constants, size, &input, 1, get_sampler(r, D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE_ADDRESS_CLAMP), NULL, wanted, format_for(&input, 1), out);
    image_release(input);
    return hr;
}

static HRESULT emboss_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    float a = prop_float(f, 1) * M_PI / 180.0f, c[4] = {cosf(a), sinf(a), prop_float(f, 0)};
    return around_effect(r, f, SHADER_EMBOSS, c, sizeof(c), 2.0, wanted, out);
}

static HRESULT sharpen_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    float c[4] = {prop_float(f, 0), prop_float(f, 1)};
    return around_effect(r, f, SHADER_SHARPEN, c, sizeof(c), 2.0, wanted, out);
}

static HRESULT scale_colour(struct renderer *r, const struct frame *f, float red, float green, float blue, float alpha,
        bool clamp, DXGI_FORMAT format, const D2D1_RECT_L *wanted, struct render_image **out)
{
    float c[2][4] = {{red, green, blue, alpha}, {clamp}};
    return pixel_effect(r, f, SHADER_SCALE_COLOUR, c, sizeof(c), format, wanted, out);
}

static HRESULT exposure_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    float k = exp2f(prop_float(f, 0));
    return scale_colour(r, f, k, k, k, 1.0f, false, DXGI_FORMAT_UNKNOWN, wanted, out);
}

static HRESULT temperature_tint_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    float t = prop_float(f, 0), g = prop_float(f, 1);
    return scale_colour(r, f, 1.0f + 0.25f * t + 0.125f * g, 1.0f - 0.25f * g, 1.0f - 0.25f * t + 0.125f * g, 1.0f,
            false, DXGI_FORMAT_UNKNOWN, wanted, out);
}

static HRESULT opacity_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    float k = prop_float(f, 0);
    return scale_colour(r, f, k, k, k, k, false, DXGI_FORMAT_UNKNOWN, wanted, out);
}

static HRESULT tint_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    float v[4];

    prop_floats(f, 0, v, 4);
    return scale_colour(r, f, v[0] * v[3], v[1] * v[3], v[2] * v[3], v[3], !!prop_uint(f, 1),
            DXGI_FORMAT_UNKNOWN, wanted, out);
}

static HRESULT white_level_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    float to = prop_float(f, 1), k = to > 0.0f ? prop_float(f, 0) / to : 1.0f;
    return scale_colour(r, f, k, k, k, 1.0f, false, DXGI_FORMAT_R16G16B16A16_FLOAT, wanted, out);
}

static HRESULT invert_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    return pixel_effect(r, f, SHADER_INVERT, NULL, 0, DXGI_FORMAT_UNKNOWN, wanted, out);
}

static HRESULT posterize_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    float c[4] = {0.0f};
    unsigned int i;

    for (i = 0; i < 3; ++i) c[i] = max(prop_uint(f, i), 2);
    return pixel_effect(r, f, SHADER_POSTERIZE, c, sizeof(c), DXGI_FORMAT_UNKNOWN, wanted, out);
}

static HRESULT sepia_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    static const float sepia[3][3] = {{0.393f, 0.769f, 0.189f}, {0.349f, 0.686f, 0.168f}, {0.272f, 0.534f, 0.131f}};
    float k = min(max(prop_float(f, 0), 0.0f), 1.0f), v[3][3];
    unsigned int i, j;

    for (i = 0; i < 3; ++i)
        for (j = 0; j < 3; ++j) v[i][j] = sepia[i][j] * k + (i == j ? 1.0f - k : 0.0f);
    return rgb_matrix_render(r, f, v, wanted, out);
}

static HRESULT vignette_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    float c[3][4] = {{0.0f}}, strength = min(max(prop_float(f, 2), 0.0f), 1.0f);
    D2D1_RECT_L rect;
    HRESULT hr;

    if (FAILED(hr = input_bounds(r, f, 0, &rect))) return hr;
    if (rect_is_infinite(&rect)) rect = *wanted;
    prop_floats(f, 0, c[0], 4);
    c[1][0] = (rect.left + (double)rect.right) * 0.5;
    c[1][1] = (rect.top + (double)rect.bottom) * 0.5;
    c[1][2] = 2.0 / ((double)rect.right - rect.left);
    c[1][3] = 2.0 / ((double)rect.bottom - rect.top);
    /* The corners are at the square root of two. */
    c[2][0] = (1.0f - strength) * M_SQRT2;
    c[2][1] = c[2][0] + min(max(prop_float(f, 1), 0.0f), 1.0f) * M_SQRT2;
    if (strength == 0.0f) c[0][3] = 0.0f;
    return pixel_effect(r, f, SHADER_VIGNETTE, c, sizeof(c), DXGI_FORMAT_UNKNOWN, wanted, out);
}

/* The input, blurred with the input's edges repeated; "grow" more pixels than wanted. */
static HRESULT blurred_input(struct renderer *r, const struct frame *f, float radius, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    if (radius <= 0.0f) return input_render(r, f, 0, wanted, out);
    return blur(r, f, radius, radius, true, wanted, out);
}

static HRESULT edge_detection_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    float c[4] = {prop_float(f, 0), prop_uint(f, 2) ? 1.0f : 2.0f, !!prop_uint(f, 3)};
    struct render_image *input;
    D2D1_RECT_L rect, bounds;
    HRESULT hr;

    if (FAILED(hr = input_bounds(r, f, 0, &bounds))) return hr;
    rect = rect_grow(wanted, 1.0, 1.0);
    rect = rect_and(&rect, &bounds);
    if (FAILED(hr = blurred_input(r, f, prop_float(f, 1), &rect, &input))) return hr;
    hr = shade(r, SHADER_EDGES, c, sizeof(c), &input, 1, get_sampler(r, D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE_ADDRESS_CLAMP), NULL, wanted, format_for(&input, 1), out);
    image_release(input);
    return hr;
}

static HRESULT highlights_shadows_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    float c[4] = {prop_float(f, 0), prop_float(f, 1), prop_float(f, 2), prop_uint(f, 3)};
    struct render_image *inputs[2] = {NULL, NULL};
    HRESULT hr;

    if (SUCCEEDED(hr = input_render(r, f, 0, wanted, &inputs[0]))
            && SUCCEEDED(hr = blurred_input(r, f, prop_float(f, 4), wanted, &inputs[1])))
        hr = shade(r, SHADER_HIGHLIGHTS, c, sizeof(c), inputs, 2, NULL, NULL, wanted, format_for(inputs, 1), out);
    image_release(inputs[0]);
    image_release(inputs[1]);
    return hr;
}

static HRESULT intersection_bounds(struct renderer *r, const struct frame *f, D2D1_RECT_L *rect)
{
    D2D1_RECT_L a, b;
    HRESULT hr;

    if (FAILED(hr = input_bounds(r, f, 0, &a)) || FAILED(hr = input_bounds(r, f, 1, &b))) return hr;
    *rect = rect_and(&a, &b);
    return S_OK;
}

static HRESULT alpha_mask_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    return two_inputs(r, f, SHADER_MASK, NULL, 0, wanted, out);
}

static HRESULT cross_fade_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    float c[4] = {prop_float(f, 0)};
    return two_inputs(r, f, SHADER_CROSS_FADE, c, sizeof(c), wanted, out);
}

static HRESULT hdr_tone_map_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    float to = prop_float(f, 1), from = prop_float(f, 0), c[4] = {to > 0.0f ? from / to : 1.0f};

    if (c[0] <= 1.0f) return pass_render(r, f, wanted, out);
    return pixel_effect(r, f, SHADER_TONE_MAP, c, sizeof(c), DXGI_FORMAT_R16G16B16A16_FLOAT, wanted, out);
}

/* What is turned stays inside the input's size, or shows all of the largest rectangle without empty corners. */
static struct homography straighten_transform(struct renderer *r, const struct frame *f, D2D1_RECT_L *bounds, HRESULT *hr)
{
    double a = prop_float(f, 0) * M_PI / 180.0, c = cos(a), s = sin(a), w, h, k, cx, cy, zoom = 1.0;
    struct homography t;

    memset(&t, 0, sizeof(t));
    t.m[0][0] = t.m[1][1] = t.m[2][2] = 1.0;
    if (FAILED(*hr = input_bounds(r, f, 0, bounds)) || rect_empty(bounds) || rect_is_infinite(bounds)) return t;
    w = (double)bounds->right - bounds->left;
    h = (double)bounds->bottom - bounds->top;
    cx = bounds->left + w * 0.5;
    cy = bounds->top + h * 0.5;
    /* The largest part with the input's shape that the turned input covers. */
    k = 1.0 / max(fabs(c) + fabs(s) * h / w, fabs(c) + fabs(s) * w / h);
    if (prop_uint(f, 1)) zoom = 1.0 / k;
    else *bounds = rect_from_floats(cx - w * k * 0.5, cy - h * k * 0.5, cx + w * k * 0.5, cy + h * k * 0.5);
    t.m[0][0] = zoom * c;
    t.m[0][1] = zoom * s;
    t.m[1][0] = -zoom * s;
    t.m[1][1] = zoom * c;
    t.m[2][0] = cx - (cx * t.m[0][0] + cy * t.m[1][0]);
    t.m[2][1] = cy - (cx * t.m[0][1] + cy * t.m[1][1]);
    return t;
}

static HRESULT straighten_bounds(struct renderer *r, const struct frame *f, D2D1_RECT_L *rect)
{
    HRESULT hr;

    straighten_transform(r, f, rect, &hr);
    return hr;
}

static HRESULT straighten_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    struct homography t, inverse;
    struct render_image *input;
    D2D1_RECT_L bounds, rect;
    HRESULT hr;

    t = straighten_transform(r, f, &bounds, &hr);
    if (FAILED(hr)) return hr;
    if (!homography_invert(&t, &inverse)) return pass_render(r, f, wanted, out);
    if (FAILED(hr = input_bounds(r, f, 0, &bounds))) return hr;
    rect = homography_map(&inverse, wanted);
    rect = rect_grow(&rect, 2.0, 2.0);
    rect = rect_and(&rect, &bounds);
    if (FAILED(hr = input_render(r, f, 0, &rect, &input))) return hr;
    hr = transform_image(r, input, &inverse, !prop_uint(f, 2), true, wanted, out);
    image_release(input);
    return hr;
}

/* The samples of the chroma plane that an area takes its colours from. */
static D2D1_RECT_L chroma_area(const D2D1_RECT_L *wanted, float c[][4])
{
    double x[2] = {wanted->left, wanted->right}, y[2] = {wanted->top, wanted->bottom}, u, v;
    double left = INFINITY, top = INFINITY, right = -INFINITY, bottom = -INFINITY;
    D2D1_RECT_L rect;
    unsigned int i;

    for (i = 0; i < 4; ++i)
    {
        u = x[i & 1] * c[0][0] + y[i >> 1] * c[0][2] + c[1][0];
        v = x[i & 1] * c[0][1] + y[i >> 1] * c[0][3] + c[1][1];
        left = min(left, u);
        right = max(right, u);
        top = min(top, v);
        bottom = max(bottom, v);
    }
    rect = rect_from_floats(left, top, right, bottom);
    return rect_grow(&rect, 1.0, 1.0);
}

static HRESULT ycbcr_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    struct render_image *inputs[2] = {NULL, NULL};
    D2D1_RECT_L luma, chroma, area;
    float c[3][4] = {{0.0f}}, m[6];
    double sx = 1.0, sy = 1.0, det;
    ID3D11SamplerState *sampler;
    HRESULT hr;

    if (FAILED(hr = input_bounds(r, f, 0, &luma)) || FAILED(hr = input_bounds(r, f, 1, &chroma))) return hr;
    /* How many pixels each sample of the chroma plane is for. */
    switch (prop_uint(f, 0))
    {
        case 1: sx = sy = 2.0; break;
        case 2: sx = 2.0; break;
        case 3: break;
        case 4: sy = 2.0; break;
        default:
            if (((double)chroma.right - chroma.left) * 1.5 < (double)luma.right - luma.left) sx = 2.0;
            if (((double)chroma.bottom - chroma.top) * 1.5 < (double)luma.bottom - luma.top) sy = 2.0;
    }
    prop_floats(f, 1, m, 6);
    det = (double)m[0] * m[3] - (double)m[1] * m[2];
    if (det == 0.0) return D2DERR_WRONG_STATE;
    c[0][0] = m[3] / det / sx;
    c[0][1] = -m[1] / det / sy;
    c[0][2] = -m[2] / det / sx;
    c[0][3] = m[0] / det / sy;
    c[1][0] = (m[2] * m[5] - m[3] * m[4]) / det / sx;
    c[1][1] = (m[1] * m[4] - m[0] * m[5]) / det / sy;
    sampler = get_sampler(r, D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE_ADDRESS_CLAMP);
    area = chroma_area(wanted, c);
    area = rect_and(&area, &chroma);
    if (SUCCEEDED(hr = input_render(r, f, 0, wanted, &inputs[0]))
            && SUCCEEDED(hr = input_render(r, f, 1, &area, &inputs[1])))
    {
        input_place(inputs[1], c[2]);
        hr = shade(r, SHADER_YCBCR, c, sizeof(c), inputs, 2, sampler, NULL, wanted, format_for(inputs, 1), out);
    }
    image_release(inputs[0]);
    image_release(inputs[1]);
    return hr;
}

static HRESULT lookup_table_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    ID3D11ShaderResourceView *view;
    struct render_image *input;
    IUnknown *table = NULL;
    UINT32 extents[3];
    float c[4];
    HRESULT hr;

    ID2D1Effect_GetValue(&f->effect->ID2D1Effect_iface, 0, D2D1_PROPERTY_TYPE_UNKNOWN, (BYTE *)&table, sizeof(table));
    if (!(view = d2d_lookup_table_view(table, extents)))
    {
        if (table) IUnknown_Release(table);
        return pass_render(r, f, wanted, out);
    }
    c[0] = extents[0];
    c[1] = extents[1];
    c[2] = extents[2];
    c[3] = prop_uint(f, 1) == D2D1_ALPHA_MODE_STRAIGHT;
    if (SUCCEEDED(hr = input_render(r, f, 0, wanted, &input)))
    {
        hr = shade(r, SHADER_LUT_3D, c, sizeof(c), &input, 1, NULL, view, wanted, format_for(&input, 1), out);
        image_release(input);
    }
    IUnknown_Release(table);
    return hr;
}

/* The picture goes through as it is; what was counted is the effect's HistogramOutput. */
static HRESULT histogram_render(struct renderer *r, const struct frame *f, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    unsigned int bins = min(max(prop_uint(f, 0), 2), 1024), channel = min(prop_uint(f, 1), 3), x, y, bin;
    struct render_image *input = NULL, *copy = NULL;
    D3D11_MAPPED_SUBRESOURCE map;
    ID3D11Texture2D *staging;
    D3D11_TEXTURE2D_DESC desc;
    float *counts, v, total;
    D2D1_RECT_L bounds;
    const float *row;
    HRESULT hr;

    if (FAILED(hr = input_bounds(r, f, 0, &bounds))) return hr;
    if (rect_is_infinite(&bounds)) bounds = *wanted;
    if (!(counts = calloc(bins, sizeof(*counts)))) return E_OUTOFMEMORY;
    if (SUCCEEDED(hr = input_render(r, f, 0, &bounds, &input))
            && SUCCEEDED(hr = shade(r, SHADER_COPY, NULL, 0, &input, 1, NULL, NULL, &bounds,
                    DXGI_FORMAT_R32G32B32A32_FLOAT, &copy)))
    {
        ID3D11Texture2D_GetDesc(copy->texture, &desc);
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.MiscFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
        if (SUCCEEDED(hr = ID3D11Device1_CreateTexture2D(r->device, &desc, NULL, &staging)))
        {
            ID3D11DeviceContext1_CopyResource(r->d3d, (ID3D11Resource *)staging, (ID3D11Resource *)copy->texture);
            if (SUCCEEDED(hr = ID3D11DeviceContext1_Map(r->d3d, (ID3D11Resource *)staging, 0, D3D11_MAP_READ, 0, &map)))
            {
                total = (float)desc.Width * desc.Height;
                for (y = 0; y < desc.Height; ++y)
                {
                    row = (const float *)((const BYTE *)map.pData + (size_t)y * map.RowPitch);
                    for (x = 0; x < desc.Width; ++x)
                    {
                        v = row[x * 4 + channel];
                        bin = v > 0.0f ? min((unsigned int)(min(v, 1.0f) * bins), bins - 1) : 0;
                        counts[bin] += 1.0f;
                    }
                }
                ID3D11DeviceContext1_Unmap(r->d3d, (ID3D11Resource *)staging, 0);
                for (x = 0; x < bins; ++x) counts[x] /= total;
                hr = ID2D1Effect_SetValue(&f->effect->ID2D1Effect_iface, 2, D2D1_PROPERTY_TYPE_BLOB,
                        (const BYTE *)counts, bins * sizeof(*counts));
            }
            ID3D11Texture2D_Release(staging);
        }
    }
    image_release(copy);
    image_release(input);
    free(counts);
    if (FAILED(hr)) return hr;
    return pass_render(r, f, wanted, out);
}

static const struct builtin builtins[] =
{
    {&CLSID_D2D1Histogram, first_bounds, histogram_render},
    {&CLSID_D2D1LookupTable3D, first_bounds, lookup_table_render},
    {&CLSID_D2D1YCbCr, first_bounds, ycbcr_render},
    {&CLSID_D2D1Contrast, first_bounds, contrast_render},
    {&CLSID_D2D1RgbToHue, first_bounds, rgb_to_hue_render},
    {&CLSID_D2D1HueToRgb, first_bounds, hue_to_rgb_render},
    {&CLSID_D2D1ChromaKey, first_bounds, chroma_key_render},
    {&CLSID_D2D1Emboss, first_bounds, emboss_render},
    {&CLSID_D2D1Exposure, first_bounds, exposure_render},
    {&CLSID_D2D1Invert, first_bounds, invert_render},
    {&CLSID_D2D1Posterize, first_bounds, posterize_render},
    {&CLSID_D2D1Sepia, first_bounds, sepia_render},
    {&CLSID_D2D1Sharpen, first_bounds, sharpen_render},
    {&CLSID_D2D1Straighten, straighten_bounds, straighten_render},
    {&CLSID_D2D1TemperatureTint, first_bounds, temperature_tint_render},
    {&CLSID_D2D1Vignette, first_bounds, vignette_render},
    {&CLSID_D2D1EdgeDetection, first_bounds, edge_detection_render},
    {&CLSID_D2D1HighlightsShadows, first_bounds, highlights_shadows_render},
    {&CLSID_D2D1Opacity, first_bounds, opacity_render},
    {&CLSID_D2D1AlphaMask, intersection_bounds, alpha_mask_render},
    {&CLSID_D2D1CrossFade, union_bounds, cross_fade_render},
    {&CLSID_D2D1Tint, first_bounds, tint_render},
    {&CLSID_D2D1WhiteLevelAdjustment, first_bounds, white_level_render},
    {&CLSID_D2D1HdrToneMap, first_bounds, hdr_tone_map_render},
    {&CLSID_D2D1BitmapSource, bitmap_source_bounds, bitmap_source_render},
    {&CLSID_D2D12DAffineTransform, affine_bounds, affine_render},
    {&CLSID_D2D13DPerspectiveTransform, perspective_bounds, perspective_render},
    {&CLSID_D2D13DTransform, transform_3d_bounds, transform_3d_render},
    {&CLSID_D2D1ArithmeticComposite, arithmetic_bounds, arithmetic_render},
    {&CLSID_D2D1Blend, union_bounds, blend_render},
    {&CLSID_D2D1Border, border_bounds, border_render},
    {&CLSID_D2D1Brightness, first_bounds, brightness_render},
    {&CLSID_D2D1ColorManagement, first_bounds, color_management_render},
    {&CLSID_D2D1ColorMatrix, color_matrix_bounds, color_matrix_render},
    {&CLSID_D2D1Composite, composite_bounds, composite_render},
    {&CLSID_D2D1ConvolveMatrix, convolve_bounds, convolve_render},
    {&CLSID_D2D1Crop, crop_bounds, crop_render},
    {&CLSID_D2D1DirectionalBlur, directional_blur_bounds, directional_blur_render},
    {&CLSID_D2D1DiscreteTransfer, first_bounds, discrete_transfer_render},
    {&CLSID_D2D1DisplacementMap, displacement_bounds, displacement_render},
    {&CLSID_D2D1DistantDiffuse, first_bounds, distant_diffuse_render},
    {&CLSID_D2D1DistantSpecular, first_bounds, distant_specular_render},
    {&CLSID_D2D1DpiCompensation, first_bounds, pass_render},
    {&CLSID_D2D1Flood, infinite_bounds, flood_render},
    {&CLSID_D2D1GammaTransfer, first_bounds, gamma_transfer_render},
    {&CLSID_D2D1GaussianBlur, gaussian_blur_bounds, gaussian_blur_render},
    {&CLSID_D2D1Grayscale, first_bounds, grayscale_render},
    {&CLSID_D2D1HueRotation, first_bounds, hue_rotation_render},
    {&CLSID_D2D1LinearTransfer, first_bounds, linear_transfer_render},
    {&CLSID_D2D1LuminanceToAlpha, first_bounds, luminance_to_alpha_render},
    {&CLSID_D2D1Morphology, morphology_bounds, morphology_render},
    {&CLSID_D2D1OpacityMetadata, first_bounds, pass_render},
    {&CLSID_D2D1PointDiffuse, first_bounds, point_diffuse_render},
    {&CLSID_D2D1PointSpecular, first_bounds, point_specular_render},
    {&CLSID_D2D1Premultiply, first_bounds, premultiply_render},
    {&CLSID_D2D1Saturation, first_bounds, saturation_render},
    {&CLSID_D2D1Scale, scale_bounds, scale_render},
    {&CLSID_D2D1Shadow, shadow_bounds, shadow_render},
    {&CLSID_D2D1SpotDiffuse, first_bounds, spot_diffuse_render},
    {&CLSID_D2D1SpotSpecular, first_bounds, spot_specular_render},
    {&CLSID_D2D1TableTransfer, first_bounds, table_transfer_render},
    {&CLSID_D2D1Tile, border_bounds, tile_render},
    {&CLSID_D2D1Turbulence, turbulence_bounds, turbulence_render},
    {&CLSID_D2D1UnPremultiply, first_bounds, unpremultiply_render},
};

static const struct builtin *find_builtin(const struct d2d_effect *effect)
{
    unsigned int i;
    CLSID clsid;

    ID2D1Effect_GetValue((ID2D1Effect *)&effect->ID2D1Effect_iface, D2D1_PROPERTY_CLSID, D2D1_PROPERTY_TYPE_CLSID,
            (BYTE *)&clsid, sizeof(clsid));
    for (i = 0; i < ARRAY_SIZE(builtins); ++i)
        if (IsEqualGUID(builtins[i].clsid, &clsid)) return &builtins[i];
    FIXME("The effect %s is not drawn.\n", debugstr_guid(&clsid));
    return NULL;
}

/* Effects of the program: a graph of transforms. */

static HRESULT frame_output(struct frame *f, struct source *source)
{
    const struct d2d_transform_graph *graph = f->effect->graph;

    memset(source, 0, sizeof(*source));
    if (graph->passthrough)
    {
        if (graph->passthrough_input < f->input_count) *source = f->inputs[graph->passthrough_input];
        return S_OK;
    }
    if (!graph->output)
    {
        WARN("The effect %p has no output.\n", f->effect);
        return D2DERR_INVALID_GRAPH_CONFIGURATION;
    }
    source->type = SOURCE_NODE;
    source->node = graph->output;
    source->frame = f;
    return S_OK;
}

static HRESULT nested_frame(struct renderer *r, const struct source *source, struct d2d_effect *effect,
        struct frame **frame)
{
    struct source *inputs;
    unsigned int i;
    HRESULT hr;

    if (!(inputs = calloc(max(effect->input_count, 1), sizeof(*inputs)))) return E_OUTOFMEMORY;
    for (i = 0; i < effect->input_count; ++i) inputs[i] = node_input(source, i);
    hr = get_frame(r, effect, source->node, source->frame, inputs, frame);
    free(inputs);
    return hr;
}

static HRESULT node_input_bounds(struct renderer *r, const struct source *source, D2D1_RECT_L *rects, unsigned int count)
{
    unsigned int i;
    HRESULT hr;

    for (i = 0; i < count; ++i)
    {
        struct source input = node_input(source, i);

        if (FAILED(hr = source_bounds(r, &input, &rects[i]))) return hr;
    }
    return S_OK;
}

static HRESULT node_bounds(struct renderer *r, const struct source *source, D2D1_RECT_L *rect)
{
    struct d2d_transform_node *node = source->node;
    D2D1_RECT_L rects[MAX_INPUTS], opaque[MAX_INPUTS], output_opaque;
    unsigned int i, count = node->input_count;
    ID2D1Transform *transform;
    struct frame *nested;
    HRESULT hr;

    memset(rect, 0, sizeof(*rect));
    if (node->effect)
    {
        struct source output;

        if (FAILED(hr = nested_frame(r, source, node->effect, &nested))) return hr;
        if (node->effect->builtin)
        {
            const struct builtin *builtin = find_builtin(node->effect);

            return builtin ? builtin->bounds(r, nested, rect) : first_bounds(r, nested, rect);
        }
        if (FAILED(hr = frame_output(nested, &output))) return hr;
        return source_bounds(r, &output, rect);
    }

    if (count > MAX_INPUTS)
    {
        FIXME("A transform with %u inputs.\n", count);
        return E_NOTIMPL;
    }
    if (FAILED(hr = node_input_bounds(r, source, rects, count))) return hr;

    switch (d2d_transform_node_type(node->object))
    {
        case D2D_TRANSFORM_OFFSET:
        {
            D2D1_POINT_2L offset = d2d_transform_offset(node->object);

            if (!rect_empty(&rects[0])) *rect = rect_offset(&rects[0], offset.x, offset.y);
            return S_OK;
        }
        case D2D_TRANSFORM_BORDER:
            if (!rect_empty(&rects[0])) *rect = rect_infinite;
            return S_OK;
        case D2D_TRANSFORM_BOUNDS_ADJUSTMENT:
            ID2D1BoundsAdjustmentTransform_GetOutputBounds((ID2D1BoundsAdjustmentTransform *)node->object, rect);
            *rect = rect_and(rect, &rects[0]);
            return S_OK;
        case D2D_TRANSFORM_BLEND:
            for (i = 0; i < count; ++i) *rect = rect_or(rect, &rects[i]);
            return S_OK;
        case D2D_TRANSFORM_CUSTOM:
            break;
    }

    if (FAILED(hr = ID2D1TransformNode_QueryInterface(node->object, &IID_ID2D1Transform, (void **)&transform))) return hr;
    memset(opaque, 0, sizeof(opaque));
    memset(&output_opaque, 0, sizeof(output_opaque));
    hr = ID2D1Transform_MapInputRectsToOutputRect(transform, rects, opaque, count, rect, &output_opaque);
    ID2D1Transform_Release(transform);
    if (FAILED(hr)) WARN("The transform %p has no bounds, hr %#lx.\n", node->object, hr);
    TRACE("node %p: (%ld,%ld)-(%ld,%ld).\n", node->object, rect->left, rect->top, rect->right, rect->bottom);
    return hr;
}

static HRESULT node_compute(struct renderer *r, struct d2d_transform_node *node, struct render_image **inputs,
        const D2D1_RECT_L *rect, DXGI_FORMAT format, struct render_image **out)
{
    static ID3D11ShaderResourceView *const no_views[MAX_RESOURCES];
    struct d2d_render_info *info = node->render_info;
    ID3D11UnorderedAccessView *uav = NULL, *no_uav = NULL;
    ID3D11Buffer *system = NULL, *constants = NULL;
    struct
    {
        INT32 rect[4];
        float inputs[MAX_INPUTS][4];
    } data;
    ID2D1ComputeTransform *transform;
    UINT32 x = 0, y = 0, z = 0;
    ID3D11ComputeShader *cs;
    unsigned int i;
    HRESULT hr;

    if (!d2d_device_get_indexed_object(&r->context->device->shaders, &info->shader, (IUnknown **)&cs))
    {
        WARN("Shader %s is not loaded.\n", debugstr_guid(&info->shader));
        return D2DERR_INSUFFICIENT_DEVICE_CAPABILITIES;
    }
    if (FAILED(hr = ID2D1TransformNode_QueryInterface(node->object, &IID_ID2D1ComputeTransform, (void **)&transform)))
        goto done;
    hr = ID2D1ComputeTransform_CalculateThreadgroups(transform, rect, &x, &y, &z);
    ID2D1ComputeTransform_Release(transform);
    if (FAILED(hr)) goto done;

    /* Compute shaders write to these formats only. */
    if (format == DXGI_FORMAT_B8G8R8A8_UNORM || format == DXGI_FORMAT_B8G8R8A8_UNORM_SRGB)
        format = DXGI_FORMAT_R8G8B8A8_UNORM;
    if (FAILED(hr = image_create(r, rect, format, true, out))) goto done;
    if (FAILED(hr = ID3D11Device1_CreateUnorderedAccessView(r->device, (ID3D11Resource *)(*out)->texture, NULL, &uav)))
        goto done;

    /* The output's rectangle, then for each input the scale and offset from the scene to its texture, by axis. */
    memset(&data, 0, sizeof(data));
    data.rect[0] = rect->left;
    data.rect[1] = rect->top;
    data.rect[2] = rect->right;
    data.rect[3] = rect->bottom;
    for (i = 0; i < node->input_count; ++i)
    {
        float place[4];

        input_place(inputs[i], place);
        data.inputs[i][0] = place[2];
        data.inputs[i][1] = -place[0] * place[2];
        data.inputs[i][2] = place[3];
        data.inputs[i][3] = -place[1] * place[3];
    }
    if (FAILED(hr = create_buffer(r, &data, sizeof(data), &system))) goto done;
    if (info->ps_cb_size && FAILED(hr = create_buffer(r, info->ps_cb, info->ps_cb_size, &constants))) goto done;

    ID3D11DeviceContext1_CSSetShader(r->d3d, cs, NULL, 0);
    ID3D11DeviceContext1_CSSetConstantBuffers(r->d3d, 0, 1, &system);
    ID3D11DeviceContext1_CSSetConstantBuffers(r->d3d, 1, 1, &constants);
    ID3D11DeviceContext1_CSSetUnorderedAccessViews(r->d3d, 0, 1, &uav, NULL);
    for (i = 0; i < MAX_RESOURCES; ++i)
    {
        ID3D11ShaderResourceView *srv = NULL;
        ID3D11SamplerState *sampler = NULL;

        if (i < node->input_count)
        {
            srv = inputs[i] ? inputs[i]->srv : NULL;
            sampler = get_sampler(r, (D3D11_FILTER)info->inputs[i].filter,
                    D3D11_TEXTURE_ADDRESS_BORDER, D3D11_TEXTURE_ADDRESS_BORDER);
        }
        else if (info->textures[i])
        {
            srv = info->textures[i]->srv;
            sampler = info->textures[i]->sampler;
        }
        if (srv) ID3D11DeviceContext1_CSSetShaderResources(r->d3d, i, 1, &srv);
        if (sampler) ID3D11DeviceContext1_CSSetSamplers(r->d3d, i, 1, &sampler);
    }
    ID3D11DeviceContext1_Dispatch(r->d3d, x, y, z);
    ID3D11DeviceContext1_CSSetUnorderedAccessViews(r->d3d, 0, 1, &no_uav, NULL);
    ID3D11DeviceContext1_CSSetShaderResources(r->d3d, 0, MAX_RESOURCES, no_views);
    ID3D11DeviceContext1_CSSetShader(r->d3d, NULL, NULL, 0);

done:
    if (FAILED(hr))
    {
        image_release(*out);
        *out = NULL;
    }
    if (constants) ID3D11Buffer_Release(constants);
    if (system) ID3D11Buffer_Release(system);
    if (uav) ID3D11UnorderedAccessView_Release(uav);
    ID3D11ComputeShader_Release(cs);
    return hr;
}

static HRESULT node_draw(struct renderer *r, struct d2d_transform_node *node, struct render_image **inputs,
        const D2D1_RECT_L *rect, DXGI_FORMAT format, struct render_image **out)
{
    static const float transparent[4];
    struct d2d_render_info *info = node->render_info;
    struct pass pass;
    unsigned int i;
    HRESULT hr;

    memset(&pass, 0, sizeof(pass));
    if (!(info->mask & D2D_RENDER_INFO_PIXEL_SHADER))
    {
        /* Without a shader the first input goes through. */
        if (FAILED(hr = get_pixel_shader(r, SHADER_COPY, &pass.ps))) return hr;
        ID3D11PixelShader_AddRef(pass.ps);
    }
    else if (!d2d_device_get_indexed_object(&r->context->device->shaders, &info->shader, (IUnknown **)&pass.ps))
    {
        WARN("Shader %s is not loaded.\n", debugstr_guid(&info->shader));
        return D2DERR_INSUFFICIENT_DEVICE_CAPABILITIES;
    }
    pass.constants = info->ps_cb;
    pass.constants_size = info->ps_cb_size;
    pass.inputs = inputs;
    pass.input_count = node->input_count;
    for (i = 0; i < node->input_count; ++i)
        pass.samplers[i] = get_sampler(r, (D3D11_FILTER)info->inputs[i].filter,
                D3D11_TEXTURE_ADDRESS_BORDER, D3D11_TEXTURE_ADDRESS_BORDER);
    for (i = 0; i < MAX_RESOURCES; ++i)
    {
        if (!info->textures[i]) continue;
        pass.resources[i] = info->textures[i]->srv;
        pass.resource_samplers[i] = info->textures[i]->sampler;
    }
    if (SUCCEEDED(hr = image_create(r, rect, format, false, out)))
    {
        ID3D11DeviceContext1_ClearRenderTargetView(r->d3d, (*out)->rtv, transparent);
        if (FAILED(hr = run_pass(r, &pass, *out)))
        {
            image_release(*out);
            *out = NULL;
        }
    }
    ID3D11PixelShader_Release(pass.ps);
    return hr;
}

static HRESULT node_render(struct renderer *r, const struct source *source, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    struct d2d_transform_node *node = source->node;
    struct render_image *inputs[MAX_INPUTS] = {NULL};
    D2D1_RECT_L rects[MAX_INPUTS], bounds, area;
    unsigned int i, count = node->input_count;
    enum d2d_transform_type type;
    ID2D1Transform *transform;
    DXGI_FORMAT format;
    HRESULT hr = S_OK;

    if (node->effect)
    {
        struct source output;
        struct frame *nested;

        if (FAILED(hr = nested_frame(r, source, node->effect, &nested))) return hr;
        if (node->effect->builtin)
        {
            const struct builtin *builtin = find_builtin(node->effect);

            return builtin ? builtin->render(r, nested, wanted, out) : pass_render(r, nested, wanted, out);
        }
        if (FAILED(hr = frame_output(nested, &output))) return hr;
        return source_render(r, &output, wanted, out);
    }

    if (count > MAX_INPUTS) return E_NOTIMPL;

    type = d2d_transform_node_type(node->object);
    switch (type)
    {
        case D2D_TRANSFORM_OFFSET:
        {
            D2D1_POINT_2L offset = d2d_transform_offset(node->object);
            struct source input = node_input(source, 0);
            struct render_image *image, *moved;

            area = rect_offset(wanted, -(double)offset.x, -(double)offset.y);
            if (FAILED(hr = source_render(r, &input, &area, &image)) || !image) return hr;
            if (!(moved = calloc(1, sizeof(*moved))))
            {
                image_release(image);
                return E_OUTOFMEMORY;
            }
            moved->refcount = 1;
            moved->srv = image->srv;
            ID3D11ShaderResourceView_AddRef(moved->srv);
            if ((moved->rtv = image->rtv)) ID3D11RenderTargetView_AddRef(moved->rtv);
            if ((moved->texture = image->texture)) ID3D11Texture2D_AddRef(moved->texture);
            moved->rect = rect_offset(&image->rect, offset.x, offset.y);
            moved->format = image->format;
            image_release(image);
            *out = moved;
            return S_OK;
        }
        case D2D_TRANSFORM_BORDER:
        {
            struct frame input = {{0}};
            struct source first = node_input(source, 0);

            input.inputs = &first;
            input.input_count = 1;
            if (FAILED(hr = source_bounds(r, &first, &bounds))) return hr;
            return extend(r, &input, &bounds,
                    address_mode(ID2D1BorderTransform_GetExtendModeX((ID2D1BorderTransform *)node->object)),
                    address_mode(ID2D1BorderTransform_GetExtendModeY((ID2D1BorderTransform *)node->object)), wanted, out);
        }
        case D2D_TRANSFORM_BOUNDS_ADJUSTMENT:
        {
            struct source input = node_input(source, 0);
            struct render_image *image;

            if (FAILED(hr = source_render(r, &input, wanted, &image)) || !image) return hr;
            hr = image_copy(r, image, wanted, out);
            image_release(image);
            return hr;
        }
        case D2D_TRANSFORM_BLEND:
        {
            static const float transparent[4];
            D2D1_BLEND_DESCRIPTION blend;
            struct pass pass;

            ID2D1BlendTransform_GetDescription((ID2D1BlendTransform *)node->object, &blend);
            for (i = 0; i < count && SUCCEEDED(hr); ++i)
            {
                struct source input = node_input(source, i);
                hr = source_render(r, &input, wanted, &inputs[i]);
            }
            memset(&pass, 0, sizeof(pass));
            if (SUCCEEDED(hr) && SUCCEEDED(hr = get_pixel_shader(r, SHADER_COPY, &pass.ps))
                    && SUCCEEDED(hr = image_create(r, wanted, format_for(inputs, count), false, out)))
            {
                ID3D11DeviceContext1_ClearRenderTargetView(r->d3d, (*out)->rtv, transparent);
                pass.input_count = 1;
                for (i = 0; i < count && SUCCEEDED(hr); ++i)
                {
                    pass.inputs = &inputs[i];
                    pass.blend = i ? &blend : NULL;
                    hr = run_pass(r, &pass, *out);
                }
                if (FAILED(hr))
                {
                    image_release(*out);
                    *out = NULL;
                }
            }
            for (i = 0; i < count; ++i) image_release(inputs[i]);
            return hr;
        }
        case D2D_TRANSFORM_CUSTOM:
            break;
    }

    if (!node->render_info) return E_NOTIMPL;

    if (FAILED(hr = ID2D1TransformNode_QueryInterface(node->object, &IID_ID2D1Transform, (void **)&transform))) return hr;
    memset(rects, 0, sizeof(rects));
    hr = ID2D1Transform_MapOutputRectToInputRects(transform, wanted, rects, count);
    ID2D1Transform_Release(transform);
    for (i = 0; i < count && SUCCEEDED(hr); ++i)
    {
        struct source input = node_input(source, i);

        hr = source_render(r, &input, &rects[i], &inputs[i]);
    }
    if (SUCCEEDED(hr))
    {
        format = format_from_precision(node->render_info->precision);
        if (format == DXGI_FORMAT_UNKNOWN)
            format = format_from_precision(source->frame->effect->effect_context->device_context->rendering_controls.bufferPrecision);
        if (format == DXGI_FORMAT_UNKNOWN) format = format_for(inputs, count);
        if (node->render_info->compute) hr = node_compute(r, node, inputs, wanted, format, out);
        else hr = node_draw(r, node, inputs, wanted, format, out);
    }
    for (i = 0; i < count; ++i) image_release(inputs[i]);
    return hr;
}

/* Bitmaps and command lists. */

static D2D1_SIZE_F bitmap_scale(struct renderer *r, const struct d2d_bitmap *bitmap)
{
    D2D1_SIZE_F ret = {r->sx * 96.0f / bitmap->dpi_x, r->sy * 96.0f / bitmap->dpi_y};

    if (r->context->drawing_state.unitMode == D2D1_UNIT_MODE_PIXELS) ret.width = ret.height = 1.0f;
    return ret;
}

static HRESULT bitmap_pixels(struct renderer *r, struct d2d_bitmap *bitmap, const struct homography *inverse,
        bool nearest, const D2D1_RECT_L *wanted, struct render_image **out)
{
    struct render_image *image, *converted;
    HRESULT hr = S_OK;

    if (!bitmap->srv)
    {
        WARN("The bitmap %p cannot be drawn.\n", bitmap);
        return D2DERR_INVALID_CALL;
    }
    if (!(image = calloc(1, sizeof(*image)))) return E_OUTOFMEMORY;
    image->refcount = 1;
    image->srv = bitmap->srv;
    ID3D11ShaderResourceView_AddRef(image->srv);
    image->rect.right = bitmap->pixel_size.width;
    image->rect.bottom = bitmap->pixel_size.height;
    image->format = bitmap->format.format;

    if (inverse)
    {
        hr = transform_image(r, image, inverse, nearest, true, wanted, &converted);
        image_release(image);
        if (FAILED(hr)) return hr;
        image = converted;
    }
    if (bitmap->format.alphaMode == D2D1_ALPHA_MODE_IGNORE || bitmap->format.alphaMode == D2D1_ALPHA_MODE_STRAIGHT)
    {
        hr = shade(r, bitmap->format.alphaMode == D2D1_ALPHA_MODE_IGNORE ? SHADER_OPAQUE : SHADER_PREMULTIPLY,
                NULL, 0, &image, 1, NULL, NULL, wanted, format_for(&image, 1), &converted);
        image_release(image);
        if (FAILED(hr)) return hr;
        image = converted;
    }
    *out = image;
    return S_OK;
}

static HRESULT bitmap_render(struct renderer *r, struct d2d_bitmap *bitmap, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    D2D1_SIZE_F scale = bitmap_scale(r, bitmap);
    const struct homography inverse = {{{1.0 / scale.width, 0, 0}, {0, 1.0 / scale.height, 0}, {0, 0, 1}}};

    return bitmap_pixels(r, bitmap, scale.width != 1.0f || scale.height != 1.0f ? &inverse : NULL, false, wanted, out);
}

/* Where the pixels of an image source go. */
static D2D1_RECT_L image_source_place(struct renderer *r, const struct d2d_bitmap *bitmap,
        const D2D1_TRANSFORMED_IMAGE_SOURCE_PROPERTIES *properties, struct homography *inverse)
{
    /* For each orientation, whether x and y are exchanged, and then which of the picture's axes go backwards. */
    static const struct {bool swap, back_x, back_y;} orientations[] =
    {
        {0, 0, 0}, {0, 1, 0}, {0, 1, 1}, {0, 0, 1}, {1, 0, 0}, {1, 0, 1}, {1, 1, 1}, {1, 1, 0},
    };
    unsigned int i = properties->orientation - D2D1_ORIENTATION_DEFAULT;
    double w = bitmap->pixel_size.width, h = bitmap->pixel_size.height, sx = properties->scaleX, sy = properties->scaleY;
    bool swap = orientations[i].swap;

    if (!(properties->options & D2D1_TRANSFORMED_IMAGE_SOURCE_OPTIONS_DISABLE_DPI_SCALE)
            && r->context->drawing_state.unitMode != D2D1_UNIT_MODE_PIXELS)
    {
        sx *= r->sx;
        sy *= r->sy;
    }
    memset(inverse, 0, sizeof(*inverse));
    inverse->m[swap ? 1 : 0][0] = (orientations[i].back_x ? -1.0 : 1.0) / (swap ? sy : sx);
    inverse->m[swap ? 0 : 1][1] = (orientations[i].back_y ? -1.0 : 1.0) / (swap ? sx : sy);
    inverse->m[2][0] = orientations[i].back_x ? w : 0.0;
    inverse->m[2][1] = orientations[i].back_y ? h : 0.0;
    inverse->m[2][2] = 1.0;
    return rect_from_floats(0, 0, (swap ? h : w) * sx, (swap ? w : h) * sy);
}

static HRESULT image_source_render(struct renderer *r, struct d2d_bitmap *bitmap,
        const D2D1_TRANSFORMED_IMAGE_SOURCE_PROPERTIES *properties, const D2D1_RECT_L *wanted, struct render_image **out)
{
    struct homography inverse;
    bool same;

    image_source_place(r, bitmap, properties, &inverse);
    same = inverse.m[0][0] == 1.0 && inverse.m[1][1] == 1.0;
    return bitmap_pixels(r, bitmap, same ? NULL : &inverse,
            properties->interpolationMode == D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, wanted, out);
}

static HRESULT command_list_render(struct renderer *r, ID2D1CommandList *list, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    static const float transparent[4];
    IDXGISurface *surface;
    HRESULT hr;

    if (FAILED(hr = image_create(r, wanted, DXGI_FORMAT_B8G8R8A8_UNORM, false, out))) return hr;
    ID3D11DeviceContext1_ClearRenderTargetView(r->d3d, (*out)->rtv, transparent);
    if (SUCCEEDED(hr = ID3D11Texture2D_QueryInterface((*out)->texture, &IID_IDXGISurface, (void **)&surface)))
    {
        /* It is drawn by a device context of its own, with its own state. */
        hr = d2d_command_list_draw(list, r->context, surface, r->sx * 96.0f, r->sy * 96.0f, wanted->left, wanted->top);
        IDXGISurface_Release(surface);
    }
    if (FAILED(hr))
    {
        image_release(*out);
        *out = NULL;
    }
    return hr;
}

static HRESULT source_bounds(struct renderer *r, const struct source *source, D2D1_RECT_L *rect)
{
    D2D1_TRANSFORMED_IMAGE_SOURCE_PROPERTIES placed;
    struct cached_bounds *cached;
    struct homography inverse;
    struct d2d_bitmap *bitmap;
    struct d2d_effect *effect;
    struct source output;
    struct frame *frame;
    IUnknown *object;
    HRESULT hr;

    memset(rect, 0, sizeof(*rect));
    if (source->type == SOURCE_NONE) return S_OK;

    LIST_FOR_EACH_ENTRY(cached, &r->bounds, struct cached_bounds, entry)
    {
        if (source_equal(&cached->source, source))
        {
            *rect = cached->rect;
            return cached->hr;
        }
    }
    if (r->depth > MAX_DEPTH) return D2DERR_CYCLIC_GRAPH;
    ++r->depth;

    if (source->type == SOURCE_NODE)
    {
        hr = node_bounds(r, source, rect);
    }
    else if ((effect = unsafe_effect_from_ID2D1Image(source->image)))
    {
        if (SUCCEEDED(hr = get_frame(r, effect, NULL, NULL, NULL, &frame)))
        {
            if (effect->builtin)
            {
                const struct builtin *builtin = find_builtin(effect);

                hr = builtin ? builtin->bounds(r, frame, rect) : first_bounds(r, frame, rect);
            }
            else if (SUCCEEDED(hr = frame_output(frame, &output)))
            {
                hr = source_bounds(r, &output, rect);
            }
        }
    }
    else if (SUCCEEDED(ID2D1Image_QueryInterface(source->image, &IID_ID2D1Bitmap, (void **)&object)))
    {
        D2D1_SIZE_F scale = bitmap_scale(r, bitmap = unsafe_impl_from_ID2D1Bitmap((ID2D1Bitmap *)object));

        *rect = rect_from_floats(0, 0, bitmap->pixel_size.width * scale.width, bitmap->pixel_size.height * scale.height);
        IUnknown_Release(object);
        hr = S_OK;
    }
    else if (SUCCEEDED(ID2D1Image_QueryInterface(source->image, &IID_ID2D1CommandList, (void **)&object)))
    {
        D2D1_RECT_F bounds;

        if (SUCCEEDED(hr = d2d_command_list_get_bounds((ID2D1CommandList *)object, r->context, &bounds)))
            *rect = rect_from_floats(bounds.left * (double)r->sx, bounds.top * (double)r->sy,
                    bounds.right * (double)r->sx, bounds.bottom * (double)r->sy);
        IUnknown_Release(object);
    }
    else if ((bitmap = d2d_image_source_get_bitmap(source->image, &placed)))
    {
        *rect = image_source_place(r, bitmap, &placed, &inverse);
        hr = S_OK;
    }
    else
    {
        FIXME("Unhandled image %p.\n", source->image);
        hr = E_NOTIMPL;
    }
    --r->depth;

    if (rect_empty(rect)) memset(rect, 0, sizeof(*rect));
    if ((cached = calloc(1, sizeof(*cached))))
    {
        cached->source = *source;
        cached->rect = *rect;
        cached->hr = hr;
        list_add_tail(&r->bounds, &cached->entry);
    }
    return hr;
}

/* Gives the pixels of an area; nothing (NULL) where the image has none.
 * The result may cover more than was asked, never what the image does not. */
static HRESULT source_render(struct renderer *r, const struct source *source, const D2D1_RECT_L *wanted,
        struct render_image **out)
{
    D2D1_TRANSFORMED_IMAGE_SOURCE_PROPERTIES placed;
    struct cached_image *cached;
    struct d2d_bitmap *bitmap;
    struct d2d_effect *effect;
    D2D1_RECT_L bounds, area;
    struct source output;
    struct frame *frame;
    IUnknown *object;
    HRESULT hr;

    *out = NULL;
    if (source->type == SOURCE_NONE) return S_OK;
    if (FAILED(hr = source_bounds(r, source, &bounds))) return hr;
    area = rect_and(wanted, &bounds);
    if (rect_empty(&area)) return S_OK;

    LIST_FOR_EACH_ENTRY(cached, &r->images, struct cached_image, entry)
    {
        if (source_equal(&cached->source, source) && rect_contains(&cached->wanted, &area))
        {
            *out = image_addref(cached->image);
            return S_OK;
        }
    }
    if (r->depth > MAX_DEPTH) return D2DERR_CYCLIC_GRAPH;
    ++r->depth;

    if (source->type == SOURCE_NODE)
    {
        hr = node_render(r, source, &area, out);
    }
    else if ((effect = unsafe_effect_from_ID2D1Image(source->image)))
    {
        if (SUCCEEDED(hr = get_frame(r, effect, NULL, NULL, NULL, &frame)))
        {
            if (effect->builtin)
            {
                const struct builtin *builtin = find_builtin(effect);

                hr = builtin ? builtin->render(r, frame, &area, out) : pass_render(r, frame, &area, out);
            }
            else if (SUCCEEDED(hr = frame_output(frame, &output)))
            {
                hr = source_render(r, &output, &area, out);
            }
        }
    }
    else if (SUCCEEDED(ID2D1Image_QueryInterface(source->image, &IID_ID2D1Bitmap, (void **)&object)))
    {
        hr = bitmap_render(r, unsafe_impl_from_ID2D1Bitmap((ID2D1Bitmap *)object), &area, out);
        IUnknown_Release(object);
    }
    else if (SUCCEEDED(ID2D1Image_QueryInterface(source->image, &IID_ID2D1CommandList, (void **)&object)))
    {
        hr = command_list_render(r, (ID2D1CommandList *)object, &area, out);
        IUnknown_Release(object);
    }
    else if ((bitmap = d2d_image_source_get_bitmap(source->image, &placed)))
    {
        hr = image_source_render(r, bitmap, &placed, &area, out);
    }
    else
    {
        hr = E_NOTIMPL;
    }
    --r->depth;

    if (SUCCEEDED(hr) && *out && (cached = calloc(1, sizeof(*cached))))
    {
        cached->source = *source;
        cached->wanted = area;
        cached->image = image_addref(*out);
        list_add_tail(&r->images, &cached->entry);
    }
    return hr;
}

static HRESULT get_resources(struct d2d_device_context *context, struct d2d_effect_resources **out)
{
    struct d2d_device *device = context->device;
    struct d2d_effect_resources *res;
    D3D11_RASTERIZER_DESC desc;
    HRESULT hr;

    if (!device->effect_resources)
    {
        if (!(res = calloc(1, sizeof(*res)))) return E_OUTOFMEMORY;
        memset(&desc, 0, sizeof(desc));
        desc.FillMode = D3D11_FILL_SOLID;
        desc.CullMode = D3D11_CULL_NONE;
        if (FAILED(hr = ID3D11Device1_CreateRasterizerState(context->d3d_device, &desc, &res->rs)))
        {
            free(res);
            return hr;
        }
        device->effect_resources = res;
    }
    *out = device->effect_resources;
    return S_OK;
}

static HRESULT renderer_init(struct renderer *r, struct d2d_device_context *context)
{
    HRESULT hr;

    memset(r, 0, sizeof(*r));
    r->context = context;
    r->device = context->d3d_device;
    r->sx = context->desc.dpiX / 96.0f;
    r->sy = context->desc.dpiY / 96.0f;
    if (context->drawing_state.unitMode == D2D1_UNIT_MODE_PIXELS) r->sx = r->sy = 1.0f;
    list_init(&r->frames);
    list_init(&r->bounds);
    list_init(&r->images);

    if (FAILED(hr = get_resources(context, &r->res))) return hr;
    ID3D11Device1_GetImmediateContext1(r->device, &r->d3d);
    return S_OK;
}

static void renderer_cleanup(struct renderer *r)
{
    struct cached_bounds *bounds, *next_bounds;
    struct cached_image *image, *next_image;
    struct frame *frame, *next_frame;

    LIST_FOR_EACH_ENTRY_SAFE(bounds, next_bounds, &r->bounds, struct cached_bounds, entry) free(bounds);
    LIST_FOR_EACH_ENTRY_SAFE(image, next_image, &r->images, struct cached_image, entry)
    {
        image_release(image->image);
        free(image);
    }
    LIST_FOR_EACH_ENTRY_SAFE(frame, next_frame, &r->frames, struct frame, entry)
    {
        free(frame->inputs);
        free(frame);
    }
    if (r->d3d) ID3D11DeviceContext1_Release(r->d3d);
}

/* The bounds of an image, in the context's units. */
HRESULT d2d_image_get_bounds(struct d2d_device_context *context, ID2D1Image *image, D2D1_RECT_F *bounds)
{
    struct source source = {SOURCE_IMAGE, image};
    struct renderer r;
    D2D1_RECT_L rect;
    HRESULT hr;

    memset(bounds, 0, sizeof(*bounds));
    if (FAILED(hr = renderer_init(&r, context))) return hr;
    if (SUCCEEDED(hr = source_bounds(&r, &source, &rect)))
    {
        bounds->left = rect.left <= -(1 << 28) ? -FLT_MAX : rect.left / r.sx;
        bounds->top = rect.top <= -(1 << 28) ? -FLT_MAX : rect.top / r.sy;
        bounds->right = rect.right >= (1 << 28) ? FLT_MAX : rect.right / r.sx;
        bounds->bottom = rect.bottom >= (1 << 28) ? FLT_MAX : rect.bottom / r.sy;
    }
    renderer_cleanup(&r);
    return hr;
}

static HRESULT image_to_bitmap(struct renderer *r, struct render_image *image, float dpi_x, float dpi_y,
        struct d2d_bitmap **bitmap)
{
    D2D1_BITMAP_PROPERTIES1 desc;
    IDXGISurface *surface;
    HRESULT hr;

    if (FAILED(hr = ID3D11Texture2D_QueryInterface(image->texture, &IID_IDXGISurface, (void **)&surface))) return hr;
    memset(&desc, 0, sizeof(desc));
    desc.pixelFormat.format = image->format;
    desc.pixelFormat.alphaMode = D2D1_ALPHA_MODE_PREMULTIPLIED;
    desc.dpiX = dpi_x;
    desc.dpiY = dpi_y;
    desc.bitmapOptions = D2D1_BITMAP_OPTIONS_TARGET;
    hr = d2d_bitmap_create_shared(r->context, &IID_IDXGISurface, surface, &desc, bitmap);
    IDXGISurface_Release(surface);
    return hr;
}

static void renderer_begin(struct renderer *r, ID3DDeviceContextState **prev_state)
{
    if (r->context->cs) EnterCriticalSection(r->context->cs);
    ID3D11DeviceContext1_SwapDeviceContextState(r->d3d, r->context->d3d_state, prev_state);
}

static void renderer_end(struct renderer *r, ID3DDeviceContextState *prev_state)
{
    ID3D11DeviceContext1_SwapDeviceContextState(r->d3d, prev_state, NULL);
    ID3DDeviceContextState_Release(prev_state);
    if (r->context->cs) LeaveCriticalSection(r->context->cs);
}

/* Draws the part of an image inside "wanted" (in the context's units) to
 * a bitmap, whose place in the same units goes to "origin". With "cover"
 * the bitmap is exactly that area, transparent where there is no image;
 * otherwise no bitmap comes back when there is nothing to see. */
HRESULT d2d_image_render(struct d2d_device_context *context, ID2D1Image *image, const D2D1_RECT_F *wanted,
        const D2D1_RECT_F *cover, struct d2d_bitmap **bitmap, D2D1_POINT_2F *origin)
{
    struct render_image *result = NULL, *copy = NULL;
    struct source source = {SOURCE_IMAGE, image};
    static const float transparent[4];
    ID3DDeviceContextState *prev_state;
    D2D1_RECT_L rect, area;
    struct renderer r;
    HRESULT hr;

    *bitmap = NULL;
    if (FAILED(hr = renderer_init(&r, context))) return hr;
    rect = rect_from_floats(wanted->left * (double)r.sx, wanted->top * (double)r.sy,
            wanted->right * (double)r.sx, wanted->bottom * (double)r.sy);

    renderer_begin(&r, &prev_state);

    if (rect_empty(&rect)) hr = S_OK;
    else hr = source_render(&r, &source, &rect, &result);

    if (SUCCEEDED(hr) && result && (cover || !result->texture))
    {
        /* Only what was asked, or a program's bitmap as it is. */
        rect = rect_and(&rect, &result->rect);
        if (!rect_empty(&rect)) hr = image_copy(&r, result, &rect, &copy);
        image_release(result);
        result = copy;
        copy = NULL;
    }
    if (SUCCEEDED(hr) && cover)
    {
        area = rect_from_floats(cover->left * (double)r.sx, cover->top * (double)r.sy,
                cover->right * (double)r.sx, cover->bottom * (double)r.sy);
        if (!result)
        {
            if (SUCCEEDED(hr = image_create(&r, &area, DXGI_FORMAT_B8G8R8A8_UNORM, false, &result)))
                ID3D11DeviceContext1_ClearRenderTargetView(r.d3d, result->rtv, transparent);
        }
        else if (!rect_equal(&area, &result->rect))
        {
            hr = image_copy(&r, result, &area, &copy);
            image_release(result);
            result = SUCCEEDED(hr) ? copy : NULL;
        }
    }
    if (SUCCEEDED(hr) && result && SUCCEEDED(hr = image_to_bitmap(&r, result, r.sx * 96.0f, r.sy * 96.0f, bitmap)))
    {
        origin->x = result->rect.left / r.sx;
        origin->y = result->rect.top / r.sy;
    }
    image_release(result);

    renderer_end(&r, prev_state);
    renderer_cleanup(&r);
    if (FAILED(hr)) WARN("Failed to draw the image %p, hr %#lx.\n", image, hr);
    return hr;
}

/* Blends the part of an image inside "wanted" with what is in "area", in
 * pixels of the context's target. The transform goes from the image, in
 * the context's units, to these pixels. The result is a bitmap of the area
 * to be put there, or none if there is nothing to blend. */
HRESULT d2d_image_blend(struct d2d_device_context *context, ID2D1Image *image, D2D1_BLEND_MODE mode,
        const D2D1_RECT_F *wanted, const D2D1_MATRIX_3X2_F *transform, const D2D1_RECT_L *area,
        bool nearest, struct d2d_bitmap **bitmap)
{
    struct render_image *result = NULL, *inputs[2] = {NULL, NULL}, *other;
    struct d2d_bitmap *target = context->target.bitmap;
    struct source source = {SOURCE_IMAGE, image};
    ID3DDeviceContextState *prev_state;
    struct homography m, inverse;
    struct renderer r;
    D2D1_RECT_L rect;
    D3D11_BOX box;
    HRESULT hr;

    *bitmap = NULL;
    if (mode > D2D1_BLEND_MODE_DIVISION) return E_INVALIDARG;
    if (FAILED(hr = renderer_init(&r, context))) return hr;
    m = (struct homography){{{transform->_11 / r.sx, transform->_12 / r.sx, 0.0},
            {transform->_21 / r.sy, transform->_22 / r.sy, 0.0}, {transform->_31, transform->_32, 1.0}}};
    rect = rect_from_floats(wanted->left * (double)r.sx, wanted->top * (double)r.sy,
            wanted->right * (double)r.sx, wanted->bottom * (double)r.sy);
    if (rect_empty(&rect) || rect_empty(area) || !homography_invert(&m, &inverse))
    {
        renderer_cleanup(&r);
        return S_OK;
    }

    renderer_begin(&r, &prev_state);
    if (SUCCEEDED(hr = source_render(&r, &source, &rect, &result)) && result)
    {
        rect = rect_and(&rect, &result->rect);
        if (SUCCEEDED(hr = image_copy(&r, result, &rect, &other)))
        {
            hr = transform_image(&r, other, &inverse, nearest, false, area, &inputs[1]);
            image_release(other);
        }
        if (SUCCEEDED(hr) && SUCCEEDED(hr = image_create(&r, area, target->format.format, false, &inputs[0])))
        {
            box.left = area->left;
            box.top = area->top;
            box.front = 0;
            box.right = area->right;
            box.bottom = area->bottom;
            box.back = 1;
            ID3D11DeviceContext1_CopySubresourceRegion(r.d3d, (ID3D11Resource *)inputs[0]->texture, 0, 0, 0, 0,
                    target->resource, 0, &box);
            if (target->format.alphaMode == D2D1_ALPHA_MODE_IGNORE
                    && SUCCEEDED(hr = shade(&r, SHADER_OPAQUE, NULL, 0, inputs, 1, NULL, NULL, area,
                    inputs[0]->format, &other)))
            {
                image_release(inputs[0]);
                inputs[0] = other;
            }
        }
        image_release(result);
        result = NULL;
        if (SUCCEEDED(hr) && SUCCEEDED(hr = shade(&r, SHADER_BLEND + mode, NULL, 0, inputs, 2, NULL, NULL, area,
                format_for(inputs, 2), &result)))
            hr = image_to_bitmap(&r, result, 96.0f, 96.0f, bitmap);
        image_release(inputs[0]);
        image_release(inputs[1]);
    }
    image_release(result);
    renderer_end(&r, prev_state);
    renderer_cleanup(&r);
    if (FAILED(hr)) WARN("Failed to blend the image %p, hr %#lx.\n", image, hr);
    return hr;
}

static ID3D11BlendState *get_context_blend(struct d2d_device_context *context, D2D1_BLEND_OPERATION operation,
        D2D1_BLEND source, D2D1_BLEND destination, D2D1_BLEND source_alpha, D2D1_BLEND destination_alpha)
{
    D2D1_BLEND_DESCRIPTION desc = {source, destination, operation, source_alpha, destination_alpha, operation};
    struct d2d_effect_resources *res;

    if (FAILED(get_resources(context, &res))) return NULL;
    return get_blend(res, context->d3d_device, &desc);
}

/* The states belong to the device: they are not to be released. */
ID3D11BlendState *d2d_get_composite_blend_state(struct d2d_device_context *context, D2D1_COMPOSITE_MODE mode)
{
    static const struct
    {
        D2D1_BLEND source, destination;
    }
    modes[] =
    {
        [D2D1_COMPOSITE_MODE_SOURCE_OVER]         = {D2D1_BLEND_ONE, D2D1_BLEND_INV_SRC_ALPHA},
        [D2D1_COMPOSITE_MODE_DESTINATION_OVER]    = {D2D1_BLEND_INV_DEST_ALPHA, D2D1_BLEND_ONE},
        [D2D1_COMPOSITE_MODE_SOURCE_IN]           = {D2D1_BLEND_DEST_ALPHA, D2D1_BLEND_ZERO},
        [D2D1_COMPOSITE_MODE_DESTINATION_IN]      = {D2D1_BLEND_ZERO, D2D1_BLEND_SRC_ALPHA},
        [D2D1_COMPOSITE_MODE_SOURCE_OUT]          = {D2D1_BLEND_INV_DEST_ALPHA, D2D1_BLEND_ZERO},
        [D2D1_COMPOSITE_MODE_DESTINATION_OUT]     = {D2D1_BLEND_ZERO, D2D1_BLEND_INV_SRC_ALPHA},
        [D2D1_COMPOSITE_MODE_SOURCE_ATOP]         = {D2D1_BLEND_DEST_ALPHA, D2D1_BLEND_INV_SRC_ALPHA},
        [D2D1_COMPOSITE_MODE_DESTINATION_ATOP]    = {D2D1_BLEND_INV_DEST_ALPHA, D2D1_BLEND_SRC_ALPHA},
        [D2D1_COMPOSITE_MODE_XOR]                 = {D2D1_BLEND_INV_DEST_ALPHA, D2D1_BLEND_INV_SRC_ALPHA},
        [D2D1_COMPOSITE_MODE_PLUS]                = {D2D1_BLEND_ONE, D2D1_BLEND_ONE},
        [D2D1_COMPOSITE_MODE_SOURCE_COPY]         = {D2D1_BLEND_ONE, D2D1_BLEND_ZERO},
        [D2D1_COMPOSITE_MODE_BOUNDED_SOURCE_COPY] = {D2D1_BLEND_ONE, D2D1_BLEND_ZERO},
    };

    if (mode == D2D1_COMPOSITE_MODE_MASK_INVERT)
        return get_context_blend(context, D2D1_BLEND_OPERATION_ADD, D2D1_BLEND_INV_DEST_COLOR,
                D2D1_BLEND_INV_SRC_ALPHA, D2D1_BLEND_ZERO, D2D1_BLEND_ONE);
    if (mode >= ARRAY_SIZE(modes)) mode = D2D1_COMPOSITE_MODE_SOURCE_OVER;
    return get_context_blend(context, D2D1_BLEND_OPERATION_ADD, modes[mode].source, modes[mode].destination,
            modes[mode].source, modes[mode].destination);
}

ID3D11BlendState *d2d_get_primitive_blend_state(struct d2d_device_context *context, D2D1_PRIMITIVE_BLEND mode)
{
    switch (mode)
    {
        case D2D1_PRIMITIVE_BLEND_COPY:
            return d2d_get_composite_blend_state(context, D2D1_COMPOSITE_MODE_SOURCE_COPY);
        case D2D1_PRIMITIVE_BLEND_ADD:
            return d2d_get_composite_blend_state(context, D2D1_COMPOSITE_MODE_PLUS);
        case D2D1_PRIMITIVE_BLEND_MIN:
            return get_context_blend(context, D2D1_BLEND_OPERATION_MIN, D2D1_BLEND_ONE, D2D1_BLEND_ONE,
                    D2D1_BLEND_ONE, D2D1_BLEND_ONE);
        case D2D1_PRIMITIVE_BLEND_MAX:
            return get_context_blend(context, D2D1_BLEND_OPERATION_MAX, D2D1_BLEND_ONE, D2D1_BLEND_ONE,
                    D2D1_BLEND_ONE, D2D1_BLEND_ONE);
        default:
            return d2d_get_composite_blend_state(context, D2D1_COMPOSITE_MODE_SOURCE_OVER);
    }
}
