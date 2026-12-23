/*
 * What Direct2D works out about geometries: combining two of them, their
 * outline, their stroke with its dashes, joins and caps, their length.
 *
 * This library is free software; you can redistribute it and/or
 * modify it under the terms of the GNU Lesser General Public
 * License as published by the Free Software Foundation; either
 * version 2.1 of the License, or (at your option) any later version.
 *
 * Every geometry is first turned into straight lines, by its own Simplify().
 * The result of an operation is then made of straight lines too, within the
 * tolerance that the program asked for.
 */

#include "d2d1_private.h"
#include <float.h>
#include <limits.h>

/* --- the polygons --- */

struct d2d_polyline
{
    D2D1_POINT_2F *points;
    size_t size, count;
    bool filled, closed;
};

struct d2d_polylines
{
    struct d2d_polyline *lines;
    size_t size, count;
    D2D1_FILL_MODE fill_mode;
    bool failed;
};

static void polylines_cleanup(struct d2d_polylines *p)
{
    size_t i;

    for (i = 0; i < p->count; ++i)
        free(p->lines[i].points);
    free(p->lines);
    memset(p, 0, sizeof(*p));
}

static struct d2d_polyline *polylines_add(struct d2d_polylines *p, bool filled, bool closed)
{
    struct d2d_polyline *line;

    if (!d2d_array_reserve((void **)&p->lines, &p->size, p->count + 1, sizeof(*p->lines)))
    {
        p->failed = true;
        return NULL;
    }
    line = &p->lines[p->count++];
    memset(line, 0, sizeof(*line));
    line->filled = filled;
    line->closed = closed;
    return line;
}

static void polyline_add(struct d2d_polylines *p, struct d2d_polyline *line, float x, float y)
{
    if (!line)
        return;
    if (!d2d_array_reserve((void **)&line->points, &line->size, line->count + 1, sizeof(*line->points)))
    {
        p->failed = true;
        return;
    }
    line->points[line->count].x = x;
    line->points[line->count++].y = y;
}

/* --- combining polygons ---
 *
 * The edges are put on a grid of integers and cut where they meet, so that what is inside
 * can be told exactly on both sides of each edge. The edges that separate the inside of the
 * result from its outside are then linked again. */

struct d2d_grid_edge
{
    /* From the lowest y, or from the lowest x when it is horizontal. */
    INT64 x0, y0, x1, y1;
    /* How many times each of the two geometries goes along it. */
    int w[2];
};

struct d2d_grid_edges
{
    struct d2d_grid_edge *e;
    size_t size, count;
    bool failed;
};

struct d2d_grid_cut
{
    size_t edge;
    INT64 x, y;
    double t;
};

struct d2d_grid_cuts
{
    struct d2d_grid_cut *c;
    size_t size, count;
    bool failed;
};

static void grid_add_edge(struct d2d_grid_edges *edges, INT64 x0, INT64 y0, INT64 x1, INT64 y1, int w0, int w1)
{
    struct d2d_grid_edge *e;

    if (x0 == x1 && y0 == y1)
        return;
    if (!d2d_array_reserve((void **)&edges->e, &edges->size, edges->count + 1, sizeof(*edges->e)))
    {
        edges->failed = true;
        return;
    }
    e = &edges->e[edges->count++];
    if (y0 < y1 || (y0 == y1 && x0 < x1))
    {
        e->x0 = x0; e->y0 = y0; e->x1 = x1; e->y1 = y1;
        e->w[0] = w0; e->w[1] = w1;
    }
    else
    {
        e->x0 = x1; e->y0 = y1; e->x1 = x0; e->y1 = y0;
        e->w[0] = -w0; e->w[1] = -w1;
    }
}

static int __cdecl grid_edge_compare(const void *a, const void *b)
{
    const struct d2d_grid_edge *e = a, *f = b;

    if (e->y0 != f->y0) return e->y0 < f->y0 ? -1 : 1;
    if (e->x0 != f->x0) return e->x0 < f->x0 ? -1 : 1;
    if (e->y1 != f->y1) return e->y1 < f->y1 ? -1 : 1;
    if (e->x1 != f->x1) return e->x1 < f->x1 ? -1 : 1;
    return 0;
}

/* Sort the edges and make one of those that are on top of each other. */
static void grid_merge(struct d2d_grid_edges *edges)
{
    size_t i, n = 0;

    if (!edges->count)
        return;
    qsort(edges->e, edges->count, sizeof(*edges->e), grid_edge_compare);
    for (i = 1; i < edges->count; ++i)
    {
        if (!grid_edge_compare(&edges->e[n], &edges->e[i]))
        {
            edges->e[n].w[0] += edges->e[i].w[0];
            edges->e[n].w[1] += edges->e[i].w[1];
            continue;
        }
        if (edges->e[n].w[0] || edges->e[n].w[1])
            ++n;
        edges->e[n] = edges->e[i];
    }
    if (edges->e[n].w[0] || edges->e[n].w[1])
        ++n;
    edges->count = n;
}

static INT64 grid_side(const struct d2d_grid_edge *e, INT64 x, INT64 y)
{
    return (e->x1 - e->x0) * (y - e->y0) - (e->y1 - e->y0) * (x - e->x0);
}

static void grid_cut(struct d2d_grid_cuts *cuts, const struct d2d_grid_edges *edges, size_t edge, INT64 x, INT64 y)
{
    const struct d2d_grid_edge *e = &edges->e[edge];
    struct d2d_grid_cut *c;

    if ((x == e->x0 && y == e->y0) || (x == e->x1 && y == e->y1))
        return;
    if (!d2d_array_reserve((void **)&cuts->c, &cuts->size, cuts->count + 1, sizeof(*cuts->c)))
    {
        cuts->failed = true;
        return;
    }
    c = &cuts->c[cuts->count++];
    c->edge = edge;
    c->x = x;
    c->y = y;
    c->t = (double)(x - e->x0) * (double)(e->x1 - e->x0) + (double)(y - e->y0) * (double)(e->y1 - e->y0);
}

/* Whether an end of another edge is on "e", or less than a step of the grid away from it, which
 * is as good: two edges that leave a point almost in the same direction would otherwise be cut
 * again and again, one step further each time. "side" is what grid_side() says. */
