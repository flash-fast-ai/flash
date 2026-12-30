// The part of FLASH's iOS driver that runs inside the simulator.
//
// `flash driver ios` compiles this file once with the user's Xcode and starts
// it with `simctl spawn`. It answers the messages of docs/drivers.md on
// standard input and output, except for `install`, which the Rust side does.
//
// It is an ordinary process that asks testmanagerd (the service behind
// XCUITest) for an automation session, so there is no app to install, no icon
// and no open port. It never waits for an app to become idle, which is what
// makes other tools slow. The declarations below are private parts of Apple's
// XCUIAutomation framework, which is loaded from the user's Xcode.

#import <UIKit/UIKit.h>
#import <XCUIAutomation/XCUIAutomation.h>

// In the simulator, but not in its SDK.
int proc_pidpath(int pid, void *path, uint32_t size);

@interface XCTestConfiguration : NSObject
@property BOOL initializeForUITesting;
+ (void)setActiveTestConfiguration:(XCTestConfiguration *)configuration;
@end

@interface XCAccessibilityElement : NSObject
@property(readonly) int processIdentifier;
@end

@interface XCElementSnapshot : NSObject <XCUIElementSnapshot>
@property(readonly) XCElementSnapshot *parent;
@property(readonly) BOOL hasKeyboardFocus;
+ (NSSet *)axAttributesForElementSnapshotKeyPaths:(NSSet *)paths isMacOS:(BOOL)mac;
@end

@interface XCUIElementSnapshotRequestResult : NSObject
@property(readonly) XCElementSnapshot *rootElementSnapshot;
@end

@interface XCAXClient_iOS : NSObject
- (NSArray<XCAccessibilityElement *> *)activeApplications;
- (NSDictionary *)defaultParameters;
- (BOOL)_setAXTimeout:(double)seconds error:(NSError **)error;
- (NSDictionary *)attributesForElement:(id)element attributes:(NSArray *)names error:(NSError **)error;
- (XCUIElementSnapshotRequestResult *)requestSnapshotForElement:(id)element
                                                     attributes:(NSArray *)names
                                                     parameters:(NSDictionary *)parameters
                                                          error:(NSError **)error;
@end

@interface XCDeviceEvent : NSObject
+ (instancetype)deviceEventWithPage:(unsigned)page usage:(unsigned)usage duration:(double)seconds;
@end

@interface XCUIDevice (Private)
- (XCAXClient_iOS *)accessibilityInterface;
- (BOOL)enableAutomationMode:(NSError **)error;
@end

@interface XCPointerEventPath : NSObject
- (instancetype)initForTouchAtPoint:(CGPoint)point offset:(double)seconds;
- (instancetype)initForTextInput;
- (void)moveToPoint:(CGPoint)point atOffset:(double)seconds;
- (void)liftUpAtOffset:(double)seconds;
- (void)typeText:(NSString *)text
        atOffset:(double)seconds
     typingSpeed:(NSUInteger)speed
    shouldRedact:(BOOL)redact;
- (void)typeKey:(NSString *)key modifiers:(NSUInteger)flags atOffset:(double)seconds;
@end

@interface XCSynthesizedEventRecord : NSObject
- (instancetype)initWithName:(NSString *)name interfaceOrientation:(NSInteger)orientation;
- (void)addPointerEventPath:(XCPointerEventPath *)path;
@end

@interface LSApplicationProxy : NSObject
@property(readonly) NSString *applicationIdentifier;
@end

@interface LSApplicationWorkspace : NSObject
+ (instancetype)defaultWorkspace;
- (BOOL)applicationIsInstalled:(NSString *)bundle;
- (NSArray<LSApplicationProxy *> *)applicationsAvailableForOpeningURL:(NSURL *)url;
@end

typedef void (^Done)(BOOL ok, NSError *error);

@interface XCTRunnerDaemonSession : NSObject
+ (void)initiateSharedSessionWithCompletion:(void (^)(XCTRunnerDaemonSession *session, NSError *error))done;
- (void)setImplicitEventConfirmationIntervalForCurrentContext:(double)seconds;
- (void)performDeviceEvent:(XCDeviceEvent *)event completion:(Done)done;
- (void)getInterfaceOrientationWithReply:(void (^)(NSInteger orientation, NSError *error))reply;
- (void)updateDeviceOrientation:(NSInteger)orientation completion:(Done)done;
- (id)synthesizeEvent:(XCSynthesizedEventRecord *)event completion:(Done)done;
- (void)launchApplicationWithPath:(NSString *)path
                         bundleID:(NSString *)bundle
                        arguments:(NSArray *)arguments
                      environment:(NSDictionary *)environment
                       completion:(Done)done;
