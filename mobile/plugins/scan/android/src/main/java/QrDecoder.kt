package dev.aichatrooms.scan

import com.google.zxing.BinaryBitmap
import com.google.zxing.LuminanceSource
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.ReaderException
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeReader
import java.nio.ByteBuffer

/**
 * Reads a QR code in a camera frame with ZXing core (docs/design-phone.md,
 * section 8.1; #647). Plain JVM code with no Android class, so that the
 * decode test of `src/test/` runs with no phone.
 *
 * The input is the luminance plane (Y) of a frame of the format
 * YUV_420_888. Its pixel stride is 1, and its row stride can be larger than
 * the width (the camera pads each row). The decoder reads `width` bytes of
 * each row and never the padding.
 *
 * The decoder does not turn the frame for the rotation of the camera: the
 * detector of ZXing finds the three finder patterns of a QR code in each
 * orientation (the test reads a code at 0, 90, 180 and 270 degrees). The
 * desktop app draws the code dark on a light square in each theme
 * (`src/features/remote/remote.css`), but a colour inversion of the whole
 * screen of the computer (a setting of the OS) makes it light on dark. So
 * each [INVERTED_EVERY]th frame with no code is also read inverted: a second
 * pass on each frame would make each frame with no code twice as slow.
 *
 * The frame of a pairing code holds its secret. The copy of a frame lives
 * only for its decode: [decode] fills it with zeros before it returns, and
 * [clear] releases the buffer at the end of a scan.
 *
 * One instance for one thread: it keeps a buffer and a reader.
 */
class QrDecoder {
    private val reader = QRCodeReader()
    private var bytes = ByteArray(0)
    private var misses = 0

    /** The copy buffer, for the test: all zeros after each [decode]. */
    internal val buffer: ByteArray
        get() = bytes

    /**
     * The text of the QR code in the Y plane `plane`, or `null` when the
     * frame holds no code that ZXing can read. `plane` is read from index 0;
     * its position does not change. The last row can hold only `width`
     * bytes.
     */
    fun decode(plane: ByteBuffer, width: Int, height: Int, rowStride: Int): String? {
        require(width > 0 && height > 0) { "a frame of $width x $height" }
        require(rowStride >= width) { "the row stride $rowStride is less than the width $width" }
        val size = rowStride * height
        val last = rowStride * (height - 1) + width
        val source = plane.duplicate()
        source.rewind()
        require(source.remaining() >= last) {
            "the plane has ${source.remaining()} bytes, less than $last"
        }
        if (bytes.size != size) {
            bytes = ByteArray(size)
        }
        source.get(bytes, 0, minOf(source.remaining(), size))
        try {
            return decodeLuminance(bytes, rowStride, height, width, height)
        } finally {
            bytes.fill(0)
        }
    }

    /** At the end of a scan: overwrites the buffer, then releases it. */
    fun clear() {
        bytes.fill(0)
        bytes = ByteArray(0)
        misses = 0
    }

    /**
     * The text of the QR code in `data`, rows of `dataWidth` bytes, in the
     * part of `width` x `height` pixels at the top left.
     */
    fun decodeLuminance(data: ByteArray, dataWidth: Int, dataHeight: Int, width: Int, height: Int): String? {
        val luminance = PlanarYUVLuminanceSource(data, dataWidth, dataHeight, 0, 0, width, height, false)
        val text = read(luminance)
        if (text != null) {
            misses = 0
            return text
        }
        misses += 1
        if (misses % INVERTED_EVERY != 0) {
            return null
        }
        return read(luminance.invert())
    }

    private fun read(luminance: LuminanceSource): String? =
        try {
            reader.decode(BinaryBitmap(HybridBinarizer(luminance))).text
        } catch (_: ReaderException) {
            // No code, or a code that does not decode in this frame.
            null
        } finally {
            reader.reset()
        }

    companion object {
        /** Each this many frames with no code, the decoder also reads the inverted frame. */
        const val INVERTED_EVERY = 4

        /**
         * The text that the plugin gives to the app for the decoded `text`:
         * the text itself when each character is printable ASCII (U+0020 to
         * U+007E), else the empty text. A pairing code has only such
         * characters (`percent_encode` in `src-tauri/remote/src/pairing.rs`),
         * so this changes no pairing code. Tauri reads the answer of a plugin
         * as strict UTF-8 on Android, and a text that fails that read would
         * stop the app; ASCII always passes. The empty text is not a pairing
         * code, so the app says so, as for each other code (the same result
         * as on iOS, where the Rust of the phone refuses a code that is not a
         * pairing code).
         */
        fun answerText(text: String): String =
            if (text.all { it in ' '..'~' }) text else ""
    }
}
