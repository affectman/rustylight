package dev.rustylight.client

import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

class TrTest {
    // Gradle runs unit tests in clients/android/app.
    private val locales = File("../../launcher/locales")
    private fun catalog(code: String) =
        Catalog.parse(File(locales, "$code/LC_MESSAGES/rustylight-launcher.po").readText())

    @After fun russian() = Tr.use(null as Catalog?)

    @Test fun messagesTranslateWholeByTemplateAndByChainLink() {
        Tr.use(catalog("en"))
        assertEquals("Close", tr("Закрыть"))
        assertEquals("Host display: Main → Side", Tr.format("Экран хоста: {} → {}", "Main", "Side"))
        assertEquals("Saved data is unavailable: os error 5", tr("Сохранённые данные недоступны: os error 5"))
        assertEquals("unknown", tr("unknown"))
        Tr.use(null as Catalog?)
        assertEquals("Закрыть", tr("Закрыть"))
    }

    @Test fun aFirstStartSpeaksRussianOnlyOnARussianDevice() {
        assertEquals("russian", LauncherBridge.firstStartLanguage("ru"))
        assertEquals("english", LauncherBridge.firstStartLanguage("en"))
        assertEquals("english", LauncherBridge.firstStartLanguage("zh"))
        assertEquals("ru", Tr.languageCode(LauncherBridge.firstStartLanguage("ru")))
    }

    @Test fun storedLanguageNamesMapToCodes() {
        assertEquals("ru", Tr.languageCode("russian"))
        assertEquals("en", Tr.languageCode("english"))
        assertEquals("de", Tr.languageCode("de"))
        assertEquals("ru", Tr.languageCode(""))
    }

    @Test fun theParserReadsContinuationsEscapesAndSkipsContexts() {
        val parsed = Catalog.parse(
            "msgid \"\"\nmsgstr \"\"\n\"Language: xx\\n\"\n\n# note\nmsgid \"Одна \"\n\"строка\"\n" +
                "msgstr \"One \\\"line\\\"\"\n\nmsgctxt \"menu\"\nmsgid \"Файл\"\nmsgstr \"File menu\"\n\n" +
                "msgid \"Пусто\"\nmsgstr \"\"\n",
        )
        assertEquals("One \"line\"", parsed.translate("Одна строка"))
        assertEquals("Файл", parsed.translate("Файл"))
        assertEquals("Пусто", parsed.translate("Пусто"))
    }

    /** Every Russian text the Kotlin code can show is in every catalog; log lines are skipped. */
    @Test fun everyVisibleKotlinTextIsInEveryCatalog() {
        val catalogs = locales.listFiles()!!.filter { File(it, "LC_MESSAGES/rustylight-launcher.po").isFile }
            .associate { it.name to catalog(it.name) }
        assertTrue(catalogs.isNotEmpty())
        val literal = Regex("\"((?:[^\"\\\\$]|\\\\.|\\$\\{[^}]*\\}|\\$)*)\"")
        val missing = mutableListOf<String>()
        val sources = File("src/main/java/dev/rustylight/client").listFiles { file -> file.extension == "kt" }!!
        for (file in sources.sortedBy { it.name }) {
            file.readLines().forEachIndexed { index, raw ->
                val line = raw.substringBefore("//")
                if (line.contains("Log.")) return@forEachIndexed
                for (match in literal.findAll(line)) {
                    val text = match.groupValues[1]
                        .replace(Regex("\\$\\{[^}]*\\}"), "{}")
                        .replace(Regex("\\$[A-Za-z_][A-Za-z0-9_]*"), "{}")
                        .replace("\\\"", "\"").replace("\\n", "\n")
                    if (!text.any { it in 'А'..'я' || it == 'ё' || it == 'Ё' }) continue
                    for ((code, catalog) in catalogs) {
                        if (!catalog.has(text)) missing += "$code: ${file.name}:${index + 1}: $text"
                    }
                }
            }
        }
        assertTrue("${missing.size} texts missing from clients/launcher/locales:\n" + missing.joinToString("\n"), missing.isEmpty())
    }
}