- (void)openURL:(NSURL *)url usingApplication:(NSString *)bundle completion:(Done)done;
@end

#define TRAITS @"XC_kAXXCAttributeTraits"
#define VALUE @"XC_kAXXCAttributeValue"
#define PLACEHOLDER @"XC_kAXXCAttributePlaceholderValue"

static XCTRunnerDaemonSession *session;
static XCAXClient_iOS *ax;
static NSArray *snapshotAttributes;

/// Ends the current request with an error message for the caller.
static void fail(NSString *format, ...) NS_FORMAT_FUNCTION(1, 2) __attribute__((noreturn));
static void fail(NSString *format, ...) {
    va_list args;
    va_start(args, format);
    NSString *message = [[NSString alloc] initWithFormat:format arguments:args];
    va_end(args);
    @throw [NSException exceptionWithName:@"Flash" reason:message userInfo:nil];
}

/// Runs something that finishes on another thread and waits for it.
static void await(NSString *what, double seconds, void (^start)(Done done)) {
    dispatch_semaphore_t finished = dispatch_semaphore_create(0);
    __block NSString *problem;
    start(^(BOOL ok, NSError *error) {
        if (!ok || error) problem = error.localizedDescription ?: @"no reason given";
        dispatch_semaphore_signal(finished);
    });
    if (dispatch_semaphore_wait(finished, dispatch_time(DISPATCH_TIME_NOW, seconds * NSEC_PER_SEC)))
        fail(@"cannot %@: no answer after %.0f seconds", what, seconds);
    if (problem) fail(@"cannot %@: %@", what, problem);
}

/// Checks `ready` often until it is true or the time is over.
static BOOL waitUntil(double seconds, BOOL (^ready)(void)) {
    NSDate *end = [NSDate dateWithTimeIntervalSinceNow:seconds];
    while (!ready()) {
        if (end.timeIntervalSinceNow < 0) return NO;
        usleep(20000);
    }
    return YES;
}

// Apps

/// The bundle id of a process. Simulator apps are ordinary processes, so its
/// path leads to its Info.plist.
static NSString *bundleOf(int pid) {
    char path[4 * PATH_MAX];
    if (proc_pidpath(pid, path, sizeof path) <= 0) return @"";
    NSString *folder = @(path).stringByDeletingLastPathComponent;
    NSDictionary *info =
        [NSDictionary dictionaryWithContentsOfFile:[folder stringByAppendingPathComponent:@"Info.plist"]];
    return info[@"CFBundleIdentifier"] ?: @(path).lastPathComponent;
}

/// The app in front. View services, such as the browser in another app or the
/// folders in the dock of an iPad, are only parts of what is on the screen.
static XCAccessibilityElement *frontAppIfAny(void) {
    NSArray<XCAccessibilityElement *> *apps = [ax activeApplications];
    for (XCAccessibilityElement *app in apps)
        if (![bundleOf(app.processIdentifier) hasSuffix:@"ViewService"]) return app;
    return apps.firstObject;
}

static XCAccessibilityElement *frontApp(void) {
    XCAccessibilityElement *app = frontAppIfAny();
    if (!app) fail(@"no app is in front");
    return app;
}

/// The way the app in front is turned, which gives points on the screen their meaning.
static NSInteger currentOrientation(void) {
    __block NSInteger orientation = 0;
    await(@"read the orientation", 5, ^(Done done) {
        [session getInterfaceOrientationWithReply:^(NSInteger o, NSError *error) {
            orientation = o;
            done(YES, error);
        }];
    });
    return orientation ?: UIInterfaceOrientationPortrait;
}

/// The size of the screen in points, the way the front app is turned.
static CGSize screenSize(NSInteger orientation) {
    CGSize s = UIScreen.mainScreen.bounds.size;
    CGFloat narrow = MIN(s.width, s.height), wide = MAX(s.width, s.height);
    return UIInterfaceOrientationIsLandscape(orientation) ? CGSizeMake(wide, narrow)
                                                          : CGSizeMake(narrow, wide);
}

