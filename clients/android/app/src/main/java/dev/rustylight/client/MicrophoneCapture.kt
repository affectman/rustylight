package dev.rustylight.client

import android.annotation.SuppressLint
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import android.os.SystemClock
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference

internal class MicrophoneCapture private constructor(
    private val recorder: AudioRecord,
    private val allowed: () -> Boolean,
    private val onUpdate: () -> Unit,
) : AutoCloseable {
    private val running = AtomicBoolean(true)
    private val pending = AtomicReference<ShortArray>()
    @Volatile var failure: Exception? = null
        private set

    private val reader = Thread(::record, "Rustylight microphone").apply { start() }

    private fun record() {
        try {
            val frame = ShortArray(FRAME_SIZE)
            var filled = 0
            while (running.get() && allowed()) {
                val count = recorder.read(frame, filled, frame.size - filled, AudioRecord.READ_NON_BLOCKING)
                check(count >= 0) { "Ошибка чтения микрофона ($count)" }
                if (count == 0) {
                    SystemClock.sleep(5)
                    continue
                }
                filled += count
                if (filled == frame.size) {
                    // Keep only the newest frame if the session executor is busy.
                    pending.set(frame.copyOf())
                    onUpdate()
                    filled = 0
                }
            }
        } catch (e: Exception) {
            failure = e
            onUpdate()
        } finally {
            try { recorder.release() }
            finally { pending.set(null) }
        }
    }

    fun takeFrame(): ShortArray? = pending.getAndSet(null)?.takeIf { running.get() && allowed() }

    override fun close() {
        running.set(false)
        pending.set(null)
        reader.join(100)
    }

    companion object {
        private const val SAMPLE_RATE = 48_000
        private const val FRAME_SIZE = 480

        @SuppressLint("MissingPermission") // SessionModel checks permission before calling.
        fun open(onUpdate: () -> Unit, allowed: () -> Boolean): MicrophoneCapture {
            val channel = AudioFormat.CHANNEL_IN_MONO
            val encoding = AudioFormat.ENCODING_PCM_16BIT
            val minimum = AudioRecord.getMinBufferSize(SAMPLE_RATE, channel, encoding)
            check(minimum > 0) { "Микрофон не поддерживает запись 48 кГц" }
            val recorder = AudioRecord.Builder()
                .setAudioSource(MediaRecorder.AudioSource.VOICE_COMMUNICATION)
                .setAudioFormat(AudioFormat.Builder().setSampleRate(SAMPLE_RATE)
                    .setEncoding(encoding).setChannelMask(channel).build())
                .setBufferSizeInBytes(maxOf(minimum, FRAME_SIZE * 4))
                .build()
            try {
                check(recorder.state == AudioRecord.STATE_INITIALIZED) { "Микрофон недоступен" }
                check(allowed()) { "Запись микрофона отменена" }
                recorder.startRecording()
                check(recorder.recordingState == AudioRecord.RECORDSTATE_RECORDING) { "Запись микрофона не началась" }
                return MicrophoneCapture(recorder, allowed, onUpdate)
            } catch (e: Exception) {
                recorder.release()
                throw e
            }
        }
    }
}
