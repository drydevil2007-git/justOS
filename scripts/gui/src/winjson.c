/* Windows's JSON classes (Windows.Data.Json), with which PowerToys' setup writes
 * its settings: texts are read and written back, and objects and arrays looked
 * into and changed. MinGW has no declarations of them, so the methods are called
 * by their place in the interfaces.
 *
 * Usage: winjson.exe
 */
#define COBJMACROS
#include <windows.h>
#include <stdio.h>
#include <math.h>

typedef void *JSTR;
static HRESULT (WINAPI *create)(const WCHAR *, UINT32, JSTR *);
static const WCHAR *(WINAPI *raw)(JSTR, UINT32 *);
static HRESULT (WINAPI *activate)(JSTR, void **);
static HRESULT (WINAPI *get_factory)(JSTR, const IID *, void **);
static int done, bad;

static const IID IID_value = {0xa3219ecb, 0xf0b3, 0x4dcd, {0xbe, 0xee, 0x19, 0xd4, 0x8c, 0xd3, 0xed, 0x1e}};
static const IID IID_object = {0x064e24dd, 0x29c2, 0x4f83, {0x9a, 0xc1, 0x9e, 0xe1, 0x15, 0x78, 0xbe, 0xb3}};
static const IID IID_array = {0x08c1ddb6, 0x0cbd, 0x4a9a, {0xb5, 0xd3, 0x2f, 0x85, 0x2d, 0xc3, 0x7e, 0x81}};
static const IID IID_defaults = {0xd960d2a2, 0xb7f0, 0x4f00, {0x8e, 0x44, 0xd8, 0x2c, 0xf4, 0x15, 0xea, 0x13}};
static const IID IID_value_statics = {0x5f6b544a, 0x2f53, 0x48e1, {0x91, 0xa3, 0xf7, 0x8b, 0x50, 0xa6, 0x34, 0x5c}};
static const IID IID_object_statics = {0x2289f159, 0x54de, 0x45d8, {0xab, 0xcc, 0x22, 0x60, 0x3f, 0xa0, 0x66, 0xa0}};
static const IID IID_map = {0xc9d9a725, 0x786b, 0x5113, {0xb4, 0xb7, 0x9b, 0x61, 0x76, 0x4c, 0x22, 0x0b}};
static const IID IID_pairs = {0xdfabb6e1, 0x0411, 0x5a8f, {0xaa, 0x87, 0x35, 0x4e, 0x71, 0x10, 0xf0, 0x99}};
static const IID IID_vector = {0xd44662bc, 0xdce3, 0x59a8, {0x92, 0x72, 0x4b, 0x21, 0x0f, 0x33, 0x90, 0x8b}};

/* The method after the six that all have. */
#define CALL(o, n, types, ...) ((HRESULT (WINAPI *) types)(*(void ***)(o))[6 + (n)])((o), __VA_ARGS__)
static void *as(void *o, const IID *iid) { void *p = NULL; IUnknown_QueryInterface((IUnknown *)o, iid, &p); return p; }
static void drop(void *o) { if (o) IUnknown_Release((IUnknown *)o); }
static JSTR S(const WCHAR *s) { JSTR h = NULL; create(s, lstrlenW(s), &h); return h; }

static void check(const char *what, int ok, HRESULT hr)
{
    ++done;
    if (ok) return;
    ++bad;
    printf("BAD %s (%#lx)\n", what, hr);
}

static void *value_statics, *object_statics;

/* What a text is written back as; NULL: it is to be refused. */
static void text(const WCHAR *in, const WCHAR *want, HRESULT error)
{
    void *value = NULL;
    JSTR out = NULL;
    HRESULT hr = CALL(value_statics, 0, (void *, JSTR, void **), S(in), &value);

    ++done;
    if (!want)
    {
        if (hr != error) { ++bad; printf("BAD %ls: %#lx, wanted %#lx\n", in, hr, error); }
        return;
    }
    if (hr == S_OK) hr = CALL(value, 1, (void *, JSTR *), &out);
    if (hr != S_OK || lstrcmpW(raw(out, NULL), want)) { ++bad; printf("BAD %ls: %#lx %ls\n", in, hr, hr ? L"" : raw(out, NULL)); }
    drop(value);
}

