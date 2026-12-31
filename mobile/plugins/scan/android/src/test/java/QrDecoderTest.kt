package dev.aichatrooms.scan

import com.google.zxing.BarcodeFormat
import com.google.zxing.EncodeHintType
import com.google.zxing.qrcode.QRCodeWriter
import com.google.zxing.qrcode.decoder.ErrorCorrectionLevel
import java.nio.ByteBuffer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The decode of a camera frame with no phone (#647). Each frame is the Y
 * plane of a camera: a grey picture with a QR code that ZXing's own writer
 * makes, turned by the rotation of the camera, and rows that are longer than
 * the width (the padding holds a pattern that is not a part of the
 * picture). The text has the form of a pairing code
 * (`src-tauri/remote/src/pairing.rs`) with invented values.
 */
class QrDecoderTest {
    private val pairing = "aichatrooms-pair:1?id=" + "0a1b".repeat(16) + "&s=" + "c2d3".repeat(16) +
        "&r=https%3A%2F%2Frelay.example&n=Test%20computer"

    /**
     * A Y plane of `width` x `height` pixels with `rowStride` bytes in each
     * row, and the code of `text` (when not null) turned by `rotation`
     * degrees at (`left`, `top`). The last row holds only `width` bytes, as
     * the planes of some cameras do.
     */
    private fun frame(
        width: Int,
        height: Int,
        rowStride: Int,
        text: String?,
        rotation: Int = 0,
        left: Int = 200,
        top: Int = 100,
    ): ByteBuffer {
        val bytes = ByteArray(rowStride * (height - 1) + width)
        for (y in 0 until height) {
            for (x in 0 until rowStride) {
                val at = y * rowStride + x
                if (at >= bytes.size) break
                // The picture is light grey. The padding has dark and light
                // stripes, so a decoder that reads it sees a broken code.
                bytes[at] = if (x < width) 0xC8.toByte() else (if ((x / 3) % 2 == 0) 0x10 else 0xF0).toByte()
            }
        }
        if (text != null) {
            val hints = mapOf(
                EncodeHintType.ERROR_CORRECTION to ErrorCorrectionLevel.M,
                EncodeHintType.MARGIN to 4,
            )
            val size = 360
            val matrix = QRCodeWriter().encode(text, BarcodeFormat.QR_CODE, size, size, hints)
            val side = matrix.width
            for (my in 0 until side) {
                for (mx in 0 until side) {
                    val (fx, fy) = when (rotation) {
                        0 -> Pair(mx, my)
                        90 -> Pair(side - 1 - my, mx)
                        180 -> Pair(side - 1 - mx, side - 1 - my)
                        270 -> Pair(my, side - 1 - mx)
                        else -> throw IllegalArgumentException("rotation $rotation")
                    }
                    val at = (top + fy) * rowStride + left + fx
                    bytes[at] = (if (matrix.get(mx, my)) 0x20 else 0xE8).toByte()
                }
            }
        }
        return ByteBuffer.wrap(bytes)
    }

    @Test
    fun readsTheCodeAtEachRotationWithALongerRowStride() {
        val decoder = QrDecoder()
        for (rotation in listOf(0, 90, 180, 270)) {
            val plane = frame(1280, 720, 1344, pairing, rotation)
            assertEquals("rotation $rotation", pairing, decoder.decode(plane, 1280, 720, 1344))
            assertEquals("the position of the plane does not change", 0, plane.position())
        }
    }

    @Test
    fun readsTheCodeWhenTheRowStrideIsTheWidth() {
        val plane = frame(640, 480, 640, pairing, 90, left = 140, top = 60)
        assertEquals(pairing, QrDecoder().decode(plane, 640, 480, 640))
    }

    @Test
    fun aFrameWithNoCodeGivesNothingAndTheNextFrameIsRead() {
        val decoder = QrDecoder()
        assertNull(decoder.decode(frame(1280, 720, 1344, null), 1280, 720, 1344))
        assertEquals(pairing, decoder.decode(frame(1280, 720, 1344, pairing, 270), 1280, 720, 1344))
    }

    /**
     * The test above fails for a decoder that reads the padding: the same
     * frame, read as rows of `width` bytes, holds no code that decodes.
     */
    @Test
    fun theRowStrideMattersForTheFramesOfTheTest() {
        val plane = frame(1280, 720, 1344, pairing, 90)
        val bytes = ByteArray(plane.remaining())
        plane.get(bytes)
        assertNull(QrDecoder().decodeLuminance(bytes, 1280, 720, 1280, 720))
    }

    /** The frame of [frame] as a screen with a colour inversion shows it. */
    private fun inverted(plane: ByteBuffer, width: Int, rowStride: Int): ByteBuffer {
        val bytes = ByteArray(plane.remaining())
        plane.duplicate().get(bytes)
        for (at in bytes.indices) {
            if (at % rowStride < width) bytes[at] = (255 - (bytes[at].toInt() and 0xFF)).toByte()
        }
        return ByteBuffer.wrap(bytes)
    }

    /**
     * A code that a colour inversion of the screen shows light on dark: the
     * plain read finds nothing (so the inverted read is needed), and each
     * [QrDecoder.INVERTED_EVERY]th frame with no code is also read inverted.
     */
    @Test
    fun readsAnInvertedCodeOnEachFourthFrame() {
        val plane = inverted(frame(1280, 720, 1344, pairing, 180), 1280, 1344)
        val decoder = QrDecoder()
        val texts = (1..QrDecoder.INVERTED_EVERY).map { decoder.decode(plane, 1280, 720, 1344) }
        val last = QrDecoder.INVERTED_EVERY - 1
        assertEquals(List<String?>(QrDecoder.INVERTED_EVERY) { if (it == last) pairing else null }, texts)
    }

    /** The copy of a frame holds the secret of the code only for its decode. */
    @Test
    fun theCopyOfAFrameIsClearedAfterItsDecodeAndReleasedAtTheEnd() {
        val decoder = QrDecoder()
        val plane = frame(1280, 720, 1344, pairing, 0)
        assertEquals(pairing, decoder.decode(plane, 1280, 720, 1344))
        assertEquals(1344 * 720, decoder.buffer.size)
        assertTrue("the buffer is all zeros", decoder.buffer.all { it == 0.toByte() })
        assertNull(decoder.decode(frame(1280, 720, 1344, null), 1280, 720, 1344))
        assertTrue("the buffer is all zeros", decoder.buffer.all { it == 0.toByte() })
        decoder.clear()
        assertEquals(0, decoder.buffer.size)
        // The decoder still reads after a clear.
        assertEquals(pairing, decoder.decode(plane, 1280, 720, 1344))
    }

    /** Only printable ASCII goes to the app: Tauri reads the answer as strict UTF-8. */
    @Test
    fun onlyAPrintableAsciiTextGoesToTheApp() {
        assertEquals(pairing, QrDecoder.answerText(pairing))
        assertEquals("https://example.com/a b~", QrDecoder.answerText("https://example.com/a b~"))
        for (text in listOf("caf\u00e9", "\uD83D\uDE00", "\uD800", "line\nbreak", "tab\there", "\u0000", "\u007F")) {
            assertEquals(text, "", QrDecoder.answerText(text))
        }
    }
}
