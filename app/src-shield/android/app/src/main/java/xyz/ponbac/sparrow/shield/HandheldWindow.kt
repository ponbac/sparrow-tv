package xyz.ponbac.sparrow.shield

import android.graphics.Color
import android.view.WindowManager
import android.widget.FrameLayout
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat

/** System bars and immersive mode belong to the handheld Guide window. */
internal class HandheldWindow(
  activity: ShieldActivity,
  root: FrameLayout,
) {
  private val bars = WindowCompat.getInsetsController(activity.window, root)

  init {
    configureWindow(activity)
    root.setBackgroundResource(R.color.guide_ink)
  }

  @Suppress("DEPRECATION")
  private fun configureWindow(activity: ShieldActivity) {
    val window = activity.window
    window.clearFlags(WindowManager.LayoutParams.FLAG_FULLSCREEN)
    WindowCompat.setDecorFitsSystemWindows(window, false)
    window.statusBarColor = Color.TRANSPARENT
    window.navigationBarColor = Color.TRANSPARENT
    bars.isAppearanceLightStatusBars = false
    bars.isAppearanceLightNavigationBars = false
    bars.systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
  }

  fun setImmersive(immersive: Boolean) {
    val types = WindowInsetsCompat.Type.systemBars()
    if (immersive) bars.hide(types) else bars.show(types)
  }
}