static bool grid_on_edge(const struct d2d_grid_edge *e, INT64 side, INT64 x, INT64 y)
{
    double dx = e->x1 - e->x0, dy = e->y1 - e->y0, length = dx * dx + dy * dy, t;

    if ((double)side * (double)side > 0.64 * length)
        return false;
    t = (double)(x - e->x0) * dx + (double)(y - e->y0) * dy;
    return t > 0.0 && t < length;
}

static void grid_meet(struct d2d_grid_cuts *cuts, const struct d2d_grid_edges *edges, size_t i, size_t j)
{
    const struct d2d_grid_edge *e = &edges->e[i], *f = &edges->e[j];
    size_t before = cuts->count;
    INT64 a, b, c, d;
    double t;

    if (max(e->x0, e->x1) + 1 < min(f->x0, f->x1) || max(f->x0, f->x1) + 1 < min(e->x0, e->x1))
        return;

    a = grid_side(f, e->x0, e->y0);
    b = grid_side(f, e->x1, e->y1);
    c = grid_side(e, f->x0, f->y0);
    d = grid_side(e, f->x1, f->y1);

    if (grid_on_edge(f, a, e->x0, e->y0)) grid_cut(cuts, edges, j, e->x0, e->y0);
    if (grid_on_edge(f, b, e->x1, e->y1)) grid_cut(cuts, edges, j, e->x1, e->y1);
    if (grid_on_edge(e, c, f->x0, f->y0)) grid_cut(cuts, edges, i, f->x0, f->y0);
    if (grid_on_edge(e, d, f->x1, f->y1)) grid_cut(cuts, edges, i, f->x1, f->y1);

    if (cuts->count != before || !a || !b || !c || !d || (a > 0) == (b > 0) || (c > 0) == (d > 0))
        return;

    t = (double)a / ((double)a - (double)b);
    a = e->x0 + (INT64)floor(t * (double)(e->x1 - e->x0) + 0.5);
    b = e->y0 + (INT64)floor(t * (double)(e->y1 - e->y0) + 0.5);
    grid_cut(cuts, edges, i, a, b);
    grid_cut(cuts, edges, j, a, b);
}

static int __cdecl grid_cut_compare(const void *a, const void *b)
{
    const struct d2d_grid_cut *c = a, *d = b;

    if (c->edge != d->edge) return c->edge < d->edge ? -1 : 1;
    if (c->t != d->t) return c->t < d->t ? -1 : 1;
    return 0;
}

/* Cut the edges where they meet. A cut moves them by up to half a step of the grid, so new
 * crossings may come out of it, less and less of them. */
static void grid_split(struct d2d_grid_edges *edges)
{
    struct d2d_grid_cuts cuts = {0};
    size_t i, j, k, n, count, active_size = 0, *active = NULL;
    unsigned int pass;

    for (pass = 0; pass < 32; ++pass)
    {
        grid_merge(edges);
        cuts.count = 0;
        for (i = 0, count = 0; i < edges->count; ++i)
        {
            for (j = 0, n = 0; j < count; ++j)
            {
                if (edges->e[active[j]].y1 + 1 < edges->e[i].y0)
                    continue;
                grid_meet(&cuts, edges, active[j], i);
                active[n++] = active[j];
            }
            count = n;
            if (!d2d_array_reserve((void **)&active, &active_size, count + 1, sizeof(*active)))
            {
                edges->failed = true;
                break;
            }
            active[count++] = i;
        }
        if (cuts.failed)
            edges->failed = true;
        if (!cuts.count || edges->failed)
            break;

        qsort(cuts.c, cuts.count, sizeof(*cuts.c), grid_cut_compare);
        for (i = 0; i < cuts.count; i = k)
        {
            struct d2d_grid_edge e = edges->e[cuts.c[i].edge];
            INT64 x = e.x0, y = e.y0;

            for (k = i; k < cuts.count && cuts.c[k].edge == cuts.c[i].edge; ++k)
            {
                grid_add_edge(edges, x, y, cuts.c[k].x, cuts.c[k].y, e.w[0], e.w[1]);
                x = cuts.c[k].x;
                y = cuts.c[k].y;
            }
            grid_add_edge(edges, x, y, e.x1, e.y1, e.w[0], e.w[1]);
            edges->e[cuts.c[i].edge].w[0] = edges->e[cuts.c[i].edge].w[1] = 0;
        }
    }
    grid_merge(edges);
    free(active);
    free(cuts.c);
}

struct d2d_grid_query
{
    size_t edge;
    INT64 y;    /* Twice the one of the middle of the edge. */
};

static int __cdecl grid_query_compare(const void *a, const void *b)
{
    const struct d2d_grid_query *q = a, *r = b;

    if (q->y != r->y) return q->y < r->y ? -1 : 1;
    return 0;
}

static bool grid_is_inside(int w, D2D1_FILL_MODE mode)
{
    return mode == D2D1_FILL_MODE_WINDING ? w != 0 : w & 1;
}

static bool grid_combine(bool a, bool b, D2D1_COMBINE_MODE op)
{
    switch (op)
    {
        case D2D1_COMBINE_MODE_INTERSECT: return a && b;
        case D2D1_COMBINE_MODE_XOR: return a != b;
        case D2D1_COMBINE_MODE_EXCLUDE: return a && !b;
        default: return a || b;
    }
}

struct d2d_grid_vector
{
    INT64 x0, y0, x1, y1;
    bool used;
};

static int __cdecl grid_vector_compare(const void *a, const void *b)
{
    const struct d2d_grid_vector *v = a, *w = b;

    if (v->y0 != w->y0) return v->y0 < w->y0 ? -1 : 1;
    if (v->x0 != w->x0) return v->x0 < w->x0 ? -1 : 1;
    return 0;
}

/* The vectors that start at (x, y). */
static size_t grid_find(const struct d2d_grid_vector *v, size_t count, INT64 x, INT64 y)
{
    size_t low = 0, high = count, mid;

    while (low < high)
    {
        mid = low + (high - low) / 2;
        if (v[mid].y0 < y || (v[mid].y0 == y && v[mid].x0 < x))
            low = mid + 1;
        else
            high = mid;
    }
    return low;
}

