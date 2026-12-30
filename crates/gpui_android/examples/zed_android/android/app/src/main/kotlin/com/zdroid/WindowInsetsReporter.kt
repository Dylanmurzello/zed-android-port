package com.zdroid

import android.util.Log
import android.view.RoundedCorner
import android.view.View
import androidx.core.graphics.Insets
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsAnimationCompat
import androidx.core.view.WindowInsetsCompat

/// Reports one window's insets to Rust through
/// [NativeBridge.nativeOnWindowInsetsChanged], which lays gpui out above the
/// part of the window the on-screen keyboard covers. Edge-to-edge windows
/// don't get `adjustResize`, so Rust does what it does for native views.
/// While the keyboard slides, this reports every frame of the animation, so
/// gpui's layout follows the keyboard's top edge.
///
/// [keyboardAccessoryHeight] is the height of a view the Activity floats on
/// the keyboard's top edge (`MainActivity`'s programming extras row), or 0
/// while none is shown; it counts as covered too. Call [refresh] when it
/// changes. [onImeBottomChanged] gets the keyboard's height whenever it
/// changes, every frame while it slides, to move such a view with it.
///
/// [inMultiWindowMode] is the Activity's `isInMultiWindowMode`, reported with
/// the insets as whether the window is full screen; call [refresh] from
/// `onMultiWindowModeChanged`. Every Zdroid window asks to hide the system bars
/// (`enterEdgeToEdge`), and Android's multi-window guide says an app in
/// multi-window mode can't hide the status bar, so a window is full screen
/// exactly when it isn't in that mode. The insets' own `isVisible`, the check
/// Android's immersive mode guide shows, counted One UI's navigation bar as
/// visible in the main window while Zdroid's Settings window had focus, though
/// its frame was empty and nothing was drawn.
class WindowInsetsReporter(
    private val windowId: Long,
    private val keyboardAccessoryHeight: () -> Int = { 0 },
    private val onImeBottomChanged: (Int) -> Unit = {},
    private val inMultiWindowMode: () -> Boolean = { false },
) {
    /// The keyboard's bottom inset, in physical pixels.
    var imeBottom: Int = 0
        private set

    /// How far the keyboard and the view on it reach up from the window's
    /// bottom edge, as last reported, in physical pixels.
    var obscuredBottom: Int = 0
        private set

    private var safeArea: Insets = Insets.NONE
    private var systemBarTop: Int = 0
    private var cornerTopLeft: Int = 0
    private var cornerTopRight: Int = 0
    private var cornerBottomRight: Int = 0
    private var cornerBottomLeft: Int = 0
    private var topCutoutLeft: Int = 0
    private var topCutoutTop: Int = 0
    private var topCutoutRight: Int = 0
    private var topCutoutBottom: Int = 0
    private var multiWindow = false
    private var lastReported: IntArray? = null

    /// Set while a keyboard animation is prepared or running. Android
    /// dispatches the animation's end state to insets listeners before
    /// it starts, so the listener then keeps the last keyboard height and
    /// [WindowInsetsAnimationCompat.Callback.onProgress] reports the
    /// frames in between.
    private var imeAnimationPending = false
    private var animationFrames = 0

    /// Follows the keyboard's animations on [view], which must also pass
    /// its insets listener's insets to [onApplyWindowInsets].
    fun install(view: View) {
        val callback = object : WindowInsetsAnimationCompat.Callback(
            WindowInsetsAnimationCompat.Callback.DISPATCH_MODE_CONTINUE_ON_SUBTREE
        ) {
            override fun onPrepare(animation: WindowInsetsAnimationCompat) {
                if (animation.typeMask and IME != 0) imeAnimationPending = true
            }

            override fun onProgress(
                insets: WindowInsetsCompat,
                runningAnimations: MutableList<WindowInsetsAnimationCompat>,
            ): WindowInsetsCompat {
                if (runningAnimations.any { it.typeMask and IME != 0 }) {
                    animationFrames++
                    update(insets, insets.getInsets(IME).bottom)
                }
                return insets
            }

            override fun onEnd(animation: WindowInsetsAnimationCompat) {
                if (animation.typeMask and IME == 0) return
                imeAnimationPending = false
                val insets = ViewCompat.getRootWindowInsets(view) ?: return
                update(insets, insets.getInsets(IME).bottom)
                Log.i(
                    TAG,
                    "w=$windowId keyboard animation ended after $animationFrames frames: " +
                        describe(),
                )
                animationFrames = 0
            }
        }
        ViewCompat.setWindowInsetsAnimationCallback(view, callback)
    }

    /// Reports the insets an insets listener received.
    fun onApplyWindowInsets(insets: WindowInsetsCompat) {
        val ime = if (imeAnimationPending) imeBottom else insets.getInsets(IME).bottom
        if (update(insets, ime)) {
            Log.i(TAG, "w=$windowId insets: ${describe()}")
        }
    }

    /// Reports again after [keyboardAccessoryHeight] or the Activity's
    /// multi-window mode changed.
    fun refresh() {
        // Nothing to correct before the first insets arrive.
        if (lastReported == null) return
        if (report()) {
            Log.i(TAG, "w=$windowId refreshed after a keyboard accessory or multi-window change: ${describe()}")
        }
    }

    /// Returns whether the reported insets changed.
    private fun update(insets: WindowInsetsCompat, ime: Int): Boolean {
        safeArea = insets.getInsets(SAFE_AREA)
        systemBarTop = insets.getInsets(SYSTEM_BARS).top
        val platformInsets = insets.toWindowInsets()
        cornerTopLeft = platformInsets?.getRoundedCorner(RoundedCorner.POSITION_TOP_LEFT)?.radius ?: 0
        cornerTopRight = platformInsets?.getRoundedCorner(RoundedCorner.POSITION_TOP_RIGHT)?.radius ?: 0
        cornerBottomRight = platformInsets?.getRoundedCorner(RoundedCorner.POSITION_BOTTOM_RIGHT)?.radius ?: 0
        cornerBottomLeft = platformInsets?.getRoundedCorner(RoundedCorner.POSITION_BOTTOM_LEFT)?.radius ?: 0
        val topCutout = platformInsets?.displayCutout?.boundingRectTop
        topCutoutLeft = topCutout?.left ?: 0
        topCutoutTop = topCutout?.top ?: 0
        topCutoutRight = topCutout?.right ?: 0
        topCutoutBottom = topCutout?.bottom ?: 0
        if (ime != imeBottom) {
            imeBottom = ime
            onImeBottomChanged(ime)
        }
        return report()
    }

    private fun report(): Boolean {
        val obscured = imeBottom + keyboardAccessoryHeight()
        multiWindow = inMultiWindowMode()
        val values = intArrayOf(
            safeArea.left,
            safeArea.top,
            safeArea.right,
            safeArea.bottom,
            obscured,
            if (multiWindow) 1 else 0,
            systemBarTop,
            cornerTopLeft,
            cornerTopRight,
            cornerBottomRight,
            cornerBottomLeft,
            topCutoutLeft,
            topCutoutTop,
            topCutoutRight,
            topCutoutBottom,
        )
        if (values.contentEquals(lastReported)) return false
        lastReported = values
        obscuredBottom = obscured
        NativeBridge.nativeOnWindowInsetsChanged(
            windowId,
            safeArea.left,
            safeArea.top,
            safeArea.right,
            safeArea.bottom,
            obscured,
            multiWindow,
            systemBarTop,
            cornerTopLeft,
            cornerTopRight,
            cornerBottomRight,
            cornerBottomLeft,
            topCutoutLeft,
            topCutoutTop,
            topCutoutRight,
            topCutoutBottom,
        )
        return true
    }

    private fun describe(): String =
        "safe area (left, top, right, bottom)=(${safeArea.left}, ${safeArea.top}, " +
            "${safeArea.right}, ${safeArea.bottom}) sysTop=$systemBarTop " +
            "corners=($cornerTopLeft, $cornerTopRight, $cornerBottomRight, $cornerBottomLeft) " +
            "topCutout=($topCutoutLeft, $topCutoutTop, $topCutoutRight, $topCutoutBottom) " +
            "ime bottom=$imeBottom obscured bottom=$obscuredBottom multi-window=$multiWindow"

    private companion object {
        const val TAG = "zdroid_insets"
        val IME = WindowInsetsCompat.Type.ime()
        val SYSTEM_BARS = WindowInsetsCompat.Type.systemBars()
        val SAFE_AREA =
            WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout()
    }
}
