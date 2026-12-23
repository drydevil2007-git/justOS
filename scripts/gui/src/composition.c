/* A window with no picture of its own: what it shows is a tree of visuals, of
 * DirectComposition above and of Windows.UI.Composition below, with swap
 * chains, surfaces and colours in them. The answers are checked here and the
 * picture in the test's screenshots:
 *
 *   above:  red square | half-size green square | left half of a blue square |
 *           the red square at half opacity | magenta circle
 *   below:  yellow square (stretched) | cyan square | white bar (uniform) |
 *           a tilted cyan square with a red one in it
 *   right:  a violet strip as high as the window, on its edge
 *
 * After a while the first square turns orange, by its swap chain's present
 * alone, and the window gets larger: the strip follows its edge.
 *
 * x86_64-w64-mingw32-gcc -O2 -o composition.exe composition.c -ld3d11 -ldxgi -lole32 -lgdi32 -luuid */
#define COBJMACROS
#include <initguid.h>
#include <windows.h>
#include <d3d11.h>
#include <dxgi1_3.h>
#include <stdio.h>
#include <string.h>

static int checks, bad;

static void ok(int cond, const char *what)
{
    checks++;
    if (!cond) { bad++; printf("dc: BAD %s\n", what); }
}

static void hr_ok(HRESULT hr, const char *what)
{
    checks++;
    if (FAILED(hr)) { bad++; printf("dc: BAD %s: %#lx\n", what, hr); }
}

/* the methods by their place, as programs built with Microsoft's headers call them */
#define VTBL(p) (*(void ***)(p))
#define CALL0(p, n) ((HRESULT (WINAPI *)(void *))VTBL(p)[n])(p)
#define CALLP(p, n, a) ((HRESULT (WINAPI *)(void *, void *))VTBL(p)[n])(p, (void *)(a))
#define CALLF(p, n, a) ((HRESULT (WINAPI *)(void *, float))VTBL(p)[n])(p, a)
#define RELEASE(p) ((ULONG (WINAPI *)(void *))VTBL(p)[2])(p)

DEFINE_GUID(iid_desktop_device, 0x5f4633fe, 0x1e08, 0x4cb8, 0x8c, 0x75, 0xce, 0x24, 0x33, 0x3f, 0x56, 0x02);
DEFINE_GUID(iid_dcomp_device, 0xc37ea93a, 0xe7aa, 0x450d, 0xb1, 0x6f, 0x97, 0x46, 0xcb, 0x04, 0x07, 0xf3);
DEFINE_GUID(iid_visual3, 0x2775f462, 0xb6c1, 0x4015, 0xb0, 0xbe, 0xb3, 0xe7, 0xd6, 0xa4, 0x97, 0x6d);
DEFINE_GUID(iid_controller, 0x2d75f35a, 0x70a7, 0x4395, 0xba, 0x2d, 0xce, 0xf0, 0xb1, 0x83, 0x99, 0xf9);
DEFINE_GUID(iid_interop, 0x25297d5c, 0x3ad4, 0x4c9c, 0xb5, 0xcf, 0xe3, 0x6a, 0x38, 0x51, 0x23, 0x30);
DEFINE_GUID(iid_desktop_interop, 0x29e691fa, 0x4567, 0x4dca, 0xb3, 0x19, 0xd0, 0xf2, 0x07, 0xeb, 0x68, 0x07);
DEFINE_GUID(iid_target, 0xa1bea8ba, 0xd726, 0x4663, 0x81, 0x29, 0x6b, 0x5e, 0x79, 0x27, 0xff, 0xa6);
DEFINE_GUID(iid_visual, 0x117e202d, 0xa859, 0x4c89, 0x87, 0x3b, 0xc2, 0xaa, 0x56, 0x67, 0x88, 0xe3);
DEFINE_GUID(iid_visual2, 0x3052b611, 0x56c3, 0x4c3e, 0x8b, 0xf3, 0xf6, 0xe1, 0xad, 0x47, 0x3f, 0x06);
DEFINE_GUID(iid_compositor5, 0x48ea31ad, 0x7fcd, 0x4076, 0xa7, 0x9c, 0x90, 0xcc, 0x4b, 0x85, 0x2c, 0x9b);
DEFINE_GUID(iid_container, 0x02f6bc74, 0xed20, 0x4773, 0xaf, 0xe6, 0xd4, 0x9b, 0x4a, 0x93, 0xdb, 0x32);
DEFINE_GUID(iid_brush, 0xab0d7608, 0x30c0, 0x40e9, 0xb5, 0x68, 0xb6, 0x0a, 0x6b, 0xd1, 0xfb, 0x46);