/* Add the closed line of "points", without the points that are on the line of their neighbours. */
static void grid_add_loop(struct d2d_polylines *out, INT64 (*points)[2], size_t count, double scale)
{
    struct d2d_polyline *line;
    size_t i, n = 0;

    for (i = 0; i < count; ++i)
    {
        const INT64 *next = points[(i + 1) % count];
        const INT64 *prev = n ? points[n - 1] : points[count - 1];
        double ax = points[i][0] - prev[0], ay = points[i][1] - prev[1];
        double bx = next[0] - points[i][0], by = next[1] - points[i][1];
        double cx = next[0] - prev[0], cy = next[1] - prev[1];

        if (fabs(ax * by - ay * bx) <= sqrt(cx * cx + cy * cy) && ax * bx + ay * by >= 0.0)
            continue;
        points[n][0] = points[i][0];
        points[n++][1] = points[i][1];
    }
    if (n < 3 || !(line = polylines_add(out, true, true)))
        return;
    for (i = 0; i < n; ++i)
        polyline_add(out, line, points[i][0] / scale, points[i][1] / scale);
}

/* "b" may be NULL. Only what is filled counts. */
static HRESULT polylines_combine(const struct d2d_polylines *a, const struct d2d_polylines *b,
        D2D1_COMBINE_MODE op, struct d2d_polylines *out)
{
    const float limit = 1 << 20;
    struct d2d_grid_vector *vectors = NULL;
    struct d2d_grid_query *queries = NULL;
    struct d2d_grid_edges edges = {0};
    size_t i, j, k, n, count, *active = NULL, active_size = 0, points_size = 0, vector_count = 0;
    INT64 (*points)[2] = NULL;
    double scale = 65536.0;
    float extent = 0.0f;
    unsigned int g;
    HRESULT hr = E_OUTOFMEMORY;

    memset(out, 0, sizeof(*out));
    out->fill_mode = D2D1_FILL_MODE_ALTERNATE;

    for (g = 0; g < 2; ++g)
    {
        const struct d2d_polylines *p = g ? b : a;

        for (i = 0; p && i < p->count; ++i)
            for (j = 0; p->lines[i].filled && j < p->lines[i].count; ++j)
                extent = max(extent, max(fabsf(p->lines[i].points[j].x), fabsf(p->lines[i].points[j].y)));
    }
    extent = min(extent, limit);
    while (scale * extent > (double)(1 << 28))
        scale /= 2.0;

    for (g = 0; g < 2; ++g)
    {
        const struct d2d_polylines *p = g ? b : a;

        for (i = 0; p && i < p->count; ++i)
        {
            const struct d2d_polyline *line = &p->lines[i];
            INT64 x0 = 0, y0 = 0, x, y;

            if (!line->filled || line->count < 3)
                continue;
            for (j = 0; j <= line->count; ++j)
            {
                const D2D1_POINT_2F *q = &line->points[j % line->count];

                x = floor(max(-limit, min(q->x, limit)) * scale + 0.5);
                y = floor(max(-limit, min(q->y, limit)) * scale + 0.5);
                if (j)
                    grid_add_edge(&edges, x0, y0, x, y, !g, g);
                x0 = x;
                y0 = y;
            }
        }
    }

    grid_split(&edges);
    if (edges.failed)
        goto done;
    if (!edges.count)
    {
        hr = S_OK;
        goto done;
    }

    if (!(queries = malloc(edges.count * sizeof(*queries))) || !(vectors = calloc(edges.count, sizeof(*vectors))))
        goto done;
    for (i = 0; i < edges.count; ++i)
    {
        queries[i].edge = i;
        queries[i].y = edges.e[i].y0 + edges.e[i].y1;
    }
    qsort(queries, edges.count, sizeof(*queries), grid_query_compare);

    for (i = 0, k = 0, count = 0; i < edges.count; ++i)
    {
        const struct d2d_grid_edge *e = &edges.e[queries[i].edge];
        INT64 y = queries[i].y, x = e->x0 + e->x1;
        int w[2] = {0, 0};
        bool left, right;

        for (; k < edges.count && 2 * edges.e[k].y0 <= y; ++k)
        {
            if (edges.e[k].y0 == edges.e[k].y1)
                continue;
            if (!d2d_array_reserve((void **)&active, &active_size, count + 1, sizeof(*active)))
                goto done;
            active[count++] = k;
        }
        for (j = 0, n = 0; j < count; ++j)
        {
            const struct d2d_grid_edge *f = &edges.e[active[j]];

            if (2 * f->y1 <= y)
                continue;
            active[n++] = active[j];
            /* On the right of the edge, seen from its start: the edge is at a lower x. */
            if (f != e && (f->x1 - f->x0) * (y - 2 * f->y0) - (f->y1 - f->y0) * (x - 2 * f->x0) < 0)
            {
                w[0] += f->w[0];
                w[1] += f->w[1];
            }
        }
        count = n;

        left = grid_combine(grid_is_inside(w[0], a->fill_mode), b && grid_is_inside(w[1], b->fill_mode), op);
        w[0] += e->w[0];
        w[1] += e->w[1];
        right = grid_combine(grid_is_inside(w[0], a->fill_mode), b && grid_is_inside(w[1], b->fill_mode), op);
        if (left == right)
            continue;
        /* The inside is always on the same side of a vector. */
        vectors[vector_count].x0 = left ? e->x0 : e->x1;
        vectors[vector_count].y0 = left ? e->y0 : e->y1;
        vectors[vector_count].x1 = left ? e->x1 : e->x0;
        vectors[vector_count++].y1 = left ? e->y1 : e->y0;
    }

    qsort(vectors, vector_count, sizeof(*vectors), grid_vector_compare);
    for (i = 0; i < vector_count; ++i)
    {
        struct d2d_grid_vector *v = &vectors[i];

        if (v->used)
            continue;
        for (n = 0; v; )
        {
            double angle, best = 0.0, back = atan2((double)(v->y0 - v->y1), (double)(v->x0 - v->x1));
            struct d2d_grid_vector *next = NULL;

            if (!d2d_array_reserve((void **)&points, &points_size, n + 1, sizeof(*points)))
                goto done;
            points[n][0] = v->x0;
            points[n++][1] = v->y0;
            v->used = true;
            if (v->x1 == vectors[i].x0 && v->y1 == vectors[i].y0)
                break;

            for (j = grid_find(vectors, vector_count, v->x1, v->y1); j < vector_count
                    && vectors[j].x0 == v->x1 && vectors[j].y0 == v->y1; ++j)
            {
                if (vectors[j].used)
                    continue;
                angle = back - atan2((double)(vectors[j].y1 - vectors[j].y0), (double)(vectors[j].x1 - vectors[j].x0));
                while (angle <= 0.0)
                    angle += 2.0 * M_PI;
                if (!next || angle < best)
                {
                    best = angle;
                    next = &vectors[j];
                }
            }
            v = next;
        }
        grid_add_loop(out, points, n, scale);
    }
    hr = out->failed ? E_OUTOFMEMORY : S_OK;

done:
    if (FAILED(hr))
        polylines_cleanup(out);
    free(points);
    free(active);
    free(vectors);
    free(queries);
    free(edges.e);
    return hr;
}

