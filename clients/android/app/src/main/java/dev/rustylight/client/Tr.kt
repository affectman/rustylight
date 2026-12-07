package dev.rustylight.client

import android.content.Context
import org.json.JSONObject

/**
 * Interface texts in the launcher's language, from the gettext catalogs the Rust code and the
 * Slint launcher use (clients/launcher/locales, packed into the APK as assets/locales). The
 * Russian source text is the key; `{}` stands for a value the code inserts.
 */
object Tr {
    private const val DOMAIN = "rustylight-launcher"
    @Volatile private var catalog: Catalog? = null
    @Volatile private var code = "ru"

    /** Follows the language saved in the launcher's preferences; call when a screen opens. */
    fun use(context: Context) {
        val stored = runCatching { JSONObject(LauncherBridge.readPrefs(context)).optString("language") }.getOrDefault("")
        val wanted = languageCode(stored)
        if (wanted == code) return
        catalog = if (wanted == "ru") null else runCatching {
            context.assets.open("locales/$wanted/LC_MESSAGES/$DOMAIN.po").bufferedReader().use { Catalog.parse(it.readText()) }
        }.getOrNull()
        code = wanted
    }

    /** For tests and for a catalog read elsewhere. */
    internal fun use(catalog: Catalog?) {
        this.catalog = catalog
        code = if (catalog == null) "ru" else "test"
    }

    /** The language codes the launcher stores: the first two by name, the rest by code. */
    fun languageCode(stored: String): String = when (stored) {
        "", "russian" -> "ru"
        "english" -> "en"
        else -> stored
    }

    /** A whole message: a known text, a template with its values, or an error chain link by link. */
    fun message(text: String): String = catalog?.translate(text) ?: text

    /** A template with `{}` filled with [values] in order, translated as a whole. */
    fun format(source: String, vararg values: Any?): String {
        val pieces = source.split("{}")
        val filled = StringBuilder(pieces[0])
        for (index in 1 until pieces.size) filled.append(values.getOrNull(index - 1)).append(pieces[index])
        return message(filled.toString())
    }
}

/** Shorthand for [Tr.message] in the interface code. */
fun tr(text: String): String = Tr.message(text)

class Catalog(private val texts: Map<String, String>, private val templates: List<Pair<String, String>>) {
    fun has(source: String) = source in texts

    fun translate(text: String, depth: Int = 0): String {
        known(text, depth)?.let { return it }
        if (depth < 6) {
            var at = text.indexOf(": ")
            while (at >= 0) {
                known(text.substring(0, at), depth)?.let { head -> return head + ": " + translate(text.substring(at + 2), depth + 1) }
                at = text.indexOf(": ", at + 1)
            }
        }
        return text
    }

    private fun known(text: String, depth: Int): String? {
        texts[text]?.let { return it }
        if (depth >= 6) return null
        for ((source, target) in templates) {
            val values = fill(source, text) ?: continue
            val pieces = target.split("{}")
            if (pieces.size - 1 != values.size) continue
            val out = StringBuilder(pieces[0])
            for (index in 1 until pieces.size) out.append(translate(values[index - 1], depth + 1)).append(pieces[index])
            return out.toString()
        }
        return null
    }

    companion object {
        /** The values a template's `{}` stand for in [text], if [text] is that template filled in. */
        fun fill(template: String, text: String): List<String>? {
            val pieces = template.split("{}")
            if (pieces.size < 2 || !text.startsWith(pieces[0])) return null
            var rest = text.substring(pieces[0].length)
            val values = ArrayList<String>(pieces.size - 1)
            for (index in 1 until pieces.size) {
                val piece = pieces[index]
                if (index == pieces.size - 1) {
                    if (!rest.endsWith(piece)) return null
                    values += rest.substring(0, rest.length - piece.length)
                    rest = ""
                } else {
                    if (piece.isEmpty()) return null
                    val at = rest.indexOf(piece)
                    if (at < 0) return null
                    values += rest.substring(0, at)
                    rest = rest.substring(at + piece.length)
                }
            }
            return values
        }

        /** Reads msgid/msgstr pairs with continuation lines; untranslated and context entries are left out. */
        fun parse(source: String): Catalog {
            val texts = LinkedHashMap<String, String>()
            var context = false
            var id: StringBuilder? = null
            var text: StringBuilder? = null
            var field: StringBuilder? = null
            fun flush() {
                val key = id?.toString()
                val value = text?.toString()
                if (!context && !key.isNullOrEmpty() && !value.isNullOrEmpty()) texts[key] = value
                id = null; text = null; field = null; context = false
            }
            for (raw in source.lineSequence()) {
                val line = raw.trim()
                if (line.isEmpty() || line.startsWith("#")) continue
                val keyword = if (line.startsWith("\"")) "" else line.substringBefore(' ')
                val value = unquote(if (keyword.isEmpty()) line else line.substring(keyword.length))
                when (keyword) {
                    "msgctxt" -> { flush(); context = true; field = null }
                    // A msgid right after its msgctxt belongs to the same entry.
                    "msgid" -> {
                        if (id != null) flush()
                        id = StringBuilder(value); field = id
                    }
                    "msgstr", "msgstr[0]" -> { text = StringBuilder(value); field = text }
                    "" -> field?.append(value)
                    else -> field = null
                }
            }
            flush()
            return Catalog(texts, texts.filterKeys { "{}" in it }.map { it.key to it.value })
        }

        private fun unquote(part: String): String {
            val inner = part.trim().removePrefix("\"").removeSuffix("\"")
            val out = StringBuilder(inner.length)
            var index = 0
            while (index < inner.length) {
                val c = inner[index++]
                if (c != '\\' || index >= inner.length) { out.append(c); continue }
                when (val escaped = inner[index++]) {
                    'n' -> out.append('\n')
                    't' -> out.append('\t')
                    else -> out.append(escaped)
                }
            }
            return out.toString()
        }
    }
}
