package dev.aichatrooms.insets

import android.app.Activity
import android.util.Log
import android.view.View
import android.webkit.WebView
import androidx.appcompat.app.AppCompatActivity
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Plugin

/**
 * The insets of the window of the phone app (docs/design-phone.md, section
 * 14.1). The app draws edge to edge on each Android version, so Android
 * does not move or resize the webview for the system bars, the display
 * cutout or the keyboard. This listener gets each change of the insets of
 * the content view and sets them as its padding: the webview is never under
 * a bar, the cutout or the keyboard. It consumes the insets, so the page
 * gets none and adds no space of its own (`data-insets="native"`).
 *
 * No command: the webview can call nothing of this plugin.
 */
@TauriPlugin
class InsetsPlugin(private val activity: Activity) : Plugin(activity) {
    private var last: List<Int>? = null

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

    private companion object {
        const val TAG = "aichatrooms"
    }
}