static double polylines_area(const struct d2d_polylines *p)
{
    double area = 0.0;
    size_t i, j;

    for (i = 0; i < p->count; ++i)
    {
        const struct d2d_polyline *line = &p->lines[i];

        for (j = 0; j < line->count; ++j)
        {
            const D2D1_POINT_2F *q = &line->points[j], *r = &line->points[(j + 1) % line->count];

            area += (double)q->x * r->y - (double)r->x * q->y;
        }
    }
    return area / 2.0;
}

static double polylines_length(const struct d2d_polylines *p)
{
    double length = 0.0;
    size_t i, j;

    for (i = 0; i < p->count; ++i)
    {
        const struct d2d_polyline *line = &p->lines[i];

        for (j = 1; j < line->count + line->closed; ++j)
            length += hypot((double)line->points[j % line->count].x - line->points[j - 1].x,
                    (double)line->points[j % line->count].y - line->points[j - 1].y);
    }
    return length;
}

/* --- strokes ---
 *
 * A stroke is made of convex pieces, one for each line, join and cap, all with the same
 * orientation: what it covers is where the winding number is not zero. */

struct d2d_pen
{
    struct d2d_polylines *out;
    float width;    /* Half of the one of the stroke. */
    float step;     /* The angle between the points of an arc. */
    D2D1_LINE_JOIN join;
    float miter_limit;
};

static void pen_piece(struct d2d_pen *pen, D2D1_POINT_2F *p, unsigned int count)
{
    struct d2d_polyline *line = polylines_add(pen->out, true, true);
    float area = 0.0f;
    unsigned int i;

    for (i = 1; i + 1 < count; ++i)
        area += (p[i].x - p[0].x) * (p[i + 1].y - p[0].y) - (p[i + 1].x - p[0].x) * (p[i].y - p[0].y);
    for (i = 0; i < count; ++i)
    {
        const D2D1_POINT_2F *q = &p[area < 0.0f ? count - 1 - i : i];

        polyline_add(pen->out, line, q->x, q->y);
    }
}

/* The part of a disc between two angles, "sweep" being up to half a turn. */
static void pen_fan(struct d2d_pen *pen, const D2D1_POINT_2F *centre, float start, float sweep)
{
    unsigned int i, count = min(62, 1 + (unsigned int)(fabsf(sweep) / pen->step));
    D2D1_POINT_2F p[64];

    p[0] = *centre;
    for (i = 0; i <= count; ++i)
    {
        p[i + 1].x = centre->x + pen->width * cosf(start + sweep * i / count);
        p[i + 1].y = centre->y + pen->width * sinf(start + sweep * i / count);
    }
    pen_piece(pen, p, count + 2);
}

/* "d" is the direction of the line towards its end, of length 1. */
static void pen_cap(struct d2d_pen *pen, const D2D1_POINT_2F *p, D2D1_POINT_2F d, D2D1_CAP_STYLE cap)
{
    float w = pen->width;
    D2D1_POINT_2F q[4];

    switch (cap)
    {
        case D2D1_CAP_STYLE_ROUND:
            pen_fan(pen, p, atan2f(d.y, d.x) - M_PI_2, M_PI);
            break;

        case D2D1_CAP_STYLE_SQUARE:
            d2d_point_set(&q[0], p->x - d.y * w, p->y + d.x * w);
            d2d_point_set(&q[1], q[0].x + d.x * w, q[0].y + d.y * w);
            d2d_point_set(&q[3], p->x + d.y * w, p->y - d.x * w);
            d2d_point_set(&q[2], q[3].x + d.x * w, q[3].y + d.y * w);
            pen_piece(pen, q, 4);
            break;

        case D2D1_CAP_STYLE_TRIANGLE:
            d2d_point_set(&q[0], p->x - d.y * w, p->y + d.x * w);
            d2d_point_set(&q[1], p->x + d.x * w, p->y + d.y * w);
            d2d_point_set(&q[2], p->x + d.y * w, p->y - d.x * w);
            pen_piece(pen, q, 3);
            break;

        default:
            break;
    }
}

static void pen_join(struct d2d_pen *pen, const D2D1_POINT_2F *p, const D2D1_POINT_2F *d, const D2D1_POINT_2F *e)
{
    float cross = d->x * e->y - d->y * e->x, dot = d->x * e->x + d->y * e->y;
    /* The outside of the turn. */
    float side = cross > 0.0f ? -pen->width : pen->width;
    float half_cos, limit, t;
    D2D1_POINT_2F q[5], m;

    if (fabsf(cross) < 1e-6f && dot > 0.0f)
        return;

    q[0] = *p;
    d2d_point_set(&q[1], p->x - d->y * side, p->y + d->x * side);
    d2d_point_set(&q[2], p->x - e->y * side, p->y + e->x * side);

    if (pen->join == D2D1_LINE_JOIN_ROUND)
    {
        pen_fan(pen, p, atan2f(d->x * side, -d->y * side), atan2f(cross, dot));
        return;
    }

    /* The cosine of half of the turn; the miter is its inverse, in widths of the stroke. */
    half_cos = sqrtf(max(0.0f, (1.0f + dot) / 2.0f));
    limit = max(1.0f, pen->miter_limit);

    if (pen->join == D2D1_LINE_JOIN_BEVEL || (pen->join == D2D1_LINE_JOIN_MITER_OR_BEVEL && half_cos * limit < 1.0f))
    {
        pen_piece(pen, q, 3);
        return;
    }

    if (half_cos * limit >= 1.0f)
    {
        t = pen->width * sqrtf(max(0.0f, 1.0f - half_cos * half_cos)) / half_cos;
        q[3] = q[2];
        d2d_point_set(&q[2], q[1].x + d->x * t, q[1].y + d->y * t);
        pen_piece(pen, q, 4);
        return;
    }

    /* A miter that is too long is cut at the limit. */
    d2d_point_set(&m, d->x - e->x, d->y - e->y);
    t = sqrtf(m.x * m.x + m.y * m.y);
    d2d_point_set(&m, m.x / t, m.y / t);
    q[4] = q[2];
    t = limit * pen->width - ((q[1].x - p->x) * m.x + (q[1].y - p->y) * m.y);
    t = max(t, 0.0f) / max(1e-6f, d->x * m.x + d->y * m.y);
    d2d_point_set(&q[2], q[1].x + d->x * t, q[1].y + d->y * t);
    d2d_point_set(&q[3], q[4].x - e->x * t, q[4].y - e->y * t);
    pen_piece(pen, q, 5);
}

