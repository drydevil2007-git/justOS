/* Windows's animations (UIAnimation), which Paint.NET's controls move with:
 * storyboards are scheduled and updated at given times, and the variables'
 * values checked. Prints "BAD" for each value that is wrong.
 *
 * Usage: uianimation.exe
 */
#include <windows.h>
#include <initguid.h>
#include <uianimation.h>
#include <math.h>
#include <stdio.h>

#ifndef UI_E_VALUE_NOT_DETERMINED
#define UI_E_VALUE_NOT_DETERMINED ((HRESULT)0x802a0006)
#define UI_E_TRANSITION_ALREADY_USED ((HRESULT)0x802a0106)
#endif

static int done, bad;
static IUIAnimationManager *manager;
static IUIAnimationTransitionLibrary *library;

static void check(const char *what, double got, double wanted)
{
    ++done;
    if (fabs(got - wanted) < 1e-6) return;
    ++bad;
    printf("BAD %s: %f, wanted %f\n", what, got, wanted);
}

static double value(IUIAnimationVariable *v) { double d = -12345; v->GetValue(&d); return d; }
static double final_value(IUIAnimationVariable *v) { double d = -12345; v->GetFinalValue(&d); return d; }

static int status(IUIAnimationStoryboard *s)
{
    UI_ANIMATION_STORYBOARD_STATUS st = (UI_ANIMATION_STORYBOARD_STATUS)-1;
    HRESULT hr = s->GetStatus(&st);
    return SUCCEEDED(hr) ? (int)st : -1;
}

static int busy(void)
{
    UI_ANIMATION_MANAGER_STATUS st = (UI_ANIMATION_MANAGER_STATUS)-1;
    manager->GetStatus(&st);
    return st;
}

static int update(double t)
{
    UI_ANIMATION_UPDATE_RESULT r = (UI_ANIMATION_UPDATE_RESULT)-1;
    HRESULT hr = manager->Update(t, &r);
    return SUCCEEDED(hr) ? (int)r : -1;
}

/* A curve of the program's own: the square of the time. */
struct Square : IUIAnimationInterpolator
{
    LONG refs; double from, d;
    Square() : refs(1), from(0), d(2) {}
    HRESULT WINAPI QueryInterface(REFIID iid, void **out)
    {
        if (iid == IID_IUnknown || iid == IID_IUIAnimationInterpolator) { *out = this; AddRef(); return S_OK; }
        *out = NULL; return E_NOINTERFACE;
    }
    ULONG WINAPI AddRef() { return ++refs; }
    ULONG WINAPI Release() { return --refs; }
    HRESULT WINAPI SetInitialValueAndVelocity(double v, double) { from = v; return S_OK; }
    HRESULT WINAPI SetDuration(double t) { d = t; return S_OK; }
    HRESULT WINAPI GetDuration(double *t) { *t = d; return S_OK; }
    HRESULT WINAPI GetFinalValue(double *v) { *v = from + d * d; return S_OK; }
    HRESULT WINAPI InterpolateValue(double t, double *v) { *v = from + t * t; return S_OK; }
    HRESULT WINAPI InterpolateVelocity(double t, double *v) { *v = 2 * t; return S_OK; }
    HRESULT WINAPI GetDependencies(UI_ANIMATION_DEPENDENCIES *a, UI_ANIMATION_DEPENDENCIES *b, UI_ANIMATION_DEPENDENCIES *c)
    {
        *a = (UI_ANIMATION_DEPENDENCIES)(UI_ANIMATION_DEPENDENCY_INTERMEDIATE_VALUES | UI_ANIMATION_DEPENDENCY_FINAL_VALUE);
        *b = UI_ANIMATION_DEPENDENCY_NONE; *c = UI_ANIMATION_DEPENDENCY_DURATION; return S_OK;
    }
};

struct Events : IUIAnimationStoryboardEventHandler
{
    char seen[256];
    Events() { seen[0] = 0; }
    HRESULT WINAPI QueryInterface(REFIID, void **out) { *out = this; return S_OK; }
    ULONG WINAPI AddRef() { return 2; }
    ULONG WINAPI Release() { return 1; }
    HRESULT WINAPI OnStoryboardStatusChanged(IUIAnimationStoryboard *, UI_ANIMATION_STORYBOARD_STATUS now, UI_ANIMATION_STORYBOARD_STATUS)
    {
        size_t n = strlen(seen);
        if (n < 250) { seen[n] = '0' + now; seen[n + 1] = 0; }
        return S_OK;
    }
    HRESULT WINAPI OnStoryboardUpdated(IUIAnimationStoryboard *) { return S_OK; }
};

