// Copyright 2019-2023 Tauri Programme within The Commons Conservancy
// SPDX-License-Identifier: Apache-2.0
// SPDX-License-Identifier: MIT
//
// The camera code and the permission flow come from `BarcodeScannerPlugin.kt`
// of `tauri-plugin-barcode-scanner` 2.5.3 (Apache-2.0 or MIT, at your option;
// https://github.com/tauri-apps/plugins-workspace). Changed for AI Chatrooms
// (#647, 31 December 2026): the decode of each frame uses ZXing core and not
// ML Kit, the scan reads QR codes only and covers the whole screen, a cancel
// or a new scan stops a camera that has not started yet, the frames go to a
// thread of their own, and the commands that the app does not use are gone
// (vibrate, openAppSettings, the windowed mode, the front camera, the other
// formats and the overlay). scripts/notices/vendored.json names this file.

package dev.aichatrooms.scan

import android.Manifest
import android.app.Activity
import android.content.pm.PackageManager
import android.graphics.ImageFormat
import android.util.Size
import android.view.ViewGroup
import android.webkit.WebView
import android.widget.FrameLayout
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.ImageProxy
import androidx.camera.core.Preview
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.view.PreviewView
import androidx.core.content.ContextCompat
import androidx.lifecycle.LifecycleOwner
import app.tauri.Logger
import app.tauri.PermissionState
import app.tauri.annotation.Command
import app.tauri.annotation.Permission
import app.tauri.annotation.PermissionCallback
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference

private const val CAMERA = "camera"

/**
 * The camera scan of the pairing code on Android (docs/design-phone.md,
 * section 8.1; #647). Only the Rust of the phone calls it
 * (`mobile/src-tauri/src/camera.rs`); the webview gets no permission of it
 * (section 19.4).
 *
 * The commands and their answers are those of the class of the barcode
 * plugin that this class replaces: `checkPermissions` (from the `Plugin`
 * class of Tauri), `requestPermissions` (`camera`: "granted" or
 * "denied"), `scan` (`content`: the text of the code) and `cancel`. The Rust of the phone keeps the rules of a scan
 * (`mobile/src-tauri/src/scan.rs`): one at a time, the time limit, and the
 * end when the app goes away or the user goes back.
 *
 * The camera shows over the whole screen (a CameraX preview over the
 * webview). Each frame goes to a thread of its own, where [QrDecoder] reads
 * its Y plane. The first code ends the scan. No log line holds the text of
 * a code (section 19.4).
 */
@TauriPlugin(
    permissions = [
        Permission(strings = [Manifest.permission.CAMERA], alias = CAMERA)
    ]
)
class ScanPlugin(private val activity: Activity) : Plugin(activity) {
    private var webView: WebView? = null

    // The open `scan` call. Each thread takes it with getAndSet, so only one
    // answer goes to it.
    private val pending = AtomicReference<Invoke?>(null)

    // The number of the camera session. A cancel and each new scan raise it,
    // so a camera that starts late, or a frame of an old session, does
    // nothing.
    private val session = AtomicInteger(0)

    // Only on the UI thread.
    private var previewView: PreviewView? = null
    private var cameraProvider: ProcessCameraProvider? = null

    private var permissionAnswer: JSObject? = null

    // The decode runs on this thread, so the UI thread stays free.
    private val frames: ExecutorService = Executors.newSingleThreadExecutor()
    private val decoder = QrDecoder()

    override fun load(webView: WebView) {
        super.load(webView)
        this.webView = webView
    }

    @Command
    override fun requestPermissions(invoke: Invoke) {
        val answer = JSObject()
        if (getPermissionState(CAMERA) == PermissionState.GRANTED) {
            answer.put(CAMERA, PermissionState.GRANTED.toString())
            invoke.resolve(answer)
            return
        }
        permissionAnswer = answer
        requestPermissionForAlias(CAMERA, invoke, "cameraPermissionCallback")
    }

    @PermissionCallback
    fun cameraPermissionCallback(invoke: Invoke) {
        val answer = permissionAnswer ?: JSObject()
        permissionAnswer = null
        val granted = getPermissionState(CAMERA) == PermissionState.GRANTED
        answer.put(CAMERA, (if (granted) PermissionState.GRANTED else PermissionState.DENIED).toString())
        invoke.resolve(answer)
    }