static bool pen_direction(D2D1_POINT_2F *d, const D2D1_POINT_2F *p, const D2D1_POINT_2F *q)
{
    float x = q->x - p->x, y = q->y - p->y, l = hypotf(x, y);

    if (!(l > 1e-6f))
        return false;
    d2d_point_set(d, x / l, y / l);
    return true;
}

/* The points have to be all different from the ones next to them. "direction" is for a line that
 * is only a point. */
static void pen_line(struct d2d_pen *pen, const D2D1_POINT_2F *p, size_t count, bool closed,
        D2D1_CAP_STYLE start_cap, D2D1_CAP_STYLE end_cap, D2D1_POINT_2F direction)
{
    D2D1_POINT_2F d, first = direction, prev = direction, q[4], back;
    float w = pen->width;
    bool any = false;
    size_t i;

    for (i = 0; i + 1 < count + closed; ++i)
    {
        const D2D1_POINT_2F *a = &p[i], *b = &p[(i + 1) % count];

        if (!pen_direction(&d, a, b))
            continue;
        d2d_point_set(&q[0], a->x - d.y * w, a->y + d.x * w);
        d2d_point_set(&q[1], b->x - d.y * w, b->y + d.x * w);
        d2d_point_set(&q[2], b->x + d.y * w, b->y - d.x * w);
        d2d_point_set(&q[3], a->x + d.y * w, a->y - d.x * w);
        pen_piece(pen, q, 4);
        if (any)
            pen_join(pen, a, &prev, &d);
        else
            first = d;
        any = true;
        prev = d;
    }

    if (closed)
    {
        pen_join(pen, &p[0], &prev, &first);
        return;
    }
    d2d_point_set(&back, -first.x, -first.y);
    pen_cap(pen, &p[0], back, start_cap);
    pen_cap(pen, &p[count - 1], prev, end_cap);
}

/* The pieces of the stroke of "in". "tolerance" is about the round parts. */
#define DASH(i) (max(0.0f, style->dashes[(i) % dash_count]) * 2.0f * pen.width)
static HRESULT polylines_widen(const struct d2d_polylines *in, float width, const struct d2d_stroke_style *style,
        float tolerance, struct d2d_polylines *out)
{
    D2D1_CAP_STYLE start_cap = D2D1_CAP_STYLE_FLAT, end_cap = D2D1_CAP_STYLE_FLAT, dash_cap = D2D1_CAP_STYLE_FLAT;
    const D2D1_POINT_2F right = {1.0f, 0.0f};
    struct d2d_pen pen = {.out = out, .width = fabsf(width) / 2.0f, .miter_limit = 10.0f};
    float pattern = 0.0f, offset = 0.0f;
    D2D1_POINT_2F *points = NULL, *dash = NULL;
    size_t points_size = 0, dash_size = 0;
    unsigned int dash_count = 0;
    size_t i, j, n;

    memset(out, 0, sizeof(*out));
    out->fill_mode = D2D1_FILL_MODE_WINDING;
    if (!pen.width)
        return S_OK;

    pen.step = tolerance < pen.width ? 2.0f * acosf(1.0f - tolerance / pen.width) : M_PI_4;
    pen.step = max(M_PI / 60.0f, min(pen.step, M_PI_4));
    if (style)
    {
        start_cap = style->desc.startCap;
        end_cap = style->desc.endCap;
        dash_cap = style->desc.dashCap;
        pen.join = style->desc.lineJoin;
        pen.miter_limit = style->desc.miterLimit;
        dash_count = style->dash_count;
        for (i = 0; i < dash_count; ++i)
            pattern += max(0.0f, style->dashes[i]);
        /* An odd pattern is repeated with the lines and the spaces exchanged. */
        if (dash_count & 1)
            pattern *= 2.0f;
        pattern *= 2.0f * pen.width;
        if (!(pattern > 0.0f) || polylines_length(in) / pattern > 100000.0)
            dash_count = 0;
        if (dash_count)
        {
            offset = fmodf(style->desc.dashOffset * 2.0f * pen.width, pattern);
            if (offset < 0.0f)
                offset += pattern;
        }
    }

    for (i = 0; i < in->count; ++i)
    {
        const struct d2d_polyline *line = &in->lines[i];
        bool closed = line->closed, on = true, first_on, first_dash = true;
        D2D1_POINT_2F d = right, first_direction = right;
        unsigned int index = 0;
        size_t count;
        float left;

        if (!d2d_array_reserve((void **)&points, &points_size, line->count + 1, sizeof(*points)))
            goto failed;
        for (j = 0, n = 0; j < line->count; ++j)
            if (!n || pen_direction(&d, &points[n - 1], &line->points[j]))
                points[n++] = line->points[j];
        while (closed && n > 1 && !pen_direction(&d, &points[n - 1], &points[0]))
            --n;
        if (!n)
            continue;
        if (n < 2)
        {
            if (!closed)
                pen_line(&pen, points, 1, false, start_cap, end_cap, right);
            continue;
        }
        if (n < 3)
            closed = false;

        if (!dash_count)
        {
            pen_line(&pen, points, n, closed, start_cap, end_cap, right);
            continue;
        }

        if (closed)
            points[n++] = points[0];
        if (!d2d_array_reserve((void **)&dash, &dash_size, n + 2, sizeof(*dash)))
            goto failed;

        for (left = offset; left > 0.0f && left >= DASH(index); ++index)
            left -= DASH(index);
        left = DASH(index) - left;
        on = first_on = !(index & 1);
        pen_direction(&first_direction, &points[0], &points[1]);
        dash[0] = points[0];
        count = 1;

        for (j = 0; j + 1 < n; ++j)
        {
            float length = hypotf(points[j + 1].x - points[j].x, points[j + 1].y - points[j].y), at = 0.0f;
            D2D1_POINT_2F p;

            pen_direction(&d, &points[j], &points[j + 1]);
            while (length - at > left)
            {
                at += left;
                d2d_point_set(&p, points[j].x + d.x * at, points[j].y + d.y * at);
                if (on)
                {
                    dash[count++] = p;
                    /* The start of a closed line is looked at in the end. */
                    pen_line(&pen, dash, count, false, !first_dash ? dash_cap
                            : closed ? D2D1_CAP_STYLE_FLAT : start_cap, dash_cap, d);
                }
                first_dash = false;
                on = !on;
                ++index;
                left = DASH(index);
                dash[0] = p;
                count = 1;
            }
            left -= length - at;
            if (on)
                dash[count++] = points[j + 1];
        }

        if (on && closed && first_on)
        {
            pen_line(&pen, dash, count, false, first_dash ? D2D1_CAP_STYLE_FLAT : dash_cap, D2D1_CAP_STYLE_FLAT, d);
            pen_join(&pen, &points[0], &d, &first_direction);
        }
        else if (on)
        {
            pen_line(&pen, dash, count, false, first_dash && !closed ? start_cap : dash_cap,
                    closed ? dash_cap : end_cap, d);
        }
        else if (closed && first_on)
        {
            D2D1_POINT_2F back = {-first_direction.x, -first_direction.y};

            pen_cap(&pen, &points[0], back, dash_cap);
        }
    }

    free(dash);
    free(points);
    if (!out->failed)
        return S_OK;
    polylines_cleanup(out);
    return E_OUTOFMEMORY;

failed:
    free(dash);
    free(points);
    polylines_cleanup(out);
    return E_OUTOFMEMORY;
}

