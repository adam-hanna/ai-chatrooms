package dev.aichatrooms.insets

import android.app.Activity
import android.content.ComponentCallbacks
import android.content.res.Configuration
import android.graphics.Color
import android.util.Log
import android.view.View
import android.webkit.WebView
import androidx.appcompat.app.AppCompatActivity
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Plugin
import java.lang.ref.WeakReference

/**
 * The insets of the window of the phone app (docs/design-phone.md, section
 * 14.1). The app draws edge to edge on each Android version, so Android
 * does not move or resize the webview for the system bars, the display
 * cutout or the keyboard. This listener gets each change of the insets of
 * the content view and sets them as its padding: the webview is never under
 * a bar, the cutout or the keyboard. It consumes the insets, so the page
 * gets none and adds no space of its own (`data-insets="native"`).
 *
 * The bars show the background of the content view. It gets the background
 * colour of the page (`--color-bg` in `src/styles.css`) for the light or the
 * dark mode of the phone, and the icons of the bars get the contrast for it,
 * at each return to the front and at each change of the mode.
 *
 * No command: the webview can call nothing of this plugin.
 */
@TauriPlugin
class InsetsPlugin(private val activity: Activity) : Plugin(activity) {
    private var last: List<Int>? = null
    private var current = WeakReference<Activity>(null)
    private var watching = false

    override fun load(webView: WebView) {
        val owner = webView.context as? Activity ?: activity
        owner.runOnUiThread { listen(owner) }
    }

    // Android can make the activity again (for example after a change of
    // the navigation bar), and Tauri loads a plugin only one time. So each
    // return to the front sets the listener on the content view of the
    // activity of now. A second call on the same view only puts the
    // listener there again.
    override fun onResume(activity: AppCompatActivity) {
        listen(activity)
    }

    private fun listen(activity: Activity) {
        val content = activity.findViewById<View>(android.R.id.content)
        if (content == null) {
            Log.w(TAG, "phone: the window has no content view: the padding of the system bars was not set")
            return
        }
        current = WeakReference(activity)
        paint(activity, activity.resources.configuration)
        if (!watching) {
            watching = true
            // The manifest has `uiMode` in `configChanges`, so a change of
            // the mode does not make the activity again.
            activity.application.registerComponentCallbacks(object : ComponentCallbacks {
                override fun onConfigurationChanged(config: Configuration) {
                    current.get()?.let { paint(it, config) }
                }

                override fun onLowMemory() {}
            })
        }
        ViewCompat.setOnApplyWindowInsetsListener(content) { view, insets ->
            val bars = insets.getInsets(
                WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout(),
            )
            val ime = insets.getInsets(WindowInsetsCompat.Type.ime())
            // The keyboard inset counts from the bottom of the window, so it
            // already holds the navigation bar under it.
            val bottom = maxOf(bars.bottom, ime.bottom)
            view.setPadding(bars.left, bars.top, bars.right, bottom)
            val now = listOf(bars.left, bars.top, bars.right, bottom, ime.bottom)
            if (now != last) {
                last = now
                // Pixels of the screen only. The Android run of mobile.yml
                // reads this line.
                Log.i(
                    TAG,
                    "phone: the padding of the system bars is set left=${bars.left} top=${bars.top} " +
                        "right=${bars.right} bottom=$bottom ime=${ime.bottom}",
                )
            }
            WindowInsetsCompat.CONSUMED
        }
        ViewCompat.requestApplyInsets(content)
    }

    private fun paint(activity: Activity, config: Configuration) {
        val content = activity.findViewById<View>(android.R.id.content) ?: return
        val night = (config.uiMode and Configuration.UI_MODE_NIGHT_MASK) == Configuration.UI_MODE_NIGHT_YES
        content.setBackgroundColor(if (night) DARK else LIGHT)
        WindowCompat.getInsetsController(activity.window, content).apply {
            isAppearanceLightStatusBars = !night
            isAppearanceLightNavigationBars = !night
        }
    }

    private companion object {
        const val TAG = "aichatrooms"

        // `--color-bg` of `src/styles.css`, light and dark.
        val LIGHT = Color.rgb(0xf7, 0xf7, 0xf8)
        val DARK = Color.rgb(0x16, 0x18, 0x1d)
    }
}