static id info(void) {
    XCAccessibilityElement *app = frontApp();
    CGSize size = screenSize(currentOrientation());
    NSDictionary *env = NSProcessInfo.processInfo.environment;
    return @{
        @"device" : env[@"SIMULATOR_UDID"] ?: @"",
        @"name" : env[@"SIMULATOR_DEVICE_NAME"] ?: @"",
        @"os" : [@"iOS " stringByAppendingString:env[@"SIMULATOR_RUNTIME_VERSION"] ?: @""],
        @"width" : @(size.width),
        @"height" : @(size.height),
        @"app" : bundleOf(app.processIdentifier),
    };
}

// Elements

static NSString *kindOf(XCUIElementType type) {
    switch (type) {
    case XCUIElementTypeButton:
    case XCUIElementTypeRadioButton:
    case XCUIElementTypePopUpButton:
    case XCUIElementTypeMenuButton:
    case XCUIElementTypeMenuItem:
    case XCUIElementTypeDisclosureTriangle:
    case XCUIElementTypeTab:
    case XCUIElementTypeKey:
    case XCUIElementTypeIcon: return @"button";
    case XCUIElementTypeTextField:
    case XCUIElementTypeSecureTextField:
    case XCUIElementTypeSearchField:
    case XCUIElementTypeComboBox:
    case XCUIElementTypeTextView: return @"field";
    case XCUIElementTypeStaticText: return @"text";
    case XCUIElementTypeImage: return @"image";
    case XCUIElementTypeSwitch:
    case XCUIElementTypeToggle:
    case XCUIElementTypeCheckBox: return @"switch";
    case XCUIElementTypeLink: return @"link";
    case XCUIElementTypeTable:
    case XCUIElementTypeCollectionView:
    case XCUIElementTypeScrollView: return @"list";
    case XCUIElementTypeCell:
    case XCUIElementTypeTableRow: return @"cell";
    default: return @"other";
    }
}

static BOOL isBar(XCElementSnapshot *e) {
    XCUIElementType t = e.elementType;
    return t == XCUIElementTypeNavigationBar || t == XCUIElementTypeTabBar || t == XCUIElementTypeToolbar;
}

static BOOL scrolls(XCElementSnapshot *e) {
    return [kindOf(e.elementType) isEqual:@"list"] || e.elementType == XCUIElementTypeWebView;
}

static XCElementSnapshot *find(XCElementSnapshot *e, BOOL (^match)(XCElementSnapshot *)) {
    if (match(e)) return e;
    for (XCElementSnapshot *c in e.children) {
        XCElementSnapshot *found = find(c, match);
        if (found) return found;
    }
    return nil;
}

/// What remains of `r` when `cover` lies on it: the larger part above or below.
static CGRect uncovered(CGRect r, CGRect cover) {
    CGFloat middle = CGRectGetMidX(r);
    if (!CGRectIntersectsRect(r, cover) || middle < CGRectGetMinX(cover) || middle > CGRectGetMaxX(cover))
        return r;
    CGFloat above = CGRectGetMinY(cover) - CGRectGetMinY(r), below = CGRectGetMaxY(r) - CGRectGetMaxY(cover);
    if (MAX(above, below) <= 0) return CGRectNull;
    if (above >= below) return CGRectMake(r.origin.x, r.origin.y, r.size.width, above);
    return CGRectMake(r.origin.x, CGRectGetMaxY(cover), r.size.width, below);
}

/// Collects the visible elements of one app.
@interface Look : NSObject {
  @public
    NSMutableOrderedSet *elements;
    NSMutableArray<NSValue *> *bars; // Lists scroll under these.
    CGRect screen;
    BOOL inKeyboard; // In the window of the keyboard, only buttons count.
}
@end
@implementation Look
@end

static void findBars(Look *look, XCElementSnapshot *e) {
    // In iOS 27 an empty toolbar can be as large as the screen.
    CGFloat height = e.frame.size.height;
    if (isBar(e) && height > 0 && height < look->screen.size.height / 2) [look->bars addObject:@(e.frame)];
    for (XCElementSnapshot *c in e.children)
        findBars(look, c);
}

/// The part of the screen that a window with the keyboard uses: the keys and
/// the bars above and below them.
static CGRect keysArea(XCElementSnapshot *e) {
    CGRect area = e.label.length && !CGRectIsEmpty(e.frame) ? e.frame : CGRectNull;
    for (XCElementSnapshot *c in e.children)
        area = CGRectUnion(area, keysArea(c));
    return area;
}

