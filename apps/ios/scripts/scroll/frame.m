// Simulator-only measurement library, never linked into the application.
#import <QuartzCore/QuartzCore.h>
#import <UIKit/UIKit.h>
#import <objc/runtime.h>

#if !TARGET_OS_SIMULATOR
#error This probe is only for the iOS simulator.
#endif

static FILE *output;
static void (*render)(id, SEL, id);
static void (*sendEvent)(id, SEL, UIEvent *);
static id (*nextDrawable)(id, SEL);
static _Thread_local double requested, acquired;

static id drawable(id layer, SEL selector) {
    requested = CACurrentMediaTime();
    id result = nextDrawable(layer, selector);
    acquired = CACurrentMediaTime();
    return result;
}

// The display link also fires when GPUI has nothing to present.
static void frame(id scene, SEL selector, id link) {
    requested = 0;
    double start = CACurrentMediaTime();
    render(scene, selector, link);
    double end = CACurrentMediaTime();
    if (requested) {
        fprintf(output, "F %.6f %.4f %.4f %.4f\n", start, 1000 * (end - start),
                1000 * (requested - start), 1000 * (acquired - requested));
    }
}

static void touch(id app, SEL selector, UIEvent *event) {
    if (event.type == UIEventTypeTouches) {
        UITouch *t = event.allTouches.anyObject;
        fprintf(output, "T %.6f %ld %.1f\n", CACurrentMediaTime(),
                (long)t.phase, [t locationInView:nil].y);
    }
    sendEvent(app, selector, event);
}

__attribute__((constructor)) static void setup(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        Method tick = class_getInstanceMethod(objc_getClass("GPUIIosSceneDelegate"),
                                             sel_registerName("renderFrame:"));
        Method draw = class_getInstanceMethod([CAMetalLayer class], @selector(nextDrawable));
        Method event = class_getInstanceMethod([UIApplication class], @selector(sendEvent:));
        const char *path = getenv("FRAME_LOG");
        if (!tick || !draw || !event || !path || !(output = fopen(path, "w"))) return;
        setlinebuf(output);
        render = (void *)method_setImplementation(tick, (IMP)frame);
        nextDrawable = (void *)method_setImplementation(draw, (IMP)drawable);
        sendEvent = (void *)method_setImplementation(event, (IMP)touch);
        fprintf(output, "S %.6f\n", CACurrentMediaTime());
    });
}