static ID3D11Device *device;
static ID3D11DeviceContext *context;
static IDXGIFactory2 *factory;

static void fill(IDXGISwapChain1 *chain, float r, float g, float b)
{
    float color[4] = {r, g, b, 1.0f};
    ID3D11RenderTargetView *view;
    ID3D11Texture2D *texture;

    hr_ok(IDXGISwapChain1_GetBuffer(chain, 0, &IID_ID3D11Texture2D, (void **)&texture), "a chain's buffer");
    hr_ok(ID3D11Device_CreateRenderTargetView(device, (ID3D11Resource *)texture, NULL, &view), "a view of the buffer");
    ID3D11DeviceContext_ClearRenderTargetView(context, view, color);
    ID3D11RenderTargetView_Release(view);
    ID3D11Texture2D_Release(texture);
    hr_ok(IDXGISwapChain1_Present(chain, 0, 0), "a chain's present");
}

static IDXGISwapChain1 *chain(UINT width, UINT height, float r, float g, float b)
{
    DXGI_SWAP_CHAIN_DESC1 desc = {width, height, DXGI_FORMAT_B8G8R8A8_UNORM, FALSE, {1, 0}, DXGI_USAGE_RENDER_TARGET_OUTPUT,
            2, DXGI_SCALING_STRETCH, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_ALPHA_MODE_PREMULTIPLIED};
    IDXGISwapChain1 *ret = NULL;

    hr_ok(IDXGIFactory2_CreateSwapChainForComposition(factory, (IUnknown *)device, &desc, NULL, &ret), "a chain for composition");
    if (ret) fill(ret, r, g, b);
    return ret;
}

/* IDCompositionVisual's */
enum { OFFSET_X = 4, OFFSET_Y = 6, TRANSFORM = 8, EFFECT = 10, CLIP = 14, CONTENT = 15, ADD = 16, REMOVE = 17 };

static void *dcomp, *root;

static void *add_visual(float x, float y, void *content)
{
    void *visual = NULL;

    hr_ok(CALLP(dcomp, 6, &visual), "a visual");
    hr_ok(CALLF(visual, OFFSET_X, x), "its offset across");
    hr_ok(CALLF(visual, OFFSET_Y, y), "its offset down");
    if (content) hr_ok(CALLP(visual, CONTENT, content), "its content");
    hr_ok(((HRESULT (WINAPI *)(void *, void *, BOOL, void *))VTBL(root)[ADD])(root, visual, FALSE, NULL), "a child");
    return visual;
}

static void *begin(void *surface, const GUID *iid, POINT *offset)
{
    void *out = NULL;

    hr_ok(((HRESULT (WINAPI *)(void *, const RECT *, const GUID *, void **, POINT *))VTBL(surface)[3])
            (surface, NULL, iid, &out, offset), "drawing on a surface");
    return out;
}

