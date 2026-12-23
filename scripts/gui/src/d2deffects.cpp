/* Checks what Direct2D draws, by its pixels: the built-in effects, a
 * program's own effects (what Paint.NET is made of), command lists as
 * images, layers, composite and blend modes. Prints "ok" or "BAD" for each
 * and the number of the bad ones. */
#define INITGUID
#include <windows.h>
#include <initguid.h>
#include <d3d11.h>
#include <d3d11_4.h>
#include <d3d11shader.h>
#include <dxgi.h>
#include <dxgi1_5.h>
#include <d2d1.h>
#include <wincodec.h>
#include <d2d1_1.h>
#include <d2d1effects.h>
#include <d2d1effectauthor.h>
#include <float.h>
#include <stdio.h>
#include <string.h>
#include <math.h>

#define N 64

static ID3D11Device *d3d;
static ID3D11DeviceContext *imm;
static ID2D1Factory1 *factory;
static ID2D1Device *device;
static ID2D1DeviceContext *dc;
static ID3D11Texture2D *tex, *staging;
static ID2D1Bitmap1 *target;
static DWORD px[N * N];
static int bad, done;

static const D2D1_MATRIX_3X2_F unit = {{{1, 0, 0, 1, 0, 0}}};

static D2D1_COLOR_F col(float r, float g, float b, float a) { D2D1_COLOR_F c = {r, g, b, a}; return c; }
static D2D1_RECT_F rc(float l, float t, float r, float b) { D2D1_RECT_F v = {l, t, r, b}; return v; }

static void begin(float r, float g, float b, float a)
{
    D2D1_COLOR_F c = col(r, g, b, a);
    dc->SetTarget((ID2D1Image *)target);
    dc->BeginDraw();
    dc->SetTransform(unit);
    dc->Clear(c);
}

static HRESULT end(void)
{
    D3D11_MAPPED_SUBRESOURCE map;
    HRESULT hr = dc->EndDraw(NULL, NULL);
    int y;

    imm->CopyResource((ID3D11Resource *)staging, (ID3D11Resource *)tex);
    if (SUCCEEDED(imm->Map((ID3D11Resource *)staging, 0, D3D11_MAP_READ, 0, &map)))
    {
        for (y = 0; y < N; ++y) memcpy(px + y * N, (char *)map.pData + y * map.RowPitch, N * 4);
        imm->Unmap((ID3D11Resource *)staging, 0);
    }
    if (FAILED(hr)) { printf("BAD EndDraw %#lx\n", hr); ++bad; }
    return hr;
}

/* One pixel, as ARGB premultiplied. */
static void check(const char *name, int x, int y, DWORD want, int tolerance)
{
    DWORD got = px[y * N + x];
    int i, d, worst = 0;

    for (i = 0; i < 32; i += 8)
    {
        d = abs((int)((got >> i) & 255) - (int)((want >> i) & 255));
        if (d > worst) worst = d;
    }
    ++done;
    if (worst > tolerance) ++bad;
    printf("%s %s (%d,%d) %08lx, wanted %08lx\n", worst > tolerance ? "BAD" : "ok", name, x, y, got, want);
}

static void check_true(const char *name, int ok)
{
    ++done;
    if (!ok) ++bad;
    printf("%s %s\n", ok ? "ok" : "BAD", name);
}

static ID2D1Effect *effect(REFGUID id)
{
    ID2D1Effect *e = NULL;
    HRESULT hr = dc->CreateEffect(id, &e);

    if (FAILED(hr)) { printf("BAD CreateEffect {%08lx} %#lx\n", id.Data1, hr); ++bad; }
    /* The checks after it are bad, but the other effects still get theirs. */
    if (FAILED(hr)) dc->CreateEffect(CLSID_D2D1Flood, &e);
    return e;
}

static void set(ID2D1Effect *e, UINT32 i, const void *v, UINT32 size)
{
    HRESULT hr = e->SetValue(i, D2D1_PROPERTY_TYPE_UNKNOWN, (const BYTE *)v, size);
    if (FAILED(hr)) { printf("BAD SetValue %u %#lx\n", i, hr); ++bad; }
}
static void setf(ID2D1Effect *e, UINT32 i, float v) { set(e, i, &v, 4); }
static void setu(ID2D1Effect *e, UINT32 i, UINT32 v) { set(e, i, &v, 4); }

static void input(ID2D1Effect *e, UINT32 i, void *image) { e->SetInput(i, image, TRUE); }
static void input_effect(ID2D1Effect *e, UINT32 i, ID2D1Effect *from)
{
    ID2D1Image *image;
    from->GetOutput(&image);
    input(e, i, image);
    ((IUnknown *)image)->Release();
}

static void draw_mode(void *image, float x, float y, D2D1_COMPOSITE_MODE mode)
{
    D2D1_POINT_2F p = {x, y};
    dc->DrawImage((ID2D1Image *)image, &p, NULL, D2D1_INTERPOLATION_MODE_LINEAR, mode);
}

static void draw(ID2D1Effect *e, float x, float y)
{
    ID2D1Image *image;
    e->GetOutput(&image);
    draw_mode(image, x, y, D2D1_COMPOSITE_MODE_SOURCE_OVER);
    ((IUnknown *)image)->Release();
}

static ID2D1Effect *flood(float r, float g, float b, float a)
{
    ID2D1Effect *e = effect(CLSID_D2D1Flood);
    float v[4] = {r, g, b, a};
    set(e, D2D1_FLOOD_PROP_COLOR, v, sizeof(v));
    return e;
}

/* A bitmap whose left half is one colour and the right one another. */
static ID2D1Bitmap1 *halves(DWORD left, DWORD right, int size)
{
    D2D1_BITMAP_PROPERTIES1 desc = {{DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_PREMULTIPLIED}, 96, 96};
    D2D1_SIZE_U s = {size, size};
    ID2D1Bitmap1 *bitmap = NULL;
    DWORD data[N * N];
    int i;

    for (i = 0; i < size * size; ++i) data[i] = i % size < size / 2 ? left : right;
    if (FAILED(dc->CreateBitmap(s, data, size * 4, &desc, &bitmap))) { printf("BAD CreateBitmap\n"); ++bad; }
    return bitmap;
}

static ID2D1Brush *solid(float r, float g, float b, float a)
{
    D2D1_COLOR_F c = col(r, g, b, a);
    ID2D1SolidColorBrush *brush = NULL;
    dc->CreateSolidColorBrush(c, &brush);
    return (ID2D1Brush *)brush;
}

static void fill(ID2D1Brush *brush, float l, float t, float r, float b)
{
    D2D1_RECT_F v = rc(l, t, r, b);
    dc->FillRectangle(v, brush);
}