/* One transition from 10, seen at the start, a quarter, half and all of the way. */
static void curve(const char *name, IUIAnimationTransition *t, double duration, double quarter, double half, double end)
{
    static double now = 1000;
    IUIAnimationVariable *v = NULL;
    IUIAnimationStoryboard *s = NULL;

    if (!t) { ++done; ++bad; printf("BAD %s: no transition\n", name); return; }
    manager->CreateAnimationVariable(10, &v);
    manager->CreateStoryboard(&s);
    s->AddTransition(v, t);
    check(name, status(s), UI_ANIMATION_STORYBOARD_BUILDING);
    UI_ANIMATION_SCHEDULING_RESULT r = (UI_ANIMATION_SCHEDULING_RESULT)-1;
    s->Schedule(now, &r);
    check(name, r, UI_ANIMATION_SCHEDULING_SUCCEEDED);
    check(name, final_value(v), end);
    update(now + duration * .25); check(name, value(v), quarter);
    check(name, status(s), UI_ANIMATION_STORYBOARD_PLAYING);
    check(name, busy(), UI_ANIMATION_MANAGER_BUSY);
    update(now + duration * .5); check(name, value(v), half);
    update(now + duration); check(name, value(v), end);
    check(name, status(s), UI_ANIMATION_STORYBOARD_READY);
    check(name, busy(), UI_ANIMATION_MANAGER_IDLE);
    now += duration + 1;
    t->Release(); s->Release(); v->Release();
}

