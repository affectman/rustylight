package dev.rustylight.client

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.AtomicFile
import java.io.File
import java.io.FileNotFoundException
import java.security.KeyStore
import javax.crypto.AEADBadTagException
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import org.json.JSONObject

internal class ProfileStore(context: Context) {
    private val directory = context.noBackupFilesDir
    private val file = AtomicFile(directory.resolve("client.aead"))
    private val legacy = AtomicFile(directory.resolve("client.legacy.aead"))
    private var legacyChecked = false
    private val alias = "dev.rustylight.profile.v1"
    private val key: SecretKey by lazy {
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        store.getKey(alias, null) as? SecretKey ?: KeyGenerator.getInstance("AES", "AndroidKeyStore").run {
            init(KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256).build())
            generateKey()
        }
    }

    /**
     * The stored profile, or null when there is none. A profile that can never be opened again
     * (the Keystore key was lost, so the tag does not match, or the file is damaged) is moved
     * aside and reported once through [takeRecoveredCopy]; the app then starts with a new
     * identity instead of failing on every start. Any other Keystore error, which may pass
     * (for example before the first unlock), is thrown so the launcher can offer a retry.
     */
    fun read(): ByteArray? = synchronized(lock) {
        // AtomicFile restores an interrupted write from its backup; check existence through it.
        val data = try {
            file.readFully()
        } catch (_: FileNotFoundException) {
            return null
        }
        return try {
            decrypt(data)
        } catch (e: AEADBadTagException) {
            moveAside(data, e)
            null
        } catch (e: IllegalArgumentException) {
            moveAside(data, e)
            null
        }
    }

    private fun decrypt(data: ByteArray): ByteArray {
        require(data.size >= 29 && data[0].toInt() == 1) { "Неизвестный формат профиля" }
        return Cipher.getInstance("AES/GCM/NoPadding").run {
            init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(128, data, 1, 12))
            doFinal(data, 13, data.size - 13)
        }
    }

    private fun moveAside(data: ByteArray, cause: Exception) {
        val copy = directory.resolve("client.aead.bad-${System.currentTimeMillis() / 1000}")
        copy.writeBytes(data)
        file.delete()
        android.util.Log.w(SESSION_LOG_TAG, "Profile could not be opened and was kept at ${copy.name}", cause)
        recoveredCopy = copy.absolutePath
    }

    // Unit on purpose: the Rust launcher calls LauncherBridge.writeProfile as (Context, byte[])V.
    fun write(plain: ByteArray): Unit = synchronized(lock) {
        if (!legacyChecked) {
            if (!legacy.baseFile.exists() && file.baseFile.exists()) {
                // A profile this build cannot read is replaced, not kept as the pre-parity copy.
                val previous = runCatching { file.readFully() }.getOrNull()
                val snapshot = previous?.let { runCatching { JSONObject(decrypt(it).toString(Charsets.UTF_8)) }.getOrNull() }
                if (previous != null && snapshot != null && !snapshot.has("last_options")) writeAtomic(legacy, previous)
            }
            legacyChecked = true
        }
        val cipher = Cipher.getInstance("AES/GCM/NoPadding").apply { init(Cipher.ENCRYPT_MODE, key) }
        val data = cipher.doFinal(plain)
        require(cipher.iv.size == 12)
        writeAtomic(file, byteArrayOf(1) + cipher.iv + data)
        generation.incrementAndGet()
    }

    /** The stored profile and the write it reflects, read together (see [writeSession]). */
    fun readTracked(): Pair<ByteArray?, Long> = synchronized(lock) { read() to generation.get() }

    /**
     * Saves the player's profile without undoing what the launcher saved meanwhile. The player
     * holds the profile as it was at [since] (a [generation]); while it streams, the launcher
     * stays usable and may pair, rename or remove a computer. When anything wrote the file
     * since, the stored profile wins and only the session's own record is laid over it
     * ([over]). Returns the generation to pass next time.
     */
    fun writeSession(since: Long, snapshot: () -> ByteArray, over: (ByteArray) -> ByteArray): Long = synchronized(lock) {
        val newer = if (generation.get() == since) null else read()
        write(if (newer == null) snapshot() else over(newer))
        generation.get()
    }

    /** Moves the profile aside on request; every computer is paired again. Returns the copy. */
    fun reset(): String = synchronized(lock) {
        val data = try {
            file.readFully()
        } catch (_: FileNotFoundException) {
            return ""
        }
        val copy = directory.resolve("client.aead.bad-${System.currentTimeMillis() / 1000}")
        copy.writeBytes(data)
        file.delete()
        generation.incrementAndGet()
        return copy.absolutePath
    }

    private fun writeAtomic(destination: AtomicFile, bytes: ByteArray) {
        val out = destination.startWrite()
        try {
            out.write(bytes)
            destination.finishWrite(out)
        } catch (e: Exception) {
            destination.failWrite(out)
            throw e
        }
    }

    companion object {
        /** The launcher and the player write the same file; one process-wide lock orders them. */
        private val lock = Any()

        /** Counts profile writes in this process, so the launcher notices the player's. */
        private val generation = java.util.concurrent.atomic.AtomicLong()

        fun generation(): Long = generation.get()

        @Volatile private var recoveredCopy: String? = null

        /** Where an unreadable profile was moved by the last read, once. */
        fun takeRecoveredCopy(): String? = synchronized(lock) { recoveredCopy.also { recoveredCopy = null } }

        /** Copies the named shared preference files next to the profile and clears them. */
        fun resetPreferences(context: Context, names: List<String>): String {
            val stamp = System.currentTimeMillis() / 1000
            val sharedPrefs = File(context.applicationInfo.dataDir, "shared_prefs")
            for (name in names) {
                val source = sharedPrefs.resolve("$name.xml")
                if (source.exists()) source.copyTo(context.noBackupFilesDir.resolve("$name.xml.bad-$stamp"), overwrite = true)
                check(context.getSharedPreferences(name, Context.MODE_PRIVATE).edit().clear().commit()) {
                    "Не удалось сбросить настройки"
                }
            }
            return context.noBackupFilesDir.absolutePath
        }
    }
}