/// Adds `e` and what is in it. `clip` is where it can be seen; `owner` is the
/// text of the button, cell or other control around it. The keys are left out:
/// `type` and `key` are the way to use them.
static void walk(Look *look, XCElementSnapshot *e, CGRect clip, NSString *owner) {
    XCUIElementType type = e.elementType;
    if (type == XCUIElementTypeKeyboard) return;
    NSString *kind = kindOf(type);
    CGRect frame = e.frame;
    BOOL secure = type == XCUIElementTypeSecureTextField, field = [kind isEqual:@"field"];
    NSString *label = e.label ?: @"", *hint = e.placeholderValue ?: @"";
    NSString *value = e.value && !secure ? [NSString stringWithFormat:@"%@", e.value] : @"";
    if ([value isEqual:hint]) value = @"";
    NSArray<XCElementSnapshot *> *children = secure ? @[] : e.children;

    // SwiftUI reports the whole row as the switch, but only the switch in it
    // reacts to a tap.
    if ([kind isEqual:@"switch"]) {
        for (XCElementSnapshot *c in children)
            if (c.elementType == type) frame = c.frame;
        children = @[];
    }
    if (isBar(e)) clip = look->screen;
    CGRect visible = CGRectIntersection(frame, clip);
    NSString *text = label.length ? label : hint.length ? hint : field ? value : @"";
    BOOL control = [@[ @"button", @"field", @"switch", @"link" ] containsObject:kind];
    BOOL named = text.length || e.identifier.length;
    BOOL inScroller = scrolls(e.parent) || e.parent.elementType == XCUIElementTypeTextView;
    BOOL scrollBar = [kind isEqual:@"other"] && inScroller && [value containsString:@"%"];
    // Parts of a control that say nothing new, and boxes that repeat their text.
    BOOL repeated = NO;
    if (owner)
        repeated = type == XCUIElementTypeStaticText ? [text isEqual:owner] : !control && !label.length;
    else if ([kind isEqual:@"other"] && label.length && !e.identifier.length)
        repeated = find(e, ^(XCElementSnapshot *c) {
                       return (BOOL)(c.elementType == XCUIElementTypeStaticText && [c.label isEqual:label]);
                   }) != nil;
    BOOL app = type == XCUIElementTypeApplication;
    if ((control || (named && !look->inKeyboard)) && !scrollBar && !repeated && !app &&
        visible.size.width >= 1 && visible.size.height >= 1) {
        BOOL holdsValue = field || type == XCUIElementTypeSlider || type == XCUIElementTypePickerWheel;
        [look->elements addObject:@{
            @"text" : text,
            @"id" : e.identifier ?: @"",
            @"kind" : kind,
            @"x" : @(floor(CGRectGetMidX(visible))),
            @"y" : @(floor(CGRectGetMidY(visible))),
            @"w" : @(round(frame.size.width)),
            @"h" : @(round(frame.size.height)),
            @"enabled" : @(e.isEnabled),
            @"focused" : @(e.hasKeyboardFocus),
            @"checked" : @((BOOL)(e.isSelected || ([kind isEqual:@"switch"] && value.boolValue))),
            @"value" : holdsValue ? value : @"",
        }];
    }
    if (scrollBar) return;
    if (scrolls(e)) {
        clip = visible;
        for (NSValue *bar in look->bars)
            clip = uncovered(clip, bar.CGRectValue);
    }
    if (control || ([kind isEqual:@"cell"] && text.length)) owner = text;
    for (XCElementSnapshot *c in children)
        walk(look, c, clip, owner);
}

/// The tree of an app, in one call. An app that is starting has none yet.
static XCElementSnapshot *snapshotOf(XCAccessibilityElement *app) {
    __block NSError *error;
    __block XCElementSnapshot *root;
    waitUntil(3, ^{
        root = [ax requestSnapshotForElement:app
                                  attributes:snapshotAttributes
                                  parameters:[ax defaultParameters]
                                       error:&error]
                   .rootElementSnapshot;
        return (BOOL)(root.children.count > 0);
    });
    if (!root)
        fail(@"cannot read the screen of %@: %@", bundleOf(app.processIdentifier),
             error.localizedDescription);
    return root;
}

