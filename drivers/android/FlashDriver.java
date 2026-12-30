import android.app.UiAutomation;
import android.accessibilityservice.AccessibilityServiceInfo;
import android.graphics.Bitmap;
import android.graphics.Point;
import android.graphics.Rect;
import android.graphics.Region;
import android.graphics.RegionIterator;
import android.os.Bundle;
import android.os.HandlerThread;
import android.os.Looper;
import android.os.SystemClock;
import android.text.InputType;
import android.view.Display;
import android.view.InputDevice;
import android.view.KeyCharacterMap;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.accessibility.AccessibilityNodeInfo;
import android.view.accessibility.AccessibilityWindowInfo;
import java.io.BufferedReader;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.text.BreakIterator;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.zip.CRC32;
import java.util.zip.Deflater;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

/**
 * The part of the Android driver that runs on the device, as the shell user.
 * `cli/src/driver/android.rs` compiles it, starts it with `app_process` and
 * passes it the requests of docs/drivers.md, one per line.
 *
 * It keeps one connection to the accessibility service, as the system's
 * `uiautomator` does. Only calls of Android 8 are used directly; hidden and
 * newer ones go through reflection.
 */
public class FlashDriver {
    /** A problem to report as it is, without a stack trace. */
    static class Failure extends Exception {
        Failure(String message) {
            super(message);
        }
    }

    static final int FOCUS_WAIT = 2000;
    static final int OPEN_WAIT = 10000;
    static final String MAIN = "android.intent.action.MAIN";
    static final String LAUNCHER = "android.intent.category.LAUNCHER";

    static UiAutomation ui;
    static Display display;

    public static void main(String[] args) throws Exception {
        final OutputStream out = System.out;
        System.setOut(System.err); // Only answers go to standard output.
        final LinkedBlockingQueue<String> requests = new LinkedBlockingQueue<>();
        Thread reader = new Thread(() -> {
            try {
                BufferedReader in =
                        new BufferedReader(new InputStreamReader(System.in, StandardCharsets.UTF_8));
                for (String line; (line = in.readLine()) != null; ) requests.add(line);
            } catch (IOException e) {
                // The computer is gone; end as if it had closed the connection.
            }
            Runtime.getRuntime().halt(0);
        });
        reader.setDaemon(true);
        reader.start();
        try {
            Looper.prepareMainLooper();
            connect();
        } catch (Throwable e) {
            send(out, new JSONObject().put("error", message(e)).toString());
            Runtime.getRuntime().halt(1);
        }
        send(out, "{\"ready\":true}");
        while (true) {
            JSONObject request = new JSONObject(requests.take());
            String head = "{\"id\":" + request.getLong("id");
            try {
                JSONObject params = request.optJSONObject("params");
                Object result = answer(request.getString("method"), params == null ? new JSONObject() : params);
                if (result instanceof byte[]) {
                    // Binary data follows its line.
                    byte[] data = (byte[]) result;
                    out.write((head + ",\"bytes\":" + data.length + "}\n").getBytes(StandardCharsets.UTF_8));
                    out.write(data);
                    out.flush();
                } else {
                    send(out, head + ",\"result\":" + result + "}");
                }
            } catch (Throwable e) {
                send(out, head + ",\"error\":{\"message\":" + JSONObject.quote(message(e)) + "}}");
            }
        }
    }

    static void send(OutputStream out, String line) throws IOException {
        out.write((line + "\n").getBytes(StandardCharsets.UTF_8));
        out.flush();
    }

    static String message(Throwable e) {
        while (e instanceof InvocationTargetException && e.getCause() != null) e = e.getCause();
        if (e instanceof Failure) return e.getMessage();
        if (e instanceof JSONException) return "bad request: " + e.getMessage();
        return "the device refused: " + e;
    }

    static Object answer(String method, JSONObject p) throws Exception {
        switch (method) {
            case "info": return info(p.getString("device"));
            case "look": return look();
            case "tap": return tap(p);
            case "swipe": return swipe(p);
            case "type": return type(p.getString("text"));
            case "clear": return clear();
            case "rotate": return rotate(p.getString("to"));
            case "key": return key(p.getString("name"));
            case "shot": return shot();

            case "open": return open(p.optString("app"), p.optString("url"));
            case "stop":
                run("am", "force-stop", p.getString("app"));
                return true;
            default: throw new Failure("unknown method `" + method + "`");
        }
    }

    // Connection