static void directcomposition(HWND hwnd, IDXGISwapChain1 *red)
{
    HRESULT (WINAPI *create2)(IUnknown *, REFIID, void **) =
            (void *)GetProcAddress(LoadLibraryW(L"dcomp.dll"), "DCompositionCreateDevice2");
    HRESULT (WINAPI *create1)(IDXGIDevice *, REFIID, void **) =
            (void *)GetProcAddress(LoadLibraryW(L"dcomp.dll"), "DCompositionCreateDevice");
    float half[6] = {0.5f, 0.0f, 0.0f, 0.5f, 25.0f, 25.0f}, left[4] = {0.0f, 0.0f, 50.0f, 100.0f};
    void *target, *visual, *other, *surface, *group, *first;
    IDXGIDevice *dxgi_device;
    POINT offset;

    ID3D11Device_QueryInterface(device, &IID_IDXGIDevice, (void **)&dxgi_device);
    hr_ok(create1(dxgi_device, &iid_dcomp_device, &first), "the first device");
    RELEASE(first);
    hr_ok(create2((IUnknown *)dxgi_device, &iid_desktop_device, &dcomp), "the second device");
    hr_ok(((HRESULT (WINAPI *)(void *, HWND, BOOL, void **))VTBL(dcomp)[24])(dcomp, hwnd, FALSE, &target), "the window's target");
    ok(((HRESULT (WINAPI *)(void *, HWND, BOOL, void **))VTBL(dcomp)[24])(dcomp, hwnd, FALSE, &other)
            == (HRESULT)0x88980800, "one target below the children");
    hr_ok(CALLP(dcomp, 6, &root), "the root");
    hr_ok(CALLP(target, 3, root), "the target's root");
    hr_ok(((HRESULT (WINAPI *)(void *, REFIID, void **))VTBL(root)[0])(root, &iid_visual3, &other), "a visual is of the third version");
    RELEASE(other);

    visual = add_visual(20, 20, red);
    ok(((HRESULT (WINAPI *)(void *, void *, BOOL, void *))VTBL(root)[ADD])(root, visual, FALSE, NULL) == E_INVALIDARG,
            "a child is not added twice");

    /* a surface drawn with Direct3D, at half its size */
    hr_ok(((HRESULT (WINAPI *)(void *, UINT, UINT, DXGI_FORMAT, DXGI_ALPHA_MODE, void **))VTBL(dcomp)[8])
            (dcomp, 100, 100, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ALPHA_MODE_IGNORE, &surface), "a surface");
    {
        ID3D11Texture2D *texture = begin(surface, &IID_ID3D11Texture2D, &offset);
        float green[4] = {0.0f, 1.0f, 0.0f, 1.0f};
        ID3D11RenderTargetView *view = NULL;

        if (texture)
        {
            hr_ok(ID3D11Device_CreateRenderTargetView(device, (ID3D11Resource *)texture, NULL, &view), "a view of the surface");
            ID3D11DeviceContext_ClearRenderTargetView(context, view, green);
            ID3D11RenderTargetView_Release(view);
            ID3D11Texture2D_Release(texture);
        }
        hr_ok(CALL0(surface, 4), "the end of the drawing");
        ok(FAILED(CALL0(surface, 4)), "it ends once");
    }
    visual = add_visual(140, 20, surface);
    hr_ok(CALLP(visual, TRANSFORM, half), "a matrix");

    visual = add_visual(260, 20, chain(100, 100, 0.0f, 0.0f, 1.0f));
    hr_ok(CALLP(visual, CLIP, left), "a clip");

    visual = add_visual(380, 20, red);
    hr_ok(CALLP(dcomp, 21, &group), "a group of effects");
    hr_ok(CALLF(group, 4, 0.5f), "its opacity");
    hr_ok(CALLP(visual, EFFECT, group), "a visual's effect");

    /* removed again: nothing of it is seen */
    visual = add_visual(500, 20, red);
    hr_ok(CALLP(root, REMOVE, visual), "a child's removal");
    ok(CALLP(root, REMOVE, visual) == E_INVALIDARG, "it is removed once");
    hr_ok(CALL0(dcomp, 3), "the commit");
}

/* Windows.UI.Composition */

typedef void *hstring;
typedef struct { float x, y; } vector2;
typedef struct { float x, y, z; } vector3;
typedef struct { BYTE a, r, g, b; } color_t;

static int needed;

static HRESULT WINAPI handler_QueryInterface(void *iface, REFIID iid, void **out) { *out = iface; return S_OK; }
static ULONG WINAPI handler_AddRef(void *iface) { return 2; }
static ULONG WINAPI handler_Release(void *iface) { return 1; }
static HRESULT WINAPI handler_Invoke(void *iface, void *sender, void *args) { needed++; return S_OK; }
static void *handler_vtbl[] = {handler_QueryInterface, handler_AddRef, handler_Release, handler_Invoke};
static void *handler = handler_vtbl;

static void *query(void *object, const GUID *iid, const char *what)
{
    void *out = NULL;

    hr_ok(((HRESULT (WINAPI *)(void *, REFIID, void **))VTBL(object)[0])(object, iid, &out), what);
    return out;
}

static void *sprite(void *compositor, float x, float y, void *brush, void *children)
{
    vector3 offset = {x, y, 0.0f};
    vector2 size = {100.0f, 100.0f}, got = {0};
    void *ret = NULL, *visual, *base;

    hr_ok(CALLP(compositor, 22, &ret), "a sprite");
    visual = query(ret, &iid_visual, "a sprite is a visual");
    hr_ok(((HRESULT (WINAPI *)(void *, vector3))VTBL(visual)[21])(visual, offset), "its offset");
    hr_ok(((HRESULT (WINAPI *)(void *, vector2))VTBL(visual)[36])(visual, size), "its size");
    hr_ok(CALLP(visual, 35, &got), "its size again");
    ok(got.x == 100.0f && got.y == 100.0f, "the size it was given");
    base = query(brush, &iid_brush, "a brush");
    hr_ok(CALLP(ret, 7, base), "its brush");
    hr_ok(CALLP(children, 9, visual), "it on top");
    return ret;
}