static void builtins(void)
{
    ID2D1Bitmap1 *red = halves(0xffff0000, 0xffff0000, 24), *rg = halves(0xffff0000, 0xff00ff00, 16);
    ID2D1Effect *e, *f, *g;
    float v[20];
    int i, n;

    f = flood(0, 1, 0, 1);
    begin(0, 0, 0, 0); draw(f, 0, 0); end();
    check("flood", 5, 5, 0xff00ff00, 1); check("flood", 63, 63, 0xff00ff00, 1);

    e = effect(CLSID_D2D1Crop);
    v[0] = 10; v[1] = 10; v[2] = 20; v[3] = 20;
    set(e, D2D1_CROP_PROP_RECT, v, 16); input_effect(e, 0, f);
    begin(0, 0, 1, 1); draw(e, 4, 0); end();
    check("crop", 19, 15, 0xff00ff00, 1); check("crop", 12, 15, 0xff0000ff, 1); check("crop", 24, 15, 0xff0000ff, 1);

    g = effect(CLSID_D2D1Tile);
    v[0] = 10; v[1] = 10; v[2] = 30; v[3] = 20;
    set(g, 0, v, 16); input_effect(g, 0, e);
    begin(0, 0, 0, 1); draw(g, 0, 0); end();
    check("tile", 35, 45, 0xff00ff00, 1); check("tile", 45, 45, 0xff000000, 1);

    e = effect(CLSID_D2D1Border);
    setu(e, 0, 0); setu(e, 1, 2); input(e, 0, rg);
    begin(0, 0, 0, 0); draw(e, 20, 20); end();
    check("border", 2, 2, 0xffff0000, 1); check("border", 60, 60, 0xff00ff00, 1);

    e = effect(CLSID_D2D1GaussianBlur);
    setf(e, D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION, 3); input(e, 0, red);
    begin(0, 0, 0, 1); draw(e, 20, 20); end();
    check("blur centre", 32, 32, 0xffff0000, 3); check("blur edge", 19, 32, 0xff700000, 16);
    check("blur edge", 20, 32, 0xff900000, 16); check("blur outside", 5, 32, 0xff000000, 2);

    e = effect(CLSID_D2D1Shadow);
    setf(e, D2D1_SHADOW_PROP_BLUR_STANDARD_DEVIATION, 2); input(e, 0, red);
    begin(1, 1, 1, 1); draw(e, 20, 20); end();
    check("shadow", 32, 32, 0xff000000, 3); check("shadow", 2, 2, 0xffffffff, 2);

    e = effect(CLSID_D2D1ColorMatrix);
    memset(v, 0, sizeof(v)); v[2] = 1; v[5] = 1; v[8] = 1; v[15] = 1;
    set(e, D2D1_COLORMATRIX_PROP_COLOR_MATRIX, v, sizeof(v)); input(e, 0, red);
    begin(0, 0, 0, 0); draw(e, 0, 0); end();
    check("colour matrix", 5, 5, 0xff0000ff, 1); check("colour matrix", 30, 5, 0, 1);

    e = effect(CLSID_D2D12DAffineTransform);
    v[0] = 2; v[1] = 0; v[2] = 0; v[3] = 2; v[4] = 8; v[5] = 4;
    set(e, D2D1_2DAFFINETRANSFORM_PROP_TRANSFORM_MATRIX, v, 24); input(e, 0, rg);
    begin(0, 0, 0, 1); draw(e, 0, 0); end();
    check("affine", 12, 10, 0xffff0000, 1); check("affine", 34, 30, 0xff00ff00, 1);
    check("affine", 4, 10, 0xff000000, 1); check("affine", 45, 10, 0xff000000, 1);

    e = effect(CLSID_D2D1Scale);
    v[0] = 3; v[1] = 1; set(e, 0, v, 8); input(e, 0, rg);
    begin(0, 0, 0, 1); draw(e, 0, 0); end();
    check("scale", 20, 10, 0xffff0000, 1); check("scale", 30, 10, 0xff00ff00, 1); check("scale", 30, 20, 0xff000000, 1);

    e = effect(CLSID_D2D1Blend);
    setu(e, D2D1_BLEND_PROP_MODE, D2D1_BLEND_MODE_MULTIPLY); input(e, 0, red); input_effect(e, 1, flood(.5f, .5f, .5f, 1));
    begin(0, 0, 0, 0); draw(e, 0, 0); end();
    check("blend multiply", 5, 5, 0xff800000, 2); check("blend multiply", 40, 5, 0xff808080, 2);
    setu(e, D2D1_BLEND_PROP_MODE, D2D1_BLEND_MODE_SCREEN);
    begin(0, 0, 0, 0); draw(e, 0, 0); end();
    check("blend screen", 5, 5, 0xffff8080, 2);
    setu(e, D2D1_BLEND_PROP_MODE, D2D1_BLEND_MODE_DIFFERENCE);
    begin(0, 0, 0, 0); draw(e, 0, 0); end();
    check("blend difference", 5, 5, 0xff808080, 2);

    e = effect(CLSID_D2D1Composite);
    input(e, 0, rg); input_effect(e, 1, flood(0, 0, .5f, .5f));
    begin(0, 0, 0, 0); draw(e, 0, 0); end();
    check("composite over", 2, 2, 0xff800040, 66);
    setu(e, D2D1_COMPOSITE_PROP_MODE, D2D1_COMPOSITE_MODE_DESTINATION_IN);
    begin(0, 0, 0, 0); draw(e, 0, 0); end();
    check("composite destination in", 2, 2, 0x80800000, 2); check("composite destination in", 20, 2, 0, 1);

    e = effect(CLSID_D2D1ArithmeticComposite);
    v[0] = 0; v[1] = .5f; v[2] = .5f; v[3] = 0;
    set(e, D2D1_ARITHMETICCOMPOSITE_PROP_COEFFICIENTS, v, 16); input(e, 0, red); input_effect(e, 1, f);
    begin(0, 0, 0, 0); draw(e, 0, 0); end();
    check("arithmetic", 5, 5, 0xff808000, 2);

    e = effect(CLSID_D2D1Saturation);
    setf(e, 0, 0); input(e, 0, rg);
    begin(0, 0, 0, 0); draw(e, 0, 0); end();
    check_true("saturation", (px[0] & 255) == ((px[0] >> 8) & 255) && (px[0] & 255) > 30 && (px[0] & 255) < 90);

    e = effect(CLSID_D2D1HueRotation);
    setf(e, 0, 0); input(e, 0, rg);
    begin(0, 0, 0, 0); draw(e, 0, 0); end();
    check("hue 0", 2, 2, 0xffff0000, 3);

    e = effect(CLSID_D2D1TableTransfer);
    v[0] = 1; v[1] = 0;
    set(e, D2D1_TABLETRANSFER_PROP_RED_TABLE, v, 8); set(e, D2D1_TABLETRANSFER_PROP_BLUE_TABLE, v, 8); input(e, 0, rg);
    begin(0, 0, 0, 0); draw(e, 0, 0); end();
    check("table transfer", 2, 2, 0xff0000ff, 3); check("table transfer", 12, 2, 0xffffffff, 3);

    e = effect(CLSID_D2D1LinearTransfer);
    setf(e, D2D1_LINEARTRANSFER_PROP_RED_SLOPE, .5f); setf(e, D2D1_LINEARTRANSFER_PROP_BLUE_Y_INTERCEPT, .25f); input(e, 0, rg);
    begin(0, 0, 0, 0); draw(e, 0, 0); end();
    check("linear transfer", 2, 2, 0xff800040, 3);

    e = effect(CLSID_D2D1Morphology);
    setu(e, 0, 1); setu(e, 1, 5); setu(e, 2, 1); input(e, 0, red);
    begin(0, 0, 0, 1); draw(e, 20, 20); end();
    check("dilate", 18, 30, 0xffff0000, 1); check("dilate", 16, 30, 0xff000000, 1); check("dilate", 30, 18, 0xff000000, 1);

    e = effect(CLSID_D2D1Turbulence);
    v[0] = v[1] = 64; set(e, 1, v, 8); v[0] = v[1] = .1f; set(e, 2, v, 8);
    begin(0, 0, 0, 0); draw(e, 0, 0); end();
    for (i = n = 0; i < N * N; ++i) n += px[i] != px[0];
    check_true("turbulence", n > N * N / 2);

    e = effect(CLSID_D2D1ConvolveMatrix);
    for (i = 0; i < 9; ++i) v[i] = 1;
    set(e, D2D1_CONVOLVEMATRIX_PROP_KERNEL_MATRIX, v, 36); setf(e, D2D1_CONVOLVEMATRIX_PROP_DIVISOR, 9); input(e, 0, rg);
    begin(0, 0, 0, 1); draw(e, 20, 20); end();
    check("convolve", 24, 28, 0xffff0000, 2); check("convolve", 27, 28, 0xffaa5500, 3);

    e = effect(CLSID_D2D1ColorManagement); input(e, 0, rg);
    begin(0, 0, 0, 0); draw(e, 0, 0); end();
    check("colour management", 2, 2, 0xffff0000, 2);
}

/* The effects of Windows 10, which mingw's headers do not have. */

DEFINE_GUID(CLSID_D2D1Contrast, 0xb648a78a, 0x0ed5, 0x4f80, 0xa9, 0x4a, 0x8e, 0x82, 0x5a, 0xca, 0x6b, 0x77);
DEFINE_GUID(CLSID_D2D1RgbToHue, 0x23f3e5ec, 0x91e8, 0x4d3d, 0xad, 0x0a, 0xaf, 0xad, 0xc1, 0x00, 0x4a, 0xa1);
DEFINE_GUID(CLSID_D2D1HueToRgb, 0x7b78a6bd, 0x0141, 0x4def, 0x8a, 0x52, 0x63, 0x56, 0xee, 0x0c, 0xbd, 0xd5);
DEFINE_GUID(CLSID_D2D1ChromaKey, 0x74c01f5b, 0x2a0d, 0x408c, 0x88, 0xe2, 0xc7, 0xa3, 0xc7, 0x19, 0x77, 0x42);
DEFINE_GUID(CLSID_D2D1Emboss, 0xb1c5eb2b, 0x0348, 0x43f0, 0x81, 0x07, 0x49, 0x57, 0xca, 0xcb, 0xa2, 0xae);
DEFINE_GUID(CLSID_D2D1Exposure, 0xb56c8cfa, 0xf634, 0x41ee, 0xbe, 0xe0, 0xff, 0xa6, 0x17, 0x10, 0x60, 0x04);
DEFINE_GUID(CLSID_D2D1Invert, 0xe0c3784d, 0xcb39, 0x4e84, 0xb6, 0xfd, 0x6b, 0x72, 0xf0, 0x81, 0x02, 0x63);
DEFINE_GUID(CLSID_D2D1Posterize, 0x2188945e, 0x33a3, 0x4366, 0xb7, 0xbc, 0x08, 0x6b, 0xd0, 0x2d, 0x08, 0x84);
DEFINE_GUID(CLSID_D2D1Sepia, 0x3a1af410, 0x5f1d, 0x4dbe, 0x84, 0xdf, 0x91, 0x5d, 0xa7, 0x9b, 0x71, 0x53);
DEFINE_GUID(CLSID_D2D1Sharpen, 0xc9b887cb, 0xc5ff, 0x4dc5, 0x97, 0x79, 0x27, 0x3d, 0xcf, 0x41, 0x7c, 0x7d);
DEFINE_GUID(CLSID_D2D1Straighten, 0x4da47b12, 0x79a3, 0x4fb0, 0x82, 0x37, 0xbb, 0xc3, 0xb2, 0xa4, 0xde, 0x08);
DEFINE_GUID(CLSID_D2D1TemperatureTint, 0x89176087, 0x8af9, 0x4a08, 0xae, 0xb1, 0x89, 0x5f, 0x38, 0xdb, 0x17, 0x66);
DEFINE_GUID(CLSID_D2D1Vignette, 0xc00c40be, 0x5e67, 0x4ca3, 0x95, 0xb4, 0xf4, 0xb0, 0x2c, 0x11, 0x51, 0x35);
DEFINE_GUID(CLSID_D2D1EdgeDetection, 0xeff583ca, 0xcb07, 0x4aa9, 0xac, 0x5d, 0x2c, 0xc4, 0x4c, 0x76, 0x46, 0x0f);
DEFINE_GUID(CLSID_D2D1Opacity, 0x811d79a4, 0xde28, 0x4454, 0x80, 0x94, 0xc6, 0x46, 0x85, 0xf8, 0xbd, 0x4c);
DEFINE_GUID(CLSID_D2D1AlphaMask, 0xc80ecff0, 0x3fd5, 0x4f05, 0x83, 0x28, 0xc5, 0xd1, 0x72, 0x4b, 0x4f, 0x0a);
DEFINE_GUID(CLSID_D2D1CrossFade, 0x12f575e8, 0x4db1, 0x485f, 0x9a, 0x84, 0x03, 0xa0, 0x7d, 0xd3, 0x82, 0x9f);
DEFINE_GUID(CLSID_D2D1Tint, 0x36312b17, 0xf7dd, 0x4014, 0x91, 0x5d, 0xff, 0xca, 0x76, 0x8c, 0xf2, 0x11);
DEFINE_GUID(CLSID_D2D1WhiteLevelAdjustment, 0x44a1cadb, 0x6cdd, 0x4818, 0x8f, 0xf4, 0x26, 0xc1, 0xcf, 0xe9, 0x5b, 0xdb);
DEFINE_GUID(CLSID_D2D1HdrToneMap, 0x7b0b748d, 0x4610, 0x4486, 0xa9, 0x0c, 0x99, 0x9d, 0x9a, 0x2e, 0x2b, 0x11);
DEFINE_GUID(CLSID_LookupTable3D, 0x349e0eda, 0x0088, 0x4a79, 0x9c, 0xa3, 0xc7, 0xe3, 0x00, 0x20, 0x20, 0x20);
DEFINE_GUID(CLSID_YCbCr, 0x99503cc1, 0x66c7, 0x45c9, 0xa8, 0x75, 0x8a, 0xd8, 0xa7, 0x91, 0x44, 0x01);
DEFINE_GUID(CLSID_HighlightsShadows, 0xcadc8384, 0x323f, 0x4c7e, 0xa3, 0x61, 0x2e, 0x2b, 0x24, 0xdf, 0x6e, 0xe4);
DEFINE_GUID(IID_DeviceContext2, 0x394ea6a3, 0x0c34, 0x4321, 0x95, 0x0b, 0x6c, 0xa2, 0x0f, 0x0b, 0xe6, 0xc7);