    static void connect() throws Exception {
        HandlerThread thread = new HandlerThread("flash");
        thread.start();
        Class<?> connection = Class.forName("android.app.UiAutomationConnection");
        Class<?> type = Class.forName("android.app.IUiAutomationConnection");
        // The connection of a driver that has just ended may still be closing.
        long end = SystemClock.uptimeMillis() + 3000;
        while (true) {
            ui = UiAutomation.class.getDeclaredConstructor(Looper.class, type)
                    .newInstance(thread.getLooper(), connection.getDeclaredConstructor().newInstance());
            try {
                // Leaves other accessibility services running.
                UiAutomation.class.getMethod("connect", int.class)
                        .invoke(ui, UiAutomation.FLAG_DONT_SUPPRESS_ACCESSIBILITY_SERVICES);
                break;
            } catch (InvocationTargetException e) {
                if (!String.valueOf(message(e)).contains("already registered")) throw e;
                if (SystemClock.uptimeMillis() > end) {
                    throw new Failure("another test tool is controlling this device; stop it first"
                            + " (Android allows one at a time)");
                }
                Thread.sleep(50);
            }
        }
        AccessibilityServiceInfo info = ui.getServiceInfo();
        info.flags |= AccessibilityServiceInfo.FLAG_RETRIEVE_INTERACTIVE_WINDOWS
                | AccessibilityServiceInfo.FLAG_REPORT_VIEW_IDS
                | AccessibilityServiceInfo.FLAG_INCLUDE_NOT_IMPORTANT_VIEWS;
        ui.setServiceInfo(info);
        Object displays = Class.forName("android.hardware.display.DisplayManagerGlobal")
                .getMethod("getInstance").invoke(null);
        display = (Display) displays.getClass().getMethod("getRealDisplay", int.class).invoke(displays, 0);
    }

    /** Forgets what Android remembers of the screen, which can be out of date. */
    static void forget() throws Exception {
        try {
            UiAutomation.class.getMethod("clearCache").invoke(ui); // Android 14
            return;
        } catch (NoSuchMethodException e) {
            // Older.
        }
        Class<?> client = Class.forName("android.view.accessibility.AccessibilityInteractionClient");
        try {
            int id = (int) UiAutomation.class.getMethod("getConnectionId").invoke(ui);
            client.getMethod("clearCache", int.class).invoke(null, id); // Android 13
        } catch (NoSuchMethodException e) {
            client.getMethod("clearCache").invoke(client.getMethod("getInstance").invoke(null));
        }
    }

    // Looking

    /** Waits until windows stop opening, closing and turning, at most a second. */
    static void still() throws InterruptedException {
        Thread wait = new Thread(() -> {
            try {
                Object windows = Class.forName("android.view.WindowManagerGlobal")
                        .getMethod("getWindowManagerService").invoke(null);
                Class.forName("android.view.IWindowManager")
                        .getMethod("syncInputTransactions", boolean.class).invoke(windows, true);
            } catch (ReflectiveOperationException e) {
                // Before Android 12.
            }
        });
        wait.setDaemon(true);
        wait.start();
        wait.join(1000);
    }

    /** The windows a person can use, the top one first. */
    static List<AccessibilityWindowInfo> windows() throws Exception {
        forget();
        List<AccessibilityWindowInfo> windows = ui.getWindows();
        // There are none for a moment after connecting.
        for (int i = 0; windows.isEmpty() && i < 100; i++) {
            Thread.sleep(10);
            windows = ui.getWindows();
        }
        windows.sort((a, b) -> b.getLayer() - a.getLayer());
        return windows;
    }

    static Point size() {
        Point size = new Point();
        display.getRealSize(size);
        return size;
    }

    static String info(String device) throws Exception {
        Point size = size();
        return new JSONObject()
                .put("device", device)
                .put("name", android.os.Build.MODEL)
                .put("os", "Android " + android.os.Build.VERSION.RELEASE)
                .put("width", size.x)
                .put("height", size.y)
                .put("app", front())
                .toString();
    }

    /** The package of the app in front, or "". */
    static String front() throws Exception {
        for (AccessibilityWindowInfo w : windows()) {
            if (w.getType() != AccessibilityWindowInfo.TYPE_APPLICATION) continue;
            AccessibilityNodeInfo root = w.getRoot();
            if (root != null && root.getPackageName() != null) return root.getPackageName().toString();
        }
        AccessibilityNodeInfo root = ui.getRootInActiveWindow();
        return root == null || root.getPackageName() == null ? "" : root.getPackageName().toString();
    }

    static String look() throws Exception {
        String all = read();
        for (int i = 0; i < 20 && moving; i++) {
            Thread.sleep(16);
            all = read();
        }
        return all;
    }

    /** Whether the last `read` met a window that was changing its size. */
    static boolean moving;

