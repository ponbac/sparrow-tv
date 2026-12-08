package xyz.ponbac.sparrow.shield;

import static org.junit.Assert.assertArrayEquals;
import static org.junit.Assert.assertEquals;

import org.junit.Test;

public final class HostPressesTest {
    private static final int CENTER = 23;
    private static final int MENU = 82;
    private static final HostPresses.Step NONE = new HostPresses.Step(null, false);
    private static final HostPresses.Step ENDED_THE_HOSTS = new HostPresses.Step(null, true);

    @Test
    public void aRepeatAndTheUpFollowTheirOwnPress() {
        HostPresses presses = new HostPresses();
        presses.begin(CENTER, 100, 0, true);
        HostPresses.Step repeat = presses.follow(CENTER, true, false, 100);
        assertEquals(new HostPresses.Step(new HostPresses.Press(100, true), false), repeat);
        HostPresses.Step up = presses.follow(CENTER, false, true, 100);
        assertEquals("its own Up ends it uncanceled", repeat, up);
        assertEquals("the Up ended it", NONE, presses.follow(CENTER, false, true, 100));
    }

    @Test
    public void anUpWithAnotherDownTimeContinuesNoPress() {
        HostPresses presses = new HostPresses();
        presses.begin(CENTER, 100, 0, true);
        assertEquals(ENDED_THE_HOSTS, presses.follow(CENTER, false, true, 200));
        assertEquals("and it ended the press", NONE, presses.follow(CENTER, false, true, 100));
    }

    @Test
    public void aRepeatOfAnotherPressEndsTheHostsPressAndStartsNone() {
        HostPresses presses = new HostPresses();
        presses.begin(CENTER, 100, 0, true);
        assertEquals(ENDED_THE_HOSTS, presses.follow(CENTER, true, false, 200));
        presses.begin(CENTER, 200, 1, true);
        assertEquals("the host is told once", NONE, presses.follow(CENTER, true, false, 200));

        presses.begin(MENU, 300, 0, false);
        assertEquals("a press not the host's", NONE, presses.follow(MENU, true, false, 400));
    }

    @Test
    public void aRepeatWithNoPressKnownStartsNone() {
        HostPresses presses = new HostPresses();
        assertEquals(NONE, presses.follow(CENTER, true, false, 300));
        presses.begin(CENTER, 300, 1, true);
        assertEquals(NONE, presses.follow(CENTER, false, true, 300));
        assertArrayEquals(new int[0], presses.cancel());
    }

    @Test
    public void cancelingEndsEveryPressAndNamesTheHostsOnes() {
        HostPresses presses = new HostPresses();
        presses.begin(CENTER, 100, 0, true);
        presses.begin(MENU, 110, 0, false);
        assertArrayEquals(new int[] {CENTER}, presses.cancel());
        assertEquals("its Up is no press", NONE, presses.follow(CENTER, false, true, 100));
        assertEquals(NONE, presses.follow(MENU, false, true, 110));
        assertArrayEquals(new int[0], presses.cancel());
    }
}