static void *surface_brush(void *compositor, void *interop, void *swapchain, int stretch)
{
    void *surface = NULL, *brush = NULL;

    hr_ok(((HRESULT (WINAPI *)(void *, void *, void **))VTBL(interop)[4])(interop, swapchain, &surface), "a chain's surface");
    hr_ok(((HRESULT (WINAPI *)(void *, void *, void **))VTBL(compositor)[24])(compositor, surface, &brush), "a brush of it");
    hr_ok(((HRESULT (WINAPI *)(void *, int))VTBL(brush)[11])(brush, stretch), "how it is stretched");
    return brush;
}

static void windows_ui_composition(HWND hwnd)
{
    HMODULE combase = LoadLibraryW(L"combase.dll");
    HRESULT (WINAPI *init)(int) = (void *)GetProcAddress(combase, "RoInitialize");
    HRESULT (WINAPI *activate)(hstring, void **) = (void *)GetProcAddress(combase, "RoActivateInstance");
    HRESULT (WINAPI *create_string)(const WCHAR *, UINT32, hstring *) = (void *)GetProcAddress(combase, "WindowsCreateString");
    const WCHAR *(WINAPI *string_buffer)(hstring, UINT32 *) = (void *)GetProcAddress(combase, "WindowsGetStringRawBuffer");
    static const WCHAR name[] = L"Windows.UI.Composition.Core.CompositorController";
    void *controller = NULL, *compositor = NULL, *interop, *desktop, *target = NULL, *base, *top = NULL, *container, *children;
    void *brush = NULL, *visual, *inner, *strip, *five, *action = NULL;
    float rate = 0.0f;
    color_t cyan = {255, 0, 255, 255}, red = {255, 255, 0, 0}, violet = {255, 128, 0, 255};
    vector2 got = {0};
    vector3 center = {50.0f, 50.0f, 0.0f};
    hstring s;
    INT64 token = 0;
    INT32 count = 0;

    init(0);
    create_string(name, lstrlenW(name), &s);
    hr_ok(activate(s, &controller), "the controller");
    if (!controller) return;
    query(controller, &iid_controller, "the controller's interface");
    hr_ok(CALLP(controller, 6, &compositor), "its compositor");
    hr_ok(((HRESULT (WINAPI *)(void *, void *, INT64 *))VTBL(controller)[9])(controller, &handler, &token), "to be told of changes");
    ok(token != 0, "a token");
    interop = query(compositor, &iid_interop, "for swap chains");
    desktop = query(compositor, &iid_desktop_interop, "for windows");
    hr_ok(((HRESULT (WINAPI *)(void *, HWND, BOOL, void **))VTBL(desktop)[3])(desktop, hwnd, TRUE, &target), "a target of the window");
    hr_ok(CALLP(target, 4, &s), "the target's class");
    ok(!lstrcmpW(string_buffer(s, NULL), L"Windows.UI.Composition.Desktop.DesktopWindowTarget"), "the target's class by name");
    base = query(target, &iid_target, "the target's base");
    hr_ok(CALLP(compositor, 9, &top), "a container");
    ok(!needed, "nothing to commit yet");
    hr_ok(CALLP(base, 7, query(top, &iid_visual, "a container is a visual")), "the target's root");
    ok(needed == 1, "a change to commit");
    container = query(top, &iid_container, "a container's interface");
    hr_ok(CALLP(container, 6, &children), "its children");

    sprite(compositor, 20, 220, surface_brush(compositor, interop, chain(50, 100, 1.0f, 1.0f, 0.0f), 1), children);
    hr_ok(((HRESULT (WINAPI *)(void *, color_t, void **))VTBL(compositor)[8])(compositor, cyan, &brush), "a colour");
    sprite(compositor, 140, 220, brush, children);
    sprite(compositor, 260, 220, surface_brush(compositor, interop, chain(50, 100, 1.0f, 1.0f, 1.0f), 2), children);
    visual = query(sprite(compositor, 380, 220, brush, children), &iid_visual, "a visual to turn");
    hr_ok(((HRESULT (WINAPI *)(void *, vector3))VTBL(visual)[13])(visual, center), "its centre");
    hr_ok(CALLF(visual, 30, 30.0f), "its angle");
    hr_ok(CALLP(query(visual, &iid_container, "it has children"), 6, &inner), "its children");
    hr_ok(((HRESULT (WINAPI *)(void *, color_t, void **))VTBL(compositor)[8])(compositor, red, &brush), "another colour");
    visual = query(sprite(compositor, 30, 30, brush, inner), &iid_visual, "the visual in it");
    hr_ok(((HRESULT (WINAPI *)(void *, vector2))VTBL(visual)[36])(visual, (vector2){40.0f, 40.0f}), "its smaller size");
    hr_ok(CALLP(children, 6, &count), "how many");
    ok(count == 4, "four children");
    strip = query(top, &iid_visual2, "a visual's second interface");
    hr_ok(((HRESULT (WINAPI *)(void *, vector2))VTBL(strip)[11])(strip, (vector2){1.0f, 1.0f}), "as large as the window");
    hr_ok(((HRESULT (WINAPI *)(void *, color_t, void **))VTBL(compositor)[8])(compositor, violet, &brush), "the strip's colour");
    strip = query(sprite(compositor, -20, 0, brush, children), &iid_visual, "the strip");
    hr_ok(((HRESULT (WINAPI *)(void *, vector2))VTBL(strip)[36])(strip, (vector2){20.0f, 0.0f}), "its width");
    strip = query(strip, &iid_visual2, "the strip's second interface");
    hr_ok(((HRESULT (WINAPI *)(void *, vector2))VTBL(strip)[11])(strip, (vector2){0.0f, 1.0f}), "its parent's height");
    hr_ok(CALLP(strip, 10, &got), "that again");
    ok(got.x == 0.0f && got.y == 1.0f, "the relative size it was given");
    hr_ok(((HRESULT (WINAPI *)(void *, vector3))VTBL(strip)[9])(strip, (vector3){1.0f, 0.0f, 0.0f}), "its parent's right edge");
    base = visual;
    hr_ok(CALLP(strip, 6, &base), "whose transform it takes");
    ok(!base, "its parent's");
    ok(needed == 1, "one commit for all of them");
    hr_ok(CALL0(controller, 7), "the controller's commit");
    five = query(compositor, &iid_compositor5, "the compositor's fifth interface");
    hr_ok(CALLP(five, 8, &rate), "how fast animations go");
    ok(rate == 1.0f, "as they are made");
    hr_ok(CALLP(five, 25, &action), "a commit that is waited for");
    hr_ok(CALL0(action, 8), "how it went");
    RELEASE(action);
    hr_ok(CALLF(visual, 23, 1.0f), "an opacity");
    ok(needed == 2, "the next change");
    hr_ok(CALL0(controller, 7), "the next commit");
}