/// The texts and ids of the last look, and when most of those of an app were new.
static NSSet *seen;
static NSDate *changed;

/// iOS ignores touches while a dialog or a new screen comes in, which takes
/// 0.3 seconds. Nothing is lost when the screen has been there for longer.
static void settle(void) {
    double age = changed ? -changed.timeIntervalSinceNow : 1;
    if (age < 0.4) usleep((0.4 - age) * 1e6);
}

static NSArray *look(void) {
    NSMutableOrderedSet *all = [NSMutableOrderedSet new];
    NSMutableSet *now = [NSMutableSet new];
    CGSize size = screenSize(currentOrientation());
    for (XCAccessibilityElement *app in [ax activeApplications]) {
        XCElementSnapshot *root = snapshotOf(app);
        Look *look = [Look new];
        look->elements = [NSMutableOrderedSet new];
        look->bars = [NSMutableArray new];
        look->screen = CGRectMake(0, 0, size.width, size.height);
        findBars(look, root);
        BOOL (^isKeyboard)(XCElementSnapshot *) = ^(XCElementSnapshot *e) {
            return (BOOL)(e.elementType == XCUIElementTypeKeyboard);
        };
        CGRect full = look->screen;
        for (XCElementSnapshot *window in root.children)
            if (find(window, isKeyboard)) look->screen = uncovered(look->screen, keysArea(window));
        for (XCElementSnapshot *window in root.children) {
            look->inKeyboard = find(window, isKeyboard) != nil;
            walk(look, window, look->inKeyboard ? full : look->screen, nil);
        }
        [all unionOrderedSet:look->elements];
        NSUInteger fresh = 0;
        for (NSDictionary *e in look->elements) {
            NSArray *name = @[ e[@"text"], e[@"id"] ];
            fresh += seen && ![seen containsObject:name];
            [now addObject:name];
        }
        if (fresh && fresh * 2 >= look->elements.count) changed = [NSDate date];
    }
    seen = now;
    return all.array;
}

// Input

static CGPoint pointIn(NSDictionary *params, NSString *x, NSString *y, CGSize size) {
    if (![params[x] isKindOfClass:NSNumber.class] || ![params[y] isKindOfClass:NSNumber.class])
        fail(@"`%@` and `%@` must be numbers", x, y);
    CGPoint p = CGPointMake([params[x] doubleValue], [params[y] doubleValue]);
    if (!CGRectContainsPoint(CGRectMake(0, 0, size.width, size.height), p))
        fail(@"%g, %g is outside of the screen, which is %g by %g", p.x, p.y, size.width, size.height);
    return p;
}

static void send(NSString *what, double seconds, XCPointerEventPath *path) {
    XCSynthesizedEventRecord *event =
        [[XCSynthesizedEventRecord alloc] initWithName:what
                                  interfaceOrientation:UIInterfaceOrientationPortrait];
    [event addPointerEventPath:path];
    settle();
    // Otherwise every touch waits 5 seconds for the app to confirm it.
    [session setImplicitEventConfirmationIntervalForCurrentContext:0];
    await(what, seconds + 10, ^(Done done) {
        [session synthesizeEvent:event completion:done];
    });
}

/// Touches are given as if the screen were upright.
static CGPoint upright(CGPoint p) {
    NSInteger orientation = currentOrientation();
    CGSize size = screenSize(UIInterfaceOrientationPortrait);
    switch (orientation) {
    case UIInterfaceOrientationLandscapeRight: return CGPointMake(size.width - p.y, p.x);
    case UIInterfaceOrientationLandscapeLeft: return CGPointMake(p.y, size.height - p.x);
    case UIInterfaceOrientationPortraitUpsideDown: return CGPointMake(size.width - p.x, size.height - p.y);
    default: return p;
    }
}

static void touch(NSString *what, CGPoint from, CGPoint to, double seconds) {
    from = upright(from);
    to = upright(to);
    XCPointerEventPath *path = [[XCPointerEventPath alloc] initForTouchAtPoint:from offset:0];
    if (!CGPointEqualToPoint(from, to)) [path moveToPoint:to atOffset:seconds];
    [path liftUpAtOffset:seconds];
    send(what, seconds, path);
}

static double secondsIn(NSDictionary *params, double usual) {
    double seconds = params[@"seconds"] ? [params[@"seconds"] doubleValue] : usual;
    if (!(seconds > 0 && seconds <= 60)) fail(@"`seconds` must be more than 0 and at most 60");
    return seconds;
}