static void one(ID2D1Effect *e, void *image)
{
    input(e, 0, image);
    begin(0, 0, 0, 0); draw(e, 0, 0); end();
}

/* Pictures drawn as image sources, as they are and turned: ID2D1DeviceContext2's
 * CreateImageSourceFromWic and CreateTransformedImageSource. */
static void image_sources(IUnknown *dc2)
{
    /* Left to right red, green; the row below blue, white; each square of 8. */
    static DWORD pixels[16 * 16];
    struct { UINT32 orientation; float sx, sy; UINT32 mode, options; } placed = {1, 1, 1, 0, 0};
    IWICImagingFactory *wic = NULL;
    IWICBitmap *picture = NULL;
    IUnknown *source = NULL, *turned;
    void **vtbl = *(void ***)dc2;
    HRESULT hr;
    /* What is at the top left and the top right for each orientation. */
    static const DWORD corners[8][2] = {{0xffff0000, 0xff00ff00}, {0xff00ff00, 0xffff0000}, {0xffffffff, 0xff0000ff},
            {0xff0000ff, 0xffffffff}, {0xffff0000, 0xff0000ff}, {0xff0000ff, 0xffff0000}, {0xffffffff, 0xff00ff00},
            {0xff00ff00, 0xffffffff}};
    int i;

    for (i = 0; i < 256; ++i) pixels[i] = i & 8 ? (i >= 128 ? 0xffffffff : 0xff00ff00) : (i >= 128 ? 0xff0000ff : 0xffff0000);
    CoInitialize(NULL);
    CoCreateInstance(CLSID_WICImagingFactory, NULL, CLSCTX_INPROC_SERVER, IID_IWICImagingFactory, (void **)&wic);
    if (wic) wic->CreateBitmapFromMemory(16, 16, GUID_WICPixelFormat32bppBGRA, 64, sizeof(pixels), (BYTE *)pixels, &picture);
    hr = ((HRESULT (WINAPI *)(void *, IWICBitmapSource *, UINT32, UINT32, IUnknown **))vtbl[98])(dc2, picture, 0, 0, &source);
    check_true("image source", SUCCEEDED(hr) && source);
    if (!source) return;
    begin(0, 0, 0, 0); dc->DrawImage((ID2D1Image *)source); end();
    check("image source", 4, 4, 0xffff0000, 1); check("image source", 12, 4, 0xff00ff00, 1);
    check("image source", 4, 12, 0xff0000ff, 1); check("image source", 20, 4, 0, 0);
    for (i = 0; i < 8; ++i)
    {
        turned = NULL;
        placed.orientation = i + 1;
        placed.sx = i & 1 ? 1.0f : .5f;
        hr = ((HRESULT (WINAPI *)(void *, IUnknown *, const void *, IUnknown **))vtbl[105])(dc2, source, &placed, &turned);
        check_true("turned image source", SUCCEEDED(hr) && turned);
        if (!turned) continue;
        begin(0, 0, 0, 0); dc->DrawImage((ID2D1Image *)turned); end();
        check("turned image source, left", 2, 4, corners[i][0], 1);
        check("turned image source, right", (int)(12 * placed.sx), 4, corners[i][1], 1);
        turned->Release();
    }
    check_true("image source goes", !source->Release());
    picture->Release();
    wic->Release();
}

static void newer_effects(void)
{
    ID2D1Bitmap1 *red = halves(0xffff0000, 0xffff0000, 24), *grey = halves(0xff404040, 0xffc0c0c0, 24);
    ID2D1Bitmap1 *rg = halves(0xffff0000, 0xff00ff00, 16);
    ID2D1Effect *e, *g;
    float v[256], total;
    int i;

    e = effect(CLSID_D2D1Contrast); setf(e, 0, .5f); one(e, grey);
    check("contrast", 5, 5, 0xff010101, 3); check("contrast", 18, 5, 0xfffefefe, 3);
    e = effect(CLSID_D2D1RgbToHue); input(e, 0, rg);
    g = effect(CLSID_D2D1HueToRgb); input_effect(g, 0, e);
    begin(0, 0, 0, 0); draw(g, 0, 0); end();
    check("hue and back", 2, 2, 0xffff0000, 2); check("hue and back", 12, 2, 0xff00ff00, 2);
    e = effect(CLSID_D2D1ChromaKey); v[0] = 0; v[1] = 1; v[2] = 0; set(e, 0, v, 12); one(e, rg);
    check("chroma key", 2, 2, 0xffff0000, 1); check("chroma key", 12, 2, 0, 1);
    e = effect(CLSID_D2D1Emboss); one(e, grey);
    check("emboss", 3, 5, 0xff808080, 2); check("emboss", 12, 5, 0xffffffff, 60);
    e = effect(CLSID_D2D1Exposure); setf(e, 0, 1); one(e, grey);
    check("exposure", 5, 5, 0xff808080, 2);
    e = effect(CLSID_D2D1Invert); one(e, red);
    check("invert", 5, 5, 0xff00ffff, 1); check("invert", 40, 5, 0, 1);
    e = effect(CLSID_D2D1Posterize); setu(e, 0, 2); setu(e, 1, 2); setu(e, 2, 2); one(e, grey);
    check("posterize", 5, 5, 0xff000000, 1); check("posterize", 18, 5, 0xffffffff, 1);
    e = effect(CLSID_D2D1Sepia); setf(e, 0, 1); one(e, red);
    check("sepia", 5, 5, 0xff645945, 2);
    e = effect(CLSID_D2D1Sharpen); setf(e, 0, 1); one(e, grey);
    check("sharpen", 5, 5, 0xff404040, 1); check("sharpen", 11, 5, 0xff202020, 3); check("sharpen", 12, 5, 0xffe0e0e0, 3);
    e = effect(CLSID_D2D1Straighten); one(e, rg);
    check("straighten 0", 2, 2, 0xffff0000, 1); check("straighten 0", 14, 14, 0xff00ff00, 1);
    setf(e, 0, 90); one(e, rg);
    check_true("straighten 90", px[2 * N + 8] != px[14 * N + 8] && px[2 * N + 2] == px[2 * N + 13]);
    e = effect(CLSID_D2D1TemperatureTint); setf(e, 0, 1); one(e, grey);
    check("temperature", 5, 5, 0xff504030, 2);
    e = effect(CLSID_D2D1Vignette); setf(e, 1, .1f); setf(e, 2, .5f); one(e, red);
    check("vignette", 12, 12, 0xffff0000, 1); check("vignette", 0, 0, 0xff000000, 3);
    e = effect(CLSID_D2D1EdgeDetection); setf(e, 0, 1); one(e, grey);
    check("edges", 3, 5, 0xff000000, 1); check("edges", 12, 5, 0xffffffff, 3);
    e = effect(CLSID_HighlightsShadows); one(e, grey);
    check("highlights and shadows", 3, 5, 0xff404040, 2);
    setf(e, 1, 1); one(e, grey);
    check_true("shadows", (px[5 * N + 3] & 255) > 0x48 && abs((int)(px[5 * N + 20] & 255) - 0xc0) < 6);
    e = effect(CLSID_D2D1Opacity); setf(e, 0, .5f); one(e, red);
    check("opacity", 5, 5, 0x80800000, 1);
    e = effect(CLSID_D2D1AlphaMask); input_effect(e, 1, flood(0, 0, 0, .25f)); one(e, red);
    check("alpha mask", 5, 5, 0x40400000, 1);
    e = effect(CLSID_D2D1CrossFade); setf(e, 0, .25f); input_effect(e, 1, flood(0, 0, 1, 1)); one(e, red);
    check("cross-fade", 5, 5, 0xff4000bf, 2);
    e = effect(CLSID_D2D1Tint); v[0] = .5f; v[1] = 1; v[2] = 1; v[3] = 1; set(e, 0, v, 16); one(e, red);
    check("tint", 5, 5, 0xff800000, 1);
    e = effect(CLSID_D2D1WhiteLevelAdjustment); setf(e, 1, 160); one(e, red);
    check("white level", 5, 5, 0xff800000, 1);
    e = effect(CLSID_D2D1HdrToneMap); one(e, red);
    check_true("tone map", (px[0] >> 16 & 255) > 100 && (px[0] >> 16 & 255) < 255 && !(px[0] & 0xffff));
    e = effect(CLSID_YCbCr); input_effect(e, 1, flood(128 / 255.f, 128 / 255.f, 0, 1)); one(e, grey);
    check("YCbCr", 5, 5, 0xff404040, 2); check("YCbCr", 18, 5, 0xffc0c0c0, 2);

    e = effect(CLSID_D2D1Histogram); setu(e, 0, 256); one(e, grey);
    check("histogram", 5, 5, 0xff404040, 1);
    memset(v, 0, sizeof(v));
    check_true("histogram size", e->GetValueSize(2) == sizeof(v));
    e->GetValue(2, D2D1_PROPERTY_TYPE_BLOB, (BYTE *)v, sizeof(v));
    for (i = 0, total = 0; i < 256; ++i) total += v[i];
    check_true("histogram", fabs(total - 1) < .001 && fabs(v[0x40] + v[0x41] - .5) < .001 && fabs(v[0xc0] + v[0xc1] - .5) < .001);

    /* A table that swaps red and blue. */
    IUnknown *dc2 = NULL, *table = NULL;
    if (SUCCEEDED(dc->QueryInterface(IID_DeviceContext2, (void **)&dc2)))
    {
        BYTE data[2 * 2 * 2 * 4];
        UINT32 extents[3] = {2, 2, 2}, strides[2] = {8, 16};
        HRESULT hr;

        for (i = 0; i < 8; ++i)
        {
            data[i * 4] = i & 4 ? 255 : 0; data[i * 4 + 1] = i & 2 ? 255 : 0;
            data[i * 4 + 2] = i & 1 ? 255 : 0; data[i * 4 + 3] = 255;
        }
        /* ID2D1DeviceContext2::CreateLookupTable3D. */
        hr = ((HRESULT (WINAPI *)(void *, UINT32, const UINT32 *, const BYTE *, UINT32, const UINT32 *, IUnknown **))
                (*(void ***)dc2)[99])(dc2, 1, extents, data, sizeof(data), strides, &table);
        check_true("lookup table", SUCCEEDED(hr) && table);
        if (table)
        {
            e = effect(CLSID_LookupTable3D); set(e, 0, &table, sizeof(table)); one(e, red);
            check("lookup table", 5, 5, 0xff0000ff, 1);
        }
        image_sources(dc2);
        dc2->Release();
    }
}