#undef DASH

/* --- from a geometry to its lines and back --- */

struct d2d_polyline_sink
{
    ID2D1SimplifiedGeometrySink ID2D1SimplifiedGeometrySink_iface;
    struct d2d_polylines *out;
    struct d2d_polyline *line;
    /* For a stroke, the segments without one are left out: the line is cut there. */
    bool stroke, skip, cut;
    D2D1_POINT_2F start;
};

static struct d2d_polyline_sink *impl_from_sink(ID2D1SimplifiedGeometrySink *iface)
{
    return CONTAINING_RECORD(iface, struct d2d_polyline_sink, ID2D1SimplifiedGeometrySink_iface);
}

static HRESULT STDMETHODCALLTYPE polyline_sink_QueryInterface(ID2D1SimplifiedGeometrySink *iface,
        REFIID iid, void **out)
{
    if (IsEqualGUID(iid, &IID_ID2D1SimplifiedGeometrySink) || IsEqualGUID(iid, &IID_IUnknown))
    {
        *out = iface;
        return S_OK;
    }
    *out = NULL;
    return E_NOINTERFACE;
}

/* It lives on the stack of who uses it. */
static ULONG STDMETHODCALLTYPE polyline_sink_AddRef(ID2D1SimplifiedGeometrySink *iface)
{
    return 2;
}

static ULONG STDMETHODCALLTYPE polyline_sink_Release(ID2D1SimplifiedGeometrySink *iface)
{
    return 1;
}

static void STDMETHODCALLTYPE polyline_sink_SetFillMode(ID2D1SimplifiedGeometrySink *iface, D2D1_FILL_MODE mode)
{
    impl_from_sink(iface)->out->fill_mode = mode;
}

static void STDMETHODCALLTYPE polyline_sink_SetSegmentFlags(ID2D1SimplifiedGeometrySink *iface, D2D1_PATH_SEGMENT flags)
{
    struct d2d_polyline_sink *sink = impl_from_sink(iface);

    sink->skip = sink->stroke && (flags & D2D1_PATH_SEGMENT_FORCE_UNSTROKED);
}

static void STDMETHODCALLTYPE polyline_sink_BeginFigure(ID2D1SimplifiedGeometrySink *iface,
        D2D1_POINT_2F start, D2D1_FIGURE_BEGIN begin)
{
    struct d2d_polyline_sink *sink = impl_from_sink(iface);

    sink->line = polylines_add(sink->out, begin == D2D1_FIGURE_BEGIN_FILLED, false);
    polyline_add(sink->out, sink->line, start.x, start.y);
    sink->start = start;
    sink->cut = false;
}

static void STDMETHODCALLTYPE polyline_sink_AddLines(ID2D1SimplifiedGeometrySink *iface,
        const D2D1_POINT_2F *points, UINT32 count)
{
    struct d2d_polyline_sink *sink = impl_from_sink(iface);
    UINT32 i;

    for (i = 0; i < count; ++i)
    {
        if (sink->skip)
        {
            sink->cut = true;
            if (sink->line && sink->line->count > 1)
                sink->line = polylines_add(sink->out, sink->line->filled, false);
            else if (sink->line)
                sink->line->count = 0;
        }
        polyline_add(sink->out, sink->line, points[i].x, points[i].y);
    }
}

static void STDMETHODCALLTYPE polyline_sink_AddBeziers(ID2D1SimplifiedGeometrySink *iface,
        const D2D1_BEZIER_SEGMENT *beziers, UINT32 count)
{
    UINT32 i;

    for (i = 0; i < count; ++i)
        polyline_sink_AddLines(iface, &beziers[i].point3, 1);
}

static void STDMETHODCALLTYPE polyline_sink_EndFigure(ID2D1SimplifiedGeometrySink *iface, D2D1_FIGURE_END end)
{
    struct d2d_polyline_sink *sink = impl_from_sink(iface);

    if (sink->line && (sink->cut || sink->skip))
    {
        if (end == D2D1_FIGURE_END_CLOSED && !sink->skip)
            polyline_add(sink->out, sink->line, sink->start.x, sink->start.y);
        if (sink->line->count < 2)
            sink->line->count = 0;
    }
    else if (sink->line)
        sink->line->closed = end == D2D1_FIGURE_END_CLOSED;
    sink->line = NULL;
}

static HRESULT STDMETHODCALLTYPE polyline_sink_Close(ID2D1SimplifiedGeometrySink *iface)
{
    return S_OK;
}

static const ID2D1SimplifiedGeometrySinkVtbl polyline_sink_vtbl =
{
    polyline_sink_QueryInterface,
    polyline_sink_AddRef,
    polyline_sink_Release,
    polyline_sink_SetFillMode,
    polyline_sink_SetSegmentFlags,
    polyline_sink_BeginFigure,
    polyline_sink_AddLines,
    polyline_sink_AddBeziers,
    polyline_sink_EndFigure,
    polyline_sink_Close,
};