    static String read() throws Exception {
        moving = false;
        Point size = size();
        Region free = new Region(0, 0, size.x, size.y); // What no window higher up covers.
        List<Rect> places = new ArrayList<>();
        List<StringBuilder> parts = new ArrayList<>();
        for (AccessibilityWindowInfo w : windows()) {
            AccessibilityNodeInfo root = free.isEmpty() ? null : w.getRoot();
            if (root == null) continue;
            // While a window opens or turns, Android gives positions from the
            // middle of the movement. In a window that fills the screen, the
            // positions inside it are the final ones.
            Rect inside = new Rect(), outside = new Rect();
            root.getBoundsInScreen(outside);
            boolean known = boundsInWindow(root, inside);
            boolean fills = known && inside.equals(new Rect(0, 0, size.x, size.y));
            boolean sameShape = Math.abs((long) inside.width() * outside.height()
                    - (long) inside.height() * outside.width()) <= inside.width() + inside.height();
            if (known && (fills ? !sameShape
                    : inside.width() != outside.width() || inside.height() != outside.height())) {
                moving = true;
            }
            Region area = fills ? new Region(inside) : area(w);
            Region visible = new Region(area);
            visible.op(free, Region.Op.INTERSECT);
            free.op(area, Region.Op.DIFFERENCE);
            if (visible.isEmpty()) continue;
            StringBuilder part = new StringBuilder();
            // Not the keys of the keyboard, only the field it shows if it takes the whole screen.
            boolean fieldsOnly = w.getType() == AccessibilityWindowInfo.TYPE_INPUT_METHOD;
            walk(root, visible, fills ? outside : null, false, fieldsOnly, part);
            // Windows from the top of the screen to the bottom.
            Rect place = visible.getBounds();
            int at = 0;
            while (at < places.size() && (places.get(at).top < place.top
                    || places.get(at).top == place.top && places.get(at).left <= place.left)) at++;
            places.add(at, place);
            parts.add(at, part);
        }
        StringBuilder all = new StringBuilder("[");
        for (StringBuilder part : parts) all.append(part);
        if (all.length() > 1) all.setLength(all.length() - 1); // The last comma.
        return all.append(']').toString();
    }

    /** The part of the screen that a window takes. */
    static Region area(AccessibilityWindowInfo w) throws Exception {
        Region region = new Region();
        try {
            AccessibilityWindowInfo.class.getMethod("getRegionInScreen", Region.class).invoke(w, region);
        } catch (NoSuchMethodException e) { // Before Android 13.
            Rect bounds = new Rect();
            w.getBoundsInScreen(bounds);
            region.set(bounds);
        }
        return region;
    }

    static final Method BOUNDS_IN_WINDOW = boundsInWindow();

    static Method boundsInWindow() {
        try {
            return AccessibilityNodeInfo.class.getMethod("getBoundsInWindow", Rect.class); // Android 14
        } catch (NoSuchMethodException e) {
            return null;
        }
    }

    static boolean boundsInWindow(AccessibilityNodeInfo n, Rect to) throws Exception {
        if (BOUNDS_IN_WINDOW == null) return false;
        BOUNDS_IN_WINDOW.invoke(n, to);
        return true;
    }

    /** `place` is where a window that fills the screen seems to be, while it moves. */
    static void walk(AccessibilityNodeInfo n, Region window, Rect place, boolean inList,
            boolean fieldsOnly, StringBuilder out) throws Exception {
        if (!n.isVisibleToUser()) return;
        if (!fieldsOnly || n.isEditable()) element(n, window, place, inList, out);
        boolean list = isList(n);
        for (int i = 0, count = n.getChildCount(); i < count; i++) {
            AccessibilityNodeInfo child = n.getChild(i);
            if (child != null) walk(child, window, place, list, fieldsOnly, out);
        }
    }

    static void element(AccessibilityNodeInfo n, Region window, Rect place, boolean inList,
            StringBuilder out) throws Exception {
        boolean usable = n.isClickable() || n.isLongClickable() || n.isCheckable() || n.isEditable()
                || n.isScrollable();
        String id = id(n);
        String value = n.isEditable() ? content(n) : "";
        String text = label(n, value);
        if (text.isEmpty() && id.isEmpty() && !usable) return;
        Rect r = new Rect();
        if (place != null) boundsInWindow(n, r);
        if (r.isEmpty()) { // Always so in web pages.
            n.getBoundsInScreen(r);
            if (place != null) settle(r, place);
        }
        if (!clip(r, window)) return;
        out.append("{\"text\":").append(JSONObject.quote(text))
                .append(",\"id\":").append(JSONObject.quote(id))
                .append(",\"kind\":\"").append(kind(n, inList, text)).append('"')
                .append(",\"x\":").append(r.centerX())
                .append(",\"y\":").append(r.centerY())
                .append(",\"w\":").append(r.width())
                .append(",\"h\":").append(r.height())
                .append(",\"enabled\":").append(n.isEnabled())
                .append(",\"focused\":").append(n.isFocused())
                .append(",\"checked\":").append(n.isChecked())
                .append(",\"value\":").append(JSONObject.quote(value)).append("},");
    }

