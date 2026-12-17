package xyz.ponbac.sparrow.shield;

import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;
import static xyz.ponbac.sparrow.shield.CentreKey.isCanceledRelease;

import android.view.KeyEvent;
import org.junit.Test;

public final class CentreKeyTest {
    @Test
    public void only_a_canceled_release_of_ok_is_kept_from_the_guide() {
        int[] centre = {KeyEvent.KEYCODE_DPAD_CENTER, KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_NUMPAD_ENTER};
        for (int code : centre) {
            assertTrue(isCanceledRelease(KeyEvent.ACTION_UP, code, true));
            assertFalse(isCanceledRelease(KeyEvent.ACTION_UP, code, false));
            assertFalse(isCanceledRelease(KeyEvent.ACTION_DOWN, code, true));
        }
        assertFalse(isCanceledRelease(KeyEvent.ACTION_UP, KeyEvent.KEYCODE_DPAD_RIGHT, true));
    }
}
