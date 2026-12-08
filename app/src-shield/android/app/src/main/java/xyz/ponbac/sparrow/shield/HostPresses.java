package xyz.ponbac.sparrow.shield;

import java.util.HashMap;
import java.util.Map;

/**
 * The keys the Activity routed, each from its first Down to its Up, so a
 * repeat and an Up take the route their press took, and an Up whose Down
 * was never seen here, or was canceled, is not taken for a press.
 */
final class HostPresses {
    record Press(long downTime, boolean routeToHost) {}

    private final Map<Integer, Press> presses = new HashMap<>();

    /**
     * The press a key event continues, or null. Every Up, and a Down that
     * continues no press, ends the key's press.
     */
    Press follow(int code, boolean down, boolean up, long downTime) {
        Press press = presses.get(code);
        boolean continues = press != null && press.downTime() == downTime;
        if (up || (down && !continues)) {
            presses.remove(code);
        }
        return continues ? press : null;
    }

    /** A first Down starts a press. A repeat with no press known starts none. */
    void begin(int code, long downTime, int repeatCount, boolean routeToHost) {
        if (repeatCount == 0) {
            presses.put(code, new Press(downTime, routeToHost));
        }
    }

    /**
     * Forgets every press. Returns the keys of those routed to the host,
     * which must be told they ended canceled.
     */
    int[] cancel() {
        int[] host = presses.entrySet().stream()
                .filter(entry -> entry.getValue().routeToHost())
                .mapToInt(Map.Entry::getKey)
                .toArray();
        presses.clear();
        return host;
    }
}