    /** Moves a rectangle to where it will be when its window, now at `place`, fills the screen. */
    static void settle(Rect r, Rect place) {
        Point size = size();
        if (place.isEmpty() || place.equals(new Rect(0, 0, size.x, size.y))) return;
        float x = (float) size.x / place.width(), y = (float) size.y / place.height();
        r.set(Math.round((r.left - place.left) * x), Math.round((r.top - place.top) * y),
                Math.round((r.right - place.left) * x), Math.round((r.bottom - place.top) * y));
    }

    /** Reduces a rectangle to its largest part in the region. False if there is none. */
    static boolean clip(Rect r, Region region) {
        Region part = new Region();
        if (r.isEmpty() || !part.op(new Region(r), region, Region.Op.INTERSECT)) return false;
        r.setEmpty();
        Rect piece = new Rect();
        for (RegionIterator all = new RegionIterator(part); all.next(piece); ) {
            if (piece.width() * piece.height() > r.width() * r.height()) r.set(piece);
        }
        return !r.isEmpty();
    }

    static String id(AccessibilityNodeInfo n) {
        String id = n.getViewIdResourceName();
        if (id == null) return "";
        int at = id.indexOf(":id/");
        return at < 0 ? id : id.substring(at + 4);
    }

    /** What a person reads there. */
    static String label(AccessibilityNodeInfo n, String value) {
        if (!value.isEmpty()) return value;
        // The text of a password field is its content, as dots or not.
        String text = isPassword(n) || n.isEditable() && !hintShown(n) ? "" : string(n.getText());
        if (text.isEmpty()) text = string(n.getContentDescription());
        if (text.isEmpty()) text = string(n.getHintText());
        if (text.isEmpty() && n.isEditable()) {
            AccessibilityNodeInfo label = n.getLabeledBy();
            if (label != null && !isPassword(label)) text = string(label.getText());
        }
        return text;
    }

    static String string(CharSequence s) {
        return s == null ? "" : s.toString();
    }

    /** What was typed into a field. "" for passwords. */
    static String content(AccessibilityNodeInfo n) {
        return isPassword(n) || hintShown(n) ? "" : string(n.getText());
    }

    static boolean hintShown(AccessibilityNodeInfo n) {
        return n.isShowingHintText();
    }

    /** Also true while the app shows the password as plain text. */
    static boolean isPassword(AccessibilityNodeInfo n) {
        if (n.isPassword()) return true;
        int type = n.getInputType();
        int variation = type & InputType.TYPE_MASK_VARIATION;
        switch (type & InputType.TYPE_MASK_CLASS) {
            case InputType.TYPE_CLASS_TEXT:
                return variation == InputType.TYPE_TEXT_VARIATION_PASSWORD
                        || variation == InputType.TYPE_TEXT_VARIATION_WEB_PASSWORD
                        || variation == InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD;
            case InputType.TYPE_CLASS_NUMBER:
                return variation == InputType.TYPE_NUMBER_VARIATION_PASSWORD;
            default:
                return false;
        }
    }

    static boolean isList(AccessibilityNodeInfo n) {
        return (n.isScrollable() || n.getCollectionInfo() != null) && !isPage(n);
    }

    /** A web page: it scrolls, but is no list. */
    static boolean isPage(AccessibilityNodeInfo n) {
        return string(n.getClassName()).equals("android.webkit.WebView");
    }

    static String kind(AccessibilityNodeInfo n, boolean inList, String text) {
        String type = string(n.getClassName());
        String role = n.getExtras().getString("AccessibilityNodeInfo.chromeRole", "");
        if (n.isEditable()) return "field";
        if (n.isCheckable()) return "switch";
        if (role.equals("link")) return "link";
        if (type.endsWith("Button")) return "button";
        if (isList(n)) return "list";
        if (isPage(n)) return "other";
        AccessibilityNodeInfo.CollectionItemInfo item = n.getCollectionItemInfo();
        if (item != null && !item.isHeading() || inList && n.isClickable()) return "cell";
        if (n.isClickable()) return "button";
        if (type.endsWith("ImageView") || type.endsWith(".Image")) return "image";
        return text.isEmpty() ? "other" : "text";
    }

    // Touch and keys

    static boolean tap(JSONObject p) throws Exception {
        float x = position(p, "x"), y = position(p, "y");
        if (p.has("text")) stillThere(x, y, p.getString("text"), p.getString("id"));
        tapped = new Point((int) x, (int) y);
        long down = SystemClock.uptimeMillis();
        touch(MotionEvent.ACTION_DOWN, down, x, y, false);
        Thread.sleep((long) (p.optDouble("seconds", 0) * 1000));
        touch(MotionEvent.ACTION_UP, down, x, y, true);
        return true;
    }