/* Every effect there is can be made, asked for its values, and goes away. */
static void lifetimes(void)
{
    CLSID ids[128];
    UINT32 count = 0, i, j, n, left;
    BYTE value[256];
    WCHAR name[64];

    factory->GetRegisteredEffects(ids, 128, &count, NULL);
    check_true("all effects are there", count >= 64);
    for (i = 0; i < count && i < 128; ++i)
    {
        ID2D1Effect *e = NULL;
        ID2D1Properties *p = NULL;
        HRESULT hr = dc->CreateEffect(ids[i], &e), hr2 = factory->GetEffectProperties(ids[i], &p);

        ++done;
        if (FAILED(hr) || FAILED(hr2)) { printf("BAD effect {%08lx} %#lx %#lx\n", ids[i].Data1, hr, hr2); ++bad; continue; }
        n = e->GetPropertyCount();
        for (j = 0; j < n; ++j)
        {
            UINT32 size = e->GetValueSize(j);
            e->GetPropertyName(j, name, 64);
            memset(value, 0, sizeof(value));
            if (size <= sizeof(value)) e->GetValue(j, D2D1_PROPERTY_TYPE_UNKNOWN, value, size);
        }
        p->Release();
        if ((left = e->Release())) { printf("BAD effect {%08lx} stays, %u left\n", ids[i].Data1, left); ++bad; }
    }
    printf("ok %u effects come and go\n", count);

    for (i = 1; i <= 2; ++i)
    {
        ID2D1ColorContext *context = NULL;
        static BYTE profile[8192];

        dc->CreateColorContext((D2D1_COLOR_SPACE)i, NULL, 0, &context);
        n = context ? context->GetProfileSize() : 0;
        check_true("a colour profile's bytes", n >= 128 && n <= sizeof(profile)
                && SUCCEEDED(context->GetProfile(profile, sizeof(profile))) && !memcmp(profile + 36, "acsp", 4)
                && (UINT32)(profile[2] << 8 | profile[3]) == n);
        if (context) context->Release();
    }
}

/* An effect of the program: v * colour, and another node below it. */

#define COM(obj, index, args) ((HRESULT (WINAPI *) args)(*(void ***)(obj))[index])

static const GUID CLSID_Mine = {0x5c3f3a10, 0x1f36, 0x4d6b, {0x9a, 0x11, 0x31, 0x2d, 0x59, 0x61, 0x7e, 0x01}};
static const GUID shader_id = {0x5c3f3a11, 0x1f36, 0x4d6b, {0x9a, 0x11, 0x31, 0x2d, 0x59, 0x61, 0x7e, 0x02}};
static const char shader_code[] =
    "Texture2D t : register(t0); SamplerState s : register(s0); cbuffer c : register(b0) { float4 tint; };\n"
    "float4 main(float4 pos : SV_POSITION, float4 scene : SCENE_POSITION, float4 uv : TEXCOORD0) : SV_TARGET\n"
    "{ float4 v = t.Sample(s, uv.xy) * tint; return scene.x < 4.0 ? float4(1, 1, 1, 1) : v; }\n";

struct mine
{
    void **impl, **transform;
    LONG refcount;
    void *info;
    float tint[4];
};
static int alive, prepared;
static const char *profile = "ps_4_0";
static struct mine *from_transform(void *p) { return (struct mine *)((char *)p - offsetof(struct mine, transform)); }

static HRESULT WINAPI impl_QueryInterface(struct mine *m, REFIID iid, void **out)
{
    if (IsEqualGUID(iid, IID_IUnknown) || IsEqualGUID(iid, IID_ID2D1EffectImpl)) { ++m->refcount; *out = m; return S_OK; }
    *out = NULL;
    return E_NOINTERFACE;
}
static ULONG WINAPI impl_AddRef(struct mine *m) { return InterlockedIncrement(&m->refcount); }
static ULONG WINAPI impl_Release(struct mine *m)
{
    ULONG r = InterlockedDecrement(&m->refcount);
    if (!r)
    {
        --alive;
        if (m->info) ((IUnknown *)m->info)->Release();
        free(m);
    }
    return r;
}

/* The later revisions of the context an effect is given: Paint.NET's effects
 * all ask for the second. */
static void context_revisions(IUnknown *context)
{
    static const GUID iid_1 = {0x84ab595a, 0xfc81, 0x4546, {0xba, 0xcd, 0xe8, 0xef, 0x4d, 0x8a, 0xbe, 0x7a}};
    static const GUID iid_2 = {0x577ad2a0, 0x9fc7, 0x4dda, {0x8b, 0x18, 0xda, 0xb8, 0x10, 0x14, 0x00, 0x52}};
    static const UINT32 extents[3] = {2, 2, 2}, strides[2] = {8, 16};
    static const struct { float xy[8]; UINT32 gamma; } srgb = {{.64f, .33f, .30f, .60f, .15f, .06f, .9505f, 1.089f}, 0};
    static bool looked;
    BYTE data[32] = {0};
    IUnknown *c1 = NULL, *c2 = NULL, *made;

    if (looked) return;
    looked = true;
    context->QueryInterface(iid_1, (void **)&c1);
    context->QueryInterface(iid_2, (void **)&c2);
    check_true("effect context 1", c1 != NULL);
    check_true("effect context 2", c2 != NULL);
    if (c1)
    {
        made = NULL;
        check_true("its lookup table", SUCCEEDED(COM(c1, 24, (void *, UINT32, const UINT32 *, const BYTE *, UINT32, const UINT32 *, IUnknown **))
                (c1, D2D1_BUFFER_PRECISION_8BPC_UNORM, extents, data, sizeof(data), strides, &made)) && made);
        if (made) made->Release();
        c1->Release();
    }
    if (c2)
    {
        made = NULL;
        check_true("its scRGB colours", SUCCEEDED(COM(c2, 25, (void *, UINT32, IUnknown **))(c2, 1, &made)) && made);
        if (made) made->Release();
        made = NULL;
        check_true("its simple profile", SUCCEEDED(COM(c2, 26, (void *, const void *, IUnknown **))(c2, &srgb, &made)) && made);
        if (made) made->Release();
        c2->Release();
    }
}

static HRESULT WINAPI impl_Initialize(struct mine *m, void *context, void *graph)
{
    HRESULT (WINAPI *compile)(const void *, SIZE_T, const char *, const void *, void *, const char *, const char *, UINT, UINT, ID3D10Blob **, ID3D10Blob **);
    ID3D10Blob *code = NULL;
    HRESULT hr;

    compile = (decltype(compile))GetProcAddress(LoadLibraryA("d3dcompiler_47.dll"), "D3DCompile");
    if (!compile || FAILED(hr = compile(shader_code, sizeof(shader_code) - 1, NULL, NULL, NULL, "main", profile, 0, 0, &code, NULL)))
    {
        printf("BAD D3DCompile\n");
        return E_FAIL;
    }
    hr = COM(context, 11, (void *, REFGUID, const BYTE *, UINT32))(context, shader_id, code->GetBufferPointer(), code->GetBufferSize());
    code->Release();
    if (FAILED(hr)) return hr;
    context_revisions((IUnknown *)context);
    return COM(graph, 4, (void *, void *))(graph, &m->transform);
}
static HRESULT WINAPI impl_PrepareForRender(struct mine *m, UINT type)
{
    ++prepared;
    return COM(m->info, 7, (void *, const BYTE *, UINT32))(m->info, (BYTE *)m->tint, sizeof(m->tint));
}
static HRESULT WINAPI impl_SetGraph(struct mine *m, void *graph) { return E_NOTIMPL; }
static void *impl_vtbl[] = {impl_QueryInterface, impl_AddRef, impl_Release, impl_Initialize, impl_PrepareForRender, impl_SetGraph};

static HRESULT WINAPI tr_QueryInterface(void *p, REFIID iid, void **out)
{
    if (IsEqualGUID(iid, IID_IUnknown) || IsEqualGUID(iid, IID_ID2D1TransformNode) || IsEqualGUID(iid, IID_ID2D1Transform)
            || IsEqualGUID(iid, IID_ID2D1DrawTransform)) { impl_AddRef(from_transform(p)); *out = p; return S_OK; }
    *out = NULL;
    return E_NOINTERFACE;
}
static ULONG WINAPI tr_AddRef(void *p) { return impl_AddRef(from_transform(p)); }
static ULONG WINAPI tr_Release(void *p) { return impl_Release(from_transform(p)); }
static UINT32 WINAPI tr_GetInputCount(void *p) { return 1; }
static HRESULT WINAPI tr_out(void *p, const D2D1_RECT_L *out, D2D1_RECT_L *in, UINT32 n) { in[0] = *out; return S_OK; }
static HRESULT WINAPI tr_in(void *p, const D2D1_RECT_L *in, const D2D1_RECT_L *opaque, UINT32 n, D2D1_RECT_L *out, D2D1_RECT_L *out_opaque)
{ *out = in[0]; memset(out_opaque, 0, sizeof(*out_opaque)); return S_OK; }
static HRESULT WINAPI tr_invalid(void *p, UINT32 i, D2D1_RECT_L in, D2D1_RECT_L *out) { *out = in; return S_OK; }
static HRESULT WINAPI tr_SetDrawInfo(void *p, void *info)
{
    struct mine *m = from_transform(p);
    m->info = info;
    ((IUnknown *)info)->AddRef();
    return COM(info, 10, (void *, REFGUID, UINT))(info, shader_id, 0);
}
static void *tr_vtbl[] = {tr_QueryInterface, tr_AddRef, tr_Release, tr_GetInputCount, tr_out, tr_in, tr_invalid, tr_SetDrawInfo};

static HRESULT WINAPI mine_create(IUnknown **out)
{
    struct mine *m = calloc(1, sizeof(*m));
    m->impl = impl_vtbl; m->transform = tr_vtbl; m->refcount = 1;
    m->tint[0] = m->tint[1] = m->tint[2] = m->tint[3] = 1;
    ++alive;
    *out = (IUnknown *)m;
    return S_OK;
}
static HRESULT WINAPI set_tint(IUnknown *e, const BYTE *data, UINT32 size)
{ if (size != 16) return E_INVALIDARG; memcpy(((struct mine *)e)->tint, data, 16); return S_OK; }
static HRESULT WINAPI get_tint(const IUnknown *e, BYTE *data, UINT32 size, UINT32 *actual)
{ if (actual) *actual = 16; if (data) memcpy(data, ((struct mine *)e)->tint, 16); return S_OK; }

