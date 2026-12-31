package dev.aichatrooms.scan

import com.google.zxing.BinaryBitmap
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
 * orientation (the test reads a code at 0, 90, 180 and 270 degrees). It
 * does not try the inverted image: the desktop app draws the code dark on a
 * light square in each theme (`src/features/remote/remote.css`), and a
 * second pass would make each frame with no code twice as slow.
 *
 * One instance for one thread: it keeps a buffer and a reader.
 */
class QrDecoder {
    private val reader = QRCodeReader()
    private var bytes = ByteArray(0)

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
        return decodeLuminance(bytes, rowStride, height, width, height)
    }

    /**
     * The text of the QR code in `data`, rows of `dataWidth` bytes, in the
     * part of `width` x `height` pixels at the top left.
     */
    fun decodeLuminance(data: ByteArray, dataWidth: Int, dataHeight: Int, width: Int, height: Int): String? {
        val luminance = PlanarYUVLuminanceSource(data, dataWidth, dataHeight, 0, 0, width, height, false)
        return try {
            reader.decode(BinaryBitmap(HybridBinarizer(luminance))).text
        } catch (_: ReaderException) {
            // No code, or a code that does not decode in this frame.
            null
        } finally {
            reader.reset()
        }
    }
}
