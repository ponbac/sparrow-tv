package xyz.ponbac.sparrow.shield;

import static org.junit.Assert.assertArrayEquals;
import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public final class HostPressesTest {
    private static final int CENTER = 23;
    private static final int MENU = 82;

    @Test
    public void aRepeatAndTheUpFollowTheirOwnPress() {
        HostPresses presses = new HostPresses();
        presses.begin(CENTER, 100, 0, true);
        HostPresses.Press repeat = presses.follow(CENTER, true, false, 100);
        assertEquals(new HostPresses.Press(100, true), repeat);
        assertTrue(presses.follow(CENTER, false, true, 100).routeToHost());
        assertNull("the Up ended it", presses.follow(CENTER, false, true, 100));
    }

    @Test
    public void anUpWithAnotherDownTimeContinuesNoPress() {
        HostPresses presses = new HostPresses();
        presses.begin(CENTER, 100, 0, true);
        assertNull(presses.follow(CENTER, false, true, 200));
        assertNull("and it ended the press", presses.follow(CENTER, false, true, 100));
    }

    @Test
    public void aRepeatWithNoPressKnownStartsNone() {
        HostPresses presses = new HostPresses();
        assertNull(presses.follow(CENTER, true, false, 300));
        presses.begin(CENTER, 300, 1, true);
        assertNull(presses.follow(CENTER, false, true, 300));
        assertArrayEquals(new int[0], presses.cancel());
    }

    @Test
    public void cancelingEndsEveryPressAndNamesTheHostsOnes() {
        HostPresses presses = new HostPresses();
        presses.begin(CENTER, 100, 0, true);
        presses.begin(MENU, 110, 0, false);
        assertArrayEquals(new int[] {CENTER}, presses.cancel());
        assertNull("its Up is no press", presses.follow(CENTER, false, true, 100));
        assertNull(presses.follow(MENU, false, true, 110));
        assertArrayEquals(new int[0], presses.cancel());
    }
}