    /** The screen may have changed since the caller looked. */
    static void stillThere(float x, float y, String text, String id) throws Exception {
        still();
        JSONArray all = new JSONArray(look());
        for (int i = 0; i < all.length(); i++) {
            JSONObject e = all.getJSONObject(i);
            if (e.getString("text").equals(text) && e.getString("id").equals(id)
                    && Math.hypot(e.getInt("x") - x, e.getInt("y") - y) < 3) return;
        }
        throw new Failure("moved: `" + (text.isEmpty() ? id : text) + "` is no longer at " + x + ", " + y);
    }

    static boolean rotate(String to) throws Exception {
        Point size = size();
        boolean wide = to.equals("landscape");
        // Tablets can be wide when they are not turned.
        boolean naturallyWide = display.getRotation() % 2 == 0 == size.x > size.y;
        ui.setRotation(wide == naturallyWide ? UiAutomation.ROTATION_FREEZE_0 : UiAutomation.ROTATION_FREEZE_90);
        for (int i = 0; i < 250; i++, Thread.sleep(20)) {
            size = size();
            if (size.x > size.y == wide) return true;
        }
        throw new Failure("`" + front() + "` in front does not turn to " + to);
    }

    static boolean swipe(JSONObject p) throws Exception {
        float x = position(p, "x"), y = position(p, "y");
        float dx = position(p, "to_x") - x, dy = position(p, "to_y") - y;
        long time = Math.max(1, (long) (p.getDouble("seconds") * 1000));
        long down = SystemClock.uptimeMillis();
        touch(MotionEvent.ACTION_DOWN, down, x, y, false);
        for (long now; (now = SystemClock.uptimeMillis() - down) < time; Thread.sleep(8)) {
            touch(MotionEvent.ACTION_MOVE, down, x + dx * now / time, y + dy * now / time, false);
        }
        touch(MotionEvent.ACTION_MOVE, down, x + dx, y + dy, false);
        touch(MotionEvent.ACTION_UP, down, x + dx, y + dy, true);
        return true;
    }

    static float position(JSONObject p, String name) throws Exception {
        double at = p.getDouble(name);
        Point size = size();
        int end = name.endsWith("x") ? size.x : size.y;
        if (!(at >= 0 && at < end)) {
            throw new Failure(name + " = " + at + " is outside the screen of " + size.x + " x " + size.y);
        }
        return (float) at;
    }

    static void touch(int action, long down, float x, float y, boolean wait) throws Exception {
        MotionEvent e = MotionEvent.obtain(down, SystemClock.uptimeMillis(), action, x, y, 0);
        e.setSource(InputDevice.SOURCE_TOUCHSCREEN);
        if (!ui.injectInputEvent(e, wait)) throw new Failure("the device refused the touch; the screen may be changing, so look again");
        e.recycle();
    }

    static boolean key(String name) throws Exception {
        int code;
        switch (name) {
            case "enter": code = KeyEvent.KEYCODE_ENTER; break;
            case "back": code = KeyEvent.KEYCODE_BACK; break;
            case "home": code = KeyEvent.KEYCODE_HOME; break;
            case "delete": code = KeyEvent.KEYCODE_DEL; break;
            case "tab": code = KeyEvent.KEYCODE_TAB; break;
            default: throw new Failure("unknown key `" + name + "`; use enter, back, home, delete or tab");
        }
        AccessibilityNodeInfo field = code == KeyEvent.KEYCODE_DEL ? focused(false) : null;
        if (field != null && delete(field)) return true;
        press(code, 0);
        if (field != null && !isBlank(field)) changed(field, string(field.getText()));
        return true;
    }

    static void press(int code, int meta) throws Exception {
        long now = SystemClock.uptimeMillis();
        for (int action : new int[] {KeyEvent.ACTION_DOWN, KeyEvent.ACTION_UP}) {
            press(new KeyEvent(now, now, action, code, 0, meta, KeyCharacterMap.VIRTUAL_KEYBOARD, 0, 0,
                    InputDevice.SOURCE_KEYBOARD), action == KeyEvent.ACTION_UP);
        }
    }

    static void press(KeyEvent e, boolean wait) throws Exception {
        if (!ui.injectInputEvent(e, wait)) throw new Failure("the device refused the key");
    }

    // Text

