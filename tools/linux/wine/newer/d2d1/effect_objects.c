/*
 * Objects used by Direct2D effects: colour contexts, resource textures,
 * and the sink that draws a command list used as an image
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

#include "d2d1_private.h"
#include <float.h>
#include "wincodec.h"

WINE_DEFAULT_DEBUG_CHANNEL(d2d);

static const D2D1_MATRIX_3X2_F identity = {{{1.0f, 0.0f, 0.0f, 1.0f, 0.0f, 0.0f}}};

/* Colour contexts. */

struct d2d_color_context
{
    ID2D1ColorContext1 ID2D1ColorContext1_iface;
    LONG refcount;

    ID2D1Factory *factory;
    D2D1_COLOR_CONTEXT_TYPE type;
    D2D1_COLOR_SPACE space;
    DXGI_COLOR_SPACE_TYPE dxgi_space;
    D2D1_SIMPLE_COLOR_PROFILE simple;
    BYTE *profile;
    UINT32 profile_size;
};

static inline struct d2d_color_context *impl_from_ID2D1ColorContext1(ID2D1ColorContext1 *iface)
{
    return CONTAINING_RECORD(iface, struct d2d_color_context, ID2D1ColorContext1_iface);
}

static HRESULT STDMETHODCALLTYPE d2d_color_context_QueryInterface(ID2D1ColorContext1 *iface, REFIID iid, void **out)
{
    TRACE("iface %p, iid %s, out %p.\n", iface, debugstr_guid(iid), out);

    if (IsEqualGUID(iid, &IID_ID2D1ColorContext1)
            || IsEqualGUID(iid, &IID_ID2D1ColorContext)
            || IsEqualGUID(iid, &IID_ID2D1Resource)
            || IsEqualGUID(iid, &IID_IUnknown))
    {
        ID2D1ColorContext1_AddRef(iface);
        *out = iface;
        return S_OK;
    }

    WARN("%s not implemented, returning E_NOINTERFACE.\n", debugstr_guid(iid));
    *out = NULL;
    return E_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE d2d_color_context_AddRef(ID2D1ColorContext1 *iface)
{
    struct d2d_color_context *context = impl_from_ID2D1ColorContext1(iface);
    ULONG refcount = InterlockedIncrement(&context->refcount);

    TRACE("%p increasing refcount to %lu.\n", iface, refcount);
    return refcount;
}

static ULONG STDMETHODCALLTYPE d2d_color_context_Release(ID2D1ColorContext1 *iface)
{
    struct d2d_color_context *context = impl_from_ID2D1ColorContext1(iface);
    ULONG refcount = InterlockedDecrement(&context->refcount);

    TRACE("%p decreasing refcount to %lu.\n", iface, refcount);
    if (!refcount)
    {
        ID2D1Factory_Release(context->factory);
        free(context->profile);
        free(context);
    }
    return refcount;
}

static void STDMETHODCALLTYPE d2d_color_context_GetFactory(ID2D1ColorContext1 *iface, ID2D1Factory **factory)
{
    struct d2d_color_context *context = impl_from_ID2D1ColorContext1(iface);

    TRACE("iface %p, factory %p.\n", iface, factory);
    ID2D1Factory_AddRef(*factory = context->factory);
}

static D2D1_COLOR_SPACE STDMETHODCALLTYPE d2d_color_context_GetColorSpace(ID2D1ColorContext1 *iface)
{
    TRACE("iface %p.\n", iface);
    return impl_from_ID2D1ColorContext1(iface)->space;
}

static UINT32 STDMETHODCALLTYPE d2d_color_context_GetProfileSize(ID2D1ColorContext1 *iface)
{
    TRACE("iface %p.\n", iface);
    return impl_from_ID2D1ColorContext1(iface)->profile_size;
}

static HRESULT STDMETHODCALLTYPE d2d_color_context_GetProfile(ID2D1ColorContext1 *iface, BYTE *profile, UINT32 size)
{
    struct d2d_color_context *context = impl_from_ID2D1ColorContext1(iface);

    TRACE("iface %p, profile %p, size %u.\n", iface, profile, size);
    if (size < context->profile_size) return D2DERR_INSUFFICIENT_BUFFER;
    if (context->profile_size) memcpy(profile, context->profile, context->profile_size);
    return S_OK;
}

static D2D1_COLOR_CONTEXT_TYPE STDMETHODCALLTYPE d2d_color_context_GetColorContextType(ID2D1ColorContext1 *iface)
{
    TRACE("iface %p.\n", iface);
    return impl_from_ID2D1ColorContext1(iface)->type;
}

static DXGI_COLOR_SPACE_TYPE STDMETHODCALLTYPE d2d_color_context_GetDXGIColorSpace(ID2D1ColorContext1 *iface)
{
    TRACE("iface %p.\n", iface);
    return impl_from_ID2D1ColorContext1(iface)->dxgi_space;
}

static HRESULT STDMETHODCALLTYPE d2d_color_context_GetSimpleColorProfile(ID2D1ColorContext1 *iface,
        D2D1_SIMPLE_COLOR_PROFILE *profile)
{
    struct d2d_color_context *context = impl_from_ID2D1ColorContext1(iface);

    TRACE("iface %p, profile %p.\n", iface, profile);
    if (context->type != D2D1_COLOR_CONTEXT_TYPE_SIMPLE) return E_INVALIDARG;
    *profile = context->simple;
    return S_OK;
}

static const ID2D1ColorContext1Vtbl d2d_color_context_vtbl =
{
    d2d_color_context_QueryInterface,
    d2d_color_context_AddRef,
    d2d_color_context_Release,
    d2d_color_context_GetFactory,
    d2d_color_context_GetColorSpace,
    d2d_color_context_GetProfileSize,
    d2d_color_context_GetProfile,
    d2d_color_context_GetColorContextType,
    d2d_color_context_GetDXGIColorSpace,
    d2d_color_context_GetSimpleColorProfile,
};

/* An ICC profile (version 2.1) for a screen's colours: programs read its bytes. */

static BYTE *icc_u32(BYTE *p, UINT32 v)
{
    p[0] = v >> 24;
    p[1] = v >> 16;
    p[2] = v >> 8;
    p[3] = v;
    return p + 4;
}

static BYTE *icc_xyz(BYTE *p, const float *v)
{
    unsigned int i;

    p = icc_u32(icc_u32(p, 0x58595a20 /* XYZ */), 0);
    for (i = 0; i < 3; ++i) p = icc_u32(p, (INT32)(v[i] * 65536.0f + 0.5f));
    return p;
}

static const struct icc_colours
{
    const char *name;
    /* The primaries, adapted to D50. */
    float xyz[3][3];
    /* 0 for sRGB's curve. */
    float gamma;
}
icc_srgb = {"sRGB", {{0.43607f, 0.22249f, 0.01392f}, {0.38515f, 0.71687f, 0.09708f}, {0.14307f, 0.06061f, 0.71410f}}, 0.0f},
icc_scrgb = {"scRGB", {{0.43607f, 0.22249f, 0.01392f}, {0.38515f, 0.71687f, 0.09708f}, {0.14307f, 0.06061f, 0.71410f}}, 1.0f},
icc_adobe = {"RGB with a wide gamut", {{0.60974f, 0.31111f, 0.01947f}, {0.20528f, 0.62567f, 0.06087f}, {0.14919f, 0.06322f, 0.74457f}}, 2.19921875f};

#define ICC_CURVE 1024

static BYTE *icc_profile_create(const struct icc_colours *colours, UINT32 *size)
{
    static const UINT32 tags[] = {0x64657363 /* desc */, 0x63707274 /* cprt */, 0x77747074 /* wtpt */,
            0x7258595a /* rXYZ */, 0x6758595a /* gXYZ */, 0x6258595a /* bXYZ */,
            0x72545243 /* rTRC */, 0x67545243 /* gTRC */, 0x62545243 /* bTRC */};
    static const float d50[3] = {0.96420f, 1.0f, 0.82491f};
    UINT32 name = strlen(colours->name) + 1, points = colours->gamma == 0.0f ? ICC_CURVE : colours->gamma != 1.0f;
    UINT32 sizes[ARRAY_SIZE(tags)] = {90 + name, 12, 20, 20, 20, 20, 12 + points * 2, 12 + points * 2, 12 + points * 2};
    UINT32 offset = 128 + 4 + 12 * ARRAY_SIZE(tags), offsets[ARRAY_SIZE(tags)], i, j, v;
    BYTE *data, *p;
    float x;

    for (i = 0; i < ARRAY_SIZE(tags); ++i)
    {
        /* The three curves are the same one. */
        offsets[i] = i > 6 ? offsets[6] : offset;
        if (i <= 6) offset = (offset + sizes[i] + 3) & ~3u;
    }
    if (!(data = calloc(1, offset))) return NULL;
    *size = offset;

    icc_u32(data, offset);
    icc_u32(data + 8, 0x02100000);
    icc_u32(data + 12, 0x6d6e7472 /* mntr */);
    icc_u32(data + 16, 0x52474220 /* RGB */);
    icc_u32(data + 20, 0x58595a20 /* XYZ */);
    icc_u32(icc_u32(data + 24, (2000u << 16) | 1), 1u << 16); /* 1 January 2000 */
    icc_u32(data + 36, 0x61637370 /* acsp */);
    for (i = 0; i < 3; ++i) icc_u32(data + 68 + 4 * i, (UINT32)(d50[i] * 65536.0f + 0.5f));

    p = icc_u32(data + 128, ARRAY_SIZE(tags));
    for (i = 0; i < ARRAY_SIZE(tags); ++i) p = icc_u32(icc_u32(icc_u32(p, tags[i]), offsets[i]), sizes[i]);

    p = icc_u32(data + offsets[0], tags[0]);
    memcpy(icc_u32(p + 4, name), colours->name, name);
    p = icc_u32(data + offsets[1], 0x74657874 /* text */);
    memcpy(p + 4, "CC0", 4);
    icc_xyz(data + offsets[2], d50);
    for (i = 0; i < 3; ++i) icc_xyz(data + offsets[3 + i], colours->xyz[i]);

    p = icc_u32(data + offsets[6], 0x63757276 /* curv */);
    p = icc_u32(p + 4, points);
    for (j = 0; j < points; ++j, p += 2)
    {
        x = j / (ICC_CURVE - 1.0f);
        if (colours->gamma != 0.0f) v = colours->gamma * 256.0f + 0.5f;
        else v = (x <= 0.04045f ? x / 12.92f : powf((x + 0.055f) / 1.055f, 2.4f)) * 65535.0f + 0.5f;
        p[0] = v >> 8;
        p[1] = v;
    }
    return data;
}

static struct d2d_color_context *color_context_alloc(ID2D1Factory *factory, D2D1_COLOR_CONTEXT_TYPE type,
        D2D1_COLOR_SPACE space)
{
    struct d2d_color_context *object;

    if (!(object = calloc(1, sizeof(*object)))) return NULL;
    object->ID2D1ColorContext1_iface.lpVtbl = &d2d_color_context_vtbl;
    object->refcount = 1;
    ID2D1Factory_AddRef(object->factory = factory);
    object->type = type;
    object->space = space;
    object->dxgi_space = space == D2D1_COLOR_SPACE_SRGB ? DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709
            : space == D2D1_COLOR_SPACE_SCRGB ? DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709 : DXGI_COLOR_SPACE_CUSTOM;
    if (space != D2D1_COLOR_SPACE_CUSTOM && !(object->profile = icc_profile_create(
            space == D2D1_COLOR_SPACE_SRGB ? &icc_srgb : &icc_scrgb, &object->profile_size)))
    {
        ID2D1ColorContext1_Release(&object->ID2D1ColorContext1_iface);
        return NULL;
    }
    return object;
}

HRESULT d2d_color_context_create(ID2D1Factory *factory, D2D1_COLOR_SPACE space, const BYTE *profile,
        UINT32 profile_size, ID2D1ColorContext **context)
{
    struct d2d_color_context *object;

    *context = NULL;
    if (space > D2D1_COLOR_SPACE_SCRGB) return E_INVALIDARG;
    if (space == D2D1_COLOR_SPACE_CUSTOM ? !profile || !profile_size : profile || profile_size) return E_INVALIDARG;

    if (!(object = color_context_alloc(factory, D2D1_COLOR_CONTEXT_TYPE_ICC, space))) return E_OUTOFMEMORY;
    if (profile_size)
    {
        if (!(object->profile = malloc(profile_size)))
        {
            ID2D1ColorContext1_Release(&object->ID2D1ColorContext1_iface);
            return E_OUTOFMEMORY;
        }
        memcpy(object->profile, profile, profile_size);
        object->profile_size = profile_size;
    }
    *context = (ID2D1ColorContext *)&object->ID2D1ColorContext1_iface;
    return S_OK;
}

HRESULT d2d_color_context_create_from_file(ID2D1Factory *factory, const WCHAR *filename, ID2D1ColorContext **context)
{
    LARGE_INTEGER size;
    DWORD read;
    BYTE *data;
    HANDLE file;
    HRESULT hr;

    *context = NULL;
    if ((file = CreateFileW(filename, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL)) == INVALID_HANDLE_VALUE)
        return HRESULT_FROM_WIN32(GetLastError());
    if (!GetFileSizeEx(file, &size) || !size.QuadPart || size.QuadPart > 64 * 1024 * 1024)
    {
        CloseHandle(file);
        return E_INVALIDARG;
    }
    if (!(data = malloc(size.QuadPart)))
    {
        CloseHandle(file);
        return E_OUTOFMEMORY;
    }
    if (ReadFile(file, data, size.QuadPart, &read, NULL) && read == size.QuadPart)
        hr = d2d_color_context_create(factory, D2D1_COLOR_SPACE_CUSTOM, data, read, context);
    else
        hr = E_FAIL;
    free(data);
    CloseHandle(file);
    return hr;
}

HRESULT d2d_color_context_create_from_wic(ID2D1Factory *factory, IWICColorContext *wic, ID2D1ColorContext **context)
{
    WICColorContextType type;
    UINT size = 0, exif;
    BYTE *data;
    HRESULT hr;

    *context = NULL;
    if (FAILED(hr = IWICColorContext_GetType(wic, &type))) return hr;
    switch (type)
    {
        case WICColorContextExifColorSpace:
            if (FAILED(hr = IWICColorContext_GetExifColorSpace(wic, &exif))) return hr;
            if (exif != 2) return d2d_color_context_create(factory, D2D1_COLOR_SPACE_SRGB, NULL, 0, context);
            if (!(data = icc_profile_create(&icc_adobe, &size))) return E_OUTOFMEMORY;
            hr = d2d_color_context_create(factory, D2D1_COLOR_SPACE_CUSTOM, data, size, context);
            free(data);
            return hr;
        case WICColorContextProfile:
            if (FAILED(hr = IWICColorContext_GetProfileBytes(wic, 0, NULL, &size))) return hr;
            if (!(data = malloc(max(size, 1)))) return E_OUTOFMEMORY;
            if (SUCCEEDED(hr = IWICColorContext_GetProfileBytes(wic, size, data, &size)))
                hr = d2d_color_context_create(factory, D2D1_COLOR_SPACE_CUSTOM, data, size, context);
            free(data);
            return hr;
        default:
            return E_INVALIDARG;
    }
}

HRESULT d2d_color_context_create_from_dxgi(ID2D1Factory *factory, DXGI_COLOR_SPACE_TYPE space,
        ID2D1ColorContext1 **context)
{
    struct d2d_color_context *object;

    *context = NULL;
    if (!(object = color_context_alloc(factory, D2D1_COLOR_CONTEXT_TYPE_DXGI,
            space == DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709 ? D2D1_COLOR_SPACE_SRGB
            : space == DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709 ? D2D1_COLOR_SPACE_SCRGB : D2D1_COLOR_SPACE_CUSTOM)))
        return E_OUTOFMEMORY;
    object->dxgi_space = space;
    *context = &object->ID2D1ColorContext1_iface;
    return S_OK;
}

HRESULT d2d_color_context_create_simple(ID2D1Factory *factory, const D2D1_SIMPLE_COLOR_PROFILE *profile,
        ID2D1ColorContext1 **context)
{
    struct d2d_color_context *object;

    *context = NULL;
    if (!(object = color_context_alloc(factory, D2D1_COLOR_CONTEXT_TYPE_SIMPLE, D2D1_COLOR_SPACE_CUSTOM)))
        return E_OUTOFMEMORY;
    object->simple = *profile;
    *context = &object->ID2D1ColorContext1_iface;
    return S_OK;
}

bool d2d_color_context_is_linear(ID2D1ColorContext *iface)
{
    const struct d2d_color_context *context;

    if (iface->lpVtbl != (const ID2D1ColorContextVtbl *)&d2d_color_context_vtbl)
        return ID2D1ColorContext_GetColorSpace(iface) == D2D1_COLOR_SPACE_SCRGB;
    context = impl_from_ID2D1ColorContext1((ID2D1ColorContext1 *)iface);
    if (context->type == D2D1_COLOR_CONTEXT_TYPE_SIMPLE) return context->simple.gamma == D2D1_GAMMA1_G10;
    return context->dxgi_space == DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709;
}

/* Tables of colours. */

struct d2d_lookup_table
{
    ID2D1LookupTable3D ID2D1LookupTable3D_iface;
    LONG refcount;

    ID2D1Factory *factory;
    ID3D11ShaderResourceView *view;
    UINT32 extents[3];
};

static inline struct d2d_lookup_table *impl_from_ID2D1LookupTable3D(ID2D1LookupTable3D *iface)
{
    return CONTAINING_RECORD(iface, struct d2d_lookup_table, ID2D1LookupTable3D_iface);
}

static HRESULT STDMETHODCALLTYPE d2d_lookup_table_QueryInterface(ID2D1LookupTable3D *iface, REFIID iid, void **out)
{
    TRACE("iface %p, iid %s, out %p.\n", iface, debugstr_guid(iid), out);

    if (IsEqualGUID(iid, &IID_ID2D1LookupTable3D)
            || IsEqualGUID(iid, &IID_ID2D1Resource)
            || IsEqualGUID(iid, &IID_IUnknown))
    {
        ID2D1LookupTable3D_AddRef(iface);
        *out = iface;
        return S_OK;
    }

    WARN("%s not implemented, returning E_NOINTERFACE.\n", debugstr_guid(iid));
    *out = NULL;
    return E_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE d2d_lookup_table_AddRef(ID2D1LookupTable3D *iface)
{
    struct d2d_lookup_table *table = impl_from_ID2D1LookupTable3D(iface);
    ULONG refcount = InterlockedIncrement(&table->refcount);

    TRACE("%p increasing refcount to %lu.\n", iface, refcount);
    return refcount;
}

static ULONG STDMETHODCALLTYPE d2d_lookup_table_Release(ID2D1LookupTable3D *iface)
{
    struct d2d_lookup_table *table = impl_from_ID2D1LookupTable3D(iface);
    ULONG refcount = InterlockedDecrement(&table->refcount);

    TRACE("%p decreasing refcount to %lu.\n", iface, refcount);
    if (!refcount)
    {
        ID3D11ShaderResourceView_Release(table->view);
        ID2D1Factory_Release(table->factory);
        free(table);
    }
    return refcount;
}

static void STDMETHODCALLTYPE d2d_lookup_table_GetFactory(ID2D1LookupTable3D *iface, ID2D1Factory **factory)
{
    TRACE("iface %p, factory %p.\n", iface, factory);
    ID2D1Factory_AddRef(*factory = impl_from_ID2D1LookupTable3D(iface)->factory);
}

static const ID2D1LookupTable3DVtbl d2d_lookup_table_vtbl =
{
    d2d_lookup_table_QueryInterface,
    d2d_lookup_table_AddRef,
    d2d_lookup_table_Release,
    d2d_lookup_table_GetFactory,
};

HRESULT d2d_lookup_table_create(ID2D1Factory *factory, ID3D11Device1 *device, D2D1_BUFFER_PRECISION precision,
        const UINT32 *extents, const BYTE *data, UINT32 data_size, const UINT32 *strides, ID2D1LookupTable3D **table)
{
    struct d2d_lookup_table *object;
    D3D11_SUBRESOURCE_DATA init;
    ID3D11Texture3D *texture;
    D3D11_TEXTURE3D_DESC desc;
    unsigned int pixel_size;
    HRESULT hr;

    *table = NULL;
    memset(&desc, 0, sizeof(desc));
    switch (precision)
    {
        case D2D1_BUFFER_PRECISION_8BPC_UNORM: desc.Format = DXGI_FORMAT_R8G8B8A8_UNORM; pixel_size = 4; break;
        case D2D1_BUFFER_PRECISION_8BPC_UNORM_SRGB: desc.Format = DXGI_FORMAT_R8G8B8A8_UNORM_SRGB; pixel_size = 4; break;
        case D2D1_BUFFER_PRECISION_16BPC_UNORM: desc.Format = DXGI_FORMAT_R16G16B16A16_UNORM; pixel_size = 8; break;
        case D2D1_BUFFER_PRECISION_16BPC_FLOAT: desc.Format = DXGI_FORMAT_R16G16B16A16_FLOAT; pixel_size = 8; break;
        case D2D1_BUFFER_PRECISION_32BPC_FLOAT: desc.Format = DXGI_FORMAT_R32G32B32A32_FLOAT; pixel_size = 16; break;
        default: return E_INVALIDARG;
    }
    if (!extents[0] || !extents[1] || !extents[2] || extents[0] > 256 || extents[1] > 256 || extents[2] > 256
            || strides[0] < extents[0] * pixel_size
            || (UINT64)strides[1] * (extents[2] - 1) + (UINT64)strides[0] * (extents[1] - 1) + extents[0] * pixel_size > data_size)
        return E_INVALIDARG;

    if (!(object = calloc(1, sizeof(*object)))) return E_OUTOFMEMORY;
    desc.Width = extents[0];
    desc.Height = extents[1];
    desc.Depth = extents[2];
    desc.MipLevels = 1;
    desc.Usage = D3D11_USAGE_IMMUTABLE;
    desc.BindFlags = D3D11_BIND_SHADER_RESOURCE;
    init.pSysMem = data;
    init.SysMemPitch = strides[0];
    init.SysMemSlicePitch = strides[1];
    if (SUCCEEDED(hr = ID3D11Device1_CreateTexture3D(device, &desc, &init, &texture)))
    {
        hr = ID3D11Device1_CreateShaderResourceView(device, (ID3D11Resource *)texture, NULL, &object->view);
        ID3D11Texture3D_Release(texture);
    }
    if (FAILED(hr))
    {
        free(object);
        return hr;
    }
    object->ID2D1LookupTable3D_iface.lpVtbl = &d2d_lookup_table_vtbl;
    object->refcount = 1;
    memcpy(object->extents, extents, sizeof(object->extents));
    ID2D1Factory_AddRef(object->factory = factory);
    *table = &object->ID2D1LookupTable3D_iface;
    return S_OK;
}

ID3D11ShaderResourceView *d2d_lookup_table_view(IUnknown *iface, UINT32 extents[3])
{
    struct d2d_lookup_table *table;

    if (!iface || iface->lpVtbl != (const IUnknownVtbl *)&d2d_lookup_table_vtbl) return NULL;
    table = impl_from_ID2D1LookupTable3D((ID2D1LookupTable3D *)iface);
    memcpy(extents, table->extents, sizeof(table->extents));
    return table->view;
}

/* Resource textures. */

static inline struct d2d_resource_texture *impl_from_ID2D1ResourceTexture(ID2D1ResourceTexture *iface)
{
    return CONTAINING_RECORD(iface, struct d2d_resource_texture, ID2D1ResourceTexture_iface);
}

static HRESULT STDMETHODCALLTYPE d2d_resource_texture_QueryInterface(ID2D1ResourceTexture *iface, REFIID iid, void **out)
{
    TRACE("iface %p, iid %s, out %p.\n", iface, debugstr_guid(iid), out);

    if (IsEqualGUID(iid, &IID_ID2D1ResourceTexture) || IsEqualGUID(iid, &IID_IUnknown))
    {
        ID2D1ResourceTexture_AddRef(iface);
        *out = iface;
        return S_OK;
    }

    WARN("%s not implemented, returning E_NOINTERFACE.\n", debugstr_guid(iid));
    *out = NULL;
    return E_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE d2d_resource_texture_AddRef(ID2D1ResourceTexture *iface)
{
    struct d2d_resource_texture *texture = impl_from_ID2D1ResourceTexture(iface);
    ULONG refcount = InterlockedIncrement(&texture->refcount);

    TRACE("%p increasing refcount to %lu.\n", iface, refcount);
    return refcount;
}

static ULONG STDMETHODCALLTYPE d2d_resource_texture_Release(ID2D1ResourceTexture *iface)
{
    struct d2d_resource_texture *texture = impl_from_ID2D1ResourceTexture(iface);
    ULONG refcount = InterlockedDecrement(&texture->refcount);

    TRACE("%p decreasing refcount to %lu.\n", iface, refcount);
    if (!refcount)
    {
        if (texture->sampler) ID3D11SamplerState_Release(texture->sampler);
        if (texture->srv) ID3D11ShaderResourceView_Release(texture->srv);
        if (texture->resource) ID3D11Resource_Release(texture->resource);
        free(texture);
    }
    return refcount;
}

static HRESULT STDMETHODCALLTYPE d2d_resource_texture_Update(ID2D1ResourceTexture *iface, const UINT32 *min_extents,
        const UINT32 *max_extents, const UINT32 *strides, UINT32 dimensions, const BYTE *data, UINT32 data_size)
{
    struct d2d_resource_texture *texture = impl_from_ID2D1ResourceTexture(iface);
    ID3D11DeviceContext *context;
    ID3D11Device *device;
    unsigned int i;
    D3D11_BOX box;

    TRACE("iface %p, min_extents %p, max_extents %p, strides %p, dimensions %u, data %p, data_size %u.\n",
            iface, min_extents, max_extents, strides, dimensions, data, data_size);

    if (dimensions != texture->dimensions || !data) return E_INVALIDARG;

    memset(&box, 0, sizeof(box));
    box.right = texture->extents[0];
    box.bottom = texture->extents[1];
    box.back = texture->extents[2];
    if (min_extents)
    {
        box.left = min_extents[0];
        if (dimensions > 1) box.top = min_extents[1];
        if (dimensions > 2) box.front = min_extents[2];
    }
    if (max_extents)
    {
        box.right = max_extents[0];
        if (dimensions > 1) box.bottom = max_extents[1];
        if (dimensions > 2) box.back = max_extents[2];
    }
    if (box.left > box.right || box.top > box.bottom || box.front > box.back) return E_INVALIDARG;
    for (i = 0; i < dimensions; ++i)
    {
        UINT end = i ? i == 1 ? box.bottom : box.back : box.right;

        if (end > texture->extents[i]) return E_INVALIDARG;
        if (i && (!strides || !strides[i - 1])) return E_INVALIDARG;
    }

    ID3D11Resource_GetDevice(texture->resource, &device);
    ID3D11Device_GetImmediateContext(device, &context);
    ID3D11DeviceContext_UpdateSubresource(context, texture->resource, 0, &box, data,
            dimensions > 1 ? strides[0] : data_size, dimensions > 2 ? strides[1] : 0);
    ID3D11DeviceContext_Release(context);
    ID3D11Device_Release(device);
    return S_OK;
}

static const ID2D1ResourceTextureVtbl d2d_resource_texture_vtbl =
{
    d2d_resource_texture_QueryInterface,
    d2d_resource_texture_AddRef,
    d2d_resource_texture_Release,
    d2d_resource_texture_Update,
};

struct d2d_resource_texture *unsafe_impl_from_ID2D1ResourceTexture(ID2D1ResourceTexture *iface)
{
    if (!iface) return NULL;
    if (iface->lpVtbl != &d2d_resource_texture_vtbl) return NULL;
    return impl_from_ID2D1ResourceTexture(iface);
}

static D3D11_TEXTURE_ADDRESS_MODE resource_address_mode(D2D1_EXTEND_MODE mode)
{
    switch (mode)
    {
        case D2D1_EXTEND_MODE_WRAP: return D3D11_TEXTURE_ADDRESS_WRAP;
        case D2D1_EXTEND_MODE_MIRROR: return D3D11_TEXTURE_ADDRESS_MIRROR;
        default: return D3D11_TEXTURE_ADDRESS_CLAMP;
    }
}

HRESULT d2d_resource_texture_create(ID3D11Device1 *device, const D2D1_RESOURCE_TEXTURE_PROPERTIES *desc,
        const BYTE *data, const UINT32 *strides, UINT32 data_size, ID2D1ResourceTexture **out)
{
    /* By precision: the formats with one, two and four channels. */
    static const struct
    {
        DXGI_FORMAT formats[3];
    }
    formats[] =
    {
        [D2D1_BUFFER_PRECISION_8BPC_UNORM] = {{DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM}},
        [D2D1_BUFFER_PRECISION_8BPC_UNORM_SRGB] = {{DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM_SRGB}},
        [D2D1_BUFFER_PRECISION_16BPC_UNORM] = {{DXGI_FORMAT_R16_UNORM, DXGI_FORMAT_R16G16_UNORM, DXGI_FORMAT_R16G16B16A16_UNORM}},
        [D2D1_BUFFER_PRECISION_16BPC_FLOAT] = {{DXGI_FORMAT_R16_FLOAT, DXGI_FORMAT_R16G16_FLOAT, DXGI_FORMAT_R16G16B16A16_FLOAT}},
        [D2D1_BUFFER_PRECISION_32BPC_FLOAT] = {{DXGI_FORMAT_R32_FLOAT, DXGI_FORMAT_R32G32_FLOAT, DXGI_FORMAT_R32G32B32A32_FLOAT}},
    };
    struct d2d_resource_texture *object;
    D3D11_SUBRESOURCE_DATA init;
    D3D11_SAMPLER_DESC sampler;
    DXGI_FORMAT format;
    unsigned int i;
    HRESULT hr;

    *out = NULL;
    if (!desc || !desc->extents || !desc->extendModes || !desc->dimensions || desc->dimensions > 3) return E_INVALIDARG;
    if (!desc->bufferPrecision || desc->bufferPrecision >= ARRAY_SIZE(formats)) return E_INVALIDARG;
    if (data && desc->dimensions > 1 && !strides) return E_INVALIDARG;
    format = formats[desc->bufferPrecision].formats[desc->channelDepth == D2D1_CHANNEL_DEPTH_1 ? 0
            : (UINT32)desc->channelDepth == 2 ? 1 : 2];

    if (!(object = calloc(1, sizeof(*object)))) return E_OUTOFMEMORY;
    object->ID2D1ResourceTexture_iface.lpVtbl = &d2d_resource_texture_vtbl;
    object->refcount = 1;
    object->dimensions = desc->dimensions;
    for (i = 0; i < 3; ++i) object->extents[i] = i < desc->dimensions ? desc->extents[i] : 1;

    init.pSysMem = data;
    init.SysMemPitch = data && desc->dimensions > 1 ? strides[0] : data_size;
    init.SysMemSlicePitch = data && desc->dimensions > 2 ? strides[1] : 0;

    if (desc->dimensions == 1)
    {
        D3D11_TEXTURE1D_DESC d = {object->extents[0], 1, 1, format, D3D11_USAGE_DEFAULT, D3D11_BIND_SHADER_RESOURCE};

        hr = ID3D11Device1_CreateTexture1D(device, &d, data ? &init : NULL, (ID3D11Texture1D **)&object->resource);
    }
    else if (desc->dimensions == 2)
    {
        D3D11_TEXTURE2D_DESC d = {object->extents[0], object->extents[1], 1, 1, format, {1, 0},
                D3D11_USAGE_DEFAULT, D3D11_BIND_SHADER_RESOURCE};

        hr = ID3D11Device1_CreateTexture2D(device, &d, data ? &init : NULL, (ID3D11Texture2D **)&object->resource);
    }
    else
    {
        D3D11_TEXTURE3D_DESC d = {object->extents[0], object->extents[1], object->extents[2], 1, format,
                D3D11_USAGE_DEFAULT, D3D11_BIND_SHADER_RESOURCE};

        hr = ID3D11Device1_CreateTexture3D(device, &d, data ? &init : NULL, (ID3D11Texture3D **)&object->resource);
    }
    if (SUCCEEDED(hr))
        hr = ID3D11Device1_CreateShaderResourceView(device, object->resource, NULL, &object->srv);
    if (SUCCEEDED(hr))
    {
        memset(&sampler, 0, sizeof(sampler));
        sampler.Filter = (D3D11_FILTER)desc->filter;
        sampler.AddressU = resource_address_mode(desc->extendModes[0]);
        sampler.AddressV = resource_address_mode(desc->extendModes[desc->dimensions > 1 ? 1 : 0]);
        sampler.AddressW = resource_address_mode(desc->extendModes[desc->dimensions > 2 ? 2 : 0]);
        sampler.MaxAnisotropy = desc->filter == D2D1_FILTER_ANISOTROPIC ? 4 : 0;
        sampler.ComparisonFunc = D3D11_COMPARISON_NEVER;
        sampler.MaxLOD = D3D11_FLOAT32_MAX;
        hr = ID3D11Device1_CreateSamplerState(device, &sampler, &object->sampler);
    }
    if (FAILED(hr))
    {
        WARN("Failed to create a resource texture, hr %#lx.\n", hr);
        ID2D1ResourceTexture_Release(&object->ID2D1ResourceTexture_iface);
        return hr;
    }

    *out = &object->ID2D1ResourceTexture_iface;
    return S_OK;
}

/* Draws a command list to a device context, moved by an offset; or, without
 * drawing, finds what area it covers. */
struct sink
{
    ID2D1CommandSink4 ID2D1CommandSink4_iface;
    ID2D1DeviceContext *context;
    D2D1_MATRIX_3X2_F base;
    unsigned int layers;

    bool measure;
    D2D1_MATRIX_3X2_F transform;
    D2D1_RECT_F bounds;
    D2D1_RECT_F clips[32];
    unsigned int clip_count;
};

static inline struct sink *impl_from_ID2D1CommandSink4(ID2D1CommandSink4 *iface)
{
    return CONTAINING_RECORD(iface, struct sink, ID2D1CommandSink4_iface);
}

static D2D1_RECT_F sink_map(const struct sink *sink, const D2D1_RECT_F *rect)
{
    D2D1_RECT_F ret = {FLT_MAX, FLT_MAX, -FLT_MAX, -FLT_MAX};
    D2D1_POINT_2F p;
    unsigned int i;

    for (i = 0; i < 4; ++i)
    {
        d2d_point_transform(&p, &sink->transform, i & 1 ? rect->right : rect->left, i & 2 ? rect->bottom : rect->top);
        ret.left = min(ret.left, p.x);
        ret.top = min(ret.top, p.y);
        ret.right = max(ret.right, p.x);
        ret.bottom = max(ret.bottom, p.y);
    }
    return ret;
}

static D2D1_RECT_F sink_clip(const struct sink *sink, D2D1_RECT_F rect)
{
    unsigned int count = min(sink->clip_count, ARRAY_SIZE(sink->clips));

    if (count)
    {
        const D2D1_RECT_F *clip = &sink->clips[count - 1];

        rect.left = max(rect.left, clip->left);
        rect.top = max(rect.top, clip->top);
        rect.right = min(rect.right, clip->right);
        rect.bottom = min(rect.bottom, clip->bottom);
    }
    return rect;
}

/* The rectangle has the transform applied. */
static void sink_add_world(struct sink *sink, D2D1_RECT_F rect)
{
    rect = sink_clip(sink, rect);
    if (!(rect.left < rect.right) || !(rect.top < rect.bottom)) return;
    sink->bounds.left = min(sink->bounds.left, rect.left);
    sink->bounds.top = min(sink->bounds.top, rect.top);
    sink->bounds.right = max(sink->bounds.right, rect.right);
    sink->bounds.bottom = max(sink->bounds.bottom, rect.bottom);
}

static void sink_add(struct sink *sink, const D2D1_RECT_F *rect)
{
    sink_add_world(sink, sink_map(sink, rect));
}

static void sink_push_clip(struct sink *sink, D2D1_RECT_F rect)
{
    rect = sink_clip(sink, rect);
    if (sink->clip_count < ARRAY_SIZE(sink->clips)) sink->clips[sink->clip_count] = rect;
    ++sink->clip_count;
}

static HRESULT STDMETHODCALLTYPE sink_QueryInterface(ID2D1CommandSink4 *iface, REFIID iid, void **out)
{
    if (IsEqualGUID(iid, &IID_ID2D1CommandSink4)
            || IsEqualGUID(iid, &IID_ID2D1CommandSink3)
            || IsEqualGUID(iid, &IID_ID2D1CommandSink2)
            || IsEqualGUID(iid, &IID_ID2D1CommandSink1)
            || IsEqualGUID(iid, &IID_ID2D1CommandSink)
            || IsEqualGUID(iid, &IID_IUnknown))
    {
        *out = iface;
        return S_OK;
    }
    *out = NULL;
    return E_NOINTERFACE;
}

/* On the stack. */
static ULONG STDMETHODCALLTYPE sink_AddRef(ID2D1CommandSink4 *iface)
{
    return 2;
}

static ULONG STDMETHODCALLTYPE sink_Release(ID2D1CommandSink4 *iface)
{
    return 1;
}

static HRESULT STDMETHODCALLTYPE sink_BeginDraw(ID2D1CommandSink4 *iface)
{
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE sink_EndDraw(ID2D1CommandSink4 *iface)
{
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE sink_SetAntialiasMode(ID2D1CommandSink4 *iface, D2D1_ANTIALIAS_MODE mode)
{
    struct sink *sink = impl_from_ID2D1CommandSink4(iface);

    if (!sink->measure) ID2D1DeviceContext_SetAntialiasMode(sink->context, mode);
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE sink_SetTags(ID2D1CommandSink4 *iface, D2D1_TAG tag1, D2D1_TAG tag2)
{
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE sink_SetTextAntialiasMode(ID2D1CommandSink4 *iface, D2D1_TEXT_ANTIALIAS_MODE mode)
{
    struct sink *sink = impl_from_ID2D1CommandSink4(iface);

    /* ClearType needs to know what is below. */
    if (mode == D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE || mode == D2D1_TEXT_ANTIALIAS_MODE_DEFAULT)
        mode = D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE;
    if (!sink->measure) ID2D1DeviceContext_SetTextAntialiasMode(sink->context, mode);
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE sink_SetTextRenderingParams(ID2D1CommandSink4 *iface, IDWriteRenderingParams *params)
{
    struct sink *sink = impl_from_ID2D1CommandSink4(iface);

    if (!sink->measure) ID2D1DeviceContext_SetTextRenderingParams(sink->context, params);
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE sink_SetTransform(ID2D1CommandSink4 *iface, const D2D1_MATRIX_3X2_F *transform)
{
    struct sink *sink = impl_from_ID2D1CommandSink4(iface);
    D2D1_MATRIX_3X2_F m = *transform;

    m._31 += sink->base._31;
    m._32 += sink->base._32;
    sink->transform = m;
    if (!sink->measure) ID2D1DeviceContext_SetTransform(sink->context, &m);
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE sink_SetPrimitiveBlend(ID2D1CommandSink4 *iface, D2D1_PRIMITIVE_BLEND blend)
{
    struct sink *sink = impl_from_ID2D1CommandSink4(iface);

    if (!sink->measure) ID2D1DeviceContext_SetPrimitiveBlend(sink->context, blend);
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE sink_SetUnitMode(ID2D1CommandSink4 *iface, D2D1_UNIT_MODE mode)
{
    struct sink *sink = impl_from_ID2D1CommandSink4(iface);

    if (!sink->measure) ID2D1DeviceContext_SetUnitMode(sink->context, mode);
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE sink_Clear(ID2D1CommandSink4 *iface, const D2D1_COLOR_F *color)
{
    static const D2D1_RECT_F everything = {-FLT_MAX, -FLT_MAX, FLT_MAX, FLT_MAX};
    struct sink *sink = impl_from_ID2D1CommandSink4(iface);

    if (!sink->measure) ID2D1DeviceContext_Clear(sink->context, color);
    /* Cleared to nothing. */
    else if (color && color->a > 0.0f) sink_add_world(sink, everything);
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE sink_DrawGlyphRun(ID2D1CommandSink4 *iface, D2D1_POINT_2F origin,
        const DWRITE_GLYPH_RUN *run, const DWRITE_GLYPH_RUN_DESCRIPTION *desc, ID2D1Brush *brush,
        DWRITE_MEASURING_MODE mode)
{
    struct sink *sink = impl_from_ID2D1CommandSink4(iface);

    if (sink->measure)
    {
        float width = 0.0f, size = run->fontEmSize;
        D2D1_RECT_F rect;
        unsigned int i;

        for (i = 0; i < run->glyphCount; ++i)
            width += run->glyphAdvances ? run->glyphAdvances[i] : size;
        rect.left = origin.x - size / 4.0f;
        rect.right = origin.x + size / 4.0f;
        if (run->bidiLevel & 1) rect.left -= width;
        else rect.right += width;
        rect.top = origin.y - size * 1.25f;
        rect.bottom = origin.y + size * 0.5f;
        sink_add(sink, &rect);
        return S_OK;
    }
    ID2D1DeviceContext_DrawGlyphRun(sink->context, origin, run, desc, brush, mode);
    return S_OK;
}

static void sink_add_stroke(struct sink *sink, D2D1_RECT_F rect, float width, ID2D1StrokeStyle *style)
{
    /* Corners and ends stand out. */
    float grow = width / 2.0f * (style ? max(1.5f, ID2D1StrokeStyle_GetMiterLimit(style)) : 1.0f);

    rect.left -= grow;
    rect.top -= grow;
    rect.right += grow;
    rect.bottom += grow;
    sink_add(sink, &rect);
}

static HRESULT STDMETHODCALLTYPE sink_DrawLine(ID2D1CommandSink4 *iface, D2D1_POINT_2F p0, D2D1_POINT_2F p1,
        ID2D1Brush *brush, float width, ID2D1StrokeStyle *style)
{
    struct sink *sink = impl_from_ID2D1CommandSink4(iface);

    if (sink->measure)
    {
        D2D1_RECT_F rect = {min(p0.x, p1.x), min(p0.y, p1.y), max(p0.x, p1.x), max(p0.y, p1.y)};

        sink_add_stroke(sink, rect, width, style);
        return S_OK;
    }
    ID2D1DeviceContext_DrawLine(sink->context, p0, p1, brush, width, style);
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE sink_DrawGeometry(ID2D1CommandSink4 *iface, ID2D1Geometry *geometry,
        ID2D1Brush *brush, float width, ID2D1StrokeStyle *style)
{
    struct sink *sink = impl_from_ID2D1CommandSink4(iface);
    D2D1_RECT_F rect;

    if (sink->measure)
    {
        if (SUCCEEDED(ID2D1Geometry_GetBounds(geometry, NULL, &rect))) sink_add_stroke(sink, rect, width, style);
        return S_OK;
    }
    ID2D1DeviceContext_DrawGeometry(sink->context, geometry, brush, width, style);
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE sink_DrawRectangle(ID2D1CommandSink4 *iface, const D2D1_RECT_F *rect,
        ID2D1Brush *brush, float width, ID2D1StrokeStyle *style)
{
    struct sink *sink = impl_from_ID2D1CommandSink4(iface);

    if (sink->measure) sink_add_stroke(sink, *rect, width, NULL);
    else ID2D1DeviceContext_DrawRectangle(sink->context, rect, brush, width, style);
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE sink_DrawBitmap(ID2D1CommandSink4 *iface, ID2D1Bitmap *bitmap,
        const D2D1_RECT_F *dst, float opacity, D2D1_INTERPOLATION_MODE mode, const D2D1_RECT_F *src,
        const D2D1_MATRIX_4X4_F *perspective)
{
    struct sink *sink = impl_from_ID2D1CommandSink4(iface);

    if (sink->measure)
    {
        D2D1_SIZE_F size = ID2D1Bitmap_GetSize(bitmap);
        D2D1_RECT_F rect = {0.0f, 0.0f, src ? src->right - src->left : size.width,
                src ? src->bottom - src->top : size.height};

        sink_add(sink, dst ? dst : &rect);
        return S_OK;
    }
    ID2D1DeviceContext_DrawBitmap(sink->context, bitmap, dst, opacity, mode, src, perspective);
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE sink_DrawImage(ID2D1CommandSink4 *iface, ID2D1Image *image,
        const D2D1_POINT_2F *offset, const D2D1_RECT_F *rect, D2D1_INTERPOLATION_MODE mode, D2D1_COMPOSITE_MODE composite)
{
    struct sink *sink = impl_from_ID2D1CommandSink4(iface);

    if (sink->measure)
    {
        D2D1_RECT_F bounds;

        if (FAILED(ID2D1DeviceContext_GetImageLocalBounds(sink->context, image, &bounds))) return S_OK;
        if (rect)
        {
            bounds.left = max(bounds.left, rect->left) - rect->left;
            bounds.top = max(bounds.top, rect->top) - rect->top;
            bounds.right = min(bounds.right, rect->right) - rect->left;
            bounds.bottom = min(bounds.bottom, rect->bottom) - rect->top;
        }
        if (offset)
        {
            bounds.left += offset->x;
            bounds.top += offset->y;
            bounds.right += offset->x;
            bounds.bottom += offset->y;
        }
        sink_add(sink, &bounds);
        return S_OK;
    }
    ID2D1DeviceContext_DrawImage(sink->context, image, offset, rect, mode, composite);
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE sink_DrawGdiMetafile(ID2D1CommandSink4 *iface, ID2D1GdiMetafile *metafile,
        const D2D1_POINT_2F *offset)
{
    struct sink *sink = impl_from_ID2D1CommandSink4(iface);

    if (!sink->measure) ID2D1DeviceContext_DrawGdiMetafile(sink->context, metafile, offset);
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE sink_FillMesh(ID2D1CommandSink4 *iface, ID2D1Mesh *mesh, ID2D1Brush *brush)
{
    struct sink *sink = impl_from_ID2D1CommandSink4(iface);

    if (!sink->measure) ID2D1DeviceContext_FillMesh(sink->context, mesh, brush);
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE sink_FillOpacityMask(ID2D1CommandSink4 *iface, ID2D1Bitmap *bitmap,
        ID2D1Brush *brush, const D2D1_RECT_F *dst, const D2D1_RECT_F *src)
{
    struct sink *sink = impl_from_ID2D1CommandSink4(iface);

    if (sink->measure)
    {
        D2D1_SIZE_F size = ID2D1Bitmap_GetSize(bitmap);
        D2D1_RECT_F rect = {0.0f, 0.0f, size.width, size.height};

        sink_add(sink, dst ? dst : &rect);
        return S_OK;
    }
    ID2D1DeviceContext_FillOpacityMask(sink->context, bitmap, brush, dst, src);
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE sink_FillGeometry(ID2D1CommandSink4 *iface, ID2D1Geometry *geometry,
        ID2D1Brush *brush, ID2D1Brush *opacity_brush)
{
    struct sink *sink = impl_from_ID2D1CommandSink4(iface);
    D2D1_RECT_F rect;

    if (sink->measure)
    {
        if (SUCCEEDED(ID2D1Geometry_GetBounds(geometry, NULL, &rect))) sink_add(sink, &rect);
        return S_OK;
    }
    ID2D1DeviceContext_FillGeometry(sink->context, geometry, brush, opacity_brush);
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE sink_FillRectangle(ID2D1CommandSink4 *iface, const D2D1_RECT_F *rect, ID2D1Brush *brush)
{
    struct sink *sink = impl_from_ID2D1CommandSink4(iface);

    if (sink->measure) sink_add(sink, rect);
    else ID2D1DeviceContext_FillRectangle(sink->context, rect, brush);
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE sink_PushAxisAlignedClip(ID2D1CommandSink4 *iface, const D2D1_RECT_F *rect,
        D2D1_ANTIALIAS_MODE mode)
{
    struct sink *sink = impl_from_ID2D1CommandSink4(iface);

    if (sink->measure) sink_push_clip(sink, sink_map(sink, rect));
    else ID2D1DeviceContext_PushAxisAlignedClip(sink->context, rect, mode);
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE sink_PushLayer(ID2D1CommandSink4 *iface, const D2D1_LAYER_PARAMETERS1 *params,
        ID2D1Layer *layer)
{
    struct sink *sink = impl_from_ID2D1CommandSink4(iface);

    if (sink->measure) sink_push_clip(sink, sink_map(sink, &params->contentBounds));
    else ID2D1DeviceContext_PushLayer(sink->context, params, layer);
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE sink_PopAxisAlignedClip(ID2D1CommandSink4 *iface)
{
    struct sink *sink = impl_from_ID2D1CommandSink4(iface);

    if (!sink->measure) ID2D1DeviceContext_PopAxisAlignedClip(sink->context);
    else if (sink->clip_count) --sink->clip_count;
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE sink_PopLayer(ID2D1CommandSink4 *iface)
{
    struct sink *sink = impl_from_ID2D1CommandSink4(iface);

    if (!sink->measure) ID2D1DeviceContext_PopLayer(sink->context);
    else if (sink->clip_count) --sink->clip_count;
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE sink_DrawInk(ID2D1CommandSink4 *iface, ID2D1Ink *ink, ID2D1Brush *brush,
        ID2D1InkStyle *style)
{
    FIXME("ink %p stub!\n", ink);
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE sink_DrawGradientMesh(ID2D1CommandSink4 *iface, ID2D1GradientMesh *mesh)
{
    FIXME("mesh %p stub!\n", mesh);
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE sink_ID2D1CommandSink2_DrawGdiMetafile(ID2D1CommandSink4 *iface,
        ID2D1GdiMetafile *metafile, const D2D1_RECT_F *dst, const D2D1_RECT_F *src)
{
    FIXME("metafile %p stub!\n", metafile);
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE sink_DrawSpriteBatch(ID2D1CommandSink4 *iface, ID2D1SpriteBatch *batch,
        UINT32 start, UINT32 count, ID2D1Bitmap *bitmap, D2D1_BITMAP_INTERPOLATION_MODE mode, D2D1_SPRITE_OPTIONS options)
{
    struct sink *sink = impl_from_ID2D1CommandSink4(iface);
    ID2D1DeviceContext3 *context;
    HRESULT hr;

    if (sink->measure)
    {
        static const D2D1_RECT_F everything = {-FLT_MAX, -FLT_MAX, FLT_MAX, FLT_MAX};

        sink_add_world(sink, everything);
        return S_OK;
    }
    if (FAILED(hr = ID2D1DeviceContext_QueryInterface(sink->context, &IID_ID2D1DeviceContext3, (void **)&context))) return hr;
    ID2D1DeviceContext3_DrawSpriteBatch(context, batch, start, count, bitmap, mode, options);
    ID2D1DeviceContext3_Release(context);
    return S_OK;
}

static const ID2D1CommandSink4Vtbl sink_vtbl =
{
    sink_QueryInterface,
    sink_AddRef,
    sink_Release,
    sink_BeginDraw,
    sink_EndDraw,
    sink_SetAntialiasMode,
    sink_SetTags,
    sink_SetTextAntialiasMode,
    sink_SetTextRenderingParams,
    sink_SetTransform,
    sink_SetPrimitiveBlend,
    sink_SetUnitMode,
    sink_Clear,
    sink_DrawGlyphRun,
    sink_DrawLine,
    sink_DrawGeometry,
    sink_DrawRectangle,
    sink_DrawBitmap,
    sink_DrawImage,
    sink_DrawGdiMetafile,
    sink_FillMesh,
    sink_FillOpacityMask,
    sink_FillGeometry,
    sink_FillRectangle,
    sink_PushAxisAlignedClip,
    sink_PushLayer,
    sink_PopAxisAlignedClip,
    sink_PopLayer,
    sink_SetPrimitiveBlend,
    sink_DrawInk,
    sink_DrawGradientMesh,
    sink_ID2D1CommandSink2_DrawGdiMetafile,
    sink_DrawSpriteBatch,
    sink_SetPrimitiveBlend,
};

/* The area a command list covers, in its units. */
HRESULT d2d_command_list_get_bounds(ID2D1CommandList *list, struct d2d_device_context *context, D2D1_RECT_F *bounds)
{
    struct sink sink;
    HRESULT hr;

    memset(&sink, 0, sizeof(sink));
    sink.ID2D1CommandSink4_iface.lpVtbl = &sink_vtbl;
    sink.context = (ID2D1DeviceContext *)&context->ID2D1DeviceContext6_iface;
    sink.measure = true;
    sink.transform = identity;
    sink.bounds.left = sink.bounds.top = FLT_MAX;
    sink.bounds.right = sink.bounds.bottom = -FLT_MAX;
    hr = ID2D1CommandList_Stream(list, (ID2D1CommandSink *)&sink.ID2D1CommandSink4_iface);
    *bounds = sink.bounds;
    if (!(bounds->left < bounds->right) || !(bounds->top < bounds->bottom)) memset(bounds, 0, sizeof(*bounds));
    return hr;
}

/* Draws a command list to a surface, whose first pixel is at (left, top). */
HRESULT d2d_command_list_draw(ID2D1CommandList *list, struct d2d_device_context *context, IDXGISurface *surface,
        float dpi_x, float dpi_y, LONG left, LONG top)
{
    D2D1_BITMAP_PROPERTIES1 desc;
    ID2D1DeviceContext *target;
    ID2D1Bitmap1 *bitmap;
    struct sink sink;
    HRESULT hr;

    if (FAILED(hr = ID2D1Device6_CreateDeviceContext((ID2D1Device6 *)&context->device->ID2D1Device6_iface,
            D2D1_DEVICE_CONTEXT_OPTIONS_NONE, (ID2D1DeviceContext6 **)&target)))
        return hr;

    memset(&desc, 0, sizeof(desc));
    desc.pixelFormat.format = DXGI_FORMAT_B8G8R8A8_UNORM;
    desc.pixelFormat.alphaMode = D2D1_ALPHA_MODE_PREMULTIPLIED;
    desc.dpiX = dpi_x;
    desc.dpiY = dpi_y;
    desc.bitmapOptions = D2D1_BITMAP_OPTIONS_TARGET;
    if (SUCCEEDED(hr = ID2D1DeviceContext_CreateBitmapFromDxgiSurface(target, surface, &desc, &bitmap)))
    {
        memset(&sink, 0, sizeof(sink));
        sink.ID2D1CommandSink4_iface.lpVtbl = &sink_vtbl;
        sink.context = target;
        sink.base = identity;
        sink.base._31 = -left * 96.0f / dpi_x;
        sink.base._32 = -top * 96.0f / dpi_y;

        ID2D1DeviceContext_SetTarget(target, (ID2D1Image *)bitmap);
        ID2D1DeviceContext_SetDpi(target, dpi_x, dpi_y);
        ID2D1DeviceContext_SetTextAntialiasMode(target, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        ID2D1DeviceContext_BeginDraw(target);
        sink_SetTransform(&sink.ID2D1CommandSink4_iface, &identity);
        hr = ID2D1CommandList_Stream(list, (ID2D1CommandSink *)&sink.ID2D1CommandSink4_iface);
        if (SUCCEEDED(hr)) hr = ID2D1DeviceContext_EndDraw(target, NULL, NULL);
        ID2D1DeviceContext_SetTarget(target, NULL);
        ID2D1Bitmap1_Release(bitmap);
    }
    ID2D1DeviceContext_Release(target);
    return hr;
}

/* A picture as Direct2D's own copy, whatever its format is. */
HRESULT d2d_bitmap_load_wic(struct d2d_device_context *context, IUnknown *source, bool opaque, struct d2d_bitmap **bitmap)
{
    IWICImagingFactory *factory = NULL;
    IWICFormatConverter *converter = NULL;
    IWICBitmapSource *picture = NULL;
    D2D1_BITMAP_PROPERTIES1 desc;
    HRESULT hr;

    *bitmap = NULL;
    memset(&desc, 0, sizeof(desc));
    desc.pixelFormat.format = DXGI_FORMAT_B8G8R8A8_UNORM;
    desc.pixelFormat.alphaMode = opaque ? D2D1_ALPHA_MODE_IGNORE : D2D1_ALPHA_MODE_PREMULTIPLIED;
    desc.dpiX = desc.dpiY = 96.0f;
    if (FAILED(hr = IUnknown_QueryInterface(source, &IID_IWICBitmapSource, (void **)&picture))
            || FAILED(hr = CoCreateInstance(&CLSID_WICImagingFactory, NULL, CLSCTX_INPROC_SERVER,
            &IID_IWICImagingFactory, (void **)&factory))
            || FAILED(hr = IWICImagingFactory_CreateFormatConverter(factory, &converter))
            || FAILED(hr = IWICFormatConverter_Initialize(converter, picture,
            opaque ? &GUID_WICPixelFormat32bppBGR : &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone, NULL, 0.0, WICBitmapPaletteTypeCustom))
            || FAILED(hr = d2d_bitmap_create_from_wic_bitmap(context, (IWICBitmapSource *)converter, &desc, bitmap)))
        WARN("Failed to load the picture %p, hr %#lx.\n", source, hr);
    if (converter) IWICFormatConverter_Release(converter);
    if (factory) IWICImagingFactory_Release(factory);
    if (picture) IWICBitmapSource_Release(picture);
    return hr;
}

/* Images taken from a WIC picture or a DXGI surface. */

struct d2d_image_source
{
    ID2D1ImageSourceFromWic ID2D1ImageSourceFromWic_iface;
    LONG refcount;

    ID2D1Factory *factory;
    IWICBitmapSource *source;
    bool from_wic;
    struct d2d_bitmap *bitmap;
};

static inline struct d2d_image_source *impl_from_ID2D1ImageSourceFromWic(ID2D1ImageSourceFromWic *iface)
{
    return CONTAINING_RECORD(iface, struct d2d_image_source, ID2D1ImageSourceFromWic_iface);
}

static HRESULT STDMETHODCALLTYPE d2d_image_source_QueryInterface(ID2D1ImageSourceFromWic *iface, REFIID iid, void **out)
{
    TRACE("iface %p, iid %s, out %p.\n", iface, debugstr_guid(iid), out);

    if ((IsEqualGUID(iid, &IID_ID2D1ImageSourceFromWic) && impl_from_ID2D1ImageSourceFromWic(iface)->from_wic)
            || IsEqualGUID(iid, &IID_ID2D1ImageSource)
            || IsEqualGUID(iid, &IID_ID2D1Image)
            || IsEqualGUID(iid, &IID_ID2D1Resource)
            || IsEqualGUID(iid, &IID_IUnknown))
    {
        ID2D1ImageSourceFromWic_AddRef(iface);
        *out = iface;
        return S_OK;
    }

    WARN("%s not implemented, returning E_NOINTERFACE.\n", debugstr_guid(iid));
    *out = NULL;
    return E_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE d2d_image_source_AddRef(ID2D1ImageSourceFromWic *iface)
{
    struct d2d_image_source *source = impl_from_ID2D1ImageSourceFromWic(iface);
    ULONG refcount = InterlockedIncrement(&source->refcount);

    TRACE("%p increasing refcount to %lu.\n", iface, refcount);
    return refcount;
}

static ULONG STDMETHODCALLTYPE d2d_image_source_Release(ID2D1ImageSourceFromWic *iface)
{
    struct d2d_image_source *source = impl_from_ID2D1ImageSourceFromWic(iface);
    ULONG refcount = InterlockedDecrement(&source->refcount);

    TRACE("%p decreasing refcount to %lu.\n", iface, refcount);
    if (!refcount)
    {
        ID2D1Bitmap1_Release(&source->bitmap->ID2D1Bitmap1_iface);
        if (source->source) IWICBitmapSource_Release(source->source);
        ID2D1Factory_Release(source->factory);
        free(source);
    }
    return refcount;
}

static void STDMETHODCALLTYPE d2d_image_source_GetFactory(ID2D1ImageSourceFromWic *iface, ID2D1Factory **factory)
{
    TRACE("iface %p, factory %p.\n", iface, factory);
    ID2D1Factory_AddRef(*factory = impl_from_ID2D1ImageSourceFromWic(iface)->factory);
}

static HRESULT STDMETHODCALLTYPE d2d_image_source_OfferResources(ID2D1ImageSourceFromWic *iface)
{
    TRACE("iface %p.\n", iface);
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE d2d_image_source_TryReclaimResources(ID2D1ImageSourceFromWic *iface, BOOL *discarded)
{
    TRACE("iface %p, discarded %p.\n", iface, discarded);
    if (discarded) *discarded = FALSE;
    return S_OK;
}

/* The whole picture is always there. */
static HRESULT STDMETHODCALLTYPE d2d_image_source_EnsureCached(ID2D1ImageSourceFromWic *iface, const D2D1_RECT_U *rect)
{
    TRACE("iface %p, rect %p.\n", iface, rect);
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE d2d_image_source_TrimCache(ID2D1ImageSourceFromWic *iface, const D2D1_RECT_U *rect)
{
    TRACE("iface %p, rect %p.\n", iface, rect);
    return S_OK;
}

static void STDMETHODCALLTYPE d2d_image_source_GetSource(ID2D1ImageSourceFromWic *iface, IWICBitmapSource **source)
{
    TRACE("iface %p, source %p.\n", iface, source);
    if ((*source = impl_from_ID2D1ImageSourceFromWic(iface)->source)) IWICBitmapSource_AddRef(*source);
}

static const ID2D1ImageSourceFromWicVtbl d2d_image_source_vtbl =
{
    d2d_image_source_QueryInterface,
    d2d_image_source_AddRef,
    d2d_image_source_Release,
    d2d_image_source_GetFactory,
    d2d_image_source_OfferResources,
    d2d_image_source_TryReclaimResources,
    d2d_image_source_EnsureCached,
    d2d_image_source_TrimCache,
    d2d_image_source_GetSource,
};

static HRESULT image_source_create(struct d2d_device_context *context, struct d2d_image_source **out)
{
    if (!(*out = calloc(1, sizeof(**out)))) return E_OUTOFMEMORY;
    (*out)->ID2D1ImageSourceFromWic_iface.lpVtbl = &d2d_image_source_vtbl;
    (*out)->refcount = 1;
    ID2D1Factory_AddRef((*out)->factory = context->factory);
    return S_OK;
}

HRESULT d2d_image_source_create_from_wic(struct d2d_device_context *context, IWICBitmapSource *source,
        D2D1_IMAGE_SOURCE_LOADING_OPTIONS options, D2D1_ALPHA_MODE alpha_mode, ID2D1ImageSourceFromWic **out)
{
    struct d2d_image_source *object;
    struct d2d_bitmap *bitmap;
    HRESULT hr;

    *out = NULL;
    if (!source) return E_INVALIDARG;
    if (FAILED(hr = d2d_bitmap_load_wic(context, (IUnknown *)source, alpha_mode == D2D1_ALPHA_MODE_IGNORE, &bitmap)))
        return hr;
    if (FAILED(hr = image_source_create(context, &object)))
    {
        ID2D1Bitmap1_Release(&bitmap->ID2D1Bitmap1_iface);
        return hr;
    }
    object->bitmap = bitmap;
    object->from_wic = true;
    if (!(options & D2D1_IMAGE_SOURCE_LOADING_OPTIONS_RELEASE_SOURCE))
        IWICBitmapSource_AddRef(object->source = source);
    TRACE("Created image source %p.\n", object);
    *out = &object->ID2D1ImageSourceFromWic_iface;
    return S_OK;
}

HRESULT d2d_image_source_create_from_dxgi(struct d2d_device_context *context, IDXGISurface **surfaces, UINT32 count,
        DXGI_COLOR_SPACE_TYPE space, ID2D1ImageSource **out)
{
    struct d2d_image_source *object;
    D2D1_BITMAP_PROPERTIES1 desc;
    struct d2d_bitmap *bitmap;
    DXGI_SURFACE_DESC surface;
    HRESULT hr;

    *out = NULL;
    if (!surfaces || !count) return E_INVALIDARG;
    if (FAILED(hr = IDXGISurface_GetDesc(surfaces[0], &surface))) return hr;
    memset(&desc, 0, sizeof(desc));
    desc.dpiX = desc.dpiY = 96.0f;
    desc.pixelFormat.format = surface.Format;
    desc.pixelFormat.alphaMode = D2D1_ALPHA_MODE_PREMULTIPLIED;
    switch (surface.Format)
    {
        case DXGI_FORMAT_B8G8R8X8_UNORM:
        case DXGI_FORMAT_B8G8R8X8_UNORM_SRGB:
            desc.pixelFormat.alphaMode = D2D1_ALPHA_MODE_IGNORE;
            break;
        case DXGI_FORMAT_B8G8R8A8_UNORM:
        case DXGI_FORMAT_B8G8R8A8_UNORM_SRGB:
        case DXGI_FORMAT_R8G8B8A8_UNORM:
        case DXGI_FORMAT_R8G8B8A8_UNORM_SRGB:
        case DXGI_FORMAT_R10G10B10A2_UNORM:
        case DXGI_FORMAT_R16G16B16A16_UNORM:
        case DXGI_FORMAT_R16G16B16A16_FLOAT:
        case DXGI_FORMAT_R32G32B32A32_FLOAT:
            break;
        default:
            FIXME("Unhandled format %#x, colour space %u.\n", surface.Format, space);
            return D2DERR_UNSUPPORTED_PIXEL_FORMAT;
    }
    if (count > 1)
    {
        FIXME("Unhandled count of surfaces %u.\n", count);
        return E_NOTIMPL;
    }
    if (FAILED(hr = d2d_bitmap_create_shared(context, &IID_IDXGISurface, surfaces[0], &desc, &bitmap))) return hr;
    if (FAILED(hr = image_source_create(context, &object)))
    {
        ID2D1Bitmap1_Release(&bitmap->ID2D1Bitmap1_iface);
        return hr;
    }
    object->bitmap = bitmap;
    TRACE("Created image source %p.\n", object);
    *out = (ID2D1ImageSource *)&object->ID2D1ImageSourceFromWic_iface;
    return S_OK;
}

struct d2d_transformed_image_source
{
    ID2D1TransformedImageSource ID2D1TransformedImageSource_iface;
    LONG refcount;

    ID2D1Factory *factory;
    ID2D1ImageSource *source;
    D2D1_TRANSFORMED_IMAGE_SOURCE_PROPERTIES properties;
};

static inline struct d2d_transformed_image_source *impl_from_ID2D1TransformedImageSource(ID2D1TransformedImageSource *iface)
{
    return CONTAINING_RECORD(iface, struct d2d_transformed_image_source, ID2D1TransformedImageSource_iface);
}

static HRESULT STDMETHODCALLTYPE d2d_transformed_image_source_QueryInterface(ID2D1TransformedImageSource *iface,
        REFIID iid, void **out)
{
    TRACE("iface %p, iid %s, out %p.\n", iface, debugstr_guid(iid), out);

    if (IsEqualGUID(iid, &IID_ID2D1TransformedImageSource)
            || IsEqualGUID(iid, &IID_ID2D1Image)
            || IsEqualGUID(iid, &IID_ID2D1Resource)
            || IsEqualGUID(iid, &IID_IUnknown))
    {
        ID2D1TransformedImageSource_AddRef(iface);
        *out = iface;
        return S_OK;
    }

    WARN("%s not implemented, returning E_NOINTERFACE.\n", debugstr_guid(iid));
    *out = NULL;
    return E_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE d2d_transformed_image_source_AddRef(ID2D1TransformedImageSource *iface)
{
    struct d2d_transformed_image_source *source = impl_from_ID2D1TransformedImageSource(iface);
    ULONG refcount = InterlockedIncrement(&source->refcount);

    TRACE("%p increasing refcount to %lu.\n", iface, refcount);
    return refcount;
}

static ULONG STDMETHODCALLTYPE d2d_transformed_image_source_Release(ID2D1TransformedImageSource *iface)
{
    struct d2d_transformed_image_source *source = impl_from_ID2D1TransformedImageSource(iface);
    ULONG refcount = InterlockedDecrement(&source->refcount);

    TRACE("%p decreasing refcount to %lu.\n", iface, refcount);
    if (!refcount)
    {
        ID2D1ImageSource_Release(source->source);
        ID2D1Factory_Release(source->factory);
        free(source);
    }
    return refcount;
}

static void STDMETHODCALLTYPE d2d_transformed_image_source_GetFactory(ID2D1TransformedImageSource *iface,
        ID2D1Factory **factory)
{
    TRACE("iface %p, factory %p.\n", iface, factory);
    ID2D1Factory_AddRef(*factory = impl_from_ID2D1TransformedImageSource(iface)->factory);
}

static void STDMETHODCALLTYPE d2d_transformed_image_source_GetSource(ID2D1TransformedImageSource *iface,
        ID2D1ImageSource **source)
{
    TRACE("iface %p, source %p.\n", iface, source);
    ID2D1ImageSource_AddRef(*source = impl_from_ID2D1TransformedImageSource(iface)->source);
}

static void STDMETHODCALLTYPE d2d_transformed_image_source_GetProperties(ID2D1TransformedImageSource *iface,
        D2D1_TRANSFORMED_IMAGE_SOURCE_PROPERTIES *properties)
{
    TRACE("iface %p, properties %p.\n", iface, properties);
    *properties = impl_from_ID2D1TransformedImageSource(iface)->properties;
}

static const ID2D1TransformedImageSourceVtbl d2d_transformed_image_source_vtbl =
{
    d2d_transformed_image_source_QueryInterface,
    d2d_transformed_image_source_AddRef,
    d2d_transformed_image_source_Release,
    d2d_transformed_image_source_GetFactory,
    d2d_transformed_image_source_GetSource,
    d2d_transformed_image_source_GetProperties,
};

HRESULT d2d_transformed_image_source_create(ID2D1Factory *factory, ID2D1ImageSource *source,
        const D2D1_TRANSFORMED_IMAGE_SOURCE_PROPERTIES *properties, ID2D1TransformedImageSource **out)
{
    struct d2d_transformed_image_source *object;

    *out = NULL;
    if (!source || !properties || !(properties->scaleX > 0.0f) || !(properties->scaleY > 0.0f)
            || properties->orientation < D2D1_ORIENTATION_DEFAULT
            || properties->orientation > D2D1_ORIENTATION_ROTATE_CLOCKWISE90)
        return E_INVALIDARG;
    if (!(object = calloc(1, sizeof(*object)))) return E_OUTOFMEMORY;
    object->ID2D1TransformedImageSource_iface.lpVtbl = &d2d_transformed_image_source_vtbl;
    object->refcount = 1;
    ID2D1Factory_AddRef(object->factory = factory);
    ID2D1ImageSource_AddRef(object->source = source);
    object->properties = *properties;
    TRACE("Created transformed image source %p.\n", object);
    *out = &object->ID2D1TransformedImageSource_iface;
    return S_OK;
}

/* The pixels of an image source and how they are placed; NULL for any other image. */
struct d2d_bitmap *d2d_image_source_get_bitmap(ID2D1Image *image, D2D1_TRANSFORMED_IMAGE_SOURCE_PROPERTIES *properties)
{
    memset(properties, 0, sizeof(*properties));
    properties->orientation = D2D1_ORIENTATION_DEFAULT;
    properties->scaleX = properties->scaleY = 1.0f;
    properties->interpolationMode = D2D1_INTERPOLATION_MODE_LINEAR;
    if (image->lpVtbl == (const ID2D1ImageVtbl *)&d2d_transformed_image_source_vtbl)
    {
        struct d2d_transformed_image_source *object
                = impl_from_ID2D1TransformedImageSource((ID2D1TransformedImageSource *)image);

        *properties = object->properties;
        image = (ID2D1Image *)object->source;
    }
    if (image->lpVtbl != (const ID2D1ImageVtbl *)&d2d_image_source_vtbl) return NULL;
    return impl_from_ID2D1ImageSourceFromWic((ID2D1ImageSourceFromWic *)image)->bitmap;
}