    @Command
    fun scan(invoke: Invoke) {
        // The Rust of the phone runs one scan at a time. A second call still
        // gets an answer for the first one, never silence.
        pending.getAndSet(invoke)?.reject("replaced")
        val mine = session.incrementAndGet()
        when {
            !activity.packageManager.hasSystemFeature(PackageManager.FEATURE_CAMERA_ANY) ->
                fail(invoke, "no camera")
            getPermissionState(CAMERA) != PermissionState.GRANTED ->
                fail(invoke, "no permission to use the camera")
            else -> activity.runOnUiThread { start(invoke, mine) }
        }
    }

    @Command
    fun cancel(invoke: Invoke) {
        pending.getAndSet(null)?.reject("cancelled")
        session.incrementAndGet()
        activity.runOnUiThread { stop() }
        invoke.resolve()
    }

    /** Rejects `invoke` when it is still the open scan, and closes the camera. */
    private fun fail(invoke: Invoke, reason: String) {
        if (pending.compareAndSet(invoke, null)) {
            invoke.reject(reason)
        }
        activity.runOnUiThread { stop() }
    }

    /** On the UI thread: shows the preview and starts the camera for session `mine`. */
    private fun start(invoke: Invoke, mine: Int) {
        stop()
        if (session.get() != mine) {
            return
        }
        val parent = webView?.parent as? ViewGroup
        if (parent == null) {
            fail(invoke, "the window has no view for the camera")
            return
        }
        val view = PreviewView(activity)
        view.layoutParams = FrameLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            ViewGroup.LayoutParams.MATCH_PARENT,
        )
        parent.addView(view)
        previewView = view
        val future = ProcessCameraProvider.getInstance(activity)
        future.addListener(
            {
                // A cancel or a new scan came while the camera got ready.
                if (session.get() != mine) {
                    return@addListener
                }
                try {
                    val provider = future.get()
                    cameraProvider = provider
                    bind(provider, view, mine)
                } catch (e: Exception) {
                    Logger.error("phone: the camera did not start: ${e.javaClass.simpleName}")
                    fail(invoke, "the camera did not start")
                }
            },
            ContextCompat.getMainExecutor(activity),
        )
    }

    /** On the UI thread: binds the preview and the analysis of the frames. */
    @Suppress("DEPRECATION")
    private fun bind(provider: ProcessCameraProvider, view: PreviewView, mine: Int) {
        val preview = Preview.Builder().build()
        preview.setSurfaceProvider(view.surfaceProvider)
        val analysis = ImageAnalysis.Builder()
            .setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST)
            .setTargetResolution(Size(1280, 720))
            .build()
        analysis.setAnalyzer(frames) { image -> analyze(image, mine) }
        provider.unbindAll()
        provider.bindToLifecycle(
            activity as LifecycleOwner,
            CameraSelector.DEFAULT_BACK_CAMERA,
            preview,
            analysis,
        )
    }

    /** On the thread of the frames: reads one frame of session `mine`. */
    private fun analyze(image: ImageProxy, mine: Int) {
        try {
            if (session.get() != mine || pending.get() == null) {
                return
            }
            if (image.format != ImageFormat.YUV_420_888) {
                return
            }
            val plane = image.planes[0]
            if (plane.pixelStride != 1) {
                return
            }
            val text = decoder.decode(plane.buffer, image.width, image.height, plane.rowStride) ?: return
            if (session.get() != mine) {
                return
            }
            val invoke = pending.getAndSet(null) ?: return
            val answer = JSObject()
            answer.put("content", text)
            answer.put("format", "QR_CODE")
            activity.runOnUiThread {
                stop()
                invoke.resolve(answer)
            }
        } catch (e: Exception) {
            // The class name only: the message could hold data of the frame.
            Logger.error("phone: a frame of the camera was not read: ${e.javaClass.simpleName}")
        } finally {
            image.close()
        }
    }

    /** On the UI thread: closes the camera and removes the preview. */
    private fun stop() {
        cameraProvider?.unbindAll()
        cameraProvider = null
        previewView?.let { view -> (view.parent as? ViewGroup)?.removeView(view) }
        previewView = null
    }
}