    /**
     * The focused field; waits for one, because focus follows a tap late.
     * Null if there is none but a keyboard is open: some apps draw their own fields.
     */
    static AccessibilityNodeInfo field() throws Exception {
        long start = SystemClock.uptimeMillis(), end = start + FOCUS_WAIT;
        Point tapped = FlashDriver.tapped;
        FlashDriver.tapped = null;
        while (true) {
            // The last try also looks behind a keyboard that takes the whole screen.
            boolean last = SystemClock.uptimeMillis() > end;
            AccessibilityNodeInfo n = focused(last);
            // Right after a tap on another field, the focus may still be in the old one.
            boolean old = n != null && tapped != null && SystemClock.uptimeMillis() - start < 700
                    && (n.equals(used) || isWeb(n)) && !isAt(n, tapped);
            if (n != null && !old) {
                used = n;
                return n;
            }
            if (last) break;
            Thread.sleep(20);
        }
        for (AccessibilityWindowInfo w : windows()) {
            if (w.getType() == AccessibilityWindowInfo.TYPE_INPUT_METHOD) return null;
        }
        throw new Failure("no field has the focus; tap one first");
    }

    /** Where the last tap was, until a field is used. */
    static Point tapped;
    /** The field that was used last. */
    static AccessibilityNodeInfo used;

    static boolean isAt(AccessibilityNodeInfo n, Point at) {
        Rect r = new Rect();
        n.getBoundsInScreen(r);
        return r.contains(at.x, at.y);
    }

    /** The field that has the focus now, or null. */
    static AccessibilityNodeInfo focused(boolean hidden) throws Exception {
        forget();
        AccessibilityNodeInfo n = ui.findFocus(AccessibilityNodeInfo.FOCUS_INPUT);
        if (n != null && n.isEditable()) return n;
        // For a field in a web page this finds nothing, or the page.
        return focusedField(n == null ? ui.getRootInActiveWindow() : n, hidden);
    }

    static AccessibilityNodeInfo focusedField(AccessibilityNodeInfo n, boolean hidden) {
        if (n == null || !hidden && !n.isVisibleToUser()) return null;
        if (n.isFocused() && n.isEditable()) return n;
        for (int i = 0, count = n.getChildCount(); i < count; i++) {
            AccessibilityNodeInfo found = focusedField(n.getChild(i), hidden);
            if (found != null) return found;
        }
        return null;
    }

    /**
     * Sets text at once where that works like typing: a key takes two frames
     * of the screen, and can still be on its way through the keyboard app when
     * Android calls it done. Keys are for line ends, for what is added to a
     * password, and for what a field does not take otherwise.
     */
    static boolean type(String text) throws Exception {
        AccessibilityNodeInfo field = field();
        if (text.isEmpty()) return true;
        boolean plain = keys(text) != null;
        if (field == null && !plain) {
            throw new Failure("only plain keys can be typed here: the app does not show its field");
        }
        String old = field == null || isBlank(field) ? "" : string(field.getText());
        boolean secret = field != null && isPassword(field);
        if (secret && !old.isEmpty() && !plain) {
            throw new Failure("cannot add this text to a password that is already there; clear the field first");
        }
        boolean control = text.indexOf('\n') >= 0 || text.indexOf('\t') >= 0;
        if (field == null) return press(text);
        if (plain && (control || secret && !old.isEmpty())) {
            press(text);
            if (!control) changed(field, string(field.getText()));
            return true;
        }
        int[] at = selection(field, old);
        if (at[1] < old.length()) {
            replace(field, old, at, text);
            return true;
        }
        // The scripts of a web page may wait for a key, so the last one is real.
        String last = isWeb(field) && plain ? text.substring(text.length() - 1) : "";
        String all = old.substring(0, at[0]) + text.substring(0, text.length() - last.length());
        String now = all.equals(old) ? old : change(field, old, all);
        if (now.equals(old) && !all.equals(old)) {
            if (plain) {
                press(text);
                changed(field, old);
                return true;
            }
            throw new Failure("the field does not accept this text");
        }
        if (now.isEmpty() && !all.isEmpty()) return true; // The app took the text and went on.
        if (now.length() < all.length() && (secret || all.startsWith(now))) {
            spread(field, all.substring(now.length()) + last);
            return true;
        }
        if (!last.isEmpty()) {
            press(last);
            changed(field, now);
        }
        return true;
    }

    /** Deletes like the key, which can get lost right after `type`. False if the key is needed. */
    static boolean delete(AccessibilityNodeInfo field) throws Exception {
        if (isBlank(field) || isPassword(field) || isWeb(field)) return false;
        String old = string(field.getText());
        int[] at = selection(field, old);
        if (at[1] == 0) return false;
        if (at[0] == at[1]) {
            BreakIterator characters = BreakIterator.getCharacterInstance();
            characters.setText(old);
            at[0] = characters.preceding(at[1]);
        }
        replace(field, old, at, "");
        return true;
    }