int main(void)
{
    D3D_FEATURE_LEVEL level;
    IDXGISwapChain1 *red;
    RECT rect = {0, 0, 620, 340};
    WNDCLASSW class = {0};
    DWORD start;
    BOOL turned = FALSE;
    HWND hwnd;
    MSG msg;

    setvbuf(stdout, NULL, _IONBF, 0);
    CoInitializeEx(NULL, COINIT_APARTMENTTHREADED);
    class.lpfnWndProc = DefWindowProcW;
    class.hInstance = GetModuleHandleW(NULL);
    class.lpszClassName = L"composition";
    RegisterClassW(&class);
    AdjustWindowRect(&rect, WS_OVERLAPPEDWINDOW, FALSE);
    hwnd = CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP, L"composition", L"Composition", WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            100, 60, rect.right - rect.left, rect.bottom - rect.top, NULL, NULL, class.hInstance, NULL);
    hr_ok(D3D11CreateDevice(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, D3D11_CREATE_DEVICE_BGRA_SUPPORT, NULL, 0,
            D3D11_SDK_VERSION, &device, &level, &context), "Direct3D");
    hr_ok(CreateDXGIFactory1(&IID_IDXGIFactory2, (void **)&factory), "DXGI");
    if (!device || !factory || !(red = chain(100, 100, 1.0f, 0.0f, 0.0f))) goto done;

    directcomposition(hwnd, red);
    windows_ui_composition(hwnd);
done:
    printf("dc: %d checks, %d bad\n", checks, bad);
    start = GetTickCount();
    while (device && factory && GetTickCount() - start < 90000)
    {
        while (PeekMessageW(&msg, NULL, 0, 0, PM_REMOVE)) DispatchMessageW(&msg);
        if (!turned && GetTickCount() - start > 45000)
        {
            fill(red, 1.0f, 0.5f, 0.0f);
            SetWindowPos(hwnd, NULL, 0, 0, rect.right - rect.left + 80, rect.bottom - rect.top + 40,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
            turned = TRUE;
            printf("dc: turned, %d bad\n", bad);
        }
        Sleep(20);
    }
    return 0;
}