static void typeText(NSString *text) {
    XCPointerEventPath *path = [[XCPointerEventPath alloc] initForTextInput];
    [path typeText:text atOffset:0 typingSpeed:1000 shouldRedact:YES];
    send(@"type", 10 + text.length / 100.0, path);
}

/// The traits, value and placeholder of the element that receives typing.
static NSDictionary *focused(void) {
    NSString *responder = @"XC_kAXXCAttributeResponderElement";
    for (XCAccessibilityElement *app in [ax activeApplications]) {
        id element = [ax attributesForElement:app attributes:@[ responder ] error:nil][responder];
        if (element)
            return [ax attributesForElement:element attributes:@[ TRAITS, VALUE, PLACEHOLDER ] error:nil];
    }
    return nil;
}

/// Focus follows a tap after a moment.
static void waitForField(void) {
    unsigned long long takesText = 1 << 18;
    if (!waitUntil(2, ^{
            return (BOOL)(([focused()[TRAITS] unsignedLongLongValue] & takesText) != 0);
        }))
        fail(@"no field has the focus; tap one first");
}

/// How many characters the focused field has. An empty one gives its placeholder.
static NSUInteger lengthOfField(void) {
    NSDictionary *f = focused();
    if (![f[VALUE] isKindOfClass:NSString.class] || [f[VALUE] isEqual:f[PLACEHOLDER]]) return 0;
    return [f[VALUE] length];
}

/// Types into the focused field and waits until the text is there: web pages
/// lose the end of it when something else gets the focus too early.
static void fill(NSString *text) {
    waitForField();
    __block NSUInteger length = lengthOfField();
    __block NSDate *moved = [NSDate date];
    NSUInteger expected = length + text.length;
    if (!text.length) return;
    typeText(text);
    waitUntil(3, ^{
        NSUInteger now = lengthOfField();
        if (now != length) moved = [NSDate date];
        length = now;
        // A field may refuse or change text, so standing still is also an end.
        return (BOOL)(now == expected || moved.timeIntervalSinceNow < -1);
    });
}

static void clear(void) {
    waitForField();
    // The app may still be busy with the selection when the delete arrives, so
    // look at the result, and in the end delete one by one.
    for (int attempt = 0; attempt < 5; attempt++) {
        NSUInteger length = lengthOfField();
        if (!length) return;
        if (attempt < 3) {
            XCPointerEventPath *path = [[XCPointerEventPath alloc] initForTextInput];
            [path typeKey:@"a" modifiers:XCUIKeyModifierCommand atOffset:0];
            send(@"clear", 10, path);
            typeText(@"\b");
        } else {
            typeText([@"" stringByPaddingToLength:length withString:@"\b" startingAtIndex:0]);
        }
        waitUntil(0.3, ^{
            return (BOOL)(lengthOfField() == 0);
        });
    }
    if (lengthOfField()) fail(@"the field cannot be cleared");
}

/// iOS has no back button: taps the one of the app, or swipes from the edge.
static void goBack(void) {
    XCElementSnapshot *button = find(snapshotOf(frontApp()), ^(XCElementSnapshot *e) {
        return (BOOL)([e.identifier isEqual:@"BackButton"] && !CGRectIsEmpty(e.frame));
    });
    if (button) {
        CGPoint middle = CGPointMake(CGRectGetMidX(button.frame), CGRectGetMidY(button.frame));
        return touch(@"go back", middle, middle, 0.03);
    }
    // The system takes a touch at the edge only if it rests for a moment.
    CGSize size = screenSize(currentOrientation());
    CGPoint from = upright(CGPointMake(1, size.height / 2));
    CGPoint to = upright(CGPointMake(size.width * 0.8, size.height / 2));
    XCPointerEventPath *path = [[XCPointerEventPath alloc] initForTouchAtPoint:from offset:0];
    [path moveToPoint:from atOffset:0.1];
    [path moveToPoint:to atOffset:0.4];
    [path liftUpAtOffset:0.4];
    send(@"go back", 1, path);
}

static void rotate(NSString *to) {
    NSDictionary *orientations =
        @{@"portrait" : @(UIDeviceOrientationPortrait),
          @"landscape" : @(UIDeviceOrientationLandscapeLeft)};
    if (!orientations[to]) fail(@"cannot rotate to `%@`; use portrait or landscape", to);
    await(@"rotate", 10, ^(Done done) {
        [session updateDeviceOrientation:[orientations[to] integerValue] completion:done];
    });
}