static float geometry_tolerance(float tolerance)
{
    return tolerance > 0.0f ? tolerance : D2D1_DEFAULT_FLATTENING_TOLERANCE;
}

/* How much a transform can stretch. */
static float geometry_scale(const D2D1_MATRIX_3X2_F *m)
{
    float scale;

    if (!m)
        return 1.0f;
    scale = max(hypotf(m->_11, m->_12), hypotf(m->_21, m->_22));
    return scale > 1e-6f ? scale : 1e-6f;
}

static HRESULT geometry_flatten(ID2D1Geometry *geometry, const D2D1_MATRIX_3X2_F *transform,
        float tolerance, bool stroke, struct d2d_polylines *out)
{
    struct d2d_polyline_sink sink = {.out = out, .stroke = stroke};
    HRESULT hr;

    memset(out, 0, sizeof(*out));
    sink.ID2D1SimplifiedGeometrySink_iface.lpVtbl = &polyline_sink_vtbl;
    hr = ID2D1Geometry_Simplify(geometry, D2D1_GEOMETRY_SIMPLIFICATION_OPTION_LINES, transform,
            tolerance, &sink.ID2D1SimplifiedGeometrySink_iface);
    if (SUCCEEDED(hr) && out->failed)
        hr = E_OUTOFMEMORY;
    if (FAILED(hr))
        polylines_cleanup(out);
    return hr;
}

static void polylines_stream(const struct d2d_polylines *p, ID2D1SimplifiedGeometrySink *sink)
{
    size_t i;

    ID2D1SimplifiedGeometrySink_SetFillMode(sink, p->fill_mode);
    for (i = 0; i < p->count; ++i)
    {
        const struct d2d_polyline *line = &p->lines[i];

        if (!line->count)
            continue;
        ID2D1SimplifiedGeometrySink_BeginFigure(sink, line->points[0],
                line->filled ? D2D1_FIGURE_BEGIN_FILLED : D2D1_FIGURE_BEGIN_HOLLOW);
        if (line->count > 1)
            ID2D1SimplifiedGeometrySink_AddLines(sink, &line->points[1], line->count - 1);
        ID2D1SimplifiedGeometrySink_EndFigure(sink, line->closed ? D2D1_FIGURE_END_CLOSED : D2D1_FIGURE_END_OPEN);
    }
}

HRESULT d2d_geometry_combine(ID2D1Geometry *geometry, ID2D1Geometry *other, D2D1_COMBINE_MODE mode,
        const D2D1_MATRIX_3X2_F *transform, float tolerance, ID2D1SimplifiedGeometrySink *sink)
{
    struct d2d_polylines a, b, out;
    HRESULT hr;

    tolerance = geometry_tolerance(tolerance);
    if (FAILED(hr = geometry_flatten(geometry, NULL, tolerance, false, &a)))
        return hr;
    if (SUCCEEDED(hr = geometry_flatten(other, transform, tolerance, false, &b)))
    {
        if (SUCCEEDED(hr = polylines_combine(&a, &b, mode, &out)))
        {
            polylines_stream(&out, sink);
            polylines_cleanup(&out);
        }
        polylines_cleanup(&b);
    }
    polylines_cleanup(&a);
    return hr;
}

HRESULT d2d_geometry_outline(ID2D1Geometry *geometry, const D2D1_MATRIX_3X2_F *transform,
        float tolerance, ID2D1SimplifiedGeometrySink *sink)
{
    struct d2d_polylines a, out;
    HRESULT hr;

    if (FAILED(hr = geometry_flatten(geometry, transform, geometry_tolerance(tolerance), false, &a)))
        return hr;
    if (SUCCEEDED(hr = polylines_combine(&a, NULL, D2D1_COMBINE_MODE_UNION, &out)))
    {
        polylines_stream(&out, sink);
        polylines_cleanup(&out);
    }
    polylines_cleanup(&a);
    return hr;
}

HRESULT d2d_geometry_compare(ID2D1Geometry *geometry, ID2D1Geometry *other, const D2D1_MATRIX_3X2_F *transform,
        float tolerance, D2D1_GEOMETRY_RELATION *relation)
{
    static const D2D1_COMBINE_MODE modes[] = {D2D1_COMBINE_MODE_INTERSECT, D2D1_COMBINE_MODE_EXCLUDE,
            D2D1_COMBINE_MODE_EXCLUDE};
    struct d2d_polylines a, b, out;
    double area[3] = {0.0}, limit;
    unsigned int i;
    HRESULT hr;

    *relation = D2D1_GEOMETRY_RELATION_UNKNOWN;
    tolerance = geometry_tolerance(tolerance);
    if (FAILED(hr = geometry_flatten(geometry, NULL, tolerance, false, &a)))
        return hr;
    if (FAILED(hr = geometry_flatten(other, transform, tolerance, false, &b)))
    {
        polylines_cleanup(&a);
        return hr;
    }

    /* In both, only in this one, only in the other one. */
    for (i = 0; i < ARRAY_SIZE(modes) && SUCCEEDED(hr); ++i)
    {
        if (SUCCEEDED(hr = polylines_combine(i == 2 ? &b : &a, i == 2 ? &a : &b, modes[i], &out)))
        {
            area[i] = polylines_area(&out);
            polylines_cleanup(&out);
        }
    }

    if (SUCCEEDED(hr))
    {
        /* Curves are followed only within the tolerance: a thin sliver is not a difference. */
        limit = 0.02 * tolerance * min(polylines_length(&a), polylines_length(&b));
        if (area[0] <= limit)
            *relation = D2D1_GEOMETRY_RELATION_DISJOINT;
        else if (area[1] <= limit)
            *relation = D2D1_GEOMETRY_RELATION_IS_CONTAINED;
        else if (area[2] <= limit)
            *relation = D2D1_GEOMETRY_RELATION_CONTAINS;
        else
            *relation = D2D1_GEOMETRY_RELATION_OVERLAP;
    }

    polylines_cleanup(&b);
    polylines_cleanup(&a);
    return hr;
}

HRESULT d2d_geometry_length(ID2D1Geometry *geometry, const D2D1_MATRIX_3X2_F *transform,
        float tolerance, float *length)
{
    struct d2d_polylines a;
    HRESULT hr;

    if (FAILED(hr = geometry_flatten(geometry, transform, geometry_tolerance(tolerance), false, &a)))
        return hr;
    *length = polylines_length(&a);
    polylines_cleanup(&a);
    return S_OK;
}

