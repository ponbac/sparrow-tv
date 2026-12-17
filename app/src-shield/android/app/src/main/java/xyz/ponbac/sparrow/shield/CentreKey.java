package xyz.ponbac.sparrow.shield;

import android.view.KeyEvent;

/** OK of a remote, by each key code that Rune reads as Enter. */
final class CentreKey {
    private CentreKey() {
    }

    /** Whether Android ended the press itself, as when a system window took the keys. */
    static boolean isCanceledRelease(int action, int keyCode, boolean canceled) {
        return canceled && action == KeyEvent.ACTION_UP && switch (keyCode) {
            case KeyEvent.KEYCODE_DPAD_CENTER, KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_NUMPAD_ENTER -> true;
            default -> false;
        };
    }
}