static void custom(void)
{
    static const WCHAR xml[] = L"<?xml version='1.0'?><Effect>"
        L"<Property name='DisplayName' type='string' value='Mine'/><Property name='Author' type='string' value='justOS'/>"
        L"<Property name='Category' type='string' value='Test'/><Property name='Description' type='string' value='Mine'/>"
        L"<Inputs><Input name='Source'/></Inputs>"
        L"<Property name='Tint' type='vector4'><Property name='DisplayName' type='string' value='Tint'/>"
        L"<Property name='Default' type='vector4' value='(1.0,1.0,1.0,1.0)'/></Property></Effect>";
    D2D1_PROPERTY_BINDING binding = {L"Tint", set_tint, get_tint};
    ID2D1Bitmap1 *rg = halves(0xffff0000, 0xff00ff00, 16);
    ID2D1Effect *e, *f;
    float v[4] = {.5f, 1, 1, 1};
    HRESULT hr;

    hr = factory->RegisterEffectFromString(CLSID_Mine, xml, &binding, 1, (PD2D1_EFFECT_FACTORY)mine_create);
    check_true("register", SUCCEEDED(hr));
    if (!(e = effect(CLSID_Mine))) return;
    set(e, 0, v, 16);
    input(e, 0, rg);
    begin(0, 0, 0, 0); draw(e, 10, 10); end();
    check("own effect", 11, 12, 0xffffffff, 1); check("own effect", 15, 12, 0xff800000, 2);
    check("own effect", 23, 12, 0xff00ff00, 1); check("own effect", 30, 12, 0, 1);

    v[1] = .5f; set(e, 0, v, 16);
    begin(0, 0, 0, 0); draw(e, 10, 10); end();
    check("own effect changed", 23, 12, 0xff008000, 2);

    /* Between two of Direct2D's. */
    f = effect(CLSID_D2D12DAffineTransform);
    { float m[6] = {1, 0, 0, 1, 20, 0}; set(f, D2D1_2DAFFINETRANSFORM_PROP_TRANSFORM_MATRIX, m, 24); }
    input_effect(f, 0, e);
    begin(0, 0, 0, 0); draw(f, 0, 0); end();
    check("own effect moved", 21, 5, 0xffffffff, 1); check("own effect moved", 33, 5, 0xff008000, 2);
    printf("prepared %d times\n", prepared);
    ((IUnknown *)f)->Release();
    ((IUnknown *)e)->Release();
    check_true("own effect freed", alive == 0);

    /* On a device of Direct2D's own, with a shader of model 5: how Paint.NET
     * paints its windows. */
    {
        D2D1_RENDER_TARGET_PROPERTIES props = {D2D1_RENDER_TARGET_TYPE_DEFAULT, {DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_PREMULTIPLIED}, 96, 96};
        BITMAPINFO info = {{sizeof(BITMAPINFOHEADER), 32, -32, 1, 32, BI_RGB}};
        D2D1_BITMAP_PROPERTIES bp = {{DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_PREMULTIPLIED}, 96, 96};
        ID2D1DCRenderTarget *painter = NULL;
        ID2D1DeviceContext *own = NULL;
        ID2D1Bitmap *picture = NULL;
        RECT all = {0, 0, 32, 32};
        HDC hdc = CreateCompatibleDC(NULL);
        D2D1_COLOR_F black = {0, 0, 0, 1};
        D2D1_SIZE_U size = {16, 16};
        DWORD *bits = NULL, green[256];
        HBITMAP dib = CreateDIBSection(hdc, &info, DIB_RGB_COLORS, (void **)&bits, NULL, 0);
        int i;

        for (i = 0; i < 256; ++i) green[i] = 0xff00ff00;
        SelectObject(hdc, dib);
        profile = "ps_5_0";
        hr = factory->CreateDCRenderTarget(&props, &painter);
        if (painter) painter->BindDC(hdc, &all);
        if (painter) painter->QueryInterface(IID_ID2D1DeviceContext, (void **)&own);
        e = NULL;
        if (own) hr = own->CreateEffect(CLSID_Mine, &e);
        check_true("own effect of model 5", SUCCEEDED(hr) && e);
        if (e && SUCCEEDED(own->CreateBitmap(size, green, 64, &bp, &picture)))
        {
            e->SetInput(0, picture);
            own->BeginDraw();
            own->Clear(&black);
            own->DrawImage(e);
            check_true("its drawing", SUCCEEDED(own->EndDraw()));
            GdiFlush();
            check_true("its pixels", (bits[8 * 32 + 1] & 0xffffff) == 0xffffff && (bits[8 * 32 + 10] & 0xffffff) == 0x00ff00
                    && !(bits[8 * 32 + 20] & 0xffffff));
        }
        if (picture) picture->Release();
        if (e) ((IUnknown *)e)->Release();
        if (own) own->Release();
        if (painter) painter->Release();
        DeleteDC(hdc); DeleteObject(dib);
        profile = "ps_4_0";
    }
}

static ID2D1CommandList *list(void)
{
    ID2D1CommandList *l = NULL;
    ID2D1Brush *b = solid(0, 0, 1, 1);

    dc->CreateCommandList(&l);
    dc->SetTarget((ID2D1Image *)l);
    dc->BeginDraw();
    dc->SetTransform(unit);
    fill(b, 4, 4, 12, 12);
    check_true("command list EndDraw", SUCCEEDED(dc->EndDraw(NULL, NULL)));
    l->Close();
    dc->SetTarget((ID2D1Image *)target);
    return l;
}

/* A list made the target in the middle of drawing, as Paint.NET's buttons do. */
static void list_while_drawing(void)
{
    ID2D1Brush *blue = solid(0, 0, 1, 1), *green = solid(0, 1, 0, 1), *red = solid(1, 0, 0, 1);
    ID2D1CommandList *l = NULL, *empty = NULL;
    ID2D1Image *image = NULL;

    dc->CreateCommandList(&l);
    dc->CreateCommandList(&empty);
    begin(0, 0, 0, 0);
    fill(green, 0, 0, 64, 4);
    dc->SetTarget((ID2D1Image *)l);
    fill(blue, 4, 8, 12, 16);
    dc->SetTarget((ID2D1Image *)target);
    fill(green, 0, 60, 64, 64);
    dc->SetTarget((ID2D1Image *)l);
    fill(red, 20, 8, 28, 16);
    check_true("a list's Close", l->Close() == S_OK);
    dc->GetTarget(&image);
    check_true("closed, no target", !image);
    if (image) image->Release();
    dc->SetTarget((ID2D1Image *)target);
    draw_mode(l, 0, 0, D2D1_COMPOSITE_MODE_SOURCE_OVER);
    end();
    check("before the list", 40, 2, 0xff00ff00, 1); check("between", 40, 62, 0xff00ff00, 1);
    check("in the list", 8, 12, 0xff0000ff, 1); check("in the list again", 24, 12, 0xffff0000, 1); check("not in the list", 40, 12, 0, 1);
    check_true("closed twice", l->Close() == D2DERR_WRONG_STATE);
    check_true("an empty list's Close", empty->Close() == S_OK);

    dc->BeginDraw();
    dc->SetTarget((ID2D1Image *)l);
    check_true("a closed list as the target", dc->EndDraw(NULL, NULL) == D2DERR_WRONG_STATE);
    dc->SetTarget((ID2D1Image *)target);
    begin(0, 0, 0, 0); draw_mode(l, 0, 0, D2D1_COMPOSITE_MODE_SOURCE_OVER); end();
    check("the list still", 8, 12, 0xff0000ff, 1);
    l->Release(); empty->Release(); blue->Release(); green->Release(); red->Release();
}

static void lists_and_layers(void)
{
    D2D1_IMAGE_BRUSH_PROPERTIES image_desc = {{0, 0, 16, 16}, D2D1_EXTEND_MODE_WRAP, D2D1_EXTEND_MODE_WRAP, D2D1_INTERPOLATION_MODE_LINEAR};
    ID2D1Bitmap1 *red = halves(0xffff0000, 0xffff0000, 24), *half = halves(0x80800000, 0, 24);
    ID2D1Brush *green = solid(0, 1, 0, 1), *white = solid(1, 1, 1, 1);
    D2D1_ELLIPSE circle = {{32, 32}, 16, 16};
    ID2D1EllipseGeometry *geometry;
    D2D1_LAYER_PARAMETERS1 layer;
    ID2D1CommandList *l = list();
    ID2D1ImageBrush *brush = NULL;
    D2D1_MATRIX_3X2_F m = unit;
    D2D1_POINT_2F p = {0, 0};
    D2D1_RECT_F r;
    ID2D1Effect *e;

    begin(0, 0, 0, 0); draw_mode(l, 10, 0, D2D1_COMPOSITE_MODE_SOURCE_OVER); end();
    check("command list", 16, 8, 0xff0000ff, 1); check("command list", 8, 8, 0, 1);

    check_true("bounds", SUCCEEDED(dc->GetImageLocalBounds((ID2D1Image *)l, &r))
            && fabsf(r.left - 4) <= 1 && fabsf(r.right - 12) <= 1);

    e = effect(CLSID_D2D1ColorMatrix);
    { float v[20] = {0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 1}; set(e, D2D1_COLORMATRIX_PROP_COLOR_MATRIX, v, 80); }
    input(e, 0, l);
    begin(0, 0, 0, 0); draw(e, 0, 0); end();
    check("command list in an effect", 8, 8, 0xffff0000, 1);

    dc->CreateImageBrush((ID2D1Image *)l, &image_desc, NULL, &brush);
    begin(0, 0, 0, 1); fill((ID2D1Brush *)brush, 0, 0, 64, 64); end();
    check("image brush", 8, 8, 0xff0000ff, 1); check("image brush", 40, 40, 0xff0000ff, 1); check("image brush", 34, 34, 0xff000000, 1);

    memset(&layer, 0, sizeof(layer));
    layer.contentBounds = rc(-FLT_MAX, -FLT_MAX, FLT_MAX, FLT_MAX);
    layer.maskTransform = unit; layer.opacity = .5f;
    begin(1, 1, 1, 1); dc->PushLayer(layer, NULL); fill(green, 0, 0, 32, 64); fill(green, 0, 0, 16, 64);
    dc->PopLayer(); fill(green, 60, 60, 64, 64); end();
    check("layer opacity", 8, 8, 0xff80ff80, 2); check("layer opacity", 40, 8, 0xffffffff, 1); check("after a layer", 62, 62, 0xff00ff00, 1);

    factory->CreateEllipseGeometry(&circle, &geometry);
    layer.geometricMask = (ID2D1Geometry *)geometry; layer.opacity = 1;
    layer.contentBounds = rc(0, 0, 64, 40);
    begin(0, 0, 0, 1); dc->PushLayer(layer, NULL); fill(white, 0, 0, 64, 64);
    dc->PopLayer(); end();
    check("layer mask", 32, 32, 0xffffffff, 1); check("layer mask", 18, 18, 0xff000000, 1); check("layer bounds", 32, 44, 0xff000000, 1);

    begin(0, 1, 0, 1); draw_mode(half, 0, 0, D2D1_COMPOSITE_MODE_SOURCE_COPY); end();
    check("source copy", 5, 5, 0x80800000, 1); check("source copy", 50, 50, 0, 1);
    begin(0, 1, 0, 1); draw_mode(half, 0, 0, D2D1_COMPOSITE_MODE_BOUNDED_SOURCE_COPY); end();
    check("bounded copy", 5, 5, 0x80800000, 1); check("bounded copy", 50, 50, 0xff00ff00, 1);
    begin(0, 1, 0, 1); draw_mode(half, 0, 0, D2D1_COMPOSITE_MODE_DESTINATION_OUT); end();
    check("destination out", 5, 5, 0x7f007f00, 2); check("destination out", 50, 50, 0xff00ff00, 1);

    dc->SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_COPY);
    begin(0, 1, 0, 1); fill(solid(1, 0, 0, .5f), 0, 0, 20, 20); end();
    dc->SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_SOURCE_OVER);
    check("primitive copy", 5, 5, 0x80800000, 1);

    /* Drawn twice as big, and clipped. */
    m._11 = m._22 = 2;
    begin(0, 0, 0, 1); dc->SetTransform(m);
    r = rc(0, 0, 10, 32); dc->PushAxisAlignedClip(r, D2D1_ANTIALIAS_MODE_ALIASED);
    e = effect(CLSID_D2D1ColorMatrix); input(e, 0, red); draw(e, 2, 2);
    dc->PopAxisAlignedClip(); end();
    check("scaled", 10, 40, 0xffff0000, 1); check("scaled clip", 24, 20, 0xff000000, 1); check("scaled", 2, 2, 0xff000000, 1);
    (void)p;
}