    /** Where the cursor is, or the start and end of what is selected. */
    static int[] selection(AccessibilityNodeInfo field, String text) {
        int from = field.getTextSelectionStart(), to = field.getTextSelectionEnd();
        if (from < 0 || to < 0 || Math.max(from, to) > text.length()) from = to = text.length();
        return new int[] {Math.min(from, to), Math.max(from, to)};
    }

    /** Replaces a part of the text of a field, and puts the cursor behind it. */
    static void replace(AccessibilityNodeInfo field, String old, int[] at, String text) throws Exception {
        change(field, old, old.substring(0, at[0]) + text + old.substring(at[1]));
        if (at[1] == old.length()) return; // It is there already.
        Bundle cursor = new Bundle();
        cursor.putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_START_INT, at[0] + text.length());
        cursor.putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_END_INT, at[0] + text.length());
        field.performAction(AccessibilityNodeInfo.ACTION_SET_SELECTION, cursor);
    }

    static boolean isWeb(AccessibilityNodeInfo n) {
        return n.getExtras().containsKey("AccessibilityNodeInfo.chromeRole");
    }

    /** Sets the text of a field, and gives what is there then. */
    static String change(AccessibilityNodeInfo field, String old, String text) throws Exception {
        set(field, text);
        return text.equals(old) ? old : changed(field, old);
    }

    /**
     * Waits until a field has another text than `old`, and gives it. The old
     * one if it stays for half a second; "" if the field is gone.
     */
    static String changed(AccessibilityNodeInfo field, String old) throws Exception {
        for (int i = 0; i < 25; i++) {
            if (!field.refresh()) return "";
            String now = isBlank(field) ? "" : string(field.getText());
            if (!now.equals(old)) return now;
            Thread.sleep(20);
        }
        return old;
    }

    /**
     * Continues in the next field if a full one passes the focus on, as boxes
     * for one digit each do. Keys can get lost while the focus moves.
     */
    static void spread(AccessibilityNodeInfo full, String rest) throws Exception {
        for (int i = 0; i < 15 && !rest.isEmpty(); i++) {
            AccessibilityNodeInfo next = focused(false);
            if (next == null || next.equals(full)) {
                Thread.sleep(20);
                continue;
            }
            String now = change(next, isBlank(next) ? "" : string(next.getText()), rest);
            if (now.isEmpty()) return;
            rest = rest.substring(Math.min(now.length(), rest.length()));
            full = next;
            i = 0;
        }
    }

    /** The keys for a text, or null if the keyboard does not have them all. */
    static KeyEvent[] keys(String text) {
        return KeyCharacterMap.load(KeyCharacterMap.VIRTUAL_KEYBOARD).getEvents(text.toCharArray());
    }

    static boolean press(String text) throws Exception {
        KeyEvent[] keys = keys(text);
        for (int i = 0; i < keys.length; i++) {
            press(KeyEvent.changeTimeRepeat(keys[i], SystemClock.uptimeMillis(), 0), i == keys.length - 1);
        }
        return true;
    }

    static void set(AccessibilityNodeInfo field, String text) throws Exception {
        Bundle b = new Bundle();
        b.putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, text);
        if (!field.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, b)) {
            throw new Failure("the field does not accept text");
        }
    }

    static boolean clear() throws Exception {
        AccessibilityNodeInfo field = field();
        if (field == null) throw new Failure("cannot clear: the app does not show its field");
        if (isBlank(field)) return true;
        set(field, "");
        if (blankSoon(field)) return true;
        press(KeyEvent.KEYCODE_A, KeyEvent.META_CTRL_ON | KeyEvent.META_CTRL_LEFT_ON);
        press(KeyEvent.KEYCODE_DEL, 0);
        if (blankSoon(field)) return true;
        throw new Failure("the field keeps its text");
    }

    static boolean isBlank(AccessibilityNodeInfo field) {
        String text = string(field.getText());
        return text.isEmpty() || hintShown(field);
    }

    /** Web pages change a field a moment later. */
    static boolean blankSoon(AccessibilityNodeInfo field) throws Exception {
        for (int i = 0; i < 25; i++) {
            if (!field.refresh() || isBlank(field)) return true;
            Thread.sleep(20);
        }
        return false;
    }

    // Apps

    static boolean open(String app, String url) throws Exception {
        if (display.getState() == Display.STATE_OFF) press(KeyEvent.KEYCODE_WAKEUP, 0);
        String said = app.isEmpty()
                ? run("am", "start", "-W", "-a", "android.intent.action.VIEW", "-d", url)
                : run("am", "start", "-W", "-a", MAIN, "-c", LAUNCHER, "-n", launcher(app));
        if (said.contains("unable to resolve Intent")) throw new Failure("no app can open " + url);
        int error = said.indexOf("Error");
        if (error >= 0) throw new Failure("cannot open it: " + said.substring(error).trim());
        // The app that took the link, or that was asked for.
        String wanted = app;
        int activity = said.indexOf("Activity: ");
        if (app.isEmpty() && activity >= 0) {
            wanted = said.substring(activity + 10, said.indexOf('/', activity));
        }
        String front = "";
        boolean uncovered = false;
        for (long end = SystemClock.uptimeMillis() + OPEN_WAIT; SystemClock.uptimeMillis() < end; ) {
            front = front();
            // A question of the system about the app is in front of it.
            if (front.equals(wanted) || front.equals("android") || front.endsWith(".permissioncontroller")) {
                return true;
            }
            if (front.equals("com.android.systemui") && !uncovered) {
                // Open notifications, or a lock screen without a code.
                run("cmd", "statusbar", "collapse");
                run("wm", "dismiss-keyguard");
                uncovered = true;
            }
            Thread.sleep(20);
        }
        throw new Failure("started `" + wanted + "`, but `" + front + "` is in front");
    }

    /** The activity that the home screen starts. */
    static String launcher(String app) throws Exception {
        String all = run("cmd", "package", "query-activities", "--brief", "-a", MAIN, "-c", LAUNCHER, app);
        for (String line : all.split("\n")) {
            if (line.trim().startsWith(app + "/")) return line.trim();
        }
        throw new Failure("no app `" + app + "` that can be opened is installed");
    }

    /** Runs a program of the device, without a shell. */
    static String run(String... command) throws Exception {
        Process p = new ProcessBuilder(command).redirectErrorStream(true).start();
        p.getOutputStream().close();
        ByteArrayOutputStream all = new ByteArrayOutputStream();
        byte[] some = new byte[4096];
        InputStream in = p.getInputStream();
        for (int n; (n = in.read(some)) > 0; ) all.write(some, 0, n);
        p.waitFor();
        return all.toString("UTF-8");
    }

    // Screenshots

    /** A PNG file. Android's own encoder takes several times longer. */
    static byte[] shot() throws Exception {
        still();
        Bitmap screen = ui.takeScreenshot();
        if (screen == null) throw new Failure("the device gave no screenshot; the app may forbid them");
        Bitmap bitmap = screen.copy(Bitmap.Config.ARGB_8888, false);
        int width = bitmap.getWidth(), height = bitmap.getHeight(), stride = bitmap.getRowBytes();
        byte[] pixels = new byte[stride * height];
        bitmap.copyPixelsToBuffer(ByteBuffer.wrap(pixels));
        // Each row: a filter number, then the difference to the row above.
        byte[] rows = new byte[(width * 3 + 1) * height];
        for (int y = 0, to = 0; y < height; y++) {
            int from = y * stride, end = from + width * 4, up = y == 0 ? 0 : stride;
            rows[to++] = (byte) (y == 0 ? 0 : 2);
            for (; from < end; from += 4, to += 3) {
                if (up == 0) {
                    rows[to] = pixels[from];
                    rows[to + 1] = pixels[from + 1];
                    rows[to + 2] = pixels[from + 2];
                } else {
                    rows[to] = (byte) (pixels[from] - pixels[from - up]);
                    rows[to + 1] = (byte) (pixels[from + 1] - pixels[from - up + 1]);
                    rows[to + 2] = (byte) (pixels[from + 2] - pixels[from - up + 2]);
                }
            }
        }
        Deflater deflater = new Deflater(1);
        deflater.setInput(rows);
        deflater.finish();
        ByteArrayOutputStream data = new ByteArrayOutputStream(1 << 20);
        byte[] some = new byte[1 << 16];
        while (!deflater.finished()) data.write(some, 0, deflater.deflate(some));
        deflater.end();

        ByteArrayOutputStream png = new ByteArrayOutputStream(data.size() + 100);
        png.write(new byte[] {(byte) 0x89, 'P', 'N', 'G', '\r', '\n', 0x1a, '\n'});
        ByteBuffer header = ByteBuffer.allocate(13).putInt(width).putInt(height);
        header.put(new byte[] {8, 2, 0, 0, 0}); // 8 bits for each of red, green and blue.
        chunk(png, "IHDR", header.array());
        chunk(png, "IDAT", data.toByteArray());
        chunk(png, "IEND", new byte[0]);
        return png.toByteArray();
    }

    static void chunk(ByteArrayOutputStream png, String name, byte[] data) throws IOException {
        byte[] type = name.getBytes(StandardCharsets.US_ASCII);
        CRC32 crc = new CRC32();
        crc.update(type);
        crc.update(data);
        png.write(ByteBuffer.allocate(4).putInt(data.length).array());
        png.write(type);
        png.write(data);
        png.write(ByteBuffer.allocate(4).putInt((int) crc.getValue()).array());
    }
}
