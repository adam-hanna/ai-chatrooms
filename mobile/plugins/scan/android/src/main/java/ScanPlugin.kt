// Copyright 2019-2023 Tauri Programme within The Commons Conservancy
// SPDX-License-Identifier: Apache-2.0
// SPDX-License-Identifier: MIT
//
// The camera code and the permission flow come from `BarcodeScannerPlugin.kt`
// of `tauri-plugin-barcode-scanner` 2.5.3 (Apache-2.0 or MIT, at your option;
// https://github.com/tauri-apps/plugins-workspace). Changed for AI Chatrooms
// (#647, 31 December 2026): the decode of each frame uses ZXing core and not
// ML Kit, the scan reads QR codes only and covers the whole screen, a cancel
// or a new scan stops a camera that has not started yet, each frame and each
// stop belongs to one scan, only a printable ASCII text goes to the app, the
// copy of a frame is cleared, the frames go to a thread of their own, and the
// commands that the app does not use are gone (vibrate, openAppSettings, the
// windowed mode, the front camera, the other formats and the overlay).
// scripts/notices/vendored.json names this file.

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
 * its Y plane. The first code ends the scan, as on iOS: a code that is not a
 * pairing code goes to the app, which says so. Only a printable ASCII text
 * goes to the app ([QrDecoder.answerText]). No log line holds the text of a
 * code (section 19.4).
 *
 * Each scan has its own number. A frame answers only the open scan of its
 * number, and a stop that a frame or a cancel posts closes the camera only
 * while no newer scan started, so nothing of an old scan reaches the next
 * one.
 */
@TauriPlugin(
    permissions = [
        Permission(strings = [Manifest.permission.CAMERA], alias = CAMERA)
    ]
)
class ScanPlugin(private val activity: Activity) : Plugin(activity) {
    private var webView: WebView? = null

    /** One `scan` call and the number of its camera session. */
    private class Scan(val id: Int, val invoke: Invoke)

    // The open scan. A thread answers it only after it took this object with
    // compareAndSet (or getAndSet), so only one answer goes to it, and only
    // to the scan of its own number.
    private val open = AtomicReference<Scan?>(null)

    // The number of the camera session. A cancel and each new scan raise it,
    // so a camera that starts late, a frame of an old session or the posted
    // stop of an old scan does nothing.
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
        val scan = Scan(session.incrementAndGet(), invoke)
        open.getAndSet(scan)?.invoke?.reject("replaced")
        when {
            !activity.packageManager.hasSystemFeature(PackageManager.FEATURE_CAMERA_ANY) ->
                fail(scan, "no camera")
            getPermissionState(CAMERA) != PermissionState.GRANTED ->
                fail(scan, "no permission to use the camera")
            else -> activity.runOnUiThread { start(scan) }
        }
    }

    @Command
    fun cancel(invoke: Invoke) {
        open.getAndSet(null)?.invoke?.reject("cancelled")
        stopUnlessNewer(session.incrementAndGet())
        invoke.resolve()
    }

    /** Rejects `scan` when it is still the open scan, and closes its camera. */
    private fun fail(scan: Scan, reason: String) {
        if (open.compareAndSet(scan, null)) {
            scan.invoke.reject(reason)
        }
        stopUnlessNewer(scan.id)
    }

    /** Closes the camera on the UI thread, unless a scan newer than `mine` started. */
    private fun stopUnlessNewer(mine: Int) {
        activity.runOnUiThread {
            if (session.get() == mine) {
                stop()
            }
        }
    }

    /** On the UI thread: shows the preview and starts the camera for `scan`. */
    private fun start(scan: Scan) {
        stop()
        val mine = scan.id
        if (session.get() != mine) {
            return
        }
        val parent = webView?.parent as? ViewGroup
        if (parent == null) {
            fail(scan, "the window has no view for the camera")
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
                    fail(scan, "the camera did not start")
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
            if (open.get()?.id != mine) {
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
            // Only the open scan of this frame's own number gets the answer.
            val scan = open.get()
            if (scan == null || scan.id != mine || !open.compareAndSet(scan, null)) {
                return
            }
            decoder.clear()
            val answer = JSObject()
            answer.put("content", QrDecoder.answerText(text))
            answer.put("format", "QR_CODE")
            activity.runOnUiThread {
                if (session.get() == mine) {
                    stop()
                }
                scan.invoke.resolve(answer)
            }
        } catch (e: Exception) {
            // The class name only: the message could hold data of the frame.
            Logger.error("phone: a frame of the camera was not read: ${e.javaClass.simpleName}")
        } finally {
            image.close()
        }
    }

    /**
     * On the UI thread: closes the camera and removes the preview. The copy
     * of the last frame is cleared on the thread of the frames, after the
     * frame that it may still read.
     */
    private fun stop() {
        cameraProvider?.unbindAll()
        cameraProvider = null
        previewView?.let { view -> (view.parent as? ViewGroup)?.removeView(view) }
        previewView = null
        frames.execute { decoder.clear() }
    }
}