static ID2D1GradientStopCollection *stops(float r, float g, float b, float a, float r2, float g2, float b2, float a2,
        D2D1_GAMMA gamma, D2D1_EXTEND_MODE extend)
{
    D2D1_GRADIENT_STOP s[2] = {{0, col(r, g, b, a)}, {1, col(r2, g2, b2, a2)}};
    ID2D1GradientStopCollection *c = NULL;

    ((ID2D1RenderTarget *)dc)->CreateGradientStopCollection(s, 2, gamma, extend, &c);
    return c;
}

/* From x = 0 to "end", over the whole target. */
static void gradient(ID2D1GradientStopCollection *c, float end_x)
{
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES desc = {{0, 0}, {end_x, 0}};
    ID2D1LinearGradientBrush *brush = NULL;

    begin(0, 0, 0, 1);
    if (c && SUCCEEDED(dc->CreateLinearGradientBrush(desc, c, &brush)))
    {
        dc->FillRectangle(rc(0, 0, N, N), brush);
        brush->Release();
    }
    end();
}

static void gradients_and_masks(void)
{
    D2D1_GRADIENT_STOP s[2] = {{0, col(1, 0, 0, 1)}, {1, col(0, 0, 1, 0)}};
    D2D1_TRIANGLE triangle = {{0, 0}, {40, 0}, {0, 40}};
    ID2D1GradientStopCollection1 *c1 = NULL;
    ID2D1TessellationSink *sink;
    ID2D1Mesh *mesh = NULL;
    HRESULT hr;

    gradient(stops(0, 0, 0, 1, 1, 1, 1, 1, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP), 32);
    check("gradient", 15, 5, 0xff7c7c7c, 2); check("gradient clamp", 40, 5, 0xffffffff, 1);
    gradient(stops(0, 0, 0, 1, 1, 1, 1, 1, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_WRAP), 32);
    check("gradient wrap", 39, 5, 0xff3c3c3c, 2);
    gradient(stops(0, 0, 0, 1, 1, 1, 1, 1, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_MIRROR), 32);
    check("gradient mirror", 39, 5, 0xffc3c3c3, 2);
    gradient(stops(0, 0, 0, 1, 1, 1, 1, 1, D2D1_GAMMA_1_0, D2D1_EXTEND_MODE_CLAMP), 32);
    check("gradient linear light", 15, 5, 0xffb8b8b8, 3);
    /* White that fades away over black. */
    gradient(stops(1, 1, 1, 1, 1, 1, 1, 0, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP), 32);
    check("gradient fading", 23, 5, 0xff444444, 3); check("gradient fading", 40, 5, 0xff000000, 1);

    hr = dc->CreateGradientStopCollection(s, 2, D2D1_COLOR_SPACE_SRGB, D2D1_COLOR_SPACE_SRGB,
            D2D1_BUFFER_PRECISION_8BPC_UNORM, D2D1_EXTEND_MODE_CLAMP, D2D1_COLOR_INTERPOLATION_MODE_PREMULTIPLIED, &c1);
    check_true("gradient collection 1", hr == S_OK && c1 && c1->GetColorInterpolationMode() == D2D1_COLOR_INTERPOLATION_MODE_PREMULTIPLIED);
    /* Premultiplied, the blue of a transparent stop never shows. */
    gradient(c1, 32);
    check("gradient premultiplied", 15, 5, 0xff830000, 3);

    dc->SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
    begin(0, 0, 0, 1);
    hr = ((ID2D1RenderTarget *)dc)->CreateMesh(&mesh);
    if (SUCCEEDED(hr) && SUCCEEDED(mesh->Open(&sink)))
    {
        sink->AddTriangles(&triangle, 1); sink->Close(); sink->Release();
        dc->FillMesh(mesh, solid(0, 1, 0, 1));
    }
    end();
    check("mesh", 5, 5, 0xff00ff00, 1); check("mesh", 35, 35, 0xff000000, 1);

    /* The left half of the mask lets everything through, the right one nothing. */
    begin(0, 0, 0, 1);
    {
        D2D1_RECT_F dst = rc(0, 0, 40, 40);
        dc->FillOpacityMask(halves(0xffffffff, 0, 20), solid(1, 0, 1, 1), &dst, NULL);
    }
    end();
    check("opacity mask", 5, 5, 0xffff00ff, 1); check("opacity mask", 35, 5, 0xff000000, 1); check("opacity mask", 50, 5, 0xff000000, 1);
    dc->SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
}

static ID2D1PathGeometry *path_of(HRESULT (*what)(ID2D1GeometrySink *, void *, void *), void *a, void *b)
{
    ID2D1PathGeometry *path = NULL;
    ID2D1GeometrySink *sink = NULL;
    HRESULT hr;

    ((ID2D1Factory *)factory)->CreatePathGeometry(&path);
    path->Open(&sink);
    hr = what(sink, a, b);
    if (SUCCEEDED(hr)) hr = sink->Close();
    sink->Release();
    if (FAILED(hr)) { printf("BAD path %#lx\n", hr); ++bad; }
    return path;
}

static void near_to(const char *name, float got, float want, float tolerance)
{
    ++done;
    if (!(fabsf(got - want) <= tolerance)) ++bad;
    printf("%s %s %.3f, wanted %.3f\n", fabsf(got - want) <= tolerance ? "ok" : "BAD", name, got, want);
}