HRESULT d2d_geometry_point_at_length(ID2D1Geometry *geometry, float length, const D2D1_MATRIX_3X2_F *transform,
        float tolerance, D2D1_POINT_2F *point, D2D1_POINT_2F *tangent)
{
    D2D1_POINT_2F d = {0.0f, 0.0f}, p = {0.0f, 0.0f};
    struct d2d_polylines a;
    bool found = false;
    size_t i, j;
    HRESULT hr;

    if (FAILED(hr = geometry_flatten(geometry, transform, geometry_tolerance(tolerance), false, &a)))
        return hr;

    length = max(length, 0.0f);
    for (i = 0; i < a.count && !found; ++i)
    {
        const struct d2d_polyline *line = &a.lines[i];

        for (j = 1; j < line->count + line->closed; ++j)
        {
            const D2D1_POINT_2F *q = &line->points[j - 1], *r = &line->points[j % line->count];
            float l = hypotf(r->x - q->x, r->y - q->y);

            if (!pen_direction(&d, q, r))
                continue;
            d2d_point_set(&p, q->x + d.x * min(l, length), q->y + d.y * min(l, length));
            if (length <= l)
            {
                found = true;
                break;
            }
            length -= l;
        }
    }
    if (point)
        *point = p;
    if (tangent)
        *tangent = d;
    polylines_cleanup(&a);
    return S_OK;
}

/* The pieces of the stroke of a geometry, transformed. */
static HRESULT geometry_stroke(ID2D1Geometry *geometry, float width, ID2D1StrokeStyle *stroke_style,
        const D2D1_MATRIX_3X2_F *transform, float tolerance, struct d2d_polylines *out)
{
    const struct d2d_stroke_style *style = unsafe_impl_from_ID2D1StrokeStyle(stroke_style);
    const D2D1_MATRIX_3X2_F *before = NULL;
    struct d2d_polylines a;
    size_t i, j;
    HRESULT hr;

    tolerance = geometry_tolerance(tolerance);
    if (style && style->desc.transformType != D2D1_STROKE_TRANSFORM_TYPE_NORMAL)
    {
        /* The transform does not touch the pen. */
        before = transform;
        transform = NULL;
        if (style->desc.transformType == D2D1_STROKE_TRANSFORM_TYPE_HAIRLINE)
            width = 1.0f;
    }
    tolerance /= geometry_scale(transform);

    if (FAILED(hr = geometry_flatten(geometry, before, tolerance, true, &a)))
        return hr;
    hr = polylines_widen(&a, width, style, tolerance, out);
    polylines_cleanup(&a);
    if (FAILED(hr) || !transform)
        return hr;

    for (i = 0; i < out->count; ++i)
    {
        struct d2d_polyline *line = &out->lines[i];

        for (j = 0; j < line->count; ++j)
            d2d_point_transform(&line->points[j], transform, line->points[j].x, line->points[j].y);
    }
    return S_OK;
}

HRESULT d2d_geometry_widen(ID2D1Geometry *geometry, float width, ID2D1StrokeStyle *stroke_style,
        const D2D1_MATRIX_3X2_F *transform, float tolerance, ID2D1SimplifiedGeometrySink *sink)
{
    struct d2d_polylines pieces, out;
    HRESULT hr;

    if (FAILED(hr = geometry_stroke(geometry, width, stroke_style, transform, tolerance, &pieces)))
        return hr;
    if (SUCCEEDED(hr = polylines_combine(&pieces, NULL, D2D1_COMBINE_MODE_UNION, &out)))
    {
        polylines_stream(&out, sink);
        polylines_cleanup(&out);
    }
    polylines_cleanup(&pieces);
    return hr;
}

static void polylines_bounds(const struct d2d_polylines *p, D2D1_RECT_F *bounds)
{
    size_t i, j;

    d2d_rect_set(bounds, FLT_MAX, FLT_MAX, -FLT_MAX, -FLT_MAX);
    for (i = 0; i < p->count; ++i)
        for (j = 0; j < p->lines[i].count; ++j)
            d2d_rect_expand(bounds, &p->lines[i].points[j]);
}

HRESULT d2d_geometry_widened_bounds(ID2D1Geometry *geometry, float width, ID2D1StrokeStyle *stroke_style,
        const D2D1_MATRIX_3X2_F *transform, float tolerance, D2D1_RECT_F *bounds)
{
    struct d2d_polylines pieces;
    HRESULT hr;

    if (!width)
        return ID2D1Geometry_GetBounds(geometry, transform, bounds);
    if (FAILED(hr = geometry_stroke(geometry, width, stroke_style, transform, tolerance, &pieces)))
        return hr;
    polylines_bounds(&pieces, bounds);
    polylines_cleanup(&pieces);
    return S_OK;
}

HRESULT d2d_geometry_stroke_contains(ID2D1Geometry *geometry, D2D1_POINT_2F point, float width,
        ID2D1StrokeStyle *stroke_style, const D2D1_MATRIX_3X2_F *transform, float tolerance, BOOL *contains)
{
    struct d2d_polylines pieces;
    size_t i, j;
    HRESULT hr;

    *contains = FALSE;
    tolerance = geometry_tolerance(tolerance);
    if (FAILED(hr = geometry_stroke(geometry, width, stroke_style, transform, tolerance, &pieces)))
        return hr;

    for (i = 0; i < pieces.count && !*contains; ++i)
    {
        const struct d2d_polyline *line = &pieces.lines[i];
        bool inside = true;
        double area = 0.0;

        /* A transform may have turned all of the pieces the other way round. */
        for (j = 1; j + 1 < line->count; ++j)
            area += (double)(line->points[j].x - line->points[0].x) * (line->points[j + 1].y - line->points[0].y)
                    - (double)(line->points[j + 1].x - line->points[0].x) * (line->points[j].y - line->points[0].y);
        for (j = 0; j < line->count && inside; ++j)
        {
            const D2D1_POINT_2F *q = &line->points[j], *r = &line->points[(j + 1) % line->count];
            double dx = r->x - q->x, dy = r->y - q->y, side = dx * (point.y - q->y) - dy * (point.x - q->x);

            if ((area < 0.0 ? -side : side) < -tolerance * hypot(dx, dy))
                inside = false;
        }
        *contains = inside && line->count > 2;
    }
    polylines_cleanup(&pieces);
    return S_OK;
}
