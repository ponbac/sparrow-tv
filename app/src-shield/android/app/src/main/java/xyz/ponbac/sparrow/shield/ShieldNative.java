package xyz.ponbac.sparrow.shield;

final class ShieldNative {
    private static volatile boolean loaded;

    private ShieldNative() {}

    static void ensureLoaded() {
        if (!loaded) {
            synchronized (ShieldNative.class) {
                if (!loaded) {
                    System.loadLibrary("sparrow_shield");
                    loaded = true;
                }
            }
        }
    }
}