static void geometries(void)
{
    static const struct { const char *name; D2D1_COMBINE_MODE mode; float area; int a, both, b; } modes[] =
    {
        {"union", D2D1_COMBINE_MODE_UNION, 1400, 1, 1, 1}, {"intersect", D2D1_COMBINE_MODE_INTERSECT, 200, 0, 1, 0},
        {"xor", D2D1_COMBINE_MODE_XOR, 1200, 1, 0, 1}, {"exclude", D2D1_COMBINE_MODE_EXCLUDE, 600, 1, 0, 0},
    };
    ID2D1Factory *f = (ID2D1Factory *)factory;
    ID2D1RectangleGeometry *r1, *r2, *r3;
    D2D1_GEOMETRY_RELATION relation;
    ID2D1EllipseGeometry *circle;
    ID2D1RoundedRectangleGeometry *rounded;
    D2D1_ELLIPSE e = {{32, 32}, 20, 20};
    D2D1_ROUNDED_RECT rr = {{10, 10, 50, 50}, 10, 10};
    D2D1_POINT_2F p, t, q;
    ID2D1StrokeStyle *dashed = NULL, *round = NULL;
    D2D1_STROKE_STYLE_PROPERTIES style = {D2D1_CAP_STYLE_FLAT, D2D1_CAP_STYLE_FLAT, D2D1_CAP_STYLE_FLAT,
            D2D1_LINE_JOIN_MITER, 10, D2D1_DASH_STYLE_DASH, 0};
    ID2D1PathGeometry *path;
    D2D1_RECT_F bounds;
    void *pair[2];
    float v;
    BOOL in;
    int i;

    f->CreateRectangleGeometry(rc(0, 0, 20, 40), &r1);
    f->CreateRectangleGeometry(rc(10, 20, 50, 40), &r2);
    f->CreateRectangleGeometry(rc(2, 2, 10, 10), &r3);
    f->CreateEllipseGeometry(e, &circle);
    f->CreateRoundedRectangleGeometry(rr, &rounded);
    pair[0] = r1; pair[1] = r2;

    for (i = 0; i < 4; ++i)
    {
        path = path_of([](ID2D1GeometrySink *sink, void *x, void *y) {
            ID2D1Geometry **g = (ID2D1Geometry **)x;
            return g[0]->CombineWithGeometry(g[1], (D2D1_COMBINE_MODE)*(int *)y, NULL, .25f, sink);
        }, pair, (void *)&modes[i].mode);
        path->ComputeArea(NULL, .25f, &v);
        near_to(modes[i].name, v, modes[i].area, .5f);
        begin(0, 0, 0, 1); dc->FillGeometry(path, solid(1, 1, 1, 1)); end();
        check(modes[i].name, 5, 5, modes[i].a ? 0xffffffff : 0xff000000, 1);
        check(modes[i].name, 15, 30, modes[i].both ? 0xffffffff : 0xff000000, 1);
        check(modes[i].name, 40, 30, modes[i].b ? 0xffffffff : 0xff000000, 1);
        path->Release();
    }

    r1->CompareWithGeometry(r2, NULL, .25f, &relation); check_true("compare overlap", relation == D2D1_GEOMETRY_RELATION_OVERLAP);
    r1->CompareWithGeometry(r3, NULL, .25f, &relation); check_true("compare contains", relation == D2D1_GEOMETRY_RELATION_CONTAINS);
    r3->CompareWithGeometry(r1, NULL, .25f, &relation); check_true("compare contained", relation == D2D1_GEOMETRY_RELATION_IS_CONTAINED);
    r3->CompareWithGeometry(r2, NULL, .25f, &relation); check_true("compare disjoint", relation == D2D1_GEOMETRY_RELATION_DISJOINT);

    r1->ComputeLength(NULL, .25f, &v); near_to("length", v, 120, .01f);
    circle->ComputeLength(NULL, .01f, &v); near_to("length of a circle", v, 125.664f, .3f);
    r1->ComputePointAtLength(30, NULL, .25f, &p, &t);
    near_to("point at length x", p.x, 20, .01f); near_to("point at length y", p.y, 10, .01f); near_to("tangent", t.y, 1, .01f);

    r1->GetWidenedBounds(4, NULL, NULL, .25f, &bounds);
    near_to("widened left", bounds.left, -2, .01f); near_to("widened bottom", bounds.bottom, 42, .01f);
    circle->GetBounds(NULL, &bounds); near_to("circle left", bounds.left, 12, .01f); near_to("circle bottom", bounds.bottom, 52, .01f);
    rounded->GetBounds(NULL, &bounds); near_to("rounded top", bounds.top, 10, .01f); near_to("rounded right", bounds.right, 50, .01f);
    q.x = 11; q.y = 11; rounded->FillContainsPoint(q, NULL, .25f, &in); check_true("corner is out", !in);
    q.x = 30; q.y = 11; rounded->FillContainsPoint(q, NULL, .25f, &in); check_true("side is in", in);
    q.x = 32; q.y = 13; circle->StrokeContainsPoint(q, 4, NULL, NULL, .25f, &in); check_true("on the stroke", in);
    q.x = 32; q.y = 32; circle->StrokeContainsPoint(q, 4, NULL, NULL, .25f, &in); check_true("not on the stroke", !in);

    /* Dashes of 8, starting at the left. */
    f->CreateStrokeStyle(style, NULL, 0, &dashed);
    p.x = 4; p.y = 20; q.x = 60; q.y = 20;
    begin(0, 0, 0, 1); dc->DrawLine(p, q, solid(1, 0, 0, 1), 4, dashed); end();
    check("dash", 8, 20, 0xffff0000, 1); check("dash", 16, 20, 0xff000000, 1); check("dash", 24, 20, 0xffff0000, 1); check("dash", 8, 24, 0xff000000, 1);
    style.dashStyle = D2D1_DASH_STYLE_SOLID; style.startCap = style.endCap = D2D1_CAP_STYLE_ROUND; style.lineJoin = D2D1_LINE_JOIN_ROUND;
    f->CreateStrokeStyle(style, NULL, 0, &round);
    p.x = 20; q.x = 40;
    begin(0, 0, 0, 1); dc->DrawLine(p, q, solid(1, 0, 0, 1), 20, round); end();
    check("round cap", 13, 20, 0xffff0000, 1); check("round cap", 12, 12, 0xff000000, 1); check("round cap", 47, 20, 0xffff0000, 1);
    begin(0, 0, 0, 1); dc->DrawRectangle(rc(20, 20, 44, 44), solid(0, 1, 0, 1), 16, round); end();
    check("round join", 32, 14, 0xff00ff00, 1); check("round join", 13, 13, 0xff000000, 1); check("round join", 32, 32, 0xff000000, 1);

    /* A square of which the left and the bottom sides are not stroked. */
    path = path_of([](ID2D1GeometrySink *sink, void *, void *) {
        D2D1_POINT_2F start = {16, 16}, to[] = {{48, 16}, {48, 48}, {16, 48}, {16, 16}};
        sink->BeginFigure(start, D2D1_FIGURE_BEGIN_FILLED);
        sink->AddLines(to, 2);
        sink->SetSegmentFlags(D2D1_PATH_SEGMENT_FORCE_UNSTROKED);
        sink->AddLines(to + 2, 2);
        sink->EndFigure(D2D1_FIGURE_END_CLOSED);
        return S_OK;
    }, NULL, NULL);
    for (i = 0; i < 2; ++i)
    {
        begin(0, 0, 0, 1); dc->DrawGeometry(path, solid(0, 1, 0, 1), 4, i ? round : NULL); end();
        check("stroked side", 32, 16, 0xff00ff00, 1); check("stroked side", 48, 32, 0xff00ff00, 1);
        check("unstroked side", 32, 48, 0xff000000, 1); check("unstroked side", 16, 32, 0xff000000, 1);
    }
    begin(0, 0, 0, 1); dc->FillGeometry(path, solid(0, 0, 1, 1)); end();
    check("unstroked, filled", 20, 40, 0xff0000ff, 1);
    path->Release();
}

/* Direct3D's newer interfaces, which Paint.NET asks its device for. */
static void newer_interfaces(void)
{
    D3D11_RASTERIZER_DESC2 rd = {}, got;
    D3D11_TEXTURE2D_DESC td = {4, 4, 1, 1, DXGI_FORMAT_B8G8R8A8_UNORM, {1, 0}, D3D11_USAGE_DEFAULT, D3D11_BIND_RENDER_TARGET};
    const FLOAT red[4] = {1, 0, 0, 1};
    ID3D11RasterizerState2 *rs = NULL, *again = NULL;
    ID3D11DeviceContext4 *ctx = NULL;
    ID3D11DeviceContext3 *imm3 = NULL, *deferred = NULL;
    ID3D11CommandList *list = NULL;
    D3D11_MAPPED_SUBRESOURCE map;
    ID3D11Texture2D *t = NULL, *read = NULL;
    ID3D11RenderTargetView *rtv = NULL;
    ID3D11Device5 *dev = NULL;
    IDXGIDevice4 *dxgi4 = NULL;
    HANDLE event;

    check_true("ID3D11Device5", SUCCEEDED(d3d->QueryInterface(IID_ID3D11Device5, (void **)&dev)) && dev);
    if (!dev) return;
    check_true("IDXGIDevice4", SUCCEEDED(dev->QueryInterface(IID_IDXGIDevice4, (void **)&dxgi4)) && dxgi4);
    if (dxgi4)
    {
        IDXGIResource *res = NULL;
        DXGI_RECLAIM_RESOURCE_RESULTS result = (DXGI_RECLAIM_RESOURCE_RESULTS)9;
        tex->QueryInterface(IID_IDXGIResource, (void **)&res);
        check_true("offer and reclaim", res && SUCCEEDED(dxgi4->OfferResources1(1, &res, DXGI_OFFER_RESOURCE_PRIORITY_NORMAL, 0))
                && SUCCEEDED(dxgi4->ReclaimResources1(1, &res, &result)) && result == DXGI_RECLAIM_RESOURCE_RESULT_OK);
        if (res) res->Release();
        dxgi4->Release();
    }
    dev->GetImmediateContext3(&imm3);
    check_true("GetImmediateContext3", imm3 && (void *)imm3 == (void *)imm);
    check_true("ID3D11DeviceContext4", SUCCEEDED(imm->QueryInterface(IID_ID3D11DeviceContext4, (void **)&ctx)) && ctx);
    rd.FillMode = D3D11_FILL_SOLID; rd.CullMode = D3D11_CULL_BACK; rd.DepthClipEnable = TRUE; rd.DepthBias = 7;
    check_true("CreateRasterizerState2", SUCCEEDED(dev->CreateRasterizerState2(&rd, &rs)) && rs);
    if (rs)
    {
        rs->GetDesc2(&got);
        check_true("GetDesc2", got.DepthBias == 7 && got.CullMode == D3D11_CULL_BACK && !got.ConservativeRaster);
        dev->CreateRasterizerState2(&rd, &again);
        check_true("the same state twice", again == rs);
    }
    dev->CreateTexture2D(&td, NULL, &t);
    td.Usage = D3D11_USAGE_STAGING; td.BindFlags = 0; td.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    dev->CreateTexture2D(&td, NULL, &read);
    dev->CreateRenderTargetView((ID3D11Resource *)t, NULL, &rtv);
    check_true("CreateDeferredContext3", SUCCEEDED(dev->CreateDeferredContext3(0, &deferred)) && deferred);
    if (deferred && ctx && rtv && read)
    {
        deferred->ClearRenderTargetView(rtv, red);
        deferred->CopyResource((ID3D11Resource *)read, (ID3D11Resource *)t);
        check_true("FinishCommandList", SUCCEEDED(deferred->FinishCommandList(FALSE, &list)) && list);
        if (list) ctx->ExecuteCommandList(list, FALSE);
        event = CreateEventA(NULL, TRUE, FALSE, NULL);
        ctx->Flush1(D3D11_CONTEXT_TYPE_ALL, event);
        check_true("Flush1's event", WaitForSingleObject(event, 5000) == WAIT_OBJECT_0);
        CloseHandle(event);
        if (SUCCEEDED(ctx->Map((ID3D11Resource *)read, 0, D3D11_MAP_READ, 0, &map)))
        {
            check_true("what the deferred context drew", *(DWORD *)map.pData == 0xffff0000);
            ctx->Unmap((ID3D11Resource *)read, 0);
        }
        else check_true("Map", 0);
    }
    if (list) list->Release();
    if (deferred) deferred->Release();
    if (rtv) rtv->Release();
    if (read) read->Release();
    if (t) t->Release();
    if (again) again->Release();
    if (rs) rs->Release();
    if (ctx) ctx->Release();
    if (imm3) imm3->Release();
    dev->Release();
}