// Main

static NSString *textIn(NSDictionary *params, NSString *name) {
    if (![params[name] isKindOfClass:NSString.class]) fail(@"`%@` must be text", name);
    return params[name];
}

static void shot(NSString *path) {
    NSData *png = XCUIScreen.mainScreen.screenshot.PNGRepresentation;
    UIImage *image = [UIImage imageWithData:png];
    if (image.imageOrientation != UIImageOrientationUp) {
        // Many programs ignore the note in the file that says how to turn it.
        UIGraphicsImageRendererFormat *format = [UIGraphicsImageRendererFormat new];
        format.scale = 1;
        format.opaque = YES;
        png = [[[UIGraphicsImageRenderer alloc] initWithSize:image.size
                                                      format:format] PNGDataWithActions:^(id context) {
            [image drawAtPoint:CGPointZero];
        }];
    }
    NSError *error;
    if (![png writeToFile:path options:0 error:&error])
        fail(@"cannot write the picture: %@", error.localizedDescription);
}

/// Waits until an app is in front and can be read.
static void waitForApp(NSString *bundle) {
    __block NSString *front;
    if (!waitUntil(10, ^{
            front = bundleOf(frontAppIfAny().processIdentifier);
            return [front isEqual:bundle];
        }))
        fail(@"%@ was opened but %@ is still in front", bundle, front);
    snapshotOf(frontApp());
    changed = [NSDate date];
}

static void openApp(NSString *bundle) {
    LSApplicationWorkspace *apps = [NSClassFromString(@"LSApplicationWorkspace") defaultWorkspace];
    if (![apps applicationIsInstalled:bundle]) fail(@"%@ is not installed", bundle);
    NSString *what = [@"open " stringByAppendingString:bundle];
    void (^launch)(Done) = ^(Done done) {
        [session launchApplicationWithPath:nil bundleID:bundle arguments:@[] environment:@{} completion:done];
    };
    // Just after its installation, an app cannot be opened for a moment.
    BOOL opened = waitUntil(3, ^{
        @try {
            await(what, 20, launch);
            return YES;
        } @catch (NSException *e) {
            return NO;
        }
    });
    if (!opened) await(what, 20, launch);
    waitForApp(bundle);
}

static void openURL(NSString *text) {
    NSURL *url = [NSURL URLWithString:text];
    if (!url.scheme) fail(@"`%@` is not a URL; it needs a scheme such as https", text);
    LSApplicationWorkspace *apps = [NSClassFromString(@"LSApplicationWorkspace") defaultWorkspace];
    NSString *bundle = [apps applicationsAvailableForOpeningURL:url].firstObject.applicationIdentifier;
    if (!bundle) fail(@"no app on this device opens %@ URLs", url.scheme);
    await([@"open " stringByAppendingString:text], 20, ^(Done done) {
        [session openURL:url usingApplication:nil completion:done];
    });
    waitForApp(bundle);
}

static void goHome(void) {
    NSString *home = @"com.apple.springboard";
    if (![bundleOf(frontApp().processIdentifier) isEqual:home]) return openApp(home);
    // It is in front already, perhaps with a folder or a search open. The
    // button closes those, but no touch gets through for 5 seconds after it.
    XCDeviceEvent *event = [NSClassFromString(@"XCDeviceEvent") deviceEventWithPage:0x0C
                                                                              usage:0x40
                                                                           duration:0.01];
    await(@"press home", 10, ^(Done done) {
        [session performDeviceEvent:event completion:done];
    });
}

static void key(NSString *name) {
    NSDictionary *characters = @{@"enter" : @"\n", @"delete" : @"\b", @"tab" : @"\t"};
    if ([name isEqual:@"home"]) return goHome();
    if ([name isEqual:@"back"]) return goBack();
    if (!characters[name]) fail(@"unknown key `%@`; use enter, back, home, delete or tab", name);
    typeText(characters[name]);
}

/// The screen may have changed since the caller looked, or while it settled.
static void stillThere(CGPoint at, NSString *text, NSString *identifier) {
    settle();
    for (NSDictionary *e in look())
        if ([e[@"text"] isEqual:text] && [e[@"id"] isEqual:identifier] &&
            hypot([e[@"x"] doubleValue] - at.x, [e[@"y"] doubleValue] - at.y) < 3)
            return;
    fail(@"moved: `%@` is no longer at %g, %g", text, at.x, at.y);
}