int main(void)
{
    IUIAnimationTransitionFactory *factory = NULL;
    IUIAnimationTransition *t, *t2;
    IUIAnimationVariable *v, *w;
    IUIAnimationStoryboard *s, *s2;
    IUIAnimationTimer *timer = NULL;
    UI_ANIMATION_SCHEDULING_RESULT r;
    UI_ANIMATION_KEYFRAME key, end;
    Square square;
    Events events;
    double d;

    setvbuf(stdout, NULL, _IONBF, 0);
    CoInitialize(NULL);
    CoCreateInstance(CLSID_UIAnimationManager, NULL, CLSCTX_ALL, IID_IUIAnimationManager, (void **)&manager);
    CoCreateInstance(CLSID_UIAnimationTransitionLibrary, NULL, CLSCTX_ALL, IID_IUIAnimationTransitionLibrary, (void **)&library);
    CoCreateInstance(CLSID_UIAnimationTransitionFactory, NULL, CLSCTX_ALL, IID_IUIAnimationTransitionFactory, (void **)&factory);
    CoCreateInstance(CLSID_UIAnimationTimer, NULL, CLSCTX_ALL, IID_IUIAnimationTimer, (void **)&timer);
    if (!manager || !library || !factory || !timer) { printf("BAD no UIAnimation\nuianimation: nothing\n"); return 1; }
    manager->SetAnimationMode(UI_ANIMATION_MODE_ENABLED);

    t = NULL; library->CreateLinearTransition(2, 30, &t); curve("linear", t, 2, 15, 20, 30);
    t = NULL; library->CreateLinearTransitionFromSpeed(5, 30, &t); curve("from speed", t, 4, 15, 20, 30);
    t = NULL; library->CreateConstantTransition(1, &t); curve("constant", t, 1, 10, 10, 10);
    t = NULL; library->CreateDiscreteTransition(1, 30, 3, &t); curve("discrete", t, 4, 30, 30, 30);
    t = NULL; library->CreateAccelerateDecelerateTransition(2, 30, .5, .5, &t); curve("accelerate", t, 2, 12.5, 20, 30);
    t = NULL; library->CreateCubicTransition(2, 30, 0, &t); curve("cubic", t, 2, 13.125, 20, 30);
    t = NULL; library->CreateSmoothStopTransition(2, 30, &t); curve("smooth stop", t, 2, 13.125, 20, 30);
    t = NULL; library->CreateSmoothStopTransition(4, 30, &t); t->SetInitialVelocity(20); curve("smooth stop, moving", t, 2, 18.75, 25, 30);
    t = NULL; library->CreateSinusoidalTransitionFromRange(4, 0, 20, 4, UI_ANIMATION_SLOPE_INCREASING, &t); curve("sine", t, 4, 20, 10, 10);
    t = NULL; library->CreateReversalTransition(4, &t); t->SetInitialVelocity(4); curve("reversal", t, 4, 13, 14, 10);
    t = NULL; library->CreateParabolicTransitionFromAcceleration(30, 20, 10, &t); curve("parabola", t, 2, 11.25, 15, 30);
    t = NULL; factory->CreateTransition(&square, &t); curve("the program's own", t, 2, 10.25, 11, 14);

    /* Two variables, one after the other, at a keyframe and between two. */
    manager->CreateAnimationVariable(0, &v); manager->CreateAnimationVariable(0, &w); manager->CreateStoryboard(&s);
    s->SetStoryboardEventHandler(&events);
    library->CreateLinearTransition(1, 10, &t); library->CreateLinearTransition(1, 0, &t2);
    s->AddTransition(v, t); s->AddTransition(v, t2);
    check("used twice", (int)s->AddTransition(w, t), (int)UI_E_TRANSITION_ALREADY_USED);
    s->AddKeyframeAfterTransition(t, &key); s->AddKeyframeAtOffset(key, 3, &end);
    t->Release(); t2->Release();
    library->CreateLinearTransition(1, 30, &t); s->AddTransitionBetweenKeyframes(w, t, key, end); t->Release();
    s->Schedule(5000, NULL);
    update(5000.5); check("first", value(v), 5); check("not yet", value(w), 0);
    update(5001.5); check("second", value(v), 5); check("between keyframes", value(w), 5);
    s->GetElapsedTime(&d); check("elapsed", d, 1.5);
    update(5004); check("end", value(w), 30); check("back", value(v), 0);
    check("events", strcmp(events.seen, "1356"), 0);
    if (strcmp(events.seen, "1356")) printf("events %s\n", events.seen);

    /* Again, then another storyboard takes one of its variables, and then both. */
    s->Schedule(6000, &r); check("again", r, UI_ANIMATION_SCHEDULING_SUCCEEDED);
    update(6000.5);
    manager->CreateStoryboard(&s2); library->CreateLinearTransition(1, 100, &t); s2->AddTransition(v, t); t->Release();
    s2->Schedule(6000.5, NULL); check("taken from", value(v), 5);
    update(6001); check("taken", value(v), 52.5); check("still plays", status(s), UI_ANIMATION_STORYBOARD_PLAYING);
    library->CreateInstantaneousTransition(7, &t); manager->ScheduleTransition(w, t, 6001); t->Release();
    check("truncated", status(s), UI_ANIMATION_STORYBOARD_READY);
    update(6001); check("at once", value(w), 7);
    s2->Abandon(); check("abandoned", value(v), 52.5); check("idle", busy(), UI_ANIMATION_MANAGER_IDLE);
    s->Release(); s2->Release();

    /* A loop that goes on, until it is concluded; and one finished early. */
    manager->CreateStoryboard(&s); library->CreateLinearTransition(1, 10, &t); t->SetInitialValue(0); s->AddTransition(v, t);
    s->AddKeyframeAfterTransition(t, &key); s->RepeatBetweenKeyframes(UI_ANIMATION_KEYFRAME_STORYBOARD_START, key, -1); t->Release();
    s->Schedule(7000, NULL); check("no end", (int)v->GetFinalValue(&d), (int)UI_E_VALUE_NOT_DETERMINED);
    update(7002.25); check("third turn", value(v), 2.5);
    s->Conclude(); update(7002.75); check("concluded", value(v), 7.5);
    update(7003.5); check("over", value(v), 10); check("over", status(s), UI_ANIMATION_STORYBOARD_READY);
    s->Release();
    manager->CreateStoryboard(&s); library->CreateLinearTransition(10, 110, &t); s->AddTransition(v, t); t->Release();
    s->Schedule(7100, NULL); update(7101); check("slow", value(v), 20);
    s->Finish(1); update(7101.5); check("hurried", value(v), 65); update(7102); check("finished", value(v), 110);
    s->Release();

    v->Release(); w->Release();
    check("released", manager->Release(), 0);

    /* The timer moves them by itself. */
    IUIAnimationTimerUpdateHandler *handler = NULL;
    CoCreateInstance(CLSID_UIAnimationManager, NULL, CLSCTX_ALL, IID_IUIAnimationManager, (void **)&manager);
    manager->SetAnimationMode(UI_ANIMATION_MODE_ENABLED);
    manager->QueryInterface(IID_IUIAnimationTimerUpdateHandler, (void **)&handler);
    check("timer handler", !!handler, 1);
    if (handler)
    {
        DWORD until = GetTickCount() + 1000;
        MSG msg;

        check("timer", (int)timer->SetTimerUpdateHandler(handler, UI_ANIMATION_IDLE_BEHAVIOR_DISABLE), S_OK);
        handler->Release();
        timer->Enable(); timer->GetTime(&d);
        manager->CreateAnimationVariable(1, &v);
        library->CreateLinearTransition(.2, 5, &t); manager->ScheduleTransition(v, t, d); t->Release();
        while ((int)(until - GetTickCount()) > 0)
        {
            while (PeekMessageA(&msg, NULL, 0, 0, PM_REMOVE)) DispatchMessageA(&msg);
            Sleep(5);
        }
        check("moved by the timer", value(v), 5);
        v->Release();
    }
    timer->Release();
    check("released", factory->Release() + library->Release() + manager->Release(), 0);
    printf("uianimation: %d checks, %d bad\n", done, bad);
    return bad;
}
