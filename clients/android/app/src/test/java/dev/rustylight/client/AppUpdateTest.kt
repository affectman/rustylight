package dev.rustylight.client

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class AppUpdateTest {
    private fun record(tag: String, prerelease: Boolean = false) = """{
      "tag_name": "$tag", "html_url": "https://github.com/affectman/rustylight/releases/tag/$tag",
      "prerelease": $prerelease, "draft": false, "body": "notes \"quoted\"",
      "assets": [
        {"name": "Rustylight-android-arm64-v8a.apk", "browser_download_url": "https://github.com/affectman/rustylight/releases/download/$tag/Rustylight-android-arm64-v8a.apk"},
        {"name": "Rustylight-android-armeabi-v7a.apk", "browser_download_url": "https://github.com/affectman/rustylight/releases/download/$tag/Rustylight-android-armeabi-v7a.apk"}
      ]}"""

    @Test fun theArchitectureComesFromTheVersionCode() {
        assertEquals("armeabi-v7a", AppUpdate.abi(1080011))
        assertEquals("x86_64", AppUpdate.abi(1080012))
        assertEquals("arm64-v8a", AppUpdate.abi(1080013))
        assertNull(AppUpdate.abi(1080010))
    }

    @Test fun aNewerReleaseOffersTheApkOfThisDevice() {
        val release = AppUpdate.parse(record("v1.9.0"), "armeabi-v7a", "1.8.0")!!
        assertEquals("1.9.0", release.version)
        assertTrue(release.apk!!.endsWith("/v1.9.0/Rustylight-android-armeabi-v7a.apk"))
        assertNull("no APK of an architecture the release lacks", AppUpdate.parse(record("v1.9.0"), "x86_64", "1.8.0")!!.apk)
        assertNull(AppUpdate.parse(record("v1.8.0"), "arm64-v8a", "1.8.0"))
        assertNull(AppUpdate.parse(record("v2.0.0", prerelease = true), "arm64-v8a", "1.8.0"))
    }

    @Test fun aFailedLookIsRetriedWithinTheHourAndAnAnswerHoldsForADay() {
        val hour = 60L * 60 * 1000
        val day = 24 * hour
        val start = 10 * day
        assertTrue(AppUpdate.due(start, 0, 0))
        // Answered: nothing more for a day.
        assertFalse(AppUpdate.due(start + hour, start, start))
        assertTrue(AppUpdate.due(start + day, start, start))
        // Failed: the last answer is old and the try is new, so an hour later again.
        assertFalse(AppUpdate.due(start + hour / 2, start - 2 * day, start))
        assertTrue(AppUpdate.due(start + hour, start - 2 * day, start))
        // A clock set back does not stop the look.
        assertTrue(AppUpdate.due(start - day, start, start))
    }

    @Test fun versionsCompareByTheirNumbers() {
        assertTrue(AppUpdate.isNewer("1.10.0", "1.9.2"))
        assertFalse(AppUpdate.isNewer("1.9.2", "1.10.0"))
        assertFalse(AppUpdate.isNewer("1.8.0", "1.8.0+abc"))
        assertFalse(AppUpdate.isNewer("garbage", "1.8.0"))
    }
}