static id answer(NSString *method, NSDictionary *params) {
    if ([method isEqual:@"info"]) return info();
    if ([method isEqual:@"look"]) return look();
    if ([method isEqual:@"tap"] || [method isEqual:@"swipe"]) {
        CGSize size = screenSize(currentOrientation());
        BOOL tap = [method isEqual:@"tap"];
        CGPoint from = pointIn(params, @"x", @"y", size),
                to = tap ? from : pointIn(params, @"to_x", @"to_y", size);
        double seconds = secondsIn(params, tap ? 0.03 : 0.3);
        if (tap && params[@"text"]) stillThere(from, params[@"text"], params[@"id"]);
        touch(method, from, to, seconds);
    } else if ([method isEqual:@"type"]) {
        fill(textIn(params, @"text"));
    } else if ([method isEqual:@"clear"]) {
        clear();
    } else if ([method isEqual:@"key"]) {
        key(textIn(params, @"name"));
    } else if ([method isEqual:@"shot"]) {
        shot(textIn(params, @"path"));
    } else if ([method isEqual:@"open"]) {
        if (params[@"url"])
            openURL(textIn(params, @"url"));
        else
            openApp(textIn(params, @"app"));
    } else if ([method isEqual:@"rotate"]) {
        rotate(textIn(params, @"to"));
    } else {
        fail(@"unknown method `%@`", method);
    }
    return @YES;
}

static NSDictionary *reply(NSData *line) {
    NSDictionary *request = [NSJSONSerialization JSONObjectWithData:line options:0 error:nil];
    id number = request[@"id"] ?: NSNull.null;
    @try {
        return @{
            @"id" : number,
            @"result" :
                answer(request[@"method"],
                       [request[@"params"] isKindOfClass:NSDictionary.class] ? request[@"params"] : @{})
        };
    } @catch (NSException *e) {
        return @{@"id" : number, @"error" : @{@"message" : e.reason ?: e.name}};
    }
}

static void start(void) {
    XCTestConfiguration *configuration = [NSClassFromString(@"XCTestConfiguration") new];
    configuration.initializeForUITesting = YES;
    [NSClassFromString(@"XCTestConfiguration") setActiveTestConfiguration:configuration];
    await(@"start an automation session", 20, ^(Done done) {
        [NSClassFromString(@"XCTRunnerDaemonSession")
            initiateSharedSessionWithCompletion:^(XCTRunnerDaemonSession *s, NSError *error) {
                session = s;
                done(s != nil, error);
            }];
    });
    NSError *error;
    if (![XCUIDevice.sharedDevice enableAutomationMode:&error])
        fail(@"cannot turn on automation: %@", error.localizedDescription);
    ax = [XCUIDevice.sharedDevice accessibilityInterface];
    [ax _setAXTimeout:10 error:nil];
    snapshotAttributes =
        [NSClassFromString(@"XCElementSnapshot")
            axAttributesForElementSnapshotKeyPaths:[NSSet setWithObjects:@"elementType", @"frame", @"label",
                                                                         @"identifier", @"value",
                                                                         @"placeholderValue", nil]
                                           isMacOS:NO]
            .allObjects;
}

int main(void) {
    // The frameworks print to standard output; only answers may.
    FILE *out = fdopen(dup(STDOUT_FILENO), "w");
    dup2(STDERR_FILENO, STDOUT_FILENO);
    @try {
        start();
    } @catch (NSException *e) {
        fprintf(stderr, "%s\n", e.reason.UTF8String);
        return 1;
    }
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INTERACTIVE, 0), ^{
        char *line = NULL;
        size_t room = 0;
        ssize_t length;
        while ((length = getline(&line, &room, stdin)) > 0) {
            NSData *data = [NSData dataWithBytes:line length:length];
            dispatch_async(dispatch_get_main_queue(), ^{
                @autoreleasepool {
                    NSData *json = [NSJSONSerialization dataWithJSONObject:reply(data) options:0 error:nil];
                    fwrite(json.bytes, 1, json.length, out);
                    fputc('\n', out);
                    fflush(out);
                }
            });
        }
        _exit(0);
    });
    CFRunLoopRun();
}