/* What a compiled shader says it needs, which Paint.NET asks of each of its own. */
static void shader_needs(void)
{
    static const struct { const char *profile; D3D_FEATURE_LEVEL level; } profiles[] =
    {
        {"ps_4_0", D3D_FEATURE_LEVEL_10_0}, {"ps_4_1", D3D_FEATURE_LEVEL_10_1}, {"ps_5_0", D3D_FEATURE_LEVEL_11_0},
    };
    static const GUID iid = {0x8d536ca1, 0x0cca, 0x4956, {0xa8, 0x37, 0x78, 0x69, 0x63, 0x75, 0x55, 0x84}};
    static const char code[] = "float4 main(float4 p : SV_POSITION) : SV_TARGET { return p; }";
    HRESULT (WINAPI *compile)(const void *, SIZE_T, const char *, const void *, void *, const char *, const char *, UINT, UINT, ID3D10Blob **, ID3D10Blob **);
    HRESULT (WINAPI *reflect)(const void *, SIZE_T, REFIID, void **);
    HMODULE compiler = LoadLibraryA("d3dcompiler_47.dll");
    unsigned int i;

    HRESULT (WINAPI *declare)(void) = (decltype(declare))GetProcAddress(GetModuleHandleA("dxgi.dll"), "DXGIDeclareAdapterRemovalSupport");
    check_true("removal of a card", declare && declare() == S_OK && declare() != S_OK);

    compile = (decltype(compile))GetProcAddress(compiler, "D3DCompile");
    reflect = (decltype(reflect))GetProcAddress(compiler, "D3DReflect");
    for (i = 0; i < sizeof(profiles) / sizeof(*profiles); ++i)
    {
        ID3D11ShaderReflection *reflection = NULL;
        D3D_FEATURE_LEVEL level = (D3D_FEATURE_LEVEL)0;
        ID3D10Blob *blob = NULL;

        compile(code, sizeof(code) - 1, NULL, NULL, NULL, "main", profiles[i].profile, 0, 0, &blob, NULL);
        if (blob) reflect(blob->GetBufferPointer(), blob->GetBufferSize(), iid, (void **)&reflection);
        check_true(profiles[i].profile, reflection && SUCCEEDED(reflection->GetMinFeatureLevel(&level))
                && level == profiles[i].level && !reflection->GetRequiresFlags());
        if (reflection) reflection->Release();
        if (blob) blob->Release();
    }
}

/* The pixels of a WIC bitmap that a program holds locked, and the colours a WIC
 * format is in: Paint.NET draws its background and makes its profiles so. */
static void wic_pixels(void)
{
    static const D2D1_BITMAP_PROPERTIES any = {{DXGI_FORMAT_UNKNOWN, D2D1_ALPHA_MODE_UNKNOWN}, 96, 96};
    static DWORD colours[8 * 8];
    IWICImagingFactory *wic = NULL;
    IWICBitmap *picture = NULL;
    IWICBitmapLock *lock = NULL;
    ID2D1Bitmap *shared = NULL;
    WICRect all = {0, 0, 8, 8};
    HRESULT hr;
    int i;

    CoInitializeEx(NULL, COINIT_MULTITHREADED);
    CoCreateInstance(CLSID_WICImagingFactory, NULL, CLSCTX_INPROC_SERVER, IID_IWICImagingFactory, (void **)&wic);
    check_true("WIC", wic != NULL);
    if (!wic) return;
    for (i = 0; i < 64; ++i) colours[i] = i % 8 < 4 ? 0xffff0000 : 0x80008000;
    wic->CreateBitmapFromMemory(8, 8, GUID_WICPixelFormat32bppPBGRA, 32, sizeof(colours), (BYTE *)colours, &picture);
    if (picture) picture->Lock(&all, WICBitmapLockRead, &lock);
    check_true("a lock", lock != NULL);
    if (lock)
    {
        hr = dc->CreateSharedBitmap(IID_IWICBitmapLock, lock, &any, &shared);
        check_true("a bitmap of a lock", SUCCEEDED(hr) && shared);
        lock->Release();
        if (shared)
        {
            D2D1_RECT_F to = rc(10, 10, 18, 18);
            begin(0, 0, 0, 0); dc->DrawBitmap(shared, &to, 1, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, NULL); end();
            check("locked pixels", 11, 12, 0xffff0000, 1); check("locked pixels", 16, 17, 0x80008000, 1);
            check("locked pixels", 19, 12, 0, 0);
            shared->Release();
        }
    }
    if (picture) picture->Release();

    /* The colour wheel's have more bits. */
    {
        static float deep[4 * 4 * 4];
        for (i = 0; i < 16; ++i) { deep[i * 4 + 2] = 1; deep[i * 4 + 3] = 1; }
        picture = NULL; lock = NULL; shared = NULL; all.Width = all.Height = 4;
        wic->CreateBitmapFromMemory(4, 4, GUID_WICPixelFormat128bppPRGBAFloat, 64, sizeof(deep), (BYTE *)deep, &picture);
        if (picture) picture->Lock(&all, WICBitmapLockRead, &lock);
        hr = lock ? dc->CreateSharedBitmap(IID_IWICBitmapLock, lock, &any, &shared) : E_FAIL;
        check_true("a bitmap of floats", SUCCEEDED(hr) && shared);
        if (shared)
        {
            D2D1_RECT_F to = rc(10, 10, 14, 14);
            begin(0, 0, 0, 0); dc->DrawBitmap(shared, &to, 1, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, NULL); end();
            check("floats", 12, 12, 0xff0000ff, 1);
            shared->Release();
        }
        if (lock) lock->Release();
        if (picture) picture->Release();
    }

    for (i = 0; i < 2; ++i)
    {
        IWICComponentInfo *component = NULL;
        IWICPixelFormatInfo *format = NULL;
        IWICColorContext *context = NULL;
        WICColorContextType type = WICColorContextUninitialized;
        BYTE profile[8192] = {0};
        UINT size = 0;

        wic->CreateComponentInfo(i ? GUID_WICPixelFormat128bppRGBAFloat : GUID_WICPixelFormat32bppPBGRA, &component);
        if (component) component->QueryInterface(IID_IWICPixelFormatInfo, (void **)&format);
        hr = format ? format->GetColorContext(&context) : E_FAIL;
        check_true(i ? "a linear format's colours" : "a format's colours", SUCCEEDED(hr) && context
                && SUCCEEDED(context->GetType(&type)) && type == WICColorContextProfile
                && SUCCEEDED(context->GetProfileBytes(sizeof(profile), profile, &size)) && size > 128
                && !memcmp(profile + 36, "acsp", 4) && (UINT)(profile[2] << 8 | profile[3]) == size
                /* the curve of a linear one has no points */
                && (i ? size < 1000 : size > 1000));
        if (context) context->Release();
        if (format) format->Release();
        if (component) component->Release();
    }
    wic->Release();
}

/* Drawing on a GDI device context goes over what it has, whichever interface
 * of the target begins it. */
static void device_contexts(void)
{
    D2D1_RENDER_TARGET_PROPERTIES desc = {D2D1_RENDER_TARGET_TYPE_DEFAULT, {DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_PREMULTIPLIED}};
    BITMAPINFO info = {{sizeof(BITMAPINFOHEADER), N, -N, 1, 32, BI_RGB}};
    RECT whole = {0, 0, N, N}, part = {16, 16, 48, 48};
    HDC hdc = CreateCompatibleDC(NULL);
    D2D1_COLOR_F blue = col(0, 0, 1, 1);
    ID2D1DCRenderTarget *rt;
    ID2D1DeviceContext *context;
    HBITMAP bitmap;
    HBRUSH red = CreateSolidBrush(RGB(255, 0, 0));
    DWORD *bits;
    int i;

    bitmap = CreateDIBSection(NULL, &info, DIB_RGB_COLORS, (void **)&bits, NULL, 0);
    SelectObject(hdc, bitmap);
    if (FAILED(factory->CreateDCRenderTarget(&desc, &rt))) { check_true("a target for a device context", 0); return; }
    check_true("its ID2D1DeviceContext", SUCCEEDED(rt->QueryInterface(IID_ID2D1DeviceContext, (void **)&context)));
    for (i = 0; i < 2; ++i)
    {
        ID2D1RenderTarget *drawn = i ? (ID2D1RenderTarget *)context : (ID2D1RenderTarget *)rt;
        ID2D1SolidColorBrush *brush;

        FillRect(hdc, &whole, red);
        check_true("BindDC", SUCCEEDED(rt->BindDC(hdc, &part)));
        drawn->BeginDraw();
        drawn->CreateSolidColorBrush(&blue, NULL, &brush);
        drawn->FillRectangle(rc(4, 4, 12, 12), brush);
        check_true("EndDraw", SUCCEEDED(drawn->EndDraw(NULL, NULL)));
        brush->Release();
        GdiFlush();
        check_true(i ? "begun by the context: what is drawn" : "what is drawn", (bits[24 * N + 24] & 0xffffff) == 0x0000ff);
        check_true(i ? "begun by the context: what was there" : "what was there", (bits[40 * N + 40] & 0xffffff) == 0xff0000);
        check_true("outside", (bits[4 * N + 4] & 0xffffff) == 0xff0000);
    }
    context->Release();
    rt->Release();
    DeleteDC(hdc);
    DeleteObject(bitmap);
    DeleteObject(red);
}

int main(void)
{
    HRESULT (WINAPI *create)(D2D1_FACTORY_TYPE, REFIID, const D2D1_FACTORY_OPTIONS *, void **);
    D2D1_BITMAP_PROPERTIES1 desc = {{DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_PREMULTIPLIED}, 96, 96, D2D1_BITMAP_OPTIONS_TARGET};
    D3D11_TEXTURE2D_DESC td = {N, N, 1, 1, DXGI_FORMAT_B8G8R8A8_UNORM, {1, 0}, D3D11_USAGE_DEFAULT,
            D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE};
    IDXGIDevice *dxgi;
    IDXGISurface *surface;
    HRESULT hr;

    setvbuf(stdout, NULL, _IONBF, 0);
    hr = D3D11CreateDevice(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, D3D11_CREATE_DEVICE_BGRA_SUPPORT, NULL, 0, D3D11_SDK_VERSION, &d3d, NULL, &imm);
    if (FAILED(hr)) { printf("BAD D3D11CreateDevice %#lx\nd2deffects: no device\n", hr); return 1; }
    d3d->CreateTexture2D(&td, NULL, &tex);
    td.Usage = D3D11_USAGE_STAGING; td.BindFlags = 0; td.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    d3d->CreateTexture2D(&td, NULL, &staging);
    d3d->QueryInterface(IID_IDXGIDevice, (void **)&dxgi);
    tex->QueryInterface(IID_IDXGISurface, (void **)&surface);

    create = (decltype(create))GetProcAddress(LoadLibraryA("d2d1.dll"), "D2D1CreateFactory");
    if (!create || FAILED(hr = create(D2D1_FACTORY_TYPE_SINGLE_THREADED, IID_ID2D1Factory1, NULL, (void **)&factory))
            || FAILED(hr = factory->CreateDevice(dxgi, &device))
            || FAILED(hr = device->CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE, &dc))
            || FAILED(hr = dc->CreateBitmapFromDxgiSurface(surface, &desc, &target)))
    {
        printf("BAD Direct2D %#lx\n", hr);
        return 1;
    }

    builtins();
    newer_effects();
    lifetimes();
    custom();
    list_while_drawing();
    lists_and_layers();
    gradients_and_masks();
    geometries();
    newer_interfaces();
    wic_pixels();
    device_contexts();
    shader_needs();
    printf("d2deffects: %d checks, %d bad\n", done, bad);
    return bad;
}