int main(void)
{
    HMODULE combase = LoadLibraryA("combase.dll");
    void *object = NULL, *inner = NULL, *value = NULL, *map, *pairs, *defaults, *array = NULL, *vector, *it = NULL, *pair = NULL;
    JSTR s = NULL;
    HRESULT hr;
    double d = 0;
    unsigned char b = 9;
    UINT32 n = 0;

    setvbuf(stdout, NULL, _IONBF, 0);
    create = (void *)GetProcAddress(combase, "WindowsCreateString");
    raw = (void *)GetProcAddress(combase, "WindowsGetStringRawBuffer");
    activate = (void *)GetProcAddress(combase, "RoActivateInstance");
    get_factory = (void *)GetProcAddress(combase, "RoGetActivationFactory");
    ((HRESULT (WINAPI *)(int))GetProcAddress(combase, "RoInitialize"))(1);

    hr = get_factory(S(L"Windows.Data.Json.JsonValue"), &IID_value_statics, &value_statics); check("value factory", hr == S_OK, hr);
    hr = get_factory(S(L"Windows.Data.Json.JsonObject"), &IID_object_statics, &object_statics); check("object factory", hr == S_OK, hr);
    if (!value_statics || !object_statics) { printf("winjson: nothing\n"); return 1; }

    text(L" { \"a\" : [ 1, 2.5, -3e2, true, null ], \"b\\u0041\\n\" : { } } ", L"{\"a\":[1,2.5,-300,true,null],\"bA\\n\":{}}", 0);
    text(L"\"\\\"\\\\\\/\"", L"\"\\\"\\\\/\"", 0);
    text(L"{\"x\":1,\"x\":2}", L"{\"x\":2}", 0);
    text(L"0.1", L"0.1", 0);
    text(L"", NULL, 0x83750007); text(L"{\"a\" 1}", NULL, 0x83750007); text(L"[1,]", NULL, 0x83750007);
    text(L"01", NULL, 0x83750008); text(L"nul", NULL, 0x83750007); text(L"\"a", NULL, 0x83750007);

    hr = activate(S(L"Windows.Data.Json.JsonObject"), &value); check("activate", hr == S_OK && value, hr);
    object = as(value, &IID_object); drop(value); check("IJsonObject", !!object, 0);
    map = as(object, &IID_map); check("IMap", !!map, 0);
    pairs = as(object, &IID_pairs); check("IIterable", !!pairs, 0);
    defaults = as(object, &IID_defaults); check("defaults", !!defaults, 0);
    check("not an array", !as(object, &IID_array), 0);

    CALL(value_statics, 4, (void *, JSTR, void **), S(L"info"), &value);
    hr = CALL(object, 1, (void *, JSTR, void *), S(L"logLevel"), value); check("SetNamedValue", hr == S_OK, hr); drop(value);
    CALL(value_statics, 3, (void *, double, void **), 4.5, &value);
    CALL(object, 1, (void *, JSTR, void *), S(L"n"), value); drop(value);
    hr = CALL(object, 4, (void *, JSTR, JSTR *), S(L"logLevel"), &s); check("GetNamedString", hr == S_OK && !lstrcmpW(raw(s, NULL), L"info"), hr);
    hr = CALL(object, 5, (void *, JSTR, double *), S(L"n"), &d); check("GetNamedNumber", hr == S_OK && d == 4.5, hr);
    hr = CALL(object, 5, (void *, JSTR, double *), S(L"logLevel"), &d); check("of another type", hr == 0x8000000e, hr);
    hr = CALL(object, 5, (void *, JSTR, double *), S(L"none"), &d); check("missing", hr == 0x83750009, hr);
    hr = CALL(defaults, 4, (void *, JSTR, double, double *), S(L"none"), 7.0, &d); check("default", hr == S_OK && d == 7, hr);
    hr = CALL(map, 2, (void *, JSTR, unsigned char *), S(L"n"), &b); check("HasKey", hr == S_OK && b == 1, hr);
    hr = CALL(map, 5, (void *, JSTR), S(L"n")); check("Remove", hr == S_OK, hr);
    hr = CALL(map, 1, (void *, UINT32 *), &n); check("Size", hr == S_OK && n == 1, hr);

    hr = CALL(object_statics, 0, (void *, JSTR, void **), S(L"{\"list\":[10,20,30]}"), &inner); check("Parse", hr == S_OK, hr);
    CALL(object, 1, (void *, JSTR, void *), S(L"inner"), value = as(inner, &IID_value)); drop(value);
    hr = CALL(inner, 3, (void *, JSTR, void **), S(L"list"), &array); check("GetNamedArray", hr == S_OK, hr);
    hr = CALL(array, 3, (void *, UINT32, double *), 1, &d); check("GetNumberAt", hr == S_OK && d == 20, hr);
    vector = as(array, &IID_vector); check("IVector", !!vector, 0);
    hr = CALL(vector, 6, (void *, UINT32), 0); check("RemoveAt", hr == S_OK, hr);
    value = as(object, &IID_value);
    CALL(value, 1, (void *, JSTR *), &s); check("all", !lstrcmpW(raw(s, NULL), L"{\"logLevel\":\"info\",\"inner\":{\"list\":[20,30]}}"), 0);
    drop(value);

    CALL(pairs, 0, (void *, void **), &it);
    hr = CALL(it, 2, (void *, unsigned char *), &b); check("MoveNext", hr == S_OK && b == 1, hr);
    hr = CALL(it, 0, (void *, void **), &pair); check("Current", hr == S_OK, hr);
    CALL(pair, 0, (void *, JSTR *), &s); check("Key", !lstrcmpW(raw(s, NULL), L"inner"), 0);
    CALL(it, 2, (void *, unsigned char *), &b); check("the end", b == 0, 0);
    hr = CALL(object_statics, 0, (void *, JSTR, void **), S(L"[1]"), &value); check("an array is no object", hr == 0x83750007, hr);

    drop(pair); drop(it); drop(vector); drop(array); drop(inner); drop(map); drop(pairs); drop(defaults);
    check("released", IUnknown_Release((IUnknown *)object) == 0, 0);
    printf("winjson: %d checks, %d bad\n", done, bad);
    return bad;
}
